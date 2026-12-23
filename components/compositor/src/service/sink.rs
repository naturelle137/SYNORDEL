//! `synordel.input.Sink`: what the input drivers send.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use synordel_contracts::input::Sink;
use synordel_contracts::input::sink::{self as contract, Button, Context};
use synordel_contracts::{Connection, ServeError};

use super::Shared;

/// Keys and buttons one driver holds. When it ends, nothing stays pressed.
struct Server {
    shared: Rc<Shared>,
    keys: RefCell<Vec<u16>>,
    buttons: RefCell<Vec<Button>>,
}

pub async fn serve(shared: Rc<Shared>, connection: Connection<Sink>) -> Result<(), ServeError> {
    let events = connection.events();
    let locks = shared.desktop.borrow().locks();
    let _ = events.lights(locks.num, locks.caps, locks.scroll);
    shared.drivers.add(events);
    let server = Server {
        shared,
        keys: RefCell::default(),
        buttons: RefCell::default(),
    };
    contract::serve(connection, server).await
}

/// Notes what is held. False if nothing changes.
fn note<T: PartialEq>(held: &RefCell<Vec<T>>, item: T, down: bool) -> bool {
    let mut held = held.borrow_mut();
    match (held.iter().position(|other| *other == item), down) {
        (None, true) => held.push(item),
        (Some(at), false) => drop(held.swap_remove(at)),
        _ => return false,
    }
    true
}

impl contract::Server for Server {
    async fn key(&self, _: &Context, usage: u16, down: bool) {
        // The page ends there; the list cannot grow without bound.
        if usage < 256 && note(&self.keys, usage, down) {
            self.shared.change(|desktop| desktop.key(usage, down));
        }
    }

    async fn pointer_relative(&self, _: &Context, dx: i32, dy: i32) {
        self.shared
            .change(|desktop| desktop.pointer_relative(dx, dy));
    }

    async fn pointer_absolute(&self, _: &Context, x: u32, y: u32) {
        self.shared.change(|desktop| desktop.pointer_absolute(x, y));
    }

    async fn button(&self, _: &Context, button: Button, down: bool) {
        if note(&self.buttons, button, down) {
            self.shared.change(|desktop| desktop.button(button, down));
        }
    }

    async fn wheel(&self, _: &Context, vertical: i32, horizontal: i32) {
        self.shared
            .change(|desktop| desktop.wheel(vertical, horizontal));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        for key in self.keys.take() {
            self.shared.change(|desktop| desktop.key(key, false));
        }
        for button in self.buttons.take() {
            self.shared.change(|desktop| desktop.button(button, false));
        }
    }
}
