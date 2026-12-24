//! Domains: address space, handle table, budget and threads under one name.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt;
use core::sync::atomic::{AtomicU64, Ordering};

use synordel_abi::{DomainStats, Error, Result, Rights, domain_state, signals};

use super::table::HandleTable;
use super::{Handle, Header};
use crate::mm::aspace::AddressSpace;
use crate::mm::frames;
use crate::mm::memory::Account;
use crate::sched::budget::Effective;
use crate::sched::{self, Body, Entry, Thread};
use crate::sync::SpinLock;

/// Name of a domain or thread for logs and statistics: at most 32 bytes.
#[derive(Clone, Copy)]
pub struct Name([u8; 32]);

impl Name {
    /// Cuts at a character boundary.
    pub fn new(name: &str) -> Self {
        let end = name.floor_char_boundary(32);
        let mut bytes = [0; 32];
        bytes[..end].copy_from_slice(&name.as_bytes()[..end]);
        Name(bytes)
    }

    pub fn as_str(&self) -> &str {
        let end = self.0.iter().position(|b| *b == 0).unwrap_or(32);
        core::str::from_utf8(&self.0[..end]).unwrap_or("?")
    }
}

impl fmt::Display for Name {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

struct Life {
    /// `synordel_abi::domain_state`.
    state: u32,
    exit_code: i32,
    /// Started threads that have not ended.
    threads: Vec<Arc<Thread>>,
}

pub struct Domain {
    pub header: Header,
    pub name: Name,
    /// Highest scheduling level its threads reach without authority.
    pub ceiling: u8,
    pub account: Arc<Account>,
    pub space: Arc<AddressSpace>,
    pub handles: HandleTable,
    life: SpinLock<Life>,
    pub cpu_ns: AtomicU64,
    pub messages: AtomicU64,
}

/// All domains, oldest first.
static DOMAINS: SpinLock<Vec<Weak<Domain>>> = SpinLock::new(Vec::new());

fn has_ended(state: u32) -> bool {
    state >= domain_state::EXITED
}

impl Domain {
    pub fn new(
        name: Name,
        memory_limit: u64,
        handle_limit: u32,
        ceiling: u8,
    ) -> Result<Arc<Domain>> {
        let account = Arc::try_new(Account::new(memory_limit)).map_err(|_| Error::NoMemory)?;
        let domain = Arc::try_new(Domain {
            header: Header::new(),
            name,
            ceiling,
            space: AddressSpace::new(account.clone())?,
            account,
            handles: HandleTable::new(handle_limit),
            life: SpinLock::new(Life {
                state: domain_state::CREATED,
                exit_code: 0,
                threads: Vec::new(),
            }),
            cpu_ns: AtomicU64::new(0),
            messages: AtomicU64::new(0),
        })
        .map_err(|_| Error::NoMemory)?;
        let mut domains = DOMAINS.lock();
        domains.retain(|d| d.strong_count() != 0);
        domains.try_reserve(1).map_err(|_| Error::NoMemory)?;
        domains.push(Arc::downgrade(&domain));
        drop(domains);
        Ok(domain)
    }

    /// The domain of kernel threads. Not listed among the others.
    pub fn new_kernel() -> Arc<Domain> {
        let ceiling = Effective::ceiling(false);
        let domain =
            Self::new(Name::new("core"), 0, 0, ceiling).expect("memory for the kernel domain");
        DOMAINS.lock().clear();
        domain.life.lock().state = domain_state::RUNNING;
        domain
    }

    /// Runs the first thread. The startup channel moves into the new domain,
    /// which finds its handle in the first argument.
    pub fn start(
        self: &Arc<Self>,
        thread: &Arc<Thread>,
        mut entry: Entry,
        channel: Option<Handle>,
    ) -> core::result::Result<(), (Error, Option<Handle>)> {
        if !Arc::ptr_eq(&thread.domain, self) {
            return Err((Error::Invalid, channel));
        }
        {
            let mut life = self.life.lock();
            if life.state != domain_state::CREATED {
                return Err((Error::BadState, channel));
            }
            // Before anything moves: the rest cannot fail.
            if life.threads.try_reserve(1).is_err() || !self.handles.has_room() {
                return Err((Error::NoMemory, channel));
            }
            if let Err(error) = thread.claim_start() {
                return Err((error, channel));
            }
            life.state = domain_state::RUNNING;
            life.threads.push(thread.clone());
        }
        if let Some(channel) = channel
            && let Ok(raw) = self.handles.insert(channel)
        {
            entry.arguments[0] = u64::from(raw.0);
        }
        Self::launch(thread, entry);
        Ok(())
    }

    /// Runs a further thread.
    pub fn start_thread(&self, thread: &Arc<Thread>, entry: Entry) -> Result<()> {
        {
            let mut life = self.life.lock();
            if life.state != domain_state::RUNNING {
                return Err(Error::BadState);
            }
            life.threads.try_reserve(1).map_err(|_| Error::NoMemory)?;
            thread.claim_start()?;
            life.threads.push(thread.clone());
        }
        Self::launch(thread, entry);
        Ok(())
    }

    fn launch(thread: &Arc<Thread>, entry: Entry) {
        if let Body::User(slot) = &thread.body {
            *slot.lock() = Some(entry);
        }
        // Should the domain have been ended in the meantime, the thread finds
        // out before it enters ring 3.
        sched::start(thread.clone());
    }

    /// Ends the domain. Its threads leave when they next would enter ring 3;
    /// the last one cleans up. Only the first call has an effect.
    pub fn terminate(self: &Arc<Self>, state: u32, exit_code: i32) -> bool {
        let threads = {
            let mut life = self.life.lock();
            if has_ended(life.state) {
                return false;
            }
            life.state = state;
            life.exit_code = exit_code;
            life.threads.clone()
        };
        if threads.is_empty() {
            // Never started.
            self.clean_up();
        }
        for thread in &threads {
            thread.kill();
        }
        true
    }

    /// Called by every thread on its way out.
    pub fn thread_ended(self: &Arc<Self>, thread: &Arc<Thread>) {
        let last = {
            let mut life = self.life.lock();
            let Some(at) = life.threads.iter().position(|t| Arc::ptr_eq(t, thread)) else {
                // Kernel threads are not listed.
                return;
            };
            // From here on this thread uses the kernel's tables only: it may
            // be preempted before it is gone, and the last thread, which may
            // be faster, frees the tables of the domain.
            thread.detached.store(true, Ordering::Release);
            life.threads.swap_remove(at);
            let last = life.threads.is_empty();
            if last && life.state == domain_state::RUNNING {
                life.state = domain_state::EXITED;
            }
            last
        };
        if last {
            self.clean_up();
        }
    }

    /// Gives everything back and tells those who wait for the end.
    fn clean_up(self: &Arc<Self>) {
        self.handles.close();
        self.space.close();
        self.header.signals.update(0, signals::TERMINATED);
        crate::init::domain_ended(self);
    }

    pub fn state(&self) -> (u32, i32) {
        let life = self.life.lock();
        (life.state, life.exit_code)
    }

    pub fn has_ended(&self) -> bool {
        has_ended(self.life.lock().state)
    }

    pub fn stats(&self) -> DomainStats {
        let (state, exit_code, threads) = {
            let life = self.life.lock();
            (life.state, life.exit_code, life.threads.len() as u32)
        };
        DomainStats {
            koid: self.header.koid,
            name: self.name.0,
            state,
            exit_code,
            threads,
            handles: self.handles.len(),
            memory_bytes: self.account.used(),
            memory_limit: self.account.limit(),
            cpu_ns: self.cpu_ns.load(Ordering::Relaxed)
                + sched::running_time(|t| core::ptr::eq(Arc::as_ptr(&t.domain), self)),
            ipc_messages: self.messages.load(Ordering::Relaxed),
        }
    }

    /// Adds a capability the caller asked for, mostly to a new object. The
    /// small ones are not charged, as the number of handles bounds them.
    pub fn grant(
        &self,
        object: impl Into<super::Object>,
        rights: Rights,
        lease: Option<Arc<super::lease::LeaseNode>>,
    ) -> Result<synordel_abi::RawHandle> {
        let handle = Handle::new(object, rights, lease);
        frames::check_reserve()?;
        self.handles.insert(handle)
    }
}

/// All existing domains except the kernel's own.
pub fn all() -> Vec<Arc<Domain>> {
    DOMAINS.lock().iter().filter_map(Weak::upgrade).collect()
}
