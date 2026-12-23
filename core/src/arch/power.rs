//! Switching off, resetting and leaving the virtual machine.

use synordel_abi::CacheMode;
use synordel_abi::PowerAction;

use super::acpi::{Location, PowerRegisters};
use super::{apic, cpu, percpu, time, trap};
use crate::mm::paging;
use crate::sync::Once;

const CONTROL_ACPI: u16 = 1 << 0;
const SLEEP_ENABLE: u16 = 1 << 13;

static REGISTERS: Once<PowerRegisters> = Once::new();

pub fn init(registers: PowerRegisters) {
    REGISTERS.set(registers);
}

/// Halts all other processors for good.
pub fn stop_others() {
    trap::STOPPING.store(true, core::sync::atomic::Ordering::SeqCst);
    if percpu::count() > 1 {
        apic::send_nmi_to_others();
        time::spin(1_000_000);
    }
}

/// Performs the action; returns only if the machine does not react.
pub fn perform(action: PowerAction) {
    cpu::interrupts_disable();
    stop_others();
    if let Some(registers) = REGISTERS.get() {
        match action {
            PowerAction::Shutdown => switch_off(registers),
            PowerAction::Reboot => reset(registers),
        }
    }
    if action == PowerAction::Reboot {
        // SAFETY: the reset control register of PC chipsets, then the
        // keyboard controller's reset line. Nothing runs any more.
        unsafe {
            cpu::outb(0xcf9, 0x02);
            time::spin(1_000);
            cpu::outb(0xcf9, 0x06);
            time::spin(50_000_000);
            cpu::outb(0x64, 0xfe);
            time::spin(50_000_000);
        }
    }
}

fn switch_off(registers: &PowerRegisters) {
    let (Some((a, b)), [Some(control_a), control_b]) = (registers.off, registers.control) else {
        crate::log!("power: the firmware names no way to switch off");
        return;
    };
    // SAFETY: registers and values come from the firmware tables; all other
    // processors are stopped.
    unsafe {
        if let Some((command, enable)) = registers.enable
            && cpu::inw(control_a) & CONTROL_ACPI == 0
        {
            cpu::outb(command, enable);
            let end = time::now() + 1_000_000_000;
            while cpu::inw(control_a) & CONTROL_ACPI == 0 && time::now() < end {
                cpu::pause();
            }
        }
        for (port, kind) in [(Some(control_a), a), (control_b, b)] {
            if let Some(port) = port {
                let rest = cpu::inw(port) & !(7 << 10);
                cpu::outw(port, rest | u16::from(kind & 7) << 10 | SLEEP_ENABLE);
            }
        }
        time::spin(1_000_000_000);
    }
}

fn reset(registers: &PowerRegisters) {
    // SAFETY: as in `switch_off`.
    unsafe {
        match registers.reset {
            Some((Location::Port(port), value)) => cpu::outb(port, value),
            Some((Location::Memory(address), value)) => {
                paging::map_device(address, 1, CacheMode::Uncached).write_volatile(value);
            }
            None => return,
        }
    }
    time::spin(50_000_000);
}

/// Ends QEMU through its test device; without one the machine halts.
pub fn exit_test(success: bool) -> ! {
    // SAFETY: the port is unused on real machines.
    unsafe { cpu::outl(0xf4, if success { 0x10 } else { 0x11 }) };
    cpu::interrupts_disable();
    stop_others();
    cpu::halt_forever()
}
