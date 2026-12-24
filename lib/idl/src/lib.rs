//! Runtime part of the contracts (`docs/contracts.md`): wire format, client
//! and server core. The types, clients and servers themselves are generated
//! by [`contract!`] and call into this crate.
//!
//! Decoding treats every byte as hostile: lengths, UTF-8, variants, nesting,
//! capability count and trailing data are checked, nothing panics.
#![no_std]

extern crate alloc;

mod client;
mod end;
mod error;
mod server;
pub mod wire;

pub use client::{ClientCore, DecodeEvent, Events};
pub use end::{ClientEnd, Contract, ServerEnd, pair};
pub use error::{CallError, DecodeError, EncodeError, NoError, SendError, ServeError};
pub use server::{
    Answer, Connection, Context, EventCore, MAX_IN_FLIGHT, Request, Subscribers, serve,
};
pub use synordel_idl_macros::contract;
pub use synordel_sys as sys;
pub use wire::{Decode, Decoder, Encode, Encoder};

/// Names used by generated code only.
#[doc(hidden)]
pub mod private {
    pub use alloc::rc::Rc;
    pub use alloc::string::String;
    pub use alloc::vec::Vec;
}
