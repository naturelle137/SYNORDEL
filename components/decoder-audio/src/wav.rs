//! RIFF WAVE with integer or floating point samples.

use alloc::vec::Vec;

use crate::Tags;
use crate::piece::{Error, Frame, Source};
use crate::tags::text;

#[derive(Clone, Copy)]
enum Sample {
    Unsigned8,
    Signed16,
    Signed24,
    Signed32,
    Float32,
    Float64,
}

pub(crate) struct Wav {
    file: Vec<u8>,
    /// First byte of the samples.
    start: usize,
    frames: u64,
    rate: u32,
    channels: usize,
    sample: Sample,
    tags: Tags,
}

fn u16_at(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

impl Wav {
    pub fn open(file: Vec<u8>) -> Result<Wav, Error> {
        if file.get(8..12) != Some(b"WAVE") {
            return Err(Error::Unsupported);
        }
        let (mut format, mut data, mut tags) = (None, None, Tags::default());
        let mut at = 12;
        while let (Some(id), Some(size)) = (file.get(at..at + 4), u32_at(&file, at + 4)) {
            let begin = at + 8;
            // A file that was cut off keeps what is there.
            let end = begin.saturating_add(size as usize).min(file.len());
            let body = &file[begin..end];
            match id {
                b"fmt " => format = Some(body.to_vec()),
                b"data" => data = Some((begin, body.len())),
                b"LIST" if body.starts_with(b"INFO") => info(&body[4..], &mut tags),
                _ => {}
            }
            // Chunks begin at even positions.
            at = begin.saturating_add(size as usize + (size as usize & 1));
        }
        let (Some(format), Some((start, length))) = (format, data) else {
            return Err(Error::Damaged);
        };
        let read = || {
            let mut code = u16_at(&format, 0)?;
            let channels = u16_at(&format, 2)?;
            let rate = u32_at(&format, 4)?;
            let bits = u16_at(&format, 14)?;
            if code == 0xfffe {
                code = u16_at(&format, 24)?;
            }
            Some((code, channels, rate, bits))
        };
        let (code, channels, rate, bits) = read().ok_or(Error::Damaged)?;
        let sample = match (code, bits) {
            (1, 8) => Sample::Unsigned8,
            (1, 16) => Sample::Signed16,
            (1, 24) => Sample::Signed24,
            (1, 32) => Sample::Signed32,
            (3, 32) => Sample::Float32,
            (3, 64) => Sample::Float64,
            _ => return Err(Error::Unsupported),
        };
        if !(1..=8).contains(&channels) {
            return Err(Error::Unsupported);
        }
        let channels = usize::from(channels);
        let frames = (length / (channels * usize::from(bits / 8))) as u64;
        Ok(Wav {
            file,
            start,
            frames,
            rate,
            channels,
            sample,
            tags,
        })
    }

    fn width(&self) -> usize {
        match self.sample {
            Sample::Unsigned8 => 1,
            Sample::Signed16 => 2,
            Sample::Signed24 => 3,
            Sample::Signed32 | Sample::Float32 => 4,
            Sample::Float64 => 8,
        }
    }

    /// One sample of `width` bytes as 16 bit.
    fn narrow(&self, bytes: &[u8]) -> i16 {
        let float = |value: f64| (value * 32767.0).clamp(-32768.0, 32767.0) as i16;
        match (self.sample, bytes) {
            (Sample::Unsigned8, &[a]) => (i16::from(a) - 128) << 8,
            (Sample::Signed16, &[a, b]) => i16::from_le_bytes([a, b]),
            (Sample::Signed24, &[_, b, c]) => i16::from_le_bytes([b, c]),
            (Sample::Signed32, &[_, _, c, d]) => i16::from_le_bytes([c, d]),
            (Sample::Float32, &[a, b, c, d]) => float(f32::from_le_bytes([a, b, c, d]).into()),
            (Sample::Float64, bytes) => {
                float(bytes.try_into().map_or(0.0, f64::from_le_bytes))
            }
            _ => 0,
        }
    }
}

fn info(mut list: &[u8], tags: &mut Tags) {
    while let (Some(id), Some(size)) = (list.get(..4), u32_at(list, 4)) {
        let size = size as usize;
        let value = &list[8..list.len().min(8usize.saturating_add(size))];
        match id {
            b"INAM" => tags.title = text(value),
            b"IART" => tags.artist = text(value),
            _ => {}
        }
        list = list.get(8 + size + (size & 1)..).unwrap_or_default();
    }
}

impl Source for Wav {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn frames(&self) -> u64 {
        self.frames
    }

    fn tags(&self) -> &Tags {
        &self.tags
    }

    fn read(&mut self, from: u64, count: usize, out: &mut Vec<Frame>) -> Result<(), Error> {
        let width = self.width();
        let step = width * self.channels;
        let count = (count as u64).min(self.frames.saturating_sub(from)) as usize;
        if count == 0 {
            return Ok(());
        }
        let begin = self.start + from as usize * step;
        let bytes = self.file.get(begin..begin + count * step);
        let bytes = bytes.ok_or(Error::Damaged)?;
        for frame in bytes.chunks_exact(step) {
            let left = self.narrow(&frame[..width]);
            let right = match self.channels {
                1 => left,
                _ => self.narrow(&frame[width..2 * width]),
            };
            out.push([left, right]);
        }
        Ok(())
    }
}
