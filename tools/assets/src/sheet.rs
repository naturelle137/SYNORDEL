//! Contact sheets to judge icons and type: every piece at its real size and
//! magnified.

use std::fs;
use std::path::Path;
use synordel_gfx::text::{Features, LayoutOptions};
use synordel_gfx::{
    Canvas, Color, FontId, FontSystem, Icon, Image, Rect, TextLayout, TextStyle, brand,
};

struct Theme {
    surface: Color,
    text: Color,
    secondary: Color,
    accent: Color,
}

const DARK: Theme = Theme {
    surface: Color::rgb(0x16202A),
    text: Color::rgb(0xF4F7FA),
    secondary: Color::rgb(0xA5B2C0),
    accent: Color::rgb(0x71ADF0),
};
const LIGHT: Theme = Theme {
    surface: Color::rgb(0xF4F7FA),
    text: Color::rgb(0x101820),
    secondary: Color::rgb(0x52606D),
    accent: Color::rgb(0x2E6DB5),
};

fn save(path: &Path, image: &Image) -> Result<(), String> {
    let file = fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut encoder = png::Encoder::new(file, image.width(), image.height());
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let rgb: Vec<u8> = image
        .pixels()
        .iter()
        .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
        .collect();
    let mut writer = encoder.write_header().map_err(|e| e.to_string())?;
    writer.write_image_data(&rgb).map_err(|e| e.to_string())?;
    println!("{}: {} x {}", path.display(), image.width(), image.height());
    Ok(())
}

/// Copies `from` of `image` enlarged with hard pixels.
fn magnify(image: &Image, from: Rect, factor: i32) -> Image {
    let mut out = Image::new((from.w * factor) as u32, (from.h * factor) as u32);
    let width = out.width() as usize;
    for (i, px) in out.pixels_mut().iter_mut().enumerate() {
        let (x, y) = (
            (i % width) as i32 / factor + from.x,
            (i / width) as i32 / factor + from.y,
        );
        *px = image.pixels()[y as usize * image.width() as usize + x as usize];
    }
    out
}

pub struct Fonts {
    system: FontSystem,
    regular: FontId,
    medium: FontId,
    semibold: FontId,
    display: FontId,
    mono: FontId,
}

fn load(root: &Path) -> Result<Fonts, String> {
    let mut system = FontSystem::new();
    let mut add = |name: &str| {
        let path = root.join(format!("brand/generated/fonts/{name}.ttf"));
        let data = fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        system
            .add(data.leak())
            .map_err(|e| format!("{name}: {e:?}"))
    };
    let (regular, medium, semibold) = (
        add("inter-regular")?,
        add("inter-medium")?,
        add("inter-semibold")?,
    );
    let (display, mono) = (add("manrope-semibold")?, add("jetbrainsmono-regular")?);
    system.set_fallback(&[regular, mono]);
    Ok(Fonts {
        system,
        regular,
        medium,
        semibold,
        display,
        mono,
    })
}

/// Rows of icons; for each: 12 to 32 px real size, 16 and 24 px enlarged.
fn icons(fonts: &mut Fonts, theme: &Theme) -> Vec<Image> {
    const COLUMNS: i32 = 4;
    const PER_SHEET: usize = 36;
    const CELL: (i32, i32) = (368, 112);
    let all: Vec<Icon> = Icon::all().collect();
    let style = TextStyle::new(fonts.regular, 13.0, 18);
    all.chunks(PER_SHEET)
        .map(|chunk| {
            let rows = (chunk.len() as i32 + COLUMNS - 1) / COLUMNS;
            let mut image = Image::new((CELL.0 * COLUMNS) as u32, (CELL.1 * rows) as u32);
            image.canvas().clear(theme.surface);
            for (i, icon) in chunk.iter().enumerate() {
                let (x, y) = (
                    i as i32 % COLUMNS * CELL.0 + 8,
                    i as i32 / COLUMNS * CELL.1 + 8,
                );
                let mut canvas = image.canvas();
                let mut at = x;
                for size in [12, 16, 20, 24, 32] {
                    canvas.draw_icon(icon, at, y, size, theme.text, theme.accent);
                    at += size + 6;
                }
                TextLayout::new(
                    &fonts.system,
                    icon.name(),
                    &style,
                    &LayoutOptions::default(),
                )
                .draw(&mut canvas, &mut fonts.system, x, y + 44, theme.secondary);
                for (from, factor, to) in [
                    (Rect::new(x + 18, y, 16, 16), 6, 144),
                    (Rect::new(x + 66, y, 24, 24), 4, 250),
                ] {
                    let big = magnify(&image, from, factor);
                    image.canvas().copy_image(&big.as_ref(), x + to, y);
                }
            }
            image
        })
        .collect()
}

const SAMPLE: &str = "Synordel öffnet Objekte, nicht Dateien. Version 7 · gespeichert um 14:32 Uhr. \
Quick zebra vexes 0123456789 (AV To Ta VA) – „größer“ → Über Привет Ελλάδα";

fn text(fonts: &mut Fonts, theme: &Theme) -> Image {
    let mut image = Image::new(1180, 900);
    let mut canvas = image.canvas();
    canvas.clear(theme.surface);
    let mut y = 12;
    let mut line = |canvas: &mut Canvas<'_>, style: TextStyle, text: &str, color: Color| {
        let layout = TextLayout::new(
            &fonts.system,
            text,
            &style,
            &LayoutOptions::paragraph(560.0),
        );
        layout.draw(canvas, &mut fonts.system, 12, y, color);
        y += layout.height() + 8;
    };
    line(
        &mut canvas,
        TextStyle::new(fonts.display, 20.0, 26),
        "Objektraum – Übersicht",
        theme.text,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.regular, 13.0, 18),
        SAMPLE,
        theme.text,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.medium, 13.0, 18),
        SAMPLE,
        theme.text,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.semibold, 13.0, 18),
        SAMPLE,
        theme.text,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.regular, 12.0, 16),
        SAMPLE,
        theme.secondary,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.regular, 15.0, 22),
        SAMPLE,
        theme.text,
    );
    line(
        &mut canvas,
        TextStyle::new(fonts.regular, 13.0, 18),
        SAMPLE,
        theme.accent,
    );
    let mono = TextStyle::new(fonts.mono, 13.0, 20).features(Features::SLASHED_ZERO);
    line(
        &mut canvas,
        mono,
        "> snapshot list --context=arbeit\n│ 0x7F3A  {id} => \"Grün\"\n└─ 3 Objekte != 1l0O",
        theme.text,
    );
    let table = TextStyle::new(fonts.regular, 13.0, 18).features(Features::TABULAR);
    line(
        &mut canvas,
        table,
        "11:11:11  1.111,10 €\n20:48:36  9.876,54 €",
        theme.text,
    );
    let mark = Rect::new(12, y, 48, 48);
    canvas.draw_outline(
        &brand::MARK,
        mark.x as f32,
        mark.y as f32,
        48.0,
        Color::rgb(0x397FCB),
    );
    canvas.draw_outline(
        &brand::WORDMARK,
        76.0,
        mark.y as f32 + 12.0,
        22.0,
        theme.text,
    );
    // Parts of the left half, three times larger.
    for (from, to) in [
        ((8, 40, 190, 64), 12),
        ((8, 106, 190, 24), 220),
        ((8, 232, 190, 36), 304),
        ((8, 268, 190, 64), 424),
    ] {
        let big = magnify(&image, Rect::new(from.0, from.1, from.2, from.3), 3);
        image.canvas().copy_image(&big.as_ref(), 590, to);
    }
    image
}

pub fn generate(root: &Path, folder: &Path) -> Result<(), String> {
    fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let mut fonts = load(root)?;
    for (name, theme) in [("dark", DARK), ("light", LIGHT)] {
        for (i, image) in icons(&mut fonts, &theme).iter().enumerate() {
            save(&folder.join(format!("icons-{name}-{}.png", i + 1)), image)?;
        }
        save(
            &folder.join(format!("text-{name}.png")),
            &text(&mut fonts, &theme),
        )?;
    }
    Ok(())
}
