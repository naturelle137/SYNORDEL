//! Scan converter with exact area coverage.
//!
//! Every edge adds its signed area to an accumulator row; the running sum is
//! the coverage of each pixel. Rows between the edges need no work per pixel:
//! blocks no edge touched become constant runs, so a window-sized shape costs
//! little more than its outline.

use crate::geom::{Point, Rect, Transform};
use crate::math;
use crate::path::{FillRule, FlatSink, Path, Stroke, Stroker};
use alloc::vec::Vec;

/// Pixels per block of the "touched" bitmap.
const BLOCK: usize = 16;
/// Widest and highest area in one pass; far above any display.
const MAX_SIDE: i32 = 1 << 15;

struct Edge {
    /// Top end, relative to the clip rectangle.
    x: f32,
    y0: f32,
    y1: f32,
    dxdy: f32,
    dir: f32,
}

/// Receives coverage from top to bottom, left to right, inside the clip.
pub trait SpanSink {
    /// One coverage value per pixel.
    fn mask(&mut self, x: i32, y: i32, cover: &[u8]);
    /// `len` pixels with the same coverage, never 0.
    fn run(&mut self, x: i32, y: i32, len: i32, cover: u8);
}

/// Reusable scan converter: `begin`, add outlines, `finish`.
#[derive(Default)]
pub struct Rasterizer {
    clip: Rect,
    edges: Vec<Edge>,
    active: Vec<u32>,
    sums: Vec<f32>,
    touched: Vec<u64>,
    cover: Vec<u8>,
}

impl Rasterizer {
    pub const fn new() -> Self {
        Self {
            clip: Rect::EMPTY,
            edges: Vec::new(),
            active: Vec::new(),
            sums: Vec::new(),
            touched: Vec::new(),
            cover: Vec::new(),
        }
    }

    /// Starts a shape; nothing outside `clip` is produced.
    pub fn begin(&mut self, clip: Rect) {
        // Through the edges, so that no pixel position can overflow.
        let r = Rect::from_edges(clip.x, clip.y, clip.right(), clip.bottom());
        self.clip = Rect::new(r.x, r.y, r.w.min(MAX_SIDE), r.h.min(MAX_SIDE));
        self.edges.clear();
    }

    pub fn fill(&mut self, path: &Path, transform: &Transform) {
        struct Fill<'r>(&'r mut Rasterizer, Option<Point>, Point);
        impl FlatSink for Fill<'_> {
            fn segment(&mut self, from: Point, to: Point) {
                self.1.get_or_insert(from);
                self.2 = to;
                self.0.edge(from, to);
            }
            fn end(&mut self, closed: bool) {
                if let Some(start) = self.1.take()
                    && !closed
                {
                    self.0.edge(self.2, start);
                }
            }
        }
        path.flatten(transform, &mut Fill(self, None, Point::default()));
    }

    /// Adds the stroke of `path`; finish it with [`FillRule::NonZero`]. The
    /// width scales with the transform.
    pub fn stroke(&mut self, path: &Path, transform: &Transform, stroke: &Stroke) {
        let width = stroke.width * transform.mean_scale();
        if width > 0.0 {
            path.flatten(
                transform,
                &mut Stroker::new(stroke, width, |a, b| self.edge(a, b)),
            );
        }
    }

    /// Adds one directed line of an outline.
    pub fn edge(&mut self, from: Point, to: Point) {
        let origin = Point::new(self.clip.x as f32, self.clip.y as f32);
        let (from, to) = (from - origin, to - origin);
        let finite = |p: Point| p.x.abs() < 1e9 && p.y.abs() < 1e9;
        if from.y == to.y || !finite(from) || !finite(to) {
            return;
        }
        let (dir, a, b) = if from.y < to.y {
            (1.0, from, to)
        } else {
            (-1.0, to, from)
        };
        let (w, h) = (self.clip.w as f32, self.clip.h as f32);
        if b.y <= 0.0 || a.y >= h || (a.x >= w && b.x >= w) {
            return;
        }
        let dxdy = (b.x - a.x) / (b.y - a.y);
        let at = |y: f32| a.x + (y - a.y) * dxdy;
        let (y0, y1) = (a.y.max(0.0), b.y.min(h));
        let (x0, x1) = (
            if y0 == a.y { a.x } else { at(y0) },
            if y1 == b.y { b.x } else { at(y1) },
        );
        // Parts left of the clip still cover everything to their right: they
        // move onto the clip edge.
        if x0 <= 0.0 && x1 <= 0.0 {
            self.push(0.0, y0, y1, 0.0, dir);
        } else if x0 >= 0.0 && x1 >= 0.0 {
            self.push(x0, y0, y1, dxdy, dir);
        } else {
            let split = (a.y - a.x / dxdy).clamp(y0, y1);
            if x0 < 0.0 {
                self.push(0.0, y0, split, 0.0, dir);
                self.push(0.0, split, y1, dxdy, dir);
            } else {
                self.push(x0, y0, split, dxdy, dir);
                self.push(0.0, split, y1, 0.0, dir);
            }
        }
    }

    /// Adds an edge with `x >= 0`, without its part right of the clip, which
    /// covers nothing inside.
    fn push(&mut self, mut x: f32, mut y0: f32, mut y1: f32, dxdy: f32, dir: f32) {
        let w = self.clip.w as f32;
        let end = x + (y1 - y0) * dxdy;
        if x > w && end > w {
            return;
        }
        let split = || (y0 + (w - x) / dxdy).clamp(y0, y1);
        if end > w {
            y1 = split();
        } else if x > w {
            y0 = split();
            x = w;
        }
        if y0 < y1 {
            self.edges.push(Edge {
                x,
                y0,
                y1,
                dxdy,
                dir,
            });
        }
    }

    /// Emits the coverage of everything added since `begin`.
    pub fn finish(&mut self, rule: FillRule, sink: &mut impl SpanSink) {
        if self.edges.is_empty() || self.clip.is_empty() {
            return;
        }
        self.edges.sort_unstable_by(|a, b| a.y0.total_cmp(&b.y0));
        let width = self.clip.w as usize;
        // Two cells beyond the row take what falls on its right edge.
        self.sums.clear();
        self.sums.resize((width + 2).next_multiple_of(BLOCK), 0.0);
        self.touched.clear();
        self.touched.resize(self.sums.len() / BLOCK / 64 + 1, 0);
        self.cover.resize(width, 0);
        self.active.clear();

        let mut next = 0;
        let mut row = math::floor_i(self.edges[0].y0);
        while row < self.clip.h {
            let bottom = (row + 1) as f32;
            while next < self.edges.len() && self.edges[next].y0 < bottom {
                self.active.push(next as u32);
                next += 1;
            }
            if self.active.is_empty() {
                let Some(edge) = self.edges.get(next) else {
                    break;
                };
                row = math::floor_i(edge.y0);
                continue;
            }
            let mut i = 0;
            while i < self.active.len() {
                let edge = &self.edges[self.active[i] as usize];
                accumulate(
                    &mut self.sums,
                    &mut self.touched,
                    edge,
                    row as f32,
                    width as f32,
                );
                if edge.y1 <= bottom {
                    self.active.swap_remove(i);
                } else {
                    i += 1;
                }
            }
            self.emit(row, rule, sink);
            row += 1;
        }
    }

    /// Integrates one accumulator row and clears it.
    fn emit(&mut self, row: i32, rule: FillRule, sink: &mut impl SpanSink) {
        let (left, y) = (self.clip.x, self.clip.y + row);
        let width = self.clip.w as usize;
        let mut sum = 0.0f32;
        // Pixels before `pos` are done, `mask..pos` wait in `cover`.
        let (mut mask, mut pos) = (0, 0);
        for word in 0..self.touched.len() {
            let mut bits = core::mem::take(&mut self.touched[word]);
            while bits != 0 {
                let start = (word * 64 + bits.trailing_zeros() as usize) * BLOCK;
                bits &= bits - 1;
                if start < width {
                    if start > pos {
                        if mask < pos {
                            sink.mask(left + mask as i32, y, &self.cover[mask..pos]);
                        }
                        constant(sink, left, y, pos, start, to_cover(sum, rule));
                        mask = start;
                    }
                    pos = (start + BLOCK).min(width);
                    for (cover, delta) in self.cover[start..pos]
                        .iter_mut()
                        .zip(&self.sums[start..pos])
                    {
                        sum += delta;
                        *cover = to_cover(sum, rule);
                    }
                }
                self.sums[start..start + BLOCK].fill(0.0);
            }
        }
        if mask < pos {
            sink.mask(left + mask as i32, y, &self.cover[mask..pos]);
        }
        constant(sink, left, y, pos, width, to_cover(sum, rule));
    }
}

fn constant(sink: &mut impl SpanSink, left: i32, y: i32, from: usize, to: usize, cover: u8) {
    if cover != 0 && from < to {
        sink.run(left + from as i32, y, (to - from) as i32, cover);
    }
}

#[inline(always)]
fn to_cover(sum: f32, rule: FillRule) -> u8 {
    let v = match rule {
        FillRule::NonZero => sum.abs().min(1.0),
        FillRule::EvenOdd => {
            let v = sum.abs();
            let v = v - 2.0 * math::floor_i(v * 0.5) as f32;
            if v > 1.0 { 2.0 - v } else { v }
        }
    };
    (v * 255.0 + 0.5) as u8
}

/// Adds the signed area of the part of `edge` inside `row`. The running sum
/// over `sums` then is the covered share of each pixel.
fn accumulate(sums: &mut [f32], touched: &mut [u64], edge: &Edge, row: f32, width: f32) {
    let (ya, yb) = (edge.y0.max(row), edge.y1.min(row + 1.0));
    if ya >= yb {
        return;
    }
    // Rounding must not push an edge out of the row.
    let xa = (edge.x + (ya - edge.y0) * edge.dxdy).clamp(0.0, width);
    let xb = (edge.x + (yb - edge.y0) * edge.dxdy).clamp(0.0, width);
    let total = (yb - ya) * edge.dir;
    let (lo, hi) = if xa < xb { (xa, xb) } else { (xb, xa) };
    let (first, last) = (lo as usize, hi as usize);
    if first == last {
        let right = total * ((lo + hi) * 0.5 - first as f32);
        sums[first] += total - right;
        sums[first + 1] += right;
    } else {
        // The edge crosses several pixels: `slope` is its height per pixel.
        let slope = total / (hi - lo);
        let mut before = 0.0;
        for (i, cell) in sums[first..=last].iter_mut().enumerate() {
            let x = (first + i) as f32;
            let from = lo.max(x);
            let to = hi.min(x + 1.0);
            let covered = slope * ((from - lo) + (to - from) * (x + 1.0 - (from + to) * 0.5));
            *cell += covered - before;
            before = covered;
        }
        sums[last + 1] += total - before;
    }
    for block in first / BLOCK..=(last + 1) / BLOCK {
        touched[block / 64] |= 1 << (block % 64);
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::path::{Cap, Join};

    /// Small deterministic generator (xorshift*).
    pub struct Rng(pub u64);

    impl Rng {
        pub fn next(&mut self) -> u32 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
        }

        pub fn below(&mut self, n: u32) -> u32 {
            self.next() % n
        }

        pub fn float(&mut self, lo: f32, hi: f32) -> f32 {
            lo + (hi - lo) * (self.next() as f32 / u32::MAX as f32)
        }
    }

    /// Collects coverage and checks that every pixel comes once and in order.
    struct Map {
        clip: Rect,
        cover: Vec<u8>,
        cursor: (i32, i32),
    }

    impl Map {
        fn put(&mut self, x: i32, y: i32, cover: &[u8]) {
            assert!(
                self.clip
                    .contains_rect(&Rect::new(x, y, cover.len() as i32, 1)),
                "outside the clip"
            );
            assert!((y, x) >= self.cursor, "out of order");
            self.cursor = (y, x + cover.len() as i32);
            let at = ((y - self.clip.y) * self.clip.w + x - self.clip.x) as usize;
            self.cover[at..at + cover.len()].copy_from_slice(cover);
        }
    }

    impl SpanSink for Map {
        fn mask(&mut self, x: i32, y: i32, cover: &[u8]) {
            self.put(x, y, cover);
        }
        fn run(&mut self, x: i32, y: i32, len: i32, cover: u8) {
            assert!(len > 0 && cover > 0);
            self.put(x, y, &vec![cover; len as usize]);
        }
    }

    fn map(clip: Rect) -> Map {
        Map {
            clip,
            cover: vec![0; clip.area() as usize],
            cursor: (i32::MIN, 0),
        }
    }

    fn render(clip: Rect, rule: FillRule, add: impl Fn(&mut Rasterizer)) -> Vec<u8> {
        let mut raster = Rasterizer::new();
        raster.begin(clip);
        add(&mut raster);
        let mut out = map(clip);
        raster.finish(rule, &mut out);
        out.cover
    }

    fn fill(clip: Rect, path: &Path) -> Vec<u8> {
        render(clip, FillRule::NonZero, |r| {
            r.fill(path, &Transform::IDENTITY)
        })
    }

    fn total(cover: &[u8]) -> f32 {
        cover.iter().map(|&c| c as f32 / 255.0).sum()
    }

    #[test]
    fn fractional_rect_has_exact_coverage() {
        let mut path = Path::new();
        path.rect(1.25, 1.5, 2.0, 1.5);
        let cover = fill(Rect::new(0, 0, 5, 4), &path);
        #[rustfmt::skip]
        let expected = [
            0,  0,   0,   0,  0,
            0, 96, 128,  32,  0,
            0, 191, 255, 64,  0,
            0,  0,   0,   0,  0,
        ];
        assert_eq!(cover, expected);
    }

    #[test]
    fn diagonal_covers_half_of_each_pixel() {
        let mut path = Path::new();
        path.polygon(&[(0.0, 0.0), (0.0, 8.0), (8.0, 8.0)]);
        let cover = fill(Rect::new(0, 0, 8, 8), &path);
        for y in 0..8 {
            for x in 0..8 {
                let expected = if x < y {
                    255
                } else if x == y {
                    128
                } else {
                    0
                };
                assert_eq!(cover[y * 8 + x], expected);
            }
        }
    }

    #[test]
    fn areas_are_exact() {
        let mut path = Path::new();
        path.circle(Point::new(50.3, 49.6), 40.0);
        let area = total(&fill(Rect::new(0, 0, 100, 100), &path));
        assert!(
            (area - 40.0 * 40.0 * core::f32::consts::PI).abs() < 6.0,
            "{area}"
        );
        // Shallow and steep edges over many pixels.
        path.clear();
        path.polygon(&[(3.2, 1.1), (97.7, 5.9), (60.0, 88.8)]);
        let area = total(&fill(Rect::new(0, 0, 100, 100), &path));
        let exact = ((97.7 - 3.2) * (88.8 - 1.1) - (60.0 - 3.2) * (5.9 - 1.1)) / 2.0;
        assert!((area - exact).abs() < 1.0, "{area} {exact}");
    }

    #[test]
    fn fill_rules() {
        let mut path = Path::new();
        path.rect(0.0, 0.0, 6.0, 6.0).rect(2.0, 2.0, 2.0, 2.0);
        let clip = Rect::new(0, 0, 6, 6);
        let add = |r: &mut Rasterizer| r.fill(&path, &Transform::IDENTITY);
        assert_eq!(total(&render(clip, FillRule::NonZero, add)), 36.0);
        assert_eq!(total(&render(clip, FillRule::EvenOdd, add)), 32.0);
    }

    #[test]
    fn strokes_have_exact_areas() {
        let clip = Rect::new(0, 0, 64, 64);
        let stroke = |path: &Path, stroke: Stroke| {
            total(&render(clip, FillRule::NonZero, |r| {
                r.stroke(path, &Transform::IDENTITY, &stroke)
            }))
        };
        let mut line = Path::new();
        line.move_to(10.0, 20.0).line_to(40.0, 20.0);
        let pi = core::f32::consts::PI;
        assert!((stroke(&line, Stroke::new(4.0)) - 120.0).abs() < 0.1);
        assert!((stroke(&line, Stroke::new(4.0).cap(Cap::Square)) - 136.0).abs() < 0.1);
        assert!((stroke(&line, Stroke::new(4.0).cap(Cap::Round)) - 120.0 - 4.0 * pi).abs() < 0.4);
        // Both directions of travel give the same joins.
        for corner in [
            [(10.0, 10.0), (40.0, 10.0), (40.0, 40.0)],
            [(40.0, 40.0), (40.0, 10.0), (10.0, 10.0)],
        ] {
            let mut path = Path::new();
            path.move_to(corner[0].0, corner[0].1);
            path.line_to(corner[1].0, corner[1].1)
                .line_to(corner[2].0, corner[2].1);
            // Two arms of 30 x 6 share a 3 x 3 square, the join adds the outer one.
            for (join, corner_area) in [
                (Join::Miter, 9.0),
                (Join::Bevel, 4.5),
                (Join::Round, 9.0 * pi / 4.0),
            ] {
                let area = stroke(&path, Stroke::new(6.0).join(join));
                assert!(
                    (area - (351.0 + corner_area)).abs() < 0.3,
                    "{join:?} {area}"
                );
            }
        }
        let mut frame = Path::new();
        frame.rect(10.0, 10.0, 20.0, 20.0);
        assert!((stroke(&frame, Stroke::new(2.0)) - 160.0).abs() < 0.1);
    }

    /// Any path, any clip: the result equals the unclipped picture, and
    /// `Map` checks the bounds.
    #[test]
    fn clipping_changes_nothing_inside() {
        let mut rng = Rng(42);
        let full = Rect::new(-20, -20, 120, 100);
        for round in 0..400 {
            let mut path = Path::new();
            for _ in 0..1 + rng.below(3) {
                path.move_to(rng.float(-60.0, 140.0), rng.float(-60.0, 120.0));
                for _ in 0..rng.below(6) {
                    let mut p = || (rng.float(-60.0, 140.0), rng.float(-60.0, 120.0));
                    let (a, b, c) = (p(), p(), p());
                    match rng.below(3) {
                        0 => path.line_to(a.0, a.1),
                        1 => path.quad_to(a.0, a.1, b.0, b.1),
                        _ => path.cubic_to(a.0, a.1, b.0, b.1, c.0, c.1),
                    };
                }
            }
            let stroke = Stroke::new(rng.float(0.1, 9.0)).cap(Cap::Round);
            let add = |r: &mut Rasterizer| {
                if round % 2 == 0 {
                    r.fill(&path, &Transform::IDENTITY);
                } else {
                    r.stroke(&path, &Transform::IDENTITY, &stroke);
                }
            };
            let rule = if round % 4 == 0 {
                FillRule::EvenOdd
            } else {
                FillRule::NonZero
            };
            let all = render(full, rule, add);
            let (x, y) = (rng.below(100) as i32 - 20, rng.below(80) as i32 - 20);
            let clip = Rect::new(x, y, rng.below(60) as i32, rng.below(60) as i32).intersect(&full);
            let part = render(clip, rule, add);
            for y in 0..clip.h {
                for x in 0..clip.w {
                    let a = part[(y * clip.w + x) as usize] as i32;
                    let b =
                        all[((y + clip.y - full.y) * full.w + x + clip.x - full.x) as usize] as i32;
                    assert!((a - b).abs() <= 1, "round {round} at {x},{y}: {a} {b}");
                }
            }
        }
    }

    #[test]
    fn hostile_coordinates_are_harmless() {
        let mut path = Path::new();
        for v in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            1e30,
            -1e30,
            1e8,
            -1e8,
        ] {
            path.move_to(v, 3.0)
                .line_to(4.0, v)
                .quad_to(v, v, 9.0, v)
                .cubic_to(v, 1.0, 2.0, v, v, v);
        }
        let clip = Rect::new(0, 0, 20, 20);
        fill(clip, &path);
        for width in [1.0, 1e20, f32::NAN] {
            render(clip, FillRule::NonZero, |r| {
                r.stroke(&path, &Transform::IDENTITY, &Stroke::new(width))
            });
        }
        let scale = Transform::scale_translate(f32::MAX, f32::NAN, 0.0);
        render(clip, FillRule::EvenOdd, |r| r.fill(&path, &scale));
        let mut raster = Rasterizer::new();
        raster.begin(Rect::new(i32::MAX - 4, i32::MIN, 50, i32::MAX));
        raster.fill(&path, &Transform::IDENTITY);
        assert_eq!(raster.clip, Rect::new(i32::MAX - 4, i32::MIN, 4, MAX_SIDE));
    }
}
