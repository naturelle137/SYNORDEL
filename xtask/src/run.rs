//! `cargo xtask run`: the interactive virtual machine.

use std::fs;
use std::path::PathBuf;

use anyhow::{Context, Result, ensure};
use clap::Args;

use crate::image::{self, DataOptions};
use crate::qemu::{Accel, Display, Machine, parse_size};
use crate::{compile, paths};

#[derive(Args)]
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
    #[arg(long, default_value = "gtk")]
    display: Display,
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
        directory,
        system,
        data: Some(data.clone()),
        accel: options.accel.unwrap_or_else(Accel::detect),
        cpus: options.cpus,
        memory_mib: options.memory,
        size: options.size,
        display: options.display,
        terminal: true,
        exit_on_reset: false,
    };
    let status = machine.start()?.wait()?;
    if options.ephemeral {
        fs::remove_file(&data)?;
    }
    // isa-debug-exit reports 2 * value + 1; 0 is an ordinary shutdown.
    ensure!(status.success(), "the machine ended with {status}");
    Ok(())
}
