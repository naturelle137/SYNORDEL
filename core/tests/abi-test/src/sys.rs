//! System calls with their raw arguments: the tests also pass wrong ones.

use core::arch::asm;

use synordel_abi::*;

/// Status and value exactly as the kernel returns them.
#[inline]
pub fn raw(number: u64, a: [u64; 6]) -> (u64, u64) {
    let (status, value);
    // SAFETY: the kernel checks all arguments; the tests pass buffers they
    // own, or addresses that must be refused.
    unsafe {
        asm!("syscall",
            inlateout("rax") number => status,
            in("rdi") a[0], in("rsi") a[1], inlateout("rdx") a[2] => value,
            in("r10") a[3], in("r8") a[4], in("r9") a[5],
            lateout("rcx") _, lateout("r11") _,
            options(nostack));
    }
    (status, value)
}

pub fn call(number: Syscall, a: [u64; 6]) -> Result<u64> {
    match raw(number as u64, a) {
        (0, value) => Ok(value),
        (code, _) => Err(Error::from_code(code as u32).unwrap_or(Error::Internal)),
    }
}

macro_rules! calls {
    ($($name:ident = $number:ident ( $($argument:ident),* );)*) => {
        $(
            #[inline]
            pub fn $name($($argument: u64),*) -> Result<u64> {
                let list = [$($argument),*];
                let mut all = [0; 6];
                all[..list.len()].copy_from_slice(&list);
                call(Syscall::$number, all)
            }
        )*
    };
}

calls! {
    handle_close = HandleClose(handle);
    handle_duplicate = HandleDuplicate(handle, rights);
    handle_inspect = HandleInspect(handle, info);
    handle_lease = HandleLease(handle, rights, pair);
    lease_revoke = LeaseRevoke(lease);
    authority_restrict = AuthorityRestrict(authority, mask);
    object_wait = ObjectWait(handle, signals, deadline);
    object_watch = ObjectWatch(port, handle, key, signals);
    object_unwatch = ObjectUnwatch(port, handle, key);
    object_signal = ObjectSignal(handle, clear, set);
    object_info = ObjectInfo(handle, topic, buffer, len);
    domain_create = DomainCreate(authority, name, len, options);
    domain_start = DomainStart(domain, thread, entry, stack, channel, argument);
    domain_kill = DomainKill(domain, code);
    domain_exit = DomainExit(code);
    thread_create = ThreadCreate(domain, name, len);
    thread_start = ThreadStart(thread, entry, stack, arg0, arg1);
    thread_exit = ThreadExit();
    thread_set_profile = ThreadSetProfile(thread, authority, profile);
    thread_yield = ThreadYield();
    thread_self = ThreadSelf();
    domain_self = DomainSelf();
    thread_set_tls = ThreadSetTls(base);
    memory_create = MemoryCreate(size, flags);
    memory_create_physical = MemoryCreatePhysical(authority, address, size, mode);
    memory_create_dma = MemoryCreateDma(authority, size, bus);
    memory_read = MemoryRead(memory, buffer, offset, len);
    memory_write = MemoryWrite(memory, buffer, offset, len);
    memory_map = MemoryMap(domain, memory, offset, len, hint, flags);
    memory_unmap = MemoryUnmap(domain, address, len);
    memory_protect = MemoryProtect(domain, address, len, flags);
    memory_slice = MemorySlice(memory, offset, len);
    channel_create = ChannelCreate(pair);
    channel_write = ChannelWrite(channel, bytes, len, handles, count);
    channel_read = ChannelRead(channel, bytes, capacity, handles, handle_capacity, info);
    channel_call = ChannelCall(channel, arguments, deadline, info);
    port_create = PortCreate();
    port_queue = PortQueue(port, packet);
    port_wait = PortWait(port, packets, count, deadline);
    event_create = EventCreate();
    timer_create = TimerCreate();
    timer_set = TimerSet(timer, deadline, period);
    timer_cancel = TimerCancel(timer);
    futex_wait = FutexWait(address, expected, deadline);
    futex_wake = FutexWake(address, count);
    interrupt_create_msi = InterruptCreateMsi(authority, info);
    interrupt_create_gsi = InterruptCreateGsi(authority, gsi, flags);
    interrupt_ack = InterruptAck(interrupt);
    io_ports_create = IoPortsCreate(authority, base, count);
    io_port_read = IoPortRead(ports, offset, width);
    io_port_write = IoPortWrite(ports, offset, width, value);
    clock_get = ClockGet(clock);
    clock_set = ClockSet(authority, time);
    sleep = Sleep(deadline);
    random_get = RandomGet(buffer, len);
    log_write = LogWrite(authority, bytes, len);
    log_read = LogRead(authority, buffer, len, offset);
    system_power = SystemPower(authority, action);
}

pub fn now() -> u64 {
    clock_get(Clock::Monotonic as u64).unwrap_or(0)
}

/// Address of a value for the kernel.
pub fn at<T: ?Sized>(value: &T) -> u64 {
    core::ptr::from_ref(value).cast::<u8>() as u64
}

pub fn at_mut<T: ?Sized>(value: &mut T) -> u64 {
    core::ptr::from_mut(value).cast::<u8>() as u64
}
