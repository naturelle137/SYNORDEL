//! Goals in the user's words: understanding them, carrying them out, and
//! remembering them.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{Consent, Effect};
use synordel_appkit::contracts::audio::Sound;
use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value};
use synordel_appkit::contracts::intent::Intent;
use synordel_appkit::contracts::intent::intent::{
    IntentError, Plan, Question, Reply, Step, Suggestion,
};
use synordel_appkit::contracts::storage::{ObjectInfo, ObjectStore, Query};
use synordel_idl::Contract;
use synordel_rt::time::unix_time;
use synordel_rt::warn;

use crate::contexts::{AUTHOR, COLLECTION};
use crate::session::ends_system;
use crate::shell::Shell;
use crate::state::{Answer, Undo, Weight};

type Client = <Intent as Contract>::Client;

/// Plans below this confidence rest on a guess.
const CERTAIN: u32 = 90;
/// Results shown with their names.
const FOUND: usize = 50;
/// Goals that are remembered, in an object of their own.
const REMEMBERED: usize = 50;
const HISTORY_KIND: &str = "system/goals";
const HISTORY: &str = "goals";

/// What became of a text.
#[derive(Clone, Debug)]
pub enum Understanding {
    /// Never empty; the best one first.
    Plans(Vec<Plan>),
    /// Why not, and what would work.
    Advice(String, Vec<Suggestion>),
    Question(Rc<Question>),
    /// A question was closed without effect.
    Closed,
}

/// What a plan has done.
#[derive(Clone, Debug, Default)]
pub struct Achieved {
    pub summary: String,
    pub value: Value,
    /// The objects of the value.
    pub objects: Vec<Rc<ObjectInfo>>,
    /// The lines of notes of the value.
    pub tasks: Vec<TaskHit>,
    /// The tasks are a question: which one of them is to be ticked (`true`)
    /// or opened again. Nothing has been changed.
    pub choice: Option<bool>,
    pub undo: Option<Undo>,
}

/// A task as `task.find` and `task.tick` answer with it.
#[derive(Clone, Debug)]
pub struct TaskHit {
    pub note: Rc<ObjectInfo>,
    pub line: i64,
    pub text: String,
}

impl Achieved {
    /// Whether there is something to read or choose from. Everything else can
    /// be seen on the desktop.
    pub fn is_answer(&self) -> bool {
        match &self.value {
            Value::None | Value::Object(_) => false,
            _ => self.undo.is_none(),
        }
    }
}

/// So many objects are named in the sentence about a step; more of them are
/// changed only after a look at the plan.
const FEW: usize = 3;

/// Whether a sentence about the step says only how many some objects are, or
/// may: then they can be listed.
pub fn is_abridged(arguments: &[Property]) -> bool {
    let mut values = arguments.iter().map(|argument| &argument.value);
    values.any(|value| matches!(value, Value::List(all) if all.len() > NAMED))
}

/// Objects a sentence names; of more it says how many and why. Also the steps
/// that are shown one by one.
pub const NAMED: usize = 8;

/// Lines of `Intent.objects` at once, and how many such pages are asked for.
const PAGE: usize = 200;
const PAGES: u32 = 10;

/// Whether a plan runs without being shown before.
pub fn runs_at_once(plans: &[Plan]) -> bool {
    let is_small = |step: &Step| {
        let mut values = step.arguments.iter().map(|argument| &argument.value);
        !values.any(|value| matches!(value, Value::List(all) if all.len() > FEW))
    };
    match plans {
        [plan] => {
            let one = plan.steps.len() == 1 && plan.max_effect == Effect::Reversible;
            let one = one && plan.steps.iter().all(is_small);
            // Not a window for each of a hundred objects without a look.
            let seen = plan.max_effect == Effect::Observe && plan.steps.len() <= NAMED;
            plan.confidence >= CERTAIN && (one || seen)
        }
        _ => false,
    }
}

pub const NEW_NOTE: &str = "object.create_note";
pub const NEW_COLLECTION: &str = "collection.create";
const DUPLICATE: &str = "object.duplicate";

/// Actions whose result is a new object.
pub fn creates(action: &str) -> bool {
    [NEW_NOTE, NEW_COLLECTION, DUPLICATE].contains(&action)
}

fn argument<'a>(step: &'a Step, name: &str) -> Option<&'a Value> {
    let found = step.arguments.iter().find(|a| a.name == name);
    found.map(|argument| &argument.value)
}

impl Shell {
    pub async fn suggestions(&self, text: &str, focus: Option<ObjectId>) -> Vec<Suggestion> {
        let code = self.locale().language.code();
        let ask = |intent: Client| async move {
            let _ = intent.set_locale(code);
            intent.suggest(text, focus).await
        };
        self.links.intent.call(ask).await.unwrap_or_default()
    }

    pub async fn understand(&self, text: &str, focus: Option<ObjectId>) -> Understanding {
        let t = self.texts();
        let Some(intent) = self.links.intent.client().await else {
            return Understanding::Advice(t.problem_gone().into(), Vec::new());
        };
        let _ = intent.set_locale(self.locale().language.code());
        match intent.converse(text, focus).await {
            Ok(reply) => self.understanding(reply),
            Err(_) => Understanding::Advice(t.problem_gone().into(), Vec::new()),
        }
    }

    /// The answer to a question: the candidate at `choice`, or words.
    pub async fn reply(&self, question: u64, choice: Option<u32>, words: &str) -> Understanding {
        let t = self.texts();
        let Some(intent) = self.links.intent.client().await else {
            return Understanding::Advice(t.problem_gone().into(), Vec::new());
        };
        let _ = intent.set_locale(self.locale().language.code());
        match intent.answer(question, choice, words).await {
            Ok(reply) => self.understanding(reply),
            Err(error) => Understanding::Advice(
                match error.service() {
                    Some(IntentError::Expired) => t.goal_expired().into(),
                    Some(_) => t.goal_unknown().into(),
                    None => t.problem_gone().into(),
                },
                Vec::new(),
            ),
        }
    }

    fn understanding(&self, reply: Reply) -> Understanding {
        match reply.question {
            Some(question) => Understanding::Question(Rc::new(question)),
            None if !reply.plans.is_empty() => Understanding::Plans(reply.plans),
            None if !reply.reason.is_empty() => {
                Understanding::Advice(reply.reason, reply.suggestions)
            }
            None => Understanding::Closed,
        }
    }

    /// Closes a question without effect.
    pub fn dismiss_question(self: &Rc<Self>, question: u64) {
        self.spawn(move |shell| async move {
            if let Some(intent) = shell.links.intent.client().await {
                let _ = intent.dismiss(question);
            }
        });
    }

    /// The last result of a goal does not count in another context.
    pub fn moved_on(self: &Rc<Self>) {
        self.spawn(|shell| async move {
            if let Some(intent) = shell.links.intent.client().await {
                let _ = intent.moved_on();
            }
        });
    }

    /// The objects of a step, or of all, one line each.
    pub async fn step_items(&self, plan: u64, step: Option<u32>) -> Vec<String> {
        let code = self.locale().language.code();
        let mut all = Vec::new();
        for page in 0..PAGES {
            let from = page * PAGE as u32;
            let ask = |intent: Client| async move {
                let _ = intent.set_locale(code);
                intent.objects(plan, step, from).await
            };
            let lines = self.links.intent.call(ask).await.unwrap_or_default();
            let full = lines.len() == PAGE;
            all.extend(lines);
            if !full {
                break;
            }
        }
        all
    }

    /// The objects a request is about, one line each.
    pub async fn request_items(&self, request: u64) -> Vec<String> {
        let ask =
            |consent: <Consent as Contract>::Client| async move { consent.items(request).await };
        self.links.consent.call(ask).await.unwrap_or_default()
    }

    /// Carries out a plan the user has seen, or one that may run at once.
    pub async fn carry_out(self: &Rc<Self>, plan: &Plan) -> Result<Achieved, String> {
        if let [step] = &plan.steps[..]
            && self.open_here(step).await
        {
            if let Some(intent) = self.links.intent.client().await {
                let _ = intent.done(plan.id);
            }
            return Ok(Achieved::default());
        }
        let t = self.texts();
        let gone = || String::from(t.problem_gone());
        let ends = plan.steps.iter().any(|step| ends_system(&step.action));
        let mut tokens = Vec::new();
        for step in &plan.steps {
            if step.effect == Effect::Irreversible {
                let grant = |consent: <Consent as Contract>::Client| async move {
                    consent.grant(&step.action, &step.arguments).await
                };
                let token = self.links.consent.call(grant).await;
                tokens.push(token.map_err(|_| gone())?);
            }
        }
        if ends {
            self.prepare_end().await;
        }
        let intent = self.links.intent.client().await.ok_or_else(gone)?;
        let start = unix_time();
        let result = match tokens.is_empty() {
            true => intent.execute(plan.id).await,
            false => intent.execute_with_consent(plan.id, &tokens).await,
        };
        let result = match result {
            Ok(result) => match result.failed {
                None => Ok(result),
                Some(reason) => Err(reason),
            },
            Err(error) => Err(match error.service() {
                Some(IntentError::Expired) => t.goal_expired().into(),
                Some(IntentError::Denied) => t.goal_denied().into(),
                Some(_) => t.goal_failed().into(),
                None => gone(),
            }),
        };
        if ends && result.is_err() {
            self.cancel_end();
        }
        let result = result?;
        let made = plan.steps.iter().filter(|step| creates(&step.action));
        let made = self.newest(made.count(), start).await;
        for object in made.iter().rev() {
            self.adopt(object.id, None).await;
        }
        if let ([step], [note]) = (&plan.steps[..], &made[..])
            && step.action == NEW_NOTE
            && argument(step, "text").is_none()
        {
            // Empty: the user wants to write.
            self.open_object(note);
        }
        let choice = plan.steps.last().filter(|step| step.action == "task.tick");
        let choice = choice.map(|step| argument(step, "done") != Some(&Value::Bool(false)));
        Ok(Achieved {
            tasks: self.tasks_of(&result.value).await,
            choice,
            objects: self.objects_of(&result.value).await,
            summary: result.summary,
            value: result.value,
            undo: (result.undo != 0).then_some(Undo::Plan(result.undo)),
        })
    }

    /// Opening is done here: the shell knows which views there are already.
    async fn open_here(self: &Rc<Self>, step: &Step) -> bool {
        match (step.action.as_str(), &step.arguments[..]) {
            ("object.open", _) => match argument(step, "object") {
                Some(Value::Object(id)) => self.open_id(*id).await,
                _ => false,
            },
            ("component.open", _) => match argument(step, "component") {
                Some(Value::Text(id)) => {
                    self.start(id);
                    true
                }
                _ => false,
            },
            // A monitor that is open turns to the page; it only has to come
            // forward.
            ("network.show", _) => match self.window_of("monitor", false) {
                Some(window) => {
                    self.act("network.show", Vec::new());
                    self.focus_window(window);
                    true
                }
                None => false,
            },
            _ => false,
        }
    }

    /// Opens an object by its identity; false if there is none.
    pub(crate) async fn open_id(self: &Rc<Self>, id: ObjectId) -> bool {
        match self.object(id).await {
            Some(info) => {
                self.open_object(&info);
                true
            }
            None => false,
        }
    }

    pub(crate) async fn object(&self, id: ObjectId) -> Option<Rc<ObjectInfo>> {
        let known = {
            let state = self.state.borrow();
            state.current().and_then(|c| c.member(id).cloned())
        };
        if known.is_some() {
            return known;
        }
        let store = self.links.storage.client().await?;
        store.info(id).await.ok().map(Rc::new)
    }

    /// The objects that were made last, at most `count` and none before
    /// `start`. The result of a plan names only that of its last step.
    async fn newest(&self, count: usize, start: i64) -> Vec<Rc<ObjectInfo>> {
        if count == 0 {
            return Vec::new();
        }
        let query = Query {
            limit: 2 * count as u32 + 8,
            ..Query::default()
        };
        let read = |store: <ObjectStore as Contract>::Client| {
            let query = query.clone();
            async move { store.query(&query).await }
        };
        let found = self.links.storage.call(read).await.unwrap_or_default();
        let own = found.into_iter().filter(|object| {
            let visible = !object.kind.starts_with("system/") || object.kind == COLLECTION;
            visible && object.created >= start
        });
        own.take(count).map(Rc::new).collect()
    }

    async fn objects_of(&self, value: &Value) -> Vec<Rc<ObjectInfo>> {
        let Value::List(values) = value else {
            return Vec::new();
        };
        let mut objects = Vec::new();
        for value in values.iter().take(FOUND) {
            if let Value::Object(id) = value
                && let Some(info) = self.object(*id).await
            {
                objects.push(info);
            }
        }
        objects
    }

    async fn tasks_of(&self, value: &Value) -> Vec<TaskHit> {
        let Value::List(values) = value else {
            return Vec::new();
        };
        let mut tasks: Vec<TaskHit> = Vec::new();
        for value in values {
            let Value::List(row) = value else {
                continue;
            };
            let [Value::Object(id), Value::Int(line), Value::Text(text)] = &row[..] else {
                continue;
            };
            // The rows of one note follow each other.
            let note = match tasks.last().filter(|last| last.note.id == *id) {
                Some(last) => Some(last.note.clone()),
                None => self.object(*id).await,
            };
            if let Some(note) = note {
                tasks.push(TaskHit {
                    note,
                    line: *line,
                    text: text.clone(),
                });
            }
        }
        tasks
    }

    /// Report about a plan whose effect is visible on the desktop.
    pub fn report_result(self: &Rc<Self>, result: &Achieved) {
        self.chime(Sound::Done);
        if !result.summary.is_empty() {
            let undo = result.undo.map(Answer::Undo);
            self.report(Weight::Done, result.summary.clone(), undo);
        }
    }

    // ---- what was asked before ----------------------------------------------

    async fn history_object(&self, create: bool) -> Option<ObjectInfo> {
        let store = self.links.storage.client().await?;
        let query = Query {
            kinds: [HISTORY_KIND.into()].into(),
            limit: 1,
            ..Query::default()
        };
        let found = store.query(&query).await.ok()?.into_iter().next();
        if found.is_some() || !create {
            return found;
        }
        let name = self.texts().goal_history().to_string();
        let created = store.create(HISTORY_KIND, &name, &[], &[], Origin::System, AUTHOR);
        created.await.ok()
    }

    /// Goals of earlier sessions, the newest last.
    pub async fn read_goals(&self) -> Vec<String> {
        let Some(info) = self.history_object(false).await else {
            return Vec::new();
        };
        let lines = info.properties.iter().find(|p| p.name == HISTORY);
        match lines.map(|property| &property.value) {
            Some(Value::Bytes(bytes)) => {
                let text = core::str::from_utf8(bytes).unwrap_or("");
                text.lines().map(ToString::to_string).collect()
            }
            _ => Vec::new(),
        }
    }

    /// Adds a goal at the end and returns the lines to keep.
    pub fn remember_goal(self: &Rc<Self>, goals: &mut Vec<String>, goal: &str) {
        let goal = goal.replace(['\n', '\r'], " ");
        goals.retain(|other| *other != goal);
        goals.push(goal);
        let old = goals.len().saturating_sub(REMEMBERED);
        goals.drain(..old);
        let lines = goals.join("\n").into_bytes();
        self.spawn(|shell| async move {
            match shell.history_object(true).await {
                Some(object) => shell.queue(object.id, HISTORY, Value::Bytes(lines)),
                None => warn!("the goals are not remembered"),
            }
        });
    }

    /// Runs an action the user has chosen for objects, in a menu or a dialog.
    pub fn choose_action(
        self: &Rc<Self>,
        action: &str,
        arguments: Vec<Property>,
        at: Option<(i32, i32)>,
    ) {
        let action = String::from(action);
        self.spawn(|shell| async move {
            let value = shell.run_action(&action, arguments).await;
            if creates(&action)
                && let Some(Value::Object(id)) = value
            {
                shell.adopt(id, at).await;
                if action == NEW_NOTE {
                    shell.open_id(id).await;
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(steps: usize, effect: Effect, confidence: u32) -> Plan {
        Plan {
            steps: (0..steps).map(|_| Step::default()).collect(),
            max_effect: effect,
            confidence,
            ..Plan::default()
        }
    }

    #[test]
    fn only_certain_and_harmless_plans_run_at_once() {
        use Effect::{Irreversible, Observe, Reversible};
        assert!(runs_at_once(&[plan(1, Observe, 95)]));
        assert!(runs_at_once(&[plan(3, Observe, 95)]));
        assert!(runs_at_once(&[plan(1, Reversible, 90)]));
        assert!(!runs_at_once(&[plan(2, Reversible, 100)]));
        assert!(!runs_at_once(&[plan(1, Reversible, 89)]));
        assert!(!runs_at_once(&[plan(1, Irreversible, 100)]));
        assert!(!runs_at_once(&[plan(1, Observe, 95), plan(1, Observe, 95)]));
        assert!(!runs_at_once(&[]));
        let mut many = plan(1, Reversible, 100);
        many.steps[0].arguments.push(Property {
            name: "object".into(),
            value: Value::List((0..4).map(Value::Int).collect()),
        });
        assert!(!runs_at_once(&[many.clone()]));
        many.max_effect = Observe;
        assert!(runs_at_once(&[many]));
        assert!(!runs_at_once(&[plan(NAMED + 1, Observe, 100)]));
    }
}
