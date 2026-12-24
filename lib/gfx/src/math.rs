//! Float helpers missing in `core`.

/// Largest integer not above `v`; saturates outside the `i32` range.
#[inline]
pub fn floor_i(v: f32) -> i32 {
    let t = v as i32;
    if (t as f32) > v {
        t.saturating_sub(1)
    } else {
        t
    }
}

/// Smallest integer not below `v`; saturates outside the `i32` range.
#[inline]
pub fn ceil_i(v: f32) -> i32 {
    let t = v as i32;
    if (t as f32) < v {
        t.saturating_add(1)
    } else {
        t
    }
}

/// Nearest integer, halves upwards.
#[inline]
pub fn round_i(v: f32) -> i32 {
    floor_i(v + 0.5)
}

pub use libm::{cosf as cos, powf as pow, sinf as sin, sqrtf as sqrt};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding() {
        assert_eq!([floor_i(-0.5), floor_i(1.9), floor_i(-2.0)], [-1, 1, -2]);
        assert_eq!([ceil_i(-0.5), ceil_i(1.1), ceil_i(2.0)], [0, 2, 2]);
        assert_eq!([round_i(-0.5), round_i(0.5), round_i(-1.6)], [0, 1, -2]);
        assert_eq!(floor_i(f32::NEG_INFINITY), i32::MIN);
        assert_eq!(ceil_i(f32::MAX), i32::MAX);
        assert_eq!(floor_i(f32::NAN), 0);
    }
}
