//! Links between objects, with the real links service and store: the choice is
//! a popup of that service on the emulated desktop.

use std::rc::Rc;

use synordel_appkit::contracts::common::{ObjectId, Origin};
use synordel_appkit::contracts::links::Links;
use synordel_appkit::contracts::links::links::{self, LinksError};
use synordel_appkit::contracts::storage::Relation;
use synordel_appkit::contracts::storage::object_store::Access;
use synordel_appkit::testing::TestWindow;
use synordel_appkit::ui::testing::Setup;
use synordel_idl::Contract;
use synordel_note::Note;
use synordel_objects_ui::links as format;
use synordel_objects_ui::testing::{Live, System};
use synordel_rt::Channel;
use synordel_rt::exec::block_on;
use synordel_rt::testing::{Builder, Component};

const ENTER: u16 = 0x28;
const ESCAPE: u16 = 0x29;
const DOWN: u16 = 0x51;

fn setup() -> Setup {
    Setup {
        width: 820,
        height: 620,
        ..Setup::default()
    }
}

/// The system with the links service.
async fn system() -> (Rc<System>, Rc<Component>) {
    let system = System::new().await;
    let desktop = system.desktop();
    let grants = desktop
        .chooser_grant(desktop.grants(Builder::new()))
        .connection("storage", system.store.provider())
        .connection("components", system.manager.provider());
    let service = grants.spawn("links", synordel_links::run);
    service.ready().await;
    (Rc::new(system), Rc::new(service))
}

/// Opens a note as component `note`.
async fn play(
    system: &System,
    service: &Rc<Component>,
    note: ObjectId,
    play: impl AsyncFnOnce(Live<Note>) + 'static,
) {
    let documents = &system.manager.documents;
    documents.borrow_mut().insert("note".into(), note);
    let service = service.clone();
    let grants = system
        .application(note, "note")
        .connection("links", move |channel| {
            service.deliver(<Links as Contract>::NAME, "note", channel)
        });
    system
        .run("note", grants, setup(), |kit| Note::new(kit), play)
        .await;
}

/// A client of the service as component `name`, without an application.
fn client(service: &Component, name: &str) -> links::Client {
    let (client, server) = Channel::create().expect("emulated kernel");
    service.deliver(<Links as Contract>::NAME, name, server);
    client.into()
}

/// The next choice the service shows.
async fn popup(system: &System) -> Rc<TestWindow> {
    let window = system.desktop().window().await;
    window.settle().await;
    window
}

async fn mentions(system: &System, source: ObjectId) -> Vec<(ObjectId, Origin)> {
    let relations = system.store.client().relations(source).await.unwrap();
    let mentions = relations
        .into_iter()
        .filter(|r| r.source == source && r.kind == "mentions");
    mentions.map(|r| (r.target, r.origin)).collect()
}

/// Lets note and service finish what they are doing.
async fn rest(app: &mut Live<Note>) {
    for _ in 0..4 {
        app.advance(400);
        app.settle().await;
    }
}

async fn choose_first(app: &mut Live<Note>, system: &System, typed: &str) {
    app.enter(typed).await;
    let choice = popup(system).await;
    choice.key(ENTER, "", false, false);
    app.expect("Alt+Enter öffnet").await;
}

#[test]
fn a_choice_links_and_grants_exactly_one_object() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system
            .store
            .add("text/plain", "Pflanzplan", "Lavendel")
            .await;
        let other = system.store.add("text/plain", "Geheim", "x").await;
        let note = system.store.add("text/note", "Garten", "Siehe").await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            app.keys("Ctrl+End").await;
            choose_first(&mut app, &inner, " @Pflanz").await;
            let link = format::write("Pflanzplan", &plan);
            assert_eq!(*app.app().text(), format!("Siehe {link}"));
            assert_eq!(mentions(&inner, note).await, [(plan, Origin::Application)]);

            // Undo takes the mention away, redo brings both back.
            app.keys("Ctrl+Z").await;
            rest(&mut app).await;
            assert_eq!(*app.app().text(), "Siehe @Pflanz".to_string());
            assert_eq!(mentions(&inner, note).await, []);
            app.keys("Ctrl+Y").await;
            rest(&mut app).await;
            assert_eq!(mentions(&inner, note).await, [(plan, Origin::Application)]);

            // One key takes all of the link.
            app.keys("Ctrl+End").await;
            app.keys("Backspace").await;
            rest(&mut app).await;
            assert_eq!(*app.app().text(), "Siehe ".to_string());
            assert_eq!(mentions(&inner, note).await, []);
        })
        .await;
        let _ = other;
    });
}

#[test]
fn what_the_user_related_by_hand_stays() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system.store.add("text/plain", "Pflanzplan", "").await;
        let note = system.store.add("text/note", "Garten", "").await;
        let by_hand = Relation {
            source: note,
            target: plan,
            kind: "mentions".into(),
            origin: Origin::User,
            confidence: 100,
            time: 0,
        };
        system.store.client().relate(&by_hand).await.unwrap();
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            choose_first(&mut app, &inner, "@Pflanz").await;
            app.keys("Ctrl+A").await;
            app.enter("nichts mehr").await;
            rest(&mut app).await;
            assert_eq!(mentions(&inner, note).await, [(plan, Origin::User)]);
        })
        .await;
    });
}

#[test]
fn escape_and_addresses_leave_the_text_as_typed() {
    block_on(async {
        let (system, service) = system().await;
        system.store.add("text/plain", "Beispiel", "").await;
        let note = system.store.add("text/note", "Post", "").await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            app.enter("name@beispiel.org @Beisp").await;
            popup(&inner).await.key(ESCAPE, "", false, false);
            rest(&mut app).await;
            // Turned down: more of the same word opens nothing again.
            app.enter("iel").await;
            rest(&mut app).await;
            assert_eq!(*app.app().text(), "name@beispiel.org @Beispiel".to_string());
            assert_eq!(mentions(&inner, note).await, []);
        })
        .await;
    });
}

#[test]
fn a_link_follows_a_renaming_and_keeps_its_name_without_the_object() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system.store.add("text/plain", "Pflanzplan", "").await;
        let note = system.store.add("text/note", "Garten", "").await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            choose_first(&mut app, &inner, "@Pflanz").await;
            let store = inner.store.client();
            let access = Access {
                read: true,
                write: true,
                delegate: false,
            };
            let object = store.open(plan, access, "test").await.unwrap();
            object.into_client().rename("Beetplan").await.unwrap();
            let renamed = format::write("Beetplan", &plan);
            app.until("the new name", |s| *s.app().text() == *renamed)
                .await;

            store.set_recovery(plan, true).await.unwrap();
            rest(&mut app).await;
            app.save("note", "link-in-recovery");
            app.keys("Alt+Enter").await;
            app.expect("liegt in der Wiederherstellung").await;
            assert!(inner.manager.launched.borrow().is_empty());
            // Erased for good: the last name stays, without an error.
            store.erase(plan).await.unwrap();
            app.expect("Alt+Enter verknüpft").await;
            rest(&mut app).await;
            assert_eq!(*app.app().text(), renamed);
        })
        .await;
    });
}

#[test]
fn ids_in_a_text_grant_and_tell_nothing() {
    block_on(async {
        let (system, service) = system().await;
        let secret = system.store.add("text/plain", "Kontoauszug", "4711").await;
        let text = format::write("Harmlos", &secret);
        let note = system.store.add("text/note", "Fremd", &text).await;
        let inner = system.clone();
        let same = text.clone();
        play(&system, &service, note, async move |mut app| {
            rest(&mut app).await;
            // Neither the name nor anything else of the object.
            assert_eq!(*app.app().text(), same);
            assert!(!app.outline().contains("Kontoauszug"), "{}", app.outline());
            app.expect("Alt+Enter verknüpft").await;
            assert_eq!(mentions(&inner, note).await, []);
        })
        .await;

        // A client that asks on its own, with ids it has guessed.
        let guessed = [secret, note, ObjectId { bytes: [7; 16] }];
        let evil = system.store.add("text/note", "Böse", &text).await;
        let documents = &system.manager.documents;
        documents.borrow_mut().insert("evil".into(), evil);
        let asking = client(&service, "evil");
        asking.present(&guessed).await.unwrap();
        assert_eq!(asking.mentions(&guessed).await, Ok(Vec::new()));
        for id in guessed {
            assert_eq!(asking.open(id).await, Ok(false));
        }
        assert_eq!(asking.mentioned_by(0).await.unwrap().references.len(), 0);
        assert_eq!(mentions(&system, evil).await, []);
        assert!(system.manager.launched.borrow().is_empty());

        // And one that shows no document at all.
        let nobody = client(&service, "nobody");
        let refused = Err(synordel_idl::CallError::Service(LinksError::NoDocument));
        assert_eq!(nobody.mentions(&guessed).await, refused);
    });
}

#[test]
fn a_link_that_is_only_text_is_one_after_a_confirmation() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system.store.add("text/plain", "Pflanzplan", "").await;
        let text = format::write("Pflanzplan", &plan);
        let note = system.store.add("text/note", "Kopie", &text).await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            app.expect("Alt+Enter verknüpft").await;
            app.keys("Alt+Enter").await;
            let choice = popup(&inner).await;
            assert_eq!(mentions(&inner, note).await, []);
            choice.key(ENTER, "", false, false);
            app.expect("Alt+Enter öffnet").await;
            assert_eq!(mentions(&inner, note).await, [(plan, Origin::Application)]);

            // Now it opens.
            app.keys("Alt+Enter").await;
            rest(&mut app).await;
            let launched = inner.manager.launched.borrow().clone();
            assert_eq!(launched, [("note".into(), Some(plan))]);
        })
        .await;
    });
}

#[test]
fn a_note_shows_what_mentions_it_with_the_sentence() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system.store.add("text/note", "Pflanzplan", "Beete").await;
        let link = format::write("Pflanzplan", &plan);
        let text = format!("Erde holen. Danach {link} ansehen. Ende.");
        let shopping = system.store.add("text/note", "Einkauf", &text).await;
        let relation = Relation {
            source: shopping,
            target: plan,
            kind: "mentions".into(),
            origin: Origin::Application,
            confidence: 100,
            time: 0,
        };
        system.store.client().relate(&relation).await.unwrap();
        let inner = system.clone();
        play(&system, &service, plan, async move |mut app| {
            app.expect("Erwähnt in").await;
            app.expect("Danach Pflanzplan ansehen.").await;
            app.save("note", "mentioned");
            app.press("„Einkauf“ öffnen").await;
            rest(&mut app).await;
            let launched = inner.manager.launched.borrow().clone();
            assert_eq!(launched, [("note".into(), Some(shopping))]);
        })
        .await;
    });
}

#[test]
fn many_objects_with_the_longest_names_fit_into_the_answers() {
    block_on(async {
        let (system, service) = system().await;
        let note = system.store.add("text/note", "Viele", "").await;
        let mut ids = Vec::new();
        for n in 0..40 {
            let name = format!("{n:02}{}", "ü".repeat(511));
            let target = system.store.add("text/plain", &name, "").await;
            let relation = Relation {
                source: note,
                target,
                kind: "mentions".into(),
                origin: Origin::Application,
                confidence: 100,
                time: 0,
            };
            system.store.client().relate(&relation).await.unwrap();
            ids.push(target);
        }
        let documents = &system.manager.documents;
        documents.borrow_mut().insert("note".into(), note);
        let asking = client(&service, "note");
        let targets = asking.mentions(&ids).await.unwrap();
        assert_eq!(targets.len(), 32);
        assert!(targets.iter().all(|t| t.name.chars().count() == 201));
    });
}

#[test]
fn arrows_move_the_mark_without_choosing() {
    block_on(async {
        let (system, service) = system().await;
        let first = system.store.add("text/plain", "Plan A", "").await;
        let second = system.store.add("text/plain", "Plan B", "").await;
        let note = system.store.add("text/note", "Garten", "").await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            app.enter("@Plan").await;
            let choice = popup(&inner).await;
            choice.key(DOWN, "", false, false);
            choice.settle().await;
            assert_eq!(mentions(&inner, note).await, []);
            choice.key(ENTER, "", false, false);
            app.expect("Alt+Enter öffnet").await;
            let chosen = mentions(&inner, note).await;
            // The newest is offered first.
            assert_eq!(chosen, [(first, Origin::Application)], "not {second:?}");
        })
        .await;
    });
}

#[test]
fn a_click_chooses_and_a_click_on_the_link_opens_it() {
    block_on(async {
        let (system, service) = system().await;
        let plan = system.store.add("text/plain", "Pflanzplan", "").await;
        let note = system.store.add("text/note", "Garten", "").await;
        let inner = system.clone();
        play(&system, &service, note, async move |mut app| {
            app.enter("@Pflanz").await;
            let choice = popup(&inner).await;
            // The first row of the popup, below its heading.
            choice.click(100, 52);
            app.expect("Alt+Enter öffnet").await;
            assert_eq!(mentions(&inner, note).await, [(plan, Origin::Application)]);
            assert!(inner.manager.launched.borrow().is_empty());
            // The first line of the text.
            app.click_at(90, 113);
            rest(&mut app).await;
            let launched = inner.manager.launched.borrow().clone();
            assert_eq!(launched, [("note".into(), Some(plan))]);
        })
        .await;
    });
}
