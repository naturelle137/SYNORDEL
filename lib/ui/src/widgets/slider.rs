//! Slider for a value in a range.

use crate::context::PointerAction;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button, Key};
use crate::theme::Tone;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;
use synordel_gfx::{Point, Rect};

pub struct Slider<M> {
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    label: String,
    enabled: bool,
    marks: bool,
    on_change: Option<Box<dyn Fn(f32) -> M>>,
}

/// Slider from `min` to `max` in steps of a hundredth, or `.step(…)`.
pub fn slider<M>(value: f32, min: f32, max: f32) -> Slider<M> {
    let max = max.max(min);
    Slider {
        value: value.clamp(min, max),
        min,
        max,
        step: (max - min) / 100.0,
        label: String::new(),
        enabled: true,
        marks: false,
        on_change: None,
    }
}

impl<M> Slider<M> {
    pub fn step(self, step: f32) -> Self {
        Self {
            step: step.abs(),
            ..self
        }
    }

    /// Shows the steps as marks on the line.
    pub fn marks(self) -> Self {
        Self {
            marks: true,
            ..self
        }
    }

    /// What is adjusted, for assistive technology.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn on_change(mut self, message: impl Fn(f32) -> M + 'static) -> Self {
        self.on_change = Some(Box::new(message));
        self
    }

    fn is_active(&self) -> bool {
        self.enabled && self.on_change.is_some() && self.max > self.min
    }

    fn snapped(&self, value: f32) -> f32 {
        let value = if self.step > 0.0 {
            self.min + libm::roundf((value - self.min) / self.step) * self.step
        } else {
            value
        };
        value.clamp(self.min, self.max)
    }

    fn share(&self) -> f32 {
        if self.max > self.min {
            (self.value - self.min) / (self.max - self.min)
        } else {
            0.0
        }
    }
}

super::leaf!(Slider<M>);

/// Half of the diagonal of the thumb.
const THUMB: i32 = 8;
/// Room for the focus ring around it.
const MARGIN: i32 = 6;

impl<M: Clone + 'static> Slider<M> {
    fn send(&self, value: f32, cx: &mut EventCx<'_, M>) {
        let value = self.snapped(value);
        if let Some(on_change) = &self.on_change
            && value != self.value
        {
            cx.emit(on_change(value));
        }
    }
}

impl<M: Clone + 'static> Widget<M> for Slider<M> {
    type State = ();

    fn update(&self, _: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        limits.fit(cx.px(200), cx.px(2 * (THUMB + MARGIN)))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let size = cx.size();
        let (thumb, width) = (cx.px(THUMB), cx.px(2));
        let active = self.is_active();
        let track = size.w - 2 * thumb;
        let y = (size.h - width) / 2;
        let x = thumb + (track as f32 * self.share() + 0.5) as i32;
        cx.fill(
            Rect::new(thumb, y, track, width),
            cx.color(Tone::LineStrong),
        );
        let accent = if active {
            Tone::Accent
        } else {
            Tone::TextDisabled
        };
        cx.fill(Rect::from_edges(thumb, y, x, y + width), cx.color(accent));
        let steps = (self.max - self.min) / self.step.max(f32::MIN_POSITIVE);
        if self.marks && steps <= 40.0 {
            let hair = cx.theme().scale.hairline();
            for i in 0..=libm::roundf(steps) as i32 {
                let at = thumb + (track as f32 * i as f32 / steps + 0.5) as i32;
                let mark = Rect::new(at - hair / 2, y + cx.px(6), hair, cx.px(4));
                cx.fill(mark, cx.color(Tone::LineStrong));
            }
        }
        let center = Point::new(x as f32, y as f32 + width as f32 / 2.0);
        let radius = thumb as f32;
        if cx.is_focus_visible() {
            let reach = cx.px(4) as f32 * core::f32::consts::SQRT_2;
            let line = cx.px(2) as f32;
            cx.diamond_line(center, radius + reach, line, cx.color(Tone::Accent));
        }
        let hot = active && (cx.is_hovered() || cx.is_pressed());
        cx.diamond(center, radius, cx.color(accent));
        let inner = if hot { Tone::Accent } else { Tone::Raised };
        cx.diamond(center, radius - cx.px(3) as f32, cx.color(inner));
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if !self.is_active() {
            return;
        }
        match event {
            Event::Pointer(p) => {
                let down = p.action == PointerAction::Down(Button::Left, 1)
                    || matches!(p.action, PointerAction::Down(Button::Left, _));
                if down {
                    cx.handled();
                }
                if down || p.action == PointerAction::Move && cx.is_captured() {
                    let thumb = cx.px(THUMB);
                    let track = (cx.size().w - 2 * thumb).max(1);
                    let share = ((p.x - thumb) as f32 / track as f32).clamp(0.0, 1.0);
                    self.send(self.min + share * (self.max - self.min), cx);
                }
            }
            Event::Key(key) if !key.modifiers.control && !key.modifiers.alt => {
                let (step, page) = (self.step, (self.max - self.min) / 10.0);
                let value = match key.key() {
                    Key::Left | Key::Down => self.value - step,
                    Key::Right | Key::Up => self.value + step,
                    Key::PageDown => self.value - page.max(step),
                    Key::PageUp => self.value + page.max(step),
                    Key::Home => self.min,
                    Key::End => self.max,
                    _ => return,
                };
                self.send(value, cx);
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &()) -> Focus {
        if self.is_active() {
            Focus::Own
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        let value = alloc::format!("{}", self.value);
        let semantics = Semantics::new(Role::Slider, self.label.as_str()).value(value);
        Some(semantics.enabled(self.is_active()))
    }
}
