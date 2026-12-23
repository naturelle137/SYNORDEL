//! `cargo xtask`: everything around building and running Synordel.

mod bundle;
mod compile;
mod gpt;
mod image;
mod paths;
mod qemu;
mod qmp;
mod run;

use anyhow::Result;
use clap::{Parser, Subcommand};

/// Build, image, virtual machine and system tests of Synordel.
#[derive(Parser)]
#[command(name = "cargo xtask", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Compile kernel, loader and all components.
    Build(compile::Options),
    /// Build and assemble the system disk image.
    Image(image::Options),
    /// Create an empty data disk (never overwrites one).
    Data(image::DataOptions),
    /// Start Synordel in a window (QEMU, KVM).
    Run(run::Options),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build(options) => {
            compile::build(&options)?;
        }
        Command::Image(options) => {
            let image = image::build(&options)?;
            println!("{}", image.display());
        }
        Command::Data(options) => image::create_data(&options)?,
        Command::Run(options) => run::run(&options)?,
    }
    Ok(())
}
