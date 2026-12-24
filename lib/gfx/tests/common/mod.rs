//! Fonts and random numbers for the integration tests.
#![allow(dead_code)]

use synordel_gfx::{FontId, FontSystem};

pub struct Fonts {
    pub system: FontSystem,
    pub inter: FontId,
    pub medium: FontId,
    pub manrope: FontId,
    pub mono: FontId,
}

pub fn font_data(name: &str) -> &'static [u8] {
    let path = format!(
        "{}/../../brand/generated/fonts/{name}.ttf",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .leak()
}

pub fn fonts() -> Fonts {
    let mut system = FontSystem::new();
    let mut add = |name| system.add(font_data(name)).unwrap();
    let (inter, medium) = (add("inter-regular"), add("inter-medium"));
    let (manrope, mono) = (add("manrope-semibold"), add("jetbrainsmono-regular"));
    system.set_fallback(&[inter, mono]);
    Fonts {
        system,
        inter,
        medium,
        manrope,
        mono,
    }
}

/// xorshift*
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }

    pub fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }

    /// Mostly near the canvas, sometimes at the limits of the number range.
    pub fn coordinate(&mut self) -> i32 {
        match self.below(12) {
            0 => i32::MIN,
            1 => i32::MAX,
            2 => self.next() as i32,
            _ => self.below(160) as i32 - 40,
        }
    }
}
