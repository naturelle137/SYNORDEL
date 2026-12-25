//! The service with an object store in memory.

use std::time::Duration;

use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings::{Client, Event, SettingsError};
use synordel_rt::exec::block_on;
use synordel_rt::testing::{Builder, Component};
use synordel_rt::time;
use synordel_settings::{KIND, run};
use synordel_teststore::TestStore;

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

async fn start(store: &TestStore) -> (Component, Client) {
    let settings = Builder::new()
        .connection("storage", store.provider())
        .spawn("settings", run);
    settings.ready().await;
    let client = settings.connect::<Settings>().unwrap();
    (settings, client)
}

async fn next(events: &mut synordel_contracts::settings::settings::Events) -> (String, Value) {
    let event = time::timeout(Duration::from_secs(60), events.next()).await;
    let Event::Changed { key, value } = event.expect("in time").expect("connected");
    (key, value)
}

async fn configuration(store: &TestStore) -> ObjectId {
    let all = store.all(KIND).await;
    assert_eq!(all.len(), 1);
    all[0].id
}

#[test]
fn changes_are_versions_and_survive_a_restart() {
    block_on(async {
        let store = TestStore::new().await;
        let (service, client) = start(&store).await;
        let mut events = client.events();
        assert_eq!(client.get("appearance.theme").await, Ok(text("dark")));
        // Nothing is stored before something is changed.
        assert!(store.all(KIND).await.is_empty());

        let light = text("light");
        client.set("appearance.theme", &light).await.unwrap();
        client
            .set("appearance.scale", &Value::Int(150))
            .await
            .unwrap();
        client
            .set("general.name", &text(" Ada \"Lovelace\" "))
            .await
            .unwrap();
        assert_eq!(next(&mut events).await, ("appearance.theme".into(), light));
        assert_eq!(next(&mut events).await.1, Value::Int(150));
        assert_eq!(next(&mut events).await.1, text("Ada \"Lovelace\""));

        let object = configuration(&store).await;
        let history = store.history(object).await;
        assert_eq!(history.len(), 3);
        assert_eq!(history[0].message, "Dein Name: Ada \"Lovelace\"");
        assert_eq!(history[1].message, "Skalierung: 150\u{a0}%");

        // The same value again is no version.
        client
            .set("appearance.scale", &Value::Int(150))
            .await
            .unwrap();
        assert_eq!(store.history(object).await.len(), 3);

        assert_eq!(service.terminate().await, 0);
        let (_service, client) = start(&store).await;
        assert_eq!(client.get("appearance.scale").await, Ok(Value::Int(150)));
        assert_eq!(
            client.get("general.name").await,
            Ok(text("Ada \"Lovelace\""))
        );
    });
}

#[test]
fn an_old_version_restored_elsewhere_is_applied() {
    block_on(async {
        let store = TestStore::new().await;
        let (_service, client) = start(&store).await;
        let mut events = client.events();
        client.set("input.keymap", &text("us")).await.unwrap();
        client
            .set("appearance.motion", &Value::Bool(false))
            .await
            .unwrap();
        next(&mut events).await;
        next(&mut events).await;

        let object = configuration(&store).await;
        let first = store.history(object).await[1].id;
        let access = synordel_contracts::storage::object_store::Access {
            read: true,
            write: true,
            delegate: false,
        };
        let opened = store.client().open(object, access, "test").await.unwrap();
        let opened = opened.into_client();
        opened.restore(first).await.unwrap();
        assert_eq!(
            next(&mut events).await,
            ("appearance.motion".into(), Value::Bool(true))
        );
        assert_eq!(client.get("input.keymap").await, Ok(text("us")));

        // Moved to Recovery: the defaults again.
        store.client().set_recovery(object, true).await.unwrap();
        assert_eq!(next(&mut events).await, ("input.keymap".into(), text("de")));
        client.set("input.keymap", &text("us")).await.unwrap();
        assert_eq!(store.all(KIND).await.len(), 2);
    });
}

#[test]
fn wrong_values_are_refused() {
    block_on(async {
        let store = TestStore::new().await;
        let (_service, client) = start(&store).await;
        let long = "x".repeat(100);
        for (key, value) in [
            ("appearance.theme", text("purple")),
            ("appearance.theme", Value::Int(1)),
            ("appearance.scale", Value::Int(90)),
            ("appearance.scale", Value::Int(i64::MIN)),
            ("appearance.motion", text("true")),
            ("general.name", text(&long)),
            ("general.name", text("a\nb")),
            ("general.locale", Value::None),
        ] {
            let error = client.set(key, &value).await.unwrap_err();
            assert_eq!(error.service(), Some(SettingsError::BadValue), "{key}");
        }
        let error = client.set("nonsense", &text("")).await.unwrap_err();
        assert_eq!(error.service(), Some(SettingsError::UnknownKey));
        assert!(store.all(KIND).await.is_empty());
    });
}

#[test]
fn damaged_configuration_reads_as_defaults() {
    block_on(async {
        let store = TestStore::new().await;
        let content = "appearance.theme = \"pink\"\nappearance.scale = 9999999999999999999\n\
                       input.keymap = \"us\"\nfuture = {}\n";
        store.add(KIND, "x", content).await;
        let (_service, client) = start(&store).await;
        assert_eq!(client.get("appearance.theme").await, Ok(text("dark")));
        assert_eq!(client.get("appearance.scale").await, Ok(Value::Int(100)));
        assert_eq!(client.get("input.keymap").await, Ok(text("us")));
        client
            .set("appearance.theme", &text("light"))
            .await
            .unwrap();
        let object = configuration(&store).await;
        assert!(store.text(object).await.contains("future = {}"));
    });
}

#[test]
fn works_without_a_store_and_picks_it_up_later() {
    block_on(async {
        let service = Builder::new()
            // Answers no request.
            .connection("storage", |channel| {
                synordel_rt::spawn(async move {
                    time::sleep(Duration::from_secs(3600)).await;
                    drop(channel);
                });
            })
            .spawn("settings", run);
        time::timeout(Duration::from_secs(60), service.ready())
            .await
            .expect("starts with the defaults");
        let client = service.connect::<Settings>().unwrap();
        assert_eq!(client.get("appearance.theme").await, Ok(text("dark")));

        let store = TestStore::new().await;
        let (_service, client) = start(&store).await;
        store.restart();
        time::sleep(Duration::from_millis(1)).await;
        // Written through the new connection, and events work again.
        client
            .set("appearance.theme", &text("light"))
            .await
            .unwrap();
        store.set_broken(true);
        let error = client.set("appearance.theme", &text("dark")).await;
        assert_eq!(error.unwrap_err().service(), Some(SettingsError::Storage));
        assert_eq!(client.get("appearance.theme").await, Ok(text("light")));
    });
}

#[test]
fn texts_follow_the_language() {
    block_on(async {
        let store = TestStore::new().await;
        let (service, client) = start(&store).await;
        let label = async |client: &Client, key: &str| {
            let all = client.all().await.unwrap();
            let setting = all.into_iter().find(|s| s.key == key).unwrap();
            assert!(!setting.description.is_empty());
            setting.label
        };
        assert_eq!(client.all().await.unwrap().len(), 14);
        assert_eq!(label(&client, "input.keymap").await, "Tastaturbelegung");
        client.set("general.locale", &text("en-US")).await.unwrap();
        assert_eq!(label(&client, "input.keymap").await, "Keyboard layout");
        let german = service.connect::<Settings>().unwrap();
        german.set_locale("de-DE").unwrap();
        assert_eq!(label(&german, "appearance.theme").await, "Design");
        let setting = &german.all().await.unwrap()[3];
        assert_eq!(setting.choices.len(), 9);
        assert_eq!(setting.choices[1].label, "125\u{a0}%");
        // The volume of a program is a setting once it was chosen.
        client
            .set("sound.volume.test-tone", &Value::Int(40))
            .await
            .unwrap();
        let all = client.all().await.unwrap();
        assert_eq!(all.len(), 15);
        assert!(all.iter().any(|s| s.key == "sound.volume.test-tone"));
        let refused = client.set("sound.volume", &Value::Int(101)).await;
        assert!(refused.is_err());
        // Unused here, but part of the types a client sees.
        let _: Property = Property::default();
    });
}
