//! Turns and mirrors a picture as the camera held it.

/// Whether width and height change places.
pub fn swaps(orientation: u8) -> bool {
    orientation >= 5
}

/// Where the pixels of the upright picture come from in the stored one, as
/// indices into it row by row: `first + x * right + y * down`.
#[derive(Clone, Copy, Debug)]
pub struct Walk {
    pub first: isize,
    pub right: isize,
    pub down: isize,
}

/// `stored` is the size of the picture as it is in the file.
pub fn walk(orientation: u8, stored: (u32, u32)) -> Walk {
    let (w, h) = (stored.0 as isize, stored.1 as isize);
    let (top_right, bottom_left, bottom_right) = (w - 1, (h - 1) * w, h * w - 1);
    let (first, right, down) = match orientation {
        2 => (top_right, -1, w),
        3 => (bottom_right, -1, -w),
        4 => (bottom_left, 1, -w),
        5 => (0, w, 1),
        6 => (bottom_left, -w, 1),
        7 => (bottom_right, -w, -1),
        8 => (top_right, w, -1),
        _ => (0, 1, w),
    };
    Walk { first, right, down }
}

/// Rows handed out at once.
pub const BAND: usize = 32;

/// Hands out the upright picture of `size` pixels in bands of rows, with the
/// number of their first row. `pixel` reads the stored one. It goes through
/// tiles, so that a turned picture does not miss the cache at every pixel.
pub fn turn(
    walk: Walk,
    size: (u32, u32),
    band: &mut [u32],
    pixel: impl Fn(usize) -> u32,
    mut out: impl FnMut(u32, &[u32]),
) {
    let (width, height) = (size.0 as usize, size.1 as usize);
    for top in (0..height).step_by(BAND) {
        let rows = BAND.min(height - top);
        for left in (0..width).step_by(BAND) {
            for row in 0..rows {
                let start = walk.first + (top + row) as isize * walk.down;
                let line = &mut band[row * width..][..width];
                let end = width.min(left + BAND);
                for (x, to) in line[left..end].iter_mut().enumerate() {
                    *to = pixel((start + (left + x) as isize * walk.right) as usize);
                }
            }
        }
        out(top as u32, &band[..rows * width]);
    }
}
