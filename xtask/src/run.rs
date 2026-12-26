//! `cargo xtask run`: the interactive virtual machine.

use std::fs;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde_json::json;

use crate::clock::Clock;
use crate::image::{self, DataOptions};
use crate::qemu::{Accel, Display, Machine, Network, Sound, Video, is_success, parse_size};
use crate::qmp::Qmp;
use crate::session::{FIRMWARE_ATTEMPTS, FIRMWARE_LIMIT, LOADER, Log, patience};
use crate::{compile, paths};

#[derive(Args)]
#[group(skip)]
pub struct Options {
    #[command(flatten)]
    compile: compile::Options,
    /// Start this image instead of building one.
    #[arg(long)]
    image: Option<PathBuf>,
    /// Data disk; created if missing. Default `build/vm/data.img`.
    #[arg(long)]
    data: Option<PathBuf>,
    /// Forget everything that is written to the data disk.
    #[arg(long, conflicts_with = "data")]
    ephemeral: bool,
    /// Command line for kernel and init.
    #[arg(long, default_value = "")]
    cmdline: String,
    /// Size of the display.
    #[arg(long, default_value = "1600x1000", value_parser = parse_size)]
    size: (u32, u32),
    #[arg(long, default_value_t = 4)]
    cpus: u32,
    /// MiB
    #[arg(long, default_value_t = 2048)]
    memory: u32,
    /// Default: KVM if available.
    #[arg(long)]
    accel: Option<Accel>,
    /// Default: `sdl` if QEMU has it, else `gtk`.
    #[arg(long)]
    display: Option<Display>,
    /// Without network adapter. Otherwise the machine reaches the network of
    /// the host.
    #[arg(long)]
    no_network: bool,
    /// Folder of this computer whose files the guest may import; it cannot
    /// change them.
    #[arg(long, value_name = "DIR")]
    share: Option<PathBuf>,
}

pub fn run(options: &Options) -> Result<()> {
    let source = match &options.image {
        Some(image) => image.clone(),
        None => image::build(&image::Options {
            compile: options.compile.clone(),
            ..Default::default()
        })?,
    };
    let directory = paths::machine();
    fs::create_dir_all(&directory)?;
    // The loader writes to the system disk; the build result stays as it is.
    let system = directory.join("system.img");
    let temporary = directory.join("system.new");
    fs::copy(&source, &temporary).with_context(|| format!("cannot copy {}", source.display()))?;
    if !options.cmdline.is_empty() {
        image::set_command_line(&temporary, &options.cmdline)?;
    }
    fs::rename(&temporary, &system)?;

    let data = match (&options.data, options.ephemeral) {
        (Some(path), _) => path.clone(),
        (None, true) => directory.join("ephemeral.img"),
        (None, false) => directory.join("data.img"),
    };
    if options.ephemeral && data.exists() {
        fs::remove_file(&data)?;
    }
    if !data.exists() {
        image::create_data(&DataOptions {
            path: data.clone(),
            size: 16,
        })?;
    }

    let machine = Machine {
        network: (!options.no_network).then_some(Network::User),
        flushes: true,
        directory,
        system,
        data: Some(data.clone()),
        system_log: None,
        data_log: None,
        unreadable: Vec::new(),
        disks: Vec::new(),
        accel: options.accel.unwrap_or_else(Accel::detect),
        cpus: options.cpus,
        memory_mib: options.memory,
        size: options.size,
        video: Video::Virtio,
        display: options.display.unwrap_or_else(Display::of_host),
        terminal: true,
        exit_on_reset: false,
        devices: Vec::new(),
        sound: Sound::of_host(),
        share: options.share.clone(),
    };
    let mut running = machine.start()?;
    let process = running.id();
    thread::spawn(move || guard_firmware(&machine, process));
    let status = running.wait()?;
    if options.ephemeral {
        fs::remove_file(&data)?;
    }
    ensure!(is_success(status), "the machine ended with {status}");
    Ok(())
}

/// Resets the machine if the firmware hangs, see [`FIRMWARE_LIMIT`].
fn guard_firmware(machine: &Machine, process: u32) {
    let mut clock = Clock::new(process);
    let mut log = Log::new(machine.serial_log());
    for _ in 1..FIRMWARE_ATTEMPTS {
        let limit = clock.now() + FIRMWARE_LIMIT * patience(machine.accel);
        while clock.now() < limit {
            // Without a readable log there is nothing to decide on.
            if log.update().is_err() || log.find(LOADER) {
                return;
            }
            thread::sleep(Duration::from_millis(200));
        }
        eprintln!("note: the firmware hangs, resetting the machine");
        let reset = Qmp::connect(&machine.qmp_socket(), Duration::from_secs(5))
            .and_then(|mut qmp| qmp.execute("system_reset", json!({})));
        if let Err(error) = reset {
            eprintln!("cannot reset the machine: {error:#}");
            return;
        }
    }
}
