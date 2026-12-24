//! Interrupts and I/O ports, and the check of authorities.

use alloc::sync::Arc;

use synordel_abi::{Error, Result, Rights, authority};

use super::{Arguments, Outcome, caller, handle, leased, small};
use crate::arch::usercopy;
use crate::object::authority::Authority;
use crate::object::interrupt::Interrupt;
use crate::object::io_ports::IoPorts;
use crate::object::lease::{self, LeaseNode};
use crate::sched::Current;

/// Requires an authority with all of `bits`. What is created with it carries
/// its lease.
pub fn authority(
    me: &Current,
    argument: u64,
    bits: u32,
) -> Result<(Arc<Authority>, Option<Arc<LeaseNode>>)> {
    me.domain.handles.with(handle(argument), |h| {
        let source = h.typed::<Arc<Authority>>()?;
        h.check(Rights::NONE)?;
        if source.bits & bits != bits {
            return Err(Error::Denied);
        }
        Ok((source, h.lease().clone()))
    })
}

pub fn create_message_interrupt(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = authority(&me, a[0], authority::INTERRUPTS)?;
    let (interrupt, info) = Interrupt::new_message()?;
    // From here on dropping the handle frees the vector.
    let handle = crate::object::Handle::new(interrupt, Rights::ALL, lease);
    usercopy::write(a[1], &info)?;
    Ok(me.domain.handles.insert(handle)?.0.into())
}

pub fn create_line_interrupt(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = authority(&me, a[0], authority::INTERRUPTS)?;
    let interrupt = Interrupt::new_line(small(a[1])?, small(a[2])?)?;
    Ok(me.domain.grant(interrupt, Rights::ALL, lease)?.0.into())
}

pub fn acknowledge(a: &Arguments) -> Outcome {
    let (interrupt, lease): (Arc<Interrupt>, _) = leased(&caller(), a[0], Rights::WRITE)?;
    let held = lease::hold(&lease)?;
    let again = interrupt.acknowledge();
    drop(held);
    if again {
        interrupt.header.signals.notify();
    }
    Ok(0)
}

pub fn create_ports(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = authority(&me, a[0], authority::IO_PORTS)?;
    let ports = IoPorts::new(a[1], a[2])?;
    Ok(me.domain.grant(ports, Rights::ALL, lease)?.0.into())
}

pub fn read_port(a: &Arguments) -> Outcome {
    let (ports, lease): (Arc<IoPorts>, _) = leased(&caller(), a[0], Rights::READ)?;
    let _held = lease::hold(&lease)?;
    Ok(ports.read(a[1], a[2])?)
}

pub fn write_port(a: &Arguments) -> Outcome {
    let (ports, lease): (Arc<IoPorts>, _) = leased(&caller(), a[0], Rights::WRITE)?;
    let _held = lease::hold(&lease)?;
    ports.write(a[1], a[2], a[3])?;
    Ok(0)
}
