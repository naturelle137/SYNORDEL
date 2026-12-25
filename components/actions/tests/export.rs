//! `exchange.export` against a store in memory and a folder as the driver
//! shows it, and the way back through `exchange.import`.

mod common;

use common::*;
use synordel_contracts::actions::actions::Client;
use synordel_contracts::actions::{ActionError, Effect};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::storage::{ObjectInfo, Query};
use synordel_rt::exec::block_on;

const EXPORT: &str = "exchange.export";
const IMPORT: &str = "exchange.import";

async fn note(user: &Client, name: &str, content: &str) -> ObjectId {
    let outcome = run(
        user,
        "object.create_note",
        &[("name", text(name)), ("text", text(content))],
    )
    .await;
    made(&outcome)
}

async fn collection(user: &Client, name: &str, members: &[ObjectId]) -> ObjectId {
    let outcome = run(user, "collection.create", &[("name", text(name))]).await;
    let id = made(&outcome);
    if !members.is_empty() {
        let into = ("collection", Value::Object(id));
        run(user, "collection.add", &[("object", list(members)), into]).await;
    }
    id
}

async fn export(user: &Client, all: &[ObjectId]) -> String {
    run(user, EXPORT, &[("object", list(all))]).await.summary
}

/// Objects of the user that are not in Recovery, by name.
async fn present(system: &Desk) -> Vec<ObjectInfo> {
    let store = system.store.client();
    let mut all = store.query(&Query::default()).await.unwrap();
    all.retain(|info| !info.recovery && info.kind != "system/audit");
    all.sort_by(|a, b| (&a.name, &a.kind).cmp(&(&b.name, &b.kind)));
    all
}

fn property<'a>(info: &'a ObjectInfo, name: &str) -> Option<&'a Value> {
    let found = info.properties.iter().find(|p| p.name == name);
    found.map(|p: &Property| &p.value)
}

/// Every relation between present objects, by names.
async fn relations(system: &Desk) -> Vec<String> {
    let all = present(system).await;
    let name = |id: ObjectId| all.iter().find(|i| i.id == id).map(|i| i.name.clone());
    let mut found = Vec::new();
    for info in &all {
        for relation in system.store.client().relations(info.id).await.unwrap() {
            if relation.source == info.id
                && let (Some(from), Some(to)) = (name(relation.source), name(relation.target))
            {
                found.push(format!("{from} {} {to}", relation.kind));
            }
        }
    }
    found.sort();
    found
}

#[test]
fn a_collection_comes_back_as_it_left() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let trip = note(&user, "Reiseplan", "# Köln\nDom\n").await;
        // The same content twice, and two notes of one name.
        let empty = note(&user, "Leer", "").await;
        let other = note(&user, "Auch leer", "").await;
        let twice = note(&user, "Reiseplan", "zweiter").await;
        let inner = collection(&user, "Fotos", &[empty]).await;
        let outer = collection(&user, "Urlaub", &[trip, other, twice, inner]).await;
        let tags = [("object", Value::Object(trip)), ("tag", text("Reise"))];
        run(&user, "object.tag", &tags).await;
        let link = [
            ("object", Value::Object(trip)),
            ("target", Value::Object(empty)),
        ];
        run(&user, "object.relate", &link).await;
        let before = present(&system).await;
        let related = relations(&system).await;

        let summary = export(&user, &[outer]).await;
        assert!(
            summary.starts_with("„Urlaub“ mit 4 Dateien nach Synordel-Austausch/Urlaub"),
            "{summary}"
        );
        assert_eq!(
            system.folder.paths(),
            [
                "Urlaub/Auch leer.md",
                "Urlaub/Fotos/Leer.md",
                "Urlaub/Reiseplan (2).md",
                "Urlaub/Reiseplan.md",
                "Urlaub/Urlaub.synordel.toml",
            ]
        );
        let first = system.folder.text("Urlaub/Reiseplan.md");
        let second = system.folder.text("Urlaub/Reiseplan (2).md");
        let mut both = [first, second];
        both.sort();
        assert_eq!(both, ["# Köln\nDom\n", "zweiter"]);
        let side = system.folder.text("Urlaub/Urlaub.synordel.toml");
        for part in [
            "name = \"Reiseplan\"",
            "tags = [\"Reise\"]",
            "kind = \"contains\"",
            "kind = \"text/note\"",
        ] {
            assert!(side.contains(part), "{part} in {side}");
        }

        // Once more: nothing to do, nothing to ask.
        assert_eq!(
            export(&user, &[outer]).await,
            "In Synordel-Austausch liegt das schon; es wurde nichts geschrieben."
        );
        // All that is there is not made again.
        run(&user, IMPORT, &[]).await;
        assert_eq!(present(&system).await.len(), before.len());

        let all: Vec<ObjectId> = before.iter().map(|info| info.id).collect();
        run(&user, "object.discard", &[("object", list(&all))]).await;
        let done = run(&user, IMPORT, &[]).await;
        assert!(
            done.summary.contains("2 Sammlungen angelegt."),
            "{}",
            done.summary
        );

        let after = present(&system).await;
        let row = |info: &ObjectInfo| {
            (
                info.name.clone(),
                info.kind.clone(),
                info.size,
                property(info, "tags").cloned(),
            )
        };
        assert_eq!(
            after.iter().map(row).collect::<Vec<_>>(),
            before.iter().map(row).collect::<Vec<_>>()
        );
        assert_eq!(relations(&system).await, related);

        // A third time changes nothing.
        run(&user, IMPORT, &[]).await;
        assert_eq!(present(&system).await.len(), before.len());
    });
}

#[test]
fn names_are_readable_and_valid_on_linux_and_windows() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let long = "ü".repeat(300);
        let names = [
            "a/b: c?",
            "CON",
            "com1.txt",
            "..versteckt.",
            "Punkt. ",
            "Gleich",
            "gleich",
            "x.synordel.toml",
            "readme.MD",
            long.as_str(),
        ];
        let mut all = Vec::new();
        for (index, name) in names.iter().enumerate() {
            all.push(note(&user, name, &index.to_string()).await);
        }
        export(&user, &all).await;
        let paths = system.folder.paths();
        let files: Vec<&String> = paths
            .iter()
            .filter(|p| !p.ends_with(".synordel.toml"))
            .collect();
        for expected in [
            "a-b- c-.md",
            "CON_.md",
            "com1_.txt",
            "versteckt.md",
            "Punkt.md",
            "x-synordel-toml.md",
            "readme.MD",
        ] {
            assert!(
                files.iter().any(|p| *p == expected),
                "{expected} in {files:?}"
            );
        }
        let same = files
            .iter()
            .filter(|p| p.to_lowercase().starts_with("gleich"));
        let same: Vec<_> = same.map(|p| p.to_lowercase()).collect();
        assert_eq!(same.len(), 2, "{same:?}");
        assert_ne!(same[0], same[1]);
        assert!(files.iter().all(|p| p.len() <= 190), "{files:?}");
        assert_eq!(files.len(), names.len());
    });
}

#[test]
fn nothing_is_replaced_without_a_question_that_names_the_file() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let id = note(&user, "Liste", "meine").await;
        system.folder.put("Liste.md", b"theirs");
        let call = arguments(&[("object", Value::Object(id))]);
        assert_eq!(
            user.effect(EXPORT, &call).await.unwrap(),
            Effect::Irreversible
        );
        let question = user.preview(EXPORT, &call).await.unwrap();
        assert_eq!(question, "„Liste.md“ in Synordel-Austausch überschreiben.");

        // Not without the user.
        let refusal = user.invoke(EXPORT, &call).await;
        assert_eq!(
            refusal.unwrap_err().service(),
            Some(ActionError::NeedsConsent)
        );
        assert_eq!(system.folder.text("Liste.md"), "theirs");
        assert_eq!(system.folder.paths(), ["Liste.md"]);

        let token = system.consent().grant(EXPORT, &call).await.unwrap();
        user.invoke_with_consent(EXPORT, &call, token)
            .await
            .unwrap();
        assert_eq!(system.folder.text("Liste.md"), "meine");

        // Now it is its own file: nothing to ask.
        assert_eq!(
            user.effect(EXPORT, &call).await.unwrap(),
            Effect::Reversible
        );
    });
}

#[test]
fn a_file_that_appears_after_the_question_stays() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let first = note(&user, "a", "1").await;
        let second = note(&user, "b", "2").await;
        system.folder.put("a.md", b"theirs");
        let call = arguments(&[("object", list(&[first, second]))]);
        let token = system.consent().grant(EXPORT, &call).await.unwrap();
        system.folder.put("b.md", b"new");
        let refusal = user.invoke_with_consent(EXPORT, &call, token).await;
        assert!(refusal.is_err());
        assert_eq!(system.folder.text("a.md"), "theirs");
        assert_eq!(system.folder.text("b.md"), "new");
    });
}

#[test]
fn a_full_or_read_only_folder_is_one_sentence_and_no_file() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let small = note(&user, "a", "klein").await;
        let large = note(&user, "b", &"x".repeat(50_000)).await;
        system.folder.room.set(Some(1000));
        let both = [("object", list(&[small, large]))];
        let (_, reason) = refused(&user, EXPORT, &both).await;
        assert_eq!(
            reason,
            "In Synordel-Austausch ist nicht genug Platz; es wurde nichts geschrieben."
        );
        assert!(system.folder.paths().is_empty());

        system.folder.room.set(None);
        system.folder.read_only.set(true);
        let (_, reason) = refused(&user, EXPORT, &both).await;
        assert_eq!(
            reason,
            "In Synordel-Austausch darf nicht geschrieben werden; es wurde nichts geschrieben."
        );
        assert!(system.folder.paths().is_empty());
    });
}

#[test]
fn without_a_folder_and_without_rights_nothing_happens() {
    block_on(async {
        let system = Desk::without_folder().await;
        let user = system.user();
        let id = note(&user, "a", "1").await;
        let (_, reason) = refused(&user, EXPORT, &[("object", Value::Object(id))]).await;
        assert_eq!(reason, "Es ist kein Austauschordner angeschlossen.");

        let system = Desk::start().await;
        let user = system.user();
        let id = note(&user, "a", "1").await;
        system.folder.put("a.md", b"theirs");
        let lease = user.delegate(&mandate(&[EXPORT], Effect::Reversible)).await;
        let agent = lease.unwrap().actions.into_client();
        let (error, _) = refused(&agent, EXPORT, &[("object", Value::Object(id))]).await;
        assert_eq!(error, ActionError::Denied);
        assert_eq!(system.folder.text("a.md"), "theirs");
    });
}
