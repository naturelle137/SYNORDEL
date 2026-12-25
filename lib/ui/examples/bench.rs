//! Times of typical work: `cargo run --release -p synordel-ui --example bench`.
//!
//! A frame here is everything from the message to the pixels: view, layout,
//! recording, comparing and drawing what changed.

#[path = "gallery/scenes.rs"]
#[allow(dead_code)]
mod scenes;

use std::rc::Rc;
use std::time::Instant;

use scenes::{Gallery, Scene};
use synordel_ui::testing::{Setup, Stage};
use synordel_ui::{Atom, Key, TextBuffer};

/// The links of a text, as `synordel_objects_ui::links::atoms` finds them;
/// that crate is above this one.
fn links(text: &str) -> Vec<Atom> {
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(middle) = text[at..].find("](synordel:").map(|i| at + i) {
        let end = middle + "](synordel:".len() + 33;
        if let Some(start) = text[at..middle].rfind('[').map(|i| at + i) {
            found.push(Atom {
                range: start..end,
                label: text[start + 1..middle].into(),
            });
        }
        at = end;
    }
    found
}

/// Median and best of many runs in microseconds.
fn time(name: &str, stage: &mut Stage<Gallery>, mut work: impl FnMut(&mut Stage<Gallery>, u32)) {
    let mut runs: Vec<f64> = (0..200)
        .map(|n| {
            let start = Instant::now();
            work(stage, n);
            start.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    runs.sort_by(f64::total_cmp);
    let (median, best) = (runs[runs.len() / 2], runs[0]);
    println!(
        "bench ui.{name:<26} {median:>8.0} us   (best {best:.0}, {} commands)",
        stage.ui.stats().commands
    );
}

fn stage(scene: Scene) -> Stage<Gallery> {
    let setup = Setup {
        width: 1600,
        height: 1000,
        ..Setup::default()
    };
    let mut stage = Stage::new(Gallery::new(scene), setup);
    stage.rest();
    stage
}

fn main() {
    let mut s = stage(Scene::Controls);
    time("hover", &mut s, |s, n| {
        s.move_to(40 + (n as i32 % 2) * 200, 40)
    });
    time("first frame", &mut s, |s, n| {
        s.configure(|surface| surface.dark = n % 2 == 0);
    });
    let mut s = stage(Scene::Space);
    s.click_at(500, 100);
    time("list, next row", &mut s, |s, n| {
        s.key(if n % 12 < 6 { Key::Down } else { Key::Up });
    });
    let mut s = stage(Scene::Field);
    s.click_at(420, 60);
    time("field, move tile", &mut s, |s, n| {
        s.keys(if n % 2 == 0 {
            "Ctrl+Right"
        } else {
            "Ctrl+Left"
        });
    });

    let line = "Ein Absatz mit genug Wörtern, um in dieser Breite mehrere Zeilen zu füllen. ";
    let text = format!("{}\n", line.repeat(3)).repeat((1 << 20) / (3 * line.len() + 1));
    let start = Instant::now();
    let buffer = TextBuffer::new(&text);
    println!(
        "bench ui.{:<26} {:>8.0} us",
        "open 1 MB",
        start.elapsed().as_secs_f64() * 1e6
    );
    // The same length with 500 links, which read as one unit each.
    let paragraphs: Vec<&str> = text.split_inclusive('\n').collect();
    let every = paragraphs.len() / 500;
    let link = "[Pflanzplan](synordel:000102030405060708090a0b0c0d0e0f) ";
    let linked: String = paragraphs
        .iter()
        .enumerate()
        .map(|(n, paragraph)| match n % every == 0 && n / every < 500 {
            true => format!("{link}{}", &paragraph[link.len()..]),
            false => (*paragraph).into(),
        })
        .collect();
    assert_eq!(linked.len(), text.len());
    assert_eq!(links(&linked).len(), 500);
    let mut s = stage(Scene::Note);
    s.app().note.edit(|note| {
        *note = synordel_ui::Document::new(&linked);
        note.set_atoms(Rc::new(links));
    });
    s.click_at(500, 300);
    time("type in 1 MB, 500 links", &mut s, |s, _| s.type_text("a"));
    time("wheel, 500 links", &mut s, |s, _| s.wheel(-1));

    let mut s = stage(Scene::Note);
    s.app()
        .note
        .edit(|note| *note = synordel_ui::Document::new(&buffer.text()));
    s.click_at(500, 300);
    time("type in 1 MB", &mut s, |s, _| s.type_text("a"));
    time("wheel in 1 MB, one frame", &mut s, |s, _| s.wheel(-1));
    time("jump in 1 MB", &mut s, |s, n| {
        s.keys(if n % 2 == 0 { "Ctrl+End" } else { "Ctrl+Home" });
    });
    s.keys("Ctrl+F");
    s.type_text("genug");
    time("next match of 14000", &mut s, |s, _| s.key(Key::Enter));
}
