//! Interface texts, numbers, sizes and dates in German and English.
//!
//! Every component keeps its texts in `i18n/de.toml` and `i18n/en.toml` and
//! turns them into a type with [`catalogue!`]:
//!
//! ```toml
//! title = "Notizen"
//! saved = "Version {version:number} · gespeichert"
//! objects = { zero = "Keine Objekte", one = "{count} Objekt", other = "{count} Objekte" }
//! [menu]
//! copy = "Kopieren"
//! ```
//!
//! gives the methods `title()`, `saved(version)`, `objects(count)` and
//! `menu_copy()`. A message that is missing in one language or has other
//! arguments there does not compile.
#![no_std]

extern crate alloc;
// Lets the generated code use the same paths here as everywhere else.
extern crate self as synordel_i18n;

mod number;
mod time;

pub use alloc::{format, string::String};
pub use synordel_i18n_macros::catalogue;
pub use time::{DateTime, Zone};

/// Order as in the generated code.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Language {
    #[default]
    German = 0,
    English = 1,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::German, Self::English];

    /// ISO 639-1 code.
    pub const fn code(self) -> &'static str {
        match self {
            Self::German => "de",
            Self::English => "en",
        }
    }
}

/// How to write things for this user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Locale {
    pub language: Language,
    pub zone: Zone,
}

impl Locale {
    pub const fn new(language: Language) -> Self {
        Self {
            language,
            zone: Zone::Utc,
        }
    }

    /// From a BCP 47 tag such as `de-DE`. Languages without a translation
    /// read English.
    pub fn from_tag(tag: &str) -> Self {
        let primary = tag.split(['-', '_']).next().unwrap_or("");
        let german = primary.eq_ignore_ascii_case("de");
        Self::new(if german {
            Language::German
        } else {
            Language::English
        })
    }

    pub const fn zone(self, zone: Zone) -> Self {
        Self { zone, ..self }
    }

    const fn pick<T: Copy>(&self, german: T, english: T) -> T {
        match self.language {
            Language::German => german,
            Language::English => english,
        }
    }
}
