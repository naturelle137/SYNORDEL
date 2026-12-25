//! Clipping, damage and memory bounds of the canvas.

mod common;

use common::{Rng, fonts};
use synordel_gfx::text::LayoutOptions;
use synordel_gfx::{
    Canvas, Chamfer, Color, FillRule, Icon, Image, ImageRef, Path, Rect, Region, Stroke,
    TextLayout, TextStyle, Transform, brand,
};

const W: i32 = 90;
const H: i32 = 70;
const STRIDE: usize = 101;
const EMPTY: u32 = 0xFF12_3456;

fn rect(rng: &mut Rng) -> Rect {
    Rect::new(
        rng.coordinate(),
        rng.coordinate(),
        rng.coordinate(),
        rng.coordinate(),
    )
}

/// One random operation with arbitrary coordinates.
fn draw(rng: &mut Rng, canvas: &mut Canvas<'_>, fonts: &mut common::Fonts, image: &Image) {
    let color = Color::rgb(rng.next()).with_alpha(rng.below(256) as u8);
    let r = rect(rng);
    let k = rng.below(256) as u8;
    match rng.below(16) {
        0 => canvas.fill_rect(r, color),
        1 => canvas.stroke_rect(r, rng.coordinate(), color),
        2 => canvas.fill_chamfer(r, Chamfer::control(rng.coordinate()), color),
        3 => canvas.stroke_chamfer(
            r,
            Chamfer::window(rng.coordinate()),
            rng.coordinate(),
            color,
        ),
        4 => canvas.draw_chamfer(
            r,
            Chamfer::control(5),
            color.with_alpha(255),
            Color::rgb(0),
            1,
        ),
        5 => canvas.draw_image(&image.as_ref(), r.x, r.y, k),
        6 => canvas.copy_image(&image.as_ref(), r.x, r.y),
        7 => {
            let to = Rect::new(r.x, r.y, rng.below(200) as i32, rng.below(200) as i32);
            canvas.draw_image_scaled(&image.as_ref(), to, k);
        }
        8 => canvas.scroll(r, rng.coordinate(), rng.coordinate()),
        9 => canvas.draw_mask(&[200; 77], 11, r.x, r.y, None, color),
        10 => {
            let icon = Icon::all().nth(rng.below(70) as usize).unwrap();
            canvas.draw_icon(&icon, r.x, r.y, rng.below(100) as i32, color, color);
        }
        11 | 12 => {
            let mut path = Path::new();
            path.move_to(r.x as f32, r.y as f32)
                .quad_to(r.w as f32, 5.0, 40.0, r.h as f32);
            path.line_to(rng.below(90) as f32, rng.below(90) as f32);
            if k < 128 {
                canvas.fill_path(&path, &Transform::IDENTITY, FillRule::EvenOdd, color);
            } else {
                canvas.stroke_path(
                    &path,
                    &Transform::rotate(1.0),
                    &Stroke::new(k as f32 / 20.0),
                    color,
                );
            }
        }
        13 => canvas.draw_outline(&brand::MARK, r.x as f32, r.y as f32, 60.0, color),
        14 => canvas.clear(color),
        _ => {
            let style = TextStyle::new(fonts.inter, 1.0 + k as f32 / 2.0, 20);
            let layout = TextLayout::new(
                &fonts.system,
                "Ägypt fj → ␀",
                &style,
                &LayoutOptions::default(),
            );
            layout.draw(canvas, &mut fonts.system, r.x, r.y, color);
        }
    }
}

#[test]
fn nothing_is_drawn_outside_the_clip() {
    let mut rng = Rng(99);
    let mut fonts = fonts();
    let image = Image::from_pixels(
        23,
        17,
        (0..23 * 17u32).map(|i| (i % 256) * 0x0101_0101).collect(),
    )
    .unwrap();
    for round in 0..6000 {
        let mut pixels = vec![EMPTY; STRIDE * H as usize];
        let mut canvas = Canvas::new(&mut pixels, W as u32, H as u32, STRIDE).unwrap();
        let clip = Rect::new(
            rng.below(80) as i32,
            rng.below(60) as i32,
            rng.below(60) as i32,
            rng.below(60) as i32,
        );
        canvas.clip_to(clip);
        if round % 2 == 0 {
            canvas.translate(rng.coordinate(), rng.coordinate());
        }
        draw(&mut rng, &mut canvas, &mut fonts, &image);
        let clip = clip.intersect(&Rect::new(0, 0, W, H));
        for (i, &px) in pixels.iter().enumerate() {
            let (x, y) = ((i % STRIDE) as i32, (i / STRIDE) as i32);
            assert!(
                clip.contains(x, y) || px == EMPTY,
                "round {round}: {x},{y} outside {clip:?}"
            );
        }
    }
}

/// Drawing a scene in pieces must give the same picture as drawing it whole;
/// otherwise partial updates would leave seams.
#[test]
fn damage_redraw_leaves_no_seams() {
    let mut fonts = fonts();
    let photo = Image::from_pixels(
        16,
        16,
        (0..256).map(|i| 0xFF00_0000 | (i * 0x0301)).collect(),
    )
    .unwrap();
    let mut scene = |canvas: &mut Canvas<'_>| {
        canvas.clear(Color::rgb(0x0B1118));
        canvas.draw_chamfer(
            Rect::new(4, 4, 80, 60),
            Chamfer::window(12),
            Color::rgb(0x16202A),
            Color::rgb(0x397FCB),
            1,
        );
        canvas.draw_image_scaled(&photo.as_ref(), Rect::new(50, 20, 29, 37), 200);
        let icon = Icon::named("intent").unwrap();
        canvas.draw_icon(&icon, 20, 8, 24, Color::rgb(0xF4F7FA), Color::rgb(0x71ADF0));
        let mut path = Path::new();
        path.move_to(8.0, 60.0)
            .cubic_to(30.0, 10.0, 60.0, 90.0, 80.0, 12.0);
        canvas.stroke_path(
            &path,
            &Transform::IDENTITY,
            &Stroke::new(3.0),
            Color::rgb(0x6DBE95).with_alpha(150),
        );
        let style = TextStyle::new(fonts.inter, 13.0, 18);
        TextLayout::new(
            &fonts.system,
            "Objektraum",
            &style,
            &LayoutOptions::default(),
        )
        .draw(canvas, &mut fonts.system, 10, 36, Color::rgb(0xF4F7FA));
    };
    let mut whole = Image::new(W as u32, H as u32);
    scene(&mut whole.canvas());
    let mut rng = Rng(5);
    for _ in 0..50 {
        let mut damage = Region::new();
        while damage.area() < (W * H) as i64 {
            let r = Rect::new(
                rng.below(90) as i32,
                rng.below(70) as i32,
                rng.below(50) as i32,
                rng.below(50) as i32,
            );
            damage.add(r.intersect(&Rect::new(0, 0, W, H)));
        }
        let mut pieces = Image::new(W as u32, H as u32);
        pieces.canvas().for_damage(&damage, &mut scene);
        let worst = whole
            .pixels()
            .iter()
            .zip(pieces.pixels())
            .flat_map(|(a, b)| {
                a.to_le_bytes()
                    .into_iter()
                    .zip(b.to_le_bytes())
                    .map(|(a, b)| a.abs_diff(b))
            });
        // Clipped edges may round the other way by one step.
        assert!(worst.max().unwrap() <= 1);
    }
}

#[test]
fn memory_must_fit() {
    let mut pixels = [0u32; 100];
    assert!(Canvas::new(&mut pixels, 10, 10, 10).is_some());
    assert!(Canvas::new(&mut pixels, 10, 10, 11).is_none());
    assert!(Canvas::new(&mut pixels, 10, 9, 11).is_some());
    assert!(Canvas::new(&mut pixels, 11, 9, 10).is_none());
    assert!(Canvas::new(&mut pixels, u32::MAX, u32::MAX, usize::MAX).is_none());
    assert!(Canvas::new(&mut [], 0, 0, 0).is_some());
    assert!(ImageRef::new(&[0; 6], 3, 2, 3).is_some() && ImageRef::new(&[0; 5], 3, 2, 3).is_none());
    // SAFETY: plain bytes of an array of integers.
    let bytes = unsafe { pixels.align_to_mut::<u8>().1 };
    assert!(Canvas::from_bytes(bytes, 10, 10, 40).is_some());
    assert!(Canvas::from_bytes(bytes, 10, 10, 42).is_none());
    assert!(Canvas::from_bytes(&mut bytes[1..], 5, 5, 40).is_none());
    assert!(ImageRef::from_bytes(&bytes[4..], 9, 10, 40).is_some());
}

#[test]
fn views_scroll_and_crop() {
    let mut image = Image::new(8, 8);
    let white = Color::rgb(0xFFFFFF);
    image.canvas().inside(Rect::new(2, 3, 4, 4), |canvas| {
        assert_eq!(canvas.clip(), Rect::new(0, 0, 4, 4));
        canvas.fill_rect(Rect::new(-5, -5, 6, 6), white);
        canvas.fill_rect(Rect::new(3, 3, 9, 9), white);
    });
    let lit = |image: &Image| -> Vec<(usize, usize)> {
        let lit = image.pixels().iter().enumerate().filter(|p| *p.1 != 0);
        lit.map(|(i, _)| (i % 8, i / 8)).collect()
    };
    assert_eq!(lit(&image), [(2, 3), (5, 6)]);
    image.canvas().scroll(Rect::new(0, 0, 8, 8), 1, -3);
    // The rows uncovered at the bottom keep their old content.
    assert_eq!(lit(&image), [(3, 0), (6, 3), (5, 6)]);
    let part = image.as_ref();
    let part = part.crop(Rect::new(6, 3, 50, 1));
    assert_eq!(
        (part.width(), part.height(), part.row(0)),
        (2, 1, &[u32::MAX, 0][..])
    );
    let mut state = Image::new(4, 4);
    let mut canvas = state.canvas();
    let saved = canvas.save();
    canvas.clip_to(Rect::new(1, 1, 1, 1));
    canvas.translate(2, 2);
    assert!(
        !canvas.is_visible(Rect::new(0, 0, 9, 9)) && canvas.is_visible(Rect::new(-1, -1, 1, 1))
    );
    canvas.restore(saved);
    assert_eq!(canvas.clip(), Rect::new(0, 0, 4, 4));
}

#[test]
fn chamfers_are_symmetric_and_lines_have_one_width() {
    let (surface, line) = (Color::rgb(0x101820), Color::rgb(0xFFFFFF));
    let mut image = Image::new(40, 40);
    let mut canvas = image.canvas();
    canvas.clear(surface);
    canvas.stroke_chamfer(Rect::new(0, 0, 40, 40), Chamfer::window(12), 1, line);
    let at = |x: usize, y: usize| (image.pixels()[y * 40 + x] & 255) as i32;
    assert_eq!(
        (at(0, 0), at(11, 0), at(20, 0), at(0, 20)),
        (0x20, at(0, 11), 255, 255)
    );
    // A diagonal line of width 1 covers sqrt(2) pixels in every row.
    for y in 2..10 {
        let covered: i32 = (0..20).map(|x| at(x, y) - 0x20).sum();
        assert!((covered - 315).abs() < 6, "row {y}: {covered}");
        for x in 0..20 {
            assert!((at(x, y) - at(y, x)).abs() <= 1);
        }
    }
    // The border hides the background completely where filling and line meet.
    let mut image = Image::new(40, 40);
    let mut canvas = image.canvas();
    canvas.clear(Color::rgb(0x00FF00));
    canvas.draw_chamfer(
        Rect::new(0, 0, 40, 40),
        Chamfer::window(12),
        Color::rgb(0),
        Color::rgb(0),
        1,
    );
    for y in 0..12 {
        for x in 13 - y..40 {
            assert_eq!(image.pixels()[y * 40 + x], 0xFF00_0000, "{x},{y}");
        }
    }
}

#[test]
fn icons_are_complete() {
    let names: Vec<&str> = Icon::all().map(|i| i.name()).collect();
    assert_eq!(names.len(), 75);
    assert_eq!(Icon::named("settings"), Icon::named("configuration"));
    assert_eq!(Icon::named("search"), Icon::named("discovery"));
    assert!(Icon::named("folder").is_none() && Icon::named("").is_none());
    // Every icon draws something at every size and stays inside its square.
    for icon in Icon::all() {
        for size in [12, 16, 20, 24, 32, 48, 72] {
            let mut image = Image::new(size as u32 + 8, size as u32 + 8);
            let white = Color::rgb(0xFFFFFF);
            image.canvas().draw_icon(&icon, 4, 4, size, white, white);
            let row = size as usize + 8;
            let mut covered = 0;
            for (i, px) in image.pixels().iter().enumerate().filter(|p| *p.1 != 0) {
                let (x, y) = ((i % row) as i32, (i / row) as i32);
                let slack = 1 + size / 24;
                let square = Rect::new(4, 4, size, size).inset(-slack);
                assert!(square.contains(x, y), "{} at {size}: {x},{y}", icon.name());
                covered += px >> 24;
            }
            assert!(
                covered as i32 / 255 > size / 2,
                "{} is empty at {size}",
                icon.name()
            );
        }
    }
}
