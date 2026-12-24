//! What drivers use: ports, interrupts, device memory, DMA.

use core::sync::atomic::{Ordering, fence};

use synordel_abi::*;

use crate::support::*;
use crate::sys::*;
use crate::{check, ok};

const SIGNALED: u64 = signals::SIGNALED as u64;

pub fn io_ports(env: &Env) -> Outcome {
    let ports = ok!(io_ports_create(env.authority, 0x3f8, 8));
    // The scratch register of the serial port keeps what is written.
    for value in [0x5a, 0xa5, 0x00] {
        ok!(io_port_write(ports, 7, 1, value));
        check!(ok!(io_port_read(ports, 7, 1)) == value);
    }
    check!(io_port_read(ports, 8, 1) == Err(Error::Invalid));
    check!(io_port_read(ports, 7, 2) == Err(Error::Invalid));
    check!(io_port_read(ports, 0, 3) == Err(Error::Invalid));
    check!(io_port_read(ports, u64::MAX, 1) == Err(Error::Invalid));
    check!(io_port_write(ports, 6, 4, 0) == Err(Error::Invalid));
    let read_only = ok!(handle_duplicate(ports, Rights::READ.0.into()));
    ok!(io_port_read(read_only, 7, 1));
    check!(io_port_write(read_only, 7, 1, 0) == Err(Error::Denied));
    check!(io_ports_create(env.authority, 0xffff, 2) == Err(Error::Invalid));
    check!(io_ports_create(env.authority, 0x70, 0) == Err(Error::Invalid));
    check!(io_ports_create(env.domain, 0x70, 2) == Err(Error::WrongType));
    ok!(handle_close(ports));
    ok!(handle_close(read_only));
    Ok(())
}

/// The periodic interrupt of the real-time clock, which QEMU and most
/// machines still have at line 8.
pub fn line_interrupt(env: &Env) -> Outcome {
    let ports = ok!(io_ports_create(env.authority, 0x70, 2));
    let read = |register: u64| -> Result<u64> {
        io_port_write(ports, 0, 1, register)?;
        io_port_read(ports, 1, 1)
    };
    let write = |register: u64, value: u64| -> Result<u64> {
        io_port_write(ports, 0, 1, register)?;
        io_port_write(ports, 1, 1, value)
    };
    check!(interrupt_create_gsi(env.authority, 5000, 0) == Err(Error::NotFound));
    check!(interrupt_create_gsi(env.authority, 8, 4) == Err(Error::Invalid));
    let (a, b) = (ok!(read(0x0a)), ok!(read(0x0b)));
    // Edge, then level triggered: the clock holds its line until register C
    // is read.
    for flags in [0, 1] {
        let interrupt = ok!(interrupt_create_gsi(env.authority, 8, flags));
        check!(interrupt_create_gsi(env.authority, 8, flags) == Err(Error::Exists));
        ok!(read(0x0c));
        ok!(interrupt_ack(interrupt));
        // 1024 per second.
        ok!(write(0x0a, a & 0xf0 | 6));
        ok!(write(0x0b, b | 0x40));
        // A tick that arrives between the signal and our reading is served
        // together with the one before and still signals once more.
        let mut served = 0;
        while served < 20 {
            ok!(object_wait(interrupt, SIGNALED, now() + 5_000 * MS));
            served += u32::from(ok!(read(0x0c)) & 0x40 != 0);
            ok!(interrupt_ack(interrupt));
        }
        // Not served for a while: nothing piles up, nothing is lost.
        ok!(object_wait(interrupt, SIGNALED, now() + 5_000 * MS));
        ok!(sleep(now() + 5 * MS));
        ok!(read(0x0c));
        ok!(interrupt_ack(interrupt));
        ok!(object_wait(interrupt, SIGNALED, now() + 5_000 * MS));
        ok!(write(0x0b, b));
        ok!(read(0x0c));
        // Through a port, as drivers do it.
        ok!(interrupt_ack(interrupt));
        ok!(interrupt_ack(interrupt));
        check!(object_wait(interrupt, SIGNALED, 0) == Err(Error::TimedOut));
        ok!(handle_close(interrupt));
    }
    ok!(write(0x0a, a));
    check!(interrupt_ack(ports) == Err(Error::WrongType));
    ok!(handle_close(ports));
    Ok(())
}

/// Device registers mapped into our domain.
struct Registers {
    handle: u64,
    address: u64,
    size: u64,
    domain: u64,
}

impl Registers {
    fn new(env: &Env, physical: u64, size: u64) -> Result<Registers> {
        let handle =
            memory_create_physical(env.authority, physical, size, CacheMode::Uncached as u64)?;
        let address = memory_map(env.domain, handle, 0, size, 0, RW)?;
        Ok(Registers {
            handle,
            address,
            size,
            domain: env.domain,
        })
    }

    fn read(&self, offset: u64) -> u32 {
        assert!(offset < self.size);
        // SAFETY: inside of the mapped registers.
        unsafe { ((self.address + offset) as *const u32).read_volatile() }
    }

    fn write(&self, offset: u64, value: u32) {
        assert!(offset < self.size);
        // SAFETY: as above.
        unsafe { ((self.address + offset) as *mut u32).write_volatile(value) };
    }

    fn write_long(&self, offset: u64, value: u64) {
        self.write(offset, value as u32);
        self.write(offset + 4, (value >> 32) as u32);
    }
}

impl Drop for Registers {
    fn drop(&mut self) {
        let _ = memory_unmap(self.domain, self.address, self.size);
        let _ = handle_close(self.handle);
    }
}

pub fn physical(env: &Env) -> Outcome {
    let uncached = CacheMode::Uncached as u64;
    let create = |address, size, mode| memory_create_physical(env.authority, address, size, mode);
    let ecam = env.message.pcie_ecam_base;
    check!(create(ecam + 1, PAGE, uncached) == Err(Error::Invalid));
    check!(create(ecam, 0, uncached) == Err(Error::Invalid));
    check!(create(ecam, PAGE, 3) == Err(Error::Invalid));
    check!(create(1 << 60, PAGE, uncached) == Err(Error::Invalid));
    check!(create(u64::MAX - PAGE + 1, PAGE, uncached) == Err(Error::Invalid));
    // Memory in use and the interrupt controllers are not for sale.
    check!(create(32 << 20, PAGE, 0) == Err(Error::Denied));
    check!(create(0, 1 << 32, uncached) == Err(Error::Denied));
    check!(create(0xfee0_0000, PAGE, uncached) == Err(Error::Denied));
    check!(create(0xfec0_0000, PAGE, uncached) == Err(Error::Denied));

    // Configuration space: the host bridge is always there.
    let registers = ok!(Registers::new(env, ecam, PAGE));
    let identity = registers.read(0);
    check!(identity != 0 && identity != u32::MAX);
    check!(!Rights(ok!(info(registers.handle)).rights).contains(Rights::EXECUTE));
    check!(memory_map(env.domain, registers.handle, 0, PAGE, 0, RX) == Err(Error::Denied));
    let mut word = 0u32;
    check!(memory_read(registers.handle, at_mut(&mut word), 0, 4) == Err(Error::Unsupported));

    // Contiguous memory: the bus addresses of all its pages follow each other.
    let mut bus = 0u64;
    let memory = ok!(memory_create_dma(env.authority, 5 * PAGE, at_mut(&mut bus)));
    check!(bus != 0 && bus.is_multiple_of(PAGE));
    let mut bytes = [1u8; 16];
    ok!(memory_read(memory, at_mut(&mut bytes), 4 * PAGE, 16));
    check!(bytes == [0; 16]);
    check!(memory_create_dma(env.authority, 1 << 38, at_mut(&mut bus)) == Err(Error::NoMemory));
    check!(memory_create_dma(env.authority, 0, at_mut(&mut bus)) == Err(Error::Invalid));
    check!(memory_create_dma(env.authority, PAGE, 8) == Err(Error::Fault));
    check!(interrupt_create_msi(env.authority, 8) == Err(Error::Fault));
    ok!(handle_close(memory));
    Ok(())
}

/// Finds the first NVMe controller and returns its configuration space.
fn find_nvme(env: &Env) -> Result<Option<Registers>> {
    let first = u64::from(env.message.pcie_first_bus);
    let last = u64::from(env.message.pcie_last_bus).min(first + 3);
    for function in 0..(last - first + 1) * 256 {
        let space = Registers::new(env, env.message.pcie_ecam_base + function * PAGE, PAGE)?;
        if space.read(0) != u32::MAX && space.read(8) >> 8 == 0x01_08_02 {
            return Ok(Some(space));
        }
    }
    Ok(None)
}

/// A complete small driver: registers, DMA and message interrupts working
/// together. Asks the controller for its identity.
pub fn nvme(env: &Env) -> Outcome {
    let Some(space) = ok!(find_nvme(env)) else {
        env.log("no NVMe controller, message interrupts not tested");
        return Ok(());
    };
    // Memory space and bus mastering.
    space.write(4, space.read(4) | 6);
    let bar = |index: u64| {
        let low = space.read(0x10 + 4 * index);
        let high = if low & 4 != 0 {
            space.read(0x14 + 4 * index)
        } else {
            0
        };
        u64::from(high) << 32 | u64::from(low & !0xf)
    };
    let mut capability = u64::from(space.read(0x34) & 0xfc);
    while capability != 0 && space.read(capability) & 0xff != 0x11 {
        capability = u64::from(space.read(capability) >> 8 & 0xfc);
    }
    check!(capability != 0);
    let table = space.read(capability + 4);
    let table_at = bar(u64::from(table & 7)) + u64::from(table & !7);
    let table_page = table_at & !(PAGE - 1);

    let registers = ok!(Registers::new(env, bar(0), 2 * PAGE));
    let vectors = ok!(Registers::new(env, table_page, PAGE));
    let vector = table_at - table_page;
    let mut bus = 0u64;
    let memory = ok!(memory_create_dma(env.authority, 3 * PAGE, at_mut(&mut bus)));
    let address = ok!(memory_map(env.domain, memory, 0, 3 * PAGE, 0, RW));
    let mut message = MsiInfo::default();
    let interrupt = ok!(interrupt_create_msi(env.authority, at_mut(&mut message)));

    let wait_ready = |ready: u32| {
        (0..5000).any(|_| {
            let done = registers.read(0x1c) & 1 == ready;
            if !done {
                let _ = sleep(now() + MS);
            }
            done
        })
    };
    registers.write(0x14, 0);
    check!(wait_ready(0));
    vectors.write_long(vector, message.address);
    vectors.write(vector + 8, message.data);
    vectors.write(vector + 12, 0);
    space.write(capability, space.read(capability) & !(1 << 30) | 1 << 31);
    // Queues of 16 entries: submissions in page 0, completions in page 1.
    registers.write(0x24, 15 << 16 | 15);
    registers.write_long(0x28, bus);
    registers.write_long(0x30, bus + PAGE);
    registers.write(0x14, 6 << 16 | 4 << 20 | 1);
    check!(wait_ready(1));

    for round in 0..10u32 {
        // Identify the controller, result in page 2.
        let command = [
            6 | round << 16,
            0,
            0,
            0,
            0,
            0,
            (bus + 2 * PAGE) as u32,
            ((bus + 2 * PAGE) >> 32) as u32,
            0,
            0,
            1,
            0,
            0,
            0,
            0,
            0u32,
        ];
        // SAFETY: our DMA memory; the device does not look before the
        // doorbell.
        unsafe {
            ((address + 2 * PAGE) as *mut [u8; 4096]).write_volatile([0; 4096]);
            ((address + u64::from(round) * 64) as *mut [u32; 16]).write_volatile(command);
        }
        fence(Ordering::SeqCst);
        registers.write(0x1000, round + 1);
        ok!(object_wait(interrupt, SIGNALED, now() + 5_000 * MS));
        ok!(interrupt_ack(interrupt));
        // SAFETY: as above.
        let completion = unsafe {
            ((address + PAGE + u64::from(round) * 16) as *const [u32; 4]).read_volatile()
        };
        check!(completion[3] == 1 << 16 | round);
        let stride = 4 << (registers.read(4) & 0xf);
        registers.write(0x1000 + stride, round + 1);
        // SAFETY: as above.
        let serial = unsafe { ((address + 2 * PAGE + 4) as *const [u8; 20]).read_volatile() };
        check!(serial.iter().all(|b| (0x20..0x7f).contains(b)) && serial != [b' '; 20]);
    }
    // Quiet again before the memory goes.
    registers.write(0x14, 0);
    check!(wait_ready(0));
    space.write(capability, space.read(capability) & !(1 << 31));
    space.write(4, space.read(4) & !4);
    ok!(memory_unmap(env.domain, address, 3 * PAGE));
    ok!(handle_close(memory));
    ok!(handle_close(interrupt));
    Ok(())
}

pub fn power_errors(env: &Env) -> Outcome {
    check!(system_power(env.authority, 2) == Err(Error::Invalid));
    check!(system_power(env.domain, 0) == Err(Error::WrongType));
    let weak = ok!(authority_restrict(
        env.authority,
        (authority::ALL & !authority::POWER).into()
    ));
    check!(system_power(weak, 0) == Err(Error::Denied));
    ok!(handle_close(weak));
    Ok(())
}
