//! Window management: places, order, focus, contexts, settings, clipboard.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::{self, ObjectId, Size};
use synordel_contracts::compositor::shell_control::{self, Edge, Layer, WindowPlace};
use synordel_contracts::compositor::{CursorShape, Theme};
use synordel_gfx::{Icon, Rect, Scale};
use synordel_i18n::Locale;
use synordel_keymap::Layout;
use synordel_rt::time::Duration;

use super::metrics::Metrics;
use super::snap::{Direction, Placement, Step, step};
use super::surface::{Awaiting, Closing, Edges, Id, Kind, Owner, Surface};
use super::{Desktop, Effect, Expected, PATIENCE, decor};

/// A component that was asked to close a window has this long to do anything
/// at all.
const CLOSE_LIMIT: Duration = Duration::from_secs(5);
/// How long a key or click permits access to the clipboard.
const COPY_LIMIT: Duration = Duration::from_secs(10);
const PASTE_LIMIT: Duration = Duration::from_secs(2);
/// Windows in the list for the shell and the text of their titles: it has to
/// fit into one message.
const LISTED: usize = 256;
const LIST_TEXT: usize = 24 << 10;
/// Shift between new windows, logical pixels.
const CASCADE: i32 = 32;
/// Distance of notices to the edges.
const NOTICE_GAP: i32 = 16;
/// Part of a window that stays on screen.
const REACHABLE: i32 = 96;
/// Windows the shell may wait for, and how long.
const EXPECTED: usize = 256;
const EXPECTED_LIMIT: Duration = Duration::from_secs(10);

pub use shell_control::ShellError;

impl Desktop {
    // ---- places -----------------------------------------------------------

    /// Frame of a new window with a content of `size` logical pixels, with
    /// regard to those that are older than `id`.
    pub(super) fn initial_frame(
        &self,
        connection: u64,
        size: (i32, i32),
        min: (i32, i32),
        dialog: bool,
        id: Id,
    ) -> Rect {
        let older = |other: &&Id| **other < id;
        let metrics = &self.metrics;
        let area = self.area;
        let content = (metrics.px(size.0), metrics.px(size.1));
        let (width, height) = metrics.frame_size(content, false);
        let least = metrics.smallest(if dialog { (1, 1) } else { min });
        let width = width.max(least.0).min(area.w);
        let height = height.max(least.1).min(area.h);
        let centered = |around: Rect| {
            let x = around.x + (around.w - width) / 2;
            let y = around.y + (around.h - height) / 2;
            Rect::new(
                x.clamp(area.x, area.right() - width),
                y.clamp(area.y, area.bottom() - height),
                width,
                height,
            )
        };
        if dialog {
            let parent = self.order.iter().filter(older).rev().find(|id| {
                self.is_shown(**id) && self.surfaces[*id].owner.connection == connection
            });
            let around = parent.and_then(|id| Some(self.surfaces[id].window()?.frame));
            return centered(around.unwrap_or(area));
        }
        // Title bars do not cover each other.
        let shift = metrics.px(CASCADE);
        let taken = |x: i32, y: i32| {
            let near = |frame: Rect| (frame.x - x).abs() < shift && (frame.y - y).abs() < shift;
            self.order.iter().filter(older).any(|id| {
                self.surfaces[id].window().is_some_and(|window| {
                    window.context == self.context && !window.minimized && near(window.target)
                })
            })
        };
        let mut frame = centered(area);
        for _ in 0..64 {
            if !taken(frame.x, frame.y) {
                break;
            }
            frame = frame.translate(shift, shift);
            if frame.right() > area.right() || frame.bottom() > area.bottom() {
                // Again from the top, one step further to the right.
                let rows = (frame.y - area.y) / shift.max(1);
                frame.y = area.y;
                frame.x = (frame.x - (rows - 1) * shift).clamp(area.x, area.right() - width);
            }
        }
        frame
    }

    /// Keeps a free frame where the user can take hold of it.
    pub(super) fn reachable(&self, frame: Rect) -> Rect {
        let (area, metrics) = (self.area, &self.metrics);
        let width = frame.w.min(area.w);
        let height = frame.h.min(area.h);
        let part = metrics.px(REACHABLE).min(width);
        Rect::new(
            frame.x.clamp(area.x + part - width, area.right() - part),
            frame
                .y
                .clamp(area.y, (area.bottom() - metrics.bar).max(area.y)),
            width,
            height,
        )
    }

    fn place(&self, id: Id, placement: Placement) -> Option<Rect> {
        let window = self.surfaces.get(&id)?.window()?;
        Some(match placement {
            Placement::Free => self.reachable(window.free),
            place => self.place_rect(place),
        })
    }

    /// Sends a window to a new frame. It moves at once; a new size waits for
    /// the component to draw it.
    pub(super) fn retarget(
        &mut self,
        id: Id,
        target: Rect,
        placement: Placement,
        dragged: Option<Edges>,
    ) {
        let (now, metrics) = (self.now, self.metrics);
        let hidden = !self.is_shown(id);
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return;
        };
        self.windows_changed |= window.placement != placement;
        window.placement = placement;
        window.target = target;
        if placement == Placement::Free {
            window.free = target;
        }
        let size = |frame, maximized| {
            let content = metrics.content(frame, maximized);
            (content.w, content.h)
        };
        let maximized = placement == Placement::Maximized;
        let same = size(target, maximized) == size(window.frame, window.frame_maximized);
        if hidden || same {
            return self.reach_target(id);
        }
        let deadline = window
            .awaiting
            .map_or(now + PATIENCE, |awaiting| awaiting.deadline);
        window.awaiting = Some(Awaiting { deadline, dragged });
        self.pending = true;
    }

    /// The window takes its new frame, drawn or not.
    pub(super) fn reach_target(&mut self, id: Id) {
        self.damage_surface(id);
        if let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) {
            window.frame = window.target;
            window.frame_maximized = window.placement == Placement::Maximized;
            window.awaiting = None;
        }
        self.damage_surface(id);
        self.pointer.moved = true;
    }

    /// A picture of another size has arrived.
    pub(super) fn settle_size(&mut self, id: Id, size: (i32, i32)) {
        let (now, metrics) = (self.now, self.metrics);
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return;
        };
        let Some(awaiting) = window.awaiting else {
            return;
        };
        let maximized = window.placement == Placement::Maximized;
        let wanted = metrics.content(window.target, maximized);
        if size == (wanted.w, wanted.h) {
            return self.reach_target(id);
        }
        let Some(edges) = awaiting.dragged else {
            return;
        };
        // The opposite edges stay where they are.
        let (width, height) = metrics.frame_size(size, false);
        let target = window.target;
        window.frame = Rect::new(
            if edges.left {
                target.right() - width
            } else {
                target.x
            },
            if edges.top {
                target.bottom() - height
            } else {
                target.y
            },
            width,
            height,
        );
        window.frame_maximized = false;
        window.awaiting = Some(Awaiting {
            deadline: now + PATIENCE,
            dragged: Some(edges),
        });
    }

    /// Distributes the screen to the layers.
    pub(super) fn arrange(&mut self) {
        let mut area = self.screen();
        let px = |logical: i32| self.metrics.px(logical);
        let mut rects = Vec::new();
        for id in &self.layers {
            let Some(info) = self.surfaces[id].layer() else {
                continue;
            };
            if info.layer != Layer::Panel || !info.visible {
                continue;
            }
            // Half of the screen is left for windows in any case.
            let (width, height) = (
                px(info.size.0).min((area.w - self.size.0 / 2).max(0)),
                px(info.size.1).min((area.h - self.size.1 / 2).max(0)),
            );
            let whole = area;
            let rect = match info.edge {
                Edge::Top => {
                    area = Rect::from_edges(area.x, area.y + height, area.right(), area.bottom());
                    Rect::new(whole.x, whole.y, whole.w, height)
                }
                Edge::Bottom => {
                    area.h -= height;
                    Rect::new(whole.x, whole.bottom() - height, whole.w, height)
                }
                Edge::Left => {
                    area = Rect::from_edges(area.x + width, area.y, area.right(), area.bottom());
                    Rect::new(whole.x, whole.y, width, whole.h)
                }
                Edge::Right => {
                    area.w -= width;
                    Rect::new(whole.right() - width, whole.y, width, whole.h)
                }
                // Reserves nothing.
                Edge::Fill | Edge::Center => place_layer(whole, info.edge, (width, height)),
            };
            rects.push((*id, rect));
        }
        for id in &self.layers {
            let Some(info) = self.surfaces[id].layer() else {
                continue;
            };
            let size = (px(info.size.0), px(info.size.1));
            let rect = match info.layer {
                Layer::Panel if info.visible => continue,
                Layer::Panel => info.rect,
                Layer::Background => area,
                Layer::Overlay if matches!(info.edge, Edge::Fill | Edge::Center) => {
                    place_layer(self.screen(), info.edge, size)
                }
                Layer::Overlay => place_layer(area, info.edge, size),
                Layer::Notice | Layer::Display => {
                    place_layer(area.inset(px(NOTICE_GAP)), info.edge, size)
                }
            };
            rects.push((*id, rect));
        }
        for (id, rect) in rects {
            let old = self.surfaces[&id].layer().map(|info| info.rect);
            if old == Some(rect) {
                continue;
            }
            self.damage_surface(id);
            if let Some(Kind::Layer(info)) = self.surfaces.get_mut(&id).map(|s| &mut s.kind) {
                info.rect = rect;
            }
            self.damage_surface(id);
            self.pending = true;
        }
        if area != self.area {
            self.area = area;
            self.replace_windows();
        }
    }

    /// Fits all windows into the work area.
    fn replace_windows(&mut self) {
        let mut ids = self.order.clone();
        ids.sort_unstable();
        for id in ids {
            let surface = &self.surfaces[&id];
            let Some(window) = surface.window() else {
                continue;
            };
            let placement = window.placement;
            if !self.started && placement == Placement::Free && !window.placed {
                // Nobody has seen it: as if the bars had been there first.
                let (size, min, dialog) = (window.size, window.min, window.dialog);
                let connection = surface.owner.connection;
                let frame = self.initial_frame(connection, size, min, dialog, id);
                self.retarget(id, frame, placement, None);
                continue;
            }
            if let Some(target) = self.place(id, placement) {
                self.retarget(id, target, placement, None);
            }
        }
    }

    /// The display has another size. Windows stay in reach on a smaller one
    /// and are back in their places on a larger one: what they have to give up
    /// is not what they remember.
    pub fn resize(&mut self, width: u32, height: u32) {
        let size = (width as i32, height as i32);
        let free = |surface: &Surface| surface.window().map(|window| window.free);
        let wished: Vec<_> = self
            .surfaces
            .iter()
            .filter_map(|(id, surface)| Some((*id, free(surface)?)))
            .collect();
        self.size = size;
        self.pointer_clamp();
        self.arrange();
        for (id, wished) in wished {
            if let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) {
                window.free = wished;
            }
        }
        self.damage_all();
    }

    /// Whether everything on screen has the picture of its present size.
    pub fn is_redrawn(&self) -> bool {
        self.surfaces.iter().all(|(id, surface)| {
            if !self.is_shown(*id) {
                return true;
            }
            match &surface.kind {
                Kind::Window(window) => window.awaiting.is_none(),
                _ => self
                    .content(*id)
                    .is_none_or(|content| (content.w, content.h) == surface.picture.size()),
            }
        })
    }

    /// Lets a window go to another place.
    pub(super) fn set_placement(&mut self, id: Id, placement: Placement) {
        let resizable = |window: &super::Window| !window.dialog;
        let window = self.surfaces.get(&id).and_then(|s| s.window());
        if !window.is_some_and(resizable) && placement != Placement::Free {
            return;
        }
        if let Some(target) = self.place(id, placement) {
            self.retarget(id, target, placement, None);
        }
    }

    /// Moves the active window with the keyboard.
    pub(super) fn step_window(&mut self, direction: Direction) {
        let Some(id) = self.active() else { return };
        let Some(window) = self.surfaces[&id].window() else {
            return;
        };
        match step(window.placement, direction) {
            Step::Place(placement) => self.set_placement(id, placement),
            Step::Minimize => self.set_minimized(id, true),
            Step::Nothing => {}
        }
    }

    // ---- order and focus --------------------------------------------------

    /// The window that is marked as the current one, also while an overlay has
    /// the keyboard.
    pub fn active(&self) -> Option<Id> {
        let chosen = self.chosen?;
        self.surfaces.get(&chosen)?.window().map(|_| chosen)
    }

    /// The user chooses a surface.
    pub(super) fn choose(&mut self, id: Id) {
        self.turn_to(id);
        self.raise(id);
    }

    pub(super) fn turn_to(&mut self, id: Id) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.gesture.turned = true;
        }
    }

    /// Moves a window directly below another one, without the keyboard.
    pub(super) fn put_below(&mut self, id: Id, other: Id) {
        self.order.retain(|known| *known != id);
        let at = self.order.iter().position(|known| *known == other);
        self.order.insert(at.unwrap_or(0), id);
    }

    /// Gives the keyboard to a surface; windows come to the front.
    pub(super) fn raise(&mut self, id: Id) {
        if let Some(at) = self.order.iter().position(|other| *other == id)
            && at + 1 != self.order.len()
        {
            self.order.remove(at);
            self.order.push(id);
            self.damage_surface(id);
            self.windows_changed = true;
            self.pointer.moved = true;
        }
        self.focus_on(Some(id));
    }

    pub(super) fn focus_on(&mut self, id: Option<Id>) {
        let before = self.active();
        self.chosen = id;
        self.update_focus();
        self.mark_active(before);
    }

    /// Draws the lines of the active window again if that is another one than
    /// `before`.
    fn mark_active(&mut self, before: Option<Id>) {
        let active = self.active();
        if before != active {
            for id in [before, active].into_iter().flatten() {
                self.damage_surface(id);
            }
            self.windows_changed = true;
        }
    }

    /// Finds out who has the keyboard after any change.
    pub(super) fn update_focus(&mut self) {
        let before = self.active();
        if !self.chosen.is_some_and(|id| self.is_shown(id)) {
            let top = self.order.iter().rev();
            self.chosen = top
                .chain(&self.layers)
                .copied()
                .filter(|id| self.is_shown(*id))
                .find(|id| {
                    let surface = &self.surfaces[id];
                    surface.window().is_some() || surface.is_layer(Layer::Background)
                });
        }
        self.mark_active(before);
        let next = self.overlays.last().copied().or(self.chosen);
        if next == self.focus {
            return;
        }
        let old = core::mem::replace(&mut self.focus, next);
        self.keys_stop();
        if let Some(old) = old {
            // Nobody chooses for a window the user has left.
            if let Some(chooser) = self.chooser_of(old) {
                self.effects.push_back(Effect::Close(chooser));
            }
            self.keys_leave(old);
            self.tell_state(old);
        }
        if let Some(next) = next {
            self.tell_state(next);
            self.keys_enter(next);
        }
    }

    // ---- shell ------------------------------------------------------------

    fn window_id(&self, id: u64) -> Result<Id, ShellError> {
        Id::try_from(id)
            .ok()
            .filter(|id| self.surfaces.get(id).is_some_and(|s| s.window().is_some()))
            .ok_or(ShellError::NoSuchWindow)
    }

    /// All windows with a picture, the topmost first. With very many of them
    /// long titles are cut.
    pub fn windows(&self) -> Vec<shell_control::Window> {
        let longest = LIST_TEXT / self.order.len().clamp(1, LISTED);
        let list = self.order.iter().rev().filter_map(|id| {
            let surface = &self.surfaces[id];
            let window = surface.window().filter(|_| surface.mapped)?;
            Some(shell_control::Window {
                id: u64::from(*id),
                title: window.title[..window.title.floor_char_boundary(longest)].into(),
                icon: window.icon.map_or("", |icon| icon.name()).into(),
                component: surface.owner.component.clone(),
                object: window.object,
                context: window.context,
                focused: self.active() == Some(*id),
                minimized: window.minimized,
                maximized: window.placement == Placement::Maximized,
                frame: to_contract(&window.target),
                instance: surface.owner.instance,
                responding: window.closing != Closing::Silent,
            })
        });
        list.take(LISTED).collect()
    }

    /// Turns to a window of the current context that shows `object`.
    pub fn focus_object(&mut self, object: ObjectId) -> bool {
        let found = self.order.iter().rev().find(|id| {
            let surface = &self.surfaces[*id];
            let here = |w: &super::Window| w.object == Some(object) && w.context == self.context;
            surface.mapped && surface.window().is_some_and(here)
        });
        let found = found.copied();
        found.is_some_and(|id| self.activate(u64::from(id)).is_ok())
    }

    /// Shows a window and gives it the keyboard, wherever it was.
    pub fn activate(&mut self, id: u64) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        let context = self.surfaces[&id].window().map(|window| window.context);
        if let Some(context) = context
            && context != self.context
        {
            self.set_context(context);
        }
        self.set_minimized(id, false);
        Ok(())
    }

    pub fn minimize(&mut self, id: u64, minimized: bool) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        self.set_minimized(id, minimized);
        Ok(())
    }

    pub(super) fn set_minimized(&mut self, id: Id, minimized: bool) {
        let Some(window) = self.surfaces.get(&id).and_then(|s| s.window()) else {
            return;
        };
        if window.minimized == minimized {
            if !minimized {
                self.choose(id);
            }
            return;
        }
        if minimized {
            self.leave_ghost(id);
        }
        self.damage_surface(id);
        let (now, motion) = (self.now, self.motion);
        if let Some(surface) = self.surfaces.get_mut(&id) {
            if !minimized {
                surface.appear(now, motion);
            }
            if let Some(window) = surface.window_mut() {
                window.minimized = minimized;
            }
        }
        self.damage_surface(id);
        self.windows_changed = true;
        self.pointer.moved = true;
        self.pending = true;
        if minimized {
            // Below all others, so that it is the last one to come back.
            self.order.retain(|other| *other != id);
            self.order.insert(0, id);
            self.update_focus();
        } else {
            self.choose(id);
        }
    }

    pub fn maximize(&mut self, id: u64, maximized: bool) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        let placement = if maximized {
            Placement::Maximized
        } else {
            Placement::Free
        };
        self.set_placement(id, placement);
        Ok(())
    }

    pub fn close(&mut self, id: u64) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        self.ask_to_close(id);
        Ok(())
    }

    /// Asks the component, or ends a window whose component does not answer.
    pub(super) fn ask_to_close(&mut self, id: Id) {
        let deadline = self.now + CLOSE_LIMIT;
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return;
        };
        if let Some(window) = surface.window_mut() {
            match window.closing {
                Closing::Silent => return self.take_away(id),
                Closing::No => window.closing = Closing::Asked(deadline),
                Closing::Asked(_) => {}
            }
        }
        self.effects.push_back(Effect::Close(id));
    }

    fn take_away(&mut self, id: Id) {
        self.remove(id);
        self.effects.push_back(Effect::Gone(id));
    }

    pub fn discard(&mut self, id: u64) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        self.take_away(id);
        Ok(())
    }

    /// The component has done something, so it lives.
    pub(super) fn reacts(&mut self, id: Id) {
        let root = self.root(id);
        let Some(window) = self.surfaces.get_mut(&root).and_then(|s| s.window_mut()) else {
            return;
        };
        if core::mem::take(&mut window.closing) == Closing::Silent {
            self.damage_surface(root);
            self.windows_changed = true;
        }
    }

    /// Messages to the component do not arrive any more.
    pub fn is_deaf(&mut self, id: Id) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            // Told again with every picture until it arrives.
            surface.sent = None;
        }
        let root = self.root(id);
        self.fall_silent(root);
    }

    fn fall_silent(&mut self, id: Id) {
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return;
        };
        if core::mem::replace(&mut window.closing, Closing::Silent) != Closing::Silent {
            self.damage_surface(id);
            self.windows_changed = true;
            self.effects.push_back(Effect::Unresponsive(id));
        }
    }

    pub(super) fn closing_tick(&mut self) {
        let now = self.now;
        let silent = |id: &&Id| {
            let window = self.surfaces[*id].window();
            window.is_some_and(|w| matches!(w.closing, Closing::Asked(limit) if limit <= now))
        };
        for id in self
            .order
            .iter()
            .filter(silent)
            .copied()
            .collect::<Vec<_>>()
        {
            self.fall_silent(id);
        }
    }

    pub fn set_context(&mut self, context: u32) {
        if context == self.context {
            return;
        }
        for id in self.order.clone() {
            self.damage_surface(id);
        }
        self.context = context;
        for id in self.order.clone() {
            self.damage_surface(id);
        }
        self.windows_changed = true;
        self.pointer.moved = true;
        self.pending = true;
        self.focus_on(None);
    }

    pub fn move_to_context(&mut self, id: u64, context: u32) -> Result<(), ShellError> {
        let id = self.window_id(id)?;
        self.damage_surface(id);
        if let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) {
            window.context = context;
        }
        self.damage_surface(id);
        self.windows_changed = true;
        self.pointer.moved = true;
        self.pending = true;
        self.update_focus();
        Ok(())
    }

    /// The window of an instance goes to its place, or the next one that fits
    /// when it is made.
    pub fn place_window(&mut self, component: String, instance: u64, place: WindowPlace) {
        let known = self.order.iter().copied().find(|id| {
            let surface = &self.surfaces[id];
            let owner = &surface.owner;
            instance != 0
                && (owner.instance, &owner.component) == (instance, &component)
                && surface.window().is_some_and(|window| !window.placed)
        });
        if let Some(id) = known {
            return self.put(id, &place);
        }
        let now = self.now;
        self.expected.retain(|expected| expected.until > now);
        if self.expected.len() < EXPECTED {
            self.expected.push(Expected {
                component,
                instance,
                place,
                until: now + EXPECTED_LIMIT,
            });
        }
    }

    pub(super) fn take_expected(&mut self, owner: &Owner) -> Option<WindowPlace> {
        let now = self.now;
        self.expected.retain(|expected| expected.until > now);
        let fits = |expected: &Expected| {
            expected.component == owner.component
                && (expected.instance == 0 || expected.instance == owner.instance)
        };
        let at = self.expected.iter().position(fits)?;
        Some(self.expected.remove(at).place)
    }

    pub(super) fn put(&mut self, id: Id, place: &WindowPlace) {
        self.damage_surface(id);
        let was_shown = self.is_shown(id);
        let frame = from_contract(&place.frame);
        // A window that filled the desktop has another size when it leaves it.
        let free = (!frame.is_empty() && !place.maximized).then(|| self.reachable(frame));
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return;
        };
        window.placed = true;
        window.context = place.context;
        window.minimized = place.minimized;
        if let Some(free) = free {
            window.free = free;
        }
        let placement = match place.maximized && !window.dialog {
            true => Placement::Maximized,
            false => Placement::Free,
        };
        if place.minimized {
            self.order.retain(|other| *other != id);
            self.order.insert(0, id);
        }
        if let Some(target) = self.place(id, placement) {
            self.retarget(id, target, placement, None);
        }
        self.damage_surface(id);
        self.windows_changed = true;
        self.pointer.moved = true;
        self.pending = true;
        if was_shown != self.is_shown(id) {
            self.update_focus();
        }
        // Before the component has asked, it learns this with the answer.
        if self.surfaces[&id].sent.is_some() {
            self.tell_state(id);
        }
    }

    fn layer_id(&self, id: u32) -> Result<Id, ShellError> {
        self.layers
            .contains(&id)
            .then_some(id)
            .ok_or(ShellError::NoSuchWindow)
    }

    pub fn set_layer_visible(&mut self, id: u32, visible: bool) -> Result<(), ShellError> {
        let id = self.layer_id(id)?;
        let (now, motion) = (self.now, self.motion);
        let is_visible = self.surfaces[&id].layer().is_some_and(|l| l.visible);
        if visible == is_visible {
            return Ok(());
        }
        if !visible {
            self.leave_ghost(id);
            self.damage_surface(id);
        }
        let Some(surface) = self.surfaces.get_mut(&id) else {
            return Ok(());
        };
        if visible && surface.floats() {
            surface.appear(now, motion);
        }
        let mut overlay = false;
        if let Kind::Layer(info) = &mut surface.kind {
            info.visible = visible;
            overlay = info.layer == Layer::Overlay;
        }
        if overlay {
            self.overlays.retain(|other| *other != id);
            if visible {
                self.overlays.push(id);
            }
        }
        self.damage_surface(id);
        self.arrange();
        self.pointer.moved = true;
        self.pending = true;
        self.update_focus();
        if visible && overlay {
            self.keys_arrive();
        }
        Ok(())
    }

    pub fn resize_layer(&mut self, id: u32, size: Size) -> Result<(), ShellError> {
        let id = self.layer_id(id)?;
        let (layer, edge) = match self.surfaces[&id].layer() {
            Some(info) => (info.layer, info.edge),
            None => return Err(ShellError::NoSuchWindow),
        };
        let size = self
            .layer_size(layer, edge, size)
            .ok_or(ShellError::BadSize)?;
        if let Some(Kind::Layer(info)) = self.surfaces.get_mut(&id).map(|s| &mut s.kind) {
            info.size = size;
        }
        self.arrange();
        Ok(())
    }

    // ---- settings ---------------------------------------------------------

    pub fn set_theme(&mut self, theme: Theme) {
        self.dark = theme == Theme::Dark;
        self.damage_all();
    }

    pub fn set_motion(&mut self, motion: bool) {
        self.motion = motion;
        self.pending = true;
    }

    pub fn set_key_repeat(&mut self, delay: u32, rate: u32) -> Result<(), ShellError> {
        if !(100..=5000).contains(&delay) || !(1..=100).contains(&rate) {
            return Err(ShellError::BadSize);
        }
        self.keys.repeat_delay = Duration::from_millis(delay.into());
        self.keys.repeat_period = Duration::from_secs(1) / rate;
        Ok(())
    }

    /// Least delay before a key repeats, whatever the user has set. For
    /// machines that scripts type into.
    pub fn set_key_repeat_floor(&mut self, delay: u32) {
        self.keys.repeat_floor = Duration::from_millis(delay.into());
    }

    /// Unknown layouts are replaced by the one for the language, then the
    /// present one stays.
    pub fn set_locale(&mut self, locale: &str, keymap: &str) {
        let valid = |c: char| c.is_ascii_alphanumeric() || c == '-';
        if (2..=35).contains(&locale.len()) && locale.chars().all(valid) {
            self.language = locale.into();
            self.locale = Locale::from_tag(locale);
        }
        if let Some(layout) = Layout::named(keymap).or_else(|| Layout::named(locale)) {
            self.keys.keyboard.set_layout(layout);
        }
        self.damage_all();
    }

    pub fn set_scale(&mut self, percent: u32) -> Result<(), ShellError> {
        if !(100..=300).contains(&percent) {
            return Err(ShellError::BadSize);
        }
        let (old, area) = (self.scale(), self.area);
        if percent == old {
            return Ok(());
        }
        self.metrics = Metrics::new(Scale::new(percent));
        self.arrange();
        for id in self.order.clone() {
            let (origin, metrics) = (self.area, self.metrics);
            let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
                continue;
            };
            let least = metrics.smallest(window.min);
            let free = window.free;
            let known = window.cramped.filter(|cramped| cramped.fitted == free);
            let (wished, from) = match known {
                Some(cramped) => (cramped.wished, cramped.percent),
                None => (free.translate(-area.x, -area.y), old),
            };
            // To the nearest pixel, so that nothing is lost on the way back.
            let scaled = |length: i32| {
                let length = i64::from(length) * i64::from(percent);
                (length + i64::from(from / 2)).div_euclid(i64::from(from)) as i32
            };
            let content = Metrics::new(Scale::new(from)).content(wished, false);
            let (width, height) = metrics.frame_size((scaled(content.w), scaled(content.h)), false);
            let same = Rect::new(
                origin.x + scaled(wished.x),
                origin.y + scaled(wished.y),
                width.max(least.0),
                height.max(least.1),
            );
            // What was on the screen completely stays there.
            window.free = match known.is_some() || area.contains_rect(&free) {
                true => {
                    let (w, h) = (
                        same.w.min(origin.w).max(least.0),
                        same.h.min(origin.h).max(least.1),
                    );
                    let x = same.x.min(origin.right() - w).max(origin.x);
                    let y = same.y.min(origin.bottom() - h).max(origin.y);
                    Rect::new(x, y, w, h)
                }
                false => same,
            };
            window.cramped = (window.free != same).then_some(super::surface::Cramped {
                fitted: window.free,
                wished,
                percent: from,
            });
            let placement = window.placement;
            if let Some(target) = self.place(id, placement) {
                self.retarget(id, target, placement, None);
            }
        }
        self.pointer.moved = true;
        self.damage_all();
        Ok(())
    }

    // ---- requests of components -------------------------------------------

    fn change_window(&mut self, id: Id, change: impl FnOnce(&mut super::Window)) {
        self.reacts(id);
        let Some(window) = self.surfaces.get_mut(&id).and_then(|s| s.window_mut()) else {
            return;
        };
        change(window);
        self.pending = true;
    }

    pub fn set_title(&mut self, id: Id, title: &str) {
        self.change_window(id, |window| window.title = decor::one_line(title));
        self.windows_changed = true;
    }

    pub fn set_subtitle(&mut self, id: Id, text: &str) {
        self.change_window(id, |window| window.subtitle = decor::one_line(text));
    }

    pub fn set_object(&mut self, id: Id, object: Option<ObjectId>, icon: &str) {
        self.change_window(id, |window| {
            window.object = object;
            window.icon = Icon::named(icon);
        });
        self.windows_changed = true;
    }

    pub fn set_cursor(&mut self, id: Id, shape: CursorShape) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.cursor = shape;
            self.pending = true;
        }
    }

    /// Whether the user has done something in the windows of the same
    /// connection since `limit`.
    fn has_gesture(&self, id: Id, paste: bool) -> bool {
        let limit = if paste { PASTE_LIMIT } else { COPY_LIMIT };
        let Some(connection) = self.surfaces.get(&id).map(|s| s.owner.connection) else {
            return false;
        };
        self.surfaces
            .values()
            .filter(|surface| surface.owner.connection == connection)
            .filter_map(|surface| match paste {
                true => surface.gesture.paste,
                false => surface.gesture.any,
            })
            .any(|time| self.now.saturating_sub(time) <= limit)
    }

    /// Replaces the clipboard. Only right after a key or click in a window of
    /// this component; false otherwise.
    pub fn copy(&mut self, id: Id, text: Rc<str>) -> bool {
        self.reacts(id);
        let allowed = self.has_gesture(id, false);
        if allowed {
            self.clipboard = Some(text);
        }
        allowed
    }

    /// The clipboard, once for each time the user has pasted.
    pub fn paste(&mut self, id: Id) -> Option<Rc<str>> {
        self.reacts(id);
        if !self.has_gesture(id, true) {
            return None;
        }
        let connection = self.surfaces.get(&id)?.owner.connection;
        for surface in self.surfaces.values_mut() {
            if surface.owner.connection == connection {
                surface.gesture.paste = None;
            }
        }
        self.clipboard.clone()
    }
}

/// Place of a layer that reserves no room.
fn place_layer(area: Rect, edge: Edge, (width, height): (i32, i32)) -> Rect {
    let (width, height) = (width.min(area.w), height.min(area.h));
    let (rest_x, rest_y) = (area.w - width, area.h - height);
    let (x, y) = match edge {
        Edge::Fill => return area,
        Edge::Center => (rest_x / 2, rest_y / 3),
        Edge::Top => (rest_x / 2, 0),
        Edge::Bottom => (rest_x / 2, rest_y),
        Edge::Left => (0, rest_y / 2),
        Edge::Right => (rest_x, rest_y / 2),
    };
    Rect::new(area.x + x, area.y + y, width, height)
}

/// Cuts off what lies further away than any display is wide, so that later
/// sums cannot overflow.
pub fn from_contract(rect: &common::Rect) -> Rect {
    const FAR: i64 = 1 << 29;
    let edges = |start: i32, length: u32| {
        let start = i64::from(start);
        let end = start + i64::from(length);
        (start.clamp(-FAR, FAR) as i32, end.clamp(-FAR, FAR) as i32)
    };
    let (left, right) = edges(rect.x, rect.width);
    let (top, bottom) = edges(rect.y, rect.height);
    Rect::from_edges(left, top, right, bottom)
}

pub fn to_contract(rect: &Rect) -> common::Rect {
    common::Rect {
        x: rect.x,
        y: rect.y,
        width: rect.w.max(0) as u32,
        height: rect.h.max(0) as u32,
    }
}
