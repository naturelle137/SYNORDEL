//! Running an application on the host without any system: for its tests and
//! for pictures of it. Needs the feature `std`.
//!
//! ```ignore
//! let mut stage = Stage::new(Notes::default(), Setup::default());
//! stage.click("Neue Notiz");
//! stage.type_text("Hallo");
//! assert!(stage.find("Hallo").is_some());
//! ```

use crate::app::App;
use crate::context::Request;
use crate::input::{
    Button, Cursor, Input, Key, KeyEvent, Modifiers, PointerEvent, PointerKind, Surface,
};
use crate::theme::Fonts;
use crate::ui::{Described, Time, Ui};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::task::{Context, Waker};
use core::time::Duration;
use std::sync::OnceLock;
use synordel_gfx::{Image, Rect, Region};
use synordel_i18n::{Language, Locale, Zone};

/// Interface fonts from the repository.
pub fn fonts() -> Fonts {
    static DATA: OnceLock<std::sync::Mutex<std::collections::BTreeMap<String, &'static [u8]>>> =
        OnceLock::new();
    let load = |name: &str| {
        let mut data = DATA.get_or_init(Default::default).lock().ok()?;
        if let Some(font) = data.get(name) {
            return Some(*font);
        }
        let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/../../brand/generated/fonts");
        let font: &'static [u8] = std::fs::read(format!("{folder}/{name}.ttf")).ok()?.leak();
        data.insert(name.into(), font);
        Some(font)
    };
    Fonts::load(load).expect("brand/generated/fonts is complete")
}

/// Surroundings of the application under test. The size is in logical pixels.
#[derive(Clone, Copy, Debug)]
pub struct Setup {
    pub width: i32,
    pub height: i32,
    pub scale: u32,
    pub dark: bool,
    pub language: Language,
    pub motion: bool,
    /// Nanoseconds since 1970 UTC at the start.
    pub wall: i64,
}

impl Default for Setup {
    fn default() -> Self {
        Self {
            width: 960,
            height: 640,
            scale: 100,
            dark: true,
            language: Language::German,
            motion: true,
            // 23 December 2026, 08:02 UTC
            wall: 1_798_012_920_000_000_000,
        }
    }
}

/// Buffers of the emulated compositor: the picture changes between them as on
/// a real display, so that every test also tests partial repainting.
const BUFFERS: usize = 2;

/// An application with an emulated surface.
pub struct Stage<A: App> {
    pub ui: Ui<A>,
    time: Time,
    scale: u32,
    buffers: [Image; BUFFERS],
    generation: u32,
    next: usize,
    /// What the compositor would show, put together from damage only.
    screen: Image,
    pub clipboard: String,
    pub title: String,
    pub cursor: Cursor,
    pub closed: bool,
    pointer: (i32, i32),
    modifiers: Modifiers,
}

impl<A: App> Stage<A> {
    pub fn new(app: A, setup: Setup) -> Self {
        let px = |v: i32| (v as i64 * setup.scale as i64 / 100) as i32;
        let surface = Surface {
            width: px(setup.width),
            height: px(setup.height),
            scale: setup.scale,
            dark: setup.dark,
            focused: true,
            maximized: false,
            locale: Locale::new(setup.language).zone(Zone::CentralEurope),
            motion: setup.motion,
        };
        let time = Time {
            monotonic: Duration::from_secs(1),
            wall: setup.wall,
        };
        let image = || Image::new(surface.width as u32, surface.height as u32);
        let mut stage = Self {
            ui: Ui::new(app, fonts(), surface, time),
            time,
            scale: setup.scale,
            buffers: core::array::from_fn(|_| image()),
            generation: 0,
            next: 0,
            screen: image(),
            clipboard: String::new(),
            title: String::new(),
            cursor: Cursor::Default,
            closed: false,
            pointer: (0, 0),
            modifiers: Modifiers::NONE,
        };
        stage.settle();
        stage
    }

    pub fn app(&self) -> &A {
        self.ui.app()
    }

    /// Runs tasks, answers requests and draws, until nothing happens at once.
    fn settle(&mut self) {
        for _ in 0..100 {
            if self.ui.poll(&mut Context::from_waker(Waker::noop())) {
                self.ui.settle_tasks(self.time);
                continue;
            }
            let requests = self.ui.take_requests();
            let idle = requests.is_empty();
            for request in requests {
                match request {
                    Request::Title(title) => self.title = title,
                    Request::Cursor(cursor) => self.cursor = cursor,
                    Request::Copy(text) => self.clipboard = text,
                    Request::Paste(node) => {
                        let text = self.clipboard.clone();
                        self.ui.pasted(node, &text, self.time);
                    }
                    Request::Close => self.closed = true,
                }
            }
            if self.ui.wants_frame(self.time) {
                self.draw();
            } else if idle {
                return;
            }
        }
        panic!("the application never comes to rest");
    }

    fn draw(&mut self) {
        self.ui.frame(self.time);
        let index = self.next;
        self.next = (index + 1) % BUFFERS;
        let id = self.generation * BUFFERS as u32 + index as u32;
        let damage: Region = self.ui.render(&mut self.buffers[index].canvas(), id);
        // The compositor copies nothing but the damage.
        let source = &self.buffers[index];
        let mut screen = self.screen.canvas();
        screen.for_damage(&damage, |canvas| canvas.copy_image(&source.as_ref(), 0, 0));
    }

    /// Lets time pass, with a frame every 16 ms while something moves.
    pub fn advance(&mut self, milliseconds: u64) {
        let end = self.time.monotonic + Duration::from_millis(milliseconds);
        self.settle();
        while let Some(at) = self.ui.deadline(true).filter(|at| *at < end) {
            let frame = Duration::from_millis(16);
            self.pass(at.max(self.time.monotonic + frame).min(end) - self.time.monotonic);
            self.ui.input(Input::Wake, self.time);
            self.settle();
            if self.time.monotonic >= end {
                return;
            }
        }
        self.pass(end - self.time.monotonic);
        self.ui.input(Input::Wake, self.time);
        self.settle();
    }

    fn pass(&mut self, time: Duration) {
        self.time.monotonic += time;
        self.time.wall += time.as_nanos() as i64;
    }

    /// Lets every transition end.
    pub fn rest(&mut self) {
        self.advance(400);
    }

    /// The surface as the user sees it.
    pub fn image(&self) -> &Image {
        &self.screen
    }

    /// Compares the picture put together from partial repaints with one drawn
    /// from nothing: largest difference of a colour channel and where it is.
    pub fn repaint_error(&mut self) -> (u8, (u32, u32)) {
        let (width, height) = (self.screen.width(), self.screen.height());
        let mut whole = Image::new(width, height);
        self.ui.render_all(&mut whole.canvas());
        let mut worst = (0, (0, 0));
        for (i, (a, b)) in self.screen.pixels().iter().zip(whole.pixels()).enumerate() {
            for (a, b) in a.to_le_bytes().into_iter().zip(b.to_le_bytes()) {
                if a.abs_diff(b) > worst.0 {
                    worst = (a.abs_diff(b), (i as u32 % width, i as u32 / width));
                }
            }
        }
        worst
    }

    /// Compares the positions of all widgets with those of a complete new
    /// layout: the first one that differs.
    pub fn layout_error(&mut self) -> Option<String> {
        // Things on their way are where the last frame put them.
        self.draw();
        let before = self.ui.describe();
        self.ui.forget_layout();
        let after = self.ui.describe();
        let differs = before.iter().zip(&after).find(|(a, b)| a != b);
        match differs {
            Some((a, b)) => Some(format!("{a:?} should be {b:?}")),
            None if before.len() != after.len() => Some("other widgets".into()),
            None => None,
        }
    }

    // Input ----------------------------------------------------------------

    pub fn input(&mut self, input: Input) {
        self.pass(Duration::from_millis(1));
        self.ui.input(input, self.time);
        self.settle();
    }

    /// Changes the surface, for example its size or theme.
    pub fn configure(&mut self, change: impl FnOnce(&mut Surface)) {
        let mut surface = self.ui.surface();
        change(&mut surface);
        self.scale = surface.scale;
        let (w, h) = (surface.width as u32, surface.height as u32);
        if (w, h) != (self.screen.width(), self.screen.height()) {
            self.buffers = core::array::from_fn(|_| Image::new(w, h));
            self.screen = Image::new(w, h);
            self.generation += 1;
        }
        self.input(Input::Configure(surface));
    }

    fn pointer(&mut self, kind: PointerKind, button: Button, clicks: u32, wheel: (i32, i32)) {
        let (x, y) = self.pointer;
        self.input(Input::Pointer(PointerEvent {
            kind,
            x,
            y,
            button,
            clicks,
            wheel_x: wheel.0,
            wheel_y: wheel.1,
        }));
    }

    /// Moves the pointer to a logical position.
    pub fn move_to(&mut self, x: i32, y: i32) {
        let px = |v: i32| (v as i64 * self.scale as i64 / 100) as i32;
        self.pointer = (px(x), px(y));
        self.pointer(PointerKind::Move, Button::Left, 0, (0, 0));
    }

    /// Clicks once on a pixel of the picture, which logical positions cannot
    /// all name above 100 %.
    pub fn click_pixel(&mut self, x: i32, y: i32) {
        self.pointer = (x, y);
        self.pointer(PointerKind::Move, Button::Left, 0, (0, 0));
        self.click_here(Button::Left, 1);
    }

    /// Moves the pointer to the middle of a widget.
    pub fn hover(&mut self, label: &str) {
        let rect = self.rect(label);
        self.pointer = (rect.x + rect.w / 2, rect.y + rect.h / 2);
        self.pointer(PointerKind::Move, Button::Left, 0, (0, 0));
    }

    pub fn press(&mut self, button: Button, clicks: u32) {
        self.pointer(PointerKind::Down, button, clicks, (0, 0));
    }

    pub fn release(&mut self, button: Button) {
        self.pointer(PointerKind::Up, button, 1, (0, 0));
    }

    /// Clicks once, or several times in a row, where the pointer is.
    pub fn click_here(&mut self, button: Button, clicks: u32) {
        for n in 1..=clicks {
            self.press(button, n);
            self.release(button);
        }
    }

    pub fn click_at(&mut self, x: i32, y: i32) {
        self.move_to(x, y);
        self.click_here(Button::Left, 1);
    }

    /// Clicks the widget with this label.
    pub fn click(&mut self, label: &str) {
        self.hover(label);
        self.click_here(Button::Left, 1);
    }

    /// Drags with the left button between two logical positions.
    pub fn drag(&mut self, from: (i32, i32), to: (i32, i32)) {
        self.move_to(from.0, from.1);
        self.press(Button::Left, 1);
        for step in 1..=4 {
            let part = |a: i32, b: i32| a + (b - a) * step / 4;
            self.move_to(part(from.0, to.0), part(from.1, to.1));
        }
        self.release(Button::Left);
    }

    /// Turns the wheel; positive = away from the user.
    pub fn wheel(&mut self, notches: i32) {
        self.pointer(PointerKind::Wheel, Button::Left, 0, (0, notches * 120));
    }

    /// Holds modifier keys for the following input.
    pub fn hold(&mut self, modifiers: Modifiers) {
        let keys = [
            (0xE1, self.modifiers.shift, modifiers.shift),
            (0xE0, self.modifiers.control, modifiers.control),
            (0xE2, self.modifiers.alt, modifiers.alt),
        ];
        for (usage, before, after) in keys {
            if before != after {
                self.input(Input::Key(KeyEvent {
                    usage,
                    down: after,
                    repeat: false,
                    text: String::new(),
                    modifiers,
                }));
            }
        }
        self.modifiers = modifiers;
    }

    fn key_event(&mut self, usage: u16, text: &str, modifiers: Modifiers) {
        for down in [true, false] {
            self.input(Input::Key(KeyEvent {
                usage,
                down,
                repeat: false,
                text: if down { text.into() } else { String::new() },
                modifiers,
            }));
        }
    }

    /// Holds a key so long that it repeats this often.
    pub fn hold_key(&mut self, key: Key, repeats: usize) {
        let modifiers = self.modifiers;
        for (down, repeat) in core::iter::once((true, false))
            .chain(core::iter::repeat_n((true, true), repeats))
            .chain([(false, false)])
        {
            self.input(Input::Key(KeyEvent {
                usage: usage(key),
                down,
                repeat,
                text: String::new(),
                modifiers,
            }));
        }
    }

    /// Presses a key together with the ones held.
    pub fn key(&mut self, key: Key) {
        let usage = usage(key);
        let text = match key {
            Key::Space => " ",
            Key::Enter => "\n",
            Key::Tab => "\t",
            _ => "",
        };
        self.key_event(usage, text, self.modifiers);
    }

    /// Presses a combination such as `Ctrl+Shift+Z`, `Alt+F4` or `Tab`.
    pub fn keys(&mut self, combination: &str) {
        let before = self.modifiers;
        let mut modifiers = before;
        for part in combination.split('+') {
            match part {
                "Ctrl" => modifiers.control = true,
                "Shift" => modifiers.shift = true,
                "Alt" => modifiers.alt = true,
                _ => {
                    self.hold(modifiers);
                    let mut chars = part.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) => {
                            let c = c.to_ascii_lowercase();
                            let usage = letter_usage(c);
                            self.key_event(usage, c.encode_utf8(&mut [0; 4]), modifiers);
                        }
                        _ => {
                            let key = named(part).unwrap_or_else(|| panic!("unknown key {part:?}"));
                            self.key(key);
                        }
                    }
                }
            }
        }
        self.hold(before);
    }

    /// Types text; line breaks press Enter.
    pub fn type_text(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\n' => self.key(Key::Enter),
                '\t' => self.key(Key::Tab),
                c => self.key_event(letter_usage(c), c.encode_utf8(&mut [0; 4]), Modifiers::NONE),
            }
        }
    }

    // Looking --------------------------------------------------------------

    /// First widget whose label is or contains `label`, exact ones first.
    pub fn find(&self, label: &str) -> Option<Described> {
        let list = self.ui.describe();
        let visible = |d: &&Described| !d.rect.is_empty();
        let exact = list
            .iter()
            .filter(visible)
            .find(|d| d.semantics.label == label);
        let part = || {
            let mut visible = list.iter().filter(visible);
            visible.find(|d| d.semantics.label.contains(label))
        };
        exact.or_else(part).cloned()
    }

    fn rect(&self, label: &str) -> Rect {
        match self.find(label) {
            Some(found) => found.rect,
            None => panic!(
                "nothing is labelled {label:?}; there is\n{}",
                self.outline()
            ),
        }
    }

    /// Everything that describes itself, one per line, for comparing.
    pub fn outline(&self) -> String {
        let mut text = String::new();
        for d in self.ui.describe() {
            let s = &d.semantics;
            text += &format!("{:?} {:?}", s.role, s.label);
            if !s.value.is_empty() {
                text += &format!(" = {}", s.value);
            }
            if !s.enabled {
                text += " (disabled)";
            }
            if d.focused {
                text += " *";
            }
            text.push('\n');
        }
        text
    }

    // Scripts --------------------------------------------------------------

    /// Replays a script, one command per line; `#` starts a comment:
    ///
    /// ```text
    /// click Speichern        | double Notiz | context Notiz | hover Notiz
    /// at 40 200              | press | release | drag 10 10 200 80 | wheel -3
    /// key Ctrl+Shift+Z       | type Hallo Welt
    /// wait 200               | shot name
    /// ```
    ///
    /// `shot` hands the picture to `save`.
    pub fn play(&mut self, script: &str, mut save: impl FnMut(&str, &Image)) -> Result<(), String> {
        for (number, line) in script.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
            let rest = rest.trim();
            let fail = |what: &str| Err(format!("line {}: {what}: {line}", number + 1));
            let numbers: Vec<i32> = rest
                .split_whitespace()
                .filter_map(|n| n.parse().ok())
                .collect();
            let named = matches!(command, "click" | "double" | "context" | "hover");
            if named && self.find(rest).is_none() {
                return fail("nothing has this label");
            }
            match (command, numbers.as_slice()) {
                ("click", _) => self.click(rest),
                ("double", _) => {
                    self.hover(rest);
                    self.click_here(Button::Left, 2);
                }
                ("context", _) => {
                    self.hover(rest);
                    self.click_here(Button::Right, 1);
                }
                ("hover", _) => self.hover(rest),
                ("at", [x, y]) => self.move_to(*x, *y),
                ("press", _) => self.press(Button::Left, 1),
                ("release", _) => self.release(Button::Left),
                ("drag", [a, b, c, d]) => self.drag((*a, *b), (*c, *d)),
                ("wheel", [notches]) => self.wheel(*notches),
                ("key", _) => self.keys(rest),
                ("type", _) => self.type_text(rest),
                ("wait", [ms]) => self.advance(*ms as u64),
                ("shot", _) => save(rest, self.image()),
                _ => return fail("not a command"),
            }
        }
        Ok(())
    }
}

/// Fingerprint of a picture for golden tests.
pub fn fingerprint(image: &Image) -> String {
    let mut hash = crate::hash::Hash64::new();
    hash.pair(image.width() as i32, image.height() as i32);
    for pixel in image.pixels() {
        hash.word(*pixel as u64);
    }
    format!("{:016x}", hash.finish())
}

fn letter_usage(c: char) -> u16 {
    match c.to_ascii_lowercase() {
        c @ 'a'..='z' => 4 + (c as u16 - 'a' as u16),
        c @ '1'..='9' => 0x1E + (c as u16 - '1' as u16),
        '0' => 0x27,
        ' ' => 0x2C,
        // Some key without a meaning of its own.
        _ => 0x64,
    }
}

fn usage(key: Key) -> u16 {
    (0x28..=0xE7)
        .find(|usage| Key::from_usage(*usage) == key)
        .unwrap_or(0x64)
}

fn named(name: &str) -> Option<Key> {
    let keys = [
        Key::Enter,
        Key::Escape,
        Key::Backspace,
        Key::Tab,
        Key::Space,
        Key::Insert,
        Key::Delete,
        Key::Home,
        Key::End,
        Key::PageUp,
        Key::PageDown,
        Key::Left,
        Key::Right,
        Key::Up,
        Key::Down,
        Key::Menu,
    ];
    let function = name.strip_prefix('F').and_then(|n| n.parse().ok());
    keys.into_iter()
        .find(|key| format!("{key:?}") == name)
        .or(function.map(Key::F))
}
