//! Random sessions. After every step the picture made of partial repaints has
//! to be the same as one drawn as a whole, whatever the user and the
//! components do.

mod common;

use common::{Random, Stage};
use synordel_contracts::common::Size;
use synordel_contracts::compositor::shell_control::{Edge, Layer};
use synordel_contracts::compositor::{CursorShape, SurfaceRole, Theme};
use synordel_contracts::input::sink::Button;
use synordel_gfx::Rect;

const EDGES: [Edge; 6] = [
    Edge::Top,
    Edge::Bottom,
    Edge::Left,
    Edge::Right,
    Edge::Fill,
    Edge::Center,
];
const LAYERS: [Layer; 5] = [
    Layer::Background,
    Layer::Panel,
    Layer::Overlay,
    Layer::Notice,
    Layer::Display,
];

fn pick<T: Copy>(random: &mut Random, from: &[T]) -> Option<T> {
    match from.len() {
        0 => None,
        count => Some(from[random.below(count as i32) as usize]),
    }
}

/// One step; returns what it was, for messages.
fn step(stage: &mut Stage, random: &mut Random) -> String {
    let ids: Vec<u32> = stage.clients.keys().copied().collect();
    let windows: Vec<u64> = stage.desktop.windows().iter().map(|w| w.id).collect();
    let (width, height) = (stage.size.0 as i32, stage.size.1 as i32);
    let id = pick(random, &ids);
    let window = pick(random, &windows);
    match random.below(40) {
        0..=2 if ids.len() < 14 => {
            let connection = 2 + random.below(3) as u64;
            let role = if random.chance(25) {
                SurfaceRole::Dialog
            } else {
                SurfaceRole::Window
            };
            let size = (20 + random.below(width), 20 + random.below(height));
            let options = synordel_contracts::compositor::compositor::Options {
                title: "Fenster mit einem Namen".into(),
                role,
                size: Size {
                    width: size.0 as u32,
                    height: size.1 as u32,
                },
                icon: "note".into(),
                ..Default::default()
            };
            let owner = Stage::owner(connection);
            let id = stage.act(|desktop| desktop.create_window(owner, options));
            stage.admit(id.unwrap());
            // Sometimes the picture comes later.
            if random.chance(80) {
                stage.draw(id.unwrap());
            }
            format!("new window {size:?}")
        }
        3 if ids.len() < 14 => {
            let layer = pick(random, &LAYERS).unwrap();
            let edge = pick(random, &EDGES).unwrap();
            let size = (
                1 + random.below(width / 2) as u32,
                1 + random.below(height / 4) as u32,
            );
            stage.layer(layer, edge, size.0, size.1);
            format!("new layer {layer:?} {edge:?} {size:?}")
        }
        4 if ids.len() < 14 => {
            let Some(parent) = id else { return "-".into() };
            let anchor = Rect::new(random.below(200) - 50, random.below(200) - 50, 20, 20);
            stage.popup(parent, anchor, 60, 80);
            format!("popup of {parent}")
        }
        5 => {
            if let Some(id) = id {
                stage.remove(id);
            }
            format!("remove {id:?}")
        }
        6..=11 => {
            let Some(id) = id else { return "-".into() };
            if stage.clients[&id].state.is_none() {
                return "-".into();
            }
            if random.chance(30) {
                stage.draw(id);
            }
            let area = Rect::new(
                random.below(300) - 20,
                random.below(200) - 20,
                random.below(120),
                random.below(90),
            );
            let color = random.next() as u32;
            stage.change(id, area, color);
            format!("{id} changes {area:?}")
        }
        12..=19 => {
            let (x, y) = (random.below(width), random.below(height));
            stage.point(x, y);
            format!("pointer {x} {y}")
        }
        20..=24 => {
            let button = pick(random, &[Button::Left, Button::Left, Button::Right]).unwrap();
            let down = random.chance(50);
            stage.act(|desktop| desktop.button(button, down));
            format!("{button:?} {down}")
        }
        25..=28 => {
            const KEYS: [u16; 14] = [
                0xE0, 0xE2, 0xE3, 0x2B, 0x2C, 0x3D, 0x40, 0x41, 0x4F, 0x50, 0x51, 0x52, 0x04, 0x28,
            ];
            let key = pick(random, &KEYS).unwrap();
            let down = random.chance(60);
            stage.key(key, down);
            format!("key {key:#x} {down}")
        }
        29 => {
            let theme = pick(random, &[Theme::Light, Theme::Dark]).unwrap();
            stage.act(|desktop| desktop.set_theme(theme));
            format!("{theme:?}")
        }
        30 => {
            let percent = pick(random, &[100, 125, 150, 200]).unwrap();
            stage.act(|desktop| desktop.set_scale(percent)).unwrap();
            format!("scale {percent}")
        }
        31 => {
            let Some(window) = window else {
                return "-".into();
            };
            let context = random.below(2) as u32;
            if random.chance(50) {
                stage.act(|desktop| desktop.set_context(context));
            } else {
                stage
                    .act(|desktop| desktop.move_to_context(window, context))
                    .unwrap();
            }
            format!("context {context}")
        }
        32 => {
            let Some(window) = window else {
                return "-".into();
            };
            let on = random.chance(60);
            stage.act(|desktop| desktop.minimize(window, on)).unwrap();
            format!("minimize {window} {on}")
        }
        33 => {
            let Some(window) = window else {
                return "-".into();
            };
            let on = random.chance(60);
            stage.act(|desktop| desktop.maximize(window, on)).unwrap();
            format!("maximize {window} {on}")
        }
        34 => {
            let Some(id) = id else { return "-".into() };
            let visible = random.chance(50);
            let _ = stage.act(|desktop| desktop.set_layer_visible(id, visible));
            format!("layer {id} {visible}")
        }
        35 => {
            let Some(id) = id else { return "-".into() };
            let shape = pick(random, CursorShape::ALL).unwrap();
            stage.act(|desktop| {
                desktop.set_cursor(id, shape);
                desktop.set_subtitle(id, "Version 8");
            });
            format!("{shape:?} for {id}")
        }
        36 => {
            let Some(window) = window else {
                return "-".into();
            };
            match random.below(3) {
                0 => stage.act(|desktop| desktop.close(window)).unwrap(),
                1 => stage.act(|desktop| desktop.discard(window)).unwrap(),
                _ => stage.act(|desktop| desktop.activate(window)).unwrap(),
            }
            format!("close or activate {window}")
        }
        _ => {
            let time = random.below(300) as u64;
            stage.wait(time);
            format!("{time} ms")
        }
    }
}

fn session(seed: u64, motion: bool) {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let size = pick(&mut random, &[(640, 400), (500, 380), (333, 501)]).unwrap();
    let mut stage = Stage::new(size.0, size.1);
    stage.desktop.set_motion(motion);
    stage.obedient = random.chance(70);
    stage.layer(Layer::Background, Edge::Fill, 0, 0);
    if random.chance(70) {
        stage.layer(Layer::Panel, Edge::Top, 0, 30);
    }
    let mut story = Vec::new();
    for _ in 0..70 {
        stage.story = format!("seed {seed}, after {:?}", story.last());
        story.push(step(&mut stage, &mut random));
        if stage.obedient && random.chance(80) {
            stage.obey();
        }
        if random.chance(80) {
            stage.frame();
            let recent = story.len().saturating_sub(6);
            stage.check(&format!("seed {seed}, after {:?}", &story[recent..]));
        }
        stage.focused();
        for window in stage.desktop.windows() {
            let frame = window.frame;
            assert!(
                frame.y >= 0 && frame.y < size.1 as i32 && frame.x < size.0 as i32,
                "seed {seed}: a window out of reach: {frame:?} after {story:?}"
            );
        }
    }
    // It always comes to rest.
    for (button, key) in [(Button::Left, 0xE0), (Button::Right, 0xE2)] {
        stage.act(|desktop| {
            desktop.button(button, false);
            desktop.key(key, false);
        });
    }
    for key in 0..256 {
        stage.key(key, false);
    }
    stage.wait(6000);
    stage.settle();
    stage.check(&format!("seed {seed}, at the end of {story:?}"));
    assert_eq!(stage.desktop.deadline(), None, "seed {seed}");
}

/// `SEEDS=5000` for a long search.
fn seeds() -> u64 {
    let seeds = std::env::var("SEEDS").ok();
    seeds.and_then(|seeds| seeds.parse().ok()).unwrap_or(50)
}

#[test]
fn partial_and_whole_pictures_are_the_same() {
    for seed in 1..=seeds() {
        session(seed, false);
    }
}

#[test]
fn also_while_things_fade() {
    for seed in 1..=seeds() {
        session(1_000_000 + seed, true);
    }
}
