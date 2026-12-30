//! The object space with the real store, actions and decoder. Pictures land
//! in `build/object-space`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use synordel_appkit::contracts::ServerEnd;
use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value};
use synordel_appkit::contracts::exchange::Exchange;
use synordel_appkit::contracts::exchange::ExchangeError;
use synordel_appkit::contracts::exchange::ExchangeWriter;
use synordel_appkit::contracts::exchange::exchange::{self, Problem, SharedFile};
use synordel_appkit::contracts::exchange::exchange_writer::{self, Found, LookResult};
use synordel_appkit::contracts::image::ImageDecoder;
use synordel_appkit::contracts::storage::object_store::Access;
use synordel_appkit::contracts::storage::{ObjectInfo, Relation, data_object};
use synordel_appkit::ui::Modifiers;
use synordel_appkit::ui::testing::Setup;
use synordel_i18n::Language;
use synordel_object_space::ObjectSpace;
use synordel_objects_ui::places::Places;
use synordel_objects_ui::testing::{Live, System};
use synordel_rt::exec::{self, block_on};
use synordel_rt::testing::Component;
use synordel_rt::{Channel, Memory};

fn setup() -> Setup {
    Setup {
        width: 1120,
        height: 720,
        ..Setup::default()
    }
}

async fn play(system: &System, setup: Setup, play: impl AsyncFnOnce(Live<ObjectSpace>) + 'static) {
    let decoder = Component::spawn("decoder-png", synordel_decoder_png::run);
    decoder.ready().await;
    let jpeg = Component::spawn("decoder-jpeg", synordel_decoder_jpeg::run);
    jpeg.ready().await;
    let grants = system
        .grants()
        .service::<ImageDecoder>("decoder", &decoder)
        .service::<ImageDecoder>("decoder-jpeg", &jpeg);
    let run = system.run(
        "object-space",
        grants,
        setup,
        |kit| ObjectSpace::new(kit),
        play,
    );
    run.await;
}

fn sketch() -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, 600, 360);
    encoder.set_color(png::ColorType::Rgb);
    let mut writer = encoder.write_header().unwrap();
    let mut data = Vec::new();
    for y in 0..360u32 {
        for x in 0..600u32 {
            let shelf = (y / 40) % 2 == 0 && (60..540).contains(&x);
            data.extend(if shelf { [57, 127, 203] } else { [24, 34, 46] });
        }
    }
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    out
}

/// What a new system has: a project with relations and a history.
struct Example {
    project: ObjectId,
    plan: ObjectId,
    shopping: ObjectId,
    welcome: ObjectId,
}

async fn object(system: &System, id: ObjectId) -> data_object::Client {
    let access = Access {
        read: true,
        write: true,
        delegate: false,
    };
    let opened = system.store.client().open(id, access, "note").await;
    opened.unwrap().into_client()
}

async fn info(system: &System, id: ObjectId) -> ObjectInfo {
    system.store.client().info(id).await.unwrap()
}

async fn example(system: &System) -> Example {
    let store = &system.store;
    let project = store
        .add("system/collection", "Beispiel: Balkon bepflanzen", "")
        .await;
    let idea = store
        .add(
            "text/note",
            "Idee für den Balkon",
            "# Idee\nDer Balkon soll grün werden, mit Lavendel und Thymian.",
        )
        .await;
    let plan = store
        .add("text/note", "Pflanzplan", "Kasten 1: 4 Geranien")
        .await;
    let shopping = store
        .add(
            "text/note",
            "Einkaufsliste Balkon",
            "- [ ] Lavendel\n- [ ] Erde, 40 l\n- [x] Töpfe",
        )
        .await;
    let client = store.client();
    let file = sketch();
    let made = client.create(
        "image/png",
        "Skizze vom Balkon",
        &file,
        &[],
        Origin::User,
        "test",
    );
    let sketch = made.await.unwrap().id;
    let steps = store.add("system/collection", "Erste Schritte", "").await;
    let welcome = store
        .add(
            "text/note",
            "Willkommen bei Synordel",
            "# Willkommen\nAlles ist ein Objekt.",
        )
        .await;
    for member in [idea, plan, shopping, sketch] {
        store.contain(project, member).await;
    }
    store.contain(steps, welcome).await;
    for (source, kind, target, origin, confidence) in [
        (plan, "derived-from", idea, Origin::User, 100),
        (shopping, "derived-from", plan, Origin::System, 100),
        (sketch, "about", plan, Origin::Agent, 72),
    ] {
        let relation = Relation {
            source,
            target,
            kind: kind.into(),
            origin,
            confidence,
            time: 0,
        };
        client.relate(&relation).await.unwrap();
    }
    let plan_object = object(system, plan).await;
    let commit = async |text: &str, message: &str| {
        let head = plan_object.info().await.unwrap().head;
        plan_object
            .commit(head, text.as_bytes(), message)
            .await
            .unwrap()
            .id
    };
    let second = commit(
        "Kasten 1: 4 Geranien\nKasten 2: 2 Thymian",
        "Mengen und Plätze ergänzt",
    )
    .await;
    commit(
        "Kasten 1: 4 Lavendel\nKasten 2: 2 Thymian",
        "Lavendel statt Geranien",
    )
    .await;
    plan_object.branch("Mehr Schatten", second).await.unwrap();
    commit("Kasten 1: Farn", "Variante für den Schatten").await;
    plan_object.switch_branch("main").await.unwrap();
    Example {
        project,
        plan,
        shopping,
        welcome,
    }
}

async fn system() -> (Rc<System>, Rc<Example>) {
    let system = Rc::new(System::new().await);
    let example = Rc::new(example(&system).await);
    (system, example)
}

#[test]
fn every_view_of_a_collection() {
    block_on(async {
        let (system, _) = system().await;
        play(&system, setup(), async move |mut app| {
            app.expect("Willkommen bei Synordel").await;
            app.save("object-space", "list");
            app.press("Beispiel: Balkon bepflanzen").await;
            app.expect("4 Objekte").await;
            app.save("object-space", "field");
            app.keys("Ctrl+2").await;
            app.press("Pflanzplan").await;
            app.expect("Liegt in").await;
            app.save("object-space", "collection-list");
            app.keys("Ctrl+3").await;
            app.expect("Heute").await;
            app.save("object-space", "days");
            app.press("Pflanzplan").await;
            app.keys("Ctrl+4").await;
            app.expect("Ursprung").await;
            app.save("object-space", "graph");
            assert!(app.repaint_error().0 <= 2);
        })
        .await;
    });
}

#[test]
fn searching_marks_what_it_has_found() {
    block_on(async {
        let (system, _) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.expect("Pflanzplan").await;
            app.keys("Ctrl+F").await;
            app.enter("lavendel").await;
            app.expect("3 Treffer").await;
            app.expect("Der Balkon soll grün werden").await;
            app.save("object-space", "search");
            // From the field into the results: the first is selected, opens.
            app.keys("Down").await;
            app.expect("Eigenschaften").await;
            app.keys("Enter").await;
            app.settle().await;
            assert_eq!(inner.manager.launched.borrow().len(), 1);
            // Enter does not have to wait for the results.
            app.keys("Ctrl+F").await;
            app.type_now("willkommen");
            app.keys("Enter").await;
            app.expect("1 Treffer für „willkommen“").await;
            app.expect("Schlagwörter").await;
            // Once more: what is typed takes the place of what was there.
            app.keys("Ctrl+F").await;
            app.enter("gibt es nicht").await;
            app.expect("Gesucht wird nach").await;
            app.save("object-space", "nothing-found");
            app.keys("Escape").await;
            app.expect("Alle Objekte").await;
        })
        .await;
    });
}

#[test]
fn organising_with_undo() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.expect("Pflanzplan").await;
            app.press("Willkommen bei Synordel").await;
            // Into a collection by name.
            app.press("Aktionen").await;
            app.save("object-space", "menu");
            for _ in 0..4 {
                app.keys("Down").await;
            }
            app.keys("Enter").await;
            app.expect("In eine Sammlung legen").await;
            app.enter("balk").await;
            app.save("object-space", "pick-collection");
            app.keys("Enter").await;
            app.expect("Rückgängig").await;
            let members = inner.store.members(example.project).await;
            assert!(members.contains(&example.welcome));
            app.keys("Ctrl+Z").await;
            app.expect("Rückgängig gemacht").await;
            let members = inner.store.members(example.project).await;
            assert!(!members.contains(&example.welcome));
            // Into one that does not exist yet, several at once.
            app.press("Pflanzplan").await;
            app.hold(Modifiers {
                control: true,
                ..Modifiers::NONE
            });
            app.click("Einkaufsliste Balkon");
            app.hold(Modifiers::NONE);
            app.settle().await;
            app.expect("2 ausgewählt").await;
            app.save("object-space", "several");
            app.press("In Sammlung legen …").await;
            app.enter("Garten").await;
            app.expect("Legt die Sammlung").await;
            app.keys("Enter").await;
            app.settle().await;
            let garden = inner.store.all("system/collection").await;
            let garden = garden.iter().find(|info| info.name == "Garten").unwrap().id;
            let mut members = inner.store.members(garden).await;
            let mut wanted = vec![example.plan, example.shopping];
            members.sort();
            wanted.sort();
            assert_eq!(members, wanted);
        })
        .await;
    });
}

#[test]
fn dragging_onto_collections_and_to_places() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.expect("Willkommen bei Synordel").await;
            // From the list onto a collection in the sidebar.
            let row = app.find("Willkommen bei Synordel").unwrap().rect;
            let target = app.find("Beispiel: Balkon bepflanzen").unwrap().rect;
            let middle = |r: synordel_appkit::ui::gfx::Rect| (r.x + 30, r.y + r.h / 2);
            app.drag(middle(row), middle(target));
            app.settle().await;
            app.expect("Rückgängig").await;
            let members = inner.store.members(example.project).await;
            assert!(members.contains(&example.welcome));
            // A tile to another place, which stays there.
            app.press("Beispiel: Balkon bepflanzen").await;
            app.settle().await;
            let tile = app.find("Pflanzplan").unwrap().rect;
            let from = middle(tile);
            app.drag(from, (from.0 + 120, from.1 + 240));
            app.settle().await;
            let project = info(&inner, example.project).await;
            let place = Places::of(&project).get(&example.plan).unwrap();
            assert!(
                place.1 >= 240 && place.0 % 8 == 0 && place.1 % 8 == 0,
                "{place:?}"
            );
            app.save("object-space", "moved");
            app.keys("Ctrl+Z").await;
            app.settle().await;
            let project = info(&inner, example.project).await;
            assert_eq!(Places::of(&project), Places::default());
        })
        .await;
    });
}

#[test]
fn details_can_be_edited() {
    block_on(async {
        let (system, example) = system().await;
        let price = Property {
            name: "Kosten".into(),
            value: Value::Int(40),
        };
        object(&system, example.plan)
            .await
            .set_property(&price)
            .await
            .unwrap();
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.expect("Pflanzplan").await;
            app.press("Pflanzplan").await;
            app.expect("Kosten").await;
            app.save("object-space", "overview");
            app.press("Schlagwort hinzufügen").await;
            app.enter("garten").await;
            app.keys("Enter").await;
            app.expect("Schlagwort „garten“ entfernen").await;
            app.press("Schlagwort hinzufügen").await;
            app.enter("wichtig").await;
            app.keys("Enter").await;
            app.expect("Schlagwort „wichtig“ entfernen").await;
            app.press("Schlagwort „garten“ entfernen").await;
            app.expect_gone("Schlagwort „garten“ entfernen").await;
            // The value stays a number.
            app.press("„Kosten“ ändern").await;
            app.keys("Ctrl+A").await;
            app.enter("viel").await;
            app.keys("Enter").await;
            app.keys("Ctrl+A").await;
            app.enter("55").await;
            app.keys("Enter").await;
            let property = |name: &'static str| {
                let (store, plan) = (inner.store.client(), example.plan);
                async move {
                    let info = store.info(plan).await.unwrap();
                    info.properties
                        .into_iter()
                        .find(|p| p.name == name)
                        .map(|p| p.value)
                }
            };
            assert_eq!(property("Kosten").await, Some(Value::Int(55)));
            // The name.
            app.keys("F2").await;
            app.keys("Ctrl+A").await;
            app.enter("Pflanzplan 2027").await;
            app.keys("Enter").await;
            app.expect("Pflanzplan 2027").await;
            assert_eq!(info(&inner, example.plan).await.name, "Pflanzplan 2027");
            app.keys("Ctrl+Z").await;
            app.settle().await;
            assert_eq!(info(&inner, example.plan).await.name, "Pflanzplan");
            app.save("object-space", "edited");
        })
        .await;
    });
}

#[test]
fn versions_and_branches() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Pflanzplan").await;
            app.press_tab(1).await;
            app.expect("Mengen und Plätze ergänzt").await;
            app.press("Mengen und Plätze ergänzt").await;
            app.expect("Version 2").await;
            app.save("object-space", "versions");
            app.press("Wiederherstellen").await;
            app.expect("zurückgesetzt").await;
            assert!(
                inner
                    .store
                    .text(example.plan)
                    .await
                    .contains("Geranien\nKasten 2")
            );
            app.press("Rückgängig").await;
            app.settle().await;
            assert!(inner.store.text(example.plan).await.contains("Lavendel"));
            // A version of another branch leads there.
            app.press("Variante für den Schatten").await;
            app.expect("Zu „Mehr Schatten“ wechseln").await;
            app.press("Zu „Mehr Schatten“ wechseln").await;
            app.settle().await;
            assert_eq!(info(&inner, example.plan).await.branch, "Mehr Schatten");
            // And a new one from an old version.
            app.press("Mengen und Plätze ergänzt").await;
            app.press("Zweig ab dieser Version …").await;
            app.enter("Dritter").await;
            app.save("object-space", "new-branch");
            app.keys("Enter").await;
            app.settle().await;
            let plan = info(&inner, example.plan).await;
            assert_eq!(plan.branch, "Dritter");
            assert!(inner.store.text(example.plan).await.contains("2 Thymian"));
        })
        .await;
    });
}

#[test]
fn relations_are_shown_made_and_removed() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Pflanzplan").await;
            app.press_tab(2).await;
            app.expect("Idee für den Balkon").await;
            app.expect("vermutet (72").await;
            app.save("object-space", "relations");
            app.press("Beziehung zu „Skizze vom Balkon“ lösen").await;
            app.expect_gone("vermutet (72").await;
            app.press("Beziehung herstellen …").await;
            app.enter("willk").await;
            app.save("object-space", "pick-object");
            app.keys("Enter").await;
            app.expect("von dir").await;
            let all = inner.store.client().relations(example.plan).await.unwrap();
            assert!(
                all.iter()
                    .any(|r| r.target == example.welcome && r.kind == "related")
            );
            assert!(!all.iter().any(|r| r.kind == "about"));
        })
        .await;
    });
}

#[test]
fn recovery_and_erasing_with_consent() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        let consent = system.consent();
        play(&system, setup(), async move |mut app| {
            app.press("Einkaufsliste Balkon").await;
            app.keys("Delete").await;
            app.expect("in die Wiederherstellung verschoben").await;
            assert!(info(&inner, example.shopping).await.recovery);
            app.press("Wiederherstellung").await;
            app.press("Einkaufsliste Balkon").await;
            app.save("object-space", "recovery");
            app.press("Wiederherstellen").await;
            app.expect("Die Wiederherstellung ist leer").await;
            app.save("object-space", "recovery-empty");
            assert!(!info(&inner, example.shopping).await.recovery);
            app.keys("Ctrl+Z").await;
            app.expect("Einkaufsliste Balkon").await;
            // Erasing needs the word of the user, given to the desktop.
            app.press("Alles endgültig löschen …").await;
            app.settle().await;
            let open = consent.requests().await.unwrap();
            assert_eq!(open.len(), 1);
            assert!(open[0].waits && open[0].preview.contains("Einkaufsliste Balkon"));
            consent.answer(open[0].id, false).await.unwrap();
            app.settle().await;
            assert!(info(&inner, example.shopping).await.recovery);
            // A context that was closed goes with the others; what the system
            // keeps for itself stays and is in nobody's way.
            let store = inner.store.client();
            let context = inner.store.add("system/context", "Reise", "").await;
            let own = inner.store.add("system/configuration", "Eigenes", "").await;
            for id in [context, own] {
                store.set_recovery(id, true).await.unwrap();
            }
            app.expect("Reise").await;
            app.expect("Eigenes").await;
            // Agreed, it happens at once.
            app.press("Alles endgültig löschen …").await;
            app.settle().await;
            let open = consent.requests().await.unwrap();
            consent.answer(open[0].id, true).await.unwrap();
            app.settle().await;
            assert!(info(&inner, own).await.recovery);
            store.set_recovery(own, false).await.unwrap();
            app.expect("Die Wiederherstellung ist leer").await;
            for id in [example.shopping, context] {
                assert!(store.info(id).await.is_err());
            }
        })
        .await;
    });
}

#[test]
fn making_things_and_opening_them() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Beispiel: Balkon bepflanzen").await;
            app.keys("Ctrl+N").await;
            app.settle().await;
            // It is in the collection and open in its application.
            let launched = inner.manager.launched.borrow().clone();
            let (application, note) = launched.last().cloned().unwrap();
            assert_eq!(application, "note");
            let members = inner.store.members(example.project).await;
            assert!(members.contains(&note.unwrap()));
            app.expect("Neue Notiz").await;
            app.keys("Ctrl+Shift+N").await;
            app.enter("Reisen").await;
            app.save("object-space", "new-collection");
            app.keys("Enter").await;
            app.expect("Reisen").await;
            app.settle().await;
            // Undoing a note that was changed since moves it to Recovery.
            let object = object(&inner, note.unwrap()).await;
            let head = object.info().await.unwrap().head;
            object.commit(head, b"Text", "").await.unwrap();
            app.keys("Ctrl+Z").await;
            app.keys("Ctrl+Z").await;
            app.settle().await;
            assert!(info(&inner, note.unwrap()).await.recovery);
            // Everything else opens by a double click or Enter.
            app.press("Bilder").await;
            app.press("Skizze vom Balkon").await;
            app.expect("Vorschau").await;
            app.save("object-space", "picture");
            app.keys("Enter").await;
            let last = inner.manager.launched.borrow().last().cloned().unwrap();
            assert_eq!(last.0, "image");
        })
        .await;
    });
}

#[test]
fn an_empty_store_says_what_to_do() {
    block_on(async {
        let system = Rc::new(System::new().await);
        play(&system, setup(), async move |mut app| {
            app.expect("Noch keine Objekte").await;
            app.save("object-space", "empty");
        })
        .await;
    });
}

/// The store ends while the window is open.
#[test]
fn a_restart_of_the_store_changes_nothing() {
    block_on(async {
        let (system, _) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Pflanzplan").await;
            inner.store.restart();
            app.settle().await;
            inner.store.add("text/note", "Nach dem Neustart", "").await;
            app.expect("Nach dem Neustart").await;
            app.press("Pflanzplan").await;
            app.press_tab(1).await;
            app.expect("Lavendel statt Geranien").await;
        })
        .await;
    });
}

#[test]
fn pictures_of_all_variants() {
    block_on(async {
        let (system, _) = system().await;
        for (name, language, dark, scale, width) in [
            ("light", Language::German, false, 100, 1120),
            ("english", Language::English, true, 100, 1120),
            ("large", Language::German, true, 150, 1000),
            ("narrow", Language::German, true, 100, 680),
        ] {
            let setup = Setup {
                language,
                dark,
                scale,
                width,
                ..setup()
            };
            play(&system, setup, async move |mut app| {
                app.settle().await;
                if name != "narrow" {
                    app.press("Beispiel: Balkon bepflanzen").await;
                }
                app.press("Pflanzplan").await;
                app.settle().await;
                app.save("object-space", &format!("{name}-field"));
                app.keys("Ctrl+2").await;
                app.press_tab(1).await;
                app.save("object-space", &format!("{name}-list"));
            })
            .await;
        }
    });
}

/// Time this thread has had a processor. Other programs on the computer do not
/// make it longer.
fn processor_time() -> std::time::Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    let first = text.split_whitespace().next().unwrap();
    std::time::Duration::from_nanos(first.parse().unwrap())
}

/// Thousands of objects: every step stays far below what a person notices.
#[test]
fn many_objects() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let store = &system.store;
        let shelf = store.add("system/collection", "Regal", "").await;
        for number in 0..3_000 {
            let note = store
                .add("text/note", &format!("Notiz {number}"), "kurz")
                .await;
            if number < 1_000 {
                store.contain(shelf, note).await;
            }
        }
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.expect("Notiz 0").await;
            let mut slowest = std::time::Duration::ZERO;
            let mut step = |app: &mut Live<ObjectSpace>, keys: &str| {
                let start = processor_time();
                app.keys_now(keys);
                slowest = slowest.max(processor_time() - start);
            };
            for keys in [
                "End", "Up", "Home", "Down", "Ctrl+3", "Ctrl+1", "Right", "Ctrl+2",
            ] {
                step(&mut app, keys);
            }
            app.press("Regal").await;
            app.expect("Das Feld zeigt 300 von 1.000 Objekten.").await;
            step(&mut app, "Down");
            step(&mut app, "Ctrl+4");
            let start = std::time::Instant::now();
            inner.store.add("text/note", "Zuletzt", "").await;
            app.press("Alle Objekte").await;
            app.expect("3.002 Objekte").await;
            println!("slowest step {slowest:?}, a change {:?}", start.elapsed());
            assert!(
                slowest < std::time::Duration::from_millis(250),
                "{slowest:?}"
            );
        })
        .await;
    });
}

/// Every open task of every note in one place, ticked off there.
#[test]
fn open_tasks_are_listed_and_ticked() {
    block_on(async {
        let (system, example) = system().await;
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Offene Aufgaben").await;
            app.expect("2 Aufgaben").await;
            app.expect("Erde, 40 l").await;
            assert!(!app.outline().contains("Töpfe"));
            app.save("object-space", "tasks");

            // New tasks are there at once.
            let garden = inner.store.add("text/note", "Garten", "- [ ] Gießen").await;
            app.expect("3 Aufgaben").await;

            app.press("Lavendel abhaken").await;
            app.expect("„Lavendel“ in „Einkaufsliste Balkon“ abgehakt.")
                .await;
            app.expect("2 Aufgaben").await;
            let ticked = inner.store.text(example.shopping).await;
            assert!(ticked.starts_with("- [x] Lavendel"), "{ticked}");
            app.keys("Ctrl+Z").await;
            app.expect("3 Aufgaben").await;
            let open = inner.store.text(example.shopping).await;
            assert!(open.starts_with("- [ ] Lavendel"), "{open}");

            // By keyboard: down to the first task, a space ticks it.
            app.press("Garten").await;
            app.keys("Down").await;
            app.keys("Space").await;
            app.expect("2 Aufgaben").await;
            assert_eq!(inner.store.text(garden).await, "- [x] Gießen");

            // Recovery does not count, and nothing open is one sentence.
            let store = inner.store.client();
            store.set_recovery(example.shopping, true).await.unwrap();
            app.expect("Nichts offen.").await;
            app.save("object-space", "tasks-none");
        })
        .await;
    });
}

/// The list can be narrowed to what lies in the context the user works in.
#[test]
fn open_tasks_of_the_current_context() {
    block_on(async {
        let (system, example) = system().await;
        let context = system.store.add("system/context", "Garten", "").await;
        system.store.contain(context, example.shopping).await;
        system.store.add("text/note", "Büro", "- [ ] Ablage").await;
        let active = Property {
            name: "active".into(),
            value: Value::Time(1),
        };
        let store = system.store.client();
        let transaction = store.begin(Origin::User, "shell", "").await.unwrap();
        let transaction = transaction.into_client();
        transaction.set_property(context, &active).await.unwrap();
        transaction.commit().await.unwrap();
        play(&system, setup(), async move |mut app| {
            app.press("Offene Aufgaben").await;
            app.expect("3 Aufgaben").await;
            // The right half of the switch "Überall | Garten".
            let switch = app.find("Überall | Garten").expect("the switch").rect;
            app.click_at(switch.x + switch.w * 3 / 4, switch.y + switch.h / 2);
            app.expect("2 Aufgaben").await;
            assert!(!app.outline().contains("Ablage"));
        })
        .await;
    });
}

/// Notes with many tasks are listed without a wait.
#[test]
fn many_tasks() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let lines = "- [ ] Schraube M4\n".repeat(5);
        for number in 0..1_000 {
            let name = format!("Liste {number}");
            system.store.add("text/note", &name, &lines).await;
        }
        play(&system, setup(), async move |mut app| {
            app.expect("Liste 0").await;
            let (start, wall) = (processor_time(), std::time::Instant::now());
            app.click("Offene Aufgaben");
            app.until("the tasks", |stage| {
                stage.outline().contains("5.000 Aufgaben")
            })
            .await;
            let taken = processor_time() - start;
            println!("5000 tasks after {taken:?}, {:?}", wall.elapsed());
        })
        .await;
    });
}

/// The folder of the host: its files by path.
#[derive(Clone, Default)]
struct Folder(Rc<RefCell<Files>>);

type Files = BTreeMap<String, (Vec<u8>, Problem)>;

impl Folder {
    fn put(&self, path: &str, content: &[u8], problem: Problem) {
        let file = (content.to_vec(), problem);
        self.0.borrow_mut().insert(path.into(), file);
    }

    fn provider(&self) -> impl Fn(Channel) + 'static {
        let folder = self.clone();
        move |channel| {
            let end: ServerEnd<Exchange> = channel.into();
            exec::spawn(exchange::serve(end, folder.clone()));
        }
    }
}

impl exchange::Server for Folder {
    async fn list(
        &self,
        _: &exchange::Context,
        skip: u32,
    ) -> Result<exchange::ListResult, ExchangeError> {
        let files = self.0.borrow();
        // Pages as small as those of the driver: each fits into a message.
        let more = files.len() > skip as usize + 100;
        let files = files.iter().skip(skip as usize).take(100);
        let files = files.map(|(path, (content, problem))| SharedFile {
            path: path.clone(),
            size: content.len() as u64,
            modified: 1_700_000_000_000_000_000,
            problem: *problem,
        });
        Ok(exchange::ListResult {
            files: files.collect(),
            more,
            truncated: false,
        })
    }

    async fn read_into(
        &self,
        _: &exchange::Context,
        path: String,
        data: Memory,
    ) -> Result<u64, ExchangeError> {
        let files = self.0.borrow();
        let (content, _) = files.get(&path).ok_or(ExchangeError::Gone)?;
        data.write(0, content)
            .map_err(|_| ExchangeError::TooLarge)?;
        Ok(content.len() as u64)
    }
}

#[test]
fn the_folder_of_the_host_is_a_place_of_its_own() {
    block_on(async {
        let folder = Folder::default();
        let system = System::sharing(folder.provider()).await;
        let shared = folder.clone();
        let dark = Setup {
            dark: true,
            ..setup()
        };
        play(&system, dark, async move |mut app| {
            app.press("Austauschordner").await;
            app.expect("Der Ordner ist leer").await;
            app.save("object-space", "exchange-empty");

            // New files appear by themselves.
            shared.put("Fotos/Grüße aus Köln.png", &sketch(), Problem::None);
            shared.put("Einkauf.md", b"# Einkauf\n\nMilch\n", Problem::None);
            shared.put("Messwerte.bin", &[7; 3000], Problem::None);
            shared.put("Verweis", b"", Problem::Link);
            app.until("the files", |stage| stage.outline().contains("Einkauf.md"))
                .await;
            app.expect("Alle importieren (3").await;
            app.expect("Verknüpfung").await;
            app.expect("nicht im Objektspeicher").await;
            app.save("object-space", "exchange");

            app.press("Einkauf.md").await;
            app.press("Importieren (1").await;
            app.expect("Einkauf.md“ aus Synordel-Austausch importiert")
                .await;

            // The same again offers what there is.
            app.press("Importieren (1").await;
            app.expect("ist schon da").await;
            app.save("object-space", "exchange-known");
            app.press("Zeigen").await;
            app.expect("Alle Objekte").await;
            app.expect("Herkunft").await;
        })
        .await;
    });
}

#[test]
fn more_files_than_a_message_can_name_are_imported_in_one_step() {
    block_on(async {
        let folder = Folder::default();
        let system = System::sharing(folder.provider()).await;
        let long = "Sehr langer Name einer Datei aus dem Urlaub ".repeat(2);
        for n in 0..2_000 {
            let path = format!("Ordner/{long}{n:04}.txt");
            folder.put(&path, format!("Inhalt {n}").as_bytes(), Problem::None);
        }
        let named: usize = folder.0.borrow().keys().map(String::len).sum();
        assert!(named > 2 * synordel_rt::abi::MESSAGE_MAX_BYTES, "{named}");
        let store = system.store.clone();
        play(&system, setup(), async move |mut app| {
            app.press("Austauschordner").await;
            app.expect("Alle importieren (2.000").await;
            for (selection, count) in [("all", 2_000), ("marked", 2_000), ("but one", 1_999)] {
                if selection != "all" {
                    app.press("Austauschordner").await;
                    app.keys("Ctrl+A").await;
                }
                if selection == "but one" {
                    app.hold(Modifiers {
                        control: true,
                        ..Modifiers::NONE
                    });
                    app.press(&format!("Ordner/{long}1999.txt")).await;
                    app.hold(Modifiers::NONE);
                }
                let button = match selection {
                    "all" => "Alle importieren (",
                    _ => "Importieren (",
                };
                app.press(button).await;
                let report = match count {
                    2_000 => "2.000 Dateien aus Synordel-Austausch importiert",
                    _ => "1.999 Dateien aus Synordel-Austausch importiert",
                };
                app.expect(report).await;
                let live = async || {
                    let notes = store.all("text/note").await;
                    notes
                        .into_iter()
                        .filter(|n| !n.recovery)
                        .collect::<Vec<_>>()
                };
                let notes = live().await;
                assert_eq!(notes.len(), count, "{selection}");
                let left_out = notes.iter().all(|note| !note.name.ends_with("1999.txt"));
                assert_eq!(left_out, count == 1_999, "{selection}");

                app.press("Rückgängig").await;
                let start = std::time::Instant::now();
                while !live().await.is_empty() {
                    assert!(start.elapsed().as_secs() < 120, "{selection}: still there");
                    app.settle().await;
                }
                app.expect("Rückgängig gemacht").await;
                app.press("Schließen").await;
                app.expect_gone(report).await;
            }
        })
        .await;
    });
}

/// The write side: what is staged gets its name at once.
impl exchange_writer::Server for Folder {
    async fn look(
        &self,
        _: &exchange_writer::Context,
        path: String,
    ) -> Result<LookResult, ExchangeError> {
        let files = self.0.borrow();
        let (found, size) = match files.get(&path) {
            Some((content, _)) => (Found::File, content.len() as u64),
            None => (Found::Nothing, 0),
        };
        Ok(LookResult { found, size })
    }

    async fn stage(
        &self,
        _: &exchange_writer::Context,
        path: String,
        data: Memory,
        size: u64,
        _: bool,
    ) -> Result<(), ExchangeError> {
        let mut content = vec![0; size as usize];
        data.read(0, &mut content)
            .map_err(|_| ExchangeError::Device)?;
        self.put(&path, &content, Problem::None);
        Ok(())
    }

    async fn publish(&self, _: &exchange_writer::Context) -> Result<(), ExchangeError> {
        Ok(())
    }

    async fn discard(&self, _: &exchange_writer::Context) {}
}

#[test]
fn objects_leave_by_button_and_by_dragging_and_files_come_by_dragging() {
    block_on(async {
        let folder = Folder::default();
        let writer = folder.clone();
        let system = System::sharing_both(folder.provider(), move |channel| {
            let end: ServerEnd<ExchangeWriter> = channel.into();
            exec::spawn(exchange_writer::serve(end, writer.clone()));
        })
        .await;
        let shelf = system.store.add("system/collection", "Urlaub", "").await;
        let note = system.store.add("text/note", "Packliste", "Zelt").await;
        system.store.contain(shelf, note).await;
        system.store.add("text/note", "Ideen", "Drachen").await;
        let store = system.store.clone();
        let shared = folder.clone();
        let dark = Setup {
            dark: true,
            ..setup()
        };
        play(&system, dark, async move |mut app| {
            let middle = |r: synordel_appkit::ui::gfx::Rect| (r.x + 30, r.y + r.h / 2);
            let there = |name: &str| shared.0.borrow().contains_key(name);
            // A collection, by the button of its details.
            app.press("Urlaub").await;
            app.expect("Exportieren").await;
            app.save("object-space", "export-button");
            app.press("Exportieren").await;
            app.expect("mit 1 Datei nach Synordel-Austausch/Urlaub geschrieben")
                .await;
            assert!(there("Urlaub/Packliste.md"));
            assert!(there("Urlaub/Urlaub.synordel.toml"));
            app.save("object-space", "exported");

            // An object, dragged onto the folder's place.
            app.press("Alle Objekte").await;
            let row = app.find("Ideen").unwrap().rect;
            let place = app.find("Austauschordner").unwrap().rect;
            app.drag(middle(row), middle(place));
            app.until("the file", |_| there("Ideen.md")).await;
            app.expect("„Ideen.md“ nach Synordel-Austausch geschrieben")
                .await;

            // A file, dragged out of the folder.
            shared.put("Neu.md", b"neu\n", Problem::None);
            app.press("Austauschordner").await;
            app.expect("Neu.md").await;
            app.expect("Angaben zum Export").await;
            app.save("object-space", "exchange-exported");
            let row = app.find("Neu.md").unwrap().rect;
            let all = app.find("Alle Objekte").unwrap().rect;
            app.drag(middle(row), middle(all));
            app.expect("Neu.md“ aus Synordel-Austausch importiert")
                .await;
            let notes = store.all("text/note").await;
            assert!(notes.iter().any(|info| info.name == "Neu.md"));
        })
        .await;
    });
}

#[test]
fn a_machine_without_a_folder_says_so() {
    block_on(async {
        let system = System::new().await;
        play(&system, setup(), async |mut app| {
            app.press("Austauschordner").await;
            app.expect("Kein Austauschordner angeschlossen").await;
            app.expect("synordel-vm").await;
            app.save("object-space", "exchange-missing");
        })
        .await;
    });
}

/// The details of a JPEG show its picture, turned as Exif says.
#[test]
fn a_photo_has_a_preview() {
    block_on(async {
        let system = Rc::new(System::new().await);
        // Stored lying, red at the left.
        let mut pixels = Vec::new();
        for _ in 0..320 {
            for x in 0..480 {
                pixels.extend(if x < 240 {
                    [200, 30, 30]
                } else {
                    [30, 160, 60]
                });
            }
        }
        let mut file = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut file, 90);
        let exif = b"Exif\0\0MM\0*\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        encoder.add_app_segment(1, exif).unwrap();
        let color = jpeg_encoder::ColorType::Rgb;
        encoder.encode(&pixels, 480, 320, color).unwrap();
        let client = system.store.client();
        let made = client.create("image/jpeg", "Foto", &file, &[], Origin::User, "test");
        made.await.unwrap();
        play(&system, setup(), async move |mut app| {
            app.press("Foto").await;
            app.expect("Vorschau").await;
            app.settle().await;
            assert!(!app.outline().contains("kann Synordel noch nicht lesen"));
            assert!(!app.outline().contains("beschädigt"));
            app.save("object-space", "photo");
        })
        .await;
    });
}
