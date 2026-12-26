//! The application with a real object store in memory. Pictures land in
//! `build/note`.

use std::cell::RefCell;
use std::rc::Rc;

use synordel_appkit::contracts::actions::Actions;
use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value};
use synordel_appkit::contracts::storage::object_store::Access;
use synordel_appkit::contracts::storage::{StoreError, data_object};
use synordel_appkit::ui::testing::Setup;
use synordel_i18n::Language;
use synordel_note::Note;
use synordel_note::keep::DRAFT;
use synordel_objects_ui::testing::{Live, System};
use synordel_rt::Channel;
use synordel_rt::exec::block_on;

fn setup() -> Setup {
    Setup {
        width: 820,
        height: 620,
        ..Setup::default()
    }
}

/// Opens a note, plays with it and ends the component without a word.
async fn play(
    system: &System,
    note: ObjectId,
    setup: Setup,
    play: impl AsyncFnOnce(Live<Note>) + 'static,
) {
    let grants = system.application(note, "note");
    system
        .run("note", grants, setup, |kit| Note::new(kit), play)
        .await;
}

async fn object(system: &System, id: ObjectId) -> data_object::Client {
    let access = Access {
        read: true,
        write: true,
        delegate: false,
    };
    let opened = system.store.client().open(id, access, "test").await;
    opened.unwrap().into_client()
}

async fn has_draft(system: &System, id: ObjectId) -> bool {
    let info = system.store.client().info(id).await.unwrap();
    info.properties.iter().any(|p| p.name == DRAFT)
}

const PLAN: &str = "# Pflanzplan\n\nKasten 1, links: 4 Lavendel\nKasten 2, Mitte: **2 Thymian**, 1 Salbei\n\n## Einkaufen\n- [x] Erde, `40 l`\n- [ ] Lavendel\n- [ ] Thymian und Salbei\n\n### Danach\n1. Töpfe reinigen\n2. Pflanzen einsetzen\n\n> Kresse erst im April.\n";

#[test]
fn typing_becomes_a_version_after_a_pause() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Pflanzplan", PLAN).await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            // The first line is the name: it is not there twice.
            app.expect("Struktur").await;
            app.save("note", "open");
            app.keys("Ctrl+End").await;
            app.enter("Giesskanne nicht vergessen").await;
            app.advance(700);
            app.settle().await;
            // In the draft at once, but no version yet.
            assert_eq!(inner.store.text(note).await, PLAN);
            assert!(has_draft(&inner, note).await);
            app.advance(9_000);
            app.settle().await;
            let text = inner.store.text(note).await;
            assert!(text.ends_with("Giesskanne nicht vergessen"));
            assert!(!has_draft(&inner, note).await);
            let history = inner.store.history(note).await;
            assert_eq!(history.len(), 2);
            assert_eq!(history[0].message, "Ergänzt: „Giesskanne nicht vergessen“");
            assert!(app.repaint_error().0 <= 2);
        })
        .await;
    });
}

#[test]
fn nothing_is_lost_when_the_component_ends() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Anfang").await;
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter(" und mehr").await;
            app.advance(700);
            app.settle().await;
        })
        .await;
        assert_eq!(system.store.text(note).await, "Anfang");
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.expect("Dein letzter Text ist wieder da.").await;
            assert_eq!(app.app().text(), "Anfang und mehr".into());
            app.advance(9_000);
            app.settle().await;
            assert_eq!(inner.store.text(note).await, "Anfang und mehr");
        })
        .await;
    });
}

#[test]
fn whoever_types_without_a_pause_is_saved_too() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            // 30 letters, one every 100 ms.
            for index in 0..30 {
                app.type_text("x");
                app.advance(100);
                synordel_rt::time::sleep(std::time::Duration::from_millis(2)).await;
                if index == 16 {
                    assert!(has_draft(&inner, note).await);
                }
            }
            // A long text: every letter within the pause for more than 90 s.
            for _ in 0..95 {
                app.type_text("yz");
                app.advance(1_000);
                synordel_rt::time::sleep(std::time::Duration::from_millis(1)).await;
            }
            app.settle().await;
            assert!(inner.store.history(note).await.len() >= 2);
        })
        .await;
    });
}

#[test]
fn a_restart_of_the_store_loses_nothing() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins\n").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            for round in 0..12 {
                app.type_text(&format!("Zeile {round}\n"));
                if round % 3 == 0 {
                    app.keys("Ctrl+S").await;
                }
                app.advance(550);
                if round % 2 == 0 {
                    inner.store.restart();
                }
                app.advance(100);
            }
            app.settle().await;
            app.keys("Ctrl+S").await;
            app.settle().await;
            let wanted: String = (0..12).map(|i| format!("Zeile {i}\n")).collect();
            assert_eq!(inner.store.text(note).await, format!("Eins\n{wanted}"));
            assert_eq!(app.app().text(), inner.store.text(note).await.into());
            assert!(!has_draft(&inner, note).await);
        })
        .await;
    });
}

#[test]
fn a_store_that_refuses_is_reported_and_asked_again() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            inner.store.set_broken(true);
            app.enter(" zwei").await;
            app.advance(700);
            app.expect("Dein Text ist noch nicht gesichert.").await;
            app.save("note", "unsaved");
            // Closing asks instead of losing the text.
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.expect("Text ist nicht gesichert").await;
            assert!(!app.closed);
            app.save("note", "close");
            app.press("Offen lassen").await;
            inner.store.set_broken(false);
            app.advance(2_500);
            app.expect_gone("Dein Text ist noch nicht gesichert.").await;
            app.settle().await;
            assert_eq!(inner.store.text(note).await, "Eins zwei");
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
        })
        .await;
    });
}

#[test]
fn closing_makes_a_version() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Neue Notiz", "").await;
        play(&system, note, setup(), async move |mut app| {
            app.save("note", "empty");
            app.enter("# Reise nach Rom").await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
        })
        .await;
        assert_eq!(system.store.text(note).await, "# Reise nach Rom");
        assert!(!has_draft(&system, note).await);
        // It has got its name from the first line.
        let info = system.store.client().info(note).await.unwrap();
        assert_eq!(info.name, "Reise nach Rom");
    });
}

/// Starts the note again: what does the user see?
async fn text_after_a_start(system: &System, note: ObjectId) -> String {
    let text = Rc::new(RefCell::new(String::new()));
    let seen = text.clone();
    play(system, note, setup(), async move |app| {
        *seen.borrow_mut() = app.app().text().to_string();
    })
    .await;
    text.take()
}

#[test]
fn what_was_taken_back_before_closing_does_not_return() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        for typed_and_removed in [true, false] {
            let inner = system.clone();
            play(&system, note, setup(), async move |mut app| {
                app.keys("Ctrl+End").await;
                if typed_and_removed {
                    app.enter("!").await;
                } else {
                    app.keys("Backspace").await;
                }
                app.advance(700);
                app.settle().await;
                assert!(has_draft(&inner, note).await);
                // No pause before the end.
                match typed_and_removed {
                    true => app.keys_now("Backspace"),
                    false => app.type_now("s"),
                }
                assert_eq!(app.app().text(), "Eins".into());
                app.input(synordel_appkit::ui::Input::CloseRequested);
                app.until("the end", |stage| stage.closed).await;
                assert!(!has_draft(&inner, note).await);
            })
            .await;
            assert_eq!(text_after_a_start(&system, note).await, "Eins");
            assert_eq!(system.store.history(note).await.len(), 1);
        }
    });
}

#[test]
fn what_was_taken_back_does_not_return_after_a_change_elsewhere() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins\n").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter("!").await;
            app.advance(700);
            app.settle().await;
            assert!(has_draft(&inner, note).await);
            app.keys_now("Backspace");
            let other = object(&inner, note).await;
            let head = other.info().await.unwrap().head;
            other.commit(head, b"Zwei\n", "Anderswo").await.unwrap();
            app.until("their text", |s| *s.app().text() == *"Zwei\n")
                .await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
            assert!(!has_draft(&inner, note).await);
        })
        .await;
        assert_eq!(text_after_a_start(&system, note).await, "Zwei\n");
    });
}

/// Brings the note into a conflict, with `more` as the own change.
async fn conflict(system: &System, note: ObjectId, app: &mut Live<Note>, more: &str) {
    app.keys("Ctrl+End").await;
    app.clipboard = more.into();
    app.keys_now("Ctrl+V");
    let other = object(system, note).await;
    let head = other.info().await.unwrap().head;
    other.commit(head, b"Anders", "Anderswo").await.unwrap();
    app.expect("Welche Fassung soll gelten?").await;
}

#[test]
fn closing_in_a_conflict_keeps_both_sides() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            conflict(&inner, note, &mut app, " und zwei").await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
        })
        .await;
        assert_eq!(system.store.text(note).await, "Anders");
        assert_eq!(text_after_a_start(&system, note).await, "Eins und zwei");
    });
}

#[test]
fn closing_in_a_conflict_asks_if_the_text_does_not_fit_into_a_draft() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            let long = "Ein langer Text. ".repeat(1500);
            conflict(&inner, note, &mut app, &long).await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.expect("Text ist nicht gesichert").await;
            assert!(!app.closed);
            app.press("Offen lassen").await;
            app.settle().await;
            assert!(!app.closed);
            // After the choice it can be closed.
            app.press("Meine behalten").await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
            assert_eq!(inner.store.text(note).await, format!("Eins{long}"));
        })
        .await;
    });
}

#[test]
fn closing_in_a_conflict_asks_if_the_store_refuses() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            conflict(&inner, note, &mut app, " und zwei").await;
            app.advance(700);
            app.settle().await;
            inner.store.set_broken(true);
            app.type_now("!");
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.expect("Text ist nicht gesichert").await;
            assert!(!app.closed);
        })
        .await;
    });
}

#[test]
fn a_draft_that_stayed_after_a_version_is_not_taken_for_new_text() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter(" zwei").await;
            app.advance(700);
            app.settle().await;
            assert!(has_draft(&inner, note).await);
            inner.store.set_keeps_properties(true);
            // Saved before the draft of these letters is due.
            app.type_now(" drei");
            app.keys("Ctrl+S").await;
            assert_eq!(inner.store.text(note).await, "Eins zwei drei");
            assert!(has_draft(&inner, note).await);
        })
        .await;
        system.store.set_keeps_properties(false);
        // The object goes on without the note.
        let other = object(&system, note).await;
        let head = other.info().await.unwrap().head;
        other.commit(head, b"Anders", "Anderswo").await.unwrap();
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.settle().await;
            app.expect_gone("Welche Fassung soll gelten?").await;
            app.expect_gone("Dein letzter Text ist wieder da.").await;
            assert_eq!(app.app().text(), "Anders".into());
            app.advance(700);
            app.settle().await;
            assert!(!has_draft(&inner, note).await);
        })
        .await;
    });
}

#[test]
fn a_draft_that_failed_in_a_conflict_is_written_again_without_a_key() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            conflict(&inner, note, &mut app, " und zwei").await;
            app.advance(700);
            app.settle().await;
            inner.store.set_broken(true);
            app.type_now("!");
            app.advance(700);
            // The attempt has failed; no further key follows.
            app.settle().await;
            inner.store.set_broken(false);
            app.advance(2_500);
            app.settle().await;
            app.expect("Welche Fassung soll gelten?").await;
        })
        .await;
        // It ended without a word: everything typed is there.
        assert_eq!(system.store.text(note).await, "Anders");
        assert_eq!(text_after_a_start(&system, note).await, "Eins und zwei!");
    });
}

#[test]
fn closing_while_a_change_elsewhere_is_joined_closes_at_once() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system
            .store
            .add("text/note", "Liste", "eins\nzwei\ndrei")
            .await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter("!").await;
            let other = object(&inner, note).await;
            let head = other.info().await.unwrap().head;
            let theirs = b"EINS\nzwei\ndrei";
            other.commit(head, theirs, "Anderswo").await.unwrap();
            // The note has not heard of it yet.
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
            assert!(!has_draft(&inner, note).await);
        })
        .await;
        assert_eq!(system.store.text(note).await, "EINS\nzwei\ndrei!");
    });
}

#[test]
fn closing_into_a_new_conflict_shows_the_question_first() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Eins").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter(" und zwei").await;
            let other = object(&inner, note).await;
            let head = other.info().await.unwrap().head;
            other.commit(head, b"Anders", "Anderswo").await.unwrap();
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.expect("Welche Fassung soll gelten?").await;
            app.advance(5_000);
            app.settle().await;
            assert!(!app.closed);
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
        })
        .await;
        assert_eq!(text_after_a_start(&system, note).await, "Eins und zwei");
    });
}

#[test]
fn the_title_is_the_name_of_the_object() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Idee", "Text").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            assert_eq!(app.title, "Idee");
            app.press("Name der Notiz").await;
            app.keys("Ctrl+A").await;
            app.enter("Idee für den Balkon").await;
            app.keys("Enter").await;
            let name = |name: &'static str| {
                let store = inner.store.client();
                async move { assert_eq!(store.info(note).await.unwrap().name, name) }
            };
            name("Idee für den Balkon").await;
            // Enter leads into the text.
            app.enter("!").await;
            assert_eq!(app.app().text(), "!Text".into());
            // Renamed elsewhere.
            object(&inner, note).await.rename("Balkon").await.unwrap();
            app.until("new title", |stage| stage.title == "Balkon")
                .await;
            // A name cannot be taken away.
            app.press("Name der Notiz").await;
            app.keys("Ctrl+A").await;
            app.keys("Delete").await;
            app.keys("Enter").await;
            assert_eq!(app.title, "Balkon");
            name("Balkon").await;
        })
        .await;
    });
}

#[test]
fn changes_elsewhere_are_joined_or_asked_about() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let start = "eins\nzwei\ndrei\nvier\nfünf";
        let note = system.store.add("text/note", "Liste", start).await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            let other = object(&inner, note).await;
            let change = async |text: &str| {
                let head = other.info().await.unwrap().head;
                other
                    .commit(head, text.as_bytes(), "Anderswo")
                    .await
                    .unwrap();
            };
            // Without own changes the new text just appears.
            change("EINS\nzwei\ndrei\nvier\nfünf").await;
            app.until("their text", |s| s.app().text().starts_with("EINS"))
                .await;
            // Another place: both are in it.
            app.keys("Ctrl+End").await;
            app.enter("!").await;
            change("EINS!\nzwei\ndrei\nvier\nfünf").await;
            app.expect("Beide Änderungen sind jetzt enthalten.").await;
            assert_eq!(app.app().text(), "EINS!\nzwei\ndrei\nvier\nfünf!".into());
            app.keys("Ctrl+S").await;
            assert_eq!(
                inner.store.text(note).await,
                "EINS!\nzwei\ndrei\nvier\nfünf!"
            );
            // The same line: the user decides.
            app.enter(" und sechs").await;
            change("EINS!\nzwei\ndrei\nvier\nfünfzig").await;
            app.expect("Welche Fassung soll gelten?").await;
            app.save("note", "conflict");
            // Typing goes on meanwhile.
            app.enter("!").await;
            app.press("Andere übernehmen").await;
            app.expect("Deine steht in den Versionen.").await;
            assert_eq!(app.app().text(), "EINS!\nzwei\ndrei\nvier\nfünfzig".into());
            let history = inner.store.history(note).await;
            assert_eq!(history[1].message, "Eigene Fassung");
            // And the other way round.
            app.keys("Ctrl+End").await;
            app.enter(" sechzig").await;
            change("EINS!\nzwei\ndrei\nvier\nneu").await;
            app.expect("Welche Fassung soll gelten?").await;
            app.press("Meine behalten").await;
            app.expect_gone("Welche Fassung soll gelten?").await;
            app.settle().await;
            assert!(inner.store.text(note).await.ends_with("fünfzig sechzig"));
        })
        .await;
    });
}

/// A note with four versions, one on a second branch.
async fn with_history(system: &System) -> ObjectId {
    let note = system
        .store
        .add("text/note", "Pflanzplan", "Kasten 1: Geranien\n")
        .await;
    let object = object(system, note).await;
    let first = object.info().await.unwrap().head;
    let commit = async |text: &str, message: &str| {
        let head = object.info().await.unwrap().head;
        object
            .commit(head, text.as_bytes(), message)
            .await
            .unwrap()
            .id
    };
    let second = commit(
        "Kasten 1: Geranien\nKasten 2: Thymian\n",
        "Mengen und Plätze ergänzt",
    )
    .await;
    commit(
        "Kasten 1: Lavendel\nKasten 2: Thymian\n",
        "Lavendel statt Geranien",
    )
    .await;
    object.branch("Mehr Schatten", second).await.unwrap();
    commit(
        "Kasten 1: Farn\nKasten 2: Thymian\n",
        "Variante für den Schatten",
    )
    .await;
    object.switch_branch("main").await.unwrap();
    assert_ne!(first, second);
    note
}

#[test]
fn old_versions_are_seen_and_come_back() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = with_history(&system).await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+End").await;
            app.enter("Topf: Rosmarin").await;
            app.press("Versionen").await;
            // What was on screen is a version now.
            app.expect("Ergänzt: „Topf: Rosmarin“").await;
            app.save("note", "versions");
            app.press("Mengen und Plätze ergänzt").await;
            app.expect("Version 2").await;
            app.save("note", "old-version");
            assert!(app.outline().contains("Text der früheren Version"));
            app.press("Wiederherstellen").await;
            app.expect("Version 2 ist wieder aktuell.").await;
            let two = "Kasten 1: Geranien\nKasten 2: Thymian\n";
            assert_eq!(inner.store.text(note).await, two);
            assert_eq!(app.app().text(), two.into());
            app.press("Rückgängig").await;
            app.until("the newest text", |s| s.app().text().contains("Rosmarin"))
                .await;
            assert!(inner.store.text(note).await.contains("Rosmarin"));
            app.save("note", "undone");
        })
        .await;
    });
}

#[test]
fn a_branch_begins_and_ends() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = with_history(&system).await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.press("Versionen").await;
            app.press("Neuer Zweig").await;
            app.enter("Mehr Schatten").await;
            app.keys("Enter").await;
            app.expect("Den Zweig „Mehr Schatten“ gibt es schon.").await;
            app.press("Neuer Zweig").await;
            app.enter("Balkon Nord").await;
            app.save("note", "branch");
            app.keys("Enter").await;
            app.expect("Zweig „Balkon Nord“ angelegt.").await;
            app.keys("Ctrl+End").await;
            app.enter("Efeu").await;
            app.keys("Ctrl+S").await;
            app.save("note", "on-branch");
            let info = inner.store.client().info(note).await.unwrap();
            assert_eq!(info.branch, "Balkon Nord");
            assert!(inner.store.text(note).await.ends_with("Efeu"));
            object(&inner, note)
                .await
                .switch_branch("main")
                .await
                .unwrap();
            app.until("the main branch", |s| !s.app().text().contains("Efeu"))
                .await;
            assert_eq!(inner.store.text(note).await, *app.app().text());
        })
        .await;
    });
}

#[test]
fn find_and_replace() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Pflanzplan", PLAN).await;
        play(&system, note, setup(), async move |mut app| {
            app.keys("Ctrl+F").await;
            app.enter("lavendel").await;
            app.expect("1 von 2").await;
            app.keys("Enter").await;
            app.expect("2 von 2").await;
            app.save("note", "find");
            app.press("Ersetzen").await;
            app.press("Ersetzen durch").await;
            app.enter("Minze").await;
            app.press("Alle ersetzen").await;
            app.expect("2 Stellen ersetzt.").await;
            app.save("note", "replaced");
            let text = app.app().text();
            assert!(text.contains("4 Minze") && text.contains("- [ ] Minze"));
            app.keys("Escape").await;
            // Back in the text; one step takes everything back.
            app.keys("Ctrl+Z").await;
            assert_eq!(app.app().text(), PLAN.into());
        })
        .await;
    });
}

#[test]
fn structure_by_buttons_and_keys() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Liste", "").await;
        play(&system, note, setup(), async move |mut app| {
            app.press("Aufgabe").await;
            app.enter("Milch\nBrot\n\nText").await;
            assert_eq!(app.app().text(), "- [ ] Milch\n- [ ] Brot\nText".into());
            app.keys("Up").await;
            app.keys("Ctrl+Enter").await;
            assert!(app.app().text().contains("- [x] Brot"));
            app.keys("Down").await;
            app.keys("Ctrl+2").await;
            assert!(app.app().text().ends_with("## Text"));
            app.press("Struktur").await;
            app.save("note", "structure");
        })
        .await;
    });
}

#[test]
fn something_that_is_no_text() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let store = system.store.client();
        let bytes = [0xFF, 0xFE, 0x00, 0x80];
        let made = store.create("text/note", "Kaputt", &bytes, &[], Origin::User, "test");
        let note = made.await.unwrap().id;
        // And a draft that means nothing.
        let nonsense = Property {
            name: DRAFT.into(),
            value: Value::List(vec![Value::Int(3)]),
        };
        object(&system, note)
            .await
            .set_property(&nonsense)
            .await
            .unwrap();
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            app.expect("Der Inhalt ist kein Text.").await;
            app.save("note", "no-text");
            app.enter("x").await;
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
            let object = object(&inner, note).await;
            assert_eq!(object.read(0, 100).await.unwrap(), bytes);
        })
        .await;
    });
}

#[test]
fn an_erased_note_can_still_be_copied() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = system.store.add("text/note", "Weg", "Wichtig").await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            let store = inner.store.client();
            store.set_recovery(note, true).await.unwrap();
            app.expect("Diese Notiz liegt in der Wiederherstellung.")
                .await;
            app.save("note", "recovery");
            store.erase(note).await.unwrap();
            app.enter("!").await;
            app.advance(700);
            app.expect("Diese Notiz wurde endgültig gelöscht.").await;
            app.save("note", "gone");
            app.keys("Ctrl+A").await;
            app.keys("Ctrl+C").await;
            assert_eq!(app.clipboard, "!Wichtig");
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
            let gone = store.info(note).await;
            assert!(matches!(
                gone,
                Err(synordel_appkit::contracts::CallError::Service(
                    StoreError::NotFound
                ))
            ));
        })
        .await;
    });
}

/// Every important state in the other language, theme and scale.
#[test]
fn pictures_of_all_variants() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let note = with_history(&system).await;
        let long = system.store.add("text/note", "Pflanzplan", PLAN).await;
        let cuts = Rc::new(RefCell::new(Vec::new()));
        for (name, language, dark, scale, width) in [
            ("light", Language::German, false, 100, 820),
            ("english", Language::English, true, 100, 820),
            ("large", Language::German, true, 150, 820),
            ("narrow", Language::German, true, 100, 480),
        ] {
            let setup = Setup {
                language,
                dark,
                scale,
                width,
                ..setup()
            };
            play(&system, long, setup, async move |app| {
                app.save("note", &format!("{name}-open"));
            })
            .await;
            let found = cuts.clone();
            play(&system, note, setup, async move |mut app| {
                app.keys("Ctrl+Shift+H").await;
                app.press("Mengen und Plätze ergänzt").await;
                app.save("note", &format!("{name}-versions"));
                found.borrow_mut().push((name, app.repaint_error().0));
            })
            .await;
        }
        assert!(cuts.borrow().iter().all(|(_, error)| *error <= 2));
    });
}

/// A list of open tasks opens a note at the line of one of them.
#[test]
fn a_note_opens_at_the_line_it_is_asked_for() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let start = "eins\n- [ ] zwei\ndrei";
        let note = system.store.add("text/note", "Liste", start).await;
        let grants = system
            .application(note, "note")
            .argument("line", Value::Int(2));
        let run = system.run(
            "note",
            grants,
            setup(),
            |kit| Note::new(kit),
            async move |mut app| {
                app.until("the text", |s| s.app().text().contains("zwei"))
                    .await;
                app.settle().await;
                app.enter("!").await;
                assert_eq!(app.app().text(), "eins\n- [ ] zwei!\ndrei".into());
            },
        );
        run.await;
    });
}

/// A tick while the note is open: the tick and the typing are both kept,
/// also in the very line that is ticked, and nobody is asked.
#[test]
fn a_tick_elsewhere_joins_what_is_being_typed() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let start = "- [ ] Rosmarin\n- [ ] Erde\nEnde";
        let note = system.store.add("text/note", "Liste", start).await;
        let inner = system.clone();
        play(&system, note, setup(), async move |mut app| {
            let other = object(&inner, note).await;
            let tick = async |from: &str, to: &str| {
                let text = inner.store.text(note).await.replace(from, to);
                let head = other.info().await.unwrap().head;
                other
                    .commit(head, text.as_bytes(), "Abgehakt")
                    .await
                    .unwrap();
            };
            app.keys("Ctrl+End").await;
            app.enter(" gut").await;
            tick("- [ ] Rosmarin", "- [x] Rosmarin").await;
            let both = "- [x] Rosmarin\n- [ ] Erde\nEnde gut";
            app.until("both", |s| s.app().text() == both.into()).await;
            // In the line that is being written: the action takes what is
            // typed along.
            app.keys("Ctrl+S").await;
            app.keys("Ctrl+Home").await;
            app.keys("Down").await;
            app.keys("End").await;
            app.enter(", 40 l").await;
            while !has_draft(&inner, note).await {
                app.settle().await;
            }
            let (client, server) = Channel::create().expect("emulated kernel");
            let name = <Actions as synordel_idl::Contract>::NAME;
            inner.actions.deliver(name, "shell", server);
            let actions: synordel_appkit::contracts::actions::actions::Client = client.into();
            let arguments = [Property {
                name: "text".into(),
                value: Value::Text("Erde".into()),
            }];
            actions.invoke("task.tick", &arguments).await.unwrap();
            let both = "- [x] Rosmarin\n- [x] Erde, 40 l\nEnde gut";
            app.until("both", |s| s.app().text() == both.into()).await;
            assert!(!app.outline().contains("Welche Fassung"));
            app.keys("Ctrl+S").await;
            assert_eq!(inner.store.text(note).await, both);
        })
        .await;
    });
}
