//! `contracts/display.sidl` over a [`Screen`].

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::Rect;
use synordel_contracts::display::Display;
use synordel_contracts::display::display::{self, Context, DisplayError, Mode, Server};
use synordel_contracts::{Connection, Subscribers};
use synordel_rt::sync::{Mutex, Notify};
use synordel_rt::{Access, Mapping, Memory, Startup, exec, info, warn};

use crate::screen::{CURSOR, Gpu, Screen};

/// Two or three are usual; every one of them occupies address space.
const BUFFERS: usize = 4;

struct State<G> {
    screen: Mutex<Screen<G>>,
    clients: Subscribers<display::EventSender>,
}

struct Buffer {
    pixels: Mapping,
    /// Bytes per row.
    stride: usize,
    size: (u32, u32),
}

struct Client<G> {
    state: Rc<State<G>>,
    buffers: RefCell<BTreeMap<u32, Rc<Buffer>>>,
    last: Cell<u32>,
}

/// Provides `synordel.device.Display`. `changes` is raised when the host may
/// want another size.
pub async fn serve<G: Gpu + 'static>(startup: Startup, screen: Screen<G>, changes: Rc<Notify>) {
    let mode = screen.mode();
    info!("display: mode {}x{}", mode.width, mode.height);
    let state = Rc::new(State {
        screen: Mutex::new(screen),
        clients: Subscribers::default(),
    });
    let watched = state.clone();
    exec::spawn(async move {
        loop {
            changes.notified().await;
            let mut screen = watched.screen.lock().await;
            match screen.ask().await {
                Ok(true) => {
                    let mode = screen.mode();
                    info!("display: mode {}x{}", mode.width, mode.height);
                    watched.clients.emit(|client| client.preferred_mode(mode));
                }
                Ok(false) => {}
                Err(error) => warn!("the size of the display is unknown: {error}"),
            }
        }
    });
    startup
        .serve_clients(|client| {
            let connection: Connection<Display> = client.into_end::<Display>().into();
            state.clients.add(connection.events());
            let client = Client {
                state: state.clone(),
                buffers: RefCell::default(),
                last: Cell::new(0),
            };
            display::serve(connection, client)
        })
        .await;
}

impl<G: Gpu> Server for Client<G> {
    async fn mode(&self, _: &Context) -> Mode {
        self.state.screen.lock().await.mode()
    }

    async fn modes(&self, _: &Context) -> Vec<Mode> {
        Vec::from([self.state.screen.lock().await.mode()])
    }

    async fn set_mode(&self, _: &Context, mode: Mode) -> Result<(), DisplayError> {
        match self.state.screen.lock().await.set_mode(&mode) {
            true => Ok(()),
            false => Err(DisplayError::BadMode),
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
        let mode = self.state.screen.lock().await.mode();
        let fits = (width, height) == (mode.width, mode.height)
            && u64::from(stride) >= u64::from(width) * 4
            && stride.is_multiple_of(4);
        if !fits || self.buffers.borrow().len() >= BUFFERS {
            return Err(DisplayError::BadBuffer);
        }
        let stride = stride as usize;
        let pixels = buffer
            .map_range(0, stride * height as usize, Access::Read)
            .map_err(|_| DisplayError::BadBuffer)?;
        let id = self.last.get() + 1;
        self.last.set(id);
        let buffer = Buffer {
            pixels,
            stride,
            size: (width, height),
        };
        self.buffers.borrow_mut().insert(id, Rc::new(buffer));
        Ok(id)
    }

    async fn present(
        &self,
        _: &Context,
        buffer: u32,
        damage: Vec<Rect>,
    ) -> Result<(), DisplayError> {
        let buffer = self.buffers.borrow().get(&buffer).cloned();
        let buffer = buffer.ok_or(DisplayError::BadBuffer)?;
        let mut screen = self.state.screen.lock().await;
        screen
            .present(&buffer.pixels, buffer.stride, buffer.size, &damage)
            .await
            .map_err(|error| {
                warn!("the picture is not shown: {error}");
                DisplayError::Device
            })
    }

    async fn detach_buffer(&self, _: &Context, buffer: u32) -> Result<(), DisplayError> {
        let removed = self.buffers.borrow_mut().remove(&buffer);
        removed.map(|_| ()).ok_or(DisplayError::BadBuffer)
    }

    async fn set_cursor(
        &self,
        _: &Context,
        image: Memory,
        width: u32,
        height: u32,
        hot_x: u32,
        hot_y: u32,
    ) -> Result<(), DisplayError> {
        if width > CURSOR || height > CURSOR {
            return Err(DisplayError::Unsupported);
        }
        let mut pixels = alloc::vec![0; width as usize * height as usize * 4];
        image
            .read(0, &mut pixels)
            .map_err(|_| DisplayError::BadBuffer)?;
        let mut screen = self.state.screen.lock().await;
        match screen
            .set_cursor(&pixels, width, height, (hot_x, hot_y))
            .await
        {
            Ok(true) => Ok(()),
            Ok(false) => Err(DisplayError::Unsupported),
            Err(error) => {
                warn!("the pointer is not shown: {error}");
                Err(DisplayError::Device)
            }
        }
    }

    async fn move_cursor(&self, _: &Context, x: u32, y: u32) {
        self.state.screen.lock().await.move_cursor(x, y).await;
    }
}
