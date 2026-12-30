//! Decoder for PNG pictures, `contracts/image.sidl`.
//!
//! Files come from anywhere, so this component has no permissions besides the
//! log. [`png`] is the decoder, written without `unsafe`; `synordel-scale`
//! makes pictures smaller while they are read.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod png;

use alloc::rc::Rc;
use alloc::vec;

use synordel_contracts::common::Size;
use synordel_contracts::image::ImageDecoder;
use synordel_contracts::image::image_decoder::{
    self, Colors, Context, DecodeError, Decoded, ImageInfo,
};
use synordel_contracts::{Connection, Contract};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Startup, thread, warn};
use synordel_scale as scale;

use png::Error;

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

fn decode(data: &Memory, length: u64, limit: Option<Size>) -> Result<Decoded, DecodeError> {
    if length > MAX_BYTES {
        return Err(DecodeError::TooLarge);
    }
    // A copy, because the client can change its memory at any time.
    let mut file = vec![0; length as usize];
    data.read(0, &mut file).map_err(|_| DecodeError::Damaged)?;
    let error = |error| match error {
        Error::Unsupported => DecodeError::Unsupported,
        Error::Damaged => DecodeError::Damaged,
        Error::TooLarge => DecodeError::TooLarge,
    };
    let header = png::header(&file).map_err(error)?;
    let limit = limit.map(|limit| (limit.width, limit.height));
    let (width, height) = scale::fitting((header.width, header.height), limit);
    let bytes = width as usize * height as usize * 4;
    let pixels = Memory::create_committed(bytes).map_err(|_| DecodeError::TooLarge)?;
    let write = |row: u32, line: &[u32]| {
        let mut bytes = vec![0; line.len() * 4];
        for (to, from) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(line) {
            to.copy_from_slice(&from.to_le_bytes());
        }
        // The memory is new and large enough.
        let _ = pixels.write(row as usize * width as usize * 4, &bytes);
    };
    let mut scaled = scale::Scaler::new((header.width, header.height), (width, height), write);
    let rows = png::decode(&file, &mut |_, line| scaled.row(line)).map_err(error)?;
    scaled.finish();
    Ok(Decoded {
        info: ImageInfo {
            size: Size {
                width: header.width,
                height: header.height,
            },
            bits: header.bits.into(),
            colors: match header.colors {
                png::Colors::Grey => Colors::Grey,
                png::Colors::GreyAlpha => Colors::GreyAlpha,
                png::Colors::Rgb => Colors::Rgb,
                png::Colors::RgbAlpha => Colors::RgbAlpha,
                png::Colors::Palette => Colors::Palette,
            },
            interlaced: header.interlaced,
            density: header.density.map(|(width, height)| Size { width, height }),
        },
        pixels,
        size: Size { width, height },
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
