//! The system icons: two-tone polygons on a 24 unit grid.
//!
//! `tools/assets` compiles the SVG sources in `brand/icons` to
//! `brand/generated/icons.rs`. Icons carry roles instead of colours; the theme
//! decides what "primary" and "accent" look like.

use crate::canvas::Canvas;
use crate::color::Color;
use crate::geom::Point;
use crate::math;
use alloc::vec::Vec;

mod generated {
    include!("../../../brand/generated/icons.rs");
}

/// Side of the construction grid.
pub const GRID: f32 = 24.0;
/// Coordinates are stored in 1/128 grid units.
pub const UNITS: f32 = 128.0;

/// Drawing sizes up to this many pixels are aligned to the pixel grid.
const FIT_LIMIT: i32 = 40;

/// One icon. Drawing data: for each layer `role | contours << 1`, for each
/// contour its number of points and the points. Outer contours run clockwise,
/// holes counter-clockwise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Icon {
    name: &'static str,
    data: &'static [i16],
}

struct Contour {
    accent: bool,
    points: &'static [[i16; 2]],
}

impl Icon {
    /// Looks up a system icon, for example `object` or `close`. The aliases
    /// `settings` and `search` name `configuration` and `discovery`.
    pub fn named(name: &str) -> Option<Icon> {
        let name = match name {
            "settings" => "configuration",
            "search" => "discovery",
            other => other,
        };
        let at = generated::INDEX
            .binary_search_by(|entry| entry.0.cmp(name))
            .ok()?;
        let (name, start, len) = generated::INDEX[at];
        Some(Icon {
            name,
            data: &generated::DATA[start as usize..start as usize + len as usize],
        })
    }

    /// All icons in alphabetical order.
    pub fn all() -> impl Iterator<Item = Icon> {
        generated::INDEX
            .iter()
            .filter_map(|entry| Icon::named(entry.0))
    }

    pub fn name(&self) -> &'static str {
        self.name
    }

    fn contours(&self) -> impl Iterator<Item = Contour> {
        let mut data = self.data;
        let mut layer = (false, 0);
        core::iter::from_fn(move || {
            if layer.1 == 0 {
                let (&head, rest) = data.split_first()?;
                layer = (head & 1 == 1, head >> 1);
                data = rest;
            }
            let (&count, rest) = data.split_first()?;
            let (points, rest) = rest.split_at_checked(count as usize * 2)?;
            data = rest;
            layer.1 -= 1;
            Some(Contour {
                accent: layer.0,
                points: points.as_chunks::<2>().0,
            })
        })
    }
}

/// Monotone map from grid units to pixels along one axis that puts straight
/// edges on pixel borders and gives lines a whole width. Diagonals between
/// them follow.
struct Fit {
    scale: f32,
    /// Grid position and pixel position, ascending.
    anchors: Vec<(i16, f32)>,
}

impl Fit {
    /// `axis` 0 for x, 1 for y.
    fn new(icon: &Icon, axis: usize, size: i32) -> Self {
        let scale = size as f32 / (GRID * UNITS);
        let mut fit = Self {
            scale,
            anchors: Vec::new(),
        };
        if size > FIT_LIMIT {
            return fit;
        }
        // Straight edges: position, extent, whether the inside follows.
        let mut edges: Vec<(i16, i16, i16, bool)> = Vec::new();
        for contour in icon.contours() {
            let mut from = contour.points[contour.points.len() - 1];
            for &to in contour.points {
                let (a, b) = (from[1 - axis], to[1 - axis]);
                if from[axis] == to[axis] && a != b {
                    edges.push((from[axis], a.min(b), a.max(b), (a < b) == (axis == 1)));
                }
                from = to;
            }
        }
        // Lines first: their width must stay even across the icon.
        let widest = (4.0 * UNITS) as i16;
        let mut lines: Vec<(i16, i16)> = Vec::new();
        for lo in edges.iter().filter(|e| e.3) {
            let opposite = edges
                .iter()
                .filter(|e| !e.3 && e.0 > lo.0 && e.1 < lo.2 && e.2 > lo.1);
            if let Some(hi) = opposite.map(|e| e.0).min()
                && hi - lo.0 <= widest
            {
                lines.push((lo.0, hi));
            }
        }
        lines.sort_unstable();
        for (lo, hi) in lines {
            let width = math::round_i((hi - lo) as f32 * scale).max(1) as f32;
            match (fit.anchor(lo), fit.anchor(hi)) {
                (None, None) => {
                    let start = math::round_i((lo + hi) as f32 * 0.5 * scale - width * 0.5) as f32;
                    fit.anchors.push((lo, start));
                    fit.anchors.push((hi, start + width));
                }
                (Some(start), None) => fit.anchors.push((hi, start + width)),
                (None, Some(end)) => fit.anchors.push((lo, end - width)),
                _ => {}
            }
        }
        for edge in edges {
            if fit.anchor(edge.0).is_none() {
                fit.anchors
                    .push((edge.0, math::round_i(edge.0 as f32 * scale) as f32));
            }
        }
        fit.anchors.sort_unstable_by_key(|a| a.0);
        for i in 1..fit.anchors.len() {
            fit.anchors[i].1 = fit.anchors[i].1.max(fit.anchors[i - 1].1);
        }
        fit
    }

    fn anchor(&self, at: i16) -> Option<f32> {
        self.anchors.iter().find(|a| a.0 == at).map(|a| a.1)
    }

    fn map(&self, v: i16) -> f32 {
        let next = self.anchors.partition_point(|a| a.0 < v);
        let free = |a: &(i16, f32)| a.1 + (v - a.0) as f32 * self.scale;
        match (
            next.checked_sub(1).map(|i| &self.anchors[i]),
            self.anchors.get(next),
        ) {
            (None, None) => v as f32 * self.scale,
            (Some(a), None) | (None, Some(a)) => free(a),
            (Some(a), Some(b)) => a.1 + (b.1 - a.1) * (v - a.0) as f32 / (b.0 - a.0) as f32,
        }
    }
}

impl Canvas<'_> {
    /// Draws `icon` into the square of `size` pixels at `x`, `y`. Pass the
    /// same colour twice for the monochrome form.
    pub fn draw_icon(
        &mut self,
        icon: &Icon,
        x: i32,
        y: i32,
        size: i32,
        primary: Color,
        accent: Color,
    ) {
        if size <= 0 || !self.is_visible(crate::Rect::new(x, y, size, size)) {
            return;
        }
        let (across, down) = (Fit::new(icon, 0, size), Fit::new(icon, 1, size));
        let origin = Point::new(x as f32, y as f32);
        let mut contours = icon.contours().peekable();
        while let Some(accented) = contours.peek().map(|c| c.accent) {
            self.fill_glyph(
                |edge| {
                    while let Some(contour) = contours.next_if(|c| c.accent == accented) {
                        let at =
                            |p: [i16; 2]| Point::new(across.map(p[0]), down.map(p[1])) + origin;
                        let mut from = at(contour.points[contour.points.len() - 1]);
                        for &p in contour.points {
                            let to = at(p);
                            edge(from, to);
                            from = to;
                        }
                    }
                },
                if accented { accent } else { primary },
            );
        }
    }
}
