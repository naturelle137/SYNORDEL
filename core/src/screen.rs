//! Text on the framebuffer for the moments when nobody else can draw: missing
//! processor features, a kernel panic, the end of `init`.

use core::fmt::{self, Write};

use synordel_abi::CacheMode;
use synordel_abi::boot::Framebuffer;

use crate::font;
use crate::mm::paging;
use crate::sync::Once;

/// Brand colours Ink and Frost, as `0xRRGGBB`.
const INK: u32 = 0x10_18_20;
const FROST: u32 = 0xf4_f7_fa;
const LIGHT_BLUE: u32 = 0x71_ad_f0;
const MARGIN: usize = 48;

struct Screen {
    pixels: *mut u32,
    info: Framebuffer,
}

// SAFETY: device memory; concurrent writes can only garble pixels.
unsafe impl Send for Screen {}
// SAFETY: as above.
unsafe impl Sync for Screen {}

static SCREEN: Once<Screen> = Once::new();

/// Remembers the framebuffer; draws nothing. Needs the kernel's page tables.
pub fn init(info: &Framebuffer) {
    let bytes = u64::from(info.stride) * u64::from(info.height);
    let usable = info.base != 0
        && info.stride as usize >= info.width as usize * 4
        && info.width as usize > 2 * MARGIN
        && bytes <= info.size;
    if usable {
        let pixels = paging::map_device(info.base, bytes, CacheMode::WriteCombining).cast();
        SCREEN.set(Screen {
            pixels,
            info: *info,
        });
    }
}

impl Screen {
    fn native(&self, colour: u32) -> u32 {
        if self.info.format == 1 {
            (colour & 0xff) << 16 | colour & 0xff00 | colour >> 16
        } else {
            colour
        }
    }

    fn put(&self, x: usize, y: usize, value: u32) {
        if x < self.info.width as usize && y < self.info.height as usize {
            // SAFETY: inside of the mapped framebuffer.
            unsafe {
                self.pixels
                    .byte_add(y * self.info.stride as usize)
                    .add(x)
                    .write_volatile(value);
            }
        }
    }
}

/// Text cursor on the cleared screen.
pub struct Page {
    screen: &'static Screen,
    x: usize,
    y: usize,
    colour: u32,
}

impl Page {
    /// Clears the screen and writes the headline. `None` without a screen.
    pub fn open(title: &str) -> Option<Page> {
        let screen = SCREEN.get()?;
        let ink = screen.native(INK);
        for y in 0..screen.info.height as usize {
            for x in 0..screen.info.width as usize {
                screen.put(x, y, ink);
            }
        }
        let mut page = Page {
            screen,
            x: MARGIN,
            y: MARGIN,
            colour: screen.native(LIGHT_BLUE),
        };
        let _ = writeln!(page, "{title}\n");
        page.colour = screen.native(FROST);
        Some(page)
    }

    fn glyph(&mut self, character: char) {
        let index = (character as usize).wrapping_sub(0x20);
        let glyph = font::GLYPHS
            .get(index)
            .unwrap_or(&font::GLYPHS['?' as usize - 0x20]);
        for (row, bits) in glyph.iter().enumerate() {
            for column in 0..font::WIDTH {
                if bits & 1 << column != 0 {
                    self.screen.put(self.x + column, self.y + row, self.colour);
                }
            }
        }
        self.x += font::WIDTH;
    }
}

impl Write for Page {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            let full = self.x + font::WIDTH + MARGIN > self.screen.info.width as usize;
            if character == '\n' || full {
                self.x = MARGIN;
                self.y += font::HEIGHT;
            }
            if character != '\n' {
                self.glyph(character);
            }
        }
        Ok(())
    }
}
