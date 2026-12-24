//! Channels: bidirectional message pipes that carry bytes and capabilities.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::mem::MaybeUninit;

use synordel_abi::{
    CHANNEL_QUEUE_LIMIT, Deadline, Error, MESSAGE_MAX_BYTES, MESSAGE_MAX_HANDLES, ReadInfo, Result,
    signals,
};

use super::lease::{Dependent, LeaseNode};
use super::{Handle, Header, Object};
use crate::arch::usercopy;
use crate::mm::memory::{Account, Charge};
use crate::mm::{compact_list, compact_queue};
use crate::sched::wait::{WaitToken, Wake};
use crate::sched::{self, Thread};
use crate::sync::SpinLock;

/// Small messages (nearly all) live in the same allocation as their header.
const INLINE: usize = 128;
/// What a handle in a message takes from the kernel's heap, with an object
/// that exists only there: no table bounds their number.
const HANDLE_COST: usize = 256;

pub struct Message {
    /// Used only to chain garbage, see `Handle::drop`.
    pub next: Option<Box<Message>>,
    /// Empty places only in messages of the kernel itself.
    pub handles: Vec<Option<Handle>>,
    len: usize,
    inline: [MaybeUninit<u8>; INLINE],
    heap: Vec<u8>,
    /// Set while a `channel_call` waits for the answer.
    call: Option<Arc<Call>>,
    _charge: Option<Charge>,
}

impl Message {
    /// Copies the bytes of a message from ring 3; the sender pays for it and
    /// for the handles it will add.
    pub fn from_user(
        address: u64,
        len: usize,
        handles: usize,
        account: &Arc<Account>,
    ) -> Result<Box<Message>> {
        if len > MESSAGE_MAX_BYTES || handles > MESSAGE_MAX_HANDLES {
            return Err(Error::Invalid);
        }
        let mut message = Self::empty(len, handles, Some(account))?;
        if len <= INLINE {
            usercopy::copy_from_user_uninit(&mut message.inline[..len], address)?;
        } else {
            usercopy::copy_from_user_uninit(
                &mut message.heap.spare_capacity_mut()[..len],
                address,
            )?;
            // SAFETY: the copy has written `len` bytes.
            unsafe { message.heap.set_len(len) };
        }
        Ok(message)
    }

    /// Message of the kernel.
    pub fn from_kernel(bytes: &[u8], handles: Vec<Option<Handle>>) -> Result<Box<Message>> {
        let mut message = Self::empty(bytes.len(), 0, None)?;
        if bytes.len() <= INLINE {
            message.inline[..bytes.len()].write_copy_of_slice(bytes);
        } else {
            message.heap.extend_from_slice(bytes);
        }
        message.handles = handles;
        Ok(message)
    }

    fn empty(len: usize, handles: usize, account: Option<&Arc<Account>>) -> Result<Box<Message>> {
        let outside = if len > INLINE { len } else { 0 };
        let charge = match account {
            Some(account) => Some(Charge::new(
                account,
                (size_of::<Message>() + outside + handles * HANDLE_COST) as u64,
            )?),
            None => None,
        };
        let mut heap = Vec::new();
        heap.try_reserve_exact(outside)
            .map_err(|_| Error::NoMemory)?;
        Box::try_new(Message {
            next: None,
            handles: Vec::new(),
            len,
            inline: [MaybeUninit::uninit(); INLINE],
            heap,
            call: None,
            _charge: charge,
        })
        .map_err(|_| Error::NoMemory)
    }

    pub fn bytes(&self) -> &[u8] {
        if self.len <= INLINE {
            // SAFETY: the constructors have written the first `len` bytes.
            unsafe { self.inline[..self.len].assume_init_ref() }
        } else {
            &self.heap
        }
    }

    /// The first four bytes identify request and answer.
    fn transaction(&self) -> Option<u32> {
        self.bytes().first_chunk().map(|b| u32::from_le_bytes(*b))
    }

    pub fn info(&self) -> ReadInfo {
        ReadInfo {
            bytes: self.len as u32,
            handles: self.handles.len() as u32,
        }
    }

    fn channels(&self) -> usize {
        self.handles
            .iter()
            .flatten()
            .filter(|h| matches!(h.object(), Object::Channel(_)))
            .count()
    }
}

/// A thread waiting in `channel_call`.
pub struct Call {
    transaction: u32,
    caller: Arc<Thread>,
    token: WaitToken,
    answer: SpinLock<Option<Box<Message>>>,
    lending: SpinLock<Lending>,
}

struct Lending {
    /// Thread that currently runs with the caller's profile.
    server: Option<Arc<Thread>>,
    /// The call has ended; nobody may inherit any more.
    finished: bool,
}

impl Call {
    fn id(self: &Arc<Self>) -> usize {
        Arc::as_ptr(self) as usize
    }

    /// Lets `server` inherit the caller's profile instead of whoever had it.
    fn lend(self: &Arc<Self>, server: &Arc<Thread>) {
        let profile = self.caller.effective();
        if !server.would_gain(&profile) {
            return;
        }
        {
            let mut lending = self.lending.lock();
            if lending.finished {
                return;
            }
            let previous = lending.server.replace(server.clone());
            if let Some(previous) = previous
                && !Arc::ptr_eq(&previous, server)
            {
                previous.take_back(self.id());
            }
            server.lend(self.id(), profile);
        }
        sched::profile_changed(server);
    }

    /// Passes a new profile of the waiting caller on; returns who got it.
    pub fn renew(self: &Arc<Self>) -> Option<Arc<Thread>> {
        let profile = self.caller.effective();
        let lending = self.lending.lock();
        let server = lending.server.clone()?;
        server.lend(self.id(), profile);
        Some(server)
    }

    fn finish(self: &Arc<Self>) {
        let server = {
            let mut lending = self.lending.lock();
            lending.finished = true;
            let Some(server) = lending.server.take() else {
                return;
            };
            server.take_back(self.id());
            server
        };
        sched::profile_changed(&server);
    }
}

struct Side {
    /// Messages to be read here.
    queue: VecDeque<Box<Message>>,
    /// Channel ends inside `queue`; lets the cycle check skip most channels.
    channels: usize,
    closed: bool,
    /// Calls made here that wait for an answer.
    calls: Vec<Arc<Call>>,
    /// Who read here last and so will probably handle the next request.
    reader: Weak<Thread>,
}

impl Side {
    fn note_reader(&mut self, thread: &Arc<Thread>) {
        if !core::ptr::eq(self.reader.as_ptr(), Arc::as_ptr(thread)) {
            self.reader = Arc::downgrade(thread);
        }
    }
}

struct Pair {
    headers: [Header; 2],
    sides: SpinLock<[Side; 2]>,
}

/// One end of a channel.
#[derive(Clone)]
pub struct End {
    pair: Arc<Pair>,
    side: usize,
}

/// Held while channel ends move into queues, so that two such moves cannot
/// build a cycle together. Everything else does not need it. A spin lock,
/// because the whole system shares it: nobody is preempted while holding it,
/// so a thread of the lowest rank cannot keep others from opening channels.
static TOPOLOGY: SpinLock<()> = SpinLock::new(());
/// Messages and channel ends one cycle check looks at, with interrupts off. A
/// full queue with some channel ends in it is less.
const TOPOLOGY_LIMIT: usize = CHANNEL_QUEUE_LIMIT + 256;

pub fn create() -> Result<[End; 2]> {
    let side = || Side {
        queue: VecDeque::new(),
        channels: 0,
        closed: false,
        calls: Vec::new(),
        reader: Weak::new(),
    };
    let pair = Arc::try_new(Pair {
        headers: [Header::new(), Header::new()],
        sides: SpinLock::new([side(), side()]),
    })
    .map_err(|_| Error::NoMemory)?;
    for header in &pair.headers {
        header.signals.assign(0, signals::WRITABLE);
    }
    Ok([
        End {
            pair: pair.clone(),
            side: 0,
        },
        End { pair, side: 1 },
    ])
}

pub enum ReadError {
    /// Sizes of the message that does not fit.
    TooSmall(ReadInfo),
    Other(Error),
}

impl End {
    pub fn header(&self) -> &Header {
        &self.pair.headers[self.side]
    }

    pub fn peer(&self) -> End {
        End {
            pair: self.pair.clone(),
            side: 1 - self.side,
        }
    }

    fn is(&self, other: &End) -> bool {
        self.side == other.side && Arc::ptr_eq(&self.pair, &other.pair)
    }

    /// Messages and calls the queue of this end has room for, for the
    /// self-test.
    pub fn capacity(&self) -> (usize, usize) {
        let sides = self.pair.sides.lock();
        let side = &sides[self.side];
        (side.queue.capacity(), side.calls.capacity())
    }

    /// The calling thread waits for messages here, so the first request can
    /// lend it the caller's profile before it has read anything.
    pub fn expect_reader(&self) {
        let me = sched::current();
        self.pair.sides.lock()[self.side].note_reader(&me);
    }

    /// References alone cannot free a channel end that is (directly or over
    /// others) queued in itself. Such a message could never be read by anyone
    /// either, so it is refused: `Invalid`. This checks a message that is
    /// about to be queued here, for a caller that holds `TOPOLOGY`. `found`
    /// keeps the ends that were visited; the caller drops it after the lock.
    fn check_cycle(&self, message: &Message, found: &mut Vec<End>) -> Result<()> {
        let mut left = TOPOLOGY_LIMIT;
        let mut collect = |found: &mut Vec<End>, message: &Message| {
            left = left
                .checked_sub(1 + message.channels())
                .ok_or(Error::Full)?;
            for handle in message.handles.iter().flatten() {
                if let Object::Channel(end) = handle.object() {
                    found.try_reserve(1).map_err(|_| Error::NoMemory)?;
                    found.push(end.clone());
                }
            }
            Ok(())
        };
        collect(found, message)?;
        let mut at = 0;
        while let Some(end) = found.get(at).cloned() {
            if end.is(self) {
                return Err(Error::Invalid);
            }
            let sides = end.pair.sides.lock();
            let side = &sides[end.side];
            let mut inside = side.channels;
            for message in &side.queue {
                if inside == 0 {
                    break;
                }
                inside -= message.channels();
                collect(found, message)?;
            }
            at += 1;
        }
        Ok(())
    }

    /// Queues a message for the peer, or hands it to the call it answers.
    /// On failure the message comes back unchanged. `lease`: what the
    /// capability depends on; after its revocation nothing is sent any more.
    pub fn write(
        &self,
        message: Box<Message>,
        lease: Option<&Arc<LeaseNode>>,
    ) -> core::result::Result<(), (Error, Box<Message>)> {
        let mut found = Vec::new();
        let result = match lease.map(|l| l.hold()).transpose() {
            Err(error) => Err((error, message)),
            // Held until the message is in place.
            Ok(_held) if message.channels() == 0 => self.push(message),
            Ok(_held) => {
                let _topology = TOPOLOGY.lock();
                match self.peer().check_cycle(&message, &mut found) {
                    Ok(()) => self.push(message),
                    Err(error) => Err((error, message)),
                }
            }
        };
        self.announce(result?);
        Ok(())
    }

    /// Puts a message into the peer's queue or into the call it answers, which
    /// is returned. [`Self::announce`] follows when all locks are released.
    fn push(
        &self,
        message: Box<Message>,
    ) -> core::result::Result<Option<Arc<Call>>, (Error, Box<Message>)> {
        let peer = 1 - self.side;
        let mut sides = self.pair.sides.lock();
        let side = &mut sides[peer];
        if side.closed {
            return Err((Error::PeerClosed, message));
        }
        if !side.calls.is_empty()
            && let Some(transaction) = message.transaction()
            && let Some(at) = side.calls.iter().position(|c| c.transaction == transaction)
        {
            let call = side.calls.swap_remove(at);
            compact_list(&mut side.calls);
            *call.answer.lock() = Some(message);
            return Ok(Some(call));
        }
        if side.queue.len() >= CHANNEL_QUEUE_LIMIT {
            return Err((Error::Full, message));
        }
        if side.queue.try_reserve(1).is_err() {
            return Err((Error::NoMemory, message));
        }
        side.channels += message.channels();
        side.queue.push_back(message);
        if side.queue.len() == CHANNEL_QUEUE_LIMIT {
            self.pair.headers[self.side]
                .signals
                .assign(signals::WRITABLE, 0);
        }
        let header = &self.pair.headers[peer];
        header.signals.assign(0, signals::READABLE);
        Ok(None)
    }

    /// Wakes whoever waits for what `push` has done.
    fn announce(&self, answered: Option<Arc<Call>>) {
        match answered {
            Some(call) => {
                call.finish();
                call.caller.wake(call.token, Wake::Signaled);
            }
            None => self.pair.headers[1 - self.side].signals.notify(),
        }
    }

    /// Takes the next message if it fits.
    pub fn read(
        &self,
        bytes: usize,
        handles: usize,
    ) -> core::result::Result<Box<Message>, ReadError> {
        let me = sched::current();
        let mut sides = self.pair.sides.lock();
        let peer_closed = sides[1 - self.side].closed;
        let side = &mut sides[self.side];
        side.note_reader(&me);
        let Some(first) = side.queue.front() else {
            let error = if peer_closed {
                Error::PeerClosed
            } else {
                Error::Empty
            };
            return Err(ReadError::Other(error));
        };
        if first.len > bytes || first.handles.len() > handles {
            return Err(ReadError::TooSmall(first.info()));
        }
        let mut message = side.queue.pop_front().expect("just seen");
        compact_queue(&mut side.queue);
        side.channels -= message.channels();
        if side.queue.is_empty() {
            self.header().signals.assign(signals::READABLE, 0);
        }
        let room = side.queue.len() == CHANNEL_QUEUE_LIMIT - 1 && !peer_closed;
        let peer = &self.pair.headers[1 - self.side];
        if room {
            peer.signals.assign(0, signals::WRITABLE);
        }
        // Whoever reads a request works on behalf of the caller. If the call
        // has ended already, there is nothing to inherit.
        let call = message.call.take().filter(|call| {
            sides[1 - self.side]
                .calls
                .iter()
                .any(|c| Arc::ptr_eq(c, call))
        });
        drop(sides);
        if room {
            peer.signals.notify();
        }
        if let Some(call) = call {
            call.lend(&me);
        }
        Ok(message)
    }

    /// Puts a message back that could not be delivered to ring 3. If this end
    /// was sent into a channel of the message in the meantime, the message
    /// would hold itself and is lost instead.
    pub fn unread(&self, message: Box<Message>) {
        let mut found = Vec::new();
        let topology = (message.channels() != 0).then(|| TOPOLOGY.lock());
        let allowed = topology.is_none() || self.check_cycle(&message, &mut found).is_ok();
        let refused = {
            let mut sides = self.pair.sides.lock();
            let side = &mut sides[self.side];
            if allowed && !side.closed {
                side.channels += message.channels();
                side.queue.push_front(message);
                self.header().signals.assign(0, signals::READABLE);
                None
            } else {
                Some(message)
            }
        };
        drop(topology);
        // Its handles may be the last ones: without any lock.
        if refused.is_none() {
            self.header().signals.notify();
        }
    }

    /// Sends a request and waits for its answer. The outer error leaves the
    /// request untouched, the inner one means that it was sent.
    pub fn call(
        &self,
        mut message: Box<Message>,
        deadline: Deadline,
        lease: Option<&Arc<LeaseNode>>,
    ) -> core::result::Result<Result<Box<Message>>, (Error, Box<Message>)> {
        let me = sched::current();
        let Some(transaction) = message.transaction() else {
            return Err((Error::Invalid, message));
        };
        let token = me.arm();
        let call = match Arc::try_new(Call {
            transaction,
            caller: me.clone(),
            token,
            answer: SpinLock::new(None),
            lending: SpinLock::new(Lending {
                server: None,
                finished: false,
            }),
        }) {
            Ok(call) => call,
            Err(_) => {
                me.disarm(token);
                return Err((Error::NoMemory, message));
            }
        };
        let registration = match lease {
            Some(node) => match node.register(Dependent::Wait(me.clone(), token)) {
                Ok(registration) => Some(registration),
                Err(error) => {
                    me.disarm(token);
                    return Err((error, message));
                }
            },
            None => None,
        };
        // Registered before the request is visible: the answer may be faster
        // than this thread.
        let server = {
            let mut sides = self.pair.sides.lock();
            let closed = sides[self.side].closed;
            let calls = &mut sides[self.side].calls;
            let error = if closed {
                // Since the lookup of the handle: nobody would end the call.
                Some(Error::Cancelled)
            } else if calls.iter().any(|c| c.transaction == transaction) {
                Some(Error::Exists)
            } else if calls.try_reserve(1).is_err() {
                Some(Error::NoMemory)
            } else {
                None
            };
            if let Some(error) = error {
                drop(sides);
                me.disarm(token);
                return Err((error, message));
            }
            calls.push(call.clone());
            sides[1 - self.side].reader.upgrade()
        };
        message.call = Some(call.clone());
        if let Some(server) = server.filter(|s| !Arc::ptr_eq(s, &me)) {
            call.lend(&server);
        }
        if let Err((error, mut message)) = self.write(message, lease) {
            self.end_call(&call);
            me.disarm(token);
            message.call = None;
            return Err((error, message));
        }
        me.set_blocked_call(Some(call.clone()));
        let reason = me.wait(token, deadline);
        me.set_blocked_call(None);
        drop(registration);
        self.end_call(&call);
        // An answer that arrived together with another reason still counts.
        if let Some(answer) = call.answer.lock().take() {
            return Ok(Ok(answer));
        }
        Ok(Err(reason.error()))
    }

    fn end_call(&self, call: &Arc<Call>) {
        let removed = {
            let mut sides = self.pair.sides.lock();
            let calls = &mut sides[self.side].calls;
            let found = calls.iter().position(|c| Arc::ptr_eq(c, call));
            let removed = found.map(|at| calls.swap_remove(at));
            compact_list(calls);
            removed
        };
        drop(removed);
        call.finish();
    }

    /// The last capability to this end is gone. Returns its unread messages.
    pub fn close(&self) -> Option<Box<Message>> {
        let peer = 1 - self.side;
        let (queue, own, foreign) = {
            let mut sides = self.pair.sides.lock();
            let side = &mut sides[self.side];
            side.closed = true;
            side.channels = 0;
            let queue = core::mem::take(&mut side.queue);
            let own = core::mem::take(&mut side.calls);
            let foreign = core::mem::take(&mut sides[peer].calls);
            self.pair.headers[peer]
                .signals
                .assign(signals::WRITABLE, signals::PEER_CLOSED);
            (queue, own, foreign)
        };
        self.pair.headers[peer].signals.notify();
        for (calls, reason) in [(own, Wake::Cancelled), (foreign, Wake::PeerClosed)] {
            for call in calls {
                call.finish();
                call.caller.wake(call.token, reason);
            }
        }
        let mut garbage = None;
        for mut message in queue.into_iter().rev() {
            message.next = garbage;
            garbage = Some(message);
        }
        garbage
    }
}
