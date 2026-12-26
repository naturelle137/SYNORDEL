//! `contracts/exchange.sidl` for one client.
//!
//! What is staged belongs to the folder: the action service is the only writer.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::exchange::exchange::{self, ListResult, SharedFile};
use synordel_contracts::exchange::exchange_writer::{self, Found, LookResult};
use synordel_contracts::exchange::{Exchange, ExchangeError, ExchangeWriter};
use synordel_contracts::{Connection, Contract, ServeError};
use synordel_rt::sync::Mutex;
use synordel_rt::{Incoming, Memory};

use crate::folder::Folder;
use crate::p9::Wire;

/// Files and bytes of their paths in one answer; both fit into a message.
const PAGE: usize = 200;
const PAGE_BYTES: usize = 32 << 10;

struct Service<W> {
    folder: Rc<Mutex<Folder<W>>>,
    /// The answer that further pages belong to.
    listing: RefCell<(Vec<SharedFile>, bool)>,
}

pub async fn serve<W: Wire + 'static>(
    folder: Rc<Mutex<Folder<W>>>,
    client: Incoming,
) -> Result<(), ServeError> {
    if client.contract == ExchangeWriter::NAME {
        let connection: Connection<ExchangeWriter> = client.into_end::<ExchangeWriter>().into();
        let result = exchange_writer::serve(connection, Writer(folder.clone())).await;
        // Nobody is left who could name what waits.
        folder.lock().await.discard().await;
        return result;
    }
    let connection: Connection<Exchange> = client.into_end::<Exchange>().into();
    let service = Service {
        folder,
        listing: RefCell::default(),
    };
    exchange::serve(connection, service).await
}

struct Writer<W>(Rc<Mutex<Folder<W>>>);

impl<W: Wire + 'static> exchange_writer::Server for Writer<W> {
    async fn look(
        &self,
        _: &exchange_writer::Context,
        path: String,
    ) -> Result<LookResult, ExchangeError> {
        let (found, size): (Found, u64) = self.0.lock().await.look(&path).await?;
        Ok(LookResult { found, size })
    }

    async fn stage(
        &self,
        _: &exchange_writer::Context,
        path: String,
        data: Memory,
        size: u64,
        replace: bool,
    ) -> Result<(), ExchangeError> {
        let room = data.size().map_err(|_| ExchangeError::Device)? as u64;
        if size > room {
            return Err(ExchangeError::TooLarge);
        }
        let mut folder = self.0.lock().await;
        folder
            .stage(&path, size, replace, |offset, part| {
                data.read(offset as usize, part).is_ok()
            })
            .await
    }

    async fn publish(&self, _: &exchange_writer::Context) -> Result<(), ExchangeError> {
        self.0.lock().await.publish().await
    }

    async fn discard(&self, _: &exchange_writer::Context) {
        self.0.lock().await.discard().await;
    }
}

fn page(files: &[SharedFile], skip: usize) -> (Vec<SharedFile>, bool) {
    let rest = files.get(skip..).unwrap_or_default();
    let mut bytes = 0;
    let fitting = rest.iter().take(PAGE).take_while(|file| {
        bytes += file.path.len() + 32;
        bytes <= PAGE_BYTES
    });
    let page: Vec<SharedFile> = fitting.cloned().collect();
    let more = page.len() < rest.len();
    (page, more)
}

impl<W: Wire + 'static> exchange::Server for Service<W> {
    async fn list(&self, _: &exchange::Context, skip: u32) -> Result<ListResult, ExchangeError> {
        if skip == 0 {
            let listing = self.folder.lock().await.list().await?;
            self.listing.replace(listing);
        }
        let listing = self.listing.borrow();
        let (files, more) = page(&listing.0, skip as usize);
        Ok(ListResult {
            files,
            more,
            truncated: listing.1,
        })
    }

    async fn read_into(
        &self,
        _: &exchange::Context,
        path: String,
        data: Memory,
    ) -> Result<u64, ExchangeError> {
        let size = data.size().map_err(|_| ExchangeError::Device)? as u64;
        let mut folder = self.folder.lock().await;
        folder
            .read(&path, size, |offset, part| {
                data.write(offset as usize, part).is_ok()
            })
            .await
    }
}
