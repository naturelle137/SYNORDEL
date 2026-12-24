//! Channels, ports, timers, futexes.

use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use synordel_abi::*;

use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

const READABLE: u64 = signals::READABLE as u64;
const WRITABLE: u64 = signals::WRITABLE as u64;
const PEER_CLOSED: u64 = signals::PEER_CLOSED as u64;
const SIGNALED: u64 = signals::SIGNALED as u64;

pub fn messages(env: &Env) -> Outcome {
    let [a, b] = ok!(channel());
    check!(ok!(info(a)).related_koid == ok!(info(b)).koid);
    let mut buffer = [0u8; 64];
    check!(receive(a, &mut buffer) == Err(Error::Empty));
    check!(ok!(object_wait(a, WRITABLE | READABLE, 0)) == WRITABLE);
    for index in 0..10u8 {
        ok!(send(a, &[index; 20], &[]));
    }
    check!(ok!(object_wait(b, READABLE, 0)) & READABLE != 0);
    for index in 0..10u8 {
        check!(ok!(receive(b, &mut buffer)) == (20, 0));
        check!(buffer[..20] == [index; 20]);
    }
    // Empty messages are messages.
    ok!(send(b, &[], &[]));
    check!(ok!(receive(a, &mut buffer)) == (0, 0));

    // The largest message, and one byte more.
    let mut large = ok!(Mapped::new(env, 2 * MESSAGE_MAX_BYTES as u64));
    large.bytes()[MESSAGE_MAX_BYTES - 1] = 5;
    let limit = MESSAGE_MAX_BYTES as u64;
    check!(channel_write(a, large.address, limit + 1, 0, 0) == Err(Error::Invalid));
    ok!(channel_write(a, large.address, limit, 0, 0));
    let mut sizes = ReadInfo::default();
    check!(
        channel_read(b, at_mut(&mut buffer), 64, 0, 0, at_mut(&mut sizes)) == Err(Error::TooSmall)
    );
    check!(sizes.bytes as usize == MESSAGE_MAX_BYTES && sizes.handles == 0);
    ok!(channel_read(b, large.address + limit, limit, 0, 0, 0));
    check!(large.bytes()[2 * MESSAGE_MAX_BYTES - 1] == 5);

    // The queue is bounded and gets writable again.
    let mut count = 0;
    while send(a, &[1], &[]).is_ok() {
        count += 1;
    }
    check!(count == CHANNEL_QUEUE_LIMIT);
    check!(send(a, &[1], &[]) == Err(Error::Full));
    check!(object_wait(a, WRITABLE, 0) == Err(Error::TimedOut));
    ok!(receive(b, &mut buffer));
    ok!(object_wait(a, WRITABLE, 0));

    let mute = ok!(handle_duplicate(a, Rights::READ.0.into()));
    check!(send(mute, &[1], &[]) == Err(Error::Denied));
    let deaf = ok!(handle_duplicate(a, Rights::WRITE.0.into()));
    check!(receive(deaf, &mut buffer) == Err(Error::Denied));
    ok!(handle_close(mute));
    ok!(handle_close(deaf));

    // A copy keeps the end open; the last one closes it.
    let copy = ok!(handle_duplicate(a, SAME));
    ok!(handle_close(a));
    check!(object_wait(b, PEER_CLOSED, 0) == Err(Error::TimedOut));
    ok!(handle_close(copy));
    ok!(object_wait(b, PEER_CLOSED, 0));
    check!(send(b, &[1], &[]) == Err(Error::PeerClosed));
    let mut left = 0;
    while receive(b, &mut buffer).is_ok() {
        left += 1;
    }
    check!(left == CHANNEL_QUEUE_LIMIT - 1);
    check!(receive(b, &mut buffer) == Err(Error::PeerClosed));
    ok!(handle_close(b));
    Ok(())
}

pub fn transfers(env: &Env) -> Outcome {
    let [a, b] = ok!(channel());
    let events: [u64; MESSAGE_MAX_HANDLES] = {
        let mut events = [0; MESSAGE_MAX_HANDLES];
        for event in &mut events {
            *event = ok!(event_create());
        }
        events
    };
    let koid = ok!(info(events[3])).koid;
    let before = env.handles();
    ok!(send(a, b"all", &events));
    check!(env.handles() == before - 16);
    check!(info(events[3]).err() == Some(Error::BadHandle));
    let mut raws = [RawHandle::INVALID; 16];
    let mut bytes = [0u8; 8];
    let mut sizes = ReadInfo::default();
    let result = channel_read(
        b,
        at_mut(&mut bytes),
        8,
        at_mut(&mut raws),
        15,
        at_mut(&mut sizes),
    );
    check!(result == Err(Error::TooSmall) && sizes.handles == 16);
    ok!(channel_read(
        b,
        at_mut(&mut bytes),
        8,
        at_mut(&mut raws),
        16,
        at_mut(&mut sizes)
    ));
    check!(&bytes[..3] == b"all" && ok!(info(raws[3].0.into())).koid == koid);

    // All or nothing: a bad handle, one without TRANSFER, one twice.
    let good = u64::from(raws[0].0);
    let fixed = ok!(handle_duplicate(
        good,
        (Rights::WAIT | Rights::DUPLICATE).0.into()
    ));
    check!(send(a, &[], &[good, 12345]) == Err(Error::BadHandle));
    check!(send(a, &[], &[good, fixed]) == Err(Error::Denied));
    check!(send(a, &[], &[good, good]) == Err(Error::BadHandle));
    check!(channel_write(a, 0, 0, at(&raws), 17) == Err(Error::Invalid));
    ok!(info(good));
    check!(receive(b, &mut bytes) == Err(Error::Empty));
    // The rights travel along.
    let weak = ok!(handle_duplicate(good, Rights::TRANSFER.0.into()));
    ok!(send(a, &[], &[weak]));
    let (_, weak) = ok!(receive(b, &mut bytes));
    check!(ok!(info(weak)).rights == Rights::TRANSFER.0);
    // Unread handles go with the channel (the harness counts objects).
    ok!(send(a, &[], &[good]));
    for raw in &raws[1..] {
        ok!(handle_close(raw.0.into()));
    }
    for handle in [a, b, weak, fixed] {
        ok!(handle_close(handle));
    }
    Ok(())
}

/// Wrong buffers lose neither messages nor handles.
pub fn faults(env: &Env) -> Outcome {
    let [a, b] = ok!(channel());
    let event = ok!(event_create());
    let raw = [RawHandle(event as u32)];
    check!(channel_write(a, 8, 4, 0, 0) == Err(Error::Fault));
    check!(channel_write(a, 0, 0, 8, 1) == Err(Error::Fault));
    check!(channel_write(a, 1 << 47, 4, 0, 0) == Err(Error::Fault));
    check!(channel_write(a, u64::MAX, 4, at(&raw), 1) == Err(Error::Fault));
    ok!(info(event));
    ok!(send(a, b"kept", &[event]));
    ok!(send(a, b"next", &[]));
    let mut buffer = [0u8; 8];
    let mut raw = [RawHandle::INVALID];
    let mut sizes = ReadInfo::default();
    let before = env.handles();
    check!(channel_read(b, 8, 8, at_mut(&mut raw), 1, 0) == Err(Error::Fault));
    check!(channel_read(b, at_mut(&mut buffer), 8, 8, 1, 0) == Err(Error::Fault));
    check!(channel_read(b, at_mut(&mut buffer), 8, at_mut(&mut raw), 1, 8) == Err(Error::Fault));
    // Read-only memory is a wrong buffer, too.
    check!(channel_read(b, at("constant"), 8, at_mut(&mut raw), 1, 0) == Err(Error::Fault));
    check!(env.handles() == before);
    ok!(channel_read(
        b,
        at_mut(&mut buffer),
        8,
        at_mut(&mut raw),
        1,
        at_mut(&mut sizes)
    ));
    check!(&buffer[..4] == b"kept" && sizes.handles == 1);
    ok!(info(raw[0].0.into()));
    ok!(receive(b, &mut buffer));
    check!(&buffer[..4] == b"next");
    // A buffer that ends in an unmapped page.
    let memory = ok!(Mapped::new(env, PAGE));
    ok!(send(a, &[3; 32], &[]));
    let edge = memory.address + PAGE - 16;
    check!(channel_read(b, edge, 32, 0, 0, 0) == Err(Error::Fault));
    ok!(channel_read(b, memory.address, 32, 0, 0, 0));
    check!(channel_write(a, edge, 32, 0, 0) == Err(Error::Fault));
    for handle in [a, b, raw[0].0.into()] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn cycle(_: &Env) -> Outcome {
    let [a, b] = ok!(channel());
    let own = ok!(handle_duplicate(b, SAME));
    check!(send(a, &[], &[own]) == Err(Error::Invalid));
    ok!(info(own));
    // Through a second channel.
    let [c, d] = ok!(channel());
    ok!(send(c, &[], &[own]));
    let other = ok!(handle_duplicate(d, SAME));
    check!(send(a, &[], &[other]) == Err(Error::Invalid));
    // The end being written to may travel itself.
    let sender = ok!(handle_duplicate(a, SAME));
    ok!(send(sender, &[], &[sender]));
    for handle in [a, b, c, d, other] {
        ok!(handle_close(handle));
    }
    Ok(())
}

/// Answers requests: turns the bytes after the transaction around. 0xff as
/// first byte closes the channel without an answer, 0xfe is ignored.
pub extern "C" fn serve(channel: u64, _: u64) -> ! {
    loop {
        let mut buffer = [0u8; 256];
        let Ok((len, _)) = receive_blocking(channel, &mut buffer) else {
            break;
        };
        match buffer.get(4) {
            Some(0xff) => break,
            Some(0xfe) => continue,
            _ => {}
        }
        if len >= 4 {
            buffer[4..len].reverse();
        }
        if send(channel, &buffer[..len], &[]).is_err() {
            break;
        }
    }
    let _ = handle_close(channel);
    end_thread()
}

pub fn call(env: &Env) -> Outcome {
    let [client, server] = ok!(channel());
    let thread = ok!(Thread::new(env, "server"));
    ok!(thread.start(serve, server, 0));
    let mut reply = [0u8; 64];
    for transaction in 0..2000u32 {
        let mut bytes = [0, 0, 0, 0, 1, 2, 3, 4, 5];
        bytes[..4].copy_from_slice(&transaction.to_le_bytes());
        check!(ok!(request(client, &bytes, &mut reply, FOREVER)) == 9);
        check!(reply[..4] == transaction.to_le_bytes() && reply[4..9] == [5, 4, 3, 2, 1]);
    }
    // Too small: the answer waits to be read.
    let mut tiny = [0u8; 4];
    check!(request(client, &[9, 0, 0, 0, 1, 2], &mut tiny, FOREVER) == Err(Error::TooSmall));
    check!(ok!(receive(client, &mut reply)) == (6, 0) && reply[..6] == [9, 0, 0, 0, 2, 1]);
    // Without a transaction there is no call.
    check!(request(client, &[1, 2, 3], &mut reply, FOREVER) == Err(Error::Invalid));
    check!(channel_call(client, 8, FOREVER, 0) == Err(Error::Fault));
    // Nobody answers.
    let start = now();
    let result = request(client, &[7, 0, 0, 0, 0xfe], &mut reply, start + 2 * MS);
    check!(result == Err(Error::TimedOut) && now() >= start + 2 * MS);
    // Still usable; an empty message comes back and is not the answer.
    ok!(send(client, &[], &[]));
    check!(ok!(request(client, &[8, 0, 0, 0, 1], &mut reply, FOREVER)) == 5);
    // The server goes during the call.
    let result = request(client, &[7, 0, 0, 0, 0xff], &mut reply, FOREVER);
    check!(result == Err(Error::PeerClosed));
    ok!(thread.join());
    check!(request(client, &[7, 0, 0, 0], &mut reply, FOREVER) == Err(Error::PeerClosed));
    ok!(handle_close(client));
    Ok(())
}

/// A waiting call ends when its channel handle is closed, its lease revoked or
/// the peer gone.
pub fn call_ends(env: &Env) -> Outcome {
    struct Shared {
        client: u64,
        result: AtomicU32,
        entered: AtomicU32,
    }
    extern "C" fn caller(shared_address: u64, number: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(shared_address) };
        shared.entered.fetch_add(1, Ordering::SeqCst);
        let mut reply = [0u8; 16];
        let bytes = [number as u8, 0, 0, 0, 0xfe];
        let code = match request(shared.client, &bytes, &mut reply, now() + 20_000 * MS) {
            Ok(_) => 0,
            Err(error) => error as u32,
        };
        shared.result.store(code, Ordering::SeqCst);
        end_thread()
    }
    let run = |client: u64, end: &dyn Fn() -> Result<u64>| -> Result<u32> {
        let shared = Shared {
            client,
            result: AtomicU32::new(u32::MAX),
            entered: AtomicU32::new(0),
        };
        let thread = Thread::spawn(env, caller, &shared, 1)?;
        while shared.entered.load(Ordering::SeqCst) == 0 {
            thread_yield()?;
        }
        sleep(now() + 5 * MS)?;
        end()?;
        thread.join()?;
        Ok(shared.result.load(Ordering::SeqCst))
    };

    let [client, server] = ok!(channel());
    check!(ok!(run(client, &|| handle_close(client))) == Error::Cancelled as u32);
    ok!(handle_close(server));

    let [client, server] = ok!(channel());
    let mut pair = [RawHandle::INVALID; 2];
    ok!(handle_lease(client, SAME, at_mut(&mut pair)));
    let [leased, lease] = pair.map(|h| u64::from(h.0));
    check!(ok!(run(leased, &|| lease_revoke(lease))) == Error::Revoked as u32);
    let mut buffer = [0u8; 16];
    // The request had arrived; its answer comes too late for the call.
    ok!(receive(server, &mut buffer));
    ok!(send(server, &buffer[..4], &[]));
    check!(ok!(receive(client, &mut buffer)) == (4, 0));
    // Two calls with one transaction cannot be told apart.
    let result = run(client, &|| {
        let mut reply = [0u8; 16];
        let twice = request(client, &[1, 0, 0, 0], &mut reply, 0);
        assert!(twice == Err(Error::Exists));
        handle_close(server)
    });
    check!(ok!(result) == Error::PeerClosed as u32);
    for handle in [client, leased, lease] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn port(_: &Env) -> Outcome {
    let port = ok!(port_create());
    let mut packets = [Packet::default(); 100];
    let start = now();
    check!(port_wait(port, at_mut(&mut packets), 100, 0) == Err(Error::TimedOut));
    check!(port_wait(port, at_mut(&mut packets), 100, start + MS) == Err(Error::TimedOut));
    check!(now() >= start + MS);
    for key in 0..150 {
        let packet = Packet {
            key,
            kind: 77,
            signals: 3,
            data: [key, !key],
        };
        ok!(port_queue(port, at(&packet)));
    }
    let mut key = 0;
    while key < 150 {
        let count = ok!(port_wait(port, at_mut(&mut packets), 100, FOREVER));
        check!(count > 0 && count <= 100);
        for packet in &packets[..count as usize] {
            check!(packet.key == key && packet.data == [key, !key]);
            check!(packet.kind == PacketKind::User as u32);
            key += 1;
        }
    }
    let mut count = 0;
    let packet = Packet::default();
    while port_queue(port, at(&packet)).is_ok() {
        count += 1;
    }
    check!(count >= 1024 && port_queue(port, at(&packet)) == Err(Error::Full));
    check!(port_queue(port, 8) == Err(Error::Fault));
    check!(port_wait(port, 8, 1, 0) == Err(Error::Fault));
    check!(port_wait(port, at_mut(&mut packets), 0, 0) == Err(Error::Invalid));
    // Packets that could not be delivered are not lost.
    let mut left = 0;
    while let Ok(taken) = port_wait(port, at_mut(&mut packets), 100, 0) {
        left += taken;
    }
    check!(left == count);
    ok!(handle_close(port));
    Ok(())
}

pub fn watch(_: &Env) -> Outcome {
    let port = ok!(port_create());
    let event = ok!(event_create());
    let [a, b] = ok!(channel());
    let mut packets = [Packet::default(); 8];
    let mut take = || port_wait(port, at_mut(&mut packets), 8, 0).map(|n| (n, packets));
    ok!(object_watch(port, event, 1, SIGNALED));
    ok!(object_watch(port, event, 2, SIGNALED));
    ok!(object_watch(port, a, 1, READABLE | PEER_CLOSED));
    check!(object_watch(port, event, 1, SIGNALED) == Err(Error::Exists));
    check!(take().is_err());
    ok!(object_signal(event, 0, SIGNALED));
    ok!(send(b, b"x", &[]));
    let (count, packets) = ok!(take());
    check!(
        count == 3
            && packets[..3]
                .iter()
                .all(|p| p.kind == PacketKind::Signal as u32)
    );
    check!([packets[0].key, packets[1].key, packets[2].key] == [1, 2, 1]);
    check!(packets[2].signals & signals::READABLE != 0);
    check!(take().is_err());
    // Set already: fires at once. Unwatch takes the packet back.
    ok!(object_watch(port, event, 1, SIGNALED));
    ok!(object_unwatch(port, event, 1));
    check!(take().is_err());
    check!(object_unwatch(port, event, 1) == Err(Error::NotFound));
    ok!(object_watch(port, a, 5, PEER_CLOSED));
    ok!(handle_close(b));
    check!(ok!(take()).1[0].key == 5);

    // Revoking the capability reports itself.
    let mut pair = [RawHandle::INVALID; 2];
    ok!(object_signal(event, SIGNALED, 0));
    ok!(handle_lease(event, SAME, at_mut(&mut pair)));
    let [leased, lease] = pair.map(|h| u64::from(h.0));
    ok!(object_watch(port, leased, 6, SIGNALED));
    ok!(lease_revoke(lease));
    let (count, packets) = ok!(take());
    check!(count == 1 && packets[0].key == 6 && packets[0].signals == signals::REVOKED);
    check!(object_watch(port, leased, 6, SIGNALED) == Err(Error::Revoked));

    check!(object_watch(port, port, 1, READABLE) == Err(Error::Unsupported));
    check!(object_watch(event, a, 1, READABLE) == Err(Error::WrongType));
    check!(object_watch(port, a, 1, 0) == Err(Error::Invalid));
    // An object has a limited number of observers.
    let crowded = ok!(event_create());
    for key in 0..1024 {
        ok!(object_watch(port, crowded, key, SIGNALED));
    }
    check!(object_watch(port, crowded, 1024, SIGNALED) == Err(Error::Full));
    check!(object_wait(crowded, SIGNALED, now() + MS) == Err(Error::Full));
    ok!(handle_close(crowded));
    // Ends in both orders.
    ok!(object_watch(port, event, 9, SIGNALED));
    for handle in [event, leased, lease] {
        ok!(handle_close(handle));
    }
    check!(take().is_err());
    let late = ok!(event_create());
    ok!(object_watch(port, late, 9, SIGNALED));
    ok!(handle_close(port));
    ok!(object_signal(late, 0, SIGNALED));
    ok!(handle_close(late));
    ok!(handle_close(a));
    Ok(())
}

pub fn timer(_: &Env) -> Outcome {
    let timer = ok!(timer_create());
    let start = now();
    ok!(timer_set(timer, start + 3 * MS, 0));
    check!(object_wait(timer, SIGNALED, 0) == Err(Error::TimedOut));
    ok!(object_wait(timer, SIGNALED, FOREVER));
    check!(now() >= start + 3 * MS);
    // Stays set until the next setting.
    ok!(object_wait(timer, SIGNALED, 0));
    ok!(timer_set(timer, now() + 10_000 * MS, 0));
    check!(object_wait(timer, SIGNALED, 0) == Err(Error::TimedOut));
    ok!(timer_cancel(timer));
    // Periodic through a port, without drift.
    let port = ok!(port_create());
    let mut packet = Packet::default();
    let start = now() + MS;
    ok!(timer_set(timer, start, MS));
    for round in 0..20u64 {
        ok!(object_watch(port, timer, round, SIGNALED));
        ok!(port_wait(port, at_mut(&mut packet), 1, FOREVER));
        check!(packet.key == round && now() >= start + round * MS);
        // Clearing SIGNALED is what `timer_set` does; keep the phase.
        ok!(timer_set(timer, start + (round + 1) * MS, MS));
    }
    ok!(timer_cancel(timer));
    check!(timer_set(timer, 0, 1000) == Err(Error::Invalid));
    // Periods as short as possible, but not for any number of timers.
    let short = 50_000;
    let mut timers = [0; 4];
    for timer in &mut timers {
        *timer = ok!(timer_create());
    }
    ok!(timer_set(timers[0], now(), short));
    ok!(timer_set(timers[1], now(), short));
    check!(timer_set(timers[2], now(), short) == Err(Error::Full));
    ok!(timer_set(timers[0], now(), short));
    ok!(timer_set(timers[2], now(), 2 * short));
    check!(timer_set(timers[3], now(), 1000 * MS) == Err(Error::Full));
    ok!(timer_set(timers[3], now(), 0));
    ok!(timer_cancel(timers[0]));
    ok!(timer_set(timers[3], now(), short));
    for timer in timers {
        ok!(handle_close(timer));
    }
    check!(timer_set(port, 0, 0) == Err(Error::WrongType));
    let weak = ok!(handle_duplicate(timer, Rights::WAIT.0.into()));
    check!(timer_set(weak, 0, 0) == Err(Error::Denied));
    check!(timer_cancel(weak) == Err(Error::Denied));
    for handle in [timer, port, weak] {
        ok!(handle_close(handle));
    }
    Ok(())
}

pub fn futex(env: &Env) -> Outcome {
    #[derive(Default)]
    struct Shared {
        word: AtomicU32,
        waiting: AtomicU32,
        woken: AtomicU32,
        sum: AtomicU64,
    }
    extern "C" fn sleeper(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(address) };
        shared.waiting.fetch_add(1, Ordering::SeqCst);
        while shared.word.load(Ordering::SeqCst) == 0 {
            let _ = futex_wait(at(&shared.word), 0, FOREVER);
        }
        shared.woken.fetch_add(1, Ordering::SeqCst);
        end_thread()
    }
    let state = Shared::default();
    let word = at(&state.word);
    check!(futex_wait(word, 1, FOREVER) == Err(Error::BadState));
    let start = now();
    check!(futex_wait(word, 0, start + MS) == Err(Error::TimedOut));
    check!(now() >= start + MS);
    check!(ok!(futex_wake(word, 10)) == 0);
    check!(futex_wait(word + 1, 0, 0) == Err(Error::Invalid));
    check!(futex_wait(8, 0, 0) == Err(Error::Fault));
    check!(futex_wake(1 << 50, 1) == Err(Error::Fault));

    let threads = [(); 4].map(|()| Thread::spawn(env, sleeper, &state, 0));
    while state.waiting.load(Ordering::SeqCst) < 4 {
        ok!(thread_yield());
    }
    ok!(sleep(now() + 3 * MS));
    // Woken without a change they sleep again.
    check!(ok!(futex_wake(word, 1)) <= 1);
    ok!(sleep(now() + MS));
    check!(state.woken.load(Ordering::SeqCst) == 0);
    state.word.store(1, Ordering::SeqCst);
    ok!(futex_wake(word, u32::MAX.into()));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.woken.load(Ordering::SeqCst) == 4);

    // A lock built from it keeps a counter right.
    extern "C" fn adder(address: u64, _: u64) -> ! {
        // SAFETY: as above.
        let shared: &Shared = unsafe { shared(address) };
        for _ in 0..5000 {
            let word = &shared.word;
            if word
                .compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed)
                .is_err()
            {
                while word.swap(2, Ordering::Acquire) != 0 {
                    let _ = futex_wait(at(word), 2, FOREVER);
                }
            }
            let sum = shared.sum.load(Ordering::Relaxed);
            shared.sum.store(sum + 1, Ordering::Relaxed);
            if word.swap(0, Ordering::Release) == 2 {
                let _ = futex_wake(at(word), 1);
            }
        }
        end_thread()
    }
    state.word.store(0, Ordering::SeqCst);
    let threads = [(); 4].map(|()| Thread::spawn(env, adder, &state, 0));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    check!(state.sum.load(Ordering::SeqCst) == 20_000);
    Ok(())
}

/// Somebody sleeps on a word whose memory is unmapped and closed. The page must
/// not go to anybody else, who would wake this thread instead of its own.
pub fn futex_memory(env: &Env) -> Outcome {
    extern "C" fn sleeper(address: u64, deadline: u64) -> ! {
        let _ = futex_wait(address, 0, deadline);
        end_thread()
    }
    // The thread is asleep in time unless the host is very busy.
    let mut kept = false;
    for round in 1..=10 {
        let memory = ok!(Mapped::new(env, PAGE));
        memory.words()[0].store(0, Ordering::SeqCst);
        let thread = ok!(Thread::new(env, "sleeper"));
        ok!(thread.start(sleeper, memory.address, now() + round * 40 * MS));
        ok!(sleep(now() + round * 10 * MS));
        let before = ok!(stats(env.domain)).memory_bytes;
        drop(memory);
        kept = ok!(stats(env.domain)).memory_bytes + PAGE > before;
        ok!(object_wait(
            thread.handle,
            signals::TERMINATED.into(),
            FOREVER
        ));
        check!(ok!(stats(env.domain)).memory_bytes + PAGE <= before);
        if kept {
            break;
        }
    }
    check!(kept);
    Ok(())
}

/// Channel ends travel in calls while a thread of the lowest rank moves an end
/// whose queue takes long to check. Whenever a better thread takes its
/// processor away for good, nobody else may be stuck because of that.
pub fn moves(env: &Env) -> Outcome {
    struct Shared {
        loaded: u64,
        pipe: [u64; 2],
        client: u64,
        server: u64,
        stop: AtomicU32,
        /// Rounds of the rival that have begun, and those it may leave.
        begun: AtomicU32,
        over: AtomicU32,
        failed: AtomicU32,
    }
    extern "C" fn mover(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let shared: &Shared = unsafe { shared(address) };
        let mut loaded = shared.loaded;
        while shared.stop.load(Ordering::SeqCst) == 0 {
            match send(shared.pipe[0], &[], &[loaded])
                .and_then(|()| receive(shared.pipe[1], &mut [0; 8]))
            {
                Ok((_, handle)) => loaded = handle,
                Err(_) => _ = shared.failed.fetch_add(1, Ordering::SeqCst),
            }
        }
        let _ = handle_close(loaded);
        end_thread()
    }
    extern "C" fn rival(address: u64, _: u64) -> ! {
        // SAFETY: as above.
        let shared: &Shared = unsafe { shared(address) };
        while shared.stop.load(Ordering::SeqCst) == 0 {
            let round = shared.begun.fetch_add(1, Ordering::SeqCst) + 1;
            let end = now() + 6000 * MS;
            while shared.over.load(Ordering::SeqCst) < round && now() < end {
                core::hint::spin_loop();
            }
            let _ = sleep(now() + 300_000);
        }
        end_thread()
    }
    extern "C" fn taker(address: u64, _: u64) -> ! {
        // SAFETY: as above.
        let shared: &Shared = unsafe { shared(address) };
        let mut buffer = [0; 8];
        while let Ok((_, handle)) = receive_blocking(shared.server, &mut buffer) {
            let _ = handle_close(handle);
            let _ = send(shared.server, &buffer[..4], &[]);
        }
        end_thread()
    }
    let [near, loaded] = ok!(channel());
    for _ in 0..500 {
        let [kept, sent] = ok!(channel());
        ok!(send(near, &[], &[sent]));
        ok!(handle_close(kept));
    }
    let [client, server] = ok!(channel());
    let state = Shared {
        loaded,
        pipe: ok!(channel()),
        client,
        server,
        stop: AtomicU32::new(0),
        begun: AtomicU32::new(0),
        over: AtomicU32::new(0),
        failed: AtomicU32::new(0),
    };
    let together = if env.system().processors > 1 { 2 } else { 1 };
    let threads: [Result<Thread>; 3] = core::array::from_fn(|index| {
        let thread = Thread::new(env, "mover")?;
        let entry: Entry = [mover, rival, taker][index];
        if index < 2 {
            let class = [Class::Background, Class::Normal][index];
            let profile = profile(class, 0, together);
            thread_set_profile(thread.handle, 0, at(&profile))?;
        }
        thread.start(entry, at(&state), 0)?;
        Ok(thread)
    });
    let mut longest = 0;
    let mut result = Ok(0);
    for round in 1..=20 {
        while state.begun.load(Ordering::SeqCst) < round {
            ok!(sleep(now() + 100_000));
        }
        for transaction in 0..5u32 {
            let [kept, sent] = ok!(channel());
            let sent = RawHandle(sent as u32);
            let mut reply = [0u8; 8];
            let request = transaction.to_le_bytes();
            let arguments = CallArgs {
                request: request.as_ptr(),
                request_len: 4,
                request_handle_count: 1,
                request_handles: &raw const sent,
                reply: reply.as_mut_ptr(),
                reply_capacity: 8,
                reply_handle_capacity: 0,
                reply_handles: core::ptr::null_mut(),
            };
            let start = now();
            result = result.and(channel_call(state.client, at(&arguments), FOREVER, 0));
            longest = longest.max(now() - start);
            ok!(handle_close(kept));
        }
        state.over.store(round, Ordering::SeqCst);
    }
    state.stop.store(1, Ordering::SeqCst);
    ok!(handle_close(client));
    for thread in threads {
        ok!(ok!(thread).join());
    }
    for handle in [near, server, state.pipe[0], state.pipe[1]] {
        ok!(handle_close(handle));
    }
    ok!(result);
    check!(state.failed.load(Ordering::SeqCst) == 0);
    check!(longest < 5000 * MS);
    Ok(())
}

/// A periodic timer shows every expiry to whoever acknowledges the one before.
pub fn periodic_timer(_: &Env) -> Outcome {
    let timer = ok!(timer_create());
    let signaled = u64::from(signals::SIGNALED);
    let start = now() + MS;
    ok!(timer_set(timer, start, 2 * MS));
    for round in 0..5 {
        ok!(object_wait(timer, signaled, now() + 2_000 * MS));
        check!(now() >= start + round * 2 * MS);
        ok!(object_signal(timer, signaled, 0));
    }
    // Only the kernel says that it has expired.
    check!(object_signal(timer, 0, signaled) == Err(Error::Invalid));
    ok!(timer_cancel(timer));
    ok!(object_signal(timer, signaled, 0));
    check!(object_wait(timer, signaled, now() + 5 * MS) == Err(Error::TimedOut));
    ok!(handle_close(timer));
    Ok(())
}

/// When a revocation has returned, a signal or a timer setting that another
/// thread was making through the lease does not take effect any more.
pub fn revoked_operations(env: &Env) -> Outcome {
    struct State {
        leased: u64,
        timer: bool,
        calls: AtomicU32,
    }
    extern "C" fn user(address: u64, _: u64) -> ! {
        // SAFETY: the test waits for the end of this thread.
        let state: &State = unsafe { shared(address) };
        loop {
            let result = if state.timer {
                timer_set(state.leased, now() + MS, 0)
            } else {
                object_signal(state.leased, 0, signals::USER_0.into())
            };
            if result.is_err() {
                break;
            }
            state.calls.fetch_add(1, Ordering::SeqCst);
        }
        end_thread()
    }
    for round in 0..40 {
        let timer = round % 2 == 0;
        let object = if timer {
            ok!(timer_create())
        } else {
            ok!(event_create())
        };
        let watched = u64::from(if timer {
            signals::SIGNALED
        } else {
            signals::USER_0
        });
        let mut pair = [RawHandle::INVALID; 2];
        ok!(handle_lease(object, SAME, at_mut(&mut pair)));
        let [leased, lease] = pair.map(|h| u64::from(h.0));
        let state = State {
            leased,
            timer,
            calls: AtomicU32::new(0),
        };
        let thread = ok!(Thread::spawn(env, user, &state, 0));
        while state.calls.load(Ordering::SeqCst) < 3 {
            ok!(thread_yield());
        }
        ok!(lease_revoke(lease));
        // What the owner undoes now stays undone.
        if timer {
            ok!(timer_cancel(object));
        }
        ok!(object_signal(object, watched, 0));
        ok!(thread.join());
        check!(object_wait(object, watched, now() + 2 * MS) == Err(Error::TimedOut));
        for handle in [leased, lease, object] {
            ok!(handle_close(handle));
        }
    }
    Ok(())
}
