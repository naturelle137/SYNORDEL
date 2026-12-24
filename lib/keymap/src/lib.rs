//! Keyboard layouts: from USB HID usages (page 7) to text.
//!
//! [`Keyboard`] keeps what is held, the locks and a pending dead key. A
//! [`Layout`] is a table; `layouts.rs` has them all, a new one is a table
//! more.
//!
//! ```
//! use synordel_keymap::{Keyboard, Layout, usage};
//!
//! let mut keyboard = Keyboard::new(Layout::named("de-DE").unwrap());
//! keyboard.press(usage::RIGHT_ALT);
//! assert_eq!(keyboard.press(0x14).text, "@");
//! ```
#![no_std]

extern crate alloc;

mod compose;
mod keyboard;
mod layouts;
pub mod usage;

pub use compose::compose;
pub use keyboard::{Keyboard, Locks, Modifiers, Stroke};
pub use layouts::LAYOUTS;

/// What a key produces on one level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symbol {
    None,
    Char(char),
    /// Waits for the next character and puts this accent on it.
    Dead(char),
}

/// How Caps Lock acts on a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Caps {
    Ignored,
    /// Like Shift; Shift then gives the small letter.
    Shift,
}

/// One key: without modifiers, with Shift, with AltGr, with both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub usage: u16,
    pub levels: [Symbol; 4],
    pub caps: Caps,
}

/// A keyboard layout.
#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    /// BCP 47 tag, as in the setting `input.keymap`.
    pub name: &'static str,
    /// For a narrow display such as the bar of the desktop.
    pub short: &'static str,
    /// The right Alt key selects the third level.
    pub altgr: bool,
    /// Decimal key of the number pad.
    pub decimal: char,
    /// All keys that produce text, except those of the number pad.
    pub keys: &'static [Key],
}

impl Layout {
    /// The layout with this name, or the first one for its language:
    /// `de-AT` gives `de-DE`.
    pub fn named(name: &str) -> Option<&'static Layout> {
        let language = |tag: &str| tag.split(['-', '_']).next().map(str::to_ascii_lowercase);
        LAYOUTS
            .iter()
            .find(|layout| layout.name.eq_ignore_ascii_case(name))
            .or_else(|| {
                LAYOUTS
                    .iter()
                    .find(|layout| language(layout.name) == language(name))
            })
    }

    pub fn key(&self, usage: u16) -> Option<&'static Key> {
        self.keys.iter().find(|key| key.usage == usage)
    }
}
