//! The folder of the host: what it holds and what of it is chosen. Nothing in
//! it is an object; `exchange.import` of the action service makes objects.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::{Property, Value};
use synordel_appkit::contracts::exchange::Exchange;
use synordel_appkit::contracts::exchange::ExchangeError;
use synordel_appkit::contracts::exchange::exchange::{Problem, SharedFile};
use synordel_appkit::contracts::{IMPORT_MARK, LARGEST_IMPORT, import_mark};
use synordel_appkit::ui::Selection;
use synordel_idl::CallError;
use synordel_rt::Service;

/// Bytes of paths a call names one by one; more are sent as marks.
const NAMED_BYTES: usize = 32 << 10;

/// The argument of `exchange.import` that says which files are meant. Names stay
/// readable for the report as long as they fit into a message.
pub fn chosen_files(paths: Vec<String>) -> Property {
    let bytes: usize = paths.iter().map(|path| path.len() + IMPORT_MARK).sum();
    if bytes <= NAMED_BYTES {
        let files = paths.into_iter().map(Value::Text).collect();
        return crate::act::property("files", Value::List(files));
    }
    let marks = paths.iter().flat_map(|path| import_mark(path)).collect();
    crate::act::property("marks", Value::Bytes(marks))
}

/// How often the folder is read while it is shown.
pub const AGAIN: core::time::Duration = core::time::Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub enum Listing {
    Loading,
    /// The machine shares no folder with its host.
    NoFolder,
    Failed,
    Files {
        files: Rc<Vec<SharedFile>>,
        /// There are more files than are listed.
        truncated: bool,
    },
}

/// Whether a file can become an object; what stands in the way otherwise is
/// shown beside it.
pub fn can_be_imported(file: &SharedFile) -> bool {
    file.problem == Problem::None && file.size <= LARGEST_IMPORT
}

pub async fn list(folder: Rc<Service<Exchange>>) -> Listing {
    let mut files: Vec<SharedFile> = Vec::new();
    loop {
        // No driver runs for a machine without the folder.
        let Ok(client) = folder.client().await else {
            return Listing::NoFolder;
        };
        match client.list(files.len() as u32).await {
            Ok(page) => {
                let more = page.more && !page.files.is_empty();
                files.extend(page.files);
                if !more {
                    return Listing::Files {
                        files: Rc::new(files),
                        truncated: page.truncated,
                    };
                }
            }
            Err(CallError::Service(ExchangeError::NoFolder)) => return Listing::NoFolder,
            Err(_) => return Listing::Failed,
        }
    }
}

/// The folder as the object space knows it.
pub struct Outside {
    service: Rc<Service<Exchange>>,
    pub listing: Listing,
    pub selection: Selection,
}

impl Outside {
    pub fn new(service: Service<Exchange>) -> Outside {
        Outside {
            service: Rc::new(service),
            listing: Listing::Loading,
            selection: Selection::none(),
        }
    }

    pub fn service(&self) -> Rc<Service<Exchange>> {
        self.service.clone()
    }

    pub fn files(&self) -> &[SharedFile] {
        match &self.listing {
            Listing::Files { files, .. } => files,
            _ => &[],
        }
    }

    pub fn chosen(&self) -> impl Iterator<Item = &SharedFile> {
        let files = self.files();
        self.selection.iter().filter_map(|index| files.get(index))
    }

    /// Takes a new listing and keeps the selection on its files.
    pub fn show(&mut self, listing: Listing) {
        let chosen: Vec<String> = self.chosen().map(|file| file.path.clone()).collect();
        let caret = self.selection.caret();
        let caret = caret.and_then(|at| self.files().get(at).map(|file| file.path.clone()));
        self.listing = listing;
        let mut selection = Selection::none();
        let mut at_caret = None;
        for (index, file) in self.files().iter().enumerate() {
            if chosen.contains(&file.path) {
                selection.toggle(index);
            }
            if caret.as_ref() == Some(&file.path) {
                at_caret = Some(index);
            }
        }
        if let Some(at) = at_caret.filter(|at| selection.contains(*at)) {
            selection.set_caret(at);
        }
        self.selection = selection;
    }

    /// What "import" takes: the chosen files, or all. Empty if none of them
    /// can become an object.
    pub fn importable(&self) -> Vec<&SharedFile> {
        match self.selection.is_empty() {
            true => self
                .files()
                .iter()
                .filter(|file| can_be_imported(file))
                .collect(),
            false => self.chosen().filter(|file| can_be_imported(file)).collect(),
        }
    }
}
