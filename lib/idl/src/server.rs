use alloc::rc::Rc;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::{Future, poll_fn};
use core::marker::PhantomData;
use core::pin::pin;
use core::task::Poll;

use synordel_sys::exec::{TaskSet, select};
use synordel_sys::sync::Notify;
use synordel_sys::{Channel, Error, Message, signals};

use crate::end::{Contract, ServerEnd};
use crate::error::{DecodeError, EncodeError, SendError, ServeError};
use crate::wire::{self, Decoder, Encode, Encoder, Header, status};

/// Requests of one connection handled at the same time. Further ones wait in
/// the kernel, which in the end makes the client wait.
pub const MAX_IN_FLIGHT: usize = 64;

struct Shared {
    /// `None` once the connection has ended; event senders may outlive it.
    channel: RefCell<Option<Rc<Channel>>>,
    contract: u32,
    /// The client broke the contract; the connection ends after the running
    /// requests.
    ending: Cell<bool>,
    ended: Notify,
}

impl Shared {
    fn channel(&self) -> Option<Rc<Channel>> {
        self.channel.borrow().clone()
    }
}

/// Server side of one connection.
pub struct Connection<C> {
    shared: Rc<Shared>,
    contract: PhantomData<fn() -> C>,
}

impl<C: Contract> From<ServerEnd<C>> for Connection<C> {
    fn from(end: ServerEnd<C>) -> Self {
        Connection {
            shared: Rc::new(Shared {
                channel: RefCell::new(Some(Rc::new(end.into_channel()))),
                contract: C::ID,
                ending: Cell::new(false),
                ended: Notify::new(),
            }),
            contract: PhantomData,
        }
    }
}

impl<C: Contract> From<Channel> for Connection<C> {
    fn from(channel: Channel) -> Self {
        ServerEnd::from(channel).into()
    }
}

impl<C> Clone for Connection<C> {
    fn clone(&self) -> Self {
        Connection {
            shared: self.shared.clone(),
            contract: PhantomData,
        }
    }
}

impl<C: Contract> Connection<C> {
    /// For events from outside of a request; clone it as needed.
    pub fn events(&self) -> C::EventSender {
        self.into()
    }

    /// What request handlers get.
    pub fn context(&self) -> Context<C> {
        Context {
            events: self.events(),
            connection: self.clone(),
        }
    }

    /// True once the client is gone.
    pub fn is_closed(&self) -> bool {
        self.shared.channel().is_none_or(|channel| {
            matches!(channel.observe(), Ok(observed) if observed & signals::PEER_CLOSED != 0)
        })
    }

    /// Completes when the client is gone, so a request that waits for
    /// something else can give up.
    pub async fn closed(&self) {
        let Some(channel) = self.shared.channel() else {
            return;
        };
        if self.shared.ending.get() {
            return;
        }
        select(
            channel.wait_for(signals::PEER_CLOSED),
            self.shared.ended.notified(),
        )
        .await;
    }

    #[doc(hidden)]
    pub fn event_core(&self) -> EventCore {
        EventCore {
            shared: self.shared.clone(),
        }
    }
}

impl<C> fmt::Debug for Connection<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Connection({:?})", self.shared.channel())
    }
}

/// The connection a request arrived on.
pub struct Context<C: Contract> {
    /// Sends events to the client that made the request.
    pub events: C::EventSender,
    connection: Connection<C>,
}

impl<C: Contract> Context<C> {
    pub fn connection(&self) -> &Connection<C> {
        &self.connection
    }

    /// See [`Connection::closed`].
    pub async fn closed(&self) {
        self.connection.closed().await;
    }
}

impl<C: Contract> fmt::Debug for Context<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Context").field(&self.connection).finish()
    }
}

/// What a generated `EventSender` consists of.
#[derive(Clone)]
pub struct EventCore {
    shared: Rc<Shared>,
}

impl EventCore {
    /// Sends an event without waiting. `Kernel(Full)` means that the client
    /// has stopped listening.
    pub fn send(
        &self,
        ordinal: u32,
        encode: impl FnOnce(&mut Encoder) -> Result<(), EncodeError>,
    ) -> Result<(), SendError> {
        let channel = self.shared.channel().ok_or(SendError::Disconnected)?;
        let header = Header {
            transaction: 0,
            ordinal,
            contract: self.shared.contract,
            status: 0,
        };
        let mut message = wire::message(header, encode)?;
        channel.write(&message.bytes, &mut message.handles)?;
        Ok(())
    }
}

impl fmt::Debug for EventCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "EventCore({:?})", self.shared.channel())
    }
}

/// Event senders of all clients interested in the same thing.
#[derive(Debug)]
pub struct Subscribers<S> {
    senders: RefCell<alloc::vec::Vec<S>>,
}

impl<S> Default for Subscribers<S> {
    fn default() -> Self {
        Subscribers {
            senders: RefCell::default(),
        }
    }
}

impl<S> Subscribers<S> {
    pub fn add(&self, sender: S) {
        self.senders.borrow_mut().push(sender);
    }

    pub fn len(&self) -> usize {
        self.senders.borrow().len()
    }

    pub fn is_empty(&self) -> bool {
        self.senders.borrow().is_empty()
    }

    /// Calls `send` for each subscriber and forgets those that are gone. One
    /// whose queue is full misses this event.
    pub fn emit(&self, mut send: impl FnMut(&S) -> Result<(), SendError>) {
        self.senders
            .borrow_mut()
            .retain(|sender| !matches!(send(sender), Err(SendError::Disconnected)));
    }
}

/// One received request. Generated code decodes it and turns the handler's
/// result into an [`Answer`].
#[derive(Debug)]
pub struct Request {
    header: Header,
    message: Message,
}

/// Reply to a request, or nothing for oneway messages.
#[derive(Debug)]
pub struct Answer(Option<Message>);

impl Request {
    fn new(message: Message, contract: u32) -> Result<Request, DecodeError> {
        let header = Header::read(&message.bytes)?;
        if header.contract != contract
            || header.status != status::OK
            || header.ordinal & wire::EVENT_BIT != 0
        {
            return Err(DecodeError::BadHeader);
        }
        Ok(Request { header, message })
    }

    pub fn ordinal(&self) -> u32 {
        self.header.ordinal
    }

    /// Arguments of a method.
    pub fn call(&mut self) -> Result<Decoder<'_>, DecodeError> {
        if self.header.transaction == 0 {
            return Err(DecodeError::BadHeader);
        }
        Ok(self.decoder())
    }

    /// Fields of a oneway message.
    pub fn oneway(&mut self) -> Result<Decoder<'_>, DecodeError> {
        if self.header.transaction != 0 {
            return Err(DecodeError::BadHeader);
        }
        Ok(self.decoder())
    }

    fn decoder(&mut self) -> Decoder<'_> {
        let handles = core::mem::take(&mut self.message.handles);
        Decoder::new(&self.message.bytes[Header::SIZE..], handles)
    }

    fn reply(&self, status: u32, value: impl Encode) -> Result<Message, EncodeError> {
        let header = Header {
            status,
            ..self.header
        };
        wire::message(header, |encoder| value.encode(encoder))
    }

    pub fn answer(&self, value: impl Encode) -> Answer {
        let reply = self.reply(status::OK, value);
        // A result that does not fit is the service's fault; the client has
        // to learn about it instead of waiting forever.
        Answer(
            reply
                .or_else(|_| self.reply(status::NO_RESULT, ()))
                .ok(),
        )
    }

    pub fn answer_result<T: Encode, E: Encode>(&self, result: Result<T, E>) -> Answer {
        match result {
            Ok(value) => self.answer(value),
            Err(error) => Answer(self.reply(status::ERROR, error).ok()),
        }
    }

    pub fn no_answer(&self) -> Answer {
        Answer(None)
    }

    /// For methods added in a later version of the contract.
    pub fn unknown_method(&self) -> Answer {
        if self.header.transaction == 0 {
            return Answer(None);
        }
        Answer(self.reply(status::UNKNOWN_METHOD, ()).ok())
    }
}

enum Step {
    Received(Result<Message, Error>),
    Handled(Result<(), DecodeError>),
}

/// Reads requests and runs `handle` for up to [`MAX_IN_FLIGHT`] of them
/// concurrently. Each one runs until it first waits before the next is read,
/// so requests take effect in the order they were sent unless they wait.
///
/// Running requests are always finished, even if the client is gone or sends
/// garbage: no client can stop a service halfway through a change.
pub async fn serve<C, F, R>(connection: &Connection<C>, handle: F) -> Result<(), ServeError>
where
    C: Contract,
    F: Fn(Request) -> R,
    R: Future<Output = Result<Answer, DecodeError>>,
{
    let shared = &connection.shared;
    let Some(channel) = shared.channel() else {
        return Ok(());
    };
    let channel = &*channel;
    let mut running = TaskSet::new();
    let mut receiving = pin!(channel.receive());
    // Set when no more requests are read.
    let mut end = None;
    loop {
        let reading = end.is_none() && running.len() < MAX_IN_FLIGHT;
        if let (Some(end), true) = (end, running.is_empty()) {
            // Event senders see the end from here on; the channel closes when
            // this function returns.
            shared.channel.take();
            return end;
        }
        let step = poll_fn(|context| {
            if let Poll::Ready(Some(result)) = running.poll_next(context) {
                return Poll::Ready(Step::Handled(result));
            }
            if reading && let Poll::Ready(result) = receiving.as_mut().poll(context) {
                return Poll::Ready(Step::Received(result));
            }
            Poll::Pending
        })
        .await;
        let malformed = match step {
            Step::Handled(result) => result.err(),
            Step::Received(Ok(message)) => {
                receiving.set(channel.receive());
                match Request::new(message, shared.contract) {
                    Ok(request) => {
                        let answer = handle(request);
                        running.push(async move {
                            if let Answer(Some(mut reply)) = answer.await? {
                                // Fails only if the client is gone, which the
                                // reading side notices.
                                let _ = channel.send(&mut reply).await;
                            }
                            Ok(())
                        });
                        None
                    }
                    Err(error) => Some(error),
                }
            }
            Step::Received(Err(Error::PeerClosed)) => {
                end = end.or(Some(Ok(())));
                None
            }
            Step::Received(Err(error)) => {
                end = end.or(Some(Err(ServeError::Kernel(error))));
                None
            }
        };
        if let Some(error) = malformed {
            end = end.or(Some(Err(ServeError::Malformed(error))));
            shared.ending.set(true);
            shared.ended.notify_all();
        }
    }
}
