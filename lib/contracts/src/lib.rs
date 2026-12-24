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

contracts! {
    actions "actions.sidl",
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
    manifest "manifest.sidl",
    pci "pci.sidl",
    settings "settings.sidl",
    startup "startup.sidl",
    storage "storage.sidl",
    test "test.sidl",
}
