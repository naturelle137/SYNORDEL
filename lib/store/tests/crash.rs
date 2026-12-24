//! Power loss at every point: whatever the device did with writes that were
//! not flushed, the next mount finds exactly a committed state.

mod common;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use common::*;
use synordel_store::*;

const SECTOR: usize = 512;

enum Event {
    Write(u64, Rc<[u8]>),
    Flush,
}

/// Records everything the store does to its device.
struct Recorder {
    disk: MemDisk,
    log: RefCell<Vec<Event>>,
    /// The next flush of a superblock does not happen.
    interrupt: Cell<bool>,
}

impl Recorder {
    /// Of a new store, with the device as it is before.
    async fn start(blocks: u64) -> (Image, Rc<Recorder>) {
        let base = fresh(blocks).await;
        let mut start = Image::new();
        let mut buffer = vec![0; BLOCK_SIZE];
        for block in 0..blocks.min(64) {
            base.io().read(block, &mut buffer).await.unwrap();
            start.insert(block, buffer.as_slice().into());
        }
        let recorder = Rc::new(Recorder {
            disk: Rc::into_inner(image_to_disk(&start, blocks)).unwrap(),
            log: RefCell::default(),
            interrupt: Cell::new(false),
        });
        (start, recorder)
    }
}

impl BlockIo for Recorder {
    fn blocks(&self) -> u64 {
        self.disk.blocks()
    }
    async fn read(&self, block: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        self.disk.read(block, buf).await
    }
    async fn write(&self, block: u64, buf: &[u8]) -> std::result::Result<(), IoError> {
        self.disk.write(block, buf).await?;
        let mut log = self.log.borrow_mut();
        for (n, data) in (block..).zip(buf.chunks(BLOCK_SIZE)) {
            log.push(Event::Write(n, data.into()));
        }
        Ok(())
    }
    async fn flush(&self) -> std::result::Result<(), IoError> {
        let mut log = self.log.borrow_mut();
        if let Some(Event::Write(0 | 8 | 16 | 24, _)) = log.last()
            && self.interrupt.take()
        {
            return Err(IoError);
        }
        log.push(Event::Flush);
        Ok(())
    }
}

/// What the store promised at a position in the log.
struct Promise {
    at: usize,
    generation: u64,
}

struct Run {
    blocks: u64,
    start: Image,
    log: Vec<Event>,
    promises: Vec<Promise>,
    /// Visible state per generation. Several dumps where one call commits
    /// more than once (an upload in parts, an erasure with its cleaning).
    states: BTreeMap<u64, Vec<String>>,
}

/// Runs a workload and notes the state after every step.
fn record(blocks: u64, seed: u64, steps: usize, sizes: &[usize]) -> Run {
    run(async {
        let (start, recorder) = Recorder::start(blocks).await;
        let store = mount(recorder.clone(), seed).await.unwrap();
        let mut rng = Rng::new(seed);
        let mut states = BTreeMap::new();
        let mut promises = vec![];
        let mut state = dump_all(&store).await;
        states.insert(store.device().generation, vec![state.clone()]);
        let mut undo = vec![];
        for _ in 0..steps {
            let before = store.device().generation;
            step(&store, &mut rng, sizes, &mut undo).await;
            let now = store.device().generation;
            let next = dump_all(&store).await;
            for generation in before + 1..=now {
                let mut allowed = vec![next.clone()];
                if generation < now {
                    allowed.push(state.clone());
                }
                states.insert(generation, allowed);
            }
            state = next;
            promises.push(Promise {
                at: recorder.log.borrow().len(),
                generation: now,
            });
        }
        assert_consistent(&store, "after the workload").await;
        drop(store);
        Run {
            blocks,
            start,
            log: Rc::into_inner(recorder).unwrap().log.into_inner(),
            promises,
            states,
        }
    })
}

/// Runs changes of which every third one is interrupted between its superblock
/// and the flush; the next mount goes on with what the device has by then.
fn record_interruptions(blocks: u64, seed: u64, steps: usize) -> Run {
    run(async {
        let (start, recorder) = Recorder::start(blocks).await;
        let mut store = mount(recorder.clone(), seed).await.unwrap();
        let mut rng = Rng::new(seed);
        let mut states = BTreeMap::new();
        states.insert(store.device().generation, vec![dump_all(&store).await]);
        let mut promises = vec![];
        for step in 0..steps {
            let before = store.device().generation;
            let objects = store.query(&Query::default()).await.unwrap();
            let data = rng.bytes(3000);
            recorder.interrupt.set(step % 3 == 1);
            let result = if objects.len() < 3 {
                let made = store.create("a/b", "new", data, vec![], cause("")).await;
                made.map(drop)
            } else {
                let o = rng.pick(&objects);
                store.commit(o.id, o.head, data, cause("")).await.map(drop)
            };
            if step % 3 == 1 {
                assert_eq!(result.unwrap_err(), Error::Device);
                store = mount(recorder.clone(), seed + step as u64).await.unwrap();
            } else {
                result.unwrap();
            }
            let now = store.device().generation;
            assert_eq!(now, before + 1);
            states.insert(now, vec![dump_all(&store).await]);
            // Also what somebody has seen after a mount is there to stay.
            promises.push(Promise {
                at: recorder.log.borrow().len(),
                generation: now,
            });
        }
        assert_consistent(&store, "after the workload").await;
        drop(store);
        Run {
            blocks,
            start,
            log: Rc::into_inner(recorder).unwrap().log.into_inner(),
            promises,
            states,
        }
    })
}

async fn dump_all<B: BlockIo>(store: &Store<B>) -> String {
    let mut out = describe(&store.view(), false).await.unwrap();
    for s in store.snapshots().await.unwrap() {
        let view = store.at(s.generation).await.unwrap();
        out += &format!("{s:?}\n{}", describe(&view, false).await.unwrap());
    }
    out
}

async fn step<B: BlockIo>(store: &Store<B>, rng: &mut Rng, sizes: &[usize], undo: &mut Vec<u64>) {
    let all = Query {
        recovery: RecoveryFilter::Include,
        ..Query::default()
    };
    let objects = store.query(&all).await.unwrap();
    let size = *rng.pick(sizes);
    // Small objects are text and exercise the search index.
    let (kind, data) = match size {
        0..5000 => ("text/note", rng.prose(size)),
        _ => ("image/png", rng.bytes(size)),
    };
    let done = match rng.below(12) {
        _ if objects.is_empty() => 0,
        0 => {
            store
                .snapshot(&format!("s{}", rng.below(100)))
                .await
                .unwrap();
            return;
        }
        1 => {
            if let Some(s) = store.snapshots().await.unwrap().first() {
                store.delete_snapshot(s.generation).await.unwrap();
            }
            store.gc_step(1 + rng.below(20)).await.unwrap();
            return;
        }
        2 => {
            store.compact_step(4).await.unwrap();
            store.gc_step(rng.below(50)).await.unwrap();
            return;
        }
        3 => {
            if let Some(token) = undo.pop() {
                let _ = store.undo(token, cause("undo")).await;
            }
            return;
        }
        4 => {
            // One visible change per step.
            let o = rng.pick(&objects);
            if o.recovery {
                store.erase(o.id).await.unwrap();
                return;
            }
            let done = store.set_recovery(o.id, true, cause("")).await;
            done.unwrap().undo
        }
        5 | 6 => {
            let o = rng.pick(&objects);
            let mut tx = store.begin(cause("edit"));
            match tx.commit_object(o.id, o.head, data.clone()).await {
                Err(Error::NoSpace) => return,
                result => result.unwrap(),
            }
            tx.rename(o.id, &format!("name {}", rng.below(1000)))
                .unwrap();
            match tx.commit().await {
                Ok(done) => done.undo,
                Err(Error::NoSpace) => return,
                Err(e) => panic!("{e}"),
            }
        }
        7 => {
            let (a, b) = (rng.pick(&objects).id, rng.pick(&objects).id);
            let relation = Relation {
                source: a,
                target: b,
                kind: CONTAINS.into(),
                origin: Origin::Agent,
                confidence: 50,
                time: 0,
            };
            match store.relate(relation, cause("")).await {
                Ok(done) => done.undo,
                Err(_) => return,
            }
        }
        _ => 0,
    };
    if done == 0 {
        let name = format!("object {}", rng.below(1000));
        let made = store.create(kind, &name, data, vec![], cause("new")).await;
        match made {
            Ok(made) => undo.push(made.undo),
            Err(Error::NoSpace) => {}
            Err(e) => panic!("{e}"),
        }
    } else {
        undo.push(done);
    }
}

/// How the device treats what was written since the last flush.
#[derive(Clone, Copy, Debug)]
enum Loss {
    Nothing,
    Everything,
    /// Each write arrives, vanishes or is torn, independently of order.
    Some,
}

impl Run {
    /// The device after a power loss before event `at`.
    fn image(&self, durable: &Image, pending: &[usize], loss: Loss, rng: &mut Rng) -> Image {
        let mut image = durable.clone();
        for index in pending {
            let Event::Write(block, data) = &self.log[*index] else {
                continue;
            };
            let choice = match loss {
                Loss::Nothing => 0,
                Loss::Everything => 1,
                Loss::Some => rng.below(3),
            };
            match choice {
                0 => {
                    image.insert(*block, data.clone());
                }
                1 => {}
                _ => {
                    // Every sector for itself: old or new.
                    let mut torn = match image.get(block) {
                        Some(old) => old.to_vec(),
                        None => vec![0; BLOCK_SIZE],
                    };
                    for sector in 0..BLOCK_SIZE / SECTOR {
                        if rng.chance(50) {
                            let range = sector * SECTOR..(sector + 1) * SECTOR;
                            torn[range.clone()].copy_from_slice(&data[range]);
                        }
                    }
                    image.insert(*block, torn.into());
                }
            }
        }
        image
    }

    fn check(&self, image: &Image, at: usize, loss: Loss) -> u64 {
        run(async {
            let context = format!("crash before event {at}, {loss:?}");
            let disk = image_to_disk(image, self.blocks);
            let store = mount(disk.clone(), at as u64 + 1000)
                .await
                .unwrap_or_else(|e| panic!("{context}: {e}"));
            let generation = store.device().generation;
            let promised = self.promises.iter().rev().find(|p| p.at <= at);
            let promised = promised.map_or(1, |p| p.generation);
            assert!(generation >= promised, "{context}: lost a generation");
            let found = dump_all(&store).await;
            let allowed = &self.states[&generation];
            assert!(allowed.contains(&found), "{context}: {generation}\n{found}");
            assert_consistent(&store, &context).await;
            let v = store.verify().await.unwrap();
            assert_eq!(v.damaged_chunks + v.damaged_pages, 0, "{context}");
            // It is a working store, also after another mount.
            collect_all(&store).await;
            let o = store
                .create("a/b", "after", vec![5u8; 9000], vec![], cause(""))
                .await
                .unwrap()
                .value;
            let store = mount(disk, 5).await.unwrap();
            assert_eq!(store.read(o.id, None).await.unwrap(), [5; 9000]);
            assert_consistent(&store, &context).await;
            generation
        })
    }

    /// Crashes before every event that `select` accepts.
    fn crash(
        &self,
        rng: &mut Rng,
        variants: usize,
        mut select: impl FnMut(usize) -> bool,
    ) -> usize {
        let mut durable = self.start.clone();
        let mut pending: Vec<usize> = vec![];
        let mut crashes = 0;
        let reached = Cell::new(0);
        for at in 0..=self.log.len() {
            if select(at) {
                for loss in [Loss::Nothing, Loss::Everything]
                    .into_iter()
                    .chain(std::iter::repeat_n(Loss::Some, variants))
                {
                    let image = self.image(&durable, &pending, loss, rng);
                    reached.set(self.check(&image, at, loss).max(reached.get()));
                    crashes += 1;
                }
            }
            match self.log.get(at) {
                Some(Event::Write(..)) => pending.push(at),
                Some(Event::Flush) => {
                    durable = self.image(&durable, &pending, Loss::Nothing, rng);
                    pending.clear();
                }
                None => {}
            }
        }
        let last = self.promises.last().map_or(1, |p| p.generation);
        assert_eq!(reached.get(), last, "the end was not reached");
        crashes
    }
}

#[test]
fn every_write_of_small_workloads() {
    let mut rng = Rng::new(99);
    let mut events = 0;
    for seed in 1..=6 {
        let run = record(1024, seed, 14, &[10, 3000, 30_000]);
        let crashes = run.crash(&mut rng, 2, |_| true);
        println!("seed {seed}: {} events, {crashes} crashes", run.log.len());
        events += run.log.len();
    }
    assert!(events > 600);
}

#[test]
fn a_mount_after_a_commit_that_was_not_flushed() {
    let mut rng = Rng::new(11);
    for seed in 1..=4 {
        let run = record_interruptions(1024, seed, 15);
        let crashes = run.crash(&mut rng, 4, |_| true);
        println!("seed {seed}: {} events, {crashes} crashes", run.log.len());
    }
}

#[test]
fn random_points_of_long_workloads() {
    let mut rng = Rng::new(7);
    for seed in 20..=22 {
        let run = record(8192, seed, 150, &[100, 2500, 20_000, 200_000]);
        let events = run.log.len();
        let mut points = Rng::new(seed);
        let crashes = run.crash(&mut rng, 2, |at| at == events || points.below(events) < 25);
        println!("seed {seed}: {events} events, {crashes} crashes");
    }
}

/// An upload large enough to be recorded in parts leaves nothing behind.
#[test]
fn interrupted_upload_is_cleaned_up() {
    run(async {
        let store = fresh(100_000).await;
        let before = store.stats();
        let mut rng = Rng::new(4);
        let mut writer = store.writer();
        for _ in 0..200 {
            writer.write(&rng.bytes(1 << 20)).await.unwrap();
        }
        let parts = store.stats();
        assert!(parts.chunks > 1000, "{parts:?}");
        // While the writer lives, collecting must not touch its parts.
        collect_all(&store).await;
        assert_eq!(store.stats().chunks, parts.chunks);
        assert_consistent(&store, "during the upload").await;
        // A crash: the device as it is, the writer forgotten.
        let disk = store.io().clone();
        std::mem::forget(writer);
        let store = mount(disk, 3).await.unwrap();
        assert_consistent(&store, "after the crash").await;
        collect_all(&store).await;
        let after = store.stats();
        assert_eq!(after.chunks, 0);
        assert!(after.used <= before.used + 8 * BLOCK_SIZE as u64);
        assert_consistent(&store, "cleaned up").await;
    });
}
