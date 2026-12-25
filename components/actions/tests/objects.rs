//! Actions on objects: effect, summary and undo of each.

mod common;

use std::time::Duration;

use common::*;
use synordel_contracts::actions::{ActionError, Actions, Effect};
use synordel_contracts::common::{ObjectId, Origin, Value};
use synordel_contracts::settings::Settings;
use synordel_rt::exec::{self, block_on};
use synordel_rt::time;

#[test]
fn notes_and_collections() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let note = run(
            &user,
            "object.create_note",
            &[("name", text("Einkauf")), ("text", text("Milch"))],
        )
        .await;
        assert_eq!(note.summary, "Notiz „Einkauf“ erstellt.");
        let id = made(&note);
        let info = system.store.info(id).await.unwrap();
        assert_eq!(
            (info.kind.as_str(), info.name.as_str()),
            ("text/note", "Einkauf")
        );
        assert_eq!(system.store.text(id).await, "Milch");
        let version = &system.store.history(id).await[0];
        assert_eq!(
            (version.origin, version.author.as_str()),
            (Origin::User, "shell")
        );
        assert_eq!(version.message, note.summary);

        // Without a name the text gives one.
        let other = run(
            &user,
            "object.create_note",
            &[("text", text("Reifen wechseln\nbald"))],
        )
        .await;
        assert_eq!(other.summary, "Notiz „Reifen wechseln“ erstellt.");
        let empty = run(&user, "object.create_note", &[]).await;
        assert_eq!(empty.summary, "Notiz „Neue Notiz“ erstellt.");

        let home = run(&user, "collection.create", &[("name", text("Zuhause"))]).await;
        let home = made(&home);
        let both = list(&[id, made(&other)]);
        let added = run(
            &user,
            "collection.add",
            &[("object", both), ("collection", Value::Object(home))],
        )
        .await;
        assert_eq!(
            added.summary,
            "„Einkauf“ und „Reifen wechseln“ zu „Zuhause“ hinzugefügt."
        );
        assert_eq!(system.store.members(home).await.len(), 2);
        let again = run(
            &user,
            "collection.add",
            &[
                ("object", Value::Object(id)),
                ("collection", Value::Object(home)),
            ],
        )
        .await;
        assert_eq!(again.summary, "„Einkauf“ ist schon in „Zuhause“.");
        assert_eq!(again.undo, 0);

        // Moving leaves the former collections, one undo brings all back.
        let archive = made(&run(&user, "collection.create", &[("name", text("Archiv"))]).await);
        let moved = run(
            &user,
            "collection.move",
            &[
                ("object", Value::Object(id)),
                ("collection", Value::Object(archive)),
            ],
        )
        .await;
        assert_eq!(system.store.members(archive).await, [id]);
        assert_eq!(system.store.members(home).await.len(), 1);
        user.undo(moved.undo).await.unwrap();
        assert!(system.store.members(archive).await.is_empty());
        assert_eq!(system.store.members(home).await.len(), 2);

        let removed = run(
            &user,
            "collection.remove",
            &[
                ("object", Value::Object(id)),
                ("collection", Value::Object(home)),
            ],
        )
        .await;
        assert_eq!(removed.summary, "„Einkauf“ aus „Zuhause“ entfernt.");
        assert_eq!(system.store.members(home).await.len(), 1);

        // A collection cannot be put into itself, not even around a corner.
        run(
            &user,
            "collection.add",
            &[
                ("object", Value::Object(archive)),
                ("collection", Value::Object(home)),
            ],
        )
        .await;
        for (inner, outer) in [(home, home), (home, archive)] {
            let call = [
                ("object", Value::Object(inner)),
                ("collection", Value::Object(outer)),
            ];
            assert_eq!(
                refused(&user, "collection.add", &call).await.0,
                ActionError::BadArguments
            );
        }
        let wrong = [
            ("object", Value::Object(id)),
            ("collection", Value::Object(made(&other))),
        ];
        let (error, reason) = refused(&user, "collection.add", &wrong).await;
        assert_eq!(error, ActionError::BadArguments);
        assert_eq!(
            reason,
            "„Reifen wechseln“ ist dafür die falsche Art von Objekt."
        );
    });
}

#[test]
fn renaming_tagging_and_properties() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "Einkauf", "").await;
        let object = ("object", Value::Object(id));
        let name = ("name", text(" Einkaufsliste "));
        let call = arguments(&[object.clone(), name.clone()]);
        let preview = user.preview("object.rename", &call).await.unwrap();
        assert_eq!(preview, "„Einkauf“ in „Einkaufsliste“ umbenennen");
        let renamed = run(&user, "object.rename", &[object.clone(), name]).await;
        assert_eq!(renamed.summary, "„Einkauf“ in „Einkaufsliste“ umbenannt.");
        assert_eq!(system.store.info(id).await.unwrap().name, "Einkaufsliste");
        let undone = user.undo(renamed.undo).await.unwrap();
        assert_eq!(
            undone,
            "Rückgängig gemacht: „Einkauf“ in „Einkaufsliste“ umbenannt."
        );
        assert_eq!(system.store.info(id).await.unwrap().name, "Einkauf");
        assert!(user.undo(renamed.undo).await.is_err());
        assert_eq!(
            user.reason().await.unwrap(),
            "Das ist schon rückgängig gemacht."
        );
        assert_eq!(
            refused(
                &user,
                "object.rename",
                &[object.clone(), ("name", text("  "))]
            )
            .await
            .0,
            ActionError::BadArguments
        );

        let tag = run(
            &user,
            "object.tag",
            &[object.clone(), ("tag", text("wichtig"))],
        )
        .await;
        assert_eq!(tag.summary, "„Einkauf“ hat jetzt das Schlagwort „wichtig“.");
        run(
            &user,
            "object.tag",
            &[object.clone(), ("tag", text("Haushalt"))],
        )
        .await;
        let same = run(
            &user,
            "object.tag",
            &[object.clone(), ("tag", text("WICHTIG"))],
        )
        .await;
        assert_eq!(same.undo, 0);
        let found = run(&user, "object.find", &[("tag", text("haushalt"))]).await;
        assert_eq!(found.value, list(&[id]));
        run(
            &user,
            "object.untag",
            &[object.clone(), ("tag", text("wichtig"))],
        )
        .await;
        let info = system.store.info(id).await.unwrap();
        assert_eq!(
            info.properties[0].value,
            Value::List(vec![text("Haushalt")])
        );
        run(
            &user,
            "object.untag",
            &[object.clone(), ("tag", text("Haushalt"))],
        )
        .await;
        assert!(system.store.info(id).await.unwrap().properties.is_empty());

        let value = ("value", Value::Int(3));
        run(
            &user,
            "object.set_property",
            &[object, ("property", text("rang")), value],
        )
        .await;
        assert_eq!(
            system.store.info(id).await.unwrap().properties[0].value,
            Value::Int(3)
        );
    });
}

#[test]
fn recovery_and_erasing() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let a = system.store.add("text/note", "A", "").await;
        let b = system.store.add("text/note", "B", "").await;
        let both = [("object", list(&[a, b]))];
        let gone = run(&user, "object.discard", &both).await;
        assert_eq!(
            gone.summary,
            "„A“ und „B“ in die Wiederherstellung verschoben."
        );
        assert!(system.store.info(a).await.unwrap().recovery);
        user.undo(gone.undo).await.unwrap();
        assert!(!system.store.info(b).await.unwrap().recovery);
        run(&user, "object.discard", &both).await;
        let back = run(&user, "object.recover", &[("object", Value::Object(b))]).await;
        assert_eq!(back.summary, "„B“ wiederhergestellt.");

        // Nothing destroys without consent.
        let (error, reason) = refused(&user, "object.erase", &both).await;
        assert_eq!(error, ActionError::NeedsConsent);
        assert!(
            reason.ends_with("„A“ und „B“ endgültig löschen"),
            "{reason}"
        );
        let call = arguments(&both);
        let token = consent.grant("object.erase", &call).await.unwrap();
        let other = arguments(&[("object", Value::Object(a))]);
        let result = user
            .invoke_with_consent("object.erase", &other, token)
            .await;
        assert_eq!(
            result.unwrap_err().service(),
            Some(ActionError::NeedsConsent)
        );
        // The wrong use has used it up.
        let result = user.invoke_with_consent("object.erase", &call, token).await;
        assert_eq!(
            result.unwrap_err().service(),
            Some(ActionError::NeedsConsent)
        );
        assert!(system.store.info(a).await.is_some());

        let token = consent.grant("object.erase", &call).await.unwrap();
        let done = user
            .invoke_with_consent("object.erase", &call, token)
            .await
            .unwrap();
        assert_eq!(
            (done.summary.as_str(), done.undo),
            ("„A“ und „B“ endgültig gelöscht.", 0)
        );
        assert!(system.store.info(a).await.is_none() && system.store.info(b).await.is_none());
        // Reversible actions need none.
        let rename = arguments(&[("object", Value::Object(a)), ("name", text("x"))]);
        assert!(consent.grant("object.rename", &rename).await.is_err());
        assert!(consent.grant("system.shutdown", &[]).await.is_ok());
    });
}

#[test]
fn copies_versions_and_branches() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "Plan", "eins").await;
        let home = system.store.add("system/collection", "Zuhause", "").await;
        system.store.contain(home, id).await;
        let object = ("object", Value::Object(id));

        let copy = run(&user, "object.duplicate", std::slice::from_ref(&object)).await;
        assert_eq!(copy.summary, "Kopie „Plan (Kopie)“ erstellt.");
        assert_eq!(system.store.text(made(&copy)).await, "eins");
        assert!(system.store.members(home).await.contains(&made(&copy)));
        let large = "Zeile\n".repeat(50_000);
        let big = system.store.add("text/note", "Lang", &large).await;
        let copy = run(
            &user,
            "object.duplicate",
            &[("object", Value::Object(big)), ("name", text("Kurz"))],
        )
        .await;
        assert_eq!(system.store.text(made(&copy)).await, large);
        user.undo(copy.undo).await.unwrap();
        assert!(system.store.info(made(&copy)).await.unwrap().recovery);

        let only = refused(
            &user,
            "object.restore_version",
            std::slice::from_ref(&object),
        )
        .await;
        assert_eq!(only.1, "„Plan“ hat keine frühere Version.");
        let access = synordel_contracts::storage::object_store::Access {
            read: true,
            write: true,
            delegate: false,
        };
        let opened = system
            .store
            .client()
            .open(id, access, "editor")
            .await
            .unwrap()
            .into_client();
        let first = opened.info().await.unwrap().head;
        let between = synordel_rt::time::unix_time();
        opened.commit(first, b"zwei", "").await.unwrap();
        let restored = run(
            &user,
            "object.restore_version",
            std::slice::from_ref(&object),
        )
        .await;
        assert_eq!(system.store.text(id).await, "eins");
        user.undo(restored.undo).await.unwrap();
        assert_eq!(system.store.text(id).await, "zwei");
        run(
            &user,
            "object.restore_version",
            &[object.clone(), ("at", Value::Time(between))],
        )
        .await;
        assert_eq!(system.store.text(id).await, "eins");
        let version = ("version", Value::Bytes(vec![7; 32]));
        assert_eq!(
            refused(&user, "object.restore_version", &[object.clone(), version])
                .await
                .0,
            ActionError::Failed
        );

        let branch = run(
            &user,
            "object.branch",
            &[object.clone(), ("name", text("Entwurf"))],
        )
        .await;
        assert_eq!(
            branch.summary,
            "Zweig „Entwurf“ von „Plan“ angelegt. Er ist jetzt aktiv."
        );
        assert_eq!(system.store.info(id).await.unwrap().branch, "Entwurf");
        assert_eq!(
            refused(
                &user,
                "object.branch",
                &[object.clone(), ("name", text("Entwurf"))]
            )
            .await
            .1,
            "Den Zweig „Entwurf“ gibt es schon."
        );
        run(
            &user,
            "object.switch_branch",
            &[object.clone(), ("name", text("MAIN"))],
        )
        .await;
        assert_eq!(system.store.info(id).await.unwrap().branch, "main");
        let (_, reason) = refused(
            &user,
            "object.switch_branch",
            &[object, ("name", text("x"))],
        )
        .await;
        assert_eq!(reason, "Den Zweig „x“ gibt es bei „Plan“ nicht.");
    });
}

#[test]
fn relations_search_and_snapshots() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let a = system.store.add("text/note", "Rom", "Kolosseum").await;
        let b = system.store.add("image/png", "Karte", "").await;
        let ends = [("object", Value::Object(a)), ("target", Value::Object(b))];
        let linked = run(&user, "object.relate", &ends).await;
        assert_eq!(linked.summary, "„Rom“ mit „Karte“ verbunden.");
        let relations = system.store.client().relations(b).await.unwrap();
        assert_eq!(
            (relations[0].source, relations[0].kind.as_str()),
            (a, "related")
        );
        // From either end.
        let ends = [("object", Value::Object(b)), ("target", Value::Object(a))];
        let cut = run(&user, "object.unrelate", &ends).await;
        assert_eq!(cut.summary, "Beziehung zwischen „Karte“ und „Rom“ gelöst.");
        assert_eq!(run(&user, "object.unrelate", &ends).await.undo, 0);
        let same = [("object", Value::Object(a)), ("target", Value::Object(a))];
        assert_eq!(
            refused(&user, "object.relate", &same).await.0,
            ActionError::BadArguments
        );

        for number in 0..120 {
            system
                .store
                .add("text/note", &format!("Nummer {number}"), "")
                .await;
        }
        let found = run(&user, "object.find", &[("text", text("kolosseum"))]).await;
        assert_eq!(
            (found.value, found.summary.as_str()),
            (list(&[a]), "1 Objekt gefunden.")
        );
        let count = |outcome: &synordel_contracts::actions::Outcome| match &outcome.value {
            Value::List(items) => items.len(),
            other => panic!("{other:?}"),
        };
        let notes = [("kind", text("text/note"))];
        assert_eq!(count(&run(&user, "object.find", &notes).await), 121);
        let few = [("kind", text("text/note")), ("limit", Value::Int(7))];
        assert_eq!(count(&run(&user, "object.find", &few).await), 7);
        let now = synordel_rt::time::unix_time();
        assert_eq!(
            count(&run(&user, "object.find", &[("from", Value::Time(now))]).await),
            0
        );
        assert_eq!(
            count(&run(&user, "object.find", &[("limit", Value::Int(-1))]).await),
            0
        );

        let taken = run(&user, "store.snapshot", &[("name", text("Vorher"))]).await;
        assert_eq!(
            system.store.client().snapshots().await.unwrap()[0].name,
            "Vorher"
        );
        user.undo(taken.undo).await.unwrap();
        assert!(system.store.client().snapshots().await.unwrap().is_empty());
        assert_eq!(
            run(&user, "store.verify", &[]).await.summary,
            "Alle Daten sind unversehrt."
        );
    });
}

#[test]
fn undo_does_not_overwrite_later_changes() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "A", "").await;
        let object = ("object", Value::Object(id));
        let first = run(
            &user,
            "object.rename",
            &[object.clone(), ("name", text("B"))],
        )
        .await;
        run(&user, "object.rename", &[object, ("name", text("C"))]).await;
        assert!(user.undo(first.undo).await.is_err());
        assert!(user.reason().await.unwrap().contains("inzwischen geändert"));
        assert_eq!(system.store.info(id).await.unwrap().name, "C");
        // One after the other works.
        run(&user, "system.undo", &[]).await;
        run(&user, "system.undo", &[]).await;
        assert_eq!(system.store.info(id).await.unwrap().name, "A");
        assert_eq!(
            refused(&user, "system.undo", &[]).await.1,
            "Es gibt nichts, was sich zurücknehmen lässt."
        );
    });
}

/// The desktop puts a closed context into Recovery, where the user empties
/// everything at once.
#[test]
fn a_closed_context_can_be_erased() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let note = system.store.add("text/note", "A", "").await;
        let context = system.store.add("system/context", "Reise", "").await;
        system.store.contain(context, note).await;
        run(&user, "object.discard", &[("object", Value::Object(note))]).await;
        let both = [("object", list(&[note, context]))];
        // One that is in use is not a thing to throw away.
        let (error, reason) = refused(&user, "object.erase", &both).await;
        assert_eq!(error, ActionError::BadArguments);
        assert!(reason.contains("„Reise“"), "{reason}");
        let store = system.store.client();
        store.set_recovery(context, true).await.unwrap();
        let both = arguments(&both);
        let token = consent.grant("object.erase", &both).await.unwrap();
        user.invoke_with_consent("object.erase", &both, token)
            .await
            .unwrap();
        for id in [note, context] {
            assert!(system.store.info(id).await.is_none());
        }
        // The configuration is not, wherever it is.
        let internal = system.store.add("system/configuration", "K", "").await;
        store.set_recovery(internal, true).await.unwrap();
        let (error, _) = refused(
            &user,
            "object.erase",
            &[("object", Value::Object(internal))],
        )
        .await;
        assert_eq!(error, ActionError::BadArguments);
    });
}

/// What is gone when erasing stops halfway is in the log, and the user learns
/// what is left.
#[test]
fn erasing_halfway_is_told_and_written_down() {
    block_on(async {
        let system = Desk::start().await;
        let (user, consent) = (system.user(), system.consent());
        let given = mandate(&["object.*"], Effect::Irreversible);
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        let store = system.store.client();
        // Something happens between the question and the answer.
        let erase = async |ids: &[ObjectId], meanwhile: ObjectId, gone: bool| {
            for id in ids {
                store.set_recovery(*id, true).await.unwrap();
            }
            let call = arguments(&[("object", list(ids))]);
            let answer = async {
                let request = loop {
                    if let Some(request) = consent.requests().await.unwrap().pop() {
                        break request;
                    }
                    time::sleep(Duration::from_millis(1)).await;
                };
                match gone {
                    true => store.erase(meanwhile).await.unwrap(),
                    false => store.set_recovery(meanwhile, false).await.unwrap(),
                }
                consent.answer(request.id, true).await.unwrap();
            };
            let call = agent.invoke_when_agreed("object.erase", &call);
            exec::join(call, answer).await.0
        };
        let new = async |name| system.store.add("text/note", name, "").await;

        let ids = [new("A").await, new("B").await, new("C").await];
        let done = erase(&ids, ids[1], true).await.unwrap();
        assert!(done.summary.ends_with(" endgültig gelöscht."), "{done:?}");
        assert!(system.store.info(ids[2]).await.is_none());
        assert_eq!(log(&user).await[0].summary, done.summary);

        let ids = [new("A").await, new("B").await, new("C").await];
        let done = erase(&ids, ids[1], false).await.unwrap();
        assert_eq!(
            done.summary,
            "„A“ endgültig gelöscht, aber „B“ und „C“ nicht. Der Objektspeicher lehnt das ab."
        );
        assert!(system.store.info(ids[0]).await.is_none());
        assert!(system.store.info(ids[2]).await.is_some());
        let entries = log(&user).await;
        assert_eq!(entries[0].summary, done.summary);
        assert!(entries[0].allowed && entries[0].undo == 0);

        // Nothing is gone: that is a failure like before.
        let ids = [new("A").await, new("B").await];
        assert!(erase(&ids, ids[0], false).await.is_err());
        assert!(system.store.info(ids[1]).await.is_some());
        assert_eq!(log(&user).await.len(), entries.len());
    });
}

/// `alles außer den Bildern nach Archiv` with `Archiv` in one of them.
#[test]
fn a_set_that_holds_the_target_changes_nothing() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let note = system.store.add("text/note", "Einkauf", "").await;
        let outer = system.store.add("system/collection", "Arbeit", "").await;
        let into = system.store.add("system/collection", "Archiv", "").await;
        let old = system.store.add("system/collection", "Alt", "").await;
        system.store.contain(outer, into).await;
        system.store.contain(old, note).await;
        let all = Value::List(vec![Value::Object(note), Value::Object(outer)]);
        for action in ["collection.move", "collection.add"] {
            let call = [("object", all.clone()), ("collection", Value::Object(into))];
            let (error, reason) = refused(&user, action, &call).await;
            assert_eq!(error, ActionError::BadArguments);
            assert_eq!(
                reason,
                "Damit läge „Archiv“ in sich selbst. Nichts wurde geändert."
            );
            assert_eq!(system.store.members(old).await, [note]);
            assert_eq!(system.store.members(outer).await, [into]);
            assert!(system.store.members(into).await.is_empty());
        }
    });
}

/// `Verschiebe die Notiz nach Archiv` says nothing about the desktop.
#[test]
fn moving_leaves_an_object_in_its_contexts() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let note = system.store.add("text/note", "Einkauf", "").await;
        let old = system.store.add("system/collection", "Alt", "").await;
        let new = system.store.add("system/collection", "Neu", "").await;
        let context = system.store.add("system/context", "Zuhause", "").await;
        for place in [old, context] {
            system.store.contain(place, note).await;
        }
        let to = |id| {
            [
                ("object", Value::Object(note)),
                ("collection", Value::Object(id)),
            ]
        };
        run(&user, "collection.move", &to(new)).await;
        assert!(system.store.members(old).await.is_empty());
        for place in [new, context] {
            assert_eq!(system.store.members(place).await, [note]);
        }
        let again = run(&user, "collection.move", &to(new)).await;
        assert_eq!(again.summary, "„Einkauf“ ist schon in „Neu“.");
        // A copy belongs where the original is, on the desktop, too.
        let copy = made(&run(&user, "object.duplicate", &to(new)[..1]).await);
        for place in [new, context] {
            assert!(system.store.members(place).await.contains(&copy));
        }
    });
}

/// A change made elsewhere is in the way of the newest action only.
#[test]
fn undo_goes_on_with_what_was_before() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let settings = system.settings.connect::<Settings>().unwrap();
        let id = system.store.add("text/note", "A", "").await;
        let object = ("object", Value::Object(id));
        run(
            &user,
            "object.rename",
            &[object.clone(), ("name", text("B"))],
        )
        .await;
        run(&user, "system.theme", &[("theme", text("light"))]).await;
        let set = async |theme: &str| settings.set("appearance.theme", &text(theme)).await;
        set("dark").await.unwrap();
        // A plan of the user comes over a connection of its own each time.
        let undo = async || {
            let given = mandate(&["system.undo"], Effect::Reversible);
            let plan = system.connect::<Actions>("intent");
            let plan = plan.delegate(&given).await.unwrap().actions.into_client();
            let result = plan.invoke("system.undo", &[]).await;
            result.map(|_| ()).map_err(|_| ())
        };
        assert!(undo().await.is_err());
        // A store that does not answer is no reason to pass something over.
        system.store.set_broken(true);
        assert!(undo().await.is_err());
        system.store.set_broken(false);
        undo().await.unwrap();
        assert_eq!(system.store.info(id).await.unwrap().name, "A");
        // From the beginning, once nothing is left.
        let (_, reason) = refused(&user, "system.undo", &[]).await;
        assert_eq!(reason, "Es gibt nichts, was sich zurücknehmen lässt.");
        set("light").await.unwrap();
        undo().await.unwrap();
        assert_eq!(settings.get("appearance.theme").await, Ok(text("dark")));

        // Whatever is done next comes first again.
        run(&user, "system.theme", &[("theme", text("light"))]).await;
        set("dark").await.unwrap();
        assert!(undo().await.is_err());
        // An agent that looks around in the meantime has done nothing.
        run(
            &user,
            "object.rename",
            &[object.clone(), ("name", text("D"))],
        )
        .await;
        run(&user, "system.theme", &[("theme", text("light"))]).await;
        set("dark").await.unwrap();
        assert!(undo().await.is_err());
        let given = mandate(&["object.find"], Effect::Observe);
        let agent = user.delegate(&given).await.unwrap().actions.into_client();
        run(&agent, "object.find", &[]).await;
        undo().await.unwrap();
        assert_eq!(system.store.info(id).await.unwrap().name, "A");
        run(&user, "object.rename", &[object, ("name", text("C"))]).await;
        undo().await.unwrap();
        assert_eq!(system.store.info(id).await.unwrap().name, "A");
        assert!(undo().await.is_err());
    });
}

#[test]
fn problems_of_the_store_are_told() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = system.store.add("text/note", "A", "").await;
        let missing = [("object", Value::Object(ObjectId { bytes: [9; 16] }))];
        assert_eq!(
            refused(&user, "object.discard", &missing).await,
            (ActionError::Failed, "Das Objekt gibt es nicht mehr.".into())
        );
        system.store.set_broken(true);
        let call = [("object", Value::Object(id))];
        assert_eq!(
            refused(&user, "object.discard", &call).await.1,
            "Der Objektspeicher ist gerade nicht erreichbar."
        );
        system.store.set_broken(false);
        // A restart of the store is not even noticed.
        system.store.restart();
        run(&user, "object.discard", &call).await;
    });
}
