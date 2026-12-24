//! A device that cannot read or write a sector, or that drops what a failed
//! flush was to write while it goes on answering with it.

mod common;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use common::*;
use synordel_store::*;

const BLOCKS: u64 = 1024;
/// The slots and their copies, see `docs/store-format.md`.
const SUPERBLOCKS: [u64; 4] = [0, 8, 16, 24];

/// A disk behind the page cache of a host.
#[derive(Default)]
struct Faulty {
    /// What survives a loss of power.
    medium: RefCell<Image>,
    /// What is read.
    cache: RefCell<Image>,
    /// Written and not yet handed to the medium.
    dirty: RefCell<BTreeSet<u64>>,
    /// Sectors that cannot be read until they are written.
    unreadable: RefCell<BTreeSet<u64>>,
    /// Sectors that cannot be written.
    unwritable: RefCell<BTreeSet<u64>>,
    /// The flush after the next write of a superblock fails.
    drop_flush: Cell<bool>,
    /// Blocks written, in order; `None` for a flush.
    log: RefCell<Vec<Option<(u64, bool)>>>,
}

impl Faulty {
    /// With what is on `image`.
    fn with(image: &Image) -> Rc<Faulty> {
        Rc::new(Faulty {
            medium: RefCell::new(image.clone()),
            cache: RefCell::new(image.clone()),
            ..Faulty::default()
        })
    }

    fn after_power_loss(&self) -> Rc<Faulty> {
        Faulty::with(&self.medium.borrow())
    }
}

impl BlockIo for Faulty {
    fn blocks(&self) -> u64 {
        BLOCKS
    }

    async fn read(&self, block: u64, buf: &mut [u8]) -> std::result::Result<(), IoError> {
        for (n, part) in (block..).zip(buf.chunks_mut(BLOCK_SIZE)) {
            if self.unreadable.borrow().contains(&n) {
                return Err(IoError);
            }
            match self.cache.borrow().get(&n) {
                Some(data) => part.copy_from_slice(data),
                None => part.fill(0),
            }
        }
        Ok(())
    }

    async fn write(&self, block: u64, buf: &[u8]) -> std::result::Result<(), IoError> {
        for (n, part) in (block..).zip(buf.chunks(BLOCK_SIZE)) {
            if self.unwritable.borrow().contains(&n) {
                return Err(IoError);
            }
            self.unreadable.borrow_mut().remove(&n);
            self.cache.borrow_mut().insert(n, part.into());
            self.dirty.borrow_mut().insert(n);
            let zero = part.iter().all(|&byte| byte == 0);
            self.log.borrow_mut().push(Some((n, zero)));
        }
        Ok(())
    }

    async fn flush(&self) -> std::result::Result<(), IoError> {
        let dirty = self.dirty.take();
        if dirty.iter().any(|n| SUPERBLOCKS.contains(n)) && self.drop_flush.take() {
            // The pages count as clean from here on.
            return Err(IoError);
        }
        for n in dirty {
            let data = self.cache.borrow()[&n].clone();
            self.medium.borrow_mut().insert(n, data);
        }
        self.log.borrow_mut().push(None);
        Ok(())
    }
}

async fn image_of(disk: &impl BlockIo) -> Image {
    let mut image = Image::new();
    for block in 0..BLOCKS {
        let mut data = vec![0; BLOCK_SIZE];
        disk.read(block, &mut data).await.unwrap();
        image.insert(block, data.into());
    }
    image
}

/// A store with `changes` commits, each a new object.
async fn sample(changes: usize) -> (Image, u64, BTreeMap<ObjectId, String>) {
    let store = fresh(BLOCKS).await;
    let mut objects = BTreeMap::new();
    for i in 0..changes {
        let name = format!("Objekt {i}");
        let data = Rng::new(i as u64).bytes(5000);
        let made = store.create("a/b", &name, data, vec![], cause("")).await;
        objects.insert(made.unwrap().value.id, name);
    }
    (
        image_of(store.io()).await,
        store.device().generation,
        objects,
    )
}

async fn names<B: BlockIo>(store: &Store<B>) -> BTreeMap<ObjectId, String> {
    let all = store.query(&Query::default()).await.unwrap();
    all.into_iter().map(|o| (o.id, o.name)).collect()
}

#[test]
fn one_unreadable_sector_of_a_superblock_loses_nothing() {
    run(async {
        // The newest generation in the one pair and in the other.
        for changes in [4, 5] {
            let (image, generation, objects) = sample(changes).await;
            for bad in SUPERBLOCKS {
                let what = format!("block {bad}, generation {generation}");
                let disk = Faulty::with(&image);
                disk.unreadable.borrow_mut().insert(bad);
                assert_eq!(probe(&disk).await.unwrap().generation, generation);
                let store = mount(disk.clone(), 3).await.unwrap();
                assert_eq!(store.condition(), Condition::Repaired, "{what}");
                assert_eq!(store.device().generation, generation, "{what}");
                assert_eq!(names(&store).await, objects, "{what}");
                // Made invalid before anything else is written.
                let first = disk.log.borrow().iter().flatten().next().copied();
                assert_eq!(first, Some((bad, true)), "{what}");
                assert_consistent(&store, &what).await;
                store
                    .create("a/b", "neu", vec![1; 9000], vec![], cause(""))
                    .await
                    .unwrap();
                let store = mount(disk.after_power_loss(), 4).await.unwrap();
                assert_eq!(store.condition(), Condition::Sound, "{what}");
                assert_eq!(store.device().generation, generation + 1, "{what}");
            }
        }
    });
}

#[test]
fn a_damaged_newest_slot_is_taken_from_its_copy() {
    run(async {
        let (mut image, generation, objects) = sample(4).await;
        let slot = [0, 16][(generation % 2) as usize];
        image.insert(slot, vec![0x5a; BLOCK_SIZE].into());
        let store = mount(Faulty::with(&image), 3).await.unwrap();
        assert_eq!(store.device().generation, generation);
        assert_eq!(store.condition(), Condition::Sound);
        assert_eq!(names(&store).await, objects);
    });
}

/// Writing the superblocks again must not tear the only whole one.
#[test]
fn a_mount_never_writes_over_the_only_good_superblock_first() {
    run(async {
        for changes in [4, 5] {
            let (image, generation, _) = sample(changes).await;
            let pair = (generation % 2) as u64 * 16;
            for (bad, good) in [(pair, pair + 8), (pair + 8, pair)] {
                let mut damaged = image.clone();
                damaged.insert(bad, vec![0x5a; BLOCK_SIZE].into());
                let disk = Faulty::with(&damaged);
                mount(disk.clone(), 3).await.unwrap();
                let order: Vec<u64> = disk.log.borrow().iter().flatten().map(|w| w.0).collect();
                assert_eq!(order[..2], [bad, good]);
            }
        }
    });
}

#[test]
fn a_damaged_slot_next_to_an_unreadable_copy_is_not_passed_over() {
    run(async {
        let (mut image, generation, _) = sample(4).await;
        let slot = (generation % 2) as u64 * 16;
        image.insert(slot, vec![0x5a; BLOCK_SIZE].into());
        // As far as the magic goes, a superblock that was damaged.
        let mut torn = vec![0x5a; BLOCK_SIZE];
        torn[..8].copy_from_slice(b"SYNSTORE");
        image.insert(slot, torn.into());
        let disk = Faulty::with(&image);
        disk.unreadable.borrow_mut().insert(slot + 8);
        assert_eq!(mount(disk.clone(), 3).await.err(), Some(Error::Device));
        assert!(disk.log.borrow().is_empty());
    });
}

/// As an earlier version wrote it: slots only.
fn without_copies(mut image: Image) -> Image {
    for block in [8, 24] {
        image.insert(block, vec![0; BLOCK_SIZE].into());
    }
    for block in [0, 16] {
        let mut data = image[&block].to_vec();
        if data.starts_with(b"SYNSTORE") {
            data[16..20].fill(0);
            let sum = blake3::hash(&data[..BLOCK_SIZE - 32]);
            data[BLOCK_SIZE - 32..].copy_from_slice(sum.as_bytes());
            image.insert(block, data.into());
        }
    }
    image
}

#[test]
fn a_store_without_copies_gets_them_and_is_never_opened_behind() {
    run(async {
        for changes in [4, 5] {
            let (image, generation, objects) = sample(changes).await;
            let old = without_copies(image);
            // Nothing tells whether the slot that cannot be read is ahead.
            for bad in [0, 16] {
                let disk = Faulty::with(&old);
                disk.unreadable.borrow_mut().insert(bad);
                assert_eq!(mount(disk.clone(), 3).await.err(), Some(Error::Device));
                assert!(disk.log.borrow().is_empty(), "written to");
            }
            let disk = Faulty::with(&old);
            let store = mount(disk.clone(), 3).await.unwrap();
            assert_eq!(store.device().generation, generation);
            assert_eq!(names(&store).await, objects);
            for bad in SUPERBLOCKS {
                let disk = disk.after_power_loss();
                disk.unreadable.borrow_mut().insert(bad);
                let store = mount(disk, 4).await.unwrap();
                assert_eq!(store.device().generation, generation, "block {bad}");
            }
        }
    });
}

#[test]
fn a_copy_left_behind_does_not_count() {
    run(async {
        // Copies of an early generation next to slots written much later, as
        // after an earlier version of the system has used the store.
        let (early, ..) = sample(1).await;
        let (image, generation, _) = sample(6).await;
        let mut mixed = without_copies(image);
        mixed.insert(8, early[&8].clone());
        mixed.insert(24, early[&24].clone());
        for bad in [0, 16] {
            let disk = Faulty::with(&mixed);
            disk.unreadable.borrow_mut().insert(bad);
            assert_eq!(mount(disk, 3).await.err(), Some(Error::Device));
        }
        let store = mount(Faulty::with(&mixed), 3).await.unwrap();
        assert_eq!(store.device().generation, generation);
    });
}

#[test]
fn a_superblock_that_cannot_be_written_leaves_the_store_readable() {
    run(async {
        let (image, generation, objects) = sample(4).await;
        for bad in SUPERBLOCKS {
            let disk = Faulty::with(&image);
            disk.unreadable.borrow_mut().insert(bad);
            disk.unwritable.borrow_mut().insert(bad);
            let store = mount(disk.clone(), 3).await.unwrap();
            assert_eq!(store.condition(), Condition::ReadOnly, "block {bad}");
            assert_eq!(names(&store).await, objects);
            let refused = store
                .create("a/b", "neu", vec![], vec![], cause(""))
                .await
                .err();
            assert_eq!(refused, Some(Error::Device));
            assert_eq!(store.device().generation, generation);
        }
    });
}

#[test]
fn a_superblock_that_a_failed_flush_dropped_is_written_again() {
    run(async {
        for changes in [4, 5] {
            let (image, ..) = sample(changes).await;
            let disk = Faulty::with(&image);
            let store = mount(disk.clone(), 3).await.unwrap();
            disk.drop_flush.set(true);
            let result = store
                .create("a/b", "gesehen", vec![7; 9000], vec![], cause(""))
                .await;
            assert_eq!(result.err(), Some(Error::Device));

            // The host answers with it, so a mount finds it and somebody sees
            // it; the flush of that mount succeeds.
            let store = mount(disk.clone(), 4).await.unwrap();
            let seen = names(&store).await;
            assert!(seen.values().any(|name| name == "gesehen"));
            let generation = store.device().generation;
            let lost = mount(disk.after_power_loss(), 5).await.unwrap();
            assert_eq!(lost.device().generation, generation);
            assert_eq!(names(&lost).await, seen);
            assert_consistent(&lost, "after the mount").await;

            // Also after further changes, which reuse blocks.
            for i in 0..6 {
                let name = format!("weiter {i}");
                store
                    .create("a/b", &name, vec![i; 9000], vec![], cause(""))
                    .await
                    .unwrap();
                let lost = mount(disk.after_power_loss(), 6).await.unwrap();
                assert_eq!(names(&lost).await, names(&store).await);
                assert_consistent(&lost, &name).await;
            }
        }
    });
}
