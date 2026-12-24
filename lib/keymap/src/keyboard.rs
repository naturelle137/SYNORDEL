use alloc::string::String;

use crate::{Caps, Layout, Symbol, compose, usage};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub shift: bool,
    pub control: bool,
    /// Without the right key if the layout uses that as AltGr.
    pub alt: bool,
    pub super_key: bool,
    /// Third level of the layout.
    pub altgr: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Locks {
    pub num: bool,
    pub caps: bool,
    pub scroll: bool,
}

/// What a pressed key means.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Stroke {
    /// The usage, with the keys of the number pad as cursor keys while Num
    /// Lock is off.
    pub usage: u16,
    /// Text to insert; empty for control keys and while an accent waits for
    /// its letter. Ctrl, Alt and Super are ignored, so shortcuts can use it.
    pub text: String,
}

/// State of one keyboard, or of several that act as one.
#[derive(Clone, Debug)]
pub struct Keyboard {
    layout: &'static Layout,
    held: [u64; 4],
    locks: Locks,
    /// Accent waiting for its letter.
    dead: Option<char>,
}

impl Keyboard {
    /// Num Lock is on at first.
    pub fn new(layout: &'static Layout) -> Self {
        Self {
            layout,
            held: [0; 4],
            locks: Locks {
                num: true,
                ..Locks::default()
            },
            dead: None,
        }
    }

    pub fn layout(&self) -> &'static Layout {
        self.layout
    }

    pub fn set_layout(&mut self, layout: &'static Layout) {
        self.layout = layout;
        self.dead = None;
    }

    pub fn locks(&self) -> Locks {
        self.locks
    }

    pub fn is_held(&self, usage: u16) -> bool {
        self.held
            .get(usize::from(usage) / 64)
            .is_some_and(|word| word >> (usage % 64) & 1 == 1)
    }

    pub fn modifiers(&self) -> Modifiers {
        let any = |keys: [u16; 2]| keys.into_iter().any(|key| self.is_held(key));
        let right_alt = self.is_held(usage::RIGHT_ALT);
        Modifiers {
            shift: any([usage::LEFT_SHIFT, usage::RIGHT_SHIFT]),
            control: any([usage::LEFT_CONTROL, usage::RIGHT_CONTROL]),
            alt: self.is_held(usage::LEFT_ALT) || right_alt && !self.layout.altgr,
            super_key: any([usage::LEFT_SUPER, usage::RIGHT_SUPER]),
            altgr: right_alt && self.layout.altgr,
        }
    }

    /// Forgets an accent that waits for its letter, for example when another
    /// window gets the keyboard.
    pub fn cancel_accent(&mut self) {
        self.dead = None;
    }

    /// A key goes down. Usages outside of the page are passed on without
    /// text.
    pub fn press(&mut self, usage: u16) -> Stroke {
        if let Some(word) = self.held.get_mut(usize::from(usage) / 64) {
            *word |= 1 << (usage % 64);
        }
        match usage {
            usage::CAPS_LOCK => self.locks.caps ^= true,
            usage::NUM_LOCK => self.locks.num ^= true,
            usage::SCROLL_LOCK => self.locks.scroll ^= true,
            _ => {}
        }
        let mut stroke = Stroke {
            usage: self.effective(usage),
            text: String::new(),
        };
        if usage::is_modifier(usage) || usage::is_lock(usage) {
            return stroke;
        }
        let modifiers = self.modifiers();
        let command = modifiers.control || modifiers.alt || modifiers.super_key;
        match self.symbol(usage) {
            Symbol::None => self.dead = None,
            Symbol::Char(character) if command => stroke.text.push(character),
            // A command does not touch the letter that is being composed.
            Symbol::Dead(_) if command => {}
            Symbol::Char(character) => match self.dead.take() {
                None => stroke.text.push(character),
                Some(accent) if character == ' ' => stroke.text.push(accent),
                Some(accent) => match compose(accent, character) {
                    Some(composed) => stroke.text.push(composed),
                    None => stroke.text.extend([accent, character]),
                },
            },
            Symbol::Dead(accent) => match self.dead.take() {
                None => self.dead = Some(accent),
                // Pressed twice: the accent itself.
                Some(waiting) if waiting == accent => stroke.text.push(accent),
                Some(waiting) => {
                    stroke.text.push(waiting);
                    self.dead = Some(accent);
                }
            },
        }
        stroke
    }

    /// The same key again while it is held, for the repetition.
    pub fn repeat(&self, usage: u16) -> Stroke {
        let mut stroke = Stroke {
            usage: self.effective(usage),
            text: String::new(),
        };
        if let Symbol::Char(character) = self.symbol(usage) {
            stroke.text.push(character);
        }
        stroke
    }

    /// Returns the usage of the event.
    pub fn release(&mut self, usage: u16) -> u16 {
        if let Some(word) = self.held.get_mut(usize::from(usage) / 64) {
            *word &= !(1 << (usage % 64));
        }
        self.effective(usage)
    }

    /// Number pad without Num Lock: the keys as printed below the digits.
    fn effective(&self, usage: u16) -> u16 {
        const CURSOR: [u16; 11] = [
            usage::END,
            usage::DOWN,
            usage::PAGE_DOWN,
            usage::LEFT,
            // The middle has no other meaning.
            usage::PAD_1 + 4,
            usage::RIGHT,
            usage::HOME,
            usage::UP,
            usage::PAGE_UP,
            usage::INSERT,
            usage::DELETE,
        ];
        match usage {
            usage::PAD_1..=usage::PAD_DECIMAL if !self.locks.num => {
                CURSOR[usize::from(usage - usage::PAD_1)]
            }
            _ => usage,
        }
    }

    fn symbol(&self, usage: u16) -> Symbol {
        let pad = |digit: u16| Symbol::Char(char::from(b'0' + digit as u8));
        match usage {
            usage::PAD_DIVIDE => return Symbol::Char('/'),
            usage::PAD_MULTIPLY => return Symbol::Char('*'),
            usage::PAD_MINUS => return Symbol::Char('-'),
            usage::PAD_PLUS => return Symbol::Char('+'),
            usage::PAD_EQUAL => return Symbol::Char('='),
            usage::PAD_1..=usage::PAD_DECIMAL if !self.locks.num => return Symbol::None,
            usage::PAD_1..=usage::PAD_9 => return pad(usage - usage::PAD_1 + 1),
            usage::PAD_0 => return pad(0),
            usage::PAD_DECIMAL => return Symbol::Char(self.layout.decimal),
            _ => {}
        }
        let Some(key) = self.layout.key(usage) else {
            return Symbol::None;
        };
        let modifiers = self.modifiers();
        let caps = self.locks.caps && key.caps == Caps::Shift && !modifiers.altgr;
        let level = usize::from(modifiers.shift != caps) + 2 * usize::from(modifiers.altgr);
        key.levels[level]
    }
}
