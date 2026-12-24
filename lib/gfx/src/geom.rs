//! Integer rectangles in device pixels, float points and transforms.

use crate::math;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }
}

impl core::ops::Add for Point {
    type Output = Self;
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}

impl core::ops::Sub for Point {
    type Output = Self;
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}

impl core::ops::Mul<f32> for Point {
    type Output = Self;
    fn mul(self, k: f32) -> Self {
        Self::new(self.x * k, self.y * k)
    }
}

/// Half-open pixel rectangle. Arithmetic saturates, so rectangles from other
/// components are safe to use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const EMPTY: Self = Self::new(0, 0, 0, 0);

    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    /// From the edges; inverted edges give an empty rectangle.
    pub const fn from_edges(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let w = right.saturating_sub(left);
        let h = bottom.saturating_sub(top);
        Self::new(
            left,
            top,
            if w > 0 { w } else { 0 },
            if h > 0 { h } else { 0 },
        )
    }

    pub const fn right(&self) -> i32 {
        self.x.saturating_add(self.w)
    }

    pub const fn bottom(&self) -> i32 {
        self.y.saturating_add(self.h)
    }

    pub const fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }

    pub const fn area(&self) -> i64 {
        if self.is_empty() {
            0
        } else {
            self.w as i64 * self.h as i64
        }
    }

    pub const fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    pub fn contains_rect(&self, o: &Rect) -> bool {
        o.is_empty()
            || (o.x >= self.x
                && o.y >= self.y
                && o.right() <= self.right()
                && o.bottom() <= self.bottom())
    }

    /// Common pixels. Without any, both sides are 0, so that loops over rows
    /// or columns do nothing.
    pub fn intersect(&self, o: &Rect) -> Rect {
        let r = Rect::from_edges(
            self.x.max(o.x),
            self.y.max(o.y),
            self.right().min(o.right()),
            self.bottom().min(o.bottom()),
        );
        if r.is_empty() {
            Rect::new(r.x, r.y, 0, 0)
        } else {
            r
        }
    }

    pub fn intersects(&self, o: &Rect) -> bool {
        !self.is_empty() && !o.is_empty() && !self.intersect(o).is_empty()
    }

    /// Smallest rectangle around both; an empty one does not count.
    pub fn union(&self, o: &Rect) -> Rect {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Rect::from_edges(
            self.x.min(o.x),
            self.y.min(o.y),
            self.right().max(o.right()),
            self.bottom().max(o.bottom()),
        )
    }

    pub const fn translate(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(
            self.x.saturating_add(dx),
            self.y.saturating_add(dy),
            self.w,
            self.h,
        )
    }

    /// Moves every edge inwards by `d` (outwards when negative).
    pub const fn inset(&self, d: i32) -> Rect {
        Rect::from_edges(
            self.x.saturating_add(d),
            self.y.saturating_add(d),
            self.right().saturating_sub(d),
            self.bottom().saturating_sub(d),
        )
    }
}

/// Affine map: `x' = a·x + c·y + e`, `y' = b·x + d·y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transform {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub e: f32,
    pub f: f32,
}

impl Default for Transform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Transform {
    pub const IDENTITY: Self = Self::scale_translate(1.0, 0.0, 0.0);

    pub const fn translate(x: f32, y: f32) -> Self {
        Self::scale_translate(1.0, x, y)
    }

    pub const fn scale_translate(s: f32, x: f32, y: f32) -> Self {
        Self {
            a: s,
            b: 0.0,
            c: 0.0,
            d: s,
            e: x,
            f: y,
        }
    }

    pub fn rotate(radians: f32) -> Self {
        let (s, c) = (math::sin(radians), math::cos(radians));
        Self {
            a: c,
            b: s,
            c: -s,
            d: c,
            e: 0.0,
            f: 0.0,
        }
    }

    /// First `self`, then `next`.
    pub fn then(&self, next: &Transform) -> Self {
        Self {
            a: next.a * self.a + next.c * self.b,
            b: next.b * self.a + next.d * self.b,
            c: next.a * self.c + next.c * self.d,
            d: next.b * self.c + next.d * self.d,
            e: next.a * self.e + next.c * self.f + next.e,
            f: next.b * self.e + next.d * self.f + next.f,
        }
    }

    #[inline]
    pub fn apply(&self, p: Point) -> Point {
        Point::new(
            self.a * p.x + self.c * p.y + self.e,
            self.b * p.x + self.d * p.y + self.f,
        )
    }

    /// Mean scale, used for line widths and curve tolerance.
    pub fn mean_scale(&self) -> f32 {
        math::sqrt((self.a * self.d - self.b * self.c).abs())
    }
}

/// Display scale. Turns logical sizes into whole device pixels, so that lines
/// and planes stay sharp at 100, 125, 150 … 300 %.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scale {
    percent: u32,
}

impl Default for Scale {
    fn default() -> Self {
        Self::new(100)
    }
}

impl Scale {
    /// Limits the value to 50–400 %.
    pub const fn new(percent: u32) -> Self {
        let percent = if percent < 50 {
            50
        } else if percent > 400 {
            400
        } else {
            percent
        };
        Self { percent }
    }

    pub const fn percent(&self) -> u32 {
        self.percent
    }

    pub fn factor(&self) -> f32 {
        self.percent as f32 / 100.0
    }

    /// Logical length in whole device pixels; a positive length never
    /// disappears.
    pub fn px(&self, logical: i32) -> i32 {
        let scaled = (logical as i64 * self.percent as i64 + 50).div_euclid(100) as i32;
        if logical > 0 { scaled.max(1) } else { scaled }
    }

    /// Unrounded device length, for font sizes.
    pub fn pxf(&self, logical: f32) -> f32 {
        logical * self.factor()
    }

    /// Width of a "1 px" line: 1 up to 149 %, 2 up to 249 %, then 3.
    pub fn hairline(&self) -> i32 {
        self.px(1)
    }

    /// Device position back to logical pixels.
    pub fn logical(&self, device: i32) -> i32 {
        (device as i64 * 100).div_euclid(self.percent as i64) as i32
    }

    /// Scales the edges, not the size: neighbours stay seamless.
    pub fn rect(&self, r: Rect) -> Rect {
        let edge = |v: i32| (v as i64 * self.percent as i64 + 50).div_euclid(100) as i32;
        Rect::from_edges(edge(r.x), edge(r.y), edge(r.right()), edge(r.bottom()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_arithmetic_saturates() {
        let huge = Rect::new(i32::MAX - 5, i32::MIN, i32::MAX, i32::MAX);
        assert_eq!(huge.right(), i32::MAX);
        assert!(!huge.is_empty());
        assert!(huge.intersect(&Rect::new(0, 0, 100, 100)).is_empty());
        assert_eq!(Rect::new(0, 0, 10, 10).inset(6), Rect::new(6, 6, 0, 0));
        assert_eq!(
            Rect::EMPTY.union(&Rect::new(3, 3, 1, 1)),
            Rect::new(3, 3, 1, 1)
        );
    }

    #[test]
    fn scale_keeps_neighbours_seamless() {
        for percent in [100, 125, 150, 175, 200, 225, 300] {
            let s = Scale::new(percent);
            for x in 0..200 {
                let left = s.rect(Rect::new(x, 0, 7, 1));
                let right = s.rect(Rect::new(x + 7, 0, 5, 1));
                assert_eq!(left.right(), right.x);
            }
            assert!(s.hairline() >= 1);
        }
        assert_eq!(
            [100, 149, 150, 200, 250].map(|p| Scale::new(p).hairline()),
            [1, 1, 2, 2, 3]
        );
        assert_eq!(Scale::new(150).logical(Scale::new(150).px(36)), 36);
    }

    #[test]
    fn transform_order() {
        let t = Transform::scale_translate(2.0, 0.0, 0.0).then(&Transform::translate(1.0, 5.0));
        assert_eq!(t.apply(Point::new(3.0, 4.0)), Point::new(7.0, 13.0));
        assert!((Transform::rotate(1.0).mean_scale() - 1.0).abs() < 1e-6);
    }
}
