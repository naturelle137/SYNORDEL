//! Adds up voices, period by period. What is queued for the device can be made
//! again at any time, so a new sound or volume is heard at once although much
//! is queued.

use alloc::rc::Rc;
use alloc::vec::Vec;

/// 1.0 as a factor in fixed point.
pub const UNITY: u32 = 1 << 16;
/// Frames in which the limiter gets back to 1.0, a quarter of a second.
const RELEASE: u32 = 12_000;

/// Factor for a volume in percent. Squared, so that the steps of a slider
/// sound alike.
pub fn gain(percent: u32) -> u32 {
    let percent = u64::from(percent.min(100));
    (percent * percent * u64::from(UNITY) / 10_000) as u32
}

pub fn multiply(a: u32, b: u32) -> u32 {
    ((u64::from(a) * u64::from(b)) >> 16) as u32
}

/// Turns down a sum that is too loud for 16 bit instead of cutting it off.
/// Returns the sample pair and the factor to continue with.
pub fn limit(left: i32, right: i32, before: u32) -> ([i16; 2], u32) {
    let mut factor = (before + UNITY / RELEASE).min(UNITY);
    let peak = u64::from(left.unsigned_abs().max(right.unsigned_abs()));
    let most = u64::from(i16::MAX.unsigned_abs());
    if (peak * u64::from(factor)) >> 16 > most {
        factor = ((most << 16) / peak) as u32;
    }
    let scale = |sample: i32| {
        let sample = i64::from(sample) * i64::from(factor) / i64::from(UNITY);
        sample.clamp(i16::MIN.into(), i16::MAX.into()) as i16
    };
    ([scale(left), scale(right)], factor)
}

/// A system sound under way, one channel.
pub struct Chime {
    /// Device frame of its first sample.
    pub start: u64,
    pub samples: Rc<Vec<i16>>,
}

impl Chime {
    pub fn end(&self) -> u64 {
        self.start + self.samples.len() as u64
    }
}

/// Position of a stream of a client. Frame `n` of the stream is played as
/// device frame `offset + n`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cursor {
    pub offset: Option<i64>,
    pub written: u64,
    pub consumed: u64,
}

impl Cursor {
    /// The client has written up to `total`. `next` is the first device frame
    /// that can still be changed. A stream that has fallen behind goes on
    /// there, so nothing of it is lost.
    pub fn write(&mut self, total: u64, next: u64) {
        let next = next as i64;
        if self
            .offset
            .is_none_or(|offset| offset + (self.written as i64) < next)
        {
            self.offset = Some(next - self.written as i64);
        }
        self.written = total;
    }

    /// Takes over how far the device has played; true if more is consumed.
    pub fn advance(&mut self, played: u64) -> bool {
        let Some(offset) = self.offset else {
            return false;
        };
        let consumed = (played as i64 - offset).clamp(0, self.written as i64) as u64;
        let more = consumed > self.consumed;
        self.consumed = self.consumed.max(consumed);
        more
    }

    /// Device frame after its last one; 0 without anything queued.
    pub fn end(&self) -> u64 {
        let end = self.offset.map(|offset| offset + self.written as i64);
        end.unwrap_or(0).max(0) as u64
    }

    /// The device has stopped; its count begins anew.
    pub fn detach(&mut self) {
        self.consumed = self.written;
        self.offset = None;
    }

    /// Frame of the stream that plays as `frame` of the device.
    pub fn at(&self, frame: u64) -> Option<u64> {
        let n = frame as i64 - self.offset?;
        (n >= self.consumed as i64 && (n as u64) < self.written).then_some(n as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_loud_sources_are_turned_down_not_cut() {
        let mut factor = UNITY;
        let mut highest = 0;
        let mut flat = 0;
        for n in 0..48_000i32 {
            // A triangle at full scale, twice.
            let tone = (n % 64 - 32).abs() * 2047 - 32_752;
            let ([left, right], next) = limit(tone * 2, tone * 2, factor);
            factor = next;
            assert_eq!(left, right);
            highest = highest.max(left.unsigned_abs());
            if n > 640 && left.unsigned_abs() == highest {
                flat += 1;
            }
        }
        assert!(highest >= 32_766, "{highest}");
        // The peaks stay peaks: a cut wave would sit at the limit for long.
        assert!(flat < 48_000 / 64 * 4, "{flat}");
        assert!(factor < UNITY / 2 + 200);
    }

    #[test]
    fn a_quiet_sum_is_left_alone() {
        assert_eq!(limit(100, -200, UNITY), ([100, -200], UNITY));
        let (_, loud) = limit(65_534, 0, UNITY);
        assert_eq!(loud, UNITY / 2);
        let mut factor = loud;
        (0..RELEASE).for_each(|_| factor = limit(0, 0, factor).1);
        assert!(factor > UNITY - UNITY / 100);
    }

    #[test]
    fn volume_is_squared() {
        assert_eq!(gain(0), 0);
        assert_eq!(gain(50), UNITY / 4);
        assert_eq!(gain(100), UNITY);
        assert_eq!(gain(1000), UNITY);
    }

    #[test]
    fn a_stream_that_falls_behind_goes_on_without_loss() {
        let mut cursor = Cursor::default();
        cursor.write(1000, 960);
        assert_eq!(
            (cursor.at(960), cursor.at(959), cursor.end()),
            (Some(0), None, 1960)
        );
        assert!(cursor.advance(1460) && cursor.consumed == 500);
        // In time: it goes on where it was.
        cursor.write(2000, 1920);
        assert_eq!(cursor.at(1960), Some(1000));
        // Late: what is new begins at the next frame that can be changed.
        cursor.advance(9000);
        assert_eq!(cursor.consumed, 2000);
        cursor.write(2500, 9600);
        assert_eq!((cursor.at(9600), cursor.end()), (Some(2000), 10_100));
        cursor.detach();
        assert_eq!((cursor.end(), cursor.consumed), (0, 2500));
        cursor.write(2600, 0);
        assert_eq!(cursor.at(0), Some(2500));
    }
}
