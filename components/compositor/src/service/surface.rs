//! `synordel.desktop.Surface`: buffers, pictures, clipboard.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use synordel_contracts::common::{ObjectId, Rect, Size};
use synordel_contracts::compositor::surface::{
    self as contract, Context, LargeText, State, SurfaceError,
};
use synordel_contracts::compositor::{CursorShape, Surface};
use synordel_contracts::{ClientEnd, Connection, ServeError};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Pod, warn};

use super::Shared;
use crate::desktop::{Format, Id, Source, from_contract};

/// Two or three are usual.
const BUFFERS: usize = 8;
/// Longest text of the clipboard.
const LONGEST_TEXT: u64 = 16 << 20;

struct Buffer {
    memory: Memory,
    format: Format,
}

impl Source for Memory {
    fn read(&self, offset: usize, buffer: &mut [u32]) -> bool {
        Memory::read(self, offset, bytes_of(buffer)).is_ok()
    }
}

/// The bytes of pixels, for the kernel to write to.
fn bytes_of<T: Pod>(values: &mut [T]) -> &mut [u8] {
    let length = core::mem::size_of_val(values);
    // SAFETY: the same memory, borrowed exclusively; every bit pattern is a
    // valid `Pod`.
    unsafe { core::slice::from_raw_parts_mut(values.as_mut_ptr().cast(), length) }
}

struct Server {
    shared: Rc<Shared>,
    id: Id,
    buffers: RefCell<BTreeMap<u32, Buffer>>,
    last: Cell<u32>,
    /// One picture after the other: a component cannot get ahead of the
    /// display.
    turn: Mutex<()>,
}

pub async fn serve(
    shared: Rc<Shared>,
    id: Id,
    connection: Connection<Surface>,
) -> Result<(), ServeError> {
    let server = Server {
        shared,
        id,
        buffers: RefCell::default(),
        last: Cell::new(0),
        turn: Mutex::new(()),
    };
    contract::serve(connection, server).await
}

impl contract::Server for Server {
    async fn state(&self, _: &Context) -> State {
        let state = self.shared.change(|desktop| desktop.ask_state(self.id));
        // A surface that is about to end has no state any more.
        state.unwrap_or_default()
    }

    async fn attach_buffer(
        &self,
        _: &Context,
        buffer: Memory,
        width: u32,
        height: u32,
        stride: u32,
    ) -> Result<u32, SurfaceError> {
        let format = Format {
            width,
            height,
            stride,
        };
        let size = format.size().ok_or(SurfaceError::BadBuffer)?;
        let fits = buffer.size().is_ok_and(|memory| memory >= size);
        let mut buffers = self.buffers.borrow_mut();
        if !fits || buffers.len() >= BUFFERS || !self.shared.desktop.borrow().accepts(format) {
            return Err(SurfaceError::BadBuffer);
        }
        let id = self.last.get().wrapping_add(1);
        self.last.set(id);
        buffers.insert(
            id,
            Buffer {
                memory: buffer,
                format,
            },
        );
        Ok(id)
    }

    async fn detach_buffer(&self, _: &Context, buffer: u32) -> Result<(), SurfaceError> {
        let removed = self.buffers.borrow_mut().remove(&buffer);
        removed.map(drop).ok_or(SurfaceError::BadBuffer)
    }

    async fn commit(
        &self,
        _: &Context,
        buffer: u32,
        damage: Vec<Rect>,
    ) -> Result<(), SurfaceError> {
        let _turn = self.turn.lock().await;
        {
            let buffers = self.buffers.borrow();
            let buffer = buffers.get(&buffer).ok_or(SurfaceError::BadBuffer)?;
            let damage = damage.iter().map(from_contract);
            self.shared
                .change(|desktop| desktop.commit(self.id, &buffer.memory, buffer.format, damage))?;
        }
        self.shared.presented(self.id).await;
        Ok(())
    }

    async fn set_title(&self, _: &Context, title: String) {
        self.shared
            .change(|desktop| desktop.set_title(self.id, &title));
    }

    async fn set_cursor(&self, _: &Context, shape: CursorShape) {
        self.shared
            .change(|desktop| desktop.set_cursor(self.id, shape));
    }

    async fn create_popup(
        &self,
        _: &Context,
        anchor: Rect,
        size: Size,
    ) -> Result<ClientEnd<Surface>, SurfaceError> {
        let anchor = from_contract(&anchor);
        self.shared
            .open(
                |desktop| desktop.create_popup(self.id, anchor, size),
                SurfaceError::BadState,
            )
            .map(|(_, client)| client)
    }

    async fn copy(&self, _: &Context, text: String) {
        self.take_text(text);
    }

    async fn paste(&self, _: &Context) -> Option<String> {
        let text = self.shared.change(|desktop| desktop.paste(self.id))?;
        Some(String::from(&*text))
    }

    async fn set_subtitle(&self, _: &Context, text: String) {
        self.shared
            .change(|desktop| desktop.set_subtitle(self.id, &text));
    }

    async fn set_object(&self, _: &Context, object: Option<ObjectId>, icon: String) {
        self.shared
            .change(|desktop| desktop.set_object(self.id, object, &icon));
    }

    async fn copy_large(&self, _: &Context, text: LargeText) -> Result<(), SurfaceError> {
        let length = usize::try_from(text.length)
            .ok()
            .filter(|length| *length as u64 <= LONGEST_TEXT)
            .ok_or(SurfaceError::BadBuffer)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(length)
            .map_err(|_| SurfaceError::BadBuffer)?;
        bytes.resize(length, 0);
        if !bytes.is_empty() {
            text.text
                .read(0, &mut bytes)
                .map_err(|_| SurfaceError::BadBuffer)?;
        }
        let text = String::from_utf8(bytes).map_err(|_| SurfaceError::BadBuffer)?;
        self.take_text(text);
        Ok(())
    }

    async fn paste_large(&self, _: &Context) -> Option<LargeText> {
        let text = self.shared.change(|desktop| desktop.paste(self.id))?;
        let memory = Memory::create_committed(text.len().max(1)).ok()?;
        if !text.is_empty() {
            memory.write(0, text.as_bytes()).ok()?;
        }
        Some(LargeText {
            text: memory,
            length: text.len() as u64,
        })
    }
}

impl Server {
    fn take_text(&self, text: String) {
        let taken = self
            .shared
            .change(|desktop| desktop.copy(self.id, text.into()));
        if !taken {
            warn!("a component has tried to copy without the user");
        }
    }
}
