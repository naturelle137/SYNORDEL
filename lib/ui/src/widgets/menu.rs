//! Menus: opened by a button, by the right mouse button or the menu key.

use crate::context::{EditCommand, Placement, PointerAction};
use crate::element::{Children, Element, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button as Mouse, Key, Shortcut};
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Icon, Rect};

const ROW: i32 = 28;
const PADDING: i32 = 4;
const SEPARATOR: i32 = 9;
/// The pointer may cross other entries on its way into a submenu.
const REST: Duration = Duration::from_millis(140);

#[derive(Clone)]
struct Entry<M> {
    label: String,
    icon: Option<Icon>,
    checked: bool,
    shortcut: Option<Shortcut>,
    danger: bool,
    enabled: bool,
    action: Action<M>,
}

#[derive(Clone)]
enum Action<M> {
    Send(M),
    /// For the text the menu was opened on.
    Edit(EditCommand),
    Open(Menu<M>),
    /// Heading of the entries below.
    Heading,
    Separator,
}

/// Entries of a menu. Settings such as `.icon(…)` belong to the entry added
/// last:
///
/// ```ignore
/// Menu::new()
///     .item("Öffnen", Message::Open).icon("view").shortcut(Shortcut::key(Key::Enter))
///     .separator()
///     .item("Entfernen", Message::Remove).danger()
/// ```
#[derive(Clone)]
pub struct Menu<M> {
    entries: Vec<Entry<M>>,
    /// The entries are values to choose from: the keys start at the current.
    choices: bool,
    /// Part of a view: takes the keyboard by itself.
    embedded: bool,
}

impl<M> Default for Menu<M> {
    fn default() -> Self {
        Self::new()
    }
}

impl<M> Menu<M> {
    pub const fn new() -> Self {
        Self {
            entries: Vec::new(),
            choices: false,
            embedded: false,
        }
    }

    fn push(mut self, label: String, action: Action<M>) -> Self {
        self.entries.push(Entry {
            label,
            icon: None,
            checked: false,
            shortcut: None,
            danger: false,
            enabled: true,
            action,
        });
        self
    }

    fn last(mut self, change: impl FnOnce(&mut Entry<M>)) -> Self {
        if let Some(entry) = self.entries.last_mut() {
            change(entry);
        }
        self
    }

    /// The same menu with other messages, for a menu shown by another part.
    pub fn map<N>(self, message: &dyn Fn(M) -> N) -> Menu<N> {
        let entries = self.entries.into_iter().map(|entry| Entry {
            label: entry.label,
            icon: entry.icon,
            checked: entry.checked,
            shortcut: entry.shortcut,
            danger: entry.danger,
            enabled: entry.enabled,
            action: match entry.action {
                Action::Send(own) => Action::Send(message(own)),
                Action::Edit(command) => Action::Edit(command),
                Action::Open(menu) => Action::Open(menu.map(message)),
                Action::Heading => Action::Heading,
                Action::Separator => Action::Separator,
            },
        });
        Menu {
            entries: entries.collect(),
            choices: self.choices,
            embedded: self.embedded,
        }
    }

    pub(crate) fn choices(self) -> Self {
        Self {
            choices: true,
            ..self
        }
    }

    /// For a menu that is an element of a view and not opened by a widget. It
    /// takes the focus; closing it is up to the view.
    pub fn embedded(self) -> Self {
        Self {
            embedded: true,
            ..self
        }
    }

    pub fn item(self, label: impl Into<String>, message: M) -> Self {
        self.push(label.into(), Action::Send(message))
    }

    pub fn submenu(self, label: impl Into<String>, menu: Menu<M>) -> Self {
        self.push(label.into(), Action::Open(menu))
    }

    pub fn heading(self, label: impl Into<String>) -> Self {
        self.push(label.into(), Action::Heading)
    }

    pub fn separator(self) -> Self {
        self.push(String::new(), Action::Separator)
    }

    pub fn icon(self, name: &str) -> Self {
        self.last(|e| e.icon = Icon::named(name))
    }

    /// Marks the current one of several choices.
    pub fn checked(self, checked: bool) -> Self {
        self.last(|e| e.checked = checked)
    }

    /// Only shown; the view listens with [`crate::ElementExt::shortcut`].
    pub fn shortcut(self, shortcut: Shortcut) -> Self {
        self.last(|e| e.shortcut = Some(shortcut))
    }

    pub fn danger(self) -> Self {
        self.last(|e| e.danger = true)
    }

    pub fn enabled(self, enabled: bool) -> Self {
        self.last(|e| e.enabled = enabled)
    }
}

impl<M> Entry<M> {
    fn height(&self) -> i32 {
        if matches!(self.action, Action::Separator) {
            SEPARATOR
        } else {
            ROW
        }
    }

    fn can_be_chosen(&self) -> bool {
        self.enabled && !matches!(self.action, Action::Heading | Action::Separator)
    }
}

/// Context menu of a text.
pub(crate) fn edit_menu<M>(
    locale: synordel_i18n::Locale,
    can: impl Fn(EditCommand) -> bool,
    editable: bool,
) -> Menu<M> {
    use EditCommand::{Copy, Cut, Paste, Redo, SelectAll, Undo};
    let t = crate::texts::Texts::new(locale);
    let add = |menu: Menu<M>, command, label: &str, icon: &str, shortcut| {
        menu.push(label.into(), Action::Edit(command))
            .icon(icon)
            .shortcut(shortcut)
            .enabled(can(command))
    };
    let mut menu = Menu::new();
    if editable {
        menu = add(menu, Undo, t.edit_undo(), "undo", Shortcut::ctrl('z'));
        menu = add(menu, Redo, t.edit_redo(), "redo", Shortcut::ctrl('y')).separator();
        menu = add(menu, Cut, t.edit_cut(), "", Shortcut::ctrl('x'));
    }
    menu = add(menu, Copy, t.edit_copy(), "", Shortcut::ctrl('c'));
    if editable {
        menu = add(menu, Paste, t.edit_paste(), "", Shortcut::ctrl('v'));
    }
    add(
        menu.separator(),
        SelectAll,
        t.edit_select_all(),
        "",
        Shortcut::ctrl('a'),
    )
}

/// Button that opens a menu below it.
pub fn menu_button<M>(
    label: impl Into<String>,
    menu: impl Fn() -> Menu<M> + 'static,
) -> super::Button<M> {
    super::button(label).menu(menu)
}

/// The open menu, for [`EventCx::open_popup`].
pub fn element<M: Clone + 'static>(menu: Menu<M>) -> Element<M> {
    Element::new(menu)
}

#[derive(Default)]
pub struct MenuState {
    current: Option<usize>,
    /// Entry whose submenu is open.
    open: Option<usize>,
    /// When the pointer came to the current entry.
    since: Duration,
    offset: i32,
    /// Reached by keyboard: keep the entry in view.
    show: bool,
}

impl<M: Clone + 'static> Menu<M> {
    /// Top of an entry without scrolling.
    fn top(&self, index: usize, px: impl Fn(i32) -> i32) -> i32 {
        let above = &self.entries[..index];
        px(PADDING) + above.iter().map(|e| px(e.height())).sum::<i32>()
    }

    fn entry_at(&self, state: &MenuState, x: i32, y: i32, cx: &EventCx<'_, M>) -> Option<usize> {
        if !cx.contains(x, y) {
            return None;
        }
        let y = y + state.offset;
        (0..self.entries.len()).find(|&i| {
            let top = self.top(i, |v| cx.px(v));
            y >= top && y < top + cx.px(self.entries[i].height())
        })
    }

    fn choose(&self, state: &mut MenuState, index: usize, cx: &mut EventCx<'_, M>) {
        match &self.entries[index].action {
            Action::Send(message) if self.entries[index].enabled => {
                cx.emit(message.clone());
                cx.close_popups();
            }
            Action::Edit(command) if self.entries[index].enabled => {
                cx.send_command(*command);
                cx.close_popups();
            }
            Action::Open(menu) if self.entries[index].enabled => {
                cx.close_children();
                let row = Rect::new(
                    0,
                    self.top(index, |v| cx.px(v)) - state.offset - cx.px(PADDING),
                    cx.size().w - cx.px(PADDING),
                    cx.px(ROW),
                );
                cx.open_popup(element(menu.clone()), Placement::Beside(row));
                state.open = Some(index);
            }
            _ => {}
        }
    }

    fn step(&self, from: Option<usize>, forward: bool) -> Option<usize> {
        let count = self.entries.len();
        let start = match (from, forward) {
            (Some(i), true) => i + 1,
            (Some(i), false) => i + count - 1,
            (None, true) => 0,
            (None, false) => count.checked_sub(1)?,
        };
        (0..count)
            .map(|n| if forward { start + n } else { start + count - n } % count)
            .find(|&i| self.entries[i].can_be_chosen())
    }

    fn scroll_to(&self, state: &mut MenuState, offset: i32, cx: &EventCx<'_, M>) {
        let content = self.top(self.entries.len(), |v| cx.px(v)) + cx.px(PADDING);
        state.offset = offset.clamp(0, (content - cx.size().h).max(0));
    }

    fn set_current(&self, state: &mut MenuState, current: Option<usize>, cx: &mut EventCx<'_, M>) {
        state.current = current;
        if let Some(index) = current {
            let top = self.top(index, |v| cx.px(v));
            let bottom = top + cx.px(ROW);
            let padding = cx.px(PADDING);
            let view = cx.size().h;
            if top - padding < state.offset {
                self.scroll_to(state, top - padding, cx);
            } else if bottom + padding > state.offset + view {
                self.scroll_to(state, bottom + padding - view, cx);
            }
        }
        cx.repaint();
    }
}

impl<M: Clone + 'static> Widget<M> for Menu<M> {
    type State = MenuState;

    fn init(&self, state: &mut MenuState, _: &mut UpdateCx<'_>) {
        if self.choices {
            state.current = self.entries.iter().position(|e| e.checked);
        }
        state.show = true;
    }

    fn layout(
        &self,
        state: &mut MenuState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = cx.theme().text(TextRole::Body);
        let small = cx.theme().text(TextRole::Small);
        let options = LayoutOptions::label(1e6);
        let (mut labels, mut keys) = (0, 0);
        for entry in &self.entries {
            labels = labels.max(cx.text(&entry.label, &style, &options).width());
            if let Some(shortcut) = &entry.shortcut {
                let label = shortcut.label(cx.locale());
                keys = keys.max(cx.text(&label, &small, &options).width());
            }
            if matches!(entry.action, Action::Open(_)) {
                keys = keys.max(cx.px(size::ICON));
            }
        }
        let keys = if keys > 0 { keys + cx.px(24) } else { 0 };
        let width = labels + keys + cx.px(self.indent() + 12 + 2 * PADDING);
        let height = self.top(self.entries.len(), |v| cx.px(v)) + cx.px(PADDING);
        let size = limits.fit(width.max(cx.px(160)), height);
        if !cx.is_measuring() && core::mem::take(&mut state.show) {
            // A long list opens at the current choice.
            let top = state.current.map_or(0, |i| self.top(i, |v| cx.px(v)));
            let middle = top - (size.h - cx.px(ROW)) / 2;
            state.offset = middle.clamp(0, (height - size.h).max(0));
        }
        size
    }

    fn paint(&self, state: &MenuState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let line = cx.theme().scale.hairline();
        let cut = Chamfer::control(cx.px(size::CUT));
        let edge = (cx.color(Tone::LineStrong), line);
        cx.shape(area, cut, cx.color(Tone::Raised), Some(edge));
        let (inset, side) = (cx.px(PADDING), cx.px(size::ICON));
        let indent = cx.px(self.indent());
        let mut y = inset - state.offset;
        cx.clipped(area.inset(line), |cx| {
            for (i, entry) in self.entries.iter().enumerate() {
                let height = cx.px(entry.height());
                let row = Rect::new(inset, y, area.w - 2 * inset, height);
                y += height;
                match entry.action {
                    Action::Separator => {
                        let middle = row.y + (height - line) / 2;
                        let rule = Rect::new(line, middle, area.w - 2 * line, line);
                        cx.fill(rule, cx.color(Tone::Line));
                        continue;
                    }
                    Action::Heading => {
                        let label =
                            Rect::from_edges(row.x + cx.px(8), row.y, row.right(), row.bottom());
                        cx.label(
                            &entry.label,
                            TextRole::SmallLabel,
                            Tone::TextSecondary,
                            label,
                            Align::Start,
                        );
                        continue;
                    }
                    _ => {}
                }
                let current = state.current == Some(i) && entry.enabled;
                if current {
                    cx.fill(row, cx.color(Tone::AccentPlane));
                }
                let tone = match (entry.enabled, entry.danger) {
                    (false, _) => Tone::TextDisabled,
                    (_, true) => Tone::Danger,
                    _ => Tone::Text,
                };
                let icon_tone = if entry.enabled && !entry.danger && !current {
                    Tone::TextSecondary
                } else {
                    tone
                };
                let middle = row.y + (height - side) / 2;
                let mut mark = |icon: Option<Icon>, x: i32, tone: Tone| {
                    if let Some(icon) = icon {
                        let color = cx.color(tone);
                        cx.icon(&icon, x, middle, side, color, color);
                    }
                };
                let left = row.x + mark_inset(side);
                if entry.checked {
                    mark(Icon::named("check"), left, Tone::AccentText);
                } else {
                    mark(entry.icon, left, icon_tone);
                }
                if matches!(entry.action, Action::Open(_)) {
                    mark(
                        Icon::named("chevron-right"),
                        row.right() - side - inset,
                        icon_tone,
                    );
                }
                let label =
                    Rect::from_edges(row.x + indent, row.y, row.right() - inset, row.bottom());
                cx.label(&entry.label, TextRole::Body, tone, label, Align::Start);
                if let Some(shortcut) = &entry.shortcut {
                    let keys = shortcut.label(cx.locale());
                    let end = Rect::from_edges(row.x, row.y, row.right() - cx.px(8), row.bottom());
                    let tone = if entry.enabled {
                        Tone::TextSecondary
                    } else {
                        Tone::TextDisabled
                    };
                    cx.label(&keys, TextRole::Small, tone, end, Align::End);
                }
            }
        });
    }

    fn event(
        &self,
        state: &mut MenuState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        match event {
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    let over = self.entry_at(state, p.x, p.y, cx);
                    if over.is_some() && over != state.current {
                        state.current = over;
                        state.since = cx.now();
                        cx.tick();
                    }
                }
                PointerAction::Down(..) => cx.handled(),
                PointerAction::Up(Mouse::Left | Mouse::Right) => {
                    if let Some(index) = self.entry_at(state, p.x, p.y, cx) {
                        self.choose(state, index, cx);
                    }
                }
                PointerAction::Wheel(_, dy) => {
                    self.scroll_to(state, state.offset - dy, cx);
                    cx.handled();
                }
                _ => {}
            },
            // The pointer rests on an entry: show its submenu, hide others.
            Event::Tick => {
                if cx.now() < state.since + REST {
                    return cx.tick();
                }
                let opens = |i: usize| {
                    self.entries[i].enabled && matches!(self.entries[i].action, Action::Open(_))
                };
                match state.current {
                    Some(i) if opens(i) => {
                        if state.open != Some(i) {
                            self.choose(state, i, cx);
                        }
                    }
                    _ => {
                        cx.close_children();
                        state.open = None;
                    }
                }
            }
            Event::Key(key) => {
                match key.key() {
                    Key::Down => self.set_current(state, self.step(state.current, true), cx),
                    Key::Up => self.set_current(state, self.step(state.current, false), cx),
                    Key::Home => self.set_current(state, self.step(None, true), cx),
                    Key::End => self.set_current(state, self.step(None, false), cx),
                    Key::Enter | Key::Space => {
                        if let Some(index) = state.current.filter(|_| !key.repeat) {
                            self.choose(state, index, cx);
                        }
                    }
                    Key::Right => {
                        if let Some(index) = state.current
                            && matches!(self.entries[index].action, Action::Open(_))
                        {
                            self.choose(state, index, cx);
                        }
                    }
                    Key::Left if cx.is_submenu() => cx.dismiss(),
                    Key::Escape => return,
                    _ => {
                        let typed = key.character();
                        let count = self.entries.len();
                        let start = state.current.map_or(0, |i| i + 1);
                        let found = (0..count).map(|n| (start + n) % count.max(1)).find(|&i| {
                            let first = self.entries[i].label.chars().next();
                            let first = first.and_then(|c| c.to_lowercase().next());
                            self.entries[i].can_be_chosen() && first.is_some() && first == typed
                        });
                        if found.is_some() {
                            self.set_current(state, found, cx);
                        }
                    }
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &MenuState) -> Focus {
        if self.embedded {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &MenuState) -> Option<Semantics> {
        let labels: Vec<&str> = self
            .entries
            .iter()
            .filter(|e| e.can_be_chosen())
            .map(|e| e.label.as_str())
            .collect();
        Some(Semantics::new(Role::Menu, labels.join(" | ")))
    }
}

/// Space left of an icon of `side` pixels.
fn mark_inset(side: i32) -> i32 {
    side / 2
}

impl<M> Menu<M> {
    /// Start of the labels: behind the icons if there are any.
    fn indent(&self) -> i32 {
        let marks = self.entries.iter().any(|e| e.icon.is_some() || e.checked);
        if marks { 8 + size::ICON + 8 } else { 8 }
    }
}
