//! Handles, leases, channels, ports.

use alloc::sync::Arc;
use alloc::vec::Vec;

use synordel_abi::{
    CHANNEL_QUEUE_LIMIT, Error, FOREVER, Packet, PacketKind, RawHandle, Rights, signals,
};

use super::{Done, NORMAL, Outcome, check, kernel_account, ok, spawn};
use crate::mm::PAGE;
use crate::mm::aspace::{Access, AddressSpace, Placement, Protection};
use crate::mm::memory::{Account, Memory};
use crate::object::channel::{self, End, Message, ReadError};
use crate::object::event::Event;
use crate::object::lease::{Lease, LeaseNode};
use crate::object::port::Port;
use crate::object::table::HandleTable;
use crate::object::{Handle, Object};
use crate::sched;

fn event() -> Handle {
    Handle::new(Event::new().expect("memory"), Rights::ALL, None)
}

pub fn handles() -> Outcome {
    let table = HandleTable::new(100);
    let first = ok!(table.insert(event()));
    check!(table.get::<Arc<Event>>(first, Rights::SIGNAL).is_ok());
    check!(table.get::<Arc<Port>>(first, Rights::NONE).err() == Some(Error::WrongType));
    let weak = ok!(table.with(first, |h| h.duplicate(Rights::WAIT)));
    let weak = ok!(table.insert(weak));
    check!(table.get::<Arc<Event>>(weak, Rights::SIGNAL).err() == Some(Error::Denied));
    check!(table.with(weak, |h| h.duplicate(Rights::SIGNAL)).err() == Some(Error::Denied));
    check!(table.with(weak, |h| h.duplicate(Rights(1 << 20))).err() == Some(Error::Invalid));
    ok!(table.remove(first));
    check!(table.remove(first).err() == Some(Error::BadHandle));
    check!(
        table
            .get::<Object>(RawHandle::INVALID, Rights::NONE)
            .is_err()
    );

    // A reused place has another value; the limit holds.
    let mut seen = Vec::new();
    for _ in 0..1000 {
        let raw = ok!(table.insert(event()));
        check!(raw.is_valid() && !seen.contains(&raw));
        seen.push(raw);
        ok!(table.remove(raw));
    }
    let mut held = Vec::new();
    while let Ok(raw) = table.insert(event()) {
        held.push(raw);
    }
    check!(held.len() == 99);
    check!(table.insert(event()).err() == Some(Error::Full));

    // Transfers take all or nothing and keep the values on failure.
    let raws = [held[0], held[1], held[0]];
    check!(table.take(&raws).err() == Some(Error::BadHandle));
    check!(table.with(held[0], |_| Ok(())).is_ok());
    let taken = ok!(table.take(&raws[..2]));
    check!(table.with(held[0], |_| Ok(())).err() == Some(Error::BadHandle));
    table.restore(&raws[..2], taken);
    check!(table.with(held[0], |_| Ok(())).is_ok());
    let taken = ok!(table.take(&raws[..2]));
    table.moved(&raws[..2]);
    drop(taken);
    check!(table.len() == 98);
    check!(table.take(&[weak]).err() == Some(Error::Denied));
    table.close();
    check!(table.insert(event()).err() == Some(Error::BadState));
    Ok(())
}

pub fn lease() -> Outcome {
    let account = Arc::new(Account::new(0));
    let space = ok!(AddressSpace::new(account.clone()));
    let memory = ok!(Memory::new(4 * PAGE, true, &account));
    let root = ok!(LeaseNode::new(None, kernel_account()));
    let child = ok!(LeaseNode::new(Some(root.clone()), kernel_account()));
    let sibling = ok!(LeaseNode::new(Some(root.clone()), kernel_account()));
    let leaf = ok!(LeaseNode::new(Some(child.clone()), kernel_account()));
    let handle =
        |node: &Arc<LeaseNode>| Handle::new(memory.clone(), Rights::ALL, Some(node.clone()));
    let deep = handle(&leaf);
    let other = handle(&sibling);

    let read = Protection {
        read: true,
        write: false,
        execute: false,
    };
    let map = |handle: &Handle| {
        space.map(
            memory.clone(),
            0,
            4 * PAGE,
            Placement {
                address: 0,
                fixed: false,
            },
            read,
            read,
            handle.lease().clone(),
        )
    };
    let through_leaf = ok!(map(&deep));
    let through_sibling = ok!(map(&other));
    ok!(space.unmap(through_leaf + PAGE, PAGE));

    // Waits and watches through the lease end with it.
    let port = ok!(Port::new(kernel_account()));
    let watched = Handle::new(ok!(Event::new()), Rights::ALL, Some(leaf.clone()));
    let _port_handle = Handle::new(port.clone(), Rights::ALL, None);
    ok!(port.watch(
        watched.object(),
        watched.lease().as_ref(),
        7,
        signals::SIGNALED
    ));

    let control = ok!(Lease::new(child.clone()));
    control.revoke();
    check!(control.header.signals.bits() & signals::REVOKED != 0);
    check!(deep.check(Rights::READ) == Err(Error::Revoked));
    check!(other.check(Rights::READ).is_ok());
    check!(space.fault(through_leaf, Access::Read).is_err());
    check!(space.fault(through_leaf + 2 * PAGE, Access::Read).is_err());
    ok!(space.fault(through_sibling, Access::Read));
    check!(map(&deep) == Err(Error::Revoked));
    check!(LeaseNode::new(Some(leaf.clone()), kernel_account()).err() == Some(Error::Revoked));
    let mut packets = [Packet::default(); 2];
    check!(ok!(port.wait(&mut packets, 0, None)) == 1);
    check!(packets[0].key == 7 && packets[0].signals == signals::REVOKED);

    // Derivation is bounded.
    let mut node = ok!(LeaseNode::new(None, kernel_account()));
    let mut depth = 1;
    while let Ok(next) = LeaseNode::new(Some(node.clone()), kernel_account()) {
        node = next;
        depth += 1;
    }
    check!(depth == 32);
    space.close();
    Ok(())
}

/// Somebody revokes a part of a lease and does not get on. Whoever revokes
/// the whole lease must not believe that this part is done.
pub fn overlapping_revocations() -> Outcome {
    struct Shared {
        leases: [Arc<Lease>; 2],
        done: [Done; 2],
    }
    let account = Arc::new(Account::new(0));
    let memory = ok!(Memory::new(PAGE, true, &account));
    let whole = ok!(LeaseNode::new(None, kernel_account()));
    let part = ok!(LeaseNode::new(Some(whole.clone()), kernel_account()));
    let spaces = [
        ok!(AddressSpace::new(account.clone())),
        ok!(AddressSpace::new(account.clone())),
    ];
    let read = Protection {
        read: true,
        ..Protection::default()
    };
    let mut mapped = [0; 2];
    for (space, address) in spaces.iter().zip(&mut mapped) {
        let anywhere = Placement {
            address: 0,
            fixed: false,
        };
        let lease = Some(part.clone());
        *address = ok!(space.map(memory.clone(), 0, PAGE, anywhere, read, read, lease));
    }
    let shared = Shared {
        leases: [ok!(Lease::new(part)), ok!(Lease::new(whole))],
        done: Default::default(),
    };
    let early = {
        // Both have to wait for the address spaces.
        let _held = (spaces[0].hold(), spaces[1].hold());
        spawn(
            |shared: &Shared| {
                shared.leases[0].revoke();
                shared.done[0].mark();
            },
            &shared,
            NORMAL,
            0,
        )?;
        sched::sleep(20_000_000);
        spawn(
            |shared: &Shared| {
                shared.leases[1].revoke();
                shared.done[1].mark();
            },
            &shared,
            NORMAL,
            0,
        )?;
        sched::sleep(20_000_000);
        shared.done[1].count() != 0
    };
    shared.done[1].wait(1)?;
    for (space, address) in spaces.iter().zip(mapped) {
        check!(space.fault(address, Access::Read) == Err(Error::Fault));
    }
    shared.done[0].wait(1)?;
    check!(!early);
    spaces.iter().for_each(|space| space.close());
    Ok(())
}

fn pair() -> Result<[Handle; 2], &'static str> {
    Ok(ok!(channel::create()).map(|end| Handle::new(end, Rights::ALL, None)))
}

fn end(handle: &Handle) -> End {
    handle.typed().expect("a channel")
}

fn send(from: &Handle, bytes: &[u8], handles: Vec<Option<Handle>>) -> Result<(), Error> {
    end(from)
        .write(Message::from_kernel(bytes, handles)?, None)
        .map_err(|(error, _)| error)
}

pub fn channel() -> Outcome {
    let [a, b] = pair()?;
    let bits = |h: &Handle| h.object().header().signals.bits();
    check!(bits(&a) == signals::WRITABLE);
    check!(matches!(
        end(&a).read(100, 16),
        Err(ReadError::Other(Error::Empty))
    ));
    ok!(send(&a, b"first", Vec::new()));
    let large = alloc::vec![7u8; 60_000];
    ok!(send(&a, &large, Vec::from([Some(event())])));
    check!(bits(&b) & signals::READABLE != 0);
    check!(ok!(end(&b).read(100, 16).map_err(|_| ())).bytes() == b"first");
    let Err(ReadError::TooSmall(info)) = end(&b).read(100, 16) else {
        return Err("message fits into nothing");
    };
    check!(info.bytes == 60_000 && info.handles == 1);
    check!(matches!(
        end(&b).read(60_000, 0),
        Err(ReadError::TooSmall(_))
    ));
    let message = ok!(end(&b).read(60_000, 1).map_err(|_| ()));
    check!(message.bytes() == &large[..] && message.handles.len() == 1);
    check!(bits(&b) & signals::READABLE == 0);
    end(&b).unread(message);
    check!(bits(&b) & signals::READABLE != 0);
    drop(end(&b).read(60_000, 1).map_err(|_| "message lost")?);

    for index in 0..CHANNEL_QUEUE_LIMIT {
        ok!(send(&b, &index.to_le_bytes(), Vec::new()));
    }
    check!(send(&b, b"x", Vec::new()) == Err(Error::Full));
    check!(bits(&b) & signals::WRITABLE == 0);
    for index in 0..CHANNEL_QUEUE_LIMIT {
        let message = ok!(end(&a).read(8, 0).map_err(|_| ()));
        check!(message.bytes() == index.to_le_bytes());
    }
    check!(bits(&b) & signals::WRITABLE != 0);

    // What was sent before the end stays readable.
    ok!(send(&b, b"last", Vec::new()));
    drop(b);
    check!(bits(&a) == signals::READABLE | signals::PEER_CLOSED);
    check!(send(&a, b"x", Vec::new()) == Err(Error::PeerClosed));
    check!(ok!(end(&a).read(8, 0).map_err(|_| ())).bytes() == b"last");
    check!(matches!(
        end(&a).read(8, 0),
        Err(ReadError::Other(Error::PeerClosed))
    ));
    Ok(())
}

/// Channel ends that would hold themselves are refused, directly and over
/// others; the harness checks that nothing leaks.
pub fn cycle() -> Outcome {
    let [a0, a1] = pair()?;
    let copy = |h: &Handle| h.duplicate(Rights::SAME).map(Some);
    check!(send(&a0, b"", Vec::from([ok!(copy(&a1))])) == Err(Error::Invalid));
    // Sending our own end to the peer is fine: nobody holds itself.
    ok!(send(&a0, b"", Vec::from([ok!(copy(&a0))])));
    let [b0, b1] = pair()?;
    let [c0, c1] = pair()?;
    ok!(send(&a0, b"", Vec::from([ok!(copy(&b1))])));
    ok!(send(&b0, b"", Vec::from([ok!(copy(&c1))])));
    // c1 → a1 → b1 → c1.
    check!(send(&c0, b"", Vec::from([ok!(copy(&a1))])) == Err(Error::Invalid));
    drop(end(&b1).read(0, 1).map_err(|_| "message lost")?);
    ok!(send(&c0, b"", Vec::from([ok!(copy(&a1))])));
    Ok(())
}

/// A message comes back into the queue it was read from; meanwhile this end
/// has moved into a channel of the message.
pub fn cycle_by_return() -> Outcome {
    let [a0, a1] = pair()?;
    let [b0, b1] = pair()?;
    ok!(send(&a0, b"", Vec::from([Some(b1)])));
    let message = end(&a1).read(0, 1).map_err(|_| "message lost")?;
    ok!(send(
        &b0,
        b"",
        Vec::from([ok!(a1.duplicate(Rights::SAME).map(Some))])
    ));
    end(&a1).unread(message);
    check!(matches!(
        end(&a1).read(0, 1),
        Err(ReadError::Other(Error::Empty))
    ));
    // Without the message nobody has the other end, and what it held is gone.
    check!(b0.object().header().signals.bits() & signals::PEER_CLOSED != 0);
    Ok(())
}

/// The search for a cycle ends after a limited time, during which nobody else
/// moves channel ends.
pub fn cycle_limit() -> Outcome {
    let [near, far] = pair()?;
    let load = |count: usize| -> Outcome {
        for _ in 0..count {
            let [_, sent] = pair()?;
            ok!(send(&near, b"", Vec::from([Some(sent)])));
        }
        Ok(())
    };
    let [there, _here] = pair()?;
    let pass = |far: &Handle| -> Result<(), Error> {
        send(&there, b"", Vec::from([Some(far.duplicate(Rights::SAME)?)]))
    };
    load(600)?;
    let mut best = u64::MAX;
    for _ in 0..100 {
        let start = crate::arch::time::now();
        ok!(pass(&far));
        best = best.min(crate::arch::time::now() - start);
    }
    crate::log!("bench cycle-check-600-messages {best} ns");
    load(100)?;
    check!(pass(&far) == Err(Error::Full));
    Ok(())
}

/// Dropping a long chain of channels queued in channels must not recurse.
pub fn nesting() -> Outcome {
    let [mut near, outer] = pair()?;
    for _ in 0..5000 {
        let [next, far] = pair()?;
        ok!(send(&near, b"", Vec::from([Some(far)])));
        near = next;
    }
    drop(outer);
    check!(near.object().header().signals.bits() & signals::PEER_CLOSED != 0);
    Ok(())
}

pub fn port() -> Outcome {
    let port = ok!(Port::new(kernel_account()));
    let owner = Handle::new(port.clone(), Rights::ALL, None);
    let mut out = [Packet::default(); 8];
    check!(port.wait(&mut out, 0, None) == Err(Error::TimedOut));
    let [a, b] = pair()?;
    ok!(port.watch(
        a.object(),
        None,
        1,
        signals::READABLE | signals::PEER_CLOSED
    ));
    check!(port.watch(a.object(), None, 1, signals::READABLE) == Err(Error::Exists));
    ok!(port.queue(
        Packet {
            key: 9,
            data: [1, 2],
            ..Packet::default()
        },
        None
    ));
    ok!(send(&b, b"x", Vec::new()));
    check!(ok!(port.wait(&mut out, 0, None)) == 2);
    check!(out[0].key == 9 && out[0].kind == PacketKind::User as u32 && out[0].data == [1, 2]);
    check!(out[1].key == 1 && out[1].signals & signals::READABLE != 0);
    // One-shot, and at once if the signal is set already.
    check!(port.wait(&mut out, 0, None) == Err(Error::TimedOut));
    ok!(port.watch(a.object(), None, 1, signals::READABLE));
    check!(ok!(port.wait(&mut out, 0, None)) == 1);
    // Unwatch removes both the watch and the packet.
    ok!(port.watch(a.object(), None, 2, signals::READABLE));
    ok!(port.unwatch(a.object(), 2));
    check!(port.unwatch(a.object(), 2) == Err(Error::NotFound));
    ok!(port.watch(a.object(), None, 3, signals::PEER_CLOSED));
    ok!(port.unwatch(a.object(), 3));
    drop(b);
    check!(port.wait(&mut out, 0, None) == Err(Error::TimedOut));
    // The object goes before it signals: no packet, no leak.
    let gone = event();
    ok!(port.watch(gone.object(), None, 4, signals::SIGNALED));
    drop(gone);
    check!(port.wait(&mut out, 0, None) == Err(Error::TimedOut));
    // The port goes before the object.
    let kept = event();
    ok!(port.watch(kept.object(), None, 5, signals::SIGNALED));
    drop(owner);
    kept.object().header().signals.update(0, signals::SIGNALED);
    check!(port.wait(&mut out, 0, None) == Err(Error::Cancelled));
    Ok(())
}

/// Watches and packets are paid for by who created the port, once: the same
/// watch again costs nothing.
pub fn port_budget() -> Outcome {
    let account = Arc::new(Account::new(8 * PAGE));
    let port = ok!(Port::new(&account));
    let owner = Handle::new(port.clone(), Rights::ALL, None);
    let watched = event();
    let watch = |key| port.watch(watched.object(), None, key, signals::SIGNALED);
    let mut count = 0;
    let error = loop {
        match watch(count) {
            Ok(()) => count += 1,
            Err(error) => break error,
        }
    };
    check!(error == Error::NoMemory && count > 10 && count < 1000);
    let mut queued = 0;
    while port.queue(Packet::default(), None).is_ok() {
        queued += 1;
    }
    check!(queued < 8);
    let used = account.used();
    ok!(port.unwatch(watched.object(), 0));
    ok!(port.queue(Packet::default(), None));
    let mut out = [Packet::default(); 8];
    check!(ok!(port.wait(&mut out, 0, None)) == queued + 1);
    ok!(watch(0));
    check!(account.used() == used);
    drop((owner, port));
    check!(account.used() == 0);
    Ok(())
}

pub fn call() -> Outcome {
    struct Shared {
        server: Handle,
        done: Done,
    }
    let [client, server] = pair()?;
    let shared = Shared {
        server,
        done: Done::default(),
    };
    spawn(
        |shared: &Shared| {
            let port = Port::new(kernel_account()).expect("memory");
            let _owner = Handle::new(port.clone(), Rights::ALL, None);
            let mut out = [Packet::default()];
            loop {
                let mask = signals::READABLE | signals::PEER_CLOSED;
                port.watch(shared.server.object(), None, 0, mask)
                    .expect("watch");
                port.wait(&mut out, FOREVER, None).expect("packet");
                match end(&shared.server).read(64, 0) {
                    Ok(message) => {
                        let mut bytes = [0; 8];
                        bytes.copy_from_slice(message.bytes());
                        bytes[4..].reverse();
                        send(&shared.server, &bytes, Vec::new()).expect("answer");
                    }
                    Err(ReadError::Other(Error::PeerClosed)) => break,
                    Err(_) => {}
                }
            }
            shared.done.mark();
        },
        &shared,
        NORMAL,
        0,
    )?;
    for transaction in 0..2000u32 {
        let mut request = [1, 2, 3, 4, 5, 6, 7, 8];
        request[..4].copy_from_slice(&transaction.to_le_bytes());
        let message = ok!(Message::from_kernel(&request, Vec::new()));
        let answer = ok!(ok!(end(&client).call(message, FOREVER, None)));
        check!(answer.bytes()[..4] == transaction.to_le_bytes());
        check!(answer.bytes()[4..] == [8, 7, 6, 5]);
    }
    let short = ok!(Message::from_kernel(b"abc", Vec::new()));
    check!(matches!(
        end(&client).call(short, 0, None),
        Err((Error::Invalid, _))
    ));
    drop(client);
    shared.done.wait(1)?;

    // Our own end is closed between the lookup of the handle and the call.
    let [client, _server] = pair()?;
    let late = end(&client);
    drop(client);
    let message = ok!(Message::from_kernel(&[0; 4], Vec::new()));
    let deadline = crate::arch::time::now() + 20_000_000;
    check!(matches!(
        late.call(message, deadline, None),
        Err((Error::Cancelled, _))
    ));

    // Nobody answers: timeout, and the end of the peer.
    let [client, server] = pair()?;
    let deadline = crate::arch::time::now() + 2_000_000;
    let message = ok!(Message::from_kernel(&[0; 4], Vec::new()));
    let result = ok!(end(&client).call(message, deadline, None));
    check!(result.err() == Some(Error::TimedOut));
    check!(crate::arch::time::now() >= deadline);
    let closing = Shared {
        server,
        done: Done::default(),
    };
    let slot = crate::sync::SpinLock::new(Some(closing.server));
    spawn(
        |slot: &crate::sync::SpinLock<Option<Handle>>| {
            sched::sleep(2_000_000);
            let server = slot.lock().take();
            drop(server);
        },
        &slot,
        NORMAL,
        0,
    )?;
    let message = ok!(Message::from_kernel(&[0; 4], Vec::new()));
    // On a busy host the other end may be closed before the call begins.
    let result = match end(&client).call(message, FOREVER, None) {
        Ok(answer) => answer.err(),
        Err((error, _)) => Some(error),
    };
    check!(result == Some(Error::PeerClosed));
    Ok(())
}

/// Every node of a chain of leases is paid for, also when only its end has a
/// handle left, and everything comes back when that goes.
pub fn lease_budget() -> Outcome {
    let account = Arc::new(Account::new(2 * PAGE));
    let mut node = ok!(LeaseNode::new(None, &account));
    let cost = account.used();
    check!(cost >= 128);
    for links in 2..=8 {
        node = ok!(LeaseNode::new(Some(node), &account));
        check!(account.used() == links * cost);
    }
    // Siblings until the budget is gone.
    let mut siblings = Vec::new();
    let error = loop {
        match LeaseNode::new(Some(node.clone()), &account) {
            Ok(sibling) => siblings.push(sibling),
            Err(error) => break error,
        }
        check!(siblings.len() < 1000);
    };
    check!(error == Error::NoMemory);
    drop(siblings);
    check!(account.used() == 8 * cost);
    drop(node);
    check!(account.used() == 0);
    Ok(())
}

/// Lists that were long give their room back once they have emptied.
pub fn emptied_lists() -> Outcome {
    // Observers of one object.
    let object = event();
    let port = ok!(Port::new(kernel_account()));
    let _owner = Handle::new(port.clone(), Rights::ALL, None);
    for key in 0..1000 {
        ok!(port.watch(object.object(), None, key, signals::SIGNALED));
    }
    let signals = &object.object().header().signals;
    check!(signals.capacity() >= 1000);
    for key in 0..1000 {
        ok!(port.unwatch(object.object(), key));
    }
    check!(signals.capacity() <= 64);
    // Messages of a channel.
    let [near, far] = pair()?;
    for _ in 0..CHANNEL_QUEUE_LIMIT {
        ok!(send(&near, b"x", Vec::new()));
    }
    let far = end(&far);
    check!(far.capacity().0 >= CHANNEL_QUEUE_LIMIT);
    for _ in 0..CHANNEL_QUEUE_LIMIT {
        check!(far.read(8, 0).is_ok());
    }
    check!(far.capacity().0 <= 64);
    Ok(())
}

/// What a capability is used for under its lease happens before the end of
/// the revocation or not at all.
pub fn revoked_operations() -> Outcome {
    let node = ok!(LeaseNode::new(None, kernel_account()));
    let control = ok!(Lease::new(node.clone()));
    let port = ok!(Port::new(kernel_account()));
    let _owner = Handle::new(port.clone(), Rights::ALL, None);
    let [near, far] = pair()?;
    ok!(port.queue(Packet::default(), Some(&node)));
    let message = ok!(Message::from_kernel(b"x", Vec::new()));
    ok!(end(&near).write(message, Some(&node)).map_err(|_| ()));
    check!(node.while_valid(|| Ok(1)) == Ok(1));
    control.revoke();
    check!(node.while_valid(|| Ok(1)) == Err(Error::Revoked));
    check!(port.queue(Packet::default(), Some(&node)) == Err(Error::Revoked));
    let message = ok!(Message::from_kernel(b"x", Vec::new()));
    let refused = end(&near).write(message, Some(&node));
    check!(matches!(refused, Err((Error::Revoked, _))));
    let far = end(&far);
    check!(far.read(8, 0).is_ok());
    check!(far.read(8, 0).is_err());
    let mut out = [Packet::default(); 4];
    check!(ok!(port.wait(&mut out, 0, None)) == 1);
    Ok(())
}
