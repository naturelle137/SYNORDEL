//! `synordel.desktop.ShellControl`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::Size;
use synordel_contracts::compositor::shell_control::{
    self as contract, Context, CreateLayerResult, Edge, Layer, ScreenshotResult, ShellError,
    ThumbnailResult, Window, WindowPlace,
};
use synordel_contracts::compositor::{ShellControl, Theme};
use synordel_contracts::{Connection, ServeError};
use synordel_gfx::Canvas;
use synordel_rt::{Access, Memory, thread};

use super::{Shared, thumbnail};
use crate::desktop::Owner;

struct Server {
    shared: Rc<Shared>,
    owner: Owner,
}

pub async fn serve(
    shared: Rc<Shared>,
    owner: Owner,
    connection: Connection<ShellControl>,
) -> Result<(), ServeError> {
    shared.shells.add(connection.events());
    contract::serve(connection, Server { shared, owner }).await
}

impl contract::Server for Server {
    async fn create_layer(
        &self,
        _: &Context,
        layer: Layer,
        edge: Edge,
        size: Size,
    ) -> Result<CreateLayerResult, ShellError> {
        let owner = self.owner.clone();
        let (id, surface) = self.shared.open(
            |desktop| {
                desktop
                    .create_layer(owner, layer, edge, size)
                    .ok_or(ShellError::BadSize)
            },
            ShellError::BadSize,
        )?;
        Ok(CreateLayerResult { id, surface })
    }

    async fn set_layer_visible(
        &self,
        _: &Context,
        id: u32,
        visible: bool,
    ) -> Result<(), ShellError> {
        self.shared
            .change(|desktop| desktop.set_layer_visible(id, visible))
    }

    async fn windows(&self, _: &Context) -> Vec<Window> {
        self.shared.desktop.borrow().windows()
    }

    async fn focus(&self, _: &Context, id: u64) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.activate(id))
    }

    async fn minimize(&self, _: &Context, id: u64, minimized: bool) -> Result<(), ShellError> {
        self.shared
            .change(|desktop| desktop.minimize(id, minimized))
    }

    async fn maximize(&self, _: &Context, id: u64, maximized: bool) -> Result<(), ShellError> {
        self.shared
            .change(|desktop| desktop.maximize(id, maximized))
    }

    async fn close(&self, _: &Context, id: u64) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.close(id))
    }

    async fn set_context(&self, _: &Context, context: u32) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.set_context(context));
        Ok(())
    }

    async fn move_to_context(&self, _: &Context, id: u64, context: u32) -> Result<(), ShellError> {
        self.shared
            .change(|desktop| desktop.move_to_context(id, context))
    }

    async fn set_theme(&self, _: &Context, theme: Theme) {
        self.shared.change(|desktop| desktop.set_theme(theme));
    }

    async fn set_locale(&self, _: &Context, locale: String, keymap: String) {
        self.shared
            .change(|desktop| desktop.set_locale(&locale, &keymap));
    }

    async fn screenshot(&self, _: &Context) -> ScreenshotResult {
        self.shared.screenshot().unwrap_or_else(|| {
            // Without memory for a picture there is none.
            ScreenshotResult {
                image: Memory::create(1).expect("one page"),
                size: Size::default(),
                stride: 0,
            }
        })
    }

    async fn set_scale(&self, _: &Context, percent: u32) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.set_scale(percent))
    }

    async fn set_motion(&self, _: &Context, enabled: bool) {
        self.shared.change(|desktop| desktop.set_motion(enabled));
    }

    async fn resize_layer(&self, _: &Context, id: u32, size: Size) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.resize_layer(id, size))
    }

    async fn thumbnail(
        &self,
        _: &Context,
        id: u64,
        limit: Size,
    ) -> Result<ThumbnailResult, ShellError> {
        let (pixels, from) = {
            let desktop = self.shared.desktop.borrow();
            let (pixels, size) = desktop.picture(id).ok_or(ShellError::NoSuchWindow)?;
            (pixels.to_vec(), (size.0 as u32, size.1 as u32))
        };
        let to = thumbnail::fit(from, (limit.width, limit.height)).ok_or(ShellError::BadSize)?;
        // Takes milliseconds; pictures of the desktop come first.
        let small = thread::compute("thumbnail", move || thumbnail::shrink(&pixels, from, to))
            .await
            .map_err(|_| ShellError::BadSize)?;
        let image = Memory::create_committed(small.len() * 4)
            .and_then(|memory| {
                let mut mapping = memory.map(Access::ReadWrite)?;
                mapping.as_mut_slice_of::<u32>()[..small.len()].copy_from_slice(&small);
                Ok(memory)
            })
            .map_err(|_| ShellError::BadSize)?;
        Ok(ThumbnailResult {
            image,
            size: Size {
                width: to.0,
                height: to.1,
            },
            stride: to.0 * 4,
        })
    }

    async fn discard(&self, _: &Context, id: u64) -> Result<(), ShellError> {
        self.shared.change(|desktop| desktop.discard(id))
    }

    async fn place_window(
        &self,
        _: &Context,
        component: String,
        instance: u64,
        place: WindowPlace,
    ) {
        self.shared
            .change(|desktop| desktop.place_window(component, instance, place));
    }

    async fn set_key_repeat(&self, _: &Context, delay: u32, rate: u32) -> Result<(), ShellError> {
        self.shared
            .change(|desktop| desktop.set_key_repeat(delay, rate))
    }
}

impl Shared {
    fn screenshot(&self) -> Option<ScreenshotResult> {
        let mut desktop = self.desktop.borrow_mut();
        let screen = desktop.screen();
        let (width, height) = (screen.w as u32, screen.h as u32);
        let image = Memory::create_committed(width as usize * height as usize * 4).ok()?;
        let mut mapping = image.map(Access::ReadWrite).ok()?;
        let pixels = mapping.as_mut_slice_of::<u32>();
        let mut canvas = Canvas::new(pixels, width, height, width as usize)?;
        desktop.draw_screenshot(&mut canvas);
        Some(ScreenshotResult {
            image,
            size: Size { width, height },
            stride: width * 4,
        })
    }
}
