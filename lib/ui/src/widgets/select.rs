//! One of many: opens the options in a menu.

use super::button::pressed;
use super::menu::{self, Menu};
use crate::context::Placement;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::Key;
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Color, Icon, Rect};

pub struct Select<M> {
    options: Vec<String>,
    selected: Option<usize>,
    placeholder: String,
    enabled: bool,
    on_select: Option<Box<dyn Fn(usize) -> M>>,
}

/// Field that shows the current option and opens the others.
pub fn select<M, S: Into<String>>(
    options: impl IntoIterator<Item = S>,
    selected: impl Into<Option<usize>>,
) -> Select<M> {
    Select {
        options: options.into_iter().map(Into::into).collect(),
        selected: selected.into(),
        placeholder: String::new(),
        enabled: true,
        on_select: None,
    }
}

impl<M> Select<M> {
    pub fn on_select(mut self, message: impl Fn(usize) -> M + 'static) -> Self {
        self.on_select = Some(Box::new(message));
        self
    }

    /// Shown while nothing is selected.
    pub fn placeholder(self, text: impl Into<String>) -> Self {
        Self {
            placeholder: text.into(),
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    fn is_active(&self) -> bool {
        self.enabled && self.on_select.is_some() && !self.options.is_empty()
    }
}

super::leaf!(Select<M>);

impl<M: Clone + 'static> Widget<M> for Select<M> {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self.options != old.options
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let style = cx.theme().text(TextRole::Body);
        let widest = self.options.iter().fold(0, |w, option| {
            w.max(cx.text(option, &style, &LayoutOptions::label(1e6)).width())
        });
        let height = cx.px(size::CONTROL);
        let line = cx.text("0", &style, &LayoutOptions::label(1e6));
        cx.set_baseline(Some((height - line.height()) / 2 + line.first_baseline()));
        limits.fit(widest + cx.px(12 + 8 + 16 + 8), cx.px(size::CONTROL))
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let line = cx.theme().scale.hairline();
        let active = self.is_active();
        let hovered = active && cx.is_hovered();
        let (fill, edge) = match (active, hovered) {
            (false, _) => (Color::TRANSPARENT, Tone::Line),
            (_, true) => (cx.color(Tone::Hover), Tone::LineStrong),
            _ => (cx.color(Tone::Raised), Tone::LineStrong),
        };
        let cut = Chamfer::control(cx.px(size::CUT));
        cx.shape(area, cut, fill, Some((cx.color(edge), line)));
        let side = cx.px(12);
        let text = Rect::from_edges(cx.px(12), 0, area.w - cx.px(16) - side, area.h);
        let (label, tone) = match self.selected.and_then(|i| self.options.get(i)) {
            Some(label) if active => (label, Tone::Text),
            Some(label) => (label, Tone::TextDisabled),
            None => (&self.placeholder, Tone::TextSecondary),
        };
        cx.label(label, TextRole::Body, tone, text, Align::Start);
        if let Some(icon) = Icon::named("chevron-down") {
            let tone = if active {
                Tone::TextSecondary
            } else {
                Tone::TextDisabled
            };
            let color = cx.color(tone);
            let x = area.w - cx.px(10) - side;
            cx.icon(&icon, x, (area.h - side) / 2, side, color, color);
        }
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if !self.is_active() {
            return;
        }
        let opens = match event {
            Event::Key(key) if matches!(key.key(), Key::Down | Key::Up) => {
                cx.handled();
                true
            }
            _ => pressed(event, cx),
        };
        if let Some(on_select) = self.on_select.as_ref().filter(|_| opens) {
            let menu = self
                .options
                .iter()
                .enumerate()
                .fold(Menu::new(), |menu, (i, option)| {
                    menu.item(option.as_str(), on_select(i))
                        .checked(self.selected == Some(i))
                });
            let size = cx.size();
            let anchor = Rect::new(0, 0, size.w, size.h);
            cx.open_popup(menu::element(menu.choices()), Placement::Below(anchor));
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &()) -> Focus {
        if self.is_active() {
            Focus::Ring
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        let value = self.selected.and_then(|i| self.options.get(i));
        let semantics = Semantics::new(Role::Choice, self.options.join(" | "));
        let value = value.map_or("", String::as_str);
        Some(semantics.value(value).enabled(self.is_active()))
    }
}
