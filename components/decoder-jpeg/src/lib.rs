//! Decoder for JPEG pictures, `contracts/image.sidl`.
//!
//! Files come from anywhere, so this component has no permissions besides the
//! log. [`jpeg`] decodes, [`file`] reads what surrounds the pixels, [`upright`]
//! turns them as the camera held them.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod file;
pub mod jpeg;
pub mod upright;

use alloc::rc::Rc;
use alloc::vec::Vec;

use synordel_contracts::common::Size;
use synordel_contracts::image::ImageDecoder;
use synordel_contracts::image::image_decoder::{
    self, Colors, Context, DecodeError, Decoded, ImageInfo,
};
use synordel_contracts::{Connection, Contract};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Startup, thread, warn};

use jpeg::Error;

/// Largest file.
pub const MAX_BYTES: u64 = 64 << 20;

#[derive(Clone, Default)]
struct Service {
    /// One picture after the other: the memory limit is for one.
    turn: Rc<Mutex<()>>,
}

impl image_decoder::Server for Service {
    async fn decode(
        &self,
        cx: &Context,
        data: Memory,
        length: u64,
        limit: Option<Size>,
    ) -> Result<Decoded, DecodeError> {
        let _turn = match select(self.turn.lock(), cx.closed()).await {
            Either::First(turn) => turn,
            Either::Second(()) => return Err(DecodeError::Damaged),
        };
        let work = move || decode(&data, length, limit);
        match thread::compute("decode", work).await {
            Ok(result) => result,
            Err(error) => {
                warn!("no thread for a picture: {error:?}");
                Err(DecodeError::TooLarge)
            }
        }
    }
}

fn buffer<T: Clone + Default>(length: usize) -> Result<Vec<T>, DecodeError> {
    let mut buffer = Vec::new();
    let room = buffer.try_reserve_exact(length);
    room.map_err(|_| DecodeError::TooLarge)?;
    buffer.resize(length, T::default());
    Ok(buffer)
}

/// Writes pixels from the start of a row on. The memory is new and large
/// enough.
fn write(pixels: &Memory, width: u32, row: u32, line: &[u32], bytes: &mut [u8]) {
    let bytes = &mut bytes[..line.len() * 4];
    for (to, from) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(line) {
        *to = from.to_le_bytes();
    }
    let _ = pixels.write(row as usize * width as usize * 4, bytes);
}

fn decode(data: &Memory, length: u64, limit: Option<Size>) -> Result<Decoded, DecodeError> {
    if length > MAX_BYTES {
        return Err(DecodeError::TooLarge);
    }
    // A copy, because the client can change its memory at any time.
    let mut file = buffer::<u8>(length as usize)?;
    data.read(0, &mut file).map_err(|_| DecodeError::Damaged)?;
    let error = |error| match error {
        Error::Unsupported => DecodeError::Unsupported,
        Error::Damaged => DecodeError::Damaged,
        Error::TooLarge => DecodeError::TooLarge,
    };
    let header = jpeg::header(&file).map_err(error)?;
    let upright = header.size();
    let limit = limit.map(|limit| (limit.width, limit.height));
    let size = synordel_scale::fitting(upright, limit);
    // The same size as the file has it, not turned yet.
    let stored = match upright::swaps(header.orientation) {
        true => (size.1, size.0),
        false => size,
    };
    let picture = jpeg::decode(&file, &header, stored).map_err(error)?;
    drop(file);

    let pixels = Memory::create_committed(size.0 as usize * size.1 as usize * 4)
        .map_err(|_| DecodeError::TooLarge)?;
    let mut band = buffer::<u32>(size.0 as usize * upright::BAND)?;
    let mut bytes = buffer::<u8>(band.len() * 4)?;
    let out = |row: u32, lines: &[u32]| write(&pixels, size.0, row, lines, &mut bytes);
    let walk = upright::walk(header.orientation, stored);
    if (picture.width, picture.height) == stored {
        upright::turn(walk, size, &mut band, |index| picture.pixel(index), out);
    } else {
        let mut small = buffer::<u32>(stored.0 as usize * stored.1 as usize)?;
        let mut scaled = synordel_scale::Scaler::new(
            (picture.width, picture.height),
            stored,
            |row, line: &[u32]| {
                small[row as usize * line.len()..][..line.len()].copy_from_slice(line);
            },
        );
        let mut line = buffer::<u32>(picture.width as usize)?;
        for row in 0..picture.rows as usize {
            let start = row * line.len();
            for (x, pixel) in line.iter_mut().enumerate() {
                *pixel = picture.pixel(start + x);
            }
            scaled.row(&line);
        }
        scaled.finish();
        upright::turn(walk, size, &mut band, |index| small[index], out);
    }
    // In rows of the upright picture, and never all of them if some are
    // missing.
    let rows = if picture.rows >= picture.height {
        upright.1
    } else {
        let part = u64::from(picture.rows) * u64::from(upright.1) / u64::from(picture.height);
        part.clamp(1, u64::from(upright.1.saturating_sub(1).max(1))) as u32
    };
    Ok(Decoded {
        info: ImageInfo {
            size: Size {
                width: upright.0,
                height: upright.1,
            },
            bits: 8,
            colors: match header.grey {
                true => Colors::Grey,
                false => Colors::Rgb,
            },
            interlaced: header.segments.progressive,
            density: header.segments.density.map(|(x, y)| {
                let (width, height) = match upright::swaps(header.orientation) {
                    true => (y, x),
                    false => (x, y),
                };
                Size { width, height }
            }),
        },
        pixels,
        size: Size {
            width: size.0,
            height: size.1,
        },
        rows,
    })
}

pub async fn run(startup: Startup) {
    let service = Service::default();
    startup
        .serve_clients(|client| {
            let service = service.clone();
            async move {
                if client.contract != ImageDecoder::NAME {
                    return Ok(());
                }
                let connection: Connection<ImageDecoder> = client.channel.into();
                image_decoder::serve(connection, service).await
            }
        })
        .await;
}
