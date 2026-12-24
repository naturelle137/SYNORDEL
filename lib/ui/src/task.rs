//! Work an application asks for in reaction to a message.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::pin::Pin;
use core::task::Waker;
use core::time::Duration;

pub(crate) type BoxFuture<T> = Pin<Box<dyn Future<Output = T>>>;

pub(crate) enum Step<M> {
    Message(M),
    Future(BoxFuture<Option<M>>),
    Stream(Box<dyn FnOnce(Sender<M>) -> BoxFuture<()>>),
    After(Duration, M),
    Copy(String),
    Focus(&'static str),
    Toast(Toast<M>),
    Cancel(&'static str),
    Close,
}

/// Effects returned from [`crate::App::update`]. Futures run on the executor
/// of the component while the interface stays responsive.
#[must_use = "a task does nothing until it is returned from `update`"]
pub struct Task<M> {
    pub(crate) steps: Vec<(Option<&'static str>, Step<M>)>,
}

impl<M: 'static> Task<M> {
    pub const fn none() -> Self {
        Self { steps: Vec::new() }
    }

    fn one(step: Step<M>) -> Self {
        Self {
            steps: vec![(None, step)],
        }
    }

    /// Waits for `future` and sends what `message` makes of the result.
    pub fn perform<T: 'static>(
        future: impl Future<Output = T> + 'static,
        message: impl FnOnce(T) -> M + 'static,
    ) -> Self {
        Self::one(Step::Future(Box::pin(async move {
            Some(message(future.await))
        })))
    }

    /// Runs a future that sends any number of messages, for example one that
    /// forwards the events of a service.
    pub fn run<F: Future<Output = ()> + 'static>(
        work: impl FnOnce(Sender<M>) -> F + 'static,
    ) -> Self {
        Self::one(Step::Stream(Box::new(|sender| Box::pin(work(sender)))))
    }

    /// Sends `message` after `delay`. With [`Task::keyed`] a debounce: save
    /// two seconds after the last change.
    pub fn after(delay: Duration, message: M) -> Self {
        Self::one(Step::After(delay, message))
    }

    /// Handles another message right after this one.
    pub fn message(message: M) -> Self {
        Self::one(Step::Message(message))
    }

    /// Puts text on the clipboard.
    pub fn copy(text: impl Into<String>) -> Self {
        Self::one(Step::Copy(text.into()))
    }

    /// Moves the keyboard focus to the element with this id.
    pub fn focus(id: &'static str) -> Self {
        Self::one(Step::Focus(id))
    }

    pub fn toast(toast: Toast<M>) -> Self {
        Self::one(Step::Toast(toast))
    }

    /// Stops the futures and timers with this key.
    pub fn cancel(key: &'static str) -> Self {
        Self::one(Step::Cancel(key))
    }

    /// Closes the surface and ends the component.
    pub fn close() -> Self {
        Self::one(Step::Close)
    }

    /// Replaces running futures and timers with the same key: only the last
    /// search counts.
    pub fn keyed(mut self, key: &'static str) -> Self {
        for (slot, _) in &mut self.steps {
            *slot = Some(key);
        }
        self
    }

    pub fn and(mut self, other: Self) -> Self {
        self.steps.extend(other.steps);
        self
    }

    pub fn batch(tasks: impl IntoIterator<Item = Self>) -> Self {
        Self {
            steps: tasks.into_iter().flat_map(|t| t.steps).collect(),
        }
    }
}

/// Queue between running tasks and the interface.
pub(crate) struct Queue<M> {
    pub messages: Vec<M>,
    pub waker: Option<Waker>,
}

/// Sends messages from a task started with [`Task::run`].
pub struct Sender<M>(pub(crate) Rc<RefCell<Queue<M>>>);

impl<M> Clone for Sender<M> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<M> Sender<M> {
    pub fn send(&self, message: M) {
        let mut queue = self.0.borrow_mut();
        queue.messages.push(message);
        if let Some(waker) = queue.waker.take() {
            waker.wake();
        }
    }
}

/// Short report at the bottom, by default for 8 seconds.
pub struct Toast<M> {
    pub(crate) text: String,
    pub(crate) icon: &'static str,
    pub(crate) tone: crate::Tone,
    pub(crate) action: Option<(String, M)>,
    pub(crate) duration: Duration,
}

impl<M> Toast<M> {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            icon: "check",
            tone: crate::Tone::Success,
            action: None,
            duration: Duration::from_secs(8),
        }
    }

    /// Something went wrong: says what happened and what to do.
    pub fn problem(text: impl Into<String>) -> Self {
        Self {
            icon: "warning",
            tone: crate::Tone::Warning,
            ..Self::new(text)
        }
    }

    pub fn icon(self, icon: &'static str) -> Self {
        Self { icon, ..self }
    }

    /// Button such as "Undo".
    pub fn action(self, label: impl Into<String>, message: M) -> Self {
        Self {
            action: Some((label.into(), message)),
            ..self
        }
    }

    pub fn duration(self, duration: Duration) -> Self {
        Self { duration, ..self }
    }
}
