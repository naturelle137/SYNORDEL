//! Changes to the object store that can be checked afterwards, however they
//! were interrupted.
//!
//! Every worker has a note and a mirror. One transaction writes state *n* of
//! the note, whose content follows from *n*, and the number *n* to the mirror.
//! So the store itself shows whether a change is complete, and the log shows
//! which one has to be there.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::time::Duration;

use synordel_contracts::CallError;
use synordel_contracts::common::{ObjectId, Origin, Property, Value};
use synordel_contracts::content::fetch;
use synordel_contracts::storage::object_store::{self, Access};
use synordel_contracts::storage::{ObjectInfo, ObjectStore, Query, StoreError};
use synordel_rt::exec::{join, join_all};
use synordel_rt::time::sleep;
use synordel_rt::{Memory, Startup, error, info};

use crate::{Outcome, check, text};

const NOTE: &str = "test/note";
const MIRROR: &str = "test/mirror";
const NUMBER: &str = "number";
pub const WORKERS: u64 = 4;

pub const ALL: Access = Access {
    read: true,
    write: true,
    delegate: false,
};

/// Bytes that follow from `seed`.
pub fn sample(length: usize, seed: u64) -> Vec<u8> {
    let mut x = (seed ^ 0x9e37_79b9_7f4a_7c15).wrapping_mul(0xbf58_476d_1ce4_e5b9) | 1;
    let mut data = Vec::with_capacity(length + 8);
    while data.len() < length {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        data.extend_from_slice(&x.to_le_bytes());
    }
    data.truncate(length);
    data
}

/// Content of state `number`: inline, one chunk or a few.
fn content(who: u64, number: u64) -> Vec<u8> {
    let size = match number % 5 {
        0 => 48_000,
        1 | 2 => 300,
        3 => 5_000,
        _ => 1_900,
    };
    sample(size + who as usize, who << 32 | number)
}

/// One note with its mirror.
pub struct Worker {
    who: u64,
    note: ObjectId,
    mirror: ObjectId,
    /// The last state that is known to be there.
    pub number: u64,
}

fn mirror_number(mirror: &ObjectInfo) -> Option<u64> {
    let property = mirror.properties.iter().find(|p| p.name == NUMBER)?;
    match property.value {
        Value::Int(number) => u64::try_from(number).ok(),
        _ => None,
    }
}

async fn find(store: &object_store::Client, kind: &str, name: &str) -> Outcome<Option<ObjectInfo>> {
    let query = Query {
        kinds: Vec::from([kind.into()]),
        ..Query::default()
    };
    let found = store.query(&query).await.map_err(text)?;
    Ok(found.into_iter().find(|object| object.name == name))
}

impl Worker {
    /// Finds the objects of worker `who` or creates them, and checks them.
    pub async fn open(store: &object_store::Client, who: u64) -> Outcome<Worker> {
        let name = format!("Worker {who}");
        let note = find(store, NOTE, &name).await?;
        let mirror = find(store, MIRROR, &name).await?;
        let (note, mirror) = match (note, mirror) {
            (Some(note), Some(mirror)) => (note.id, mirror.id),
            (None, None) => {
                let changes = store.begin(Origin::Application, "", "").await;
                let changes = changes.map_err(text)?.into_client();
                let first = content(who, 0);
                let note = changes.create(NOTE, &name, &first, &[]).await;
                let number = [Self::property(0)];
                let mirror = changes.create(MIRROR, &name, &[], &number).await;
                changes.commit().await.map_err(text)?;
                (note.map_err(text)?, mirror.map_err(text)?)
            }
            _ => return Err(format!("half of {name} is missing")),
        };
        let mut worker = Worker {
            who,
            note,
            mirror,
            number: 0,
        };
        worker.number = worker.check(store).await?;
        Ok(worker)
    }

    fn property(number: u64) -> Property {
        Property {
            name: NUMBER.into(),
            value: Value::Int(number.cast_signed()),
        }
    }

    /// Proves that the note is in one of its states with everything that
    /// belongs to it; returns the number.
    pub async fn check(&self, store: &object_store::Client) -> Outcome<u64> {
        let who = self.who;
        let mirror = store.info(self.mirror).await.map_err(text)?;
        let number = mirror_number(&mirror).ok_or("the mirror has no number")?;
        let object = store.open(self.note, ALL, "").await.map_err(text)?;
        let object = object.into_client();
        let info = object.info().await.map_err(text)?;
        check!(
            u64::from(info.versions) == number + 1,
            "worker {who}: {} versions in state {number}",
            info.versions
        );
        let data = object.read(0, u32::MAX).await.map_err(text)?;
        check!(
            data == content(who, number),
            "worker {who}: wrong content in state {number}"
        );
        // An older one as well: it may share chunks with others.
        let history = object.history().await.map_err(text)?;
        let back = history.len() / 2;
        if let Some(old) = history.get(back) {
            let old = fetch(&object, Some(old.id), u64::MAX).await;
            let (memory, size) = old.map_err(text)?;
            let mut data = alloc::vec![0; size as usize];
            memory
                .ok_or("no memory")?
                .read(0, &mut data)
                .map_err(text)?;
            check!(
                data == content(who, number - back as u64),
                "worker {who}: wrong content {back} versions before {number}"
            );
        }
        Ok(number)
    }

    /// Goes to the next state.
    pub async fn step(
        &mut self,
        store: &object_store::Client,
    ) -> Result<(), CallError<StoreError>> {
        let next = self.number + 1;
        let head = store.info(self.note).await?.head;
        let changes = store.begin(Origin::Application, "load", "").await?;
        let changes = changes.into_client();
        let data = content(self.who, next);
        changes.commit_object(self.note, head, &data).await?;
        let property = Self::property(next);
        changes.set_property(self.mirror, &property).await?;
        changes.commit().await?;
        self.number = next;
        Ok(())
    }
}

/// Content of several megabytes that comes and goes, and snapshots, so that
/// space is used again all the time.
async fn churn(store: &object_store::Client) -> Outcome {
    for round in 0u64.. {
        let name = format!("Large {round}");
        let made = store
            .create("test/large", &name, &[], &[], Origin::Application, "")
            .await
            .map_err(text)?;
        let object = store.open(made.id, ALL, "").await.map_err(text)?;
        let data = sample(3 << 20, round);
        let memory = Memory::create(data.len()).map_err(text)?;
        memory.write(0, &data).map_err(text)?;
        let version = object
            .into_client()
            .commit_memory(made.head, memory, data.len() as u64, "")
            .await;
        version.map_err(text)?;
        let snapshot = store.snapshot("load").await.map_err(text)?;
        let old = Query {
            kinds: Vec::from(["test/large".into()]),
            ..Query::default()
        };
        for old in store.query(&old).await.map_err(text)?.iter().skip(2) {
            store.set_recovery(old.id, true).await.map_err(text)?;
            store.erase(old.id).await.map_err(text)?;
        }
        store.delete_snapshot(snapshot).await.map_err(text)?;
        sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// `test-load`: checks what an earlier run has left and goes on from there
/// until the power is cut. Read by `cargo xtask test storage`.
pub async fn run(startup: Startup) -> Outcome {
    startup.ready();
    let store = startup.connect::<ObjectStore>("objects").await;
    let store = store.map_err(text)?;
    let mut workers = Vec::new();
    for who in 0..WORKERS {
        let worker = Worker::open(&store, who).await?;
        info!("load: found {who} {}", worker.number);
        workers.push(worker);
    }
    let damaged = store.verify().await.map_err(text)?;
    check!(damaged == 0, "{damaged} chunks are damaged");
    let stats = store.stats().await.map_err(text)?;
    info!("load: verified generation {}", stats.generation);
    let store = &store;
    let work = join_all(workers.into_iter().map(|mut worker| async move {
        loop {
            worker.step(store).await.map_err(text)?;
            info!("load: stored {} {}", worker.who, worker.number);
        }
        #[allow(unreachable_code, reason = "type of the error")]
        Ok::<(), String>(())
    }));
    let (work, churn) = join(work, churn(store)).await;
    work.into_iter().chain([churn]).collect()
}

/// Reports the end of `run`.
pub async fn component(startup: Startup) -> i32 {
    match run(startup).await {
        Ok(()) => 0,
        Err(reason) => {
            error!("load: FAILED {reason}");
            1
        }
    }
}
