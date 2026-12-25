//! Key names and characters as QEMU key codes (positions of a US keyboard).

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde_json::{Value, json};

/// Keyboard layout that is active in the guest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Layout {
    De,
    Us,
}

/// Keys pressed together.
pub type Chord = Vec<&'static str>;

/// QMP input events that press or release all keys of a chord in order.
pub fn events(chord: &[&str], down: bool) -> Vec<Value> {
    let event = |key: &&str| {
        let key = json!({ "type": "qcode", "data": key });
        json!({ "type": "key", "data": { "down": down, "key": key } })
    };
    if down {
        chord.iter().map(event).collect()
    } else {
        chord.iter().rev().map(event).collect()
    }
}

/// Down and up, modifiers around the others: a keyboard does the same.
pub fn stroke(chord: &[&str]) -> Vec<Value> {
    let mut events = events(chord, true);
    events.extend(self::events(chord, false));
    events
}

/// `ctrl+shift+a`, names of keys as printed on a US keyboard.
pub fn chord(text: &str) -> Result<Chord> {
    text.split('+')
        .map(|name| key(name).with_context(|| format!("unknown key `{name}` in `{text}`")))
        .collect()
}

fn key(name: &str) -> Option<&'static str> {
    const NAMES: &[(&str, &str)] = &[
        ("ctrl", "ctrl"),
        ("control", "ctrl"),
        ("shift", "shift"),
        ("alt", "alt"),
        ("altgr", "alt_r"),
        ("super", "meta_l"),
        ("meta", "meta_l"),
        ("enter", "ret"),
        ("return", "ret"),
        ("esc", "esc"),
        ("escape", "esc"),
        ("space", "spc"),
        ("tab", "tab"),
        ("backspace", "backspace"),
        ("delete", "delete"),
        ("del", "delete"),
        ("insert", "insert"),
        ("home", "home"),
        ("end", "end"),
        ("pageup", "pgup"),
        ("pagedown", "pgdn"),
        ("up", "up"),
        ("down", "down"),
        ("left", "left"),
        ("right", "right"),
        ("capslock", "caps_lock"),
        ("print", "print"),
        ("mute", "audiomute"),
        ("volumeup", "volumeup"),
        ("volumedown", "volumedown"),
        ("menu", "compose"),
        ("minus", "minus"),
        ("equal", "equal"),
        ("comma", "comma"),
        ("dot", "dot"),
        ("slash", "slash"),
        ("less", "less"),
        ("f1", "f1"),
        ("f2", "f2"),
        ("f3", "f3"),
        ("f4", "f4"),
        ("f5", "f5"),
        ("f6", "f6"),
        ("f7", "f7"),
        ("f8", "f8"),
        ("f9", "f9"),
        ("f10", "f10"),
        ("f11", "f11"),
        ("f12", "f12"),
    ];
    let name = name.trim().to_ascii_lowercase();
    if let Some((_, code)) = NAMES.iter().find(|(other, _)| *other == name) {
        return Some(code);
    }
    let mut characters = name.chars();
    match (characters.next(), characters.next()) {
        (Some(character), None) => plain(character),
        _ => None,
    }
}

/// Letters and digits by position.
fn plain(character: char) -> Option<&'static str> {
    const KEYS: &str = "abcdefghijklmnopqrstuvwxyz0123456789";
    KEYS.find(character).map(|at| &KEYS[at..=at])
}

/// Characters that need a different key or a modifier. Position in the first
/// string of a row = position in the second one.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
);

const DIGITS: &[&str] = &["1", "2", "3", "4", "5", "6", "7", "8", "9", "0"];

const US: &[Row] = &[
    (&["shift"], "!@#$%^&*()", DIGITS),
    (
        &[],
        " \n\t-=[]\\;'`,./",
        &[
            "spc",
            "ret",
            "tab",
            "minus",
            "equal",
            "bracket_left",
            "bracket_right",
            "backslash",
            "semicolon",
            "apostrophe",
            "grave_accent",
            "comma",
            "dot",
            "slash",
        ],
    ),
    (
        &["shift"],
        "_+{}|:\"~<>?",
        &[
            "minus",
            "equal",
            "bracket_left",
            "bracket_right",
            "backslash",
            "semicolon",
            "apostrophe",
            "grave_accent",
            "comma",
            "dot",
            "slash",
        ],
    ),
];

const DE: &[Row] = &[
    (&["shift"], "!\"§$%&/()=", DIGITS),
    (
        &[],
        " \n\tßü+öä#<,.-zy",
        &[
            "spc",
            "ret",
            "tab",
            "minus",
            "bracket_left",
            "bracket_right",
            "semicolon",
            "apostrophe",
            "backslash",
            "less",
            "comma",
            "dot",
            "slash",
            "y",
            "z",
        ],
    ),
    (
        &["shift"],
        "?Ü*ÖÄ'>;:_ZY",
        &[
            "minus",
            "bracket_left",
            "bracket_right",
            "semicolon",
            "apostrophe",
            "backslash",
            "less",
            "comma",
            "dot",
            "slash",
            "y",
            "z",
        ],
    ),
    (
        &["alt_r"],
        "{[]}\\~|@€²³µ",
        &[
            "7",
            "8",
            "9",
            "0",
            "minus",
            "bracket_right",
            "less",
            "q",
            "e",
            "2",
            "3",
            "m",
        ],
    ),
];

/// Dead keys: pressed before a space they give the character itself.
const DE_DEAD: &[(char, &[&str])] = &[
    ('^', &["grave_accent"]),
    ('´', &["equal"]),
    ('`', &["shift", "equal"]),
];

/// Chords to press one after the other for `character`.
pub fn strokes(character: char, layout: Layout) -> Result<Vec<Chord>> {
    let rows = match layout {
        Layout::De => DE,
        Layout::Us => US,
    };
    for (modifiers, characters, keys) in rows {
        if let Some(at) = characters.chars().position(|other| other == character) {
            return Ok(vec![[*modifiers, &[keys[at]]].concat()]);
        }
    }
    if layout == Layout::De
        && let Some((_, keys)) = DE_DEAD.iter().find(|(other, _)| *other == character)
    {
        return Ok(vec![keys.to_vec(), vec!["spc"]]);
    }
    if let Some(key) = plain(character) {
        return Ok(vec![vec![key]]);
    }
    plain(character.to_ascii_lowercase())
        .map(|key| vec![vec!["shift", key]])
        .with_context(|| format!("`{character}` is not on the {layout:?} keyboard"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_complete() {
        for (_, characters, keys) in US.iter().chain(DE) {
            assert_eq!(characters.chars().count(), keys.len(), "{characters}");
        }
        for character in (' '..='~').filter(|c| *c != '\x7f') {
            for layout in [Layout::De, Layout::Us] {
                strokes(character, layout).unwrap();
            }
        }
    }

    #[test]
    fn layouts_differ() {
        let one = |character, layout| strokes(character, layout).unwrap().concat();
        assert_eq!(one('z', Layout::Us), ["z"]);
        assert_eq!(one('z', Layout::De), ["y"]);
        assert_eq!(one('Y', Layout::De), ["shift", "z"]);
        assert_eq!(one('@', Layout::De), ["alt_r", "q"]);
        assert_eq!(one('@', Layout::Us), ["shift", "2"]);
        assert_eq!(one('A', Layout::De), ["shift", "a"]);
        assert_eq!(strokes('^', Layout::De).unwrap().len(), 2);
        assert!(strokes('ü', Layout::Us).is_err());
    }

    #[test]
    fn chords() {
        assert_eq!(chord("ctrl+space").unwrap(), ["ctrl", "spc"]);
        assert_eq!(chord("Ctrl+Shift+Z").unwrap(), ["ctrl", "shift", "z"]);
        assert!(chord("ctrl+hyper").is_err());
        assert!(chord("").is_err());
    }
}
