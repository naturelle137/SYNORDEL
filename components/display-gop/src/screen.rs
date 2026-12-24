//! The framebuffer and the areas of it that are copied.

use alloc::vec::Vec;

use synordel_contracts::common::Rect;
use synordel_contracts::display::display::Mode;
use synordel_rt::{Access, Error, Mapping, Memory, Result, Startup};

use crate::copy::{self, Order};

/// Layout of the framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    pub width: u32,
    pub height: u32,
    /// Bytes per row.
    pub stride: u32,
    /// `abi::boot::Framebuffer::format`.
    pub format: u32,
}

pub struct Screen {
    geometry: Geometry,
    order: Order,
    pixels: Mapping,
}

/// Part of the screen in pixels; the ends are exclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl Area {
    fn size(&self) -> usize {
        (self.right - self.left) * (self.bottom - self.top)
    }
}

impl Screen {
    /// Uses the grant `framebuffer`.
    pub fn from_grants(startup: &Startup) -> Result<Screen> {
        let number = |name| startup.number(name).ok_or(Error::NotFound);
        let geometry = Geometry {
            width: number("framebuffer.width")?,
            height: number("framebuffer.height")?,
            stride: number("framebuffer.stride")?,
            format: number("framebuffer.format")?,
        };
        let memory: Memory = startup.take("framebuffer").map_err(|_| Error::Denied)?;
        Screen::new(&memory, geometry)
    }

    pub fn new(memory: &Memory, geometry: Geometry) -> Result<Screen> {
        let order = match geometry.format {
            0 => Order::Same,
            1 => Order::Swapped,
            _ => return Err(Error::Unsupported),
        };
        let fits = geometry.width > 0
            && geometry.height > 0
            && geometry.stride.is_multiple_of(4)
            && u64::from(geometry.stride) >= u64::from(geometry.width) * 4;
        if !fits {
            return Err(Error::Invalid);
        }
        let size = geometry.stride as usize * geometry.height as usize;
        Ok(Screen {
            geometry,
            order,
            // Fails if the memory is smaller.
            pixels: memory.map_range(0, size, Access::ReadWrite)?,
        })
    }

    pub fn mode(&self) -> Mode {
        Mode {
            width: self.geometry.width,
            height: self.geometry.height,
            // The firmware does not tell.
            refresh_millihertz: 0,
        }
    }

    /// The visible part of a rectangle.
    fn clip(&self, rect: &Rect) -> Option<Area> {
        let clip = |start: i32, length: u32, limit: u32| {
            let end = (i64::from(start) + i64::from(length)).clamp(0, limit.into());
            let start = i64::from(start).clamp(0, limit.into());
            (start < end).then_some((start as usize, end as usize))
        };
        let (left, right) = clip(rect.x, rect.width, self.geometry.width)?;
        let (top, bottom) = clip(rect.y, rect.height, self.geometry.height)?;
        Some(Area {
            left,
            top,
            right,
            bottom,
        })
    }

    /// What to copy: never more than the whole screen, however many
    /// rectangles overlap.
    fn areas(&self, damage: &[Rect]) -> Vec<Area> {
        let areas: Vec<Area> = damage.iter().filter_map(|rect| self.clip(rect)).collect();
        let whole = Area {
            left: 0,
            top: 0,
            right: self.geometry.width as usize,
            bottom: self.geometry.height as usize,
        };
        if areas.iter().map(Area::size).sum::<usize>() >= whole.size() {
            return Vec::from([whole]);
        }
        areas
    }

    /// Copies the damaged areas of a picture whose size is that of the
    /// screen. `picture` covers `stride * height` bytes.
    pub fn show(&self, picture: &Mapping, stride: usize, damage: &[Rect]) {
        for area in self.areas(damage) {
            for y in area.top..area.bottom {
                let source = y * stride + area.left * 4;
                let target = y * self.geometry.stride as usize + area.left * 4;
                copy::row(
                    &self.pixels,
                    target,
                    picture,
                    source,
                    area.right - area.left,
                    self.order,
                );
            }
        }
        copy::finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GEOMETRY: Geometry = Geometry {
        width: 100,
        height: 50,
        stride: 416,
        format: 0,
    };

    fn rect(x: i32, y: i32, width: u32, height: u32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn damage_is_clipped_and_bounded() {
        let memory = Memory::create(416 * 50).unwrap();
        let screen = Screen::new(&memory, GEOMETRY).unwrap();
        let area = |left, top, right, bottom| Area {
            left,
            top,
            right,
            bottom,
        };
        assert_eq!(
            screen.areas(&[
                rect(10, 5, 20, 3),
                rect(-5, -5, 6, 6),
                rect(90, 45, u32::MAX, u32::MAX),
            ]),
            [area(10, 5, 30, 8), area(0, 0, 1, 1), area(90, 45, 100, 50)]
        );
        for nothing in [
            rect(0, 0, 0, 5),
            rect(100, 0, 1, 1),
            rect(i32::MIN, 0, 5, 5),
            rect(i32::MAX, i32::MAX, u32::MAX, u32::MAX),
        ] {
            assert!(screen.areas(&[nothing]).is_empty());
        }
        let everything = [rect(0, 0, 100, 40); 1000];
        assert_eq!(screen.areas(&everything), [area(0, 0, 100, 50)]);
    }

    #[test]
    fn wrong_geometry_is_refused() {
        let memory = Memory::create(416 * 50).unwrap();
        let bad = [
            Geometry {
                stride: 396,
                ..GEOMETRY
            },
            Geometry {
                stride: 417,
                ..GEOMETRY
            },
            Geometry {
                height: 0,
                ..GEOMETRY
            },
            Geometry {
                height: 500,
                ..GEOMETRY
            },
            Geometry {
                format: 2,
                ..GEOMETRY
            },
        ];
        for geometry in bad {
            assert!(Screen::new(&memory, geometry).is_err(), "{geometry:?}");
        }
    }
}
