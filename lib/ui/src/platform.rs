//! The connection to the outside: surface, buffers, input, clipboard, time.

use crate::app::App;
use crate::context::Request;
use crate::input::{Cursor, Input};
use crate::node::NodeId;
use crate::task::BoxFuture;
use crate::ui::{Time, Ui};
use alloc::string::String;
use alloc::vec::Vec;
use core::pin::pin;
use core::task::Poll;
use core::time::Duration;
use synordel_gfx::{Canvas, Rect};

/// Memory to draw the next picture into.
pub struct Buffer<'a> {
    /// The same buffer has the same id each time, a new or resized one a new
    /// id. The toolkit repaints only what changed since it last drew into it.
    pub id: u32,
    /// Premultiplied B8G8R8A8 device pixels.
    pub pixels: &'a mut [u8],
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: u32,
}

/// Implemented once for `contracts/compositor.sidl` and once for tests.
#[allow(async_fn_in_trait)] // One executor per component; nothing is sent.
pub trait Platform {
    /// Current time: monotonic, and nanoseconds since 1970 UTC.
    fn time(&self) -> Time;

    /// Waits for the next input, for a buffer becoming free, or until
    /// `deadline` ([`Input::Wake`]). The future is dropped and asked for again
    /// whenever a task of the application makes progress, so it must not lose
    /// events when dropped. `None` when the surface is gone.
    async fn next(&mut self, deadline: Option<Duration>) -> Option<Input>;

    /// A buffer of this size that is not on screen, `None` while all are
    /// used. The toolkit then waits for [`Input::BufferFree`]: that paces it
    /// to the display.
    fn buffer(&mut self, width: u32, height: u32) -> Option<Buffer<'_>>;

    /// Shows the buffer handed out last; does not wait for the reply.
    fn present(&mut self, id: u32, damage: &[Rect]);

    fn set_title(&mut self, title: &str);
    fn set_cursor(&mut self, cursor: Cursor);
    fn copy(&mut self, text: &str);
    fn paste(&mut self) -> BoxFuture<Option<String>>;
}

enum Next {
    Input(Option<Input>),
    Pasted(NodeId, Option<String>),
    Progress,
}

/// Runs an application until it closes or the surface goes away. Returns it,
/// so that the component can save what is left.
pub async fn run<A: App, P: Platform>(mut ui: Ui<A>, platform: &mut P) -> A {
    let mut pastes: Vec<(NodeId, BoxFuture<Option<String>>)> = Vec::new();
    loop {
        for request in ui.take_requests() {
            match request {
                Request::Title(title) => platform.set_title(&title),
                Request::Cursor(cursor) => platform.set_cursor(cursor),
                Request::Copy(text) => platform.copy(&text),
                Request::Paste(node) => pastes.push((node, platform.paste())),
                Request::Close => return ui.into_app(),
            }
        }
        let surface = ui.surface();
        let time = platform.time();
        let wants_frame = ui.wants_frame(time);
        if wants_frame
            && surface.width > 0
            && surface.height > 0
            && let Some(buffer) = platform.buffer(surface.width as u32, surface.height as u32)
        {
            let id = buffer.id;
            ui.frame(time);
            let damage =
                Canvas::from_bytes(buffer.pixels, buffer.width, buffer.height, buffer.stride)
                    .map(|mut canvas| ui.render(&mut canvas, id));
            // Without damage the buffer stays free for the next frame.
            if let Some(damage) = damage
                && !damage.is_empty()
            {
                platform.present(id, damage.rects());
            }
            // Painting may have asked for something, for example a title.
            continue;
        }
        // A frame that waits for a buffer has no deadline of its own.
        let deadline = ui.deadline(!wants_frame);
        let next = {
            let mut input = pin!(platform.next(deadline));
            core::future::poll_fn(|cx| {
                if ui.poll(cx) {
                    return Poll::Ready(Next::Progress);
                }
                for i in 0..pastes.len() {
                    if let Poll::Ready(text) = pastes[i].1.as_mut().poll(cx) {
                        return Poll::Ready(Next::Pasted(pastes.swap_remove(i).0, text));
                    }
                }
                input.as_mut().poll(cx).map(Next::Input)
            })
            .await
        };
        let time = platform.time();
        match next {
            Next::Input(Some(input)) => ui.input(input, time),
            Next::Input(None) => return ui.into_app(),
            Next::Pasted(node, Some(text)) => ui.pasted(node, &text, time),
            Next::Pasted(_, None) => {}
            Next::Progress => ui.settle_tasks(time),
        }
    }
}
