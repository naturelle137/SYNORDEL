//! One of a few: radio group and segmented control.

use crate::context::PointerAction;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Key};
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Icon, Point, Rect};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Radio,
    Segments,
}

pub struct Segmented<M> {
    look: Look,
    options: Vec<(String, Option<Icon>)>,
    selected: Option<usize>,
    enabled: bool,
    on_select: Option<Box<dyn Fn(usize) -> M>>,
}

/// Choice in one line, for two to five short options.
pub fn segmented<M, S: Into<String>>(
    options: impl IntoIterator<Item = S>,
    selected: impl Into<Option<usize>>,
) -> Segmented<M> {
    Segmented {
        look: Look::Segments,
        options: options.into_iter().map(|o| (o.into(), None)).collect(),
        selected: selected.into(),
        enabled: true,
        on_select: None,
    }
}

/// Choice with one option per line, for longer texts.
pub fn radio<M, S: Into<String>>(
    options: impl IntoIterator<Item = S>,
    selected: impl Into<Option<usize>>,
) -> Segmented<M> {
    Segmented {
        look: Look::Radio,
        ..segmented(options, selected)
    }
}

impl<M> Segmented<M> {
    pub fn on_select(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.on_select = Some(Box::new(message));
        self
    }

    /// Icons in front of the options, in order.
    pub fn icons<'n>(mut self, names: impl IntoIterator<Item = &'n str>) -> Self {
        for (option, name) in self.options.iter_mut().zip(names) {
            option.1 = Icon::named(name);
        }
        self
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    fn is_active(&self) -> bool {
        self.enabled && self.on_select.is_some()
    }
}

super::leaf!(Segmented<M>);

#[derive(Default)]
pub struct ChoiceState {
    options: Vec<Rect>,
    hovered: Option<usize>,
    pressed: Option<usize>,
}

impl<M: Clone + 'static> Segmented<M> {
    fn choose(&self, index: usize, cx: &mut EventCx<'_, M>) {
        if let Some(on_select) = &self.on_select
            && self.selected != Some(index)
        {
            cx.emit(on_select(index));
        }
    }
}

impl<M: Clone + 'static> Widget<M> for Segmented<M> {
    type State = ChoiceState;

    fn update(&self, old: &Self, _: &mut ChoiceState, _: &mut UpdateCx<'_>) -> bool {
        self.options != old.options || self.look != old.look
    }

    fn layout(
        &self,
        state: &mut ChoiceState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let role = match self.look {
            Look::Radio => TextRole::Body,
            Look::Segments => TextRole::Label,
        };
        let style = cx.theme().text(role);
        let widths: Vec<i32> = self
            .options
            .iter()
            .map(|(label, icon)| {
                let icon = if icon.is_some() {
                    cx.px(size::ICON + 6)
                } else {
                    0
                };
                cx.text(label, &style, &LayoutOptions::label(1e6)).width() + icon
            })
            .collect();
        let mut options = Vec::with_capacity(widths.len());
        let size = match self.look {
            Look::Radio => {
                let row = cx.px(28);
                let offset = cx.px(16 + 8);
                let width = widths.iter().max().map_or(0, |w| w + offset);
                let size = limits.fit(width, row * widths.len() as i32);
                options
                    .extend((0..widths.len() as i32).map(|i| Rect::new(0, i * row, size.w, row)));
                size
            }
            Look::Segments => {
                let height = cx.px(size::CONTROL);
                let padding = cx.px(12);
                let natural: i32 = widths.iter().map(|w| w + 2 * padding).sum();
                let size = limits.fit(natural, height);
                let mut x = 0;
                for (i, width) in widths.iter().enumerate() {
                    // More or less room is shared equally.
                    let count = (widths.len() - i) as i32;
                    let rest: i32 = widths[i..].iter().map(|w| w + 2 * padding).sum();
                    let own = width + 2 * padding + (size.w - x - rest) / count;
                    options.push(Rect::new(x, 0, own, size.h));
                    x += own;
                }
                size
            }
        };
        if !cx.is_measuring() {
            state.options = options;
        }
        size
    }

    fn paint(&self, state: &ChoiceState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let active = self.is_active();
        let line = cx.theme().scale.hairline();
        let visible_focus = cx.is_focus_visible();
        if self.look == Look::Segments {
            let cut = Chamfer::control(cx.px(size::CUT));
            let edge = if active { Tone::LineStrong } else { Tone::Line };
            let fill = cx.color(Tone::Raised);
            cx.shape(cx.area(), cut, fill, Some((cx.color(edge), line)));
        }
        let last = state.options.len().saturating_sub(1);
        for (i, ((label, icon), &rect)) in self.options.iter().zip(&state.options).enumerate() {
            let selected = self.selected == Some(i);
            let hovered = active && state.hovered == Some(i);
            let text_tone = if active {
                Tone::Text
            } else {
                Tone::TextDisabled
            };
            match self.look {
                Look::Radio => {
                    let radius = cx.px(8) as f32;
                    let center = Point::new(radius, rect.y as f32 + rect.h as f32 / 2.0);
                    let (outer, inner) = match (active, selected) {
                        (true, true) => (Tone::Accent, Tone::Accent),
                        (true, false) => (
                            Tone::TextDisabled,
                            if hovered { Tone::Hover } else { Tone::Raised },
                        ),
                        (false, true) => (Tone::LineStrong, Tone::LineStrong),
                        (false, false) => (Tone::Line, Tone::Surface),
                    };
                    let edge = core::f32::consts::SQRT_2 * line as f32;
                    cx.diamond(center, radius, cx.color(outer));
                    cx.diamond(center, radius - edge, cx.color(inner));
                    if selected {
                        cx.diamond(center, cx.px(3) as f32 + 0.5, cx.color(Tone::OnAccent));
                    }
                    let left = cx.px(16 + 8);
                    let text = Rect::new(left, rect.y, rect.w - left, rect.h);
                    cx.label(label, TextRole::Body, text_tone, text, Align::Start);
                    if visible_focus && self.selected.unwrap_or(0) == i {
                        cx.focus_inside(rect.inset(line), Chamfer::NONE);
                    }
                }
                Look::Segments => {
                    // The outer corners follow the shape around.
                    let corner = cx.px(size::CUT);
                    let cut = Chamfer {
                        top_left: if i == 0 { corner } else { 0 },
                        bottom_right: if i == last { corner } else { 0 },
                        ..Chamfer::NONE
                    };
                    if selected {
                        let edge = if active {
                            Tone::Accent
                        } else {
                            Tone::LineStrong
                        };
                        let fill = if active {
                            Tone::AccentPlane
                        } else {
                            Tone::Hover
                        };
                        cx.shape(rect, cut, cx.color(fill), Some((cx.color(edge), line)));
                    } else {
                        if hovered {
                            cx.shape(rect.inset(line), Chamfer::NONE, cx.color(Tone::Hover), None);
                        }
                        // The selected segment has its own edge.
                        if i < last && self.selected != Some(i + 1) {
                            let inset = cx.px(8);
                            let edge = Rect::new(
                                rect.right() - line,
                                rect.y + inset,
                                line,
                                rect.h - 2 * inset,
                            );
                            cx.fill(edge, cx.color(Tone::Line));
                        }
                    }
                    if visible_focus && self.selected.unwrap_or(0) == i {
                        cx.focus_inside(rect, cut);
                    }
                    let tone = match (active, selected) {
                        (false, _) => Tone::TextDisabled,
                        (_, true) => Tone::Text,
                        _ => Tone::TextSecondary,
                    };
                    let style = cx.style(TextRole::Label);
                    let width = cx.text(label, &style, &LayoutOptions::label(1e6)).width();
                    let (side, gap) = (cx.px(size::ICON), cx.px(6));
                    let icon_width = if icon.is_some() { side + gap } else { 0 };
                    let room = (rect.w - cx.px(8) - icon_width).max(0);
                    let x = rect.x + (rect.w - width.min(room) - icon_width) / 2;
                    if let Some(icon) = icon {
                        let color = cx.color(if selected && active {
                            Tone::AccentText
                        } else {
                            tone
                        });
                        cx.icon(icon, x, rect.y + (rect.h - side) / 2, side, color, color);
                    }
                    let text = Rect::new(x + icon_width, rect.y, width.min(room), rect.h);
                    cx.label(label, TextRole::Label, tone, text, Align::Start);
                }
            }
        }
    }

    fn event(
        &self,
        state: &mut ChoiceState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if !self.is_active() || self.options.is_empty() {
            return;
        }
        match event {
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Pointer(p) => {
                let over = state.options.iter().position(|r| r.contains(p.x, p.y));
                match p.action {
                    PointerAction::Move if over != state.hovered => {
                        state.hovered = over;
                        cx.repaint();
                    }
                    PointerAction::Down(Button::Left, _) => {
                        state.pressed = over;
                        cx.handled();
                    }
                    PointerAction::Up(Button::Left) => {
                        if let Some(index) = state.pressed.take()
                            && over == Some(index)
                        {
                            self.choose(index, cx);
                        }
                    }
                    _ => {}
                }
            }
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let last = self.options.len() - 1;
                let to = match (key.key(), self.selected) {
                    (Key::Left | Key::Up, Some(i)) => i.saturating_sub(1),
                    (Key::Right | Key::Down, Some(i)) => (i + 1).min(last),
                    (Key::Home, _) => 0,
                    (Key::End, _) => last,
                    (Key::Space | Key::Left | Key::Right | Key::Up | Key::Down, None) => 0,
                    _ => return,
                };
                self.choose(to, cx);
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &ChoiceState) -> Focus {
        if self.is_active() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn shrinks(&self) -> bool {
        false
    }

    fn semantics(&self, _: &ChoiceState) -> Option<Semantics> {
        let labels: Vec<&str> = self.options.iter().map(|o| o.0.as_str()).collect();
        let value = self.selected.and_then(|i| labels.get(i)).copied();
        let semantics = Semantics::new(Role::Choice, labels.join(" | "));
        Some(
            semantics
                .value(value.unwrap_or(""))
                .enabled(self.is_active()),
        )
    }
}
