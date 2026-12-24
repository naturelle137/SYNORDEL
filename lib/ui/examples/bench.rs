//! Times of typical work: `cargo run --release -p synordel-ui --example bench`.
//!
//! A frame here is everything from the message to the pixels: view, layout,
//! recording, comparing and drawing what changed.

#[path = "gallery/scenes.rs"]
#[allow(dead_code)]
mod scenes;

use std::time::Instant;

use scenes::{Gallery, Scene};
use synordel_ui::testing::{Setup, Stage};
use synordel_ui::{Key, TextBuffer};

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
