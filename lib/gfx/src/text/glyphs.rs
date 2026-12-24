//! Fonts of a component and the cache of rendered glyphs.

use super::font::{Features, Font, FontError};
use super::gamma;
use crate::canvas::{Canvas, rasterize_mask};
use crate::color::Color;
use crate::geom::{Point, Rect, Transform};
use crate::math;
use crate::path::{FillRule, Path};
use crate::raster::Rasterizer;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

/// Font inside one [`FontSystem`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FontId(u8);

/// Glyphs start at quarter pixels. More steps are invisible, fewer make the
/// spacing uneven.
const STEPS: i32 = 4;

/// Larger glyphs are drawn as paths: they are rare and would fill the cache.
const MAX_CACHED_SIZE: f32 = 96.0;

#[derive(Clone, Copy, Default)]
struct Bitmap {
    /// Start in the byte store; `width` pixels per row.
    start: u32,
    width: u16,
    height: u16,
    /// From the pen position to the top left corner.
    left: i16,
    top: i16,
}

/// Open-addressing table plus the bitmap bytes.
#[derive(Default)]
struct Generation {
    /// Key 0 is free. The length is a power of two.
    slots: Vec<(u64, Bitmap)>,
    used: usize,
    bytes: Vec<u8>,
}

impl Generation {
    fn slot(&self, key: u64) -> usize {
        let mask = self.slots.len() - 1;
        let mut i = (key.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & mask;
        while self.slots[i].0 != 0 && self.slots[i].0 != key {
            i = (i + 1) & mask;
        }
        i
    }

    fn get(&self, key: u64) -> Option<Bitmap> {
        if self.slots.is_empty() {
            return None;
        }
        let (found, bitmap) = self.slots[self.slot(key)];
        (found == key).then_some(bitmap)
    }

    fn insert(&mut self, key: u64, bitmap: Bitmap) {
        if self.used * 4 >= self.slots.len() * 3 {
            let size = (self.slots.len() * 2).max(256);
            let old = core::mem::replace(&mut self.slots, vec![(0, Bitmap::default()); size]);
            for (key, bitmap) in old.into_iter().filter(|s| s.0 != 0) {
                let i = self.slot(key);
                self.slots[i] = (key, bitmap);
            }
        }
        let i = self.slot(key);
        self.slots[i] = (key, bitmap);
        self.used += 1;
    }
}

/// Two generations: when the new one is full, the old one is dropped, except
/// for what was used in between. Keeps visible text cached without a list of
/// access times.
struct Cache {
    new: Generation,
    old: Generation,
    limit: usize,
}

impl Cache {
    fn get(&mut self, key: u64) -> Option<Bitmap> {
        if let Some(bitmap) = self.new.get(key) {
            return Some(bitmap);
        }
        let mut bitmap = self.old.get(key)?;
        let len = bitmap.width as usize * bitmap.height as usize;
        let start = bitmap.start as usize;
        bitmap.start = self.new.bytes.len() as u32;
        self.new
            .bytes
            .extend_from_slice(&self.old.bytes[start..start + len]);
        self.new.insert(key, bitmap);
        Some(bitmap)
    }

    fn make_room(&mut self) {
        let size = self.new.bytes.len() + self.new.slots.len() * size_of::<(u64, Bitmap)>();
        if size > self.limit / 2 {
            self.old = core::mem::take(&mut self.new);
        }
    }
}

/// Fonts, fallback order and glyph cache of a component. Sizes are device
/// pixels per em.
pub struct FontSystem {
    fonts: Vec<Font>,
    fallback: Vec<FontId>,
    cache: Cache,
    curves: [Option<Box<gamma::Curve>>; gamma::LEVELS],
    raster: Rasterizer,
    path: Path,
    rendered: u64,
}

impl Default for FontSystem {
    fn default() -> Self {
        Self::new()
    }
}

impl FontSystem {
    /// Bytes for rendered glyphs: several sizes and weights of a full
    /// character set at 200 %.
    pub const DEFAULT_CACHE: usize = 4 << 20;

    pub fn new() -> Self {
        Self::with_cache(Self::DEFAULT_CACHE)
    }

    pub fn with_cache(bytes: usize) -> Self {
        Self {
            fonts: Vec::new(),
            fallback: Vec::new(),
            cache: Cache {
                new: Generation::default(),
                old: Generation::default(),
                limit: bytes,
            },
            curves: [const { None }; gamma::LEVELS],
            raster: Rasterizer::new(),
            path: Path::new(),
            rendered: 0,
        }
    }

    pub fn add(&mut self, data: &'static [u8]) -> Result<FontId, FontError> {
        let id = u8::try_from(self.fonts.len()).map_err(|_| FontError::TooMany)?;
        self.fonts.push(Font::new(data)?);
        Ok(FontId(id))
    }

    /// Fonts to try in this order when the wanted one lacks a character.
    pub fn set_fallback(&mut self, fonts: &[FontId]) {
        self.fallback = fonts.to_vec();
    }

    /// The font behind `id`. Ids come from [`FontSystem::add`] of this system;
    /// a foreign one is a programming error and panics.
    pub fn font(&self, id: FontId) -> &Font {
        &self.fonts[id.0 as usize]
    }

    /// Font and glyph for `c`. If no font has it, the replacement box of the
    /// wanted font.
    pub fn resolve(&self, font: FontId, c: char, features: Features) -> (FontId, u16) {
        let found = core::iter::once(&font)
            .chain(&self.fallback)
            .find_map(|&id| self.font(id).glyph(c).map(|glyph| (id, glyph)));
        match found {
            Some((id, glyph)) => (id, self.font(id).substitute(glyph, features)),
            None => (font, 0),
        }
    }

    /// Number of glyphs rendered so far; constant while the cache serves all.
    pub fn rendered(&self) -> u64 {
        self.rendered
    }

    fn bitmap(&mut self, font: FontId, glyph: u16, size: f32, step: i32) -> Bitmap {
        // 1/16 px steps in size keep animated zooms from flooding the cache.
        let sixteenths = math::round_i(size * 16.0) as u64;
        let key =
            1 << 63 | (font.0 as u64) << 40 | (glyph as u64) << 24 | sixteenths << 8 | step as u64;
        if let Some(bitmap) = self.cache.get(key) {
            return bitmap;
        }
        self.cache.make_room();
        self.rendered += 1;
        self.path.clear();
        let dx = step as f32 / STEPS as f32;
        self.fonts[font.0 as usize].append_aligned_outline(
            glyph,
            sixteenths as f32 / 16.0,
            dx,
            &mut self.path,
        );
        let area = self.path.bounds();
        // A damaged font can place points anywhere; such a glyph stays blank.
        let sane = Rect::new(-2048, -2048, 4096, 4096).contains_rect(&area);
        let area = if sane { area } else { Rect::EMPTY };
        // Rows of whole blending steps: the empty columns are cheaper than
        // finishing each row pixel by pixel.
        let area = Rect::new(area.x, area.y, (area.w + 7) & !7, area.h);
        let store = &mut self.cache.new.bytes;
        let bitmap = Bitmap {
            start: store.len() as u32,
            width: area.w as u16,
            height: area.h as u16,
            left: area.x as i16,
            top: area.y as i16,
        };
        store.resize(store.len() + area.area() as usize, 0);
        self.raster.begin(area);
        self.raster.fill(&self.path, &Transform::IDENTITY);
        rasterize_mask(&mut self.raster, area, &mut store[bitmap.start as usize..]);
        self.cache.new.insert(key, bitmap);
        bitmap
    }
}

impl Canvas<'_> {
    /// Draws one glyph with its origin at `x` on the baseline `y`. For text
    /// use [`crate::TextLayout`]; this is for fixed grids like the console.
    pub fn draw_glyph(
        &mut self,
        fonts: &mut FontSystem,
        font: FontId,
        glyph: u16,
        size: f32,
        (x, y): (f32, i32),
        color: Color,
    ) {
        // Also catches NaN.
        if !(size > 0.0 && x.abs() < 1e6) {
            return;
        }
        if size > MAX_CACHED_SIZE {
            let mut path = Path::new();
            fonts.font(font).append_outline(
                glyph,
                size,
                &Transform::translate(x, y as f32),
                &mut path,
            );
            return self.fill_path(&path, &Transform::IDENTITY, FillRule::NonZero, color);
        }
        let quarters = math::round_i(x * STEPS as f32);
        let bitmap = fonts.bitmap(font, glyph, size, quarters.rem_euclid(STEPS));
        if bitmap.width == 0 {
            return;
        }
        let level = gamma::level(color.luma());
        let curve = fonts.curves[level].get_or_insert_with(|| Box::new(gamma::curve(level)));
        let start = bitmap.start as usize;
        let len = bitmap.width as usize * bitmap.height as usize;
        self.draw_mask(
            &fonts.cache.new.bytes[start..start + len],
            bitmap.width as u32,
            quarters.div_euclid(STEPS) + bitmap.left as i32,
            y.saturating_add(bitmap.top as i32),
            Some(curve),
            color,
        );
    }

    /// Draws one character centred in `cell`, on the baseline that centres
    /// capitals. For symbols like key names on a button.
    pub fn draw_char_centered(
        &mut self,
        fonts: &mut FontSystem,
        font: FontId,
        c: char,
        size: f32,
        cell: Rect,
        color: Color,
    ) {
        let (font, glyph) = fonts.resolve(font, c, Features::NONE);
        let (advance, cap) = (
            fonts.font(font).advance(glyph, size),
            fonts.font(font).metrics(size).cap_height,
        );
        let at = Point::new(
            cell.x as f32 + (cell.w as f32 - advance) * 0.5,
            cell.y as f32 + (cell.h as f32 + cap) * 0.5,
        );
        self.draw_glyph(fonts, font, glyph, size, (at.x, math::round_i(at.y)), color);
    }
}
