//! What reaches a surface from outside, in the terms of
//! `contracts/compositor.sidl` but without depending on it.

use crate::texts::Texts;
use alloc::string::String;
use synordel_i18n::Locale;

/// State of the surface. Lengths are device pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Surface {
    pub width: i32,
    pub height: i32,
    /// Per cent; 100 = one logical pixel per device pixel.
    pub scale: u32,
    pub dark: bool,
    pub focused: bool,
    pub maximized: bool,
    pub locale: Locale,
    /// Setting `appearance.motion`.
    pub motion: bool,
}

/// One message from the platform.
#[derive(Clone, Debug)]
pub enum Input {
    Configure(Surface),
    Key(KeyEvent),
    Pointer(PointerEvent),
    CloseRequested,
    /// A buffer handed to [`crate::Platform::present`] may be drawn again.
    BufferFree,
    /// The deadline passed.
    Wake,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Enter,
    Escape,
    Backspace,
    Tab,
    Space,
    Insert,
    Delete,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    /// Opens the context menu.
    Menu,
    F(u8),
    Shift,
    Control,
    Alt,
    Super,
    /// Every other key; what it means is in the text.
    Other,
}

impl Key {
    /// From a USB HID usage of page 7.
    pub const fn from_usage(usage: u16) -> Self {
        match usage {
            0x28 | 0x58 => Self::Enter,
            0x29 => Self::Escape,
            0x2A => Self::Backspace,
            0x2B => Self::Tab,
            0x2C => Self::Space,
            0x3A..=0x45 => Self::F((usage - 0x39) as u8),
            0x49 => Self::Insert,
            0x4A => Self::Home,
            0x4B => Self::PageUp,
            0x4C => Self::Delete,
            0x4D => Self::End,
            0x4E => Self::PageDown,
            0x4F => Self::Right,
            0x50 => Self::Left,
            0x51 => Self::Down,
            0x52 => Self::Up,
            0x65 => Self::Menu,
            0xE0 | 0xE4 => Self::Control,
            0xE1 | 0xE5 => Self::Shift,
            0xE2 | 0xE6 => Self::Alt,
            0xE3 | 0xE7 => Self::Super,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    pub alt: bool,
    pub super_key: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        shift: false,
        control: false,
        alt: false,
        super_key: false,
    };
}

#[derive(Clone, Debug)]
pub struct KeyEvent {
    pub usage: u16,
    pub down: bool,
    pub repeat: bool,
    /// Text the active layout gives, after dead keys.
    pub text: String,
    pub modifiers: Modifiers,
}

impl KeyEvent {
    pub fn key(&self) -> Key {
        Key::from_usage(self.usage)
    }

    /// Letter or digit for shortcuts, in lower case. Follows the active
    /// layout if the compositor sends text with Ctrl held, and the American
    /// position of the key otherwise.
    pub fn character(&self) -> Option<char> {
        let c = self.text.chars().next();
        match c {
            Some(c @ '\u{1}'..='\u{1A}') if self.key() == Key::Other => {
                Some((c as u8 - 1 + b'a') as char)
            }
            Some(c) if !c.is_control() => c.to_lowercase().next(),
            _ => match self.usage {
                0x04..=0x1D => Some((self.usage as u8 - 4 + b'a') as char),
                0x1E..=0x26 => Some((self.usage as u8 - 0x1E + b'1') as char),
                0x27 => Some('0'),
                0x2D | 0x56 => Some('-'),
                0x2E | 0x57 => Some('+'),
                _ => None,
            },
        }
    }

    /// Text to insert, `None` for commands. AltGr arrives as Alt or as
    /// Ctrl+Alt; it makes symbols, while Alt with a plain letter is a command.
    pub fn typed(&self) -> Option<&str> {
        let first = self.text.chars().next()?;
        let m = &self.modifiers;
        let command = m.super_key || m.control && !m.alt || m.alt && first.is_ascii_alphanumeric();
        (!command && !first.is_control()).then_some(self.text.as_str())
    }
}

/// Key combination that triggers an action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Shortcut {
    modifiers: Modifiers,
    on: On,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum On {
    Key(Key),
    Character(char),
}

impl Shortcut {
    /// Ctrl with a letter or digit, given in lower case.
    pub const fn ctrl(character: char) -> Self {
        Self {
            modifiers: Modifiers {
                control: true,
                ..Modifiers::NONE
            },
            on: On::Character(character),
        }
    }

    pub const fn alt(character: char) -> Self {
        Self {
            modifiers: Modifiers {
                alt: true,
                ..Modifiers::NONE
            },
            on: On::Character(character),
        }
    }

    pub const fn key(key: Key) -> Self {
        Self {
            modifiers: Modifiers::NONE,
            on: On::Key(key),
        }
    }

    pub const fn with_shift(mut self) -> Self {
        self.modifiers.shift = true;
        self
    }

    pub const fn with_control(mut self) -> Self {
        self.modifiers.control = true;
        self
    }

    pub const fn with_alt(mut self) -> Self {
        self.modifiers.alt = true;
        self
    }

    pub fn matches(&self, event: &KeyEvent) -> bool {
        event.down
            && self.modifiers == event.modifiers
            && match self.on {
                On::Key(key) => event.key() == key,
                On::Character(c) => event.character() == Some(c),
            }
    }

    /// As shown in menus: `Strg+S`.
    pub fn label(&self, locale: Locale) -> String {
        let texts = Texts::new(locale);
        let mut label = String::new();
        let m = &self.modifiers;
        for (held, name) in [
            (m.control, texts.key_control()),
            (m.alt, texts.key_alt()),
            (m.shift, texts.key_shift()),
            (m.super_key, "Super"),
        ] {
            if held {
                label.push_str(name);
                label.push('+');
            }
        }
        match self.on {
            On::Character(c) => label.extend(c.to_uppercase()),
            On::Key(Key::F(n)) => label.push_str(&alloc::format!("F{n}")),
            On::Key(key) => label.push_str(match key {
                Key::Enter => texts.key_enter(),
                Key::Escape => "Esc",
                Key::Backspace => texts.key_backspace(),
                Key::Tab => "Tab",
                Key::Space => texts.key_space(),
                Key::Insert => texts.key_insert(),
                Key::Delete => texts.key_delete(),
                Key::Home => texts.key_home(),
                Key::End => texts.key_end(),
                Key::PageUp => texts.key_page_up(),
                Key::PageDown => texts.key_page_down(),
                Key::Left => "←",
                Key::Right => "→",
                Key::Up => "↑",
                Key::Down => "↓",
                Key::Menu => texts.key_menu(),
                Key::F(_) | Key::Shift | Key::Control | Key::Alt | Key::Super | Key::Other => "",
            }),
        }
        label
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Enter,
    Leave,
    Move,
    Down,
    Up,
    Wheel,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Button {
    #[default]
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Clone, Copy, Debug)]
pub struct PointerEvent {
    pub kind: PointerKind,
    /// Device pixels from the corner of the surface.
    pub x: i32,
    pub y: i32,
    pub button: Button,
    /// 1 for a single click, 2 for the second click of a double click, …
    pub clicks: u32,
    /// One notch = 120, positive = away from the user and to the right.
    pub wheel_x: i32,
    pub wheel_y: i32,
}

/// Pointer shapes of the compositor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cursor {
    #[default]
    Default,
    Text,
    Hand,
    Move,
    ResizeHorizontal,
    ResizeVertical,
    ResizeDiagonalDown,
    ResizeDiagonalUp,
    Wait,
    Hidden,
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_i18n::Language;

    fn key(usage: u16, text: &str, modifiers: Modifiers) -> KeyEvent {
        KeyEvent {
            usage,
            down: true,
            repeat: false,
            text: text.into(),
            modifiers,
        }
    }

    #[test]
    fn shortcuts_follow_the_layout() {
        let ctrl = Modifiers {
            control: true,
            ..Modifiers::NONE
        };
        let undo = Shortcut::ctrl('z');
        // German: Z sits where the American layout has Y (usage 0x1C).
        assert!(undo.matches(&key(0x1C, "z", ctrl)));
        assert!(!undo.matches(&key(0x1D, "y", ctrl)));
        // Without text the position decides; control codes count as letters.
        assert!(undo.matches(&key(0x1D, "", ctrl)));
        assert!(undo.matches(&key(0x1C, "\u{1a}", ctrl)));
        assert!(!undo.matches(&key(0x1D, "", Modifiers::NONE)));
    }

    #[test]
    fn typed_text_and_commands() {
        let with = |control, alt| Modifiers {
            control,
            alt,
            ..Modifiers::NONE
        };
        assert_eq!(key(4, "a", with(false, false)).typed(), Some("a"));
        assert_eq!(key(4, "a", with(true, false)).typed(), None);
        assert_eq!(key(4, "a", with(false, true)).typed(), None);
        assert_eq!(key(0x14, "@", with(false, true)).typed(), Some("@"));
        assert_eq!(key(0x14, "@", with(true, true)).typed(), Some("@"));
        assert_eq!(key(0x28, "\n", with(false, false)).typed(), None);
    }

    #[test]
    fn labels() {
        let de = Locale::new(Language::German);
        let label = Shortcut::ctrl('z').with_shift().label(de);
        assert_eq!(label, "Strg+Umschalt+Z");
        assert_eq!(Shortcut::key(Key::F(2)).label(de), "F2");
        assert_eq!(Shortcut::key(Key::Delete).label(de), "Entf");
    }
}
