//! Tone curves for text coverage.
//!
//! Blending sRGB values linearly makes light text on dark planes thin and
//! grey and dark text on light planes heavy. The exact correction depends on
//! the background, which is unknown when a glyph is drawn. Text is readable
//! only on a contrasting plane, so the curve assumes one and depends on the
//! text colour alone.

use crate::math;

/// Curves by brightness of the text.
pub const LEVELS: usize = 16;

/// Exponent between sRGB values and the light the eye integrates over an
/// edge pixel. 2.2 would be physically exact and looks too thin for dark
/// text, too bold for light text at interface sizes.
const GAMMA: f32 = 1.5;

/// Additional weight for dark text, which loses contrast at thin strokes.
const DARK_CONTRAST: f32 = 0.18;

pub type Curve = [u8; 256];

/// Curve for text of brightness `level` (0 black … `LEVELS - 1` white).
pub fn curve(level: usize) -> Curve {
    let text = level.min(LEVELS - 1) as f32 / (LEVELS - 1) as f32;
    // The assumed plane: light behind dark text and the other way round.
    // Medium tones get a plane at some distance on the more likely side.
    let plane = if text < 0.5 { 0.97 } else { 0.1 };
    let (t, p) = (math::pow(text, GAMMA), math::pow(plane, GAMMA));
    let contrast = DARK_CONTRAST * (1.0 - text) * (1.0 - text);
    let mut out = [0; 256];
    for (i, out) in out.iter_mut().enumerate() {
        let c = i as f32 / 255.0;
        let c = c + (1.0 - c) * c * contrast;
        // Mix as light, then ask which plain sRGB mix gives the same value.
        let mixed = math::pow(p + (t - p) * c, 1.0 / GAMMA);
        let share = (mixed - plane) / (text - plane);
        *out = math::round_i(share.clamp(0.0, 1.0) * 255.0) as u8;
    }
    out
}

/// Level of a text colour with the given `Color::luma`.
pub const fn level(luma: u8) -> usize {
    luma as usize * LEVELS / 256
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn curves_are_monotone_and_keep_the_ends() {
        for level in 0..LEVELS {
            let curve = curve(level);
            assert_eq!((curve[0], curve[255]), (0, 255));
            assert!(curve.windows(2).all(|w| w[0] <= w[1]), "level {level}");
        }
        // Light text gains weight, dark text stays near its coverage.
        assert!(curve(LEVELS - 1)[128] > 140);
        assert!((curve(1)[128] as i32 - 128).abs() < 40);
    }
}
