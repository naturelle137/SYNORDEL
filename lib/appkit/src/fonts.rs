//! The interface fonts, mapped from the system bundle without a copy.

use alloc::vec::Vec;

use synordel_rt::{Access, Memory, Startup, error};
use synordel_ui::Fonts;

/// Names of the fonts an application needs, both of the grant and of the
/// bundle entry.
pub const FONTS: [&str; 5] = [
    "font/inter-regular",
    "font/inter-medium",
    "font/inter-semibold",
    "font/manrope-semibold",
    "font/jetbrainsmono-regular",
];

/// The font files of a component. They stay mapped for its whole life, so
/// every view can use them.
#[derive(Clone)]
pub struct FontFiles(Vec<(&'static str, &'static [u8])>);

impl FontFiles {
    /// Takes the font grants. `None` if one is missing.
    pub fn take(startup: &Startup) -> Option<FontFiles> {
        let mut files = Vec::with_capacity(FONTS.len());
        for name in FONTS {
            let map = || {
                let memory = startup.take::<Memory>(name).ok()?;
                let size = memory.size().ok()?;
                // Memory ends with a page, the file somewhere before.
                let given = startup.number(&alloc::format!("{name}.size"));
                let mapping = memory
                    .map_range(0, given.unwrap_or(size).min(size), Access::Read)
                    .ok()?;
                Some(mapping.leak())
            };
            let Some(data) = map() else {
                error!("the grant {name} is missing");
                return None;
            };
            files.push((name, data));
        }
        Some(FontFiles(files))
    }

    /// Fonts for one view.
    pub fn load(&self) -> Option<Fonts> {
        Fonts::load(|name| {
            let is_wanted = |entry: &str| entry.strip_prefix("font/") == Some(name);
            let file = self.0.iter().find(|(entry, _)| is_wanted(entry))?;
            Some(file.1)
        })
    }
}
