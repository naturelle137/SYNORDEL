//! The end of a kernel that found itself broken.

use core::fmt::{self, Write};
use core::panic::PanicInfo;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::arch::{cpu, power};
use crate::log::serial;
use crate::screen::Page;
use crate::{init, sched};

static PANICKED: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    static __text_start: u8;
    static __text_end: u8;
}

/// Writes to the serial port and, if there is one, to the screen.
struct Output(Option<Page>);

impl Write for Output {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        serial::emergency(text.as_bytes());
        if let Some(page) = &mut self.0 {
            let _ = page.write_str(text);
        }
        Ok(())
    }
}

#[panic_handler]
fn panic(info: &PanicInfo<'_>) -> ! {
    let rsp: u64;
    // SAFETY: only reads the stack pointer.
    unsafe { core::arch::asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack)) };
    stop(0, rsp, |out| {
        let _ = write!(out, "{}", info.message());
        if let Some(place) = info.location() {
            let _ = write!(out, "\nat {}:{}", place.file(), place.line());
        }
    })
}

/// Stops the machine and reports. `rip` 0 = unknown.
pub fn stop(rip: u64, rsp: u64, describe: impl FnOnce(&mut dyn Write)) -> ! {
    cpu::interrupts_disable();
    if PANICKED.swap(true, Ordering::SeqCst) {
        // Failed while reporting, or two processors at once.
        cpu::halt_forever();
    }
    power::stop_others();
    serial::rescue();
    serial::emergency(b"\n");
    let mut out = Output(Page::open("Synordel Core has stopped"));
    let _ = write!(out, "kernel panic: ");
    describe(&mut out);
    if sched::is_running() {
        let thread = sched::current();
        let _ = write!(
            out,
            "\nthread \"{}\" of \"{}\"",
            thread.name, thread.domain.name
        );
    }
    let _ = write!(out, "\ncalls:");
    if rip != 0 {
        let _ = write!(out, " {rip:#x}");
    }
    return_addresses(rsp, |address| {
        let _ = write!(out, " {address:#x}");
    });
    let _ = writeln!(out);
    if init::is_test() {
        power::exit_test(false);
    }
    cpu::halt_forever()
}

/// Words on the stack that point behind a call instruction. Without frame
/// pointers this contains some stale addresses, but never misses a caller.
fn return_addresses(rsp: u64, mut report: impl FnMut(u64)) {
    const LIMIT: usize = 24;
    let start = &raw const __text_start as u64;
    let end = &raw const __text_end as u64;
    let is_call = |address: u64| {
        if address <= start + 7 || address >= end {
            return false;
        }
        // SAFETY: seven bytes before an address inside the kernel's code.
        let before = unsafe { core::slice::from_raw_parts((address - 7) as *const u8, 7) };
        // `call rel32`, or `call r/m64` with its possible lengths.
        before[2] == 0xe8 || (1..=5).any(|i| before[i] == 0xff && before[i + 1] >> 3 & 7 == 2)
    };
    let is_mapped = |address: u64| crate::mm::paging::translate(cpu::read_cr3(), address).is_some();
    let mut at = rsp & !7;
    if !is_mapped(at) {
        // The stack has overflowed: its last page follows.
        at = at.next_multiple_of(4096);
    }
    // Kernel stacks are at most 64 KiB and end at such a border or earlier;
    // stop at the first page that is not mapped.
    let limit = at + 64 * 1024;
    let mut found = 0;
    let mut mapped = at..at;
    while at < limit && found < LIMIT {
        if !mapped.contains(&at) {
            if !is_mapped(at) {
                return;
            }
            mapped = at..(at + 1).next_multiple_of(4096);
        }
        // SAFETY: the page is mapped, `at` is aligned.
        let word = unsafe { (at as *const u64).read_volatile() };
        if is_call(word) {
            report(word);
            found += 1;
        }
        at += 8;
    }
}
