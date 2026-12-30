//! Packages of the exchange folder.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::exchange::Exchange;
use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange::{self, Problem, SharedFile};
use synordel_idl::CallError;
use synordel_rt::{Memory, Rights, Service};
use synordel_update::package::PACKAGE_MAX;

const ENDING: &str = ".update";
/// Packages that are looked at, the newest files first.
const LOOKED_AT: usize = 6;

/// Why the folder or a file of it cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unread {
    NoFolder,
    Gone,
    Unreadable,
}

fn unread(error: &CallError<ExchangeError>) -> Unread {
    match error {
        CallError::Service(ExchangeError::NoFolder) => Unread::NoFolder,
        CallError::Service(ExchangeError::Gone) => Unread::Gone,
        _ => Unread::Unreadable,
    }
}

async fn client(exchange: &Service<Exchange>) -> Result<exchange::Client, Unread> {
    exchange.client().await.map_err(|_| Unread::NoFolder)
}

/// The packages of the folder, newest file first.
pub async fn packages(exchange: &Service<Exchange>) -> Result<Vec<SharedFile>, Unread> {
    let client = client(exchange).await?;
    let mut found = Vec::new();
    let mut skip = 0;
    loop {
        let page = client.list(skip).await.map_err(|error| unread(&error))?;
        skip += page.files.len() as u32;
        let more = page.more && !page.files.is_empty();
        found.extend(page.files.into_iter().filter(|file| {
            file.problem == Problem::None && file.path.to_ascii_lowercase().ends_with(ENDING)
        }));
        if !more {
            break;
        }
    }
    found.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| b.path.cmp(&a.path))
    });
    found.truncate(LOOKED_AT);
    Ok(found)
}

/// The content of the file at `path` of `size` bytes.
pub async fn read(exchange: &Service<Exchange>, path: &str, size: u64) -> Result<Vec<u8>, Unread> {
    if size > PACKAGE_MAX {
        return Err(Unread::Unreadable);
    }
    let client = client(exchange).await?;
    let memory = Memory::create((size as usize).max(1)).map_err(|_| Unread::Unreadable)?;
    let shared = memory
        .duplicate(Rights::SAME)
        .map_err(|_| Unread::Unreadable)?;
    let read = client.read_into(&String::from(path), shared).await;
    let size = read.map_err(|error| unread(&error))?;
    let size = usize::try_from(size).map_err(|_| Unread::Unreadable)?;
    let mut data = Vec::new();
    data.try_reserve_exact(size)
        .map_err(|_| Unread::Unreadable)?;
    data.resize(size, 0);
    memory.read(0, &mut data).map_err(|_| Unread::Unreadable)?;
    Ok(data)
}
