//! Puts the picture together: only damaged areas, and in them only what is
//! not covered.

use alloc::vec::Vec;

use synordel_contracts::compositor::CursorShape;
use synordel_contracts::compositor::shell_control::Layer;
use synordel_gfx::{Canvas, Chamfer, Image, Rect, Region};
use synordel_rt::time::Duration;
use synordel_ui::Tone;
use synordel_ui::motion::Motion;

use super::surface::{Id, Kind};
use super::{Desktop, Effect};

/// Picture of something that has gone and fades out.
pub struct Ghost {
    image: Image,
    rect: Rect,
    fade: Motion,
    /// Above windows only, or above everything.
    above_all: bool,
}

#[derive(Clone, Copy, Debug)]
enum Item {
    Surface(Id),
    /// Index in `ghosts`.
    Ghost(usize),
    Preview,
    Cursor(CursorShape),
}

/// An item with the area it can change.
struct Layered {
    item: Item,
    rect: Rect,
    /// Parts that hide everything below.
    opaque: [Rect; 2],
    opacity: u8,
}

impl Desktop {
    /// Whether [`Desktop::frame`] has something to do.
    pub fn wants_frame(&self) -> bool {
        self.pending
            || self.windows_changed
            || self.pointer.moved
            || !self.damage.is_empty()
            || !self.ghosts.is_empty()
            || self.surfaces.values().any(|surface| surface.fading)
    }

    /// Brings everything up to date for the next picture and returns what of
    /// it has changed. The caller then calls [`Desktop::render`] with it.
    pub fn frame(&mut self) -> Region {
        self.pending = false;
        if core::mem::take(&mut self.windows_changed) {
            self.effects.push_back(Effect::Windows);
        }
        if self.pointer.moved {
            self.look_below();
        }
        for id in self.surfaces.keys().copied().collect::<Vec<_>>() {
            self.tell_state(id);
        }
        if !self.started {
            self.damage.clear();
            return Region::new();
        }
        self.refresh_bars();
        self.refresh_place();
        self.advance();
        self.move_cursor();
        core::mem::take(&mut self.damage)
    }

    /// Next step of everything that fades.
    fn advance(&mut self) {
        let now = self.now;
        for id in self.surfaces.keys().copied().collect::<Vec<_>>() {
            if self.surfaces[&id].fading {
                self.damage_surface(id);
                if let Some(surface) = self.surfaces.get_mut(&id) {
                    surface.fading = surface.fade.is_moving(now);
                }
            }
        }
        for index in 0..self.ghosts.len() {
            self.add_damage(self.ghosts[index].rect);
        }
        self.ghosts.retain(|ghost| ghost.fade.is_moving(now));
    }

    fn move_cursor(&mut self) {
        let shape = self.cursor_shape();
        let (x, y) = (self.pointer.x, self.pointer.y);
        let next = if self.pointer.present {
            let cursor = self.cursors.get(shape, self.metrics.scale);
            cursor.map(|cursor| (shape, cursor.rect(x, y)))
        } else {
            None
        };
        if next != self.cursor {
            for (_, rect) in [self.cursor, next].into_iter().flatten() {
                self.add_damage(rect);
            }
            self.cursor = next;
        }
    }

    /// Everything visible from bottom to top.
    fn items(&self, cursor: bool) -> Vec<Layered> {
        let preview = self.preview();
        let ghosts = |above_all: bool| {
            let own = move |(_, ghost): &(usize, &Ghost)| ghost.above_all == above_all;
            self.ghosts
                .iter()
                .enumerate()
                .filter(own)
                .map(|(index, ghost)| Layered {
                    item: Item::Ghost(index),
                    rect: ghost.rect,
                    opaque: [Rect::EMPTY; 2],
                    opacity: opacity(&ghost.fade, self.now),
                })
        };
        let mut items = Vec::new();
        let mut below = true;
        let mut leaving = true;
        for id in self.stack() {
            let surface = &self.surfaces[&id];
            let is_low = surface.window().is_some() || surface.is_layer(Layer::Background);
            if below && !is_low {
                below = false;
                items.extend(ghosts(false));
            }
            // What fades out does not cover a display.
            if leaving && surface.is_layer(Layer::Display) {
                leaving = false;
                items.extend(ghosts(true));
            }
            if let Some((window, rect)) = preview
                && window == id
            {
                items.push(Layered {
                    item: Item::Preview,
                    rect,
                    opaque: [Rect::EMPTY; 2],
                    opacity: 255,
                });
            }
            let Some(rect) = self.outline(id) else {
                continue;
            };
            let opacity = opacity(&surface.fade, self.now);
            let opaque = match &surface.kind {
                _ if opacity != 255 => [Rect::EMPTY; 2],
                Kind::Window(window) if !window.frame_maximized => {
                    let cut = self.metrics.cut.min(rect.w).min(rect.h);
                    [
                        Rect::from_edges(rect.x + cut, rect.y, rect.right(), rect.y + cut),
                        Rect::from_edges(rect.x, rect.y + cut, rect.right(), rect.bottom()),
                    ]
                }
                Kind::Window(_) => [rect, Rect::EMPTY],
                Kind::Layer(layer) if is_opaque(layer.layer) => [rect, Rect::EMPTY],
                _ => [Rect::EMPTY; 2],
            };
            items.push(Layered {
                item: Item::Surface(id),
                rect,
                opaque,
                opacity,
            });
        }
        if below {
            items.extend(ghosts(false));
        }
        if leaving {
            items.extend(ghosts(true));
        }
        if let Some((shape, rect)) = self.cursor.filter(|_| cursor) {
            items.push(Layered {
                item: Item::Cursor(shape),
                rect,
                opaque: [Rect::EMPTY; 2],
                opacity: 255,
            });
        }
        items
    }

    /// Draws the areas of `damage` into the picture of the whole screen.
    pub fn render(&mut self, canvas: &mut Canvas<'_>, damage: &Region) {
        self.draw_items(canvas, damage, true);
    }

    /// Draws everything except the cursor.
    pub fn draw_screenshot(&mut self, canvas: &mut Canvas<'_>) {
        let everything = Region::from(self.screen());
        self.draw_items(canvas, &everything, false);
    }

    fn draw_items(&mut self, canvas: &mut Canvas<'_>, damage: &Region, cursor: bool) {
        let mut rest = damage.clone();
        rest.intersect(&self.screen());
        // From top to bottom: what is left for each.
        let mut jobs: Vec<(Layered, Region)> = Vec::new();
        for item in self.items(cursor).into_iter().rev() {
            if rest.is_empty() {
                break;
            }
            let mut part = rest.clone();
            part.intersect(&item.rect);
            if part.is_empty() || item.opacity == 0 {
                continue;
            }
            for hidden in &item.opaque {
                rest.subtract(hidden);
            }
            jobs.push((item, part));
        }
        for (item, _) in &jobs {
            if let Item::Surface(id) = item.item {
                self.prepare_bar(id);
            }
        }
        let ground = self.theme().color(Tone::Canvas);
        for rect in rest.rects() {
            canvas.fill_rect(*rect, ground);
        }
        for (item, part) in jobs.iter().rev() {
            canvas.for_damage(part, |canvas| self.draw_item(canvas, item));
        }
    }

    fn draw_item(&self, canvas: &mut Canvas<'_>, item: &Layered) {
        match item.item {
            Item::Surface(id) => self.draw_surface(canvas, id, item.opacity),
            Item::Ghost(index) => {
                let ghost = &self.ghosts[index];
                let image = ghost.image.as_ref();
                canvas.draw_image(&image, ghost.rect.x, ghost.rect.y, item.opacity);
            }
            Item::Preview => {
                let theme = self.theme();
                let accent = theme.color(Tone::Accent);
                let rect = item.rect.inset(self.metrics.px(4));
                let shape = Chamfer::window(self.metrics.cut);
                canvas.fill_chamfer(rect, shape, accent.with_alpha(48));
                canvas.stroke_chamfer(rect, shape, 2 * self.metrics.line, accent);
            }
            Item::Cursor(shape) => {
                if let Some(cursor) = self.cursors.find(shape, self.metrics.scale) {
                    let image = cursor.image.as_ref();
                    canvas.draw_image(&image, item.rect.x, item.rect.y, 255);
                }
            }
        }
    }

    /// Draws a surface with its decoration at its place.
    fn draw_surface(&self, canvas: &mut Canvas<'_>, id: Id, opacity: u8) {
        let (Some(surface), Some(content)) = (self.surfaces.get(&id), self.content(id)) else {
            return;
        };
        let theme = self.theme();
        let faded = |color: synordel_gfx::Color| {
            color.with_alpha((u32::from(color.a) * u32::from(opacity) / 255) as u8)
        };
        let ground = match &surface.kind {
            Kind::Window(window) => {
                let (frame, line) = (window.frame, self.metrics.line);
                let bar = window.bar.image.as_ref();
                canvas.draw_image(&bar, frame.x, frame.y, opacity);
                if !window.frame_maximized {
                    let color = faded(self.line_color(id));
                    let height = frame.bottom() - content.y;
                    canvas.vline(frame.x, content.y, height, line, color);
                    canvas.vline(frame.right() - line, content.y, height, line, color);
                    canvas.hline(content.x, content.bottom(), content.w, line, color);
                }
                Some(Tone::Surface)
            }
            Kind::Layer(layer) => match layer.layer {
                Layer::Background => Some(Tone::Canvas),
                Layer::Panel => Some(Tone::Plane),
                Layer::Overlay | Layer::Notice | Layer::Display => None,
            },
            Kind::Popup(_) => None,
        };
        let image = surface
            .picture
            .image()
            .crop(Rect::new(0, 0, content.w, content.h));
        let picture = Rect::new(
            content.x,
            content.y,
            image.width() as i32,
            image.height() as i32,
        );
        match ground {
            Some(ground) => {
                // Everything here is opaque.
                if opacity == 255 {
                    canvas.copy_image(&image, picture.x, picture.y);
                } else {
                    canvas.draw_image(&image, picture.x, picture.y, opacity);
                }
                // A component that has not drawn the new size yet.
                let color = faded(theme.color(ground));
                let right = Rect::from_edges(
                    picture.right(),
                    content.y,
                    content.right(),
                    content.bottom(),
                );
                let below = Rect::from_edges(
                    content.x,
                    picture.bottom(),
                    picture.right(),
                    content.bottom(),
                );
                canvas.fill_rect(right, color);
                canvas.fill_rect(below, color);
            }
            None => canvas.draw_image(&image, picture.x, picture.y, opacity),
        }
    }

    /// Keeps the picture of something that disappears, so that it fades out.
    pub(super) fn leave_ghost(&mut self, id: Id) {
        if !self.motion || !self.started || !self.is_shown(id) {
            return;
        }
        let surface = &self.surfaces[&id];
        let above_all = match &surface.kind {
            Kind::Window(_) => false,
            Kind::Layer(layer) if !is_opaque(layer.layer) => true,
            _ => return,
        };
        let from = surface.fade.value(self.now);
        let Some(rect) = self.outline(id) else { return };
        let count = rect.w.max(0) as usize * rect.h.max(0) as usize;
        let mut pixels = Vec::new();
        if pixels.try_reserve_exact(count).is_err() {
            return;
        }
        pixels.resize(count, 0);
        let Some(mut image) = Image::from_pixels(rect.w as u32, rect.h as u32, pixels) else {
            return;
        };
        self.prepare_bar(id);
        let mut canvas = image.canvas();
        canvas.translate(-rect.x, -rect.y);
        self.draw_surface(&mut canvas, id, 255);
        let mut fade = Motion::at(from);
        fade.go(0.0, self.now, true);
        self.ghosts.push(Ghost {
            image,
            rect,
            fade,
            above_all,
        });
    }

    /// Picture of a window or layer, for a thumbnail. `None` before the first
    /// one.
    pub fn picture(&self, id: u64) -> Option<(&[u32], (i32, i32))> {
        let surface = self.surfaces.get(&Id::try_from(id).ok()?)?;
        surface.window()?;
        (!surface.picture.is_empty()).then(|| (surface.picture.pixels(), surface.picture.size()))
    }
}

/// Layers whose pictures count as opaque.
pub(super) fn is_opaque(layer: Layer) -> bool {
    matches!(layer, Layer::Background | Layer::Panel)
}

fn opacity(fade: &Motion, now: Duration) -> u8 {
    (fade.value(now) * 255.0 + 0.5) as u8
}
