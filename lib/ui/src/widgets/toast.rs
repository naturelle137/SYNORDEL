//! Reports at the bottom of the view.

use super::{button, icon, icon_button, text};
use crate::element::{Cut, Element, ElementExt};
use crate::task::Toast;
use crate::texts::Texts;
use crate::theme::Tone;
use synordel_i18n::Locale;

pub(crate) fn element<M: Clone + 'static>(toast: Toast<M>, locale: Locale) -> Element<M> {
    let action = toast
        .action
        .map(|(label, message)| button(label).compact().on_press(message));
    let close = icon_button("close", Texts::new(locale).close())
        .compact()
        .dismisses();
    crate::row([
        icon(toast.icon).tone(toast.tone).into(),
        text(toast.text).max_lines(3).element(),
    ])
    .push_some(action)
    .push(close)
    .gap(12)
    .padding_each(16, 8, 8, 8)
    .max_width(560)
    .background(Tone::Raised)
    .border(Tone::LineStrong)
    .cut(Cut::Control)
}
