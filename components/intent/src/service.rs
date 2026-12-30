//! `synordel.system.Intent`: proposes plans and carries out the one the user
//! has chosen, with exactly the rights this plan needs.

use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_contracts::actions::{Actions, Effect, Mandate, actions};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::intent::intent::{
    self, AdviseResult, Choice, Context, IntentError, Plan, Question, Reply, Result as Outcome,
    Step, Suggestion,
};
use synordel_i18n::Locale;
use synordel_interpreter::{
    Done, Given, Goal, Interpreter, Knowledge, Memory, Missing, Misunderstanding, NAMED, Next,
    Proposal, Rules, Turn, advise, answer, converse, step_of, subjects, suggest, understand,
};
use synordel_rt::time::{Instant, unix_time};
use synordel_rt::{Service, info, random, warn};

use crate::Texts;
use crate::world::{View, World};

/// Plans of one client that can still be carried out.
const MAX_PLANS: usize = 32;
/// Results that can be taken back.
const MAX_RESULTS: usize = 64;
/// A plan is based on the objects of its time.
const PLAN_VALID: Duration = Duration::from_secs(600);
/// Longest time for all steps together.
const RUN_LIMIT: Duration = Duration::from_secs(300);
/// The action whose preview depends on what is outside of the store.
const OUTSIDE: &str = "exchange.import";
/// The action that writes there, irreversible if it replaces something.
const EXPORT: &str = "exchange.export";
/// Confidence below the one at which the desktop runs a plan unshown.
const SHOWN: u32 = 89;
/// Characters of content shown with a candidate.
const PREVIEW: usize = 80;
/// Longer goals are refused.
const MAX_TEXT: usize = 48 << 10;

pub struct Hub {
    pub world: World,
    pub actions: Rc<Service<Actions>>,
    pub locale: Cell<Locale>,
}

struct Stored {
    id: u64,
    understanding: String,
    steps: Vec<Step>,
    made: Instant,
    /// Taken back first, before what is run.
    replaces: Option<u64>,
    /// The steps to run, if not those shown.
    run: Option<Vec<Step>>,
}

/// The question that is open.
struct Asked {
    id: u64,
    question: synordel_interpreter::Question,
    focus: Option<ObjectId>,
}

/// Nanoseconds since the start; only differences count.
fn clock() -> i64 {
    i64::try_from(Instant::now().0).unwrap_or(i64::MAX)
}

/// One client.
pub struct Client {
    hub: Rc<Hub>,
    locale: Cell<Option<Locale>>,
    plans: RefCell<Vec<Stored>>,
    /// Undo tokens of the steps by the token of the plan.
    results: RefCell<Vec<(u64, Vec<u64>)>>,
    memory: RefCell<Memory>,
    asked: RefCell<Option<Asked>>,
}

fn error_of(why: &Misunderstanding) -> IntentError {
    match why {
        Misunderstanding::Object(Missing::NoFocus | Missing::Several(_)) => IntentError::Ambiguous,
        _ => IntentError::NotUnderstood,
    }
}

/// Puts the results of earlier steps into the arguments.
fn fill_in(value: &Value, results: &[Value]) -> Option<Value> {
    Some(match value {
        Value::Object(id) => match step_of(*id) {
            Some(step) => {
                let result = results.get(usize::from(step).checked_sub(1)?)?;
                matches!(result, Value::Object(_)).then(|| result.clone())?
            }
            None => value.clone(),
        },
        Value::List(items) => {
            let filled = items.iter().map(|item| fill_in(item, results));
            Value::List(filled.collect::<Option<_>>()?)
        }
        value => value.clone(),
    })
}

impl Client {
    pub fn new(hub: Rc<Hub>) -> Client {
        Client {
            hub,
            locale: Cell::new(None),
            plans: RefCell::default(),
            results: RefCell::default(),
            memory: RefCell::default(),
            asked: RefCell::default(),
        }
    }

    fn locale(&self) -> Locale {
        let user = self.hub.locale.get();
        self.locale.get().map_or(user, |own| own.zone(user.zone))
    }

    fn goal<'a>(&self, text: &'a str, focus: Option<ObjectId>) -> Goal<'a> {
        Goal {
            text,
            focus,
            now: unix_time(),
            locale: self.locale(),
            given: None,
        }
    }

    /// Asks one interpreter. What it proposes is not trusted.
    async fn propose(
        &self,
        interpreter: &impl Interpreter,
        goal: &Goal<'_>,
    ) -> Result<Vec<Proposal>, Misunderstanding> {
        if goal.text.len() > MAX_TEXT {
            return Err(Misunderstanding::TooLong);
        }
        self.hub.world.settle().await;
        let catalogue = self.hub.world.catalogue(goal.locale.language);
        let view = View {
            world: &self.hub.world,
            catalogue: catalogue.clone(),
        };
        let mut plans = interpreter.propose(goal, &view).await?;
        plans.retain(|plan| match plan.check(&catalogue, goal.locale) {
            Ok(()) => true,
            Err(failure) => {
                warn!(
                    "{} proposed something impossible: {failure}",
                    interpreter.name()
                );
                false
            }
        });
        match plans.is_empty() {
            true => Err(Misunderstanding::Unknown),
            false => Ok(plans),
        }
    }

    /// Steps about something outside of the store get their sentence from the
    /// action service, which can look there: how many files, how large, or
    /// which ones would be replaced. Such a plan is shown before it runs.
    async fn describe_outside(&self, plan: &mut Proposal) {
        let outside = |step: &Step| step.action == OUTSIDE || step.action == EXPORT;
        if !plan.steps.iter().any(outside) {
            return;
        }
        let Ok(actions) = self.hub.actions.client().await else {
            return;
        };
        let _ = actions.set_locale(self.locale().language.code());
        for step in plan.steps.iter_mut().filter(|step| outside(step)) {
            if step.action == EXPORT {
                let effect = actions.effect(&step.action, &step.arguments).await;
                if effect != Ok(Effect::Irreversible) {
                    continue;
                }
                step.effect = Effect::Irreversible;
            }
            plan.confidence = plan.confidence.min(SHOWN);
            let sentence = match actions.preview(&step.action, &step.arguments).await {
                Ok(sentence) => sentence,
                // Why it cannot be done, such as that there is no folder.
                Err(_) => match actions.reason().await {
                    Ok(reason) if !reason.is_empty() => reason,
                    _ => continue,
                },
            };
            plan.understanding = plan.understanding.replacen(&step.description, &sentence, 1);
            step.description = sentence;
        }
    }

    fn keep(&self, plan: Proposal, interpreter: &str) -> Plan {
        let id = random::u64().max(1);
        let mut plans = self.plans.borrow_mut();
        if plans.len() >= MAX_PLANS {
            plans.remove(0);
        }
        plans.push(Stored {
            id,
            understanding: plan.understanding.clone(),
            steps: plan.steps.clone(),
            made: Instant::now(),
            replaces: None,
            run: None,
        });
        Plan {
            id,
            max_effect: plan.max_effect(),
            understanding: plan.understanding,
            steps: plan.steps,
            confidence: plan.confidence,
            interpreter: interpreter.into(),
            others: plan.others,
        }
    }

    async fn run(&self, plan: u64, consents: &[u64]) -> Result<Outcome, IntentError> {
        let (shown, understanding, replaces, run) = {
            let mut plans = self.plans.borrow_mut();
            plans.retain(|plan| plan.made.elapsed() < PLAN_VALID);
            let index = plans.iter().position(|known| known.id == plan);
            let index = index.ok_or(IntentError::Expired)?;
            let irreversible = |step: &&Step| step.effect == Effect::Irreversible;
            let needed = plans[index].steps.iter().filter(irreversible).count();
            if needed != consents.len() {
                return Err(IntentError::Denied);
            }
            // Once only, so that a double click does nothing twice.
            let plan = plans.remove(index);
            (plan.steps, plan.understanding, plan.replaces, plan.run)
        };
        if let Some(token) = replaces {
            let summary = self.take_back(token).await?;
            self.memory.borrow_mut().forget();
            if run.as_ref().is_some_and(Vec::is_empty) {
                return Ok(Outcome {
                    completed: shown.len() as u32,
                    summary,
                    undo: 0,
                    failed: None,
                    value: Value::None,
                });
            }
        }
        let steps = run.unwrap_or(shown);
        let actions = self.hub.actions.client().await;
        let actions = actions.map_err(|_| IntentError::Failed)?;
        let mut allowed: Vec<String> = steps.iter().map(|step| step.action.clone()).collect();
        allowed.sort();
        allowed.dedup();
        let mandate = Mandate {
            holder: "intent".into(),
            actions: allowed,
            scope: None,
            max_effect: synordel_interpreter::strongest(&steps),
            expires: (Instant::now() + RUN_LIMIT).0,
            budget: steps.len() as u32,
        };
        let given = actions.delegate(&mandate).await;
        let given = given.map_err(|error| match error.service() {
            Some(_) => IntentError::Denied,
            None => IntentError::Failed,
        })?;
        let delegate = given.actions.into_client();
        let _ = delegate.set_locale(self.locale().language.code());
        let mut outcome = self.carry_out(&delegate, &steps, consents).await;
        // Not one sentence for each of a hundred objects.
        if outcome.failed.is_none() && steps.len() > NAMED {
            outcome.summary = Texts::new(self.locale()).done(understanding);
        }
        // It has done what it was for.
        let _ = actions.revoke(given.lease).await;
        Ok(outcome)
    }

    async fn carry_out(
        &self,
        actions: &actions::Client,
        steps: &[Step],
        consents: &[u64],
    ) -> Outcome {
        let mut consents = consents.iter();
        let mut results = Vec::new();
        let mut undo = Vec::new();
        let mut summaries = Vec::new();
        for step in steps {
            let result = match step.effect {
                Effect::Irreversible => {
                    let consent = consents.next().copied();
                    self.step(actions, step, &results, consent).await
                }
                _ => self.step(actions, step, &results, None).await,
            };
            match result {
                Ok(done) => {
                    results.push(done.value);
                    summaries.push(done.summary);
                    undo.push(done.undo);
                }
                Err(reason) => return self.give_up(actions, steps, &undo, reason).await,
            }
        }
        let tokens: Vec<u64> = undo.into_iter().filter(|token| *token != 0).collect();
        info!("{} steps done", steps.len());
        let undo_token = self.remember(tokens);
        self.note_done(steps, &results, undo_token);
        Outcome {
            completed: steps.len() as u32,
            summary: summaries.join(" "),
            undo: undo_token,
            failed: None,
            value: results.pop().unwrap_or_default(),
        }
    }

    /// What a later goal can refer to.
    fn note_done(&self, steps: &[Step], results: &[Value], undo: u64) {
        let catalogue = self.hub.world.catalogue(self.locale().language);
        let objects = subjects(steps, results, &catalogue);
        if objects.is_empty() && undo == 0 {
            return;
        }
        let done = Done {
            objects,
            steps: steps.to_vec(),
            undo,
        };
        self.memory.borrow_mut().remember(done, clock());
    }

    /// Lends the world to a dialogue.
    fn view(&self, language: synordel_i18n::Language) -> View<'_> {
        View {
            world: &self.hub.world,
            catalogue: self.hub.world.catalogue(language),
        }
    }

    /// The first words of a note or text.
    async fn preview(&self, id: ObjectId) -> String {
        let is_text = self
            .hub
            .world
            .index()
            .get(id)
            .is_some_and(|entry| entry.kind.starts_with("text/"));
        match is_text {
            true => self.hub.world.text(id, PREVIEW).await,
            false => String::new(),
        }
    }

    /// Turns what a dialogue says into a reply.
    async fn reply(&self, turn: Turn, goal: &Goal<'_>) -> Reply {
        let mut reply = Reply::default();
        match turn {
            Turn::Plans(mut plans) => {
                for plan in &mut plans {
                    if plan
                        .check(&self.hub.world.catalogue(goal.locale.language), goal.locale)
                        .is_err()
                    {
                        warn!("rules proposed something impossible");
                        reply.reason = Texts::new(goal.locale).failed_unreachable().into();
                        return reply;
                    }
                    self.describe_outside(plan).await;
                }
                reply.plans = plans
                    .into_iter()
                    .map(|plan| self.keep(plan, Rules.name()))
                    .collect();
            }
            Turn::Replace { shown, run, undo } => {
                let plan = self.keep(shown, Rules.name());
                let mut plans = self.plans.borrow_mut();
                if let Some(stored) = plans.iter_mut().find(|stored| stored.id == plan.id) {
                    stored.replaces = Some(undo);
                    stored.run = Some(run);
                }
                drop(plans);
                reply.plans = alloc::vec![plan];
            }
            Turn::Question(question) => {
                let mut choices = Vec::new();
                for choice in &question.choices {
                    let preview = match choice.object {
                        Some(object) => self.preview(object).await,
                        None => String::new(),
                    };
                    choices.push(Choice {
                        title: choice.title.clone(),
                        detail: choice.detail.clone(),
                        preview,
                        icon: choice.icon.into(),
                    });
                }
                let id = random::u64().max(1);
                reply.question = Some(Question {
                    id,
                    text: question.text.clone(),
                    choices,
                    free: question.free,
                });
                *self.asked.borrow_mut() = Some(Asked {
                    id,
                    question,
                    focus: goal.focus,
                });
            }
            Turn::Not(why) => {
                let (reason, suggestions) =
                    self.with_world(goal.locale.language, |world| advise(goal, world, &why));
                reply.reason = reason;
                reply.suggestions = suggestions;
            }
            Turn::Cancelled => {}
        }
        reply
    }

    async fn talk(&self, text: &str, focus: Option<ObjectId>) -> Reply {
        let goal = self.goal(text, focus);
        *self.asked.borrow_mut() = None;
        if text.len() > MAX_TEXT {
            return self
                .reply(Turn::Not(Misunderstanding::TooLong), &goal)
                .await;
        }
        self.hub.world.settle().await;
        let view = self.view(goal.locale.language);
        let memory = self.memory.borrow().clone();
        let turn = converse(&Rules, &view, &goal, &memory, clock()).await;
        self.reply(turn, &goal).await
    }

    async fn answered(
        &self,
        id: u64,
        choice: Option<u32>,
        words: &str,
    ) -> Result<Reply, IntentError> {
        let asked = {
            let mut asked = self.asked.borrow_mut();
            match asked.take() {
                Some(known) if known.id == id => known,
                other => {
                    *asked = other;
                    return Err(IntentError::Expired);
                }
            }
        };
        if words.len() > MAX_TEXT {
            return Err(IntentError::NotUnderstood);
        }
        self.hub.world.settle().await;
        let locale = self.locale();
        let view = self.view(locale.language);
        let next = view.look(|index, catalogue| {
            let world = synordel_interpreter::World {
                index,
                catalogue,
                searches: &Default::default(),
            };
            answer(&asked.question, choice.map(|c| c as usize), words, &world)
        });
        let (turn, text) = match next {
            Next::Plans(plans) => (Turn::Plans(plans), String::from(words)),
            Next::Cancel => (Turn::Cancelled, String::new()),
            Next::Read(text, given) => {
                let goal = self.goal(&text, asked.focus);
                let turn = understand(&Rules, &view, &goal, &given).await;
                (turn, text)
            }
            // Perhaps a new goal instead of an answer; else ask again.
            Next::Other => {
                let goal = self.goal(words, asked.focus);
                let turn = understand(&Rules, &view, &goal, &Given::default()).await;
                match turn {
                    Turn::Not(_) => (Turn::Question(asked.question.clone()), words.into()),
                    turn => (turn, words.into()),
                }
            }
        };
        let goal = self.goal(&text, asked.focus);
        Ok(self.reply(turn, &goal).await)
    }

    async fn step(
        &self,
        actions: &actions::Client,
        step: &Step,
        results: &[Value],
        consent: Option<u64>,
    ) -> Result<synordel_contracts::actions::Outcome, String> {
        let texts = Texts::new(self.locale());
        let mut arguments = Vec::new();
        for argument in &step.arguments {
            let value = fill_in(&argument.value, results)
                .ok_or_else(|| texts.failed_result().to_string())?;
            arguments.push(Property {
                name: argument.name.clone(),
                value,
            });
        }
        let result = match consent {
            Some(consent) => {
                let action = &step.action;
                actions
                    .invoke_with_consent(action, &arguments, consent)
                    .await
            }
            None => actions.invoke(&step.action, &arguments).await,
        };
        match result {
            Ok(outcome) => Ok(outcome),
            Err(error) if error.service().is_some() => {
                let reason = actions.reason().await.unwrap_or_default();
                Err(match reason.is_empty() {
                    true => texts.failed_unreachable().into(),
                    false => reason,
                })
            }
            Err(_) => Err(texts.failed_unreachable().into()),
        }
    }

    /// Takes back the steps before the one that failed, the last one first.
    async fn give_up(
        &self,
        actions: &actions::Client,
        steps: &[Step],
        undo: &[u64],
        reason: String,
    ) -> Outcome {
        let texts = Texts::new(self.locale());
        let mut remaining = 0;
        for (step, token) in steps.iter().zip(undo).rev() {
            let gone = match (step.effect, *token) {
                (Effect::Observe, _) => true,
                // Nothing had to be changed.
                // Files that were written stay.
                (Effect::Reversible, 0) if step.action != EXPORT => true,
                (Effect::Reversible, 0) => false,
                (Effect::Irreversible, _) => false,
                (_, token) => actions.undo(token).await.is_ok(),
            };
            remaining += u32::from(!gone);
        }
        info!("a step failed, {remaining} earlier ones remain");
        Outcome {
            completed: remaining,
            summary: String::new(),
            undo: 0,
            failed: Some(match (undo.is_empty(), remaining) {
                (true, _) => reason,
                (false, 0) => texts.failed_nothing_changed(&reason),
                (false, _) => texts.failed_partly(&reason),
            }),
            value: Value::None,
        }
    }

    fn remember(&self, tokens: Vec<u64>) -> u64 {
        if tokens.is_empty() {
            return 0;
        }
        let token = random::u64().max(1);
        let mut results = self.results.borrow_mut();
        if results.len() >= MAX_RESULTS {
            results.remove(0);
        }
        results.push((token, tokens));
        token
    }

    async fn take_back(&self, token: u64) -> Result<String, IntentError> {
        let found = {
            let results = self.results.borrow();
            let found = results.iter().find(|(known, _)| *known == token);
            found.map(|(_, tokens)| tokens.clone())
        };
        let mut tokens = found.ok_or(IntentError::Expired)?;
        let actions = self.hub.actions.client().await;
        let actions = actions.map_err(|_| IntentError::Failed)?;
        let _ = actions.set_locale(self.locale().language.code());
        let mut summaries = Vec::new();
        while let Some(last) = tokens.pop() {
            match actions.undo(last).await {
                Ok(summary) => summaries.push(summary),
                Err(_) => {
                    // What is left can be tried again.
                    tokens.push(last);
                    let mut results = self.results.borrow_mut();
                    if let Some(found) = results.iter_mut().find(|(known, _)| *known == token) {
                        found.1 = tokens;
                    }
                    return Err(IntentError::Failed);
                }
            }
        }
        self.results
            .borrow_mut()
            .retain(|(known, _)| *known != token);
        Ok(match summaries.len() > NAMED {
            true => Texts::new(self.locale()).taken_back(summaries.len() as i64),
            false => summaries.join(" "),
        })
    }

    /// Lends index and catalogue to a function without waiting.
    fn with_world<R>(
        &self,
        language: synordel_i18n::Language,
        with: impl FnOnce(&synordel_interpreter::World<'_>) -> R,
    ) -> R {
        let index = self.hub.world.index();
        let catalogue = self.hub.world.catalogue(language);
        with(&synordel_interpreter::World {
            index: &index,
            catalogue: &catalogue,
            searches: &Default::default(),
        })
    }
}

impl intent::Server for Client {
    async fn interpret(
        &self,
        _: &Context,
        text: String,
        focus: Option<ObjectId>,
    ) -> Result<Vec<Plan>, IntentError> {
        let goal = self.goal(&text, focus);
        let interpreter = Rules;
        match self.propose(&interpreter, &goal).await {
            Ok(mut plans) => {
                for plan in &mut plans {
                    self.describe_outside(plan).await;
                }
                Ok(plans
                    .into_iter()
                    .map(|plan| self.keep(plan, interpreter.name()))
                    .collect())
            }
            Err(why) => Err(error_of(&why)),
        }
    }

    async fn suggest(&self, _: &Context, text: String, focus: Option<ObjectId>) -> Vec<Suggestion> {
        if text.len() > MAX_TEXT {
            return Vec::new();
        }
        let goal = self.goal(&text, focus);
        self.with_world(goal.locale.language, |world| suggest(&goal, world))
    }

    async fn execute(&self, _: &Context, plan: u64) -> Result<Outcome, IntentError> {
        self.run(plan, &[]).await
    }

    async fn undo(&self, _: &Context, token: u64) -> Result<String, IntentError> {
        self.take_back(token).await
    }

    async fn execute_with_consent(
        &self,
        _: &Context,
        plan: u64,
        consents: Vec<u64>,
    ) -> Result<Outcome, IntentError> {
        self.run(plan, &consents).await
    }

    async fn advise(&self, _: &Context, text: String, focus: Option<ObjectId>) -> AdviseResult {
        let goal = self.goal(&text, focus);
        let why = match self.propose(&Rules, &goal).await {
            // Understood after all, perhaps because an object is there now.
            Ok(_) => {
                return AdviseResult {
                    reason: String::new(),
                    suggestions: self
                        .with_world(goal.locale.language, |world| suggest(&goal, world)),
                };
            }
            Err(why) => why,
        };
        let (reason, suggestions) =
            self.with_world(goal.locale.language, |world| advise(&goal, world, &why));
        AdviseResult {
            reason,
            suggestions,
        }
    }

    async fn items(&self, _: &Context, plan: u64, step: u32) -> Result<Vec<String>, IntentError> {
        let plans = self.plans.borrow();
        let found = plans.iter().find(|known| known.id == plan);
        let step = found.and_then(|known| known.steps.get(step as usize));
        let step = step.ok_or(IntentError::Expired)?;
        let index = self.hub.world.index();
        Ok(synordel_interpreter::items(step, &index, self.locale()))
    }

    async fn objects(
        &self,
        _: &Context,
        plan: u64,
        step: Option<u32>,
        from: u32,
    ) -> Result<Vec<String>, IntentError> {
        let plans = self.plans.borrow();
        let found = plans.iter().find(|known| known.id == plan);
        let mut steps = &found.ok_or(IntentError::Expired)?.steps[..];
        if let Some(step) = step {
            let one = steps.get(step as usize).ok_or(IntentError::Expired)?;
            steps = core::slice::from_ref(one);
        }
        let index = self.hub.world.index();
        Ok(synordel_interpreter::objects(
            steps,
            &index,
            self.locale(),
            from as usize,
        ))
    }

    async fn converse(&self, _: &Context, text: String, focus: Option<ObjectId>) -> Reply {
        self.talk(&text, focus).await
    }

    async fn answer(
        &self,
        _: &Context,
        question: u64,
        choice: Option<u32>,
        text: String,
    ) -> Result<Reply, IntentError> {
        self.answered(question, choice, &text).await
    }

    async fn dismiss(&self, _: &Context, question: u64) {
        let mut asked = self.asked.borrow_mut();
        if asked.as_ref().is_some_and(|known| known.id == question) {
            *asked = None;
        }
    }

    async fn done(&self, _: &Context, plan: u64) {
        let steps = {
            let mut plans = self.plans.borrow_mut();
            let index = plans.iter().position(|known| known.id == plan);
            index.map(|index| plans.remove(index).steps)
        };
        // Done outside: nothing to take back, but to refer to.
        if let Some(steps) = steps {
            self.note_done(&steps, &[], 0);
        }
    }

    async fn moved_on(&self, _: &Context) {
        self.memory.borrow_mut().move_on();
    }

    async fn set_locale(&self, _: &Context, locale: String) {
        self.locale.set(Some(Locale::from_tag(&locale)));
    }
}
