//! Checks, mandates, consent, the audit log and other providers.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use common::*;
use synordel_action_kit::{Call, Describe, Done, Failure, Provider, object, offer};
use synordel_contracts::actions::{
    ActionDescriptor, ActionError, Actions, Consent, Effect, Mandate, Parameter, consent,
};
use synordel_contracts::common::{Origin, Value, ValueType};
use synordel_i18n::{Language, Locale};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Builder;
use synordel_rt::{Startup, time};

#[test]
fn arguments_are_checked() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "A", "").await;
        let object = ("object", Value::Object(id));
        let bad = [
            ("object.rename", vec![object.clone()]),
            ("object.rename", vec![("name", text("x"))]),
            (
                "object.rename",
                vec![object.clone(), ("name", Value::Int(1))],
            ),
            (
                "object.rename",
                vec![object.clone(), ("name", text("x")), ("extra", text("x"))],
            ),
            (
                "object.rename",
                vec![object.clone(), object.clone(), ("name", text("x"))],
            ),
            (
                "object.rename",
                vec![("object", list(&[id])), ("name", text("x"))],
            ),
            ("object.discard", vec![("object", Value::List(vec![]))]),
            (
                "object.discard",
                vec![("object", Value::List(vec![text("A")]))],
            ),
            ("system.theme", vec![("theme", text("pink"))]),
            ("system.scale", vec![("scale", Value::Int(110))]),
            ("component.open", vec![("component", text("init"))]),
        ];
        for (action, all) in bad {
            let (error, reason) = refused(&user, action, &all).await;
            assert_eq!(error, ActionError::BadArguments, "{action} {all:?}");
            assert!(reason.ends_with('.'), "{reason}");
        }
        assert_eq!(
            refused(&user, "object.fly", &[]).await.0,
            ActionError::UnknownAction
        );
        assert_eq!(
            refused(&user, "nonsense", &[]).await.0,
            ActionError::UnknownAction
        );
        assert_eq!(system.store.info(id).await.unwrap().name, "A");
    });
}

#[test]
fn system_actions() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let settings = system
            .settings
            .connect::<synordel_contracts::settings::Settings>()
            .unwrap();
        let theme = run(&user, "system.theme", &[("theme", text("light"))]).await;
        assert_eq!(theme.summary, "Design: Hell");
        assert_eq!(settings.get("appearance.theme").await, Ok(text("light")));
        user.undo(theme.undo).await.unwrap();
        assert_eq!(settings.get("appearance.theme").await, Ok(text("dark")));
        let scale = run(&user, "system.scale", &[("scale", Value::Int(150))]).await;
        settings
            .set("appearance.scale", &Value::Int(200))
            .await
            .unwrap();
        assert!(user.undo(scale.undo).await.is_err());
        // One step, and nothing beyond the last one.
        let step = async |step| {
            run(&user, "system.scale", &[("scale", Value::Int(step))]).await;
            settings.get("appearance.scale").await.unwrap()
        };
        assert_eq!(step(-1).await, Value::Int(175));
        assert_eq!(step(1).await, Value::Int(200));
        assert_eq!(step(1).await, Value::Int(225));
        settings
            .set("appearance.scale", &Value::Int(100))
            .await
            .unwrap();
        assert_eq!(step(-1).await, Value::Int(100));
        settings
            .set("appearance.scale", &Value::Int(200))
            .await
            .unwrap();
        assert_eq!(settings.get("appearance.scale").await, Ok(Value::Int(200)));

        run(&user, "component.open", &[("component", text("viewer"))]).await;
        let running = run(&user, "component.open", &[("component", text("console"))]).await;
        assert_eq!(running.summary, "„Konsole“ läuft schon.");
        let id = system.store.add("text/note", "A", "").await;
        let picture = system.store.add("image/png", "P", "").await;
        let sound = system.store.add("audio/wav", "S", "").await;
        run(&user, "object.open", &[("object", Value::Object(id))]).await;
        run(&user, "object.open", &[("object", Value::Object(picture))]).await;
        let (_, reason) = refused(&user, "object.open", &[("object", Value::Object(sound))]).await;
        assert_eq!(reason, "Keine Anwendung öffnet „S“.");
        assert_eq!(
            system.manager.take(),
            [
                "launch viewer",
                "launch console",
                "launch note object",
                "launch viewer object"
            ]
        );

        for (action, all, call) in [
            ("system.restart", vec![], "shutdown true"),
            ("system.shutdown", vec![], "shutdown false"),
            (
                "component.restart",
                vec![("component", text("storage"))],
                "restart storage",
            ),
        ] {
            assert_eq!(
                refused(&user, action, &all).await.0,
                ActionError::NeedsConsent
            );
            assert!(system.manager.take().is_empty());
            let all = arguments(&all);
            let token = consent.grant(action, &all).await.unwrap();
            user.invoke_with_consent(action, &all, token).await.unwrap();
            assert_eq!(system.manager.take(), [call]);
        }

        let status = run(&user, "system.status", &[])
            .await
            .summary
            .replace('\u{a0}', " ");
        assert!(
            status.starts_with("Läuft seit 1 min 30 s, 2,0 GiB von 4,0 GiB Arbeitsspeicher frei"),
            "{status}"
        );
        assert!(status.ends_with("alle Komponenten in Ordnung."), "{status}");
        let time = run(&user, "system.time", &[]).await;
        assert!(time.summary.ends_with(" Uhr"));
        assert!(matches!(&time.value, Value::Text(time) if time.contains(':')));
        let date = run(&user, "system.time", &[("about", text("date"))]).await;
        assert!(matches!(&date.value, Value::Text(date) if date.contains(", ")));
        let free = run(&user, "system.status", &[("about", text("memory"))]).await;
        assert!(matches!(&free.value, Value::Text(free) if free.starts_with("2,0")));
        let sum = run(&user, "system.calculate", &[("expression", text("3 * 14"))]).await;
        assert_eq!(
            (sum.value, sum.summary.as_str()),
            (text("42"), "3 * 14 = 42")
        );
        assert_eq!(
            refused(&user, "system.calculate", &[("expression", text("Rom"))])
                .await
                .0,
            ActionError::Failed
        );
    });
}

#[test]
fn delegates_stay_within_their_mandate() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let inside = system.store.add("text/note", "Innen", "Rom").await;
        let outside = system.store.add("text/note", "Außen", "Rom").await;
        let project = system.store.add("system/collection", "Projekt", "").await;
        system.store.contain(project, inside).await;
        let given = Mandate {
            scope: Some(project),
            ..mandate(&["object.*", "collection.add"], Effect::Reversible)
        };
        let result = user.delegate(&given).await.unwrap();
        let agent = result.actions.into_client();
        let on = |id| ("object", Value::Object(id));

        run(
            &agent,
            "object.rename",
            &[on(inside), ("name", text("Neu"))],
        )
        .await;
        let version = system.store.info(inside).await.unwrap();
        assert_eq!(version.name, "Neu");
        let (error, reason) =
            refused(&agent, "object.rename", &[on(outside), ("name", text("x"))]).await;
        assert_eq!(error, ActionError::Denied);
        assert_eq!(
            reason,
            "„Agent“ darf nur mit Objekten aus „Projekt“ arbeiten.".replace("„Agent“", "Agent")
        );
        // Also inside of a list, also the collection itself.
        let mixed = [("object", list(&[inside, outside]))];
        assert_eq!(
            refused(&agent, "object.discard", &mixed).await.0,
            ActionError::Denied
        );
        assert_eq!(
            refused(&agent, "object.discard", &[on(project)]).await.0,
            ActionError::Denied
        );
        assert_eq!(
            refused(
                &agent,
                "collection.add",
                &[on(outside), ("collection", Value::Object(project))]
            )
            .await
            .0,
            ActionError::Denied
        );
        // It sees only what is there, and what it makes is there.
        let found = run(&agent, "object.find", &[("text", text("Rom"))]).await;
        assert_eq!(found.value, list(&[inside]));
        let made = made(&run(&agent, "object.create_note", &[("name", text("Bericht"))]).await);
        assert!(system.store.members(project).await.contains(&made));
        assert_eq!(system.store.history(made).await[0].origin, Origin::Agent);
        // Other actions, stronger effects.
        assert_eq!(
            refused(&agent, "system.theme", &[("theme", text("light"))])
                .await
                .0,
            ActionError::Denied
        );
        assert_eq!(
            refused(&agent, "object.erase", &[on(inside)]).await.0,
            ActionError::Denied
        );
        let list = agent.list().await.unwrap();
        assert!(
            list.iter()
                .all(|action| action.effect != Effect::Irreversible)
        );
        assert!(list.iter().any(|action| action.id == "object.rename"));
        assert!(!list.iter().any(|action| action.id.starts_with("system.")));
        // It can neither widen its mandate nor offer actions.
        for wider in [
            mandate(&["*"], Effect::Reversible),
            mandate(&["object.*"], Effect::Irreversible),
            mandate(&["system.theme"], Effect::Observe),
        ] {
            assert_eq!(
                agent.delegate(&wider).await.unwrap_err().service(),
                Some(ActionError::Denied)
            );
        }
        // A delegate of the delegate without a scope is still in the scope.
        let below = agent
            .delegate(&mandate(&["object.*"], Effect::Reversible))
            .await
            .unwrap();
        let below = below.actions.into_client();
        assert_eq!(
            refused(&below, "object.discard", &[on(outside)]).await.0,
            ActionError::Denied
        );
        run(
            &below,
            "object.rename",
            &[on(inside), ("name", text("Tief"))],
        )
        .await;

        // Taking the first one back ends both at once.
        user.revoke(result.lease).await.unwrap();
        for client in [&agent, &below] {
            let (error, reason) = refused(client, "object.find", &[]).await;
            assert_eq!(error, ActionError::Expired);
            assert_eq!(reason, "Der Auftrag von Agent wurde zurückgenommen.");
            assert!(
                client
                    .delegate(&mandate(&["object.find"], Effect::Observe))
                    .await
                    .is_err()
            );
        }
        assert!(user.revoke(result.lease).await.is_err());
        assert_eq!(system.store.info(outside).await.unwrap().name, "Außen");
    });
}

/// An object can be in several places; a mandate for one of them does not
/// reach the others.
#[test]
fn moving_and_copying_stay_in_the_scope() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let note = system.store.add("text/note", "N", "").await;
        let project = system.store.add("system/collection", "Projekt", "").await;
        let part = system.store.add("system/collection", "Teil", "").await;
        let goal = system.store.add("system/collection", "Ziel", "").await;
        let taxes = system.store.add("system/collection", "Steuer", "").await;
        let context = system.store.add("system/context", "Zuhause", "").await;
        for inner in [note, part, goal] {
            system.store.contain(project, inner).await;
        }
        for place in [part, taxes, context] {
            system.store.contain(place, note).await;
        }
        let given = Mandate {
            scope: Some(project),
            ..mandate(&["object.*", "collection.*"], Effect::Reversible)
        };
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        let object = ("object", Value::Object(note));

        let copy = made(&run(&agent, "object.duplicate", std::slice::from_ref(&object)).await);
        for (place, inside) in [
            (project, true),
            (part, true),
            (taxes, false),
            (context, false),
        ] {
            let members = system.store.members(place).await;
            assert_eq!(members.contains(&copy), inside, "{place:?}");
        }
        let to = ("collection", Value::Object(goal));
        run(&agent, "collection.move", &[object.clone(), to.clone()]).await;
        for (place, inside) in [(goal, true), (part, false), (taxes, true), (context, true)] {
            let members = system.store.members(place).await;
            assert_eq!(members.contains(&note), inside, "{place:?}");
        }
        // Naming one outside is refused.
        let from = ("from", Value::Object(taxes));
        let call = [object, to, from];
        assert_eq!(
            refused(&agent, "collection.move", &call).await.0,
            ActionError::Denied
        );
    });
}

#[test]
fn mandates_end_by_themselves() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let given = Mandate {
            budget: 2,
            ..mandate(&["object.*"], Effect::Observe)
        };
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        // What is refused costs nothing.
        assert_eq!(
            refused(&agent, "object.create_note", &[]).await.0,
            ActionError::Denied
        );
        run(&agent, "object.find", &[]).await;
        run(&agent, "object.find", &[]).await;
        let (error, reason) = refused(&agent, "object.find", &[]).await;
        assert_eq!(
            (error, reason.as_str()),
            (
                ActionError::Expired,
                "Agent hat alle erlaubten Schritte verbraucht."
            )
        );

        let soon = time::Instant::now() + Duration::from_millis(30);
        let given = Mandate {
            expires: soon.0,
            ..mandate(&["object.*"], Effect::Observe)
        };
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        time::sleep(Duration::from_millis(40)).await;
        assert_eq!(
            refused(&agent, "object.find", &[]).await.0,
            ActionError::Expired
        );

        // With the client that gave it.
        let shell = system.user();
        let agent = shell
            .delegate(&mandate(&["object.*"], Effect::Observe))
            .await
            .unwrap();
        let agent = agent.actions.into_client();
        run(&agent, "object.find", &[]).await;
        drop(shell);
        time::sleep(Duration::from_millis(5)).await;
        assert_eq!(
            refused(&agent, "object.find", &[]).await.0,
            ActionError::Expired
        );
    });
}

#[test]
fn applications_have_no_rights_of_their_own() {
    block_on(async {
        let system = Desk::start().await;
        let id = system.store.add("text/note", "A", "").await;
        let app = system.connect::<Actions>("note");
        assert_eq!(
            refused(&app, "object.discard", &[("object", Value::Object(id))])
                .await
                .0,
            ActionError::Denied
        );
        assert_eq!(
            refused(&app, "object.find", &[]).await.0,
            ActionError::Denied
        );
        assert_eq!(
            refused(&app, "system.shutdown", &[]).await.0,
            ActionError::Denied
        );
        run(&app, "system.time", &[]).await;
        // Consent is the shell's, whatever the manifest says.
        let consent = system.connect::<Consent>("note");
        assert!(consent.grant("system.shutdown", &[]).await.is_err());
        assert!(system.manager.take().is_empty());
        // The user sees the attempts.
        let entries = log(&system.user()).await;
        assert_eq!(entries.len(), 3);
        assert!(
            entries
                .iter()
                .all(|entry| !entry.allowed && entry.holder == "note")
        );
    });
}

#[test]
fn agents_ask_for_consent() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let mut events = consent.events();
        let id = system.store.add("text/note", "A", "").await;
        let given = mandate(&["object.*"], Effect::Irreversible);
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        let erase = [("object", Value::Object(id))];
        for _ in 0..2 {
            assert_eq!(
                refused(&agent, "object.erase", &erase).await.0,
                ActionError::NeedsConsent
            );
        }
        let Some(consent::Event::Requested { request }) = events.next().await else {
            panic!();
        };
        assert_eq!(
            (request.holder.as_str(), request.preview.as_str()),
            ("Agent", "„A“ endgültig löschen")
        );
        // Asked twice, open once.
        assert_eq!(
            consent.requests().await.unwrap(),
            std::slice::from_ref(&request)
        );
        consent.answer(request.id, false).await.unwrap();
        assert!(consent.answer(request.id, true).await.is_err());
        assert_eq!(
            refused(&agent, "object.erase", &erase).await.0,
            ActionError::NeedsConsent
        );
        let request = consent.requests().await.unwrap().remove(0);
        consent.answer(request.id, true).await.unwrap();
        // Not for another call, and not for the user's own connection.
        let other = system.store.add("text/note", "B", "").await;
        assert_eq!(
            refused(&agent, "object.erase", &[("object", Value::Object(other))])
                .await
                .0,
            ActionError::NeedsConsent
        );
        assert_eq!(
            refused(&user, "object.erase", &erase).await.0,
            ActionError::NeedsConsent
        );
        run(&agent, "object.erase", &erase).await;
        assert!(system.store.info(id).await.is_none());
        assert!(system.store.info(other).await.is_some());

        // The console is the user, but only the shell can ask.
        let console = system.connect::<Actions>("console");
        let erase = [("object", Value::Object(other))];
        let refusal = refused(&console, "object.erase", &erase).await;
        assert_eq!(refusal.0, ActionError::NeedsConsent);
        let requests = consent.requests().await.unwrap();
        let request = requests.iter().find(|r| r.holder == "console").unwrap();
        consent.answer(request.id, true).await.unwrap();
        run(&console, "object.erase", &erase).await;
        assert!(system.store.info(other).await.is_none());
    });
}

/// The question tells objects of one name apart and lists what it does not
/// name. The caller learns nothing about the others.
#[test]
fn the_question_tells_twins_apart() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let one = system.store.add("text/note", "Rom", "").await;
        system.store.add("text/note", "Rom", "").await;
        let given = mandate(&["object.*"], Effect::Irreversible);
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        let erase = [("object", Value::Object(one))];
        let refusal = refused(&agent, "object.erase", &erase).await;
        assert!(!refusal.1.contains("von 2"), "{refusal:?}");
        let request = consent.requests().await.unwrap().remove(0);
        assert!(
            request.preview.contains("„Rom“ (geändert"),
            "{}",
            request.preview
        );
        assert!(
            request.preview.contains("von 2 nach Erstellung"),
            "{}",
            request.preview
        );

        let mut ids = Vec::new();
        for name in ["A", "B", "C", "D"] {
            ids.push(system.store.add("text/note", name, "").await);
        }
        let all = [("object", list(&ids))];
        refused(&agent, "object.erase", &all).await;
        let requests = consent.requests().await.unwrap();
        let request = requests.last().unwrap();
        let lines = consent.items(request.id).await.unwrap();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert!(lines[3].starts_with("„D“ (geändert"), "{lines:?}");
        assert!(consent.items(request.id + 1).await.is_err());
    });
}

#[test]
fn the_log_is_kept_and_bounded() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "Start", "").await;
        let object = ("object", Value::Object(id));
        let renamed = run(
            &user,
            "object.rename",
            &[object.clone(), ("name", text("Ende"))],
        )
        .await;
        let agent = user
            .delegate(&mandate(&["object.find"], Effect::Observe))
            .await
            .unwrap();
        let agent = agent.actions.into_client();
        run(&agent, "object.find", &[]).await;
        // The user looking for something is not recorded.
        run(&user, "object.find", &[]).await;
        let entries = log(&user).await;
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].holder.as_str(), entries[0].undo), ("Agent", 0));
        assert_eq!(
            (entries[1].action.as_str(), entries[1].undo),
            ("object.rename", renamed.undo)
        );
        // The agent only sees its own.
        assert_eq!(log(&agent).await.len(), 1);
        assert!(agent.undo(renamed.undo).await.is_err());

        // Everything is there after a restart, and undo works.
        assert_eq!(system.actions.terminate().await, 0);
        assert_eq!(system.store.all("system/audit").await.len(), 1);
        let system = Desk::with(system.store.clone()).await;
        let user = system.user();
        for _ in 0..200 {
            if !log(&user).await.is_empty() {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(log(&user).await, entries);
        user.undo(renamed.undo).await.unwrap();
        assert_eq!(system.store.info(id).await.unwrap().name, "Start");
        assert!(log(&user).await.iter().any(|entry| entry.undone));

        // The log cannot be changed through actions.
        let audit = system.store.all("system/audit").await[0].id;
        assert_eq!(
            refused(&user, "object.discard", &[("object", Value::Object(audit))])
                .await
                .0,
            ActionError::BadArguments
        );

        // Many entries: old objects are erased.
        for number in 0..1300 {
            let name = text(&format!("N{number}"));
            run(&user, "object.rename", &[object.clone(), ("name", name)]).await;
        }
        assert_eq!(system.actions.terminate().await, 0);
        let kept = system.store.all("system/audit").await;
        assert!(kept.len() <= 16, "{}", kept.len());
        assert!(!kept.iter().any(|object| object.id == audit));
        let versions: u32 = kept.iter().map(|object| object.versions).sum();
        assert!(versions < 200, "{versions}");
    });
}

struct Export {
    undone: Rc<RefCell<Vec<u64>>>,
}

impl Provider for Export {
    fn describe(&self, locale: Locale) -> Vec<ActionDescriptor> {
        let label = match locale.language {
            Language::German => "Exportieren",
            Language::English => "Export",
        };
        vec![
            Describe::new("note.export", label, Effect::Reversible)
                .sentence("{object} → Text")
                .parameter(object("object", "Notiz", &["text/note"]))
                .returns(ValueType::Text)
                .build(),
            Describe::new("note.count", label, Effect::Observe).build(),
            Describe::new("note.close", label, Effect::Reversible)
                .parameter(Parameter {
                    required: false,
                    ..object("object", "Notiz", &["text/note"])
                })
                .build(),
        ]
    }

    async fn invoke(&self, call: Call) -> Result<Done, Failure> {
        match call.action.as_str() {
            "note.close" => Ok(Done::new("Geschlossen.")),
            "note.export" => Ok(Done::new("Exportiert.").value(text(&call.author)).undo(7)),
            _ => Err(Failure::failed("Kein Papier.")),
        }
    }

    async fn undo(&self, token: u64, _: Locale) -> Result<String, Failure> {
        self.undone.borrow_mut().push(token);
        Ok("Zurück.".into())
    }
}

#[test]
fn providers_come_and_go() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let mut events = user.events();
        let ids = async || -> Vec<String> {
            let all = user.list().await.unwrap();
            all.into_iter()
                .filter(|a| a.id.starts_with("note."))
                .map(|a| a.id)
                .collect()
        };
        assert!(ids().await.is_empty());
        let undone = Rc::new(RefCell::new(Vec::new()));
        let shared = undone.clone();
        let application = Builder::new()
            .service::<Actions>("actions", &system.actions)
            .spawn("note", move |startup: Startup| async move {
                let _offer = offer(&startup, "actions", Export { undone: shared });
                startup.ready();
                startup.terminating().await;
            });
        assert!(events.next().await.is_some());
        assert_eq!(ids().await, ["note.export", "note.count", "note.close"]);

        let id = system.store.add("text/note", "A", "").await;
        let call = [("object", Value::Object(id))];
        let preview = user
            .preview("note.export", &arguments(&call))
            .await
            .unwrap();
        assert_eq!(preview, "„A“ → Text");
        let done = run(&user, "note.export", &call).await;
        assert_eq!(done.value, text("shell"));
        user.undo(done.undo).await.unwrap();
        assert_eq!(*undone.borrow(), [7]);
        assert_eq!(
            refused(&user, "note.count", &[]).await,
            (ActionError::Failed, "Kein Papier.".into())
        );
        let picture = system.store.add("image/png", "P", "").await;
        assert_eq!(
            refused(&user, "note.export", &[("object", Value::Object(picture))])
                .await
                .0,
            ActionError::BadArguments
        );

        // The application would take the note in front, which nobody has
        // allowed a mandate with a scope.
        let project = system.store.add("system/collection", "Projekt", "").await;
        system.store.contain(project, id).await;
        let given = Mandate {
            scope: Some(project),
            ..mandate(&["*"], Effect::Reversible)
        };
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        let (error, reason) = refused(&agent, "note.close", &[]).await;
        assert_eq!(error, ActionError::Denied);
        assert!(reason.contains("„Projekt“"), "{reason}");
        run(&agent, "note.close", &call).await;
        run(&user, "note.close", &[]).await;

        // Labels follow the language of the system.
        run(&user, "system.language", &[("language", text("en-US"))]).await;
        let mut label = String::new();
        for _ in 0..100 {
            let all = user.list().await.unwrap();
            label = all
                .iter()
                .find(|a| a.id == "note.export")
                .unwrap()
                .label
                .clone();
            if label == "Export" {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(label, "Export");

        // Nobody takes an action of the system or of somebody else.
        for (component, id) in [
            ("other", "object.rename"),
            ("other", "note.export"),
            ("other", "Bad.Name"),
            ("other", "x"),
        ] {
            let client = system.connect::<Actions>(component);
            let (provider, _end) = synordel_contracts::pair().unwrap();
            let action = Describe::new(id, "x", Effect::Observe).build();
            assert!(client.register(provider, &[action]).await.is_err(), "{id}");
        }

        let last = run(&user, "note.export", &call).await;
        application.terminate().await;
        for _ in 0..100 {
            if ids().await.is_empty() {
                break;
            }
            time::sleep(Duration::from_millis(5)).await;
        }
        assert!(ids().await.is_empty());
        assert_eq!(
            refused(&user, "note.export", &call).await.0,
            ActionError::UnknownAction
        );
        assert_eq!(
            user.undo(last.undo).await.unwrap_err().service(),
            Some(ActionError::Expired)
        );
    });
}

#[test]
fn everything_is_described_in_both_languages() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let german = user.list().await.unwrap();
        user.set_locale("en-US").unwrap();
        let english = user.list().await.unwrap();
        assert_eq!(german.len(), english.len());
        let (mut german_size, mut english_size) = (0, 0);
        for (de, en) in german.iter().zip(&english) {
            assert_eq!(de.id, en.id);
            for action in [de, en] {
                assert!(
                    !action.label.is_empty() && !action.description.is_empty(),
                    "{}",
                    action.id
                );
                assert!(
                    !action.sentence.is_empty() && !action.icon.is_empty(),
                    "{}",
                    action.id
                );
                for parameter in &action.parameters {
                    assert!(!parameter.label.is_empty(), "{}", action.id);
                    // Every sentence says what is required.
                    let slot = format!("{{{}}}", parameter.name);
                    assert!(
                        !parameter.required || action.sentence.contains(&slot),
                        "{}: {slot}",
                        action.id
                    );
                }
            }
            assert_ne!(de.description, en.description, "{}", de.id);
            german_size += synordel_rt::idl::wire::to_bytes(de.clone()).unwrap().len();
            english_size += synordel_rt::idl::wire::to_bytes(en.clone()).unwrap().len();
        }
        // The list goes through one message of 64 KiB, with room for what
        // components register.
        let size = german_size.max(english_size);
        println!("{} actions, {size} bytes", german.len());
        assert!(size < 48 << 10, "{size}");
    });
}
