//! The application with the real settings and action services. Pictures land
//! in `build/configuration`.

use std::cell::RefCell;
use std::rc::Rc;

use synordel_appkit::contracts::actions::{Actions, Effect, Mandate, actions};
use synordel_appkit::contracts::common::{Property, Value};
use synordel_appkit::contracts::settings::{Settings, settings};
use synordel_appkit::contracts::update::Update;
use synordel_appkit::contracts::update::update::{
    self, Package, Phase, Problem, Support, UpdateError,
};
use synordel_appkit::contracts::{Connection, ServerEnd};
use synordel_appkit::testing::Desktop;
use synordel_appkit::ui::testing::Setup;
use synordel_i18n::Language;
use synordel_objects_ui::testing::{Live, System};
use synordel_rt::Channel;
use synordel_rt::exec::{self, block_on};
use synordel_rt::testing::Builder;
use synordel_settings_view::Configuration;

fn setup() -> Setup {
    Setup {
        width: 900,
        height: 640,
        ..Setup::default()
    }
}

async fn play(
    system: &System,
    setup: Setup,
    play: impl AsyncFnOnce(Live<Configuration>) + 'static,
) {
    let grants = system.grants();
    let run = system.run(
        "configuration",
        grants,
        setup,
        |kit| Configuration::new(kit),
        play,
    );
    run.await;
}

fn service(system: &System) -> settings::Client {
    system.settings.connect::<Settings>().unwrap()
}

fn text(value: &str) -> Value {
    Value::Text(value.into())
}

#[test]
fn settings_take_effect_and_can_be_undone() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            let service = service(&inner);
            app.expect("Sprache").await;
            app.save("configuration", "general");
            app.keys("Ctrl+2").await;
            app.save("configuration", "appearance");
            // The right half of the two designs.
            app.click_at(828, 107);
            app.settle().await;
            assert_eq!(
                service.get("appearance.theme").await.unwrap(),
                text("light")
            );
            app.expect("Design: Hell").await;
            app.expect("Zurück auf Standard: Dunkel").await;
            app.save("configuration", "changed");
            app.press("Rückgängig").await;
            assert_eq!(service.get("appearance.theme").await.unwrap(), text("dark"));
            app.expect_gone("Zurück auf Standard: Dunkel").await;
            // Changed by somebody else.
            service
                .set("appearance.scale", &Value::Int(150))
                .await
                .unwrap();
            app.expect("150").await;
            // A text, after a pause.
            app.keys("Ctrl+1").await;
            app.click_at(725, 191);
            app.enter("Ada").await;
            app.advance(800);
            app.settle().await;
            assert_eq!(service.get("general.name").await.unwrap(), text("Ada"));
            assert!(app.repaint_error().0 <= 2);
        })
        .await;
    });
}

#[test]
fn a_text_typed_just_before_closing_is_kept() {
    block_on(async {
        let system = System::new().await;
        // The whole component: it ends as soon as the window closes.
        let desktop = Desktop::new(900, 640);
        let grants = desktop
            .grants(Builder::new())
            .connection("storage", system.store.provider())
            .connection("components", system.manager.provider())
            .service::<Settings>("settings", &system.settings)
            .service::<Actions>("actions", &system.actions);
        let component = grants.spawn("configuration", synordel_settings_view::run);
        let window = desktop.window().await;
        window.settle().await;
        window.click(725, 191);
        window.type_text("Ada");
        window.request_close();
        assert_eq!(component.exit_code().await, 0);
        let name = service(&system).get("general.name").await.unwrap();
        assert_eq!(name, text("Ada"));
    });
}

#[test]
fn a_text_that_is_refused_keeps_the_window_open_once() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            app.click_at(725, 191);
            app.type_now("Ada");
            inner.store.set_broken(true);
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.settle().await;
            assert!(!app.closed);
            app.input(synordel_appkit::ui::Input::CloseRequested);
            app.until("the end", |stage| stage.closed).await;
        })
        .await;
    });
}

#[test]
fn the_history_shows_what_would_change() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let inner = system.clone();
        play(&system, setup(), async move |mut app| {
            let service = service(&inner);
            app.keys("Ctrl+8").await;
            app.expect("Noch keine Änderungen").await;
            app.save("configuration", "no-history");
            service
                .set("appearance.theme", &text("light"))
                .await
                .unwrap();
            service
                .set("appearance.scale", &Value::Int(150))
                .await
                .unwrap();
            service.set("input.keymap", &text("us")).await.unwrap();
            app.expect("Tastaturbelegung: Englisch").await;
            // The first version is the first change.
            app.press("Angelegt").await;
            app.expect("Diesen Stand wiederherstellen").await;
            app.save("configuration", "history");
            assert!(app.outline().contains("Deutsch (QWERTZ)"));
            app.press("Diesen Stand wiederherstellen").await;
            app.expect("zurückgesetzt").await;
            assert_eq!(
                service.get("appearance.scale").await.unwrap(),
                Value::Int(100)
            );
            assert_eq!(
                service.get("appearance.theme").await.unwrap(),
                text("light")
            );
            app.press("Rückgängig").await;
            app.settle().await;
            assert_eq!(
                service.get("appearance.scale").await.unwrap(),
                Value::Int(150)
            );
            assert_eq!(service.get("input.keymap").await.unwrap(), text("us"));
        })
        .await;
    });
}

#[test]
fn intelligence_shows_what_others_have_done() {
    block_on(async {
        let system = Rc::new(System::new().await);
        // An agent with a narrow mandate, given by the object space.
        let (client, server) = synordel_rt::Channel::create().unwrap();
        let name = <Actions as synordel_appkit::contracts::Contract>::NAME;
        system.actions.deliver(name, "object-space", server);
        let user: actions::Client = client.into();
        let mandate = Mandate {
            holder: "Aufräumer".into(),
            actions: vec!["object.create_note".into()],
            scope: None,
            max_effect: Effect::Reversible,
            expires: 0,
            budget: 0,
        };
        let agent = user.delegate(&mandate).await.unwrap().actions.into_client();
        let name = |name: &str| Property {
            name: "name".into(),
            value: text(name),
        };
        agent
            .invoke("object.create_note", &[name("Bericht")])
            .await
            .unwrap();
        assert!(
            agent
                .invoke("collection.create", &[name("X")])
                .await
                .is_err()
        );
        play(&system, setup(), async move |mut app| {
            app.keys("Ctrl+5").await;
            app.expect("Aufräumer").await;
            app.save("configuration", "intelligence");
            app.wheel(-40);
            app.settle().await;
            app.save("configuration", "intelligence-log");
        })
        .await;
    });
}

#[test]
fn the_system_and_its_licences() {
    block_on(async {
        let system = Rc::new(System::new().await);
        play(&system, setup(), async move |mut app| {
            app.keys("Ctrl+9").await;
            app.expect("4 Kerne").await;
            app.save("configuration", "about");
            app.press("Lizenz lesen").await;
            app.save("configuration", "licence");
            app.keys("Escape").await;
            app.expect_gone("EUPL-1.2 ·").await;
            app.move_to(500, 400);
            app.wheel(-40);
            app.settle().await;
            app.save("configuration", "about-end");
        })
        .await;
    });
}

#[test]
fn pictures_of_all_variants() {
    block_on(async {
        let system = Rc::new(System::new().await);
        service(&system)
            .set("input.keymap", &text("us"))
            .await
            .unwrap();
        for (name, language, dark, scale, width) in [
            ("light", Language::German, false, 100, 900),
            ("english", Language::English, true, 100, 900),
            ("large", Language::German, true, 150, 900),
            ("narrow", Language::German, true, 100, 560),
        ] {
            let setup = Setup {
                language,
                dark,
                scale,
                width,
                ..setup()
            };
            play(&system, setup, async move |mut app| {
                for (key, page) in [
                    ("3", "input"),
                    ("4", "sound"),
                    ("5", "intelligence"),
                    ("8", "history"),
                ] {
                    app.keys(&format!("Ctrl+{key}")).await;
                    app.save("configuration", &format!("{name}-{page}"));
                }
            })
            .await;
        }
    });
}

/// Stands in for the update service: an installation on a virtual disk is over
/// before anybody can look at its progress.
#[derive(Clone)]
struct Updater {
    state: Rc<RefCell<update::State>>,
    events: Rc<RefCell<Vec<update::EventSender>>>,
}

impl Updater {
    fn new() -> Updater {
        let package = Package {
            file: "synordel-0.2.0.update".into(),
            version: "0.2.0".into(),
            notes: vec!["Aktualisieren aus einer Datei.".into()],
            problem: Problem::None,
        };
        let state = update::State {
            support: Support::Ready,
            installed: "0.1.0".into(),
            phase: Phase::Idle,
            progress: 0,
            packages: vec![package],
            folder: true,
        };
        Updater {
            state: Rc::new(RefCell::new(state)),
            events: Rc::default(),
        }
    }

    fn provider(&self) -> impl Fn(Channel) + 'static {
        let updater = self.clone();
        move |channel| {
            let connection: Connection<Update> = ServerEnd::<Update>::from(channel).into();
            updater.events.borrow_mut().push(connection.events());
            exec::spawn(update::serve(connection, updater.clone()));
        }
    }

    fn turn(&self, phase: Phase, progress: u32) {
        let mut state = self.state.borrow_mut();
        (state.phase, state.progress) = (phase, progress);
        for events in self.events.borrow().iter() {
            let _ = events.changed(&state);
        }
    }
}

impl update::Server for Updater {
    async fn state(&self, _: &update::Context) -> update::State {
        self.state.borrow().clone()
    }

    async fn search(&self, _: &update::Context) -> update::State {
        self.state.borrow().clone()
    }

    async fn install(&self, _: &update::Context, _: String) -> Result<(), UpdateError> {
        self.turn(Phase::Installing, 40);
        Ok(())
    }

    async fn set_locale(&self, _: &update::Context, _: String) {}
}

#[test]
fn an_update_shows_its_progress_and_offers_the_restart() {
    block_on(async {
        let system = Rc::new(System::new().await);
        let updater = Updater::new();
        let grants = system.grants().connection("update", updater.provider());
        let run = system.run(
            "configuration",
            grants,
            setup(),
            |kit| Configuration::new(kit),
            async move |mut app| {
                app.keys("Ctrl+9").await;
                app.expect("Synordel 0.2.0 ist verfügbar").await;
                app.save("configuration", "update-available");
                app.press("Aktualisieren").await;
                app.expect("40").await;
                app.save("configuration", "update-installing");
                updater.turn(Phase::Installed, 100);
                app.expect("Jetzt neu starten").await;
                app.save("configuration", "update-installed");
            },
        );
        run.await;
    });
}
