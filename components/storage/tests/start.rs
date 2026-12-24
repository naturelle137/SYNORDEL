//! Which disk is used, what happens to a new one, interrupted starts.

mod common;

use common::{Disk, FIRST, find, names, open, run, start};
use synordel_contracts::storage::object_store::{Access, Place};
use synordel_contracts::storage::{ObjectInfo, Query, object_store};

const READ: Access = Access {
    read: true,
    write: false,
    delegate: false,
};

async fn check_first_objects(
    store: &object_store::Client,
    plan: &ObjectInfo,
    collections: [&str; 2],
) {
    assert_eq!(store.query(&Query::default()).await.unwrap().len(), 9);
    assert_eq!((plan.versions, plan.branch.as_str()), (4, "main"));
    assert!(plan.properties.is_empty(), "{:?}", plan.properties);
    let object = store
        .open(plan.id, READ, "test")
        .await
        .unwrap()
        .into_client();
    let history = object.history().await.unwrap();
    assert_eq!(history.len(), 3);
    assert!(history.iter().all(|version| !version.message.is_empty()));
    assert_eq!(object.branches().await.unwrap().len(), 2);
    assert_eq!(store.relations(plan.id).await.unwrap().len(), 4);
    for (name, count) in collections.into_iter().zip([3, 4]) {
        let collection = find(store, name).await;
        assert_eq!(collection.kind, "system/collection");
        let members = Query {
            collection: Some(collection.id),
            ..Query::default()
        };
        assert_eq!(store.query(&members).await.unwrap().len(), count);
    }
}

#[test]
fn new_disk() {
    run(async {
        let disk = Disk::new(16);
        let service = start(&[&disk], "de");
        let store = open(&service).await;
        let medium = store.medium().await.unwrap();
        assert_eq!((medium.place, medium.disk.as_str()), (Place::Disk, "RAM"));
        let plan = find(&store, "Pflanzplan").await;
        check_first_objects(
            &store,
            &plan,
            ["Erste Schritte", "Beispiel: Balkon bepflanzen"],
        )
        .await;
        let welcome = find(&store, "Willkommen bei Synordel").await;
        let welcome = store
            .open(welcome.id, READ, "test")
            .await
            .unwrap()
            .into_client();
        let text = welcome.read(0, u32::MAX).await.unwrap();
        assert!(
            String::from_utf8(text)
                .unwrap()
                .starts_with("Synordel kennt keine")
        );
        for picture in ["Das Zeichen von Synordel", "Skizze vom Balkon"] {
            let picture = find(&store, picture).await;
            assert_eq!(picture.kind, "image/png");
            let picture = store
                .open(picture.id, READ, "test")
                .await
                .unwrap()
                .into_client();
            assert!(picture.read(0, 8).await.unwrap() == b"\x89PNG\r\n\x1a\n");
        }

        // The next start finds the same, in whatever language.
        store.set_recovery(plan.id, true).await.unwrap();
        store.erase(plan.id).await.unwrap();
        let before = names(&store).await;
        assert_eq!(service.terminate().await, 0);
        let service = start(&[&disk], "en");
        let store = open(&service).await;
        assert_eq!(names(&store).await, before);
        assert_eq!(before.len(), 8);
    });
}

#[test]
fn english() {
    run(async {
        let store = open(&start(&[&Disk::new(16)], "en-GB")).await;
        let plan = find(&store, "Planting plan").await;
        let collections = ["First steps", "Example: planting the balcony"];
        check_first_objects(&store, &plan, collections).await;
    });
}

#[test]
fn without_a_disk() {
    run(async {
        let service = start(&[], "de");
        let store = open(&service).await;
        assert_eq!(store.medium().await.unwrap().place, Place::NoDisk);
        assert_eq!(names(&store).await.len(), 9);
        assert_eq!(service.terminate().await, 0);
    });
}

#[test]
fn never_overwrites_what_it_does_not_know() {
    run(async {
        let head = FIRST * 512;
        let size = 16 << 20;
        for (place, at, data) in [
            // Another file system, at different places
            (Place::Foreign, head, &b"\xebX\x90mkfs.fat"[..]),
            (Place::Foreign, head + 1080, &[0x53, 0xef]),
            (Place::Foreign, head + 0x10040, b"_BHRfS_M"),
            (Place::Foreign, head + size - 4096, b"\xfc\x4e\x2b\xa9"),
            // A store that is broken, one of the future
            (Place::Damaged, head, b"SYNSTORE\x01\0\0\0"),
            // The other place of the superblock, but not only that
            (
                Place::Damaged,
                head + (16 << 12),
                &[&b"SYNSTORE\x01\0\0\0"[..], &[1; 4096]].concat(),
            ),
            // No partition of ours
            (Place::NoPartition, 512, &[0; 512 * 33]),
        ] {
            let disk = Disk::new(16);
            disk.poke(at, data);
            if place == Place::NoPartition {
                disk.poke(disk.content().len() - 512, &[0; 512]);
            }
            let before = disk.content();
            let service = start(&[&disk], "de");
            let store = open(&service).await;
            assert_eq!(store.medium().await.unwrap().place, place, "at {at}");
            // Works, but not on the disk.
            assert_eq!(names(&store).await.len(), 9);
            assert_eq!(service.terminate().await, 0);
            assert!(disk.content() == before, "{place:?} was changed");
        }
    });
}

#[test]
fn finds_the_store_among_several_disks() {
    run(async {
        let (first, second, foreign) = (Disk::new(16), Disk::new(16), Disk::new(16));
        foreign.poke(FIRST * 512, b"something");
        let service = start(&[&second], "de");
        let store = open(&service).await;
        let note = find(&store, "Pflanzplan").await;
        service.terminate().await;
        // An empty partition before it does not matter.
        let service = start(&[&first, &foreign, &second], "de");
        let store = open(&service).await;
        assert_eq!(store.info(note.id).await.unwrap(), note);
        service.terminate().await;
        assert_eq!(first.writes.get(), 0);
        // Next to something unknown, nothing new is made.
        let store = open(&start(&[&first, &foreign], "de")).await;
        assert_eq!(store.medium().await.unwrap().place, Place::Foreign);
        assert_eq!(first.writes.get(), 0);
    });
}

/// The power goes after each single write of the first start.
#[test]
fn interrupted_first_start() {
    run(async {
        let complete = Disk::new(16);
        let service = start(&[&complete], "de");
        open(&service).await;
        let writes = complete.writes.get();
        service.kill();
        assert!(writes > 20, "{writes}");
        for cut in 0..writes {
            for seed in 1..4 {
                let disk = Disk::new(16);
                disk.cut_after.set(Some(cut));
                let service = start(&[&disk], "de");
                common::eventually("the cut", async || disk.writes.get() == cut).await;
                service.kill();
                let disk = disk.after_power_loss(seed * 7919 + cut as u64);
                let service = start(&[&disk], "de");
                let store = open(&service).await;
                assert_eq!(
                    store.medium().await.unwrap().place,
                    Place::Disk,
                    "{cut} {seed}"
                );
                let plan = find(&store, "Pflanzplan").await;
                let collections = ["Erste Schritte", "Beispiel: Balkon bepflanzen"];
                check_first_objects(&store, &plan, collections).await;
                service.kill();
            }
        }
    });
}
