//! Usages of the HID page "Keyboard/Keypad" with a meaning of their own.

pub const ENTER: u16 = 0x28;
pub const ESCAPE: u16 = 0x29;
pub const BACKSPACE: u16 = 0x2A;
pub const TAB: u16 = 0x2B;
pub const SPACE: u16 = 0x2C;
pub const CAPS_LOCK: u16 = 0x39;
pub const F1: u16 = 0x3A;
pub const F4: u16 = 0x3D;
pub const F7: u16 = 0x40;
pub const F8: u16 = 0x41;
pub const F12: u16 = 0x45;
pub const PRINT_SCREEN: u16 = 0x46;
pub const SCROLL_LOCK: u16 = 0x47;
pub const INSERT: u16 = 0x49;
pub const HOME: u16 = 0x4A;
pub const PAGE_UP: u16 = 0x4B;
pub const DELETE: u16 = 0x4C;
pub const END: u16 = 0x4D;
pub const PAGE_DOWN: u16 = 0x4E;
pub const RIGHT: u16 = 0x4F;
pub const LEFT: u16 = 0x50;
pub const DOWN: u16 = 0x51;
pub const UP: u16 = 0x52;
pub const NUM_LOCK: u16 = 0x53;
pub const PAD_DIVIDE: u16 = 0x54;
pub const PAD_MULTIPLY: u16 = 0x55;
pub const PAD_MINUS: u16 = 0x56;
pub const PAD_PLUS: u16 = 0x57;
pub const PAD_ENTER: u16 = 0x58;
pub const PAD_1: u16 = 0x59;
pub const PAD_9: u16 = 0x61;
pub const PAD_0: u16 = 0x62;
pub const PAD_DECIMAL: u16 = 0x63;
pub const PAD_EQUAL: u16 = 0x67;
pub const LEFT_CONTROL: u16 = 0xE0;
pub const LEFT_SHIFT: u16 = 0xE1;
pub const LEFT_ALT: u16 = 0xE2;
pub const LEFT_SUPER: u16 = 0xE3;
pub const RIGHT_CONTROL: u16 = 0xE4;
pub const RIGHT_SHIFT: u16 = 0xE5;
pub const RIGHT_ALT: u16 = 0xE6;
pub const RIGHT_SUPER: u16 = 0xE7;

pub const fn is_modifier(usage: u16) -> bool {
    matches!(usage, LEFT_CONTROL..=RIGHT_SUPER)
}

pub const fn is_lock(usage: u16) -> bool {
    matches!(usage, CAPS_LOCK | SCROLL_LOCK | NUM_LOCK)
}
