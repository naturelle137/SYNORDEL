//! MPEG audio layer III. The frames are decoded by `nanomp3-core`; all of
//! them are found when the file is opened, so any place is a few frames away.

use alloc::boxed::Box;
use alloc::vec::Vec;

use nanomp3_core::{Decoder, MAX_SAMPLES_PER_FRAME};

use crate::Tags;
use crate::piece::{Error, Frame, Source};
use crate::tags::{id3, id3v2_size};

/// Frames decoded and thrown away before the one that is wanted: it may use
/// bytes of those before it.
const WARM_UP: usize = 10;
/// Bytes the decoder sees; it needs the frames after the one it decodes.
const WINDOW: usize = 16 << 10;
/// How far a first frame is looked for.
const SEARCH: usize = 64 << 10;

/// What the four bytes at the start of a frame say.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Header {
    rate: u32,
    samples: u32,
    length: usize,
    mono: bool,
    first: bool,
}

fn header(bytes: &[u8]) -> Option<Header> {
    let &[a, b, c, d] = bytes.get(..4)?.try_into().ok()?;
    if a != 0xff || b & 0xe0 != 0xe0 {
        return None;
    }
    let version = b >> 3 & 3;
    let layer = b >> 1 & 3;
    let bit_rate = usize::from(c >> 4);
    let rate = usize::from(c >> 2 & 3);
    // Version 1 is reserved, layer 1 is layer III, free format is not used.
    if version == 1 || layer != 1 || bit_rate == 0 || bit_rate == 15 || rate == 3 {
        return None;
    }
    let first = version == 3;
    let kbit: [u32; 15] = match first {
        true => [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ],
        false => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let base = [44_100, 48_000, 32_000][rate];
    let rate = match version {
        3 => base,
        2 => base / 2,
        _ => base / 4,
    };
    let samples = if first { 1152 } else { 576 };
    let length = (samples / 8 * kbit[bit_rate] * 1000 / rate) as usize + usize::from(c >> 1 & 1);
    Some(Header {
        rate,
        samples,
        length,
        mono: d >> 6 == 3,
        first,
    })
}

/// A frame at `at` that another one follows, or the end of the file.
fn confirmed(file: &[u8], at: usize) -> Option<Header> {
    let own = header(file.get(at..)?)?;
    let next = at + own.length;
    let follows = header(file.get(next..).unwrap_or_default());
    match follows {
        Some(other) => (other.rate == own.rate && other.samples == own.samples).then_some(own),
        // The last one, perhaps before an old tag.
        None => (next >= file.len() || file[next..].starts_with(b"TAG")).then_some(own),
    }
}

fn first_frame(file: &[u8]) -> Option<usize> {
    let start = id3v2_size(file);
    (start..file.len().min(start.saturating_add(SEARCH))).find(|&at| confirmed(file, at).is_some())
}

pub(crate) fn is_mp3(file: &[u8]) -> bool {
    first_frame(file).is_some()
}

/// The decoder and what it decoded last.
struct State {
    decoder: Decoder,
    /// Frame that comes next without a new start.
    next: usize,
    /// Frame in `pcm`.
    held: Option<usize>,
    pcm: [i16; MAX_SAMPLES_PER_FRAME],
    channels: u8,
}

pub(crate) struct Mp3 {
    file: Vec<u8>,
    /// Where each frame begins.
    frames: Vec<usize>,
    rate: u32,
    /// Samples of each frame.
    samples: u32,
    tags: Tags,
    state: Box<State>,
}

impl Mp3 {
    pub fn open(file: Vec<u8>) -> Result<Mp3, Error> {
        let mut at = first_frame(&file).ok_or(Error::Damaged)?;
        let first = header(&file[at..]).ok_or(Error::Damaged)?;
        let mut frames = Vec::new();
        // A first frame that only describes the file is not heard.
        let described = 4 + match (first.first, first.mono) {
            (true, false) => 32,
            (true, true) | (false, false) => 17,
            (false, true) => 9,
        };
        let mark = file.get(at + described..at + described + 4);
        if matches!(mark, Some(b"Xing" | b"Info")) {
            at += first.length;
        }
        while at + 4 <= file.len() {
            match header(&file[at..]) {
                Some(own)
                    if own.rate == first.rate
                        && own.samples == first.samples
                        && at + own.length <= file.len() =>
                {
                    frames.push(at);
                    at += own.length;
                }
                // Something in between, or a cut off end.
                _ => match (at + 1..file.len()).find(|&next| confirmed(&file, next).is_some()) {
                    Some(next) => at = next,
                    None => break,
                },
            }
        }
        if frames.is_empty() {
            return Err(Error::Damaged);
        }
        let tags = id3(&file);
        Ok(Mp3 {
            file,
            frames,
            rate: first.rate,
            samples: first.samples,
            tags,
            state: Box::new(State {
                decoder: Decoder::new(),
                next: 0,
                held: None,
                pcm: [0; MAX_SAMPLES_PER_FRAME],
                channels: 2,
            }),
        })
    }

    /// Makes `pcm` the samples of frame `index`.
    fn decode(&mut self, index: usize) {
        let state = &mut *self.state;
        if state.held == Some(index) {
            return;
        }
        let mut from = state.next;
        if from != index {
            state.decoder = Decoder::new();
            from = index.saturating_sub(WARM_UP);
        }
        for frame in from..=index {
            let start = self.frames[frame];
            let end = self.file.len().min(start + WINDOW);
            state.pcm.fill(0);
            let (_, result) = state.decoder.decode(&self.file[start..end], &mut state.pcm);
            match result {
                Ok(info) => state.channels = info.channels.num(),
                // Silence of the same length keeps the time.
                Err(_) => state.pcm.fill(0),
            }
        }
        state.next = index + 1;
        state.held = Some(index);
    }
}

impl Source for Mp3 {
    fn rate(&self) -> u32 {
        self.rate
    }

    fn frames(&self) -> u64 {
        self.frames.len() as u64 * u64::from(self.samples)
    }

    fn tags(&self) -> &Tags {
        &self.tags
    }

    fn read(&mut self, from: u64, count: usize, out: &mut Vec<Frame>) -> Result<(), Error> {
        let samples = u64::from(self.samples);
        let end = self.frames().min(from.saturating_add(count as u64));
        let mut at = from;
        while at < end {
            let index = (at / samples) as usize;
            self.decode(index);
            let inside = (at % samples) as usize;
            let take = ((end - at) as usize).min(self.samples as usize - inside);
            let channels = usize::from(self.state.channels.clamp(1, 2));
            let pcm = &self.state.pcm[inside * channels..(inside + take) * channels];
            out.extend(
                pcm.chunks_exact(channels)
                    .map(|frame| [frame[0], frame[channels - 1]]),
            );
            at += take as u64;
        }
        Ok(())
    }
}
