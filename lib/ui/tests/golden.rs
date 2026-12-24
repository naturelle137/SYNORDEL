//! Every picture of the gallery has a fingerprint in `golden.txt`: pictures
//! themselves do not belong into the repository. After a wanted change look
//! at `cargo run -p synordel-ui --example gallery` and then run this test with
//! `UPDATE_GOLDEN=1`.

#[path = "../examples/gallery/scenes.rs"]
#[allow(dead_code)]
mod scenes;

use std::fmt::Write;

use scenes::{Gallery, SHOTS, language};
use synordel_ui::testing::{Setup, Stage, fingerprint};

#[test]
fn pictures_are_unchanged() {
    let mut now = String::new();
    for (name, scene, script) in SHOTS {
        for (theme, code, scale) in [
            ("dark", "de", 100),
            ("light", "en", 100),
            ("dark", "en", 200),
            ("light", "de", 150),
        ] {
            let setup = Setup {
                width: 1000,
                height: 640,
                scale,
                dark: theme == "dark",
                language: language(code),
                ..Setup::default()
            };
            let mut stage = Stage::new(Gallery::new(scene), setup);
            stage.rest();
            stage.play(script, |_, _| {}).unwrap();
            let print = fingerprint(stage.image());
            writeln!(now, "{name}-{theme}-{code}-{scale} {print}").unwrap();
        }
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/golden.txt");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        return std::fs::write(path, now).unwrap();
    }
    let known = std::fs::read_to_string(path).unwrap_or_default();
    let changed: Vec<&str> = now
        .lines()
        .filter(|line| !known.lines().any(|k| k == *line))
        .filter_map(|line| line.split(' ').next())
        .collect();
    assert!(
        changed.is_empty(),
        "changed pictures (draw them with the gallery example): {changed:#?}"
    );
    assert_eq!(known.lines().count(), now.lines().count(), "old entries");
}
