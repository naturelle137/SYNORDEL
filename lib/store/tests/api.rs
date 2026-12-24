//! Behaviour of single features.

mod common;
use common::*;
use synordel_store::*;

fn text(t: &str) -> Value {
    Value::Text(t.into())
}

fn property(name: &str, value: Value) -> Property {
    Property {
        name: name.into(),
        value,
    }
}

fn relation(source: ObjectId, target: ObjectId, kind: &str) -> Relation {
    Relation {
        source,
        target,
        kind: kind.into(),
        origin: Origin::User,
        confidence: 100,
        time: 0,
    }
}

async fn names<B: BlockIo>(store: &Store<B>, query: Query) -> Vec<String> {
    let found = store.query(&query).await.unwrap();
    found.into_iter().map(|o| o.name).collect()
}

fn search(t: &str) -> Query {
    Query {
        text: t.into(),
        ..Query::default()
    }
}

#[test]
fn objects_survive_a_new_mount() {
    run(async {
        let store = fresh(2048).await;
        let properties = vec![
            property("titel", text("Übersicht")),
            property("rating", Value::Float(4.5)),
            property("tags", Value::List(vec![text("a"), Value::Int(-1)])),
            property("raw", Value::Bytes(vec![0; 5000])),
            property("absent", Value::None),
        ];
        let made = store
            .create("text/note", "Notiz", "Hallo", properties, cause("new"))
            .await
            .unwrap();
        assert!(made.undo != 0 && made.changed == [made.value.id]);
        assert_eq!(made.value.properties.len(), 4);
        let uuid = store.device().uuid;
        let store = mount(store.io().clone(), 9).await.unwrap();
        assert_eq!(store.device().uuid, uuid);
        assert_eq!(store.device().label, "test");
        assert_eq!(probe(store.io()).await.unwrap(), store.device());
        let info = store.info(made.value.id).await.unwrap();
        assert_eq!(info, made.value);
        assert_eq!(store.read(info.id, None).await.unwrap(), b"Hallo");
        let history = store.history(info.id, 10).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].message, "new");
        assert_eq!(history[0].author, "tester");
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn stale_base_is_a_conflict_and_loses_nothing() {
    run(async {
        let store = fresh(2048).await;
        let o = store
            .create("text/note", "n", "one", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let two = store
            .commit(o.id, o.head, "two", cause("2"))
            .await
            .unwrap()
            .value;
        assert_eq!(two.parents, [o.head]);
        let lost = store.commit(o.id, o.head, "other", cause("3")).await;
        assert_eq!(lost.unwrap_err(), Error::Conflict);
        assert_eq!(store.read(o.id, None).await.unwrap(), b"two");
        assert_eq!(store.read(o.id, Some(o.head)).await.unwrap(), b"one");
        let back = store
            .restore(o.id, o.head, cause("back"))
            .await
            .unwrap()
            .value;
        assert_eq!(back.parents, [two.id]);
        assert_eq!(store.read(o.id, None).await.unwrap(), b"one");
        assert_eq!(store.info(o.id).await.unwrap().versions, 3);
    });
}

#[test]
fn branches_and_merges_form_a_dag() {
    run(async {
        let store = fresh(2048).await;
        let o = store
            .create("text/note", "n", "base", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let main = store
            .commit(o.id, o.head, "main edit", cause(""))
            .await
            .unwrap()
            .value;
        store.branch(o.id, "idee", o.head, cause("")).await.unwrap();
        let info = store.info(o.id).await.unwrap();
        assert_eq!((info.branch.as_str(), info.head), ("idee", o.head));
        assert_eq!(info.size, 4);
        let idea = store
            .commit(o.id, o.head, "idea", cause(""))
            .await
            .unwrap()
            .value;
        assert_eq!(idea.branch, "idee");
        let taken = store.branch(o.id, "idee", o.head, cause("")).await;
        assert_eq!(taken.unwrap_err(), Error::Conflict);
        let none = store.switch_branch(o.id, "nope", cause("")).await;
        assert_eq!(none.unwrap_err(), Error::NotFound);
        store.switch_branch(o.id, "main", cause("")).await.unwrap();
        assert_eq!(store.read(o.id, None).await.unwrap(), b"main edit");
        assert_eq!(
            store.branches(o.id).await.unwrap(),
            [("idee".into(), idea.id), ("main".into(), main.id)]
        );
        let mut tx = store.begin(cause("merge"));
        tx.merge(o.id, main.id, vec![idea.id], "both")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let history = store.history(o.id, 100).await.unwrap();
        assert_eq!(history[0].parents, [main.id, idea.id]);
        assert_eq!(history.len(), 4);
        assert_eq!(history[3].id, o.head);
        assert_eq!(store.history(o.id, 2).await.unwrap().len(), 2);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn search_ignores_case_accents_and_spelling() {
    run(async {
        let store = fresh(4096).await;
        for (name, content) in [
            ("Steuererklärung 2026", "Belege für das Finanzamt"),
            ("Einkaufsliste", "Äpfel, Öl, Brot"),
            ("Mueller Vertrag", "Fußball in der Hauptstraße"),
            ("Café Paris", "Reise über München"),
        ] {
            store
                .create("text/note", name, content, vec![], cause(""))
                .await
                .unwrap();
        }
        store
            .create(
                "image/png",
                "Foto",
                "München is not indexed here",
                vec![property("ort", text("Zürich"))],
                cause(""),
            )
            .await
            .unwrap();
        for (query, expected) in [
            ("steuer", "Steuererklärung 2026"),
            ("ERKLÄRUNG", "Steuererklärung 2026"),
            ("erklarung", "Steuererklärung 2026"),
            ("steuererklaerung", "Steuererklärung 2026"),
            ("2026 finanzamt", "Steuererklärung 2026"),
            ("apfel", "Einkaufsliste"),
            ("aepfel", "Einkaufsliste"),
            ("öl", "Einkaufsliste"),
            ("müller", "Mueller Vertrag"),
            ("FUSSBALL", "Mueller Vertrag"),
            ("hauptstrasse", "Mueller Vertrag"),
            ("cafe", "Café Paris"),
            ("munchen", "Café Paris"),
            ("zuerich", "Foto"),
        ] {
            assert_eq!(names(&store, search(query)).await, [expected], "{query}");
        }
        assert!(names(&store, search("steuer brot")).await.is_empty());
        assert!(names(&store, search("?!")).await.is_empty());
        assert_eq!(names(&store, search("  ")).await.len(), 5);
        // One or two letters: beginnings in names, whole words elsewhere.
        assert_eq!(names(&store, search("m")).await, ["Mueller Vertrag"]);
        assert_eq!(names(&store, search("in")).await, ["Mueller Vertrag"]);
        // Names come before properties and content.
        store
            .create("text/note", "Zürich", "", vec![], cause(""))
            .await
            .unwrap();
        assert_eq!(names(&store, search("zürich")).await, ["Zürich", "Foto"]);

        // The index follows every kind of change.
        let o = store.query(&search("brot")).await.unwrap().remove(0);
        store.commit(o.id, o.head, "Käse", cause("")).await.unwrap();
        store.rename(o.id, "Zettel", cause("")).await.unwrap();
        assert!(names(&store, search("brot")).await.is_empty());
        assert!(names(&store, search("einkaufsliste")).await.is_empty());
        assert_eq!(names(&store, search("kase zettel")).await, ["Zettel"]);
        store.restore(o.id, o.head, cause("")).await.unwrap();
        assert_eq!(names(&store, search("brot")).await, ["Zettel"]);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn queries_filter_by_kind_collection_and_relation() {
    run(async {
        let store = fresh(4096).await;
        let mut tx = store.begin(cause("setup"));
        let mut ids = vec![];
        for (kind, name) in [
            ("system/collection", "Projekt"),
            ("text/note", "a"),
            ("text/plain", "b"),
            ("image/png", "c"),
            ("text/note", "d"),
        ] {
            ids.push(tx.create(kind, name, "x", vec![]).await.unwrap());
        }
        for i in [1, 2, 3] {
            tx.relate(relation(ids[0], ids[i], CONTAINS)).unwrap();
        }
        tx.relate(relation(ids[4], ids[1], "about")).unwrap();
        tx.commit().await.unwrap();
        let kinds = |k: &[&str]| k.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        let sorted = |mut v: Vec<String>| {
            v.sort();
            v
        };
        let q = Query {
            kinds: kinds(&["text/note"]),
            ..Query::default()
        };
        assert_eq!(sorted(names(&store, q.clone()).await), ["a", "d"]);
        let q = Query {
            kinds: kinds(&["text/*", "image/png"]),
            collection: Some(ids[0]),
            ..Query::default()
        };
        assert_eq!(sorted(names(&store, q).await), ["a", "b", "c"]);
        let q = Query {
            related_to: Some(ids[1]),
            ..Query::default()
        };
        assert_eq!(sorted(names(&store, q).await), ["Projekt", "d"]);
        let q = Query {
            limit: 2,
            ..Query::default()
        };
        assert_eq!(names(&store, q).await.len(), 2);

        store.set_recovery(ids[1], true, cause("")).await.unwrap();
        let q = |recovery| Query {
            collection: Some(ids[0]),
            recovery,
            ..Query::default()
        };
        assert_eq!(names(&store, q(RecoveryFilter::Exclude)).await.len(), 2);
        assert_eq!(names(&store, q(RecoveryFilter::Include)).await.len(), 3);
        assert_eq!(names(&store, q(RecoveryFilter::Only)).await, ["a"]);
        // Relations remain, so coming back restores the place.
        store.set_recovery(ids[1], false, cause("")).await.unwrap();
        assert_eq!(names(&store, q(RecoveryFilter::Exclude)).await.len(), 3);

        let done = store
            .unrelate(ids[0], ids[2], CONTAINS, cause(""))
            .await
            .unwrap();
        assert_eq!(done.changed.len(), 2);
        assert_eq!(store.relations(ids[2]).await.unwrap(), []);
        let missing = store.unrelate(ids[0], ids[2], CONTAINS, cause("")).await;
        assert_eq!(missing.unwrap_err(), Error::NotFound);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn transactions_are_all_or_nothing() {
    run(async {
        let store = fresh(4096).await;
        let o = store
            .create("text/note", "alt", "x", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let before = dump(&store.view()).await.unwrap();
        let mut tx = store.begin(cause("plan"));
        tx.create("text/note", "neu", vec![1u8; 100_000], vec![])
            .await
            .unwrap();
        tx.rename(o.id, "umbenannt").unwrap();
        tx.commit_object(o.id, VersionId([0; 32]), "y")
            .await
            .unwrap();
        assert_eq!(tx.commit().await.unwrap_err(), Error::Conflict);
        assert_eq!(dump(&store.view()).await.unwrap(), before);
        // Dropped without commit.
        let mut tx = store.begin(cause("plan"));
        tx.create("text/note", "neu", vec![1u8; 100_000], vec![])
            .await
            .unwrap();
        drop(tx);
        assert_eq!(dump(&store.view()).await.unwrap(), before);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn undo_reverts_and_redoes_a_whole_transaction() {
    run(async {
        let store = fresh(4096).await;
        let a = store
            .create("text/note", "a", "eins", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let b = store
            .create("text/note", "b", "b", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let mut tx = store.begin(cause("plan"));
        let c = tx.create("text/note", "c", "c", vec![]).await.unwrap();
        tx.rename(c, "c2").unwrap();
        tx.rename(a.id, "a2").unwrap();
        tx.rename(a.id, "a3").unwrap();
        tx.set_property(a.id, property("p", Value::Int(1))).unwrap();
        tx.commit_object(a.id, a.head, "zwei").await.unwrap();
        tx.relate(relation(a.id, b.id, "about")).unwrap();
        tx.relate(relation(a.id, c, "about")).unwrap();
        tx.set_recovery(b.id, true).unwrap();
        tx.branch(b.id, "neu", b.head).unwrap();
        let done = tx.commit().await.unwrap();

        let undone = store.undo(done.undo, cause("undo")).await.unwrap();
        let now = store.info(a.id).await.unwrap();
        assert_eq!((now.name.as_str(), now.properties.len()), ("a", 0));
        assert_eq!(store.read(a.id, None).await.unwrap(), b"eins");
        assert_eq!(store.relations(a.id).await.unwrap(), []);
        assert!(!store.info(b.id).await.unwrap().recovery);
        assert_eq!(store.info(b.id).await.unwrap().branch, "main");
        assert_eq!(store.branches(b.id).await.unwrap().len(), 1);
        assert!(store.info(c).await.unwrap().recovery);
        let again = store.undo(done.undo, cause("")).await;
        assert_eq!(again.unwrap_err(), Error::NotFound);

        let redone = store.undo(undone.undo, cause("redo")).await.unwrap();
        assert_eq!(store.info(a.id).await.unwrap().name, "a3");
        assert_eq!(store.read(a.id, None).await.unwrap(), b"zwei");
        assert_eq!(store.relations(a.id).await.unwrap().len(), 2);
        assert!(!store.info(c).await.unwrap().recovery);
        assert_eq!(store.info(b.id).await.unwrap().branch, "neu");
        assert_consistent(&store, "redo").await;

        // A later change to one of the things blocks the whole undo.
        store.rename(a.id, "später", cause("")).await.unwrap();
        let before = dump(&store.view()).await.unwrap();
        let refused = store.undo(redone.undo, cause("")).await;
        assert_eq!(refused.unwrap_err(), Error::Conflict);
        assert_eq!(dump(&store.view()).await.unwrap(), before);
        // Independent changes do not.
        let p = store
            .set_property(a.id, property("q", text("x")), cause(""))
            .await
            .unwrap();
        store.rename(a.id, "anders", cause("")).await.unwrap();
        store.undo(p.undo, cause("")).await.unwrap();
        assert_eq!(store.info(a.id).await.unwrap().name, "anders");
        assert_consistent(&store, "end").await;
    });
}

/// What a user does with Ctrl+Z: one step after the other, back to nothing.
#[test]
fn changes_of_one_object_are_undone_one_after_the_other() {
    run(async {
        let store = fresh(4096).await;
        let me = || cause("");
        let made = store.create("text/note", "a", "1", vec![], me()).await;
        let (made, id) = made.map(|made| (made.undo, made.value.id)).unwrap();
        let mut steps = vec![made];
        let head = async || store.info(id).await.unwrap().head;
        for text in ["2", "3", "2"] {
            let done = store.commit(id, head().await, text, me()).await.unwrap();
            steps.push(done.undo);
        }
        steps.push(store.rename(id, "b", me()).await.unwrap().undo);
        steps.push(store.rename(id, "c", me()).await.unwrap().undo);
        let tag = property("tags", text("x"));
        steps.push(store.set_property(id, tag, me()).await.unwrap().undo);
        let states = [
            ("c", "2"),
            ("b", "2"),
            ("a", "2"),
            ("a", "3"),
            ("a", "2"),
            ("a", "1"),
        ];
        for (name, content) in states {
            store.undo(steps.pop().unwrap(), me()).await.unwrap();
            let info = store.info(id).await.unwrap();
            assert_eq!((info.name.as_str(), info.recovery), (name, false));
            assert_eq!(store.read(id, None).await.unwrap(), content.as_bytes());
        }
        // Other content than the first is a reason to keep the object.
        let edit = store.commit(id, head().await, "9", me()).await.unwrap();
        let refused = store.undo(steps[0], me()).await;
        assert_eq!(refused.unwrap_err(), Error::Conflict);
        store.undo(edit.undo, me()).await.unwrap();
        store.undo(steps.pop().unwrap(), me()).await.unwrap();
        assert!(store.info(id).await.unwrap().recovery);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn undo_of_creation_respects_later_edits_and_erasure() {
    run(async {
        let store = fresh(4096).await;
        let made = store
            .create("text/note", "a", "1", vec![], cause(""))
            .await
            .unwrap();
        let o = made.value;
        let edit = store.commit(o.id, o.head, "2", cause("")).await.unwrap();
        let refused = store.undo(made.undo, cause("")).await;
        assert_eq!(refused.unwrap_err(), Error::Conflict);
        let denied = store.erase(o.id).await;
        assert_eq!(denied.unwrap_err(), Error::Denied);
        store.set_recovery(o.id, true, cause("")).await.unwrap();
        store.erase(o.id).await.unwrap();
        assert_eq!(store.info(o.id).await.unwrap_err(), Error::NotFound);
        assert_eq!(
            store.read(o.id, Some(o.head)).await.unwrap_err(),
            Error::NotFound
        );
        // Records about it are gone with it.
        let gone = store.undo(edit.undo, cause("")).await;
        assert_eq!(gone.unwrap_err(), Error::NotFound);
        assert_eq!(store.stats().objects, 0);
        assert_eq!(store.stats().versions, 0);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn undo_records_are_bounded() {
    run(async {
        let store = fresh(4096).await;
        let options = Options {
            undo_records: 3,
            ..Options::default()
        };
        let store = Store::mount(store.io().clone(), Box::new(TestEnv::new(5)), options)
            .await
            .unwrap();
        let id = store
            .create("a/b", "0", "", vec![], cause(""))
            .await
            .unwrap()
            .value
            .id;
        let mut tokens = vec![];
        for i in 1..=5 {
            let done = store.rename(id, &i.to_string(), cause("")).await.unwrap();
            tokens.push(done.undo);
        }
        let old = store.undo(tokens[1], cause("")).await;
        assert_eq!(old.unwrap_err(), Error::NotFound);
        store.undo(tokens[4], cause("")).await.unwrap();
        assert_eq!(store.info(id).await.unwrap().name, "4");
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn changes_without_undo_push_nothing_out() {
    run(async {
        let store = fresh(4096).await;
        let options = Options {
            undo_records: 3,
            ..Options::default()
        };
        let store = Store::mount(store.io().clone(), Box::new(TestEnv::new(5)), options)
            .await
            .unwrap();
        let note = |name| store.create("a/b", name, "", vec![], cause(""));
        let (moved, other) = (note("moved").await.unwrap(), note("other").await.unwrap());
        let recovery = store.set_recovery(moved.value.id, true, cause(""));
        let token = recovery.await.unwrap().undo;
        let quiet = || cause("draft").without_undo();
        let mut head = other.value.head;
        for i in 0..10 {
            let draft = Property {
                name: "draft".into(),
                value: Value::Int(i),
            };
            let done = store.set_property(other.value.id, draft, quiet()).await;
            assert_eq!(done.unwrap().undo, 0);
            let done = store.commit(other.value.id, head, vec![i as u8], quiet());
            let done = done.await.unwrap();
            assert_eq!(done.undo, 0);
            head = done.value.id;
        }
        store.undo(token, cause("")).await.unwrap();
        assert!(!store.info(moved.value.id).await.unwrap().recovery);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn identical_content_is_stored_once() {
    run(async {
        let store = fresh(8192).await;
        let data = Rng::new(3).bytes(3_000_000);
        let base = store.stats().used;
        let a = store
            .create("video/mp4", "a", data.clone(), vec![], cause(""))
            .await
            .unwrap()
            .value;
        let one = store.stats();
        let b = store
            .create("video/mp4", "b", data.clone(), vec![], cause(""))
            .await
            .unwrap()
            .value;
        let two = store.stats();
        assert_eq!(one.deduplicated, 0);
        assert_eq!(two.deduplicated, data.len() as u64);
        assert_eq!(two.chunks, one.chunks);
        assert!(two.used - one.used < 20 * BLOCK_SIZE as u64);
        // A small edit in the middle stores little.
        let mut edited = data.clone();
        edited.splice(1_500_000..1_500_010, *b"changed");
        store
            .commit(a.id, a.head, edited.clone(), cause(""))
            .await
            .unwrap();
        let three = store.stats();
        assert!(three.used - two.used < 1 << 20);
        assert_eq!(store.read(a.id, None).await.unwrap(), edited);
        assert_eq!(store.read(b.id, None).await.unwrap(), data);
        assert_consistent(&store, "edited").await;
        for id in [a.id, b.id] {
            store.set_recovery(id, true, cause("")).await.unwrap();
            store.erase(id).await.unwrap();
        }
        collect_all(&store).await;
        let end = store.stats();
        assert_eq!((end.chunks, end.deduplicated), (0, 0));
        assert!(end.used <= base + 10 * BLOCK_SIZE as u64, "{end:?}");
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn snapshots_preserve_everything_until_deleted() {
    run(async {
        let store = fresh(8192).await;
        let mut rng = Rng::new(8);
        let mut kept = vec![];
        let mut ids = vec![];
        for round in 0..4 {
            for i in 0..10 {
                let data = rng.bytes(500 + i * 9000);
                let o = store
                    .create("a/b", &format!("{round}.{i}"), data, vec![], cause(""))
                    .await
                    .unwrap();
                ids.push(o.value.id);
            }
            let name = format!("Stand {round}");
            let before = dump(&store.view()).await.unwrap();
            let snapshot = store.snapshot(&name).await.unwrap().value;
            kept.push((snapshot, before));
            for id in ids.drain(..).step_by(2) {
                store.set_recovery(id, true, cause("")).await.unwrap();
                store.erase(id).await.unwrap();
            }
            assert_consistent(&store, &name).await;
        }
        let store = mount(store.io().clone(), 77).await.unwrap();
        let list = store.snapshots().await.unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[2].name, "Stand 2");
        // Delete in an order that hits first, middle and last.
        for next in [1, 0, 1, 0] {
            for (generation, before) in &kept {
                let view = store.at(*generation).await.unwrap();
                assert_eq!(&dump(&view).await.unwrap(), before);
            }
            let (generation, _) = kept.remove(next);
            store.delete_snapshot(generation).await.unwrap();
            assert_eq!(store.at(generation).await.err(), Some(Error::NotFound));
            // Also consistent half way.
            store.gc_step(3).await.unwrap();
            assert_consistent(&store, "partly deleted").await;
            collect_all(&store).await;
            assert_consistent(&store, "deleted").await;
        }
        assert!(store.snapshots().await.unwrap().is_empty());
    });
}

#[test]
fn arguments_are_checked() {
    run(async {
        let store = fresh(2048).await;
        let new = |kind: &'static str, name: String, p: Vec<Property>| {
            let store = store.clone();
            async move { store.create(kind, &name, "", p, cause("")).await.err() }
        };
        let invalid = Some(Error::Invalid);
        assert_eq!(new("", "x".into(), vec![]).await, invalid);
        assert_eq!(new("a\0b", "x".into(), vec![]).await, invalid);
        assert_eq!(new("a", "x".repeat(MAX_NAME + 1), vec![]).await, invalid);
        let p = property("p", Value::Int(1));
        assert_eq!(new("a", "x".into(), vec![p.clone(), p]).await, invalid);
        let huge = property("p", Value::Bytes(vec![0; MAX_PROPERTIES + 1]));
        assert_eq!(new("a", "x".into(), vec![huge]).await, invalid);
        let mut deep = Value::Int(1);
        for _ in 0..=MAX_VALUE_DEPTH {
            deep = Value::List(vec![deep]);
        }
        assert_eq!(
            new("a", "x".into(), vec![property("p", deep)]).await,
            invalid
        );
        let o = store
            .create("a", &"ü".repeat(MAX_NAME / 2), "", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let own = store.relate(relation(o.id, o.id, "x"), cause("")).await;
        assert_eq!(own.unwrap_err(), Error::Invalid);
        let gone = ObjectId([1; 16]);
        let missing = store.relate(relation(o.id, gone, "x"), cause("")).await;
        assert_eq!(missing.unwrap_err(), Error::NotFound);
        assert_eq!(store.info(gone).await.unwrap_err(), Error::NotFound);
        assert_eq!(store.delete_snapshot(3).await.unwrap_err(), Error::NotFound);
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn formatting_replaces_an_older_store() {
    run(async {
        let store = fresh(2048).await;
        for _ in 0..5 {
            store.create("a", "x", "", vec![], cause("")).await.unwrap();
        }
        let disk = store.io().clone();
        Store::format(&disk, &TestEnv::new(3), FormatOptions::default())
            .await
            .unwrap();
        let store = mount(disk, 4).await.unwrap();
        assert_eq!(store.stats().objects, 0);
        assert_eq!(store.device().generation, 1);
        let blank = std::rc::Rc::new(MemDisk::new(2048));
        assert_eq!(mount(blank, 1).await.err(), Some(Error::NotAStore));
        assert_eq!(probe(&MemDisk::new(3)).await.unwrap_err(), Error::NotAStore);
    });
}

/// Something will be changed: `Rom` is not in `Stromrechnung`.
#[test]
fn whole_words_are_never_parts_of_longer_ones() {
    run(async {
        let store = fresh(2048).await;
        for (name, content) in [
            ("Stromrechnung", ""),
            ("Romreise", ""),
            ("Rom", ""),
            ("Liste", "Koffer für Rom"),
            ("Kuchen", "drei Rezepte"),
            ("Hotel", "an der Rezeption"),
        ] {
            let made = store.create("text/note", name, content, Vec::new(), cause(""));
            made.await.unwrap();
        }
        let found = async |text: &str, whole_words| {
            let query = Query {
                whole_words,
                ..search(text)
            };
            let mut found = names(&store, query).await;
            found.sort();
            found
        };
        assert_eq!(found("rom", true).await, ["Liste", "Rom"]);
        assert_eq!(found("rom", false).await.len(), 4);
        assert_eq!(found("rezept", true).await, ["Kuchen"]);
        assert_eq!(found("rezepten", true).await, ["Kuchen"]);
    });
}
