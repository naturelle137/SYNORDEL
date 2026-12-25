//! The popup in which the user chooses, drawn by this service, so that the
//! component that asked sees nothing of it.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::ui::*;
use synordel_appkit::{glyph, kind_name};
use synordel_rt::sync::Notify;

use crate::texts::Texts;

/// Objects shown at once.
pub const ROWS: usize = 6;
const ROW: i32 = 44;
/// The size of a popup that begins with `entries` objects. More typing only
/// narrows them; what does not fit is scrolled.
pub fn size(entries: usize) -> (u32, u32) {
    let rows = entries.clamp(2, ROWS) as u32;
    (360, rows * ROW as u32 + 64)
}

/// One object to choose.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: ObjectId,
    pub name: String,
    pub kind: String,
    /// Name of a context or collection it is in.
    pub place: Option<String>,
}

/// What the service and the popup share.
#[derive(Default)]
pub struct Choice {
    pub entries: RefCell<Rc<Vec<Entry>>>,
    pub selected: Cell<usize>,
    /// The user was asked to confirm a link.
    pub confirm: bool,
    pub chosen: RefCell<Option<Entry>>,
    /// The entries are others now.
    pub changed: Notify,
}

impl Choice {
    pub fn set(&self, entries: Vec<Entry>) {
        if **self.entries.borrow() != entries {
            self.selected.set(0);
            self.entries.replace(Rc::new(entries));
            self.changed.notify_one();
        }
    }
}

#[derive(Clone)]
pub enum Message {
    Changed,
    /// Up or down by this many rows.
    Move(isize),
    /// The selected one.
    Accept,
    Pick(usize),
    Dismiss,
}

pub struct Picker(pub Rc<Choice>);

impl Picker {
    fn pick(&self, at: usize) -> Task<Message> {
        let entry = self.0.entries.borrow().get(at).cloned();
        match entry {
            Some(entry) => {
                self.0.chosen.replace(Some(entry));
                Task::close()
            }
            None => Task::none(),
        }
    }
}

impl App for Picker {
    type Message = Message;

    fn start(&mut self, _: &Cx) -> Task<Message> {
        let choice = self.0.clone();
        Task::run(move |sender| async move {
            loop {
                choice.changed.notified().await;
                sender.send(Message::Changed);
            }
        })
    }

    fn view(&self, cx: &Cx) -> Element<Message> {
        let t = Texts::new(cx.locale);
        let entries = self.0.entries.borrow().clone();
        let title = match self.0.confirm {
            true => t.picker_confirm(),
            false => t.picker_title(),
        };
        let heading = text(title)
            .role(TextRole::Small)
            .secondary()
            .element()
            .padding_xy(12, 6);
        let body: Element<Message> = if entries.is_empty() {
            col![text(t.picker_nothing()).secondary().wrap()]
                .padding(12)
                .grow(1)
        } else {
            let shown = entries.clone();
            let locale = cx.locale;
            let names = entries.clone();
            list(entries.len(), move |row| {
                let entry = &shown[row.index];
                let kind = kind_name(&entry.kind, locale);
                let about = match &entry.place {
                    Some(place) => alloc::format!("{kind} · {place}"),
                    None => kind.into(),
                };
                let line = row![
                    icon(glyph(&entry.kind)).two_tone(),
                    col![
                        text(entry.name.as_str()),
                        text(about).role(TextRole::Small).secondary(),
                    ]
                    .element()
                    .grow(1),
                ]
                .gap(8)
                .padding_xy(12, 4);
                // Every click chooses, also one on what is marked already.
                pressable(line, entry.name.as_str(), Message::Pick(row.index))
            })
            .label(title)
            .names(move |index| names[index].name.clone())
            .row_height(ROW)
            .selection(&Selection::single(self.0.selected.get()))
            .element()
            .grow(1)
        };
        let hint = text(t.picker_keys())
            .role(TextRole::Small)
            .secondary()
            .element()
            .padding_xy(12, 6);
        col![heading, divider(), body, divider(), hint]
            .background(Tone::Raised)
            .shortcut(Shortcut::key(Key::Up), Message::Move(-1))
            .shortcut(Shortcut::key(Key::Down), Message::Move(1))
            .shortcut(Shortcut::key(Key::PageUp), Message::Move(-(ROWS as isize)))
            .shortcut(Shortcut::key(Key::PageDown), Message::Move(ROWS as isize))
            .shortcut(Shortcut::key(Key::Enter), Message::Accept)
            .shortcut(Shortcut::key(Key::Escape), Message::Dismiss)
    }

    fn update(&mut self, message: Message, _: &Cx) -> Task<Message> {
        match message {
            Message::Changed => {}
            Message::Move(by) => {
                let last = self.0.entries.borrow().len().saturating_sub(1);
                let at = self.0.selected.get().saturating_add_signed(by);
                self.0.selected.set(at.min(last));
            }
            Message::Accept => return self.pick(self.0.selected.get()),
            Message::Pick(at) => return self.pick(at),
            Message::Dismiss => return Task::close(),
        }
        Task::none()
    }
}
