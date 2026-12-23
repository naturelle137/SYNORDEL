//! Shaping, line breaking, measuring and editing with the real fonts.

mod common;

use common::{Fonts, fonts};
use synordel_gfx::text::{Align, Features, LayoutOptions, Span};
use synordel_gfx::{Canvas, Color, FontSystem, Image, TextLayout, TextStyle};

fn layout(fonts: &Fonts, text: &str, options: &LayoutOptions) -> TextLayout {
    TextLayout::new(
        &fonts.system,
        text,
        &TextStyle::new(fonts.inter, 13.0, 18),
        options,
    )
}

fn lines(layout: &TextLayout) -> Vec<&str> {
    layout
        .lines()
        .iter()
        .map(|l| &layout.text()[l.range.clone()])
        .collect()
}

#[test]
fn kerning_and_marks_come_from_the_font() {
    let f = fonts();
    let width = |font, text: &str| {
        TextLayout::new(
            &f.system,
            text,
            &TextStyle::new(font, 100.0, 120),
            &LayoutOptions::default(),
        )
        .lines()[0]
            .width
    };
    for font in [f.inter, f.manrope] {
        assert!(width(font, "AV") < width(font, "A") + width(font, "V") - 2.0);
        assert!(width(font, "To") < width(font, "T") + width(font, "o") - 2.0);
        assert!((width(font, "HH") - 2.0 * width(font, "H")).abs() < 2.0);
    }
    // A combining mark needs no room and sits on its letter.
    assert_eq!(width(f.inter, "a\u{308}"), width(f.inter, "a"));
    let draw = |text: &str| {
        let mut system = common::fonts();
        let style = TextStyle::new(system.inter, 40.0, 60);
        let mut image = Image::new(40, 60);
        TextLayout::new(&system.system, text, &style, &LayoutOptions::default()).draw(
            &mut image.canvas(),
            &mut system.system,
            4,
            0,
            Color::rgb(0xFFFFFF),
        );
        image
    };
    let (composed, combined) = (draw("ä"), draw("a\u{308}"));
    let differing = composed
        .pixels()
        .iter()
        .zip(combined.pixels())
        .filter(|(a, b)| (*a >> 24).abs_diff(*b >> 24) > 90);
    assert!(differing.count() < 12);
}

#[test]
fn tabular_figures_have_one_width() {
    let f = fonts();
    for font in [f.inter, f.medium, f.manrope, f.mono] {
        let style = TextStyle::new(font, 13.0, 18).features(Features::TABULAR);
        let widths: Vec<f32> = "0123456789"
            .chars()
            .map(|c| {
                let text = c.to_string();
                TextLayout::new(&f.system, &text, &style, &LayoutOptions::default()).lines()[0]
                    .width
            })
            .collect();
        assert!(
            widths.iter().all(|w| (w - widths[0]).abs() < 0.01),
            "{widths:?}"
        );
    }
}

#[test]
fn wraps_at_words_and_breaks_long_ones() {
    let f = fonts();
    let text = "Kurze Sätze brechen um.\nDonaudampfschifffahrtsgesellschaftskapitän\n\nEnde";
    let wrapped = layout(&f, text, &LayoutOptions::paragraph(90.0));
    let shown = lines(&wrapped);
    assert_eq!(shown[..2], ["Kurze Sätze ", "brechen um."]);
    assert_eq!(shown[shown.len() - 2..], ["", "Ende"]);
    assert_eq!(
        shown[2..shown.len() - 2].concat(),
        "Donaudampfschifffahrtsgesellschaftskapitän"
    );
    assert!(shown.len() > 6 && wrapped.lines().iter().all(|l| l.width <= 90.0));
    assert_eq!(wrapped.height(), 18 * shown.len() as i32);
    // Extreme widths terminate with one character per line.
    assert_eq!(
        lines(&layout(&f, "abc", &LayoutOptions::paragraph(0.0))),
        ["a", "b", "c"]
    );
    // Empty text and a newline at the end still have a line for the caret.
    assert_eq!(lines(&layout(&f, "", &LayoutOptions::default())), [""]);
    assert_eq!(
        lines(&layout(&f, "a\r\n", &LayoutOptions::default())),
        ["a", ""]
    );
    // Soft hyphens show only where the line ends.
    let soft = "Objekt\u{AD}raum";
    let whole = layout(&f, soft, &LayoutOptions::default()).lines()[0].width;
    assert_eq!(
        whole,
        layout(&f, "Objektraum", &LayoutOptions::default()).lines()[0].width
    );
    let split = layout(&f, soft, &LayoutOptions::paragraph(60.0));
    let hyphenated = layout(&f, "Objekt-", &LayoutOptions::default()).lines()[0].width;
    assert_eq!(split.lines().len(), 2);
    assert!((split.lines()[0].width - hyphenated).abs() < 0.8);
}

#[test]
fn ellipsis_fits() {
    let f = fonts();
    let full = layout(&f, "Projektplan Synordel 2026", &LayoutOptions::default());
    for width in 0..=full.width() + 5 {
        let cut = layout(&f, full.text(), &LayoutOptions::label(width as f32));
        assert_eq!(cut.is_truncated(), width < full.width(), "{width}");
        assert_eq!(cut.lines().len(), 1);
        assert!(cut.width() <= width.max(13), "{width}: {}", cut.width());
        assert!(full.text().starts_with(lines(&cut)[0]) && !lines(&cut)[0].ends_with(' '));
    }
    let options = LayoutOptions {
        max_lines: 2,
        ellipsis: true,
        ..LayoutOptions::paragraph(80.0)
    };
    let cut = layout(&f, "eins zwei drei vier fünf sechs sieben acht", &options);
    assert_eq!(cut.lines().len(), 2);
    assert!(cut.lines()[1].truncated && !cut.lines()[0].truncated && cut.width() <= 80);
}

#[test]
fn alignment_and_spans() {
    let f = fonts();
    let end = layout(
        &f,
        "rechts",
        &LayoutOptions::paragraph(200.0).align(Align::End),
    );
    assert!((end.lines()[0].x + end.lines()[0].width - 200.0).abs() < 0.01);
    let center = layout(
        &f,
        "Mitte",
        &LayoutOptions::paragraph(200.0).align(Align::Center),
    );
    assert!((center.lines()[0].x * 2.0 + center.lines()[0].width - 200.0).abs() < 0.01);
    let base = TextStyle::new(f.inter, 13.0, 18);
    let big = TextStyle::new(f.manrope, 26.0, 34);
    let spans = [Span {
        range: 6..11,
        style: big,
    }];
    let rich = TextLayout::rich(
        &f.system,
        "klein GROSS klein",
        &base,
        &spans,
        &LayoutOptions::default(),
    );
    let plain = layout(&f, "klein GROSS klein", &LayoutOptions::default());
    assert!(rich.width() > plain.width() + 30 && rich.height() >= 34);
    // Spans that do not fit the text are ignored, not trusted.
    let odd = [
        Span {
            range: 3..999,
            style: big,
        },
        Span {
            range: 1000..1002,
            style: big,
        },
    ];
    TextLayout::rich(&f.system, "äöü", &base, &odd, &LayoutOptions::default());
}

#[test]
fn caret_hit_and_selection_agree() {
    let f = fonts();
    let text = "Größe: 12\te\u{301}a 👩‍💻!\nZweite Zeile mit mehreren Wörtern";
    for options in [LayoutOptions::default(), LayoutOptions::paragraph(120.0)] {
        let l = layout(&f, text, &options);
        let mut at = 0;
        let mut stops = 0;
        loop {
            let caret = l.caret(at);
            let hit = l.hit(caret.x, caret.top + caret.height / 2);
            assert_eq!(l.caret(hit), caret, "at {at}");
            if at == text.len() {
                break;
            }
            let next = l.next_grapheme(at);
            assert_eq!(l.previous_grapheme(next), at);
            at = next;
            stops += 1;
        }
        // The accented letter and the emoji sequence count once each.
        assert_eq!(
            stops,
            "Größe: 12\t".chars().count() + 5 + 1 + "Zweite Zeile mit mehreren Wörtern".len() - 1
        );
        assert_eq!(l.selection(0..text.len()).len(), l.lines().len());
        assert!(l.selection(4..4).is_empty());
    }
    let l = layout(&f, "eins zwei-drei", &LayoutOptions::default());
    assert_eq!(
        (l.word_at(6), l.next_word(0), l.previous_word(9)),
        (5..9, 5, 5)
    );
    assert_eq!((l.next_word(12), l.previous_word(0)), (14, 0));
    assert_eq!((l.hit(-50.0, -9), l.hit(9999.0, 9999)), (0, 14));
    let one = l.selection(5..9);
    let (a, b) = (l.caret(5).x, l.caret(9).x);
    assert!(one.len() == 1 && (one[0].w as f32 - (b - a)).abs() < 2.0);
    // Offsets inside a character are moved to its start.
    let umlaut = layout(&f, "äb", &LayoutOptions::default());
    assert_eq!((umlaut.next_grapheme(1), umlaut.next_grapheme(99)), (2, 3));
}

#[test]
fn fallback_and_cache() {
    let mut f = fonts();
    let plain = Features::NONE;
    assert_eq!(f.system.resolve(f.inter, 'x', plain).0, f.inter);
    assert_eq!(f.system.resolve(f.inter, '╬', plain).0, f.mono);
    assert_eq!(f.system.resolve(f.inter, '龍', plain), (f.inter, 0));
    assert!(f.system.add(b"no font at all").is_err());
    let l = layout(&f, "Zwischenspeicher", &LayoutOptions::default());
    let mut image = Image::new(200, 20);
    let mut run = |system: &mut FontSystem, x: f32| {
        l.draw_at(&mut image.canvas(), system, x, 0, Color::rgb(0xFFFFFF));
        system.rendered()
    };
    let first = run(&mut f.system, 0.0);
    assert!(first >= 10);
    assert_eq!(
        (run(&mut f.system, 0.0), run(&mut f.system, 7.0)),
        (first, first)
    );
    assert!(run(&mut f.system, 0.5) > first);
}

/// A cache far too small for the text must change speed only.
#[test]
fn small_cache_gives_the_same_picture() {
    let render = |bytes: usize| {
        let mut system = FontSystem::with_cache(bytes);
        let font = system.add(common::font_data("inter-regular")).unwrap();
        let text: String = (0x21..0x250).filter_map(char::from_u32).collect();
        let mut image = Image::new(300, 1000);
        let mut canvas: Canvas<'_> = image.canvas();
        for size in [11.0, 13.0, 22.0] {
            let style = TextStyle::new(font, size, 24);
            let l = TextLayout::new(&system, &text, &style, &LayoutOptions::paragraph(300.0));
            for _ in 0..2 {
                l.draw(
                    &mut canvas,
                    &mut system,
                    0,
                    size as i32 * 9,
                    Color::rgb(0x71ADF0),
                );
            }
        }
        (image, system.rendered())
    };
    let (large, once) = render(FontSystem::DEFAULT_CACHE);
    let (small, often) = render(20_000);
    assert!(large == small && often > once);
}

#[test]
fn damaged_fonts_do_not_panic() {
    let data = common::font_data("manrope-medium");
    let mut rng = common::Rng(77);
    for _ in 0..150 {
        let mut bad = data.to_vec();
        for _ in 0..1 + rng.below(40) {
            let at = rng.below(bad.len() as u32) as usize;
            bad[at] = rng.next() as u8;
        }
        bad.truncate(bad.len() - rng.below(3) as usize * rng.below(20_000) as usize);
        let mut system = FontSystem::new();
        let Ok(font) = system.add(bad.leak()) else {
            continue;
        };
        let style = TextStyle::new(font, 14.0, 20).features(Features::TABULAR);
        let l = TextLayout::new(
            &system,
            "AV Ärger 123 → fjord",
            &style,
            &LayoutOptions::paragraph(80.0),
        );
        let mut image = Image::new(90, 60);
        l.draw(&mut image.canvas(), &mut system, 0, 0, Color::rgb(0xFFFFFF));
    }
}
