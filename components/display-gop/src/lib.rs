//! Display driver for the framebuffer of the firmware (Graphics Output
//! Protocol). There is one mode and no signal of the monitor, so showing a
//! picture means copying what has changed. Clients draw into ordinary memory
//! (`contracts/display.sidl`).
#![no_std]

extern crate alloc;

mod copy;
mod screen;

pub use screen::{Geometry, Screen};

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::Rect;
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{self, Context, DisplayError, Mode, Server};
use synordel_rt::{Access, Mapping, Memory, Startup, info};

/// Two or three are usual; every one of them occupies address space.
const BUFFERS: usize = 8;

/// Provides `synordel.device.Display`.
pub async fn run(startup: Startup, screen: Screen) {
    let screen = Rc::new(screen);
    let mode = screen.mode();
    info!("{} x {} pixels", mode.width, mode.height);
    startup
        .serve_clients(|client| {
            let connection = Connection {
                screen: screen.clone(),
                buffers: RefCell::default(),
                last: Cell::new(0),
            };
            display::serve(client.into_end::<Display>(), connection)
        })
        .await;
}

struct Buffer {
    pixels: Mapping,
    /// Bytes per row.
    stride: usize,
}

struct Connection {
    screen: Rc<Screen>,
    buffers: RefCell<BTreeMap<u32, Buffer>>,
    last: Cell<u32>,
}

impl Server for Connection {
    async fn mode(&self, _: &Context) -> Mode {
        self.screen.mode()
    }

    async fn modes(&self, _: &Context) -> Vec<Mode> {
        Vec::from([self.screen.mode()])
    }

    async fn set_mode(&self, _: &Context, mode: Mode) -> Result<(), DisplayError> {
        // Only the firmware could change it, and it does not run any more.
        let current = self.screen.mode();
        if (mode.width, mode.height) == (current.width, current.height) {
            Ok(())
        } else {
            Err(DisplayError::BadMode)
        }
    }

    async fn attach_buffer(
        &self,
        _: &Context,
        buffer: Memory,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<u32, DisplayError> {
        let mode = self.screen.mode();
        let fits = (width, height) == (mode.width, mode.height)
            && u64::from(stride) >= u64::from(width) * 4
            && stride.is_multiple_of(4);
        let mut buffers = self.buffers.borrow_mut();
        if !fits || buffers.len() >= BUFFERS {
            return Err(DisplayError::BadBuffer);
        }
        let stride = stride as usize;
        let pixels = buffer
            .map_range(0, stride * height as usize, Access::Read)
            .map_err(|_| DisplayError::BadBuffer)?;
        let id = self.last.get() + 1;
        self.last.set(id);
        buffers.insert(id, Buffer { pixels, stride });
        Ok(id)
    }

    async fn present(
        &self,
        _: &Context,
        buffer: u32,
        damage: Vec<Rect>,
    ) -> Result<(), DisplayError> {
        let buffers = self.buffers.borrow();
        let buffer = buffers.get(&buffer).ok_or(DisplayError::BadBuffer)?;
        self.screen.show(&buffer.pixels, buffer.stride, &damage);
        Ok(())
    }

    async fn detach_buffer(&self, _: &Context, buffer: u32) -> Result<(), DisplayError> {
        let removed = self.buffers.borrow_mut().remove(&buffer);
        removed.map(|_| ()).ok_or(DisplayError::BadBuffer)
    }

    async fn set_cursor(
        &self,
        _: &Context,
        _: Memory,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
    ) -> Result<(), DisplayError> {
        Err(DisplayError::Unsupported)
    }

    async fn move_cursor(&self, _: &Context, _: u32, _: u32) {}
}
