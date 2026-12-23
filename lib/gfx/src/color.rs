//! sRGB colours.

use crate::blend::mul255;

/// Straight (not premultiplied) sRGB colour.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };

    /// Opaque colour from `0xRRGGBB`.
    pub const fn rgb(hex: u32) -> Self {
        Self {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
            a: 255,
        }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    pub const fn is_opaque(&self) -> bool {
        self.a == 255
    }

    /// Premultiplied pixel value `0xAARRGGBB`.
    pub const fn premultiplied(self) -> u32 {
        let a = self.a as u32;
        (a << 24)
            | (mul255(self.r as u32, a) << 16)
            | (mul255(self.g as u32, a) << 8)
            | mul255(self.b as u32, a)
    }

    /// Mix towards `other`; `t` from 0 (self) to 255 (other). For state
    /// transitions.
    pub const fn mix(self, other: Self, t: u8) -> Self {
        const fn lane(a: u8, b: u8, t: u32) -> u8 {
            ((a as u32 * (255 - t) + b as u32 * t + 127) / 255) as u8
        }
        let t = t as u32;
        Self {
            r: lane(self.r, other.r, t),
            g: lane(self.g, other.g, t),
            b: lane(self.b, other.b, t),
            a: lane(self.a, other.a, t),
        }
    }

    /// Perceived brightness 0–255 of the sRGB values (Rec. 709 weights).
    pub const fn luma(&self) -> u8 {
        ((self.r as u32 * 54 + self.g as u32 * 183 + self.b as u32 * 19 + 128) >> 8) as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies() {
        assert_eq!(Color::rgb(0x397FCB).premultiplied(), 0xFF39_7FCB);
        assert_eq!(
            Color::rgb(0xFFFFFF).with_alpha(128).premultiplied(),
            0x8080_8080
        );
        assert_eq!(Color::TRANSPARENT.premultiplied(), 0);
        assert_eq!(Color::rgb(0xFFFFFF).luma(), 255);
        let (a, b) = (Color::rgb(0x101820), Color::rgb(0xF4F7FA));
        assert_eq!((a.mix(b, 0), a.mix(b, 255)), (a, b));
    }
}
