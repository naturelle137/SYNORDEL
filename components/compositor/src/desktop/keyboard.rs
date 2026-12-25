//! Keys: who gets them, repetition, shortcuts of the desktop, placing windows
//! with the keyboard.

use alloc::vec::Vec;

use synordel_contracts::compositor::shell_control::Layer;
use synordel_contracts::compositor::surface::KeyEvent;
use synordel_gfx::Rect;
use synordel_keymap::{Keyboard, LAYOUTS, Locks, Modifiers, Stroke, usage};
use synordel_rt::time::Duration;

use super::snap::{Direction, Placement};
use super::surface::{Closing, Edges, Id};
use super::{Desktop, Effect};

const REPEAT_DELAY: Duration = Duration::from_millis(400);
/// 30 per second.
const REPEAT_PERIOD: Duration = Duration::from_nanos(1_000_000_000 / 30);
/// Ctrl+Tab held longer than this opens the overview.
const OVERVIEW_DELAY: Duration = Duration::from_millis(350);
/// Typing goes on while the shell opens the overlay for a shortcut. These
/// keys belong to the overlay, so they wait for it, but not longer than this:
/// normally some milliseconds, on a very busy computer more than a second.
const OVERLAY_LIMIT: Duration = Duration::from_secs(3);
const WAITING_KEYS: usize = 64;
/// Whoever has typed text within this time goes on typing.
const TYPING: Duration = Duration::from_secs(1);
const F10: u16 = 0x43;
/// Volume keys of the page "Keyboard/Keypad"; the input driver translates
/// those of the consumer page to these.
const MUTE: u16 = 0x7f;
const VOLUME_UP: u16 = 0x80;
const VOLUME_DOWN: u16 = 0x81;
const MENU: u16 = 0x65;
/// Steps of placing with the arrow keys, logical pixels; with Ctrl one pixel.
const PLACE_STEP: i32 = 16;

struct Repeat {
    usage: u16,
    next: Duration,
}

/// Going through the windows with Ctrl+Tab.
struct Cycle {
    /// Order at the beginning.
    order: Vec<Id>,
    /// Windows to choose from, the topmost first.
    choices: Vec<Id>,
    index: usize,
    since: Duration,
    announced: bool,
}

/// Alt+F7 and Alt+F8.
struct Placing {
    window: Id,
    size: bool,
    before: (Rect, Placement),
}

pub(super) struct Keys {
    pub keyboard: Keyboard,
    /// Pressed keys a surface knows of: usage, usage in its events, surface.
    delivered: Vec<(u16, u16, Id)>,
    repeat: Option<Repeat>,
    pub repeat_delay: Duration,
    pub repeat_period: Duration,
    /// See `Desktop::set_key_repeat_floor`.
    pub repeat_floor: Duration,
    /// Super was pressed and nothing else since.
    super_alone: bool,
    cycle: Option<Cycle>,
    waiting: Option<(Duration, Vec<(u16, bool)>)>,
    placing: Option<Placing>,
    /// Who got the last key and when, if that was one of a text.
    typing: Option<(Id, Duration)>,
}

impl Keys {
    pub fn new() -> Keys {
        Keys {
            keyboard: Keyboard::new(&LAYOUTS[0]),
            delivered: Vec::new(),
            repeat: None,
            repeat_delay: REPEAT_DELAY,
            repeat_period: REPEAT_PERIOD,
            repeat_floor: Duration::ZERO,
            super_alone: false,
            cycle: None,
            waiting: None,
            placing: None,
            typing: None,
        }
    }
}

impl Desktop {
    pub fn locks(&self) -> Locks {
        self.keys.keyboard.locks()
    }

    /// A key of any keyboard goes down or up.
    pub fn key(&mut self, usage: u16, down: bool) {
        if let Some((_, waiting)) = &mut self.keys.waiting {
            waiting.push((usage, down));
            if waiting.len() >= WAITING_KEYS {
                self.keys_arrive();
            }
            return;
        }
        if self.keys.keyboard.is_held(usage) == down {
            return;
        }
        if down {
            self.key_down(usage);
        } else {
            self.key_up(usage);
        }
    }

    fn key_down(&mut self, usage: u16) {
        let stroke = self.keys.keyboard.press(usage);
        if usage::is_lock(usage) {
            self.effects.push_back(Effect::Lights(self.locks()));
        }
        let modifiers = self.keys.keyboard.modifiers();
        let is_super = matches!(usage, usage::LEFT_SUPER | usage::RIGHT_SUPER);
        self.keys.super_alone = is_super && !modifiers.control && !modifiers.alt;
        if self.keys.placing.is_some() {
            self.place_with(usage, modifiers);
            return;
        }
        // Wherever the keyboard is: the volume is the desktop's.
        if let Some(name) = volume_shortcut(usage) {
            self.keys.repeat = (usage != MUTE).then(|| Repeat {
                usage,
                next: self.now + self.keys.repeat_delay.max(self.keys.repeat_floor),
            });
            self.announce(name, false);
            return;
        }
        if self.shortcut(&stroke, modifiers) {
            self.keys.repeat = None;
            self.stop_typing();
            return;
        }
        if !usage::is_modifier(usage) && !usage::is_lock(usage) {
            self.keys.repeat = Some(Repeat {
                usage,
                next: self.now + self.keys.repeat_delay.max(self.keys.repeat_floor),
            });
        }
        self.deliver(usage, stroke, false);
    }

    fn deliver(&mut self, usage: u16, stroke: Stroke, repeat: bool) {
        let Some(id) = self.focus else { return };
        let modifiers = self.keys.keyboard.modifiers();
        let now = self.now;
        if let Some(chooser) = self
            .chooser_of(id)
            .filter(|chooser| self.is_shown(*chooser))
            && chooses(&stroke, modifiers)
        {
            if !repeat {
                self.keys.delivered.push((usage, stroke.usage, chooser));
            }
            self.keys.typing = None;
            return self.send_key(chooser, stroke, true, repeat);
        }
        if let Some(surface) = self.surfaces.get_mut(&id)
            && !usage::is_modifier(usage)
        {
            let gesture = &mut surface.gesture;
            gesture.any = Some(now);
            gesture.turned |= means_window(&stroke);
            if means_paste(&stroke, modifiers, gesture.turned) {
                gesture.paste = Some(now);
            }
            let goes_on = self.keys.typing.is_some_and(|(window, _)| window == id);
            self.keys.typing = is_typing(&stroke, modifiers, goes_on).then_some((id, now));
        }
        if !repeat {
            self.keys.delivered.push((usage, stroke.usage, id));
        }
        self.send_key(id, stroke, true, repeat);
    }

    fn send_key(&mut self, id: Id, stroke: Stroke, down: bool, repeat: bool) {
        let modifiers = self.keys.keyboard.modifiers();
        let event = KeyEvent {
            usage: stroke.usage,
            down,
            repeat,
            text: stroke.text,
            shift: modifiers.shift,
            control: modifiers.control,
            alt: modifiers.alt,
            super_key: modifiers.super_key,
        };
        self.effects.push_back(Effect::Key(id, event));
    }

    fn key_up(&mut self, usage: u16) {
        self.keys.keyboard.release(usage);
        if self
            .keys
            .repeat
            .as_ref()
            .is_some_and(|repeat| repeat.usage == usage)
        {
            self.keys.repeat = None;
        }
        let modifiers = self.keys.keyboard.modifiers();
        if !modifiers.control && self.keys.cycle.take().is_some_and(|cycle| cycle.announced) {
            self.announce("overview-end", false);
        }
        // Also after a shortcut: whoever knows the key as pressed learns it.
        while let Some(at) = self.keys.delivered.iter().position(|key| key.0 == usage) {
            let (_, usage, id) = self.keys.delivered.swap_remove(at);
            self.release_key(id, usage);
        }
        if core::mem::take(&mut self.keys.super_alone) {
            self.announce("overview", true);
        }
    }

    fn release_key(&mut self, id: Id, usage: u16) {
        let stroke = Stroke {
            usage,
            ..Stroke::default()
        };
        self.send_key(id, stroke, false, false);
    }

    // ---- focus ------------------------------------------------------------

    /// Somebody else gets the keyboard: what was begun does not go on there.
    pub(super) fn keys_stop(&mut self) {
        self.keys.repeat = None;
        self.keys.keyboard.cancel_accent();
    }

    /// `id` loses the keyboard: to it all keys are released.
    pub(super) fn keys_leave(&mut self, id: Id) {
        while let Some(at) = self.keys.delivered.iter().position(|key| key.2 == id) {
            let (_, usage, _) = self.keys.delivered.swap_remove(at);
            self.release_key(id, usage);
        }
    }

    /// `id` gets the keyboard and learns which modifiers are held, for a
    /// Ctrl+click for example.
    pub(super) fn keys_enter(&mut self, id: Id) {
        for usage in usage::LEFT_CONTROL..=usage::RIGHT_SUPER {
            if self.keys.keyboard.is_held(usage) {
                self.keys.delivered.push((usage, usage, id));
                let stroke = Stroke {
                    usage,
                    ..Stroke::default()
                };
                self.send_key(id, stroke, true, false);
            }
        }
    }

    pub(super) fn keys_forget(&mut self, id: Id) {
        self.keys.delivered.retain(|key| key.2 != id);
        if let Some(cycle) = &mut self.keys.cycle {
            cycle.order.retain(|other| *other != id);
            cycle.choices.retain(|other| *other != id);
            cycle.index = 0;
        }
        if self.keys.placing.as_ref().is_some_and(|p| p.window == id) {
            self.keys.placing = None;
        }
    }

    /// The user does something else, and may wait for a new window.
    pub(super) fn stop_typing(&mut self) {
        self.keys.typing = None;
    }

    /// The active window if the user is just typing in it, and `id` belongs to
    /// another component.
    pub(super) fn typing_beside(&self, id: Id) -> Option<Id> {
        let (window, time) = self.keys.typing?;
        let is_typing = self.focus == Some(window) && self.now.saturating_sub(time) <= TYPING;
        let owner = |id| self.surfaces.get(&id).map(|s| s.owner.connection);
        let active = self.active().filter(|active| *active == window);
        active.filter(|active| is_typing && owner(*active) != owner(id))
    }

    // ---- time -------------------------------------------------------------

    pub(super) fn keys_deadline(&self) -> Option<Duration> {
        let keys = &self.keys;
        let repeat = keys.repeat.as_ref().map(|repeat| repeat.next);
        let cycle = keys.cycle.as_ref().filter(|cycle| !cycle.announced);
        let overview = cycle.map(|cycle| cycle.since + OVERVIEW_DELAY);
        let waiting = keys.waiting.as_ref().map(|(limit, _)| *limit);
        [repeat, overview, waiting].into_iter().flatten().min()
    }

    pub(super) fn keys_tick(&mut self) {
        let now = self.now;
        if self.keys.waiting.as_ref().is_some_and(|w| w.0 <= now) {
            self.keys_arrive();
        }
        if let Some(cycle) = &mut self.keys.cycle
            && !cycle.announced
            && cycle.since + OVERVIEW_DELAY <= now
        {
            cycle.announced = true;
            self.announce("overview", true);
        }
        let period = self.keys.repeat_period;
        if let Some(repeat) = &mut self.keys.repeat
            && repeat.next <= now
        {
            // After a pause of this component keys do not pile up.
            repeat.next = (repeat.next + period).max(now);
            let usage = repeat.usage;
            if let Some(name) = volume_shortcut(usage) {
                self.announce(name, false);
            } else {
                let stroke = self.keys.keyboard.repeat(usage);
                self.deliver(usage, stroke, true);
            }
        }
    }

    /// Hands out the keys that have waited for an overlay.
    pub(super) fn keys_arrive(&mut self) {
        if let Some((_, keys)) = self.keys.waiting.take() {
            for (usage, down) in keys {
                self.key(usage, down);
            }
        }
    }

    /// Tells the shell about a shortcut. `overlay`: it answers with one.
    fn announce(&mut self, name: &'static str, overlay: bool) {
        self.effects.push_back(Effect::Shortcut(name));
        let shell = self
            .layers
            .iter()
            .any(|id| self.surfaces[id].is_layer(Layer::Overlay));
        if overlay && shell && self.overlays.is_empty() && self.keys.waiting.is_none() {
            self.keys.waiting = Some((self.now + OVERLAY_LIMIT, Vec::new()));
        }
    }

    // ---- shortcuts --------------------------------------------------------

    /// True if the key belongs to the desktop.
    fn shortcut(&mut self, stroke: &Stroke, modifiers: Modifiers) -> bool {
        let Modifiers {
            shift,
            control,
            alt,
            super_key,
            ..
        } = modifiers;
        let only_control = control && !alt && !super_key;
        // Ctrl+Alt for windows of virtual machines, Super on real hardware.
        let desktop = control && alt && !super_key || super_key && !control && !alt;
        let letter = |letter: &str| stroke.text.eq_ignore_ascii_case(letter);
        let overlay = !self.overlays.is_empty();
        match stroke.usage {
            usage::SPACE if only_control && !shift => self.announce("intent", true),
            usage::TAB if only_control && overlay => {
                self.announce(
                    if shift {
                        "previous-window"
                    } else {
                        "next-window"
                    },
                    false,
                );
            }
            usage::TAB if only_control => self.next_window(shift),
            usage::F4 if alt && !control && !super_key => {
                if let Some(id) = self.focus.filter(|id| self.overlays.contains(id)) {
                    self.effects.push_back(Effect::Close(id));
                } else if let Some(id) = self.active() {
                    self.ask_to_close(id);
                }
            }
            _ if desktop && letter("l") => self.announce("lock", false),
            digit @ 0x1E..=0x26 if desktop && !shift => {
                const NAMES: [&str; 9] = [
                    "context-1",
                    "context-2",
                    "context-3",
                    "context-4",
                    "context-5",
                    "context-6",
                    "context-7",
                    "context-8",
                    "context-9",
                ];
                self.announce(NAMES[usize::from(digit - 0x1E)], false);
            }
            usage::PAGE_DOWN if desktop => self.announce("context-next", false),
            usage::PAGE_UP if desktop => self.announce("context-previous", false),
            // Windows are out of reach below an overlay.
            _ if overlay => return false,
            usage::LEFT if desktop => self.step_window(Direction::Left),
            usage::RIGHT if desktop => self.step_window(Direction::Right),
            usage::UP if desktop => self.step_window(Direction::Up),
            usage::DOWN if desktop => self.step_window(Direction::Down),
            usage::TAB if desktop && control => self.next_area(shift),
            usage::F7 | usage::F8 if alt && !control && !super_key => {
                self.start_placing(stroke.usage == usage::F8);
            }
            _ => return false,
        }
        true
    }

    fn next_window(&mut self, back: bool) {
        if self.keys.cycle.is_none() {
            let shown = |id: &Id| self.is_shown(*id);
            let choices: Vec<Id> = self.order.iter().rev().copied().filter(shown).collect();
            // From the desktop the first step leads to the topmost window.
            let index = if self.active().is_some() || back {
                0
            } else {
                choices.len().saturating_sub(1)
            };
            self.keys.cycle = Some(Cycle {
                order: self.order.clone(),
                choices,
                index,
                since: self.now,
                announced: false,
            });
        }
        let Some(cycle) = &mut self.keys.cycle else {
            return;
        };
        let count = cycle.choices.len();
        if count == 0 {
            return;
        }
        cycle.index = (cycle.index + if back { count - 1 } else { 1 }) % count;
        let next = cycle.choices[cycle.index];
        // The others keep their order until Ctrl is released. New windows are
        // on top.
        let mut order = cycle.order.clone();
        order.extend(self.order.iter().filter(|id| !cycle.order.contains(id)));
        if order != self.order {
            for id in cycle.choices.clone() {
                self.damage_surface(id);
            }
            self.order = order;
        }
        self.choose(next);
    }

    /// Gives the keyboard to the background, the bars and the window in turn.
    fn next_area(&mut self, back: bool) {
        let is = |id: &&Id, layer| self.surfaces[*id].is_layer(layer) && self.is_shown(**id);
        let layers = self.layers.iter();
        let mut areas: Vec<Id> = layers
            .clone()
            .filter(|id| is(id, Layer::Background))
            .chain(layers.filter(|id| is(id, Layer::Panel)))
            .copied()
            .collect();
        areas.extend(self.order.iter().rev().find(|id| self.is_shown(**id)));
        if areas.is_empty() {
            return;
        }
        let at = areas.iter().position(|id| Some(*id) == self.chosen);
        let count = areas.len();
        let next = match (at, back) {
            (Some(at), false) => (at + 1) % count,
            (Some(at), true) => (at + count - 1) % count,
            (None, _) => 0,
        };
        self.turn_to(areas[next]);
        self.focus_on(Some(areas[next]));
    }

    // ---- placing ----------------------------------------------------------

    fn start_placing(&mut self, size: bool) {
        let Some(window) = self.active() else { return };
        let Some(info) = self.surfaces[&window].window() else {
            return;
        };
        if size && info.dialog || info.closing == Closing::Silent {
            return;
        }
        self.keys.placing = Some(Placing {
            window,
            size,
            before: (info.target, info.placement),
        });
    }

    /// The window that is being placed with the keyboard, for the cursor.
    pub(super) fn is_placing(&self) -> Option<Id> {
        self.keys.placing.as_ref().map(|placing| placing.window)
    }

    pub(super) fn end_placing(&mut self) {
        self.windows_changed |= self.keys.placing.take().is_some();
    }

    fn place_with(&mut self, usage: u16, modifiers: Modifiers) {
        let Some(placing) = &self.keys.placing else {
            return;
        };
        let (window, size, before) = (placing.window, placing.size, placing.before);
        let step = if modifiers.control {
            1
        } else {
            self.metrics.px(PLACE_STEP)
        };
        let (dx, dy) = match usage {
            usage::LEFT => (-step, 0),
            usage::RIGHT => (step, 0),
            usage::UP => (0, -step),
            usage::DOWN => (0, step),
            usage::ESCAPE => {
                self.end_placing();
                self.retarget(window, before.0, before.1, None);
                return;
            }
            usage::ENTER | usage::PAD_ENTER | usage::SPACE | usage::TAB => {
                self.end_placing();
                return;
            }
            _ => return,
        };
        let Some(info) = self.surfaces[&window].window() else {
            return;
        };
        let target = info.target;
        if size {
            let edges = Edges {
                right: dx != 0,
                bottom: dy != 0,
                ..Edges::default()
            };
            let target = self.resized(window, target, edges, (dx, dy));
            self.retarget(window, target, Placement::Free, Some(edges));
        } else {
            // From a half the window moves as it is.
            let target = self.reachable(target.translate(dx, dy));
            self.retarget(window, target, Placement::Free, None);
        }
        self.keys.repeat = None;
    }
}

/// Text and its correction. Enter ends a line, often a command. Space is one
/// only after other text: otherwise it presses a button, which may well open
/// the new window.
fn is_typing(stroke: &Stroke, modifiers: Modifiers, goes_on: bool) -> bool {
    match stroke.usage {
        usage::ENTER | usage::PAD_ENTER => false,
        usage::SPACE if !goes_on => false,
        usage::BACKSPACE | usage::DELETE => true,
        _ => !stroke.text.is_empty() && !modifiers.control && !modifiers.super_key,
    }
}

/// Keys for a menu or another button, which nobody uses while typing.
fn means_window(stroke: &Stroke) -> bool {
    matches!(stroke.usage, MENU | F10 | usage::TAB)
}

/// Keys that can mean "paste" to a component: the usual shortcuts, and, once
/// the user has turned to the window, those that choose an entry of a menu.
/// Ordinary typing is none of them.
fn means_paste(stroke: &Stroke, modifiers: Modifiers, turned: bool) -> bool {
    match stroke.usage {
        usage::INSERT => modifiers.shift,
        usage::ENTER | usage::PAD_ENTER | usage::SPACE => turned,
        _ => modifiers.control && !modifiers.alt && stroke.text.eq_ignore_ascii_case("v"),
    }
}

fn volume_shortcut(usage: u16) -> Option<&'static str> {
    match usage {
        MUTE => Some("volume-mute"),
        VOLUME_UP => Some("volume-up"),
        VOLUME_DOWN => Some("volume-down"),
        _ => None,
    }
}

/// A key that belongs to an open chooser.
fn chooses(stroke: &Stroke, modifiers: Modifiers) -> bool {
    let Modifiers {
        shift,
        control,
        alt,
        super_key,
        ..
    } = modifiers;
    !(shift || control || alt || super_key)
        && matches!(
            stroke.usage,
            usage::UP
                | usage::DOWN
                | usage::PAGE_UP
                | usage::PAGE_DOWN
                | usage::ENTER
                | usage::PAD_ENTER
                | usage::ESCAPE
        )
}
