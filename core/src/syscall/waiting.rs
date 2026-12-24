//! Signals, ports, events, timers, futexes.

use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering};

use synordel_abi::{Error, Packet, Rights, signals};

use super::{Arguments, Outcome, caller, handle, leased, small};
use crate::arch::usercopy;
use crate::object::event::Event;
use crate::object::lease::{self, Dependent};
use crate::object::port::Port;
use crate::object::signal::{Observer, Target};
use crate::object::timer::Timer;
use crate::object::{Object, futex};
use crate::sched::wait::Wake;
use crate::sync::Once;

const KNOWN: u32 = signals::READABLE
    | signals::WRITABLE
    | signals::PEER_CLOSED
    | signals::TERMINATED
    | signals::SIGNALED
    | signals::REVOKED
    | signals::USER_MASK;

fn mask(argument: u64) -> Result<u32, Error> {
    match small(argument)? {
        0 => Err(Error::Invalid),
        mask if mask & !KNOWN != 0 => Err(Error::Invalid),
        mask => Ok(mask),
    }
}

pub fn wait(a: &Arguments) -> Outcome {
    let me = caller();
    let (object, lease) = me.domain.handles.with(handle(a[0]), |h| {
        h.check(Rights::WAIT)?;
        Ok((h.object().clone(), h.lease().clone()))
    })?;
    let mask = mask(a[1])?;
    let signals = &object.header().signals;
    let bits = signals.bits();
    if bits & mask != 0 {
        return Ok(bits.into());
    }
    if let Object::Channel(end) = &object {
        end.expect_reader();
    }
    let token = me.arm();
    let observer = match Arc::try_new(Observer {
        mask,
        seen: AtomicU32::new(0),
        target: Target::Thread(me.clone(), token),
        lease: Once::new(),
    }) {
        Ok(observer) => observer,
        Err(_) => {
            me.disarm(token);
            return Err(Error::NoMemory.into());
        }
    };
    if let Some(node) = &lease {
        match node.register(Dependent::Wait(me.clone(), token)) {
            Ok(registration) => {
                observer.lease.set(registration);
            }
            Err(error) => {
                me.disarm(token);
                return Err(error.into());
            }
        }
    }
    if let Err(error) = signals.observe(&observer) {
        me.disarm(token);
        return Err(error.into());
    }
    // Closed since the lookup: nobody would cancel the wait.
    let reason = if object.header().has_handles() {
        me.wait(token, a[2])
    } else {
        me.disarm(token);
        Wake::Cancelled
    };
    signals.forget(&observer);
    match reason {
        Wake::Signaled => Ok(observer.seen.load(Ordering::Acquire).into()),
        reason => Err(reason.error().into()),
    }
}

pub fn watch(a: &Arguments) -> Outcome {
    let me = caller();
    let port: Arc<Port> = me.domain.handles.get(handle(a[0]), Rights::WRITE)?;
    let (object, lease) = me.domain.handles.with(handle(a[1]), |h| {
        h.check(Rights::WAIT)?;
        Ok((h.object().clone(), h.lease().clone()))
    })?;
    port.watch(&object, lease.as_ref(), a[2], mask(a[3])?)?;
    Ok(0)
}

pub fn unwatch(a: &Arguments) -> Outcome {
    let me = caller();
    let port: Arc<Port> = me.domain.handles.get(handle(a[0]), Rights::WRITE)?;
    // Works with a revoked handle too: it only takes something away.
    let object = me
        .domain
        .handles
        .with(handle(a[1]), |h| Ok(h.object().clone()))?;
    port.unwatch(&object, a[2])?;
    Ok(0)
}

pub fn signal(a: &Arguments) -> Outcome {
    let (object, lease): (Object, _) = leased(&caller(), a[0], Rights::SIGNAL)?;
    let (clear, set) = (small(a[1])?, small(a[2])?);
    let (clearable, settable) = match object {
        Object::Event(_) => {
            let both = signals::USER_MASK | signals::SIGNALED;
            (both, both)
        }
        // The acknowledgement of a periodic timer: the next expiry is seen.
        Object::Timer(_) => (signals::USER_MASK | signals::SIGNALED, signals::USER_MASK),
        _ => (signals::USER_MASK, signals::USER_MASK),
    };
    if clear & !clearable != 0 || set & !settable != 0 {
        return Err(Error::Invalid.into());
    }
    let held = lease::hold(&lease)?;
    object.header().signals.assign(clear, set);
    drop(held);
    if set != 0 {
        object.header().signals.notify();
    }
    Ok(0)
}

pub fn create_port(_: &Arguments) -> Outcome {
    let me = caller();
    let port = Port::new(&me.domain.account)?;
    Ok(me.domain.grant(port, Rights::ALL, None)?.0.into())
}

pub fn queue(a: &Arguments) -> Outcome {
    let (port, lease): (Arc<Port>, _) = leased(&caller(), a[0], Rights::WRITE)?;
    let packet: Packet = usercopy::read(a[1])?;
    port.queue(packet, lease.as_ref())?;
    Ok(0)
}

pub fn wait_port(a: &Arguments) -> Outcome {
    /// Packets per call; more are delivered by the next one.
    const BATCH: usize = 64;
    let me = caller();
    let (port, lease) = me.domain.handles.with(handle(a[0]), |h| {
        let port = h.typed::<Arc<Port>>()?;
        h.check(Rights::READ)?;
        Ok((port, h.lease().clone()))
    })?;
    let count = (a[2] as usize).min(BATCH);
    if count == 0 {
        return Err(Error::Invalid.into());
    }
    // Checked before packets are taken; what can still fail afterwards is
    // memory that another thread unmaps in the same moment.
    usercopy::check(a[1], count * size_of::<Packet>())?;
    let mut packets = [Packet::default(); BATCH];
    let taken = port.wait(&mut packets[..count], a[3], lease.as_ref())?;
    for (index, packet) in packets[..taken].iter().enumerate() {
        if let Err(error) = usercopy::write(a[1] + (index * size_of::<Packet>()) as u64, packet) {
            port.give_back(&packets[index..taken]);
            return Err(error.into());
        }
    }
    Ok(taken as u64)
}

pub fn create_event(_: &Arguments) -> Outcome {
    Ok(caller()
        .domain
        .grant(Event::new()?, Rights::ALL, None)?
        .0
        .into())
}

pub fn create_timer(_: &Arguments) -> Outcome {
    let me = caller();
    let timer = Timer::new(&me.domain.account)?;
    Ok(me.domain.grant(timer, Rights::ALL, None)?.0.into())
}

pub fn set_timer(a: &Arguments) -> Outcome {
    let (timer, lease): (Arc<Timer>, _) = leased(&caller(), a[0], Rights::WRITE)?;
    let _held = lease::hold(&lease)?;
    timer.set(a[1], a[2])?;
    Ok(0)
}

pub fn cancel_timer(a: &Arguments) -> Outcome {
    let (timer, lease): (Arc<Timer>, _) = leased(&caller(), a[0], Rights::WRITE)?;
    let _held = lease::hold(&lease)?;
    timer.cancel();
    Ok(0)
}

pub fn wait_futex(a: &Arguments) -> Outcome {
    futex::wait(a[0], small(a[1])?, a[2])?;
    Ok(0)
}

pub fn wake_futex(a: &Arguments) -> Outcome {
    Ok(futex::wake(a[0], a[1].min(u32::MAX.into()) as u32)?)
}
