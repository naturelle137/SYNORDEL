//! Pixel images.

use crate::geom::Rect;
use alloc::vec;
use alloc::vec::Vec;

/// Owned premultiplied B8G8R8A8 image without padding between rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl Image {
    /// Transparent image.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
        }
    }

    /// `None` if the number of pixels does not fit the size.
    pub fn from_pixels(width: u32, height: u32, pixels: Vec<u32>) -> Option<Self> {
        (pixels.len() == (width as usize).checked_mul(height as usize)?).then_some(Self {
            width,
            height,
            pixels,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    pub fn as_ref(&self) -> ImageRef<'_> {
        ImageRef {
            pixels: &self.pixels,
            width: self.width,
            height: self.height,
            stride: self.width as usize,
        }
    }

    /// Canvas that draws into the image.
    pub fn canvas(&mut self) -> crate::Canvas<'_> {
        crate::Canvas::new(
            &mut self.pixels,
            self.width,
            self.height,
            self.width as usize,
        )
        .expect("the size was checked when the image was made")
    }
}

/// Borrowed image, for example the buffer of another surface.
#[derive(Clone, Copy, Debug)]
pub struct ImageRef<'a> {
    pub(crate) pixels: &'a [u32],
    pub(crate) width: u32,
    pub(crate) height: u32,
    /// Pixels from one row to the next.
    pub(crate) stride: usize,
}

/// Whether `len` pixels hold `height` rows of `width` with `stride`.
pub(crate) fn fits(len: usize, width: u32, height: u32, stride: usize) -> bool {
    if width > i32::MAX as u32 || height > i32::MAX as u32 || stride < width as usize {
        return false;
    }
    if width == 0 || height == 0 {
        return true;
    }
    stride
        .checked_mul(height as usize - 1)
        .and_then(|rows| rows.checked_add(width as usize))
        .is_some_and(|need| need <= len)
}

impl<'a> ImageRef<'a> {
    /// `stride` in pixels. `None` if the memory is too small.
    pub fn new(pixels: &'a [u32], width: u32, height: u32, stride: usize) -> Option<Self> {
        fits(pixels.len(), width, height, stride).then_some(Self {
            pixels,
            width,
            height,
            stride,
        })
    }

    /// From mapped memory with a stride in bytes, as in the compositor
    /// contract. `None` if it is too small or not aligned to 4 bytes.
    pub fn from_bytes(bytes: &'a [u8], width: u32, height: u32, stride: u32) -> Option<Self> {
        if !stride.is_multiple_of(4) {
            return None;
        }
        // SAFETY: every bit pattern is a valid `u32`.
        let (head, pixels, _) = unsafe { bytes.align_to::<u32>() };
        if !head.is_empty() {
            return None;
        }
        Self::new(pixels, width, height, stride as usize / 4)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    /// Part of the image, limited to its bounds.
    pub fn crop(&self, area: Rect) -> ImageRef<'a> {
        let area = area.intersect(&self.bounds());
        if area.is_empty() {
            return ImageRef {
                pixels: &[],
                width: 0,
                height: 0,
                stride: 0,
            };
        }
        ImageRef {
            pixels: &self.pixels[area.y as usize * self.stride + area.x as usize..],
            width: area.w as u32,
            height: area.h as u32,
            stride: self.stride,
        }
    }

    pub fn row(&self, y: u32) -> &'a [u32] {
        let start = y as usize * self.stride;
        &self.pixels[start..start + self.width as usize]
    }
}
