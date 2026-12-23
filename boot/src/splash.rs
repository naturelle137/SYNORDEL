//! Boot splash: mark, wordmark, progress line. Geometry in `README.md`.

pub const INK: u32 = 0x101820;
pub const BLUE: u32 = 0x397fcb;
pub const FROST: u32 = 0xf4f7fa;
/// Unfilled part of the progress line (token `line`, dark).
pub const LINE: u32 = 0x2b3a49;

/// Share of the progress line that belongs to the loader, in percent.
pub const LOADER_PERCENT: u32 = 30;

/// Drawing target, colours as 0xRRGGBB.
pub trait Surface {
    fn size(&self) -> (u32, u32);
    /// The caller stays inside `size`.
    fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32);
    fn set(&mut self, x: u32, y: u32, color: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub mark_x: u32,
    pub mark_y: u32,
    /// Edge of the square mark.
    pub mark: u32,
    pub center_x: u32,
    pub word_y: u32,
    /// Target width of the wordmark and exact width of the line.
    pub width: u32,
    pub line_y: u32,
}

impl Layout {
    pub const fn new(width: u32, height: u32) -> Self {
        let mark = height / 8 & !3;
        let (center_x, center_y) = (width / 2, height / 2);
        Layout {
            mark_x: center_x.saturating_sub(mark / 2),
            mark_y: center_y - mark,
            mark,
            center_x,
            word_y: center_y + mark / 4,
            width: 2 * mark,
            line_y: center_y + mark,
        }
    }
}

/// `brand/logo/mark-blue.svg`, 100 x 100 units, convex polygons.
const MARK: [[(i64, i64); 5]; 3] = [
    [(8, 22), (24, 6), (46, 28), (46, 47), (36, 57)],
    [(92, 22), (76, 6), (54, 28), (54, 47), (64, 57)],
    [(38, 68), (50, 56), (62, 68), (62, 94), (38, 94)],
];
const UNITS: i64 = 100;
/// Vertical samples per pixel; horizontal coverage is exact to 1/256 pixel.
const SAMPLES: i64 = 16;

/// Coverage (0..=255) of the pixels of row `y` for a mark of `size` pixels.
fn mark_coverage(size: u32, y: u32, x: u32) -> u8 {
    let (size, left, top) = (i64::from(size), i64::from(x) * 256, i64::from(y));
    let mut sum = 0;
    for sample in 0..SAMPLES {
        // Unit: 1 / (2 * SAMPLES * UNITS) pixel, so that vertices are whole.
        let line = (2 * (top * SAMPLES + sample) + 1) * UNITS;
        for polygon in &MARK {
            if let Some((from, to)) = crossing(polygon, size, line) {
                sum += (to.min(left + 256) - from.max(left)).max(0);
            }
        }
    }
    (sum * 255 / (256 * SAMPLES)).min(255) as u8
}

/// Horizontal extent of a convex polygon on a sample line, 1/256 pixel.
fn crossing(polygon: &[(i64, i64); 5], size: i64, line: i64) -> Option<(i64, i64)> {
    let mut extent: Option<(i64, i64)> = None;
    for (index, &(x0, y0)) in polygon.iter().enumerate() {
        let (x1, y1) = polygon[(index + 1) % polygon.len()];
        let (top, bottom) = (y0 * size * 2 * SAMPLES, y1 * size * 2 * SAMPLES);
        if (top <= line) == (bottom <= line) {
            continue;
        }
        let along = (line - top) * (x1 - x0) * size * 256 / ((bottom - top) * UNITS);
        let x = x0 * size * 256 / UNITS + along;
        extent = Some(match extent {
            None => (x, x),
            Some((low, high)) => (low.min(x), high.max(x)),
        });
    }
    extent
}

fn mix(back: u32, front: u32, alpha: u8) -> u32 {
    let alpha = u32::from(alpha);
    [16, 8, 0].into_iter().fold(0, |color, shift| {
        let (b, f) = (back >> shift & 0xff, front >> shift & 0xff);
        color | (b * (255 - alpha) + f * alpha + 127) / 255 << shift
    })
}

/// One image of `splash.a8`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Alpha<'a> {
    pub width: u32,
    pub height: u32,
    pub data: &'a [u8],
}

/// Reads one image and returns it with the rest of the file.
fn read_alpha(file: &[u8]) -> Option<(Alpha<'_>, &[u8])> {
    let (header, rest) = file.split_first_chunk::<16>()?;
    if header[..8] != *b"SYNALPH1" {
        return None;
    }
    let field = |at: usize| u32::from_le_bytes([0, 1, 2, 3].map(|i| header[at + i]));
    let (width, height) = (field(8), field(12));
    let size = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
    let (data, rest) = rest.split_at_checked(size)?;
    let image = Alpha {
        width,
        height,
        data,
    };
    (size > 0).then_some((image, rest))
}

/// The image whose width is nearest to `target` and that fits into `limit`.
pub fn pick_alpha(mut file: &[u8], target: u32, limit: (u32, u32)) -> Option<Alpha<'_>> {
    let mut best: Option<Alpha> = None;
    while let Some((image, rest)) = read_alpha(file) {
        file = rest;
        let better = best.is_none_or(|b| image.width.abs_diff(target) < b.width.abs_diff(target));
        if better && image.width <= limit.0 && image.height <= limit.1 {
            best = Some(image);
        }
    }
    best
}

/// Draws the complete splash with an empty line.
pub fn draw(surface: &mut impl Surface, wordmark: &[u8]) {
    let (width, height) = surface.size();
    let layout = Layout::new(width, height);
    surface.fill(0, 0, width, height, INK);
    for y in 0..layout.mark {
        for x in 0..layout.mark {
            match mark_coverage(layout.mark, y, x) {
                0 => {}
                alpha => surface.set(
                    layout.mark_x + x,
                    layout.mark_y + y,
                    mix(INK, BLUE, alpha),
                ),
            }
        }
    }
    let limit = (width, layout.line_y - layout.word_y);
    if let Some(image) = pick_alpha(wordmark, layout.width, limit) {
        let left = layout.center_x - image.width / 2;
        for (y, row) in (layout.word_y..).zip(image.data.chunks_exact(image.width as usize)) {
            for (x, &alpha) in (left..).zip(row) {
                surface.set(x, y, mix(INK, FROST, alpha));
            }
        }
    }
    progress(surface, 0);
}

/// Fills the line up to `percent` of the whole system start.
pub fn progress(surface: &mut impl Surface, percent: u32) {
    let (width, height) = surface.size();
    let layout = Layout::new(width, height);
    let left = layout.center_x.saturating_sub(layout.width / 2);
    let total = layout.width.min(width);
    let filled = total * percent.min(100) / 100;
    surface.fill(left, layout.line_y, filled, 2, BLUE);
    surface.fill(left + filled, layout.line_y, total - filled, 2, LINE);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Picture {
        width: u32,
        height: u32,
        data: Vec<u32>,
    }

    impl Picture {
        fn new(width: u32, height: u32) -> Self {
            let data = vec![0; (width * height) as usize];
            Picture {
                width,
                height,
                data,
            }
        }
        fn at(&self, x: u32, y: u32) -> u32 {
            self.data[(y * self.width + x) as usize]
        }
    }

    impl Surface for Picture {
        fn size(&self) -> (u32, u32) {
            (self.width, self.height)
        }
        fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32) {
            for row in y..y + height {
                for column in x..x + width {
                    self.set(column, row, color);
                }
            }
        }
        fn set(&mut self, x: u32, y: u32, color: u32) {
            assert!(x < self.width && y < self.height);
            self.data[(y * self.width + x) as usize] = color;
        }
    }

    #[test]
    fn mark_has_the_area_of_the_polygons() {
        // Shoelace formula over the same vertices
        let area: i64 = MARK
            .iter()
            .map(|p| {
                let twice: i64 = (0..5)
                    .map(|i| p[i].0 * p[(i + 1) % 5].1 - p[(i + 1) % 5].0 * p[i].1)
                    .sum();
                twice.abs()
            })
            .sum();
        for size in [60, 100, 135, 200] {
            let covered: f64 = (0..size)
                .flat_map(|y| (0..size).map(move |x| f64::from(mark_coverage(size, y, x)) / 255.0))
                .sum();
            let expected = area as f64 / 2.0 * f64::from(size * size) / 10_000.0;
            assert!(
                (covered - expected).abs() / expected < 0.005,
                "size {size}: {covered} instead of {expected}"
            );
        }
    }

    #[test]
    fn mark_is_crisp_and_symmetric() {
        assert_eq!(mark_coverage(100, 80, 38), 255);
        assert_eq!(mark_coverage(100, 80, 37), 0);
        assert_eq!(mark_coverage(100, 30, 50), 0);
        for y in 0..200 {
            for x in 0..100 {
                let (a, b) = (mark_coverage(200, y, x), mark_coverage(200, y, 199 - x));
                assert!(a.abs_diff(b) <= 1);
            }
        }
    }

    #[test]
    fn draws_at_every_size() {
        for (width, height) in [(640, 480), (1280, 800), (1366, 768), (2560, 1600), (300, 900)] {
            let mut picture = Picture::new(width, height);
            draw(&mut picture, b"");
            let layout = Layout::new(width, height);
            assert_eq!(picture.at(0, 0), INK);
            assert_eq!(picture.at(width - 1, height - 1), INK);
            // Middle of the lower polygon
            let y = layout.mark_y + layout.mark * 3 / 4;
            assert_eq!(picture.at(layout.center_x, y), BLUE);
            progress(&mut picture, 50);
            assert_eq!(picture.at(layout.center_x - 1, layout.line_y), BLUE);
            assert_eq!(picture.at(layout.center_x + 1, layout.line_y), LINE);
        }
    }

    #[test]
    fn picks_the_nearest_wordmark() {
        let mut file = Vec::new();
        for (width, height) in [(100u32, 10u32), (200, 20), (400, 40)] {
            file.extend_from_slice(b"SYNALPH1");
            file.extend_from_slice(&width.to_le_bytes());
            file.extend_from_slice(&height.to_le_bytes());
            file.resize(file.len() + (width * height) as usize, 255);
        }
        let pick = |target, limit| pick_alpha(&file, target, limit).map(|image| image.width);
        assert_eq!(pick(190, (1000, 1000)), Some(200));
        assert_eq!(pick(1000, (300, 1000)), Some(200));
        assert_eq!(pick(1000, (300, 5)), None);
        assert_eq!(pick_alpha(&file[..500], 100, (999, 999)), None);

        let mut picture = Picture::new(1280, 800);
        draw(&mut picture, &file);
        let layout = Layout::new(1280, 800);
        assert_eq!(picture.at(layout.center_x, layout.word_y), FROST);
    }
}
