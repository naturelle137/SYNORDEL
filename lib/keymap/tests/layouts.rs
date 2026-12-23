//! Every key of the layouts on every level.

use synordel_keymap::{Keyboard, LAYOUTS, Layout, Symbol, compose, usage};

fn keyboard(name: &str) -> Keyboard {
    Keyboard::new(Layout::named(name).unwrap())
}

/// Presses and releases the key with these modifiers held.
fn tap(keyboard: &mut Keyboard, modifiers: &[u16], key: u16) -> String {
    for modifier in modifiers {
        assert_eq!(keyboard.press(*modifier).text, "");
    }
    let text = keyboard.press(key).text;
    keyboard.release(key);
    for modifier in modifiers {
        keyboard.release(*modifier);
    }
    text
}

const SHIFT: &[u16] = &[usage::LEFT_SHIFT];
const ALTGR: &[u16] = &[usage::RIGHT_ALT];

/// Keys in the order in which they are printed on the keyboard.
const ROWS: [&[u16]; 4] = [
    &[
        0x35, 0x1E, 0x1F, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2D, 0x2E,
    ],
    &[
        0x14, 0x1A, 0x08, 0x15, 0x17, 0x1C, 0x18, 0x0C, 0x12, 0x13, 0x2F, 0x30,
    ],
    &[
        0x04, 0x16, 0x07, 0x09, 0x0A, 0x0B, 0x0D, 0x0E, 0x0F, 0x33, 0x34, 0x32,
    ],
    &[
        0x64, 0x1D, 0x1B, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38,
    ],
];

/// Compares a whole keyboard with what is printed on it. `␣` in `rows` is a
/// key without text.
fn check(name: &str, modifiers: &[u16], rows: [&str; 4]) {
    for (keys, printed) in ROWS.iter().zip(rows) {
        assert_eq!(keys.len(), printed.chars().count(), "{printed}");
        for (key, expected) in keys.iter().zip(printed.chars()) {
            let mut keyboard = keyboard(name);
            let text = tap(&mut keyboard, modifiers, *key);
            let expected = match expected {
                '␣' => String::new(),
                other => other.into(),
            };
            assert_eq!(text, expected, "{name}, key {key:#x}, {modifiers:x?}");
        }
    }
}

#[test]
fn german_keys() {
    check(
        "de-DE",
        &[],
        [
            "␣1234567890ß␣",
            "qwertzuiopü+",
            "asdfghjklöä#",
            "<yxcvbnm,.-",
        ],
    );
    for shift in [usage::LEFT_SHIFT, usage::RIGHT_SHIFT] {
        check(
            "de-DE",
            &[shift],
            [
                "°!\"§$%&/()=?␣",
                "QWERTZUIOPÜ*",
                "ASDFGHJKLÖÄ'",
                ">YXCVBNM;:_",
            ],
        );
    }
    check(
        "de-DE",
        ALTGR,
        [
            "′¹²³¼½¬{[]}\\␣",
            "@␣€®␣␣␣␣␣␣␣~",
            "␣␣␣␣␣␣␣␣␣␣␣’",
            "|»«¢„“”µ·…–",
        ],
    );
    check(
        "de-DE",
        &[usage::LEFT_SHIFT, usage::RIGHT_ALT],
        [
            "″␣␣␣␣␣␣␣␣±°ẞ␣",
            "␣␣€™␣␣␣␣␣␣␣␣",
            "␣ẞ␣␣␣␣␣␣␣␣␣␣",
            "␣›‹©‚‘’␣×÷—",
        ],
    );
}

#[test]
fn american_keys() {
    check(
        "en-US",
        &[],
        [
            "`1234567890-=",
            "qwertyuiop[]",
            "asdfghjkl;'\\",
            "\\zxcvbnm,./",
        ],
    );
    check(
        "en-US",
        SHIFT,
        [
            "~!@#$%^&*()_+",
            "QWERTYUIOP{}",
            "ASDFGHJKL:\"|",
            "|ZXCVBNM<>?",
        ],
    );
    // The right Alt key is an ordinary one here.
    let mut keyboard = keyboard("en-US");
    keyboard.press(usage::RIGHT_ALT);
    assert!(keyboard.modifiers().alt && !keyboard.modifiers().altgr);
}

#[test]
fn caps_lock_changes_letters_only() {
    let mut keyboard = keyboard("de-DE");
    tap(&mut keyboard, &[], usage::CAPS_LOCK);
    assert!(keyboard.locks().caps);
    for (key, plain, shifted) in [
        (0x04, "A", "a"),
        (0x1C, "Z", "z"),
        (0x2F, "Ü", "ü"),
        (0x33, "Ö", "ö"),
        (0x34, "Ä", "ä"),
        (0x2D, "ß", "?"),
        (0x1E, "1", "!"),
        (0x36, ",", ";"),
        (0x64, "<", ">"),
    ] {
        assert_eq!(tap(&mut keyboard, &[], key), plain);
        assert_eq!(tap(&mut keyboard, SHIFT, key), shifted);
    }
    // The third level stays as it is.
    assert_eq!(tap(&mut keyboard, ALTGR, 0x14), "@");
    assert_eq!(tap(&mut keyboard, ALTGR, 0x10), "µ");
    tap(&mut keyboard, &[], usage::CAPS_LOCK);
    assert_eq!(tap(&mut keyboard, &[], 0x04), "a");
}

#[test]
fn german_accents() {
    const ACUTE: u16 = 0x2E;
    const CIRCUMFLEX: u16 = 0x35;
    let mut keyboard = keyboard("de-DE");
    let mut accent = |modifiers: &[u16], accent: u16, then: &[u16], key: u16| {
        assert_eq!(tap(&mut keyboard, modifiers, accent), "");
        tap(&mut keyboard, then, key)
    };
    assert_eq!(accent(&[], ACUTE, &[], 0x08), "é");
    assert_eq!(accent(&[], ACUTE, SHIFT, 0x08), "É");
    assert_eq!(accent(SHIFT, ACUTE, &[], 0x04), "à");
    assert_eq!(accent(&[], CIRCUMFLEX, &[], 0x12), "ô");
    assert_eq!(accent(ALTGR, ACUTE, &[], 0x08), "ë");
    // Accents themselves
    assert_eq!(accent(&[], ACUTE, &[], usage::SPACE), "´");
    assert_eq!(accent(SHIFT, ACUTE, &[], usage::SPACE), "`");
    assert_eq!(accent(&[], CIRCUMFLEX, &[], usage::SPACE), "^");
    assert_eq!(accent(&[], CIRCUMFLEX, &[], CIRCUMFLEX), "^");
    // Without such a letter both characters appear: x^2
    assert_eq!(accent(&[], CIRCUMFLEX, &[], 0x1F), "^2");
    assert_eq!(accent(&[], ACUTE, &[], 0x1B), "´x");
    // Nothing is left over.
    assert_eq!(tap(&mut keyboard, &[], 0x08), "e");
    // One accent after the other: the first one stands alone.
    assert_eq!(tap(&mut keyboard, &[], ACUTE), "");
    assert_eq!(tap(&mut keyboard, &[], CIRCUMFLEX), "´");
    assert_eq!(tap(&mut keyboard, &[], 0x04), "â");
}

#[test]
fn an_accent_can_be_cancelled() {
    let mut keyboard = keyboard("de-DE");
    for key in [usage::ESCAPE, usage::BACKSPACE, usage::LEFT] {
        assert_eq!(tap(&mut keyboard, &[], 0x2E), "");
        assert_eq!(tap(&mut keyboard, &[], key), "");
        assert_eq!(tap(&mut keyboard, &[], 0x08), "e");
    }
    tap(&mut keyboard, &[], 0x2E);
    keyboard.cancel_accent();
    assert_eq!(tap(&mut keyboard, &[], 0x08), "e");
    // Modifiers and locks do not.
    tap(&mut keyboard, &[], 0x2E);
    tap(&mut keyboard, &[], usage::LEFT_SHIFT);
    tap(&mut keyboard, &[], usage::CAPS_LOCK);
    assert_eq!(tap(&mut keyboard, &[], 0x08), "É");
}

#[test]
fn shortcuts_know_the_letter() {
    let mut keyboard = keyboard("de-DE");
    for modifier in [usage::LEFT_CONTROL, usage::LEFT_ALT, usage::RIGHT_SUPER] {
        // Z is where the American keyboard has Y.
        assert_eq!(tap(&mut keyboard, &[modifier], 0x1C), "z");
        assert_eq!(tap(&mut keyboard, &[modifier], 0x2E), "");
        assert_eq!(tap(&mut keyboard, &[], 0x08), "e", "no accent is left");
    }
    // A command leaves the accent alone.
    tap(&mut keyboard, &[], 0x2E);
    assert_eq!(tap(&mut keyboard, &[usage::LEFT_CONTROL], 0x06), "c");
    assert_eq!(tap(&mut keyboard, &[], 0x08), "é");
}

#[test]
fn number_pad() {
    let mut keyboard = keyboard("de-DE");
    assert!(keyboard.locks().num);
    let digits: String = (usage::PAD_1..=usage::PAD_DECIMAL)
        .map(|key| tap(&mut keyboard, &[], key))
        .collect();
    assert_eq!(digits, "1234567890,");
    let signs: String = (usage::PAD_DIVIDE..=usage::PAD_ENTER)
        .map(|key| tap(&mut keyboard, &[], key))
        .collect();
    assert_eq!(signs, "/*-+");
    keyboard.set_layout(Layout::named("en-US").unwrap());
    assert_eq!(tap(&mut keyboard, &[], usage::PAD_DECIMAL), ".");

    tap(&mut keyboard, &[], usage::NUM_LOCK);
    let cursor: Vec<u16> = (usage::PAD_1..=usage::PAD_DECIMAL)
        .map(|key| {
            let stroke = keyboard.press(key);
            assert_eq!(stroke.text, "");
            assert_eq!(keyboard.release(key), stroke.usage);
            stroke.usage
        })
        .collect();
    use usage::*;
    let expected = [
        END, DOWN, PAGE_DOWN, LEFT, 0x5D, RIGHT, HOME, UP, PAGE_UP, INSERT, DELETE,
    ];
    assert_eq!(cursor, expected);
}

#[test]
fn repetition_and_control_keys() {
    let mut keyboard = keyboard("de-DE");
    keyboard.press(0x33);
    assert_eq!(keyboard.repeat(0x33).text, "ö");
    keyboard.press(usage::LEFT_SHIFT);
    assert_eq!(keyboard.repeat(0x33).text, "Ö");
    keyboard.release(usage::LEFT_SHIFT);
    // An accent does not repeat.
    keyboard.press(0x2E);
    assert_eq!(keyboard.repeat(0x2E).text, "");
    keyboard.cancel_accent();
    for key in [
        usage::ENTER,
        usage::TAB,
        usage::BACKSPACE,
        usage::F1,
        usage::DELETE,
        0x00,
    ] {
        assert_eq!(tap(&mut keyboard, &[], key), "");
    }
}

#[test]
fn unknown_usages_are_harmless() {
    for layout in LAYOUTS {
        let mut keyboard = Keyboard::new(layout);
        for key in 0..=u16::MAX {
            keyboard.press(key);
            keyboard.repeat(key);
            assert_eq!(keyboard.is_held(key), key < 256);
            keyboard.release(key);
            assert!(!keyboard.is_held(key));
        }
        assert_eq!(keyboard.modifiers(), Default::default());
    }
}

#[test]
fn tables_are_consistent() {
    for layout in LAYOUTS {
        for (index, key) in layout.keys.iter().enumerate() {
            let twice = layout.keys[..index].iter().any(|k| k.usage == key.usage);
            assert!(!twice, "{}: {:#x} twice", layout.name, key.usage);
            for symbol in key.levels {
                if let Symbol::Dead(accent) = symbol {
                    assert!(compose(accent, 'e').is_some() || compose(accent, 'n').is_some());
                }
            }
        }
        assert_eq!(Layout::named(layout.name), Some(layout));
    }
    assert_eq!(Layout::named("de").unwrap().name, "de-DE");
    assert_eq!(Layout::named("de_AT").unwrap().name, "de-DE");
    assert_eq!(Layout::named("en-GB").unwrap().name, "en-US");
    assert_eq!(Layout::named("fr-FR"), None);
    assert_eq!(Layout::named(""), None);
}
