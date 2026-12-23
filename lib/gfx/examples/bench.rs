//! Times of typical work on a 1920 x 1080 surface:
//! `cargo run --release -p synordel-gfx --example bench --features std`.

use std::hint::black_box;
use std::time::Instant;
use synordel_gfx::text::LayoutOptions;
use synordel_gfx::*;

const SIZE: (u32, u32) = (1920, 1080);

/// Median of many runs in microseconds, printed for the build log.
fn time(name: &str, mut work: impl FnMut()) {
    work();
    let mut runs: Vec<f64> = (0..60)
        .map(|_| {
            let start = Instant::now();
            work();
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    println!(
        "bench gfx.{name:<24} {:>8.1} us   (best {:.1})",
        runs[runs.len() / 2],
        runs[0]
    );
}

fn main() {
    println!("AVX2: {}", blend::has_avx2());
    let mut screen = Image::new(SIZE.0, SIZE.1);
    let full = Rect::new(0, 0, SIZE.0 as i32, SIZE.1 as i32);
    let (dark, light) = (Color::rgb(0x101820), Color::rgb(0xF4F7FA));
    let mut window = Image::new(SIZE.0, SIZE.1);
    window.canvas().clear(dark);
    let mut glass = Image::new(SIZE.0, SIZE.1);
    glass.canvas().clear(light.with_alpha(100));
    let mut canvas = screen.canvas();
    time("clear", || black_box(&mut canvas).clear(dark));
    time("fill_translucent", || {
        black_box(&mut canvas).fill_rect(full, light.with_alpha(100))
    });
    time("copy", || {
        black_box(&mut canvas).copy_image(&window.as_ref(), 0, 0)
    });
    time("blit_opaque", || {
        black_box(&mut canvas).draw_image(&window.as_ref(), 0, 0, 255)
    });
    time("blit_translucent", || {
        black_box(&mut canvas).draw_image(&glass.as_ref(), 0, 0, 255)
    });
    time("blit_opacity", || {
        black_box(&mut canvas).draw_image(&window.as_ref(), 0, 0, 128)
    });
    time("scroll", || black_box(&mut canvas).scroll(full, 0, -20));
    let (cut, line) = (Chamfer::window(12), Color::rgb(0x397FCB));
    time("window_frame", || {
        black_box(&mut canvas).draw_chamfer(full, cut, dark, line, 1)
    });
    let mut circle = Path::new();
    circle.circle(Point::new(960.0, 540.0), 500.0);
    time("circle_1000px", || {
        black_box(&mut canvas).fill_path(&circle, &Transform::IDENTITY, FillRule::NonZero, light)
    });
    time("scale_down_half", || {
        black_box(&mut canvas).draw_image_scaled(&window.as_ref(), Rect::new(0, 0, 960, 540), 255)
    });
    let icons: Vec<Icon> = Icon::all().collect();
    time("72_icons_24px", || {
        for (i, icon) in icons.iter().enumerate() {
            black_box(&mut canvas).draw_icon(icon, i as i32 * 26, 0, 24, light, line);
        }
    });

    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../brand/generated/fonts/inter-regular.ttf"
    );
    let data = std::fs::read(path).expect("generated fonts").leak();
    let mut fonts = FontSystem::new();
    let font = fonts.add(data).expect("valid font");
    let style = TextStyle::new(font, 13.0, 18);
    let sentence = "Synordel öffnet Objekte, nicht Dateien; jede Version bleibt erhalten. ";
    let page = sentence.repeat(60 * 4);
    let options = LayoutOptions::paragraph(1900.0);
    let layout = TextLayout::new(&fonts, &page, &style, &options);
    println!(
        "page: {} characters, {} lines",
        page.chars().count(),
        layout.lines().len()
    );
    time("text_page_layout", || {
        black_box(TextLayout::new(&fonts, &page, &style, &options));
    });
    time("text_page_draw", || {
        layout.draw(black_box(&mut canvas), &mut fonts, 10, 0, light)
    });
    time("label_layout_and_draw", || {
        let label = TextLayout::new(
            &fonts,
            "Objektraum – Übersicht",
            &style,
            &LayoutOptions::label(200.0),
        );
        label.draw(black_box(&mut canvas), &mut fonts, 10, 10, light);
    });
    time("100_new_glyphs", || {
        let mut fresh = FontSystem::new();
        let font = fresh.add(data).expect("valid font");
        for glyph in 20..120 {
            canvas.draw_glyph(&mut fresh, font, glyph, 13.0, (50.0, 50), light);
        }
    });
}
