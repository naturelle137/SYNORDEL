//! Buttons.

use super::menu::{self, Menu};
use crate::context::{Placement, PointerAction};
use crate::element::{Children, Element, ElementExt, Focus, Limits, Role, Semantics, Size, Widget};
use crate::input::{Button as Mouse, Cursor, Key};
use crate::theme::{TextRole, Tone, size};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use synordel_gfx::text::{Align, LayoutOptions};
use synordel_gfx::{Chamfer, Color, Icon, Rect};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Kind {
    #[default]
    Normal,
    Primary,
    Quiet,
    Danger,
}

pub(crate) enum Press<M> {
    Nothing,
    Send(M),
    /// Closes the popup or toast the button is in.
    Dismiss,
    Menu(Rc<dyn Fn() -> Menu<M>>),
}

pub struct Button<M> {
    label: String,
    icon: Option<Icon>,
    icon_only: bool,
    kind: Kind,
    selected: bool,
    enabled: bool,
    compact: bool,
    press: Press<M>,
}

/// Button with a label. Without `.on_press(…)` it is disabled.
pub fn button<M>(label: impl Into<String>) -> Button<M> {
    Button {
        label: label.into(),
        icon: None,
        icon_only: false,
        kind: Kind::Normal,
        selected: false,
        enabled: true,
        compact: false,
        press: Press::Nothing,
    }
}

/// Quiet button that shows only an icon; `label` explains it as tooltip and
/// to assistive technology.
pub fn icon_button<M>(icon: &str, label: impl Into<String>) -> Button<M> {
    Button {
        icon: Icon::named(icon),
        icon_only: true,
        kind: Kind::Quiet,
        ..button(label)
    }
}

impl<M> Button<M> {
    /// The one action a view is there for.
    pub fn primary(self) -> Self {
        Self {
            kind: Kind::Primary,
            ..self
        }
    }

    /// Without a plane until the pointer is over it, for bars.
    pub fn quiet(self) -> Self {
        Self {
            kind: Kind::Quiet,
            ..self
        }
    }

    /// Destroys something.
    pub fn danger(self) -> Self {
        Self {
            kind: Kind::Danger,
            ..self
        }
    }

    pub fn icon(self, name: &str) -> Self {
        Self {
            icon: Icon::named(name),
            ..self
        }
    }

    /// Shows an active state, for example an open side area.
    pub fn selected(self, selected: bool) -> Self {
        Self { selected, ..self }
    }

    /// 24 px high, inside of rows and bars.
    pub fn compact(self) -> Self {
        Self {
            compact: true,
            ..self
        }
    }

    pub fn enabled(self, enabled: bool) -> Self {
        Self { enabled, ..self }
    }

    pub fn on_press(self, message: M) -> Self {
        Self {
            press: Press::Send(message),
            ..self
        }
    }

    /// Opens a menu below the button.
    pub fn menu(self, menu: impl Fn() -> Menu<M> + 'static) -> Self {
        Self {
            press: Press::Menu(Rc::new(menu)),
            ..self
        }
    }

    pub(crate) fn dismisses(self) -> Self {
        Self {
            press: Press::Dismiss,
            ..self
        }
    }

    fn is_active(&self) -> bool {
        self.enabled && !matches!(self.press, Press::Nothing)
    }

    fn height(&self) -> i32 {
        if self.compact { 24 } else { size::CONTROL }
    }

    /// Space for the arrow of a menu button.
    fn arrow(&self) -> i32 {
        let shows = matches!(self.press, Press::Menu(_)) && !self.icon_only;
        if shows { 6 + 12 } else { 0 }
    }

    fn padding(&self) -> i32 {
        match (self.compact, self.icon.is_some()) {
            (true, _) => 8,
            (false, true) => 12,
            (false, false) => 16,
        }
    }
}

impl<M: Clone + 'static> From<Button<M>> for Element<M> {
    fn from(button: Button<M>) -> Self {
        let tooltip = button.icon_only.then(|| button.label.clone());
        let element = Element::new(button);
        match tooltip {
            Some(text) => element.tooltip(text),
            None => element,
        }
    }
}

impl<M: Clone> Press<M> {
    fn run(&self, cx: &mut EventCx<'_, M>)
    where
        M: 'static,
    {
        match self {
            Self::Nothing => {}
            Self::Send(message) => {
                cx.emit(message.clone());
                // Reactions to a toast answer it.
                cx.answer_toast();
            }
            Self::Dismiss => cx.dismiss(),
            Self::Menu(menu) => {
                let size = cx.size();
                let anchor = Rect::new(0, 0, size.w, size.h);
                cx.open_popup(menu::element(menu()), Placement::Below(anchor));
            }
        }
    }
}

/// Reaction of everything that is pressed like a button. Returns whether it
/// was triggered.
pub(crate) fn pressed<M: 'static>(event: &Event<'_>, cx: &mut EventCx<'_, M>) -> bool {
    match event {
        Event::Pointer(p) => match p.action {
            PointerAction::Down(Mouse::Left, _) => cx.handled(),
            PointerAction::Up(Mouse::Left) => {
                cx.repaint();
                return cx.is_captured() && cx.contains(p.x, p.y);
            }
            _ => {}
        },
        Event::Key(key)
            if matches!(key.key(), Key::Enter | Key::Space)
                && !key.modifiers.control
                && !key.modifiers.alt =>
        {
            cx.handled();
            return !key.repeat;
        }
        _ => {}
    }
    false
}

impl<M: Clone + 'static> Widget<M> for Button<M> {
    type State = ();

    fn update(&self, old: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        self.label != old.label
            || self.icon.is_some() != old.icon.is_some()
            || self.icon_only != old.icon_only
            || self.compact != old.compact
            || self.arrow() != old.arrow()
    }

    fn layout(
        &self,
        _: &mut (),
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let height = cx.px(self.height());
        if self.icon_only {
            return limits.fit(height, height);
        }
        let style = cx.theme().text(TextRole::Label);
        let layout = cx.text(&self.label, &style, &LayoutOptions::label(1e6));
        let icon = if self.icon.is_some() {
            cx.px(size::ICON) + cx.px(8)
        } else {
            0
        };
        cx.set_baseline(Some(
            (height - layout.height()) / 2 + layout.first_baseline(),
        ));
        let width = layout.width() + icon + cx.px(self.arrow());
        limits.fit(width + 2 * cx.px(self.padding()), height)
    }

    fn paint(&self, _: &(), _: &Children<M>, cx: &mut PaintCx<'_>) {
        let active = self.is_active();
        let (hovered, pressed) = (active && cx.is_hovered(), active && cx.is_pressed());
        let area = cx.area();
        let cut = Chamfer::control(cx.px(if self.compact { 4 } else { size::CUT }));
        let line = cx.theme().scale.hairline();
        let mix = |cx: &PaintCx<'_>, a: Tone, b: Tone, t: u8| cx.color(a).mix(cx.color(b), t);
        let (fill, edge, tone) = match self.kind {
            _ if !active && self.kind == Kind::Quiet => {
                (Color::TRANSPARENT, None, Tone::TextDisabled)
            }
            _ if !active => (
                Color::TRANSPARENT,
                Some(cx.color(Tone::Line)),
                Tone::TextDisabled,
            ),
            Kind::Primary => {
                // Darker towards the text contrast, never lighter.
                let amount = if pressed { 60 } else { 28 * hovered as u8 };
                let ink = Color::rgb(0);
                (
                    cx.color(Tone::AccentFill).mix(ink, amount),
                    None,
                    Tone::OnAccent,
                )
            }
            Kind::Quiet => {
                let fill = match (pressed, hovered, self.selected) {
                    (_, _, true) => cx.color(Tone::AccentPlane),
                    (true, ..) => mix(cx, Tone::Hover, Tone::Line, 200),
                    (_, true, _) => cx.color(Tone::Hover),
                    _ => Color::TRANSPARENT,
                };
                let tone = if self.selected {
                    Tone::AccentText
                } else {
                    Tone::Text
                };
                (fill, None, tone)
            }
            Kind::Normal | Kind::Danger => {
                let fill = match (pressed, hovered) {
                    (true, _) => mix(cx, Tone::Hover, Tone::Line, 200),
                    (_, true) => cx.color(Tone::Hover),
                    _ => cx.color(Tone::Raised),
                };
                let danger = self.kind == Kind::Danger;
                let tone = if danger { Tone::Danger } else { Tone::Text };
                (fill, Some(cx.color(Tone::LineStrong)), tone)
            }
        };
        cx.shape(area, cut, fill, edge.map(|color| (color, line)));

        let side = cx.px(size::ICON);
        let icon_tone = match (self.kind, active, self.selected) {
            (Kind::Quiet | Kind::Normal, true, false) => Tone::TextSecondary,
            (Kind::Quiet, true, true) => Tone::AccentText,
            _ => tone,
        };
        let icon_tone = if hovered && icon_tone == Tone::TextSecondary {
            Tone::Text
        } else {
            icon_tone
        };
        let color = cx.color(icon_tone);
        if self.icon_only {
            if let Some(icon) = &self.icon {
                let (x, y) = ((area.w - side) / 2, (area.h - side) / 2);
                cx.icon(icon, x, y, side, color, color);
            }
            return;
        }
        let style = cx.style(TextRole::Label);
        let layout = cx.text(&self.label, &style, &LayoutOptions::label(1e6));
        let icon_width = if self.icon.is_some() {
            side + cx.px(8)
        } else {
            0
        };
        let (padding, arrow) = (cx.px(self.padding()), cx.px(self.arrow()));
        let room = (area.w - 2 * padding - icon_width - arrow).max(0);
        let text_width = layout.width().min(room);
        let x = (area.w - text_width - icon_width - arrow) / 2;
        if let Some(icon) = &self.icon {
            cx.icon(icon, x, (area.h - side) / 2, side, color, color);
        }
        let text = Rect::new(x + icon_width, 0, text_width, area.h);
        cx.label(&self.label, TextRole::Label, tone, text, Align::Start);
        if arrow > 0
            && let Some(icon) = Icon::named("chevron-down")
        {
            let side = cx.px(12);
            let x = text.right() + arrow - side;
            cx.icon(&icon, x, (area.h - side) / 2, side, color, color);
        }
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if self.is_active() && pressed(event, cx) {
            self.press.run(cx);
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

    fn shrinks(&self) -> bool {
        false
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        Some(Semantics::new(Role::Button, self.label.as_str()).enabled(self.is_active()))
    }
}

struct Pressable<M> {
    message: M,
    label: String,
}

/// Makes any element pressable like a button, for example a card. `label`
/// says what happens, for assistive technology.
pub fn pressable<M: Clone + 'static>(
    content: impl Into<Element<M>>,
    label: impl Into<String>,
    message: M,
) -> Element<M> {
    let children = vec![content.into()];
    Element::with_children(
        Pressable {
            message,
            label: label.into(),
        },
        children,
    )
}

impl<M: Clone + 'static> Widget<M> for Pressable<M> {
    type State = ();

    fn update(&self, _: &Self, _: &mut (), _: &mut UpdateCx<'_>) -> bool {
        false
    }

    fn layout(
        &self,
        _: &mut (),
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        cx.place(&mut children[0], limits, 0, 0)
    }

    fn paint(&self, _: &(), children: &Children<M>, cx: &mut PaintCx<'_>) {
        cx.children(children);
        if cx.is_hovered() {
            // Above the content, because that may have an own plane.
            let veil = cx
                .color(Tone::Accent)
                .with_alpha(if cx.is_pressed() { 48 } else { 24 });
            let cut = children[0].props.chamfer(|v| cx.px(v));
            cx.shape(cx.area(), cut, veil, None);
        }
    }

    fn event(&self, _: &mut (), _: &mut Children<M>, event: &Event<'_>, cx: &mut EventCx<'_, M>) {
        if let Event::Pointer(p) = event
            && p.action == PointerAction::Move
        {
            cx.set_cursor(Cursor::Hand);
        }
        if pressed(event, cx) {
            cx.emit(self.message.clone());
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &()) -> Focus {
        Focus::Ring
    }

    fn semantics(&self, _: &()) -> Option<Semantics> {
        Some(Semantics::new(Role::Button, self.label.as_str()))
    }
}
