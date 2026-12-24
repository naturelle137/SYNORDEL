//! Events: one bit that threads and ports can wait for.

use alloc::sync::Arc;

use synordel_abi::{Error, Result};

use super::Header;

pub struct Event {
    pub header: Header,
}

impl Event {
    pub fn new() -> Result<Arc<Event>> {
        Arc::try_new(Event {
            header: Header::new(),
        })
        .map_err(|_| Error::NoMemory)
    }
}
