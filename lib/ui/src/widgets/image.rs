//! Pictures: fitted into their place, or with zoom and movement.

use crate::context::PointerAction;
use crate::element::{Children, Focus, Limits, Role, Semantics, Size, UNBOUNDED, Widget};
use crate::input::{Button, Cursor, Key};
use crate::scene::Picture;
use crate::{Event, EventCx, LayoutCx, PaintCx, UpdateCx};
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::RefCell;
use synordel_gfx::{Image, Rect};

pub struct ImageView {
    picture: Picture,
    label: String,
    interactive: bool,
}

/// Picture as large as fits, never larger than its pixels.
pub fn image(picture: &Picture) -> ImageView {
    ImageView {
        picture: picture.clone(),
        label: String::new(),
        interactive: false,
    }
}

/// Picture to look at closely: wheel and `+`/`-` zoom, dragging and arrow keys
/// move, a double click or `0` switches between fitting and original size.
pub fn image_view(picture: &Picture) -> ImageView {
    ImageView {
        interactive: true,
        ..image(picture)
    }
}

impl ImageView {
    /// What the picture shows, for assistive technology.
    pub fn label(self, label: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            ..self
        }
    }

    fn natural(&self) -> (f32, f32) {
        (
            self.picture.width().max(1) as f32,
            self.picture.height().max(1) as f32,
        )
    }

    /// Scale that shows all of it, at most the original size.
    fn fitting(&self, area: Size) -> f32 {
        let (w, h) = self.natural();
        (area.w as f32 / w).min(area.h as f32 / h).min(1.0)
    }
}

super::leaf!(ImageView);

#[derive(Default)]
pub struct ImageState {
    /// Device pixels per pixel, `None` = fits.
    zoom: Option<f32>,
    /// Point of the picture in the middle of the area, from 0 to 1.
    center: Option<(f32, f32)>,
    grabbed: Option<(i32, i32)>,
    /// The picture in the size it was shown last: scaling is expensive.
    scaled: RefCell<Option<Picture>>,
}

/// Up to this many pixels the scaled picture is kept as a whole.
const KEPT: i64 = 8 << 20;
const LARGEST: f32 = 16.0;

impl ImageState {
    fn center(&self) -> (f32, f32) {
        self.center.unwrap_or((0.5, 0.5))
    }

    /// Where the whole picture lies relative to the area.
    fn place(&self, view: &ImageView, area: Size) -> Rect {
        let scale = self.zoom.unwrap_or_else(|| view.fitting(area));
        let (w, h) = view.natural();
        let size = (
            libm::roundf(w * scale).max(1.0),
            libm::roundf(h * scale).max(1.0),
        );
        let axis = |size: f32, area: i32, center: f32| {
            let area = area as f32;
            if size <= area {
                return libm::roundf((area - size) / 2.0) as i32;
            }
            // No empty space beside a picture that fills the area.
            libm::roundf(area / 2.0 - center * size).clamp(area - size, 0.0) as i32
        };
        let center = self.center();
        Rect::new(
            axis(size.0, area.w, center.0),
            axis(size.1, area.h, center.1),
            size.0 as i32,
            size.1 as i32,
        )
    }

    fn move_by(&mut self, view: &ImageView, area: Size, dx: i32, dy: i32) {
        let place = self.place(view, area);
        let axis = |start: i32, size: i32, area: i32, by: i32| {
            let start = (start + by).min(0).max(area - size);
            if size <= area {
                0.5
            } else {
                (area as f32 / 2.0 - start as f32) / size as f32
            }
        };
        self.center = Some((
            axis(place.x, place.w, area.w, dx),
            axis(place.y, place.h, area.h, dy),
        ));
    }

    /// Changes the scale and keeps the point at `x`, `y` where it is.
    fn zoom_by(&mut self, view: &ImageView, area: Size, factor: f32, x: i32, y: i32) {
        let before = self.place(view, area);
        let fitting = view.fitting(area);
        let scale = self.zoom.unwrap_or(fitting) * factor;
        let least = fitting.min(1.0);
        if scale <= least * 1.001 {
            (self.zoom, self.center) = (None, None);
            return;
        }
        // Stops at the original size, where pixels are exact.
        let old = self.zoom.unwrap_or(fitting);
        let crosses = (old < 0.999 && scale > 1.0) || (old > 1.001 && scale < 1.0);
        self.zoom = Some(if crosses { 1.0 } else { scale.min(LARGEST) });
        let share = (
            (x - before.x) as f32 / before.w as f32,
            (y - before.y) as f32 / before.h as f32,
        );
        self.center = Some((0.5, 0.5));
        let after = self.place(view, area);
        self.center = Some((
            share.0 + (area.w as f32 / 2.0 - x as f32) / after.w as f32,
            share.1 + (area.h as f32 / 2.0 - y as f32) / after.h as f32,
        ));
        self.move_by(view, area, 0, 0);
    }
}

impl<M: 'static> Widget<M> for ImageView {
    type State = ImageState;

    fn update(&self, old: &Self, state: &mut ImageState, _: &mut UpdateCx<'_>) -> bool {
        if Rc::ptr_eq(&self.picture, &old.picture) {
            return false;
        }
        *state = ImageState::default();
        true
    }

    fn layout(
        &self,
        _: &mut ImageState,
        _: &mut Children<M>,
        limits: Limits,
        _: &mut LayoutCx<'_>,
    ) -> Size {
        let (w, h) = self.natural();
        if self.interactive {
            return limits.fit(limits.full_width(w as i32), limits.full_height(h as i32));
        }
        let room = |max: i32, own: f32| if max < UNBOUNDED { max as f32 } else { own };
        let scale = (room(limits.max_w, w) / w)
            .min(room(limits.max_h, h) / h)
            .min(1.0);
        limits.fit(
            libm::roundf(w * scale) as i32,
            libm::roundf(h * scale) as i32,
        )
    }

    fn paint(&self, state: &ImageState, _: &Children<M>, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let place = state.place(self, cx.size());
        cx.clipped(area, |cx| {
            let natural = (self.picture.width() as i32, self.picture.height() as i32);
            if (place.w, place.h) == natural || place.area() > KEPT {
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
        state: &mut ImageState,
        _: &mut Children<M>,
        event: &Event<'_>,
        cx: &mut EventCx<'_, M>,
    ) {
        if !self.interactive {
            return;
        }
        let area = cx.size();
        let (middle_x, middle_y) = (area.w / 2, area.h / 2);
        let place = state.place(self, area);
        let movable = place.w > area.w || place.h > area.h;
        let toggle = |state: &mut ImageState, x, y| {
            if state.zoom.is_some() || self.fitting(area) >= 1.0 {
                (state.zoom, state.center) = (None, None);
            } else {
                state.zoom_by(self, area, 1.0 / self.fitting(area), x, y);
            }
        };
        match event {
            Event::Pointer(p) => match p.action {
                PointerAction::Move => {
                    if movable {
                        cx.set_cursor(Cursor::Move);
                    }
                    if let Some((x, y)) = state.grabbed {
                        state.move_by(self, area, p.x - x, p.y - y);
                        state.grabbed = Some((p.x, p.y));
                        cx.repaint();
                    }
                }
                PointerAction::Down(Button::Left, clicks) => {
                    if clicks == 2 {
                        toggle(state, p.x, p.y);
                    } else {
                        state.grabbed = Some((p.x, p.y));
                    }
                    cx.handled();
                }
                PointerAction::Up(_) => state.grabbed = None,
                PointerAction::Wheel(_, dy) => {
                    // One notch is a fifth.
                    let factor = libm::powf(1.2, dy as f32 / cx.px(96) as f32);
                    state.zoom_by(self, area, factor, p.x, p.y);
                    cx.handled();
                }
                _ => {}
            },
            Event::Key(key) if !key.modifiers.alt => {
                let step = cx.px(48);
                match (key.key(), key.character()) {
                    (Key::Left, _) if movable => state.move_by(self, area, step, 0),
                    (Key::Right, _) if movable => state.move_by(self, area, -step, 0),
                    (Key::Up, _) if movable => state.move_by(self, area, 0, step),
                    (Key::Down, _) if movable => state.move_by(self, area, 0, -step),
                    (_, Some('+')) => state.zoom_by(self, area, 1.25, middle_x, middle_y),
                    (_, Some('-')) => state.zoom_by(self, area, 0.8, middle_x, middle_y),
                    (_, Some('0')) => toggle(state, middle_x, middle_y),
                    _ => return,
                }
                cx.handled();
            }
            _ => {}
        }
    }

    fn takes_pointer(&self) -> bool {
        self.interactive
    }

    fn focus(&self, _: &ImageState) -> Focus {
        if self.interactive {
            Focus::Inside
        } else {
            Focus::None
        }
    }

    fn semantics(&self, _: &ImageState) -> Option<Semantics> {
        Some(Semantics::new(Role::Image, self.label.as_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_the_point_below_the_pointer() {
        let view = image_view(&Rc::new(Image::new(4000, 3000)));
        let area = Size { w: 800, h: 600 };
        let mut state = ImageState::default();
        assert_eq!(state.place(&view, area), Rect::new(0, 0, 800, 600));
        let share = |state: &ImageState, x: i32| {
            let place = state.place(&view, area);
            (x - place.x) as f32 / place.w as f32
        };
        for _ in 0..5 {
            let before = share(&state, 300);
            state.zoom_by(&view, area, 1.2, 300, 200);
            assert!((share(&state, 300) - before).abs() < 0.002);
        }
        // Never empty space at an edge.
        state.move_by(&view, area, 100_000, -100_000);
        let place = state.place(&view, area);
        assert_eq!((place.x, place.bottom()), (0, 600));
        for _ in 0..20 {
            state.zoom_by(&view, area, 0.8, 0, 0);
        }
        assert_eq!(state.zoom, None);
    }

    #[test]
    fn original_size_is_a_stop() {
        let view = image_view(&Rc::new(Image::new(1000, 1000)));
        let area = Size { w: 900, h: 900 };
        let mut state = ImageState::default();
        state.zoom_by(&view, area, 1.2, 0, 0);
        assert_eq!(state.zoom, Some(1.0));
    }
}
