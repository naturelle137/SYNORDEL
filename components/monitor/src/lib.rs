//! Application "System": what runs, what it needs and what it may access.
//!
//! [`model`] turns samples of the system into rates and histories,
//! [`source`] takes them from the services, [`graph`] lays out who uses whom,
//! and [`view`] shows it. Only [`source`] knows the system, so tests play it.
#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod graph;
pub mod model;
pub mod source;
mod texts;
pub mod view;

use alloc::rc::Rc;

use synordel_appkit::Failure;
use synordel_appkit::contracts::common::Value;
use synordel_rt::Startup;

pub use view::Monitor;

pub async fn run(startup: Startup) -> Result<(), Failure> {
    synordel_appkit::run(startup, |kit| {
        kit.options.icon = "cpu".into();
        kit.options.size = (1080, 700);
        kit.options.min_size = (760, 480);
        let connections = kit.connections().clone();
        // Opened on one page from elsewhere, such as a goal.
        let network = matches!(
            kit.startup().argument("page"),
            Some(Value::Text(page)) if page == "network"
        );
        let monitor = Monitor::new(Rc::new(source::Services::new(kit)), connections);
        if network {
            monitor.on(view::Tab::Network)
        } else {
            monitor
        }
    })
    .await
}
