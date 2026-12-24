//! The mounted store as all clients share it: changes with their events,
//! mounting again after a failure, tidying up when nobody needs the store.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;

use synordel_contracts::common;
use synordel_contracts::storage::object_store::Medium;
use synordel_contracts::storage::{StoreError, data_object, object_store};
use synordel_idl::SendError;
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::time::{Duration, Instant, sleep};
use synordel_rt::{Domain, exec, info, warn};
use synordel_store::{BlockIo, Committed, Error, ObjectId, Stats};

use crate::convert;
use crate::medium::{Mounted, Store, remount};

/// Pause before garbage is collected.
const IDLE: Duration = Duration::from_secs(2);
/// After this time it is collected even though the store is in use, with a
/// pause before each step.
const PATIENCE: Duration = Duration::from_secs(60);
const PAUSE: Duration = Duration::from_millis(100);
/// Records per step; a step takes a few milliseconds.
const STEP: usize = 128;
/// Chunks moved per step.
const COMPACT_STEP: usize = 8;
/// Between two passes over all chunks.
const COMPACT_PAUSE: Duration = Duration::from_secs(600);
/// Kept free for the engine when content is handed to clients.
const RESERVE: u64 = 72 << 20;
/// Content copied from the memory of clients at the same time. Each copy takes
/// about 2 MiB, all of them together are part of `RESERVE`.
const UPLOADS: usize = 4;
/// Between two attempts to mount.
const MOUNT_PAUSE: Duration = Duration::from_secs(1);

/// A client that wants to know about changes.
struct Observer {
    events: object_store::EventSender,
    /// It has missed events, because it did not read them.
    behind: Cell<bool>,
}

pub struct Vault {
    store: RefCell<Store>,
    /// How often the store was mounted.
    mounts: Cell<u64>,
    medium: Medium,
    observers: RefCell<Vec<Observer>>,
    /// Those who hold a capability on a single object.
    holders: RefCell<BTreeMap<ObjectId, Vec<(u64, data_object::EventSender)>>>,
    next_holder: Cell<u64>,
    reminding: Cell<bool>,
    mounting: Mutex<()>,
    last_mount: Cell<Instant>,
    uploads: Cell<usize>,
    uploaded: Notify,
    /// For the garbage collection.
    used: Cell<Instant>,
    changed: Cell<bool>,
    work: Notify,
}

/// Permission to copy content from the memory of a client.
pub struct Upload<'a>(&'a Vault);

impl Drop for Upload<'_> {
    fn drop(&mut self) {
        self.0.uploads.update(|count| count - 1);
        self.0.uploaded.notify_one();
    }
}

impl Vault {
    pub fn new(mounted: Mounted) -> Rc<Vault> {
        Rc::new(Vault {
            store: RefCell::new(mounted.store),
            mounts: Cell::new(1),
            medium: mounted.medium,
            observers: RefCell::default(),
            holders: RefCell::default(),
            next_holder: Cell::new(1),
            reminding: Cell::new(false),
            mounting: Mutex::new(()),
            last_mount: Cell::new(Instant::default()),
            uploads: Cell::new(0),
            uploaded: Notify::new(),
            used: Cell::new(Instant::now()),
            // An earlier run may have left something.
            changed: Cell::new(true),
            work: Notify::new(),
        })
    }

    pub fn medium(&self) -> &Medium {
        &self.medium
    }

    pub fn store(&self) -> Store {
        self.used.set(Instant::now());
        self.store.borrow().clone()
    }

    /// Number of the current mount, for [`Vault::change_since`].
    pub fn mount(&self) -> u64 {
        self.mounts.get()
    }

    /// Does not count as use, because it may be asked for again and again.
    pub fn stats(&self) -> Stats {
        self.store.borrow().stats()
    }

    // ---- requests ------------------------------------------------------------

    /// Runs a request that changes nothing; after a failure of the device
    /// once more.
    pub async fn read<T>(
        self: &Rc<Self>,
        request: impl AsyncFn(Store) -> Result<T, Error>,
    ) -> Result<T, StoreError> {
        let mount = self.mounts.get();
        let mut result = request(self.store()).await;
        if matches!(result, Err(Error::Device)) && self.recover(mount).await {
            result = request(self.store()).await;
        }
        result.map_err(convert::error)
    }

    /// Runs a change and tells everybody about it.
    ///
    /// After a failure of the device it is not repeated: nobody knows whether
    /// it has taken effect. The client can find out, the store is mounted
    /// again by then.
    pub async fn change<T>(
        self: &Rc<Self>,
        request: impl AsyncFnOnce(Store) -> Result<Committed<T>, Error>,
    ) -> Result<Committed<T>, StoreError> {
        self.change_since(self.mount(), request).await
    }

    /// Like [`Vault::change`] for one that was prepared on the store of
    /// `mount`. If that one is gone the change fails, which says nothing about
    /// the current one.
    pub async fn change_since<T>(
        self: &Rc<Self>,
        mount: u64,
        request: impl AsyncFnOnce(Store) -> Result<Committed<T>, Error>,
    ) -> Result<Committed<T>, StoreError> {
        match request(self.store()).await {
            Ok(done) => {
                self.announce(&done.changed, done.generation).await;
                Ok(done)
            }
            Err(error) => {
                if error == Error::Device {
                    self.recover(mount).await;
                }
                Err(convert::error(error))
            }
        }
    }

    /// Mounts the store again if nobody has done so since the one with the
    /// number `failed`. True if there is another one now.
    async fn recover(self: &Rc<Self>, failed: u64) -> bool {
        let _guard = self.mounting.lock().await;
        if self.mounts.get() != failed {
            return true;
        }
        if self.last_mount.get().elapsed() < MOUNT_PAUSE {
            return false;
        }
        warn!("the disk has failed, the store is opened again");
        let old = self.store.borrow().clone();
        let mounted = remount(&old).await;
        self.last_mount.set(Instant::now());
        match mounted {
            Ok(store) => {
                info!("the store is back, generation {}", store.stats().generation);
                self.store.replace(store);
                self.mounts.set(failed + 1);
                // The last change may have been written or not.
                for observer in &*self.observers.borrow() {
                    observer.behind.set(true);
                }
                self.remind();
                true
            }
            Err(error) => {
                warn!("the store cannot be opened again: {error}");
                false
            }
        }
    }

    /// Waits until few enough others copy content into the store: no number
    /// of requests may take more memory than there is.
    pub async fn upload(&self) -> Upload<'_> {
        while self.uploads.get() >= UPLOADS {
            self.uploaded.notified().await;
        }
        self.uploads.update(|count| count + 1);
        Upload(self)
    }

    /// Whether `size` bytes can be given to a client without taking the
    /// memory the engine needs.
    pub fn has_room(&self, size: u64) -> bool {
        let stats = Domain::current().and_then(|domain| domain.stats());
        // Without a limit (tests) there is nothing to protect.
        stats.map_or(true, |stats| {
            let used = stats.memory_bytes.saturating_add(size);
            stats.memory_limit == 0 || used.saturating_add(RESERVE) <= stats.memory_limit
        })
    }

    // ---- events --------------------------------------------------------------

    pub fn observe(&self, events: object_store::EventSender) {
        self.observers.borrow_mut().push(Observer {
            events,
            behind: Cell::new(false),
        });
    }

    /// Tells `events` about changes of one object until `release`.
    pub fn hold(&self, id: ObjectId, events: data_object::EventSender) -> u64 {
        let number = self.next_holder.get();
        self.next_holder.set(number + 1);
        let mut holders = self.holders.borrow_mut();
        holders.entry(id).or_default().push((number, events));
        number
    }

    pub fn release(&self, id: ObjectId, number: u64) {
        let mut holders = self.holders.borrow_mut();
        if let Some(senders) = holders.get_mut(&id) {
            senders.retain(|(other, _)| *other != number);
            if senders.is_empty() {
                holders.remove(&id);
            }
        }
    }

    async fn announce(self: &Rc<Self>, ids: &[ObjectId], generation: u64) {
        self.changed.set(true);
        self.work.notify_one();
        let mut missed = false;
        self.observers.borrow_mut().retain(|observer| {
            for id in ids {
                if observer.behind.get() {
                    break;
                }
                match observer.events.changed(convert::wire_id(*id), generation) {
                    Err(SendError::Disconnected) => return false,
                    Err(_) => observer.behind.set(true),
                    Ok(()) => {}
                }
            }
            missed |= observer.behind.get();
            true
        });
        if missed {
            self.remind();
        }
        for id in ids {
            if !self.holders.borrow().contains_key(id) {
                continue;
            }
            // Erased objects have no head; their capabilities find nothing.
            let store = self.store.borrow().clone();
            let Ok(info) = store.info(*id).await else {
                continue;
            };
            let head = convert::wire_version(info.head);
            for (_, holder) in self.holders.borrow().get(id).into_iter().flatten() {
                // One that does not read its events, or is about to be
                // released.
                let _ = holder.changed(head);
            }
        }
    }

    /// Tells those who have missed events that everything may have changed,
    /// as soon as they have read the others.
    fn remind(self: &Rc<Self>) {
        if self.reminding.replace(true) {
            return;
        }
        let vault = self.clone();
        exec::spawn(async move {
            loop {
                let generation = vault.store.borrow().stats().generation;
                let mut waiting = false;
                vault.observers.borrow_mut().retain(|observer| {
                    if observer.behind.get() {
                        let everything = common::ObjectId::default();
                        match observer.events.changed(everything, generation) {
                            Ok(()) => observer.behind.set(false),
                            Err(SendError::Disconnected) => return false,
                            Err(_) => waiting = true,
                        }
                    }
                    true
                });
                if !waiting {
                    break;
                }
                sleep(Duration::from_millis(200)).await;
            }
            vault.reminding.set(false);
        });
    }

    // ---- when idle -------------------------------------------------------------

    /// Tidies up in small steps whenever the store was not used for a while.
    /// Never ends.
    pub async fn maintain(&self) -> Infallible {
        let mut compacted = Instant::now();
        loop {
            while !self.changed.take() {
                self.work.notified().await;
            }
            let start = Instant::now();
            loop {
                self.idle(start).await;
                let store = self.store.borrow().clone();
                match store.gc_step(STEP).await {
                    Ok(progress) if progress.more => {}
                    Ok(_) => break,
                    Err(error) => {
                        // The next change tries again.
                        warn!("tidying up has failed: {error}");
                        break;
                    }
                }
            }
            if compacted.elapsed() > COMPACT_PAUSE {
                loop {
                    self.idle(start).await;
                    let store = self.store.borrow().clone();
                    match store.compact_step(COMPACT_STEP).await {
                        Ok(progress) if progress.more => {}
                        // Without space or after a failure: another time
                        Ok(_) | Err(_) => break,
                    }
                }
                compacted = Instant::now();
            }
        }
    }

    /// Waits until nobody has used the store for a while, or for too long
    /// since `start`.
    async fn idle(&self, start: Instant) {
        loop {
            if start.elapsed() > PATIENCE {
                return sleep(PAUSE).await;
            }
            let quiet = self.used.get().elapsed();
            if quiet >= IDLE {
                return;
            }
            sleep(IDLE - quiet).await;
        }
    }

    /// Everything that was answered is durable anyway; this is for what the
    /// device may still have to do.
    pub async fn finish(&self) {
        let store = self.store.borrow().clone();
        if store.io().flush().await.is_err() {
            warn!("the disk was not flushed at the end");
        }
    }
}
