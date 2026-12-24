//! All views of all contexts, with live pictures. Each context is a lane; a
//! view goes to another one by its menu.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_appkit::contracts::common::{ObjectId, Size as Pixels};
use synordel_appkit::contracts::compositor::shell_control::{Client as Compositor, Window};
use synordel_appkit::ui::gfx::Image;
use synordel_appkit::ui::*;
use synordel_rt::Access;

use super::goal::keys;
use super::key;
use super::stage::Message as Outer;
use crate::shell::Shell;
use crate::state::{Opening, State};
use crate::texts::Texts;

/// Largest and smallest height of a picture, logical pixels.
const HEIGHTS: (i32, i32) = (180, 96);
/// Everything of a lane but the pictures, and of the overview but the lanes.
const LANE: i32 = 116;
const AROUND: i32 = 150;
const CHOSEN: &str = "chosen";
/// How often pictures are taken again while the overview is open.
const FRESH: Duration = Duration::from_millis(700);

#[derive(Clone)]
pub enum Message {
    Picture(u64, Picture),
    Refresh,
    Focus(u64),
    Close(u64),
    Move(u64, ObjectId),
    Context(ObjectId),
    NewContext,
    Left,
    Right,
    Up,
    Down,
    Enter,
}

pub struct Overview {
    shell: Rc<Shell>,
    pictures: BTreeMap<u64, Picture>,
    chosen: Option<u64>,
}

fn wrap(message: Message) -> Outer {
    Outer::Overview(message)
}

/// Logical size of the pictures: as large as possible while all lanes are in
/// view.
fn picture_size(state: &State, height: i32) -> (i32, i32) {
    let is_full = |c: &&alloc::rc::Rc<crate::state::Context>| !lane(state, c.number()).is_empty();
    let full = state.contexts.iter().filter(is_full).count() as i32;
    let empty = state.contexts.len() as i32 - full;
    let room = (height - AROUND - empty * 80) / full.max(1) - LANE;
    let height = room.clamp(HEIGHTS.1, HEIGHTS.0) / 4 * 4;
    (height * 27 / 16, height)
}

/// Windows of a context, the topmost first.
fn lane(state: &State, context: u32) -> Vec<&Window> {
    let own = state.windows.iter().filter(|w| w.context == context);
    own.collect()
}

impl Overview {
    pub fn new(shell: Rc<Shell>) -> Overview {
        Overview {
            shell,
            pictures: BTreeMap::new(),
            chosen: None,
        }
    }

    pub fn open(&mut self) -> Task<Outer> {
        self.chosen = {
            let state = self.shell.state.borrow();
            let current = state.current().map(|context| context.number());
            let first = state.windows.iter().find(|w| Some(w.context) == current);
            state.focused().or(first).map(|window| window.id)
        };
        self.show_chosen().and(self.refresh())
    }

    pub fn close(&mut self) -> Task<Outer> {
        self.pictures.clear();
        Task::cancel("pictures")
    }

    /// Takes pictures of all windows, one after the other.
    fn refresh(&self) -> Task<Outer> {
        let shell = self.shell.clone();
        Task::run(move |sender| async move {
            let scale = shell.state.borrow().preferences.scale;
            let (width, height) = {
                let state = shell.state.borrow();
                picture_size(&state, state.plane.1 + super::BAR)
            };
            let limit = Pixels {
                width: width as u32 * scale / 100,
                height: height as u32 * scale / 100,
            };
            let windows = shell.state.borrow().windows.clone();
            for window in windows.iter() {
                if let Some(picture) = picture(&shell, window.id, limit).await {
                    sender.send(wrap(Message::Picture(window.id, picture)));
                }
            }
            synordel_rt::time::sleep(FRESH).await;
            sender.send(wrap(Message::Refresh));
        })
        .keyed("pictures")
    }

    /// The chosen card is in view and has the keyboard.
    fn show_chosen(&self) -> Task<Outer> {
        Task::focus(CHOSEN)
    }

    fn step(&mut self, forward: bool) {
        let all: Vec<u64> = {
            let state = self.shell.state.borrow();
            let lanes = state.contexts.iter();
            lanes
                .flat_map(|context| lane(&state, context.number()))
                .map(|window| window.id)
                .collect()
        };
        let count = all.len();
        if count == 0 {
            return;
        }
        let at = all.iter().position(|id| Some(*id) == self.chosen);
        let next = match (at, forward) {
            (None, _) => 0,
            (Some(at), true) => (at + 1) % count,
            (Some(at), false) => (at + count - 1) % count,
        };
        self.chosen = Some(all[next]);
    }

    /// To the lane above or below, about as far to the right.
    fn leap(&mut self, down: bool) {
        let state = self.shell.state.borrow();
        let lanes: Vec<Vec<u64>> = state
            .contexts
            .iter()
            .map(|context| lane(&state, context.number()))
            .map(|windows| windows.iter().map(|window| window.id).collect())
            .filter(|lane: &Vec<u64>| !lane.is_empty())
            .collect();
        let place = lanes.iter().enumerate().find_map(|(row, lane)| {
            let column = lane.iter().position(|id| Some(*id) == self.chosen)?;
            Some((row, column))
        });
        let Some((row, column)) = place else { return };
        let row = match down {
            true => (row + 1).min(lanes.len() - 1),
            false => row.saturating_sub(1),
        };
        self.chosen = Some(lanes[row][column.min(lanes[row].len() - 1)]);
    }

    pub fn step_window(&mut self, forward: bool) -> Task<Outer> {
        self.step(forward);
        self.show_chosen()
    }

    /// Goes to the chosen view.
    pub fn choose(&self) -> Task<Outer> {
        if let Some(chosen) = self.chosen {
            self.shell.focus_window(chosen);
        }
        Task::message(Outer::Close)
    }

    pub fn update(&mut self, message: Message) -> Task<Outer> {
        match message {
            Message::Picture(id, picture) => {
                self.pictures.insert(id, picture);
            }
            Message::Refresh => {
                let state = self.shell.state.borrow();
                let exists = |id: &u64| state.windows.iter().any(|window| window.id == *id);
                self.pictures.retain(|id, _| exists(id));
                self.chosen = self.chosen.filter(exists);
                drop(state);
                return self.refresh();
            }
            Message::Focus(id) => {
                self.chosen = Some(id);
                return self.choose();
            }
            Message::Close(id) => self.shell.close_window(id),
            Message::Move(id, context) => self.shell.move_window(id, context),
            Message::Context(id) => {
                self.shell.switch(id);
                return Task::message(Outer::Close);
            }
            Message::NewContext => {
                let anchor = {
                    let state = self.shell.state.borrow();
                    let scale = state.preferences.scale as i32;
                    let (width, _) = state.plane;
                    crate::state::Anchor::At((width / 2 - 100) * scale / 100, 160 * scale / 100)
                };
                self.shell.open(Opening::NewContext(anchor));
            }
            Message::Left => return self.step_window(false),
            Message::Right => return self.step_window(true),
            Message::Up => {
                self.leap(false);
                return self.show_chosen();
            }
            Message::Down => {
                self.leap(true);
                return self.show_chosen();
            }
            Message::Enter => return self.choose(),
        }
        Task::none()
    }

    // ---- the view -----------------------------------------------------------

    pub fn view(&self, cx: &Cx) -> Element<Outer> {
        let state = self.shell.state.borrow();
        let t = Texts::new(cx.locale);
        let title = row![
            text(t.overview_title()).role(TextRole::Title),
            spacer(),
            button(t.overview_new())
                .icon("plus")
                .on_press(wrap(Message::NewContext)),
            icon_button("close", t.answer_close()).on_press(Outer::Close),
        ]
        .gap(8);
        let size = picture_size(&state, cx.height);
        let lanes = state.contexts.iter().map(|context| {
            let windows = lane(&state, context.number());
            let is_current = Some(context.id) == state.current;
            let cards: Vec<Element<Outer>> = windows
                .iter()
                .map(|w| self.card(&state, w, size, &t))
                .collect();
            let count = match (cards.len(), context.members.len()) {
                (0, objects) => t.overview_objects(objects as i64),
                (views, _) => t.overview_views(views as i64),
            };
            let mark = custom(move |cx| {
                let half = cx.size().h as f32 / 2.0;
                let center = gfx::Point::new(half, half);
                let tone = if is_current {
                    Tone::Accent
                } else {
                    Tone::LineStrong
                };
                cx.diamond(center, cx.px(5) as f32, cx.color(tone));
            });
            let name = row![
                mark.natural_size(12, 12),
                text(context.name.as_str()).role(TextRole::Heading),
                text(count).tone(Tone::TextSecondary),
            ]
            .gap(10)
            .padding_xy(6, 5);
            let go = wrap(Message::Context(context.id));
            let head = row![pressable(name, context.name.as_str(), go)];
            let body = match cards.is_empty() {
                true => text(t.overview_empty())
                    .tone(Tone::TextDisabled)
                    .padding_xy(28, 4),
                false => wrap_cards(cards),
            };
            let number = key(&context.id);
            col![head, body].gap(8).element().key(number)
        });
        let lanes = column(lanes).gap(28);
        let foot = keys(&[
            ("← →", t.keys_choose()),
            (t.key_enter(), t.keys_show()),
            (t.key_escape(), t.keys_close()),
        ]);
        let content = col![title, scroll(lanes).element().grow(1), foot]
            .gap(20)
            .padding_each(80, 32, 32, 12)
            .background(Tone::Canvas);
        content
            .shortcut(Shortcut::key(Key::Left), wrap(Message::Left))
            .shortcut(Shortcut::key(Key::Right), wrap(Message::Right))
            .shortcut(Shortcut::key(Key::Up), wrap(Message::Up))
            .shortcut(Shortcut::key(Key::Down), wrap(Message::Down))
            .shortcut(Shortcut::key(Key::Enter), wrap(Message::Enter))
            .shortcut(Shortcut::key(Key::Escape), Outer::Close)
            .fill()
    }

    fn card(
        &self,
        state: &State,
        window: &Window,
        (width, height): (i32, i32),
        t: &Texts,
    ) -> Element<Outer> {
        let id = window.id;
        let chosen = self.chosen == Some(id);
        let picture: Element<Outer> = match self.pictures.get(&id) {
            Some(picture) => {
                let picture = picture.clone();
                custom(move |cx| {
                    let area = cx.area();
                    let (w, h) = (picture.width() as i32, picture.height() as i32);
                    let to = gfx::Rect::new((area.w - w) / 2, (area.h - h) / 2, w, h);
                    cx.picture(&picture, to);
                })
                .into()
            }
            None => col![spacer(), icon(&window.icon).size(32), spacer()]
                .align_items(Align::Center)
                .into(),
        };
        let edge = if chosen { Tone::Accent } else { Tone::Line };
        let picture = row![picture.size(width, height)]
            .padding(8)
            .background(Tone::Surface)
            .border(edge)
            .cut(Cut::Window);
        let state_icon = window.minimized.then(|| icon("minimize"));
        let name = row![
            icon(&window.icon).two_tone(),
            text(window.title.as_str())
                .role(if chosen {
                    TextRole::Strong
                } else {
                    TextRole::Label
                })
                .element()
                .grow(1),
        ]
        .push_some(state_icon)
        .gap(8)
        .padding_xy(4, 0)
        .width(width + 16);
        let others: Vec<(ObjectId, String)> = state
            .contexts
            .iter()
            .filter(|context| context.number() != window.context)
            .map(|context| (context.id, context.name.clone()))
            .collect();
        let t = *t;
        let menu = move || {
            let mut to = Menu::new();
            for (context, name) in &others {
                to = to
                    .item(name.as_str(), wrap(Message::Move(id, *context)))
                    .icon("context");
            }
            let menu = Menu::new()
                .item(t.menu_show(), wrap(Message::Focus(id)))
                .icon("view");
            let menu = match others.is_empty() {
                true => menu,
                false => menu.submenu(t.menu_move_to(), to).icon("context"),
            };
            menu.separator()
                .item(t.menu_close(), wrap(Message::Close(id)))
                .icon("close")
        };
        let card = col![picture, name].gap(8);
        let show = pressable(card, window.title.as_str(), wrap(Message::Focus(id)));
        let show = if chosen { show.id(CHOSEN) } else { show };
        stack![
            show,
            row![
                spacer(),
                // On a plate: any picture may be below it.
                row![
                    icon_button("close", t.menu_close())
                        .compact()
                        .on_press(wrap(Message::Close(id)))
                ]
                .background(Tone::Raised)
                .border(Tone::Line)
                .cut(Cut::Control)
            ]
            .padding(8)
            .width(width + 16)
            .align(Align::Start),
        ]
        .context_menu(menu)
        .key(id)
    }
}

fn wrap_cards(cards: Vec<Element<Outer>>) -> Element<Outer> {
    synordel_appkit::ui::wrap(cards)
        .gap(20)
        .line_gap(16)
        .padding_xy(24, 4)
}

/// The content of a window, small.
async fn picture(shell: &Shell, id: u64, limit: Pixels) -> Option<Picture> {
    let take = |compositor: Compositor| async move { compositor.thumbnail(id, limit).await };
    let result = shell.links.desktop.call(take).await.ok()?;
    let (width, height) = (result.size.width, result.size.height);
    if width > limit.width || height > limit.height || result.stride != width * 4 {
        return None;
    }
    let mapping = result.image.map(Access::Read).ok()?;
    let pixels = mapping.as_slice_of::<u32>();
    let count = width as usize * height as usize;
    let mut pixels = pixels.get(..count)?.to_vec();
    // The content of a window is opaque, whatever it says.
    for pixel in &mut pixels {
        *pixel |= 0xff00_0000;
    }
    Image::from_pixels(width, height, pixels).map(Rc::new)
}
