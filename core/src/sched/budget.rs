//! Profiles as the run queue sees them, and budgets of `Class::Deadline`.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicI64, AtomicU32, AtomicU64, Ordering};

use synordel_abi::{Class, Error, Profile, Result};

use crate::arch::percpu;

/// Ranks 1..=48: three classes with sixteen priorities each. 0 is idle.
pub const LEVELS: usize = 48;
/// Rank of a deadline thread with budget left.
pub const DEADLINE_RANK: u32 = LEVELS as u32 + 1;

const MIN_PERIOD: u64 = 500_000;
const MAX_PERIOD: u64 = 1_000_000_000;
/// Share of all processors that deadline threads may reserve, in 1/1000.
const RESERVABLE: u32 = 800;

static RESERVED: AtomicU32 = AtomicU32::new(0);

/// Processor time for each period. While some is left the thread runs ahead
/// of all others; afterwards it competes as a normal thread until the next
/// period begins.
pub struct Budget {
    period: u64,
    budget: u64,
    share: u32,
    left: AtomicI64,
    /// End of the current period; also the priority among deadline threads.
    deadline: AtomicU64,
}

impl Budget {
    fn new(period: u64, budget: u64) -> Result<Arc<Budget>> {
        if !(MIN_PERIOD..=MAX_PERIOD).contains(&period) || budget == 0 || budget > period {
            return Err(Error::Invalid);
        }
        let share = (budget * 1000).div_ceil(period) as u32;
        let limit = RESERVABLE * percpu::count();
        let before = RESERVED.fetch_add(share, Ordering::Relaxed);
        if before + share > limit {
            RESERVED.fetch_sub(share, Ordering::Relaxed);
            return Err(Error::Full);
        }
        // Dropping it returns the share, also when the allocation fails.
        Arc::try_new(Budget {
            period,
            budget,
            share,
            left: AtomicI64::new(0),
            deadline: AtomicU64::new(0),
        })
        .map_err(|_| Error::NoMemory)
    }

    /// Starts the next period if the current one is over; tells whether time
    /// is left.
    pub fn available(&self, now: u64) -> bool {
        let deadline = self.deadline.load(Ordering::Relaxed);
        if now >= deadline {
            // Keep the phase while the thread is active, start afresh after a
            // longer pause.
            let next = deadline + self.period;
            let next = if next > now { next } else { now + self.period };
            self.deadline.store(next, Ordering::Relaxed);
            // Time used beyond the budget (the timer is never exact) counts
            // for the next period, but never costs more than one.
            let budget = self.budget as i64;
            let debt = self.left.load(Ordering::Relaxed).clamp(-budget, 0);
            let left = if next - now < self.period {
                budget + debt
            } else {
                budget
            };
            self.left.store(left, Ordering::Relaxed);
        }
        self.left.load(Ordering::Relaxed) > 0
    }

    pub fn consume(&self, time: u64) {
        self.left.fetch_sub(time as i64, Ordering::Relaxed);
    }

    pub fn left(&self) -> u64 {
        self.left.load(Ordering::Relaxed).max(0) as u64
    }

    pub fn deadline(&self) -> u64 {
        self.deadline.load(Ordering::Relaxed)
    }
}

impl Drop for Budget {
    fn drop(&mut self) {
        RESERVED.fetch_sub(self.share, Ordering::Relaxed);
    }
}

/// What a thread runs with: its own profile combined with inherited ones.
#[derive(Clone)]
pub struct Effective {
    /// Rank without budget, 1..=48.
    pub level: u8,
    pub budget: Option<Arc<Budget>>,
}

impl Effective {
    /// Threads begin with it, and need an authority to get beyond it.
    pub const DEFAULT: Effective = Effective::level(Class::Normal, 8);

    /// Highest level a thread of a domain reaches without authority: the
    /// default, or for a background domain the top of its class.
    pub const fn ceiling(background: bool) -> u8 {
        if background {
            Self::level_of(Class::Background, 15)
        } else {
            Self::level_of(Class::Normal, 8)
        }
    }

    /// Profile a new thread of a domain with this ceiling starts with.
    pub fn initial(ceiling: u8) -> Effective {
        if ceiling < Self::DEFAULT.level {
            Self::level(Class::Background, 8)
        } else {
            Self::DEFAULT
        }
    }

    pub const fn level(class: Class, priority: u32) -> Effective {
        Effective {
            level: Self::level_of(class, priority),
            budget: None,
        }
    }

    const fn level_of(class: Class, priority: u32) -> u8 {
        let base = match class {
            Class::Background => 1,
            // A deadline thread without budget is a normal one.
            Class::Normal | Class::Deadline => 17,
            Class::Interactive => 33,
        };
        (base + priority) as u8
    }

    /// Checks a profile from ring 3. `ceiling`: of the domain of the thread.
    pub fn from_profile(profile: &Profile, privileged: bool, ceiling: u8) -> Result<Effective> {
        let class = match profile.class {
            0 => Class::Deadline,
            1 => Class::Interactive,
            2 => Class::Normal,
            3 => Class::Background,
            _ => return Err(Error::Invalid),
        };
        if profile.priority > 15 {
            return Err(Error::Invalid);
        }
        let mut effective = Self::level(class, profile.priority);
        // Ranks are strict: what is above the default would keep everybody
        // who has it from the processors.
        if (class < Class::Normal || effective.level > ceiling) && !privileged {
            return Err(Error::Denied);
        }
        if class == Class::Deadline {
            effective.budget = Some(Budget::new(profile.period_ns, profile.budget_ns)?);
        }
        Ok(effective)
    }

    /// Current rank; starts a new budget period when due.
    #[inline]
    pub fn rank(&self, now: u64) -> u32 {
        match &self.budget {
            Some(budget) if budget.available(now) => DEADLINE_RANK,
            _ => u32::from(self.level),
        }
    }

    /// Combines two profiles: the higher level, and the budget that is due
    /// first.
    pub fn combine(&mut self, other: &Effective) {
        self.level = self.level.max(other.level);
        if let Some(budget) = &other.budget
            && self
                .budget
                .as_ref()
                .is_none_or(|b| budget.deadline() < b.deadline())
        {
            self.budget = Some(budget.clone());
        }
    }
}
