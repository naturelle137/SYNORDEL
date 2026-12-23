//! Flow of the loader on the machine.

mod files;
mod handover;
mod screen;
mod serial;

use alloc::format;
use alloc::string::String;
use alloc::vec;
use core::arch::x86_64::__cpuid_count;
use core::convert::Infallible;
use core::panic::PanicInfo;

use synordel_boot::config::BootConfig;
use synordel_boot::manifest::{BUNDLE, CORE, Manifest};
use synordel_boot::time;
use uefi::prelude::*;
use uefi::proto::console::text::Color;
use uefi::proto::rng::Rng;
use uefi::runtime::{self, ResetType};
use uefi::table::cfg::ConfigTableEntry;
use uefi::{CString16, system};

use files::Partition;
use handover::{Keep, Kernel, Start};
use screen::Screen;
use serial::log;

const CONFIG: &str = "/synordel/boot.conf";

#[entry]
fn main() -> Status {
    serial::init();
    log!("Synordel loader {}", env!("CARGO_PKG_VERSION"));
    // The firmware would reset the machine after five minutes.
    let _ = boot::set_watchdog_timer(0, 0x1_0000, None);
    let Err(message) = run();
    show_error(&message);
    runtime::reset(ResetType::COLD, Status::SUCCESS, None);
    Status::ABORTED
}

fn run() -> Result<Infallible, String> {
    check_processor()?;
    let mut partition = Partition::open()?;
    let file = partition.read(CONFIG, 4096)?;
    let config = BootConfig::parse(&file).map_err(|error| format!("{CONFIG}: {error}"))?;
    let mut screen = Screen::open(config.command_line);
    match &mut screen {
        Some(screen) => screen.splash(),
        None => log!("no usable display"),
    }

    let plan = config.plan();
    if let Some(tries) = plan.new_tries {
        log!(
            "generation {} not confirmed, {tries} tries left",
            plan.first
        );
        // Must reach the disk before the start, otherwise a generation that
        // hangs would be started forever.
        let next = BootConfig {
            tries: synordel_boot::config::Tries::Left(tries),
            ..config
        };
        let data = next.write().map_err(|error| format!("{CONFIG}: {error}"))?;
        if let Err(error) = partition.rewrite(CONFIG, &data) {
            log!("cannot count this try: {error}");
        }
    } else if plan.first != config.default {
        log!(
            "generation {} never confirmed, falling back",
            config.default
        );
    }

    let mut keep = Keep::default();
    let loaded = load(&mut partition, plan.first, &mut screen, &mut keep);
    let (generation, loaded) = match (loaded, plan.second) {
        (Ok(loaded), _) => (plan.first, loaded),
        (Err(error), None) => return Err(error),
        (Err(error), Some(second)) => {
            log!("generation {} not usable: {error}", plan.first);
            log!("falling back to generation {second}");
            keep = Keep::default();
            let loaded = load(&mut partition, second, &mut screen, &mut keep)
                .map_err(|other| format!("{error}\n{other}"))?;
            (second, loaded)
        }
    };
    drop(partition);

    let start = Start {
        kernel: loaded.kernel,
        bundle: loaded.bundle,
        bundle_size: loaded.bundle_size,
        framebuffer: screen.map(|screen| screen.info).unwrap_or_default(),
        acpi_rsdp: find_rsdp().ok_or("the firmware has no ACPI 2.0 tables")?,
        unix_time: read_clock(),
        entropy: gather_entropy(),
        generation,
        command_line: config.command_line,
        giant_pages: __cpuid_count(0x8000_0001, 0).edx & 1 << 26 != 0,
    };
    handover::enter(start, keep)
}

struct Loaded {
    kernel: Kernel,
    bundle: &'static [u8],
    bundle_size: u64,
}

fn load(
    partition: &mut Partition,
    generation: u32,
    screen: &mut Option<Screen>,
    keep: &mut Keep,
) -> Result<Loaded, String> {
    let directory = format!("/synordel/gen-{generation}");
    let path = format!("{directory}/manifest.txt");
    let manifest = Manifest::parse(&partition.read(&path, 4096)?)
        .filter(|manifest| manifest.generation == generation)
        .ok_or_else(|| format!("{path}: not valid"))?;

    let total = manifest.core.size + manifest.bundle.size;
    let mut done = 0;
    let mut progress = |bytes| {
        done += bytes;
        if let Some(screen) = screen {
            screen.progress(done, total);
        }
    };
    let core = partition.verified(format!("{directory}/{CORE}"), manifest.core)?;
    let bundle_file = partition.verified(format!("{directory}/{BUNDLE}"), manifest.bundle)?;

    let mut image = vec![0; manifest.core.size as usize];
    core.load(&mut image, &mut progress)?;
    let kernel = Kernel::place(&image, keep)?;
    let bundle = keep.allocate(manifest.bundle.size as usize)?;
    bundle_file.load(&mut bundle[..manifest.bundle.size as usize], &mut progress)?;
    log!(
        "generation {generation} verified: core {} KiB, bundle {} KiB",
        manifest.core.size / 1024,
        manifest.bundle.size / 1024
    );
    Ok(Loaded {
        kernel,
        bundle,
        bundle_size: manifest.bundle.size,
    })
}

/// Everything the kernel and the components are compiled for.
fn check_processor() -> Result<(), String> {
    let basic = __cpuid_count(1, 0);
    let extended = __cpuid_count(7, 0);
    let amd = __cpuid_count(0x8000_0001, 0);
    let required = [
        ("SSE4.2", basic.ecx, 20),
        ("POPCNT", basic.ecx, 23),
        ("MOVBE", basic.ecx, 22),
        ("FMA", basic.ecx, 12),
        ("F16C", basic.ecx, 29),
        ("XSAVE", basic.ecx, 26),
        ("AVX", basic.ecx, 28),
        ("AVX2", extended.ebx, 5),
        ("BMI1", extended.ebx, 3),
        ("BMI2", extended.ebx, 8),
        ("LZCNT", amd.ecx, 5),
        ("NX", amd.edx, 20),
        ("SMEP", extended.ebx, 7),
        ("SMAP", extended.ebx, 20),
    ];
    let mut missing = String::new();
    for (name, register, bit) in required {
        if register & 1 << bit == 0 {
            missing.push(' ');
            missing.push_str(name);
        }
    }
    if !missing.is_empty() {
        return Err(format!("this processor lacks:{missing}"));
    }
    let cr4: u64;
    // SAFETY: reads a control register, allowed because UEFI applications run
    // in ring 0.
    unsafe { core::arch::asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack)) };
    if cr4 & 1 << 12 != 0 {
        return Err("the firmware uses 5-level paging, which is not supported".into());
    }
    Ok(())
}

fn find_rsdp() -> Option<u64> {
    system::with_config_table(|tables| {
        tables
            .iter()
            .find(|entry| entry.guid == ConfigTableEntry::ACPI2_GUID)
            .map(|entry| entry.address as u64)
    })
}

/// UTC, 0 if the firmware clock is not usable.
fn read_clock() -> u64 {
    let Ok(now) = runtime::get_time() else {
        return 0;
    };
    time::unix(
        (now.year(), now.month(), now.day()),
        (now.hour(), now.minute(), now.second()),
        now.time_zone().unwrap_or(0),
    )
    .unwrap_or(0)
}

/// Zero if the firmware has no random number generator.
fn gather_entropy() -> [u8; 32] {
    let mut entropy = [0; 32];
    let filled = boot::get_handle_for_protocol::<Rng>()
        .and_then(boot::open_protocol_exclusive::<Rng>)
        .and_then(|mut generator| generator.get_rng(None, &mut entropy));
    if filled.is_err() {
        log!("the firmware has no random numbers");
        return [0; 32];
    }
    entropy
}

fn show_error(message: &str) {
    for line in message.lines() {
        log!("error: {line}");
    }
    let text = format!(
        "\r\n  Synordel cannot start.\r\n\r\n  {}\r\n\r\n  Press a key to restart.\r\n",
        message.replace('\n', "\r\n  ")
    );
    system::with_stdout(|out| {
        let _ = out.reset(false);
        let _ = out.set_color(Color::White, Color::Black);
        let _ = out.clear();
        if let Ok(text) = CString16::try_from(text.as_str()) {
            let _ = out.output_string_lossy(&text);
        }
    });
    let key = system::with_stdin(|input| {
        // Keys typed before the message was visible do not count.
        let _ = input.reset(false);
        input.wait_for_key_event()
    });
    match key {
        Ok(event) => {
            let _ = boot::wait_for_event(&[event]);
        }
        // Without a keyboard, leave the message on the screen.
        Err(_) => handover::halt(),
    }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    log!("error: internal error: {info}");
    handover::halt()
}
