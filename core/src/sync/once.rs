use core::cell::UnsafeCell;
use core::mem::MaybeUninit;
use core::ops::Deref;
use core::sync::atomic::{AtomicBool, Ordering};

/// Value written once during boot and read-only afterwards.
pub struct Once<T> {
    ready: AtomicBool,
    value: UnsafeCell<MaybeUninit<T>>,
}

// SAFETY: the value is published with release/acquire on `ready` and never
// changes afterwards.
unsafe impl<T: Send + Sync> Sync for Once<T> {}

impl<T> Once<T> {
    pub const fn new() -> Self {
        Once {
            ready: AtomicBool::new(false),
            value: UnsafeCell::new(MaybeUninit::uninit()),
        }
    }

    /// Called by the boot processor before anyone else can see the value.
    pub fn set(&self, value: T) -> &T {
        assert!(!self.ready.load(Ordering::Relaxed), "Once set twice");
        // SAFETY: nobody reads before `ready`, and only one processor runs
        // initialisation code.
        unsafe { (*self.value.get()).write(value) };
        self.ready.store(true, Ordering::Release);
        self
    }

    pub fn get(&self) -> Option<&T> {
        // SAFETY: `ready` proves the value was written.
        self.ready
            .load(Ordering::Acquire)
            .then(|| unsafe { (*self.value.get()).assume_init_ref() })
    }
}

impl<T> Deref for Once<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.get().expect("used before initialisation")
    }
}
