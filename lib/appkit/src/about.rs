//! What a program is and which version of the system it belongs to.

use synordel_contracts::components::components::System;
use synordel_i18n::Locale;
use synordel_ui::{Element, TextRole, Tone, col, dialog, text};

use crate::texts::Texts;

/// Version of the system this program was built with.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Dialog with name, version and licence. `system` adds the generation that is
/// running, for programs that can ask for it.
pub fn about<M: Clone + 'static>(
    name: &str,
    icon: &str,
    system: Option<&System>,
    locale: Locale,
    close: M,
) -> Element<M> {
    let t = Texts::new(locale);
    let version = system.map_or(VERSION, |system| system.version.as_str());
    let generation = system.map(|system| {
        text(t.about_generation(system.generation.into(), &system.commit))
            .role(TextRole::Small)
            .secondary()
            .selectable()
    });
    dialog(t.about_title(name))
        .icon(icon, Tone::AccentText)
        .content(
            col![text(t.about_version(version))]
                .push_some(generation)
                .gap(4),
        )
        .text(t.about_part_of())
        .cancel(t.about_close(), close)
        .into()
}
