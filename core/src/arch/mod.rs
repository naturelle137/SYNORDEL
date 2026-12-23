//! x86-64: everything that knows the processor and the platform.

pub mod acpi;
pub mod apic;
pub mod cpu;
pub mod fpu;
pub mod gdt;
pub mod ioapic;
pub mod percpu;
pub mod power;
pub mod smp;
pub mod steal;
pub mod syscall;
pub mod time;
pub mod trap;
pub mod usercopy;
