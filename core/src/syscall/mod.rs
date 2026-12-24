//! System calls. Every handler checks handles, type and rights first, then
//! the other arguments, and changes nothing if it returns an error (unless
//! the interface says otherwise).

mod capability;
mod channel;
mod device;
mod domain;
mod memory;
mod system;
mod waiting;

use alloc::sync::Arc;

use synordel_abi::{Error, RawHandle, Rights, Syscall, domain_state};

use crate::arch::syscall::Return;
use crate::arch::usercopy;
use crate::mm::frames;
use crate::object::domain::{Domain, Name};
use crate::object::lease::LeaseNode;
use crate::object::{Handle, Typed};
use crate::sched::{self, Current};

/// An error that may carry a value, such as a required size.
pub struct Failure {
    error: Error,
    value: u64,
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        Failure { error, value: 0 }
    }
}

type Outcome = core::result::Result<u64, Failure>;
type Arguments = [u64; 6];

macro_rules! table {
    ($number:expr, $arguments:expr, { $($call:ident => $handler:path,)* }) => {{
        #[allow(non_upper_case_globals)]
        mod number {
            $(pub const $call: u64 = super::Syscall::$call as u64;)*
        }
        match $number {
            $(number::$call => $handler($arguments),)*
            _ => Err(Error::Unsupported.into()),
        }
    }};
}

/// Called by the entry code with interrupts on; returns with interrupts off.
#[allow(clippy::too_many_arguments)]
pub extern "C" fn dispatch(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
    number: u64,
) -> Return {
    let arguments = &[a0, a1, a2, a3, a4, a5];
    let outcome: Outcome = table!(number, arguments, {
        HandleClose => capability::close,
        HandleDuplicate => capability::duplicate,
        HandleInspect => capability::inspect,
        HandleLease => capability::lease,
        LeaseRevoke => capability::revoke,
        AuthorityRestrict => capability::restrict,
        ObjectWait => waiting::wait,
        ObjectWatch => waiting::watch,
        ObjectUnwatch => waiting::unwatch,
        ObjectSignal => waiting::signal,
        ObjectInfo => system::info,
        DomainCreate => domain::create,
        DomainStart => domain::start,
        DomainKill => domain::kill,
        DomainExit => domain::exit,
        ThreadCreate => domain::create_thread,
        ThreadStart => domain::start_thread,
        ThreadExit => domain::exit_thread,
        ThreadSetProfile => domain::set_profile,
        ThreadYield => domain::yield_now,
        ThreadSelf => domain::thread_self,
        DomainSelf => domain::domain_self,
        ThreadSetTls => domain::set_tls,
        MemoryCreate => memory::create,
        MemoryCreatePhysical => memory::create_physical,
        MemoryCreateDma => memory::create_dma,
        MemoryRead => memory::read,
        MemoryWrite => memory::write,
        MemoryMap => memory::map,
        MemoryUnmap => memory::unmap,
        MemoryProtect => memory::protect,
        MemorySlice => memory::slice,
        ChannelCreate => channel::create,
        ChannelWrite => channel::write,
        ChannelRead => channel::read,
        ChannelCall => channel::call,
        PortCreate => waiting::create_port,
        PortQueue => waiting::queue,
        PortWait => waiting::wait_port,
        EventCreate => waiting::create_event,
        TimerCreate => waiting::create_timer,
        TimerSet => waiting::set_timer,
        TimerCancel => waiting::cancel_timer,
        FutexWait => waiting::wait_futex,
        FutexWake => waiting::wake_futex,
        InterruptCreateMsi => device::create_message_interrupt,
        InterruptCreateGsi => device::create_line_interrupt,
        InterruptAck => device::acknowledge,
        IoPortsCreate => device::create_ports,
        IoPortRead => device::read_port,
        IoPortWrite => device::write_port,
        ClockGet => system::clock,
        ClockSet => system::set_clock,
        Sleep => system::sleep,
        RandomGet => system::random,
        LogWrite => system::write_log,
        LogRead => system::read_log,
        SystemPower => system::power,
    });
    sched::before_user();
    match outcome {
        Ok(value) => Return { status: 0, value },
        Err(failure) => Return {
            status: failure.error as u64,
            value: failure.value,
        },
    }
}

/// The return address is not a ring 3 address: only a broken kernel can get
/// here, and it must not get further.
pub extern "C" fn bad_return(address: u64) -> ! {
    panic!("return to {address:#x}");
}

/// The calling thread; its domain is what a system call works on.
fn caller() -> Current {
    sched::current()
}

fn handle(argument: u64) -> RawHandle {
    // Garbage in the upper half must not turn into a valid handle.
    RawHandle(u32::try_from(argument).unwrap_or(0))
}

/// Object of a handle and the lease it depends on. An operation that must not
/// take effect after the revocation runs under `lease::hold`.
fn leased<T: Typed>(
    me: &Current,
    argument: u64,
    required: Rights,
) -> Result<(T, Option<Arc<LeaseNode>>), Error> {
    me.domain.handles.with(handle(argument), |h| {
        let object = h.typed()?;
        h.check(required)?;
        Ok((object, h.lease().clone()))
    })
}

/// Narrows an argument the interface declares as 32 bit.
fn small(argument: u64) -> Result<u32, Error> {
    u32::try_from(argument).map_err(|_| Error::Invalid)
}

fn read_name(address: u64, len: u64) -> Result<Name, Error> {
    if len > 32 {
        return Err(Error::Invalid);
    }
    let mut bytes = [0; 32];
    let bytes = &mut bytes[..len as usize];
    usercopy::copy_from_user(bytes, address)?;
    let name = core::str::from_utf8(bytes).map_err(|_| Error::Invalid)?;
    if name.contains(|c: char| c.is_control()) {
        return Err(Error::Invalid);
    }
    Ok(Name::new(name))
}

/// Adds two handles and reports them; keeps neither if that fails.
fn insert_pair(domain: &Arc<Domain>, pair: [Handle; 2], address: u64) -> Outcome {
    frames::check_reserve()?;
    let [first, second] = pair;
    let first = domain.handles.insert(first)?;
    let result = domain.handles.insert(second).and_then(|second| {
        usercopy::write(address, &[first, second]).inspect_err(|_| {
            let _ = domain.handles.remove(second);
        })
    });
    if let Err(error) = result {
        let _ = domain.handles.remove(first);
        return Err(error.into());
    }
    Ok(0)
}

/// Ends the calling domain; the thread leaves on its way back.
fn end_domain(code: i32) {
    caller().domain.terminate(domain_state::EXITED, code);
}
