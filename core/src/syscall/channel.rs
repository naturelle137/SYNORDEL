//! Channels.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use synordel_abi::{CallArgs, Error, MESSAGE_MAX_HANDLES, RawHandle, ReadInfo, Result, Rights};

use super::{Arguments, Failure, Outcome, caller, handle, insert_pair};
use crate::arch::percpu::Pinned;
use crate::arch::usercopy;
use crate::object::Handle;
use crate::object::channel::{self, End, Message, ReadError};
use crate::sched::Current;

pub fn create(a: &Arguments) -> Outcome {
    let pair = channel::create()?.map(|end| Handle::new(end, Rights::ALL, None));
    insert_pair(&caller().domain, pair, a[0])
}

/// Handles named in a message, taken out of the sender's table.
struct Transfer {
    raws: [RawHandle; MESSAGE_MAX_HANDLES],
    count: usize,
}

impl Transfer {
    fn read(address: u64, count: u64) -> Result<Transfer> {
        if count > MESSAGE_MAX_HANDLES as u64 {
            return Err(Error::Invalid);
        }
        let mut raws = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
        for (index, raw) in raws[..count as usize].iter_mut().enumerate() {
            *raw = usercopy::read(address + 4 * index as u64)?;
        }
        Ok(Transfer {
            raws,
            count: count as usize,
        })
    }

    fn raws(&self) -> &[RawHandle] {
        &self.raws[..self.count]
    }
}

fn count_message(me: &Current) {
    me.domain.messages.fetch_add(1, Ordering::Relaxed);
    Pinned::new().cpu().messages.fetch_add(1, Ordering::Relaxed);
}

pub fn write(a: &Arguments) -> Outcome {
    let me = caller();
    let table = &me.domain.handles;
    let (end, lease) = table.with(handle(a[0]), |h| {
        let end = h.typed::<End>()?;
        h.check(Rights::WRITE)?;
        Ok((end, h.lease().clone()))
    })?;
    let mut message = Message::from_user(a[1], a[2] as usize, a[4] as usize, &me.domain.account)?;
    let transfer = Transfer::read(a[3], a[4])?;
    if transfer.count != 0 {
        message.handles = table.take(transfer.raws())?;
    }
    match end.write(message, lease.as_ref()) {
        Ok(()) => {
            if transfer.count != 0 {
                table.moved(transfer.raws());
            }
            count_message(&me);
            Ok(0)
        }
        Err((error, message)) => {
            table.restore(transfer.raws(), message.handles);
            Err(error.into())
        }
    }
}

/// Places for the parts of a message in ring 3 memory.
struct Destination {
    bytes: u64,
    handles: u64,
    info: u64,
}

/// Copies a message out. If that fails the message comes back complete.
fn deliver(
    me: &Current,
    mut message: Box<Message>,
    to: &Destination,
) -> core::result::Result<(), (Error, Box<Message>)> {
    let info = message.info();
    if let Err(error) = usercopy::copy_to_user(to.bytes, message.bytes()) {
        return Err((error, message));
    }
    let count = message.handles.len();
    let mut raws = [RawHandle::INVALID; MESSAGE_MAX_HANDLES];
    if let Err(error) = me
        .domain
        .handles
        .insert_all(&mut message.handles, &mut raws)
    {
        return Err((error, message));
    }
    let result = raws[..count]
        .iter()
        .enumerate()
        .try_for_each(|(index, raw)| usercopy::write(to.handles + 4 * index as u64, raw))
        .and_then(|()| write_info(to.info, &info));
    if let Err(error) = result {
        message.handles = raws[..count]
            .iter()
            .map(|raw| me.domain.handles.remove(*raw).ok())
            .collect::<Vec<_>>();
        return Err((error, message));
    }
    Ok(())
}

fn write_info(address: u64, info: &ReadInfo) -> Result<()> {
    if address == 0 {
        Ok(())
    } else {
        usercopy::write(address, info)
    }
}

fn too_small(address: u64, info: &ReadInfo) -> Failure {
    match write_info(address, info) {
        Ok(()) => Error::TooSmall.into(),
        Err(error) => error.into(),
    }
}

pub fn read(a: &Arguments) -> Outcome {
    let me = caller();
    let end: End = me.domain.handles.get(handle(a[0]), Rights::READ)?;
    let message = match end.read(a[2] as usize, a[4] as usize) {
        Ok(message) => message,
        Err(ReadError::TooSmall(info)) => return Err(too_small(a[5], &info)),
        Err(ReadError::Other(error)) => return Err(error.into()),
    };
    let to = Destination {
        bytes: a[1],
        handles: a[3],
        info: a[5],
    };
    deliver(&me, message, &to).map_err(|(error, message)| {
        end.unread(message);
        error
    })?;
    Ok(0)
}

pub fn call(a: &Arguments) -> Outcome {
    let me = caller();
    let table = &me.domain.handles;
    let (end, lease) = table.with(handle(a[0]), |h| {
        let end = h.typed::<End>()?;
        h.check(Rights::READ | Rights::WRITE)?;
        Ok((end, h.lease().clone()))
    })?;
    let arguments: CallArgs = usercopy::read(a[1])?;
    let mut message = Message::from_user(
        arguments.request as u64,
        arguments.request_len as usize,
        arguments.request_handle_count as usize,
        &me.domain.account,
    )?;
    let transfer = Transfer::read(
        arguments.request_handles as u64,
        arguments.request_handle_count.into(),
    )?;
    if transfer.count != 0 {
        message.handles = table.take(transfer.raws())?;
    }
    let answer = match end.call(message, a[2], lease.as_ref()) {
        Ok(result) => {
            if transfer.count != 0 {
                table.moved(transfer.raws());
            }
            count_message(&me);
            result?
        }
        Err((error, message)) => {
            table.restore(transfer.raws(), message.handles);
            return Err(error.into());
        }
    };
    let info = answer.info();
    if info.bytes > arguments.reply_capacity || info.handles > arguments.reply_handle_capacity {
        // Stays readable with a larger buffer.
        end.unread(answer);
        return Err(too_small(a[3], &info));
    }
    let to = Destination {
        bytes: arguments.reply as u64,
        handles: arguments.reply_handles as u64,
        info: a[3],
    };
    deliver(&me, answer, &to).map_err(|(error, message)| {
        end.unread(message);
        error
    })?;
    Ok(0)
}
