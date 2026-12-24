//! Sizes of the window decoration in device pixels.

use synordel_gfx::{Rect, Scale};

/// Logical sizes, see `docs/design.md`.
const BAR: i32 = 36;
const CUT: i32 = 12;
/// Invisible border outside of a window that takes hold of its edges.
const REACH: i32 = 6;
/// Part of an edge that belongs to the corner.
const CORNER: i32 = 18;
/// The smallest content: the buttons and a piece of the title fit.
const SMALLEST: (i32, i32) = (200, 64);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Metrics {
    pub scale: Scale,
    pub bar: i32,
    pub line: i32,
    pub cut: i32,
    pub reach: i32,
    pub corner: i32,
}

impl Metrics {
    pub fn new(scale: Scale) -> Self {
        Self {
            scale,
            bar: scale.px(BAR),
            line: scale.hairline(),
            cut: scale.px(CUT),
            reach: scale.px(REACH),
            corner: scale.px(CORNER),
        }
    }

    pub fn px(&self, logical: i32) -> i32 {
        self.scale.px(logical)
    }

    /// Width of the line at the sides and below. A maximised window reaches
    /// the edges of the desktop and has none.
    fn side(&self, maximized: bool) -> i32 {
        if maximized { 0 } else { self.line }
    }

    /// Content of a window with this frame.
    pub fn content(&self, frame: Rect, maximized: bool) -> Rect {
        let side = self.side(maximized);
        Rect::from_edges(
            frame.x + side,
            frame.y + self.bar,
            frame.right() - side,
            frame.bottom() - side,
        )
    }

    /// Size of the frame around a content.
    pub fn frame_size(&self, (width, height): (i32, i32), maximized: bool) -> (i32, i32) {
        let side = self.side(maximized);
        (width + 2 * side, height + self.bar + side)
    }

    /// Smallest frame, from the smallest content in logical pixels.
    pub fn smallest(&self, content: (i32, i32)) -> (i32, i32) {
        let content = (
            self.px(content.0.max(SMALLEST.0)),
            self.px(content.1.max(SMALLEST.1)),
        );
        self.frame_size(content, false)
    }
}
