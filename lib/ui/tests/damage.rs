//! What the user sees is put together from partial repaints and partial
//! layouts. Both must lead to the same as doing everything again.

#[path = "../examples/gallery/scenes.rs"]
#[allow(dead_code)]
mod scenes;

use scenes::{Gallery, Scene};
use synordel_ui::testing::{Setup, Stage};
use synordel_ui::{Modifiers, PointerButton};

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: i32) -> i32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        ((self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) % n as u64) as i32
    }

    fn pick<T: Copy>(&mut self, list: &[T]) -> T {
        list[self.below(list.len() as i32) as usize]
    }
}

const KEYS: [&str; 22] = [
    "Tab",
    "Tab",
    "Tab",
    "Shift+Tab",
    "Enter",
    "Space",
    "Escape",
    "Up",
    "Down",
    "Left",
    "Right",
    "PageDown",
    "PageUp",
    "Home",
    "End",
    "Shift+Down",
    "Ctrl+Down",
    "Ctrl+A",
    "Ctrl+Z",
    "Ctrl+F",
    "Menu",
    "Delete",
];

fn step(stage: &mut Stage<Gallery>, rng: &mut Rng, size: (i32, i32)) -> String {
    let at = (rng.below(size.0 + 20) - 10, rng.below(size.1 + 20) - 10);
    match rng.below(16) {
        0..=3 => {
            stage.move_to(at.0, at.1);
            format!("move {at:?}")
        }
        4..=6 => {
            let clicks = 1 + (rng.below(5) == 0) as u32;
            stage.move_to(at.0, at.1);
            stage.click_here(PointerButton::Left, clicks);
            format!("click {at:?} x{clicks}")
        }
        7 => {
            stage.move_to(at.0, at.1);
            stage.click_here(PointerButton::Right, 1);
            format!("right {at:?}")
        }
        8 => {
            let to = (rng.below(size.0), rng.below(size.1));
            stage.drag(at, to);
            format!("drag {at:?} {to:?}")
        }
        9 => {
            let notches = rng.below(9) - 4;
            stage.wheel(notches);
            format!("wheel {notches}")
        }
        10..=12 => {
            let key = rng.pick(&KEYS);
            stage.keys(key);
            format!("key {key}")
        }
        13 => {
            let text = rng.pick(&["a", "Ä b", "x\ny", "recht"]);
            stage.type_text(text);
            format!("type {text:?}")
        }
        14 => {
            let time = rng.pick(&[10, 40, 90, 600]);
            stage.advance(time);
            format!("wait {time}")
        }
        _ => {
            stage.hold(Modifiers {
                control: rng.below(2) == 0,
                shift: rng.below(3) == 0,
                ..Modifiers::NONE
            });
            stage.move_to(at.0, at.1);
            stage.click_here(PointerButton::Left, 1);
            stage.hold(Modifiers::NONE);
            format!("click with keys {at:?}")
        }
    }
}

fn run(scene: Scene, seed: u64, steps: u32) {
    let mut rng = Rng(seed * 7919 + scene as u64 + 1);
    let setup = Setup {
        width: 520 + rng.below(300),
        height: 300 + rng.below(200),
        scale: rng.pick(&[100, 125, 150]),
        dark: rng.below(2) == 0,
        ..Setup::default()
    };
    let mut stage = Stage::new(Gallery::new(scene), setup);
    let mut log = Vec::new();
    for _ in 0..steps {
        log.push(step(&mut stage, &mut rng, (setup.width, setup.height)));
        let recent = || log[log.len().saturating_sub(6)..].join(", ");
        // Edges at 45° may differ by rounding of the clipped coverage.
        let (error, at) = stage.repaint_error();
        assert!(
            error <= 2,
            "{scene:?}, seed {seed}: pixel {at:?} differs by {error} after {}",
            recent()
        );
        if let Some(error) = stage.layout_error() {
            panic!("{scene:?}, seed {seed}: {error} after {}", recent());
        }
    }
    // Another size and theme are changes like others.
    stage.configure(|surface| {
        surface.width -= 90;
        surface.dark = !surface.dark;
    });
    assert!(
        stage.repaint_error().0 <= 2,
        "{scene:?}, seed {seed}: resized"
    );
}

macro_rules! scenes {
    ($($name:ident: $scene:ident, $seeds:expr;)*) => {
        $(#[test]
        fn $name() {
            for seed in 0..$seeds {
                run(Scene::$scene, seed, 60);
            }
        })*
    };
}

scenes! {
    controls: Controls, 8;
    typography: Type, 3;
    space: Space, 8;
    table: Table, 6;
    note: Note, 8;
    monitor: Monitor, 4;
    field: Field, 8;
    versions: Versions, 4;
    picture: Picture, 2;
}

/// Labels have room at every scale and in every language.
#[test]
fn nothing_is_cut() {
    use synordel_ui::i18n::Language;
    for language in Language::ALL {
        for scale in (100..=300).step_by(25) {
            for scene in [
                Scene::Controls,
                Scene::Monitor,
                Scene::Table,
                Scene::Field,
                Scene::Empty,
            ] {
                let setup = Setup {
                    width: 1100,
                    height: 700,
                    scale,
                    language,
                    ..Setup::default()
                };
                let mut stage = Stage::new(Gallery::new(scene), setup);
                stage.rest();
                let cut = stage.ui.stats().cut;
                assert_eq!(cut, 0, "{scene:?} in {language:?} at {scale} %");
            }
        }
    }
}
