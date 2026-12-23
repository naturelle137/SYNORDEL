//! Copies rows of pixels to write-combining memory. Such memory is slow to
//! read and fast to write only in whole cache lines, so the main part uses
//! streaming stores of 32 bytes.

use synordel_rt::Mapping;

/// Bytes of a pixel in the framebuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Order {
    /// B8G8R8X8, as buffers have it.
    Same,
    /// R8G8B8X8
    Swapped,
}

/// Exchanges the first and third byte of a pixel.
#[cfg_attr(target_feature = "avx2", allow(dead_code))]
fn swap(pixel: u32) -> u32 {
    pixel & 0xff00_ff00 | pixel >> 16 & 0xff | (pixel & 0xff) << 16
}

/// Copies `count` pixels between byte offsets of two mappings.
///
/// # Panics
/// If they do not lie inside of the mappings; the callers have checked the
/// areas.
pub fn row(
    target: &Mapping,
    target_offset: usize,
    source: &Mapping,
    source_offset: usize,
    count: usize,
    order: Order,
) {
    let bytes = count * 4;
    assert!(
        target_offset + bytes <= target.len()
            && source_offset + bytes <= source.len()
            && target_offset.is_multiple_of(4)
            && source_offset.is_multiple_of(4),
        "row outside of the picture"
    );
    // SAFETY: the offsets were checked. The client may change its pixels
    // meanwhile; they are only copied, never interpreted.
    unsafe {
        let source = source.as_ptr().add(source_offset);
        let target = target.as_ptr().cast_mut().add(target_offset);
        #[cfg(target_feature = "avx2")]
        stream(target, source, count, order);
        #[cfg(not(target_feature = "avx2"))]
        single(target, source, count, order);
    }
}

/// Makes everything visible that was written before.
pub fn finish() {
    // SAFETY: SSE belongs to every x86-64 processor.
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::x86_64::_mm_sfence();
    }
}

/// # Safety
/// Both pointers are valid for `count` pixels and aligned to one.
unsafe fn single(target: *mut u8, source: *const u8, count: usize, order: Order) {
    for index in 0..count {
        // SAFETY: promised by the caller.
        unsafe {
            let pixel = source.cast::<u32>().add(index).read_volatile();
            let pixel = match order {
                Order::Same => pixel,
                Order::Swapped => swap(pixel),
            };
            target.cast::<u32>().add(index).write_volatile(pixel);
        }
    }
}

/// # Safety
/// As for [`single`], and the processor has AVX2.
#[cfg(any(test, target_feature = "avx2"))]
#[target_feature(enable = "avx2")]
unsafe fn stream(mut target: *mut u8, mut source: *const u8, mut count: usize, order: Order) {
    use core::arch::x86_64::*;
    const PIXELS: usize = 8;
    let first = (target.align_offset(32) / 4).min(count);
    // SAFETY: inside of the row, see above.
    unsafe {
        single(target, source, first, order);
        target = target.add(first * 4);
        source = source.add(first * 4);
    }
    count -= first;
    let exchange = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11,
        14, 13, 12, 15,
    );
    while count >= PIXELS {
        // SAFETY: at least eight pixels are left and `target` is aligned to
        // 32 bytes.
        unsafe {
            let mut pixels = _mm256_loadu_si256(source.cast());
            if order == Order::Swapped {
                pixels = _mm256_shuffle_epi8(pixels, exchange);
            }
            _mm256_stream_si256(target.cast(), pixels);
            target = target.add(32);
            source = source.add(32);
        }
        count -= PIXELS;
    }
    // SAFETY: the rest of the row.
    unsafe { single(target, source, count, order) };
}

#[cfg(test)]
mod tests {
    extern crate std;

    use alloc::vec::Vec;

    use super::*;

    #[test]
    fn all_ways_give_the_same_pixels() {
        let source: Vec<u32> = (0..300u32).map(|i| i.wrapping_mul(0x0123_4567)).collect();
        for order in [Order::Same, Order::Swapped] {
            for start in 0..10 {
                for count in (0..40).chain([255, 280]) {
                    let copy = |with: unsafe fn(*mut u8, *const u8, usize, Order)| {
                        let mut target = std::vec![0x5555_5555u32; 300];
                        // SAFETY: both have 300 pixels.
                        unsafe {
                            with(
                                target.as_mut_ptr().add(start).cast(),
                                source.as_ptr().add(start / 2).cast(),
                                count,
                                order,
                            );
                        }
                        finish();
                        target
                    };
                    let expected = copy(single);
                    assert_eq!(expected[start + count], 0x5555_5555);
                    if std::is_x86_feature_detected!("avx2") {
                        // SAFETY: just checked.
                        let streamed = copy(|t, s, c, o| unsafe { stream(t, s, c, o) });
                        assert!(streamed == expected, "{order:?} {start} {count}");
                    }
                }
            }
        }
        assert_eq!(swap(0x1122_3344), 0x1144_3322);
    }
}
