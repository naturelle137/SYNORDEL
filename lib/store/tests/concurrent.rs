//! Several tasks on one store whose device takes its time, as in the
//! storage service: readers go on while others write, and every reader sees
//! one consistent state.

mod common;
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use common::*;
use synordel_store::*;

/// Every request completes only after a random number of polls; writes take
/// effect at their completion.
struct SlowDisk {
    disk: MemDisk,
    rng: RefCell<Rng>,
    /// Pending requests right now and at most.
    open: Cell<usize>,
    peak: Cell<usize>,
    fail: Cell<bool>,
}

struct Delay(usize);

impl Future for Delay {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            return Poll::Ready(());
        }
        self.0 -= 1;
        Poll::Pending
    }
}

impl SlowDisk {
    fn new(blocks: u64) -> Self {
        SlowDisk {
            disk: MemDisk::new(blocks),
            rng: RefCell::new(Rng::new(1)),
            open: Cell::new(0),
            peak: Cell::new(0),
            fail: Cell::new(false),
        }
    }

    async fn wait(&self) -> std::result::Result<(), IoError> {
        self.open.set(self.open.get() + 1);
        self.peak.set(self.peak.get().max(self.open.get()));
        let polls = self.rng.borrow_mut().below(6);
        Delay(polls).await;
        self.open.set(self.open.get() - 1);
        if self.fail.get() {
            Err(IoError)
        } else {
            Ok(())
        }
    }
}

impl BlockIo for SlowDisk {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }
    async fn read(&self, block: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        self.wait().await?;
        self.disk.read(block, buf).await
    }
    async fn write(&self, block: u64, buf: &[u8]) -> std::result::Result<(), IoError> {
        self.wait().await?;
        self.disk.write(block, buf).await
    }
    async fn flush(&self) -> std::result::Result<(), IoError> {
        self.wait().await
    }
}

/// Polls tasks in random order until all are done.
fn run_all(mut tasks: Vec<Pin<Box<dyn Future<Output = ()> + '_>>>, rng: &mut Rng) {
    let mut cx = Context::from_waker(Waker::noop());
    let mut polls = 0u64;
    while !tasks.is_empty() {
        let i = rng.below(tasks.len());
        if tasks[i].as_mut().poll(&mut cx).is_ready() {
            drop(tasks.swap_remove(i));
        }
        polls += 1;
        assert!(polls < 200_000_000, "deadlock");
    }
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(out) = f.as_mut().poll(&mut cx) {
            return out;
        }
    }
}

async fn setup(blocks: u64) -> Store<Rc<SlowDisk>> {
    // Little cache, so that readers really wait for the device.
    let options = Options {
        cached_pages: 16,
        cached_content: 100_000,
        ..Options::default()
    };
    let disk = Rc::new(SlowDisk::new(blocks));
    Store::format(&disk, &TestEnv::new(1), FormatOptions::default())
        .await
        .unwrap();
    Store::mount(disk, Box::new(TestEnv::new(2)), options)
        .await
        .unwrap()
}

#[test]
fn readers_and_writers_share_a_store() {
    // Pairs of objects always hold the same content; writers change both in
    // one transaction, readers check both in one view.
    const PAIRS: usize = 6;
    let store = block_on(setup(20_000));
    let mut rng = Rng::new(21);
    let content = |n: usize| Rng::new(n as u64).bytes(1 + n * 7919 % 150_000);
    let pairs: Vec<[ObjectId; 2]> = block_on(async {
        let mut pairs = vec![];
        for i in 0..PAIRS {
            let mut tx = store.begin(cause(""));
            let a = tx.create("a/b", "a", content(i), vec![]).await.unwrap();
            let b = tx.create("a/b", "b", content(i), vec![]).await.unwrap();
            tx.commit().await.unwrap();
            pairs.push([a, b]);
        }
        pairs
    });
    let writing = Cell::new(3);
    let conflicts = Cell::new(0);
    let reads = Cell::new(0);
    let mut tasks: Vec<Pin<Box<dyn Future<Output = ()> + '_>>> = vec![];
    for task in 0..3usize {
        let (store, pairs, writing, conflicts) = (&store, &pairs, &writing, &conflicts);
        let mut rng = Rng::new(task as u64 + 100);
        tasks.push(Box::pin(async move {
            for n in 0..40 {
                let [a, b] = *rng.pick(pairs);
                let view = store.view();
                let heads = [
                    view.info(a).await.unwrap().head,
                    view.info(b).await.unwrap().head,
                ];
                drop(view);
                let data = content(1000 * task + n);
                let mut tx = store.begin(cause("edit"));
                tx.commit_object(a, heads[0], data.clone()).await.unwrap();
                tx.commit_object(b, heads[1], data).await.unwrap();
                match tx.commit().await {
                    Ok(_) => {}
                    Err(Error::Conflict) => conflicts.set(conflicts.get() + 1),
                    Err(e) => panic!("{e}"),
                }
            }
            writing.set(writing.get() - 1);
        }));
    }
    for task in 0..6u64 {
        let (store, pairs, writing, reads) = (&store, &pairs, &writing, &reads);
        let mut rng = Rng::new(task + 200);
        tasks.push(Box::pin(async move {
            while writing.get() > 0 {
                let view = store.view();
                let [a, b] = *rng.pick(pairs);
                let first = view.read(a, None).await.unwrap();
                let second = view.read(b, None).await.unwrap();
                assert!(first == second, "a reader saw half a transaction");
                reads.set(reads.get() + 1);
                // Everything may have come from the cache without waiting.
                Delay(1).await;
            }
        }));
    }
    // Housekeeping at the same time, and objects that come and go.
    {
        let (store, writing) = (&store, &writing);
        tasks.push(Box::pin(async move {
            while writing.get() > 0 {
                store.gc_step(20).await.unwrap();
                store.compact_step(5).await.unwrap();
                let made = store.create("a/b", "short", vec![9; 70_000], vec![], cause(""));
                let id = made.await.unwrap().value.id;
                let reader = store.open(id, None).await.unwrap();
                store.set_recovery(id, true, cause("")).await.unwrap();
                store.erase(id).await.unwrap();
                // Still readable for who had it open.
                let mut data = vec![0; 70_000];
                assert_eq!(reader.read_at(0, &mut data).await, Ok(70_000));
                assert!(data == vec![9; 70_000]);
            }
        }));
        tasks.push(Box::pin(async move {
            while writing.get() > 0 {
                let mut v = Verification::default();
                while !v.finished {
                    store.verify_step(&mut v, 50).await.unwrap();
                }
                assert_eq!((v.damaged_chunks, v.damaged_pages), (0, 0));
            }
        }));
    }
    run_all(tasks, &mut rng);
    println!(
        "{} reads, {} conflicts, up to {} requests at once",
        reads.get(),
        conflicts.get(),
        store.io().peak.get()
    );
    assert!(reads.get() > 100 && conflicts.get() > 0 && store.io().peak.get() > 4);
    block_on(async {
        collect_all(&store).await;
        assert_consistent(&store, "end").await;
    });
}

#[test]
fn cancelled_operations_leave_nothing_behind() {
    let store = block_on(setup(8192));
    let mut cx = Context::from_waker(Waker::noop());
    let mut rng = Rng::new(4);
    let mut completed = 0;
    let mut store = store;
    for round in 0..400u64 {
        let data = Rng::new(round).bytes(rng.below(120_000));
        let polls = rng.below(60);
        let mut create = Box::pin(store.create("a/b", "x", data, vec![], cause("")));
        for _ in 0..polls {
            if create.as_mut().poll(&mut cx).is_ready() {
                completed += 1;
                break;
            }
        }
        drop(create);
        // A commit abandoned while the superblock was on its way: unknown
        // outcome, so writing needs a new mount.
        let next = block_on(store.create("a/b", "next", "x", vec![], cause("")));
        match next {
            Ok(_) => {}
            Err(Error::Device) => {
                let disk = store.io().clone();
                assert!(block_on(store.query(&Query::default())).is_ok());
                store = block_on(mount(disk, round + 50)).unwrap();
            }
            Err(e) => panic!("{e}"),
        }
        if round % 20 == 0 {
            block_on(assert_consistent(&store, "cancelled"));
        }
    }
    assert!(completed > 20 && completed < 380, "{completed}");
}

#[test]
fn device_errors_are_reported_and_survived() {
    block_on(async {
        let store = setup(4096).await;
        let o = store
            .create("a/b", "x", vec![1; 200_000], vec![], cause(""))
            .await
            .unwrap()
            .value;
        store.io().fail.set(true);
        let data = vec![2; 200_000];
        let failed = store.commit(o.id, o.head, data.clone(), cause("")).await;
        assert_eq!(failed.unwrap_err(), Error::Device);
        assert_eq!(store.read(o.id, None).await.unwrap_err(), Error::Device);
        store.io().fail.set(false);
        assert!(store.read(o.id, None).await.unwrap() == vec![1; 200_000]);
        // Nothing had reached the superblock: the same store goes on.
        store
            .commit(o.id, o.head, data.clone(), cause(""))
            .await
            .unwrap();
        assert!(store.read(o.id, None).await.unwrap() == data);
        assert_consistent(&store, "end").await;
    });
}

/// Content found in the store while uploading may lose its last reference
/// before the upload is committed.
#[test]
fn shared_content_may_vanish_during_an_upload() {
    block_on(async {
        for size in [10_000, 2_000_000] {
            let store = setup(8192).await;
            let data = Rng::new(size as u64).bytes(size);
            let old = store
                .create("a/b", "old", data.clone(), vec![], cause(""))
                .await
                .unwrap()
                .value;
            let mut writer = store.writer();
            writer.write(&data).await.unwrap();
            let content = writer.finish().await.unwrap();
            store.set_recovery(old.id, true, cause("")).await.unwrap();
            store.erase(old.id).await.unwrap();
            collect_all(&store).await;
            assert_eq!(store.stats().chunks, 0);
            // Would overwrite the old blocks if they were free.
            for i in 0..20 {
                let noise = Rng::new(i).bytes(100_000);
                let made = store.create("a/b", "noise", noise, vec![], cause(""));
                made.await.unwrap();
            }
            let new = store
                .create("a/b", "new", content, vec![], cause(""))
                .await
                .unwrap()
                .value;
            assert!(store.read(new.id, None).await.unwrap() == data);
            assert_consistent(&store, "end").await;
        }
    });
}
