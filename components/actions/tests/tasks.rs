//! The tasks in notes: listing, ticking, taking a tick back, and never
//! ticking on a guess.

mod common;

use std::time::Duration;

use common::*;
use synordel_contracts::actions::{ActionError, Effect, Mandate};
use synordel_contracts::common::{ObjectId, Value};
use synordel_contracts::draft::{Draft, change};
use synordel_contracts::storage::object_store::Access;
use synordel_rt::exec::block_on;

const LIST: &str = "# Liste\n- [ ] Rosmarin\n- [ ] Erde, 40 l\n- [x] Töpfe\n- [ ] Basilikum\n";

async fn note(system: &Desk, name: &str, content: &str) -> ObjectId {
    system.store.add("text/note", name, content).await
}

/// Note, line and words of each task of an answer.
fn rows(value: &Value) -> Vec<(ObjectId, i64, String)> {
    let Value::List(rows) = value else {
        return Vec::new();
    };
    let row = |row: &Value| match row {
        Value::List(row) => match &row[..] {
            [Value::Object(note), Value::Int(line), Value::Text(task)] => {
                (*note, *line, task.clone())
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    };
    rows.iter().map(row).collect()
}

fn named(words: &str) -> [(&str, Value); 1] {
    [("text", text(words))]
}

fn at(note: ObjectId, line: i64, words: &str) -> [(&str, Value); 3] {
    [
        ("note", Value::Object(note)),
        ("line", Value::Int(line)),
        ("text", text(words)),
    ]
}

/// Types `content` into a note without making a version of it.
async fn typed(system: &Desk, note: ObjectId, content: &str) {
    let store = system.store.client();
    let access = Access {
        read: true,
        write: true,
        delegate: false,
    };
    let object = store
        .open(note, access, "note")
        .await
        .unwrap()
        .into_client();
    let draft = Draft {
        base: object.info().await.unwrap().head,
        change: change(&system.store.text(note).await, content).unwrap(),
    };
    object.set_property(&draft.property()).await.unwrap();
}

#[test]
fn what_is_open_is_listed_ticked_and_taken_back() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let shopping = note(&system, "Einkauf", LIST).await;
        let garden = note(&system, "Garten", "- [ ] Gießen").await;

        let found = run(&user, "task.find", &[]).await;
        assert_eq!(found.summary, "4 offene Aufgaben.");
        assert_eq!(found.undo, 0);
        let words: Vec<String> = rows(&found.value).into_iter().map(|row| row.2).collect();
        assert_eq!(words, ["Rosmarin", "Erde, 40 l", "Basilikum", "Gießen"]);
        let of_one = run(&user, "task.find", &[("note", Value::Object(garden))]).await;
        assert_eq!(rows(&of_one.value), [(garden, 1, "Gießen".into())]);

        let done = run(&user, "task.tick", &named("den Rosmarin")).await;
        assert_eq!(done.summary, "„Rosmarin“ in „Einkauf“ abgehakt.");
        let ticked = LIST.replace("- [ ] Rosmarin", "- [x] Rosmarin");
        assert_eq!(system.store.text(shopping).await, ticked);
        let version = &system.store.history(shopping).await[0];
        assert_eq!(version.message, "Abgehakt: „Rosmarin“");

        // What was written since stays when the tick is taken back.
        let more = format!("{ticked}- [ ] Salbei\n");
        typed(&system, shopping, &more).await;
        user.undo(done.undo).await.unwrap();
        let open = more.replace("- [x] Rosmarin", "- [ ] Rosmarin");
        assert_eq!(system.store.text(shopping).await, open);

        let there = [("note", Value::Object(shopping)), ("line", Value::Int(3))];
        run(&user, "task.open", &there).await;
        assert_eq!(system.manager.take(), ["launch note object line=Int(3)"]);

        run(&user, "task.tick", &at(garden, 1, "Gießen")).await;
        let none = run(&user, "task.find", &[("note", Value::Object(garden))]).await;
        assert_eq!(none.summary, "In „Garten“ ist nichts offen.");
        assert_eq!(none.value, Value::None);
    });
}

#[test]
fn nothing_is_ticked_on_a_guess() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let shopping = note(&system, "Einkauf", LIST).await;
        let other = note(
            &system,
            "Garten",
            "- [ ] Basilikum\n- [ ] Rosmarin schneiden",
        )
        .await;

        // The line is not what the list has shown.
        let (error, reason) = refused(&user, "task.tick", &at(shopping, 2, "Lavendel")).await;
        assert_eq!(error, ActionError::Failed);
        assert_eq!(
            reason,
            "Die Zeile hat sich geändert. Nichts wurde abgehakt."
        );
        // Two of one name, or only a part of one: a choice.
        for words in ["Basilikum", "Basil"] {
            let which = run(&user, "task.tick", &named(words)).await;
            assert_eq!(which.summary, "Welche ist gemeint? Nichts wurde abgehakt.");
            assert_eq!((rows(&which.value).len(), which.undo), (2, 0));
        }
        let missing = refused(&user, "task.tick", &named("Salbei")).await.1;
        assert_eq!(missing, "Keine offene Aufgabe „Salbei“.");
        assert_eq!(system.store.text(shopping).await, LIST);
        assert_eq!(system.store.history(other).await.len(), 1);

        // The exact name wins over one that only has its words.
        let done = run(&user, "task.tick", &named("Rosmarin")).await;
        assert_eq!(done.summary, "„Rosmarin“ in „Einkauf“ abgehakt.");
        let again = run(&user, "task.tick", &at(shopping, 2, "Rosmarin")).await;
        assert_eq!(again.undo, 0);
        assert_eq!(again.summary, "„Rosmarin“ ist schon abgehakt.");
    });
}

#[test]
fn what_is_typed_and_not_yet_a_version_counts() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let shopping = note(&system, "Einkauf", LIST).await;
        let new = format!("Neu\n{LIST}- [ ] Salbei\n");
        typed(&system, shopping, &new).await;

        let found = run(&user, "task.find", &[]).await;
        assert_eq!(found.summary, "4 offene Aufgaben.");
        run(&user, "task.tick", &named("Salbei")).await;
        let ticked = new.replace("- [ ] Salbei", "- [x] Salbei");
        assert_eq!(system.store.text(shopping).await, ticked);
        let info = system.store.info(shopping).await.unwrap();
        assert!(Draft::of(&info).is_none());
    });
}

#[test]
fn recovery_and_the_reach_of_a_mandate_are_kept() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let inside = note(&system, "Innen", "- [ ] Ei").await;
        let outside = note(&system, "Außen", "- [ ] Ei").await;
        let project = system.store.add("system/collection", "Projekt", "").await;
        system.store.contain(project, inside).await;
        let given = Mandate {
            scope: Some(project),
            ..mandate(&["task.*"], Effect::Reversible)
        };
        let lease = user.delegate(&given).await.unwrap();
        let agent = lease.actions.into_client();
        let found = run(&agent, "task.find", &[]).await;
        assert_eq!(rows(&found.value), [(inside, 1, "Ei".into())]);
        let (error, _) = refused(&agent, "task.tick", &at(outside, 1, "Ei")).await;
        assert_eq!(error, ActionError::Denied);
        run(&agent, "task.tick", &named("Ei")).await;
        assert_eq!(system.store.text(inside).await, "- [x] Ei");
        assert_eq!(system.store.text(outside).await, "- [ ] Ei");

        run(
            &user,
            "object.discard",
            &[("object", Value::Object(outside))],
        )
        .await;
        let none = run(&user, "task.find", &[]).await;
        assert_eq!(none.summary, "Nichts offen.");
        let (error, _) = refused(&user, "task.tick", &at(outside, 1, "Ei")).await;
        assert_eq!(error, ActionError::Failed);
    });
}

#[test]
fn answers_fit_into_a_message() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let long = "ä".repeat(300);
        let lines = format!("- [ ] Wort {long}\n").repeat(400);
        let first = note(&system, &"N".repeat(200), &lines).await;
        for n in 0..3 {
            note(&system, &format!("Liste {n}"), &lines).await;
        }
        let found = run(&user, "task.find", &[]).await;
        let listed = rows(&found.value);
        assert!(!listed.is_empty() && listed.len() <= 200);
        let shown = format!("offene Aufgaben, die ersten {} gezeigt.", listed.len());
        assert!(found.summary.ends_with(&shown), "{}", found.summary);
        assert!(
            found
                .summary
                .starts_with(&synordel_i18n::Locale::default().number(1600)),
            "{}",
            found.summary
        );
        let which = run(&user, "task.tick", &named("Wort")).await;
        assert!(!rows(&which.value).is_empty());
        // A large note gets its tick as well.
        let (line, words) = (400, listed[0].2.clone());
        run(&user, "task.tick", &at(first, line, &words)).await;
        let text = system.store.text(first).await;
        assert!(text.lines().last().unwrap().starts_with("- [x] "));
    });
}

/// Time this thread has had a processor: the store and the service run on it.
fn processor_time() -> Duration {
    let text = std::fs::read_to_string("/proc/thread-self/schedstat").unwrap();
    let first = text.split_whitespace().next().unwrap();
    Duration::from_nanos(first.parse().unwrap())
}

#[test]
fn thousands_of_tasks_are_there_without_a_wait() {
    block_on(async {
        let system = Desk::start().await;
        let user = system.user();
        let lines = "- [ ] Schraube M4\n".repeat(5);
        for number in 0..1_000 {
            note(&system, &format!("Liste {number}"), &lines).await;
        }
        for round in ["first", "again"] {
            let start = processor_time();
            let found = run(&user, "task.find", &[]).await;
            let taken = processor_time() - start;
            println!("5000 tasks, {round}: {taken:?}");
            assert!(found.summary.starts_with("5.000"), "{}", found.summary);
            assert!(taken < Duration::from_millis(200), "{taken:?}");
        }
    });
}
