//! Continues the progress line of the loader until the desktop takes over.

use core::cell::RefCell;

use synordel_boot::splash::{LOADER_PERCENT, Surface, progress};
use synordel_rt::abi::boot::Framebuffer;
use synordel_rt::init::Boot;
use synordel_rt::{Access, Mapping};

/// `None` without a display.
pub struct Splash(RefCell<Option<Screen>>);

struct Screen {
    geometry: Framebuffer,
    pixels: Mapping,
}

impl Splash {
    pub fn new(boot: &Boot) -> Self {
        let geometry = boot.framebuffer;
        let screen = boot
            .framebuffer_memory
            .as_ref()
            .and_then(|memory| memory.map(Access::ReadWrite).ok())
            .map(|pixels| Screen { geometry, pixels });
        Splash(RefCell::new(screen))
    }

    /// `percent` of the components are ready. `None`: somebody else draws from
    /// now on.
    pub fn show(&self, percent: Option<u32>) {
        let mut screen = self.0.borrow_mut();
        match (percent, &mut *screen) {
            (Some(percent), Some(screen)) => {
                let rest = 100 - LOADER_PERCENT;
                progress(screen, LOADER_PERCENT + rest * percent.min(100) / 100);
            }
            _ => *screen = None,
        }
    }
}

impl Surface for Screen {
    fn size(&self) -> (u32, u32) {
        (self.geometry.width, self.geometry.height)
    }

    fn fill(&mut self, x: u32, y: u32, width: u32, height: u32, color: u32) {
        for y in y..y + height {
            for x in x..x + width {
                self.set(x, y, color);
            }
        }
    }

    fn set(&mut self, x: u32, y: u32, color: u32) {
        let [_, red, green, blue] = color.to_be_bytes();
        let pixel = match self.geometry.format {
            0 => [blue, green, red, 0],
            _ => [red, green, blue, 0],
        };
        let offset = y as usize * self.geometry.stride as usize + x as usize * 4;
        // Outside only if the firmware reported a wrong size.
        let _ = self.pixels.write_bytes(offset, &pixel);
    }
}
