//! Editor for long texts.
//!
//! Only the paragraphs on screen are shaped. The position is remembered as
//! "this paragraph, so many pixels in", and heights of paragraphs nobody has
//! seen yet are estimated for the scrollbar. Opening, typing and jumping
//! therefore take the same time in a line and in a megabyte.

use super::menu;
use super::scroll::{Bar, Extent, Glide};
use super::textedit::{Cursoring, can, finish};
use crate::context::{Core, Placement, PointerAction};
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::hash::Hash64;
use crate::input::{Button, Cursor, Key, KeyEvent};
use crate::text::{
    Document, Position, Reaction, Selection, Shown, TextBuffer, command, find_in, folded, move_to,
    react,
};
use crate::theme::{TextRole, Theme, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use core::time::Duration;
use synordel_gfx::text::{Align, LayoutOptions, Span};
use synordel_gfx::{Rect, TextLayout, TextStyle};

/// Look of a part of a line, see [`EditorView::styled`].
#[derive(Clone, Debug, PartialEq)]
pub struct Mark {
    pub range: Range<usize>,
    pub role: Option<TextRole>,
    pub tone: Option<Tone>,
    /// Drawn in place of the characters, which keep their room.
    pub sign: Option<Sign>,
}

/// What stands for the beginning of a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sign {
    Bullet,
    /// A box; a press on it sends the message of [`EditorView::on_sign`].
    Box {
        ticked: bool,
    },
    /// Line beside the whole paragraph.
    Bar,
}

/// How a unit of the text looks, such as a link, see [`EditorView::units`].
#[derive(Clone, Debug, PartialEq)]
pub struct UnitLook {
    /// Shown behind the label.
    pub suffix: String,
    pub tone: Tone,
    pub line: Underline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Underline {
    Solid,
    Dashed,
}

/// Side of the box of a task, logical.
pub(super) const BOX: i32 = 14;

pub struct EditorView<M> {
    buffer: TextBuffer,
    role: TextRole,
    placeholder: String,
    label: String,
    padding: (i32, i32),
    max_width: i32,
    read_only: bool,
    search: Vec<char>,
    #[allow(clippy::type_complexity)]
    style: Option<Rc<dyn Fn(&str) -> Vec<Mark>>>,
    on_change: Option<M>,
    on_sign: Option<Rc<dyn Fn(usize) -> M>>,
    #[allow(clippy::type_complexity)]
    looks: Option<(u64, Rc<dyn Fn(&str) -> UnitLook>)>,
    on_unit: Option<Rc<dyn Fn(usize) -> M>>,
    on_select: Option<M>,
}

/// Editor of a [`TextBuffer`] the application keeps. Fills the offered space.
pub fn editor<M>(buffer: &TextBuffer) -> EditorView<M> {
    EditorView {
        buffer: buffer.clone(),
        role: TextRole::Reading,
        placeholder: String::new(),
        label: String::new(),
        padding: (24, 16),
        max_width: 720,
        read_only: false,
        search: Vec::new(),
        style: None,
        on_change: None,
        on_sign: None,
        looks: None,
        on_unit: None,
        on_select: None,
    }
}

impl<M> EditorView<M> {
    /// Sent after every change. The text is in the buffer; save it with a
    /// keyed [`crate::Task::after`], not at once.
    pub fn on_change(mut self, message: M) -> Self {
        self.on_change = Some(message);
        self
    }

    pub fn role(self, role: TextRole) -> Self {
        Self { role, ..self }
    }

    /// Shown while the text is empty.
    pub fn placeholder(self, text: impl Into<String>) -> Self {
        Self {
            placeholder: text.into(),
            ..self
        }
    }

    /// Name for assistive technology.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    /// Space at the sides and above and below the text.
    pub fn margins(self, x: i32, y: i32) -> Self {
        Self {
            padding: (x, y),
            ..self
        }
    }

    /// Longest line; wider areas keep the text in the middle.
    pub fn line_width(self, width: i32) -> Self {
        Self {
            max_width: width,
            ..self
        }
    }

    pub fn read_only(self, read_only: bool) -> Self {
        Self { read_only, ..self }
    }

    /// Marks all places with this text. Go to one with [`Document::find`].
    pub fn search(self, query: &str) -> Self {
        Self {
            search: folded(query),
            ..self
        }
    }

    /// Styles parts of a paragraph, for example headings. Must depend on
    /// nothing but the text it receives.
    pub fn styled(self, style: impl Fn(&str) -> Vec<Mark> + 'static) -> Self {
        Self {
            style: Some(Rc::new(style)),
            ..self
        }
    }

    /// How the units of the document look, from their source. `key` changes
    /// whenever `look` would answer differently.
    pub fn units(self, key: u64, look: impl Fn(&str) -> UnitLook + 'static) -> Self {
        Self {
            looks: Some((key, Rc::new(look))),
            ..self
        }
    }

    /// A click on a unit, with the place in the text where it begins.
    pub fn on_unit(self, message: impl Fn(usize) -> M + 'static) -> Self {
        Self {
            on_unit: Some(Rc::new(message)),
            ..self
        }
    }

    /// Sent when the caret or the selection has moved without a change.
    pub fn on_select(mut self, message: M) -> Self {
        self.on_select = Some(message);
        self
    }

    /// A press on the box of a task, with the place in the text where its
    /// characters begin.
    pub fn on_sign(self, message: impl Fn(usize) -> M + 'static) -> Self {
        Self {
            on_sign: Some(Rc::new(message)),
            ..self
        }
    }
}

super::leaf!(EditorView<M>);

/// Styles of the marked parts of a paragraph in the style `base`.
pub(super) fn spans(theme: &Theme, base: &TextStyle, marks: Vec<Mark>) -> Vec<Span> {
    let none = synordel_gfx::Color::TRANSPARENT;
    let span = |mark: Mark| {
        // The same room whatever the characters are.
        let room = |size| TextStyle {
            size,
            line_height: base.line_height,
            ..theme.text(TextRole::Mono)
        };
        let own = mark.role.map_or(*base, |role| match role {
            // Weight and font inside of a line keep its size.
            TextRole::Strong | TextRole::Mono => TextStyle {
                size: base.size,
                line_height: base.line_height,
                ..theme.text(role)
            },
            _ => theme.text(role),
        });
        Span {
            range: mark.range,
            style: match (mark.sign, mark.tone) {
                // `- [ ] ` is a long word for a small box.
                (Some(Sign::Box { .. }), _) => room(base.size / 2.0).color(none),
                (Some(_), _) => room(base.size).color(none),
                (None, Some(tone)) => own.color(theme.color(tone)),
                (None, None) => own,
            },
        }
    };
    marks.into_iter().map(span).collect()
}

/// A shaped paragraph. Places are those of the source.
struct Shaped {
    layout: Rc<TextLayout>,
    shown: Shown,
    /// Of each unit, in order.
    looks: Vec<UnitLook>,
    length: usize,
}

impl Shaped {
    fn height(&self) -> i32 {
        self.layout.height()
    }

    fn caret(&self, at: usize) -> synordel_gfx::text::Caret {
        self.layout.caret(self.shown.show(at))
    }

    fn line_of(&self, at: usize) -> usize {
        self.layout.line_of(self.shown.show(at))
    }

    fn hit(&self, x: f32, y: i32) -> usize {
        self.shown.source(self.layout.hit(x, y))
    }

    fn hit_line(&self, line: usize, x: f32) -> usize {
        self.shown.source(self.layout.hit_line(line, x))
    }

    fn selection(&self, range: Range<usize>) -> Vec<Rect> {
        let range = self.shown.show(range.start)..self.shown.show(range.end);
        self.layout.selection(range)
    }
}

/// The text as styles see it: what is written in a unit is not structure.
fn masked(display: &str, shown: &Shown) -> Option<String> {
    if shown.units().is_empty() {
        return None;
    }
    let mut out = String::with_capacity(display.len());
    let mut at = 0;
    for (_, unit) in shown.units() {
        out.push_str(&display[at..unit.start]);
        out.extend(unit.clone().map(|_| 'x'));
        at = unit.end;
    }
    out.push_str(&display[at..]);
    Some(out)
}

/// The marks of the text around the units, and one for each unit with the
/// role of the text it stands in.
fn with_units(marks: Vec<Mark>, shown: &Shown, looks: &[UnitLook]) -> Vec<Mark> {
    if shown.units().is_empty() {
        return marks;
    }
    let units: Vec<&Range<usize>> = shown.units().iter().map(|unit| &unit.1).collect();
    let mut out: Vec<Mark> = Vec::with_capacity(marks.len() + units.len());
    for mark in &marks {
        let mut from = mark.range.start;
        for unit in &units {
            if unit.end <= from || unit.start >= mark.range.end {
                continue;
            }
            if unit.start > from {
                out.push(Mark {
                    range: from..unit.start,
                    ..mark.clone()
                });
            }
            from = unit.end;
        }
        if from < mark.range.end {
            out.push(Mark {
                range: from..mark.range.end,
                ..mark.clone()
            });
        }
    }
    for (unit, look) in units.iter().zip(looks) {
        let around = marks
            .iter()
            .find(|mark| mark.range.start <= unit.start && unit.start < mark.range.end);
        out.push(Mark {
            range: (*unit).clone(),
            role: around.and_then(|mark| mark.role),
            tone: Some(look.tone),
            sign: None,
        });
    }
    out.sort_by_key(|mark| mark.range.start);
    out
}

#[derive(Default)]
pub struct EditorState {
    size: Size,
    /// Left edge and width of the text, and space above and below it.
    left: i32,
    width: i32,
    margin: i32,
    /// Pixels of the first shown paragraph above the edge.
    into: i32,
    /// Scrolling on its way: how far it goes and how far it has come.
    glide: Glide,
    done: i64,
    bar: Bar,
    scrollable: bool,
    strip: i32,
    cursor: Cursoring,
    pointer: (i32, i32),
    /// Column to return to when moving up and down.
    column: Option<f32>,
    revision: u64,
    selection: Selection,
    show_caret: bool,
    /// Caret as painted last, for the menu key.
    caret: core::cell::Cell<Rect>,
    /// The unit the button went down on.
    pressed: Option<usize>,
}

/// Measures and finds things. Borrows everything it needs, because layout,
/// events and painting have different contexts.
struct View<'a, M> {
    editor: &'a EditorView<M>,
    core: &'a mut Core,
    document: &'a mut Document,
    state: &'a mut EditorState,
}

impl<M> EditorView<M> {
    /// Shaped paragraph of `width` pixels.
    fn layout_piece(&self, core: &mut Core, document: &Document, text: &str, width: i32) -> Shaped {
        let mut looks = Vec::new();
        let atoms = document.atoms_in(text);
        for atom in &atoms {
            let source = &text[atom.range.clone()];
            looks.push(match &self.looks {
                Some((_, look)) => look(source),
                None => UnitLook {
                    suffix: String::new(),
                    tone: Tone::AccentText,
                    line: Underline::Solid,
                },
            });
        }
        let mut suffixes = looks.iter().map(|look| look.suffix.as_str());
        let shown = Shown::new(text, atoms, |_| suffixes.next().unwrap_or_default().into());
        let display = shown.text(text);
        let base = core.theme.text(self.role);
        let mask = masked(display, &shown);
        let styled = mask.as_deref().unwrap_or(display);
        let marks = self.style.as_ref().map(|style| style(styled));
        let marks = with_units(marks.unwrap_or_default(), &shown, &looks);
        let spans = spans(&core.theme, &base, marks);
        let options = LayoutOptions::paragraph(width as f32);
        let layout = core
            .text
            .get(&core.fonts.system, display, &base, &spans, &options);
        Shaped {
            layout,
            shown,
            looks,
            length: text.len(),
        }
    }

    /// Signs of a paragraph with their place in it and the room of their
    /// characters.
    fn signs(&self, text: &str, shaped: &Shaped) -> Vec<(Sign, usize, Rect)> {
        let display = shaped.shown.text(text);
        let mask = masked(display, &shaped.shown);
        let styled = mask.as_deref().unwrap_or(display);
        let marks = self.style.as_ref().map(|style| style(styled));
        let signs = marks.into_iter().flatten().filter_map(|mark| {
            let room = shaped.layout.selection(mark.range.clone());
            let start = shaped.shown.source(mark.range.start);
            Some((mark.sign?, start, room.first().copied()?))
        });
        signs.collect()
    }

    /// The box of a task in the room of its characters.
    fn box_in(room: Rect, side: i32) -> Rect {
        Rect::new(room.x, room.y + (room.h - side) / 2, side, side)
    }

    /// Everything the height of a paragraph depends on besides its text.
    fn height_key(&self, core: &Core, width: i32) -> u64 {
        let mut hash = Hash64::new();
        hash.word(width as u64)
            .word(self.role as u64)
            .word(core.theme.scale.percent() as u64)
            .word(self.style.is_some() as u64)
            .word(self.looks.as_ref().map_or(0, |looks| looks.0));
        // 0 marks paragraphs without a height.
        hash.finish() | 1
    }
}

impl<M: 'static> View<'_, M> {
    fn layout(&mut self, piece: usize) -> Shaped {
        let key = self.editor.height_key(self.core, self.state.width);
        let piece = &self.document.pieces()[piece];
        let layout =
            self.editor
                .layout_piece(self.core, self.document, &piece.text, self.state.width);
        piece.height.set((key, layout.height()));
        layout
    }

    fn last(&self) -> usize {
        self.document.pieces().len() - 1
    }

    /// Space above and below a paragraph: the margins at the ends.
    fn around(&self, piece: usize) -> (i32, i32) {
        let margin = |at_end: bool| if at_end { self.state.margin } else { 0 };
        (margin(piece == 0), margin(piece == self.last()))
    }

    fn height(&mut self, piece: usize) -> i32 {
        let (above, below) = self.around(piece);
        let key = self.editor.height_key(self.core, self.state.width);
        let known = self.document.pieces()[piece].height.get();
        let own = if known.0 == key {
            known.1
        } else {
            self.layout(piece).height()
        };
        above + own + below
    }

    /// Height of the whole text and of what is above the first shown
    /// paragraph; paragraphs not seen yet are estimated.
    fn extent(&self) -> Extent {
        let key = self.editor.height_key(self.core, self.state.width);
        let style = self.core.theme.text(self.editor.role);
        let per_line = (self.state.width as f32 / (style.size * 0.5)).max(1.0) as usize;
        let mut content = 2 * self.state.margin as i64;
        let mut before = 0;
        for (i, piece) in self.document.pieces().iter().enumerate() {
            if i == self.document.top {
                before = content - self.state.margin as i64;
            }
            let (known, height) = piece.height.get();
            content += if known == key {
                height as i64
            } else {
                (piece.text.len() / per_line + 1) as i64 * style.line_height as i64
            };
        }
        let above = if self.document.top > 0 {
            self.state.margin as i64
        } else {
            0
        };
        Extent {
            view: self.state.size.h as i64,
            content,
            offset: before + above + self.state.into as i64,
        }
    }

    /// Makes the position valid: inside of a paragraph, no empty space above
    /// or, unless the text is short, below.
    fn normalize(&mut self) {
        self.document.top = self.document.top.min(self.last());
        for from_the_end in [false, true] {
            while self.state.into < 0 {
                if self.document.top == 0 {
                    self.state.into = 0;
                    break;
                }
                self.document.top -= 1;
                self.state.into += self.height(self.document.top);
            }
            while self.document.top < self.last() {
                let height = self.height(self.document.top);
                if self.state.into < height {
                    break;
                }
                self.state.into -= height;
                self.document.top += 1;
            }
            if from_the_end {
                break;
            }
            let mut filled = -self.state.into;
            let mut piece = self.document.top;
            while filled < self.state.size.h && piece <= self.last() {
                filled += self.height(piece);
                piece += 1;
            }
            if filled >= self.state.size.h {
                break;
            }
            self.state.into -= self.state.size.h - filled;
        }
    }

    /// Scrolls at once. Returns whether anything moved.
    fn scroll_by(&mut self, pixels: i64) -> bool {
        let before = (self.document.top, self.state.into);
        self.state.into = (self.state.into as i64 + pixels).clamp(-(1 << 30), 1 << 30) as i32;
        self.normalize();
        before != (self.document.top, self.state.into)
    }

    /// Scrolls to a distance from the start, for the scrollbar.
    fn scroll_to(&mut self, offset: i64) {
        let extent = self.extent();
        if offset >= extent.last() {
            self.document.top = self.last();
            self.state.into = self.height(self.document.top);
            return self.normalize();
        }
        let key = self.editor.height_key(self.core, self.state.width);
        let style = self.core.theme.text(self.editor.role);
        let per_line = (self.state.width as f32 / (style.size * 0.5)).max(1.0) as usize;
        let mut rest = offset;
        let mut found = self.last();
        for (i, piece) in self.document.pieces().iter().enumerate() {
            let (known, height) = piece.height.get();
            let own = if known == key {
                height as i64
            } else {
                (piece.text.len() / per_line + 1) as i64 * style.line_height as i64
            };
            let own = own + if i == 0 { self.state.margin as i64 } else { 0 };
            if rest < own {
                found = i;
                break;
            }
            rest -= own;
        }
        self.document.top = found;
        self.state.into = rest as i32;
        self.normalize();
    }

    /// Top of a paragraph on the surface, if it is on screen.
    fn top_of(&mut self, piece: usize) -> Option<i32> {
        if piece < self.document.top {
            return None;
        }
        let mut y = -self.state.into;
        for i in self.document.top..piece {
            y += self.height(i);
            if y > self.state.size.h {
                return None;
            }
        }
        Some(y + self.around(piece).0)
    }

    /// Caret for an offset, relative to its paragraph.
    fn caret_in(&mut self, at: Position) -> synordel_gfx::text::Caret {
        self.layout(at.piece).caret(at.byte)
    }

    /// Scrolls as little as needed to show the caret.
    fn show_caret(&mut self) {
        let at = self.document.position(self.document.selection().caret);
        let caret = self.caret_in(at);
        let margin = (caret.height / 2).min(self.state.size.h / 4);
        let view = self.state.size.h;
        let near = self.top_of(at.piece).map(|y| y + caret.top);
        // Where the caret should be on screen.
        let wanted = match near {
            Some(y) if y >= margin && y + caret.height + margin <= view => return,
            Some(y) if y < margin && y > -view => margin,
            Some(y) if y < 2 * view => view - margin - caret.height,
            _ => view / 3,
        };
        self.document.top = at.piece;
        self.state.into = self.around(at.piece).0 + caret.top - wanted;
        self.normalize();
    }

    /// Offset in the text at a point of the widget.
    fn hit(&mut self, x: i32, y: i32) -> usize {
        let x = (x - self.state.left) as f32;
        let mut top = -self.state.into;
        let mut piece = self.document.top;
        loop {
            let height = self.height(piece);
            if y < top + height || piece == self.last() {
                break;
            }
            top += height;
            piece += 1;
        }
        let above = self.around(piece).0;
        let layout = self.layout(piece);
        let y = y - top - above;
        let byte = if y >= layout.height() && piece == self.last() {
            layout.length
        } else {
            layout.hit(x, y.max(0))
        };
        self.document.offset(Position { piece, byte })
    }

    /// The unit at a point of the widget, as the place where it begins.
    fn unit_at(&mut self, x: i32, y: i32) -> Option<usize> {
        self.editor.on_unit.as_ref()?;
        let at = self.hit(x, y);
        let p = self.document.position(at);
        let top = self.top_of(p.piece)?;
        let shaped = self.layout(p.piece);
        let x = x - self.state.left;
        let found = shaped.shown.units().iter().find(|(_, shown)| {
            let rooms = shaped.layout.selection(shown.clone());
            rooms.iter().any(|room| room.contains(x, y - top))
        });
        let byte = found?.0.start;
        Some(self.document.offset(Position { byte, ..p }))
    }

    /// The box of a task at a point of the widget, as a place in the text.
    fn box_at(&mut self, x: i32, y: i32) -> Option<usize> {
        self.editor.on_sign.as_ref()?;
        let at = self.hit(x, y);
        let p = self.document.position(at);
        let top = self.top_of(p.piece)?;
        let layout = self.layout(p.piece);
        let text = &self.document.pieces()[p.piece].text;
        let side = self.core.theme.px(BOX);
        // A little around it counts, too.
        let near = -self.core.theme.px(4);
        let signs = self.editor.signs(text, &layout);
        let found = signs.into_iter().find(|(sign, _, room)| {
            let area = EditorView::<M>::box_in(*room, side).inset(near);
            matches!(sign, Sign::Box { .. }) && area.contains(x - self.state.left, y - top)
        });
        let byte = found?.1;
        Some(self.document.offset(Position { byte, ..p }))
    }

    /// Offset one line up or down in the column `x`.
    fn line_step(&mut self, at: usize, x: f32, down: bool) -> Option<usize> {
        let mut p = self.document.position(at);
        let layout = self.layout(p.piece);
        let line = layout.line_of(p.byte);
        let (layout, line) = if down && line + 1 < layout.layout.lines().len() {
            (layout, line + 1)
        } else if !down && line > 0 {
            (layout, line - 1)
        } else if down {
            if p.piece == self.last() {
                return None;
            }
            p.piece += 1;
            (self.layout(p.piece), 0)
        } else {
            p.piece = p.piece.checked_sub(1)?;
            let layout = self.layout(p.piece);
            let last = layout.layout.lines().len() - 1;
            (layout, last)
        };
        p.byte = layout.hit_line(line, x);
        Some(self.document.offset(p))
    }

    /// Start or end of the visible line.
    fn line_edge(&mut self, at: usize, end: bool) -> usize {
        let mut p = self.document.position(at);
        let layout = self.layout(p.piece);
        // Beyond any line, but small enough to compute with.
        let x = if end { 1e7 } else { -1e7 };
        p.byte = layout.hit_line(layout.line_of(p.byte), x);
        self.document.offset(p)
    }

    /// Moves in the layout. Returns whether the key does that.
    fn move_by_key(&mut self, event: &KeyEvent) -> bool {
        let m = event.modifiers;
        if m.control || m.alt {
            return false;
        }
        let caret = self.document.selection().caret;
        let to = match event.key() {
            Key::Home => self.line_edge(caret, false),
            Key::End => self.line_edge(caret, true),
            key @ (Key::Up | Key::Down | Key::PageUp | Key::PageDown) => {
                let position = self.document.position(caret);
                let x = match self.state.column {
                    Some(x) => x,
                    None => self.caret_in(position).x,
                };
                self.state.column = Some(x);
                let down = matches!(key, Key::Down | Key::PageDown);
                let mut to = caret;
                let line = self.core.theme.text(self.editor.role).line_height;
                let page = (self.state.size.h / line.max(1) - 2).max(1);
                let paging = matches!(key, Key::PageUp | Key::PageDown);
                for _ in 0..if paging { page } else { 1 } {
                    match self.line_step(to, x, down) {
                        Some(next) => to = next,
                        // From the first and last line to the very end.
                        None => {
                            to = if down { self.document.len() } else { 0 };
                            break;
                        }
                    }
                }
                if paging {
                    let distance = (page * line) as i64;
                    self.scroll_by(if down { distance } else { -distance });
                }
                move_to(self.document, to, m.shift);
                return true;
            }
            _ => return false,
        };
        self.state.column = None;
        move_to(self.document, to, m.shift);
        true
    }
}

impl<M: Clone + 'static> EditorView<M> {
    fn view<'a>(
        &'a self,
        core: &'a mut Core,
        document: &'a mut Document,
        state: &'a mut EditorState,
    ) -> View<'a, M> {
        View {
            editor: self,
            core,
            document,
            state,
        }
    }

    /// Common end of everything that moved the caret or changed the text.
    fn after(&self, state: &mut EditorState, edited: bool, cx: &mut EventCx<'_, M>) {
        state.cursor.touch(cx.now());
        let moved;
        {
            let bounds = cx.bounds();
            let mut document = self.buffer.0.borrow_mut();
            let mut view = self.view(cx.core, &mut document, state);
            view.normalize();
            view.show_caret();
            let at = view.document.position(view.document.selection().caret);
            let caret = view.caret_in(at);
            if let Some(top) = view.top_of(at.piece) {
                let x = bounds.x + view.state.left + caret.x as i32;
                let y = bounds.y + top + caret.top;
                let rect = Rect::new(x, y, 1, caret.height);
                view.document.set_caret_on_screen(rect);
            }
            moved = state.selection != document.selection();
            state.selection = document.selection();
            state.revision = document.revision();
        }
        if let Some(message) = self.on_change.as_ref().filter(|_| edited) {
            cx.emit(message.clone());
        } else if let Some(message) = self.on_select.as_ref().filter(|_| moved) {
            cx.emit(message.clone());
        }
        cx.repaint();
    }

    fn key(&self, state: &mut EditorState, key: &KeyEvent, cx: &mut EventCx<'_, M>) {
        let m = key.modifiers;
        let mut document = self.buffer.0.borrow_mut();
        if self.view(cx.core, &mut document, state).move_by_key(key) {
            drop(document);
            self.after(state, false, cx);
            return cx.handled();
        }
        let inserted = match key.key() {
            Key::Enter if !m.control && !m.alt => {
                // A new paragraph starts where this one does.
                let caret = document.selection().range().start;
                let p = document.position(caret);
                let line = &document.pieces()[p.piece].text[..p.byte];
                let indent = line.len() - line.trim_start_matches([' ', '\t']).len();
                Some(alloc::format!("\n{}", &line[..indent]))
            }
            Key::Tab if m == crate::Modifiers::NONE => Some(String::from("\t")),
            Key::Tab | Key::Escape => return,
            _ => None,
        };
        let reaction = match inserted {
            Some(_) if self.read_only => return,
            Some(text) => {
                document.insert(&text, Some(cx.now()));
                Reaction::Edited
            }
            None if self.read_only => {
                // Try it on nothing: only movements and copying count.
                let copies = m.control && key.character() == Some('c');
                let selects = m.control && key.character() == Some('a');
                let moves = matches!(key.key(), Key::Left | Key::Right | Key::Home | Key::End);
                if !(copies || selects || moves) {
                    return;
                }
                react(&mut document, key, cx.now())
            }
            None => react(&mut document, key, cx.now()),
        };
        if reaction == Reaction::None {
            return;
        }
        state.column = None;
        let edited = finish(&mut document, reaction, cx);
        drop(document);
        self.after(state, edited, cx);
        cx.handled();
    }

    fn glide<'a>(&self, state: &mut EditorState, distance: i64, cx: &mut EventCx<'a, M>) -> bool {
        let (now, motion) = (cx.now(), cx.theme().motion);
        let mut document = self.buffer.0.borrow_mut();
        // Look whether there is anywhere to go before taking the event.
        let before = (document.top, state.into);
        let mut view = self.view(cx.core, &mut document, state);
        if !view.scroll_by(distance.signum()) {
            return false;
        }
        (document.top, state.into) = before;
        let open = if state.glide.is_moving(now) {
            state.glide.target() - state.done
        } else {
            0
        };
        state.done = 0;
        state.glide.jump(0);
        // A change of direction forgets the rest of the way.
        let open = if open.signum() == distance.signum() {
            open
        } else {
            0
        };
        state.glide.go(open + distance, now, motion);
        drop(document);
        self.advance(state, cx);
        true
    }

    fn advance(&self, state: &mut EditorState, cx: &mut EventCx<'_, M>) {
        let at = state.glide.value(cx.now());
        let distance = at - state.done;
        state.done = at;
        let moving = state.glide.is_moving(cx.now());
        let mut document = self.buffer.0.borrow_mut();
        self.view(cx.core, &mut document, state).scroll_by(distance);
        if moving {
            cx.tick();
        }
        cx.repaint();
    }
}

impl<M: Clone + 'static> Widget<M> for EditorView<M> {
    type State = EditorState;

    fn init(&self, state: &mut EditorState, _: &mut UpdateCx<'_>) {
        let document = self.buffer.read();
        state.selection = document.selection();
        state.revision = document.revision();
        // A new editor that begins somewhere shows the place.
        state.show_caret = state.selection.caret > 0;
    }

    fn update(&self, old: &Self, state: &mut EditorState, _: &mut UpdateCx<'_>) -> bool {
        let document = self.buffer.read();
        if !self.buffer.is_same(&old.buffer) {
            state.into = 0;
            state.column = None;
        } else if document.selection() != state.selection {
            // The application went to a match or undid something.
            state.show_caret = true;
            state.column = None;
        }
        state.selection = document.selection();
        state.revision = document.revision();
        true
    }

    fn layout(
        &self,
        state: &mut EditorState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(
            limits.full_width(cx.px(480)),
            limits.full_height(cx.px(240)),
        );
        if cx.is_measuring() {
            return size;
        }
        state.size = size;
        let (side, margin) = (cx.px(self.padding.0), cx.px(self.padding.1));
        state.width = (size.w - 2 * side)
            .min(cx.px(self.max_width))
            .max(cx.px(40));
        state.left = ((size.w - state.width) / 2).max(0);
        state.margin = margin;
        state.strip = Bar::width(|v| cx.px(v));
        let show = core::mem::take(&mut state.show_caret);
        let mut document = self.buffer.0.borrow_mut();
        let mut view = self.view(cx.core, &mut document, state);
        view.normalize();
        if show {
            view.show_caret();
        }
        let extent = view.extent();
        state.scrollable = extent.is_scrollable();
        size
    }

    fn paint(&self, state: &EditorState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let document = self.buffer.read();
        let pieces = document.pieces();
        let area = cx.area();
        let focused = cx.is_focused();
        let selection = document.selection();
        let range = selection.range();
        let caret = document.position(selection.caret);
        let mut start = document.offset(Position {
            piece: document.top,
            byte: 0,
        });
        let mut y = -state.into;
        if document.top == 0 {
            y += state.margin;
        }
        if document.is_empty() && !self.placeholder.is_empty() {
            let line = cx.style(self.role).line_height;
            let room = Rect::new(state.left, y, state.width, line);
            cx.label(
                &self.placeholder,
                self.role,
                Tone::TextDisabled,
                room,
                Align::Start,
            );
        }
        // While searching the selection is the current match.
        let strong = focused || !self.search.is_empty();
        let selected = cx.color(if strong {
            Tone::AccentPlane
        } else {
            Tone::Hover
        });
        let found = cx
            .color(Tone::Warning)
            .with_alpha(if cx.theme().dark { 70 } else { 50 });
        for (i, piece) in pieces.iter().enumerate().skip(document.top) {
            if y >= area.h {
                break;
            }
            let layout = self.layout_piece(cx.core, &document, &piece.text, state.width);
            let end = start + piece.text.len();
            let x = state.left;
            find_in(layout.shown.text(&piece.text), &self.search, |r| {
                for rect in layout.layout.selection(r) {
                    cx.fill(rect.translate(x, y), found);
                }
            });
            if range.start <= end && range.end > start && !range.is_empty() {
                let from = range.start.max(start) - start;
                let to = range.end.min(end) - start;
                for rect in layout.selection(from..to) {
                    let rect = rect.translate(x, y);
                    cx.fill(rect, selected);
                    if !self.search.is_empty() {
                        let edge = (cx.color(Tone::Accent), cx.theme().scale.hairline());
                        let none = synordel_gfx::Color::TRANSPARENT;
                        cx.shape(rect, synordel_gfx::Chamfer::NONE, none, Some(edge));
                    }
                }
                // A selected line break shows as a narrow strip.
                if range.end > end && piece.ends {
                    let at = layout.caret(piece.text.len());
                    let strip = Rect::new(x + at.x as i32, y + at.top, at.height / 4, at.height);
                    cx.fill(strip, selected);
                }
            }
            cx.draw_text(&layout.layout, x, y, cx.color(Tone::Text));
            for ((_, shown), look) in layout.shown.units().iter().zip(&layout.looks) {
                let color = cx.color(look.tone);
                let thin = cx.theme().scale.hairline();
                for room in layout.layout.selection(shown.clone()) {
                    let line = Rect::new(x + room.x, y + room.bottom() - 2 * thin, room.w, thin);
                    match look.line {
                        Underline::Solid => cx.fill(line, color),
                        Underline::Dashed => {
                            let dash = cx.px(3).max(1);
                            for at in (0..line.w).step_by(2 * dash as usize) {
                                let part = dash.min(line.w - at);
                                cx.fill(Rect::new(line.x + at, line.y, part, line.h), color);
                            }
                        }
                    }
                }
            }
            for (sign, _, room) in self.signs(&piece.text, &layout) {
                paint_sign::<M>(sign, room.translate(x, y), layout.height(), cx);
            }
            if caret.piece == i {
                let at = layout.caret(caret.byte);
                let rect = Rect::new(x + at.x as i32, y + at.top, 1, at.height);
                state.caret.set(rect);
            }
            if focused && caret.piece == i && state.cursor.is_caret_visible(cx) {
                let at = layout.caret(caret.byte);
                let width = cx.px(1).max(1) + cx.theme().scale.percent() as i32 / 200;
                let rect = Rect::new(x + at.x as i32, y + at.top, width, at.height);
                cx.fill(rect, cx.color(Tone::Accent));
            }
            y += layout.height();
            start = end + piece.ends as usize;
        }
        drop(document);
        // The extent needs a mutable view only for measuring, which painting
        // has done above.
        let extent = {
            let mut document = self.buffer.0.borrow_mut();
            let mut copy = EditorState {
                size: state.size,
                width: state.width,
                margin: state.margin,
                into: state.into,
                ..EditorState::default()
            };
            self.view(cx.core, &mut document, &mut copy).extent()
        };
        state.bar.paint(true, area, &extent, cx);
    }

    fn event(
        &self,
        state: &mut EditorState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let size = cx.size();
        let area = Rect::new(0, 0, size.w, size.h);
        if matches!(event, Event::Pointer(_) | Event::Hover(false)) {
            let mut document = self.buffer.0.borrow_mut();
            let extent = self.view(cx.core, &mut document, state).extent();
            let asked = state.bar.event(true, area, &extent, event, cx);
            if let Some(offset) = asked {
                self.view(cx.core, &mut document, state).scroll_to(offset);
                return cx.repaint();
            }
            if state.bar.is_grabbed() || cx.out.handler.is_some() {
                return;
            }
        }
        match event {
            Event::Pointer(p) => {
                state.pointer = (p.x, p.y);
                match p.action {
                    PointerAction::Move => {
                        if !self.claims_pointer(state, p.x, p.y) {
                            let mut document = self.buffer.0.borrow_mut();
                            let mut view = self.view(cx.core, &mut document, state);
                            let over_box =
                                view.box_at(p.x, p.y).is_some() || view.unit_at(p.x, p.y).is_some();
                            drop(document);
                            cx.set_cursor(if over_box { Cursor::Hand } else { Cursor::Text });
                        }
                        if state.cursor.dragging.is_some() {
                            self.drag(state, cx);
                        }
                    }
                    PointerAction::Down(Button::Left, clicks) => {
                        let mut document = self.buffer.0.borrow_mut();
                        let pressed = self.view(cx.core, &mut document, state).box_at(p.x, p.y);
                        if let (Some(at), Some(message)) = (pressed, &self.on_sign) {
                            cx.emit(message(at));
                            return cx.handled();
                        }
                        let unit = self.view(cx.core, &mut document, state).unit_at(p.x, p.y);
                        state.pressed = unit.filter(|_| clicks == 1 && !p.modifiers.shift);
                        let at = self.view(cx.core, &mut document, state).hit(p.x, p.y);
                        let extend = p.modifiers.shift;
                        state.cursor.press(&mut document, at, clicks, extend);
                        drop(document);
                        state.column = None;
                        self.after(state, false, cx);
                        cx.handled();
                    }
                    PointerAction::Down(Button::Right, _) => {
                        let mut document = self.buffer.0.borrow_mut();
                        let at = self.view(cx.core, &mut document, state).hit(p.x, p.y);
                        if !document.selection().range().contains(&at) {
                            move_to(&mut document, at, false);
                        }
                        let editable = !self.read_only;
                        let menu = menu::edit_menu(cx.locale(), |c| can(&document, c), editable);
                        drop(document);
                        self.after(state, false, cx);
                        cx.open_popup(menu::element(menu), Placement::At(p.x, p.y));
                        cx.handled();
                    }
                    PointerAction::Up(_) => {
                        state.cursor.dragging = None;
                        let Some(pressed) = state.pressed.take() else {
                            return;
                        };
                        let mut document = self.buffer.0.borrow_mut();
                        let unit = self.view(cx.core, &mut document, state).unit_at(p.x, p.y);
                        // A drag over it is a selection.
                        if unit == Some(pressed)
                            && document.selection().is_empty()
                            && let Some(message) = &self.on_unit
                        {
                            cx.emit(message(pressed));
                        }
                    }
                    PointerAction::Wheel(_, dy) if dy != 0 => {
                        if self.glide(state, -dy as i64, cx) {
                            cx.handled();
                        }
                    }
                    _ => {}
                }
            }
            Event::Tick => {
                if state.cursor.dragging.is_some() {
                    self.drag(state, cx);
                } else {
                    self.advance(state, cx);
                }
            }
            Event::Key(key) => self.key(state, key, cx),
            Event::Edit(edit) => {
                let mut document = self.buffer.0.borrow_mut();
                let reaction = command(&mut document, *edit);
                let edited = finish(&mut document, reaction, cx);
                drop(document);
                self.after(state, edited, cx);
            }
            Event::Paste(text) if !self.read_only => {
                self.buffer.edit(|document| document.insert(text, None));
                self.after(state, true, cx);
            }
            Event::Focus(_) => {
                state.cursor.touch(cx.now());
                cx.repaint();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn claims_pointer(&self, state: &EditorState, x: i32, y: i32) -> bool {
        state.scrollable
            && x >= state.size.w - state.strip
            && Rect::new(0, 0, state.size.w, state.size.h).contains(x, y)
    }

    fn clips(&self) -> bool {
        true
    }

    fn focus(&self, _: &EditorState) -> Focus {
        Focus::Own
    }

    fn menu_anchor(&self, state: &EditorState) -> Option<Rect> {
        Some(state.caret.get())
    }

    fn semantics(&self, _: &EditorState) -> Option<Semantics> {
        let value = alloc::format!("{}", self.buffer.read().len());
        Some(Semantics::new(Role::Editor, self.label.as_str()).value(value))
    }
}

impl<M: Clone + 'static> EditorView<M> {
    /// Selects up to the pointer and scrolls while it is outside.
    fn drag(&self, state: &mut EditorState, cx: &mut EventCx<'_, M>) {
        let (x, y) = state.pointer;
        let outside = if y < 0 { y } else { (y - state.size.h).max(0) };
        let mut document = self.buffer.0.borrow_mut();
        let mut view = self.view(cx.core, &mut document, state);
        if outside != 0 {
            view.scroll_by((outside / 4).clamp(-60, 60) as i64 + outside.signum() as i64);
        }
        let at = view.hit(x, y.clamp(0, view.state.size.h - 1));
        state.cursor.drag(&mut document, at);
        state.selection = document.selection();
        drop(document);
        state.column = None;
        state.cursor.touch(cx.now());
        if outside != 0 {
            cx.tick();
        }
        cx.repaint();
    }
}

/// What stands for the beginning of a line, in the room of its characters.
pub(super) fn paint_sign<M: 'static>(sign: Sign, room: Rect, height: i32, cx: &mut PaintCx<'_>) {
    match sign {
        Sign::Bullet => {
            let center = synordel_gfx::Point::new(
                (room.x + cx.px(5)) as f32,
                room.y as f32 + room.h as f32 / 2.0,
            );
            cx.diamond(center, cx.px(3) as f32, cx.color(Tone::AccentText));
        }
        Sign::Bar => {
            let bar = Rect::new(room.x, room.y, cx.px(2), height);
            cx.fill(bar, cx.color(Tone::Accent));
        }
        // As the widget of that name.
        Sign::Box { ticked } => {
            let area = EditorView::<M>::box_in(room, cx.px(BOX));
            let cut = synordel_gfx::Chamfer::control(cx.px(3));
            if !ticked {
                let edge = (cx.color(Tone::TextDisabled), cx.theme().scale.hairline());
                return cx.shape(area, cut, cx.color(Tone::Raised), Some(edge));
            }
            cx.shape(area, cut, cx.color(Tone::Accent), None);
            if let Some(icon) = synordel_gfx::Icon::named("check") {
                let side = cx.px(10);
                let inset = (area.w - side) / 2;
                let color = cx.color(Tone::OnAccent);
                cx.icon(&icon, area.x + inset, area.y + inset, side, color, color);
            }
        }
    }
}

/// Time after which a pending save is due; what most editors use.
pub const SAVE_DELAY: Duration = Duration::from_millis(1500);
