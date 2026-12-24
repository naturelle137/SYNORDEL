//! The layouts. Usages name positions of an American keyboard: German Z sits
//! on `0x1C`, where the American one has Y.

use crate::{Caps, Key, Layout, Symbol};

/// All layouts; the first one is the default.
pub const LAYOUTS: &[Layout] = &[GERMAN, AMERICAN];

const NONE: Symbol = Symbol::None;

const fn c(character: char) -> Symbol {
    Symbol::Char(character)
}

const fn dead(accent: char) -> Symbol {
    Symbol::Dead(accent)
}

/// A letter that follows Caps Lock.
const fn letter(usage: u16, small: char, capital: char) -> Key {
    letter_with(usage, small, capital, NONE, NONE)
}

const fn letter_with(usage: u16, small: char, capital: char, third: Symbol, fourth: Symbol) -> Key {
    Key {
        usage,
        levels: [c(small), c(capital), third, fourth],
        caps: Caps::Shift,
    }
}

const fn key(usage: u16, plain: Symbol, shift: Symbol, third: Symbol, fourth: Symbol) -> Key {
    Key {
        usage,
        levels: [plain, shift, third, fourth],
        caps: Caps::Ignored,
    }
}

const fn pair(usage: u16, plain: char, shift: char) -> Key {
    key(usage, c(plain), c(shift), NONE, NONE)
}

/// Space is the same everywhere; with AltGr it does not break lines.
const SPACE: Key = key(0x2C, c(' '), c(' '), c('\u{A0}'), c('\u{202F}'));

/// German, DIN 2137 (T1), with the additional characters of the third level
/// that are usual on free systems.
const GERMAN: Layout = Layout {
    name: "de-DE",
    short: "DE",
    altgr: true,
    decimal: ',',
    keys: &[
        letter(0x04, 'a', 'A'),
        letter_with(0x05, 'b', 'B', c('“'), c('‘')),
        letter_with(0x06, 'c', 'C', c('¢'), c('©')),
        letter(0x07, 'd', 'D'),
        letter_with(0x08, 'e', 'E', c('€'), c('€')),
        letter(0x09, 'f', 'F'),
        letter(0x0A, 'g', 'G'),
        letter(0x0B, 'h', 'H'),
        letter(0x0C, 'i', 'I'),
        letter(0x0D, 'j', 'J'),
        letter(0x0E, 'k', 'K'),
        letter(0x0F, 'l', 'L'),
        letter_with(0x10, 'm', 'M', c('µ'), NONE),
        letter_with(0x11, 'n', 'N', c('”'), c('’')),
        letter(0x12, 'o', 'O'),
        letter(0x13, 'p', 'P'),
        letter_with(0x14, 'q', 'Q', c('@'), NONE),
        letter_with(0x15, 'r', 'R', c('®'), c('™')),
        letter_with(0x16, 's', 'S', NONE, c('ẞ')),
        letter(0x17, 't', 'T'),
        letter(0x18, 'u', 'U'),
        letter_with(0x19, 'v', 'V', c('„'), c('‚')),
        letter(0x1A, 'w', 'W'),
        letter_with(0x1B, 'x', 'X', c('«'), c('‹')),
        letter(0x1C, 'z', 'Z'),
        letter_with(0x1D, 'y', 'Y', c('»'), c('›')),
        key(0x1E, c('1'), c('!'), c('¹'), NONE),
        key(0x1F, c('2'), c('"'), c('²'), NONE),
        key(0x20, c('3'), c('§'), c('³'), NONE),
        key(0x21, c('4'), c('$'), c('¼'), NONE),
        key(0x22, c('5'), c('%'), c('½'), NONE),
        key(0x23, c('6'), c('&'), c('¬'), NONE),
        key(0x24, c('7'), c('/'), c('{'), NONE),
        key(0x25, c('8'), c('('), c('['), NONE),
        key(0x26, c('9'), c(')'), c(']'), c('±')),
        key(0x27, c('0'), c('='), c('}'), c('°')),
        SPACE,
        key(0x2D, c('ß'), c('?'), c('\\'), c('ẞ')),
        key(0x2E, dead('´'), dead('`'), dead('¨'), NONE),
        letter(0x2F, 'ü', 'Ü'),
        key(0x30, c('+'), c('*'), c('~'), NONE),
        // The same key in the reports of different keyboards.
        key(0x31, c('#'), c('\''), c('’'), NONE),
        key(0x32, c('#'), c('\''), c('’'), NONE),
        letter(0x33, 'ö', 'Ö'),
        letter(0x34, 'ä', 'Ä'),
        key(0x35, dead('^'), c('°'), c('′'), c('″')),
        key(0x36, c(','), c(';'), c('·'), c('×')),
        key(0x37, c('.'), c(':'), c('…'), c('÷')),
        key(0x38, c('-'), c('_'), c('–'), c('—')),
        key(0x64, c('<'), c('>'), c('|'), NONE),
    ],
};

const AMERICAN: Layout = Layout {
    name: "en-US",
    short: "US",
    altgr: false,
    decimal: '.',
    keys: &[
        letter(0x04, 'a', 'A'),
        letter(0x05, 'b', 'B'),
        letter(0x06, 'c', 'C'),
        letter(0x07, 'd', 'D'),
        letter(0x08, 'e', 'E'),
        letter(0x09, 'f', 'F'),
        letter(0x0A, 'g', 'G'),
        letter(0x0B, 'h', 'H'),
        letter(0x0C, 'i', 'I'),
        letter(0x0D, 'j', 'J'),
        letter(0x0E, 'k', 'K'),
        letter(0x0F, 'l', 'L'),
        letter(0x10, 'm', 'M'),
        letter(0x11, 'n', 'N'),
        letter(0x12, 'o', 'O'),
        letter(0x13, 'p', 'P'),
        letter(0x14, 'q', 'Q'),
        letter(0x15, 'r', 'R'),
        letter(0x16, 's', 'S'),
        letter(0x17, 't', 'T'),
        letter(0x18, 'u', 'U'),
        letter(0x19, 'v', 'V'),
        letter(0x1A, 'w', 'W'),
        letter(0x1B, 'x', 'X'),
        letter(0x1C, 'y', 'Y'),
        letter(0x1D, 'z', 'Z'),
        pair(0x1E, '1', '!'),
        pair(0x1F, '2', '@'),
        pair(0x20, '3', '#'),
        pair(0x21, '4', '$'),
        pair(0x22, '5', '%'),
        pair(0x23, '6', '^'),
        pair(0x24, '7', '&'),
        pair(0x25, '8', '*'),
        pair(0x26, '9', '('),
        pair(0x27, '0', ')'),
        SPACE,
        pair(0x2D, '-', '_'),
        pair(0x2E, '=', '+'),
        pair(0x2F, '[', '{'),
        pair(0x30, ']', '}'),
        pair(0x31, '\\', '|'),
        pair(0x32, '\\', '|'),
        pair(0x33, ';', ':'),
        pair(0x34, '\'', '"'),
        pair(0x35, '`', '~'),
        pair(0x36, ',', '<'),
        pair(0x37, '.', '>'),
        pair(0x38, '/', '?'),
        pair(0x64, '\\', '|'),
    ],
};
