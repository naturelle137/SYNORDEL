//! Makes a picture smaller row by row: every new pixel is the average of the
//! area it covers. Shared by the decoders.
#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec;
use alloc::vec::Vec;

/// Largest size with the proportions of `from` inside of `limit`, never larger
/// than `from`.
pub fn fitting(from: (u32, u32), limit: Option<(u32, u32)>) -> (u32, u32) {
    let Some((width, height)) = limit.map(|(w, h)| (w.max(1), h.max(1))) else {
        return from;
    };
    if from.0 <= width && from.1 <= height {
        return from;
    }
    let (w, h) = (u64::from(from.0), u64::from(from.1));
    let part = |a: u64, b: u64, c: u64| ((a * b + c / 2) / c).max(1) as u32;
    if w * u64::from(height) >= h * u64::from(width) {
        (width, part(h, width.into(), w).min(height))
    } else {
        (part(w, height.into(), h).min(width), height)
    }
}

/// Fixed-point weight of a whole pixel.
const ONE: u64 = 1 << 12;

/// For each new pixel the first old one, and the weights of it and the
/// following ones.
struct Axis {
    from: u32,
    to: u32,
}

impl Axis {
    /// Borders of the new pixel `index` in units of `1 / to` old pixels.
    fn borders(&self, index: u32) -> (u64, u64) {
        let from = u64::from(self.from);
        (u64::from(index) * from, (u64::from(index) + 1) * from)
    }

    /// Share of the old pixel `old` that lies in the new pixel `index`.
    fn weight(&self, index: u32, old: u32) -> u64 {
        let (start, end) = self.borders(index);
        let to = u64::from(self.to);
        let (a, b) = (u64::from(old) * to, (u64::from(old) + 1) * to);
        let covered = b.min(end).saturating_sub(a.max(start));
        covered * ONE / to
    }
}

/// Takes the rows of a picture from the top and hands out those of the smaller
/// one with their number.
pub struct Scaler<F: FnMut(u32, &[u32])> {
    columns: Axis,
    rows: Axis,
    out: F,
    /// Sums of the current new row: four channels and the weight.
    sums: Vec<[u64; 5]>,
    line: Vec<u32>,
    old: u32,
    new: u32,
}

impl<F: FnMut(u32, &[u32])> Scaler<F> {
    pub fn new(from: (u32, u32), to: (u32, u32), out: F) -> Self {
        Self {
            columns: Axis {
                from: from.0,
                to: to.0,
            },
            rows: Axis {
                from: from.1,
                to: to.1,
            },
            out,
            sums: vec![[0; 5]; if from == to { 0 } else { to.0 as usize }],
            line: vec![0; to.0 as usize],
            old: 0,
            new: 0,
        }
    }

    pub fn row(&mut self, line: &[u32]) {
        if self.sums.is_empty() {
            (self.out)(self.old, line);
            self.old += 1;
            return;
        }
        while self.new < self.rows.to {
            let weight = self.rows.weight(self.new, self.old);
            self.add(line, weight);
            let end = self.rows.borders(self.new).1;
            if (u64::from(self.old) + 1) * u64::from(self.rows.to) < end {
                break;
            }
            self.write();
        }
        self.old += 1;
    }

    fn add(&mut self, line: &[u32], vertical: u64) {
        if vertical == 0 {
            return;
        }
        let to = u64::from(self.columns.to);
        for (index, sums) in self.sums.iter_mut().enumerate() {
            let index = index as u32;
            let (start, end) = self.columns.borders(index);
            let (first, last) = ((start / to) as u32, end.div_ceil(to) as u32);
            for old in first..last {
                let weight = self.columns.weight(index, old) * vertical;
                let Some(pixel) = line.get(old as usize) else {
                    continue;
                };
                for (sum, value) in sums.iter_mut().zip(pixel.to_le_bytes()) {
                    *sum += u64::from(value) * weight;
                }
                sums[4] += weight;
            }
        }
    }

    fn write(&mut self) {
        for (pixel, sums) in self.line.iter_mut().zip(&mut self.sums) {
            let [b, g, r, a, weight] = core::mem::take(sums);
            let mean = |sum: u64| ((sum + weight / 2) / weight.max(1)) as u8;
            *pixel = u32::from_le_bytes([mean(b), mean(g), mean(r), mean(a)]);
        }
        (self.out)(self.new, &self.line);
        self.new += 1;
    }

    /// The last row if the picture ended before.
    pub fn finish(&mut self) {
        if self.sums.iter().any(|sums| sums[4] > 0) && self.new < self.rows.to {
            self.write();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_keep_their_proportions() {
        assert_eq!(fitting((1280, 800), None), (1280, 800));
        assert_eq!(fitting((1280, 800), Some((2000, 900))), (1280, 800));
        assert_eq!(fitting((1280, 800), Some((640, 640))), (640, 400));
        assert_eq!(fitting((800, 1280), Some((640, 640))), (400, 640));
        assert_eq!(fitting((10_000, 1), Some((100, 100))), (100, 1));
        assert_eq!(fitting((5, 5), Some((0, 0))), (1, 1));
    }

    #[test]
    fn a_plain_picture_stays_plain() {
        for (from, to) in [((7, 5), (3, 2)), ((100, 80), (33, 27)), ((9, 9), (8, 1))] {
            let mut rows = Vec::new();
            let mut scaler = Scaler::new(from, to, |row, line: &[u32]| {
                rows.push((row, line.to_vec()));
            });
            let line = vec![0xFF40_80C0; from.0 as usize];
            (0..from.1).for_each(|_| scaler.row(&line));
            scaler.finish();
            assert_eq!(rows.len(), to.1 as usize);
            for (index, (row, line)) in rows.iter().enumerate() {
                assert_eq!(*row, index as u32);
                assert!(line.iter().all(|p| *p == 0xFF40_80C0), "{line:x?}");
            }
        }
    }

    #[test]
    fn halves_are_averages() {
        let mut rows = Vec::new();
        let mut scaler = Scaler::new((4, 2), (2, 1), |_, line: &[u32]| rows.push(line.to_vec()));
        let grey = |v: u32| 0xFF00_0000 | v << 16 | v << 8 | v;
        scaler.row(&[grey(0), grey(100), grey(10), grey(10)]);
        scaler.row(&[grey(100), grey(200), grey(30), grey(30)]);
        scaler.finish();
        assert_eq!(rows, [[grey(100), grey(20)]]);
    }
}
