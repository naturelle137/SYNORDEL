//! Rows of equal height of which only the visible ones exist: the common
//! part of list, table and tree.

use super::list::Selection;
use super::scroll::{Bar, Extent, Glide, offset_showing};
use crate::context::PointerAction;
use crate::element::{Children, Element, ElementExt, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Key, KeyEvent};
use crate::theme::Tone;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use core::time::Duration;
use synordel_gfx::{Chamfer, Rect};

/// State of the row that is being described.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Row {
    pub index: usize,
    pub selected: bool,
}

pub(crate) enum RowKey<M> {
    Send(M),
    Move(usize),
}

/// Element above the rows that does not scroll with them; receives the full
/// width in device pixels.
pub(crate) type Header<M> = Box<dyn Fn(i32, &mut LayoutCx<'_>) -> Element<M>>;
type Build<M> = Box<dyn Fn(Row) -> Element<M>>;

pub(crate) struct Rows<M> {
    pub role: Role,
    pub label: String,
    pub count: usize,
    pub row_height: i32,
    pub header: Option<Header<M>>,
    pub header_height: i32,
    pub build: Build<M>,
    pub selection: Selection,
    pub multiple: bool,
    pub on_select: Option<Rc<dyn Fn(Selection) -> M>>,
    pub on_activate: Option<Rc<dyn Fn(usize) -> M>>,
    /// Names for finding rows by typing.
    pub names: Option<Rc<dyn Fn(usize) -> String>>,
    /// Further keys, for example to open branches of a tree.
    #[allow(clippy::type_complexity)]
    pub on_key: Option<Box<dyn Fn(usize, Key) -> Option<RowKey<M>>>>,
    /// Lines between the rows.
    pub lines: bool,
}

impl<M> Rows<M> {
    pub fn new(role: Role, count: usize, build: impl Fn(Row) -> Element<M> + 'static) -> Self {
        Self {
            role,
            label: String::new(),
            count,
            row_height: crate::theme::size::ROW,
            header: None,
            header_height: 0,
            build: Box::new(build),
            selection: Selection::default(),
            multiple: false,
            on_select: None,
            on_activate: None,
            names: None,
            on_key: None,
            lines: false,
        }
    }
}

/// A longer pause starts another name.
const TYPING_PAUSE: Duration = Duration::from_millis(900);

#[derive(Default)]
pub struct RowsState {
    scroll: Glide,
    bar: Bar,
    /// Below the header.
    area: Rect,
    row: i32,
    count: usize,
    strip: i32,
    visible: Range<usize>,
    hovered: Option<usize>,
    /// Selection as this widget last knew it.
    known: Selection,
    show: Option<usize>,
    typed: String,
    typed_at: Duration,
    /// Pressed on a selected row: a click without movement selects only it.
    pressed: Option<usize>,
    active: bool,
}

impl RowsState {
    /// Whether letters typed now continue a name.
    fn is_typing(&self, now: Duration) -> bool {
        !self.typed.is_empty() && now.saturating_sub(self.typed_at) <= TYPING_PAUSE
    }
    fn extent(&self, now: Duration) -> Extent {
        Extent {
            view: self.area.h as i64,
            content: self.count as i64 * self.row as i64,
            offset: self.scroll.value(now),
        }
    }

    fn row_at(&self, x: i32, y: i32, now: Duration) -> Option<usize> {
        if !self.area.contains(x, y) || self.row <= 0 {
            return None;
        }
        let row = ((y - self.area.y) as i64 + self.scroll.value(now)) / self.row as i64;
        (row < self.count as i64).then_some(row as usize)
    }

    fn row_rect(&self, index: usize, now: Duration) -> Rect {
        let y = index as i64 * self.row as i64 - self.scroll.value(now);
        Rect::new(self.area.x, self.area.y + y as i32, self.area.w, self.row)
    }

    fn scroll_to<M: 'static>(&mut self, to: i64, smooth: bool, cx: &mut EventCx<'_, M>) -> bool {
        let to = to.clamp(0, self.extent(cx.now()).last());
        if to == self.scroll.target() {
            return false;
        }
        // A jump over many pages would build rows nobody can read.
        let far = (to - self.scroll.target()).abs() > 4 * self.area.h as i64;
        self.scroll
            .go(to, cx.now(), smooth && !far && cx.theme().motion);
        cx.relayout();
        cx.tick();
        true
    }

    fn show<M: 'static>(&mut self, index: usize, cx: &mut EventCx<'_, M>) {
        let (row, view) = (self.row as i64, self.area.h as i64);
        let from = index as i64 * row;
        let to = offset_showing(self.scroll.target(), view, from, from + row);
        self.scroll_to(to, true, cx);
    }
}

impl<M: Clone + 'static> Rows<M> {
    fn select(&self, state: &mut RowsState, selection: Selection, cx: &mut EventCx<'_, M>) {
        state.known = selection.clone();
        if let Some(on_select) = &self.on_select
            && selection != self.selection
        {
            cx.emit(on_select(selection));
        }
    }

    fn click(
        &self,
        state: &mut RowsState,
        index: usize,
        button: Button,
        clicks: u32,
        cx: &mut EventCx<'_, M>,
    ) {
        let m = cx.modifiers();
        let mut selection = state.known.clone();
        state.pressed = None;
        match button {
            Button::Left if self.multiple && m.shift => selection.extend_to(index),
            Button::Left if self.multiple && m.control => selection.toggle(index),
            // Several may be meant: decided when the button is released.
            Button::Left if selection.contains(index) && selection.len() > 1 && clicks == 1 => {
                state.pressed = Some(index);
            }
            Button::Right if selection.contains(index) => selection.set_caret(index),
            Button::Left | Button::Right => selection = Selection::single(index),
            _ => return,
        }
        self.select(state, selection, cx);
        if button == Button::Left
            && clicks == 2
            && let Some(on_activate) = &self.on_activate
        {
            cx.emit(on_activate(index));
        }
        // A right click goes on to the context menu.
        cx.handled();
    }

    /// Finds the next row whose name starts with the typed letters.
    fn find_typed(&self, state: &mut RowsState, text: &str, now: Duration) -> Option<usize> {
        let names = self.names.as_ref()?;
        if !state.is_typing(now) {
            state.typed.clear();
        }
        state.typed_at = now;
        state
            .typed
            .extend(text.chars().flat_map(char::to_lowercase));
        // The same letter again goes on to the next name.
        let first = state.typed.chars().next()?;
        let same = state.typed.chars().all(|c| c == first);
        let (wanted, from) = if same {
            (
                String::from(first),
                state.known.caret().map_or(0, |c| c + 1),
            )
        } else {
            (state.typed.clone(), state.known.caret().unwrap_or(0))
        };
        (0..self.count)
            .map(|i| (from + i) % self.count)
            .find(|&i| names(i).to_lowercase().starts_with(&wanted))
    }

    fn key(&self, state: &mut RowsState, event: &KeyEvent, cx: &mut EventCx<'_, M>) {
        if self.count == 0 || self.on_select.is_none() {
            return self.scroll_key(state, event, cx);
        }
        let m = event.modifiers;
        let caret = state.known.caret().map(|c| c.min(self.count - 1));
        let last = self.count - 1;
        let page = (state.area.h / state.row.max(1) - 1).max(1) as usize;
        let key = event.key();
        if let (Some(caret), Some(on_key)) = (caret, &self.on_key)
            && !m.control
            && !m.alt
            && let Some(action) = on_key(caret, key)
        {
            match action {
                RowKey::Send(message) => cx.emit(message),
                RowKey::Move(to) => {
                    self.select(state, Selection::single(to), cx);
                    state.show(to, cx);
                }
            }
            return cx.handled();
        }
        let to = match key {
            Key::Up => caret.map_or(last, |c| c.saturating_sub(1)),
            Key::Down => caret.map_or(0, |c| (c + 1).min(last)),
            Key::PageUp => caret.map_or(0, |c| c.saturating_sub(page)),
            Key::PageDown => caret.map_or(0, |c| (c + page).min(last)),
            Key::Home => 0,
            Key::End => last,
            Key::Enter => {
                if let (Some(caret), Some(on_activate)) = (caret, &self.on_activate) {
                    if !event.repeat {
                        cx.emit(on_activate(caret));
                    }
                    cx.handled();
                }
                return;
            }
            Key::Space if self.multiple && !state.is_typing(cx.now()) => {
                if let Some(caret) = caret {
                    let mut selection = state.known.clone();
                    selection.toggle(caret);
                    self.select(state, selection, cx);
                    cx.handled();
                }
                return;
            }
            _ if self.multiple && m.control && event.character() == Some('a') => {
                self.select(state, Selection::all(self.count), cx);
                return cx.handled();
            }
            _ => {
                // A space belongs to a name that was begun.
                let begun = state.is_typing(cx.now());
                let typed = event.typed().filter(|t| begun || !t.trim().is_empty());
                match typed.and_then(|t| self.find_typed(state, t, cx.now())) {
                    Some(found) => found,
                    None => return,
                }
            }
        };
        if m.alt {
            return;
        }
        let mut selection = state.known.clone();
        if self.multiple && m.shift {
            selection.extend_to(to);
        } else if self.multiple && m.control {
            selection.set_caret(to);
        } else {
            selection = Selection::single(to);
        }
        self.select(state, selection, cx);
        state.show(to, cx);
        cx.handled();
    }

    fn scroll_key(&self, state: &mut RowsState, event: &KeyEvent, cx: &mut EventCx<'_, M>) {
        let (at, page) = (state.scroll.target(), state.area.h as i64 * 9 / 10);
        let to = match event.key() {
            Key::Up => at - state.row as i64,
            Key::Down => at + state.row as i64,
            Key::PageUp => at - page,
            Key::PageDown => at + page,
            Key::Home => 0,
            Key::End => i64::MAX / 2,
            _ => return,
        };
        if state.scroll_to(to, true, cx) {
            cx.handled();
        }
    }
}

impl<M: Clone + 'static> Widget<M> for Rows<M> {
    type State = RowsState;

    fn init(&self, state: &mut RowsState, _: &mut UpdateCx<'_>) {
        state.known = self.selection.clone();
        state.show = self.selection.caret();
        state.active = self.on_select.is_some();
    }

    fn update(&self, _: &Self, state: &mut RowsState, _: &mut UpdateCx<'_>) -> bool {
        // The application moved the selection: show where it is.
        if self.selection != state.known {
            if self.selection.caret() != state.known.caret() {
                state.show = self.selection.caret();
            }
            state.known = self.selection.clone();
        }
        state.active = self.on_select.is_some();
        true
    }

    fn layout(
        &self,
        state: &mut RowsState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let row = cx.px(self.row_height);
        let top = if self.header.is_some() {
            cx.px(self.header_height)
        } else {
            0
        };
        let natural = (self.count as i64 * row as i64 + top as i64).min(i32::MAX as i64 / 4) as i32;
        let size = limits.fit(limits.full_width(cx.px(240)), natural);
        if cx.is_measuring() {
            return size;
        }
        state.area = Rect::from_edges(0, top.min(size.h), size.w, size.h);
        (state.row, state.count) = (row, self.count);
        state.strip = Bar::width(|v| cx.px(v));
        let now = cx.now();
        let extent = state.extent(now);
        state.scroll.limit(extent.last());
        if let Some(index) = state.show.take().filter(|i| *i < self.count) {
            let from = index as i64 * row as i64;
            let target = state.scroll.target();
            let to = offset_showing(target, extent.view, from, from + row as i64);
            if to != target {
                state.scroll.jump(to.min(extent.last()));
            }
        }
        let offset = state.scroll.value(now);
        let step = row.max(1) as i64;
        let first = (offset / step).max(0) as usize;
        let end = ((offset + extent.view + step - 1) / step).max(0) as usize;
        state.visible = first.min(self.count)..end.min(self.count);

        let mut elements: Vec<Element<M>> = Vec::with_capacity(state.visible.len() + 1);
        elements.extend(self.header.as_ref().map(|h| h(size.w, cx).key("header")));
        elements.extend(state.visible.clone().map(|index| {
            let row = Row {
                index,
                selected: self.selection.contains(index),
            };
            (self.build)(row).key(index)
        }));
        cx.set_children(children, elements);
        let mut rows = children.iter_mut();
        if self.header.is_some()
            && let Some(header) = rows.next()
        {
            cx.place(header, Limits::exactly(size.w, top), 0, 0);
        }
        for (child, index) in rows.zip(state.visible.clone()) {
            let y = index as i64 * step - offset;
            let y = state.area.y + y as i32;
            // A row of one line of text stands in the middle.
            let limits = Limits {
                min_h: 0,
                ..Limits::exactly(size.w, row)
            };
            let own = cx.place(child, limits, 0, y);
            cx.move_to(child, 0, y + (row - own.h) / 2);
        }
        size
    }

    fn paint(&self, state: &RowsState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        let now = cx.now();
        let header = self.header.is_some() as usize;
        let focused = cx.is_focused();
        cx.clipped(state.area, |cx| {
            let line = cx.theme().scale.hairline();
            for (child, index) in children[header.min(children.len())..]
                .iter()
                .zip(state.visible.clone())
            {
                let rect = state.row_rect(index, now);
                let selected = self.selection.contains(index);
                if self.lines {
                    let y = rect.bottom() - line;
                    cx.fill(Rect::new(rect.x, y, rect.w, line), cx.color(Tone::Line));
                }
                if selected {
                    let tone = if focused {
                        Tone::AccentPlane
                    } else {
                        Tone::Hover
                    };
                    cx.fill(rect, cx.color(tone));
                    // Selection has a shape besides its colour.
                    let depth = cx.px(5) as f32;
                    let (x, y) = (rect.x as f32, rect.y as f32 + rect.h as f32 / 2.0);
                    let mark = [(x, y - depth), (x + depth, y), (x, y + depth)];
                    cx.polygon(&mark, cx.color(Tone::Accent));
                } else if state.hovered == Some(index) && state.active {
                    cx.fill(rect, cx.color(Tone::Hover).with_alpha(150));
                }
                cx.child(child);
            }
            if cx.is_focus_visible()
                && let Some(caret) = state.known.caret()
            {
                cx.focus_inside(state.row_rect(caret, now), Chamfer::NONE);
            }
        });
        if header == 1
            && let Some(first) = children.first()
        {
            cx.child(first);
        }
        if state.count == 0 && cx.is_focus_visible() {
            cx.focus_inside(cx.area(), Chamfer::NONE);
        }
        state.bar.paint(true, state.area, &state.extent(now), cx);
    }

    fn event(
        &self,
        state: &mut RowsState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let now = cx.now();
        let extent = state.extent(now);
        if let Some(to) = state.bar.event(true, state.area, &extent, event, cx) {
            let smooth = !state.bar.is_grabbed();
            state.scroll_to(to, smooth, cx);
            return;
        }
        match event {
            Event::Tick => {
                cx.relayout();
                if state.scroll.is_moving(now) {
                    cx.tick();
                }
            }
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Pointer(p) => {
                let row = state.row_at(p.x, p.y, now);
                match p.action {
                    PointerAction::Move => {
                        if row != state.hovered {
                            state.hovered = row;
                            cx.repaint();
                        }
                    }
                    PointerAction::Down(button, clicks) if self.on_select.is_some() => {
                        if let Some(row) = row {
                            self.click(state, row, button, clicks, cx);
                        }
                    }
                    PointerAction::Up(Button::Left) => {
                        if let Some(pressed) = state.pressed.take()
                            && row == Some(pressed)
                        {
                            self.select(state, Selection::single(pressed), cx);
                        }
                    }
                    PointerAction::Wheel(_, dy) => {
                        if state.scroll_to(state.scroll.target() - dy as i64, true, cx) {
                            cx.handled();
                        }
                    }
                    _ => {}
                }
            }
            Event::Key(key) => self.key(state, key, cx),
            _ => {}
        }
    }

    fn reveal(
        &self,
        state: &mut RowsState,
        _: &mut Children<M>,
        rect: Rect,
        cx: &mut EventCx<'_, M>,
    ) -> Rect {
        // A control inside of a row that is only partly visible.
        let target = state.scroll.target();
        let from = (rect.y - state.area.y) as i64 + state.scroll.value(cx.now());
        let to = offset_showing(target, state.area.h as i64, from, from + rect.h as i64);
        state.scroll_to(to, true, cx);
        let y = from - state.scroll.target() + state.area.y as i64;
        Rect::new(rect.x, y as i32, rect.w, rect.h)
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn claims_pointer(&self, state: &RowsState, x: i32, y: i32) -> bool {
        let extent = state.extent(Duration::MAX);
        Bar::claims(true, state.area, &extent, state.strip, x, y)
    }

    fn clips(&self) -> bool {
        true
    }

    fn focus(&self, state: &RowsState) -> Focus {
        let scrolls = state.extent(Duration::MAX).is_scrollable();
        if self.on_select.is_some() || scrolls {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn menu_anchor(&self, state: &RowsState) -> Option<Rect> {
        let caret = state.known.caret()?;
        // At the text of the row, not at its edge.
        let row = state.row_rect(caret, Duration::MAX);
        let inset = state.strip;
        Some(Rect::from_edges(
            row.x + inset,
            row.y,
            row.right(),
            row.bottom(),
        ))
    }

    fn semantics(&self, _: &RowsState) -> Option<Semantics> {
        let value = alloc::format!("{}/{}", self.selection.len(), self.count);
        Some(Semantics::new(self.role, self.label.as_str()).value(value))
    }
}
