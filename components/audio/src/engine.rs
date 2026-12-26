//! What is being played: the voices, their volumes, and the ring of the device
//! that is kept filled ahead of it.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_rt::{Mapping, warn};

use crate::mixer::{Chime, Cursor, UNITY, gain, limit, multiply};

/// Bytes of a frame: two samples of 16 bit.
pub const FRAME: usize = 4;
/// System sounds at the same time.
const CHIMES: usize = 8;
/// Changes are made this many periods ahead of the device, which has fetched
/// what comes before.
const GUARD: u64 = 2;
/// Silent periods played after the last sound, 200 ms. A device may hold back
/// what it has fetched, which would then be heard before the next sound.
const TAIL: u64 = 20;

/// How loud everything is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Levels {
    /// Percent.
    pub master: u32,
    pub muted: bool,
    /// Percent of each component; 100 without an entry.
    pub components: BTreeMap<String, u32>,
}

impl Default for Levels {
    fn default() -> Self {
        Levels {
            master: 70,
            muted: false,
            components: BTreeMap::new(),
        }
    }
}

impl Levels {
    pub fn component(&self, id: &str) -> u32 {
        self.components.get(id).copied().unwrap_or(100)
    }

    fn factor(&self, id: &str) -> u32 {
        if self.muted {
            return 0;
        }
        multiply(gain(self.master), gain(self.component(id)))
    }
}

/// The stream of one client.
pub struct Stream {
    pub component: String,
    pub cursor: Cursor,
    /// What the client writes, `frames` frames.
    pub ring: Mapping,
    pub frames: u32,
}

/// Where the mixed sound goes.
pub trait Sink {
    /// Writes one period into the ring of the device at frame `at`.
    fn write(&self, at: usize, samples: &[u8]);
}

pub struct Engine {
    pub levels: Levels,
    chimes: Vec<(String, Chime)>,
    pub streams: BTreeMap<u64, Stream>,
    /// Frames of one period and periods of the ring; 0 without a device.
    period: u32,
    periods: u32,
    running: bool,
    /// Frames the device has played since its start.
    played: u64,
    /// Periods since the start that are in the ring.
    rendered: u64,
    /// Device frame after the last sound of a stream that is gone. The silence
    /// after it has to be played as after any other.
    dropped: u64,
    /// Factor of the limiter at the start of each period of the ring.
    limiter: Vec<u32>,
}

impl Engine {
    pub fn new() -> Engine {
        Engine {
            levels: Levels::default(),
            chimes: Vec::new(),
            streams: BTreeMap::new(),
            period: 0,
            periods: 0,
            running: false,
            played: 0,
            rendered: 0,
            dropped: 0,
            limiter: Vec::new(),
        }
    }

    /// A device with a ring of `periods` periods of `period` frames.
    pub fn attach(&mut self, period: u32, periods: u32) {
        self.detach();
        self.period = period;
        self.periods = periods;
        self.limiter = alloc::vec![UNITY; periods as usize];
    }

    /// The device is gone; so is what it was to play.
    pub fn detach(&mut self) {
        self.end_run();
        self.period = 0;
        self.periods = 0;
    }

    pub fn has_device(&self) -> bool {
        self.periods > 0
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// First frame that can still be changed.
    fn next_frame(&self) -> u64 {
        if !self.running {
            return 0;
        }
        let period = u64::from(self.period.max(1));
        (self.played / period + GUARD) * period
    }

    /// What is queued from the next frame on has to be made again.
    pub fn changed(&mut self) {
        self.changed_from(self.next_frame());
    }

    fn changed_from(&mut self, frame: u64) {
        let first = frame / u64::from(self.period.max(1));
        self.rendered = self.rendered.min(first);
    }

    /// False if too many sounds are under way.
    pub fn chime(&mut self, component: &str, samples: Rc<Vec<i16>>) -> bool {
        if self.chimes.len() >= CHIMES {
            return false;
        }
        let start = self.next_frame();
        self.chimes
            .push((component.into(), Chime { start, samples }));
        self.changed();
        true
    }

    /// The client of stream `id` has written up to `total`. False if that is
    /// not possible.
    pub fn write_stream(&mut self, id: u64, total: u64) -> bool {
        let next = self.next_frame();
        let Some(stream) = self.streams.get_mut(&id) else {
            return false;
        };
        let cursor = &mut stream.cursor;
        if total < cursor.written || total - cursor.consumed > stream.frames.into() {
            return false;
        }
        // What was mixed before the stream had data for it stays; only what
        // comes after its old end is new. A client writes many times a second,
        // and mixing all that is queued each time would cost the budget.
        let end = cursor.end();
        cursor.write(total, next);
        self.changed_from(next.max(end));
        true
    }

    pub fn remove_stream(&mut self, id: u64) {
        if let Some(stream) = self.streams.remove(&id) {
            self.cut_off(stream.cursor.end());
        }
        self.changed();
    }

    /// A sound that would have ended at frame `end` is taken away. What the
    /// device has fetched of it is still heard.
    fn cut_off(&mut self, end: u64) {
        self.dropped = self.dropped.max(end.min(self.next_frame()));
    }

    fn end(&self) -> u64 {
        let chimes = self.chimes.iter().map(|(_, chime)| chime.end());
        let streams = self.streams.values().map(|stream| stream.cursor.end());
        let last = chimes.chain(streams).max().unwrap_or(0);
        last.max(self.dropped)
    }

    /// There is something the device has not played.
    pub fn wants_to_run(&self) -> bool {
        self.has_device() && !self.running && self.end() > 0
    }

    /// Everything has been played, and a little silence after it, so that
    /// nothing is left in the device.
    pub fn is_over(&self) -> bool {
        self.running && self.played >= self.end() + TAIL * u64::from(self.period)
    }

    pub fn begin_run(&mut self) {
        self.running = true;
        self.played = 0;
        self.rendered = 0;
        self.limiter.fill(UNITY);
    }

    pub fn end_run(&mut self) {
        self.running = false;
        self.played = 0;
        self.rendered = 0;
        self.dropped = 0;
        self.chimes.clear();
        for stream in self.streams.values_mut() {
            stream.cursor.detach();
        }
    }

    /// Takes over how far the device has played. Returns the streams of which
    /// more has been consumed.
    pub fn advance(&mut self, played: u64) -> Vec<(u64, u64)> {
        self.played = self.played.max(played);
        let played = self.played;
        // Kept until the silence after them has played too, see `is_over`.
        let silence = TAIL * u64::from(self.period);
        self.chimes
            .retain(|(_, chime)| chime.end() + silence > played);
        let streams = self.streams.iter_mut();
        streams
            .filter_map(|(id, stream)| {
                let more = stream.cursor.advance(played);
                more.then_some((*id, stream.cursor.consumed))
            })
            .collect()
    }

    /// Fills the ring up to one period short of what is being played.
    pub fn fill(&mut self, sink: &impl Sink) {
        if !self.running {
            return;
        }
        let period = u64::from(self.period);
        let playing = self.played / period;
        let until = playing + u64::from(self.periods) - 1;
        // Nothing can be done any more about what has been passed.
        if self.rendered < playing {
            self.rendered = playing + 1;
        }
        let mut samples = alloc::vec![0; self.period as usize * FRAME];
        while self.rendered < until {
            let slot = (self.rendered % u64::from(self.periods)) as usize;
            let after = (slot + 1) % self.periods as usize;
            self.limiter[after] =
                self.period_of(self.rendered * period, self.limiter[slot], &mut samples);
            sink.write(slot * self.period as usize, &samples);
            self.rendered += 1;
        }
    }

    /// Mixes the period that begins at frame `from`, and returns the factor of
    /// the limiter after it.
    fn period_of(&self, from: u64, mut factor: u32, out: &mut [u8]) -> u32 {
        let frames = out.len() / FRAME;
        let mut sum = alloc::vec![[0i32; 2]; frames];
        let add = |sum: &mut [i32; 2], left: i16, right: i16, volume: u32| {
            for (sum, sample) in sum.iter_mut().zip([left, right]) {
                let scaled = i64::from(sample) * i64::from(volume) / i64::from(UNITY);
                *sum = sum.saturating_add(scaled as i32);
            }
        };
        for (component, chime) in &self.chimes {
            let volume = self.levels.factor(component);
            for (frame, sum) in (from..).zip(sum.iter_mut()) {
                let at = frame.checked_sub(chime.start);
                if let Some(&sample) = at.and_then(|at| chime.samples.get(at as usize)) {
                    add(sum, sample, sample, volume);
                }
            }
        }
        let mut read = alloc::vec![0; frames * FRAME];
        for stream in self.streams.values() {
            let volume = self.levels.factor(&stream.component);
            // In one piece, or two where the ring of the client ends: reading
            // frame by frame is far too slow.
            let mut first = 0;
            while first < frames {
                let Some(at) = stream.cursor.at(from + first as u64) else {
                    first += 1;
                    continue;
                };
                let slot = (at % u64::from(stream.frames)) as usize;
                let count = (frames - first)
                    .min(stream.frames as usize - slot)
                    .min(usize::try_from(stream.cursor.written - at).unwrap_or(frames));
                let part = &mut read[..count * FRAME];
                if stream.ring.read_bytes(slot * FRAME, part).is_err() {
                    warn!("the ring of {} cannot be read", stream.component);
                    break;
                }
                for (sum, bytes) in sum[first..].iter_mut().zip(part.as_chunks::<FRAME>().0) {
                    let left = i16::from_le_bytes([bytes[0], bytes[1]]);
                    let right = i16::from_le_bytes([bytes[2], bytes[3]]);
                    add(sum, left, right, volume);
                }
                first += count;
            }
        }
        for (sum, out) in sum.iter().zip(out.as_chunks_mut::<FRAME>().0) {
            let ([left, right], next) = limit(sum[0], sum[1], factor);
            factor = next;
            let [a, b] = left.to_le_bytes();
            let [c, d] = right.to_le_bytes();
            *out = [a, b, c, d];
        }
        factor
    }
}

#[cfg(test)]
mod tests {
    use core::cell::RefCell;

    use super::*;

    const PERIOD: u32 = 10;
    const PERIODS: u32 = 8;

    struct Ring(RefCell<Vec<i16>>);

    impl Sink for Ring {
        fn write(&self, at: usize, samples: &[u8]) {
            let mut ring = self.0.borrow_mut();
            for (index, frame) in samples.chunks(FRAME).enumerate() {
                ring[at + index] = i16::from_le_bytes([frame[0], frame[1]]);
            }
        }
    }

    impl Ring {
        fn new() -> Ring {
            Ring(RefCell::new(alloc::vec![0; (PERIOD * PERIODS) as usize]))
        }
    }

    fn engine() -> Engine {
        let mut engine = Engine::new();
        engine.attach(PERIOD, PERIODS);
        // Samples come out as they went in.
        engine.levels.master = 100;
        engine
    }

    fn level(value: i16, frames: usize) -> Rc<Vec<i16>> {
        Rc::new(alloc::vec![value; frames])
    }

    #[test]
    fn a_sound_starts_the_device_and_ends_it() {
        let (mut engine, ring) = (engine(), Ring::new());
        assert!(!engine.wants_to_run());
        assert!(engine.chime("shell", level(1000, 25)));
        assert!(engine.wants_to_run());
        engine.begin_run();
        engine.fill(&ring);
        assert_eq!(
            ring.0.borrow()[..26],
            [[1000; 25].as_slice(), &[0]].concat()
        );
        // The silence after the sound belongs to it.
        engine.advance(220);
        assert!(!engine.is_over());
        engine.advance(230);
        assert!(engine.is_over());
        engine.end_run();
        assert!(!engine.wants_to_run());
    }

    #[test]
    fn volume_and_new_sounds_change_what_is_queued() {
        let (mut engine, ring) = (engine(), Ring::new());
        engine.chime("shell", level(1000, 70));
        engine.begin_run();
        engine.fill(&ring);
        engine.levels.components.insert("shell".into(), 50);
        engine.changed();
        engine.chime("other", level(100, 10));
        engine.fill(&ring);
        let heard = ring.0.borrow();
        // What the device has fetched stays; after it all is new.
        assert_eq!(heard[19], 1000);
        assert_eq!(heard[20], 350);
        assert_eq!(heard[30], 250);
    }

    #[test]
    fn mute_silences_everything() {
        let (mut engine, ring) = (engine(), Ring::new());
        engine.levels.muted = true;
        engine.chime("shell", level(1000, 30));
        engine.begin_run();
        engine.fill(&ring);
        assert!(ring.0.borrow().iter().all(|&s| s == 0));
    }

    #[test]
    fn silence_follows_a_sound_that_is_cut_off() {
        let (mut engine, ring) = (engine(), Ring::new());
        engine.begin_run();
        engine.fill(&ring);
        engine.advance(300);
        // Cut at frame 320, then 200 frames of silence.
        engine.cut_off(1000);
        engine.advance(510);
        assert!(!engine.is_over());
        engine.advance(520);
        assert!(engine.is_over());
    }

    #[test]
    fn sounds_do_not_pile_up() {
        let mut engine = engine();
        let all = (0..100).filter(|_| engine.chime("shell", level(1, 10)));
        assert_eq!(all.count(), CHIMES);
    }
}
