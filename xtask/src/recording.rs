//! What a machine has played: one stretch of sound, and whether it has holes.

/// Frames per second of a recording.
pub const RATE: usize = 48_000;
/// Samples this close to zero are silent.
const QUIET: u16 = 16;
/// Silent frames in a row that are a hole in a tone, one millisecond. Its zero
/// crossings are much shorter.
const HOLE: usize = RATE / 1000;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stretch {
    /// From the first to the last audible frame.
    pub seconds: f64,
    /// Silences of a millisecond or longer in between.
    pub holes: usize,
    /// Longest of them in milliseconds.
    pub longest_ms: f64,
    /// Loudest sample in percent of full scale.
    pub peak: u32,
    /// Places where the wave is cut off: several full samples in a row.
    pub clipped: usize,
}

/// Looks at interleaved stereo samples.
pub fn measure(samples: &[i16]) -> Stretch {
    let (frames, _) = samples.as_chunks::<2>();
    let loud = |frame: &[i16; 2]| frame.iter().any(|s| s.unsigned_abs() > QUIET);
    let Some(first) = frames.iter().position(loud) else {
        return Stretch::default();
    };
    let last = frames.iter().rposition(loud).unwrap_or(first);
    let frames = &frames[first..=last];
    let mut stretch = Stretch {
        seconds: frames.len() as f64 / RATE as f64,
        ..Stretch::default()
    };
    let (mut silent, mut longest, mut full, mut peak) = (0, 0, 0, 0u32);
    for frame in frames {
        if loud(frame) {
            silent = 0;
        } else {
            silent += 1;
            if silent == HOLE {
                stretch.holes += 1;
            }
            longest = longest.max(silent);
        }
        let highest = u32::from(frame[0].unsigned_abs().max(frame[1].unsigned_abs()));
        peak = peak.max(highest);
        full = if highest >= i16::MAX as u32 {
            full + 1
        } else {
            0
        };
        if full == 4 {
            stretch.clipped += 1;
        }
    }
    stretch.longest_ms = longest as f64 * 1000.0 / RATE as f64;
    stretch.peak = (peak * 100 + i16::MAX as u32 / 2) / i16::MAX as u32;
    stretch
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(frames: usize, level: i16) -> Vec<i16> {
        (0..frames)
            .flat_map(|n| {
                let value = if n / 50 % 2 == 0 { level } else { -level };
                [value, value]
            })
            .collect()
    }

    #[test]
    fn holes_and_cut_waves_are_found() {
        assert_eq!(measure(&[0; 1000]), Stretch::default());
        let mut tone = [vec![0; 200], square(RATE, 16_000), vec![0; 200]].concat();
        let whole = measure(&tone);
        assert_eq!(
            (whole.seconds, whole.holes, whole.peak, whole.clipped),
            (1.0, 0, 49, 0)
        );
        tone[20_200..20_400].fill(0);
        let torn = measure(&tone);
        assert_eq!((torn.holes, torn.clipped), (1, 0));
        assert!(torn.longest_ms > 2.0 && torn.longest_ms < 2.2);
        assert!(measure(&square(1000, i16::MAX)).clipped > 0);
    }
}
