//! Domains and threads.

use alloc::sync::Arc;
use core::sync::atomic::Ordering;

use synordel_abi::{
    DomainOptions, Error, Profile, Result, Rights, USER_BASE, USER_END, authority, domain_flags,
    domain_state,
};

use super::{Arguments, Outcome, caller, end_domain, handle, read_name};
use crate::arch::cpu::{self, msr};
use crate::arch::percpu::ONLINE;
use crate::arch::usercopy;
use crate::object::authority::Authority;
use crate::object::domain::Domain;
use crate::object::{Handle, Object};
use crate::sched::budget::Effective;
use crate::sched::{self, Entry, Thread};

pub fn create(a: &Arguments) -> Outcome {
    let me = caller();
    let (_, lease) = super::device::authority(&me, a[0], authority::DOMAINS)?;
    let name = read_name(a[1], a[2])?;
    let options: DomainOptions = if a[3] == 0 {
        DomainOptions::default()
    } else {
        usercopy::read(a[3])?
    };
    if options.flags & !domain_flags::BACKGROUND != 0 {
        return Err(Error::Invalid.into());
    }
    let ceiling =
        Effective::ceiling(options.flags & domain_flags::BACKGROUND != 0).min(me.domain.ceiling);
    let domain = Domain::new(name, options.memory_limit, options.handle_limit, ceiling)?;
    Ok(me.domain.grant(domain, Rights::ALL, lease)?.0.into())
}

/// Checks where a thread enters ring 3. It starts like a called function: the
/// stack pointer is 8 below the aligned top, so that compiled code finds the
/// alignment it expects.
fn entry(address: u64, stack_top: u64, arguments: [u64; 2]) -> Result<Entry> {
    let valid = (USER_BASE..USER_END).contains(&address)
        && stack_top > USER_BASE
        && stack_top <= USER_END
        && stack_top.is_multiple_of(16);
    if !valid {
        return Err(Error::Invalid);
    }
    Ok(Entry {
        address,
        stack: stack_top - 8,
        arguments,
    })
}

pub fn start(a: &Arguments) -> Outcome {
    let me = caller();
    let table = &me.domain.handles;
    let domain: Arc<Domain> = table.get(handle(a[0]), Rights::MANAGE)?;
    let thread: Arc<Thread> = table.get(handle(a[1]), Rights::MANAGE)?;
    let entry = entry(a[2], a[3], [0, a[5]])?;
    if a[4] == 0 {
        domain
            .start(&thread, entry, None)
            .map_err(|(error, _)| error)?;
        return Ok(0);
    }
    let raws = [handle(a[4])];
    let mut taken = table.take(&raws)?;
    let channel: Option<Handle> = taken.pop().flatten();
    let result = match &channel {
        Some(h) if matches!(h.object(), Object::Channel(_)) => {
            domain.start(&thread, entry, channel)
        }
        _ => Err((Error::WrongType, channel)),
    };
    match result {
        Ok(()) => {
            table.moved(&raws);
            Ok(0)
        }
        Err((error, channel)) => {
            taken.push(channel);
            table.restore(&raws, taken);
            Err(error.into())
        }
    }
}

pub fn kill(a: &Arguments) -> Outcome {
    let domain: Arc<Domain> = caller().domain.handles.get(handle(a[0]), Rights::MANAGE)?;
    domain.terminate(domain_state::KILLED, a[1] as i32);
    Ok(0)
}

pub fn exit(a: &Arguments) -> Outcome {
    end_domain(a[0] as i32);
    Ok(0)
}

pub fn create_thread(a: &Arguments) -> Outcome {
    let me = caller();
    let (domain, lease) = me.domain.handles.with(handle(a[0]), |h| {
        let domain = h.typed::<Arc<Domain>>()?;
        h.check(Rights::MANAGE)?;
        Ok((domain, h.lease().clone()))
    })?;
    let name = read_name(a[1], a[2])?;
    if domain.has_ended() {
        return Err(Error::BadState.into());
    }
    let thread = Thread::new_user(name, &domain)?;
    Ok(me.domain.grant(thread, Rights::ALL, lease)?.0.into())
}

pub fn start_thread(a: &Arguments) -> Outcome {
    let thread: Arc<Thread> = caller().domain.handles.get(handle(a[0]), Rights::MANAGE)?;
    let entry = entry(a[1], a[2], [a[3], a[4]])?;
    thread.domain.start_thread(&thread, entry)?;
    Ok(0)
}

pub fn exit_thread(_: &Arguments) -> Outcome {
    sched::exit()
}

pub fn set_profile(a: &Arguments) -> Outcome {
    let me = caller();
    let thread: Arc<Thread> = me.domain.handles.get(handle(a[0]), Rights::MANAGE)?;
    let privileged = if a[1] == 0 {
        false
    } else {
        let source: Arc<Authority> = me.domain.handles.get(handle(a[1]), Rights::NONE)?;
        source.bits & authority::SCHEDULING != 0
    };
    let profile: Profile = usercopy::read(a[2])?;
    if profile.affinity != 0 && profile.affinity & ONLINE.load(Ordering::Relaxed) == 0 {
        return Err(Error::Invalid.into());
    }
    let ceiling = me.domain.ceiling.min(thread.domain.ceiling);
    let effective = Effective::from_profile(&profile, privileged, ceiling)?;
    thread.set_profile(effective, profile.affinity);
    Ok(0)
}

pub fn yield_now(_: &Arguments) -> Outcome {
    sched::yield_now();
    Ok(0)
}

pub fn thread_self(_: &Arguments) -> Outcome {
    let me = caller();
    Ok(me.domain.grant((*me).clone(), Rights::ALL, None)?.0.into())
}

pub fn domain_self(_: &Arguments) -> Outcome {
    let me = caller();
    Ok(me
        .domain
        .grant(me.domain.clone(), Rights::ALL, None)?
        .0
        .into())
}

pub fn set_tls(a: &Arguments) -> Outcome {
    if a[0] >= USER_END {
        return Err(Error::Invalid.into());
    }
    // In this order: a switch in between loads the new value as well.
    caller().fs_base.store(a[0], Ordering::Relaxed);
    // SAFETY: a ring 3 address; the kernel does not use FS.
    unsafe { cpu::wrmsr(msr::FS_BASE, a[0]) };
    Ok(0)
}
