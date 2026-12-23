//! Drawing for Synordel components: a software canvas over borrowed memory,
//! antialiased paths, images, text and the system icons.
//!
//! Everything works in device pixels; [`Scale`] converts logical sizes.
//! Pixels are premultiplied B8G8R8A8 (`0xAARRGGBB` as little-endian `u32`).
//!
//! ```
//! use synordel_gfx::{Canvas, Color, Rect};
//!
//! let mut pixels = vec![0u32; 64 * 64];
//! let mut canvas = Canvas::new(&mut pixels, 64, 64, 64).unwrap();
//! canvas.clear(Color::rgb(0x101820));
//! canvas.fill_rect(Rect::new(8, 8, 16, 1), Color::rgb(0x397FCB));
//! ```
#![cfg_attr(not(any(test, feature = "std")), no_std)]

extern crate alloc;

pub mod blend;
pub mod brand;
mod canvas;
mod color;
mod geom;
pub mod icon;
mod image;
mod math;
mod path;
mod raster;
mod region;
mod scale;
pub mod text;

pub use canvas::{Canvas, Chamfer, State};
pub use color::Color;
pub use geom::{Point, Rect, Scale, Transform};
pub use icon::Icon;
pub use image::{Image, ImageRef};
pub use path::{Cap, FillRule, Join, Path, PathData, Stroke, Verb};
pub use raster::Rasterizer;
pub use region::Region;
pub use text::{Font, FontId, FontSystem, TextLayout, TextStyle};
