//! Decoder for music and recordings, `contracts/media.sidl`.
//!
//! Files come from anywhere, so this component has no permissions besides the
//! log. A [`Piece`] turns the bytes of one file into 48 kHz stereo samples.
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

mod flac;
mod mp3;
mod piece;
mod resample;
mod tags;
mod wav;

use alloc::rc::Rc;
use alloc::vec;
use alloc::vec::Vec;

use synordel_contracts::media::AudioDecoder;
use synordel_contracts::media::audio_decoder::{self, Chunk, Context, DecodeError, Info};
use synordel_contracts::{Connection, Contract};
use synordel_rt::exec::{Either, select};
use synordel_rt::sync::Mutex;
use synordel_rt::{Memory, Startup, thread, warn};

pub use piece::{Error, Frame, Piece, RATE};
pub use tags::Tags;

/// Largest file.
pub const MAX_BYTES: u64 = 128 << 20;
/// Frames of one answer, a second.
pub const MAX_CHUNK: u32 = RATE;
const MAX_COLUMNS: u32 = 4096;

fn wire(error: Error) -> DecodeError {
    match error {
        Error::Unsupported => DecodeError::Unsupported,
        Error::Damaged => DecodeError::Damaged,
        Error::TooLarge => DecodeError::TooLarge,
    }
}

/// One connection, one piece.
#[derive(Clone, Default)]
struct Service {
    piece: Rc<Mutex<Option<Piece>>>,
}

impl audio_decoder::Server for Service {
    async fn open(&self, cx: &Context, data: Memory, length: u64) -> Result<Info, DecodeError> {
        let mut slot = match select(self.piece.lock(), cx.closed()).await {
            Either::First(slot) => slot,
            Either::Second(()) => return Err(DecodeError::NotOpen),
        };
        *slot = None;
        let piece = load(data, length, None).await?;
        let tags = piece.tags();
        let info = Info {
            title: tags.title.clone(),
            artist: tags.artist.clone(),
            frames: piece.frames(),
        };
        *slot = Some(piece);
        Ok(info)
    }

    async fn check(&self, _: &Context) -> Result<Vec<u8>, DecodeError> {
        let mut slot = self.piece.lock().await;
        let mut piece = slot.take().ok_or(DecodeError::NotOpen)?;
        let work = move || {
            let index = piece.check();
            (piece, index)
        };
        let Ok((piece, index)) = thread::compute("check", work).await else {
            return Err(DecodeError::TooLarge);
        };
        let index = index.map_err(wire)?;
        *slot = Some(piece);
        Ok(index)
    }

    async fn reopen(
        &self,
        _: &Context,
        data: Memory,
        length: u64,
        index: Vec<u8>,
    ) -> Result<(), DecodeError> {
        let mut slot = self.piece.lock().await;
        *slot = None;
        *slot = Some(load(data, length, Some(index)).await?);
        Ok(())
    }

    async fn read(&self, _: &Context, from: u64, frames: u32) -> Result<Chunk, DecodeError> {
        let mut slot = self.piece.lock().await;
        let piece = slot.as_mut().ok_or(DecodeError::NotOpen)?;
        let mut samples = Vec::new();
        piece
            .read(from, frames.min(MAX_CHUNK) as usize, &mut samples)
            .map_err(wire)?;
        let mut bytes = vec![0; samples.len() * 4];
        for (to, [left, right]) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&samples) {
            let ([a, b], [c, d]) = (left.to_le_bytes(), right.to_le_bytes());
            *to = [a, b, c, d];
        }
        let pcm = Memory::create(bytes.len().max(1)).map_err(|_| DecodeError::TooLarge)?;
        pcm.write(0, &bytes).map_err(|_| DecodeError::TooLarge)?;
        Ok(Chunk {
            pcm,
            frames: samples.len() as u32,
        })
    }

    async fn waveform(&self, _: &Context, columns: u32) -> Result<Vec<u8>, DecodeError> {
        let mut slot = self.piece.lock().await;
        let mut piece = slot.take().ok_or(DecodeError::NotOpen)?;
        let columns = columns.min(MAX_COLUMNS) as usize;
        let work = move || {
            let peaks = piece.waveform(columns);
            (piece, peaks)
        };
        let Ok((piece, peaks)) = thread::compute("waveform", work).await else {
            return Err(DecodeError::TooLarge);
        };
        *slot = Some(piece);
        peaks.map_err(wire)
    }
}

/// Opens the file on a thread of its own.
async fn load(data: Memory, length: u64, index: Option<Vec<u8>>) -> Result<Piece, DecodeError> {
    let work = move || open(&data, length, index);
    match thread::compute("open", work).await {
        Ok(piece) => piece,
        Err(error) => {
            warn!("no thread for a piece: {error:?}");
            Err(DecodeError::TooLarge)
        }
    }
}

/// A copy, because the client can change its memory at any time.
fn open(data: &Memory, length: u64, index: Option<Vec<u8>>) -> Result<Piece, DecodeError> {
    if length > MAX_BYTES {
        return Err(DecodeError::TooLarge);
    }
    let mut file = Vec::new();
    file.try_reserve_exact(length as usize)
        .map_err(|_| DecodeError::TooLarge)?;
    file.resize(length as usize, 0);
    data.read(0, &mut file).map_err(|_| DecodeError::Damaged)?;
    match index {
        Some(index) => Piece::reopen(file, &index),
        None => Piece::open(file),
    }
    .map_err(wire)
}

pub async fn run(startup: Startup) {
    startup
        .serve_clients(|client| async move {
            if client.contract != AudioDecoder::NAME {
                return Ok(());
            }
            let connection: Connection<AudioDecoder> = client.channel.into();
            audio_decoder::serve(connection, Service::default()).await
        })
        .await;
}
