//! The layer above everything: at most one thing at a time is open on it. It
//! covers the whole screen, so a press beside an open thing closes it.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::Effect;
use synordel_appkit::contracts::actions::consent::Request;
use synordel_appkit::contracts::common::Property;
use synordel_appkit::contracts::storage::{ObjectInfo, ObjectStore, Query};
use synordel_appkit::ui::gfx::brand;
use synordel_appkit::ui::*;
use synordel_appkit::{ActionPrompt, LayerHandle, PromptInput};
use synordel_rt::info;

use super::goal::{self, Goal};
use super::overview::{self, Overview};
use super::plane;
use super::popover::{self, Kind, Popover};
use super::widgets::{raised, solid};
use crate::contexts::KIND as CONTEXT;
use crate::goal::is_abridged;
use crate::shell::Shell;
use crate::state::{Anchor, Opening, State};
use crate::texts::Texts;

/// Objects offered as an answer to a question.
const CHOICES: u32 = 200;
/// Where the intent overlay begins, in per cent of the height.
const GOAL_AT: i32 = 22;
const GREETING_AT: i32 = 20;

enum Mode {
    Nothing,
    Goal,
    Overview,
    Popover(Popover),
    /// Questions of an action. The arguments it already has, for an object.
    Prompt(ActionPrompt),
    Consent(Request),
    End {
        reboot: bool,
    },
    Greeting,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Close,
    /// The goal is reached or given up. What it may have opened stays.
    CloseGoal,
    Open(Opening),
    Goal(goal::Message),
    Overview(overview::Message),
    Popover(popover::Message),
    /// Chosen in the menu of the plane.
    Plane(plane::Message),
    Prompt(PromptInput),
    Objects(usize, Vec<ObjectInfo>),
    Run,
    Answer(u64, bool),
    /// Shows or hides the objects a request is about.
    ListRequest(u64),
    RequestListed(u64, Vec<String>),
    End(bool),
    Greeted(bool),
}

pub struct Stage {
    shell: Rc<Shell>,
    layer: LayerHandle,
    mode: Mode,
    goal: Goal,
    overview: Overview,
    /// Requests the user has seen; they do not open again by themselves.
    seen: BTreeSet<u64>,
    /// The objects of the request shown, by its id.
    listed: Option<(u64, Vec<String>)>,
}

impl Stage {
    pub fn new(shell: Rc<Shell>, layer: LayerHandle) -> Stage {
        Stage {
            goal: Goal::new(shell.clone()),
            overview: Overview::new(shell.clone()),
            shell,
            layer,
            mode: Mode::Nothing,
            seen: BTreeSet::new(),
            listed: None,
        }
    }

    fn is_open(&self) -> bool {
        !matches!(self.mode, Mode::Nothing)
    }

    /// Shows or hides the layer. `open` is written to the log once the layer
    /// is up and has the keyboard: boot scripts wait for it before they answer.
    fn show(&self, visible: bool, open: Option<String>) -> Task<Message> {
        if self.shell.state.borrow().open != visible {
            self.shell.change(|state| state.open = visible);
        }
        let layer = self.layer.clone();
        // In the order they are asked for.
        Task::run(move |_| async move {
            layer.set_visible(visible).await;
            if let Some(line) = open {
                info!("{line}");
            }
        })
        .keyed("layer")
    }

    /// Gives up what is open now.
    fn leave(&mut self) -> Task<Message> {
        match core::mem::replace(&mut self.mode, Mode::Nothing) {
            Mode::Goal => self.goal.close(),
            Mode::Overview => self.overview.close(),
            _ => Task::none(),
        }
    }

    fn close(&mut self) -> Task<Message> {
        if !self.is_open() {
            return Task::none();
        }
        let left = self.leave();
        // A question of somebody else that came in the meantime.
        let next = {
            let state = self.shell.state.borrow();
            let new = |request: &&Request| !self.seen.contains(&request.id);
            state.requests.iter().find(new).cloned()
        };
        match next {
            Some(request) => left.and(self.open(Opening::Consent(request))),
            None => left.and(self.show(false, None)),
        }
    }

    fn popover(&mut self, kind: Kind, anchor: Anchor) -> Task<Message> {
        let popover = Popover { kind, anchor };
        let task = popover.open(&self.shell);
        self.mode = Mode::Popover(popover);
        task
    }

    fn open(&mut self, opening: Opening) -> Task<Message> {
        match &opening {
            Opening::Choose => {
                return match self.mode {
                    Mode::Overview => self.overview.choose(),
                    _ => Task::none(),
                };
            }
            Opening::Step(forward) => {
                return match self.mode {
                    Mode::Overview => self.overview.step_window(*forward),
                    _ => Task::none(),
                };
            }
            // The same key again closes it.
            Opening::Goal if matches!(self.mode, Mode::Goal) => return self.close(),
            Opening::Overview if matches!(self.mode, Mode::Overview) => return self.close(),
            // It waits until the user is done with something else.
            Opening::Consent(_) | Opening::Greeting if self.is_open() => return Task::none(),
            _ => {}
        }
        let left = self.leave();
        // What asks before something happens is reported, and the menu that
        // leads there.
        let report = match &opening {
            Opening::Consent(request) => Some(format!(
                "synordel: consent dialog open for {}",
                request.action
            )),
            Opening::Power(_) => Some(String::from("synordel: power menu open")),
            Opening::End { .. } => Some(String::from("synordel: end dialog open")),
            _ => None,
        };
        let task = match opening {
            Opening::Goal => {
                self.mode = Mode::Goal;
                self.goal.open()
            }
            Opening::Overview => {
                self.mode = Mode::Overview;
                self.overview.open()
            }
            Opening::ContextMenu(id, at) => self.popover(Kind::Context(id), at),
            Opening::Plane(at) => self.popover(Kind::Plane, at),
            Opening::NewContext(at) => self.popover(Kind::Name(None, String::new()), at),
            Opening::Rename(id, name, at) => self.popover(Kind::Name(Some(id), name), at),
            Opening::Application(id, at) => self.popover(Kind::Application(id), at),
            Opening::Power(at) => self.popover(Kind::Power, at),
            Opening::Calendar(at) => self.popover(Kind::Calendar(0), at),
            Opening::Activity(at) => self.popover(Kind::Activity(None), at),
            Opening::Keymap(at) => self.popover(Kind::Keymap, at),
            Opening::Network(at) => self.popover(Kind::Network, at),
            Opening::Sound(at) => self.popover(Kind::Sound, at),
            Opening::Prompt(action, object) => {
                let prompt = ActionPrompt::new(&action, object.as_deref());
                let task = self.ask_for_objects(&prompt);
                self.mode = Mode::Prompt(prompt);
                task
            }
            Opening::Consent(request) => {
                self.seen.insert(request.id);
                self.mode = Mode::Consent(request);
                Task::none()
            }
            Opening::End { reboot } => {
                self.mode = Mode::End { reboot };
                Task::none()
            }
            Opening::Greeting => {
                self.mode = Mode::Greeting;
                Task::none()
            }
            Opening::Step(_) | Opening::Choose => Task::none(),
        };
        left.and(self.show(true, report)).and(task)
    }

    /// Objects to choose from, for the questions that need some.
    fn ask_for_objects(&self, prompt: &ActionPrompt) -> Task<Message> {
        let wanted = prompt.wanted_objects().map(|(index, kinds)| {
            let query = Query {
                kinds: kinds.to_vec(),
                limit: CHOICES,
                ..Query::default()
            };
            let storage = self.shell.links.storage.clone();
            let read = async move {
                let read = |store: <ObjectStore as synordel_idl::Contract>::Client| {
                    let query = query.clone();
                    async move { store.query(&query).await }
                };
                let mut found = storage.call(read).await.unwrap_or_default();
                // The system's own objects are nobody's answer.
                found.retain(|object| {
                    !object.kind.starts_with("system/")
                        || object.kind == crate::contexts::COLLECTION
                        || object.kind == CONTEXT
                });
                found
            };
            Task::perform(read, move |found| Message::Objects(index, found))
        });
        Task::batch(wanted)
    }

    fn run_prompt(&mut self, cx: &Cx) -> Task<Message> {
        let Mode::Prompt(prompt) = &self.mode else {
            return Task::none();
        };
        let Some(arguments) = prompt.arguments(cx) else {
            return Task::none();
        };
        let action = &prompt.action;
        let arguments: Vec<Property> = arguments;
        match action.effect {
            Effect::Irreversible => self.shell.act_with_consent(&action.id, arguments),
            _ => self.shell.choose_action(&action.id, arguments, None),
        }
        self.close()
    }
}

impl App for Stage {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.shell
            .watch
            .follow(Message::Changed)
            .and(self.goal.read_history())
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let state = self.shell.state.borrow();
        match &self.mode {
            Mode::Nothing => spacer(),
            Mode::Goal => raised(self.goal.view(cx), GOAL_AT, Message::Close).key("goal"),
            Mode::Overview => {
                drop(state);
                self.overview.view(cx).key("overview")
            }
            Mode::Popover(popover) => popover.view(&state, cx).key("popover"),
            Mode::Prompt(prompt) => {
                let view = prompt.view(cx, Message::Prompt, Message::Run, Message::Close);
                stack![view].element().key("prompt")
            }
            Mode::Consent(request) => {
                let listed = self
                    .listed
                    .as_ref()
                    .filter(|(shown, _)| *shown == request.id)
                    .map(|(_, lines)| lines.as_slice());
                view_consent(request, listed, &state, cx, &t).key("consent")
            }
            Mode::End { reboot } => view_end(*reboot, &state, &t).key("end"),
            Mode::Greeting => {
                raised(view_greeting(&t), GREETING_AT, Message::Greeted(false)).key("greeting")
            }
        }
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        match message {
            Message::Changed => {
                let openings: Vec<Opening> = {
                    let mut state = self.shell.state.borrow_mut();
                    state.openings.drain(..).collect()
                };
                let mut task = Task::none();
                for opening in openings {
                    task = task.and(self.open(opening));
                }
                // Answered at another place.
                if let Mode::Consent(request) = &self.mode {
                    let id = request.id;
                    let state = self.shell.state.borrow();
                    let open = state.requests.iter().any(|request| request.id == id);
                    drop(state);
                    if !open {
                        task = task.and(self.close());
                    }
                }
                return task;
            }
            Message::Close => return self.close(),
            Message::CloseGoal => {
                if matches!(self.mode, Mode::Goal) {
                    return self.close();
                }
            }
            Message::Open(opening) => return self.open(opening),
            Message::Goal(message) if matches!(self.mode, Mode::Goal) => {
                return self.goal.update(message);
            }
            // The end of a plan and the history come at any time.
            Message::Goal(message @ (goal::Message::Achieved(_) | goal::Message::History(_))) => {
                return self.goal.update(message);
            }
            Message::Overview(message) if matches!(self.mode, Mode::Overview) => {
                return self.overview.update(message);
            }
            Message::Popover(message) => {
                if let Mode::Popover(popover) = &mut self.mode {
                    let shell = self.shell.clone();
                    return popover.update(message, &shell);
                }
            }
            Message::Plane(message) => {
                // The next thing may open at once.
                let closed = self.close();
                self.shell.change(|state| state.commands.push(message));
                return closed;
            }
            Message::Prompt(input) => {
                if let Mode::Prompt(prompt) = &mut self.mode {
                    prompt.input(input);
                }
            }
            Message::Objects(index, objects) => {
                if let Mode::Prompt(prompt) = &mut self.mode {
                    prompt.set_objects(index, objects);
                }
            }
            Message::Run => return self.run_prompt(cx),
            Message::ListRequest(id) => {
                if self.listed.as_ref().is_some_and(|(shown, _)| *shown == id) {
                    self.listed = None;
                } else {
                    self.listed = Some((id, Vec::new()));
                    let shell = self.shell.clone();
                    let ask = async move { shell.request_items(id).await };
                    let done = move |lines| Message::RequestListed(id, lines);
                    return Task::perform(ask, done);
                }
            }
            Message::RequestListed(id, lines) => {
                if let Some((shown, listed)) = &mut self.listed
                    && *shown == id
                {
                    *listed = lines;
                }
            }
            Message::Answer(id, allow) => {
                self.shell.answer_request(id, allow);
                return self.close();
            }
            Message::End(reboot) => {
                let action = if reboot {
                    "system.restart"
                } else {
                    "system.shutdown"
                };
                self.shell.act_with_consent(action, Vec::new());
                return self.close();
            }
            Message::Greeted(tries) => {
                return match tries {
                    true => self.open(Opening::Goal),
                    false => self.close(),
                };
            }
            Message::Goal(_) | Message::Overview(_) => {}
        }
        Task::none()
    }

    /// Alt+F4.
    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        self.close()
    }

    fn background(&self) -> Tone {
        Tone::Transparent
    }
}

/// Somebody else wants to do something that cannot be undone. The first
/// button is the one that does no harm.
fn view_consent(
    request: &Request,
    listed: Option<&[String]>,
    state: &State,
    cx: &Cx,
    t: &Texts,
) -> Element<Message> {
    let label = state
        .component(&request.holder)
        .map(|info| info.label.as_str());
    let holder = label.unwrap_or(&request.holder);
    let id = request.id;
    let what = row![
        icon("action").two_tone(),
        text(request.preview.as_str())
            .role(TextRole::Label)
            .wrap()
            .element()
            .grow(1),
    ]
    .gap(12)
    .padding(12)
    .card();
    // A button of the dialog, after the one that refuses: that one stays the
    // first, which Enter presses.
    let toggle = is_abridged(&request.arguments).then(|| {
        let label = match listed {
            Some(_) => t.goal_hide_objects(),
            None => t.goal_show_objects(),
        };
        button(label).quiet().on_press(Message::ListRequest(id))
    });
    let list = listed.filter(|lines| !lines.is_empty()).map(|lines| {
        let rows = lines.iter().map(|line| {
            text(line.as_str())
                .role(TextRole::Small)
                .wrap()
                .element()
                .padding_xy(0, 3)
        });
        scroll(column(rows)).element().max_height(200)
    });
    let mut view = dialog(t.consent_title(holder))
        .icon("warning", Tone::Warning)
        .content(what);
    if let Some(list) = list {
        view = view.content(list);
    }
    let mut view = view
        .content(text(t.consent_text()).tone(Tone::TextSecondary).wrap())
        .content(synordel_appkit::effect_badge(Effect::Irreversible, cx.locale).align(Align::Start))
        .cancel(t.consent_refuse(), Message::Answer(id, false));
    if let Some(toggle) = toggle {
        view = view.action(toggle);
    }
    let view: Element<Message> = view
        .action(
            button(t.consent_allow())
                .danger()
                .on_press(Message::Answer(id, true)),
        )
        .width(460)
        .into();
    stack![view].into()
}

fn view_end(reboot: bool, state: &State, t: &Texts) -> Element<Message> {
    let (title, does, name) = match reboot {
        true => (t.end_restart(), t.end_restart_do(), "restart"),
        false => (t.end_off(), t.end_off_do(), "power"),
    };
    let text = match state.is_volatile() {
        true => t.end_volatile(),
        false => t.end_text(),
    };
    let view: Element<Message> = dialog(title)
        .icon(name, Tone::AccentText)
        .text(text)
        .cancel(t.end_cancel(), Message::Close)
        .action(
            button(does)
                .primary()
                .on_press(Message::End(reboot))
                .autofocus(),
        )
        .into();
    stack![view].into()
}

/// The first thing a new user sees: three facts, and one key to go on.
fn view_greeting(t: &Texts) -> Element<Message> {
    let mark = custom(|cx| {
        let height = cx.size().h;
        cx.outline(&brand::MARK, 0, 0, height, cx.color(Tone::Accent));
    });
    let head = row![
        mark.natural_size(36, 36),
        col![
            text(t.greeting_title()).role(TextRole::Title),
            text(t.greeting_subtitle()).tone(Tone::TextSecondary),
        ]
        .gap(2),
    ]
    .gap(16);
    let point = |name: &str, title: &str, words: String| {
        row![
            icon(name).size(24).two_tone(),
            col![
                text(title).role(TextRole::Label),
                text(words).tone(Tone::TextSecondary).wrap(),
            ]
            .gap(2)
            .element()
            .grow(1),
        ]
        .gap(20)
        .align_items(Align::Start)
    };
    let points = col![
        point(
            "object",
            t.greeting_objects(),
            t.greeting_objects_text().into()
        ),
        point(
            "intent",
            t.greeting_goal(),
            t.greeting_goal_text(t.key_goal())
        ),
        point("version", t.greeting_safe(), t.greeting_safe_text().into()),
    ]
    .gap(18);
    let buttons = row![
        spacer(),
        button(t.greeting_try())
            .icon("intent")
            .on_press(Message::Greeted(true)),
        button(t.greeting_start())
            .primary()
            .on_press(Message::Greeted(false))
            .autofocus(),
    ]
    .gap(8);
    let card = col![head, divider(), points, buttons]
        .gap(22)
        .padding(28)
        .width(520)
        .background(Tone::Surface)
        .border(Tone::LineStrong)
        .cut(Cut::Window)
        .shortcut(Shortcut::key(Key::Escape), Message::Greeted(false));
    solid(card)
}
