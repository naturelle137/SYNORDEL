//! FLAC. The frames are decoded by `rusty_flac`; where each begins is noted
//! on the way, so that going back costs nothing.

use alloc::vec::Vec;

use rusty_flac::{FrameDecoder, StreamInfo};

use crate::Tags;
use crate::piece::{Error, Frame, Source};
use crate::tags::{id3v2_size, vorbis};

pub(crate) fn is_flac(file: &[u8]) -> bool {
    file.get(id3v2_size(file)..)
        .is_some_and(|rest| rest.starts_with(b"fLaC"))
}

/// Where a frame begins.
#[derive(Clone, Copy)]
struct Mark {
    sample: u64,
    byte: usize,
}

pub(crate) struct Flac {
    file: Vec<u8>,
    decoder: FrameDecoder,
    bits: u32,
    channels: usize,
    rate: u32,
    frames: u64,
    tags: Tags,
    /// Frames found so far, in order; the first one is always there.
    marks: Vec<Mark>,
    /// The frame decoded last: its first sample and what is in it.
    block: (u64, Vec<Frame>),
    scratch: Vec<i32>,
}

impl Flac {
    pub fn open(file: Vec<u8>) -> Result<Flac, Error> {
        let mut at = id3v2_size(&file) + 4;
        let (mut info, mut tags) = (None, Tags::default());
        loop {
            let header = file.get(at..at + 4).ok_or(Error::Damaged)?;
            let (last, kind) = (header[0] & 0x80 != 0, header[0] & 0x7f);
            let length =
                usize::from(header[1]) << 16 | usize::from(header[2]) << 8 | usize::from(header[3]);
            let body = file.get(at + 4..at + 4 + length).ok_or(Error::Damaged)?;
            match kind {
                0 => info = Some(StreamInfo::parse(body).map_err(|_| Error::Damaged)?),
                4 => tags = vorbis(body),
                _ => {}
            }
            at += 4 + length;
            if last {
                break;
            }
        }
        let info = info.ok_or(Error::Damaged)?;
        let (bits, rate, total) = (info.bits_per_sample, info.sample_rate, info.total_samples);
        let channels = info.channels as usize;
        // More would be memory for nothing.
        if info.max_block_size > 65_535 || !(4..=32).contains(&bits) {
            return Err(Error::Unsupported);
        }
        let decoder = FrameDecoder::new(info).map_err(|_| Error::Damaged)?;
        let mut flac = Flac {
            file,
            decoder,
            bits,
            channels,
            rate,
            frames: total,
            tags,
            marks: alloc::vec![Mark {
                sample: 0,
                byte: at
            }],
            block: (0, Vec::new()),
            scratch: Vec::new(),
        };
        // Every frame is decoded once, each with its checksums: a file that is
        // cut off or damaged is refused before anything of it is heard, and
        // no other piece has given way to it.
        let mut at = 0;
        while let Some(next) = flac.next_mark()
            && (total == 0 || at < total)
        {
            flac.decode(next)?;
            at = next.sample + flac.block.1.len() as u64;
        }
        if at < total {
            return Err(Error::Damaged);
        }
        if total == 0 {
            flac.frames = at;
        }
        Ok(flac)
    }

    /// The frame behind the last one that is known, if the file goes on.
    fn next_mark(&self) -> Option<Mark> {
        let last = *self.marks.last()?;
        (last.byte < self.file.len()).then_some(last)
    }

    /// Decodes the frame at `mark` into `block` and notes where the next one
    /// begins.
    fn decode(&mut self, mark: Mark) -> Result<(), Error> {
        let data = self.file.get(mark.byte..).ok_or(Error::Damaged)?;
        self.scratch.clear();
        let (size, used) = self
            .decoder
            .decode_frame_interleaved(data, &mut self.scratch)
            .map_err(|_| Error::Damaged)?;
        if size == 0 || used == 0 {
            return Err(Error::Damaged);
        }
        let bits = self.bits;
        let narrow = |value: i32| match bits {
            ..16 => (value << (16 - bits)) as i16,
            _ => (value >> (bits - 16)) as i16,
        };
        let channels = self.channels;
        self.block.0 = mark.sample;
        self.block.1.clear();
        self.block
            .1
            .extend(self.scratch.chunks_exact(channels).map(|frame| {
                let left = narrow(frame[0]);
                let right = frame.get(1).map_or(left, |&value| narrow(value));
                [left, right]
            }));
        let next = Mark {
            sample: mark.sample + size as u64,
            byte: mark.byte + used,
        };
        if self.marks.last().is_some_and(|last| last.byte < next.byte) {
            // The last mark is the end of what is known: a frame or the end
            // of the file.
            self.marks.push(next);
        }
        Ok(())
    }

    /// Makes `block` the one that holds `sample`. False: there is no such.
    fn seek(&mut self, sample: u64) -> Result<bool, Error> {
        let holds =
            |block: &(u64, Vec<Frame>)| (block.0..block.0 + block.1.len() as u64).contains(&sample);
        if holds(&self.block) {
            return Ok(true);
        }
        let at = self.marks.partition_point(|mark| mark.sample <= sample);
        let mut mark = self.marks[at.saturating_sub(1)];
        while mark.byte < self.file.len() {
            self.decode(mark)?;
            if holds(&self.block) {
                return Ok(true);
            }
            let after = self.block.0 + self.block.1.len() as u64;
            let at = self.marks.binary_search_by_key(&after, |m| m.sample);
            let Ok(at) = at else { break };
            mark = self.marks[at];
        }
        Ok(false)
    }
}

impl Source for Flac {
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
        let end = self.frames.min(from.saturating_add(count as u64));
        let mut at = from;
        while at < end {
            // Not after `open` has read every frame.
            if !self.seek(at)? {
                return Err(Error::Damaged);
            }
            let inside = (at - self.block.0) as usize;
            let take = ((end - at) as usize).min(self.block.1.len() - inside);
            out.extend_from_slice(&self.block.1[inside..inside + take]);
            at += take as u64;
        }
        Ok(())
    }
}
