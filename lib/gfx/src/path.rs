//! Paths, their flattening and stroking.

use crate::geom::{Point, Rect, Transform};
use crate::math;
use alloc::vec::Vec;
use core::f32::consts::{FRAC_PI_4, PI};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Verb {
    /// One point.
    Move,
    /// One point.
    Line,
    /// Control point, end point.
    Quad,
    /// Two control points, end point.
    Cubic,
    Close,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Cap {
    #[default]
    Butt,
    Square,
    Round,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    #[default]
    Miter,
    Bevel,
    Round,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub width: f32,
    pub cap: Cap,
    pub join: Join,
    /// Longest miter in line widths; sharper corners become bevels.
    pub miter_limit: f32,
}

impl Stroke {
    pub const fn new(width: f32) -> Self {
        Self {
            width,
            cap: Cap::Butt,
            join: Join::Miter,
            miter_limit: 4.0,
        }
    }

    pub const fn cap(self, cap: Cap) -> Self {
        Self { cap, ..self }
    }

    pub const fn join(self, join: Join) -> Self {
        Self { join, ..self }
    }
}

/// Sequence of subpaths. Filling closes open subpaths.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Path {
    verbs: Vec<Verb>,
    points: Vec<Point>,
}

/// Path in read-only data, coordinates divided by `scale`. Used for the brand
/// outlines.
#[derive(Clone, Copy, Debug)]
pub struct PathData {
    pub verbs: &'static [Verb],
    pub coords: &'static [i16],
    pub scale: i16,
    /// Size of the drawing in path units.
    pub width: f32,
    pub height: f32,
}

impl PathData {
    pub fn to_path(&self) -> Path {
        let k = 1.0 / self.scale as f32;
        Path {
            verbs: self.verbs.to_vec(),
            points: self
                .coords
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| Point::new(c[0] as f32 * k, c[1] as f32 * k))
                .collect(),
        }
    }
}

impl Path {
    pub const fn new() -> Self {
        Self {
            verbs: Vec::new(),
            points: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.verbs.is_empty()
    }

    pub fn clear(&mut self) {
        self.verbs.clear();
        self.points.clear();
    }

    pub fn verbs(&self) -> &[Verb] {
        &self.verbs
    }

    pub fn points(&self) -> &[Point] {
        &self.points
    }

    pub fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.push(Verb::Move, &[Point::new(x, y)])
    }

    /// Continues the subpath; without one it starts here.
    pub fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        let verb = if self.verbs.is_empty() {
            Verb::Move
        } else {
            Verb::Line
        };
        self.push(verb, &[Point::new(x, y)])
    }

    pub fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) -> &mut Self {
        self.push(Verb::Quad, &[Point::new(cx, cy), Point::new(x, y)])
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cubic_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) -> &mut Self {
        self.push(
            Verb::Cubic,
            &[Point::new(ax, ay), Point::new(bx, by), Point::new(x, y)],
        )
    }

    pub fn close(&mut self) -> &mut Self {
        self.push(Verb::Close, &[])
    }

    fn push(&mut self, verb: Verb, points: &[Point]) -> &mut Self {
        if self.verbs.is_empty() && !matches!(verb, Verb::Move | Verb::Close) {
            // Curves without a start begin at their first control point.
            self.verbs.push(Verb::Move);
            self.points.push(points[0]);
        }
        if verb != Verb::Close || !self.verbs.is_empty() {
            self.verbs.push(verb);
            self.points.extend_from_slice(points);
        }
        self
    }

    pub fn polygon(&mut self, points: &[(f32, f32)]) -> &mut Self {
        for (i, &(x, y)) in points.iter().enumerate() {
            if i == 0 {
                self.move_to(x, y)
            } else {
                self.line_to(x, y)
            };
        }
        self.close()
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32) -> &mut Self {
        self.polygon(&[(x, y), (x + w, y), (x + w, y + h), (x, y + h)])
    }

    /// Circular arc around `center`, angles in radians, clockwise on screen
    /// for a positive `sweep`. Connects to the current subpath with a line.
    pub fn arc(&mut self, center: Point, radius: f32, start: f32, sweep: f32) -> &mut Self {
        let sweep = sweep.clamp(-2.0 * PI, 2.0 * PI);
        let at = |a: f32| {
            Point::new(
                center.x + radius * math::cos(a),
                center.y + radius * math::sin(a),
            )
        };
        let first = at(start);
        self.line_to(first.x, first.y);
        let steps = math::ceil_i(sweep.abs() / FRAC_PI_4 - 1e-4).max(1);
        let step = sweep / steps as f32;
        // Control distance that puts the cubic on the circle.
        let k = 4.0 / 3.0 * (math::sin(step / 4.0) / math::cos(step / 4.0)) * radius;
        for i in 0..steps {
            let (a, b) = (start + step * i as f32, start + step * (i + 1) as f32);
            let (p, q) = (at(a), at(b));
            self.cubic_to(
                p.x - k * math::sin(a),
                p.y + k * math::cos(a),
                q.x + k * math::sin(b),
                q.y - k * math::cos(b),
                q.x,
                q.y,
            );
        }
        self
    }

    pub fn circle(&mut self, center: Point, radius: f32) -> &mut Self {
        self.move_to(center.x + radius, center.y);
        self.arc(center, radius, 0.0, 2.0 * PI).close()
    }

    pub fn append(&mut self, other: &Path, transform: &Transform) -> &mut Self {
        self.verbs.extend_from_slice(&other.verbs);
        self.points
            .extend(other.points.iter().map(|&p| transform.apply(p)));
        self
    }

    /// Pixel rectangle around all points including control points.
    pub fn bounds(&self) -> Rect {
        let Some(&first) = self.points.first() else {
            return Rect::EMPTY;
        };
        let (mut lo, mut hi) = (first, first);
        for p in &self.points {
            lo = Point::new(lo.x.min(p.x), lo.y.min(p.y));
            hi = Point::new(hi.x.max(p.x), hi.y.max(p.y));
        }
        Rect::from_edges(
            math::floor_i(lo.x),
            math::floor_i(lo.y),
            math::ceil_i(hi.x),
            math::ceil_i(hi.y),
        )
    }

    /// Calls `segment` for every straight piece of the transformed path and
    /// `end(closed)` after each subpath. Curves deviate by at most
    /// [`TOLERANCE`] pixels.
    pub(crate) fn flatten(&self, transform: &Transform, sink: &mut impl FlatSink) {
        let mut points = self.points.iter().map(|&p| transform.apply(p));
        let mut next = || points.next().unwrap_or_default();
        let (mut start, mut at, mut open) = (Point::default(), Point::default(), false);
        for verb in &self.verbs {
            match verb {
                Verb::Move => {
                    if open {
                        sink.end(false);
                    }
                    start = next();
                    at = start;
                    open = false;
                }
                Verb::Line => {
                    let p = next();
                    sink.segment(at, p);
                    (at, open) = (p, true);
                }
                Verb::Quad => {
                    let (c, p) = (next(), next());
                    let n = steps((at - c * 2.0 + p) * 0.25);
                    let from = at;
                    for i in 1..n {
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let q = from * (u * u) + c * (2.0 * u * t) + p * (t * t);
                        sink.segment(at, q);
                        at = q;
                    }
                    sink.segment(at, p);
                    (at, open) = (p, true);
                }
                Verb::Cubic => {
                    let (a, b, p) = (next(), next(), next());
                    let (d0, d1) = (at - a * 2.0 + b, a - b * 2.0 + p);
                    let worst = Point::new(d0.x.abs().max(d1.x.abs()), d0.y.abs().max(d1.y.abs()));
                    let n = steps(worst * 0.75);
                    let from = at;
                    for i in 1..n {
                        let t = i as f32 / n as f32;
                        let u = 1.0 - t;
                        let q = from * (u * u * u)
                            + a * (3.0 * u * u * t)
                            + b * (3.0 * u * t * t)
                            + p * (t * t * t);
                        sink.segment(at, q);
                        at = q;
                    }
                    sink.segment(at, p);
                    (at, open) = (p, true);
                }
                Verb::Close => {
                    if open {
                        sink.segment(at, start);
                        sink.end(true);
                    }
                    (at, open) = (start, false);
                }
            }
        }
        if open {
            sink.end(false);
        }
    }
}

/// Largest distance between a curve and its line segments in pixels.
const TOLERANCE: f32 = 0.03;

/// Number of line segments for a curve whose middle deviates by `deviation`
/// from its chord.
fn steps(deviation: Point) -> u32 {
    let d = math::sqrt(deviation.x * deviation.x + deviation.y * deviation.y);
    // `max` before the cast also turns NaN into 1.
    math::ceil_i(math::sqrt(d / TOLERANCE)).clamp(1, 256) as u32
}

pub(crate) trait FlatSink {
    fn segment(&mut self, from: Point, to: Point);
    fn end(&mut self, closed: bool);
}

/// Turns the segments of a path into the outline of its stroke. Every piece
/// (segment, join, cap) is an own polygon with the same orientation, so the
/// non-zero union of all of them is the exact stroke.
pub(crate) struct Stroker<'s, F: FnMut(Point, Point)> {
    half: f32,
    stroke: &'s Stroke,
    emit: F,
    first: Option<(Point, Point)>,
    last: Option<(Point, Point)>,
}

impl<'s, F: FnMut(Point, Point)> Stroker<'s, F> {
    /// `width` in device pixels.
    pub fn new(stroke: &'s Stroke, width: f32, emit: F) -> Self {
        Self {
            half: width * 0.5,
            stroke,
            emit,
            first: None,
            last: None,
        }
    }

    fn polygon(&mut self, points: &[Point]) {
        let mut from = points[points.len() - 1];
        for &p in points {
            (self.emit)(from, p);
            from = p;
        }
    }

    /// Fan around `c` from offset `a` to offset `b` along the circle.
    fn round(&mut self, c: Point, a: Point, b: Point, sweep: f32) {
        let step = 2.0 * math::sqrt(2.0 * TOLERANCE / self.half.max(TOLERANCE));
        let n = math::ceil_i(sweep / step).clamp(1, 64);
        let (sin, cos) = (math::sin(sweep / n as f32), math::cos(sweep / n as f32));
        let mut from = a;
        for i in 0..n {
            let to = if i == n - 1 {
                b
            } else {
                Point::new(from.x * cos - from.y * sin, from.x * sin + from.y * cos)
            };
            self.polygon(&[c, c + from, c + to]);
            from = to;
        }
    }

    /// Fills the outer wedge between two segments that meet in `p` with the
    /// unit directions `a` and `b`.
    fn join(&mut self, p: Point, a: Point, b: Point) {
        let cross = a.x * b.y - a.y * b.x;
        let dot = a.x * b.x + a.y * b.y;
        if cross.abs() < 1e-4 && dot > 0.0 {
            return;
        }
        // The outer side is left of the path for a right turn on screen.
        let side = if cross > 0.0 { self.half } else { -self.half };
        let (na, nb) = (Point::new(a.y, -a.x) * side, Point::new(b.y, -b.x) * side);
        // Order that keeps the orientation of the segment polygons.
        let (from, to) = if cross > 0.0 { (na, nb) } else { (nb, na) };
        match self.stroke.join {
            Join::Round => {
                let sweep = libm::acosf(dot.clamp(-1.0, 1.0));
                self.round(p, from, to, sweep);
            }
            // Miter length / width = 1 / sin(half angle) = sqrt(2 / (1 + dot)).
            Join::Miter
                if 2.0 <= self.stroke.miter_limit * self.stroke.miter_limit * (1.0 + dot) =>
            {
                let tip = (na + nb) * (1.0 / (1.0 + dot));
                self.polygon(&[p, p + from, p + tip, p + to]);
            }
            _ => self.polygon(&[p, p + from, p + to]),
        }
    }

    /// Cap at `p`; `d` points out of the line.
    fn cap(&mut self, p: Point, d: Point) {
        let n = Point::new(d.y, -d.x) * self.half;
        match self.stroke.cap {
            Cap::Butt => {}
            Cap::Square => {
                let out = d * self.half;
                self.polygon(&[p + n, p + n + out, p - n + out, p - n, p]);
            }
            Cap::Round => self.round(p, n, Point::default() - n, PI),
        }
    }
}

impl<F: FnMut(Point, Point)> FlatSink for Stroker<'_, F> {
    fn segment(&mut self, from: Point, to: Point) {
        let d = to - from;
        let len = math::sqrt(d.x * d.x + d.y * d.y);
        // Written so that NaN is dropped as well.
        if !(len > 1e-4 && len < f32::INFINITY) {
            return;
        }
        let dir = d * (1.0 / len);
        let n = Point::new(dir.y, -dir.x) * self.half;
        // Passing through both ends makes the shared edges of neighbouring
        // pieces cancel exactly.
        self.polygon(&[from, from + n, to + n, to, to - n, from - n]);
        if let Some((p, last)) = self.last {
            self.join(p, last, dir);
        }
        self.first.get_or_insert((from, dir));
        self.last = Some((to, dir));
    }

    fn end(&mut self, closed: bool) {
        if let (Some((start, first)), Some((end, last))) = (self.first.take(), self.last.take()) {
            if closed {
                self.join(start, last, first);
            } else {
                self.cap(start, Point::default() - first);
                self.cap(end, last);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_flattens_within_tolerance() {
        struct Check(Point, f32, usize);
        impl FlatSink for Check {
            fn segment(&mut self, a: Point, b: Point) {
                for p in [a, (a + b) * 0.5] {
                    let d = p - self.0;
                    assert!(((d.x * d.x + d.y * d.y).sqrt() - self.1).abs() < 2.0 * TOLERANCE);
                }
                self.2 += 1;
            }
            fn end(&mut self, closed: bool) {
                assert!(closed);
            }
        }
        for r in [3.0, 40.0, 700.0] {
            let c = Point::new(10.0, -4.0);
            let mut path = Path::new();
            path.circle(c, r);
            let mut check = Check(c, r, 0);
            path.flatten(&Transform::IDENTITY, &mut check);
            assert!(check.2 >= 8 && check.2 <= 400, "{} segments", check.2);
        }
    }

    #[test]
    fn path_without_start_is_safe() {
        let mut path = Path::new();
        path.close();
        assert!(path.is_empty());
        path.quad_to(1.0, 1.0, 2.0, 2.0);
        assert_eq!(path.verbs(), [Verb::Move, Verb::Quad]);
        assert_eq!(path.bounds(), Rect::new(1, 1, 1, 1));
    }
}
