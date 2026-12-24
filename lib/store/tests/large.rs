//! Content far larger than any buffer, and numbers for `--ignored`.

mod common;
use std::time::Instant;

use common::*;
use synordel_store::*;

/// Position-dependent data that can be produced anywhere without storing it.
fn fill(offset: u64, out: &mut [u8]) {
    for (i, chunk) in out.chunks_mut(8).enumerate() {
        let word = Rng::new((offset / 8 + i as u64) ^ 0x5bd1_e995).next();
        chunk.copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
    }
}

#[test]
fn quarter_of_a_gigabyte_is_streamed_and_shared() {
    run(async {
        const SIZE: u64 = 256 << 20;
        const EDIT: u64 = 100 << 20;
        let store = fresh((SIZE + (40 << 20)) / BLOCK_SIZE as u64).await;
        let start = Instant::now();
        let write = |edited: bool| {
            let store = store.clone();
            async move {
                let mut writer = store.writer();
                let mut buffer = vec![0; 1 << 20];
                for offset in (0..SIZE).step_by(buffer.len()) {
                    fill(offset, &mut buffer);
                    if edited && offset == EDIT {
                        buffer[10..20].copy_from_slice(b"different!");
                    }
                    writer.write(&buffer).await.unwrap();
                }
                writer.finish().await.unwrap()
            }
        };
        let content = write(false).await;
        assert_eq!(content.size(), SIZE);
        let o = store
            .create("video/mp4", "film", content, vec![], cause(""))
            .await
            .unwrap()
            .value;
        println!("written in {:?}", start.elapsed());
        let first = store.stats();
        // A second version with a small change needs little more space.
        let content = write(true).await;
        store
            .commit(o.id, o.head, content, cause("edit"))
            .await
            .unwrap();
        collect_all(&store).await;
        let second = store.stats();
        assert!(second.used - first.used < 1 << 20, "{first:?} {second:?}");
        assert!(second.deduplicated > SIZE - (2 << 20));

        let store = mount(store.io().clone(), 3).await.unwrap();
        for (version, edited) in [(None, true), (Some(o.head), false)] {
            let reader = store.open(o.id, version).await.unwrap();
            assert_eq!(reader.size(), SIZE);
            let mut got = vec![0; 1_000_003];
            let mut expected = vec![0; 1_000_003 + 8];
            let mut offset = 0;
            while offset < SIZE {
                let n = reader.read_at(offset, &mut got).await.unwrap();
                let aligned = offset / 8 * 8;
                fill(aligned, &mut expected);
                let skip = (offset - aligned) as usize;
                let expected = &mut expected[skip..skip + n];
                if edited {
                    for (i, byte) in b"different!".iter().enumerate() {
                        let at = EDIT + 10 + i as u64;
                        if (offset..offset + n as u64).contains(&at) {
                            expected[(at - offset) as usize] = *byte;
                        }
                    }
                }
                assert!(got[..n] == *expected, "at {offset}");
                offset += n as u64;
            }
            assert_eq!(reader.read_at(SIZE, &mut got).await, Ok(0));
        }
        println!("read back after {:?}", start.elapsed());
        assert_consistent(&store, "written").await;
        store.set_recovery(o.id, true, cause("")).await.unwrap();
        store.erase(o.id).await.unwrap();
        collect_all(&store).await;
        assert_eq!(store.stats().chunks, 0);
        assert!(store.stats().used < 1 << 20);
        assert_consistent(&store, "erased").await;
    });
}

/// `cargo test --release -p synordel-store --test large -- --ignored --nocapture`
#[test]
#[ignore = "prints performance numbers, needs a release build"]
fn performance() {
    run(async {
        const OBJECTS: usize = 100_000;
        let store = fresh(1 << 18).await;
        let mut rng = Rng::new(1);
        let syllables = [
            "ka", "ro", "mi", "ste", "nu", "ber", "lo", "fa", "gen", "tu",
        ];
        let word = |rng: &mut Rng| {
            let n = 2 + rng.below(3);
            (0..n).map(|_| *rng.pick(&syllables)).collect::<String>()
        };
        let collection = store
            .create("system/collection", "Sammlung", "", vec![], cause(""))
            .await
            .unwrap()
            .value;
        let start = Instant::now();
        let mut ids = vec![];
        while ids.len() < OBJECTS {
            let mut tx = store.begin(cause("import"));
            for _ in 0..100 {
                let name = format!("{} {}", word(&mut rng), ids.len());
                let text: Vec<String> = (0..60).map(|_| word(&mut rng)).collect();
                let id = tx
                    .create("text/note", &name, text.join(" ").into_bytes(), vec![])
                    .await
                    .unwrap();
                tx.relate(Relation {
                    source: collection.id,
                    target: id,
                    kind: CONTAINS.into(),
                    origin: Origin::User,
                    confidence: 100,
                    time: 0,
                })
                .unwrap();
                ids.push(id);
            }
            tx.commit().await.unwrap();
        }
        let took = start.elapsed();
        println!(
            "import: {OBJECTS} notes of 60 words in {took:.1?}, {:.0}/s, {} MiB used",
            OBJECTS as f64 / took.as_secs_f64(),
            store.stats().used >> 20
        );

        let disk = store.io().clone();
        drop(store);
        let (reads, _) = disk.transfers();
        let start = Instant::now();
        let store = mount(disk.clone(), 3).await.unwrap();
        println!(
            "mount: {:?}, {} blocks read",
            start.elapsed(),
            disk.transfers().0 - reads
        );
        assert!(start.elapsed().as_millis() < 300);
        let start = Instant::now();
        let recent = Query {
            limit: 50,
            ..Query::default()
        };
        assert_eq!(store.query(&recent).await.unwrap().len(), 50);
        println!("mount to first 50 objects: {:?}", start.elapsed());

        for (what, text, limit) in [
            ("rare number in name", "98765", 50),
            ("part of a word", "karomi", 50),
            ("two words", "karomi stenu", 50),
            ("one letter", "k", 50),
        ] {
            for run in ["cold", "warm"] {
                let query = Query {
                    text: text.into(),
                    limit,
                    ..Query::default()
                };
                let start = Instant::now();
                let found = store.query(&query).await.unwrap().len();
                println!("search {what} ({run}): {found} in {:?}", start.elapsed());
            }
        }
        let query = Query {
            collection: Some(collection.id),
            limit: 50,
            ..Query::default()
        };
        let start = Instant::now();
        store.query(&query).await.unwrap();
        println!("collection of {OBJECTS}: {:?}", start.elapsed());

        let start = Instant::now();
        for _ in 0..20_000 {
            store.info(*rng.pick(&ids)).await.unwrap();
        }
        println!("info: {:?} each", start.elapsed() / 20_000);

        for (what, edits) in [("one word", 1), ("every word", 60)] {
            let mut took = std::time::Duration::ZERO;
            let mut blocks = 0;
            for _ in 0..1000 {
                let id = *rng.pick(&ids);
                let text = store.read(id, None).await.unwrap();
                let text = String::from_utf8(text).unwrap();
                let mut words: Vec<String> = text.split(' ').map(String::from).collect();
                for _ in 0..edits {
                    let at = rng.below(words.len());
                    words[at] = word(&mut rng);
                }
                let head = store.info(id).await.unwrap().head;
                let writes = disk.transfers().1;
                let start = Instant::now();
                store
                    .commit(id, head, words.join(" ").as_str(), cause("edit"))
                    .await
                    .unwrap();
                took += start.elapsed();
                blocks += disk.transfers().1 - writes;
            }
            println!(
                "commit of a note, {what} changed: {:?}, {} blocks written",
                took / 1000,
                blocks / 1000
            );
        }

        let data = rng.bytes(256 << 20);
        let start = Instant::now();
        let o = store
            .create("a/b", "big", data.clone(), vec![], cause(""))
            .await
            .unwrap()
            .value;
        let rate = |t: std::time::Duration| 256.0 / t.as_secs_f64();
        println!("write 256 MiB: {:.0} MiB/s", rate(start.elapsed()));
        let start = Instant::now();
        assert!(store.read(o.id, None).await.unwrap() == data);
        println!("read 256 MiB: {:.0} MiB/s", rate(start.elapsed()));
        let start = Instant::now();
        let v = store.verify().await.unwrap();
        println!("verify: {} pages, {:?}", v.pages, start.elapsed());
        let start = Instant::now();
        store.snapshot("now").await.unwrap();
        println!("snapshot: {:?}", start.elapsed());
        let start = Instant::now();
        store
            .set_recovery(collection.id, true, cause(""))
            .await
            .unwrap();
        store.erase(collection.id).await.unwrap();
        let erased = start.elapsed();
        let mut longest = std::time::Duration::ZERO;
        loop {
            let step = Instant::now();
            let more = store.gc_step(256).await.unwrap().more;
            longest = longest.max(step.elapsed());
            if !more {
                break;
            }
        }
        println!(
            "erase a collection of {OBJECTS}: {erased:?}, cleaned up after {:?}, longest step {longest:?}",
            start.elapsed()
        );
        let report = store.check().await.unwrap();
        assert!(report.problems.is_empty(), "{:?}", report.problems);
    });
}
