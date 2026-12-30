//! JPEG (ITU-T T.81): baseline, extended and progressive, grey and colour with
//! any subsampling, through `zune-jpeg`.

use alloc::vec::Vec;

use zune_jpeg::JpegDecoder;
use zune_jpeg::errors::DecodeErrors;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::{DecoderOptions, JpegScale};

use crate::file::{self, Segments};
use crate::upright;

/// 192 MiB as pixels.
pub const MAX_PIXELS: u64 = 48 << 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Damaged,
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// As the picture is stored.
    pub width: u32,
    pub height: u32,
    pub grey: bool,
    /// 1 to 8, as Exif counts.
    pub orientation: u8,
    pub segments: Segments,
}

impl Header {
    /// Size of the picture the right way up.
    pub fn size(&self) -> (u32, u32) {
        match upright::swaps(self.orientation) {
            true => (self.height, self.width),
            false => (self.width, self.height),
        }
    }
}

/// The pixels of a file, as they are stored there.
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// One byte of grey or four of BGRA for each pixel.
    pub bytes: Vec<u8>,
    pub grey: bool,
    /// Rows the file has; fewer than `height` if it is damaged.
    pub rows: u32,
}

impl Picture {
    /// The pixel at this index, row by row; rows the file lacks are clear.
    pub fn pixel(&self, index: usize) -> u32 {
        if index >= self.rows as usize * self.width as usize {
            return 0;
        }
        if self.grey {
            0xFF00_0000 | (u32::from(self.bytes[index]) * 0x01_0101)
        } else {
            let bytes = self.bytes[index * 4..].first_chunk::<4>();
            bytes.map_or(0, |bytes| u32::from_le_bytes(*bytes))
        }
    }
}

fn error(error: DecodeErrors) -> Error {
    match error {
        DecodeErrors::IllegalMagicBytes(_) | DecodeErrors::Unsupported(_) => Error::Unsupported,
        DecodeErrors::LargeDimensions(_) => Error::TooLarge,
        _ => Error::Damaged,
    }
}

fn options() -> DecoderOptions {
    DecoderOptions::default()
        .set_max_width(usize::from(u16::MAX))
        .set_max_height(usize::from(u16::MAX))
}

/// Reads what comes before the pixels.
pub fn header(file: &[u8]) -> Result<Header, Error> {
    if !file.starts_with(&[0xFF, 0xD8]) {
        return Err(Error::Unsupported);
    }
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options());
    decoder.decode_headers().map_err(error)?;
    let info = decoder.info().ok_or(Error::Damaged)?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    if width == 0 || height == 0 {
        return Err(Error::Damaged);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Error::TooLarge);
    }
    let grey = match info.components {
        1 => true,
        3 => false,
        // Four colours for print: no camera writes that.
        _ => return Err(Error::Unsupported),
    };
    Ok(Header {
        width,
        height,
        grey,
        orientation: decoder.exif().map_or(1, |exif| file::orientation(exif)),
        segments: file::segments(file),
    })
}

/// The smallest size the decoder can produce directly (1/1, 1/2, 1/4 or 1/8)
/// that is at least `wanted`, as the stored picture is turned.
fn scale(header: &Header, wanted: (u32, u32)) -> Option<JpegScale> {
    let enough = |part: u32| {
        header.width.div_ceil(part) >= wanted.0 && header.height.div_ceil(part) >= wanted.1
    };
    // A file that is cut off can only be read at full size.
    if !header.segments.ended {
        return None;
    }
    [
        (8, JpegScale::Eighth),
        (4, JpegScale::Quarter),
        (2, JpegScale::Half),
    ]
    .into_iter()
    .find_map(|(part, scale)| enough(part).then_some(scale))
}

/// Decodes the pixels, with at least `wanted` of them in both directions.
pub fn decode(file: &[u8], header: &Header, wanted: (u32, u32)) -> Result<Picture, Error> {
    let colors = match header.grey {
        true => ColorSpace::Luma,
        false => ColorSpace::BGRA,
    };
    let options = options()
        .jpeg_set_out_colorspace(colors)
        .jpeg_set_scale(scale(header, wanted));
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(file), options);
    decoder.decode_headers().map_err(error)?;
    let (width, height) = decoder.output_dimensions().ok_or(Error::Damaged)?;
    let length = decoder.output_buffer_size().ok_or(Error::TooLarge)?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(length)
        .map_err(|_| Error::TooLarge)?;
    bytes.resize(length, 0);
    // Else a cut file is filled up with grey and looks complete.
    decoder.set_incremental_mode(!header.segments.ended);
    let rows = match decoder.decode_into(&mut bytes) {
        Ok(()) => height,
        Err(problem) if problem.is_recoverable_eof() => {
            match decoder.decoded_preview_scanlines() {
                // All of a progressive picture, but coarse.
                Some(rows @ 1..) => rows.min(height - 1),
                _ => decoder.decoded_scanlines().unwrap_or(0).min(height - 1),
            }
        }
        Err(problem) => return Err(error(problem)),
    };
    if rows == 0 {
        return Err(Error::Damaged);
    }
    Ok(Picture {
        width: width as u32,
        height: height as u32,
        bytes,
        grey: header.grey,
        rows: rows as u32,
    })
}
