//! Pictures compared with committed ones. After an intended change:
//! `UPDATE_GOLDEN=1 cargo test -p synordel-gfx --test golden`, then look at
//! the new files in `tests/golden`.

mod common;

use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path as FilePath;
use synordel_gfx::text::{Align, Features, LayoutOptions};
use synordel_gfx::*;

const INK: Color = Color::rgb(0x101820);
const FROST: Color = Color::rgb(0xF4F7FA);
const BLUE: Color = Color::rgb(0x397FCB);
const LIGHT_BLUE: Color = Color::rgb(0x71ADF0);

fn save(path: &FilePath, image: &Image) {
    let mut encoder = png::Encoder::new(File::create(path).unwrap(), image.width(), image.height());
    encoder.set_color(png::ColorType::Rgb);
    let rgb: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    encoder
        .write_header()
        .unwrap()
        .write_image_data(&rgb)
        .unwrap();
}

fn check(name: &str, image: &Image) {
    let path = FilePath::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/golden/{name}.png"));
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        return save(&path, image);
    }
    let file = File::open(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut reader = png::Decoder::new(BufReader::new(file)).read_info().unwrap();
    let mut golden = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut golden).unwrap();
    // One step of rounding is allowed, no visible change.
    let differs = (info.width, info.height) != (image.width(), image.height())
        || image
            .pixels()
            .iter()
            .zip(golden.chunks(3))
            .any(|(px, rgb)| {
                let [b, g, r, _] = px.to_le_bytes();
                r.abs_diff(rgb[0])
                    .max(g.abs_diff(rgb[1]))
                    .max(b.abs_diff(rgb[2]))
                    > 2
            });
    if differs {
        let actual = FilePath::new(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}.png"));
        save(&actual, image);
        panic!("{} differs from {}", actual.display(), path.display());
    }
}

#[test]
fn shapes() {
    let mut image = Image::new(240, 120);
    let mut canvas = image.canvas();
    canvas.clear(INK);
    canvas.draw_chamfer(
        Rect::new(4, 4, 90, 60),
        Chamfer::window(12),
        Color::rgb(0x16202A),
        BLUE,
        1,
    );
    canvas.draw_chamfer(
        Rect::new(14, 24, 60, 26),
        Chamfer::control(5),
        BLUE,
        BLUE,
        1,
    );
    canvas.stroke_chamfer(Rect::new(4, 70, 40, 40), Chamfer::control(9), 2, FROST);
    canvas.stroke_rect(Rect::new(50, 70, 40, 40), 1, FROST);
    canvas.fill_rect(Rect::new(60, 60, 60, 30), LIGHT_BLUE.with_alpha(120));
    let mut corner = Path::new();
    corner
        .move_to(110.0, 50.0)
        .line_to(130.0, 10.0)
        .line_to(150.0, 50.0);
    for (i, join) in [Join::Miter, Join::Bevel, Join::Round]
        .into_iter()
        .enumerate()
    {
        let cap = [Cap::Butt, Cap::Square, Cap::Round][i];
        let at = Transform::translate(i as f32 * 42.0 - 5.0, 4.0);
        canvas.stroke_path(&corner, &at, &Stroke::new(7.0).join(join).cap(cap), FROST);
    }
    let mut ring = Path::new();
    ring.circle(Point::new(140.0, 90.0), 20.0)
        .circle(Point::new(140.0, 90.0), 12.0);
    canvas.fill_path(&ring, &Transform::IDENTITY, FillRule::EvenOdd, BLUE);
    let mut arc = Path::new();
    arc.arc(Point::new(200.0, 90.0), 18.0, 0.5, 4.0);
    canvas.stroke_path(
        &arc,
        &Transform::IDENTITY,
        &Stroke::new(3.0).cap(Cap::Round),
        LIGHT_BLUE,
    );
    canvas.draw_outline(&brand::MARK, 180.0, 70.0, 40.0, BLUE);
    check("shapes", &image);
}

#[test]
fn text() {
    let mut fonts = common::fonts();
    let mut image = Image::new(300, 190);
    for (part, background, color) in [(0, INK, FROST), (95, FROST, INK)] {
        image
            .canvas()
            .inside(Rect::new(0, part, 300, 95), |canvas| {
                canvas.clear(background);
                let mut draw = |font, size, line, y, text: &str, options: LayoutOptions| {
                    let style = TextStyle::new(font, size, line).features(Features::TABULAR);
                    TextLayout::new(&fonts.system, text, &style, &options).draw(
                        canvas,
                        &mut fonts.system,
                        8,
                        y,
                        color,
                    );
                };
                let wide = LayoutOptions::paragraph(284.0);
                draw(fonts.manrope, 20.0, 26, 4, "Übersicht AVATAR", wide);
                draw(
                    fonts.inter,
                    13.0,
                    18,
                    30,
                    "Größe 1.024 · Привет Ελλάδα → 14:32",
                    wide,
                );
                draw(
                    fonts.medium,
                    12.0,
                    16,
                    48,
                    "Rechtsbündig",
                    wide.align(Align::End),
                );
                draw(
                    fonts.inter,
                    12.0,
                    16,
                    48,
                    "Ein langer Name wird gekürzt",
                    LayoutOptions::label(150.0),
                );
                draw(fonts.mono, 13.0, 20, 68, "└─ objekt 0x7F3A != {id}", wide);
            });
    }
    check("text", &image);
}

#[test]
fn icons() {
    let icons: Vec<Icon> = Icon::all().collect();
    let mut image = Image::new(24 * 28, 6 * 28);
    let mut canvas = image.canvas();
    canvas.clear(INK);
    canvas.fill_rect(Rect::new(0, 84, 24 * 28, 84), FROST);
    for (i, icon) in icons.iter().enumerate() {
        let (x, y) = (i as i32 % 24 * 28, i as i32 / 24 * 28);
        canvas.draw_icon(icon, x + 2, y + 2, 24, FROST, LIGHT_BLUE);
        canvas.draw_icon(icon, x + 6, y + 90, 16, INK, Color::rgb(0x2E6DB5));
    }
    check("icons", &image);
}

#[test]
fn scaled_image() {
    let mut picture = Image::new(64, 64);
    let mut canvas = picture.canvas();
    canvas.clear(FROST);
    let mut star = Path::new();
    for i in 0..18 {
        let a = i as f32 * 20f32.to_radians();
        star.move_to(32.0, 32.0)
            .line_to(32.0 + 40.0 * a.cos(), 32.0 + 40.0 * a.sin());
    }
    canvas.stroke_path(&star, &Transform::IDENTITY, &Stroke::new(1.0), INK);
    canvas.fill_rect(Rect::new(8, 8, 16, 16), BLUE);
    let mut image = Image::new(190, 100);
    let mut canvas = image.canvas();
    canvas.clear(INK);
    canvas.draw_image_scaled(&picture.as_ref(), Rect::new(4, 4, 92, 92), 255);
    canvas.draw_image_scaled(&picture.as_ref(), Rect::new(100, 4, 40, 40), 255);
    canvas.draw_image_scaled(&picture.as_ref(), Rect::new(144, 4, 20, 40), 140);
    canvas.draw_image_scaled(&picture.as_ref(), Rect::new(100, 50, 11, 11), 255);
    check("scaled", &image);
}
