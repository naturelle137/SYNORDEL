//! Input devices as they describe themselves: report descriptors (HID 1.11)
//! and the reports in the format these describe.
//!
//! Descriptor and reports come from the device, so nothing here trusts a
//! length, a count or an order.

use alloc::vec::Vec;

/// What the user has done.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Usage of the page "Keyboard/Keypad".
    Key(u16, bool),
    /// Counts of a mouse, positive to the right and down.
    Move(i32, i32),
    /// 0..=65535 of the whole area.
    Position(u32, u32),
    /// 0 left, 1 right, 2 middle, 3 back, 4 forward.
    Button(u8, bool),
    /// Vertical positive away from the user, horizontal positive to the
    /// right; one notch = 120.
    Wheel(i32, i32),
}

/// Lights of a keyboard.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lights {
    pub num: bool,
    pub caps: bool,
    pub scroll: bool,
}

const NOTCH: i32 = 120;
const PAGE_DESKTOP: u16 = 0x01;
const PAGE_KEYS: u16 = 0x07;
const PAGE_LIGHTS: u16 = 0x08;
const PAGE_BUTTONS: u16 = 0x09;
const PAGE_CONSUMER: u16 = 0x0C;

/// Mute, louder and quieter of the consumer page as keys of the keyboard page,
/// which is where the system knows them.
fn media_key(usage: u16) -> Option<u16> {
    match usage {
        0xE2 => Some(0x7F),
        0xE9 => Some(0x80),
        0xEA => Some(0x81),
        _ => None,
    }
}

/// Limits for descriptors: real ones stay far below.
const MAX_CONTROLS: usize = 512;
const MAX_USAGES: usize = 1024;
const MAX_STACK: usize = 16;
/// Largest report in bits.
const MAX_REPORT: u32 = 64 * 1024 * 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    X,
    Y,
    Wheel,
    Pan,
}

/// A value in a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Value {
    /// Bits from the start of the report, without its number.
    offset: u32,
    size: u32,
    min: i32,
    max: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    /// One bit for each of `count` keys.
    KeyBits {
        offset: u32,
        first: u16,
        count: u16,
    },
    /// `count` fields, each with the number of a pressed key.
    KeyList {
        value: Value,
        count: u16,
        first: u16,
    },
    /// Fields with numbers of pressed keys of the consumer page.
    ConsumerList {
        value: Value,
        count: u16,
        first: u16,
    },
    Button {
        offset: u32,
        number: u8,
    },
    Axis {
        axis: Axis,
        value: Value,
        relative: bool,
    },
}

/// Where a report carries what.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Layout {
    /// Reports begin with their number.
    numbered: bool,
    /// Number of the report and what is in it.
    controls: Vec<(u8, Control)>,
    /// Longest input report in bytes, with its number.
    pub input_size: usize,
    lights: Option<LightReport>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LightReport {
    id: u8,
    /// Bytes without the number.
    size: usize,
    num: Option<u32>,
    caps: Option<u32>,
    scroll: Option<u32>,
}

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u16,
    min: i32,
    max: i32,
    /// `max` as it was written, for devices that forget the sign.
    max_unsigned: u32,
    size: u32,
    count: u32,
    id: u8,
}

#[derive(Default)]
struct Locals {
    usages: Vec<(u16, u16)>,
    min: Option<(u16, u16)>,
    max: Option<(u16, u16)>,
}

impl Locals {
    /// Usage of the field with this index. The last one stands for all that
    /// follow.
    fn usage(&self, index: u32) -> Option<(u16, u16)> {
        if let Some(usage) = self.usages.get(index as usize) {
            return Some(*usage);
        }
        if let (Some(min), Some(max)) = (self.min, self.max) {
            let index = index - self.usages.len() as u32;
            let usage = u32::from(min.1) + index;
            return (usage <= u32::from(max.1)).then_some((min.0, usage as u16));
        }
        self.usages.last().copied()
    }
}

/// Report under construction: bits used so far.
#[derive(Default)]
struct Offsets(Vec<(u8, u32)>);

impl Offsets {
    /// Reserves `bits` and returns where they begin.
    fn take(&mut self, id: u8, bits: u32) -> Option<u32> {
        let at = match self.0.iter().position(|entry| entry.0 == id) {
            Some(at) => at,
            None => {
                self.0.push((id, 0));
                self.0.len() - 1
            }
        };
        let used = &mut self.0[at].1;
        let start = *used;
        *used = used.checked_add(bits).filter(|used| *used <= MAX_REPORT)?;
        Some(start)
    }

    /// Longest report in bytes.
    fn longest(&self) -> usize {
        let bits = self.0.iter().map(|entry| entry.1).max().unwrap_or(0);
        bits.div_ceil(8) as usize
    }
}

fn unsigned(data: &[u8]) -> u32 {
    data.iter()
        .rev()
        .fold(0, |value, byte| value << 8 | u32::from(*byte))
}

fn signed(data: &[u8]) -> i32 {
    match data {
        [] => 0,
        [a] => i32::from(*a as i8),
        [a, b] => i32::from(i16::from_le_bytes([*a, *b])),
        _ => unsigned(data) as i32,
    }
}

impl Layout {
    /// Reads a report descriptor. `None` if it is damaged; a device without
    /// anything of interest has no controls.
    pub fn parse(descriptor: &[u8]) -> Option<Layout> {
        let mut layout = Layout::default();
        let mut globals = Globals::default();
        let mut stack = Vec::new();
        let mut locals = Locals::default();
        let (mut inputs, mut outputs) = (Offsets::default(), Offsets::default());
        let mut depth = 0u32;
        // Inside of a mouse, a keyboard or its media keys. Other devices, such as gamepads, use
        // the same axes for something else.
        let mut wanted = false;
        let mut rest = descriptor;
        while let Some((&prefix, after)) = rest.split_first() {
            if prefix == 0xFE {
                // Long item: nothing is defined yet.
                let size = usize::from(*after.first()?);
                rest = after.get(2 + size..)?;
                continue;
            }
            let size = [0, 1, 2, 4][usize::from(prefix & 3)];
            let (data, after) = after.split_at_checked(size)?;
            rest = after;
            let value = unsigned(data);
            // Usages can bring their page with them.
            let usage = |page: u16| match size {
                4 => ((value >> 16) as u16, value as u16),
                _ => (page, value as u16),
            };
            match prefix & 0xFC {
                // Main
                0x80 | 0x90 => {
                    let is_input = prefix & 0xFC == 0x80;
                    let bits = globals.size.checked_mul(globals.count)?;
                    let offsets = if is_input { &mut inputs } else { &mut outputs };
                    let start = offsets.take(globals.id, bits)?;
                    if wanted && value & 1 == 0 && globals.size > 0 && globals.size <= 32 {
                        if is_input {
                            layout.add_input(&globals, &locals, start, value)?;
                        } else {
                            layout.add_output(&globals, &locals, start);
                        }
                    }
                    locals = Locals::default();
                }
                0xA0 => {
                    if depth == 0 {
                        let (page, usage) = locals.usage(0).unwrap_or((0, 0));
                        // Pointer, mouse, keyboard, number pad
                        wanted = page == PAGE_DESKTOP && matches!(usage, 1 | 2 | 6 | 7)
                            || page == PAGE_CONSUMER && usage == 1;
                    }
                    depth += 1;
                    locals = Locals::default();
                }
                0xC0 => {
                    depth = depth.checked_sub(1)?;
                    locals = Locals::default();
                }
                0xB0 => locals = Locals::default(),
                // Global
                0x04 => globals.page = value as u16,
                0x14 => globals.min = signed(data),
                0x24 => (globals.max, globals.max_unsigned) = (signed(data), value),
                0x74 => globals.size = value,
                0x84 => {
                    // 0 is reserved, more than a byte does not fit.
                    globals.id = u8::try_from(value).ok().filter(|id| *id != 0)?;
                    layout.numbered = true;
                }
                0x94 => globals.count = value,
                0xA4 => {
                    if stack.len() >= MAX_STACK {
                        return None;
                    }
                    stack.push(globals);
                }
                0xB4 => globals = stack.pop()?,
                // Local
                0x08 if locals.usages.len() < MAX_USAGES => {
                    locals.usages.push(usage(globals.page));
                }
                0x18 => locals.min = Some(usage(globals.page)),
                0x28 => locals.max = Some(usage(globals.page)),
                _ => {}
            }
        }
        layout.input_size = inputs.longest() + usize::from(layout.numbered);
        if let Some(lights) = &mut layout.lights {
            let size = outputs.0.iter().find(|entry| entry.0 == lights.id);
            lights.size = size.map_or(0, |entry| entry.1).div_ceil(8) as usize;
        }
        Some(layout)
    }

    fn add(&mut self, id: u8, control: Control) -> Option<()> {
        (self.controls.len() < MAX_CONTROLS).then(|| self.controls.push((id, control)))
    }

    fn add_input(
        &mut self,
        globals: &Globals,
        locals: &Locals,
        start: u32,
        flags: u32,
    ) -> Option<()> {
        const VARIABLE: u32 = 1 << 1;
        const RELATIVE: u32 = 1 << 2;
        let max = if globals.max < globals.min {
            // Written without room for the sign, for example 255 in one byte.
            i32::try_from(globals.max_unsigned).unwrap_or(i32::MAX)
        } else {
            globals.max
        };
        let value = |offset| Value {
            offset,
            size: globals.size,
            min: globals.min,
            max,
        };
        if flags & VARIABLE == 0 {
            // A list of what is pressed.
            let first = locals.usage(0)?;
            let (value, count) = (value(start), globals.count.min(256) as u16);
            let first_key = first.1;
            let control = match first.0 {
                PAGE_KEYS => Control::KeyList {
                    value,
                    count,
                    first: first_key,
                },
                PAGE_CONSUMER => Control::ConsumerList {
                    value,
                    count,
                    first: first_key,
                },
                _ => return Some(()),
            };
            self.add(globals.id, control)?;
            return Some(());
        }
        let relative = flags & RELATIVE != 0;
        // More fields than usages exist mean nothing further.
        for index in 0..globals.count.min(MAX_USAGES as u32) {
            let offset = start + index * globals.size;
            let Some((page, usage)) = locals.usage(index) else {
                break;
            };
            let axis = match (page, usage) {
                (PAGE_KEYS, 0..=255) if globals.size == 1 => {
                    let last = self.controls.last_mut();
                    // Neighbours in the report and in the page are one run.
                    if let Some((
                        id,
                        Control::KeyBits {
                            offset: at,
                            first,
                            count,
                        },
                    )) = last
                        && *id == globals.id
                        && *at + u32::from(*count) == offset
                        && *first + *count == usage
                    {
                        *count += 1;
                    } else {
                        let keys = Control::KeyBits {
                            offset,
                            first: usage,
                            count: 1,
                        };
                        self.add(globals.id, keys)?;
                    }
                    continue;
                }
                (PAGE_BUTTONS, 1..=5) if globals.size == 1 => {
                    let number = usage as u8 - 1;
                    self.add(globals.id, Control::Button { offset, number })?;
                    continue;
                }
                (PAGE_DESKTOP, 0x30) => Axis::X,
                (PAGE_DESKTOP, 0x31) => Axis::Y,
                (PAGE_DESKTOP, 0x38) => Axis::Wheel,
                // AC Pan
                (PAGE_CONSUMER, 0x238) => Axis::Pan,
                (PAGE_CONSUMER, usage) if globals.size == 1 => {
                    if let Some(first) = media_key(usage) {
                        let key = Control::KeyBits {
                            offset,
                            first,
                            count: 1,
                        };
                        self.add(globals.id, key)?;
                    }
                    continue;
                }
                _ => continue,
            };
            let axis = Control::Axis {
                axis,
                value: value(offset),
                relative,
            };
            self.add(globals.id, axis)?;
        }
        Some(())
    }

    fn add_output(&mut self, globals: &Globals, locals: &Locals, start: u32) {
        if globals.size != 1 {
            return;
        }
        for index in 0..globals.count.min(64) {
            let Some((PAGE_LIGHTS, usage)) = locals.usage(index) else {
                continue;
            };
            let lights = self.lights.get_or_insert(LightReport {
                id: globals.id,
                ..LightReport::default()
            });
            if lights.id != globals.id {
                continue;
            }
            let bit = Some(start + index);
            match usage {
                1 => lights.num = bit,
                2 => lights.caps = bit,
                3 => lights.scroll = bit,
                _ => {}
            }
        }
    }

    pub fn has_keys(&self) -> bool {
        let is_key = |control: &Control| {
            matches!(
                control,
                Control::KeyBits { .. } | Control::KeyList { .. } | Control::ConsumerList { .. }
            )
        };
        self.controls.iter().any(|(_, control)| is_key(control))
    }

    /// Whether reports begin with their number.
    pub fn is_numbered(&self) -> bool {
        self.numbered
    }

    pub fn has_pointer(&self) -> bool {
        let is_axis = |control: &Control| matches!(control, Control::Axis { .. });
        self.controls.iter().any(|(_, control)| is_axis(control))
    }

    /// Output report that sets the lights: its number and content.
    pub fn light_report(&self, lights: Lights) -> Option<(u8, Vec<u8>)> {
        let report = self.lights.as_ref()?;
        let mut data = alloc::vec![0; report.size];
        for (bit, on) in [
            (report.num, lights.num),
            (report.caps, lights.caps),
            (report.scroll, lights.scroll),
        ] {
            if let (Some(bit), true) = (bit, on)
                && let Some(byte) = data.get_mut(bit as usize / 8)
            {
                *byte |= 1 << (bit % 8);
            }
        }
        if self.numbered {
            data.insert(0, report.id);
        }
        Some((report.id, data))
    }
}

/// Bits of a report as a number.
fn bits(report: &[u8], offset: u32, size: u32) -> Option<u32> {
    let end = offset.checked_add(size)?;
    if size == 0 || size > 32 || end as usize > report.len() * 8 {
        return None;
    }
    let mut value = 0u64;
    for (index, byte) in report[offset as usize / 8..end.div_ceil(8) as usize]
        .iter()
        .enumerate()
    {
        value |= u64::from(*byte) << (8 * index);
    }
    Some((value >> (offset % 8)) as u32 & (u32::MAX >> (32 - size)))
}

impl Value {
    fn read(&self, report: &[u8]) -> Option<i32> {
        let value = bits(report, self.offset, self.size)?;
        if self.min < 0 {
            let shift = 32 - self.size;
            Some((value << shift) as i32 >> shift)
        } else {
            Some(i32::try_from(value).unwrap_or(i32::MAX))
        }
    }

    /// Position in 0..=65535 of the logical range.
    fn position(&self, report: &[u8]) -> Option<u32> {
        let value = i64::from(self.read(report)?);
        let (min, max) = (i64::from(self.min), i64::from(self.max));
        // A value outside of the range means "nothing there".
        if min >= max || value < min || value > max {
            return None;
        }
        Some(((value - min) * 0xffff / (max - min)) as u32)
    }
}

type KeySet = [u64; 4];

/// Pressed things of one numbered report. Keyboards that report all keys at
/// once often have a second report for the first six.
#[derive(Clone, Copy, Default)]
struct Pressed {
    id: u8,
    keys: KeySet,
    buttons: u8,
}

/// A device in use: turns its reports into events.
pub struct Decoder {
    layout: Layout,
    pressed: Vec<Pressed>,
    position: Option<(u32, u32)>,
}

const MODIFIERS: core::ops::RangeInclusive<u16> = 0xE0..=0xE7;

fn contains(keys: &KeySet, key: u16) -> bool {
    keys[usize::from(key) / 64] >> (key % 64) & 1 == 1
}

impl Decoder {
    pub fn new(layout: Layout) -> Decoder {
        Decoder {
            layout,
            pressed: Vec::new(),
            position: None,
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    fn union(&self) -> Pressed {
        let mut all = Pressed::default();
        for one in &self.pressed {
            for (all, one) in all.keys.iter_mut().zip(one.keys) {
                *all |= one;
            }
            all.buttons |= one.buttons;
        }
        all
    }

    /// Whether a key is down that the system would repeat.
    pub fn holds_key(&self) -> bool {
        let keys = self.union().keys;
        (0..256u16).any(|key| contains(&keys, key) && !MODIFIERS.contains(&key))
    }

    /// Reads one report.
    pub fn report(&mut self, report: &[u8], events: &mut Vec<Event>) {
        let (id, report) = match report.split_first() {
            Some((id, rest)) if self.layout.numbered => (*id, rest),
            _ => (0, report),
        };
        let before = self.union();
        let mut next = Pressed {
            id,
            ..Pressed::default()
        };
        let mut known = false;
        // Too many keys at once: the list says nothing.
        let mut overflow = false;
        let (mut dx, mut dy, mut wheel, mut pan) = (0i32, 0i32, 0i32, 0i32);
        let (mut x, mut y) = (None, None);
        for (_, control) in self.layout.controls.iter().filter(|(own, _)| *own == id) {
            known = true;
            match control {
                Control::KeyBits {
                    offset,
                    first,
                    count,
                } => {
                    for index in 0..*count {
                        if bits(report, offset + u32::from(index), 1) == Some(1) {
                            let key = first + index;
                            next.keys[usize::from(key) / 64] |= 1 << (key % 64);
                        }
                    }
                }
                Control::KeyList {
                    value,
                    count,
                    first,
                } => {
                    for index in 0..u32::from(*count) {
                        let field = Value {
                            offset: value.offset + index * value.size,
                            ..*value
                        };
                        let Some(number) = field.read(report) else {
                            break;
                        };
                        if number < value.min || number > value.max {
                            continue;
                        }
                        let key = i64::from(*first) + i64::from(number) - i64::from(value.min);
                        match key {
                            1..=3 => overflow = true,
                            4..=255 => next.keys[key as usize / 64] |= 1 << (key % 64),
                            _ => {}
                        }
                    }
                }
                Control::ConsumerList {
                    value,
                    count,
                    first,
                } => {
                    for index in 0..u32::from(*count) {
                        let field = Value {
                            offset: value.offset + index * value.size,
                            ..*value
                        };
                        let Some(number) = field.read(report) else {
                            break;
                        };
                        if number < value.min || number > value.max {
                            continue;
                        }
                        let usage = i64::from(*first) + i64::from(number) - i64::from(value.min);
                        if let Some(key) = u16::try_from(usage).ok().and_then(media_key) {
                            next.keys[usize::from(key) / 64] |= 1 << (key % 64);
                        }
                    }
                }
                Control::Button { offset, number } => {
                    if bits(report, *offset, 1) == Some(1) {
                        next.buttons |= 1 << number;
                    }
                }
                Control::Axis {
                    axis,
                    value,
                    relative: true,
                } => {
                    let sum = match axis {
                        Axis::X => &mut dx,
                        Axis::Y => &mut dy,
                        Axis::Wheel => &mut wheel,
                        Axis::Pan => &mut pan,
                    };
                    *sum = sum.saturating_add(value.read(report).unwrap_or(0));
                }
                Control::Axis { axis, value, .. } => match axis {
                    Axis::X => x = value.position(report),
                    Axis::Y => y = value.position(report),
                    // An absolute wheel does not exist.
                    Axis::Wheel | Axis::Pan => {}
                },
            }
        }
        if !known {
            return;
        }
        match self.pressed.iter_mut().find(|pressed| pressed.id == id) {
            Some(pressed) => {
                if overflow {
                    next.keys = pressed.keys;
                }
                *pressed = next;
            }
            // At most as many as there are numbers.
            None => self.pressed.push(next),
        }

        if (dx, dy) != (0, 0) {
            events.push(Event::Move(dx, dy));
        }
        if let (Some(x), Some(y)) = (x, y)
            && self.position != Some((x, y))
        {
            self.position = Some((x, y));
            events.push(Event::Position(x, y));
        }
        self.changes(&before, events);
        if (wheel, pan) != (0, 0) {
            let notches = |count: i32| count.saturating_mul(NOTCH);
            events.push(Event::Wheel(notches(wheel), notches(pan)));
        }
    }

    /// Everything that was pressed or released since `before`. Modifiers come
    /// before the keys they belong to.
    fn changes(&self, before: &Pressed, events: &mut Vec<Event>) {
        let after = self.union();
        let changed = |key: &u16| contains(&before.keys, *key) != contains(&after.keys, *key);
        let is_modifier = |key: &u16| MODIFIERS.contains(key);
        let (keys, down) = (0..256u16, |key: &u16| contains(&after.keys, *key));
        if before.keys != after.keys {
            let changed = keys.filter(changed);
            events.extend(
                changed
                    .clone()
                    .filter(|key| !is_modifier(key) && !down(key))
                    .chain(changed.clone().filter(is_modifier))
                    .chain(changed.filter(|key| !is_modifier(key) && down(key)))
                    .map(|key| Event::Key(key, down(&key))),
            );
        }
        for number in 0..5 {
            let is = |pressed: &Pressed| pressed.buttons >> number & 1 == 1;
            if is(before) != is(&after) {
                events.push(Event::Button(number, is(&after)));
            }
        }
    }

    /// The device is gone: releases everything it held.
    pub fn release(&mut self, events: &mut Vec<Event>) {
        let before = self.union();
        self.pressed.clear();
        self.changes(&before, events);
    }
}

/// Report descriptors of the boot protocol (HID 1.11, appendix B), for
/// devices whose own one makes no sense.
pub const BOOT_KEYBOARD: &[u8] = &[
    0x05, 0x01, 0x09, 0x06, 0xA1, 0x01, 0x05, 0x07, 0x19, 0xE0, 0x29, 0xE7, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02, 0x95, 0x01, 0x75, 0x08, 0x81, 0x01, 0x95, 0x05, 0x75, 0x01,
    0x05, 0x08, 0x19, 0x01, 0x29, 0x05, 0x91, 0x02, 0x95, 0x01, 0x75, 0x03, 0x91, 0x01, 0x95, 0x06,
    0x75, 0x08, 0x15, 0x00, 0x26, 0xFF, 0x00, 0x05, 0x07, 0x19, 0x00, 0x29, 0xFF, 0x81, 0x00, 0xC0,
];
pub const BOOT_MOUSE: &[u8] = &[
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01, 0x09, 0x01, 0xA1, 0x00, 0x05, 0x09, 0x19, 0x01, 0x29, 0x03,
    0x15, 0x00, 0x25, 0x01, 0x95, 0x03, 0x75, 0x01, 0x81, 0x02, 0x95, 0x01, 0x75, 0x05, 0x81, 0x01,
    0x05, 0x01, 0x09, 0x30, 0x09, 0x31, 0x15, 0x81, 0x25, 0x7F, 0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
    0xC0, 0xC0,
];
