//! Text: labels, paragraphs and mixed styles, optionally selectable.

use super::menu;
use crate::context::{EditCommand, Placement, PointerAction};
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Cursor, Shortcut};
use crate::text::words;
use crate::theme::{TextRole, Tone};
use crate::{Element, Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;
use synordel_gfx::text::{Align, Features, LayoutOptions, Span};
use synordel_gfx::{Rect, TextLayout, TextStyle};

/// Lays text out in at most `width` pixels. Texts that fit share one layout
/// for all widths.
pub(crate) fn fit(
    cx: &mut LayoutCx<'_>,
    text: &str,
    style: &TextStyle,
    spans: &[Span],
    width: i32,
    options: &LayoutOptions,
) -> Rc<TextLayout> {
    let free = LayoutOptions {
        max_width: None,
        align: Align::Start,
        ..*options
    };
    let natural = cx.rich_text(text, style, spans, &free);
    let multiline = natural.lines().len() > 1;
    if natural.width() <= width && !(multiline && options.align != Align::Start) {
        return natural;
    }
    let bounded = LayoutOptions {
        max_width: Some(width as f32 + 0.1),
        ..*options
    };
    cx.rich_text(text, style, spans, &bounded)
}

pub struct Text {
    content: String,
    role: TextRole,
    tone: Tone,
    align: Align,
    wrap: bool,
    max_lines: usize,
    tabular: bool,
    selectable: bool,
}

/// One line of text, cut with an ellipsis if there is no room. `.wrap()`
/// makes it a paragraph.
pub fn text(content: impl Into<String>) -> Text {
    Text {
        content: content.into(),
        role: TextRole::Body,
        tone: Tone::Text,
        align: Align::Start,
        wrap: false,
        max_lines: 0,
        tabular: false,
        selectable: false,
    }
}

impl Text {
    pub fn role(self, role: TextRole) -> Self {
        Self { role, ..self }
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }

    /// Secondary information: 12 px, quieter colour.
    pub fn secondary(self) -> Self {
        Self {
            role: TextRole::Small,
            tone: Tone::TextSecondary,
            ..self
        }
    }

    /// Breaks lines at words.
    pub fn wrap(self) -> Self {
        Self { wrap: true, ..self }
    }

    /// Breaks lines, but shows at most this many.
    pub fn max_lines(self, lines: usize) -> Self {
        Self {
            wrap: true,
            max_lines: lines,
            ..self
        }
    }

    pub fn centered(self) -> Self {
        Self {
            align: Align::Center,
            ..self
        }
    }

    pub fn right(self) -> Self {
        Self {
            align: Align::End,
            ..self
        }
    }

    /// Figures of equal width, for numbers that change or stand in columns.
    pub fn tabular(self) -> Self {
        Self {
            tabular: true,
            ..self
        }
    }

    /// Can be selected with the pointer and copied.
    pub fn selectable(self) -> Self {
        Self {
            selectable: true,
            ..self
        }
    }

    fn style(&self, theme: &crate::Theme) -> TextStyle {
        let style = theme.text(self.role);
        if self.tabular {
            style.features(style.features.with(Features::TABULAR))
        } else {
            style
        }
    }

    fn options(&self) -> LayoutOptions {
        let base = if self.wrap {
            LayoutOptions {
                max_lines: self.max_lines,
                ellipsis: self.max_lines > 0,
                ..LayoutOptions::paragraph(0.0)
            }
        } else {
            LayoutOptions::label(0.0)
        };
        base.align(self.align)
    }
}

impl<M: Clone + 'static> From<Text> for Element<M> {
    fn from(text: Text) -> Self {
        Element::new(text)
    }
}

#[derive(Default)]
pub struct TextState {
    layout: Option<Rc<TextLayout>>,
    selection: Selecting,
}

/// Selection in a text that cannot be edited.
#[derive(Default)]
struct Selecting {
    anchor: Range<usize>,
    range: Range<usize>,
    dragging: Option<words::Unit>,
}

impl Selecting {
    fn event<M: Clone + 'static>(
        &mut self,
        layout: &TextLayout,
        x: f32,
        y: i32,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        match event {
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    cx.set_cursor(Cursor::Text);
                    if let Some(unit) = self.dragging {
                        let at = unit.around(layout.text(), layout.hit(x, y));
                        let start = self.anchor.start.min(at.start);
                        self.range = start..self.anchor.end.max(at.end);
                        cx.repaint();
                    }
                }
                PointerAction::Down(Button::Left, clicks) => {
                    let unit = words::Unit::for_clicks(clicks);
                    self.anchor = unit.around(layout.text(), layout.hit(x, y));
                    self.range = self.anchor.clone();
                    self.dragging = Some(unit);
                    cx.handled();
                }
                PointerAction::Down(Button::Right, _) => {
                    let marked = !self.range.is_empty();
                    let can = |command| command != EditCommand::Copy || marked;
                    let menu = menu::edit_menu(cx.locale(), can, false);
                    let Event::Pointer(p) = event else { return };
                    cx.open_popup(menu::element(menu), Placement::At(p.x, p.y));
                    cx.handled();
                }
                PointerAction::Up(_) => self.dragging = None,
                _ => {}
            },
            Event::Key(key) if Shortcut::ctrl('c').matches(key) && !self.range.is_empty() => {
                cx.copy(&layout.text()[self.range.clone()]);
                cx.handled();
            }
            Event::Key(key) if Shortcut::ctrl('a').matches(key) => {
                self.range = 0..layout.text().len();
                cx.handled();
            }
            Event::Edit(EditCommand::Copy) => cx.copy(&layout.text()[self.range.clone()]),
            Event::Edit(EditCommand::SelectAll) => {
                self.range = 0..layout.text().len();
                cx.repaint();
            }
            Event::Focus(false) => {
                self.range = 0..0;
                cx.repaint();
            }
            _ => {}
        }
    }

    fn paint(&self, layout: &TextLayout, x: i32, y: i32, cx: &mut PaintCx<'_>) {
        if !self.range.is_empty() {
            let color = cx.color(Tone::AccentPlane);
            for rect in layout.selection(self.range.clone()) {
                cx.fill(rect.translate(x, y), color);
            }
        }
    }
}

fn offset(align: Align, layout: &TextLayout, width: i32) -> i32 {
    // Several lines are aligned to each other in the layout already.
    if layout.lines().len() > 1 {
        return 0;
    }
    let free = width - layout.width();
    match align {
        Align::Start => 0,
        Align::Center => free / 2,
        Align::End => free,
    }
}

impl<M: Clone + 'static> Widget<M> for Text {
    type State = TextState;

    fn update(&self, old: &Self, state: &mut TextState, _: &mut UpdateCx<'_>) -> bool {
        if self.content != old.content {
            state.selection = Selecting::default();
        }
        self.content != old.content
            || self.role != old.role
            || self.wrap != old.wrap
            || self.max_lines != old.max_lines
            || self.tabular != old.tabular
            || self.align != old.align
    }

    fn layout(
        &self,
        state: &mut TextState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = self.style(cx.theme());
        let layout = fit(
            cx,
            &self.content,
            &style,
            &[],
            limits.max_w,
            &self.options(),
        );
        cx.set_baseline(Some(layout.first_baseline()));
        let wide = self.align != Align::Start && layout.lines().len() > 1;
        let width = if wide {
            limits.full_width(layout.width())
        } else {
            layout.width()
        };
        let size = limits.fit(width, layout.height());
        if !cx.is_measuring() {
            state.layout = Some(layout);
        }
        size
    }

    fn paint(&self, state: &TextState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        if let Some(layout) = &state.layout {
            let x = offset(self.align, layout, cx.size().w);
            state.selection.paint(layout, x, 0, cx);
            cx.draw_text(layout, x, 0, cx.color(self.tone));
        }
    }

    fn event(
        &self,
        state: &mut TextState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if self.selectable
            && let Some(layout) = &state.layout
        {
            let (x, y) = pointer_position(event);
            let x = x - offset(self.align, layout, cx.size().w);
            state.selection.event(layout, x as f32, y, event, cx);
        }
    }

    fn takes_pointer(&self) -> bool {
        self.selectable
    }

    fn focus(&self, _: &TextState) -> Focus {
        if self.selectable {
            Focus::Ring
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &TextState) -> Option<Semantics> {
        Some(Semantics::new(Role::Text, self.content.as_str()))
    }
}

fn pointer_position(event: &Event<'_>) -> (i32, i32) {
    match event {
        Event::Pointer(p) => (p.x, p.y),
        _ => (0, 0),
    }
}

/// Piece of a [`RichText`].
pub struct TextSpan<M> {
    text: String,
    role: Option<TextRole>,
    tone: Option<Tone>,
    link: Option<M>,
}

pub fn span<M>(text: impl Into<String>) -> TextSpan<M> {
    TextSpan {
        text: text.into(),
        role: None,
        tone: None,
        link: None,
    }
}

impl<M> TextSpan<M> {
    pub fn role(self, role: TextRole) -> Self {
        Self {
            role: Some(role),
            ..self
        }
    }

    pub fn strong(self) -> Self {
        self.role(TextRole::Strong)
    }

    pub fn mono(self) -> Self {
        self.role(TextRole::Mono)
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self {
            tone: Some(tone),
            ..self
        }
    }

    /// Makes the piece a link that sends `message`.
    pub fn on_press(self, message: M) -> Self {
        Self {
            tone: Some(self.tone.unwrap_or(Tone::AccentText)),
            link: Some(message),
            ..self
        }
    }
}

pub struct RichText<M> {
    content: String,
    spans: Vec<(Range<usize>, TextSpan<M>)>,
    role: TextRole,
    tone: Tone,
    selectable: bool,
    max_lines: usize,
}

/// Paragraph with pieces in different styles and links.
pub fn rich_text<M>(spans: impl IntoIterator<Item = TextSpan<M>>) -> RichText<M> {
    let mut content = String::new();
    let mut list = Vec::new();
    for mut span in spans {
        let start = content.len();
        content.push_str(&core::mem::take(&mut span.text));
        list.push((start..content.len(), span));
    }
    RichText {
        content,
        spans: list,
        role: TextRole::Body,
        tone: Tone::Text,
        selectable: false,
        max_lines: 0,
    }
}

impl<M> RichText<M> {
    /// Style of pieces without an own one.
    pub fn role(self, role: TextRole) -> Self {
        Self { role, ..self }
    }

    pub fn tone(self, tone: Tone) -> Self {
        Self { tone, ..self }
    }

    pub fn selectable(self) -> Self {
        Self {
            selectable: true,
            ..self
        }
    }

    /// Ends with an ellipsis if there is more.
    pub fn max_lines(self, lines: usize) -> Self {
        Self {
            max_lines: lines,
            ..self
        }
    }

    fn styles(&self, theme: &crate::Theme) -> (TextStyle, Vec<Span>) {
        let base = theme.text(self.role);
        let styled = |s: &TextSpan<M>| {
            // Pieces change weight and font, not the rhythm of the lines.
            let own = s.role.map_or(base, |role| TextStyle {
                size: if role == TextRole::Strong {
                    base.size
                } else {
                    theme.text(role).size
                },
                line_height: base.line_height,
                ..theme.text(role)
            });
            match s.tone {
                Some(tone) => own.color(theme.color(tone)),
                None => own,
            }
        };
        let spans = self.spans.iter().map(|(range, s)| Span {
            range: range.clone(),
            style: styled(s),
        });
        (base, spans.collect())
    }

    fn link_at(&self, layout: &TextLayout, x: i32, y: i32) -> Option<(usize, &M)> {
        self.spans.iter().enumerate().find_map(|(i, (range, s))| {
            let link = s.link.as_ref()?;
            let rects = layout.selection(range.clone());
            rects.iter().any(|r| r.contains(x, y)).then_some((i, link))
        })
    }
}

super::leaf!(RichText<M>);

#[derive(Default)]
pub struct RichTextState {
    layout: Option<Rc<TextLayout>>,
    selection: Selecting,
    hovered: Option<usize>,
    /// Link chosen by keyboard.
    current: Option<usize>,
}

impl<M: Clone + 'static> Widget<M> for RichText<M> {
    type State = RichTextState;

    fn update(&self, old: &Self, state: &mut RichTextState, _: &mut UpdateCx<'_>) -> bool {
        if self.content != old.content {
            *state = RichTextState::default();
        }
        true
    }

    fn layout(
        &self,
        state: &mut RichTextState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let (base, spans) = self.styles(cx.theme());
        let options = LayoutOptions {
            max_lines: self.max_lines,
            ellipsis: self.max_lines > 0,
            ..LayoutOptions::paragraph(0.0)
        };
        let layout = fit(cx, &self.content, &base, &spans, limits.max_w, &options);
        cx.set_baseline(Some(layout.first_baseline()));
        let size = limits.fit(layout.width(), layout.height());
        if !cx.is_measuring() {
            state.layout = Some(layout);
        }
        size
    }

    fn paint(&self, state: &RichTextState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let Some(layout) = &state.layout else { return };
        state.selection.paint(layout, 0, 0, cx);
        for (i, (range, s)) in self.spans.iter().enumerate() {
            if s.link.is_none() {
                continue;
            }
            // A link is known by its line, not only by its colour.
            let hovered = state.hovered == Some(i);
            let line = cx.px(1);
            let color = cx.color(if hovered {
                Tone::AccentText
            } else {
                Tone::LineStrong
            });
            // A link that begins with a new line touches the end of the one
            // before it, too.
            let narrow = cx.px(3);
            let parts = layout.selection(range.clone()).into_iter();
            for r in parts.filter(|r| r.w > narrow) {
                cx.fill(Rect::new(r.x, r.bottom() - 2 * line, r.w, line), color);
                if state.current == Some(i) && cx.is_focus_visible() {
                    cx.focus_inside(r.inset(-cx.px(2)), synordel_gfx::Chamfer::NONE);
                }
            }
        }
        cx.draw_text(layout, 0, 0, cx.color(self.tone));
    }

    fn event(
        &self,
        state: &mut RichTextState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let Some(layout) = state.layout.clone() else {
            return;
        };
        let (x, y) = pointer_position(event);
        let link = self.link_at(&layout, x, y).map(|(i, m)| (i, m.clone()));
        let links: Vec<usize> = (0..self.spans.len())
            .filter(|&i| self.spans[i].1.link.is_some())
            .collect();
        match event {
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    let over = link.as_ref().map(|l| l.0);
                    if over != state.hovered {
                        state.hovered = over;
                        cx.repaint();
                    }
                    if over.is_some() {
                        return cx.set_cursor(Cursor::Hand);
                    }
                }
                PointerAction::Down(Button::Left, _) if link.is_some() => {
                    return cx.handled();
                }
                PointerAction::Up(Button::Left) if state.selection.dragging.is_none() => {
                    if let Some((_, message)) = link {
                        cx.emit(message);
                    }
                    return;
                }
                _ => {}
            },
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Focus(on) => {
                state.current = links.first().copied().filter(|_| *on);
            }
            Event::Key(key) if !links.is_empty() => {
                let at = links.iter().position(|l| Some(*l) == state.current);
                match key.key() {
                    crate::Key::Left | crate::Key::Up => {
                        state.current = Some(links[at.map_or(0, |at| at.saturating_sub(1))]);
                        return cx.handled();
                    }
                    crate::Key::Right | crate::Key::Down => {
                        let next = at.map_or(0, |at| (at + 1).min(links.len() - 1));
                        state.current = Some(links[next]);
                        return cx.handled();
                    }
                    crate::Key::Enter if !key.repeat => {
                        let chosen = state.current.and_then(|i| self.spans[i].1.link.clone());
                        if let Some(message) = chosen {
                            cx.emit(message);
                            return cx.handled();
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if self.selectable {
            state.selection.event(&layout, x as f32, y, event, cx);
        }
    }

    fn takes_pointer(&self) -> bool {
        self.selectable || self.spans.iter().any(|s| s.1.link.is_some())
    }

    fn focus(&self, _: &RichTextState) -> Focus {
        if self.spans.iter().any(|s| s.1.link.is_some()) {
            Focus::Own
        } else if self.selectable {
            Focus::Ring
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &RichTextState) -> Option<Semantics> {
        Some(Semantics::new(Role::Text, self.content.as_str()))
    }
}

impl<M: Clone + 'static> From<&str> for Element<M> {
    fn from(content: &str) -> Self {
        text(content).into()
    }
}
