//! The canvas: clipped drawing into borrowed pixel memory.

use crate::blend;
use crate::color::Color;
use crate::geom::{Point, Rect, Transform};
use crate::image::{ImageRef, fits};
use crate::path::{FillRule, Path, Stroke};
use crate::raster::{Rasterizer, SpanSink};
use crate::region::Region;
use crate::scale;

/// Drawing target. All positions are relative to the origin, all output is
/// limited to the clip rectangle, whatever coordinates are passed.
pub struct Canvas<'a> {
    target: Target<'a>,
    size: (i32, i32),
    origin: (i32, i32),
    raster: Rasterizer,
}

/// Clip and origin, see [`Canvas::save`].
#[derive(Clone, Copy, Debug)]
pub struct State {
    clip: Rect,
    origin: (i32, i32),
}

/// Pixels plus the clip in device coordinates, always inside the bounds.
struct Target<'a> {
    pixels: &'a mut [u32],
    stride: usize,
    clip: Rect,
}

impl Target<'_> {
    /// Pixels `x0..x1` of row `y`; both must be inside the clip.
    #[inline]
    fn row(&mut self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        let start = y as usize * self.stride;
        &mut self.pixels[start + x0 as usize..start + x1 as usize]
    }
}

struct Solid<'t, 'a> {
    target: &'t mut Target<'a>,
    pixel: u32,
}

/// Like [`Solid`], but partly covered pixels weigh more, up to `gain / 256`
/// of `c · (1 - c)`. The counterpart of the text gamma for thin diagonals.
struct Toned<'t, 'a> {
    solid: Solid<'t, 'a>,
    gain: u32,
}

impl Toned<'_, '_> {
    fn tone(&self, cover: u8) -> u8 {
        let c = cover as u32;
        // At most 255: c + c · (255 - c) / 255 for the largest gain.
        (c + c * (255 - c) * self.gain / (255 * 256)) as u8
    }
}

impl SpanSink for Toned<'_, '_> {
    fn mask(&mut self, x: i32, y: i32, cover: &[u8]) {
        let mut buffer = [0u8; 64];
        for (i, part) in cover.chunks(64).enumerate() {
            for (out, &c) in buffer.iter_mut().zip(part) {
                *out = self.tone(c);
            }
            self.solid.mask(x + i as i32 * 64, y, &buffer[..part.len()]);
        }
    }

    fn run(&mut self, x: i32, y: i32, len: i32, cover: u8) {
        self.solid.run(x, y, len, self.tone(cover));
    }
}

impl SpanSink for Solid<'_, '_> {
    fn mask(&mut self, x: i32, y: i32, cover: &[u8]) {
        blend::fill_mask(
            self.target.row(y, x, x + cover.len() as i32),
            cover,
            self.pixel,
        );
    }

    fn run(&mut self, x: i32, y: i32, len: i32, cover: u8) {
        blend::fill(
            self.target.row(y, x, x + len),
            blend::scale_pixel(self.pixel, cover as u32),
        );
    }
}

/// 45° cuts of a rectangle in pixels, the shape of all Synordel surfaces.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Chamfer {
    pub top_left: i32,
    pub top_right: i32,
    pub bottom_right: i32,
    pub bottom_left: i32,
}

impl Chamfer {
    pub const NONE: Self = Self {
        top_left: 0,
        top_right: 0,
        bottom_right: 0,
        bottom_left: 0,
    };

    /// Windows and panels: one cut at the top left.
    pub const fn window(cut: i32) -> Self {
        Self {
            top_left: cut,
            ..Self::NONE
        }
    }

    /// Controls: cut at the top left and bottom right.
    pub const fn control(cut: i32) -> Self {
        Self {
            top_left: cut,
            bottom_right: cut,
            ..Self::NONE
        }
    }

    fn limit(self, r: &Rect) -> [f32; 4] {
        let max = r.w.min(r.h).max(0);
        [
            self.top_left,
            self.top_right,
            self.bottom_right,
            self.bottom_left,
        ]
        .map(|c| c.clamp(0, max) as f32)
    }
}

/// Outline of `r` moved inwards by `d`, with the diagonals moved by the same
/// distance, so that a line between two outlines has one width everywhere.
fn chamfered(path: &mut Path, r: &Rect, cuts: [f32; 4], d: f32, reverse: bool) {
    let (x0, y0) = (r.x as f32 + d, r.y as f32 + d);
    let (x1, y1) = (r.right() as f32 - d, r.bottom() as f32 - d);
    let [tl, tr, br, bl] = cuts.map(|c| (c - d * (2.0 - core::f32::consts::SQRT_2)).max(0.0));
    let mut points = [
        (x0, y0 + tl),
        (x0 + tl, y0),
        (x1 - tr, y0),
        (x1, y0 + tr),
        (x1, y1 - br),
        (x1 - br, y1),
        (x0 + bl, y1),
        (x0, y1 - bl),
    ];
    if reverse {
        points.reverse();
    }
    path.polygon(&points);
}

impl<'a> Canvas<'a> {
    /// `stride` in pixels. `None` if the memory is too small for the size.
    pub fn new(pixels: &'a mut [u32], width: u32, height: u32, stride: usize) -> Option<Self> {
        if !fits(pixels.len(), width, height, stride) {
            return None;
        }
        let size = (width as i32, height as i32);
        let clip = Rect::new(0, 0, size.0, size.1);
        Some(Self {
            target: Target {
                pixels,
                stride,
                clip,
            },
            size,
            origin: (0, 0),
            raster: Rasterizer::new(),
        })
    }

    /// Canvas over mapped memory with a stride in bytes, as in the compositor
    /// and display contracts. `None` if it is too small or not aligned.
    pub fn from_bytes(bytes: &'a mut [u8], width: u32, height: u32, stride: u32) -> Option<Self> {
        if !stride.is_multiple_of(4) {
            return None;
        }
        // SAFETY: every bit pattern is valid for both types.
        let (head, pixels, _) = unsafe { bytes.align_to_mut::<u32>() };
        if !head.is_empty() {
            return None;
        }
        Self::new(pixels, width, height, stride as usize / 4)
    }

    pub fn width(&self) -> i32 {
        self.size.0
    }

    pub fn height(&self) -> i32 {
        self.size.1
    }

    // Clip and origin ------------------------------------------------------

    /// Current clip relative to the origin.
    pub fn clip(&self) -> Rect {
        self.target.clip.translate(
            self.origin.0.saturating_neg(),
            self.origin.1.saturating_neg(),
        )
    }

    /// Whether drawing into `r` would change anything.
    pub fn is_visible(&self, r: Rect) -> bool {
        self.device(r).intersects(&self.target.clip)
    }

    pub fn save(&self) -> State {
        State {
            clip: self.target.clip,
            origin: self.origin,
        }
    }

    /// Returns to a state saved on this canvas.
    pub fn restore(&mut self, state: State) {
        self.target.clip = state
            .clip
            .intersect(&Rect::new(0, 0, self.size.0, self.size.1));
        self.origin = state.origin;
    }

    /// Narrows the clip; [`Canvas::restore`] widens it again.
    pub fn clip_to(&mut self, r: Rect) {
        self.target.clip = self.target.clip.intersect(&self.device(r));
    }

    /// Moves the origin by whole pixels.
    pub fn translate(&mut self, dx: i32, dy: i32) {
        self.origin = (
            self.origin.0.saturating_add(dx),
            self.origin.1.saturating_add(dy),
        );
    }

    /// Draws with the clip narrowed to `r`.
    pub fn clipped<R>(&mut self, r: Rect, draw: impl FnOnce(&mut Self) -> R) -> R {
        let state = self.save();
        self.clip_to(r);
        let result = draw(self);
        self.restore(state);
        result
    }

    /// Draws into `r` as if it were an own canvas: origin at its corner,
    /// nothing outside.
    pub fn inside<R>(&mut self, r: Rect, draw: impl FnOnce(&mut Self) -> R) -> R {
        let state = self.save();
        self.clip_to(r);
        self.translate(r.x, r.y);
        let result = draw(self);
        self.restore(state);
        result
    }

    /// Runs `draw` once for every rectangle of `damage` that is visible.
    pub fn for_damage(&mut self, damage: &Region, mut draw: impl FnMut(&mut Self)) {
        for &r in damage.rects() {
            if self.is_visible(r) {
                self.clipped(r, &mut draw);
            }
        }
    }

    fn device(&self, r: Rect) -> Rect {
        r.translate(self.origin.0, self.origin.1)
    }

    // Rectangles and lines -------------------------------------------------

    /// Replaces all pixels in the clip, including alpha.
    pub fn clear(&mut self, color: Color) {
        let (clip, pixel) = (self.target.clip, color.premultiplied());
        for y in clip.y..clip.bottom() {
            self.target.row(y, clip.x, clip.right()).fill(pixel);
        }
    }

    pub fn fill_rect(&mut self, r: Rect, color: Color) {
        let r = self.device(r).intersect(&self.target.clip);
        let pixel = color.premultiplied();
        for y in r.y..r.bottom() {
            blend::fill(self.target.row(y, r.x, r.right()), pixel);
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, len: i32, width: i32, color: Color) {
        self.fill_rect(Rect::new(x, y, len, width), color);
    }

    pub fn vline(&mut self, x: i32, y: i32, len: i32, width: i32, color: Color) {
        self.fill_rect(Rect::new(x, y, width, len), color);
    }

    /// Line of `width` pixels along the inside of `r`.
    pub fn stroke_rect(&mut self, r: Rect, width: i32, color: Color) {
        let width = width.max(0);
        if width.saturating_mul(2) >= r.w.min(r.h) {
            return self.fill_rect(r, color);
        }
        let inner = r.inset(width);
        self.fill_rect(Rect::from_edges(r.x, r.y, r.right(), inner.y), color);
        self.fill_rect(
            Rect::from_edges(r.x, inner.bottom(), r.right(), r.bottom()),
            color,
        );
        self.fill_rect(
            Rect::from_edges(r.x, inner.y, inner.x, inner.bottom()),
            color,
        );
        self.fill_rect(
            Rect::from_edges(inner.right(), inner.y, r.right(), inner.bottom()),
            color,
        );
    }

    pub fn fill_chamfer(&mut self, r: Rect, chamfer: Chamfer, color: Color) {
        if chamfer == Chamfer::NONE {
            return self.fill_rect(r, color);
        }
        if r.is_empty() || !self.is_visible(r) {
            return;
        }
        let mut path = Path::new();
        chamfered(&mut path, &r, chamfer.limit(&r), 0.0, false);
        self.fill_path(&path, &Transform::IDENTITY, FillRule::NonZero, color);
    }

    /// Line of `width` pixels along the inside of the chamfered rectangle.
    pub fn stroke_chamfer(&mut self, r: Rect, chamfer: Chamfer, width: i32, color: Color) {
        if chamfer == Chamfer::NONE {
            return self.stroke_rect(r, width, color);
        }
        if width <= 0 || r.is_empty() || !self.is_visible(r) {
            return;
        }
        if width.saturating_mul(2) >= r.w.min(r.h) {
            return self.fill_chamfer(r, chamfer, color);
        }
        let mut path = Path::new();
        chamfered(&mut path, &r, chamfer.limit(&r), 0.0, false);
        chamfered(&mut path, &r, chamfer.limit(&r), width as f32, true);
        self.fill_path(&path, &Transform::IDENTITY, FillRule::NonZero, color);
    }

    /// Filled shape with an inner line. Opaque lines are drawn first as a
    /// whole and covered by the filling, so that the background does not shine
    /// through where both meet on a diagonal.
    pub fn draw_chamfer(
        &mut self,
        r: Rect,
        chamfer: Chamfer,
        fill: Color,
        line: Color,
        width: i32,
    ) {
        if fill.is_opaque()
            && line.is_opaque()
            && width.saturating_mul(2) < r.w.min(r.h)
            && width > 0
        {
            self.fill_chamfer(r, chamfer, line);
            let mut path = Path::new();
            chamfered(&mut path, &r, chamfer.limit(&r), width as f32, false);
            self.fill_path(&path, &Transform::IDENTITY, FillRule::NonZero, fill);
        } else {
            self.fill_chamfer(r, chamfer, fill);
            self.stroke_chamfer(r, chamfer, width, line);
        }
    }

    // Paths ----------------------------------------------------------------

    pub fn fill_path(&mut self, path: &Path, transform: &Transform, rule: FillRule, color: Color) {
        let transform = self.to_device(transform);
        self.raster.begin(self.target.clip);
        self.raster.fill(path, &transform);
        self.finish(rule, color);
    }

    /// The width of the stroke scales with `transform`.
    pub fn stroke_path(
        &mut self,
        path: &Path,
        transform: &Transform,
        stroke: &Stroke,
        color: Color,
    ) {
        let transform = self.to_device(transform);
        self.raster.begin(self.target.clip);
        self.raster.stroke(path, &transform, stroke);
        self.finish(FillRule::NonZero, color);
    }

    /// Fills closed polygons given in canvas pixels, with corrected weight of
    /// the edges for light colours.
    pub(crate) fn fill_glyph(
        &mut self,
        polygons: impl FnOnce(&mut dyn FnMut(Point, Point)),
        color: Color,
    ) {
        let origin = Point::new(self.origin.0 as f32, self.origin.1 as f32);
        self.raster.begin(self.target.clip);
        polygons(&mut |a, b| self.raster.edge(a + origin, b + origin));
        let solid = Solid {
            target: &mut self.target,
            pixel: color.premultiplied(),
        };
        let gain = color.luma() as u32 * 5 / 8;
        self.raster
            .finish(FillRule::NonZero, &mut Toned { solid, gain });
    }

    fn to_device(&self, transform: &Transform) -> Transform {
        transform.then(&Transform::translate(
            self.origin.0 as f32,
            self.origin.1 as f32,
        ))
    }

    fn finish(&mut self, rule: FillRule, color: Color) {
        let pixel = color.premultiplied();
        if pixel != 0 {
            self.raster.finish(
                rule,
                &mut Solid {
                    target: &mut self.target,
                    pixel,
                },
            );
        }
    }

    // Images ---------------------------------------------------------------

    /// Draws `image` with its top left corner at `x`, `y`.
    pub fn draw_image(&mut self, image: &ImageRef<'_>, x: i32, y: i32, opacity: u8) {
        self.each_row(image, x, y, |dst, src| {
            blend::blit_opacity(dst, src, opacity)
        });
    }

    /// Copies `image` including its alpha, without blending.
    pub fn copy_image(&mut self, image: &ImageRef<'_>, x: i32, y: i32) {
        self.each_row(image, x, y, |dst, src| dst.copy_from_slice(src));
    }

    fn each_row(&mut self, image: &ImageRef<'_>, x: i32, y: i32, op: impl Fn(&mut [u32], &[u32])) {
        let at = self.device(Rect::new(x, y, image.width as i32, image.height as i32));
        let r = at.intersect(&self.target.clip);
        for y in r.y..r.bottom() {
            // Saturated positions at the edge of the number range can be
            // further away than the image is wide; 64 bit keeps this exact.
            let from = (r.x as i64 - at.x as i64) as usize;
            let source = image.row((y as i64 - at.y as i64) as u32);
            op(
                self.target.row(y, r.x, r.right()),
                &source[from..from + r.w as usize],
            );
        }
    }

    /// Draws `image` stretched to `to`.
    pub fn draw_image_scaled(&mut self, image: &ImageRef<'_>, to: Rect, opacity: u8) {
        if (to.w, to.h) == (image.width as i32, image.height as i32) {
            return self.draw_image(image, to.x, to.y, opacity);
        }
        let to = self.device(to);
        let part = to.intersect(&self.target.clip);
        if part.is_empty() || opacity == 0 {
            return;
        }
        let local = Rect::new(part.x - to.x, part.y - to.y, part.w, part.h);
        let target = &mut self.target;
        scale::resample(image, to.w as u32, to.h as u32, local, |y, row| {
            blend::blit_opacity(target.row(to.y + y, part.x, part.right()), row, opacity);
        });
    }

    /// Moves the content of `r` by `dx`, `dy`; what leaves `r` is lost and the
    /// uncovered part keeps its old pixels. For scrolling.
    pub fn scroll(&mut self, r: Rect, dx: i32, dy: i32) {
        let area = self.device(r).intersect(&self.target.clip);
        let to = area.translate(dx, dy).intersect(&area);
        if to.is_empty() {
            return;
        }
        let stride = self.target.stride;
        let mut copy = |y: i32| {
            let from = (y - dy) as usize * stride + (to.x - dx) as usize;
            let start = y as usize * stride + to.x as usize;
            self.target
                .pixels
                .copy_within(from..from + to.w as usize, start);
        };
        if dy > 0 {
            (to.y..to.bottom()).rev().for_each(&mut copy);
        } else {
            (to.y..to.bottom()).for_each(&mut copy);
        }
    }

    // Coverage masks -------------------------------------------------------

    /// Blends `color` through an 8-bit coverage bitmap of `width` pixels per
    /// row. `tone` maps the stored coverage, for text gamma.
    pub fn draw_mask(
        &mut self,
        mask: &[u8],
        width: u32,
        x: i32,
        y: i32,
        tone: Option<&[u8; 256]>,
        color: Color,
    ) {
        if width == 0 || width > i32::MAX as u32 {
            return;
        }
        let height = (mask.len() / width as usize).min(i32::MAX as usize) as i32;
        let at = self.device(Rect::new(x, y, width as i32, height));
        let r = at.intersect(&self.target.clip);
        let pixel = color.premultiplied();
        for y in r.y..r.bottom() {
            let from = (y as i64 - at.y as i64) as usize * width as usize
                + (r.x as i64 - at.x as i64) as usize;
            let cover = &mask[from..from + r.w as usize];
            let dst = self.target.row(y, r.x, r.right());
            match tone {
                None => blend::fill_mask(dst, cover, pixel),
                Some(tone) => {
                    let mut buffer = [0u8; 64];
                    for (dst, cover) in dst.chunks_mut(64).zip(cover.chunks(64)) {
                        for (out, &c) in buffer.iter_mut().zip(cover) {
                            *out = tone[c as usize];
                        }
                        blend::fill_mask(dst, &buffer[..cover.len()], pixel);
                    }
                }
            }
        }
    }
}

/// Coverage of `path` as a bitmap: for glyphs and boot graphics.
pub fn rasterize_mask(raster: &mut Rasterizer, area: Rect, mask: &mut [u8]) {
    struct Mask<'m>(&'m mut [u8], Rect);
    impl Mask<'_> {
        fn at(&mut self, x: i32, y: i32, len: usize) -> &mut [u8] {
            let start = (y - self.1.y) as usize * self.1.w as usize + (x - self.1.x) as usize;
            &mut self.0[start..start + len]
        }
    }
    impl SpanSink for Mask<'_> {
        fn mask(&mut self, x: i32, y: i32, cover: &[u8]) {
            self.at(x, y, cover.len()).copy_from_slice(cover);
        }
        fn run(&mut self, x: i32, y: i32, len: i32, cover: u8) {
            self.at(x, y, len as usize).fill(cover);
        }
    }
    raster.finish(FillRule::NonZero, &mut Mask(mask, area));
}
