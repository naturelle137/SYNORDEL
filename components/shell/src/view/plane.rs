//! The desktop itself: the objects of the current context as tiles.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::actions::{ActionDescriptor, Effect};
use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::{ObjectInfo, Relation};
use synordel_appkit::ui::*;
use synordel_appkit::{ActionPrompt, actions_for, glyph};

use super::{BAR, RAIL, key};
use crate::arrange::{HEIGHT, WIDTH};
use crate::contexts::{direction, relation_name};
use crate::goal::{NEW_COLLECTION, NEW_NOTE};
use crate::layout::Tile as Place;
use crate::offers::{HIDE, SHOW, object_argument};
use crate::previews;
use crate::shell::Shell;
use crate::state::{Anchor, Opening, State};
use crate::texts::Texts;

const OPEN: &str = "object.open";
const RENAME: &str = "object.rename";
const DISCARD: &str = "object.discard";
/// Relations are shown for this many selected objects.
const RELATED: usize = 12;
/// Movements that can be taken back.
const MOVES: usize = 50;

struct Move {
    context: ObjectId,
    before: Vec<(ObjectId, i32, i32)>,
    time: i64,
}

pub struct Plane {
    shell: Rc<Shell>,
    /// Relations of the selected objects, and which these are.
    relations: Vec<Relation>,
    related: Vec<ObjectId>,
    moves: Vec<Move>,
}

#[derive(Clone)]
pub enum Message {
    Changed,
    Minute,
    Select(Vec<u64>),
    Move(Vec<(u64, i32, i32)>),
    Open(u64),
    Relations(Vec<ObjectId>, Vec<Relation>),
    /// An action on one object.
    Action(String, ObjectId),
    /// An action on all selected objects.
    All(&'static str),
    Rename(Option<ObjectId>),
    NewNote,
    NewCollection,
    Arrange,
    RenameContext,
    Goal,
    Undo,
    /// A menu is wanted here, device pixels.
    Menu(i32, i32),
}

impl Plane {
    pub fn new(shell: Rc<Shell>) -> Plane {
        Plane {
            shell,
            relations: Vec::new(),
            related: Vec::new(),
            moves: Vec::new(),
        }
    }

    fn selected_keys(state: &State) -> Vec<u64> {
        state.selected.iter().map(key).collect()
    }

    /// Reads the relations of what is selected now.
    fn follow_selection(&mut self) -> Task<Message> {
        let selected = self.shell.state.borrow().selected.clone();
        if selected == self.related {
            return Task::none();
        }
        self.related.clone_from(&selected);
        if selected.is_empty() || selected.len() > RELATED {
            self.relations.clear();
            return Task::cancel("relations");
        }
        let shell = self.shell.clone();
        let read = async move {
            let mut all = Vec::new();
            for id in &selected {
                let read = |store: <synordel_appkit::contracts::storage::ObjectStore as synordel_idl::Contract>::Client| {
                    let id = *id;
                    async move { store.relations(id).await }
                };
                all.extend(shell.links.storage.call(read).await.unwrap_or_default());
            }
            (selected, all)
        };
        Task::perform(read, |(ids, all)| Message::Relations(ids, all)).keyed("relations")
    }

    fn edges(&self, state: &State) -> Vec<Edge> {
        let Some(context) = state.current() else {
            return Vec::new();
        };
        let mut edges: Vec<Edge> = Vec::new();
        for relation in &self.relations {
            let (from, to) = direction(relation);
            if context.member(from).is_none() || context.member(to).is_none() {
                continue;
            }
            let edge =
                Edge::new(key(&from), key(&to)).label(relation_name(&relation.kind, state.locale));
            if !edges.contains(&edge) {
                edges.push(edge);
            }
        }
        edges
    }

    fn open_prompt(&self, action: &ActionDescriptor, object: Option<Rc<ObjectInfo>>) {
        let opening = Opening::Prompt(action.clone(), object);
        self.shell.open(opening);
    }

    /// Runs an action on an object, or asks for what it still needs.
    fn run(&self, id: &str, object: ObjectId) {
        let (action, info) = {
            let state = self.shell.state.borrow();
            let action = state.actions.iter().find(|action| action.id == id).cloned();
            let info = state.current().and_then(|c| c.member(object).cloned());
            (action, info)
        };
        let (Some(action), Some(info)) = (action, info) else {
            return;
        };
        if id == OPEN {
            return self.shell.open_object(&info);
        }
        let asks = ActionPrompt::new(&action, Some(&info)).has_questions();
        if asks || action.effect == Effect::Irreversible {
            return self.open_prompt(&action, Some(info));
        }
        self.shell
            .choose_action(id, [object_argument(&[object])].into(), None);
    }

    fn undo(&mut self) {
        let newest = self.moves.last().map(|last| last.time);
        let current = self.shell.state.borrow().current;
        // Whatever was done last goes back first.
        if newest.is_some_and(|time| time > self.shell.acted.get())
            && let Some(last) = self.moves.pop()
            && Some(last.context) == current
        {
            self.shell.place(&last.before);
        } else {
            self.shell.undo_last();
        }
    }

    fn rename(&self, id: Option<ObjectId>) {
        let found = {
            let state = self.shell.state.borrow();
            let id = id.or(match state.selected[..] {
                [one] => Some(one),
                _ => None,
            });
            id.and_then(|id| {
                let context = state.current()?;
                let place = context.tiles.iter().find(|tile| tile.object == id)?;
                let name = context.member(id)?.name.clone();
                let px = |v: i32| v * state.preferences.scale as i32 / 100;
                let below = place.y + HEIGHT + BAR;
                Some((id, name, Anchor::At(px(place.x + RAIL), px(below) + 4)))
            })
        };
        if let Some((id, name, anchor)) = found {
            self.shell.open(Opening::Rename(id, name, anchor));
        }
    }
}

/// An image shows what is on it instead of a symbol.
fn picture_tile(picture: &Picture, name: &str, detail: String) -> Element<Message> {
    let picture = picture.clone();
    let small = custom(move |cx| {
        let area = cx.area();
        // Fills the place and is cut at the edges.
        let (w, h) = (picture.width() as f32, picture.height() as f32);
        let factor = (area.w as f32 / w).max(area.h as f32 / h);
        let (w, h) = ((w * factor + 0.5) as i32, (h * factor + 0.5) as i32);
        let to = gfx::Rect::new((area.w - w) / 2, (area.h - h) / 2, w, h);
        cx.picture(&picture, to);
        let line = (cx.color(Tone::LineStrong), cx.theme().scale.hairline());
        cx.shape(
            area,
            gfx::Chamfer::NONE,
            gfx::Color::TRANSPARENT,
            Some(line),
        );
    });
    row![
        small.natural_size(previews::WIDTH, previews::HEIGHT),
        col![text(name).role(TextRole::Label), text(detail).secondary()]
            .element()
            .grow(1),
    ]
    .gap(10)
    .padding_each(8, 0, 8, 0)
}

/// What an empty context says: one sentence, and how to begin.
fn empty(t: &Texts) -> Element<Message> {
    let hint = text(t.empty_hint())
        .tone(Tone::TextSecondary)
        .wrap()
        .centered();
    let begin = row![
        button(t.empty_action())
            .icon("intent")
            .on_press(Message::Goal),
        badge(t.key_goal()).plain(),
    ];
    let words = col![
        icon("context").size(32).tone(Tone::TextDisabled),
        text(t.empty_title())
            .role(TextRole::Heading)
            .padding_each(0, 14, 0, 4),
        hint.max_width(420),
        begin.gap(12).padding_each(0, 20, 0, 0),
    ];
    // A little above the middle looks centred.
    col![words.align_items(Align::Center)]
        .align_items(Align::Center)
        .justify(Justify::Center)
        .padding_each(24, 0, 24, 80)
}

/// The menu for what is selected. It opens above everything, because windows
/// may cover the place, and its messages come back through [`State::commands`].
pub fn menu(state: &State, t: &Texts) -> Menu<Message> {
    let context = state.current();
    let ids = state.selected.iter();
    let selected: Vec<&Rc<ObjectInfo>> = ids.filter_map(|id| context?.member(*id)).collect();
    match &selected[..] {
        [] => plane_menu(t, context.map_or(0, |context| context.tiles.len())),
        [one] => object_menu(&state.actions, one, t),
        many => Menu::new()
            .heading(t.menu_selected(many.len() as i64))
            .item(t.menu_hide(), Message::All(HIDE))
            .icon("minus")
            .item(t.menu_discard(), Message::All(DISCARD))
            .icon("recovery")
            .shortcut(Shortcut::key(Key::Delete)),
    }
}

/// Menu of one object: what is needed most on top, everything else the
/// registry offers one step further.
fn object_menu(actions: &[ActionDescriptor], object: &ObjectInfo, t: &Texts) -> Menu<Message> {
    let id = object.id;
    let label = |wanted: &str| {
        let found = actions.iter().find(|action| action.id == wanted);
        found.map_or_else(String::new, |action| action.label.clone())
    };
    let send = |action: &str| Message::Action(action.into(), id);
    let mut more = Menu::new();
    let mut last = None;
    for effect in Effect::ALL {
        for action in actions_for(actions, &object.kind) {
            let first = [OPEN, RENAME, DISCARD, HIDE, SHOW].contains(&action.id.as_str());
            if action.effect != *effect || first {
                continue;
            }
            if last.replace(*effect).is_some_and(|last| last != *effect) {
                more = more.separator();
            }
            let asks = ActionPrompt::new(action, Some(object)).has_questions();
            let dots = if asks { " …" } else { "" };
            more = more
                .item(action.label.clone() + dots, send(&action.id))
                .icon(&action.icon);
            if *effect == Effect::Irreversible {
                more = more.danger();
            }
        }
    }
    let menu = Menu::new()
        .item(t.menu_open(), send(OPEN))
        .icon("view")
        .shortcut(Shortcut::key(Key::Enter))
        .item(t.menu_rename(), Message::Rename(Some(id)))
        .icon("edit")
        .shortcut(Shortcut::key(Key::F(2)));
    let menu = match last {
        Some(_) => menu.submenu(t.menu_more(), more).icon("more"),
        None => menu,
    };
    menu.separator()
        .item(t.menu_hide(), send(HIDE))
        .icon("minus")
        .item(label(DISCARD), send(DISCARD))
        .icon("recovery")
        .shortcut(Shortcut::key(Key::Delete))
}

fn plane_menu(t: &Texts, count: usize) -> Menu<Message> {
    Menu::new()
        .item(t.menu_new_note(), Message::NewNote)
        .icon("note")
        .shortcut(Shortcut::ctrl('n'))
        .item(t.menu_new_collection(), Message::NewCollection)
        .icon("collection")
        .separator()
        .item(t.menu_arrange(), Message::Arrange)
        .icon("field-view")
        .enabled(count > 1)
        .item(t.menu_rename_context(), Message::RenameContext)
        .icon("context")
        .separator()
        .item(t.menu_undo(), Message::Undo)
        .icon("undo")
        .shortcut(Shortcut::ctrl('z'))
}

impl App for Plane {
    type Message = Message;

    fn start(&mut self, cx: &Cx) -> Task<Message> {
        self.shell
            .change(|state| state.plane = (cx.width, cx.height));
        self.shell
            .watch
            .follow(Message::Changed)
            .and(Task::after(super::bar::next_minute(cx.now), Message::Minute).keyed("clock"))
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let state = self.shell.state.borrow();
        let t = Texts::new(state.locale);
        let Some(context) = state.current() else {
            // The store has not answered yet.
            return spacer();
        };
        let tile = |place: &Place| {
            let info = context.member(place.object)?;
            let time = cx.locale.relative(info.modified, cx.now);
            let (id, at, name) = (key(&info.id), (place.x, place.y), info.name.as_str());
            let preview = state.previews.get(&info.id);
            Some(match preview.and_then(|(_, picture)| picture.as_ref()) {
                Some(picture) => {
                    let content = picture_tile(picture, name, time);
                    Tile::custom(id, at, (WIDTH, HEIGHT), name, content)
                }
                None => Tile::new(id, at, glyph(&info.kind), name, time).size(WIDTH, HEIGHT),
            })
        };
        let tiles: Vec<Tile<Message>> = context.tiles.iter().filter_map(tile).collect();
        let is_empty = tiles.is_empty();
        let plane = field(tiles)
            .edges(self.edges(&state))
            .selected(&Plane::selected_keys(&state))
            .ground(Tone::Canvas)
            .label(context.name.as_str())
            .on_select(Message::Select)
            .on_move(Message::Move)
            .on_activate(Message::Open)
            .autofocus()
            .on_context_menu(Message::Menu)
            .shortcut(Shortcut::ctrl('z'), Message::Undo)
            .shortcut(Shortcut::ctrl('n'), Message::NewNote)
            .shortcut(Shortcut::key(Key::F(2)), Message::Rename(None))
            .shortcut(Shortcut::key(Key::Delete), Message::All(DISCARD))
            .fill();
        let hint = is_empty.then(|| empty(&t));
        stack![plane].push_some(hint).into()
    }

    fn update(&mut self, message: Message, cx: &Cx) -> Task<Message> {
        if self.shell.state.borrow().plane != (cx.width, cx.height) {
            self.shell.state.borrow_mut().plane = (cx.width, cx.height);
        }
        let shell = self.shell.clone();
        match message {
            Message::Changed => {
                let commands: Vec<Message> =
                    core::mem::take(&mut shell.state.borrow_mut().commands);
                let mut task = Task::none();
                for command in commands {
                    task = task.and(self.update(command, cx));
                }
                return task.and(self.follow_selection());
            }
            Message::Menu(x, y) => {
                let scale = shell.state.borrow().preferences.scale as i32;
                let px = |v: i32| v * scale / 100;
                shell.open(Opening::Plane(Anchor::At(x + px(RAIL), y + px(BAR))));
            }
            Message::Minute => {
                let next = super::bar::next_minute(cx.now);
                return Task::after(next, Message::Minute).keyed("clock");
            }
            Message::Select(keys) => {
                let ids = keys.iter().filter_map(|key| shell.member_by_key(*key));
                let ids: Vec<ObjectId> = ids.map(|info| info.id).collect();
                shell.change(|state| state.selected = ids);
                return self.follow_selection();
            }
            Message::Move(moved) => {
                let moved: Vec<(ObjectId, i32, i32)> = moved
                    .into_iter()
                    .filter_map(|(key, x, y)| Some((shell.member_by_key(key)?.id, x, y)))
                    .collect();
                let before = {
                    let state = shell.state.borrow();
                    state.current().map(|context| Move {
                        context: context.id,
                        before: context
                            .tiles
                            .iter()
                            .filter(|tile| moved.iter().any(|(id, ..)| *id == tile.object))
                            .map(|tile| (tile.object, tile.x, tile.y))
                            .collect(),
                        time: cx.now,
                    })
                };
                self.moves.extend(before);
                let old = self.moves.len().saturating_sub(MOVES);
                self.moves.drain(..old);
                shell.place(&moved);
            }
            Message::Open(key) => {
                if let Some(info) = shell.member_by_key(key) {
                    shell.open_object(&info);
                }
            }
            Message::Relations(ids, relations) => {
                if ids == self.related {
                    self.relations = relations;
                }
            }
            Message::Action(action, object) => self.run(&action, object),
            Message::All(action) => {
                let selected = shell.state.borrow().selected.clone();
                if !selected.is_empty() {
                    shell.act(action, [object_argument(&selected)].into());
                }
            }
            Message::Rename(id) => self.rename(id),
            Message::NewNote => shell.choose_action(NEW_NOTE, Vec::new(), None),
            Message::NewCollection => {
                let state = shell.state.borrow();
                let action = state.actions.iter().find(|a| a.id == NEW_COLLECTION);
                let action = action.cloned();
                drop(state);
                if let Some(action) = action {
                    self.open_prompt(&action, None);
                }
            }
            Message::Arrange => {
                let before = {
                    let state = shell.state.borrow();
                    state.current().map(|context| Move {
                        context: context.id,
                        before: context.tiles.iter().map(|t| (t.object, t.x, t.y)).collect(),
                        time: cx.now,
                    })
                };
                self.moves.extend(before);
                shell.arrange();
            }
            Message::RenameContext => {
                let state = shell.state.borrow();
                let found = state.current().map(|c| (c.id, c.name.clone()));
                let px = |v: i32| v * state.preferences.scale as i32 / 100;
                let anchor = Anchor::At(px(RAIL + 8), px(BAR + 8));
                drop(state);
                if let Some((id, name)) = found {
                    shell.open(Opening::Rename(id, name, anchor));
                }
            }
            Message::Goal => shell.open(Opening::Goal),
            Message::Undo => self.undo(),
        }
        Task::none()
    }

    fn close_requested(&mut self, _: &Cx) -> Task<Message> {
        Task::none()
    }

    fn background(&self) -> Tone {
        Tone::Canvas
    }
}
