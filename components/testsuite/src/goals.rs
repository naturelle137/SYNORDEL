//! Settings, actions and goals in the running system: from a sentence to
//! changed objects and back.

use alloc::vec::Vec;
use alloc::{format, vec};
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::actions::{ActionError, Actions, Consent, Effect, Mandate, actions};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::components::components;
use synordel_contracts::intent::Intent;
use synordel_contracts::intent::intent::{self, IntentError};
use synordel_contracts::settings::Settings;
use synordel_contracts::settings::settings::{Event, SettingsError};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Query, object_store};
use synordel_rt::time::{Instant, timeout};
use synordel_rt::{Startup, info};

use crate::{Outcome, check, text};

const PATIENCE: Duration = Duration::from_secs(30);

fn property(name: &str, value: Value) -> Property {
    Property {
        name: name.into(),
        value,
    }
}

fn word(word: &str) -> Value {
    Value::Text(word.into())
}

async fn named(store: &object_store::Client, name: &str) -> Outcome<Option<ObjectInfo>> {
    let query = Query {
        text: name.into(),
        ..Query::default()
    };
    let found = store.query(&query).await.map_err(text)?;
    Ok(found.into_iter().find(|object| object.name == name))
}

pub async fn settings(startup: &Startup) -> Outcome {
    let settings = startup
        .connect::<Settings>("settings")
        .await
        .map_err(text)?;
    let store = startup
        .connect::<ObjectStore>("objects")
        .await
        .map_err(text)?;
    let mut events = settings.events();
    let all = settings.all().await.map_err(text)?;
    check!(
        all.iter()
            .any(|s| s.key == "appearance.theme" && s.label == "Design")
    );
    settings
        .set("appearance.scale", &Value::Int(150))
        .await
        .map_err(text)?;
    let changed = timeout(PATIENCE, events.next()).await.map_err(text)?;
    let good = matches!(
        &changed,
        Some(Event::Changed { key, value: Value::Int(150) }) if key == "appearance.scale"
    );
    check!(good, "{changed:?}");
    settings
        .set("appearance.scale", &Value::Int(100))
        .await
        .map_err(text)?;
    let refused = settings.set("appearance.scale", &Value::Int(7)).await;
    check!(refused == Err(CallError::Service(SettingsError::BadValue)));
    let query = Query {
        kinds: vec!["system/configuration".into()],
        ..Query::default()
    };
    let found = store.query(&query).await.map_err(text)?;
    check!(found.len() == 1 && found[0].versions >= 2, "{found:?}");
    Ok(())
}

async fn erase(
    consent: &synordel_contracts::actions::consent::Client,
    actions: &actions::Client,
    id: ObjectId,
) -> Outcome {
    let call = [property("object", Value::Object(id))];
    let refused = actions.invoke("object.erase", &call).await;
    check!(
        refused == Err(CallError::Service(ActionError::NeedsConsent)),
        "{refused:?}"
    );
    let token = consent.grant("object.erase", &call).await.map_err(text)?;
    let done = actions
        .invoke_with_consent("object.erase", &call, token)
        .await;
    done.map_err(text)?;
    Ok(())
}

/// One action with undo, a delegate within its limits, consent.
pub async fn actions(startup: &Startup) -> Outcome {
    let actions = startup.connect::<Actions>("actions").await.map_err(text)?;
    let consent = startup.connect::<Consent>("consent").await.map_err(text)?;
    let store = startup
        .connect::<ObjectStore>("objects")
        .await
        .map_err(text)?;
    let call = [
        property("name", word("Testnotiz")),
        property("text", word("Inhalt")),
    ];
    let made = actions
        .invoke("object.create_note", &call)
        .await
        .map_err(text)?;
    check!(made.summary == "Notiz „Testnotiz“ erstellt.", "{made:?}");
    let Value::Object(id) = made.value else {
        return Err(format!("{made:?}"));
    };
    let rename = [
        property("object", Value::Object(id)),
        property("name", word("Anders")),
    ];
    let start = Instant::now();
    let renamed = actions
        .invoke("object.rename", &rename)
        .await
        .map_err(text)?;
    info!(
        "bench action with its transaction {} us",
        start.elapsed().as_micros()
    );
    check!(store.info(id).await.map_err(text)?.name == "Anders");
    actions.undo(renamed.undo).await.map_err(text)?;
    check!(store.info(id).await.map_err(text)?.name == "Testnotiz");

    let mandate = Mandate {
        holder: "Test".into(),
        actions: vec!["object.find".into()],
        scope: None,
        max_effect: Effect::Observe,
        expires: 0,
        budget: 0,
    };
    let given = actions.delegate(&mandate).await.map_err(text)?;
    let delegate = given.actions.into_client();
    let refused = delegate.invoke("object.rename", &rename).await;
    check!(
        refused == Err(CallError::Service(ActionError::Denied)),
        "{refused:?}"
    );
    let find = [property("text", word("Testnotiz"))];
    let found = delegate.invoke("object.find", &find).await.map_err(text)?;
    check!(
        found.value == Value::List(vec![Value::Object(id)]),
        "{found:?}"
    );
    actions.revoke(given.lease).await.map_err(text)?;
    let refused = delegate.invoke("object.find", &find).await;
    check!(
        refused == Err(CallError::Service(ActionError::Expired)),
        "{refused:?}"
    );

    let status = actions.invoke("system.status", &[]).await.map_err(text)?;
    info!("{}", status.summary);
    check!(status.summary.starts_with("Läuft seit"), "{status:?}");
    erase(&consent, &actions, id).await?;
    let log = actions.audit(20).await.map_err(text)?;
    check!(
        log.iter()
            .any(|entry| !entry.allowed && entry.holder == "Test"),
        "{log:?}"
    );
    check!(
        log.iter()
            .any(|entry| entry.undone && entry.action == "object.rename")
    );
    Ok(())
}

async fn run(intent: &intent::Client, goal: &str) -> Outcome<intent::Result> {
    let plans = match intent.interpret(goal, None).await {
        Ok(plans) => plans,
        Err(error) => {
            let advice = intent.advise(goal, None).await.map_err(text)?;
            return Err(format!("{goal}: {error}: {}", advice.reason));
        }
    };
    let plan = plans.first().ok_or("no plan")?;
    let result = intent.execute(plan.id).await.map_err(text)?;
    check!(result.failed.is_none(), "{goal}: {result:?}");
    Ok(result)
}

/// A goal with several steps, one undo for all of them.
pub async fn goals(startup: &Startup) -> Outcome {
    let intent = startup.connect::<Intent>("intent").await.map_err(text)?;
    let consent = startup.connect::<Consent>("consent").await.map_err(text)?;
    let actions = startup.connect::<Actions>("actions").await.map_err(text)?;
    let store = startup
        .connect::<ObjectStore>("objects")
        .await
        .map_err(text)?;
    let goal = "Erstelle eine Notiz Zitronen und lege sie in die Sammlung Testkorb";
    let start = Instant::now();
    let result = run(&intent, goal).await?;
    info!(
        "bench goal with three steps {} us",
        start.elapsed().as_micros()
    );
    check!(result.completed == 3, "{result:?}");
    let note = named(&store, "Zitronen").await?.ok_or("no note")?;
    let basket = named(&store, "Testkorb").await?.ok_or("no collection")?;
    let relations = store.relations(note.id).await.map_err(text)?;
    check!(
        relations.iter().any(|r| r.source == basket.id),
        "{relations:?}"
    );
    intent.undo(result.undo).await.map_err(text)?;
    check!(named(&store, "Zitronen").await?.is_none());
    check!(named(&store, "Testkorb").await?.is_none());

    let mut times = Vec::new();
    for text_so_far in ["e", "er", "erstelle", "erstelle no", "öffne zit", "benenne"] {
        let start = Instant::now();
        intent.suggest(text_so_far, None).await.map_err(text)?;
        times.push(start.elapsed().as_micros());
    }
    let slowest = times.into_iter().max().unwrap_or(0);
    info!("bench suggestions while typing {slowest} us");
    let sum = run(&intent, "Was ist 6 mal 7?").await?;
    check!(sum.value == word("42"), "{sum:?}");
    let error = intent.interpret("Wie wird das Wetter?", None).await;
    check!(
        matches!(error, Err(CallError::Service(IntentError::NotUnderstood))),
        "{error:?}"
    );
    // What undo has moved to Recovery goes away for good.
    for id in [note.id, basket.id] {
        erase(&consent, &actions, id).await?;
    }
    Ok(())
}

/// The services end one after the other; nothing that was done is lost.
pub async fn services_end(startup: &Startup, control: &components::Client) -> Outcome {
    let actions = startup.service::<Actions>("actions");
    let intent = startup.service::<Intent>("intent");
    let settings = startup.service::<Settings>("settings");
    let store = startup
        .connect::<ObjectStore>("objects")
        .await
        .map_err(text)?;
    let client = intent.available().await.map_err(text)?;
    let made = run(&client, "Erstelle eine Notiz Ausdauer").await?;
    check!(made.undo != 0);
    // The log is written half a second later at most, or when asked to end.
    control.restart("actions").await.map_err(text)?;
    control.terminate("settings").await.map_err(text)?;
    control.terminate("intent").await.map_err(text)?;
    let theme = settings.available().await.map_err(text)?;
    check!(theme.get("appearance.theme").await == Ok(word("dark")));
    let client = actions.available().await.map_err(text)?;
    let start = Instant::now();
    loop {
        // The log is read after the start.
        let log = client.audit(50).await.map_err(text)?;
        if log.iter().any(|entry| entry.summary.contains("Ausdauer")) {
            break;
        }
        check!(start.elapsed() < PATIENCE, "{log:?}");
        synordel_rt::time::sleep(Duration::from_millis(5)).await;
    }
    let client = intent.available().await.map_err(text)?;
    run(&client, "Mach die letzte Aktion rückgängig").await?;
    check!(named(&store, "Ausdauer").await?.is_none());
    Ok(())
}
