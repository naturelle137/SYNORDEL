//! Shared by the integration tests: a deterministic environment, random
//! numbers and a dump of everything a user can see in a store.
#![allow(dead_code, reason = "every test file uses a part of it")]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fmt::Write;
use std::future::Future;

use synordel_store::*;

/// xorshift64*: reproducible randomness.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() >> 16) as usize % n.max(1)
    }
    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n + 8);
        while out.len() < n {
            out.extend_from_slice(&self.next().to_le_bytes());
        }
        out.truncate(n);
        out
    }
    /// Words, about `n` bytes.
    pub fn prose(&mut self, n: usize) -> Vec<u8> {
        let mut out = String::new();
        while out.len() < n {
            write!(out, "wort{} ", self.below(200)).unwrap();
        }
        out.into_bytes()
    }
    pub fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

/// Time that advances with every look, identities from a seed.
pub struct TestEnv {
    time: Cell<i64>,
    rng: RefCell<Rng>,
}

impl TestEnv {
    pub fn new(seed: u64) -> Self {
        TestEnv {
            time: Cell::new(1_000 + (seed as i64 & 0xffff) * 1_000_000_000),
            rng: RefCell::new(Rng::new(seed)),
        }
    }
}

impl Environment for TestEnv {
    fn now(&self) -> i64 {
        self.time.set(self.time.get() + 1);
        self.time.get()
    }
    fn random(&self, out: &mut [u8]) {
        let bytes = self.rng.borrow_mut().bytes(out.len());
        out.copy_from_slice(&bytes);
    }
}

pub fn run<F: Future>(f: F) -> F::Output {
    run_ready(f).expect("the device completes at once")
}

pub fn cause(message: &str) -> Cause {
    Cause::new(Origin::User, "tester", message)
}

pub async fn mount<B: BlockIo>(io: B, seed: u64) -> Result<Store<B>> {
    Store::mount(io, Box::new(TestEnv::new(seed)), Options::default()).await
}

/// A formatted and mounted store in memory.
pub async fn fresh(blocks: u64) -> Store<std::rc::Rc<MemDisk>> {
    let disk = std::rc::Rc::new(MemDisk::new(blocks));
    let options = FormatOptions {
        label: "test".into(),
        uuid: None,
    };
    Store::format(&disk, &TestEnv::new(1), options)
        .await
        .unwrap();
    mount(disk, 2).await.unwrap()
}

pub async fn assert_consistent<B: BlockIo>(store: &Store<B>, when: &str) {
    let report = store.check().await.unwrap();
    assert!(report.problems.is_empty(), "{when}: {:#?}", report.problems);
}

pub async fn collect_all<B: BlockIo>(store: &Store<B>) {
    while store.gc_step(512).await.unwrap().more {}
}

/// Everything visible in a view, as text. Equal dumps = equal stores.
pub async fn dump<B: BlockIo>(view: &View<B>) -> Result<String> {
    describe(view, true).await
}

/// Like `dump`, optionally without reading content: version identities cover
/// it, and `check` and `verify` prove that they are right.
pub async fn describe<B: BlockIo>(view: &View<B>, contents: bool) -> Result<String> {
    let mut out = String::new();
    let all = Query {
        recovery: RecoveryFilter::Include,
        ..Query::default()
    };
    let mut objects = view.query(&all).await?;
    objects.sort_by_key(|o| o.id);
    for object in objects {
        let id = object.id;
        writeln!(out, "{object:?}").unwrap();
        for version in view.versions(id).await? {
            writeln!(out, "  {version:?} {}", version.id).unwrap();
            if contents {
                let data = view.read(id, Some(version.id)).await?;
                assert_eq!(data.len() as u64, version.size);
                writeln!(out, "    {}", blake3::hash(&data)).unwrap();
            }
        }
        writeln!(out, "  {:?}", view.branches(id).await?).unwrap();
        writeln!(out, "  {:?}", view.relations(id).await?).unwrap();
    }
    Ok(out)
}

/// Splits an image into blocks and back.
pub type Image = BTreeMap<u64, std::rc::Rc<[u8]>>;

pub fn image_to_disk(image: &Image, blocks: u64) -> std::rc::Rc<MemDisk> {
    let disk = MemDisk::new(blocks);
    for (block, data) in image {
        run(disk.write(*block, data)).unwrap();
    }
    std::rc::Rc::new(disk)
}
