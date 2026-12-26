//! `cargo xtask run`: the interactive virtual machine.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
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
    // A machine that is thrown away must not take the kept one's disk along.
    let name = match options.ephemeral {
        true => "ephemeral-system.img",
        false => "system.img",
    };
    let system = directory.join(name);
    if options.ephemeral {
        remove(&system)?;
    }
    prepare_system(&source, &system, &options.cmdline)?;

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
        system: system.clone(),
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
        remove(&system)?;
    }
    ensure!(is_success(status), "the machine ended with {status}");
    Ok(())
}

/// Makes `system` the disk to start. The machine writes to it, and an
/// installed update lives there, so it is kept as long as `source` is the image
/// it was made from; `<system>.source` holds the hash of that image. The build
/// result itself stays as it is. An empty `cmdline` is that of the image.
fn prepare_system(source: &Path, system: &Path, cmdline: &str) -> Result<()> {
    let mut hasher = blake3::Hasher::new();
    File::open(source)
        .and_then(|file| hasher.update_reader(file).map(drop))
        .with_context(|| format!("cannot read {}", source.display()))?;
    let hash = hasher.finalize().to_hex();
    let record = system.with_extension("source");
    // A disk without a readable configuration does not start: replace it.
    let keep = fs::read_to_string(&record).is_ok_and(|made_from| made_from == hash.as_str())
        && image::command_line(system).is_ok();
    let disk = match keep {
        true => system.to_owned(),
        false => {
            let new = system.with_extension("new");
            fs::copy(source, &new).with_context(|| format!("cannot copy {}", source.display()))?;
            new
        }
    };
    let cmdline = match cmdline {
        "" => image::command_line(source)?,
        given => given.to_owned(),
    };
    image::set_command_line(&disk, &cmdline)?;
    if !keep {
        fs::rename(&disk, system)?;
        fs::write(&record, hash.as_str())
            .with_context(|| format!("cannot write {}", record.display()))?;
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            Err(error).with_context(|| format!("cannot remove {}", path.display()))
        }
        _ => Ok(()),
    }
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

#[cfg(test)]
mod tests {
    use synordel_boot::config::{BootConfig, Tries};

    use super::*;
    use crate::image::Generation;

    fn disk(path: &Path, generation: u32, command_line: &str) {
        let config = BootConfig {
            default: generation,
            fallback: None,
            tries: Tries::Confirmed,
            command_line,
        };
        let generation = Generation {
            number: generation,
            core: vec![1; 5000],
            bundle: vec![2; 5000],
        };
        image::write_system(path, b"MZ loader", &[generation], &config).unwrap();
    }

    fn generation(path: &Path) -> u32 {
        image::read_system(path).unwrap().1.number
    }

    #[test]
    fn an_installed_update_stays_until_the_image_changes() {
        let directory = std::env::temp_dir().join(format!("synordel-run-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let (source, system) = (directory.join("built.img"), directory.join("system.img"));
        disk(&source, 1, "lang=de");

        prepare_system(&source, &system, "").unwrap();
        assert_eq!(generation(&system), 1);

        // What an installation leaves behind: another default generation.
        disk(&system, 2, "lang=de");
        prepare_system(&source, &system, "").unwrap();
        assert_eq!(generation(&system), 2);

        // The command line is that of this start, not of the one before.
        prepare_system(&source, &system, "lang=en").unwrap();
        assert_eq!(image::command_line(&system).unwrap(), "lang=en");
        prepare_system(&source, &system, "").unwrap();
        assert_eq!(image::command_line(&system).unwrap(), "lang=de");
        assert_eq!(generation(&system), 2);

        // A disk that cannot start is made anew.
        fs::write(&system, b"broken").unwrap();
        prepare_system(&source, &system, "").unwrap();
        assert_eq!(generation(&system), 1);

        disk(&system, 2, "lang=de");
        disk(&source, 3, "lang=de");
        prepare_system(&source, &system, "").unwrap();
        assert_eq!(generation(&system), 3);
        fs::remove_dir_all(&directory).unwrap();
    }
}
