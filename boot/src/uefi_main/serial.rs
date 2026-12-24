//! COM1 without firmware: the firmware console would also write to the
//! screen and destroy the splash, and it is gone after the boot services.

use core::arch::asm;
use core::fmt::{self, Write};

const PORT: u16 = 0x3f8;

fn write_port(port: u16, value: u8) {
    // SAFETY: COM1 registers; a write has no effect on memory, and without
    // a device at the address it is ignored.
    unsafe { asm!("out dx, al", in("dx") port, in("al") value, options(nomem, nostack)) }
}

fn read_port(port: u16) -> u8 {
    let value;
    // SAFETY: reading the line status register of COM1 has no side effects
    // that matter here; a missing device reads as 0xff.
    unsafe { asm!("in al, dx", in("dx") port, out("al") value, options(nomem, nostack)) }
    value
}

/// 115200 baud, 8N1, FIFO on, no interrupts.
pub fn init() {
    for (register, value) in [(1, 0), (3, 0x80), (0, 1), (1, 0), (3, 3), (2, 7), (4, 3)] {
        write_port(PORT + register, value);
    }
}

pub struct Serial;

impl Write for Serial {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for byte in text.bytes() {
            if byte == b'\n' {
                send(b'\r');
            }
            send(byte);
        }
        Ok(())
    }
}

fn send(byte: u8) {
    // Bounded: a broken port must not stop the start.
    for _ in 0..100_000 {
        if read_port(PORT + 5) & 0x20 != 0 {
            break;
        }
    }
    write_port(PORT, byte);
}

macro_rules! log {
    ($($part:tt)*) => {{
        use core::fmt::Write;
        // Writing to the port cannot fail.
        let _ = writeln!($crate::uefi_main::serial::Serial, "loader: {}", format_args!($($part)*));
    }};
}
pub(crate) use log;
