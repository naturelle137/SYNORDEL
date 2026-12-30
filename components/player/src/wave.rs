//! The waveform: what is heard in the accent colour, and a line where the
//! sound is. A press goes there.

use alloc::rc::Rc;
use alloc::vec::Vec;

use synordel_appkit::ui::gfx::Rect;
use synordel_appkit::ui::*;

/// Logical width of a bar and of the room behind it.
const BAR: i32 = 2;
const GAP: i32 = 1;

/// Seconds an arrow key jumps.
pub const JUMP: u64 = 5;

pub struct Wave {
    pub peaks: Rc<Vec<u8>>,
    pub position: u64,
    pub frames: u64,
}

/// Loudest of the peaks that bar `index` of `count` stands for.
fn peak(peaks: &[u8], index: usize, count: usize) -> u8 {
    let from = index * peaks.len() / count.max(1);
    let to = ((index + 1) * peaks.len() / count.max(1)).max(from + 1);
    let part = peaks.get(from..to.min(peaks.len())).unwrap_or_default();
    part.iter().copied().max().unwrap_or(0)
}

/// Frame at `x` of `width`.
pub fn frame_at(x: i32, width: i32, frames: u64) -> u64 {
    let x = x.clamp(0, width.max(1)) as u64;
    (u128::from(frames) * u128::from(x) / width.max(1) as u128) as u64
}

impl Wave {
    pub fn paint(&self, cx: &mut PaintCx<'_>) {
        let area = cx.area();
        let (bar, step) = (cx.px(BAR).max(1), cx.px(BAR + GAP).max(1));
        let count = (area.w / step).max(1);
        let heard =
            (u128::from(self.position) * area.w as u128 / u128::from(self.frames.max(1))) as i32;
        let middle = area.y + area.h / 2;
        let reach = (area.h / 2 - cx.px(4)).max(1);
        for index in 0..count {
            let value = i32::from(peak(&self.peaks, index as usize, count as usize));
            let half = (value * reach / 255).max(cx.px(1));
            let x = area.x + index * step;
            let tone = match index * step < heard {
                true => Tone::Accent,
                false => Tone::LineStrong,
            };
            cx.fill(Rect::new(x, middle - half, bar, 2 * half), cx.color(tone));
        }
        let line = cx.px(2);
        let x = area.x + heard.min(area.w - line);
        cx.fill(Rect::new(x, area.y, line, area.h), cx.color(Tone::Text));
        if cx.is_focus_visible() {
            let width = cx.px(2);
            let color = cx.color(Tone::Accent);
            cx.fill(
                Rect::new(area.x, area.y + area.h - width, area.w, width),
                color,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_goes_to_that_part_of_the_piece() {
        assert_eq!(frame_at(0, 400, 48_000), 0);
        assert_eq!(frame_at(100, 400, 48_000), 12_000);
        assert_eq!(frame_at(900, 400, 48_000), 48_000);
        assert_eq!(frame_at(-3, 0, 48_000), 0);
    }

    #[test]
    fn bars_show_the_loudest_of_their_part() {
        let peaks = [1, 9, 3, 4];
        assert_eq!((peak(&peaks, 0, 2), peak(&peaks, 1, 2)), (9, 4));
        assert_eq!(peak(&peaks, 7, 8), 4);
        assert_eq!(peak(&[], 0, 3), 0);
    }
}
