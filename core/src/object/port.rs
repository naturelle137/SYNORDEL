//! Ports: the place where a component waits for everything at once.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::Arc;
use core::sync::atomic::AtomicU32;

use synordel_abi::{Deadline, Error, Packet, PacketKind, Result, signals};

use super::lease::{Dependent, LeaseNode};
use super::signal::{Observer, Target};
use super::{Header, Object};
use crate::mm::memory::Account;
use crate::mm::{compact_queue, round_up};
use crate::sched::wait::{WaitToken, Wake};
use crate::sched::{self, Thread};
use crate::sync::{Once, SpinLock};

/// Packets queued by `port_queue`; watches are bounded by their number.
const USER_LIMIT: usize = 4096;
/// Watches per port.
const WATCH_LIMIT: usize = 64 * 1024;
/// What a watch and a packet take from the kernel's heap, with their places
/// in lists that grow by doubling.
const WATCH_COST: usize = 320;
const PACKET_COST: usize = 80;
/// A port pays for its entries in steps of this size and keeps what it has, so
/// watching again and again costs nothing.
const STEP: u64 = 1024;

enum Queued {
    User(Packet),
    Signal { koid: u64, key: u64, signals: u32 },
}

struct Inner {
    queue: VecDeque<Queued>,
    user: usize,
    /// By object and key; an entry stays until its packet is delivered.
    watches: BTreeMap<(u64, u64), Arc<Observer>>,
    waiters: VecDeque<(Arc<Thread>, WaitToken)>,
    /// Bytes charged to the account.
    paid: u64,
}

pub struct Port {
    pub header: Header,
    /// Of the domain that created the port.
    account: Arc<Account>,
    inner: SpinLock<Inner>,
}

impl Drop for Port {
    fn drop(&mut self) {
        self.account.release(self.inner.lock().paid);
    }
}

impl Port {
    pub fn new(account: &Arc<Account>) -> Result<Arc<Port>> {
        Arc::try_new(Port {
            header: Header::new(),
            account: account.clone(),
            inner: SpinLock::new(Inner {
                queue: VecDeque::new(),
                user: 0,
                watches: BTreeMap::new(),
                waiters: VecDeque::new(),
                paid: 0,
            }),
        })
        .map_err(|_| Error::NoMemory)
    }

    /// Pays for one more entry and makes room for all packets that are queued
    /// or can fire: delivery cannot fail.
    fn make_room(&self, inner: &mut Inner, cost: usize) -> Result<()> {
        let cost = inner.watches.len() * WATCH_COST + inner.user * PACKET_COST + cost;
        if cost as u64 > inner.paid {
            let more = round_up(cost as u64 - inner.paid, STEP);
            self.account.charge(more)?;
            inner.paid += more;
        }
        let needed = inner.watches.len() + 1 + inner.user;
        let missing = needed.saturating_sub(inner.queue.len());
        inner
            .queue
            .try_reserve(missing)
            .map_err(|_| Error::NoMemory)
    }

    /// One packet as soon as `object` shows one of `mask`. If the capability
    /// is revoked before that, the packet reports `signals::REVOKED`.
    pub fn watch(
        self: &Arc<Self>,
        object: &Object,
        lease: Option<&Arc<LeaseNode>>,
        key: u64,
        mask: u32,
    ) -> Result<()> {
        // A chain of ports watching each other could recurse without bound.
        if matches!(object, Object::Port(_)) {
            return Err(Error::Unsupported);
        }
        if let Object::Channel(end) = object {
            end.expect_reader();
        }
        let koid = object.header().koid;
        let observer = Arc::try_new(Observer {
            mask,
            seen: AtomicU32::new(0),
            target: Target::Port {
                port: Arc::downgrade(self),
                object: object.clone(),
                key,
            },
            lease: Once::new(),
        })
        .map_err(|_| Error::NoMemory)?;
        {
            let mut inner = self.inner.lock();
            if inner.watches.contains_key(&(koid, key)) {
                return Err(Error::Exists);
            }
            if inner.watches.len() >= WATCH_LIMIT {
                return Err(Error::Full);
            }
            self.make_room(&mut inner, WATCH_COST)?;
            inner.watches.insert((koid, key), observer.clone());
        }
        if let Some(node) = lease {
            match node.register(Dependent::Watch(Arc::downgrade(&observer))) {
                Ok(registration) => {
                    observer.lease.set(registration);
                }
                Err(error) => {
                    self.forget(&observer);
                    return Err(error);
                }
            }
        }
        if let Err(error) = object.header().signals.observe(&observer) {
            self.forget(&observer);
            return Err(error);
        }
        // Closed in the meantime: nobody will cancel the observer any more.
        if !object.header().has_handles() {
            object.header().signals.forget(&observer);
            self.forget(&observer);
            return Err(Error::BadHandle);
        }
        Ok(())
    }

    /// Drops a watch and its undelivered packet.
    pub fn unwatch(&self, object: &Object, key: u64) -> Result<()> {
        let koid = object.header().koid;
        let observer = {
            let mut inner = self.inner.lock();
            let observer = inner.watches.remove(&(koid, key)).ok_or(Error::NotFound)?;
            inner.queue.retain(
                |q| !matches!(q, Queued::Signal { koid: k, key: y, .. } if *k == koid && *y == key),
            );
            self.update_readable(&inner);
            observer
        };
        object.header().signals.forget(&observer);
        Ok(())
    }

    fn is_registered(inner: &Inner, observer: &Arc<Observer>) -> Option<(u64, u64)> {
        let id = observer.watch_id()?;
        Arc::ptr_eq(inner.watches.get(&id)?, observer).then_some(id)
    }

    /// Removes a watch whose object is gone.
    pub fn forget(&self, observer: &Arc<Observer>) {
        let removed = {
            let mut inner = self.inner.lock();
            // A packet that is queued already is still delivered.
            let queued = |inner: &Inner, id: (u64, u64)| {
                inner
                    .queue
                    .iter()
                    .any(|q| matches!(q, Queued::Signal { koid, key, .. } if (*koid, *key) == id))
            };
            match Self::is_registered(&inner, observer) {
                Some(id) if !queued(&inner, id) => inner.watches.remove(&id),
                _ => None,
            }
        };
        drop(removed);
    }

    /// Queues the packet of a watch that fired.
    pub fn deliver(&self, observer: &Arc<Observer>, bits: u32) {
        let mut inner = self.inner.lock();
        let Some((koid, key)) = Self::is_registered(&inner, observer) else {
            return;
        };
        inner.queue.push_back(Queued::Signal {
            koid,
            key,
            signals: bits,
        });
        self.header.signals.assign(0, signals::READABLE);
        Self::wake_one(inner);
        self.header.signals.notify();
    }

    fn wake_one(mut inner: crate::sync::SpinGuard<'_, Inner>) {
        while let Some((thread, token)) = inner.waiters.pop_front() {
            compact_queue(&mut inner.waiters);
            if thread.wake(token, Wake::Signaled) {
                return;
            }
        }
    }

    fn update_readable(&self, inner: &Inner) {
        if inner.queue.is_empty() {
            self.header.signals.assign(signals::READABLE, 0);
        }
    }

    /// `lease`: what the capability depends on; after its revocation nothing
    /// is queued any more.
    pub fn queue(&self, packet: Packet, lease: Option<&Arc<LeaseNode>>) -> Result<()> {
        let held = lease.map(|l| l.hold()).transpose()?;
        let mut inner = self.inner.lock();
        if inner.user >= USER_LIMIT {
            return Err(Error::Full);
        }
        self.make_room(&mut inner, PACKET_COST)?;
        inner.user += 1;
        inner.queue.push_back(Queued::User(Packet {
            kind: PacketKind::User as u32,
            ..packet
        }));
        self.header.signals.assign(0, signals::READABLE);
        // Waking and announcing go on without the lease.
        drop(inner);
        drop(held);
        Self::wake_one(self.inner.lock());
        self.header.signals.notify();
        Ok(())
    }

    /// Takes up to `out.len()` packets, waiting for the first one.
    pub fn wait(
        &self,
        out: &mut [Packet],
        deadline: Deadline,
        lease: Option<&Arc<LeaseNode>>,
    ) -> Result<usize> {
        loop {
            let count = self.take(out);
            if count != 0 {
                return Ok(count);
            }
            let me = sched::current();
            let token = me.arm();
            let registration = match lease {
                Some(node) => match node.register(Dependent::Wait(me.clone(), token)) {
                    Ok(registration) => Some(registration),
                    Err(error) => {
                        me.disarm(token);
                        return Err(error);
                    }
                },
                None => None,
            };
            {
                let mut inner = self.inner.lock();
                if !inner.queue.is_empty() {
                    drop(inner);
                    me.disarm(token);
                    continue;
                }
                if !self.header.has_handles() {
                    drop(inner);
                    me.disarm(token);
                    return Err(Error::Cancelled);
                }
                if inner.waiters.try_reserve(1).is_err() {
                    drop(inner);
                    me.disarm(token);
                    return Err(Error::NoMemory);
                }
                inner.waiters.push_back((me.clone(), token));
            }
            let reason = me.wait(token, deadline);
            drop(registration);
            if reason != Wake::Signaled {
                let removed = {
                    let mut inner = self.inner.lock();
                    let found = inner
                        .waiters
                        .iter()
                        .position(|(t, k)| Arc::ptr_eq(t, &me) && *k == token);
                    let removed = found.and_then(|at| inner.waiters.remove(at));
                    compact_queue(&mut inner.waiters);
                    removed
                };
                drop(removed);
                return Err(reason.error());
            }
        }
    }

    fn take(&self, out: &mut [Packet]) -> usize {
        let mut count = 0;
        while count < out.len() {
            let mut inner = self.inner.lock();
            let Some(queued) = inner.queue.pop_front() else {
                break;
            };
            let mut consumed = None;
            out[count] = match queued {
                Queued::User(packet) => {
                    inner.user -= 1;
                    packet
                }
                Queued::Signal { koid, key, signals } => {
                    consumed = inner.watches.remove(&(koid, key));
                    Packet {
                        key,
                        kind: PacketKind::Signal as u32,
                        signals,
                        data: [0; 2],
                    }
                }
            };
            count += 1;
            self.update_readable(&inner);
            // More for others: they may have been woken for packets that were
            // taken by us.
            let more = !inner.queue.is_empty() && !inner.waiters.is_empty() && count == out.len();
            if more {
                Self::wake_one(inner);
            } else {
                drop(inner);
            }
            drop(consumed);
        }
        count
    }

    /// Returns packets that could not be delivered to ring 3. A watch comes
    /// back as its packet only; it was consumed.
    pub fn give_back(&self, packets: &[Packet]) {
        let mut inner = self.inner.lock();
        if inner.queue.try_reserve(packets.len()).is_err() {
            return;
        }
        for packet in packets.iter().rev() {
            inner.user += 1;
            inner.queue.push_front(Queued::User(*packet));
        }
        self.header.signals.assign(0, signals::READABLE);
        Self::wake_one(inner);
        self.header.signals.notify();
    }

    /// The last capability is gone.
    pub fn close(&self) {
        let (queue, watches, waiters) = {
            let mut inner = self.inner.lock();
            inner.user = 0;
            (
                core::mem::take(&mut inner.queue),
                core::mem::take(&mut inner.watches),
                core::mem::take(&mut inner.waiters),
            )
        };
        for (thread, token) in &waiters {
            thread.wake(*token, Wake::Cancelled);
        }
        for observer in watches.values() {
            observer.detach();
        }
        drop(queue);
    }
}
