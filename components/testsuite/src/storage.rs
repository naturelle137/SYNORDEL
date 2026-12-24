//! Disk driver and object store in the running system.

use alloc::vec::Vec;
use alloc::{format, vec};
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::block::Block;
use synordel_contracts::block::block::{self, BlockError};
use synordel_contracts::common::Origin;
use synordel_contracts::components::components;
use synordel_contracts::storage::object_store::{self, Place};
use synordel_contracts::storage::{ObjectStore, Query, StoreError};
use synordel_rt::exec::{join, join_all};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{Access, Mapping, Memory, Rights, Startup, info};

use crate::load::{ALL, WORKERS, Worker, sample};
use crate::{Outcome, check, text};

/// Disk without a partition, for tests of the driver alone. See
/// `cargo xtask test system`.
const TEST_DISK: &str = "SYNORDEL-TEST";
const MIB: usize = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(30);

fn megabytes(bytes: usize, start: Instant) -> u128 {
    bytes as u128 * 1000 / start.elapsed().as_nanos().max(1)
}

struct TestDisk {
    disk: block::Client,
    info: block::Info,
    id: u32,
    memory: Mapping,
}

impl TestDisk {
    async fn open(startup: &Startup) -> Outcome<TestDisk> {
        for instance in startup.instances("disk").await.map_err(text)? {
            let disk = startup.connect_instance::<Block>("disk", instance).await;
            let disk = disk.map_err(text)?;
            let info = disk.info().await.map_err(text)?;
            if info.serial == TEST_DISK {
                let buffer = disk.allocate_buffer(4 * MIB as u64).await.map_err(text)?;
                let memory = buffer.buffer.map(Access::ReadWrite).map_err(text)?;
                return Ok(TestDisk {
                    disk,
                    info,
                    id: buffer.id,
                    memory,
                });
            }
        }
        Err("there is no disk for tests".into())
    }

    /// Transfers `count` pieces of `size` bytes, `at_once` at the same time.
    /// Piece *i* is at position `place(i)` on the disk, in pieces.
    async fn run(
        &self,
        write: bool,
        size: usize,
        count: usize,
        at_once: usize,
        place: impl Fn(usize) -> usize,
    ) -> Outcome {
        let blocks = (size / self.info.block_size as usize) as u32;
        let (disk, id, place) = (&self.disk, self.id, &place);
        let workers = (0..at_once).map(|worker| async move {
            for index in (worker..count).step_by(at_once) {
                let lba = place(index) as u64 * u64::from(blocks);
                let offset = (index * size % (4 * MIB)) as u64;
                if write {
                    disk.write(id, offset, lba, blocks).await?;
                } else {
                    disk.read(id, offset, lba, blocks).await?;
                }
            }
            Ok::<(), CallError<BlockError>>(())
        });
        for result in join_all(workers).await {
            result.map_err(text)?;
        }
        Ok(())
    }
}

/// The driver with a disk of its own that has blocks of 4096 bytes.
pub async fn disk(startup: &Startup) -> Outcome {
    let mut test = TestDisk::open(startup).await?;
    let info = &test.info;
    check!(
        info.block_size == 4096 && info.blocks >= 1 << 16,
        "{info:?}"
    );
    let beyond = test.disk.read(test.id, 0, info.blocks, 1).await;
    check!(beyond == Err(CallError::Service(BlockError::OutOfRange)));

    let data = sample(4 * MIB, 1);
    test.memory.as_mut_slice().copy_from_slice(&data);
    test.run(true, 64 << 10, 64, 64, |index| index + 3).await?;
    test.disk.flush().await.map_err(text)?;
    test.memory.as_mut_slice().fill(0);
    // In other pieces than it was written
    test.run(false, 128 << 10, 32, 32, |index| index).await?;
    let start = 3 * (64 << 10);
    check!(test.memory.as_slice()[start..] == data[..4 * MIB - start]);

    let rounds = [
        ("write 128 KiB, 16 at once", true, 128 << 10, 4096, 16),
        ("read 128 KiB, 16 at once", false, 128 << 10, 4096, 16),
        ("read 4 KiB, 64 at once", false, 4096, 32768, 64),
        ("read 4 KiB, one after the other", false, 4096, 4096, 1),
        ("write 4 KiB, one after the other", true, 4096, 4096, 1),
    ];
    for (name, write, size, count, at_once) in rounds {
        let start = Instant::now();
        // Not in order, but every place once
        let place = |index: usize| index * 7919 % count;
        test.run(write, size, count, at_once, place).await?;
        if size > 4096 {
            info!("bench disk {name} {} MB/s", megabytes(size * count, start));
        } else if at_once > 1 {
            let rate = count as u128 * 1_000_000_000 / start.elapsed().as_nanos();
            info!("bench disk {name} {rate} 1/s");
        } else {
            let time = start.elapsed().as_nanos() / count as u128;
            info!("bench disk {name} {time} ns");
        }
    }
    let start = Instant::now();
    for index in 0..50 {
        test.run(true, 4096, 1, 1, |_| index).await?;
        test.disk.flush().await.map_err(text)?;
    }
    let time = start.elapsed().as_micros() / 50;
    info!("bench disk write 4 KiB and flush {time} us");
    Ok(())
}

async fn connect(startup: &Startup) -> Outcome<object_store::Client> {
    let store = startup.connect::<ObjectStore>("objects");
    let store = timeout(PATIENCE, store).await.map_err(text)?;
    store.map_err(text)
}

/// The store of the machine and what it can do.
pub async fn objects(startup: &Startup) -> Outcome {
    let store = connect(startup).await?;
    let medium = store.medium().await.map_err(text)?;
    check!(medium.place == Place::Disk, "{medium:?}");
    let all = Query::default();
    let first = store.query(&all).await.map_err(text)?;
    for (kind, count) in [("text/note", 5), ("system/collection", 2), ("image/png", 2)] {
        let found = first.iter().filter(|object| object.kind == kind).count();
        check!(found >= count, "{found} objects of kind {kind}");
    }

    const LARGE: usize = 16 * MIB;
    let made = store
        .create("test/large", "Large", &[], &[], Origin::User, "")
        .await
        .map_err(text)?;
    let object = store.open(made.id, ALL, "").await.map_err(text)?;
    let object = object.into_client();
    let data = sample(LARGE, 7);
    let memory = Memory::create(LARGE).map_err(text)?;
    memory.write(0, &data).map_err(text)?;
    let start = Instant::now();
    let version = object.commit_memory(made.head, memory, LARGE as u64, "");
    let version = version.await.map_err(text)?;
    info!("bench store write 16 MiB {} MB/s", megabytes(LARGE, start));
    let start = Instant::now();
    let content = object.content(Some(version.id)).await.map_err(text)?;
    info!("bench store read 16 MiB {} MB/s", megabytes(LARGE, start));
    let content = content.data.map(Access::Read).map_err(text)?;
    check!(content.as_slice() == data, "the content has changed");

    // Clients cannot take the memory the store needs for itself.
    let mut held = Vec::new();
    let refused = loop {
        match object.content(None).await {
            Ok(content) => held.push(content.data),
            Err(error) => break error,
        }
        check!(held.len() < 100, "there is no limit");
    };
    check!(
        refused == CallError::Service(StoreError::Invalid),
        "{refused:?}"
    );
    check!(held.len() > 4, "only {} times", held.len());
    // Nor with as many copies at once as a connection can ask for.
    let memory = Memory::create(MIB).map_err(text)?;
    memory.write(0, &sample(MIB, 9)).map_err(text)?;
    let copies = (0..64).map(|_| async {
        let memory = memory.duplicate(Rights::SAME).map_err(text)?;
        let result = object.commit_memory(version.id, memory, MIB as u64, "");
        Ok::<_, alloc::string::String>(result.await)
    });
    let mut committed = 0;
    for result in join_all(copies).await {
        match result? {
            Ok(_) => committed += 1,
            Err(CallError::Service(StoreError::Conflict)) => {}
            Err(error) => return Err(text(error)),
        }
    }
    check!(committed == 1, "{committed} of the same base");
    held.clear();
    object.content(None).await.map_err(text)?;

    // A note of a page in which one word changes, as while somebody types.
    let words = "Der Balkon soll von Mai bis Oktober blühen. ".repeat(60);
    let note = store
        .create(
            "text/note",
            "Speed",
            words.as_bytes(),
            &[],
            Origin::User,
            "",
        )
        .await
        .map_err(text)?;
    let object = store.open(note.id, ALL, "").await.map_err(text)?;
    let object = object.into_client();
    let mut head = note.head;
    let mut times = Vec::new();
    for round in 0..200 {
        let content = format!("{words}{round}");
        let start = Instant::now();
        let version = object.commit(head, content.as_bytes(), "").await;
        head = version.map_err(text)?.id;
        times.push(start.elapsed());
    }
    times.sort();
    info!("bench store save a note {} us", times[100].as_micros());
    info!(
        "bench store save a note, slowest of 200 {} us",
        times[199].as_micros()
    );
    let start = Instant::now();
    for _ in 0..1000 {
        object.info().await.map_err(text)?;
    }
    info!(
        "bench store information {} ns",
        start.elapsed().as_nanos() / 1000
    );
    let query = Query {
        text: "Balkon".into(),
        ..Query::default()
    };
    let start = Instant::now();
    let found = store.query(&query).await.map_err(text)?;
    info!("bench store search {} us", start.elapsed().as_micros());
    check!(found.iter().any(|object| object.id == note.id));
    for id in [made.id, note.id] {
        store.set_recovery(id, true).await.map_err(text)?;
        store.erase(id).await.map_err(text)?;
    }
    Ok(())
}

async fn workers(store: &object_store::Client) -> Outcome<Vec<Worker>> {
    let mut workers = vec![];
    for who in 0..WORKERS {
        workers.push(Worker::open(store, who).await?);
    }
    Ok(workers)
}

async fn restarts(control: &components::Client, id: &str) -> Outcome<u32> {
    let list = control.list().await.map_err(text)?;
    let info = list.into_iter().find(|info| info.id == id);
    Ok(info.ok_or("no such component")?.restarts)
}

/// The driver ends under load, by force and in order; clients of the store do
/// not notice.
pub async fn driver_ends(startup: &Startup, control: &components::Client) -> Outcome {
    const ROUNDS: usize = 10;
    let store = connect(startup).await?;
    let mut workers = workers(&store).await?;
    let before = restarts(control, "storage").await?;
    let done = core::cell::Cell::new(false);
    let ends = async {
        for round in 0..ROUNDS {
            // In the middle of something, at different places
            sleep(Duration::from_micros(3000 + 1700 * round as u64)).await;
            let end = match round % 2 {
                0 => control.terminate("nvme").await,
                _ => control.restart("nvme").await,
            };
            end.map_err(text)?;
        }
        done.set(true);
        Ok::<(), alloc::string::String>(())
    };
    let (store, done) = (&store, &done);
    let work = workers.iter_mut().map(|worker| async move {
        let mut slowest = Duration::ZERO;
        while !done.get() {
            let start = Instant::now();
            worker.step(store).await.map_err(text)?;
            slowest = slowest.max(start.elapsed());
        }
        Ok::<_, alloc::string::String>(slowest)
    });
    let (results, ends) = join(join_all(work), ends).await;
    ends?;
    let mut slowest = Duration::ZERO;
    for result in results {
        slowest = slowest.max(result?);
    }
    info!(
        "bench store slowest change while the driver ends {} us",
        slowest.as_micros()
    );
    // Without a request under way: the first one after the end is a write, as
    // all that has to be read is in memory.
    for _ in 0..3 {
        control.restart("nvme").await.map_err(text)?;
        workers[0].step(store).await.map_err(text)?;
    }
    for worker in &workers {
        check!(worker.check(store).await? == worker.number);
    }
    let after = restarts(control, "storage").await?;
    check!(after == before, "the store ended {} times", after - before);
    let damaged = store.verify().await.map_err(text)?;
    check!(damaged == 0, "{damaged} chunks are damaged");
    Ok(())
}

/// The store itself ends under load. What was answered is there afterwards; a
/// change that was not answered may be there or not, but never by half.
pub async fn store_ends(startup: &Startup, control: &components::Client) -> Outcome {
    const ROUNDS: u64 = 8;
    let mut total = Duration::ZERO;
    for round in 0..ROUNDS {
        let store = connect(startup).await?;
        let mut workers = workers(&store).await?;
        let end = async {
            sleep(Duration::from_micros(5000 + 2300 * round)).await;
            control.terminate("storage").await.map_err(text)
        };
        let store = &store;
        let work = workers.iter_mut().map(|worker| async move {
            loop {
                match worker.step(store).await {
                    Ok(()) => {}
                    Err(CallError::Disconnected) => return Ok(()),
                    Err(error) => return Err(text(error)),
                }
            }
        });
        let (results, end) = join(join_all(work), end).await;
        end?;
        for result in results {
            result?;
        }
        let start = Instant::now();
        let store = connect(startup).await?;
        store.info(Default::default()).await.err();
        total += start.elapsed();
        for worker in &workers {
            let found = worker.check(&store).await?;
            check!(
                (worker.number..=worker.number + 1).contains(&found),
                "round {round}: state {found} after {}",
                worker.number
            );
        }
        check!(store.verify().await == Ok(0));
    }
    info!(
        "bench store back after its end {} us",
        total.as_micros() / u128::from(ROUNDS)
    );
    Ok(())
}
