//! The picture of the loader until the desktop is there. It stays on screen
//! untouched; only the line below the wordmark grows.

use synordel_boot::splash::{BLUE, FROST, INK, LINE, Layout, progress};
use synordel_gfx::{Canvas, Color, Rect, brand};

struct Target<'c, 'p>(&'c mut Canvas<'p>);

impl synordel_boot::splash::Surface for Target<'_, '_> {
    fn size(&self) -> (u32, u32) {
        (self.0.width() as u32, self.0.height() as u32)
    }

    fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32) {
        let rect = Rect::new(x as i32, y as i32, width as i32, height as i32);
        self.0.fill_rect(rect, Color::rgb(color));
    }

    fn set(&mut self, x: u32, y: u32, color: u32) {
        self.fill(x, y, 1, 1, color);
    }
}

/// Draws the same picture, for a display that has forgotten it.
pub fn draw(canvas: &mut Canvas<'_>) {
    let layout = Layout::new(canvas.width() as u32, canvas.height() as u32);
    canvas.clear(Color::rgb(INK));
    canvas.draw_outline(
        &brand::MARK,
        layout.mark_x as f32,
        layout.mark_y as f32,
        layout.mark as f32,
        Color::rgb(BLUE),
    );
    let word = &brand::WORDMARK;
    let height = layout.width as f32 * word.height / word.width;
    let left = layout.center_x as f32 - layout.width as f32 / 2.0;
    canvas.draw_outline(word, left, layout.word_y as f32, height, Color::rgb(FROST));
    let rect = Rect::new(left as i32, layout.line_y as i32, layout.width as i32, 2);
    canvas.fill_rect(rect, Color::rgb(LINE));
}

/// Fills the line and returns the filled part. Only that is shown: the
/// component manager may have come further already.
pub fn advance(canvas: &mut Canvas<'_>, percent: u32) -> Rect {
    let (width, height) = (canvas.width() as u32, canvas.height() as u32);
    progress(&mut Target(canvas), percent);
    let layout = Layout::new(width, height);
    let total = layout.width.min(width);
    let left = layout.center_x.saturating_sub(layout.width / 2);
    Rect::new(
        left as i32,
        layout.line_y as i32,
        (total * percent.min(100) / 100) as i32,
        2,
    )
}
