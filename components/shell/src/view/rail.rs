//! The rail on the left: applications, with a mark for those that run.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::components::components::Info;
use synordel_appkit::contracts::components::components::State as Run;
use synordel_appkit::contracts::compositor::shell_control::Window;
use synordel_appkit::ui::gfx::Rect;
use synordel_appkit::ui::*;

use super::widgets::spot;
use crate::shell::Shell;
use crate::state::{Anchor, Opening, State, number};
use crate::texts::Texts;

/// Always the first one and the last one.
const FIRST: &str = "object-space";
const LAST: &str = "configuration";

pub struct Rail {
    shell: Rc<Shell>,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Press(String),
    New(String),
    Menu(String, Rect),
    Power(Rect),
    Hint(String, Option<Rect>),
}

/// How much of an application there is to see.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Presence {
    No,
    /// Runs, but not in this context.
    Elsewhere,
    Here,
    /// Has the keyboard.
    Focused,
}

fn presence(state: &State, info: &Info) -> Presence {
    let own = |window: &&Window| window.component == info.id;
    let current = state.current.as_ref().map(number);
    let mut windows = state.windows.iter().filter(own);
    if windows.clone().any(|window| window.focused) {
        return Presence::Focused;
    }
    if windows.any(|window| Some(window.context) == current) {
        return Presence::Here;
    }
    match info.instances > 0 || matches!(info.state, Run::Running | Run::Starting) {
        true => Presence::Elsewhere,
        false => Presence::No,
    }
}

/// Applications from the top to the bottom, and the one at the end: those for
/// objects before those for the system, each in the order of the manifest.
pub fn order(components: &[Info]) -> (Vec<&Info>, Option<&Info>) {
    let applications = || components.iter().filter(|info| info.application);
    let mut list: Vec<&Info> = applications().filter(|info| info.id != LAST).collect();
    list.sort_by_key(|info| (info.id != FIRST, info.opens.is_empty()));
    (list, applications().find(|info| info.id == LAST))
}

impl Rail {
    pub fn new(shell: Rc<Shell>) -> Rail {
        Rail { shell }
    }

    fn item(&self, state: &State, info: &Info) -> Element<Message> {
        let presence = presence(state, info);
        let mark = custom(move |cx| {
            let (height, tone) = match presence {
                Presence::No => return,
                Presence::Elsewhere => (8, Tone::LineStrong),
                Presence::Here => (12, Tone::Accent),
                Presence::Focused => (24, Tone::Accent),
            };
            let (area, height) = (cx.area(), cx.px(height));
            let (width, top) = (area.w as f32, (area.h - height) / 2);
            // Cut at 45° like everything else.
            let (top, bottom) = (top as f32, (top + height) as f32);
            let points = [
                (0.0, top),
                (width, top + width),
                (width, bottom - width),
                (0.0, bottom),
            ];
            cx.polygon(&points, cx.color(tone));
        });
        let symbol = icon(&info.icon).size(24).two_tone();
        let id = || info.id.clone();
        let (press, menu, middle, label) = (id(), id(), id(), info.label.clone());
        let button = spot(row![symbol].padding(8), info.label.as_str())
            .on_press(move |_| Message::Press(press.clone()))
            .on_menu(move |r| Message::Menu(menu.clone(), r))
            .on_middle(Message::New(middle))
            .on_hover(move |at| Message::Hint(label.clone(), at));
        row![mark.natural_size(4, 40), button]
            .gap(4)
            .key(info.id.as_str())
    }

    /// Shows an application in this context: starts it, brings it to the front,
    /// goes through its windows, and puts the only one away again.
    fn press(&self, id: &str) {
        let own: Vec<(u64, bool)> = {
            let state = self.shell.state.borrow();
            let current = state.current.as_ref().map(number);
            let here = |w: &&Window| w.component == id && Some(w.context) == current;
            let own = state.windows.iter().filter(here);
            own.map(|w| (w.id, w.focused)).collect()
        };
        match own[..] {
            [(only, true)] => self.shell.minimize_window(only),
            [(_, true), .., (last, _)] => self.shell.focus_window(last),
            _ => self.shell.start(id),
        }
    }
}

impl App for Rail {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        self.shell.watch.follow(Message::Changed)
    }

    fn view(&self, _: &Cx) -> Element<Message> {
        let state = self.shell.state.borrow();
        let t = Texts::new(state.locale);
        let (list, last) = order(&state.components);
        let applications = column(list.into_iter().map(|info| self.item(&state, info))).gap(4);
        let last = last.map(|info| self.item(&state, info));
        let label = t.rail_power();
        let power = spot(row![icon("power").size(24)].padding(8), label)
            .on_press(Message::Power)
            .on_menu(Message::Power)
            .on_hover(move |at| Message::Hint(label.into(), at));
        let end = col![]
            .push_some(last)
            .push(row![custom(|_| ()).natural_size(4, 40), power].gap(4))
            .gap(4);
        let content = col![scroll(applications).element().grow(1), end].padding_xy(0, 8);
        row![content.grow(1), vertical_divider()]
            .align_items(Align::Stretch)
            .into()
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        let shell = &self.shell;
        match message {
            Message::Changed => {}
            Message::Press(id) => {
                shell.change(|state| state.hint = None);
                self.press(&id);
            }
            Message::New(id) => {
                shell.spawn(|shell| async move { shell.launch(&id, None).await });
            }
            Message::Menu(id, r) => shell.open(Opening::Application(id, self.beside(r))),
            Message::Power(r) => shell.open(Opening::Power(self.beside(r))),
            Message::Hint(text, at) => shell.hint(text, at, true),
        }
        Task::none()
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Plane
    }
}

impl Rail {
    /// Place on the screen: the rail begins below the bar.
    fn beside(&self, r: Rect) -> Anchor {
        let scale = self.shell.state.borrow().preferences.scale as i32;
        Anchor::Beside(r.translate(0, super::BAR * scale / 100))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applications_in_their_order() {
        let info = |id: &str, application| Info {
            id: id.into(),
            application,
            ..Info::default()
        };
        let all = [
            info("init", false),
            info("monitor", true),
            info("configuration", true),
            info("console", true),
            info("object-space", true),
            Info {
                opens: ["text/*".into()].into(),
                ..info("note", true)
            },
        ];
        let (list, last) = order(&all);
        let ids: Vec<&str> = list.iter().map(|info| info.id.as_str()).collect();
        assert_eq!(ids, ["object-space", "note", "monitor", "console"]);
        assert_eq!(last.map(|info| info.id.as_str()), Some("configuration"));
    }

    #[test]
    fn marks_of_running_applications() {
        let id = |n| synordel_appkit::contracts::common::ObjectId {
            bytes: [0, 0, 0, n, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
        };
        let mut state = State {
            current: Some(id(1)),
            ..State::default()
        };
        let mut info = Info {
            id: "console".into(),
            ..Info::default()
        };
        assert_eq!(presence(&state, &info), Presence::No);
        info.instances = 1;
        assert_eq!(presence(&state, &info), Presence::Elsewhere);
        let window = |context, focused| Window {
            component: "console".into(),
            context: number(&id(context)),
            focused,
            ..Window::default()
        };
        state.windows = Rc::new([window(2, false)].into());
        assert_eq!(presence(&state, &info), Presence::Elsewhere);
        state.windows = Rc::new([window(2, false), window(1, false)].into());
        assert_eq!(presence(&state, &info), Presence::Here);
        state.windows = Rc::new([window(1, true)].into());
        assert_eq!(presence(&state, &info), Presence::Focused);
    }
}
