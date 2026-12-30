//! Any rate to 48 kHz: a windowed sinc. The position in the source follows
//! from the frame asked for alone, so reading from anywhere gives the same
//! samples.

use alloc::vec::Vec;

use crate::piece::{Error, Frame, RATE, Source};

/// Positions between two source frames with coefficients of their own.
const PHASES: usize = 256;
/// Source frames on each side for rates up to 48 kHz.
const HALF: usize = 12;

pub(crate) struct Resampler {
    rate: u32,
    /// Source frames on each side.
    half: usize,
    /// `PHASES` rows of `2 * half` coefficients; empty at 48 kHz.
    table: Vec<f32>,
}

impl Resampler {
    pub fn new(rate: u32) -> Resampler {
        if rate == RATE {
            return Resampler {
                rate,
                half: 0,
                table: Vec::new(),
            };
        }
        // Slower than the source: what cannot be told apart is taken out.
        let cutoff = (RATE as f32 / rate.max(1) as f32).min(1.0);
        let half = libm::ceilf(HALF as f32 / cutoff) as usize;
        let mut table = Vec::with_capacity(PHASES * 2 * half);
        for phase in 0..PHASES {
            let fraction = phase as f32 / PHASES as f32;
            let start = table.len();
            let mut sum = 0.0;
            for tap in 0..2 * half {
                let distance = tap as f32 - (half - 1) as f32 - fraction;
                let x = core::f32::consts::PI * distance * cutoff;
                let sinc = if x == 0.0 { 1.0 } else { libm::sinf(x) / x };
                let window = 0.5 + 0.5 * libm::cosf(core::f32::consts::PI * distance / half as f32);
                let value = sinc * window.max(0.0);
                sum += value;
                table.push(value);
            }
            for value in &mut table[start..] {
                *value /= sum;
            }
        }
        Resampler { rate, half, table }
    }

    /// Frames at 48 kHz of `source` frames.
    pub fn frames(&self, source: u64) -> u64 {
        (u128::from(source) * u128::from(RATE)).div_ceil(u128::from(self.rate.max(1))) as u64
    }

    pub fn read(
        &self,
        source: &mut dyn Source,
        from: u64,
        count: usize,
        out: &mut Vec<Frame>,
    ) -> Result<(), Error> {
        if self.table.is_empty() {
            return source.read(from, count, out);
        }
        let at = |frame: u64| {
            let exact = u128::from(frame) * u128::from(self.rate);
            let whole = (exact / u128::from(RATE)) as i64;
            let phase = (exact % u128::from(RATE)) as usize * PHASES / RATE as usize;
            (whole, phase)
        };
        let first = at(from).0 - (self.half as i64 - 1);
        let last = at(from + count as u64 - 1).0 + self.half as i64;
        let begin = first.max(0);
        let mut input = Vec::new();
        source.read(begin as u64, (last - begin + 1) as usize, &mut input)?;
        let taps = 2 * self.half;
        for frame in from..from + count as u64 {
            let (whole, phase) = at(frame);
            let row = &self.table[phase * taps..][..taps];
            let start = whole - (self.half as i64 - 1) - begin;
            let (mut left, mut right) = (0.0f32, 0.0f32);
            for (tap, factor) in row.iter().enumerate() {
                let index = start + tap as i64;
                let sample = usize::try_from(index).ok().and_then(|i| input.get(i));
                if let Some(&[l, r]) = sample {
                    left += factor * f32::from(l);
                    right += factor * f32::from(r);
                }
            }
            let narrow = |value: f32| libm::roundf(value).clamp(-32768.0, 32767.0) as i16;
            out.push([narrow(left), narrow(right)]);
        }
        Ok(())
    }
}
