//! Row operations on premultiplied pixels: AVX2 and scalar versions with
//! bit-identical results.
//!
//! All arithmetic is in sRGB values like the brand colours were chosen;
//! text corrects its coverage instead (see `text::gamma`).

/// `a * b / 255`, correctly rounded, for values up to 255.
#[inline(always)]
pub const fn mul255(a: u32, b: u32) -> u32 {
    ((a * b + 128) * 257) >> 16
}

/// Every channel of `px` times `k / 255`.
#[inline(always)]
pub const fn scale_pixel(px: u32, k: u32) -> u32 {
    (mul255(px >> 24, k) << 24)
        | (mul255((px >> 16) & 255, k) << 16)
        | (mul255((px >> 8) & 255, k) << 8)
        | mul255(px & 255, k)
}

/// Per-channel saturating sum. Valid premultiplied input never saturates,
/// but buffers of other components are not trusted to be valid.
#[inline(always)]
fn add_pixel(a: u32, b: u32) -> u32 {
    let (a, b) = (a.to_ne_bytes(), b.to_ne_bytes());
    u32::from_ne_bytes([
        a[0].saturating_add(b[0]),
        a[1].saturating_add(b[1]),
        a[2].saturating_add(b[2]),
        a[3].saturating_add(b[3]),
    ])
}

/// Source over destination for one pixel.
#[inline(always)]
pub fn over(dst: u32, src: u32) -> u32 {
    add_pixel(src, scale_pixel(dst, 255 - (src >> 24)))
}

/// Whether the AVX2 versions may run. Components are compiled for x86-64-v3,
/// so this is a constant there.
#[inline(always)]
pub fn has_avx2() -> bool {
    #[cfg(all(
        target_arch = "x86_64",
        any(test, feature = "std"),
        not(target_feature = "avx2")
    ))]
    return std::arch::is_x86_feature_detected!("avx2");
    #[cfg(not(all(
        target_arch = "x86_64",
        any(test, feature = "std"),
        not(target_feature = "avx2")
    )))]
    cfg!(all(target_arch = "x86_64", target_feature = "avx2"))
}

macro_rules! dispatch {
    ($name:ident ( $($arg:expr),* )) => {{
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if has_avx2() {
            // SAFETY: `has_avx2` confirmed the only requirement of the callee.
            return unsafe { avx2::$name($($arg),*) };
        }
        scalar::$name($($arg),*)
    }};
}

/// Blends the constant premultiplied `px` over `dst`.
pub fn fill(dst: &mut [u32], px: u32) {
    match px >> 24 {
        255 => dst.fill(px),
        0 if px == 0 => {}
        _ => dispatch!(fill(dst, px)),
    }
}

/// Blends `px` over `dst`, weighted by the coverage of each pixel. Uses the
/// shorter of both lengths.
pub fn fill_mask(dst: &mut [u32], cover: &[u8], px: u32) {
    dispatch!(fill_mask(dst, cover, px))
}

/// Blends `src` over `dst`. Uses the shorter of both lengths.
pub fn blit(dst: &mut [u32], src: &[u32]) {
    dispatch!(blit(dst, src))
}

/// Blends `src` with constant `opacity` over `dst`.
pub fn blit_opacity(dst: &mut [u32], src: &[u32], opacity: u8) {
    match opacity {
        0 => {}
        255 => blit(dst, src),
        _ => dispatch!(blit_opacity(dst, src, opacity)),
    }
}

pub mod scalar {
    use super::*;

    pub fn fill(dst: &mut [u32], px: u32) {
        let keep = 255 - (px >> 24);
        for d in dst {
            *d = add_pixel(px, scale_pixel(*d, keep));
        }
    }

    pub fn fill_mask(dst: &mut [u32], cover: &[u8], px: u32) {
        for (d, &c) in dst.iter_mut().zip(cover) {
            if c != 0 {
                *d = over(*d, scale_pixel(px, c as u32));
            }
        }
    }

    pub fn blit(dst: &mut [u32], src: &[u32]) {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = over(*d, s);
        }
    }

    pub fn blit_opacity(dst: &mut [u32], src: &[u32], opacity: u8) {
        for (d, &s) in dst.iter_mut().zip(src) {
            *d = over(*d, scale_pixel(s, opacity as u32));
        }
    }
}

// Soft-float targets like the loader cannot use vector registers at all.
#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
pub mod avx2 {
    use super::scalar;
    use core::arch::x86_64::*;

    const LANES: usize = 8;

    /// `mul255` for sixteen 16-bit lanes.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn mul(a: __m256i, b: __m256i) -> __m256i {
        let t = _mm256_add_epi16(_mm256_mullo_epi16(a, b), _mm256_set1_epi16(128));
        _mm256_mulhi_epu16(t, _mm256_set1_epi16(257))
    }

    /// Repeats the alpha of each 16-bit-per-channel pixel in all its lanes.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn alpha(v: __m256i) -> __m256i {
        _mm256_shufflehi_epi16::<0xFF>(_mm256_shufflelo_epi16::<0xFF>(v))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn unpack(v: __m256i) -> (__m256i, __m256i) {
        let zero = _mm256_setzero_si256();
        (_mm256_unpacklo_epi8(v, zero), _mm256_unpackhi_epi8(v, zero))
    }

    /// `src + dst * (255 - src.a) / 255`, source already in 16-bit lanes.
    #[inline]
    #[target_feature(enable = "avx2")]
    fn over(dst: __m256i, lo: __m256i, hi: __m256i) -> __m256i {
        let full = _mm256_set1_epi16(255);
        let (dlo, dhi) = unpack(dst);
        let dlo = mul(dlo, _mm256_sub_epi16(full, alpha(lo)));
        let dhi = mul(dhi, _mm256_sub_epi16(full, alpha(hi)));
        _mm256_adds_epu8(_mm256_packus_epi16(lo, hi), _mm256_packus_epi16(dlo, dhi))
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn load(p: &[u32; LANES]) -> __m256i {
        // SAFETY: the reference covers 32 readable bytes; unaligned load.
        unsafe { _mm256_loadu_si256(p.as_ptr().cast()) }
    }

    #[inline]
    #[target_feature(enable = "avx2")]
    fn store(p: &mut [u32; LANES], v: __m256i) {
        // SAFETY: the reference covers 32 writable bytes; unaligned store.
        unsafe { _mm256_storeu_si256(p.as_mut_ptr().cast(), v) }
    }

    #[target_feature(enable = "avx2")]
    pub fn fill(dst: &mut [u32], px: u32) {
        let src = _mm256_set1_epi32(px as i32);
        let keep = _mm256_set1_epi16(255 - (px >> 24) as i16);
        let (chunks, rest) = dst.as_chunks_mut::<LANES>();
        for d in chunks {
            let (lo, hi) = unpack(load(d));
            let scaled = _mm256_packus_epi16(mul(lo, keep), mul(hi, keep));
            store(d, _mm256_adds_epu8(src, scaled));
        }
        scalar::fill(rest, px);
    }

    #[target_feature(enable = "avx2")]
    pub fn fill_mask(dst: &mut [u32], cover: &[u8], px: u32) {
        let len = dst.len().min(cover.len());
        let (chunks, rest) = dst[..len].as_chunks_mut::<LANES>();
        let (covers, cover_rest) = cover[..len].as_chunks::<LANES>();
        let src = _mm256_set1_epi32(px as i32);
        let (slo, shi) = unpack(src);
        let opaque = px >> 24 == 255;
        // One coverage byte per pixel becomes four equal bytes.
        let spread = _mm256_setr_epi8(
            0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8, 12, 12, 12, 12, 0, 0, 0, 0, 4, 4, 4, 4, 8, 8, 8, 8,
            12, 12, 12, 12,
        );
        for (d, c) in chunks.iter_mut().zip(covers) {
            let bits = u64::from_le_bytes(*c);
            if bits == 0 {
                continue;
            }
            if bits == u64::MAX && opaque {
                store(d, src);
                continue;
            }
            let c = _mm256_cvtepu8_epi32(_mm_cvtsi64_si128(bits as i64));
            let (clo, chi) = unpack(_mm256_shuffle_epi8(c, spread));
            store(d, over(load(d), mul(slo, clo), mul(shi, chi)));
        }
        scalar::fill_mask(rest, cover_rest, px);
    }

    #[target_feature(enable = "avx2")]
    pub fn blit(dst: &mut [u32], src: &[u32]) {
        let len = dst.len().min(src.len());
        let (chunks, rest) = dst[..len].as_chunks_mut::<LANES>();
        let (sources, src_rest) = src[..len].as_chunks::<LANES>();
        let alpha_bits = _mm256_set1_epi32(0xFF00_0000u32 as i32);
        for (d, s) in chunks.iter_mut().zip(sources) {
            let s = load(s);
            // Windows are mostly opaque; skip reading the destination then.
            if _mm256_testc_si256(s, alpha_bits) != 0 {
                store(d, s);
            } else if _mm256_testz_si256(s, s) == 0 {
                let (lo, hi) = unpack(s);
                store(d, over(load(d), lo, hi));
            }
        }
        scalar::blit(rest, src_rest);
    }

    #[target_feature(enable = "avx2")]
    pub fn blit_opacity(dst: &mut [u32], src: &[u32], opacity: u8) {
        let len = dst.len().min(src.len());
        let (chunks, rest) = dst[..len].as_chunks_mut::<LANES>();
        let (sources, src_rest) = src[..len].as_chunks::<LANES>();
        let k = _mm256_set1_epi16(opacity as i16);
        for (d, s) in chunks.iter_mut().zip(sources) {
            let (lo, hi) = unpack(load(s));
            store(d, over(load(d), mul(lo, k), mul(hi, k)));
        }
        scalar::blit_opacity(rest, src_rest, opacity);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::tests::Rng;

    #[test]
    fn mul255_is_exact() {
        for a in 0..=255u32 {
            for b in 0..=255u32 {
                assert_eq!(mul255(a, b), ((a * b) as f64 / 255.0).round() as u32);
            }
        }
    }

    /// Random pixels, valid and invalid, with many fully opaque and empty.
    fn pixels(rng: &mut Rng, n: usize) -> Vec<u32> {
        let mode = rng.below(4);
        (0..n)
            .map(|_| match mode {
                0 => rng.next() | 0xFF00_0000,
                1 => 0,
                2 => rng.next(),
                _ => scale_pixel(rng.next() | 0xFF00_0000, rng.below(256)),
            })
            .collect()
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    #[test]
    fn avx2_equals_scalar() {
        if !has_avx2() {
            eprintln!("no AVX2 on this machine");
            return;
        }
        let mut rng = Rng(3);
        for round in 0..4000 {
            let n = rng.below(70) as usize;
            let dst = pixels(&mut rng, n);
            let src = pixels(&mut rng, n);
            let cover: Vec<u8> = (0..n)
                .map(|_| match round % 3 {
                    0 => 255,
                    1 => rng.below(256) as u8,
                    _ => rng.below(2) as u8 * 255,
                })
                .collect();
            let px = pixels(&mut rng, 1)[0];
            let k = rng.below(256) as u8;
            let run = |f: &dyn Fn(&mut [u32])| {
                let mut out = dst.clone();
                f(&mut out);
                out
            };
            // SAFETY: AVX2 was detected above.
            unsafe {
                assert_eq!(run(&|d| avx2::fill(d, px)), run(&|d| scalar::fill(d, px)));
                assert_eq!(
                    run(&|d| avx2::fill_mask(d, &cover, px)),
                    run(&|d| scalar::fill_mask(d, &cover, px))
                );
                assert_eq!(
                    run(&|d| avx2::blit(d, &src)),
                    run(&|d| scalar::blit(d, &src))
                );
                assert_eq!(
                    run(&|d| avx2::blit_opacity(d, &src, k)),
                    run(&|d| scalar::blit_opacity(d, &src, k))
                );
            }
        }
    }

    #[test]
    fn over_edge_cases() {
        assert_eq!(over(0xFF11_2233, 0), 0xFF11_2233);
        assert_eq!(over(0xFF11_2233, 0xFF44_5566), 0xFF44_5566);
        let mut row = [0xFF00_0000u32; 3];
        fill_mask(&mut row, &[0, 255, 128, 9], 0xFFFF_FFFF);
        assert_eq!(row, [0xFF00_0000, 0xFFFF_FFFF, 0xFF80_8080]);
    }
}
