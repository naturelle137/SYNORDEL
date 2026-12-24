//! The compositor's own copy of what a component has drawn.
//!
//! A component may take its memory back, change it at any time or claim a
//! wrong size. So nothing of it is ever mapped here: the kernel copies the
//! damaged rows, and everything afterwards works on this copy.

use alloc::vec::Vec;

use synordel_gfx::{ImageRef, Rect};

/// Memory with the pixels of a component. False if it cannot be read.
pub trait Source {
    fn read(&self, offset: usize, buffer: &mut [u32]) -> bool;
}

/// Layout of a buffer; checked before anything is read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: u32,
}

impl Format {
    /// Bytes the buffer needs, `None` if the numbers make no sense.
    pub fn size(&self) -> Option<usize> {
        let row = u64::from(self.width) * 4;
        let stride = u64::from(self.stride);
        if self.width == 0 || self.height == 0 || stride < row || !stride.is_multiple_of(4) {
            return None;
        }
        // At most 2^64 - 2^33 + 1.
        usize::try_from(stride * u64::from(self.height - 1) + row).ok()
    }
}

/// Copying single rows costs one call of the kernel each; from this share of
/// the row on whole rows are read at once. In 1/8.
const WHOLE_ROWS: i32 = 4;
/// Pixels copied with one call. Bounds the time without a chance to do
/// something else in the kernel.
const AT_ONCE: usize = 256 * 1024;

#[derive(Debug, Default)]
pub struct Picture {
    width: i32,
    height: i32,
    pixels: Vec<u32>,
}

impl Picture {
    pub fn size(&self) -> (i32, i32) {
        (self.width, self.height)
    }

    /// Bytes of memory.
    pub fn bytes(&self) -> usize {
        self.pixels.len() * 4
    }

    pub fn is_empty(&self) -> bool {
        self.pixels.is_empty()
    }

    pub fn image(&self) -> ImageRef<'_> {
        let (width, height) = (self.width as u32, self.height as u32);
        ImageRef::new(&self.pixels, width, height, width as usize)
            .expect("the size was set together with the pixels")
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// Makes room for a picture of another size. False without memory.
    fn resize(&mut self, width: i32, height: i32) -> bool {
        let count = width as usize * height as usize;
        // The old picture is worthless; giving it back first halves the need.
        self.pixels = Vec::new();
        (self.width, self.height) = (0, 0);
        if self.pixels.try_reserve_exact(count).is_err() {
            return false;
        }
        self.pixels.resize(count, 0);
        (self.width, self.height) = (width, height);
        true
    }

    /// Takes over the damaged areas, everything if the size has changed.
    /// Returns what has changed, `None` if the source cannot be read; then
    /// parts may have been taken over. `opaque`: the alpha of the source has no
    /// meaning.
    pub fn update(
        &mut self,
        source: &impl Source,
        format: Format,
        damage: impl Iterator<Item = Rect>,
        opaque: bool,
    ) -> Option<Vec<Rect>> {
        let (width, height) = (format.width as i32, format.height as i32);
        let bounds = Rect::new(0, 0, width, height);
        if (width, height) != (self.width, self.height) {
            if !self.resize(width, height) {
                return None;
            }
            self.copy(source, format, bounds, opaque)?;
            return Some(Vec::from([bounds]));
        }
        let mut changed = synordel_gfx::Region::new();
        for area in damage {
            changed.add_damage(area.intersect(&bounds));
        }
        for area in changed.rects() {
            self.copy(source, format, *area, opaque)?;
        }
        Some(changed.rects().to_vec())
    }

    /// `area` lies inside of the picture, whose size is that of `format`.
    fn copy(
        &mut self,
        source: &impl Source,
        format: Format,
        area: Rect,
        opaque: bool,
    ) -> Option<()> {
        let read = |offset: usize, pixels: &mut [u32]| {
            source.read(offset, pixels).then(|| {
                if opaque {
                    pixels.iter_mut().for_each(|pixel| *pixel |= 0xff00_0000);
                }
            })
        };
        let width = self.width as usize;
        let stride = format.stride as usize;
        if stride == width * 4 && area.w * 8 >= self.width * WHOLE_ROWS {
            let (start, end) = (area.y as usize * width, area.bottom() as usize * width);
            for (index, part) in self.pixels[start..end].chunks_mut(AT_ONCE).enumerate() {
                let offset = (start + index * AT_ONCE) * 4;
                read(offset, part)?;
            }
            return Some(());
        }
        for y in area.y as usize..area.bottom() as usize {
            let start = y * width + area.x as usize;
            let row = &mut self.pixels[start..start + area.w as usize];
            let offset = y * stride + area.x as usize * 4;
            read(offset, row)?;
        }
        Some(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Slice(Vec<u32>);

    impl Source for Slice {
        fn read(&self, offset: usize, buffer: &mut [u32]) -> bool {
            assert!(offset.is_multiple_of(4));
            match self.0.get(offset / 4..offset / 4 + buffer.len()) {
                Some(part) => buffer.copy_from_slice(part),
                None => return false,
            }
            true
        }
    }

    #[test]
    fn only_damage_is_read() {
        let format = Format {
            width: 10,
            height: 6,
            stride: 48,
        };
        let mut picture = Picture::default();
        let all = |value| Slice(alloc::vec![value; 12 * 6]);
        let changed = picture
            .update(&all(1), format, [].into_iter(), false)
            .unwrap();
        assert_eq!(changed, [Rect::new(0, 0, 10, 6)]);
        assert!(picture.pixels().iter().all(|pixel| *pixel == 1));
        let damage = [Rect::new(2, 1, 3, 2), Rect::new(8, 4, 100, 100)];
        picture
            .update(&all(2), format, damage.into_iter(), false)
            .unwrap();
        for y in 0..6 {
            for x in 0..10 {
                let hit = damage.iter().any(|area| area.contains(x, y));
                let pixel = picture.pixels()[(y * 10 + x) as usize];
                assert_eq!(pixel, if hit { 2 } else { 1 }, "{x} {y}");
            }
        }
        // Rows without a gap are read together.
        let format = Format {
            stride: 40,
            ..format
        };
        picture
            .update(&all(3), format, [Rect::new(0, 2, 9, 2)].into_iter(), false)
            .unwrap();
        assert_eq!(picture.pixels()[19], 1);
        assert_eq!(picture.pixels()[20], 3);
        assert_eq!(picture.pixels()[39], 3);
    }

    #[test]
    fn a_source_that_is_too_small_is_an_error() {
        let format = Format {
            width: 10,
            height: 10,
            stride: 40,
        };
        let short = Slice(alloc::vec![7; 50]);
        assert_eq!(
            Picture::default().update(&short, format, [].into_iter(), false),
            None
        );
    }

    #[test]
    fn sizes() {
        let size = |width, height, stride| {
            Format {
                width,
                height,
                stride,
            }
            .size()
        };
        assert_eq!(size(10, 10, 40), Some(400));
        assert_eq!(size(10, 10, 48), Some(48 * 9 + 40));
        assert_eq!(size(10, 10, 36), None);
        assert_eq!(size(10, 10, 42), None);
        assert_eq!(size(0, 10, 40), None);
        assert_eq!(size(10, 0, 40), None);
        assert!(size(1 << 29, u32::MAX, 1 << 31).is_some());
        assert_eq!(size(u32::MAX, 2, u32::MAX), None);
    }
}
