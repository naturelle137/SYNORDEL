use alloc::collections::{BTreeMap, VecDeque};
use alloc::rc::{Rc, Weak};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::poll_fn;
use core::marker::PhantomData;
use core::task::{Context, Poll, Waker};

use synordel_sys::abi::FOREVER;
use synordel_sys::exec::{self, Source};
use synordel_sys::{Channel, Error, Message, RawHandle, signals};

use crate::error::{CallError, DecodeError, EncodeError, SendError};
use crate::wire::{self, Decode, Decoder, EVENT_BIT, Encoder, Header, status};

/// Events kept while calls are waiting but nobody takes events.
const MAX_EVENTS: usize = 1024;
/// Messages handled before other tasks get their turn.
const MAX_BATCH: usize = 64;
const INCOMING: u32 = signals::READABLE | signals::PEER_CLOSED;

enum Reply {
    Waiting(Option<Waker>),
    Arrived(Message),
}

#[derive(Default)]
struct EventQueue {
    messages: VecDeque<Message>,
    waiting: Vec<Waker>,
    lost: u64,
}

/// Remembers a waker once: a task that waits again and again, for example in
/// a `select` loop, must not make the list grow.
fn register(waiting: &mut Vec<Waker>, waker: &Waker) {
    if !waiting.iter().any(|known| known.will_wake(waker)) {
        waiting.push(waker.clone());
    }
}

/// Active watch on the channel; ends it when dropped.
struct Watch {
    channel: RawHandle,
    key: Cell<Option<u64>>,
}

impl Watch {
    /// False also if the executor it belonged to has ended.
    fn is_active(&self) -> bool {
        self.key.get().is_some_and(exec::is_watching)
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some(key) = self.key.get() {
            exec::unwatch(self.channel, key);
        }
    }
}

struct Inner {
    // Before `channel`: the watch has to end while the handle is open.
    watch: Watch,
    channel: Channel,
    contract: u32,
    last_transaction: Cell<u32>,
    replies: RefCell<BTreeMap<u32, Reply>>,
    events: RefCell<EventQueue>,
    closed: Cell<bool>,
    closed_waiting: RefCell<Vec<Waker>>,
}

/// Client side of one connection, shared by all clones. Any number of calls
/// may be under way at the same time, together with one stream of events.
///
/// The channel is read only while somebody waits for something. If nobody
/// does, messages stay in the kernel and slow the server down instead of
/// filling this component's memory.
#[derive(Clone)]
pub struct ClientCore {
    inner: Rc<Inner>,
}

impl ClientCore {
    pub fn new(channel: Channel, contract: u32) -> ClientCore {
        ClientCore {
            inner: Rc::new(Inner {
                watch: Watch {
                    channel: channel.raw(),
                    key: Cell::new(None),
                },
                channel,
                contract,
                last_transaction: Cell::new(0),
                replies: RefCell::default(),
                events: RefCell::default(),
                closed: Cell::new(false),
                closed_waiting: RefCell::default(),
            }),
        }
    }

    pub fn try_into_channel(self) -> Result<Channel, ClientCore> {
        if !self.inner.events.borrow().messages.is_empty() {
            return Err(self);
        }
        Rc::try_unwrap(self.inner)
            .map(|inner| inner.channel)
            .map_err(|inner| ClientCore { inner })
    }

    pub fn is_disconnected(&self) -> bool {
        if self.inner.closed.get() {
            return true;
        }
        // Messages sent before the end are still worth reading.
        matches!(
            self.inner.channel.observe(),
            Ok(observed) if observed & INCOMING == signals::PEER_CLOSED
        )
    }

    /// Whether nothing can be asked any more, although there may be messages
    /// left to read.
    pub fn is_abandoned(&self) -> bool {
        self.inner.closed.get()
            || matches!(
                self.inner.channel.observe(),
                Ok(observed) if observed & signals::PEER_CLOSED != 0
            )
    }

    pub fn lost_events(&self) -> u64 {
        self.inner.events.borrow().lost
    }

    pub async fn disconnected(&self) {
        let inner = &self.inner;
        poll_fn(|context| {
            if inner.closed.get() {
                return Poll::Ready(());
            }
            register(&mut inner.closed_waiting.borrow_mut(), context.waker());
            inner.start_reading();
            if inner.closed.get() {
                return Poll::Ready(());
            }
            Poll::Pending
        })
        .await
    }

    fn request(
        &self,
        ordinal: u32,
        transaction: u32,
        encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
    ) -> Result<Message, EncodeError> {
        let header = Header {
            transaction,
            ordinal,
            contract: self.inner.contract,
            status: 0,
        };
        wire::message(header, encode)
    }

    /// Sends a oneway message without waiting.
    pub fn send(
        &self,
        ordinal: u32,
        encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
    ) -> Result<(), SendError> {
        let mut message = self.request(ordinal, 0, encode)?;
        self.inner
            .channel
            .write(&message.bytes, &mut message.handles)
            .inspect_err(|&error| self.inner.not_sent(error))?;
        Ok(())
    }

    pub async fn call<T: Decode, E: Decode>(
        &self,
        ordinal: u32,
        encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
    ) -> Result<T, CallError<E>> {
        let transaction = self.inner.next_transaction();
        let request = self.request(ordinal, transaction, encode)?;
        let reply = self
            .exchange(transaction, request)
            .await
            .map_err(SendError::widen)?;
        self.inner.read_reply(ordinal, reply)
    }

    pub fn call_sync<T: Decode, E: Decode>(
        &self,
        ordinal: u32,
        encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
    ) -> Result<T, CallError<E>> {
        let transaction = self.inner.next_transaction();
        let mut request = self.request(ordinal, transaction, encode)?;
        let reply = self
            .inner
            .channel
            .call(&request.bytes, &mut request.handles, FOREVER)
            .inspect_err(|&error| self.inner.not_sent(error))?;
        self.inner.read_reply(ordinal, reply)
    }

    /// Dropping this future abandons the call: a late reply is discarded.
    async fn exchange(&self, transaction: u32, mut request: Message) -> Result<Message, SendError> {
        struct Entry<'a>(&'a Inner, u32);
        impl Drop for Entry<'_> {
            fn drop(&mut self) {
                let reply = self.0.replies.borrow_mut().remove(&self.1);
                drop(reply);
            }
        }

        let inner = &self.inner;
        inner
            .replies
            .borrow_mut()
            .insert(transaction, Reply::Waiting(None));
        let _entry = Entry(inner, transaction);
        inner
            .channel
            .send(&mut request)
            .await
            .inspect_err(|&error| inner.not_sent(error))?;
        poll_fn(|context| {
            if let Some(reply) = inner.poll_reply(transaction, context) {
                return Poll::Ready(Ok(reply));
            }
            if !inner.closed.get() {
                inner.start_reading();
                if let Some(reply) = inner.poll_reply(transaction, context) {
                    return Poll::Ready(Ok(reply));
                }
            }
            if inner.closed.get() {
                return Poll::Ready(Err(SendError::Disconnected));
            }
            Poll::Pending
        })
        .await
    }

    fn poll_event(&self, context: &mut Context<'_>) -> Poll<Option<Message>> {
        let inner = &self.inner;
        for attempt in 0..2 {
            let mut events = inner.events.borrow_mut();
            if let Some(message) = events.messages.pop_front() {
                return Poll::Ready(Some(message));
            }
            if inner.closed.get() {
                return Poll::Ready(None);
            }
            if attempt == 0 {
                register(&mut events.waiting, context.waker());
                drop(events);
                inner.start_reading();
            }
        }
        Poll::Pending
    }
}

impl fmt::Debug for ClientCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCore")
            .field("channel", &self.inner.channel.raw())
            .field("disconnected", &self.inner.closed.get())
            .finish()
    }
}

impl Inner {
    fn next_transaction(&self) -> u32 {
        let replies = self.replies.borrow();
        let mut transaction = self.last_transaction.get();
        // 0 means "no reply wanted"; after a wrap an old call may still wait.
        loop {
            transaction = transaction.wrapping_add(1);
            if transaction != 0 && !replies.contains_key(&transaction) {
                self.last_transaction.set(transaction);
                return transaction;
            }
        }
    }

    fn poll_reply(&self, transaction: u32, context: &mut Context<'_>) -> Option<Message> {
        match self.replies.borrow_mut().get_mut(&transaction) {
            Some(Reply::Waiting(waker)) => {
                *waker = Some(context.waker().clone());
                None
            }
            Some(Reply::Arrived(message)) => Some(core::mem::take(message)),
            None => None,
        }
    }

    fn read_reply<T: Decode, E: Decode>(
        &self,
        ordinal: u32,
        reply: Message,
    ) -> Result<T, CallError<E>> {
        let result = (|| {
            let header = Header::read(&reply.bytes)?;
            if header.ordinal != ordinal || header.contract != self.contract {
                return Err(DecodeError::BadHeader);
            }
            let mut decoder = Decoder::new(&reply.bytes[Header::SIZE..], reply.handles);
            let result = match header.status {
                status::OK => Ok(T::decode(&mut decoder)?),
                status::ERROR => Err(CallError::Service(E::decode(&mut decoder)?)),
                status::UNKNOWN_METHOD => Err(CallError::Unsupported),
                status::NO_RESULT => Err(CallError::NoResult),
                _ => return Err(DecodeError::BadHeader),
            };
            decoder.finish()?;
            Ok(result)
        })();
        result.unwrap_or_else(|error| {
            // Nothing such a server says can be relied on.
            self.disconnect();
            Err(CallError::Decode(error))
        })
    }

    fn is_wanted(&self) -> bool {
        let waiting = |reply: &Reply| matches!(reply, Reply::Waiting(Some(_)));
        !self.events.borrow().waiting.is_empty()
            || !self.closed_waiting.borrow().is_empty()
            || self.replies.borrow().values().any(waiting)
    }

    /// Called after registering for what is wanted.
    fn start_reading(self: &Rc<Self>) {
        if !self.watch.is_active() {
            self.read_messages();
        }
    }

    fn read_messages(self: &Rc<Self>) {
        for _ in 0..MAX_BATCH {
            match self.channel.read() {
                Ok(message) => self.sort(message),
                Err(Error::Empty) => break,
                Err(_) => {
                    // Gone or revoked: nothing will ever arrive again.
                    self.disconnect();
                    return;
                }
            }
        }
        if !self.is_wanted() {
            return;
        }
        // Reports at once if the batch did not empty the channel.
        let this: Rc<dyn Source> = self.clone();
        let source: Weak<dyn Source> = Rc::downgrade(&this);
        match exec::watch(self.channel.raw(), INCOMING, source) {
            Ok(key) => self.watch.key.set(Some(key)),
            Err(_) => self.disconnect(),
        }
    }

    /// After a message could not be sent. If the server is gone, everything it
    /// has said is still delivered, but the connection counts as closed from
    /// now on, even if nobody ever takes its events.
    fn not_sent(&self, error: Error) {
        if !matches!(error, Error::PeerClosed | Error::Revoked) {
            return;
        }
        while !self.closed.get() {
            match self.channel.read() {
                Ok(message) => self.sort(message),
                Err(Error::Empty) => return,
                Err(_) => self.disconnect(),
            }
        }
    }

    fn sort(&self, message: Message) {
        let Ok(header) = Header::read(&message.bytes) else {
            self.disconnect();
            return;
        };
        if header.transaction == 0 {
            if header.contract != self.contract || header.ordinal & EVENT_BIT == 0 {
                self.disconnect();
                return;
            }
            let (dropped, waiting) = {
                let mut events = self.events.borrow_mut();
                let dropped = if events.messages.len() == MAX_EVENTS {
                    events.lost += 1;
                    events.messages.pop_front()
                } else {
                    None
                };
                events.messages.push_back(message);
                (dropped, core::mem::take(&mut events.waiting))
            };
            drop(dropped);
            waiting.into_iter().for_each(Waker::wake);
            return;
        }
        let mut replies = self.replies.borrow_mut();
        // An abandoned call has no entry; its reply ends here.
        if let Some(reply) = replies.get_mut(&header.transaction)
            && let Reply::Waiting(waker) = reply
        {
            let waker = waker.take();
            *reply = Reply::Arrived(message);
            drop(replies);
            if let Some(waker) = waker {
                waker.wake();
            }
        }
    }

    fn disconnect(&self) {
        if self.closed.replace(true) {
            return;
        }
        let mut wakers = core::mem::take(&mut self.events.borrow_mut().waiting);
        wakers.append(&mut self.closed_waiting.borrow_mut());
        for reply in self.replies.borrow_mut().values_mut() {
            if let Reply::Waiting(waker) = reply {
                wakers.extend(waker.take());
            }
        }
        wakers.into_iter().for_each(Waker::wake);
    }
}

impl Source for Inner {
    fn ready(self: Rc<Self>, _signals: u32) {
        self.watch.key.set(None);
        if !self.closed.get() {
            self.read_messages();
        }
    }
}

/// Implemented by the generated event enums.
pub trait DecodeEvent: Sized {
    /// `None` for an event this version of the contract does not know.
    fn decode_event(ordinal: u32, decoder: &mut Decoder<'_>) -> Result<Option<Self>, DecodeError>;
}

/// Events of one connection. Several streams of the same connection share
/// the events: each one is delivered once.
pub struct Events<T> {
    core: ClientCore,
    event: PhantomData<fn() -> T>,
}

impl<T: DecodeEvent> Events<T> {
    pub fn new(core: ClientCore) -> Self {
        Events {
            core,
            event: PhantomData,
        }
    }

    /// The next event; `None` when the server is gone.
    pub async fn next(&mut self) -> Option<T> {
        poll_fn(|context| self.poll_next(context)).await
    }

    pub fn poll_next(&mut self, context: &mut Context<'_>) -> Poll<Option<T>> {
        loop {
            let message = match self.core.poll_event(context) {
                Poll::Ready(Some(message)) => message,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Pending => return Poll::Pending,
            };
            match Self::decode(message) {
                Ok(Some(event)) => return Poll::Ready(Some(event)),
                // Sent by a newer server.
                Ok(None) => {}
                Err(_) => {
                    self.core.inner.disconnect();
                    return Poll::Ready(None);
                }
            }
        }
    }

    fn decode(message: Message) -> Result<Option<T>, DecodeError> {
        let header = Header::read(&message.bytes)?;
        let mut decoder = Decoder::new(&message.bytes[Header::SIZE..], message.handles);
        let event = T::decode_event(header.ordinal, &mut decoder)?;
        if event.is_some() {
            decoder.finish()?;
        }
        Ok(event)
    }
}

impl<T> fmt::Debug for Events<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Events").field(&self.core).finish()
    }
}
