//! Resampling with a Catmull-Rom kernel, widened when shrinking so that every
//! source pixel counts.

use crate::geom::Rect;
use crate::image::ImageRef;
use crate::math;
use alloc::vec;
use alloc::vec::Vec;

const BITS: u32 = 14;

/// Contributions to one target pixel: first source pixel and its weights.
struct Taps {
    first: usize,
    range: (usize, usize),
}

struct Axis {
    taps: Vec<Taps>,
    weights: Vec<i16>,
}

fn catmull_rom(x: f32) -> f32 {
    let x = x.abs();
    if x < 1.0 {
        (1.5 * x - 2.5) * x * x + 1.0
    } else if x < 2.0 {
        ((-0.5 * x + 2.5) * x - 4.0) * x + 2.0
    } else {
        0.0
    }
}

impl Axis {
    /// Weights for the target pixels `from..to` of `target` over `source`.
    fn new(source: u32, target: u32, from: i32, to: i32) -> Self {
        let ratio = source as f32 / target as f32;
        let widen = ratio.max(1.0);
        let mut axis = Self {
            taps: Vec::new(),
            weights: Vec::new(),
        };
        for i in from..to {
            let center = (i as f32 + 0.5) * ratio;
            let last = source as i32 - 1;
            let lo = math::floor_i(center - 2.0 * widen).clamp(0, last);
            let hi = math::ceil_i(center + 2.0 * widen).clamp(0, last);
            let start = axis.weights.len();
            let raw = |s: i32| catmull_rom((s as f32 + 0.5 - center) / widen);
            let sum: f32 = (lo..=hi).map(raw).sum();
            let (mut rest, mut peak) = (1 << BITS, start);
            for s in lo..=hi {
                let w = math::round_i(raw(s) / sum * (1 << BITS) as f32);
                rest -= w;
                axis.weights.push(w as i16);
                if w as i16 > axis.weights[peak] {
                    peak = axis.weights.len() - 1;
                }
            }
            // The weights sum up exactly, so flat areas keep their colour.
            axis.weights[peak] += rest as i16;
            axis.taps.push(Taps {
                first: lo as usize,
                range: (start, axis.weights.len()),
            });
        }
        axis
    }

    fn weights(&self, taps: &Taps) -> &[i16] {
        &self.weights[taps.range.0..taps.range.1]
    }
}

/// Rounding and shift of the horizontal pass, which keeps 4 extra bits.
const ACROSS: (i32, u32) = (1 << (BITS - 5), BITS - 4);
/// The same for the vertical pass, which removes them.
const DOWN: (i32, u32) = (1 << (BITS + 3), BITS + 4);

#[cfg(any(test, not(all(target_arch = "x86_64", target_feature = "sse2"))))]
mod scalar {
    use super::*;

    fn add(sum: &mut [i32; 4], px: [i32; 4], w: i16) {
        for (s, p) in sum.iter_mut().zip(px) {
            *s += p * w as i32;
        }
    }

    /// Weighted sum of neighbouring pixels.
    pub fn across(pixels: &[u32], weights: &[i16]) -> [i16; 4] {
        let mut sum = [ACROSS.0; 4];
        for (px, &w) in pixels.iter().zip(weights) {
            add(&mut sum, px.to_le_bytes().map(i32::from), w);
        }
        sum.map(|s| (s >> ACROSS.1) as i16)
    }

    /// Weighted sum of the pixels at `x` of all `rows`.
    pub fn down(rows: &[&[[i16; 4]]], weights: &[i16], x: usize) -> u32 {
        let mut sum = [DOWN.0; 4];
        for (row, &w) in rows.iter().zip(weights) {
            add(&mut sum, row[x].map(i32::from), w);
        }
        // The kernel overshoots at edges; colours must stay premultiplied.
        let [b, g, r, a] = sum.map(|s| s >> DOWN.1);
        let a = a.clamp(0, 255);
        u32::from_le_bytes([b, g, r, a].map(|c| c.clamp(0, a) as u8))
    }
}

/// SSE2, which every x86-64 processor has. Two source pixels per step: the
/// multiply-add instruction takes pairs of 16-bit values.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
mod simd {
    use super::*;
    use core::arch::x86_64::*;

    /// Two weights repeated four times.
    #[inline]
    #[target_feature(enable = "sse2")]
    fn pair(weights: &[i16]) -> __m128i {
        let second = weights.get(1).copied().unwrap_or(0);
        _mm_set1_epi32((weights[0] as u16 as u32 | (second as u16 as u32) << 16) as i32)
    }

    pub fn across(pixels: &[u32], weights: &[i16]) -> [i16; 4] {
        // SAFETY: the module exists only if SSE2 is enabled for the crate.
        unsafe { across_sse2(pixels, weights) }
    }

    pub fn down(rows: &[&[[i16; 4]]], weights: &[i16], x: usize) -> u32 {
        // SAFETY: as above.
        unsafe { down_sse2(rows, weights, x) }
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    fn across_sse2(pixels: &[u32], weights: &[i16]) -> [i16; 4] {
        let mut sum = _mm_set1_epi32(ACROSS.0);
        for (px, w) in pixels.chunks(2).zip(weights.chunks(2)) {
            let second = px.get(1).copied().unwrap_or(0);
            let (a, b) = (
                _mm_cvtsi32_si128(px[0] as i32),
                _mm_cvtsi32_si128(second as i32),
            );
            let mixed = _mm_unpacklo_epi8(_mm_unpacklo_epi8(a, b), _mm_setzero_si128());
            sum = _mm_add_epi32(sum, _mm_madd_epi16(mixed, pair(w)));
        }
        let sum = _mm_sra_epi32(sum, _mm_cvtsi32_si128(ACROSS.1 as i32));
        let packed = _mm_cvtsi128_si64(_mm_packs_epi32(sum, sum)) as u64;
        [
            packed as i16,
            (packed >> 16) as i16,
            (packed >> 32) as i16,
            (packed >> 48) as i16,
        ]
    }

    #[inline]
    #[target_feature(enable = "sse2")]
    fn down_sse2(rows: &[&[[i16; 4]]], weights: &[i16], x: usize) -> u32 {
        let load = |row: &[[i16; 4]]| {
            // SAFETY: `row[x]` is bounds-checked and covers the 8 bytes read;
            // the load has no alignment requirement.
            unsafe { _mm_loadl_epi64(row[x].as_ptr().cast()) }
        };
        let mut sum = _mm_set1_epi32(DOWN.0);
        for (rows, w) in rows.chunks(2).zip(weights.chunks(2)) {
            let second = rows.get(1).map_or(_mm_setzero_si128(), |row| load(row));
            let mixed = _mm_unpacklo_epi16(load(rows[0]), second);
            sum = _mm_add_epi32(sum, _mm_madd_epi16(mixed, pair(w)));
        }
        let sum = _mm_sra_epi32(sum, _mm_cvtsi32_si128(DOWN.1 as i32));
        let sum = _mm_packs_epi32(sum, sum);
        let full = _mm_min_epi16(sum, _mm_set1_epi16(255));
        let alpha = _mm_shufflelo_epi16::<0xFF>(full);
        let limited = _mm_min_epi16(full, alpha);
        _mm_cvtsi128_si32(_mm_packus_epi16(limited, limited)) as u32
    }
}

#[cfg(not(all(target_arch = "x86_64", target_feature = "sse2")))]
use scalar as kernel;
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
use simd as kernel;

/// Resamples `image` to `width` x `height` and hands the rows of `part` (in
/// target pixels) to `row(y, pixels)`.
pub fn resample(
    image: &ImageRef<'_>,
    width: u32,
    height: u32,
    part: Rect,
    mut row: impl FnMut(i32, &[u32]),
) {
    let part = part.intersect(&Rect::new(0, 0, width as i32, height as i32));
    if part.is_empty() || image.bounds().is_empty() {
        return;
    }
    let across = Axis::new(image.width, width, part.x, part.right());
    let down = Axis::new(image.height, height, part.y, part.bottom());
    // Horizontally resampled source rows with 4 extra bits. A ring as long as
    // the longest vertical kernel holds all rows needed at once.
    let columns = part.w as usize;
    let ring_len = down
        .taps
        .iter()
        .map(|t| t.range.1 - t.range.0)
        .max()
        .unwrap_or(1);
    let mut ring = vec![[0i16; 4]; columns * ring_len];
    let mut ready = down.taps[0].first;
    let mut out = vec![0u32; columns];
    for (y, taps) in down.taps.iter().enumerate() {
        let weights = down.weights(taps);
        ready = ready.max(taps.first);
        while ready < taps.first + weights.len() {
            let at = ready % ring_len * columns;
            let source = image.row(ready as u32);
            for (out, taps) in ring[at..at + columns].iter_mut().zip(&across.taps) {
                *out = kernel::across(&source[taps.first..], across.weights(taps));
            }
            ready += 1;
        }
        let mut rows: Vec<&[[i16; 4]]> = Vec::with_capacity(weights.len());
        rows.extend((0..weights.len()).map(|i| {
            let at = (taps.first + i) % ring_len * columns;
            &ring[at..at + columns]
        }));
        for (x, out) in out.iter_mut().enumerate() {
            *out = kernel::down(&rows, weights, x);
        }
        row(part.y + y as i32, &out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::Image;
    use crate::raster::tests::Rng;

    fn run(image: &Image, w: u32, h: u32, part: Rect) -> Vec<u32> {
        let mut out = Vec::new();
        resample(&image.as_ref(), w, h, part, |_, row| {
            out.extend_from_slice(row)
        });
        out
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    #[test]
    fn simd_equals_scalar() {
        let mut rng = Rng(8);
        for _ in 0..3000 {
            let n = 1 + rng.below(9) as usize;
            let pixels: Vec<u32> = (0..n).map(|_| rng.next()).collect();
            let weights: Vec<i16> = (0..n).map(|_| rng.below(6000) as i16 - 1500).collect();
            assert_eq!(
                simd::across(&pixels, &weights),
                scalar::across(&pixels, &weights)
            );
            let pixels: Vec<[i16; 4]> = (0..n)
                .map(|_| [(); 4].map(|_| rng.below(5000) as i16 - 400))
                .collect();
            let rows: Vec<&[[i16; 4]]> = pixels.iter().map(core::slice::from_ref).collect();
            assert_eq!(
                simd::down(&rows, &weights, 0),
                scalar::down(&rows, &weights, 0)
            );
        }
    }

    #[test]
    fn same_size_and_flat_colour_are_exact() {
        let mut rng = Rng(5);
        let pixels: Vec<u32> = (0..35 * 20).map(|_| rng.next() | 0xFF00_0000).collect();
        let image = Image::from_pixels(35, 20, pixels.clone()).unwrap();
        assert_eq!(run(&image, 35, 20, Rect::new(0, 0, 35, 20)), pixels);
        let flat = Image::from_pixels(17, 9, vec![0x8020_4080; 17 * 9]).unwrap();
        for (w, h) in [(1, 1), (5, 3), (17, 40), (200, 7)] {
            let out = run(&flat, w, h, Rect::new(0, 0, w as i32, h as i32));
            assert!(out.len() == (w * h) as usize && out.iter().all(|&p| p == 0x8020_4080));
        }
    }

    #[test]
    fn parts_match_the_whole() {
        let mut rng = Rng(6);
        let image = Image::from_pixels(
            50,
            40,
            (0..2000).map(|_| rng.next() | 0xFF00_0000).collect(),
        )
        .unwrap();
        for (w, h) in [(23u32, 31u32), (120, 90)] {
            let all = run(&image, w, h, Rect::new(0, 0, w as i32, h as i32));
            let part = Rect::new(7, 11, 13, 9);
            let out = run(&image, w, h, part);
            for (y, row) in out.chunks(13).enumerate() {
                let at = (y + 11) * w as usize + 7;
                assert_eq!(row, &all[at..at + 13]);
            }
        }
    }

    #[test]
    fn shrinking_averages_and_stays_premultiplied() {
        let checker = (0..64 * 64)
            .map(|i| if (i + i / 64) % 2 == 0 { !0 } else { 0u32 })
            .collect();
        let image = Image::from_pixels(64, 64, checker).unwrap();
        for px in run(&image, 8, 8, Rect::new(1, 1, 6, 6)) {
            let [b, g, r, a] = px.to_le_bytes();
            assert!(
                (a as i32 - 128).abs() <= 2 && b <= a && g <= a && r <= a,
                "{px:08x}"
            );
        }
    }
}
