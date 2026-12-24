//! The contracts, with a disk whose driver ends and fails.

mod common;

use std::cell::Cell;
use std::rc::Rc;

use common::{Disk, FIRST, content, eventually, find, names, open, run, start};
use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::storage::object_store::{self, Access, Health, Place};
use synordel_contracts::storage::{Query, Relation, StoreError, data_object};
use synordel_rt::Memory;
use synordel_rt::exec::{join, join_all};
use synordel_rt::time::{Duration, sleep, timeout};

const ALL: Access = Access {
    read: true,
    write: true,
    delegate: false,
};

fn refused<T>(error: StoreError) -> Result<T, CallError<StoreError>> {
    Err(CallError::Service(error))
}

async fn note(store: &object_store::Client, name: &str, content: &[u8]) -> ObjectId {
    let created = store
        .create("text/note", name, content, &[], Origin::User, "test")
        .await;
    created.unwrap().id
}

async fn capability(store: &object_store::Client, id: ObjectId) -> data_object::Client {
    store.open(id, ALL, "editor").await.unwrap().into_client()
}

fn sample(length: usize, seed: u64) -> Vec<u8> {
    let mut x = seed | 1;
    let next = move |_| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x as u8
    };
    (0..length).map(next).collect()
}

fn text(name: &str, value: &str) -> Property {
    Property {
        name: name.into(),
        value: Value::Text(value.into()),
    }
}

#[test]
fn one_object() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let id = note(&store, "Test", b"one").await;
        let object = capability(&store, id).await;
        let first = object.info().await.unwrap();
        assert_eq!(
            (first.size, first.versions, first.kind.as_str()),
            (3, 1, "text/note")
        );
        let second = object.commit(first.head, b"two!", "why").await.unwrap();
        assert_eq!(second.parents, [first.head]);
        assert_eq!(
            (second.author.as_str(), second.message.as_str()),
            ("editor", "why")
        );
        assert_eq!(second.origin, Origin::Application);
        assert_eq!(
            object.commit(first.head, b"3", "").await,
            refused(StoreError::Conflict)
        );
        assert_eq!(object.read(1, 100).await.unwrap(), b"wo!");
        assert_eq!(object.read(100, 100).await.unwrap(), b"");
        assert_eq!(object.read(u64::MAX, u32::MAX).await.unwrap(), b"");

        assert_eq!(content(&object, Some(first.head)).await, b"one");
        // The store hands out no memory of its own.
        let retired = object.content(None).await.map(drop);
        assert_eq!(retired, refused(StoreError::Invalid));

        object.rename("Neu").await.unwrap();
        object.set_property(&text("color", "blue")).await.unwrap();
        object.branch("other", first.head).await.unwrap();
        assert_eq!(object.read(0, 9).await.unwrap(), b"one");
        assert_eq!(object.branches().await.unwrap(), ["main", "other"]);
        object.switch_branch("main").await.unwrap();
        assert_eq!(
            object.switch_branch("no").await,
            refused(StoreError::NotFound)
        );
        object.restore(first.head).await.unwrap();
        let history = object.history().await.unwrap();
        assert_eq!(history.len(), 3);
        assert_eq!(history[2].id, first.head);
        // The history of a branch lacks what was written on the others.
        object.switch_branch("other").await.unwrap();
        let on_branch = object.history().await.unwrap();
        assert_eq!(on_branch, [history[2].clone()]);
        assert_eq!(object.versions().await.unwrap(), history);
        object.switch_branch("main").await.unwrap();
        let info = store.info(id).await.unwrap();
        assert_eq!((info.name.as_str(), info.versions), ("Neu", 3));
        assert_eq!(info.properties, [text("color", "blue")]);

        // An empty object has empty content.
        let empty = note(&store, "Leer", b"").await;
        let empty = capability(&store, empty).await;
        assert_eq!(content(&empty, None).await, b"");
    });
}

#[test]
fn capabilities_are_limited() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let id = note(&store, "Test", b"one").await;
        let head = store.info(id).await.unwrap().head;
        let access = |read, write| Access {
            read,
            write,
            delegate: false,
        };
        let denied = StoreError::Denied;

        let reader = store
            .open(id, access(true, false), "a")
            .await
            .unwrap()
            .into_client();
        assert_eq!(reader.read(0, 9).await.unwrap(), b"one");
        assert_eq!(reader.commit(head, b"x", "").await, refused(denied));
        let memory = Memory::create(4096).unwrap();
        assert_eq!(
            reader.commit_memory(head, memory, 1, "").await,
            refused(denied)
        );
        assert_eq!(reader.rename("x").await, refused(denied));
        assert_eq!(reader.set_property(&text("a", "b")).await, refused(denied));
        assert_eq!(reader.restore(head).await, refused(denied));
        assert_eq!(reader.branch("x", head).await, refused(denied));
        assert_eq!(reader.switch_branch("main").await, refused(denied));

        let writer = store
            .open(id, access(false, true), "b")
            .await
            .unwrap()
            .into_client();
        assert_eq!(writer.read(0, 9).await, refused(denied));
        let memory = Memory::create(16).unwrap();
        assert_eq!(writer.content_into(None, memory).await, refused(denied));
        assert_eq!(writer.history().await, refused(denied));
        assert_eq!(writer.branches().await, refused(denied));
        assert!(writer.commit(head, b"two", "").await.is_ok());
        assert_eq!(reader.read(0, 9).await.unwrap(), b"two");

        // Everybody loses an object that is erased.
        assert_eq!(store.erase(id).await, refused(denied));
        store.set_recovery(id, true).await.unwrap();
        store.erase(id).await.unwrap();
        assert_eq!(reader.read(0, 9).await, refused(StoreError::NotFound));
        let gone = store.open(id, ALL, "").await.map(drop);
        assert_eq!(gone, refused(StoreError::NotFound));
    });
}

#[test]
fn large_content() {
    run(async {
        let disk = Disk::new(64);
        let service = start(&[&disk], "de");
        let store = open(&service).await;
        let id = note(&store, "Test", b"").await;
        let object = capability(&store, id).await;
        let head = object.info().await.unwrap().head;
        let data = sample(10_000_000, 5);
        let memory = Memory::create(data.len()).unwrap();
        memory.write(0, &data).unwrap();
        let too_much = memory.duplicate(synordel_rt::Rights::SAME).unwrap();
        let result = object.commit_memory(head, too_much, 1 << 40, "").await;
        assert_eq!(result, refused(StoreError::Invalid));
        let size = data.len() as u64;
        let version = object.commit_memory(head, memory, size, "").await.unwrap();
        assert_eq!(version.size, size);
        let memory = Memory::create(4096).unwrap();
        let result = object.commit_memory(head, memory, 1, "").await;
        assert_eq!(result, refused(StoreError::Conflict));
        service.terminate().await;

        let store = open(&start(&[&disk], "de")).await;
        let object = capability(&store, id).await;
        let back = content(&object, None).await;
        assert!(back.len() as u64 == size && back == data);
        // Too little memory: the size, and nothing written.
        let memory = Memory::create(4096).unwrap();
        let own = memory.duplicate(synordel_rt::Rights::SAME).unwrap();
        assert_eq!(object.content_into(None, own).await.unwrap(), size);
        let mut bytes = [1; 4096];
        memory.read(0, &mut bytes).unwrap();
        assert_eq!(bytes, [0; 4096]);
        assert_eq!(
            object.read(777_777, 5000).await.unwrap(),
            data[777_777..782_777]
        );
        assert_eq!(object.read(0, u32::MAX).await.unwrap().len(), 60 << 10);
        assert_eq!(store.verify().await.unwrap(), 0);
    });
}

#[test]
fn transactions() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let old = note(&store, "Alt", b"1").await;
        let head = store.info(old).await.unwrap().head;
        let begin = async || {
            let transaction = store.begin(Origin::Agent, "agent", "reason").await;
            transaction.unwrap().into_client()
        };
        let relation = |target| Relation {
            source: old,
            target,
            kind: "about".into(),
            origin: Origin::Agent,
            confidence: 70,
            time: 0,
        };
        let changes = begin().await;
        let new = changes.create("text/note", "Neu", b"x", &[]).await.unwrap();
        changes.commit_object(old, head, b"2").await.unwrap();
        changes.rename(old, "Älter").await.unwrap();
        changes.set_property(old, &text("a", "b")).await.unwrap();
        changes.relate(&relation(new)).await.unwrap();
        // Nothing is visible before the end.
        assert_eq!(store.info(new).await, refused(StoreError::NotFound));
        let done = changes.commit().await.unwrap();
        assert_eq!(store.stats().await.unwrap().generation, done.generation);
        assert_eq!(changes.rename(old, "x").await, refused(StoreError::Invalid));
        assert_eq!(changes.commit().await, refused(StoreError::Invalid));
        let info = store.info(old).await.unwrap();
        assert_eq!((info.name.as_str(), info.versions), ("Älter", 2));
        let relations = store.relations(new).await.unwrap();
        assert_eq!((relations.len(), relations[0].confidence), (1, 70));

        let redo = store.undo(done.undo, Origin::User, "", "").await.unwrap();
        assert_eq!(store.info(old).await.unwrap().name, "Alt");
        assert!(store.info(new).await.unwrap().recovery);
        let again = store.undo(done.undo, Origin::User, "", "").await;
        assert_eq!(again, refused(StoreError::NotFound));
        store.undo(redo, Origin::User, "", "").await.unwrap();
        assert_eq!(store.info(old).await.unwrap().name, "Älter");

        // A conflict shows at the end, and then nothing has happened.
        let changes = begin().await;
        changes.rename(new, "Anders").await.unwrap();
        changes.commit_object(old, head, b"3").await.unwrap();
        assert_eq!(changes.commit().await, refused(StoreError::Conflict));
        assert_eq!(store.info(new).await.unwrap().name, "Neu");
        for abort in [true, false] {
            let changes = begin().await;
            changes.rename(new, "Anders").await.unwrap();
            if abort {
                changes.abort().await.unwrap();
                assert_eq!(changes.commit().await, refused(StoreError::Invalid));
            }
        }
        assert_eq!(store.info(new).await.unwrap().name, "Neu");
        // Without a limit it would take all memory.
        let changes = begin().await;
        let mut count = 0;
        while changes.rename(new, &"x".repeat(1000)).await.is_ok() {
            count += 1;
            assert!(count < 100_000);
        }
        assert!(count > 1000);
    });
}

#[test]
fn pages_of_any_size() {
    run(async {
        let store = open(&start(&[], "de")).await;
        for part in 0..3 {
            let changes = store
                .begin(Origin::User, "", "")
                .await
                .unwrap()
                .into_client();
            for index in 0..300 {
                let name = format!("Eintrag {}", part * 300 + index);
                let properties = [text("text", &"y".repeat(200))];
                changes
                    .create("text/entry", &name, b"", &properties)
                    .await
                    .unwrap();
            }
            changes.commit().await.unwrap();
        }
        for limit in [0, 900, 500, 1] {
            let query = Query {
                kinds: vec!["text/entry".into()],
                limit,
                ..Query::default()
            };
            let mut ids = Vec::new();
            loop {
                let page = store.query_page(&query, ids.len() as u32).await.unwrap();
                ids.extend(page.objects.iter().map(|object| object.id));
                if !page.more {
                    break;
                }
                assert!(!page.objects.is_empty());
            }
            let count = ids.len();
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), count, "nothing twice");
            assert_eq!(count, if limit == 0 { 900 } else { limit as usize });
            let first = store.query(&query).await.unwrap();
            assert!(first.len() <= count && first.len() >= count.min(100));
            assert!(
                store
                    .query_page(&query, 5000)
                    .await
                    .unwrap()
                    .objects
                    .is_empty()
            );
        }
        // The largest object that can be made fits into an answer.
        let large = [Property {
            name: "data".into(),
            value: Value::Bytes(vec![1; 40_000]),
        }];
        let long = "ü".repeat(500);
        let made = store
            .create("text/entry", &long, b"", &large, Origin::User, "")
            .await;
        assert_eq!(
            store.info(made.unwrap().id).await.unwrap().properties,
            large
        );
        let larger = [large[0].clone(), text("more", &"z".repeat(5000))];
        let refused_one = store
            .create("text/entry", "", b"", &larger, Origin::User, "")
            .await;
        assert_eq!(refused_one, refused(StoreError::Invalid));
    });
}

#[test]
fn everybody_learns_about_changes() {
    run(async {
        let service = start(&[], "de");
        let (first, second) = (open(&service).await, open(&service).await);
        let id = note(&first, "Vorher", b"").await;
        let object = capability(&second, id).await;
        let (mut all, mut one) = (second.events(), object.events());
        let mut own = first.events();
        let soon = Duration::from_secs(60);
        let head = first.info(id).await.unwrap().head;
        let other = note(&first, "Anderes", b"").await;
        let editor = capability(&first, id).await;
        let version = editor.commit(head, b"new", "").await.unwrap();
        for events in [&mut all, &mut own] {
            for id in &[other, id] {
                loop {
                    let event = timeout(soon, events.next()).await.unwrap().unwrap();
                    let object_store::Event::Changed { id: changed, .. } = event;
                    if changed == *id {
                        break;
                    }
                }
            }
        }
        let data_object::Event::Changed { head } =
            timeout(soon, one.next()).await.unwrap().unwrap();
        assert_eq!(head, version.id);
        // Others are not mentioned.
        assert!(
            timeout(Duration::from_millis(50), one.next())
                .await
                .is_err()
        );
    });
}

/// A client that sleeps does not hold up anybody and learns later that it
/// has missed something.
#[test]
fn a_client_that_does_not_listen() {
    run(async {
        let service = start(&[], "de");
        let store = open(&service).await;
        // Without the client of the contract, which reads all the time.
        let (channel, server) = synordel_rt::Channel::create().unwrap();
        service.deliver("synordel.storage.ObjectStore", "lazy", server);
        let id = note(&store, "Test", b"").await;
        let object = capability(&store, id).await;
        for index in 0..1500 {
            object.rename(&format!("Name {index}")).await.unwrap();
        }
        let mut count = 0;
        let everything = loop {
            let message = timeout(Duration::from_secs(60), channel.receive()).await;
            let message = message.expect("the last event is missing").unwrap();
            count += 1;
            if message.bytes[16..32] == [0; 16] {
                break count;
            }
        };
        assert!(everything > 1000 && everything < 1500, "{everything}");
        object.rename("Ende").await.unwrap();
        let message = timeout(Duration::from_secs(60), channel.receive()).await;
        assert_eq!(message.unwrap().unwrap().bytes[16..32], id.bytes);
    });
}

/// Clients work on while the driver ends again and again.
#[test]
fn drivers_come_and_go() {
    run(async {
        let disk = Disk::new(256);
        let service = start(&[&disk], "de");
        let store = open(&service).await;
        let stop = Cell::new(false);
        let rounds = [const { Cell::new(0) }; 4];
        let ends = async {
            // On a slow machine longer, until everybody has got something done.
            for round in 0.. {
                if round >= 60 && rounds.iter().all(|done| done.get() > 3) {
                    break;
                }
                sleep(Duration::from_millis(3 + round % 7)).await;
                if round % 10 == 0 {
                    // One that needs a while to come back
                    disk.absent.set(true);
                    disk.end_driver();
                    sleep(Duration::from_millis(30)).await;
                    disk.absent.set(false);
                } else {
                    disk.end_driver();
                }
            }
            stop.set(true);
        };
        let work = join_all((0..4u64).map(|who| {
            let (store, stop, done) = (&store, &stop, &rounds[who as usize]);
            async move {
                let id = note(store, &format!("Arbeiter {who}"), b"").await;
                let object = capability(store, id).await;
                let mut head = object.info().await.unwrap().head;
                let mut round = 0;
                while !stop.get() {
                    round += 1;
                    let data = sample(50_000 * who as usize + 100, who * 1000 + round);
                    let memory = Memory::create(data.len()).unwrap();
                    memory.write(0, &data).unwrap();
                    let size = data.len() as u64;
                    let version = object.commit_memory(head, memory, size, "").await;
                    head = version.unwrap().id;
                    let read = object.read(size / 2, 1000).await.unwrap();
                    let start = data.len() / 2;
                    assert!(read == data[start..(start + 1000).min(data.len())]);
                    done.set(round);
                }
                (id, who, round)
            }
        }));
        let (work, ()) = join(work, ends).await;
        // What was answered is there after a loss of power.
        service.kill();
        for seed in 1..4 {
            let disk = disk.after_power_loss(seed);
            let store = open(&start(&[&disk], "de")).await;
            assert_eq!(store.verify().await.unwrap(), 0);
            for (id, who, round) in &work {
                let data = sample(50_000 * *who as usize + 100, who * 1000 + round);
                assert!(content(&capability(&store, *id).await, None).await == data);
            }
        }
    });
}

#[test]
fn a_disk_that_fails_for_a_while() {
    run(async {
        let disk = Disk::new(64);
        let service = start(&[&disk], "de");
        let store = open(&service).await;
        let id = note(&store, "Test", b"before").await;
        let object = capability(&store, id).await;
        let head = object.info().await.unwrap().head;
        // A transaction from before the failure cannot come back afterwards.
        let late = store
            .begin(Origin::User, "", "")
            .await
            .unwrap()
            .into_client();
        late.rename(id, "Zu spät").await.unwrap();
        for _ in 0..3 {
            disk.broken.set(true);
            assert_eq!(
                object.commit(head, b"lost", "").await,
                refused(StoreError::Device)
            );
            // Reading from the cache still works.
            assert_eq!(object.info().await.unwrap().head, head);
            disk.broken.set(false);
            eventually("a working store", async || {
                object.rename("Test").await.is_ok()
            })
            .await;
            sleep(Duration::from_millis(1100)).await;
        }
        // It says nothing about the store that is there now, which goes on
        // without being opened once more.
        let mut events = store.events();
        let quiet = Duration::from_millis(100);
        while timeout(quiet, events.next()).await.is_ok() {}
        assert_eq!(late.commit().await, refused(StoreError::Device));
        let opened = async {
            loop {
                let object_store::Event::Changed { id, .. } = events.next().await.unwrap();
                if id == ObjectId::default() {
                    break;
                }
            }
        };
        let again = timeout(quiet, opened).await;
        assert!(again.is_err(), "the store was opened again");
        let version = object.commit(head, b"after", "").await.unwrap();
        assert_eq!(object.read(0, 9).await.unwrap(), b"after");
        service.kill();
        let disk = disk.after_power_loss(3);
        let store = open(&start(&[&disk], "de")).await;
        let info = store.info(id).await.unwrap();
        assert_eq!((info.head, info.name.as_str()), (version.id, "Test"));
        assert_eq!(store.verify().await.unwrap(), 0);
    });
}

#[test]
fn full_disk() {
    run(async {
        let disk = Disk::new(8);
        let service = start(&[&disk], "de");
        let store = open(&service).await;
        let mut notes = Vec::new();
        let error = loop {
            let data = sample(50_000, notes.len() as u64);
            let made = store
                .create("test/data", "Voll", &data, &[], Origin::User, "")
                .await;
            match made {
                Ok(info) => notes.push(info.id),
                Err(error) => break error,
            }
            assert!(notes.len() < 1000);
        };
        assert_eq!(error, CallError::Service(StoreError::NoSpace));
        assert!(notes.len() > 50, "{}", notes.len());
        // Making room works on a full disk, and then there is room.
        for id in &notes {
            store.set_recovery(*id, true).await.unwrap();
            store.erase(*id).await.unwrap();
        }
        note(&store, "Wieder Platz", &sample(50_000, 7)).await;
        assert_eq!(store.verify().await.unwrap(), 0);
        find(&store, "Pflanzplan").await;
    });
}

#[test]
fn garbage_is_collected_when_idle() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let id = note(&store, "Groß", b"").await;
        let object = Rc::new(capability(&store, id).await);
        for round in 0..300u64 {
            let head = object.info().await.unwrap().head;
            object.commit(head, &sample(9000, round), "").await.unwrap();
        }
        let before = store.stats().await.unwrap();
        store.set_recovery(id, true).await.unwrap();
        store.erase(id).await.unwrap();
        eventually("the collection", async || {
            let after = store.stats().await.unwrap();
            after.versions < 20 && after.used < before.used / 4
        })
        .await;
    });
}

/// Changes whose token nobody gets, such as the drafts of an editor, leave the
/// others alone.
#[test]
fn drafts_do_not_end_the_undo_of_actions() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let (moved, id) = (
            note(&store, "Weg", b"").await,
            note(&store, "Notiz", b"").await,
        );
        let action = store.begin(Origin::User, "", "").await.unwrap();
        let action = action.into_client();
        action.set_recovery(moved, true).await.unwrap();
        let token = action.commit().await.unwrap().undo;
        let object = capability(&store, id).await;
        for round in 0..1100 {
            let draft = text("draft", &round.to_string());
            object.set_property(&draft).await.unwrap();
        }
        // Nor what the desktop notes about its windows.
        for round in 0..1100 {
            let places = store.begin(Origin::System, "shell", "").await.unwrap();
            let places = places.into_client();
            let views = text("views", &round.to_string());
            places.set_property(id, &views).await.unwrap();
            assert_eq!(places.commit().await.unwrap().undo, 0);
        }
        store.undo(token, Origin::User, "", "").await.unwrap();
        assert!(!store.info(moved).await.unwrap().recovery);
    });
}

/// The first sector of a block of the store on the test disk.
fn sector(block: usize) -> usize {
    FIRST + block * 8
}

#[test]
fn a_sector_under_a_superblock_that_cannot_be_read() {
    run(async {
        for block in [0, 8, 16, 24] {
            let disk = Disk::new(16);
            let service = start(&[&disk], "de");
            let store = open(&service).await;
            note(&store, "Bleibt", b"here").await;
            let all = names(&store).await;
            assert_eq!(store.medium().await.unwrap().health, Health::Good);
            service.terminate().await;

            disk.unreadable.borrow_mut().push(sector(block));
            let service = start(&[&disk], "de");
            let store = open(&service).await;
            let medium = store.medium().await.unwrap();
            assert_eq!(
                (medium.place, medium.health),
                (Place::Disk, Health::BadSector),
                "block {block}"
            );
            assert_eq!(names(&store).await, all, "block {block}");
            note(&store, "Neu", b"more").await;
            service.terminate().await;

            // If the sector takes nothing either, the objects can be read.
            disk.unwritable.borrow_mut().push(sector(block));
            let store = open(&start(&[&disk], "de")).await;
            let medium = store.medium().await.unwrap();
            assert_eq!(medium.health, Health::ReadOnly, "block {block}");
            let id = find(&store, "Bleibt").await.id;
            let object = capability(&store, id).await;
            assert_eq!(object.read(0, 9).await.unwrap(), b"here");
            assert_eq!(object.rename("x").await, refused(StoreError::Device));
        }
    });
}

#[test]
fn one_component_cannot_take_the_store() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let id = note(&store, "Test", b"").await;
        let begin = async || store.begin(Origin::User, "", "").await;
        let denied = StoreError::Denied;

        let mut transactions = Vec::new();
        for _ in 0..64 {
            transactions.push(begin().await.unwrap().into_client());
        }
        assert_eq!(begin().await.map(drop), refused(denied));
        // One that is gone makes room.
        transactions.pop();
        eventually("a free transaction", async || begin().await.is_ok()).await;
        transactions.clear();

        // All that waits to be committed, together.
        let value = Property {
            name: "data".into(),
            value: Value::Bytes(vec![0; 40_000]),
        };
        let mut full = Vec::new();
        let mut added = 0;
        'fill: loop {
            let changes = begin().await.unwrap().into_client();
            loop {
                match changes.set_property(id, &value).await {
                    Ok(()) => added += 1,
                    Err(CallError::Service(StoreError::Invalid)) => break,
                    Err(error) => {
                        assert_eq!(error, CallError::Service(denied));
                        full.push(changes);
                        break 'fill;
                    }
                }
                assert!(added < 1000, "no limit");
            }
            full.push(changes);
            assert!(full.len() < 16, "no limit");
        }
        assert!(full.len() >= 2 && added > 50, "{} {added}", full.len());
        // Aborting gives it back.
        for changes in &full {
            changes.abort().await.unwrap();
        }
        let changes = begin().await.unwrap().into_client();
        changes.set_property(id, &value).await.unwrap();
        changes.commit().await.unwrap();

        let mut objects = Vec::new();
        for _ in 0..512 {
            objects.push(capability(&store, id).await);
        }
        let more = store.open(id, ALL, "").await.map(drop);
        assert_eq!(more, refused(denied));
        objects.pop();
        eventually("a free capability", async || {
            store.open(id, ALL, "").await.is_ok()
        })
        .await;
    });
}

#[test]
fn pages_of_one_state() {
    run(async {
        let store = open(&start(&[], "de")).await;
        let changes = store.begin(Origin::User, "", "").await.unwrap();
        let changes = changes.into_client();
        for index in 0..600 {
            let name = format!("Eintrag {index}");
            changes.create("text/entry", &name, b"", &[]).await.unwrap();
        }
        changes.commit().await.unwrap();
        let query = Query {
            kinds: vec!["text/entry".into()],
            ..Query::default()
        };
        let first = store.query_at(&query, 0, 0).await.unwrap();
        assert!(first.more);
        let mut ids: Vec<ObjectId> = first.objects.iter().map(|o| o.id).collect();
        // The last one of all moves to the front, another goes, one is new.
        let all = synordel_contracts::content::query_all(&store, &query, usize::MAX);
        let all = all.await.unwrap();
        let last = all.last().unwrap().id;
        capability(&store, last).await.rename("vorn").await.unwrap();
        store
            .set_recovery(all[all.len() - 2].id, true)
            .await
            .unwrap();
        note_of_kind(&store, "text/entry").await;
        let mut skip = ids.len() as u32;
        loop {
            let page = store.query_at(&query, skip, first.generation).await;
            let page = page.unwrap();
            assert_eq!(page.generation, first.generation);
            ids.extend(page.objects.iter().map(|o| o.id));
            skip = ids.len() as u32;
            if !page.more {
                break;
            }
        }
        let mut expected: Vec<ObjectId> = all.iter().map(|o| o.id).collect();
        ids.sort();
        expected.sort();
        assert_eq!(ids, expected);
        // It was let go with the last page.
        let late = store.query_at(&query, 0, first.generation).await;
        assert_eq!(late.map(drop), refused(StoreError::Conflict));

        // Only a few are kept for one component.
        let mut held = Vec::new();
        for _ in 0..5 {
            held.push(store.query_at(&query, 0, 0).await.unwrap().generation);
            note_of_kind(&store, "text/entry").await;
        }
        let oldest = store.query_at(&query, 1, held[0]).await;
        assert_eq!(oldest.map(drop), refused(StoreError::Conflict));
        assert!(store.query_at(&query, 1, held[1]).await.is_ok());
    });
}

async fn note_of_kind(store: &object_store::Client, kind: &str) {
    store
        .create(kind, "noch einer", b"", &[], Origin::User, "")
        .await
        .unwrap();
}

#[test]
fn pages_across_a_disk_that_fails() {
    run(async {
        let disk = Disk::new(64);
        let store = open(&start(&[&disk], "de")).await;
        let changes = store.begin(Origin::User, "", "").await.unwrap();
        let changes = changes.into_client();
        for index in 0..600 {
            let name = format!("Eintrag {index}");
            changes.create("text/entry", &name, b"", &[]).await.unwrap();
        }
        changes.commit().await.unwrap();
        let query = Query {
            kinds: vec!["text/entry".into()],
            ..Query::default()
        };
        let first = store.query_at(&query, 0, 0).await.unwrap();
        // A write that fails; the store is opened again.
        disk.broken.set(true);
        let id = first.objects[0].id;
        let object = capability(&store, id).await;
        assert_eq!(object.rename("x").await, refused(StoreError::Device));
        disk.broken.set(false);
        eventually("a working store", async || object.rename("x").await.is_ok()).await;
        // The state is gone with the old one, and the whole result is there.
        let next = store.query_at(&query, 256, first.generation).await;
        assert_eq!(next.map(drop), refused(StoreError::Conflict));
        let all = synordel_contracts::content::query_all(&store, &query, usize::MAX);
        assert_eq!(all.await.unwrap().len(), 600);
    });
}
