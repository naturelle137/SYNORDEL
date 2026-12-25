//! Pointer: what is below it, moving and resizing windows, clicks.

use synordel_contracts::compositor::CursorShape;
use synordel_contracts::compositor::shell_control::Layer;
use synordel_contracts::compositor::surface::{PointerEvent, PointerKind};
use synordel_contracts::input::sink::Button as Pressed;
use synordel_gfx::Rect;
use synordel_rt::time::Duration;

use super::decor::Button;
use super::snap::{Placement, zone};
use super::surface::{Edges, Id, Kind};
use super::{Desktop, Effect};

/// Two presses are a double click within this time and distance (logical).
const CLICK_TIME: Duration = Duration::from_millis(400);
const CLICK_DISTANCE: i32 = 4;
/// A window moves after this distance, so that a click does not shift it.
const DRAG_DISTANCE: i32 = 4;
/// Distance to the edge of the desktop where a window snaps.
const SNAP_REACH: i32 = 6;
const SNAP_CORNER: i32 = 96;
/// Units of the remainder of relative movement.
const FRACTION: i64 = 256;

/// What is at a position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hit {
    Nothing,
    /// Picture of a surface.
    Surface(Id),
    Title(Id),
    Button(Id, Button),
    Border(Id, Edges),
}

#[derive(Clone, Copy, Debug)]
enum Action {
    None,
    /// The surface gets everything until all buttons are released.
    Surface(Id),
    /// Until then nobody gets anything.
    Swallow,
    Move {
        window: Id,
        /// Where it began.
        from: (i32, i32),
        /// From the corner of the frame to the pointer.
        grip: (i32, i32),
        moving: bool,
        zone: Option<Placement>,
        /// Free frame before, to return to after snapping.
        before: Rect,
    },
    Resize {
        window: Id,
        from: (i32, i32),
        start: Rect,
        edges: Edges,
    },
    Button(Id, Button),
}

#[derive(Clone, Copy, Debug)]
struct Click {
    time: Duration,
    position: (i32, i32),
    button: u32,
    hit: Hit,
    count: u32,
}

pub(super) struct Pointer {
    pub x: i32,
    pub y: i32,
    rest: (i64, i64),
    /// There is a device: nothing has moved before the first event.
    pub present: bool,
    buttons: u32,
    /// The surface that knows that the pointer is inside.
    inside: Option<Id>,
    /// Button of a decoration below the pointer.
    over: Hit,
    action: Action,
    click: Option<Click>,
    /// Something has changed below the pointer.
    pub moved: bool,
}

impl Pointer {
    pub fn new(x: i32, y: i32) -> Pointer {
        Pointer {
            x,
            y,
            rest: (0, 0),
            present: false,
            buttons: 0,
            inside: None,
            over: Hit::Nothing,
            action: Action::None,
            click: None,
            moved: false,
        }
    }
}

impl Desktop {
    /// `x`, `y` as in `synordel.input.Sink`: 0..=65535 over the whole desktop.
    pub fn pointer_absolute(&mut self, x: u32, y: u32) {
        let at =
            |value: u32, size: i32| (u64::from(value.min(0xffff)) * size as u64 / 0x1_0000) as i32;
        self.pointer.rest = (0, 0);
        self.move_pointer(at(x, self.size.0), at(y, self.size.1));
    }

    /// Counts of a mouse. Quick movements go further.
    pub fn pointer_relative(&mut self, dx: i32, dy: i32) {
        let (dx, dy) = (dx.clamp(-4096, 4096), dy.clamp(-4096, 4096));
        let speed = i64::from(dx.abs().max(dy.abs()));
        // 1 up to 4 counts per report, then more, 2.5 at most.
        let gain = FRACTION + ((speed - 4).max(0) * 24).min(FRACTION * 3 / 2);
        let scale = i64::from(self.scale());
        let step = |delta: i32, rest: &mut i64| {
            let distance = i64::from(delta) * gain * scale / 100 + *rest;
            let whole = distance.div_euclid(FRACTION);
            *rest = distance.rem_euclid(FRACTION);
            whole as i32
        };
        let mut rest = self.pointer.rest;
        let to = (
            self.pointer.x.saturating_add(step(dx, &mut rest.0)),
            self.pointer.y.saturating_add(step(dy, &mut rest.1)),
        );
        self.pointer.rest = rest;
        self.move_pointer(to.0, to.1);
    }

    fn move_pointer(&mut self, x: i32, y: i32) {
        let x = x.clamp(0, self.size.0 - 1);
        let y = y.clamp(0, self.size.1 - 1);
        let first = !core::mem::replace(&mut self.pointer.present, true);
        if (x, y) == (self.pointer.x, self.pointer.y) && !first {
            return;
        }
        (self.pointer.x, self.pointer.y) = (x, y);
        self.pending = true;
        match self.pointer.action {
            Action::Surface(id) => self.send_pointer(id, PointerKind::Move, 0, 0, (0, 0)),
            Action::Swallow => {}
            Action::Move { .. } => self.drag_window(),
            Action::Resize {
                window,
                from,
                start,
                edges,
            } => {
                let target = self.resized(window, start, edges, (x - from.0, y - from.1));
                self.retarget(window, target, Placement::Free, Some(edges));
            }
            Action::None | Action::Button(..) => {
                self.look_below();
                if let (Action::None, Hit::Surface(id)) = (self.pointer.action, self.pointer.over) {
                    self.send_pointer(id, PointerKind::Move, 0, 0, (0, 0));
                }
            }
        }
    }

    pub(super) fn pointer_clamp(&mut self) {
        self.pointer.x = self.pointer.x.clamp(0, self.size.0 - 1);
        self.pointer.y = self.pointer.y.clamp(0, self.size.1 - 1);
        self.pointer.moved = true;
    }

    /// Finds out what is below the pointer now.
    pub(super) fn look_below(&mut self) {
        self.pointer.moved = false;
        let hit = if self.pointer.present {
            self.hit(self.pointer.x, self.pointer.y)
        } else {
            Hit::Nothing
        };
        let before = core::mem::replace(&mut self.pointer.over, hit);
        // Title bars mark the button below the pointer.
        self.pending |= before != hit;
        // While a surface has hold of the pointer, it stays inside for it.
        if matches!(self.pointer.action, Action::Surface(_)) {
            return;
        }
        let inside = match hit {
            Hit::Surface(id) if !matches!(self.pointer.action, Action::Swallow) => Some(id),
            _ => None,
        };
        if inside != self.pointer.inside {
            if let Some(id) = self.pointer.inside {
                self.send_pointer(id, PointerKind::Leave, 0, 0, (0, 0));
            }
            self.pointer.inside = inside;
            if let Some(id) = inside {
                self.send_pointer(id, PointerKind::Enter, 0, 0, (0, 0));
            }
        }
    }

    /// The topmost thing at a position.
    pub(super) fn hit(&self, x: i32, y: i32) -> Hit {
        let metrics = &self.metrics;
        for id in self.stack().into_iter().rev() {
            let surface = &self.surfaces[&id];
            // The pointer reaches what lies below.
            if surface.is_layer(Layer::Display) {
                continue;
            }
            let Kind::Window(window) = &surface.kind else {
                if self.content(id).is_some_and(|rect| rect.contains(x, y)) {
                    return Hit::Surface(id);
                }
                continue;
            };
            let frame = window.frame;
            let resizable = !window.dialog && !window.frame_maximized;
            if frame.contains(x, y) {
                let line = metrics.line;
                let edge = !frame.inset(line).contains(x, y);
                if resizable && edge {
                    return Hit::Border(id, edges(frame, x, y, line, metrics.corner));
                }
                if self.content(id).is_some_and(|rect| rect.contains(x, y)) {
                    return Hit::Surface(id);
                }
                return match self.button_at(window, x, y) {
                    Some(button) => Hit::Button(id, button),
                    None if y < frame.y + metrics.bar => Hit::Title(id),
                    // The line around a dialog
                    None => Hit::Nothing,
                };
            }
            if resizable && frame.inset(-metrics.reach).contains(x, y) {
                return Hit::Border(id, edges(frame, x, y, 0, metrics.corner));
            }
        }
        Hit::Nothing
    }

    fn send_pointer(
        &mut self,
        id: Id,
        kind: PointerKind,
        button: u32,
        clicks: u32,
        wheel: (i32, i32),
    ) {
        let Some(content) = self.content(id) else {
            return;
        };
        let event = PointerEvent {
            kind,
            x: self.pointer.x - content.x,
            y: self.pointer.y - content.y,
            button,
            clicks,
            wheel_x: wheel.0,
            wheel_y: wheel.1,
        };
        self.effects.push_back(Effect::Pointer(id, event));
    }

    pub fn wheel(&mut self, vertical: i32, horizontal: i32) {
        self.look_below();
        let id = match self.pointer.action {
            Action::Surface(id) => id,
            Action::None => match self.pointer.over {
                Hit::Surface(id) => id,
                _ => return,
            },
            _ => return,
        };
        self.send_pointer(id, PointerKind::Wheel, 0, 0, (horizontal, vertical));
    }

    pub fn button(&mut self, button: Pressed, down: bool) {
        self.pointer.present = true;
        let number = button as u32;
        let bit = 1 << number;
        if (self.pointer.buttons & bit != 0) == down {
            return;
        }
        self.pointer.buttons ^= bit;
        self.pending = true;
        if down {
            self.button_down(number);
        } else {
            self.button_up(number);
        }
    }

    fn button_down(&mut self, button: u32) {
        self.end_placing();
        self.stop_typing();
        // Further buttons belong to what the first one has begun.
        match self.pointer.action {
            Action::None => {}
            Action::Surface(id) => {
                let clicks = self.count_click(button, Hit::Surface(id));
                return self.send_pointer(id, PointerKind::Down, button, clicks, (0, 0));
            }
            _ => return,
        }
        self.look_below();
        let hit = self.pointer.over;
        let clicks = self.count_click(button, hit);
        if self.click_beside(hit) {
            self.pointer.action = Action::Swallow;
            self.look_below();
            return;
        }
        let position = (self.pointer.x, self.pointer.y);
        let left = button == Pressed::Left as u32;
        self.pointer.action = Action::Swallow;
        match hit {
            Hit::Nothing => {}
            Hit::Surface(id) => {
                let root = self.root(id);
                let surface = &self.surfaces[&root];
                if surface.window().is_some() || surface.is_layer(Layer::Background) {
                    self.choose(root);
                }
                self.pointer.action = Action::Surface(id);
                self.touch(id);
                self.send_pointer(id, PointerKind::Down, button, clicks, (0, 0));
            }
            Hit::Title(id) => {
                self.choose(id);
                if !left {
                    return;
                }
                if clicks == 2 {
                    self.toggle_maximized(id);
                    return;
                }
                let Some(window) = self.surfaces[&id].window() else {
                    return;
                };
                self.pointer.action = Action::Move {
                    window: id,
                    from: position,
                    grip: (position.0 - window.frame.x, position.1 - window.frame.y),
                    moving: false,
                    zone: None,
                    before: window.free,
                };
            }
            Hit::Button(id, which) => {
                self.choose(id);
                if left {
                    self.pointer.action = Action::Button(id, which);
                }
            }
            Hit::Border(id, edges) => {
                self.choose(id);
                if !left {
                    return;
                }
                let Some(window) = self.surfaces[&id].window() else {
                    return;
                };
                self.pointer.action = Action::Resize {
                    window: id,
                    from: position,
                    start: window.frame,
                    edges,
                };
            }
        }
    }

    /// A press beside open popups or an overlay closes them. True if nobody
    /// else gets it.
    fn click_beside(&mut self, hit: Hit) -> bool {
        let target = match hit {
            Hit::Surface(id) => Some(id),
            _ => None,
        };
        // Popups that do not contain the target.
        let mut chain = alloc::vec::Vec::new();
        let mut at = target;
        while let Some(id) = at {
            chain.push(id);
            at = match &self.surfaces[&id].kind {
                Kind::Popup(popup) => Some(popup.parent),
                _ => None,
            };
        }
        for id in self.popups.iter().filter(|id| !chain.contains(id)) {
            self.effects.push_back(Effect::Close(*id));
        }
        let Some(overlay) = self.overlays.last().copied() else {
            return false;
        };
        if chain.contains(&overlay) {
            return false;
        }
        self.effects.push_back(Effect::Close(overlay));
        true
    }

    /// The user has clicked in the surface, which permits copy and paste.
    fn touch(&mut self, id: Id) {
        let now = self.now;
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.gesture.any = Some(now);
            surface.gesture.paste = Some(now);
        }
    }

    fn count_click(&mut self, button: u32, hit: Hit) -> u32 {
        let position = (self.pointer.x, self.pointer.y);
        let near = self.metrics.px(CLICK_DISTANCE);
        let count = match self.pointer.click {
            Some(last)
                if last.button == button
                    && last.hit == hit
                    && self.now.saturating_sub(last.time) <= CLICK_TIME
                    && (last.position.0 - position.0).abs() <= near
                    && (last.position.1 - position.1).abs() <= near =>
            {
                last.count + 1
            }
            _ => 1,
        };
        self.pointer.click = Some(Click {
            time: self.now,
            position,
            button,
            hit,
            count,
        });
        count
    }

    fn button_up(&mut self, button: u32) {
        let released = self.pointer.buttons == 0;
        match self.pointer.action {
            Action::Surface(id) => {
                let clicks = match self.pointer.click {
                    Some(click) if click.button == button => click.count,
                    _ => 1,
                };
                self.touch(id);
                self.send_pointer(id, PointerKind::Up, button, clicks, (0, 0));
            }
            Action::Move {
                window,
                moving: true,
                zone: Some(place),
                before,
                ..
            } if released => {
                self.pointer.action = Action::None;
                if let Some(window) = self.surfaces.get_mut(&window).and_then(|s| s.window_mut()) {
                    window.free = before;
                }
                self.set_placement(window, place);
            }
            Action::Button(id, which) if released => {
                self.pointer.action = Action::None;
                if self.hit(self.pointer.x, self.pointer.y) == Hit::Button(id, which) {
                    match which {
                        Button::Minimize => self.set_minimized(id, true),
                        Button::Maximize => self.toggle_maximized(id),
                        Button::Close => self.ask_to_close(id),
                    }
                }
            }
            _ => {}
        }
        if released {
            // Its frame is another one now.
            self.windows_changed |= matches!(
                self.pointer.action,
                Action::Move { moving: true, .. } | Action::Resize { .. }
            );
            self.pointer.action = Action::None;
            self.look_below();
        }
    }

    fn toggle_maximized(&mut self, id: Id) {
        let Some(window) = self.surfaces.get(&id).and_then(|s| s.window()) else {
            return;
        };
        let placement = match window.placement {
            Placement::Maximized => Placement::Free,
            _ => Placement::Maximized,
        };
        self.set_placement(id, placement);
    }

    /// Follows the pointer with the window it holds.
    fn drag_window(&mut self) {
        let (x, y) = (self.pointer.x, self.pointer.y);
        let Action::Move {
            window: id,
            from,
            moving,
            ..
        } = self.pointer.action
        else {
            return;
        };
        let metrics = self.metrics;
        let least = metrics.px(DRAG_DISTANCE);
        if !moving && (x - from.0).abs().max((y - from.1).abs()) < least {
            return;
        }
        let Some(window) = self.surfaces.get(&id).and_then(|s| s.window()) else {
            return;
        };
        let (reach, corner) = (metrics.px(SNAP_REACH), metrics.px(SNAP_CORNER));
        let next_zone = zone(self.area, x, y, reach, corner).filter(|_| !window.dialog);
        let free = window.free;
        // It gets its own size again and stays below the pointer.
        let shrink = (window.placement != Placement::Free).then_some(window.frame.w.max(1));
        let Action::Move {
            grip, moving, zone, ..
        } = &mut self.pointer.action
        else {
            return;
        };
        if let Some(width) = shrink {
            grip.0 = (i64::from(grip.0) * i64::from(free.w) / i64::from(width)) as i32;
        }
        (*moving, *zone) = (true, next_zone);
        let corner = (x - grip.0, y - grip.1);
        let target = self.reachable(Rect::new(corner.0, corner.1, free.w, free.h));
        self.retarget(id, target, Placement::Free, None);
    }

    pub(super) fn place_rect(&self, placement: Placement) -> Rect {
        match placement {
            Placement::Free => Rect::EMPTY,
            Placement::Maximized => self.area,
            Placement::Snapped(snap) => snap.frame(self.area),
        }
    }

    /// The window that is being moved and where it will be when the user lets
    /// go of it now.
    pub(super) fn preview(&self) -> Option<(Id, Rect)> {
        match self.pointer.action {
            Action::Move {
                window,
                moving: true,
                zone: Some(zone),
                ..
            } if self.is_shown(window) => Some((window, self.place_rect(zone))),
            _ => None,
        }
    }

    /// Damages the place for a dragged window if that is another one now.
    pub(super) fn refresh_place(&mut self) {
        let next = self.preview().map(|(_, rect)| rect);
        if next != self.place {
            for rect in [self.place, next].into_iter().flatten() {
                self.add_damage(rect);
            }
            self.place = next;
        }
    }

    /// `start` with the edges moved, not smaller than the window permits.
    pub(super) fn resized(&self, id: Id, start: Rect, edges: Edges, (dx, dy): (i32, i32)) -> Rect {
        let min = self.surfaces[&id].window().map_or((1, 1), |w| w.min);
        let (least, area) = (self.metrics.smallest(min), self.area);
        let (mut left, mut top) = (start.x, start.y);
        let (mut right, mut bottom) = (start.right(), start.bottom());
        let (most_w, most_h) = (area.w.max(least.0), area.h.max(least.1));
        if edges.left {
            left = (left + dx).clamp(right - most_w, right - least.0);
        }
        if edges.right {
            right = (right + dx).clamp(left + least.0, left + most_w);
        }
        if edges.top {
            // The title bar stays below the bars of the desktop.
            let highest = area.y.max(bottom - most_h).min(bottom - least.1);
            top = (top + dy).clamp(highest, bottom - least.1);
        }
        if edges.bottom {
            bottom = (bottom + dy).clamp(top + least.1, top + most_h);
        }
        Rect::from_edges(left, top, right, bottom)
    }

    /// Which button of a title bar is held or below the pointer.
    pub(super) fn button_state(&self, id: Id) -> (Option<Button>, bool) {
        match (self.pointer.action, self.pointer.over) {
            (Action::Button(window, held), Hit::Button(over, button))
                if window == id && over == id && held == button =>
            {
                (Some(held), true)
            }
            // While one is held, others do not react.
            (Action::Button(..), _) => (None, false),
            (Action::None, Hit::Button(over, button)) if over == id => (Some(button), false),
            _ => (None, false),
        }
    }

    pub(super) fn cursor_shape(&self) -> CursorShape {
        let edge = |edges: Edges| match edges {
            Edges {
                left: true,
                top: true,
                ..
            }
            | Edges {
                right: true,
                bottom: true,
                ..
            } => CursorShape::ResizeDiagonalDown,
            Edges {
                right: true,
                top: true,
                ..
            }
            | Edges {
                left: true,
                bottom: true,
                ..
            } => CursorShape::ResizeDiagonalUp,
            Edges { left: true, .. } | Edges { right: true, .. } => CursorShape::ResizeHorizontal,
            _ => CursorShape::ResizeVertical,
        };
        let of = |id: Id| {
            self.surfaces
                .get(&id)
                .map_or(CursorShape::Default, |surface| surface.cursor)
        };
        if self.is_placing().is_some() {
            return CursorShape::Move;
        }
        match self.pointer.action {
            Action::Surface(id) => of(id),
            Action::Move { moving: true, .. } => CursorShape::Move,
            Action::Resize { edges, .. } => edge(edges),
            Action::None => match self.pointer.over {
                Hit::Surface(id) => of(id),
                Hit::Border(_, edges) => edge(edges),
                _ => CursorShape::Default,
            },
            _ => CursorShape::Default,
        }
    }

    /// The surface is gone.
    pub(super) fn pointer_forget(&mut self, id: Id) {
        let pointer = &mut self.pointer;
        if pointer.inside == Some(id) {
            pointer.inside = None;
        }
        let affected = match pointer.action {
            Action::Surface(other) | Action::Button(other, _) => other == id,
            Action::Move { window, .. } | Action::Resize { window, .. } => window == id,
            Action::None | Action::Swallow => false,
        };
        if affected {
            self.pointer.action = Action::Swallow;
        }
        let pointer = &mut self.pointer;
        if matches!(pointer.over, Hit::Surface(o) | Hit::Title(o) | Hit::Button(o, _) | Hit::Border(o, _) if o == id)
        {
            pointer.over = Hit::Nothing;
        }
        pointer.moved = true;
    }
}

/// Edges a position at the border of `frame` belongs to. `inside`: width of
/// the border inside of the frame.
fn edges(frame: Rect, x: i32, y: i32, inside: i32, corner: i32) -> Edges {
    let mut edges = Edges {
        left: x < frame.x + inside,
        right: x >= frame.right() - inside,
        top: y < frame.y + inside,
        bottom: y >= frame.bottom() - inside,
    };
    if edges.left || edges.right {
        edges.top |= y < frame.y + corner;
        edges.bottom |= y >= frame.bottom() - corner;
    }
    if edges.top || edges.bottom {
        edges.left |= x < frame.x + corner;
        edges.right |= x >= frame.right() - corner;
    }
    // A frame smaller than two corners.
    edges.right &= !edges.left;
    edges.bottom &= !edges.top;
    edges
}
