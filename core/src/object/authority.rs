//! Explicit permission for privileged operations.

use alloc::sync::Arc;

use synordel_abi::{Error, Result};

use super::Header;

pub struct Authority {
    pub header: Header,
    /// Bits of `synordel_abi::authority`.
    pub bits: u32,
}

impl Authority {
    pub fn new(bits: u32) -> Result<Arc<Authority>> {
        Arc::try_new(Authority {
            header: Header::new(),
            bits,
        })
        .map_err(|_| Error::NoMemory)
    }
}
