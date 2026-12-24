//! Mark and wordmark: outlines for `synordel_gfx::brand`, logo SVGs and the
//! alpha bitmaps of the boot screen (format: `boot/README.md`).

use crate::svg;
use std::fmt::Write;
use std::fs;
use std::path::Path as FilePath;
use synordel_gfx::{Color, FillRule, Font, Image, Path, Point, Transform, Verb, text::gamma};

const NAME: &str = "SYNORDEL";
/// Tracking of the wordmark in em, only between the letters.
const TRACKING: f32 = 0.15;
/// Widths the loader chooses from.
const BOOT_WIDTHS: [u32; 5] = [160, 200, 270, 360, 520];

const INK: &str = "#101820";
const FROST: &str = "#F4F7FA";
const BLUE: &str = "#397FCB";

/// Wordmark in font units, y downwards, cropped to the ink on the left and at
/// the top.
struct Wordmark {
    path: Path,
    width: f32,
    height: f32,
    /// Flat top and baseline of the capitals; round letters reach further.
    cap_top: f32,
    baseline: f32,
    em: f32,
}

fn wordmark(font: &Font) -> Wordmark {
    let em = font.units_per_em();
    let mut path = Path::new();
    let (mut pen, mut before) = (0.0, None);
    for c in NAME.chars() {
        let glyph = font.glyph(c).expect("the brand font has all capitals");
        if let Some(left) = before {
            pen += font.kerning_units(left, glyph) as f32 + TRACKING * em;
        }
        font.append_outline(glyph, em, &Transform::translate(pen, 0.0), &mut path);
        pen += font.advance_units(glyph) as f32;
        before = Some(glyph);
    }
    let ink = path.bounds();
    let mut cropped = Path::new();
    cropped.append(&path, &Transform::translate(-ink.x as f32, -ink.y as f32));
    let baseline = -ink.y as f32;
    let cap = font.metrics(em).cap_height;
    Wordmark {
        path: cropped,
        width: ink.w as f32,
        height: ink.h as f32,
        cap_top: baseline - cap,
        baseline,
        em,
    }
}

/// SVG path data; `f` maps points into the drawing.
fn svg_data(path: &Path, f: impl Fn(Point) -> Point) -> String {
    let mut out = String::new();
    let mut points = path.points().iter().map(|&p| f(p));
    for verb in path.verbs() {
        let (letter, count) = match verb {
            Verb::Move => ('M', 1),
            Verb::Line => ('L', 1),
            Verb::Quad => ('Q', 2),
            Verb::Cubic => ('C', 3),
            Verb::Close => ('Z', 0),
        };
        out.push(letter);
        for i in 0..count {
            let p = points.next().expect("point for every verb");
            let round = |v: f32| (v * 1000.0).round() / 1000.0;
            write!(
                out,
                "{}{} {}",
                if i > 0 { " " } else { "" },
                round(p.x),
                round(p.y)
            )
            .unwrap();
        }
    }
    out
}

fn rust_data(
    name: &str,
    doc: &str,
    path: &Path,
    (width, height): (f32, f32),
) -> Result<String, String> {
    let verbs: Vec<String> = path.verbs().iter().map(|v| format!("{v:?}")).collect();
    let mut coords = Vec::new();
    for v in path.points().iter().flat_map(|p| [p.x, p.y]) {
        // TrueType leaves points between two controls at half units.
        let v = v * 2.0;
        if v.fract() != 0.0 || v.abs() > i16::MAX as f32 {
            return Err(format!("{name}: {v} does not fit into the outline table"));
        }
        coords.push((v as i16).to_string());
    }
    Ok(format!(
        "/// {doc}\n#[rustfmt::skip]\npub static {name}: PathData = PathData {{\n    verbs: &[{}],\n    \
         coords: &[{}],\n    scale: 2,\n    width: {width:?},\n    height: {height:?},\n}};\n",
        verbs.join(", "),
        coords.join(", "),
    ))
}

fn write(path: &FilePath, content: impl AsRef<[u8]>) -> Result<(), String> {
    fs::write(path, content).map_err(|e| format!("{}: {e}", path.display()))
}

/// Alpha image of the wordmark, `width` pixels wide. The capitals get a whole
/// number of rows, which keeps their horizontal bars sharp.
fn boot_image(mark: &Wordmark, width: u32) -> Vec<u8> {
    let across = width as f32 / mark.width;
    let cap = mark.baseline - mark.cap_top;
    let down = (cap * across).round() / cap;
    let above = (mark.cap_top * down).ceil();
    let below = ((mark.height - mark.baseline) * down).ceil();
    let height = (above + cap * down + below).round() as u32;
    let transform = Transform {
        a: across,
        b: 0.0,
        c: 0.0,
        d: down,
        e: 0.0,
        f: above - mark.cap_top * down,
    };
    let mut image = Image::new(width, height);
    image.canvas().fill_path(
        &mark.path,
        &transform,
        FillRule::NonZero,
        Color::rgb(0xFFFFFF),
    );
    // The loader blends sRGB values: include the correction for light text.
    let tone = gamma::curve(gamma::LEVELS - 1);
    let mut out = Vec::from(*b"SYNALPH1");
    out.extend(width.to_le_bytes());
    out.extend(height.to_le_bytes());
    out.extend(image.pixels().iter().map(|p| tone[(p >> 24) as usize]));
    out
}

pub fn generate(root: &FilePath) -> Result<(), String> {
    let read = |path: &str| fs::read(root.join(path)).map_err(|e| format!("{path}: {e}"));
    let font = read("brand/generated/fonts/manrope-medium.ttf")?;
    let font = Font::new(font.leak()).map_err(|e| format!("manrope-medium: {e:?}"))?;
    let word = wordmark(&font);

    let source = String::from_utf8(read("brand/logo/mark-blue.svg")?).map_err(|e| e.to_string())?;
    // The mark takes its colour from the group around its paths.
    let (shapes, size) = svg::parse(&source)?;
    let mut mark = Path::new();
    for subpath in shapes.iter().flat_map(|s| &s.subpaths) {
        let points: Vec<(f32, f32)> = subpath
            .points
            .iter()
            .map(|p| (p.0 as f32, p.1 as f32))
            .collect();
        mark.polygon(&points);
    }

    let mut code =
        String::from("// Generated by `cargo run -p synordel-assets -- brand`. Do not edit.\n\n");
    code += &rust_data(
        "MARK",
        "The mark on its 100 unit grid.",
        &mark,
        (size.0 as f32, size.1 as f32),
    )?;
    code += "\n";
    let doc = "SYNORDEL in Manrope Medium with +150 tracking, cropped to the ink.";
    code += &rust_data("WORDMARK", doc, &word.path, (word.width, word.height))?;
    write!(
        code,
        "\n/// Flat top and baseline of the capitals in `WORDMARK`.\n\
         pub const WORDMARK_CAPITALS: (f32, f32) = ({:?}, {:?});\n",
        word.cap_top, word.baseline
    )
    .unwrap();
    write(&root.join("brand/generated/brand.rs"), code)?;

    let logo = root.join("brand/logo");
    let k = 100.0 / word.em;
    let plain = svg_data(&word.path, |p| p * k);
    let (w, h) = (word.width * k, word.height * k);
    for (name, color) in [("ink", INK), ("frost", FROST), ("blue", BLUE)] {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {w} {h}\" role=\"img\" \
             aria-label=\"Synordel\"><path d=\"{plain}\" fill=\"{color}\"/></svg>\n"
        );
        write(&logo.join(format!("wordmark-{name}.svg")), svg)?;
    }
    // Proportions of the brand system: mark 100 units, type 46 units with its
    // origin at 122, baseline at 61.
    let k = 46.0 / word.em;
    let bearing = font.outline_left(font.glyph('S').unwrap_or(0));
    let at = Point::new(122.0 + bearing * k, 61.0 - word.baseline * k);
    let text = svg_data(&word.path, |p| p * k + at);
    let figure = svg_data(&mark, |p| p);
    // Same distance to the ink on both sides.
    let width = ((at.x + word.width * k + 8.0) * 100.0).round() / 100.0;
    for (name, figure_color, text_color) in [
        ("light", BLUE, INK),
        ("dark", BLUE, FROST),
        ("mono-light", INK, INK),
        ("mono-dark", FROST, FROST),
    ] {
        let svg = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} 100\" role=\"img\" \
             aria-label=\"Synordel\"><path d=\"{figure}\" fill=\"{figure_color}\"/>\
             <path d=\"{text}\" fill=\"{text_color}\"/></svg>\n"
        );
        write(&logo.join(format!("logo-horizontal-{name}.svg")), svg)?;
    }

    let boot: Vec<u8> = BOOT_WIDTHS
        .iter()
        .flat_map(|&w| boot_image(&word, w))
        .collect();
    println!("brand/generated/splash.a8: {} bytes", boot.len());
    write(&root.join("brand/generated/splash.a8"), boot)?;
    println!("brand/generated/brand.rs, brand/logo/{{wordmark,logo-horizontal}}-*.svg");
    Ok(())
}
