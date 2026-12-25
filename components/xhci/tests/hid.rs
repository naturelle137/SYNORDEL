//! Descriptors and reports of real devices.

use synordel_xhci::hid::{BOOT_KEYBOARD, BOOT_MOUSE, Decoder, Event, Layout, Lights};

fn decoder(descriptor: &[u8]) -> Decoder {
    Decoder::new(Layout::parse(descriptor).unwrap())
}

fn events(decoder: &mut Decoder, report: &[u8]) -> Vec<Event> {
    let mut events = Vec::new();
    decoder.report(report, &mut events);
    events
}

/// `usb-tablet` of QEMU
const TABLET: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xff, 0x7f, 0x35, 0x00, 0x46, 0xff, 0x7f,
    0x75, 0x10, 0x95, 0x02, 0x81, 0x02, 0x05, 0x01, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x35, 0x00,
    0x45, 0x00, 0x75, 0x08, 0x95, 0x01, 0x81, 0x06, 0xc0, 0xc0,
];

/// `usb-mouse` of QEMU
const MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x05,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x05, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x03, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x09, 0x38, 0x15, 0x81, 0x25, 0x7f, 0x75, 0x08, 0x95, 0x03,
    0x81, 0x06, 0xc0, 0xc0,
];

/// Mouse of a wireless receiver: report number, 16 buttons, axes of 12 bits,
/// horizontal wheel; then a collection of a manufacturer.
const WIRELESS: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x02, 0x09, 0x01, 0xa1, 0x00, 0x05, 0x09, 0x19, 0x01,
    0x29, 0x10, 0x15, 0x00, 0x25, 0x01, 0x95, 0x10, 0x75, 0x01, 0x81, 0x02, 0x05, 0x01, 0x16, 0x01,
    0xf8, 0x26, 0xff, 0x07, 0x75, 0x0c, 0x95, 0x02, 0x09, 0x30, 0x09, 0x31, 0x81, 0x06, 0x15, 0x81,
    0x25, 0x7f, 0x75, 0x08, 0x95, 0x01, 0x09, 0x38, 0x81, 0x06, 0x05, 0x0c, 0x0a, 0x38, 0x02, 0x95,
    0x01, 0x81, 0x06, 0xc0, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x10, 0x75, 0x08,
    0x95, 0x06, 0x15, 0x00, 0x26, 0xff, 0x00, 0x09, 0x01, 0x81, 0x00, 0x09, 0x01, 0x91, 0x00, 0xc0,
];

/// Keyboard with all keys as bits in one numbered report and the first six as
/// a list in another one.
const NKRO: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xa1, 0x01, 0x85, 0x01, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00,
    0x25, 0x01, 0x95, 0x08, 0x75, 0x01, 0x81, 0x02, 0x19, 0x00, 0x29, 0xe7, 0x15, 0x00, 0x26, 0xe7,
    0x00, 0x95, 0x06, 0x75, 0x08, 0x81, 0x00, 0x05, 0x08, 0x19, 0x01, 0x29, 0x03, 0x25, 0x01, 0x95,
    0x03, 0x75, 0x01, 0x91, 0x02, 0x95, 0x05, 0x91, 0x01, 0xc0, 0x05, 0x01, 0x09, 0x06, 0xa1, 0x01,
    0x85, 0x06, 0x05, 0x07, 0x19, 0xe0, 0x29, 0xe7, 0x15, 0x00, 0x25, 0x01, 0x95, 0x08, 0x75, 0x01,
    0x81, 0x02, 0x19, 0x00, 0x29, 0x77, 0x95, 0x78, 0x75, 0x01, 0x81, 0x02, 0xc0,
];

const GAMEPAD: &[u8] = &[
    0x05, 0x01, 0x09, 0x05, 0xa1, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75,
    0x08, 0x95, 0x02, 0x81, 0x02, 0x05, 0x09, 0x19, 0x01, 0x29, 0x08, 0x25, 0x01, 0x75, 0x01, 0x95,
    0x08, 0x81, 0x02, 0xc0,
];

/// Media keys of a keyboard, as a list of consumer usages and as bits.
const MEDIA_LIST: &[u8] = &[
    0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x03, 0x15, 0x00, 0x26, 0xff, 0x03, 0x19, 0x00, 0x2a,
    0xff, 0x03, 0x75, 0x10, 0x95, 0x01, 0x81, 0x00, 0xc0,
];
const MEDIA_BITS: &[u8] = &[
    0x05, 0x0c, 0x09, 0x01, 0xa1, 0x01, 0x15, 0x00, 0x25, 0x01, 0x09, 0xe9, 0x09, 0xea, 0x09, 0xcd,
    0x09, 0xe2, 0x75, 0x01, 0x95, 0x04, 0x81, 0x02, 0x95, 0x04, 0x81, 0x01, 0xc0,
];

#[test]
fn media_keys_are_keys_of_the_keyboard_page() {
    let mut list = decoder(MEDIA_LIST);
    assert_eq!(
        events(&mut list, &[3, 0xe9, 0x00]),
        [Event::Key(0x80, true)]
    );
    assert_eq!(
        events(&mut list, &[3, 0x00, 0x00]),
        [Event::Key(0x80, false)]
    );
    // Play and pause is not one of them.
    assert_eq!(events(&mut list, &[3, 0xcd, 0x00]), []);
    let mut bits = decoder(MEDIA_BITS);
    assert_eq!(events(&mut bits, &[0b0010]), [Event::Key(0x81, true)]);
    assert_eq!(
        events(&mut bits, &[0b1000]),
        [Event::Key(0x81, false), Event::Key(0x7f, true)]
    );
}

#[test]
fn boot_keyboard() {
    let mut keyboard = decoder(BOOT_KEYBOARD);
    assert!(keyboard.layout().has_keys() && !keyboard.layout().has_pointer());
    assert_eq!(keyboard.layout().input_size, 8);
    let mut press = |report: [u8; 8]| events(&mut keyboard, &report);
    use Event::Key;
    assert_eq!(press([0, 0, 4, 0, 0, 0, 0, 0]), [Key(4, true)]);
    // The order in the list does not matter.
    assert_eq!(press([0, 0, 5, 4, 0, 0, 0, 0]), [Key(5, true)]);
    assert_eq!(press([0, 0, 5, 4, 0, 0, 0, 0]), []);
    // Released, shift, pressed: in an order that makes sense.
    assert_eq!(
        press([2, 0, 6, 0, 0, 0, 0, 0]),
        [Key(4, false), Key(5, false), Key(0xE1, true), Key(6, true)]
    );
    // Too many keys: nothing changes.
    assert_eq!(press([2, 0, 1, 1, 1, 1, 1, 1]), []);
    assert_eq!(press([0; 8]), [Key(6, false), Key(0xE1, false)]);
}

#[test]
fn keyboard_lights() {
    let keyboard = Layout::parse(BOOT_KEYBOARD).unwrap();
    let lights = |num, caps, scroll| keyboard.light_report(Lights { num, caps, scroll }).unwrap();
    assert_eq!(lights(false, false, false), (0, vec![0]));
    assert_eq!(lights(true, false, false), (0, vec![1]));
    assert_eq!(lights(true, true, true), (0, vec![7]));
    let keyboard = Layout::parse(NKRO).unwrap();
    let caps = Lights {
        caps: true,
        ..Lights::default()
    };
    assert_eq!(keyboard.light_report(caps), Some((1, vec![1, 2])));
    assert_eq!(Layout::parse(MOUSE).unwrap().light_report(caps), None);
}

#[test]
fn tablet() {
    let mut tablet = decoder(TABLET);
    assert_eq!(tablet.layout().input_size, 6);
    use Event::{Button, Position, Wheel};
    assert_eq!(
        events(&mut tablet, &[0, 0xff, 0x7f, 0, 0, 0]),
        [Position(0xffff, 0)]
    );
    assert_eq!(
        events(&mut tablet, &[1, 0xff, 0x3f, 0, 0x40, 0]),
        [Position(0x7ffe, 0x8000), Button(0, true)]
    );
    assert_eq!(
        events(&mut tablet, &[6, 0xff, 0x3f, 0, 0x40, 0xff]),
        [
            Button(0, false),
            Button(1, true),
            Button(2, true),
            Wheel(-120, 0)
        ]
    );
    // Outside of the area the pen is not there.
    assert_eq!(events(&mut tablet, &[6, 0xff, 0xff, 0, 0, 0]), []);
}

#[test]
fn mice() {
    use Event::{Button, Move, Wheel};
    let mut mouse = decoder(MOUSE);
    assert_eq!(events(&mut mouse, &[0, 5, 0xfb, 0]), [Move(5, -5)]);
    assert_eq!(
        events(&mut mouse, &[0x18, 0, 0, 1]),
        [Button(3, true), Button(4, true), Wheel(120, 0)]
    );
    let mut boot = decoder(BOOT_MOUSE);
    assert_eq!(
        events(&mut boot, &[2, 1, 0x81]),
        [Move(1, -127), Button(1, true)]
    );

    let mut wireless = decoder(WIRELESS);
    assert_eq!(wireless.layout().input_size, 8);
    // Report 2: buttons 16, x and y with 12 bits, wheel, pan
    assert_eq!(
        events(&mut wireless, &[2, 1, 0, 0xfe, 0x5f, 0x00, 2, 0xff]),
        [Move(-2, 5), Button(0, true), Wheel(240, -120)]
    );
    // A report of the manufacturer changes nothing.
    assert_eq!(events(&mut wireless, &[0x10, 0, 0, 0, 0, 0, 0]), []);
    let mut released = Vec::new();
    wireless.release(&mut released);
    assert_eq!(released, [Button(0, false)]);
}

#[test]
fn all_keys_at_once() {
    use Event::Key;
    let mut keyboard = decoder(NKRO);
    let mut report = [0u8; 17];
    report[0] = 6;
    // Keys 4 to 23
    report[2..5].copy_from_slice(&[0xf0, 0xff, 0xff]);
    let pressed: Vec<Event> = (4..24).map(|key| Key(key, true)).collect();
    assert_eq!(events(&mut keyboard, &report), pressed);
    // The same key in both reports is one key.
    assert_eq!(events(&mut keyboard, &[1, 0, 4, 0, 0, 0, 0, 0]), []);
    report[2] = 0xe0;
    assert_eq!(events(&mut keyboard, &report), []);
    assert_eq!(
        events(&mut keyboard, &[1, 0, 0, 0, 0, 0, 0, 0]),
        [Key(4, false)]
    );
}

#[test]
fn other_devices_are_ignored() {
    let gamepad = Layout::parse(GAMEPAD).unwrap();
    assert!(!gamepad.has_keys() && !gamepad.has_pointer());
    assert_eq!(events(&mut Decoder::new(gamepad), &[0, 0, 0xff]), []);
}

/// Damaged descriptors and arbitrary reports never do any harm.
#[test]
fn damage() {
    let mut state = 1u64;
    let mut random = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 24) as usize
    };
    for round in 0..60_000 {
        let samples = [BOOT_KEYBOARD, TABLET, MOUSE, WIRELESS, NKRO, GAMEPAD];
        let mut descriptor = samples[round % samples.len()].to_vec();
        for _ in 0..random() % 6 {
            let at = random() % descriptor.len();
            match random() % 3 {
                0 => descriptor[at] = random() as u8,
                1 => descriptor.truncate(at + 1),
                _ => descriptor.insert(at, random() as u8),
            }
        }
        let Some(layout) = Layout::parse(&descriptor) else {
            continue;
        };
        layout.light_report(Lights {
            num: true,
            caps: true,
            scroll: true,
        });
        let mut decoder = Decoder::new(layout);
        let mut list = Vec::new();
        for _ in 0..4 {
            let report: Vec<u8> = (0..random() % 20).map(|_| random() as u8).collect();
            decoder.report(&report, &mut list);
        }
        decoder.release(&mut list);
        // Nothing stays pressed.
        let mut held = std::collections::BTreeSet::new();
        for event in list {
            match event {
                Event::Key(key, true) => assert!(held.insert(key)),
                Event::Key(key, false) => assert!(held.remove(&key)),
                Event::Button(number, true) => assert!(held.insert(1000 + u16::from(number))),
                Event::Button(number, false) => assert!(held.remove(&(1000 + u16::from(number)))),
                Event::Position(x, y) => assert!(x <= 0xffff && y <= 0xffff),
                _ => {}
            }
        }
        assert!(held.is_empty());
    }
}
