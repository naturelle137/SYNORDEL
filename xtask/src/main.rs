//! `cargo xtask`: everything around building and running Synordel.

mod bench;
mod bundle;
mod clock;
mod compile;
mod gpt;
mod image;
mod keyboard;
mod model;
mod package;
mod paths;
mod peer;
mod qemu;
mod qmp;
mod recording;
mod run;
mod session;
mod shot;
mod symbols;
mod system;
mod test;
mod tone;
mod vnc;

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
    /// Clippy for loader, kernel and components.
    Lint,
    /// Build and assemble the system disk image.
    Image(image::Options),
    /// Make an update package of a system image.
    Package(package::Options),
    /// Create an empty data disk (never overwrites one).
    Data(image::DataOptions),
    /// Start Synordel in a window (QEMU, KVM).
    Run(run::Options),
    /// Run the system tests in QEMU.
    Test(test::Options),
    /// Boot without a window, act like a user, take screenshots.
    Shot(shot::Options),
    /// Measure the system start and the measurements of the guest.
    Bench(bench::Options),
    /// Make the model of the search by meaning from its pinned original.
    Model(model::Options),
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Build(options) => {
            compile::build(&options)?;
        }
        Command::Lint => compile::lint()?,
        Command::Image(options) => {
            let image = image::build(&options)?;
            println!("{}", image.display());
        }
        Command::Package(options) => package::package(&options)?,
        Command::Data(options) => image::create_data(&options)?,
        Command::Run(options) => run::run(&options)?,
        Command::Test(options) => test::test(&options)?,
        Command::Shot(options) => shot::shot(&options)?,
        Command::Bench(options) => bench::bench(&options)?,
        Command::Model(options) => model::model(&options)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_consistent() {
        super::Cli::command().debug_assert();
    }
}
