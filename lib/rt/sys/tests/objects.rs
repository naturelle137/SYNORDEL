//! Typed handles, channels and memory on the emulated kernel. These tests
//! also pin down what the emulation must have in common with Core.

use synordel_sys::abi::{FOREVER, HandleInfo, authority};
use synordel_sys::exec::{block_on, join};
use synordel_sys::raw::host;
use synordel_sys::{
    Access, Authority, Channel, Error, Event, Handle, Interrupt, Memory, Message, Rights, signals,
    thread,
};

#[test]
fn messages_carry_bytes_and_capabilities() {
    let (left, right) = Channel::create().unwrap();
    let event = Event::create().unwrap();
    let koid = event.koid().unwrap();
    let mut handles = vec![event.into()];
    left.write(b"hello", &mut handles).unwrap();
    assert!(handles.is_empty());
    let message = right.read().unwrap();
    assert_eq!(message.bytes, b"hello");
    assert_eq!(message.handles[0].koid().unwrap(), koid);
    assert_eq!(right.read(), Err(Error::Empty));
}

#[test]
fn failed_writes_keep_the_capabilities() {
    let (left, right) = Channel::create().unwrap();
    drop(right);
    let mut handles = vec![Handle::from(Event::create().unwrap())];
    assert_eq!(left.write(b"x", &mut handles), Err(Error::PeerClosed));
    assert!(handles[0].inspect().is_ok());
}

#[test]
fn large_messages_and_order() {
    let (left, right) = Channel::create().unwrap();
    let large = vec![7u8; 64 * 1024];
    left.write(&large, &mut Vec::new()).unwrap();
    left.write(b"small", &mut Vec::new()).unwrap();
    assert_eq!(
        left.write(&vec![0; 64 * 1024 + 1], &mut Vec::new()),
        Err(Error::Invalid)
    );
    assert_eq!(right.read().unwrap().bytes, large);
    assert_eq!(right.read().unwrap().bytes, b"small");
}

#[test]
fn queued_messages_survive_the_sender() {
    let (left, right) = Channel::create().unwrap();
    left.write(b"last", &mut Vec::new()).unwrap();
    drop(left);
    block_on(async {
        assert_eq!(right.receive().await.unwrap().bytes, b"last");
        assert_eq!(right.receive().await, Err(Error::PeerClosed));
    });
}

#[test]
fn send_waits_for_room() {
    let (left, right) = Channel::create().unwrap();
    while left.write(b"fill", &mut Vec::new()).is_ok() {}
    assert_eq!(left.observe().unwrap() & signals::WRITABLE, 0);
    block_on(async {
        let mut message = Message {
            bytes: b"end".to_vec(),
            handles: Vec::new(),
        };
        let (sent, count) = join(left.send(&mut message), async {
            let mut count = 0;
            while right.receive().await.unwrap().bytes != b"end" {
                count += 1;
            }
            count
        })
        .await;
        assert_eq!(sent, Ok(()));
        assert_eq!(count, 1024);
    });
}

#[test]
fn call_picks_its_reply() {
    let (client, server) = Channel::create().unwrap();
    let server = thread::spawn("server", move || {
        server.wait_blocking(signals::READABLE, FOREVER).unwrap();
        let request = server.read().unwrap();
        server.write(b"\0\0\0\0event", &mut Vec::new()).unwrap();
        let mut reply = request.bytes[..4].to_vec();
        reply.extend(vec![1; 10_000]);
        server.write(&reply, &mut Vec::new()).unwrap();
        server
    })
    .unwrap();
    let reply = client.call(b"\x05\0\0\0?", &mut Vec::new(), FOREVER).unwrap();
    assert_eq!(reply.bytes.len(), 10_004);
    assert_eq!(client.read().unwrap().bytes, b"\0\0\0\0event");
    let _server = server.join_blocking().unwrap();
    assert_eq!(
        client.call(b"\x06\0\0\0?", &mut Vec::new(), 0),
        Err(Error::TimedOut)
    );
}

#[test]
fn rights_shrink_and_leases_revoke() {
    let memory = Memory::create(1).unwrap();
    assert_eq!(memory.size(), Ok(4096));
    let reader = memory
        .duplicate(Rights::READ | Rights::DUPLICATE | Rights::MAP)
        .unwrap();
    assert_eq!(reader.write(0, b"x"), Err(Error::Denied));
    assert_eq!(reader.map(Access::ReadWrite).err(), Some(Error::Denied));
    assert_eq!(reader.duplicate(Rights::WRITE).err(), Some(Error::Denied));

    let (leased, lease) = memory.lease(Rights::SAME).unwrap();
    let copy = leased.duplicate(Rights::SAME).unwrap();
    copy.write(0, b"abc").unwrap();
    lease.revoke().unwrap();
    assert_eq!(copy.read(0, &mut [0; 3]), Err(Error::Revoked));
    let mut bytes = [0; 3];
    memory.read(0, &mut bytes).unwrap();
    assert_eq!(&bytes, b"abc");
}

#[test]
fn mappings_share_memory() {
    let memory = Memory::create(3 * 4096).unwrap();
    let mut first = memory.map(Access::ReadWrite).unwrap();
    let second = memory
        .slice(4096, 4096)
        .unwrap()
        .map(Access::Read)
        .unwrap();
    first.as_mut_slice_of::<u32>()[1024] = 0x0102_0304;
    assert_eq!(second.as_slice()[..4], [4, 3, 2, 1]);
    assert_eq!(second.register::<u16>(2).read(), 0x0102);
    first.register::<u32>(4096).write(9);
    let mut bytes = [0; 4];
    second.read_bytes(0, &mut bytes).unwrap();
    assert_eq!(bytes, [9, 0, 0, 0]);
    assert_eq!(second.read_bytes(4093, &mut bytes), Err(Error::Invalid));
    assert_eq!(
        second.read_bytes(usize::MAX, &mut bytes),
        Err(Error::Invalid)
    );
    assert_eq!(second.write_bytes(0, &bytes), Err(Error::Denied));
}

#[test]
#[should_panic(expected = "outside of the mapping")]
fn register_outside_panics() {
    let mapping = Memory::create(4096).unwrap().map(Access::Read).unwrap();
    mapping.register::<u32>(4094);
}

#[test]
fn interrupts_stay_pending_until_acknowledged() {
    let root = Authority::from(Handle::from_raw(host::create_authority(authority::ALL)));
    let weak = root.restrict(authority::DMA).unwrap();
    assert_eq!(Interrupt::create_msi(&weak).err(), Some(Error::Denied));
    let (interrupt, _) = Interrupt::create_msi(&root).unwrap();
    host::raise_interrupt(interrupt.raw()).unwrap();
    block_on(async {
        interrupt.wait().await.unwrap();
        interrupt.wait().await.unwrap();
    });
    interrupt.ack().unwrap();
    assert_eq!(interrupt.observe().unwrap() & signals::SIGNALED, 0);
}

#[test]
fn wrong_type_is_an_error() {
    let event = Event::create().unwrap();
    let info: HandleInfo = event.inspect().unwrap();
    assert_eq!(info.object_type, 6);
    let memory = Memory::from(Handle::from(event));
    assert_eq!(memory.write(0, b"x"), Err(Error::WrongType));
    assert_eq!(memory.size(), Err(Error::WrongType));
}
