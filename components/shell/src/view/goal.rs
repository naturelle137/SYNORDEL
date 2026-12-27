//! The intent overlay: one line for a goal, below it what fits, then the plan
//! and what came of it.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::Effect;
use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::intent::intent::{Choice, Plan, Question, Step, Suggestion};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::ui::*;
use synordel_appkit::{effect_badge, glyph};

use super::stage::Message as Outer;
use super::widgets::solid;
use crate::goal::{Achieved, NAMED, Understanding, is_abridged, runs_at_once};
use crate::shell::Shell;
use crate::texts::Texts;

pub const INPUT: &str = "goal";
const WIDTH: i32 = 640;
const ROW: i32 = 40;
/// Rows below the line without scrolling.
const ROWS: usize = 7;

#[derive(Clone, Default)]
enum Phase {
    #[default]
    Typing,
    Thinking,
    /// Plans to choose from and the chosen one.
    Plans(Rc<Vec<Plan>>, usize),
    Running(Rc<Vec<Plan>>, usize),
    /// Something to read, and the chosen object.
    Answer(Rc<Achieved>, usize),
    /// A goal was not understood; the suggestions say what works.
    Advice(String),
    /// What is unclear, and the candidate chosen.
    Question(Rc<Question>, usize),
    Trouble(String),
}

#[derive(Clone)]
pub enum Message {
    Input(String),
    Suggested(String, Vec<Suggestion>),
    Enter,
    /// Takes the text of the chosen suggestion without running it.
    Accept,
    Take(usize),
    Up,
    Down,
    Back,
    Understood(String, Understanding),
    Run,
    Achieved(Result<Rc<Achieved>, String>),
    Open(usize),
    History(Vec<String>),
    /// Shows or hides the objects of a step, or of all.
    List(Option<usize>),
    Listed(u64, Option<usize>, Vec<String>),
}

pub struct Goal {
    shell: Rc<Shell>,
    text: String,
    /// The goal that was asked about, and what was sent last.
    said: String,
    sent: String,
    focus: Option<ObjectId>,
    suggestions: Rc<Vec<Suggestion>>,
    /// Suggestion chosen with the arrow keys.
    chosen: Option<usize>,
    phase: Phase,
    /// Earlier goals, the newest last, and the one in the line.
    history: Vec<String>,
    at: Option<usize>,
    draft: String,
    /// The objects of the plan shown, by plan and step.
    listed: Option<Listed>,
}

fn wrap(message: Message) -> Outer {
    Outer::Goal(message)
}

impl Goal {
    pub fn new(shell: Rc<Shell>) -> Goal {
        Goal {
            shell,
            text: String::new(),
            said: String::new(),
            sent: String::new(),
            focus: None,
            suggestions: Rc::default(),
            chosen: None,
            phase: Phase::Typing,
            history: Vec::new(),
            at: None,
            draft: String::new(),
            listed: None,
        }
    }

    pub fn read_history(&self) -> Task<Outer> {
        let shell = self.shell.clone();
        Task::perform(async move { shell.read_goals().await }, |goals| {
            wrap(Message::History(goals))
        })
    }

    /// Begins anew, about what the user is looking at.
    pub fn open(&mut self) -> Task<Outer> {
        self.focus = self.shell.state.borrow().focus();
        (self.at, self.chosen) = (None, None);
        self.phase = Phase::Typing;
        self.text.clear();
        self.suggest().and(Task::focus(INPUT))
    }

    /// Nothing of it is left on the hidden layer.
    pub fn close(&mut self) -> Task<Outer> {
        if let Phase::Question(question, _) = &self.phase {
            self.shell.dismiss_question(question.id);
        }
        self.listed = None;
        self.text.clear();
        self.suggestions = Rc::default();
        self.phase = Phase::Typing;
        Task::cancel("suggest").and(Task::cancel("understand"))
    }

    fn suggest(&self) -> Task<Outer> {
        let (shell, text, focus) = (self.shell.clone(), self.text.clone(), self.focus);
        let ask = async move {
            let found = shell.suggestions(&text, focus).await;
            (text, found)
        };
        Task::perform(ask, |(text, found)| wrap(Message::Suggested(text, found))).keyed("suggest")
    }

    fn set_text(&mut self, text: String) -> Task<Outer> {
        self.text = text;
        self.chosen = None;
        self.phase = Phase::Typing;
        self.suggest().and(Task::focus(INPUT))
    }

    fn understand(&mut self, text: String) -> Task<Outer> {
        self.phase = Phase::Thinking;
        self.chosen = None;
        self.said.clone_from(&text);
        self.sent.clone_from(&text);
        let (shell, focus) = (self.shell.clone(), self.focus);
        let ask = async move {
            let found = shell.understand(&text, focus).await;
            (text, found)
        };
        Task::perform(ask, |(text, found)| wrap(Message::Understood(text, found)))
            .keyed("understand")
    }

    /// Answers the question that is shown: with a candidate or with words.
    fn answer(&mut self, choice: Option<usize>) -> Task<Outer> {
        let Phase::Question(question, _) = &self.phase else {
            return Task::none();
        };
        let (id, words) = (question.id, String::from(self.text.trim()));
        let choice = choice.map(|at| at as u32);
        if choice.is_none() && words.is_empty() {
            return Task::none();
        }
        self.phase = Phase::Thinking;
        self.sent.clone_from(&words);
        self.text.clear();
        let shell = self.shell.clone();
        let ask = async move {
            let found = shell.reply(id, choice, &words).await;
            (words, found)
        };
        Task::perform(ask, |(words, found)| {
            wrap(Message::Understood(words, found))
        })
        .keyed("understand")
        .and(Task::focus(INPUT))
    }

    /// Asks for the objects of the chosen plan, or hides them.
    fn list(&mut self, step: Option<usize>) -> Task<Outer> {
        let Phase::Plans(plans, at) = &self.phase else {
            return Task::none();
        };
        let Some(plan) = plans.get(*at) else {
            return Task::none();
        };
        let id = plan.id;
        if let Some((shown, open, _)) = &self.listed
            && (*shown, *open) == (id, step)
        {
            self.listed = None;
            return Task::focus(INPUT);
        }
        self.listed = Some((id, step, Rc::default()));
        let shell = self.shell.clone();
        let ask = async move { shell.step_items(id, step.map(|step| step as u32)).await };
        let done = move |lines| wrap(Message::Listed(id, step, lines));
        Task::perform(ask, done).and(Task::focus(INPUT))
    }

    /// Whether there are objects that the sentence does not name: those of the
    /// first such step, or of the whole plan if it has too many steps to show.
    fn abridged(plan: &Plan) -> Option<Option<usize>> {
        if plan.steps.len() > NAMED {
            return Some(None);
        }
        plan.steps
            .iter()
            .position(|step| is_abridged(&step.arguments))
            .map(Some)
    }

    fn run(&mut self, plans: Rc<Vec<Plan>>, at: usize) -> Task<Outer> {
        let Some(plan) = plans.get(at).cloned() else {
            return Task::none();
        };
        let mut history = core::mem::take(&mut self.history);
        self.shell.remember_goal(&mut history, self.said.trim());
        self.history = history;
        self.phase = Phase::Running(plans, at);
        let shell = self.shell.clone();
        let work = async move {
            let text = plan.understanding.clone();
            let run = shell.carry_out(&plan);
            shell.working(text, run).await.map(Rc::new)
        };
        // Not keyed: a plan that has begun is carried out, whatever happens to
        // this view.
        Task::perform(work, |result| wrap(Message::Achieved(result)))
    }

    fn enter(&mut self) -> Task<Outer> {
        match self.phase.clone() {
            Phase::Typing | Phase::Advice(_) | Phase::Trouble(_) => {
                if let Some(at) = self.chosen {
                    return self.take(at, true);
                }
                let text = String::from(self.text.trim());
                if text.is_empty() {
                    return Task::none();
                }
                self.understand(text)
            }
            // Words come before the candidate that is marked.
            Phase::Question(question, at) => {
                let choice = self.text.trim().is_empty() && !question.choices.is_empty();
                self.answer(choice.then_some(at))
            }
            // What cannot be undone needs more than another Enter.
            Phase::Plans(plans, at) if plans[at].max_effect != Effect::Irreversible => {
                self.run(plans, at)
            }
            Phase::Answer(answer, at) if at < answer.tasks.len() => {
                Task::message(wrap(Message::Open(at)))
            }
            Phase::Answer(answer, at) => match answer.objects.get(at) {
                Some(_) => Task::message(wrap(Message::Open(at))),
                None => Task::message(Outer::CloseGoal),
            },
            _ => Task::none(),
        }
    }

    /// Puts a suggestion into the line; `run` if it is a whole goal.
    fn take(&mut self, at: usize, run: bool) -> Task<Outer> {
        let Some(suggestion) = self.suggestions.get(at) else {
            return Task::none();
        };
        let text = suggestion.completion.clone();
        let is_whole = !text.ends_with(' ') && !text.contains('…');
        if run && is_whole {
            self.text.clone_from(&text);
            return self.understand(text);
        }
        self.set_text(text)
    }

    fn step(&mut self, down: bool) -> Task<Outer> {
        let next = |at: usize, count: usize| match down {
            true => (at + 1).min(count.saturating_sub(1)),
            false => at.saturating_sub(1),
        };
        match &mut self.phase {
            Phase::Plans(plans, at) => *at = next(*at, plans.len()),
            Phase::Question(question, at) => *at = next(*at, question.choices.len()),
            Phase::Answer(answer, at) => {
                *at = next(*at, answer.objects.len().max(answer.tasks.len()));
            }
            Phase::Typing | Phase::Advice(_) | Phase::Trouble(_) => return self.step_line(down),
            _ => {}
        }
        Task::none()
    }

    /// Down goes through the suggestions, up through what was asked before.
    fn step_line(&mut self, down: bool) -> Task<Outer> {
        let count = self.suggestions.len().min(ROWS);
        if let Some(at) = self.at {
            let next = if down { at + 1 } else { at.saturating_sub(1) };
            return match self.history.get(next) {
                Some(goal) => {
                    let goal = goal.clone();
                    self.at = Some(next);
                    self.set_text(goal)
                }
                None => {
                    self.at = None;
                    let draft = core::mem::take(&mut self.draft);
                    self.set_text(draft)
                }
            };
        }
        self.chosen = match (self.chosen, down) {
            (None, true) if count > 0 => Some(0),
            (Some(at), true) => Some((at + 1).min(count - 1)),
            (Some(0), false) => None,
            (Some(at), false) => Some(at - 1),
            (None, false) => {
                let Some(last) = self.history.len().checked_sub(1) else {
                    return Task::none();
                };
                self.draft.clone_from(&self.text);
                self.at = Some(last);
                let goal = self.history[last].clone();
                return self.set_text(goal);
            }
            (None, true) => None,
        };
        Task::none()
    }

    pub fn update(&mut self, message: Message) -> Task<Outer> {
        match message {
            Message::Input(text) => {
                self.at = None;
                self.text = text;
                self.chosen = None;
                // The words are the answer.
                if matches!(self.phase, Phase::Question(..)) {
                    return Task::none();
                }
                self.phase = Phase::Typing;
                return self.suggest().and(Task::cancel("understand"));
            }
            Message::Suggested(text, found) => {
                if text == self.text {
                    self.suggestions = Rc::new(found);
                    let count = self.suggestions.len();
                    self.chosen = self.chosen.filter(|at| *at < count);
                }
            }
            Message::Enter => return self.enter(),
            Message::List(step) => return self.list(step),
            Message::Listed(plan, step, lines) => {
                if let Some((shown, at, listed)) = &mut self.listed
                    && (*shown, *at) == (plan, step)
                {
                    *listed = Rc::new(lines);
                }
            }
            Message::Accept => {
                if matches!(
                    self.phase,
                    Phase::Typing | Phase::Advice(_) | Phase::Trouble(_)
                ) {
                    return self.take(self.chosen.unwrap_or(0), false);
                }
            }
            Message::Take(at) => {
                if matches!(self.phase, Phase::Question(..)) {
                    return self.answer(Some(at));
                }
                if let Phase::Plans(_, chosen) = &mut self.phase {
                    *chosen = at;
                    return Task::focus(INPUT);
                }
                return self.take(at, true).and(Task::focus(INPUT));
            }
            Message::Up => return self.step(false),
            Message::Down => return self.step(true),
            Message::Back => return self.back(),
            Message::Understood(text, found) => {
                if text != self.sent || !matches!(self.phase, Phase::Thinking) {
                    return Task::none();
                }
                match found {
                    Understanding::Plans(plans) => {
                        let plans = Rc::new(plans);
                        if runs_at_once(&plans) {
                            return self.run(plans, 0);
                        }
                        self.phase = Phase::Plans(plans, 0);
                    }
                    Understanding::Question(question) => {
                        self.phase = Phase::Question(question, 0);
                        self.text.clear();
                    }
                    Understanding::Closed => return Task::message(Outer::CloseGoal),
                    Understanding::Advice(reason, suggestions) => {
                        self.phase = Phase::Advice(reason);
                        self.suggestions = Rc::new(suggestions);
                    }
                }
            }
            Message::Run => {
                if let Phase::Plans(plans, at) = self.phase.clone() {
                    return self.run(plans, at);
                }
            }
            Message::Achieved(result) => {
                let shown = matches!(self.phase, Phase::Running(..));
                match result {
                    Ok(done) if shown && done.is_answer() => self.phase = Phase::Answer(done, 0),
                    Ok(done) => {
                        self.shell.report_result(&done);
                        if shown {
                            return Task::message(Outer::CloseGoal);
                        }
                    }
                    Err(problem) if shown => {
                        self.suggestions = Rc::default();
                        self.phase = Phase::Trouble(problem);
                    }
                    Err(problem) => self.shell.problem(problem),
                }
            }
            Message::Open(at) => {
                if let Phase::Answer(answer, _) = &self.phase
                    && let Some(task) = answer.tasks.get(at)
                {
                    let mut arguments = Vec::from([
                        property("note", Value::Object(task.note.id)),
                        property("line", Value::Int(task.line)),
                    ]);
                    let action = match answer.choice {
                        Some(done) => {
                            arguments.push(property("text", Value::Text(task.text.clone())));
                            arguments.push(property("done", Value::Bool(done)));
                            "task.tick"
                        }
                        None => "task.open",
                    };
                    self.shell.act(action, arguments);
                    return Task::message(Outer::CloseGoal);
                }
                if let Phase::Answer(answer, _) = &self.phase
                    && let Some(object) = answer.objects.get(at)
                {
                    self.shell.open_object(object);
                    return Task::message(Outer::CloseGoal);
                }
            }
            Message::History(goals) => {
                // Those of this session are newer.
                let own = core::mem::replace(&mut self.history, goals);
                self.history.extend(own);
            }
        }
        Task::none()
    }

    /// Esc: from the plan back to the line, from there out.
    fn back(&mut self) -> Task<Outer> {
        match self.phase {
            // Ends the question and changes nothing.
            Phase::Question(..) => Task::message(Outer::CloseGoal),
            Phase::Typing | Phase::Running(..) => Task::message(Outer::CloseGoal),
            _ if self.text.is_empty() => Task::message(Outer::CloseGoal),
            _ => {
                self.phase = Phase::Typing;
                self.suggest()
                    .and(Task::focus(INPUT))
                    .and(Task::cancel("understand"))
            }
        }
    }

    // ---- the view -----------------------------------------------------------

    pub fn view(&self, cx: &Cx) -> Element<Outer> {
        let t = Texts::new(cx.locale);
        let name = self.shell.state.borrow().preferences.name.clone();
        let placeholder = match name.is_empty() {
            true => t.goal_placeholder().into(),
            false => t.goal_placeholder_named(&name),
        };
        let line = text_field(self.text.as_str())
            .bare()
            .role(TextRole::Reading)
            .label(t.goal_label())
            .placeholder(placeholder)
            .on_input(|text| wrap(Message::Input(text)))
            .on_submit(wrap(Message::Enter))
            .id(INPUT)
            .autofocus()
            .grow(1);
        let busy = matches!(self.phase, Phase::Thinking | Phase::Running(..));
        let busy = busy.then(|| working().element().width(40));
        let head = row![icon("intent").size(24).tone(Tone::AccentText), line]
            .push_some(busy)
            .gap(12)
            .padding_xy(20, 0)
            .height(56);
        let (body, foot) = match &self.phase {
            Phase::Typing | Phase::Thinking => (self.view_suggestions(), self.keys_typing(&t)),
            Phase::Plans(plans, at) => {
                let foot = self.view_buttons(&plans[*at], &t);
                let listed = self.listed.as_ref();
                (Some(view_plans(plans, *at, listed, cx, &t)), Some(foot))
            }
            Phase::Running(plans, at) => (Some(view_plans(plans, *at, None, cx, &t)), None),
            Phase::Question(question, at) => {
                let mut list = Vec::new();
                if !question.choices.is_empty() {
                    list.push((t.key_enter(), t.keys_take()));
                    list.push(("↑ ↓", t.keys_choose()));
                } else {
                    list.push((t.key_enter(), t.keys_answer()));
                }
                list.push((t.key_escape(), t.keys_cancel()));
                (Some(view_question(question, *at)), Some(keys(&list)))
            }
            Phase::Answer(answer, at) => {
                let close = (t.key_escape(), t.keys_close());
                let does = match answer.choice {
                    Some(true) => t.keys_tick(),
                    _ => t.keys_open(),
                };
                let foot = match answer.objects.is_empty() && answer.tasks.is_empty() {
                    true => keys(&[close]),
                    false => keys(&[(t.key_enter(), does), ("↑ ↓", t.keys_choose()), close]),
                };
                (Some(view_answer(answer, *at, cx)), Some(foot))
            }
            Phase::Advice(reason) | Phase::Trouble(reason) => {
                let sign = match self.phase {
                    Phase::Advice(_) => icon("info").tone(Tone::AccentText),
                    _ => icon("warning").tone(Tone::Warning),
                };
                let line = row![sign, text(reason.as_str()).wrap().element().grow(1),]
                    .gap(16)
                    .align_items(Align::Start)
                    .padding_each(24, 14, 20, 14);
                let more = self.view_suggestions().map(|list| {
                    let heading = text(t.goal_instead())
                        .role(TextRole::SmallLabel)
                        .tone(Tone::TextSecondary);
                    col![heading.padding_each(56, 0, 20, 4), list]
                });
                (
                    Some(col![line].push_some(more).into()),
                    self.keys_typing(&t),
                )
            }
        };
        let body = body.map(|body| col![divider(), body]);
        let foot = foot.map(|foot| col![divider(), foot]);
        let list = match &self.phase {
            Phase::Plans(plans, at) => Self::abridged(&plans[*at]),
            _ => None,
        };
        let mut card = col![head]
            .push_some(body)
            .push_some(foot)
            .width(WIDTH)
            .background(Tone::Surface)
            .border(Tone::LineStrong)
            .cut(Cut::Window)
            .shortcut(Shortcut::key(Key::Up), wrap(Message::Up))
            .shortcut(Shortcut::key(Key::Down), wrap(Message::Down))
            .shortcut(Shortcut::key(Key::Tab), wrap(Message::Accept))
            .shortcut(Shortcut::key(Key::Enter).with_control(), wrap(Message::Run))
            .shortcut(Shortcut::key(Key::Escape), wrap(Message::Back));
        if let Some(step) = list {
            let keys = Shortcut::key(Key::Down).with_control();
            card = card.shortcut(keys, wrap(Message::List(step)));
        }
        solid(card)
    }

    fn view_suggestions(&self) -> Option<Element<Outer>> {
        if self.suggestions.is_empty() {
            return None;
        }
        let rows = self.suggestions.iter().take(ROWS).enumerate();
        let rows = rows.map(|(at, suggestion)| {
            let chosen = self.chosen == Some(at);
            let name = match suggestion.icon.as_str() {
                "" => "intent",
                name => name,
            };
            // The detail gives way first.
            let content = row![
                icon(name).two_tone(),
                text(suggestion.title.as_str()).role(TextRole::Label),
                text(suggestion.detail.as_str())
                    .role(TextRole::Small)
                    .tone(Tone::TextSecondary)
                    .right()
                    .element()
                    .grow(1),
            ]
            .gap(14);
            choice(content.element(), chosen, at)
        });
        Some(column(rows).padding_xy(0, 6))
    }

    fn keys_typing(&self, t: &Texts) -> Option<Element<Outer>> {
        let up = if self.history.is_empty() {
            "↓"
        } else {
            "↑ ↓"
        };
        Some(keys(&[
            (t.key_enter(), t.keys_run()),
            ("Tab", t.keys_accept()),
            (up, t.keys_choose()),
            (t.key_escape(), t.keys_close()),
        ]))
    }

    fn view_buttons(&self, plan: &Plan, t: &Texts) -> Element<Outer> {
        let (run, hint) = match plan.max_effect {
            Effect::Irreversible => (button(t.goal_run_final()).danger(), t.goal_final_hint()),
            _ => (button(t.goal_run()).primary(), t.key_enter()),
        };
        row![
            text(t.goal_proposed(interpreter(&plan.interpreter, t)))
                .role(TextRole::Small)
                .tone(Tone::TextDisabled),
            spacer(),
            row![
                badge(t.key_escape()).plain(),
                button(t.goal_back()).on_press(wrap(Message::Back)),
            ]
            .gap(8),
            row![badge(hint).plain(), run.on_press(wrap(Message::Run))].gap(8),
        ]
        .gap(16)
        .padding_each(20, 10, 14, 10)
    }
}

fn interpreter<'a>(name: &'a str, t: &Texts) -> &'a str {
    match name {
        "rules" => t.goal_rules(),
        other => other,
    }
}

/// A row that can be chosen by keys and by the pointer.
fn choice(content: Element<Outer>, chosen: bool, at: usize) -> Element<Outer> {
    let mark = custom(move |cx| {
        if chosen {
            let (size, half) = (cx.px(5) as f32, cx.size().h as f32 / 2.0);
            let points = [(0.0, half - size), (size, half), (0.0, half + size)];
            cx.polygon(&points, cx.color(Tone::Accent));
        }
    });
    let plane = if chosen {
        Tone::AccentPlane
    } else {
        Tone::Transparent
    };
    let row = row![
        mark.natural_size(8, ROW),
        content.grow(1).padding_each(16, 0, 20, 0)
    ]
    .min_height(ROW)
    .background(plane);
    pressable(row, "", wrap(Message::Take(at)))
}

/// Keys and what they do, at the lower edge.
pub(super) fn keys(list: &[(&str, &str)]) -> Element<Outer> {
    let pairs = list.iter().map(|(key, does)| {
        row![
            badge(*key).plain(),
            text(*does).role(TextRole::Small).tone(Tone::TextSecondary),
        ]
        .gap(6)
        .into()
    });
    row(pairs).gap(16).padding_xy(20, 0).height(36)
}

/// The question and its candidates: name, where and when, first words.
fn view_question(question: &Question, at: usize) -> Element<Outer> {
    let line = row![
        icon("info").tone(Tone::AccentText),
        text(question.text.as_str()).wrap().element().grow(1),
    ]
    .gap(16)
    .align_items(Align::Start)
    .padding_each(24, 14, 20, 10);
    let rows = question
        .choices
        .iter()
        .enumerate()
        .map(|(index, choice)| choice_row(choice, index == at, index));
    col![line, column(rows)].padding_each(0, 0, 0, 6)
}

fn choice_row(candidate: &Choice, chosen: bool, at: usize) -> Element<Outer> {
    let top = row![
        text(candidate.title.as_str()).role(TextRole::Label),
        text(candidate.detail.as_str())
            .role(TextRole::Small)
            .tone(Tone::TextSecondary)
            .right()
            .element()
            .grow(1),
    ]
    .gap(14);
    let preview = (!candidate.preview.is_empty()).then(|| {
        text(candidate.preview.as_str())
            .role(TextRole::Small)
            .tone(Tone::TextSecondary)
    });
    let content = col![top].push_some(preview).padding_xy(0, 6);
    let content = row![icon(&candidate.icon).two_tone(), content.grow(1)].gap(14);
    choice(content.element(), chosen, at)
}

type Listed = (u64, Option<usize>, Rc<Vec<String>>);

fn view_plans(
    plans: &[Plan],
    at: usize,
    listed: Option<&Listed>,
    cx: &Cx,
    t: &Texts,
) -> Element<Outer> {
    if plans.len() > 1 {
        let rows = plans.iter().enumerate().map(|(index, plan)| {
            let content = row![
                // What tells twins apart is at the end of the line.
                text(plan.understanding.as_str())
                    .role(TextRole::Label)
                    .wrap()
                    .element()
                    .grow(1)
                    .padding_xy(0, 8),
                effect_badge(plan.max_effect, cx.locale),
            ]
            .gap(12);
            choice(content.into(), index == at, index)
        });
        let heading = text(t.goal_which())
            .role(TextRole::SmallLabel)
            .tone(Tone::TextSecondary);
        let others = plans.iter().map(|plan| plan.others).max().unwrap_or(0);
        let more = (others > 0).then(|| {
            text(t.goal_others(i64::from(others)))
                .role(TextRole::Small)
                .tone(Tone::TextSecondary)
                .wrap()
                .element()
                .padding_each(24, 6, 20, 2)
        });
        // The plan chosen may stand for more objects than it names.
        let plan = &plans[at];
        let long = plan.steps.len() > NAMED;
        let steps = plan.steps.iter().enumerate();
        let details = steps
            .filter(|(_, step)| !long && is_abridged(&step.arguments))
            .map(|(index, _)| Some(index))
            .chain(long.then_some(None))
            .map(|step| view_listed(plan.id, step, listed, t));
        return col![heading.padding_each(24, 10, 20, 4), column(rows)]
            .push_some(more)
            .push(column(details))
            .padding_each(0, 0, 0, 6);
    }
    let plan = &plans[at];
    let one = plan.steps.len() == 1;
    // A hundred like steps are one sentence.
    let whole = (plan.steps.len() > NAMED).then(|| Step {
        description: plan.understanding.clone(),
        effect: plan.max_effect,
        ..Step::default()
    });
    let shown = match &whole {
        Some(step) => core::slice::from_ref(step),
        None => &plan.steps[..],
    };
    let steps = shown.iter().enumerate().map(|(index, step)| {
        let line = view_step(index + 1, step, one || whole.is_some(), cx);
        let step_of = whole.is_none().then_some(index);
        let more = (whole.is_some() || is_abridged(&step.arguments))
            .then(|| view_listed(plan.id, step_of, listed, t));
        col![line].push_some(more).into()
    });
    // The understanding of several steps is only all of them in one sentence.
    let heading = (!one).then(|| {
        text(t.goal_steps(plan.steps.len() as i64))
            .role(TextRole::SmallLabel)
            .tone(Tone::TextSecondary)
            .padding_each(56, 12, 20, 4)
    });
    let steps = column(steps).gap(2);
    col![]
        .push_some(heading)
        .push(steps)
        .padding_each(0, if one { 10 } else { 0 }, 0, 12)
}

fn view_step(number: usize, step: &Step, one: bool, cx: &Cx) -> Element<Outer> {
    let front: Element<Outer> = match one {
        true => icon("action").two_tone().into(),
        false => text(cx.locale.number(number as i64))
            .role(TextRole::SmallLabel)
            .tone(Tone::TextSecondary)
            .centered()
            .width(16),
    };
    row![
        front,
        text(step.description.as_str()).wrap().element().grow(1),
        effect_badge(step.effect, cx.locale),
    ]
    .gap(18)
    .padding_xy(22, 7)
}

/// The button under a step that names not all of its objects, and the list.
fn view_listed(
    plan: u64,
    step: Option<usize>,
    listed: Option<&Listed>,
    t: &Texts,
) -> Element<Outer> {
    let lines = listed
        .filter(|(shown, at, _)| (*shown, *at) == (plan, step))
        .map(|(_, _, lines)| lines);
    let label = match lines {
        Some(_) => t.goal_hide_objects(),
        None => t.goal_show_objects(),
    };
    let toggle = row![
        button(label)
            .quiet()
            .compact()
            .on_press(wrap(Message::List(step))),
        spacer(),
    ]
    .padding_each(46, 0, 20, 0);
    let list = lines.filter(|lines| !lines.is_empty()).map(|lines| {
        let rows = lines.iter().map(|line| {
            text(line.as_str())
                .role(TextRole::Small)
                .wrap()
                .element()
                .padding_xy(0, 3)
        });
        scroll(column(rows))
            .element()
            .max_height(ROW * 5)
            .padding_each(56, 4, 20, 4)
    });
    col![toggle].push_some(list).into()
}

/// Tasks below the names of their notes.
fn view_tasks(answer: &Achieved, at: usize) -> Element<Outer> {
    let picked = Rc::new(picked_rows(answer));
    // The first row of a note is its name, the one after it its first task.
    let heading = |row: usize, picked: &[usize]| picked.get(row + 1) == picked.get(row);
    let last = picked.iter().rposition(|index| *index == at);
    let chosen = last.unwrap_or(0);
    let tasks = Rc::new(answer.tasks.clone());
    let rows = picked.clone();
    // No `on_select`: a single click takes a row, and the keys are those of
    // the line above.
    let list = list(picked.len(), move |row| {
        let index = rows[row.index];
        let task = &tasks[index];
        let (content, name) = match heading(row.index, &rows) {
            true => (
                row![
                    icon("note").two_tone(),
                    text(task.note.name.as_str())
                        .role(TextRole::Label)
                        .element()
                        .grow(1),
                ]
                .gap(14)
                .padding_xy(24, 0),
                task.note.name.as_str(),
            ),
            false => (
                row![text(task.text.as_str()).element().grow(1)].padding_each(56, 0, 24, 0),
                task.text.as_str(),
            ),
        };
        pressable(content.height(32), name, wrap(Message::Open(index)))
    })
    .row_height(32)
    .label(answer.summary.as_str())
    .selection(&Selection::single(chosen));
    let heading = text(answer.summary.as_str())
        .role(TextRole::SmallLabel)
        .tone(Tone::TextSecondary);
    col![
        heading.padding_each(24, 10, 20, 4),
        list.element().max_height(ROW * 8),
    ]
    .padding_each(0, 0, 0, 6)
}

/// The task each row of [`view_tasks`] stands for; a name of a note stands for
/// its first one.
fn picked_rows(answer: &Achieved) -> Vec<usize> {
    let mut rows = Vec::new();
    for (index, task) in answer.tasks.iter().enumerate() {
        let before = index.checked_sub(1).map(|i| answer.tasks[i].note.id);
        if before != Some(task.note.id) {
            rows.push(index);
        }
        rows.push(index);
    }
    rows
}

fn view_answer(answer: &Achieved, at: usize, cx: &Cx) -> Element<Outer> {
    if !answer.tasks.is_empty() {
        return view_tasks(answer, at);
    }
    let is_list = matches!(answer.value, Value::List(_)) && !answer.objects.is_empty();
    if !is_list {
        // A value is what was asked for, so it comes first and large.
        let large = match &answer.value {
            Value::Text(value) => Some(value.clone()),
            Value::Time(time) => Some(cx.locale.time(*time)),
            _ => None,
        };
        let large = large.map(|value| text(value).role(TextRole::Title).wrap().selectable());
        let tone = match large {
            Some(_) => Tone::TextSecondary,
            None => Tone::Text,
        };
        let line = text(answer.summary.as_str()).tone(tone).wrap().selectable();
        return col![]
            .push_some(large)
            .push(line)
            .gap(4)
            .padding_each(56, 14, 20, 16);
    }
    let rows = answer.objects.iter().enumerate().map(|(index, object)| {
        let row = view_object(object, cx);
        let chosen = index == at;
        let plane = if chosen {
            Tone::AccentPlane
        } else {
            Tone::Transparent
        };
        let row = row.height(ROW).background(plane);
        pressable(row, object.name.as_str(), wrap(Message::Open(index)))
    });
    let heading = text(answer.summary.as_str())
        .role(TextRole::SmallLabel)
        .tone(Tone::TextSecondary);
    col![
        heading.padding_each(24, 10, 20, 4),
        scroll(column(rows)).element().max_height(ROW * 8),
    ]
    .padding_each(0, 0, 0, 6)
}

fn property(name: &str, value: Value) -> Property {
    Property {
        name: name.into(),
        value,
    }
}

fn view_object(object: &ObjectInfo, cx: &Cx) -> Element<Outer> {
    row![
        icon(glyph(&object.kind)).two_tone(),
        text(object.name.as_str())
            .role(TextRole::Label)
            .element()
            .grow(1),
        text(cx.locale.relative(object.modified, cx.now))
            .role(TextRole::Small)
            .tone(Tone::TextSecondary),
    ]
    .gap(14)
    .padding_xy(24, 0)
}
