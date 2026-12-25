//! The system sounds, made from code. Short plain tones that rise or fall
//! like the lines of the icons, with straight edges: no reverb, no melody.
//! Licence of the sounds: CC BY-SA 4.0.

use alloc::vec::Vec;
use core::f32::consts::TAU;

use synordel_contracts::audio::Sound;

/// Loudest sample of a system sound at full volume.
const PEAK: f32 = 12_000.0;
/// Seconds from silence to full.
const ATTACK: f32 = 0.006;

/// Frequency in Hz, start and length in seconds.
type Note = (f32, f32, f32);

fn notes(sound: Sound) -> &'static [Note] {
    match sound {
        // A fifth upwards: look here.
        Sound::Notice => &[(659.26, 0.0, 0.11), (987.77, 0.09, 0.19)],
        // Twice the same low tone: no.
        Sound::Refusal => &[(233.08, 0.0, 0.10), (233.08, 0.14, 0.14)],
        // A major chord, one after the other: done.
        Sound::Done => &[
            (523.25, 0.0, 0.12),
            (659.26, 0.08, 0.12),
            (783.99, 0.16, 0.24),
        ],
    }
}

/// One channel of the sound at `rate` frames per second.
pub fn render(sound: Sound, rate: u32) -> Vec<i16> {
    let notes = notes(sound);
    let length = notes.iter().map(|n| n.1 + n.2).fold(0.0, f32::max);
    let frames = (length * rate as f32) as usize;
    let mut mix = alloc::vec![0.0f32; frames];
    for &(frequency, start, length) in notes {
        let first = (start * rate as f32) as usize;
        let count = (length * rate as f32) as usize;
        for (index, sample) in mix.iter_mut().skip(first).take(count).enumerate() {
            let time = index as f32 / rate as f32;
            // Straight up, then straight down to the end.
            let envelope = (time / ATTACK).min((length - time) / (length - ATTACK));
            *sample += envelope.max(0.0) * libm::sinf(TAU * frequency * time);
        }
    }
    // Overlapping notes add up; the loudest point is the same for all sounds.
    let highest = mix.iter().fold(0.0f32, |peak, s| peak.max(s.abs()));
    let scale = if highest > 0.0 { PEAK / highest } else { 0.0 };
    mix.iter().map(|s| (s * scale) as i16).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sounds_are_short_start_and_end_in_silence_and_differ() {
        let all = [Sound::Notice, Sound::Refusal, Sound::Done].map(|s| render(s, 48_000));
        for sound in &all {
            assert!(
                sound.len() > 4_000 && sound.len() < 24_000,
                "{}",
                sound.len()
            );
            assert!(sound[0] == 0 && sound.last().is_some_and(|s| s.abs() < 200));
            let peak = sound.iter().map(|s| s.unsigned_abs()).max();
            assert!(
                peak.is_some_and(|p| (11_900..=12_000).contains(&p)),
                "{peak:?}"
            );
        }
        assert!(all[0] != all[1] && all[1] != all[2]);
    }
}
