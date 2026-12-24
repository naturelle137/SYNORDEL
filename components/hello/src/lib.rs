//! Example of a service and its client, see `contracts/example.sidl`. New
//! components start as a copy of this: logic in the library, so that host
//! tests can run it, and a program of a few lines.
#![no_std]

extern crate alloc;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use core::cell::{Cell, RefCell};
use core::time::Duration;

use synordel_contracts::common::{Property, Value};
use synordel_contracts::example::counter::{
    self, Context, CounterError, Info, Mode, Reading, ShareResult,
};
use synordel_contracts::example::{Counter, counter_observer};
use synordel_contracts::{CallError, ClientEnd, Contract, Subscribers};
use synordel_rt::{Access, ConnectError, Memory, Startup, exec, info, time};

/// Counts for all clients together and tells them about changes. All
/// connections share one through [`SharedService`].
#[derive(Default)]
struct Service {
    value: Cell<u64>,
    mode: Cell<Mode>,
    listeners: Subscribers<counter::EventSender>,
    observers: RefCell<alloc::vec::Vec<counter_observer::Client>>,
}

impl Service {
    fn change(&self, amount: u64) -> Result<u64, CounterError> {
        let value = self
            .value
            .get()
            .checked_add(amount)
            .ok_or(CounterError::Overflow)?;
        self.value.set(value);
        self.listeners.emit(|listener| listener.changed(value));
        for observer in &*self.observers.borrow() {
            // Not awaited here: a slow observer must not slow down callers.
            let observer = observer.clone();
            exec::spawn(async move {
                let _ = observer.changed(value).await;
            });
        }
        self.observers
            .borrow_mut()
            .retain(|observer| !observer.is_disconnected());
        Ok(value)
    }
}

#[derive(Clone, Default)]
struct SharedService(Rc<Service>);

impl counter::Server for SharedService {
    async fn info(&self, _: &Context) -> Info {
        Info {
            name: "counter".into(),
            value: self.0.value.get(),
            tags: ["example".into()].into(),
            note: (self.0.mode.get() == Mode::Running).then(|| "running".into()),
        }
    }

    async fn add(&self, _: &Context, amount: u64) -> Result<u64, CounterError> {
        self.0.change(amount)
    }

    async fn add_later(
        &self,
        cx: &Context,
        amount: u64,
        delay_ns: u64,
    ) -> Result<u64, CounterError> {
        let delay = time::sleep(Duration::from_nanos(delay_ns));
        // Nobody would hear the result of a client that is gone.
        match exec::select(delay, cx.closed()).await {
            exec::Either::First(()) => self.0.change(amount),
            exec::Either::Second(()) => Err(CounterError::Busy),
        }
    }

    async fn describe(
        &self,
        _: &Context,
        reading: Reading,
        extra: alloc::vec::Vec<Property>,
        digest: [u8; 32],
    ) -> String {
        let reading = match reading {
            Reading::None => "nothing".into(),
            Reading::Text(text) => text,
            Reading::Pair(info) => format!("{} = {}", info.name, info.value),
        };
        let checksum = digest.iter().fold(0, |sum, byte| sum ^ byte);
        format!("{reading}, {} properties, {checksum:02x}", extra.len())
    }

    async fn share(&self, _: &Context, buffer: Memory) -> Result<ShareResult, CounterError> {
        let value = self.0.value.get();
        // The memory is the client's; anything can be wrong with it.
        buffer
            .map_range(0, size_of::<u64>(), Access::ReadWrite)
            .and_then(|mapping| mapping.write_bytes(0, &value.to_le_bytes()))
            .map_err(|_| CounterError::Busy)?;
        let (peer, end) = synordel_contracts::pair::<Counter>().map_err(|_| CounterError::Busy)?;
        exec::spawn(self.clone().serve(end.into()));
        Ok(ShareResult { value, peer })
    }

    async fn observe(
        &self,
        _: &Context,
        observer: ClientEnd<synordel_contracts::example::CounterObserver>,
    ) {
        self.0.observers.borrow_mut().push(observer.into_client());
    }

    async fn hint(&self, _: &Context, mode: Mode) {
        self.0.mode.set(mode);
    }
}

impl SharedService {
    async fn serve(
        self,
        connection: synordel_contracts::Connection<Counter>,
    ) -> Result<(), synordel_contracts::ServeError> {
        self.0.listeners.add(connection.events());
        counter::serve(connection, self).await
    }
}

/// The service: provides `synordel.example.Counter`.
pub async fn counter(startup: Startup) {
    let service = SharedService::default();
    startup
        .serve_clients(|client| {
            let service = service.clone();
            async move {
                info!("{} connected to {}", client.component, client.contract);
                match client.contract.as_str() {
                    Counter::NAME => service.serve(client.channel.into()).await,
                    // The manifest promises something this program lacks.
                    _ => Ok(()),
                }
            }
        })
        .await;
    info!("finished at {}", service.0.value.get());
}

/// Why the visitor gave up.
#[derive(Debug)]
pub enum VisitError {
    Connect(ConnectError),
    Call(CallError<CounterError>),
}

impl From<ConnectError> for VisitError {
    fn from(error: ConnectError) -> Self {
        VisitError::Connect(error)
    }
}

impl From<CallError<CounterError>> for VisitError {
    fn from(error: CallError<CounterError>) -> Self {
        VisitError::Call(error)
    }
}

/// The client: adds to the counter in several ways and checks the answers.
pub async fn visitor(startup: Startup) -> Result<(), VisitError> {
    let counter = startup.service::<Counter>("counter");
    startup.ready();
    let client = counter.available().await?;
    let mut events = client.events();

    // The slow call is sent first and answered last.
    let start = time::Instant::now();
    let order = RefCell::new(alloc::vec::Vec::new());
    let (slow, quick) = exec::join(
        async {
            let value = client.add_later(100, 20_000_000).await;
            order.borrow_mut().push("slow");
            value
        },
        async {
            let value = client.add(1).await;
            order.borrow_mut().push("quick");
            value
        },
    )
    .await;
    let (slow, quick) = (slow?, quick?);
    info!(
        "quick call: {quick}, slow call: {slow}, {:?} after {:?}",
        order.borrow(),
        start.elapsed()
    );
    while let Some(event) = events.next().await {
        let counter::Event::Changed { value } = event;
        info!("changed to {value}");
        if value >= slow {
            break;
        }
    }

    // Blocking calls take a shorter path through the kernel. They need the
    // service on another thread, which host tests do not have.
    let rounds = match startup.argument("rounds") {
        Some(Value::Int(rounds)) => (*rounds).max(0) as u128,
        _ => 1000,
    };
    let start = time::Instant::now();
    for _ in 0..rounds {
        client.add_sync(0)?;
    }
    if let Some(time) = start.elapsed().as_nanos().checked_div(rounds) {
        info!("round trip: {time} ns");
    }
    Ok(())
}
