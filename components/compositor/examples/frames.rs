//! Time for one picture at 1920x1080 with six windows, without the way to the
//! display: `cargo run --release -p synordel-compositor --example frames`.

#[path = "../tests/common/mod.rs"]
mod common;

use std::time::{Duration, Instant};

use common::Stage;
use synordel_contracts::compositor::Theme;
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_gfx::Rect;

/// Median and best time of a frame after `change`.
fn measure(stage: &mut Stage, name: &str, mut change: impl FnMut(&mut Stage, i32)) {
    let mut times: Vec<Duration> = Vec::new();
    let mut drawn = 0;
    for round in 0..200 {
        change(stage, round);
        let start = Instant::now();
        stage.frame();
        times.push(start.elapsed());
        drawn += stage.drawn;
        stage.now += Duration::from_millis(17);
    }
    times.sort();
    println!(
        "{name:<32} median {:>8.1?} best {:>8.1?}  {:>8} pixels",
        times[times.len() / 2],
        times[0],
        drawn / 200
    );
}

fn main() {
    let mut stage = Stage::new(1920, 1080);
    stage.desktop.set_motion(false);
    stage.layer(Layer::Background, Edge::Fill, 0, 0);
    stage.layer(Layer::Panel, Edge::Top, 0, 36);
    stage.layer(Layer::Panel, Edge::Left, 56, 0);
    let ids: Vec<u32> = (0..6)
        .map(|index| stage.window("Fenster", 700 + index * 60, 500 + index * 30))
        .collect();
    let top = ids[5];
    stage.point(900, 500);
    stage.settle();

    measure(&mut stage, "pointer moves", |stage, round| {
        stage.point(600 + round, 400);
    });
    measure(&mut stage, "a letter is typed", |stage, round| {
        let area = Rect::new(20 + round, 40, 12, 18);
        stage.change(top, area, 0xff00_0000 + round as u32);
    });
    measure(&mut stage, "a window scrolls", |stage, round| {
        let everything = Rect::new(0, 0, 1000, 650);
        stage.change(top, everything, 0xff00_0000 + round as u32);
    });
    let frame = stage.frame_of(top);
    stage.press(frame.x + 200, frame.y + 15);
    measure(&mut stage, "a window is moved", |stage, round| {
        stage.point(frame.x + 200 + round, frame.y + 40);
    });
    stage.release();
    measure(&mut stage, "everything changes", |stage, round| {
        let theme = if round % 2 == 0 {
            Theme::Light
        } else {
            Theme::Dark
        };
        stage.act(|desktop| desktop.set_theme(theme));
    });
    let overlay = stage.layer(Layer::Overlay, Edge::Fill, 0, 0);
    stage
        .act(|desktop| desktop.set_layer_visible(overlay, true))
        .expect("a layer");
    measure(&mut stage, "the same below a veil", |stage, _| {
        stage.desktop.damage_all();
    });
}
