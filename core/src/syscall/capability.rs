//! Handles, leases, authorities.

use synordel_abi::{HandleInfo, Rights, authority};

use super::{Arguments, Outcome, caller, handle, insert_pair, small};
use crate::arch::usercopy;
use crate::object::Handle;
use crate::object::authority::Authority;
use crate::object::lease::{Lease, LeaseNode};
use synordel_abi::Error;

pub fn close(a: &Arguments) -> Outcome {
    let handle = caller().domain.handles.remove(handle(a[0]))?;
    drop(handle);
    Ok(0)
}

pub fn duplicate(a: &Arguments) -> Outcome {
    let me = caller();
    let rights = Rights(small(a[1])?);
    let copy = me.domain.handles.with(handle(a[0]), |h| {
        h.check(Rights::DUPLICATE)?;
        h.duplicate(rights)
    })?;
    Ok(me.domain.handles.insert(copy)?.0.into())
}

pub fn inspect(a: &Arguments) -> Outcome {
    let info = caller().domain.handles.with(handle(a[0]), |h| {
        h.check(Rights::NONE)?;
        Ok(HandleInfo {
            object_type: h.object().object_type() as u32,
            rights: h.rights().0,
            koid: h.object().header().koid,
            related_koid: h.object().related_koid(),
        })
    })?;
    usercopy::write(a[1], &info)?;
    Ok(0)
}

pub fn lease(a: &Arguments) -> Outcome {
    let me = caller();
    let rights = Rights(small(a[1])?);
    let (object, rights, parent) = me.domain.handles.with(handle(a[0]), |h| {
        h.check(Rights::DUPLICATE)?;
        Ok((h.object().clone(), h.reduced(rights)?, h.lease().clone()))
    })?;
    let node = LeaseNode::new(parent, &me.domain.account)?;
    let lease = Lease::new(node.clone())?;
    let derived = Handle::new(object, rights, Some(node));
    insert_pair(
        &me.domain,
        [derived, Handle::new(lease, Rights::ALL, None)],
        a[2],
    )
}

pub fn revoke(a: &Arguments) -> Outcome {
    let lease = caller()
        .domain
        .handles
        .get::<alloc::sync::Arc<Lease>>(handle(a[0]), Rights::MANAGE)?;
    lease.revoke();
    Ok(0)
}

pub fn restrict(a: &Arguments) -> Outcome {
    let me = caller();
    let mask = small(a[1])?;
    let (source, rights, lease) = me.domain.handles.with(handle(a[0]), |h| {
        let source = h.typed::<alloc::sync::Arc<Authority>>()?;
        h.check(Rights::DUPLICATE)?;
        Ok((source, h.rights(), h.lease().clone()))
    })?;
    if mask & !authority::ALL != 0 {
        return Err(Error::Invalid.into());
    }
    let restricted = Authority::new(source.bits & mask)?;
    Ok(me.domain.grant(restricted, rights, lease)?.0.into())
}
