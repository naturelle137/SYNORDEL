//! Display mode and direct drawing into the linear framebuffer.

use alloc::vec::Vec;
use synordel_abi::boot::Framebuffer;
use synordel_boot::{splash, video};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::ProtocolPointer;
use uefi::proto::console::gop::{EdidActive, GraphicsOutput, Mode, PixelFormat};
use uefi::{Handle, system};

use super::serial::log;

static WORDMARK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/splash.a8"));

pub struct Screen {
    pub info: Framebuffer,
}

/// Opens a protocol without taking it away from the firmware console, which
/// is still needed for error messages.
fn open<P: ProtocolPointer + ?Sized>(handle: Handle) -> Option<ScopedProtocol<P>> {
    let params = OpenProtocolParams {
        handle,
        agent: boot::image_handle(),
        controller: None,
    };
    // SAFETY: the loader is the only code running, no driver is unloaded
    // while the protocol is in use.
    unsafe { boot::open_protocol::<P>(params, OpenProtocolAttributes::GetProtocol) }.ok()
}

fn format_of(mode: &Mode) -> Option<u32> {
    match mode.info().pixel_format() {
        PixelFormat::Bgr => Some(0),
        PixelFormat::Rgb => Some(1),
        PixelFormat::Bitmask | PixelFormat::BltOnly => None,
    }
}

fn size_of(mode: &Mode) -> video::Size {
    let (width, height) = mode.info().resolution();
    (width as u32, height as u32)
}

impl Screen {
    /// `None` without a usable display: the system then runs headless.
    pub fn open(command_line: &str) -> Option<Screen> {
        let handles = boot::find_handles::<GraphicsOutput>().ok()?;
        let native = |handle: &Handle| {
            open::<EdidActive>(*handle).and_then(|edid| edid.edid().and_then(video::native_size))
        };
        // The console's combined output has no EDID, the real display has.
        let (handle, native) = handles
            .iter()
            .find_map(|handle| Some((*handle, Some(native(handle)?))))
            .or_else(|| handles.first().map(|handle| (*handle, None)))?;
        let mut gop = open::<GraphicsOutput>(handle)?;

        let modes: Vec<Mode> = gop
            .modes()
            .filter(|mode| format_of(mode).is_some())
            .collect();
        let sizes: Vec<video::Size> = modes.iter().map(size_of).collect();
        let (width, height) = gop.current_mode_info().resolution();
        let requested =
            synordel_boot::config::option(command_line, "video").and_then(video::parse_size);
        if let Some(size) = requested
            && !sizes.contains(&size)
        {
            log!("display has no mode {}x{}", size.0, size.1);
        }
        let index = video::choose(&sizes, requested, native, (width as u32, height as u32))?;
        let mode = &modes[index];
        if let Err(error) = gop.set_mode(mode) {
            log!("cannot set display mode: {error}");
            return None;
        }
        // The firmware console may draw a cursor.
        let _ = system::with_stdout(|out| out.enable_cursor(false));

        let (width, height) = size_of(mode);
        let stride = mode.info().stride() as u32 * 4;
        let mut buffer = gop.frame_buffer();
        let info = Framebuffer {
            base: buffer.as_mut_ptr() as u64,
            size: buffer.size() as u64,
            width,
            height,
            stride,
            format: format_of(mode)?,
        };
        if u64::from(stride) * u64::from(height) > info.size {
            log!("framebuffer is smaller than its mode");
            return None;
        }
        match native {
            Some((w, h)) => log!("display {width}x{height}, native {w}x{h}"),
            None => log!("display {width}x{height}"),
        }
        Some(Screen { info })
    }

    pub fn splash(&mut self) {
        splash::draw(self, WORDMARK);
    }

    /// Progress of the loader's own part, `done` of `total`.
    pub fn progress(&mut self, done: u64, total: u64) {
        let percent = done.saturating_mul(splash::LOADER_PERCENT.into()) / total.max(1);
        splash::progress(self, percent as u32);
    }
}

impl splash::Surface for Screen {
    fn size(&self) -> (u32, u32) {
        (self.info.width, self.info.height)
    }

    fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32) {
        for row in y..y + height {
            for column in x..x + width {
                self.set(column, row, color);
            }
        }
    }

    fn set(&mut self, x: u32, y: u32, color: u32) {
        if x >= self.info.width || y >= self.info.height {
            return;
        }
        let pixel = match self.info.format {
            0 => color,
            _ => color.swap_bytes() >> 8,
        };
        let offset = u64::from(y) * u64::from(self.info.stride) + u64::from(x) * 4;
        // SAFETY: x and y are inside the mode, and `open` has checked that
        // the framebuffer covers stride * height. The firmware maps it.
        unsafe { ((self.info.base + offset) as *mut u32).write_volatile(pixel) }
    }
}
