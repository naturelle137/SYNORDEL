//! Text field for one line.

use super::textedit::{Cursoring, can, finish};
use super::{icon_button, menu};
use crate::context::{Placement, PointerAction};
use crate::element::{Children, Element, ElementExt, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Cursor, Key};
use crate::text::{Document, Reaction, command, move_to, react};
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Color, Icon, Rect, TextLayout};

pub struct TextField<M> {
    value: String,
    placeholder: String,
    label: String,
    icon: Option<Icon>,
    role: TextRole,
    secret: bool,
    problem: bool,
    enabled: bool,
    bare: bool,
    selects: bool,
    clear: Option<String>,
    on_input: Option<Box<dyn Fn(String) -> M>>,
    on_submit: Option<M>,
}

/// Field for one line. The application owns the text: it stores what
/// `.on_input(…)` sends and passes it in again.
pub fn text_field<M>(value: impl Into<String>) -> TextField<M> {
    TextField {
        value: value.into(),
        placeholder: String::new(),
        label: String::new(),
        icon: None,
        role: TextRole::Body,
        secret: false,
        problem: false,
        enabled: true,
        bare: false,
        selects: false,
        clear: None,
        on_input: None,
        on_submit: None,
    }
}

impl<M> TextField<M> {
    pub fn on_input(mut self, message: impl Fn(String) -> M + 'static) -> Self {
        self.on_input = Some(Box::new(message));
        self
    }

    /// Enter.
    pub fn on_submit(mut self, message: M) -> Self {
        self.on_submit = Some(message);
        self
    }

    /// Shown while the field is empty.
    pub fn placeholder(self, text: impl Into<String>) -> Self {
        Self {
            placeholder: text.into(),
            ..self
        }
    }

    /// Name for assistive technology if the text beside it does not say it.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn icon(self, name: &str) -> Self {
        Self {
            icon: Icon::named(name),
            ..self
        }
    }

    /// Larger text, for example for the name of an object or the intent.
    pub fn role(self, role: TextRole) -> Self {
        Self { role, ..self }
    }

    /// Shows points instead of the characters.
    pub fn secret(self) -> Self {
        Self {
            secret: true,
            ..self
        }
    }

    /// The value is not valid. Say below the field what is wrong.
    pub fn problem(self, problem: bool) -> Self {
        Self { problem, ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    /// Without plane and line, for a field that is a bar of its own.
    pub fn bare(self) -> Self {
        Self { bare: true, ..self }
    }

    /// Everything is selected when it gets the focus, so that typing replaces
    /// it: for a value that is there to be changed as a whole.
    pub fn select_on_focus(self) -> Self {
        Self {
            selects: true,
            ..self
        }
    }

    /// Adds a button that empties the field; `label` is its tooltip.
    pub fn clearable(self, label: impl Into<String>) -> Self {
        Self {
            clear: Some(label.into()),
            ..self
        }
    }

    fn is_active(&self) -> bool {
        self.enabled && self.on_input.is_some()
    }
}

impl<M: Clone + 'static> From<TextField<M>> for Element<M> {
    fn from(field: TextField<M>) -> Self {
        let clear = match (&field.clear, &field.on_input) {
            (Some(label), Some(on_input)) if field.enabled && !field.value.is_empty() => {
                let button = icon_button("close", label.as_str());
                Some(button.compact().on_press(on_input(String::new())))
            }
            _ => None,
        };
        let children: Vec<Element<M>> = clear.into_iter().map(|b| b.key("clear")).collect();
        Element::with_children(field, children)
    }
}

pub struct FieldState {
    document: Document,
    cursor: Cursoring,
    /// Pixels scrolled to the left.
    offset: i32,
    /// Box of the text, without icon and button.
    text: Rect,
}

impl Default for FieldState {
    fn default() -> Self {
        Self {
            document: Document::single_line(""),
            cursor: Cursoring::default(),
            offset: 0,
            text: Rect::EMPTY,
        }
    }
}

const POINT: &str = "•";

impl<M: Clone + 'static> TextField<M> {
    /// Text as shown, and an offset in it.
    fn shown(&self, document: &Document, at: usize) -> (String, usize) {
        let text = document.text();
        if !self.secret {
            return (text, at);
        }
        let before = text[..at].chars().count() * POINT.len();
        (POINT.repeat(text.chars().count()), before)
    }

    /// Offset in the text for one in the shown text.
    fn original(&self, document: &Document, at: usize) -> usize {
        if !self.secret {
            return at;
        }
        let text = document.text();
        let mut offsets = text.char_indices().map(|(i, _)| i).chain([text.len()]);
        offsets.nth(at / POINT.len()).unwrap_or(text.len())
    }

    fn text_layout(&self, document: &Document, cx: &mut crate::context::Core) -> Rc<TextLayout> {
        let style = cx.theme.text(self.role);
        let (text, _) = self.shown(document, 0);
        cx.text.get(
            &cx.fonts.system,
            &text,
            &style,
            &[],
            &LayoutOptions::default(),
        )
    }

    /// Keeps the caret in the visible part.
    fn follow_caret(&self, state: &mut FieldState, core: &mut crate::context::Core) {
        let layout = self.text_layout(&state.document, core);
        let caret = state.document.selection().caret;
        let x = layout.caret(self.shown(&state.document, caret).1).x as i32;
        let (view, line) = (state.text.w, core.theme.px(1).max(1));
        let last = (layout.width() + line - view).max(0);
        state.offset = state.offset.min(x).max(x + line - view).clamp(0, last);
    }

    /// Reports the new text if there is one.
    fn after<R>(
        &self,
        state: &mut FieldState,
        edited: bool,
        cx: &mut EventCx<'_, M>,
        result: R,
    ) -> R {
        state.cursor.touch(cx.now());
        self.follow_caret(state, cx.core);
        if let Some(on_input) = self.on_input.as_ref().filter(|_| edited) {
            cx.emit(on_input(state.document.text()));
        }
        cx.repaint();
        result
    }
}

impl<M: Clone + 'static> Widget<M> for TextField<M> {
    type State = FieldState;

    fn init(&self, state: &mut FieldState, _: &mut UpdateCx<'_>) {
        state.document.replace_all(&self.value);
    }

    fn update(&self, _: &Self, state: &mut FieldState, _: &mut UpdateCx<'_>) -> bool {
        if state.document.text() != self.value {
            state.document.replace_all(&self.value);
        }
        true
    }

    fn layout(
        &self,
        state: &mut FieldState,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let line = cx.theme().text(self.role).line_height;
        let height = cx.px(size::CONTROL).max(line + cx.px(12));
        let size = limits.fit(cx.px(240), height);
        let own = self.text_layout(&state.document, cx.core);
        cx.set_baseline(Some((size.h - own.height()) / 2 + own.first_baseline()));
        let padding = if self.bare { 0 } else { cx.px(10) };
        let mut left = padding;
        if self.icon.is_some() {
            left += cx.px(size::ICON + 8);
        }
        let mut right = size.w - padding;
        if let Some(clear) = children.first_mut() {
            let button = cx.place(clear, Limits::up_to(size.w, size.h), 0, 0);
            right = size.w - button.w - cx.px(4);
            cx.move_to(clear, right, (size.h - button.h) / 2);
        }
        if !cx.is_measuring() {
            state.text = Rect::from_edges(left.min(right), 0, right, size.h);
            self.follow_caret(state, cx.core);
        }
        size
    }

    fn paint(&self, state: &FieldState, children: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let hair = cx.theme().scale.hairline();
        let active = self.is_active();
        let focused = cx.is_focused() && active;
        if !self.bare {
            let (tone, width) = match (self.problem, focused, active) {
                (true, true, _) => (Tone::Danger, cx.px(2)),
                (true, ..) => (Tone::Danger, hair),
                (_, true, _) => (Tone::Accent, cx.px(2)),
                (_, _, true) => (Tone::LineStrong, hair),
                _ => (Tone::Line, hair),
            };
            let fill = if active {
                cx.color(Tone::Raised)
            } else {
                Color::TRANSPARENT
            };
            let edge = (cx.color(tone), width);
            cx.shape(area, Chamfer::control(cx.px(size::CUT)), fill, Some(edge));
        }
        if let Some(icon) = &self.icon {
            let (side, x) = (cx.px(size::ICON), if self.bare { 0 } else { cx.px(10) });
            let color = cx.color(Tone::TextSecondary);
            cx.icon(icon, x, (area.h - side) / 2, side, color, color);
        }
        let layout = self.text_layout(&state.document, cx.core);
        let selection = state.document.selection();
        let box_ = state.text;
        let y = (area.h - layout.height()) / 2;
        // One pixel more for the caret at the ends.
        let clip = Rect::from_edges(box_.x - hair, 0, box_.right() + hair, area.h);
        cx.clipped(clip, |cx| {
            let x = box_.x - state.offset;
            if state.document.is_empty() && !self.placeholder.is_empty() {
                let room = Rect::new(box_.x, 0, box_.w, area.h);
                cx.label(
                    &self.placeholder,
                    self.role,
                    Tone::TextDisabled,
                    room,
                    Align::Start,
                );
            }
            let range = selection.range();
            let from = self.shown(&state.document, range.start).1;
            let to = self.shown(&state.document, range.end).1;
            if from < to && focused {
                for r in layout.selection(from..to) {
                    cx.fill(r.translate(x, y), cx.color(Tone::AccentPlane));
                }
            }
            let tone = if active {
                Tone::Text
            } else {
                Tone::TextDisabled
            };
            cx.draw_text(&layout, x, y, cx.color(tone));
            if focused && state.cursor.is_caret_visible(cx) {
                let at = self.shown(&state.document, selection.caret).1;
                let caret = layout.caret(at);
                let rect = Rect::new(
                    x + caret.x as i32,
                    y + caret.top,
                    cx.px(1).max(1),
                    caret.height,
                );
                cx.fill(rect, cx.color(Tone::Text));
            }
        });
        cx.children(children);
    }

    fn event(
        &self,
        state: &mut FieldState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if !self.is_active() {
            return;
        }
        match event {
            Event::Pointer(p) => {
                let at = |state: &FieldState, cx: &mut EventCx<'_, M>| {
                    let layout = self.text_layout(&state.document, cx.core);
                    let hit = layout.hit((p.x - state.text.x + state.offset) as f32, 0);
                    self.original(&state.document, hit)
                };
                match p.action {
                    PointerAction::Move => {
                        cx.set_cursor(Cursor::Text);
                        if state.cursor.dragging.is_some() {
                            let at = at(state, cx);
                            state.cursor.drag(&mut state.document, at);
                            self.after(state, false, cx, ());
                        }
                    }
                    PointerAction::Down(Button::Left, clicks) => {
                        let at = at(state, cx);
                        // Points do not show where words are.
                        let clicks = if self.secret && clicks > 1 { 3 } else { clicks };
                        let extend = p.modifiers.shift;
                        state.cursor.press(&mut state.document, at, clicks, extend);
                        self.after(state, false, cx, ());
                        cx.handled();
                    }
                    PointerAction::Down(Button::Right, _) => {
                        let at = at(state, cx);
                        if !state.document.selection().range().contains(&at) {
                            move_to(&mut state.document, at, false);
                        }
                        let document = &state.document;
                        let menu = menu::edit_menu(cx.locale(), |c| can(document, c), true);
                        cx.open_popup(menu::element(menu), Placement::At(p.x, p.y));
                        cx.handled();
                    }
                    PointerAction::Up(_) => state.cursor.dragging = None,
                    _ => {}
                }
            }
            Event::Key(key) => {
                let shift = key.modifiers.shift;
                let plain = !key.modifiers.control && !key.modifiers.alt;
                match key.key() {
                    Key::Home if plain => move_to(&mut state.document, 0, shift),
                    Key::End if plain => {
                        let end = state.document.len();
                        move_to(&mut state.document, end, shift);
                    }
                    Key::Enter if plain => {
                        if let Some(message) = &self.on_submit
                            && !key.repeat
                        {
                            cx.emit(message.clone());
                            cx.handled();
                        }
                        return;
                    }
                    Key::Tab | Key::Escape => return,
                    _ => {
                        let mut reaction = react(&mut state.document, key, cx.now());
                        if reaction == Reaction::None {
                            return;
                        }
                        // A secret does not leave its field.
                        if self.secret && matches!(reaction, Reaction::Copy | Reaction::Cut) {
                            reaction = Reaction::Moved;
                        }
                        let edited = finish(&mut state.document, reaction, cx);
                        self.after(state, edited, cx, ());
                        return cx.handled();
                    }
                }
                self.after(state, false, cx, ());
                cx.handled();
            }
            Event::Edit(edit) => {
                let reaction = command(&mut state.document, *edit);
                let edited = finish(&mut state.document, reaction, cx);
                self.after(state, edited, cx, ());
            }
            Event::Paste(text) => {
                state.document.insert(text, None);
                self.after(state, true, cx, ());
            }
            Event::Focus(on) => {
                // Arriving by keyboard selects all, as forms expect.
                if *on && (cx.core.focus_visible || self.selects) {
                    state.document.select_all();
                }
                state.cursor.touch(cx.now());
                cx.repaint();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &FieldState) -> Focus {
        if self.is_active() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &FieldState) -> Option<Semantics> {
        let label = if self.label.is_empty() {
            &self.placeholder
        } else {
            &self.label
        };
        let value = if self.secret { "" } else { &self.value };
        let semantics = Semantics::new(Role::TextField, label.as_str());
        Some(semantics.value(value).enabled(self.is_active()))
    }
}
