//! Object store engine of Synordel.
//!
//! Objects with random identities, typed properties, versions and relations
//! on a raw block device; no paths and no folders. The engine is a library:
//! the storage service drives it over `contracts/block.sidl` by implementing
//! [`BlockIo`], tests and tools use [`MemDisk`] or a file.
//!
//! All metadata lives in one copy-on-write B+ tree, content in chunks named
//! by their BLAKE3 hash. A transaction writes to free blocks only and becomes
//! real with a single superblock write, so a crash at any point leaves exactly
//! the last committed generation. See `docs/store-format.md`.
//!
//! ```
//! use synordel_store::*;
//! # struct Env;
//! # impl Environment for Env {
//! #     fn now(&self) -> i64 { 1 }
//! #     fn random(&self, out: &mut [u8]) { out.fill(7) }
//! # }
//! # run_ready(async {
//! let disk = MemDisk::new(1024);
//! Store::format(&disk, &Env, FormatOptions::default()).await?;
//! let store = Store::mount(disk, Box::new(Env), Options::default()).await?;
//! let me = |why: &str| Cause::new(Origin::User, "me", why);
//! let note = store.create("text/note", "Übung", "first", vec![], me("")).await?.value;
//! let edit = store.commit(note.id, note.head, "second", me("better")).await?;
//! assert_eq!(store.read(note.id, None).await?, b"second");
//! store.undo(edit.undo, me("")).await?;
//! assert_eq!(store.read(note.id, None).await?, b"first");
//! # Ok::<(), Error>(()) }).unwrap().unwrap();
//! ```
#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

mod cache;
mod chunker;
mod codec;
mod content;
mod error;
mod gc;
mod inner;
mod io;
mod keys;
mod lock;
mod mem;
mod objects;
mod ops;
mod page;
mod query;
mod snapshot;
mod space;
mod store;
mod superblock;
mod text;
mod tree;
mod txn;
mod types;
mod undo;
mod verify;

pub use content::{ContentWriter, StagedContent};
pub use error::{Error, Result};
pub use gc::Progress;
pub use inner::{Condition, DeviceInfo, FormatOptions, Options, probe};
pub use io::{BLOCK_SIZE, BlockIo, Environment, IoError, run_ready};
pub use mem::MemDisk;
pub use store::{Content, Reader, Store, Transaction, View};
pub use superblock::{FORMAT_VERSION, MAX_LABEL};
pub use types::*;
pub use verify::{CheckReport, Verification};
