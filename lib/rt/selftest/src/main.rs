//! Boot test of the runtime on the real kernel. Takes the place of `init` in
//! a bundle that also holds `component/hello`, starts components (among them
//! itself, to fail in several ways) and reports one line per test.
#![cfg_attr(not(unix), no_std, no_main)]

extern crate alloc;

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::time::Duration;

use synordel_contracts::common::{Property, Value};
use synordel_contracts::example::{Counter, counter};
use synordel_contracts::startup::{self as contract, Host, host};
use synordel_contracts::{CallError, Connection, Contract};
use synordel_rt::abi::{DomainOptions, authority, domain_state};
use synordel_rt::bundle::{self, Bundle};
use synordel_rt::init::Boot;
use synordel_rt::system::{EXIT_PANIC, EXIT_START_FAILED};
use synordel_rt::time::{Instant, sleep, timeout};
use synordel_rt::{
    Access, Channel, Domain, Environment, Error, Event, Handle, Memory, Message, Rights, Startup,
    exec, info, loader, random, sync, thread,
};

type Outcome = Result<(), String>;

macro_rules! check {
    ($condition:expr) => {
        check!($condition, "{}", stringify!($condition))
    };
    ($condition:expr, $($message:tt)+) => {
        if !$condition {
            return Err(format!($($message)+));
        }
    };
}

fn text(error: impl core::fmt::Debug) -> String {
    format!("{error:?}")
}

/// This program runs in two roles, told apart by its first message.
enum Role {
    Init(Boot),
    Child(Startup),
}

impl Environment for Role {
    fn from_message(message: Message) -> Result<Self, &'static str> {
        if message
            .bytes
            .starts_with(&synordel_rt::abi::boot::BOOT_MAGIC.to_le_bytes())
        {
            Boot::from_message(message).map(Role::Init)
        } else {
            Startup::from_message(message).map(Role::Child)
        }
    }
}

#[synordel_rt::main]
async fn main(role: Role) -> Result<(), String> {
    match role {
        Role::Init(boot) => run_tests(boot).await,
        Role::Child(startup) => {
            misbehave(&startup).await;
            Err("on purpose".into())
        }
    }
}

async fn run_tests(boot: Boot) -> Result<(), String> {
    let system = Rc::new(System {
        bundle: bundle::open(&boot.bundle).map_err(text)?,
        boot,
        counter: RefCell::new(None),
    });
    let mut failures = 0;
    let mut report = |name: &str, outcome: Outcome| match outcome {
        Ok(()) => info!("test {name} ... ok"),
        Err(reason) => {
            failures += 1;
            info!("test {name} ... FAILED: {reason}");
        }
    };
    report("rt::heap", heap(&system));
    report("rt::memory", memory());
    report("rt::random", randomness());
    report("rt::timers", timers().await);
    report("rt::threads", threads(&system).await);
    report("rt::blocking_calls", blocking_calls().await);
    report("rt::signals", signals_between_threads().await);
    report("rt::components", components(&system).await);
    report("rt::crash_of_a_service", crash_of_a_service(&system).await);
    report("rt::failing_children", failing_children(&system).await);
    report("rt::nothing_leaks", nothing_leaks(&system).await);
    if failures == 0 {
        Ok(())
    } else {
        Err(format!("{failures} tests failed"))
    }
}

struct System {
    boot: Boot,
    bundle: Bundle<'static>,
    /// The line to the running `counter` component.
    counter: RefCell<Option<host::EventSender>>,
}

fn own_memory() -> Result<u64, String> {
    let stats = Domain::current().and_then(|domain| domain.stats());
    stats.map(|stats| stats.memory_bytes).map_err(text)
}

fn heap(_: &System) -> Outcome {
    let before = own_memory()?;
    let mut large = vec![1u8; 8 << 20];
    large.extend_from_slice(&[2; 1000]);
    check!(own_memory()? >= before + (8 << 20));
    check!(large[(8 << 20) - 1] == 1 && large[(8 << 20) + 999] == 2);
    drop(large);
    let after = own_memory()?;
    check!(
        after < before + (1 << 20),
        "{before} bytes before, {after} after"
    );
    let mut small: Vec<String> = (0..10_000).map(|index| format!("item {index}")).collect();
    small.retain(|item| item.ends_with('7'));
    check!(small.len() == 1000 && small[999] == "item 9997");
    Ok(())
}

fn memory() -> Outcome {
    let memory = Memory::create(3 * 4096).map_err(text)?;
    check!(memory.size() == Ok(3 * 4096));
    let mut whole = memory.map(Access::ReadWrite).map_err(text)?;
    let slice = memory.slice(4096, 4096).map_err(text)?;
    let part = slice.map(Access::Read).map_err(text)?;
    whole.as_mut_slice_of::<u64>()[512] = 0x1234;
    check!(part.register::<u64>(0).read() == 0x1234);
    let reader = memory.duplicate(Rights::READ | Rights::MAP).map_err(text)?;
    check!(reader.map_range(0, 4096, Access::ReadWrite).err() == Some(Error::Denied));
    check!(reader.write(0, b"x") == Err(Error::Denied));
    let (leased, lease) = memory.lease(Rights::SAME).map_err(text)?;
    leased.write(0, b"x").map_err(text)?;
    lease.revoke().map_err(text)?;
    check!(leased.write(0, b"x") == Err(Error::Revoked));
    Ok(())
}

fn randomness() -> Outcome {
    let (first, second) = (random::bytes::<32>(), random::bytes::<32>());
    check!(first != second && first != [0; 32]);
    Ok(())
}

async fn timers() -> Outcome {
    let start = Instant::now();
    exec::join_all([3, 1, 2].map(|ms| sleep(Duration::from_millis(ms)))).await;
    let elapsed = start.elapsed();
    check!(elapsed >= Duration::from_millis(3), "{elapsed:?}");
    // Generous, because the machine may share its processors.
    check!(elapsed < Duration::from_secs(1), "{elapsed:?}");
    let endless = timeout(Duration::from_millis(1), core::future::pending::<()>());
    check!(endless.await.is_err());
    Ok(())
}

async fn threads(_: &System) -> Outcome {
    let (sender, mut receiver) = sync::channel(8);
    let mut workers = Vec::new();
    for worker in 0..4u64 {
        let sender = sender.clone();
        workers.push(
            thread::spawn("worker", move || {
                exec::block_on(async move {
                    for value in 0..500 {
                        let _ = sender.send(worker * 1000 + value).await;
                    }
                    worker
                })
            })
            .map_err(text)?,
        );
    }
    drop(sender);
    let mut sum = 0;
    while let Some(value) = receiver.receive().await {
        sum += value;
    }
    check!(sum == 4 * 124_750 + 500 * 6000, "{sum}");
    for (index, worker) in workers.into_iter().enumerate() {
        check!(worker.join().await == Ok(index as u64));
    }
    // Stacks and thread blocks have to come back.
    let compute = || thread::compute("compute", || (0..1000u64).sum::<u64>());
    check!(compute().await == Ok(499_500));
    sleep(Duration::from_millis(20)).await;
    let before = own_memory()?;
    for _ in 0..200 {
        compute().await.map_err(text)?;
    }
    sleep(Duration::from_millis(20)).await;
    let after = own_memory()?;
    check!(
        after <= before + 64 * 1024,
        "{before} bytes before, {after} after"
    );
    Ok(())
}

async fn blocking_calls() -> Outcome {
    let (client, server) = Channel::create().map_err(text)?;
    let echo = thread::spawn("echo", move || {
        exec::block_on(async move {
            while let Ok(mut message) = server.receive().await {
                if server.send(&mut message).await.is_err() {
                    break;
                }
            }
        })
    })
    .map_err(text)?;
    let rounds = 2000u32;
    let start = Instant::now();
    for round in 0..rounds {
        let mut handles = Vec::new();
        if round % 100 == 0 {
            handles.push(Handle::from(Event::create().map_err(text)?));
        }
        let count = handles.len();
        let mut request = vec![round as u8; 16 + round as usize * 30];
        request[..4].copy_from_slice(&round.to_le_bytes());
        let reply = client
            .call(&request, &mut handles, u64::MAX)
            .map_err(text)?;
        check!(reply.bytes == request && reply.handles.len() == count);
    }
    info!("round trip between threads: {:?}", start.elapsed() / rounds);
    drop(client);
    echo.join().await.map_err(text)
}

async fn signals_between_threads() -> Outcome {
    let event = Event::create().map_err(text)?;
    let other = event.duplicate(Rights::SAME).map_err(text)?;
    let thread = thread::spawn("signal", move || {
        synordel_rt::time::sleep_blocking(Duration::from_millis(2));
        other.set()
    })
    .map_err(text)?;
    let waited = timeout(Duration::from_secs(5), event.wait()).await;
    check!(waited == Ok(Ok(())), "{waited:?}");
    check!(thread.join().await == Ok(Ok(())));
    Ok(())
}

/// The component manager as far as these tests need it.
struct Manager {
    system: Rc<System>,
    id: String,
}

impl host::Server for Manager {
    async fn connect(&self, _: &host::Context, grant: String) -> Result<Channel, host::HostError> {
        let counter = self.system.counter.borrow().clone();
        match counter {
            Some(counter) if grant == "counter" => {
                let (client, server) =
                    Channel::create().map_err(|_| host::HostError::Unavailable)?;
                counter
                    .incoming(Counter::NAME, &self.id, 1, server)
                    .map_err(|_| host::HostError::Unavailable)?;
                Ok(client)
            }
            _ => Err(host::HostError::NotGranted),
        }
    }

    async fn ready(&self, _: &host::Context) {
        info!("{} is ready", self.id);
    }

    async fn instances(&self, _: &host::Context, _: String) -> Result<Vec<u64>, host::HostError> {
        Err(host::HostError::NotGranted)
    }

    async fn connect_instance(
        &self,
        _: &host::Context,
        _: String,
        _: u64,
    ) -> Result<Channel, host::HostError> {
        Err(host::HostError::NotGranted)
    }
}

impl System {
    fn start(
        self: &Rc<Self>,
        id: &str,
        program: &str,
        arguments: Vec<Property>,
        memory_limit: u64,
    ) -> Result<(Domain, host::EventSender), String> {
        let entry = self.bundle.find(program).ok_or("program is missing")?;
        let (client, server) = synordel_contracts::pair::<Host>().map_err(text)?;
        let connection: Connection<Host> = server.into();
        let events = connection.events();
        let manager = Manager {
            system: self.clone(),
            id: id.into(),
        };
        exec::spawn(host::serve(connection, manager));
        let log = self.boot.authority.restrict(authority::LOG).map_err(text)?;
        let options = loader::Options {
            limits: DomainOptions {
                memory_limit,
                ..DomainOptions::default()
            },
            ..loader::Options::new(id)
        };
        let grant = |name: &str, capability: Handle| contract::Grant {
            name: name.into(),
            capability,
        };
        let startup = contract::Startup {
            component: id.into(),
            arguments,
            grants: vec![grant("host", client.into()), grant("log", log.into())],
        };
        let domain = loader::start(
            &self.boot.authority,
            &self.boot.bundle,
            entry.offset,
            entry.data,
            &options,
            startup,
        )
        .map_err(text)?;
        Ok((domain, events))
    }
}

/// Waits for the end of a domain and returns its state and exit code.
async fn ended(domain: &Domain) -> Result<(u32, i32), String> {
    match timeout(Duration::from_secs(10), domain.terminated()).await {
        Ok(result) => result.map_err(text)?,
        Err(_) => return Err("the component does not end".into()),
    }
    let stats = domain.stats().map_err(text)?;
    Ok((stats.state, stats.exit_code))
}

const HELLO: &str = "component/hello";
const SELF: &str = "component/init";

async fn components(system: &Rc<System>) -> Outcome {
    let (counter, line) = system.start("counter", HELLO, Vec::new(), 4 << 20)?;
    system.counter.replace(Some(line.clone()));
    let visitors = [
        system.start("hello", HELLO, Vec::new(), 4 << 20)?.0,
        system.start("hello-2", HELLO, Vec::new(), 4 << 20)?.0,
    ];
    for visitor in &visitors {
        let end = ended(visitor).await?;
        check!(
            end == (domain_state::EXITED, 0),
            "visitor ended with {end:?}"
        );
    }
    line.terminate().map_err(text)?;
    let end = ended(&counter).await?;
    check!(
        end == (domain_state::EXITED, 0),
        "counter ended with {end:?}"
    );
    Ok(())
}

async fn crash_of_a_service(system: &Rc<System>) -> Outcome {
    let (counter, line) = system.start("counter", HELLO, Vec::new(), 4 << 20)?;
    let (client, server) = Channel::create().map_err(text)?;
    line.incoming(Counter::NAME, "test", 1, server)
        .map_err(text)?;
    let client = counter::Client::from_channel(client);
    check!(client.add(2).await == Ok(2));
    let crash = async {
        sleep(Duration::from_millis(2)).await;
        counter.kill(9)
    };
    let (waiting, killed) = exec::join(client.add_later(1, u64::MAX / 2), crash).await;
    check!(killed == Ok(()));
    check!(waiting == Err(CallError::Disconnected), "{waiting:?}");
    let end = ended(&counter).await?;
    check!(end == (domain_state::KILLED, 9), "{end:?}");
    Ok(())
}

/// Every way a component can fail ends only that component.
async fn failing_children(system: &Rc<System>) -> Outcome {
    let expected = [
        ("panic", domain_state::EXITED, Some(EXIT_PANIC)),
        ("fail", domain_state::EXITED, Some(1)),
        ("exhaust-memory", domain_state::EXITED, Some(EXIT_PANIC)),
        ("overflow-stack", domain_state::FAULTED, None),
        ("overflow-thread-stack", domain_state::FAULTED, None),
        ("write-code", domain_state::FAULTED, None),
        ("run-data", domain_state::FAULTED, None),
        ("null", domain_state::FAULTED, None),
        // Never asks to be told, so the runtime ends it.
        ("wait", domain_state::EXITED, Some(0)),
    ];
    for (mode, state, code) in expected {
        let arguments = vec![Property {
            name: "mode".into(),
            value: Value::Text(mode.into()),
        }];
        let (child, line) = system.start(mode, SELF, arguments, 8 << 20)?;
        if mode == "wait" {
            sleep(Duration::from_millis(5)).await;
            line.terminate().map_err(text)?;
        }
        let end = ended(&child).await?;
        let as_expected = end.0 == state && code.is_none_or(|code| code == end.1);
        check!(as_expected, "{mode} ended with {end:?}");
    }

    // `hello` in the place of a program it is not.
    let entry = system.bundle.find(HELLO).ok_or("hello is missing")?;
    let startup = contract::Startup {
        component: String::new(),
        arguments: Vec::new(),
        grants: Vec::new(),
    };
    let mut damaged = entry.data.to_vec();
    damaged[0] = 0;
    let refused = loader::start(
        &system.boot.authority,
        &system.boot.bundle,
        entry.offset,
        &damaged,
        &loader::Options::new("damaged"),
        startup,
    );
    let expected = loader::StartError::Program(loader::ElfError::BadFormat);
    check!(refused.err() == Some(expected));
    Ok(())
}

async fn nothing_leaks(system: &Rc<System>) -> Outcome {
    let handles = || {
        let domain = Domain::current().and_then(|domain| domain.stats());
        domain
            .map(|stats| (stats.handles, stats.memory_bytes))
            .map_err(text)
    };
    let round = async || -> Outcome {
        crash_of_a_service(system).await?;
        // Lets the manager notice the end.
        sleep(Duration::from_millis(5)).await;
        Ok(())
    };
    round().await?;
    let before = handles()?;
    for _ in 0..20 {
        round().await?;
    }
    let after = handles()?;
    check!(
        after.0 <= before.0 && after.1 <= before.1 + 64 * 1024,
        "(handles, bytes) {before:?} before, {after:?} after"
    );
    Ok(())
}

// ---- child ----------------------------------------------------------------------

#[inline(never)]
fn recurse(depth: u64) -> u64 {
    let block = core::hint::black_box([depth; 64]);
    if depth == u64::MAX {
        return 0;
    }
    recurse(depth + 1) + block[(depth % 64) as usize]
}

async fn misbehave(startup: &Startup) {
    let Some(Value::Text(mode)) = startup.argument("mode") else {
        synordel_rt::entry::exit(EXIT_START_FAILED);
    };
    info!("about to: {mode}");
    match mode.as_str() {
        "panic" => panic!("on purpose, in {}", startup.component()),
        "fail" => {}
        "exhaust-memory" => {
            let mut blocks = Vec::new();
            loop {
                blocks.push(vec![1u8; 100_000]);
                core::hint::black_box(&blocks);
            }
        }
        "overflow-stack" => {
            core::hint::black_box(recurse(0));
        }
        "overflow-thread-stack" => {
            let thread = thread::spawn("overflow", || core::hint::black_box(recurse(0)));
            if let Ok(thread) = thread {
                let _ = thread.join().await;
            }
        }
        "write-code" => {
            let code = recurse as *const () as *mut u8;
            // SAFETY: none; the kernel has to stop this.
            unsafe { code.write_volatile(0xc3) };
        }
        "run-data" => {
            let code = alloc::boxed::Box::new([0xc3u8; 16]);
            // SAFETY: none; the kernel has to stop this.
            let function: extern "C" fn() = unsafe { core::mem::transmute(code.as_ptr()) };
            function();
        }
        "null" => {
            let nowhere = core::hint::black_box(core::ptr::null::<u8>());
            // SAFETY: none; the kernel has to stop this.
            let _ = unsafe { nowhere.read_volatile() };
        }
        _ => core::future::pending::<()>().await,
    }
}
