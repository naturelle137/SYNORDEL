//! `synordel.desktop.Links`: the trusted part behind the links of a text.
//!
//! An application with a document holds nothing but that document. What it
//! links to is chosen here, in a popup the application sees nothing of, and
//! the choice is recorded as the relation [`KIND`] from the document to the
//! object. That relation is the whole grant: without it an id in a text says
//! nothing. Which document a client has is what the component manager says.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod picker;
mod service;
mod texts;

use synordel_appkit::{Failure, Kit};
use synordel_rt::Startup;

pub use service::{KIND, run_service};

pub async fn run(startup: Startup) -> Result<(), Failure> {
    let kit = Kit::new(startup)?;
    run_service(kit).await;
    Ok(())
}
