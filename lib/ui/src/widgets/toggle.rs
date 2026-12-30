//! Switches for one setting: toggle and checkbox.

use super::button::pressed;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::motion::Motion;
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Color, Icon, Rect};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    Toggle,
    Checkbox,
}

pub struct Toggle<M> {
    look: Look,
    label: String,
    /// Name for assistive technology where no label is drawn.
    name: String,
    on: bool,
    /// Some of several things are on.
    mixed: bool,
    enabled: bool,
    on_change: Option<Box<dyn Fn(bool) -> M>>,
}

/// Switch that takes effect at once. An empty label leaves the text to the
/// row it stands in.
pub fn toggle<M>(label: impl Into<String>, on: bool) -> Toggle<M> {
    Toggle {
        look: Look::Toggle,
        label: label.into(),
        name: String::new(),
        on,
        mixed: false,
        enabled: true,
        on_change: None,
    }
}

/// Choice that takes effect with the other values of a form, or marks one of
/// several things.
pub fn checkbox<M>(label: impl Into<String>, on: bool) -> Toggle<M> {
    Toggle {
        look: Look::Checkbox,
        ..toggle(label, on)
    }
}

impl<M> Toggle<M> {
    pub fn on_change(mut self, message: impl Fn(bool) -> M + 'static) -> Self {
        self.on_change = Some(Box::new(message));
        self
    }

    /// What the switch is called if the text of its row says it.
    pub fn name(self, name: impl Into<String>) -> Self {
        let name = name.into();
        Self { name, ..self }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    /// Checkbox for a group of which only some are on.
    pub fn mixed(self, mixed: bool) -> Self {
        Self { mixed, ..self }
    }

    fn is_active(&self) -> bool {
        self.enabled && self.on_change.is_some()
    }

    fn mark(&self) -> (i32, i32) {
        match self.look {
            Look::Toggle => (36, 20),
            Look::Checkbox => (16, 16),
        }
    }
}

super::leaf!(Toggle<M>);

/// Between mark and label.
const GAP: i32 = 8;

impl<M: Clone + 'static> Widget<M> for Toggle<M> {
    type State = Motion;

    fn init(&self, state: &mut Motion, _: &mut UpdateCx<'_>) {
        *state = Motion::at(self.on as u8 as f32);
    }

    fn update(&self, old: &Self, state: &mut Motion, cx: &mut UpdateCx<'_>) -> bool {
        cx.animate(state, self.on as u8 as f32);
        self.label != old.label || self.look != old.look
    }

    fn layout(
        &self,
        _: &mut Motion,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let (w, _) = self.mark();
        let mut width = cx.px(w);
        if !self.label.is_empty() {
            let style = cx.theme().text(TextRole::Body);
            let layout = cx.text(&self.label, &style, &LayoutOptions::label(1e6));
            width += cx.px(GAP) + layout.width();
        }
        limits.fit(
            width,
            cx.px(if self.look == Look::Toggle { 24 } else { 20 }),
        )
    }

    fn paint(&self, state: &Motion, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let (w, h) = self.mark();
        let (w, h) = (cx.px(w), cx.px(h));
        let mark = Rect::new(0, (area.h - h) / 2, w, h);
        let line = cx.theme().scale.hairline();
        let active = self.is_active();
        let hovered = active && cx.is_hovered();
        let filled = self.on || self.mixed;
        let (fill, edge) = match (active, filled) {
            (true, true) => (cx.color(Tone::Accent), None),
            (true, false) => {
                let fill = if hovered { Tone::Hover } else { Tone::Raised };
                (cx.color(fill), Some(cx.color(Tone::TextDisabled)))
            }
            (false, true) => (cx.color(Tone::LineStrong), None),
            (false, false) => (Color::TRANSPARENT, Some(cx.color(Tone::Line))),
        };
        let edge = edge.map(|color| (color, line));
        match self.look {
            Look::Toggle => {
                cx.shape(mark, Chamfer::control(cx.px(size::CUT)), fill, edge);
                let t = cx.animated(state);
                let (gap, knob) = (cx.px(4), h - 2 * cx.px(4));
                let travel = w - 2 * gap - knob;
                let x = mark.x + gap + (travel as f32 * t + 0.5) as i32;
                let tone = match (active, self.on) {
                    (true, true) => Tone::OnAccent,
                    (true, false) => Tone::TextSecondary,
                    (false, _) => Tone::TextDisabled,
                };
                let knob = Rect::new(x, mark.y + gap, knob, knob);
                cx.shape(knob, Chamfer::control(cx.px(3)), cx.color(tone), None);
            }
            Look::Checkbox => {
                cx.shape(mark, Chamfer::control(cx.px(3)), fill, edge);
                let color = cx.color(Tone::OnAccent);
                if self.mixed {
                    let (inset, height) = (cx.px(4), cx.px(2));
                    let bar = Rect::new(
                        mark.x + inset,
                        mark.y + (h - height) / 2,
                        w - 2 * inset,
                        height,
                    );
                    cx.fill(bar, color);
                } else if let Some(icon) = Icon::named("check").filter(|_| self.on) {
                    let side = cx.px(12);
                    let inset = (h - side) / 2;
                    cx.icon(&icon, mark.x + inset, mark.y + inset, side, color, color);
                }
            }
        }
        if !self.label.is_empty() {
            let tone = if active {
                Tone::Text
            } else {
                Tone::TextDisabled
            };
            let label = Rect::from_edges(w + cx.px(GAP), 0, area.w, area.h);
            cx.label(&self.label, TextRole::Body, tone, label, Align::Start);
        }
    }

    fn event(
        &self,
        _: &mut Motion,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if self.is_active()
            && pressed(event, cx)
            && let Some(on_change) = &self.on_change
        {
            cx.emit(on_change(!self.on));
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &Motion) -> Focus {
        if self.is_active() {
            Focus::Ring
        } else {
            Focus::None
        }
    }

    fn shrinks(&self) -> bool {
        !self.label.is_empty()
    }

    fn semantics(&self, _: &Motion) -> Option<Semantics> {
        let role = match self.look {
            Look::Toggle => Role::Toggle,
            Look::Checkbox => Role::Checkbox,
        };
        let value = match (self.mixed, self.on) {
            (true, _) => "mixed",
            (_, true) => "on",
            _ => "off",
        };
        let name = match self.name.is_empty() {
            true => &self.label,
            false => &self.name,
        };
        let semantics = Semantics::new(role, name.as_str()).value(value);
        Some(semantics.enabled(self.is_active()))
    }
}
