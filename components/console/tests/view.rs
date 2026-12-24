//! The interface with a played system. Pictures land in `build/console`.

mod common;

use std::rc::Rc;

use common::Fake;
use synordel_appkit::Connections;
use synordel_appkit::testing::save;
use synordel_appkit::ui::testing::{Setup, Stage};
use synordel_console::Console;
use synordel_i18n::Language;

fn setup(width: i32, height: i32) -> Setup {
    Setup {
        width,
        height,
        ..Setup::default()
    }
}

fn stage(setup: Setup) -> (Stage<Console>, Rc<Fake>) {
    let fake = Rc::new(Fake::default());
    let mut stage = Stage::new(Console::new(fake.clone(), Connections::default()), setup);
    stage.rest();
    (stage, fake)
}

fn enter(stage: &mut Stage<Console>, line: &str) {
    stage.type_text(line);
    stage.keys("Enter");
    stage.rest();
}

fn picture(stage: &Stage<Console>, name: &str) {
    save(stage.image(), "console", name);
}

#[test]
fn a_table_with_everything_around_it() {
    let (mut stage, fake) = stage(setup(960, 640));
    picture(&stage, "welcome");
    enter(
        &mut stage,
        "objects kind:text/note | sort modified | take 5 | object.tag wichtig",
    );
    enter(&mut stage, "objects tag:reise");
    let outline = stage.outline();
    for text in ["Ideen für Lissabon", "Erledigt: Schlagwort geben", "4,2"] {
        assert!(outline.contains(text), "{text} is missing in\n{outline}");
    }
    picture(&stage, "table");
    stage.click("Rückgängig");
    stage.rest();
    assert_eq!(*fake.undone.borrow(), [1]);
    assert!(stage.repaint_error().0 <= 2);
    // Sorting in the picture.
    stage.click("Ideen für Lissabon");
    stage.keys("Down");
    stage.keys("Ctrl+C");
    assert_eq!(stage.clipboard.lines().count(), 2, "{}", stage.clipboard);
    assert!(stage.clipboard.contains("Packliste"));
}

#[test]
fn suggestions_by_keyboard() {
    let (mut stage, fake) = stage(setup(960, 640));
    stage.type_text("objects ki");
    picture(&stage, "suggestions");
    stage.keys("Tab");
    stage.type_text("samm");
    stage.keys("Tab");
    assert!(stage.outline().contains("objects kind:system/collection "));
    stage.type_text("| collection.add Rei");
    stage.rest();
    picture(&stage, "objects");
    // The arrow goes to a suggestion, Enter takes it and does not run.
    stage.keys("Down");
    stage.keys("Enter");
    assert!(fake.calls.borrow().is_empty());
    assert!(stage.outline().contains("collection.add Reise "));
    stage.keys("Enter");
    stage.rest();
    assert_eq!(
        *fake.calls.borrow(),
        ["collection.add collection=#3 object=#3"]
    );
}

#[test]
fn the_history_goes_back_and_is_kept() {
    let (mut stage, fake) = stage(setup(960, 640));
    enter(&mut stage, "store");
    stage.type_text("angefangen");
    stage.keys("Up");
    stage.keys("Up");
    assert!(
        stage.outline().contains("= objects | count"),
        "{}",
        stage.outline()
    );
    stage.keys("Down");
    stage.keys("Down");
    assert!(
        stage.outline().contains("= angefangen"),
        "{}",
        stage.outline()
    );
    stage.advance(2500);
    assert_eq!(*fake.saved.borrow(), ["status", "objects | count", "store"]);
}

#[test]
fn failures_point_to_their_place() {
    let (mut stage, _) = stage(setup(960, 640));
    enter(&mut stage, "objects | sort farbe");
    enter(&mut stage, "objcts kind:text/note");
    enter(&mut stage, "status");
    enter(&mut stage, "help object.tag");
    enter(&mut stage, "preview objects tag:arbeit | object.discard");
    picture(&stage, "mixed");
    let outline = stage.outline();
    assert!(outline.contains("Meinst du „objects“?"));
    assert!(outline.contains("Vorschau") || outline.contains("Würde ausführen"));
    stage.keys("PageUp");
    stage.rest();
    picture(&stage, "mixed-up");
    // The next command brings the end back.
    enter(&mut stage, "read Einkauf");
    picture(&stage, "read");
    assert!(stage.repaint_error().0 <= 2);
}

#[test]
fn the_command_undo_marks_the_line_it_undid() {
    let (mut stage, _) = stage(setup(960, 640));
    enter(&mut stage, "object.discard Einkauf");
    enter(&mut stage, "undo");
    assert!(stage.find("Rückgängig").is_none(), "{}", stage.outline());
    picture(&stage, "undone");
}

#[test]
fn closing_saves_the_history_first() {
    let (mut stage, fake) = stage(setup(960, 640));
    enter(&mut stage, "clear");
    stage.input(synordel_appkit::ui::Input::CloseRequested);
    assert!(stage.closed);
    assert_eq!(fake.saved.borrow().last().unwrap(), "clear");
}

#[test]
fn a_long_session_stays_at_its_end() {
    let (mut stage, _) = stage(setup(960, 640));
    for _ in 0..30 {
        enter(&mut stage, "components | sort memory");
    }
    picture(&stage, "long");
    stage.move_to(400, 200);
    stage.wheel(5);
    stage.rest();
    assert!(stage.repaint_error().0 <= 2);
    stage.keys("Ctrl+L");
    assert!(!stage.outline().contains("Fensterverwaltung"));
}

#[test]
fn light_english_scaled_and_narrow() {
    for (name, language, dark, scale, width, height) in [
        ("light", Language::German, false, 100, 960, 640),
        ("english-200", Language::English, false, 200, 900, 600),
        ("english-150", Language::English, true, 150, 960, 640),
        ("narrow", Language::German, true, 100, 560, 360),
        ("large", Language::German, true, 100, 1600, 900),
    ] {
        let setup = Setup {
            language,
            dark,
            scale,
            ..setup(width, height)
        };
        let (mut stage, _) = stage(setup);
        picture(&stage, &format!("{name}-welcome"));
        enter(&mut stage, "objects | sort size");
        enter(&mut stage, "mandate reversible minutes:10");
        stage.type_text("objects | object.t");
        stage.rest();
        picture(&stage, name);
        assert!(stage.repaint_error().0 <= 2, "{name}");
    }
}
