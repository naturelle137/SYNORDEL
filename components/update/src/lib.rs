//! Updates of the system (`contracts/update.sidl`): finds packages in the
//! exchange folder, writes one next to the running version and confirms the
//! start of a new one. What happens on the disk is in `lib/update`.
//!
//! Grants: `disk` (virtio disks, of which the one with a system is used),
//! `exchange`, `manifest` (the running version), `key` (whose packages are
//! trusted, empty for nobody), `boot` (the running generation).
#![no_std]

extern crate alloc;

mod disk;
mod folder;
mod service;

use synordel_contracts::manifest::Manifest;
use synordel_idl::wire;
use synordel_rt::{Access, Memory, Startup};
use synordel_update::Version;

/// Why the component cannot go on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Failure(pub &'static str);

/// What is known from the start on.
struct Machine {
    version: Version,
    generation: u32,
    key: Option<[u8; 32]>,
}

fn bundle_entry(startup: &Startup, name: &str, size: &str) -> Option<(Memory, usize)> {
    let memory = startup.take::<Memory>(name).ok()?;
    let size = startup.number::<usize>(size)?;
    Some((memory, size))
}

fn machine(startup: &Startup) -> Option<Machine> {
    let (memory, size) = bundle_entry(startup, "manifest", "manifest.size")?;
    let mapping = memory.map_range(0, size, Access::Read).ok()?;
    let manifest: Manifest = wire::from_bytes(mapping.as_slice()).ok()?;
    let key = bundle_entry(startup, "key", "key.size").and_then(|(memory, size)| {
        let mut key = [0; 32];
        (size == key.len() && memory.read(0, &mut key).is_ok()).then_some(key)
    });
    Some(Machine {
        version: Version::parse(&manifest.version)?,
        generation: startup.number("boot.generation")?,
        key,
    })
}

pub async fn run(startup: Startup) -> Result<(), Failure> {
    let machine = machine(&startup).ok_or(Failure("the running version is not known"))?;
    service::serve(startup, machine).await;
    Ok(())
}
