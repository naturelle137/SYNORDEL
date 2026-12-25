//! Small things that open beside what they belong to: menus, names, the
//! month, the log.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::actions::AuditEntry;
use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::ui::*;

use super::stage::Message as Outer;
use super::widgets::{anchored, solid};
use super::{activity, bar, calendar, plane, volume};
use crate::health::MONITOR;
use crate::offers::{CLOSE, CREATE, context_argument, object_argument};
use crate::shell::Shell;
use crate::state::{Anchor, Opening, State, Undo};
use crate::texts::Texts;

pub const NAME: &str = "name";
const RENAME: &str = "object.rename";

#[derive(Clone)]
pub enum Kind {
    Context(ObjectId),
    /// For what is selected on the plane.
    Plane,
    /// A name for a new context, or a new one for an object.
    Name(Option<ObjectId>, String),
    Application(String),
    Power,
    Calendar(i32),
    Activity(Option<Rc<Vec<AuditEntry>>>),
    Keymap,
    /// The connection.
    Network,
    Sound,
}

pub struct Popover {
    pub kind: Kind,
    pub anchor: Anchor,
}

#[derive(Clone)]
pub enum Message {
    Name(String),
    Named,
    Month(i32),
    Minute,
    Log(Option<Rc<Vec<AuditEntry>>>),
    Undo(u64),
    Rename(ObjectId),
    CloseContext(ObjectId),
    /// To the left or right among the tabs.
    Shift(ObjectId, bool),
    Focus(u64),
    Start(String),
    New(String),
    CloseAll(String),
    Keymap(&'static str),
    Volume(u32),
    Muted(bool),
    SoundSettings,
    NetworkSettings,
}

fn next_minute() -> Task<Outer> {
    let wait = super::bar::next_minute(synordel_rt::time::unix_time());
    Task::after(wait, send(Message::Minute)).keyed("popover-clock")
}

fn send(message: Message) -> Outer {
    Outer::Popover(message)
}

impl Popover {
    /// What to do when it opens.
    pub fn open(&self, shell: &Rc<Shell>) -> Task<Outer> {
        match self.kind {
            Kind::Activity(_) => read_log(shell),
            Kind::Name(..) => Task::focus(NAME),
            Kind::Calendar(_) => next_minute(),
            _ => Task::none(),
        }
    }

    pub fn update(&mut self, message: Message, shell: &Rc<Shell>) -> Task<Outer> {
        let close = || Task::message(Outer::Close);
        match (message, &mut self.kind) {
            (Message::Name(text), Kind::Name(_, name)) => {
                *name = text;
                return Task::none();
            }
            (Message::Named, Kind::Name(object, name)) => {
                let name = String::from(name.trim());
                let argument = Property {
                    name: "name".into(),
                    value: Value::Text(name.clone()),
                };
                match object {
                    // Without a name it gets one.
                    None => {
                        let given = (!name.is_empty()).then_some(argument);
                        shell.act(CREATE, given.into_iter().collect());
                    }
                    Some(_) if name.is_empty() => return Task::none(),
                    Some(id) => {
                        shell.act(RENAME, [object_argument(&[*id]), argument].into());
                    }
                }
            }
            (Message::Month(shift), Kind::Calendar(shown)) => {
                *shown = shift;
                return Task::none();
            }
            // The time in it goes on.
            (Message::Minute, Kind::Calendar(_)) => return next_minute(),
            (Message::Minute, _) => return Task::none(),
            (Message::Log(log), Kind::Activity(shown)) => {
                *shown = log;
                return Task::none();
            }
            (Message::Undo(token), _) => {
                shell.undo(Undo::Action(token));
                return close();
            }
            (Message::Rename(id), _) => {
                let name = {
                    let state = shell.state.borrow();
                    state.context(id).map(|context| context.name.clone())
                };
                self.kind = Kind::Name(Some(id), name.unwrap_or_default());
                return Task::focus(NAME);
            }
            (Message::CloseContext(id), _) => {
                shell.act(CLOSE, [context_argument(id)].into());
            }
            (Message::Shift(id, right), _) => {
                let at = {
                    let state = shell.state.borrow();
                    state.contexts.iter().position(|context| context.id == id)
                };
                if let Some(at) = at {
                    let to = if right { at + 1 } else { at.saturating_sub(1) };
                    shell.reorder(id, to);
                }
            }
            (Message::Focus(id), _) => shell.focus_window(id),
            (Message::Start(id), _) => shell.start(&id),
            (Message::New(id), _) => {
                shell.spawn(|shell| async move { shell.launch(&id, None).await });
            }
            (Message::CloseAll(id), _) => {
                let windows = shell.state.borrow().windows.clone();
                for window in windows.iter().filter(|window| window.component == id) {
                    shell.close_window(window.id);
                }
            }
            // The slider and the switch stay open.
            (Message::Volume(volume), _) => {
                shell.set_volume(volume);
                return Task::none();
            }
            (Message::Muted(muted), _) => {
                shell.set_muted(muted);
                return Task::none();
            }
            (Message::SoundSettings, _) => shell.start("configuration"),
            (Message::Keymap(keymap), _) => {
                shell.set("input.keymap", Value::Text(keymap.into()));
            }
            (Message::NetworkSettings, _) => shell.open_network_settings(),
            _ => {}
        }
        close()
    }

    pub fn view(&self, state: &State, cx: &Cx) -> Element<Outer> {
        let t = Texts::new(cx.locale);
        let content = match &self.kind {
            Kind::Context(id) => context_menu(*id, state, &t),
            Kind::Plane => plane::menu(state, &t)
                .map(&Outer::Plane)
                .embedded()
                .into_element(),
            Kind::Name(object, name) => name_card(object.is_some(), name, &t),
            Kind::Application(id) => application_menu(id, state, &t),
            Kind::Power => Menu::new()
                .item(
                    t.power_restart(),
                    Outer::Open(Opening::End { reboot: true }),
                )
                .icon("restart")
                .item(t.power_off(), Outer::Open(Opening::End { reboot: false }))
                .icon("power")
                .embedded()
                .into_element(),
            Kind::Calendar(shift) => plate(calendar::view(*shift, cx)),
            Kind::Activity(log) => plate(activity::view(log, state, cx)),
            Kind::Sound => plate(volume::card(state, &t, send)),
            Kind::Keymap => {
                let current = state.preferences.keymap.as_str();
                Menu::new()
                    .heading(t.keymap_title())
                    .item(t.keymap_de(), send(Message::Keymap("de")))
                    .checked(current == "de")
                    .item(t.keymap_us(), send(Message::Keymap("us")))
                    .checked(current == "us")
                    .embedded()
                    .into_element()
            }
            Kind::Network => plate(network_card(state, &t)),
        };
        anchored(content, self.anchor, Outer::Close)
            .shortcut(Shortcut::key(Key::Escape), Outer::Close)
    }
}

pub fn read_log(shell: &Rc<Shell>) -> Task<Outer> {
    let shell = shell.clone();
    Task::perform(async move { activity::read(&shell).await }, |log| {
        send(Message::Log(Some(Rc::new(log.unwrap_or_default()))))
    })
    .keyed("log")
}

/// Turns a menu into an element that takes the keyboard.
trait IntoElement {
    fn into_element(self) -> Element<Outer>;
}

impl IntoElement for Menu<Outer> {
    fn into_element(self) -> Element<Outer> {
        menu::element(self).autofocus()
    }
}

fn plate(content: Element<Outer>) -> Element<Outer> {
    let plate = row![content]
        .background(Tone::Surface)
        .border(Tone::LineStrong)
        .cut(Cut::Control);
    solid(plate)
}

fn network_card(state: &State, t: &Texts) -> Element<Outer> {
    let line = |label: &'static str, value: String| -> Element<Outer> {
        row![
            text(label).secondary().width(112),
            text(value).element().grow(1),
        ]
        .gap(12)
        .into()
    };
    let mut lines = Vec::new();
    if let Some(network) = &state.network {
        lines.push(line(
            t.network_state(),
            bar::link_word(network.link, t).into(),
        ));
        if !network.address.is_empty() {
            lines.push(line(t.network_address(), network.address.clone()));
        }
    }
    let time = bar::time_word(state.time.as_ref(), t);
    lines.push(line(t.network_time(), time.into()));
    let open = button(t.network_open())
        .icon("configuration")
        .on_press(send(Message::NetworkSettings));
    col![
        text(t.bar_network()).role(TextRole::Heading),
        col![].extend(lines).gap(4),
        row![spacer(), open.autofocus()],
    ]
    .gap(12)
    .padding(16)
    .width(360)
}

fn context_menu(id: ObjectId, state: &State, t: &Texts) -> Element<Outer> {
    let count = state.contexts.len();
    let at = state.contexts.iter().position(|context| context.id == id);
    let at = at.unwrap_or(0);
    Menu::new()
        .item(t.menu_rename(), send(Message::Rename(id)))
        .icon("edit")
        .item(t.menu_left(), send(Message::Shift(id, false)))
        .icon("arrow-left")
        .enabled(at > 0)
        .item(t.menu_right(), send(Message::Shift(id, true)))
        .icon("arrow-right")
        .enabled(at + 1 < count)
        .separator()
        .item(t.menu_close_context(), send(Message::CloseContext(id)))
        .icon("close")
        .enabled(count > 1)
        .embedded()
        .into_element()
}

fn application_menu(id: &str, state: &State, t: &Texts) -> Element<Outer> {
    let info = state.component(id);
    let label = info.map_or(id, |info| info.label.as_str());
    let mut menu = Menu::new().heading(label);
    let windows: Vec<_> = state.windows.iter().filter(|w| w.component == id).collect();
    for window in &windows {
        let context = state.contexts.iter().find(|c| c.number() == window.context);
        let mut title = window.title.clone();
        // Which one is meant shows only the place.
        if let Some(context) = context.filter(|c| Some(c.id) != state.current) {
            title.push_str(" · ");
            title.push_str(&context.name);
        }
        menu = menu
            .item(title, send(Message::Focus(window.id)))
            .icon("view");
    }
    if windows.is_empty() {
        menu = menu
            .item(t.application_start(), send(Message::Start(id.into())))
            .icon("play");
    } else {
        menu = menu
            .separator()
            .item(t.application_new(), send(Message::New(id.into())))
            .icon("plus")
            .item(t.application_close(), send(Message::CloseAll(id.into())))
            .icon("close");
    }
    if id != MONITOR && state.component(MONITOR).is_some() {
        menu = menu
            .separator()
            .item(
                t.application_details(),
                send(Message::Start(MONITOR.into())),
            )
            .icon("cpu");
    }
    menu.embedded().into_element()
}

fn name_card(renames: bool, name: &str, t: &Texts) -> Element<Outer> {
    let (title, does) = match renames {
        true => (t.name_change(), t.name_rename()),
        false => (t.context_new(), t.name_create()),
    };
    let line = text_field(name)
        .label(title)
        .placeholder(t.name_placeholder())
        .on_input(|text| send(Message::Name(text)))
        .on_submit(send(Message::Named))
        .select_on_focus()
        .id(NAME)
        .autofocus()
        .width(240);
    let mut create = button(does).primary();
    if !renames || !name.trim().is_empty() {
        create = create.on_press(send(Message::Named));
    }
    let content = col![
        text(title)
            .role(TextRole::SmallLabel)
            .tone(Tone::TextSecondary),
        row![line, create].gap(8),
    ];
    plate(content.gap(8).padding(12))
}
