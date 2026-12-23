//! What a component really has: a look at every place of its handle table,
//! past the runtime.

use alloc::vec::Vec;

use synordel_rt::abi::{DomainOptions, ObjectType, authority};
use synordel_rt::{Domain, Error, RawHandle, raw};

use crate::{Outcome, check, text};

/// Handles are `use << 16 | place`, see `core/src/object/table.rs`. Uses of a
/// place are few in a component that has just started.
const PLACES: u32 = 256;
const USES: u32 = 32;

pub struct Owned {
    pub handle: RawHandle,
    pub kind: u32,
    pub koid: u64,
}

pub fn handles() -> Vec<Owned> {
    let all = (1..=USES).flat_map(|usage| (0..PLACES).map(move |place| usage << 16 | place));
    all.filter_map(|value| {
        let handle = RawHandle(value);
        let info = raw::handle_inspect(handle).ok()?;
        Some(Owned {
            handle,
            kind: info.object_type,
            koid: info.koid,
        })
    })
    .collect()
}

/// Passes if this component has nothing but its lines to others, the port
/// of its executor and itself.
pub fn has_no_resources() -> Outcome {
    let own = Domain::current().and_then(|own| own.koid()).map_err(text)?;
    let handles = handles();
    check!(!handles.is_empty(), "not even a line to the manager");
    for owned in handles {
        let expected = owned.kind == ObjectType::Channel as u32
            || owned.kind == ObjectType::Port as u32
            || owned.kind == ObjectType::Domain as u32 && owned.koid == own;
        check!(expected, "has an object of type {}", owned.kind);
    }
    Ok(())
}

/// Passes if every authority of this component is good for `allowed` only.
pub fn has_only_authority(allowed: u32) -> Outcome {
    let mut found = 0;
    for owned in handles() {
        if owned.kind != ObjectType::Authority as u32 {
            continue;
        }
        found += 1;
        let handle = owned.handle;
        let options = DomainOptions::default();
        let mut byte = [0];
        let attempts = [
            (
                authority::DOMAINS,
                raw::domain_create(handle, "stolen", &options).map(drop),
            ),
            (
                authority::MMIO,
                raw::memory_create_physical(
                    handle,
                    0xb8000,
                    4096,
                    synordel_rt::abi::CacheMode::Uncached,
                )
                .map(drop),
            ),
            (
                authority::DMA,
                raw::memory_create_dma(handle, 4096).map(drop),
            ),
            (
                authority::INTERRUPTS,
                raw::interrupt_create_msi(handle).map(drop),
            ),
            (
                authority::IO_PORTS,
                raw::io_ports_create(handle, 0x80, 1).map(drop),
            ),
            (
                authority::LOG_READ,
                raw::log_read(handle, &mut byte, 0)
                    .map(drop)
                    .map_err(|(error, _)| error),
            ),
        ];
        for (bit, result) in attempts {
            if allowed & bit == 0 {
                check!(
                    result == Err(Error::Denied),
                    "authority {bit:#x}: {result:?}"
                );
            }
        }
    }
    check!(found > 0, "no authority found");
    Ok(())
}
