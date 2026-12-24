//! Leases: revoking a whole derivation tree at once.
//!
//! Every handle carries the lease it was derived through; everything obtained
//! through a leased handle (copies, slices, transfers, created objects)
//! carries it too. Revoking marks the subtree, so that using such a handle
//! needs one flag test, and then undoes what is in progress: mappings, waits
//! and watches.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use synordel_abi::{Error, Result, signals};

use super::Header;
use super::signal::Observer;
use crate::mm::aspace::AddressSpace;
use crate::sched::Thread;
use crate::sched::wait::{WaitToken, Wake};
use crate::sync::SpinLock;

/// Leases can be derived from leases, but not without end.
const MAX_DEPTH: u32 = 32;

pub struct LeaseNode {
    revoked: AtomicBool,
    depth: u32,
    /// Keeps nothing alive but the chain itself.
    _parent: Option<Arc<LeaseNode>>,
    inner: SpinLock<Inner>,
}

struct Inner {
    children: Vec<Weak<LeaseNode>>,
    /// Address spaces with mappings through this lease, or about to get one.
    spaces: Vec<Weak<AddressSpace>>,
    dependents: BTreeMap<u64, Dependent>,
    next: u64,
}

/// Something in progress that ends with the lease.
pub enum Dependent {
    Wait(Arc<Thread>, WaitToken),
    Watch(Weak<Observer>),
}

/// Keeps a [`Dependent`] registered while it lives.
pub struct Registration {
    node: Arc<LeaseNode>,
    id: u64,
}

impl Drop for Registration {
    fn drop(&mut self) {
        let removed = self.node.inner.lock().dependents.remove(&self.id);
        drop(removed);
    }
}

/// Adds to a list of weak references, reusing the room of dead ones.
fn remember<T>(list: &mut Vec<Weak<T>>, item: Weak<T>) -> Result<()> {
    if list.len() == list.capacity() {
        list.retain(|w| w.strong_count() != 0);
    }
    list.try_reserve(1).map_err(|_| Error::NoMemory)?;
    list.push(item);
    Ok(())
}

impl LeaseNode {
    pub fn new(parent: Option<Arc<LeaseNode>>) -> Result<Arc<LeaseNode>> {
        let depth = parent.as_ref().map_or(0, |p| p.depth + 1);
        if depth >= MAX_DEPTH {
            return Err(Error::Full);
        }
        let node = Arc::try_new(LeaseNode {
            revoked: AtomicBool::new(false),
            depth,
            _parent: parent.clone(),
            inner: SpinLock::new(Inner {
                children: Vec::new(),
                spaces: Vec::new(),
                dependents: BTreeMap::new(),
                next: 0,
            }),
        })
        .map_err(|_| Error::NoMemory)?;
        if let Some(parent) = parent {
            let mut inner = parent.inner.lock();
            if parent.is_revoked() {
                return Err(Error::Revoked);
            }
            remember(&mut inner.children, Arc::downgrade(&node))?;
        }
        Ok(node)
    }

    #[inline]
    pub fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    /// Announces a mapping through this lease. The address space calls this
    /// with its regions locked before it installs anything: a revocation from
    /// then on finds the space and waits for that lock.
    pub fn register_space(&self, space: &Weak<AddressSpace>) -> Result<()> {
        let mut inner = self.inner.lock();
        if self.is_revoked() {
            return Err(Error::Revoked);
        }
        if inner.spaces.iter().any(|w| w.ptr_eq(space)) {
            return Ok(());
        }
        remember(&mut inner.spaces, space.clone())
    }

    /// Runs something short unless the lease was revoked. Once a revocation
    /// has returned, nothing runs any more.
    pub fn while_valid(&self, f: impl FnOnce() -> Result<()>) -> Result<()> {
        let _inner = self.inner.lock();
        if self.is_revoked() {
            return Err(Error::Revoked);
        }
        f()
    }

    pub fn register(self: &Arc<Self>, dependent: Dependent) -> Result<Registration> {
        let mut inner = self.inner.lock();
        if self.is_revoked() {
            return Err(Error::Revoked);
        }
        let id = inner.next;
        inner.next += 1;
        inner.dependents.insert(id, dependent);
        Ok(Registration {
            node: self.clone(),
            id,
        })
    }

    /// Marks this node and everything below, then ends what depends on it.
    /// When this returns no mapping made through the subtree exists.
    ///
    /// That holds for everybody who revokes, also if somebody else is in the
    /// middle of revoking a part of the subtree and does not get on: the
    /// lists stay complete until all the work is done, so each one finds all
    /// of it and does it, or waits for the address space.
    fn revoke(self: &Arc<Self>) {
        let mut nodes = Vec::from([self.clone()]);
        let mut spaces: Vec<Arc<AddressSpace>> = Vec::new();
        let mut at = 0;
        while at < nodes.len() {
            let node = nodes[at].clone();
            let inner = node.inner.lock();
            // Under the lock: after this nothing new is registered.
            node.revoked.store(true, Ordering::Release);
            nodes.extend(inner.children.iter().filter_map(Weak::upgrade));
            spaces.extend(inner.spaces.iter().filter_map(Weak::upgrade));
            at += 1;
        }
        // The mappings first: the rest takes as long as others want it to.
        spaces.sort_unstable_by_key(Arc::as_ptr);
        spaces.dedup_by(|a, b| Arc::ptr_eq(a, b));
        for space in &spaces {
            space.drop_revoked();
        }
        for node in &nodes {
            while let Some(dependent) = node.next_dependent() {
                match dependent {
                    Dependent::Wait(thread, token) => {
                        thread.wake(token, Wake::Revoked);
                    }
                    Dependent::Watch(observer) => {
                        if let Some(observer) = observer.upgrade() {
                            observer.detach();
                            observer.fire(signals::REVOKED);
                        }
                    }
                }
            }
        }
        for node in &nodes {
            let done = {
                let mut inner = node.inner.lock();
                (
                    core::mem::take(&mut inner.children),
                    core::mem::take(&mut inner.spaces),
                )
            };
            drop(done);
        }
    }

    fn next_dependent(&self) -> Option<Dependent> {
        let first = self.inner.lock().dependents.pop_first();
        first.map(|(_, dependent)| dependent)
    }
}

/// The capability to revoke.
pub struct Lease {
    pub header: Header,
    node: Arc<LeaseNode>,
}

impl Lease {
    pub fn new(node: Arc<LeaseNode>) -> Result<Arc<Lease>> {
        Arc::try_new(Lease {
            header: Header::new(),
            node,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn revoke(&self) {
        self.node.revoke();
        self.header.signals.update(0, signals::REVOKED);
    }
}
