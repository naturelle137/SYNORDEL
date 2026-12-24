//! Outlines of the brand mark and the wordmark.

use crate::canvas::Canvas;
use crate::color::Color;
use crate::geom::Transform;
use crate::path::{FillRule, PathData, Verb::*};

include!("../../../brand/generated/brand.rs");

impl Canvas<'_> {
    /// Fills a brand outline with its top left corner at `x`, `y`, scaled to
    /// `height` pixels. The mark is sharp at multiples of 25 pixels.
    pub fn draw_outline(&mut self, outline: &PathData, x: f32, y: f32, height: f32, color: Color) {
        let transform = Transform::scale_translate(height / outline.height, x, y);
        self.fill_path(&outline.to_path(), &transform, FillRule::NonZero, color);
    }
}
