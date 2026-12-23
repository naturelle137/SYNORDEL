//! Draws the pictures of a new store: brand artwork and a sketch, polygons in
//! the colours of the brand (`docs/concept/brand-system.md`), 45° and 90° only.

use std::fs::File;
use std::io::BufWriter;
use std::path::PathBuf;
use std::{env, error::Error};

type Color = [u8; 3];

const INK: Color = [0x10, 0x18, 0x20];
const BLUE: Color = [0x39, 0x7f, 0xcb];
const DEEP_BLUE: Color = [0x2e, 0x6d, 0xb5];
const LIGHT_BLUE: Color = [0x71, 0xad, 0xf0];
const FROST: Color = [0xf4, 0xf7, 0xfa];
const SILVER: Color = [0xa5, 0xb2, 0xc0];
const SLATE: Color = [0x66, 0x74, 0x82];
const DARK_LINE: Color = [0x2b, 0x3a, 0x49];

/// Samples of a pixel in each direction.
const SAMPLES: usize = 4;

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: usize, height: usize, color: Color) -> Canvas {
        Canvas {
            width,
            height,
            pixels: color.repeat(width * height),
        }
    }

    /// Fills a polygon with smooth edges.
    fn fill(&mut self, points: &[(f32, f32)], color: Color) {
        let limit = |values: &mut dyn Iterator<Item = f32>, end: usize| {
            let (low, high) = values.fold((f32::MAX, f32::MIN), |(low, high), value| {
                (low.min(value), high.max(value))
            });
            (low.max(0.0) as usize)..(high.ceil().max(0.0) as usize).min(end)
        };
        let columns = limit(&mut points.iter().map(|p| p.0), self.width);
        for y in limit(&mut points.iter().map(|p| p.1), self.height) {
            for x in columns.clone() {
                let hits = (0..SAMPLES * SAMPLES)
                    .filter(|sample| {
                        let part = |index: usize| (index as f32 + 0.5) / SAMPLES as f32;
                        let at = (
                            x as f32 + part(sample % SAMPLES),
                            y as f32 + part(sample / SAMPLES),
                        );
                        contains(points, at)
                    })
                    .count();
                let pixel = &mut self.pixels[3 * (y * self.width + x)..][..3];
                for (value, new) in pixel.iter_mut().zip(color) {
                    let all = SAMPLES * SAMPLES;
                    let mixed = usize::from(*value) * (all - hits) + usize::from(new) * hits;
                    *value = ((mixed + all / 2) / all) as u8;
                }
            }
        }
    }

    /// `points` in units of `scale` from `origin` on.
    fn shape(&mut self, origin: (f32, f32), scale: f32, points: &[(f32, f32)], color: Color) {
        let placed: Vec<_> = points
            .iter()
            .map(|(x, y)| (origin.0 + x * scale, origin.1 + y * scale))
            .collect();
        self.fill(&placed, color);
    }

    fn rectangle(&mut self, x: f32, y: f32, width: f32, height: f32, color: Color) {
        let (right, bottom) = (x + width, y + height);
        self.fill(&[(x, y), (right, y), (right, bottom), (x, bottom)], color);
    }

    /// Rectangle cut at 45° at the top left and the bottom right.
    fn chamfered(&mut self, x: f32, y: f32, width: f32, height: f32, cut: f32, color: Color) {
        let (right, bottom) = (x + width, y + height);
        self.fill(
            &[
                (x + cut, y),
                (right, y),
                (right, bottom - cut),
                (right - cut, bottom),
                (x, bottom),
                (x, y + cut),
            ],
            color,
        );
    }

    /// Line of `width` between two points in one of the eight directions.
    fn line(&mut self, from: (f32, f32), to: (f32, f32), width: f32, color: Color) {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).sqrt();
        let (x, y) = (-dy / length * width / 2.0, dx / length * width / 2.0);
        self.fill(
            &[
                (from.0 + x, from.1 + y),
                (to.0 + x, to.1 + y),
                (to.0 - x, to.1 - y),
                (from.0 - x, from.1 - y),
            ],
            color,
        );
    }

    fn save(&self, name: &str) -> Result<(), Box<dyn Error>> {
        let path = PathBuf::from(env::var_os("OUT_DIR").ok_or("no OUT_DIR")?).join(name);
        let file = BufWriter::new(File::create(path)?);
        let mut encoder = png::Encoder::new(file, self.width as u32, self.height as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        encoder.set_compression(png::Compression::High);
        encoder.write_header()?.write_image_data(&self.pixels)?;
        Ok(())
    }
}

/// Even-odd rule.
fn contains(points: &[(f32, f32)], (x, y): (f32, f32)) -> bool {
    let mut inside = false;
    let mut last = points[points.len() - 1];
    for &next in points {
        let ((ax, ay), (bx, by)) = (last, next);
        if (ay > y) != (by > y) && x < (bx - ax) * (y - ay) / (by - ay) + ax {
            inside = !inside;
        }
        last = next;
    }
    inside
}

/// The mark of `brand/logo` on a 100 x 100 grid.
const LEFT: [(f32, f32); 5] = [
    (8.0, 22.0),
    (24.0, 6.0),
    (46.0, 28.0),
    (46.0, 47.0),
    (36.0, 57.0),
];
const RIGHT: [(f32, f32); 5] = [
    (92.0, 22.0),
    (76.0, 6.0),
    (54.0, 28.0),
    (54.0, 47.0),
    (64.0, 57.0),
];
const STEM: [(f32, f32); 5] = [
    (38.0, 68.0),
    (50.0, 56.0),
    (62.0, 68.0),
    (62.0, 94.0),
    (38.0, 94.0),
];

/// The mark in the middle, its construction lines behind it.
fn symbol() -> Canvas {
    let (width, height) = (1280.0, 800.0);
    let mut canvas = Canvas::new(1280, 800, INK);
    for y in (40..800).step_by(40) {
        for x in (40..1280).step_by(40) {
            canvas.rectangle(x as f32 - 1.0, y as f32 - 1.0, 2.0, 2.0, DARK_LINE);
        }
    }
    let scale = 5.2;
    let origin = (width / 2.0 - 50.0 * scale, height / 2.0 - 50.0 * scale);
    let place = |x: f32, y: f32| (origin.0 + x * scale, origin.1 + y * scale);
    // Edges of the three surfaces, continued to the border.
    for x in [38.0, 46.0, 54.0, 62.0] {
        let (x, _) = place(x, 0.0);
        canvas.line((x, 0.0), (x, height), 1.5, DARK_LINE);
    }
    for (x, y) in [(24.0, 6.0), (8.0, 22.0), (38.0, 68.0)] {
        let (x, y) = place(x, y);
        for direction in [-1.0, 1.0] {
            let end = 1400.0 * direction;
            canvas.line((x, y), (x + end, y + end), 1.5, DARK_LINE);
            let (mirrored, end) = (width - x, -end);
            canvas.line((mirrored, y), (mirrored + end, y - end), 1.5, DARK_LINE);
        }
    }
    for part in [LEFT, RIGHT, STEM] {
        canvas.shape(origin, scale, &part, BLUE);
    }
    canvas
}

/// The balcony of the example project from above: three boxes along the
/// railing, two pots, a table, the direction of the sun.
fn sketch() -> Canvas {
    let mut canvas = Canvas::new(1200, 720, FROST);
    // Wall of the house with the door, railing around
    canvas.rectangle(120.0, 96.0, 960.0, 28.0, INK);
    canvas.rectangle(500.0, 96.0, 200.0, 28.0, SILVER);
    canvas.line((132.0, 124.0), (132.0, 492.0), 4.0, SLATE);
    canvas.line((1068.0, 124.0), (1068.0, 492.0), 4.0, SLATE);
    canvas.line((130.0, 490.0), (1070.0, 490.0), 4.0, SLATE);
    // Boards of the floor
    for index in 1..8 {
        let y = 124.0 + 46.0 * index as f32;
        canvas.line((136.0, y), (1064.0, y), 1.0, [0xd9, 0xe1, 0xe9]);
    }
    for (index, color) in [BLUE, DEEP_BLUE, LIGHT_BLUE].into_iter().enumerate() {
        let x = 156.0 + 304.0 * index as f32;
        canvas.chamfered(x, 412.0, 280.0, 60.0, 12.0, INK);
        canvas.chamfered(x + 6.0, 418.0, 268.0, 48.0, 9.0, FROST);
        // Plants
        let plants = [4, 3, 6][index];
        let step = 268.0 / plants as f32;
        for plant in 0..plants {
            let (x, y) = (x + 6.0 + step * (plant as f32 + 0.5), 442.0);
            let size = 17.0;
            canvas.fill(
                &[(x, y - size), (x + size, y), (x, y + size), (x - size, y)],
                color,
            );
        }
    }
    for (x, color) in [(156.0, DEEP_BLUE), (232.0, SILVER)] {
        canvas.chamfered(x, 144.0, 60.0, 60.0, 14.0, INK);
        canvas.chamfered(x + 6.0, 150.0, 48.0, 48.0, 11.0, color);
    }
    // Table with two places
    canvas.chamfered(820.0, 208.0, 132.0, 104.0, 18.0, SILVER);
    canvas.rectangle(764.0, 236.0, 40.0, 48.0, SLATE);
    canvas.rectangle(968.0, 236.0, 40.0, 48.0, SLATE);
    // The sun comes from the lower left.
    for offset in [0.0, 44.0, 88.0] {
        let end = (300.0 + offset, 540.0);
        canvas.line((end.0 - 108.0, 648.0), end, 6.0, BLUE);
        canvas.fill(
            &[
                (end.0 + 6.0, 534.0),
                (end.0 + 6.0, 560.0),
                (end.0 - 20.0, 534.0),
            ],
            BLUE,
        );
    }
    canvas
}

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");
    symbol().save("symbol.png")?;
    sketch().save("sketch.png")
}
