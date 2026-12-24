//! Small pictures of windows: the mean of all pixels that fall into one.

use alloc::vec;
use alloc::vec::Vec;

/// Largest size with the shape of `from` inside of `limit`, never larger than
/// `from`. `None` if one of them is empty.
pub fn fit(from: (u32, u32), limit: (u32, u32)) -> Option<(u32, u32)> {
    if from.0 == 0 || from.1 == 0 || limit.0 == 0 || limit.1 == 0 {
        return None;
    }
    if from.0 <= limit.0 && from.1 <= limit.1 {
        return Some(from);
    }
    let (w, h) = (u64::from(from.0), u64::from(from.1));
    let (across, down) = (u64::from(limit.0), u64::from(limit.1));
    let to = if across * h <= down * w {
        (across, across * h / w)
    } else {
        (down * w / h, down)
    };
    Some((to.0.max(1) as u32, to.1.max(1) as u32))
}

/// `from` is the size of `pixels`, `to` at most that.
pub fn shrink(pixels: &[u32], from: (u32, u32), to: (u32, u32)) -> Vec<u32> {
    if from == to {
        return pixels.to_vec();
    }
    let (width, height) = (from.0 as usize, from.1 as usize);
    let (columns, rows) = (to.0 as usize, to.1 as usize);
    let edges: Vec<usize> = (0..=columns).map(|x| x * width / columns).collect();
    let mut result = Vec::with_capacity(columns * rows);
    let mut sums = vec![[0u32; 4]; columns];
    for row in 0..rows {
        let (top, bottom) = (row * height / rows, (row + 1) * height / rows);
        sums.fill([0; 4]);
        for line in pixels[top * width..bottom * width].chunks_exact(width) {
            for (sum, range) in sums.iter_mut().zip(edges.windows(2)) {
                for pixel in &line[range[0]..range[1]] {
                    for (sum, part) in sum.iter_mut().zip(pixel.to_le_bytes()) {
                        *sum += u32::from(part);
                    }
                }
            }
        }
        for (sum, range) in sums.iter().zip(edges.windows(2)) {
            let count = ((range[1] - range[0]) * (bottom - top)) as u32;
            result.push(u32::from_le_bytes(
                sum.map(|sum| ((sum + count / 2) / count) as u8),
            ));
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        assert_eq!(fit((1600, 1000), (320, 320)), Some((320, 200)));
        assert_eq!(fit((1000, 1600), (320, 320)), Some((200, 320)));
        assert_eq!(fit((100, 100), (320, 320)), Some((100, 100)));
        assert_eq!(fit((5000, 1), (10, 10)), Some((10, 1)));
        assert_eq!(fit((0, 1), (10, 10)), None);
        assert_eq!(fit((1, 1), (0, 10)), None);
    }

    #[test]
    fn means() {
        let pixels = [0x0000_0000, 0x0202_0202, 0x0404_0404, 0x0606_0606];
        assert_eq!(shrink(&pixels, (2, 2), (1, 1)), [0x0303_0303]);
        assert_eq!(shrink(&pixels, (2, 2), (2, 1)), [0x0202_0202, 0x0404_0404]);
        // Every pixel counts once, whatever the sizes are.
        for (from, to) in [((7, 5), (3, 2)), ((100, 60), (33, 20))] {
            let pixels = vec![0xff20_4060; from.0 * from.1];
            let from = (from.0 as u32, from.1 as u32);
            let small = shrink(&pixels, from, to);
            assert_eq!(small.len(), (to.0 * to.1) as usize);
            assert!(small.iter().all(|pixel| *pixel == 0xff20_4060));
        }
    }
}
