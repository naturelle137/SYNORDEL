//! The desktop as a state machine: which surfaces there are, where they lie,
//! who has the keyboard, what has to be drawn again. It knows nothing of
//! channels, displays or clocks, so host tests can play with all of it.
//!
//! Everything that happens comes in as a method call after [`Desktop::at`] has
//! set the time. What components have to learn comes out of
//! [`Desktop::take_effects`], what the display has to show out of
//! [`Desktop::frame`] and [`Desktop::render`].

mod compose;
mod cursor;
mod decor;
mod keyboard;
mod manage;
mod metrics;
mod picture;
mod pointer;
mod snap;
mod surface;
mod texts;

pub use compose::PointerImage;
pub use manage::{from_contract, to_contract};
pub use picture::{Format, Source};
pub use snap::{Placement, Snap};
pub use surface::{Id, Owner};

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::Size;
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_contracts::compositor::surface::{KeyEvent, PointerEvent, State};
use synordel_contracts::compositor::{self as contract, CursorShape, compositor::Options};
use synordel_gfx::{Rect, Region, Scale};
use synordel_i18n::Locale;
use synordel_keymap::Locks;
use synordel_rt::time::Duration;
use synordel_ui::Fonts;

use metrics::Metrics;
use surface::{Kind, LayerInfo, Popup, Surface, Window};

/// A window the shell waits for, and where it belongs.
struct Expected {
    component: String,
    /// 0 = any.
    instance: u64,
    place: contract::shell_control::WindowPlace,
    until: Duration,
}

/// Surfaces of one connection, and of all.
const SURFACES: (usize, usize) = (64, 512);
/// Memory for pictures of one connection, and of all.
const PICTURES: (usize, usize) = (160 << 20, 384 << 20);
/// How long a component may take to draw a new size before the window changes
/// without it.
const PATIENCE: Duration = Duration::from_millis(100);
/// How long the desktop waits for its bars when the background is there.
const COMPLETE: Duration = Duration::from_millis(400);
/// How long after the start of the compositor windows from before return.
const RETURNING: Duration = Duration::from_secs(10);
/// Then windows are shown without any background.
const NO_SHELL: Duration = Duration::from_secs(8);

pub use contract::surface::SurfaceError as BufferError;

/// What components have to be told.
#[derive(Clone, Debug, PartialEq)]
pub enum Effect {
    State(Id, State),
    Key(Id, KeyEvent),
    Pointer(Id, PointerEvent),
    Close(Id),
    /// The surface was removed by the user or the shell.
    Gone(Id),
    // To the shell
    Windows,
    Shortcut(&'static str),
    Unresponsive(Id),
    // To the input drivers
    Lights(Locks),
}

pub struct Desktop {
    now: Duration,
    size: (i32, i32),
    metrics: Metrics,
    fonts: Fonts,
    dark: bool,
    motion: bool,
    /// Tag as components get it.
    language: String,
    locale: Locale,

    surfaces: BTreeMap<Id, Surface>,
    last_id: Id,
    /// Windows from bottom to top, all contexts, minimised ones, too.
    order: Vec<Id>,
    /// Layers in the order of their creation.
    layers: Vec<Id>,
    /// Visible overlays; the last one has the keyboard.
    overlays: Vec<Id>,
    popups: Vec<Id>,
    expected: Vec<Expected>,
    /// Desktop without the panels.
    area: Rect,
    context: u32,

    /// The surface the user has chosen for the keyboard.
    chosen: Option<Id>,
    /// The one that has it, another one only under an overlay.
    focus: Option<Id>,
    keys: keyboard::Keys,
    pointer: pointer::Pointer,
    clipboard: Option<Rc<str>>,

    effects: VecDeque<Effect>,
    /// The shell learns it with the next picture, once for all changes.
    windows_changed: bool,
    damage: Region,
    ghosts: Vec<compose::Ghost>,
    cursors: cursor::Cursors,
    /// Cursor as it is on screen.
    cursor: Option<(CursorShape, Rect)>,
    /// The display draws the pointer; it is not part of the picture.
    hardware_cursor: bool,
    /// Place for a dragged window as it is on screen.
    place: Option<Rect>,
    /// Something wants a frame besides `damage`: a commit without visible
    /// changes that is to be answered, or a new size.
    pending: bool,
    /// Not started: the picture of the loader is on screen.
    started: bool,
    begin: Duration,
    background_since: Option<Duration>,
}

impl Desktop {
    pub fn new(fonts: Fonts, width: u32, height: u32, now: Duration) -> Desktop {
        let mut desktop = Desktop {
            now,
            size: (width as i32, height as i32),
            metrics: Metrics::new(Scale::default()),
            fonts,
            dark: true,
            motion: true,
            language: "de-DE".into(),
            locale: Locale::from_tag("de-DE"),
            surfaces: BTreeMap::new(),
            last_id: 0,
            order: Vec::new(),
            layers: Vec::new(),
            overlays: Vec::new(),
            popups: Vec::new(),
            expected: Vec::new(),
            area: Rect::EMPTY,
            context: 0,
            chosen: None,
            focus: None,
            keys: keyboard::Keys::new(),
            pointer: pointer::Pointer::new(width as i32 / 2, height as i32 / 2),
            clipboard: None,
            effects: VecDeque::new(),
            windows_changed: false,
            damage: Region::new(),
            ghosts: Vec::new(),
            cursors: cursor::Cursors::default(),
            cursor: None,
            hardware_cursor: false,
            place: None,
            pending: false,
            started: false,
            begin: now,
            background_since: None,
        };
        desktop.area = desktop.screen();
        desktop
    }

    /// Sets the time for everything that follows.
    pub fn at(&mut self, now: Duration) -> &mut Self {
        self.now = self.now.max(now);
        self
    }

    pub fn take_effects(&mut self) -> VecDeque<Effect> {
        core::mem::take(&mut self.effects)
    }

    pub fn screen(&self) -> Rect {
        Rect::new(0, 0, self.size.0, self.size.1)
    }

    pub fn scale(&self) -> u32 {
        self.metrics.scale.percent()
    }

    // ---- surfaces ---------------------------------------------------------

    fn add(&mut self, surface: Surface) -> Option<Id> {
        let connection = surface.owner.connection;
        let own = self.surfaces.values();
        let own = own.filter(|other| other.owner.connection == connection);
        if own.count() >= SURFACES.0 || self.surfaces.len() >= SURFACES.1 {
            return None;
        }
        self.last_id = self.last_id.checked_add(1)?;
        self.surfaces.insert(self.last_id, surface);
        Some(self.last_id)
    }

    /// Makes a window. It appears with its first picture.
    pub fn create_window(
        &mut self,
        owner: Owner,
        options: Options,
    ) -> Result<Id, contract::compositor::SurfaceError> {
        use contract::SurfaceRole;
        use contract::compositor::SurfaceError;
        if options.role == SurfaceRole::Popup || options.size.width == 0 || options.size.height == 0
        {
            return Err(SurfaceError::BadSize);
        }
        // Far beyond any display, and no overflow with every scale.
        let limit = |size: Size| {
            let limit = |length: u32| length.min(1 << 16) as i32;
            (limit(size.width), limit(size.height))
        };
        let (size, min) = (limit(options.size), limit(options.min_size));
        let dialog = options.role == SurfaceRole::Dialog;
        let frame = self.initial_frame(owner.connection, size, min, dialog, Id::MAX);
        let window = Window {
            title: decor::one_line(&options.title),
            subtitle: String::new(),
            icon: synordel_gfx::Icon::named(&options.icon),
            object: options.object,
            context: self.context,
            dialog,
            size,
            min: if dialog { (1, 1) } else { min },
            frame,
            frame_maximized: false,
            target: frame,
            placement: Placement::Free,
            awaiting: None,
            free: frame,
            cramped: None,
            returns: options.returns,
            minimized: false,
            closing: Default::default(),
            placed: false,
            bar: Default::default(),
        };
        let expected = self.take_expected(&owner);
        let id = self
            .add(Surface::new(owner, Kind::Window(Box::new(window))))
            .ok_or(SurfaceError::TooMany)?;
        match options.returns {
            contract::Returns::Behind => self.order.insert(0, id),
            _ => self.order.push(id),
        }
        if let Some(place) = expected {
            self.put(id, &place);
        }
        Ok(id)
    }

    /// `size` of the layer in logical pixels.
    pub fn create_layer(
        &mut self,
        owner: Owner,
        layer: Layer,
        edge: Edge,
        size: Size,
    ) -> Option<Id> {
        let size = self.layer_size(layer, edge, size)?;
        let info = LayerInfo {
            layer,
            edge,
            size,
            visible: layer != Layer::Overlay,
            rect: Rect::EMPTY,
        };
        let id = self.add(Surface::new(owner, Kind::Layer(info)))?;
        self.layers.push(id);
        self.arrange();
        Some(id)
    }

    /// Checks the size of a layer. `None`: a length that counts is 0.
    fn layer_size(&self, layer: Layer, edge: Edge, size: Size) -> Option<(i32, i32)> {
        let limit = |length: u32| length.min(1 << 16) as i32;
        let (width, height) = (limit(size.width), limit(size.height));
        let floating = matches!(layer, Layer::Overlay | Layer::Notice | Layer::Display);
        let valid = match edge {
            Edge::Fill => true,
            Edge::Center => width > 0 && height > 0,
            _ if floating => width > 0 && height > 0,
            Edge::Top | Edge::Bottom => height > 0,
            Edge::Left | Edge::Right => width > 0,
        };
        valid.then_some((width, height))
    }

    /// `anchor` relative to the content of the parent.
    pub fn create_popup(
        &mut self,
        parent: Id,
        anchor: Rect,
        size: Size,
    ) -> Result<Id, BufferError> {
        let origin = self.content(parent).ok_or(BufferError::BadState)?;
        let owner = self.surfaces[&parent].owner.clone();
        let screen = self.screen();
        let (width, height) = (
            size.width.min(screen.w as u32) as i32,
            size.height.min(screen.h as u32) as i32,
        );
        if width == 0 || height == 0 {
            return Err(BufferError::BadState);
        }
        let anchor = anchor.translate(origin.x, origin.y);
        let below = anchor.bottom();
        let above = anchor.y.saturating_sub(height);
        // Where there is room, else where there is more.
        let y = if below.saturating_add(height) <= screen.h || above < 0 {
            below.clamp(0, screen.h - height)
        } else {
            above
        };
        let x = anchor.x.clamp(0, screen.w - width);
        let popup = Popup {
            parent,
            offset: (x - origin.x, y - origin.y),
            size: (width, height),
            chooser: false,
        };
        let id = self
            .add(Surface::new(owner, Kind::Popup(popup)))
            .ok_or(BufferError::BadState)?;
        self.popups.push(id);
        Ok(id)
    }

    /// A popup of the window of `component` that has the keyboard, which gets
    /// the keys that choose. `anchor` relative to the content, `size` in
    /// logical pixels. It takes the place of an earlier one.
    pub fn create_chooser(
        &mut self,
        owner: Owner,
        component: &str,
        instance: u64,
        anchor: Rect,
        size: Size,
    ) -> Option<Id> {
        let window = self.focus.filter(|id| {
            let surface = &self.surfaces[id];
            surface.window().is_some()
                && surface.owner.component == component
                && surface.owner.instance == instance
        })?;
        let content = self.content(window)?;
        // Never away from the window it belongs to.
        let x = anchor.x.clamp(0, content.w.max(1) - 1);
        let y = anchor.y.clamp(0, content.h.max(1) - 1);
        let anchor = Rect::new(x, y, 1, anchor.h.clamp(0, content.h - y));
        let device = |length: u32| self.metrics.px(length.min(1 << 12) as i32) as u32;
        let size = Size {
            width: device(size.width),
            height: device(size.height),
        };
        if let Some(before) = self.chooser_of(window) {
            self.remove(before);
            self.effects.push_back(Effect::Gone(before));
        }
        let id = self.create_popup(window, anchor, size).ok()?;
        let surface = self.surfaces.get_mut(&id)?;
        surface.owner = owner;
        if let Kind::Popup(popup) = &mut surface.kind {
            popup.chooser = true;
        }
        Some(id)
    }

    fn chooser_of(&self, window: Id) -> Option<Id> {
        let found = self.popups.iter().find(|id| {
            matches!(&self.surfaces[*id].kind, Kind::Popup(p) if p.chooser && p.parent == window)
        });
        found.copied()
    }

    /// The component has let go of the surface, or it is taken away.
    pub fn remove(&mut self, id: Id) {
        let Some(surface) = self.surfaces.get(&id) else {
            return;
        };
        let was_window = surface.window().is_some() && surface.mapped;
        let was_layer = surface.layer().is_some();
        // A key that is held for the chooser does not go on in the window.
        if matches!(&surface.kind, Kind::Popup(popup) if popup.chooser) {
            self.keys_stop();
        }
        // Popups end with their parent.
        let is_child = |popup: &&Id| matches!(&self.surfaces[*popup].kind, Kind::Popup(popup) if popup.parent == id);
        for popup in self
            .popups
            .iter()
            .filter(is_child)
            .copied()
            .collect::<Vec<_>>()
        {
            self.remove(popup);
            self.effects.push_back(Effect::Gone(popup));
        }
        self.leave_ghost(id);
        self.damage_surface(id);
        self.surfaces.remove(&id);
        for list in [
            &mut self.order,
            &mut self.layers,
            &mut self.overlays,
            &mut self.popups,
        ] {
            list.retain(|other| *other != id);
        }
        self.pointer_forget(id);
        self.keys_forget(id);
        if was_layer {
            self.arrange();
        }
        if self.chosen == Some(id) {
            self.chosen = None;
        }
        self.update_focus();
        self.windows_changed |= was_window;
        self.pending = true;
    }

    /// The state a component is told.
    pub fn state(&self, id: Id) -> Option<State> {
        let surface = self.surfaces.get(&id)?;
        let (width, height) = self.wanted_size(id)?;
        Some(State {
            size: Size {
                width: width as u32,
                height: height as u32,
            },
            scale: self.scale(),
            theme: if self.dark {
                contract::Theme::Dark
            } else {
                contract::Theme::Light
            },
            focused: self.focus == Some(id),
            maximized: surface
                .window()
                .is_some_and(|window| window.placement == Placement::Maximized),
            locale: self.language.clone(),
            motion: self.motion,
        })
    }

    /// Size the component has to draw.
    fn wanted_size(&self, id: Id) -> Option<(i32, i32)> {
        Some(match &self.surfaces.get(&id)?.kind {
            Kind::Window(window) => {
                let maximized = window.placement == Placement::Maximized;
                let content = self.metrics.content(window.target, maximized);
                (content.w.max(1), content.h.max(1))
            }
            Kind::Layer(layer) => (layer.rect.w.max(1), layer.rect.h.max(1)),
            Kind::Popup(popup) => popup.size,
        })
    }

    /// Tells the component its state if it does not know it.
    fn tell_state(&mut self, id: Id) {
        let Some(state) = self.state(id) else { return };
        if let Some(surface) = self.surfaces.get_mut(&id)
            && surface.sent.as_ref() != Some(&state)
        {
            surface.sent = Some(state.clone());
            self.effects.push_back(Effect::State(id, state));
        }
    }

    /// The component has asked for its state itself.
    pub fn ask_state(&mut self, id: Id) -> Option<State> {
        let state = self.state(id)?;
        self.surfaces.get_mut(&id)?.sent = Some(state.clone());
        Some(state)
    }

    /// Whether a buffer of this format may be shown in this surface.
    pub fn accepts(&self, format: Format) -> bool {
        format.width as i64 <= i64::from(self.size.0)
            && format.height as i64 <= i64::from(self.size.1)
            && format.size().is_some()
    }

    /// Takes over a new picture.
    pub fn commit(
        &mut self,
        id: Id,
        source: &impl Source,
        format: Format,
        damage: impl Iterator<Item = Rect>,
    ) -> Result<(), BufferError> {
        if !self.accepts(format) {
            return Err(BufferError::BadBuffer);
        }
        self.reacts(id);
        let surface = self.surfaces.get(&id).ok_or(BufferError::BadState)?;
        let size = (format.width as i32, format.height as i32);
        if surface.picture.size() != size {
            let need = format.width as usize * format.height as usize * 4;
            let used = |of: Option<u64>| -> usize {
                let surfaces = self.surfaces.iter().filter(|(other, _)| **other != id);
                surfaces
                    .filter(|(_, s)| of.is_none_or(|of| s.owner.connection == of))
                    .map(|(_, s)| s.picture.bytes())
                    .sum()
            };
            if used(Some(surface.owner.connection)) + need > PICTURES.0
                || used(None) + need > PICTURES.1
            {
                return Err(BufferError::BadBuffer);
            }
        }
        let surface = self.surfaces.get_mut(&id).ok_or(BufferError::BadState)?;
        let opaque = surface.is_opaque();
        let resized = surface.picture.size() != size;
        let changed = surface.picture.update(source, format, damage, opaque);
        self.pending = true;
        let Some(changed) = changed else {
            // Whatever has arrived is visible.
            self.damage_surface(id);
            return Err(BufferError::BadBuffer);
        };
        if !self.surfaces[&id].mapped {
            self.map(id);
            return Ok(());
        }
        if resized {
            self.damage_surface(id);
            self.settle_size(id, size);
            self.damage_surface(id);
        } else if self.is_shown(id)
            && let Some(content) = self.content(id)
        {
            for area in changed {
                let area = area.translate(content.x, content.y).intersect(&content);
                self.add_damage(area);
            }
        }
        Ok(())
    }

    /// The first picture has arrived.
    fn map(&mut self, id: Id) {
        let (now, motion) = (self.now, self.motion && self.started);
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        surface.mapped = true;
        if let Some(window) = surface.window() {
            let returns = window.returns;
            // Everybody can say so, but only then it can be true.
            let returning = now.saturating_sub(self.begin) <= RETURNING;
            surface.appear(now, motion);
            self.windows_changed = true;
            if self.is_shown(id) {
                match returns {
                    // The one the user had in front may be there already.
                    contract::Returns::Behind if self.active().is_some() => {}
                    // What is being typed was meant for this one.
                    contract::Returns::InFront if returning => self.raise(id),
                    _ => match self.typing_beside(id) {
                        // Words that are being typed do not end up in it.
                        Some(active) => self.put_below(id, active),
                        None => self.raise(id),
                    },
                }
            }
            let size = self.surfaces[&id].picture.size();
            self.settle_size(id, size);
        } else if surface.is_layer(Layer::Background) {
            self.background_since.get_or_insert(now);
            self.update_focus();
        } else if surface.floats() {
            surface.appear(now, motion);
        }
        self.pointer.moved = true;
        self.damage_surface(id);
    }

    // ---- geometry ---------------------------------------------------------

    /// Where the picture of a surface lies.
    pub fn content(&self, id: Id) -> Option<Rect> {
        Some(match &self.surfaces.get(&id)?.kind {
            Kind::Window(window) => self.metrics.content(window.frame, window.frame_maximized),
            Kind::Layer(layer) => layer.rect,
            Kind::Popup(popup) => {
                let origin = self.content(popup.parent)?;
                let (x, y) = popup.offset;
                Rect::new(x, y, popup.size.0, popup.size.1).translate(origin.x, origin.y)
            }
        })
    }

    /// Everything that belongs to the surface, with the decoration.
    fn outline(&self, id: Id) -> Option<Rect> {
        match self.surfaces.get(&id)?.window() {
            Some(window) => Some(window.frame),
            None => self.content(id),
        }
    }

    /// Whether the user can see it, unless something covers it.
    pub fn is_shown(&self, id: Id) -> bool {
        let Some(surface) = self.surfaces.get(&id) else {
            return false;
        };
        surface.mapped
            && match &surface.kind {
                Kind::Window(window) => !window.minimized && window.context == self.context,
                Kind::Layer(layer) => layer.visible,
                Kind::Popup(popup) => self.is_shown(popup.parent),
            }
    }

    fn add_damage(&mut self, area: Rect) {
        self.damage.add_damage(area.intersect(&self.screen()));
    }

    fn damage_surface(&mut self, id: Id) {
        if self.is_shown(id)
            && let Some(outline) = self.outline(id)
        {
            self.add_damage(outline);
        }
        // They move with it.
        let popups = self.popups.clone();
        for popup in popups {
            if matches!(&self.surfaces[&popup].kind, Kind::Popup(p) if p.parent == id) {
                self.damage_surface(popup);
            }
        }
    }

    pub fn damage_all(&mut self) {
        self.damage = Region::from(self.screen());
    }

    /// Surfaces from bottom to top.
    fn stack(&self) -> Vec<Id> {
        let layer = |layer: Layer| {
            let own = move |id: &&Id| self.surfaces[*id].is_layer(layer);
            self.layers.iter().filter(own).copied()
        };
        let under_overlay = |id: Id| self.overlays.contains(&self.root(id));
        let mut stack: Vec<Id> = layer(Layer::Background).collect();
        stack.extend(&self.order);
        stack.extend(layer(Layer::Panel));
        stack.extend(self.popups.iter().filter(|id| !under_overlay(**id)));
        stack.extend(layer(Layer::Notice));
        for overlay in &self.overlays {
            stack.push(*overlay);
            stack.extend(self.popups.iter().filter(|id| self.root(**id) == *overlay));
        }
        stack.extend(layer(Layer::Display));
        stack.retain(|id| self.is_shown(*id));
        stack
    }

    /// The window or layer a popup belongs to in the end.
    fn root(&self, id: Id) -> Id {
        let mut id = id;
        while let Some(Surface {
            kind: Kind::Popup(popup),
            ..
        }) = self.surfaces.get(&id)
        {
            id = popup.parent;
        }
        id
    }

    // ---- time -------------------------------------------------------------

    /// When [`Desktop::tick`] has something to do.
    pub fn deadline(&self) -> Option<Duration> {
        let closing =
            self.surfaces
                .values()
                .filter_map(|surface| match surface.window()?.closing {
                    surface::Closing::Asked(deadline) => Some(deadline),
                    _ => None,
                });
        let awaiting = self
            .surfaces
            .values()
            .filter_map(|surface| Some(surface.window()?.awaiting?.deadline));
        closing
            .chain(awaiting)
            .chain(self.keys_deadline())
            .chain(self.start_deadline())
            .min()
    }

    /// Does what is due.
    pub fn tick(&mut self) {
        // A deadline that stays due would keep the timers busy for ever.
        self.is_started();
        self.keys_tick();
        self.closing_tick();
        let now = self.now;
        let late = |surface: &Surface| {
            surface
                .window()
                .and_then(|window| window.awaiting)
                .is_some_and(|awaiting| awaiting.deadline <= now)
        };
        let late: Vec<Id> = self
            .surfaces
            .iter()
            .filter(|(_, surface)| late(surface))
            .map(|(id, _)| *id)
            .collect();
        for id in late {
            self.reach_target(id);
        }
    }

    fn start_deadline(&self) -> Option<Duration> {
        if self.started {
            return None;
        }
        let shell = self.background_since.map(|since| since + COMPLETE);
        let windows = self.order.iter().any(|id| self.surfaces[id].mapped);
        shell.or(windows.then_some(self.begin + NO_SHELL))
    }

    /// Whether the desktop takes over from the picture of the loader: when it
    /// is complete, or as complete as it gets.
    pub fn is_started(&mut self) -> bool {
        if self.started {
            return true;
        }
        let complete = self.background_since.is_some()
            && self
                .layers
                .iter()
                .map(|id| &self.surfaces[id])
                .all(|surface| surface.mapped || surface.is_layer(Layer::Overlay));
        if complete || self.start_deadline().is_some_and(|due| due <= self.now) {
            self.started = true;
            self.damage_all();
        }
        self.started
    }

    /// Per cent of the start that is done, for the line below the wordmark.
    pub fn start_progress(&self) -> u32 {
        let layers = self.layers.len() as u32;
        let mapped = self.layers.iter().filter(|id| self.surfaces[id].mapped);
        match layers {
            0 => 60,
            _ => 80 + 20 * mapped.count() as u32 / layers,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The timers run until nothing is due: whatever stays due keeps them, and
    /// with them the whole compositor, busy for ever.
    #[test]
    fn a_start_that_is_overdue_is_done_with() {
        let fonts = synordel_ui::testing::fonts();
        let mut desktop = Desktop::new(fonts, 1280, 800, Duration::ZERO);
        let size = Size {
            width: 0,
            height: 36,
        };
        // One bar that never shows a picture, and a background that did.
        desktop
            .create_layer(Owner::default(), Layer::Panel, Edge::Top, size)
            .expect("a layer");
        desktop.background_since = Some(Duration::ZERO);
        assert!(!desktop.is_started());
        assert_eq!(desktop.deadline(), Some(COMPLETE));

        desktop.at(COMPLETE).tick();
        assert!(desktop.started && !desktop.damage.is_empty());
        assert_eq!(desktop.deadline(), None);
    }
}
