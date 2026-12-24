//! Threads.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use synordel_abi::{Class, Error, Result, signals};

use super::budget::Effective;
use super::{SchedState, profile_changed};
use crate::arch::fpu::FpuState;
use crate::mm::memory::Charge;
use crate::mm::stack::{KernelStack, STACK_SIZE};
use crate::object::Header;
use crate::object::channel::Call;
use crate::object::domain::{Domain, Name};
use crate::sync::SpinLock;

/// Where a thread enters ring 3.
#[derive(Clone, Copy)]
pub struct Entry {
    pub address: u64,
    pub stack: u64,
    pub arguments: [u64; 2],
}

pub enum Body {
    Idle,
    /// Kernel code; used by boot and the self-tests.
    Kernel(fn(usize), usize),
    /// Set by `thread_start`.
    User(SpinLock<Option<Entry>>),
}

struct Inheritance {
    own: Effective,
    /// Profiles of callers this thread works for, by call.
    lent: Vec<(usize, Effective)>,
}

pub struct Thread {
    pub header: Header,
    pub name: Name,
    pub domain: Arc<Domain>,
    pub body: Body,
    /// `None` for the idle thread of the boot processor, which continues on
    /// the boot stack.
    stack: Option<KernelStack>,
    pub fpu: Option<FpuState>,
    pub fs_base: AtomicU64,
    /// Processor whose registers hold the extended state.
    pub fpu_cpu: AtomicU32,

    /// See `wait.rs`.
    pub(super) wait: AtomicU64,
    pub killed: AtomicBool,
    /// The thread is on its way out and must not load its address space again.
    pub detached: AtomicBool,
    started: AtomicBool,

    /// Processor whose run queue lock protects `state`.
    pub(super) cpu: AtomicU32,
    pub(super) state: UnsafeCell<SchedState>,
    /// Stack pointer while not running.
    pub(super) context: UnsafeCell<u64>,

    inheritance: SpinLock<Inheritance>,
    /// Copy of `inheritance.own.level` for the quick test in `would_gain`.
    own_level: AtomicU8,
    blocked_call: SpinLock<Option<Arc<Call>>>,
    pub cpu_ns: AtomicU64,
    _charge: Option<Charge>,
}

// SAFETY: `state` and `context` are protected by the run queue lock of `cpu`,
// everything else synchronises itself.
unsafe impl Sync for Thread {}
// SAFETY: as above.
unsafe impl Send for Thread {}

impl Thread {
    fn build(
        name: Name,
        domain: &Arc<Domain>,
        body: Body,
        stack: Option<KernelStack>,
        profile: Effective,
    ) -> Result<Arc<Thread>> {
        let user = matches!(body, Body::User(_));
        let (fpu, charge) = if user {
            let charge = Charge::new(&domain.account, STACK_SIZE + 2048)?;
            (Some(FpuState::new().ok_or(Error::NoMemory)?), Some(charge))
        } else {
            (None, None)
        };
        let context = stack
            .as_ref()
            .map_or(0, |s| super::initial_context(s.top()));
        Arc::try_new(Thread {
            header: Header::new(),
            name,
            domain: domain.clone(),
            body,
            stack,
            fpu,
            fs_base: AtomicU64::new(0),
            fpu_cpu: AtomicU32::new(u32::MAX),
            wait: AtomicU64::new(0),
            killed: AtomicBool::new(false),
            detached: AtomicBool::new(false),
            started: AtomicBool::new(false),
            cpu: AtomicU32::new(0),
            own_level: AtomicU8::new(profile.level),
            state: UnsafeCell::new(SchedState::new(profile.clone())),
            context: UnsafeCell::new(context),
            inheritance: SpinLock::new(Inheritance {
                own: profile,
                lent: Vec::new(),
            }),
            blocked_call: SpinLock::new(None),
            cpu_ns: AtomicU64::new(0),
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn new_user(name: Name, domain: &Arc<Domain>) -> Result<Arc<Thread>> {
        let stack = KernelStack::new()?;
        let profile = Effective::level(Class::Normal, 8);
        Self::build(
            name,
            domain,
            Body::User(SpinLock::new(None)),
            Some(stack),
            profile,
        )
    }

    pub fn new_kernel(
        name: &str,
        profile: Effective,
        f: fn(usize),
        arg: usize,
    ) -> Result<Arc<Thread>> {
        let stack = KernelStack::new()?;
        Self::build(
            Name::new(name),
            super::kernel_domain(),
            Body::Kernel(f, arg),
            Some(stack),
            profile,
        )
    }

    /// `own_stack` false: the caller's current stack becomes the idle thread.
    pub(super) fn new_idle(own_stack: bool) -> Arc<Thread> {
        let stack = own_stack.then(|| KernelStack::new().expect("memory for an idle thread"));
        let profile = Effective {
            level: 0,
            budget: None,
        };
        Self::build(
            Name::new("idle"),
            super::kernel_domain(),
            Body::Idle,
            stack,
            profile,
        )
        .expect("memory for an idle thread")
    }

    pub fn is_idle(&self) -> bool {
        matches!(self.body, Body::Idle)
    }

    pub fn stack_top(&self) -> u64 {
        self.stack.as_ref().map_or(0, KernelStack::top)
    }

    /// Marks the thread as started; it can happen only once.
    pub fn claim_start(&self) -> Result<()> {
        if self.started.swap(true, Ordering::AcqRel) {
            Err(Error::BadState)
        } else {
            Ok(())
        }
    }

    /// Ends the thread as soon as it is about to enter ring 3.
    pub fn kill(self: &Arc<Self>) {
        self.killed.store(true, Ordering::SeqCst);
        self.interrupt_wait();
        super::kick_running(self);
    }

    pub(super) fn signal_end(&self) {
        self.header.signals.update(0, signals::TERMINATED);
    }

    // ---- profile and inheritance ------------------------------------------

    /// Own profile combined with everything inherited.
    pub fn effective(&self) -> Effective {
        self.inheritance.lock().combined()
    }

    /// Whether inheriting `profile` could change anything. A thread whose own
    /// class is lowered during a call it did not gain from keeps the lower
    /// one for that call.
    pub fn would_gain(&self, profile: &Effective) -> bool {
        profile.budget.is_some() || profile.level > self.own_level.load(Ordering::Relaxed)
    }

    pub fn lend(self: &Arc<Self>, call: usize, profile: Effective) {
        let mut inheritance = self.inheritance.lock();
        match inheritance.lent.iter_mut().find(|(id, _)| *id == call) {
            Some(entry) => entry.1 = profile,
            None => inheritance.lent.push((call, profile)),
        }
        // The run queue lock nests inside, so concurrent changes arrive there
        // in the right order.
        super::set_effective(self, inheritance.combined());
    }

    pub fn take_back(self: &Arc<Self>, call: usize) {
        let mut inheritance = self.inheritance.lock();
        let Some(at) = inheritance.lent.iter().position(|(id, _)| *id == call) else {
            return;
        };
        let removed = inheritance.lent.swap_remove(at);
        super::set_effective(self, inheritance.combined());
        drop(inheritance);
        drop(removed);
    }

    pub fn set_profile(self: &Arc<Self>, profile: Effective, affinity: u64) {
        let old = {
            let mut inheritance = self.inheritance.lock();
            self.own_level.store(profile.level, Ordering::Relaxed);
            let old = core::mem::replace(&mut inheritance.own, profile);
            super::set_affinity(self, affinity);
            super::set_effective(self, inheritance.combined());
            old
        };
        drop(old);
        profile_changed(self);
    }

    pub fn set_blocked_call(&self, call: Option<Arc<Call>>) {
        let old = core::mem::replace(&mut *self.blocked_call.lock(), call);
        drop(old);
    }

    pub(super) fn blocked_call(&self) -> Option<Arc<Call>> {
        self.blocked_call.lock().clone()
    }
}

impl Inheritance {
    fn combined(&self) -> Effective {
        let mut result = self.own.clone();
        for (_, profile) in &self.lent {
            result.combine(profile);
        }
        result
    }
}
