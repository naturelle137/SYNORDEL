//! `contracts/exchange.sidl` for one client.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::exchange::Exchange;
use synordel_contracts::exchange::exchange::{self, ExchangeError, ListResult, SharedFile};
use synordel_contracts::{Connection, ServeError};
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

pub fn serve<W: Wire + 'static>(
    folder: Rc<Mutex<Folder<W>>>,
    client: Incoming,
) -> impl Future<Output = Result<(), ServeError>> + use<W> {
    let connection: Connection<Exchange> = client.into_end::<Exchange>().into();
    let service = Service {
        folder,
        listing: RefCell::default(),
    };
    exchange::serve(connection, service)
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
