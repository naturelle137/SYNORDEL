//! Content of objects in memory of the client's own, and results of any size.

use alloc::vec::Vec;

use synordel_idl::CallError;
use synordel_sys::Memory;

use crate::storage::{ObjectInfo, Query, StoreError, VersionId, data_object, object_store};

/// What is asked for first: enough for almost every text.
const FIRST: u64 = 64 << 10;
/// Attempts at a head that grows, or at a result that is not kept.
const ATTEMPTS: usize = 5;

/// Version `id`, or the head when absent, in memory charged to the caller, and
/// its size. No memory if it is longer than `limit`.
pub async fn fetch(
    object: &data_object::Client,
    version: Option<VersionId>,
    limit: u64,
) -> Result<(Option<Memory>, u64), CallError<StoreError>> {
    let mut room = FIRST.min(limit).max(1);
    for _ in 0..ATTEMPTS {
        let length = usize::try_from(room).map_err(|_| CallError::Service(StoreError::Invalid))?;
        let memory = Memory::create(length).map_err(CallError::Kernel)?;
        let own = memory
            .duplicate(synordel_sys::Rights::SAME)
            .map_err(CallError::Kernel)?;
        let size = object.content_into(version, own).await?;
        if size <= room {
            return Ok((Some(memory), size));
        }
        if size > limit {
            return Ok((None, size));
        }
        room = size;
    }
    Err(CallError::Service(StoreError::Conflict))
}

/// All objects that match, as they were at one moment, however many messages
/// that takes. Stops after the page that reaches `most`.
pub async fn query_all(
    store: &object_store::Client,
    query: &Query,
    most: usize,
) -> Result<Vec<ObjectInfo>, CallError<StoreError>> {
    let mut attempts = 1;
    'read: loop {
        let mut found = Vec::new();
        let mut generation = 0;
        loop {
            let skip = found.len() as u32;
            let page = match store.query_at(query, skip, generation).await {
                Ok(page) => page,
                Err(CallError::Service(StoreError::Conflict)) if attempts < ATTEMPTS => {
                    attempts += 1;
                    continue 'read;
                }
                Err(error) => return Err(error),
            };
            let is_last = !page.more || page.objects.is_empty();
            generation = page.generation;
            found.extend(page.objects);
            if is_last || found.len() >= most {
                return Ok(found);
            }
        }
    }
}
