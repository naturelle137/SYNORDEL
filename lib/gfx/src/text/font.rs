//! One font file: metrics, characters, outlines, kerning and marks.

use crate::geom::Transform;
use crate::math;
use crate::path::Path;
use alloc::vec::Vec;
use ttf_parser::gpos::{PairAdjustment, PositioningSubtable};
use ttf_parser::gsub::{SingleSubstitution, SubstitutionSubtable};
use ttf_parser::opentype_layout::LayoutTable;
use ttf_parser::{Face, GlyphId, OutlineBuilder, Tag};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontError {
    /// Not a TrueType or OpenType font, or damaged.
    Malformed,
    /// More than 255 fonts in one system.
    TooMany,
}

/// Optional glyph forms.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Features(u8);

impl Features {
    pub const NONE: Self = Self(0);
    /// Figures of equal width, for tables, clocks and counters.
    pub const TABULAR: Self = Self(1);
    /// Zero with a stroke, for identifiers.
    pub const SLASHED_ZERO: Self = Self(2);
    /// Punctuation raised to the height of capitals.
    pub const CAPITALS: Self = Self(4);

    const TAGS: [(u8, Tag); 3] = [
        (1, Tag::from_bytes(b"tnum")),
        (2, Tag::from_bytes(b"zero")),
        (4, Tag::from_bytes(b"case")),
    ];

    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// Vertical metrics in pixels for one size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    /// Above the baseline.
    pub ascent: f32,
    /// Below the baseline, positive.
    pub descent: f32,
    pub cap_height: f32,
    pub x_height: f32,
    /// Top of the underline below the baseline, positive.
    pub underline_offset: f32,
    pub underline_width: f32,
}

/// Characters looked up without the character map of the font.
const FAST: usize = 0x500;

pub struct Font {
    face: Face<'static>,
    em: f32,
    fast: Vec<u16>,
    kerning: Vec<Vec<KernTable>>,
    /// GPOS lookups of the `mark` feature.
    marks: Vec<u16>,
    /// GSUB lookups per entry of `Features::TAGS`.
    forms: [Vec<u16>; 3],
    /// Vertical alignment zones in font units: flat height, overshoot limit.
    zones: Vec<(f32, f32)>,
}

/// Lookups of `feature`, for all scripts: the fonts of the system use the
/// same ones for Latin, Greek and Cyrillic, listed per script.
fn lookups(table: Option<LayoutTable<'static>>, feature: Tag) -> Vec<u16> {
    let mut list = Vec::new();
    if let Some(table) = table {
        for entry in table.features {
            if entry.tag == feature {
                list.extend(entry.lookup_indices);
            }
        }
    }
    list.sort_unstable();
    list.dedup();
    list
}

/// One subtable with coverage and classes unpacked: kerning is asked for
/// every pair of characters, and nearly all of them have none.
struct KernTable {
    pairs: PairAdjustment<'static>,
    /// Per glyph 0 = not covered, else 1 + index of its pair set (format 1)
    /// or class (format 2).
    left: Vec<u16>,
    /// Class per glyph, format 2 only.
    right: Vec<u16>,
}

impl KernTable {
    fn get(&self, left: u16, right: u16) -> Option<i16> {
        let row = self.left.get(left as usize)?.checked_sub(1)?;
        let value = match &self.pairs {
            PairAdjustment::Format1 { sets, .. } => sets.get(row)?.get(GlyphId(right))?,
            PairAdjustment::Format2 { matrix, .. } => {
                matrix.get((row, *self.right.get(right as usize)?))?
            }
        };
        Some(value.0.x_advance)
    }
}

/// Tables of the `kern` feature, one list per lookup.
fn kerning(gpos: Option<LayoutTable<'static>>, glyphs: u16) -> Vec<Vec<KernTable>> {
    let Some(table) = gpos else {
        return Vec::new();
    };
    let unpack = |subtable| {
        let PositioningSubtable::Pair(pairs) = subtable else {
            return None;
        };
        let all = || (0..glyphs).map(GlyphId);
        let (left, right) = match &pairs {
            PairAdjustment::Format1 { coverage, .. } => (
                all()
                    .map(|g| coverage.get(g).map_or(0, |i| i + 1))
                    .collect(),
                Vec::new(),
            ),
            PairAdjustment::Format2 {
                coverage, classes, ..
            } => {
                let left = |g| {
                    coverage
                        .get(g)
                        .map_or(0, |_| classes.0.get(g).saturating_add(1))
                };
                (
                    all().map(left).collect(),
                    all().map(|g| classes.1.get(g)).collect(),
                )
            }
        };
        Some(KernTable { pairs, left, right })
    };
    lookups(gpos, Tag::from_bytes(b"kern"))
        .into_iter()
        .filter_map(|i| table.lookups.get(i))
        .map(|lookup| {
            lookup
                .subtables
                .into_iter::<PositioningSubtable>()
                .filter_map(unpack)
                .collect()
        })
        .collect()
}

impl Font {
    /// Reads a font that stays mapped, for example from the system bundle.
    pub fn new(data: &'static [u8]) -> Result<Self, FontError> {
        let face = Face::parse(data, 0).map_err(|_| FontError::Malformed)?;
        let em = face.units_per_em() as f32;
        let (gpos, gsub) = (face.tables().gpos, face.tables().gsub);
        let mut font = Self {
            em,
            fast: Vec::new(),
            kerning: kerning(gpos, face.number_of_glyphs()),
            marks: lookups(gpos, Tag::from_bytes(b"mark")),
            forms: Features::TAGS.map(|(_, tag)| lookups(gsub, tag)),
            zones: Vec::new(),
            face,
        };
        font.fast = (0..FAST as u32)
            .map(|c| {
                char::from_u32(c)
                    .and_then(|c| font.face.glyph_index(c))
                    .map_or(0, |g| g.0)
            })
            .collect();
        font.zones = font.find_zones();
        Ok(font)
    }

    /// Glyph of `c` or `None` if the font lacks it.
    pub fn glyph(&self, c: char) -> Option<u16> {
        match self.fast.get(c as usize) {
            Some(0) => None,
            Some(&glyph) => Some(glyph),
            None => self.face.glyph_index(c).map(|g| g.0),
        }
    }

    /// Replaces `glyph` by the forms `features` ask for.
    pub fn substitute(&self, glyph: u16, features: Features) -> u16 {
        let Some(gsub) = self
            .face
            .tables()
            .gsub
            .filter(|_| features != Features::NONE)
        else {
            return glyph;
        };
        let mut glyph = GlyphId(glyph);
        for ((bit, _), lookups) in Features::TAGS.iter().zip(&self.forms) {
            if features.0 & bit == 0 {
                continue;
            }
            for lookup in lookups.iter().filter_map(|&i| gsub.lookups.get(i)) {
                let found = lookup
                    .subtables
                    .into_iter::<SubstitutionSubtable>()
                    .find_map(|table| {
                        let SubstitutionSubtable::Single(single) = table else {
                            return None;
                        };
                        match single {
                            SingleSubstitution::Format1 { coverage, delta } => coverage
                                .contains(glyph)
                                .then(|| GlyphId((glyph.0 as i32 + delta as i32) as u16)),
                            SingleSubstitution::Format2 {
                                coverage,
                                substitutes,
                            } => substitutes.get(coverage.get(glyph)?),
                        }
                    });
                glyph = found.unwrap_or(glyph);
            }
        }
        glyph.0
    }

    /// Advance in font units.
    pub fn advance_units(&self, glyph: u16) -> i32 {
        self.face.glyph_hor_advance(GlyphId(glyph)).unwrap_or(0) as i32
    }

    /// Advance in pixels at `size` pixels per em.
    pub fn advance(&self, glyph: u16, size: f32) -> f32 {
        self.advance_units(glyph) as f32 * size / self.em
    }

    pub fn units_per_em(&self) -> f32 {
        self.em
    }

    /// Kerning between two glyphs in font units.
    pub fn kerning_units(&self, left: u16, right: u16) -> i32 {
        // In every lookup the first table that knows the pair decides.
        let lookup = |tables: &Vec<KernTable>| {
            tables.iter().find_map(|t| t.get(left, right)).unwrap_or(0) as i32
        };
        self.kerning.iter().map(lookup).sum()
    }

    /// Position of the mark glyph relative to the origin of `base` in font
    /// units (y upwards), if the font has anchors for the pair.
    pub fn mark_offset(&self, base: u16, mark: u16) -> Option<(i32, i32)> {
        let (base, mark) = (GlyphId(base), GlyphId(mark));
        let gpos = self.face.tables().gpos?;
        self.marks
            .iter()
            .filter_map(|&i| gpos.lookups.get(i))
            .find_map(|lookup| {
                lookup
                    .subtables
                    .into_iter::<PositioningSubtable>()
                    .find_map(|table| {
                        let PositioningSubtable::MarkToBase(table) = table else {
                            return None;
                        };
                        let (class, own) = table.marks.get(table.mark_coverage.get(mark)?)?;
                        let to = table.anchors.get(table.base_coverage.get(base)?, class)?;
                        Some((to.x as i32 - own.x as i32, to.y as i32 - own.y as i32))
                    })
            })
    }

    pub fn metrics(&self, size: f32) -> Metrics {
        let k = size / self.em;
        let height =
            |units: Option<i16>, fallback: f32| units.map_or(fallback * size, |u| u as f32 * k);
        let underline = self.face.underline_metrics();
        Metrics {
            ascent: self.face.ascender() as f32 * k,
            descent: -self.face.descender() as f32 * k,
            cap_height: height(self.face.capital_height(), 0.72),
            x_height: height(self.face.x_height(), 0.54),
            underline_offset: underline.map_or(0.1 * size, |u| (-u.position as f32) * k),
            underline_width: underline.map_or(0.07 * size, |u| u.thickness as f32 * k),
        }
    }

    /// Left edge of the ink in font units, 0 for empty glyphs.
    pub fn outline_left(&self, glyph: u16) -> f32 {
        self.face
            .glyph_bounding_box(GlyphId(glyph))
            .map_or(0.0, |b| b.x_min as f32)
    }

    /// Appends the outline at `size` in pixels, y downwards, moved by
    /// `transform` afterwards.
    pub fn append_outline(&self, glyph: u16, size: f32, transform: &Transform, path: &mut Path) {
        let k = size / self.em;
        let map = |x: f32, y: f32| {
            let p = transform.apply(crate::Point::new(x * k, -y * k));
            (p.x, p.y)
        };
        self.face
            .outline_glyph(GlyphId(glyph), &mut Builder(path, map));
    }

    /// Heights the eye reads as lines: baseline, x-height, capitals and
    /// ascenders, with the overshoot of round letters.
    fn find_zones(&self) -> Vec<(f32, f32)> {
        let highest = |c: char| {
            let glyph = self.glyph(c)?;
            self.face
                .glyph_bounding_box(GlyphId(glyph))
                .map(|b| b.y_max as f32)
        };
        let mut zones = Vec::from([(0.0, 0.0)]);
        for (flat, round) in [('x', 'o'), ('H', 'O'), ('l', 'l')] {
            if let (Some(flat), Some(round)) = (highest(flat), highest(round))
                && zones.last().is_some_and(|z| flat > z.0 + z.1 + 1.0)
            {
                zones.push((flat, (round - flat).clamp(0.0, 0.03 * self.em)));
            }
        }
        zones
    }

    /// Outline for a small bitmap: like [`Font::append_outline`], but with the
    /// alignment zones on whole pixels. Horizontal shapes stay untouched, so
    /// spacing remains that of the design.
    pub(crate) fn append_aligned_outline(&self, glyph: u16, size: f32, dx: f32, path: &mut Path) {
        let k = size / self.em;
        let zones: Vec<(f32, f32, f32)> = self
            .zones
            .iter()
            .map(|&(flat, over)| (flat, over, math::round_i(flat * k) as f32))
            .collect();
        let map = |x: f32, y: f32| (x * k + dx, -align(&zones, y, k));
        self.face
            .outline_glyph(GlyphId(glyph), &mut Builder(path, map));
    }
}

/// Maps a height in font units to pixels. `zones`: flat height, overshoot,
/// aligned pixel height, ascending.
fn align(zones: &[(f32, f32, f32)], y: f32, k: f32) -> f32 {
    let Some(&(first, over, px)) = zones.first() else {
        return y * k;
    };
    // Overshoot below half a pixel only blurs the edge.
    let flatten = |over: f32| if over * k < 0.5 { over } else { 0.0 };
    if y <= first {
        // Rounds of o and e reach as far below the baseline as above.
        let limit = flatten(zones.get(1).map_or(over, |z| z.1));
        return px - (first - y - limit).max(0.0) * k;
    }
    for pair in zones.windows(2) {
        let ((lo, lo_over, lo_px), (hi, _, hi_px)) = (pair[0], pair[1]);
        if y <= hi {
            let from = lo + flatten(lo_over);
            return if y <= from {
                lo_px
            } else {
                lo_px + (y - from) / (hi - from) * (hi_px - lo_px)
            };
        }
    }
    let &(last, over, px) = zones.last().unwrap_or(&zones[0]);
    let from = last + flatten(over);
    if y <= from { px } else { px + (y - from) * k }
}

struct Builder<'p, F>(&'p mut Path, F);

impl<F: Fn(f32, f32) -> (f32, f32)> OutlineBuilder for Builder<'_, F> {
    fn move_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.1(x, y);
        self.0.move_to(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let (x, y) = self.1(x, y);
        self.0.line_to(x, y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        let ((cx, cy), (x, y)) = (self.1(cx, cy), self.1(x, y));
        self.0.quad_to(cx, cy, x, y);
    }
    fn curve_to(&mut self, ax: f32, ay: f32, bx: f32, by: f32, x: f32, y: f32) {
        let ((ax, ay), (bx, by), (x, y)) = (self.1(ax, ay), self.1(bx, by), self.1(x, y));
        self.0.cubic_to(ax, ay, bx, by, x, y);
    }
    fn close(&mut self) {
        self.0.close();
    }
}
