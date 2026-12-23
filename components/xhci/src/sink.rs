//! What goes to the compositor, and the lights that come from it.

use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::CallError;
use synordel_contracts::input::Sink;
use synordel_contracts::input::sink::{self, Button};
use synordel_contracts::startup::host::HostError;
use synordel_rt::sync::Notify;
use synordel_rt::{Startup, warn};

use crate::hid::{Event, Lights};

/// Connection to the compositor, renewed when that has restarted. Without
/// one, input is lost: nobody could say where it belongs.
#[derive(Default)]
pub struct Output {
    client: RefCell<Option<sink::Client>>,
    /// Where a tablet has pointed last. It speaks only when that changes, so a
    /// new compositor has to learn it from here.
    position: Cell<Option<(u32, u32)>>,
    pub lights: Cell<Lights>,
    /// Wakes one task for each keyboard.
    pub lights_changed: Notify,
}

impl Output {
    /// Keeps the connection for the life of the component.
    pub async fn connect(self: Rc<Self>, startup: Startup) {
        let service = startup.service::<Sink>("compositor");
        loop {
            let client = match service.available().await {
                Ok(client) => client,
                Err(CallError::Service(HostError::NotGranted)) | Err(CallError::Disconnected) => {
                    warn!("no way to the compositor");
                    return;
                }
                Err(_) => continue,
            };
            let mut events = client.events();
            if let Some((x, y)) = self.position.get() {
                let _ = client.pointer_absolute(x, y);
            }
            self.client.replace(Some(client));
            while let Some(sink::Event::Lights {
                num_lock,
                caps_lock,
                scroll_lock,
            }) = events.next().await
            {
                self.lights.set(Lights {
                    num: num_lock,
                    caps: caps_lock,
                    scroll: scroll_lock,
                });
                self.lights_changed.notify_all();
            }
            self.client.replace(None);
        }
    }

    /// Passes on all events and empties the list.
    pub fn send(&self, events: &mut Vec<Event>) {
        let client = self.client.borrow();
        for event in events.drain(..) {
            if let Event::Position(x, y) = event {
                self.position.set(Some((x, y)));
            }
            let Some(client) = &*client else { continue };
            let sent = match event {
                Event::Key(usage, down) => client.key(usage, down),
                Event::Move(dx, dy) => client.pointer_relative(dx, dy),
                Event::Position(x, y) => client.pointer_absolute(x, y),
                Event::Button(number, down) => {
                    let button = match number {
                        0 => Button::Left,
                        1 => Button::Right,
                        2 => Button::Middle,
                        3 => Button::Back,
                        _ => Button::Forward,
                    };
                    client.button(button, down)
                }
                Event::Wheel(vertical, horizontal) => client.wheel(vertical, horizontal),
            };
            // Fails while the compositor restarts; the connection notices.
            let _ = sent;
        }
    }
}
