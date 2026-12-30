//! Every system contract, one module per file in `contracts/`. All components
//! use these modules, so a type such as `common::ObjectId` exists once.
//!
//! In `storage`, for example: the shared types of the file (`ObjectInfo`),
//! the marker `ObjectStore` and the module `object_store` with `Client`,
//! `Server`, `serve`, `Event`, `EventSender` and the types of the contract.
#![no_std]

extern crate alloc;

// Generated code names this crate from outside, also when it is this crate.
extern crate self as synordel_contracts;

pub use synordel_idl::{
    CallError, ClientEnd, Connection, Contract, SendError, ServeError, ServerEnd, Subscribers, pair,
};

pub mod content;
pub mod draft;
pub mod endpoint;
pub mod link;

macro_rules! contracts {
    ($($module:ident $file:literal),* $(,)?) => {
        $(
            #[allow(clippy::module_inception)]
            pub mod $module {
                synordel_idl::contract!($file);
            }
        )*
        /// Files expanded here; a test compares them with the directory.
        pub const FILES: &[&str] = &[$($file),*];
    };
}

/// Bit of `GrantSpec::mask` of a document: it may also be changed.
pub const DOCUMENT_WRITE: u32 = 1;

/// Largest file of the exchange folder that becomes an object.
pub const LARGEST_IMPORT: u64 = 64 << 20;

/// A file of the exchange folder that ends like this holds what the files of an
/// export cannot say: names, kinds, tags, relations and times.
pub const SIDE_ENDING: &str = ".synordel.toml";

/// Bytes of one mark in the argument `marks` of `exchange.import`.
pub const IMPORT_MARK: usize = 16;

/// Short name of a path of the exchange folder. A message cannot carry the
/// paths of a large selection, it can carry their marks.
pub fn import_mark(path: &str) -> [u8; IMPORT_MARK] {
    let mut mark = [0; IMPORT_MARK];
    mark.copy_from_slice(&blake3::hash(path.as_bytes()).as_bytes()[..IMPORT_MARK]);
    mark
}

contracts! {
    actions "actions.sidl",
    audio "audio.sidl",
    block "block.sidl",
    common "common.sidl",
    components "components.sidl",
    compositor "compositor.sidl",
    display "display.sidl",
    example "example.sidl",
    exchange "exchange.sidl",
    image "image.sidl",
    input "input.sidl",
    intent "intent.sidl",
    links "links.sidl",
    manifest "manifest.sidl",
    media "media.sidl",
    network "network.sidl",
    pci "pci.sidl",
    settings "settings.sidl",
    startup "startup.sidl",
    storage "storage.sidl",
    test "test.sidl",
    update "update.sidl",
}
