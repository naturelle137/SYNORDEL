//! Dialogs: a question that keeps input from the rest of the view.

use super::button::Button;
use super::{button, icon, text};
use crate::element::{
    Align, Children, Cut, Element, ElementExt, Limits, Role, Semantics, Size, Widget,
};
use crate::input::Key;
use crate::motion::Motion;
use crate::theme::{TextRole, Tone};
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub struct Dialog<M> {
    title: String,
    icon: Option<(String, Tone)>,
    body: Vec<Element<M>>,
    actions: Vec<Element<M>>,
    cancel: Option<(String, M)>,
    confirm: Option<Button<M>>,
    confirm_message: Option<M>,
    width: i32,
}

/// Dialog for a [`crate::stack!`] above the view, present in the view as long
/// as it is open:
///
/// ```ignore
/// stack![content].push_some(self.asking.then(|| {
///     dialog("Zweig entfernen?")
///         .text("Die Versionen bleiben erhalten.")
///         .cancel("Abbrechen", Message::Cancel)
///         .confirm_danger("Entfernen", Message::Remove)
/// }))
/// ```
pub fn dialog<M: Clone + 'static>(title: impl Into<String>) -> Dialog<M> {
    Dialog {
        title: title.into(),
        icon: None,
        body: Vec::new(),
        actions: Vec::new(),
        cancel: None,
        confirm: None,
        confirm_message: None,
        width: 440,
    }
}

impl<M: Clone + 'static> Dialog<M> {
    pub fn icon(mut self, name: impl Into<String>, tone: Tone) -> Self {
        self.icon = Some((name.into(), tone));
        self
    }

    /// Paragraph of explanation.
    pub fn text(self, content: impl Into<String>) -> Self {
        self.content(text(content).tone(Tone::TextSecondary).wrap())
    }

    /// Any content, for example a text field.
    pub fn content(mut self, content: impl Into<Element<M>>) -> Self {
        self.body.push(content.into());
        self
    }

    /// Way out without a change; also the Escape key.
    pub fn cancel(mut self, label: impl Into<String>, message: M) -> Self {
        self.cancel = Some((label.into(), message));
        self
    }

    /// Main action; also the Enter key unless a control uses it.
    pub fn confirm(mut self, label: impl Into<String>, message: M) -> Self {
        self.confirm = Some(button(label).primary().on_press(message.clone()));
        self.confirm_message = Some(message);
        self
    }

    /// Main action that destroys something: Enter does not trigger it.
    pub fn confirm_danger(mut self, label: impl Into<String>, message: M) -> Self {
        self.confirm = Some(button(label).danger().on_press(message));
        self
    }

    /// Further button between cancel and confirm.
    pub fn action(mut self, action: impl Into<Element<M>>) -> Self {
        self.actions.push(action.into());
        self
    }

    /// Main action is not possible yet, for example without a name.
    pub fn confirm_enabled(mut self, enabled: bool) -> Self {
        self.confirm = self.confirm.map(|b| b.enabled(enabled));
        if !enabled {
            self.confirm_message = None;
        }
        self
    }

    pub fn width(mut self, width: i32) -> Self {
        self.width = width;
        self
    }
}

impl<M: Clone + 'static> From<Dialog<M>> for Element<M> {
    fn from(dialog: Dialog<M>) -> Self {
        let heading = crate::row([])
            .push_some(
                dialog
                    .icon
                    .map(|(name, tone)| icon(&name).size(20).tone(tone)),
            )
            .push(
                text(dialog.title.as_str())
                    .role(TextRole::Heading)
                    .max_lines(2)
                    .element()
                    .grow(1),
            )
            .gap(12);
        let cancel = dialog.cancel.clone();
        let buttons = crate::row([super::spacer()])
            .push_some(cancel.map(|(label, message)| button(label).on_press(message)))
            .extend(dialog.actions)
            .push_some(dialog.confirm)
            .gap(8);
        let body = crate::column(dialog.body).gap(12);
        let panel = crate::column([
            heading.into(),
            body.element().padding_each(0, 8, 0, 24),
            buttons.into(),
        ])
        .padding(24)
        .width(dialog.width)
        .background(Tone::Surface)
        .border(Tone::LineStrong)
        .cut(Cut::Window);
        let modal = Modal {
            title: dialog.title,
            cancel: dialog.cancel.map(|c| c.1),
            confirm: dialog.confirm_message,
        };
        Element::with_children(modal, vec![panel]).align(Align::Stretch)
    }
}

struct Modal<M> {
    title: String,
    cancel: Option<M>,
    confirm: Option<M>,
}

impl<M: Clone + 'static> Widget<M> for Modal<M> {
    type State = Motion;

    fn init(&self, state: &mut Motion, cx: &mut UpdateCx<'_>) {
        cx.animate(state, 1.0);
    }

    fn layout(
        &self,
        _: &mut Motion,
        children: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(limits.full_width(0), limits.full_height(0));
        let margin = cx.px(16);
        let room = Limits::up_to((size.w - 2 * margin).max(0), (size.h - 2 * margin).max(0));
        let panel = &mut children[0];
        let own = cx.place(panel, room, 0, 0);
        // A little above the middle looks centred.
        let (x, y) = ((size.w - own.w) / 2, (size.h - own.h) * 2 / 5);
        cx.move_to(panel, x, y.max(margin.min(size.h - own.h)));
        size
    }

    fn paint(&self, state: &Motion, children: &Children<M>, cx: &mut PaintCx<'_>) {
        let shown = cx.animated(state);
        cx.faded(shown, |cx| {
            let veil = cx.color(Tone::Canvas).with_alpha(170);
            cx.fill(cx.area(), veil);
            cx.children(children);
        });
    }

    fn event(
        &self,
        _: &mut Motion,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        match event {
            Event::Key(key) => {
                let message = match key.key() {
                    Key::Escape => &self.cancel,
                    Key::Enter if !key.repeat => &self.confirm,
                    _ => return,
                };
                if let Some(message) = message {
                    cx.emit(message.clone());
                    cx.handled();
                }
            }
            // Nothing reaches the view below.
            Event::Pointer(p) if !matches!(p.action, crate::PointerAction::Move) => cx.handled(),
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn modal(&self) -> bool {
        true
    }

    fn semantics(&self, _: &Motion) -> Option<Semantics> {
        Some(Semantics::new(Role::Dialog, self.title.as_str()))
    }
}
