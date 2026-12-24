//! Damaged and full devices.

mod common;
use common::*;
use synordel_store::*;

async fn sample(blocks: u64) -> (Store<std::rc::Rc<MemDisk>>, Vec<ObjectId>) {
    let store = fresh(blocks).await;
    let mut rng = Rng::new(5);
    let mut ids = vec![];
    for i in 0..40 {
        let (kind, data) = match i % 4 {
            0 => ("text/note", rng.prose(50)),
            1 => ("text/note", rng.prose(3000)),
            2 => ("a/b", rng.bytes(20_000)),
            _ => ("a/b", rng.bytes(400_000)),
        };
        let name = format!("Objekt {i}");
        let o = store
            .create(kind, &name, data, vec![], cause(""))
            .await
            .unwrap()
            .value;
        if i % 5 == 0 {
            store.commit(o.id, o.head, "neu", cause("")).await.unwrap();
        }
        ids.push(o.id);
    }
    store.snapshot("s").await.unwrap();
    store.rename(ids[0], "anders", cause("")).await.unwrap();
    (store, ids)
}

/// Uses a damaged store like a user would. Errors are fine, wrong content
/// and panics are not.
async fn exercise(disk: std::rc::Rc<MemDisk>, good: &[(ObjectId, Vec<u8>)]) -> bool {
    let Ok(store) = mount(disk, 3).await else {
        return true;
    };
    let mut hit = false;
    for (id, content) in good {
        match store.read(*id, None).await {
            Ok(data) => assert!(data == *content, "wrong content for {id:?}"),
            Err(e) => {
                assert!(matches!(e, Error::Corrupt | Error::NotFound), "{e}");
                hit = true;
            }
        }
        let _ = store.info(*id).await;
        let _ = store.versions(*id).await;
        let _ = store.relations(*id).await;
    }
    for text in ["", "objekt", "neu"] {
        let query = Query {
            text: text.into(),
            ..Query::default()
        };
        hit |= store.query(&query).await.is_err();
    }
    let _ = store
        .create("a/b", "x", vec![1; 50_000], vec![], cause(""))
        .await;
    let _ = store.set_recovery(good[1].0, true, cause("")).await;
    let _ = store.erase(good[1].0).await;
    let _ = store.gc_step(1000).await;
    let _ = store.compact_step(1000).await;
    let _ = store.check().await;
    if let Ok(v) = store.verify().await {
        hit |= v.damaged_chunks + v.damaged_pages > 0;
    }
    hit
}

#[test]
fn bit_flips_are_detected_and_never_panic() {
    run(async {
        let (store, ids) = sample(4096).await;
        let mut good = vec![];
        for id in ids {
            good.push((id, store.read(id, None).await.unwrap()));
        }
        // The device as it is, once per attempt.
        let mut image = Image::new();
        let mut used = vec![];
        for block in 0..4096 {
            let mut data = vec![0; BLOCK_SIZE];
            store.io().read(block, &mut data).await.unwrap();
            if data.iter().any(|b| *b != 0) {
                used.push(block);
                image.insert(block, data.into());
            }
        }
        let mut rng = Rng::new(11);
        let mut noticed = 0;
        for round in 0..400 {
            let mut damaged = image.clone();
            for _ in 0..1 + round % 3 {
                let block = *rng.pick(&used);
                let mut data = damaged[&block].to_vec();
                match rng.below(3) {
                    0 => data[rng.below(BLOCK_SIZE)] ^= 1 << rng.below(8),
                    1 => data[rng.below(BLOCK_SIZE)..].fill(0),
                    _ => data = rng.bytes(BLOCK_SIZE),
                }
                damaged.insert(block, data.into());
            }
            noticed += exercise(image_to_disk(&damaged, 4096), &good).await as usize;
        }
        println!("{noticed} of 400 damaged devices had visible damage");
        assert!(noticed > 200);
    });
}

#[test]
fn a_damaged_superblock_falls_back() {
    run(async {
        let (store, _) = sample(4096).await;
        let generation = store.device().generation;
        // Each slot with its copy.
        for slot in [0, 16] {
            let mut image = Image::new();
            for block in 0..4096 {
                let mut data = vec![0; BLOCK_SIZE];
                store.io().read(block, &mut data).await.unwrap();
                image.insert(block, data.into());
            }
            for block in [slot, slot + 8] {
                image.insert(block, vec![0x5a; BLOCK_SIZE].into());
            }
            let other = mount(image_to_disk(&image, 4096), 3).await.unwrap();
            let expected = generation - u64::from((slot == 16) == (generation % 2 == 1));
            assert_eq!(other.device().generation, expected);
            assert_consistent(&other, "fallback").await;
        }
    });
}

#[test]
fn storing_damaged_content_again_heals_it() {
    run(async {
        let store = fresh(4096).await;
        let data = Rng::new(1).bytes(300_000);
        let o = store
            .create("a/b", "x", data.clone(), vec![], cause(""))
            .await
            .unwrap()
            .value;
        // Find the content on the device and break it.
        let mut block = vec![0; BLOCK_SIZE];
        for n in 0..4096 {
            store.io().read(n, &mut block).await.unwrap();
            if block == data[..BLOCK_SIZE] {
                store.io().write(n, &[1; BLOCK_SIZE]).await.unwrap();
            }
        }
        let store = mount(store.io().clone(), 4).await.unwrap();
        let broken = store.read(o.id, None).await;
        assert_eq!(broken.unwrap_err(), Error::Corrupt);
        let v = store.verify().await.unwrap();
        assert_eq!((v.damaged_chunks, v.damaged_pages), (1, 0));
        store
            .create("a/b", "again", data.clone(), vec![], cause(""))
            .await
            .unwrap();
        assert!(store.read(o.id, None).await.unwrap() == data);
        assert_eq!(store.verify().await.unwrap().damaged_chunks, 0);
        assert_consistent(&store, "healed").await;
    });
}

#[test]
fn a_full_store_refuses_and_recovers() {
    run(async {
        for blocks in [256, 1024, 5000] {
            let mut store = fresh(blocks).await;
            let mut rng = Rng::new(blocks);
            for round in 0..5 {
                let mut ids = vec![];
                let mut failures = 0;
                while failures < 6 {
                    let size = 1 + rng.below(90_000) / (1 + failures * failures * 9);
                    let data = rng.bytes(size);
                    let made = store
                        .create("a/b", "voll", data.clone(), vec![], cause(""))
                        .await;
                    match made {
                        Ok(made) => ids.push((made.value.id, data)),
                        Err(Error::NoSpace) => failures += 1,
                        Err(e) => panic!("{e}"),
                    }
                }
                assert!(ids.len() > 2, "{blocks}: {:?}", store.stats());
                let stats = store.stats();
                assert!(stats.used * 10 > stats.capacity * 6, "{stats:?}");
                assert_consistent(&store, "full").await;
                // Everything is still there, also after a new mount.
                store = mount(store.io().clone(), round).await.unwrap();
                for (id, data) in &ids {
                    assert!(store.read(*id, None).await.unwrap() == *data);
                }
                // Deleting works although nothing else does.
                for (id, _) in &ids {
                    store.set_recovery(*id, true, cause("")).await.unwrap();
                }
                for (id, _) in &ids {
                    store.erase(*id).await.unwrap();
                }
                collect_all(&store).await;
                assert_eq!(store.stats().objects, 0);
                assert_consistent(&store, "emptied").await;
            }
        }
    });
}

#[test]
fn fragmented_space_is_used_and_compacted() {
    run(async {
        let store = fresh(4096).await;
        let mut rng = Rng::new(3);
        // Single blocks, every other one freed: holes of one block.
        let mut small = vec![];
        loop {
            let data = rng.bytes(4000);
            match store.create("a/b", "x", data, vec![], cause("")).await {
                Ok(o) => small.push(o.value.id),
                Err(Error::NoSpace) => break,
                Err(e) => panic!("{e}"),
            }
        }
        for id in small.iter().step_by(2) {
            store.set_recovery(*id, true, cause("")).await.unwrap();
            store.erase(*id).await.unwrap();
        }
        let data = rng.bytes(1_000_000);
        let big = store
            .create("a/b", "big", data.clone(), vec![], cause(""))
            .await
            .unwrap()
            .value;
        assert!(store.read(big.id, None).await.unwrap() == data);
        for id in small.iter().skip(1).step_by(2) {
            store.set_recovery(*id, true, cause("")).await.unwrap();
            store.erase(*id).await.unwrap();
        }
        collect_all(&store).await;
        let mut moved = 0;
        loop {
            let step = store.compact_step(3).await.unwrap();
            moved += step.done;
            assert_consistent(&store, "compacting").await;
            if !step.more {
                break;
            }
        }
        assert!(moved > 0);
        assert_eq!(store.compact_step(100).await.unwrap().done, 0);
        let store = mount(store.io().clone(), 3).await.unwrap();
        assert!(store.read(big.id, None).await.unwrap() == data);
    });
}

#[test]
fn a_full_store_with_snapshots_recovers() {
    run(async {
        let store = fresh(2048).await;
        let mut rng = Rng::new(9);
        for round in 0..4 {
            let mut ids = vec![];
            loop {
                let data = rng.bytes(rng.clone().below(60_000));
                match store.create("a/b", "x", data, vec![], cause("")).await {
                    Ok(o) => ids.push(o.value.id),
                    Err(Error::NoSpace) => break,
                    Err(e) => panic!("{e}"),
                }
                if ids.len() % 10 == 5 {
                    match store.snapshot("s").await {
                        Ok(_) | Err(Error::NoSpace) => {}
                        Err(e) => panic!("{e}"),
                    }
                }
            }
            assert!(store.snapshots().await.unwrap().len() > 1);
            assert_consistent(&store, "full").await;
            // Snapshots keep everything, so they have to go first.
            for s in store.snapshots().await.unwrap() {
                store.delete_snapshot(s.generation).await.unwrap();
            }
            collect_all(&store).await;
            for id in ids {
                store.set_recovery(id, true, cause("")).await.unwrap();
                store.erase(id).await.unwrap();
            }
            collect_all(&store).await;
            assert_eq!(store.stats().chunks, 0, "round {round}");
            assert_consistent(&store, "emptied").await;
        }
    });
}

#[test]
fn an_oversized_transaction_is_refused_as_a_whole() {
    run(async {
        let options = Options {
            max_transaction_pages: 24,
            ..Options::default()
        };
        let disk = fresh(8192).await.io().clone();
        let store = Store::mount(disk, Box::new(TestEnv::new(3)), options)
            .await
            .unwrap();
        let mut ids = vec![];
        for _ in 0..600 {
            let made = store.create("text/note", "wort", "a b", vec![], cause(""));
            ids.push(made.await.unwrap().value.id);
        }
        let before = dump(&store.view()).await.unwrap();
        let mut tx = store.begin(cause("too much"));
        for id in &ids {
            tx.rename(*id, "anders").unwrap();
        }
        assert_eq!(tx.commit().await.unwrap_err(), Error::TooLarge);
        assert_eq!(dump(&store.view()).await.unwrap(), before);
        // Collecting adapts to the budget by itself.
        for id in &ids {
            store.set_recovery(*id, true, cause("")).await.unwrap();
            store.erase(*id).await.unwrap();
        }
        collect_all(&store).await;
        assert_consistent(&store, "end").await;
    });
}
