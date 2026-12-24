//! The area with the picture: zoom around the pointer, moving, transparency.

use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;

use synordel_appkit::ui::gfx::{Image, Rect};
use synordel_appkit::ui::{
    Children, Cursor, Event, EventCx, Focus, Key, LayoutCx, Limits, PaintCx, Picture,
    PointerAction, PointerButton, Role, Semantics, Size, Tone, UpdateCx, Widget,
};

/// Device pixels per pixel at most.
const LARGEST: f32 = 32.0;
/// Up to this many pixels the scaled picture is kept as a whole.
const KEPT: i64 = 8 << 20;

/// What the user looks at. The application keeps it, because its buttons
/// change it, too.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Zoom {
    /// `None`: all of it fits, never larger than its pixels.
    pub scale: Option<f32>,
    /// Point of the picture in the middle of the area, from 0 to 1.
    pub center: Option<(f32, f32)>,
}

/// Size of a picture and of the area it is in, both in device pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub picture: (i32, i32),
    pub area: (i32, i32),
}

impl Frame {
    /// Scale that shows all of it.
    pub fn fitting(&self) -> f32 {
        let axis = |area: i32, own: i32| area as f32 / own.max(1) as f32;
        let both = axis(self.area.0, self.picture.0).min(axis(self.area.1, self.picture.1));
        both.min(1.0)
    }

    pub fn scale(&self, zoom: Zoom) -> f32 {
        zoom.scale.unwrap_or_else(|| self.fitting())
    }

    /// Where the whole picture lies relative to the area.
    fn place(&self, zoom: Zoom) -> Rect {
        let scale = self.scale(zoom);
        let center = zoom.center.unwrap_or((0.5, 0.5));
        let axis = |own: i32, area: i32, center: f32| {
            let size = libm::roundf(own as f32 * scale).max(1.0);
            let area = area as f32;
            let start = if size <= area {
                (area - size) / 2.0
            } else {
                // No empty space beside a picture that fills the area.
                (area / 2.0 - center * size).clamp(area - size, 0.0)
            };
            (libm::roundf(start) as i32, size as i32)
        };
        let (x, w) = axis(self.picture.0, self.area.0, center.0);
        let (y, h) = axis(self.picture.1, self.area.1, center.1);
        Rect::new(x, y, w, h)
    }

    pub fn moved(&self, zoom: Zoom, dx: i32, dy: i32) -> Zoom {
        let place = self.place(zoom);
        let axis = |start: i32, size: i32, area: i32, by: i32| {
            if size <= area {
                return 0.5;
            }
            let start = (start + by).min(0).max(area - size);
            (area as f32 / 2.0 - start as f32) / size as f32
        };
        Zoom {
            center: Some((
                axis(place.x, place.w, self.area.0, dx),
                axis(place.y, place.h, self.area.1, dy),
            )),
            ..zoom
        }
    }

    /// Another scale that keeps the point at `x`, `y` where it is.
    pub fn zoomed(&self, zoom: Zoom, factor: f32, (x, y): (i32, i32)) -> Zoom {
        let before = self.place(zoom);
        let old = self.scale(zoom);
        let scale = old * factor;
        if scale <= self.fitting() * 1.001 {
            return Zoom::default();
        }
        // Stops at the original size, where pixels are exact.
        let crosses = (old < 0.999 && scale > 1.0) || (old > 1.001 && scale < 1.0);
        let scale = if crosses { 1.0 } else { scale.min(LARGEST) };
        let share = |at: i32, start: i32, size: i32| (at - start) as f32 / size as f32;
        let new = Zoom {
            scale: Some(scale),
            center: None,
        };
        let after = self.place(new);
        let axis = |share: f32, area: i32, at: i32, size: i32| {
            share + (area as f32 / 2.0 - at as f32) / size as f32
        };
        let center = (
            axis(share(x, before.x, before.w), self.area.0, x, after.w),
            axis(share(y, before.y, before.h), self.area.1, y, after.h),
        );
        let new = Zoom {
            center: Some(center),
            ..new
        };
        self.moved(new, 0, 0)
    }

    /// Between all of it and the original size.
    pub fn toggled(&self, zoom: Zoom, at: (i32, i32)) -> Zoom {
        if zoom.scale.is_some() || self.fitting() >= 1.0 {
            return Zoom::default();
        }
        self.zoomed(zoom, 1.0 / self.fitting(), at)
    }

    pub fn middle(&self) -> (i32, i32) {
        (self.area.0 / 2, self.area.1 / 2)
    }
}

/// Shows `picture` as `zoom` says. The area reports a new zoom, and its size
/// when that has changed.
pub struct Canvas<M> {
    pub picture: Picture,
    pub label: String,
    /// Some pixels let the background through.
    pub transparent: bool,
    pub zoom: Zoom,
    pub on_zoom: fn(Zoom) -> M,
    /// The size of the area, for buttons outside.
    pub frame: Rc<core::cell::Cell<Frame>>,
}

#[derive(Default)]
pub struct CanvasState {
    grabbed: Option<(i32, i32)>,
    /// The picture in the size it was shown last: scaling is expensive.
    scaled: RefCell<Option<Picture>>,
}

impl<M> Canvas<M> {
    fn frame(&self, area: Size) -> Frame {
        Frame {
            picture: (self.picture.width() as i32, self.picture.height() as i32),
            area: (area.w, area.h),
        }
    }
}

impl<M: Clone + 'static> Widget<M> for Canvas<M> {
    type State = CanvasState;

    fn update(&self, old: &Self, state: &mut CanvasState, _: &mut UpdateCx<'_>) -> bool {
        let same = Rc::ptr_eq(&self.picture, &old.picture);
        if !same {
            *state = CanvasState::default();
        }
        !same
    }

    fn layout(
        &self,
        _: &mut CanvasState,
        _: &mut Children<M>,
        limits: Limits,
        cx: &mut LayoutCx<'_>,
    ) -> Size {
        let size = limits.fit(limits.full_width(0), limits.full_height(0));
        if !cx.is_measuring() {
            self.frame.set(self.frame(size));
        }
        size
    }

    fn paint(&self, state: &CanvasState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let frame = self.frame(cx.size());
        let place = frame.place(self.zoom);
        cx.clipped(area, |cx| {
            if self.transparent {
                chequers(place.intersect(&area), place, cx);
            }
            if (place.w, place.h) == frame.picture || place.area() > KEPT {
                cx.picture(&self.picture, place);
                return;
            }
            let mut kept = state.scaled.borrow_mut();
            let fits = |p: &Picture| (p.width() as i32, p.height() as i32) == (place.w, place.h);
            if !kept.as_ref().is_some_and(fits) {
                let mut scaled = Image::new(place.w as u32, place.h as u32);
                let all = Rect::new(0, 0, place.w, place.h);
                let source = self.picture.as_ref().as_ref();
                scaled.canvas().draw_image_scaled(&source, all, 255);
                *kept = Some(Rc::new(scaled));
            }
            if let Some(scaled) = kept.as_ref() {
                cx.picture(scaled, place);
            }
        });
    }

    fn event(
        &self,
        state: &mut CanvasState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        let frame = self.frame(cx.size());
        let place = frame.place(self.zoom);
        let movable = place.w > frame.area.0 || place.h > frame.area.1;
        let mut zoom = self.zoom;
        match event {
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    if movable {
                        cx.set_cursor(Cursor::Move);
                    }
                    let Some((x, y)) = state.grabbed else { return };
                    zoom = frame.moved(zoom, p.x - x, p.y - y);
                    state.grabbed = Some((p.x, p.y));
                }
                PointerAction::Down(PointerButton::Left, clicks) => {
                    if clicks == 2 {
                        zoom = frame.toggled(zoom, (p.x, p.y));
                    } else {
                        state.grabbed = Some((p.x, p.y));
                    }
                    cx.handled();
                }
                PointerAction::Up(_) => state.grabbed = None,
                PointerAction::Wheel(_, dy) => {
                    // One notch is a fifth.
                    let factor = libm::powf(1.2, dy as f32 / cx.px(96).max(1) as f32);
                    zoom = frame.zoomed(zoom, factor, (p.x, p.y));
                    cx.handled();
                }
                _ => {}
            },
            Event::Key(key) if !key.modifiers.alt => {
                let step = cx.px(64);
                match (key.key(), key.character()) {
                    (Key::Left, _) if movable => zoom = frame.moved(zoom, step, 0),
                    (Key::Right, _) if movable => zoom = frame.moved(zoom, -step, 0),
                    (Key::Up, _) if movable => zoom = frame.moved(zoom, 0, step),
                    (Key::Down, _) if movable => zoom = frame.moved(zoom, 0, -step),
                    (_, Some('+')) => zoom = frame.zoomed(zoom, 1.25, frame.middle()),
                    (_, Some('-')) => zoom = frame.zoomed(zoom, 0.8, frame.middle()),
                    (_, Some('0')) => zoom = Zoom::default(),
                    (_, Some('1')) => {
                        let factor = 1.0 / frame.scale(zoom);
                        zoom = frame.zoomed(zoom, factor, frame.middle());
                    }
                    _ => return,
                }
                cx.handled();
            }
            _ => {}
        }
        if zoom != self.zoom {
            cx.emit((self.on_zoom)(zoom));
        }
    }

    fn takes_pointer(&self) -> bool {
        true
    }

    fn focus(&self, _: &CanvasState) -> Focus {
        Focus::Inside
    }

    fn semantics(&self, _: &CanvasState) -> Option<Semantics> {
        Some(Semantics::new(Role::Image, self.label.as_str()))
    }
}

/// Squares behind a picture with transparent parts, which move with it.
fn chequers(visible: Rect, place: Rect, cx: &mut PaintCx<'_>) {
    let side = cx.px(12).max(1);
    cx.fill(visible, cx.color(Tone::Raised));
    let other = cx.color(Tone::Hover);
    let first = |visible: i32, start: i32| (visible - start).div_euclid(side);
    let (left, top) = (first(visible.x, place.x), first(visible.y, place.y));
    for row in top..=first(visible.bottom() - 1, place.y) {
        for column in left..=first(visible.right() - 1, place.x) {
            if (row + column) % 2 == 0 {
                let square = Rect::new(place.x + column * side, place.y + row * side, side, side);
                cx.fill(square.intersect(&visible), other);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Frame = Frame {
        picture: (4000, 3000),
        area: (800, 600),
    };

    #[test]
    fn zoom_keeps_the_point_below_the_pointer() {
        let mut zoom = Zoom::default();
        assert_eq!(FRAME.place(zoom), Rect::new(0, 0, 800, 600));
        let share = |zoom: Zoom| {
            let place = FRAME.place(zoom);
            (300 - place.x) as f32 / place.w as f32
        };
        for _ in 0..5 {
            let before = share(zoom);
            zoom = FRAME.zoomed(zoom, 1.2, (300, 200));
            assert!((share(zoom) - before).abs() < 0.002);
        }
        // Never empty space at an edge.
        let place = FRAME.place(FRAME.moved(zoom, 100_000, -100_000));
        assert_eq!((place.x, place.bottom()), (0, 600));
        for _ in 0..20 {
            zoom = FRAME.zoomed(zoom, 0.8, (0, 0));
        }
        assert_eq!(zoom, Zoom::default());
    }

    #[test]
    fn original_size_is_a_stop() {
        let frame = Frame {
            picture: (1000, 1000),
            area: (900, 900),
        };
        let zoom = frame.zoomed(Zoom::default(), 1.2, (0, 0));
        assert_eq!(zoom.scale, Some(1.0));
        assert_eq!(frame.toggled(zoom, (5, 5)), Zoom::default());
        assert_eq!(frame.toggled(Zoom::default(), (5, 5)).scale, Some(1.0));
    }

    #[test]
    fn small_pictures_can_grow() {
        let frame = Frame {
            picture: (16, 16),
            area: (800, 600),
        };
        assert_eq!(frame.scale(Zoom::default()), 1.0);
        let mut zoom = Zoom::default();
        for _ in 0..40 {
            zoom = frame.zoomed(zoom, 1.25, frame.middle());
        }
        assert_eq!(zoom.scale, Some(LARGEST));
    }
}
