//! One file of any of the formats, as 48 kHz stereo.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::resample::Resampler;
use crate::{Tags, flac, mp3, wav};

/// Frames per second of everything that is played.
pub const RATE: u32 = 48_000;
/// Longest piece, two hours of source frames.
const MAX_SOURCE_FRAMES: u64 = 2 * 3600 * 192_000;
/// Source frames looked at at once for the waveform.
const BLOCK: usize = 4096;

pub type Frame = [i16; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Damaged,
    TooLarge,
}

/// The samples of a file at its own rate.
pub(crate) trait Source: Send {
    fn rate(&self) -> u32;
    fn frames(&self) -> u64;
    fn tags(&self) -> &Tags;
    /// Reads everything that could turn out damaged and returns what opening
    /// this file again needs. Nothing for formats that play what is there.
    fn check(&mut self) -> Result<Vec<u8>, Error> {
        Ok(Vec::new())
    }
    /// Appends up to `count` frames from `from`; fewer only at the end.
    fn read(&mut self, from: u64, count: usize, out: &mut Vec<Frame>) -> Result<(), Error>;
}

pub struct Piece {
    source: Box<dyn Source>,
    resampler: Resampler,
}

impl Piece {
    /// Recognises the format by the content.
    pub fn open(file: Vec<u8>) -> Result<Piece, Error> {
        Piece::from(file, None)
    }

    /// The same file again, with what [`Piece::check`] returned for it: only
    /// the headers are read, however long the piece is.
    pub fn reopen(file: Vec<u8>, index: &[u8]) -> Result<Piece, Error> {
        Piece::from(file, Some(index))
    }

    /// Looks for damage anywhere; a file that fails is not to be played.
    pub fn check(&mut self) -> Result<Vec<u8>, Error> {
        self.source.check()
    }

    fn from(file: Vec<u8>, index: Option<&[u8]>) -> Result<Piece, Error> {
        let source: Box<dyn Source> = if file.starts_with(b"RIFF") {
            Box::new(wav::Wav::open(file)?)
        } else if flac::is_flac(&file) {
            Box::new(match index {
                Some(index) => flac::Flac::reopen(file, index)?,
                None => flac::Flac::open(file)?,
            })
        } else if mp3::is_mp3(&file) {
            Box::new(mp3::Mp3::open(file)?)
        } else if file.starts_with(b"OggS") || file.get(4..8) == Some(b"ftyp") {
            return Err(Error::Unsupported);
        } else {
            return Err(Error::Damaged);
        };
        if !(1000..=384_000).contains(&source.rate()) {
            return Err(Error::Unsupported);
        }
        if source.frames() == 0 {
            return Err(Error::Damaged);
        }
        if source.frames() > MAX_SOURCE_FRAMES {
            return Err(Error::TooLarge);
        }
        let resampler = Resampler::new(source.rate());
        Ok(Piece { source, resampler })
    }

    pub fn tags(&self) -> &Tags {
        self.source.tags()
    }

    /// Length at 48 kHz.
    pub fn frames(&self) -> u64 {
        self.resampler.frames(self.source.frames())
    }

    /// Appends up to `count` frames from frame `from` at 48 kHz.
    pub fn read(&mut self, from: u64, count: usize, out: &mut Vec<Frame>) -> Result<(), Error> {
        let count = (count as u64).min(self.frames().saturating_sub(from)) as usize;
        if count == 0 {
            return Ok(());
        }
        self.resampler.read(&mut *self.source, from, count, out)
    }

    /// Loudest sample of each of `columns` equal parts, 0 to 255.
    pub fn waveform(&mut self, columns: usize) -> Result<Vec<u8>, Error> {
        let mut peaks = alloc::vec![0u16; columns];
        let total = self.source.frames();
        let mut block = Vec::with_capacity(BLOCK);
        let mut at = 0;
        while at < total && columns > 0 {
            block.clear();
            self.source.read(at, BLOCK, &mut block)?;
            if block.is_empty() {
                break;
            }
            for (offset, [left, right]) in block.iter().enumerate() {
                let column = (at + offset as u64) as u128 * columns as u128 / total as u128;
                let peak = left.unsigned_abs().max(right.unsigned_abs());
                if let Some(own) = peaks.get_mut(column as usize) {
                    *own = (*own).max(peak);
                }
            }
            at += block.len() as u64;
        }
        Ok(peaks
            .into_iter()
            .map(|peak| (peak >> 7).min(255) as u8)
            .collect())
    }
}
