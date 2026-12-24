//! Tabs between views of the same thing.

use crate::context::PointerAction;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Key};
use crate::motion::Motion;
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Icon, Rect};

pub struct Tabs<M> {
    labels: Vec<String>,
    selected: usize,
    on_select: Option<Box<dyn Fn(usize) -> M>>,
    on_close: Option<Box<dyn Fn(usize) -> M>>,
}

/// Text tabs on a line; the active one carries a mark cut at 45°.
pub fn tabs<M, S: Into<String>>(labels: impl IntoIterator<Item = S>, selected: usize) -> Tabs<M> {
    Tabs {
        labels: labels.into_iter().map(Into::into).collect(),
        selected,
        on_select: None,
        on_close: None,
    }
}

impl<M> Tabs<M> {
    pub fn on_select(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.on_select = Some(Box::new(message));
        self
    }

    /// Adds a button to every tab that closes it; also the middle button.
    pub fn on_close(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.on_close = Some(Box::new(message));
        self
    }
}

super::leaf!(Tabs<M>);

#[derive(Default)]
pub struct TabsState {
    places: Vec<Rect>,
    hovered: Option<(usize, bool)>,
    pressed: Option<(usize, bool)>,
    /// Left edge and width of the mark.
    left: Motion,
    width: Motion,
    ready: bool,
}

const PADDING: i32 = 12;

impl TabsState {
    /// Tab at a point, and whether on its closing button.
    fn at(&self, x: i32, y: i32, close: i32) -> Option<(usize, bool)> {
        let index = self.places.iter().position(|r| r.contains(x, y))?;
        Some((index, close > 0 && x >= self.places[index].right() - close))
    }
}

impl<M: Clone + 'static> Widget<M> for Tabs<M> {
    type State = TabsState;

    fn update(&self, _: &Self, _: &mut TabsState, _: &mut UpdateCx<'_>) -> bool {
        // The mark glides from its place in the layout.
        true
    }

    fn layout(
        &self,
        state: &mut TabsState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = cx.theme().text(TextRole::Label);
        let height = cx.px(size::BAR);
        let close = if self.on_close.is_some() {
            cx.px(20)
        } else {
            0
        };
        let padding = cx.px(PADDING);
        let mut widths: Vec<i32> = self
            .labels
            .iter()
            .map(|label| {
                cx.text(label, &style, &LayoutOptions::label(1e6)).width() + 2 * padding + close
            })
            .collect();
        let natural: i32 = widths.iter().sum();
        let size = limits.fit(limits.full_width(natural), height);
        if natural > size.w && !widths.is_empty() {
            let most = size.w / widths.len() as i32;
            // Short tabs give what they do not need to the long ones.
            let (mut rest, mut count) = (size.w, widths.len() as i32);
            for w in widths.iter().filter(|w| **w <= most) {
                rest -= w;
                count -= 1;
            }
            let limit = rest / count.max(1);
            for w in widths.iter_mut().filter(|w| **w > most) {
                *w = limit;
            }
        }
        if cx.is_measuring() {
            return size;
        }
        let mut x = 0;
        state.places = widths
            .iter()
            .map(|w| {
                x += w;
                Rect::new(x - w, 0, *w, size.h)
            })
            .collect();
        if let Some(place) = state.places.get(self.selected) {
            let (left, width) = (
                (place.x + padding) as f32,
                (place.w - 2 * padding - close) as f32,
            );
            if core::mem::replace(&mut state.ready, true) {
                let (now, motion) = (cx.now(), cx.theme().motion);
                state.left.go(left, now, motion);
                state.width.go(width, now, motion);
            } else {
                (state.left, state.width) = (Motion::at(left), Motion::at(width));
            }
        }
        size
    }

    fn paint(&self, state: &TabsState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let line = cx.theme().scale.hairline();
        let padding = cx.px(PADDING);
        cx.fill(
            Rect::new(0, area.h - line, area.w, line),
            cx.color(Tone::Line),
        );
        for (i, (label, &place)) in self.labels.iter().zip(&state.places).enumerate() {
            let selected = i == self.selected;
            let hovered = state.hovered.is_some_and(|h| h.0 == i);
            let tone = if selected || hovered {
                Tone::Text
            } else {
                Tone::TextSecondary
            };
            let close = if self.on_close.is_some() {
                cx.px(20)
            } else {
                0
            };
            let text = Rect::new(
                place.x + padding,
                0,
                place.w - 2 * padding - close,
                area.h - line,
            );
            cx.label(label, TextRole::Label, tone, text, Align::Start);
            if close > 0
                && (selected || hovered)
                && let Some(icon) = Icon::named("close")
            {
                let side = cx.px(12);
                let on_it = state.hovered == Some((i, true));
                let color = cx.color(if on_it {
                    Tone::Text
                } else {
                    Tone::TextSecondary
                });
                let x = place.right() - padding - side;
                cx.icon(&icon, x, (area.h - side) / 2, side, color, color);
            }
            if selected && cx.is_focus_visible() {
                cx.focus_inside(place, Chamfer::NONE);
            }
        }
        if !state.places.is_empty() {
            let (left, width) = (cx.animated(&state.left), cx.animated(&state.width));
            let height = cx.px(3) as f32;
            let (bottom, right) = (area.h as f32, left + width);
            // Cut like the brand mark at its upper left corner.
            let mark = [
                (left, bottom),
                (left + height, bottom - height),
                (right, bottom - height),
                (right, bottom),
            ];
            cx.polygon(&mark, cx.color(Tone::Accent));
        }
    }

    fn event(
        &self,
        state: &mut TabsState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let Some(on_select) = &self.on_select else {
            return;
        };
        let close = if self.on_close.is_some() {
            cx.px(20 + PADDING)
        } else {
            0
        };
        match event {
            Event::Hover(false) => {
                state.hovered = None;
                cx.repaint();
            }
            Event::Pointer(p) => {
                let over = state.at(p.x, p.y, close);
                match p.action {
                    PointerAction::Move if over != state.hovered => {
                        state.hovered = over;
                        cx.repaint();
                    }
                    PointerAction::Down(Button::Left, _) => {
                        if let Some((index, false)) = over
                            && index != self.selected
                        {
                            cx.emit(on_select(index));
                        }
                        state.pressed = over.filter(|o| o.1);
                        cx.handled();
                    }
                    PointerAction::Down(Button::Middle, _) => {
                        if let (Some((index, _)), Some(on_close)) = (over, &self.on_close) {
                            cx.emit(on_close(index));
                        }
                        cx.handled();
                    }
                    PointerAction::Up(Button::Left) => {
                        if let Some(pressed) = state.pressed.take()
                            && over == Some(pressed)
                            && let Some(on_close) = &self.on_close
                        {
                            cx.emit(on_close(pressed.0));
                        }
                    }
                    _ => {}
                }
            }
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let last = self.labels.len().saturating_sub(1);
                let to = match key.key() {
                    Key::Left => self.selected.saturating_sub(1),
                    Key::Right => (self.selected + 1).min(last),
                    Key::Home => 0,
                    Key::End => last,
                    _ => return,
                };
                if to != self.selected {
                    cx.emit(on_select(to));
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &TabsState) -> Focus {
        if self.on_select.is_some() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &TabsState) -> Option<Semantics> {
        let value = self.labels.get(self.selected).map_or("", String::as_str);
        Some(Semantics::new(Role::Tabs, self.labels.join(" | ")).value(value))
    }
}
