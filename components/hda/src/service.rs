//! `synordel.device.AudioOutput` for one owner at a time.

use alloc::rc::Rc;
use core::cell::{Cell, RefCell};

use synordel_contracts::Contract;
use synordel_contracts::audio::AudioOutput;
use synordel_contracts::audio::audio_output::{self, EventSender, OutputError, Ring};
use synordel_rt::{Incoming, Interrupt, Lease, Rights, warn};

use crate::controller::Controller;
use crate::position::Position;
use crate::{FRAME, Failure, PERIOD, PERIODS, RATE, RING};

const CLIENT: Rights = Rights(
    Rights::READ.0 | Rights::WRITE.0 | Rights::MAP.0 | Rights::TRANSFER.0 | Rights::INSPECT.0,
);

struct Owner {
    number: u64,
    events: EventSender,
}

pub struct Service {
    controller: Rc<Controller>,
    owner: RefCell<Option<Owner>>,
    /// Access of the last owner to the ring.
    lease: RefCell<Option<Lease>>,
    position: Cell<Position>,
    running: Cell<bool>,
    run: Cell<u32>,
    next: Cell<u64>,
}

impl Service {
    pub fn new(controller: Rc<Controller>) -> Rc<Service> {
        Rc::new(Service {
            controller,
            owner: RefCell::default(),
            lease: RefCell::default(),
            position: Cell::default(),
            running: Cell::new(false),
            run: Cell::new(0),
            next: Cell::new(1),
        })
    }

    async fn halt(&self) {
        self.running.set(false);
        self.controller.stop().await;
        self.controller.clear();
    }

    /// Follows the interrupts of the stream. Returns when they are lost.
    pub async fn play(&self) -> Failure {
        let interrupt: Option<Interrupt> = self.controller.interrupt.borrow_mut().take();
        let Some(interrupt) = interrupt else {
            return Failure("the device has no interrupt");
        };
        while interrupt.wait().await.is_ok() {
            let position = self.controller.position();
            if interrupt.ack().is_err() {
                break;
            }
            if !self.running.get() {
                continue;
            }
            let mut played = self.position.get();
            played.advance(position, RING);
            for period in played.finished(PERIOD * FRAME, PERIODS) {
                self.controller.silence(period);
            }
            self.position.set(played);
            if let Some(owner) = &*self.owner.borrow() {
                // Without room the next one tells more.
                let frames = played.total() / u64::from(FRAME);
                let _ = owner.events.played(self.run.get(), frames);
            }
        }
        Failure("the interrupt is gone")
    }
}

/// One connection.
struct Client {
    service: Rc<Service>,
    number: u64,
    events: EventSender,
}

impl Client {
    fn owns(&self) -> Result<(), OutputError> {
        let owner = self.service.owner.borrow();
        let owns = owner.as_ref().is_some_and(|o| o.number == self.number);
        owns.then_some(()).ok_or(OutputError::Busy)
    }
}

impl audio_output::Server for Client {
    async fn open(&self, _: &audio_output::Context) -> Result<Ring, OutputError> {
        let service = &self.service;
        // The new owner takes over: the old one is a mixer that has ended.
        service.halt().await;
        let revoked = service.lease.borrow().as_ref().map(Lease::revoke);
        if revoked.is_some_and(|result| result.is_err()) {
            return Err(OutputError::Device);
        }
        let (samples, lease) = service
            .controller
            .samples()
            .lease(CLIENT)
            .map_err(|_| OutputError::Device)?;
        service.lease.replace(Some(lease));
        service.owner.replace(Some(Owner {
            number: self.number,
            events: self.events.clone(),
        }));
        Ok(Ring {
            samples,
            rate: RATE,
            frames: PERIODS * PERIOD,
            period: PERIOD,
        })
    }

    async fn start(&self, _: &audio_output::Context) -> Result<u32, OutputError> {
        self.owns()?;
        let service = &self.service;
        if service.running.get() {
            return Ok(service.run.get());
        }
        // Not cleared: the owner has filled it for the start.
        service.controller.stop().await;
        service.position.set(Position::default());
        service.run.set(service.run.get().wrapping_add(1));
        service.running.set(true);
        service.controller.start_stream();
        Ok(service.run.get())
    }

    async fn stop(&self, _: &audio_output::Context) -> Result<(), OutputError> {
        self.owns()?;
        self.service.halt().await;
        Ok(())
    }
}

pub async fn serve(
    service: &Rc<Service>,
    client: Incoming,
) -> Result<(), synordel_contracts::ServeError> {
    if client.contract != AudioOutput::NAME {
        return Ok(());
    }
    let connection: synordel_contracts::Connection<AudioOutput> = client.channel.into();
    let number = service.next.get();
    service.next.set(number + 1);
    let events = connection.events();
    let server = Client {
        service: service.clone(),
        number,
        events,
    };
    let result = audio_output::serve(connection, server).await;
    // A ring without a mixer would play on.
    let owned = service.owner.borrow().as_ref().map(|o| o.number) == Some(number);
    if owned {
        service.owner.replace(None);
        service.halt().await;
    }
    if let Err(error) = &result {
        warn!("connection of the mixer ended: {error}");
    }
    result
}
