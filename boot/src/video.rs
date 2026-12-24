//! Choice of the display mode.

/// Larger modes cost memory and time without a benefit for software drawing.
pub const LIMIT: Size = (2560, 1600);
/// Below this the desktop is not usable; prefer another mode.
const COMFORTABLE: Size = (1024, 720);

pub type Size = (u32, u32);

const fn fits(size: Size, limit: Size) -> bool {
    size.0 <= limit.0 && size.1 <= limit.1
}

/// Native size of a display: first detailed timing of its EDID block.
pub fn native_size(edid: &[u8]) -> Option<Size> {
    let block = edid.first_chunk::<128>()?;
    if block[..8] != [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0] {
        return None;
    }
    let timing = &block[54..72];
    if timing[0] == 0 && timing[1] == 0 {
        return None;
    }
    let width = u32::from(timing[2]) | u32::from(timing[4] & 0xf0) << 4;
    let height = u32::from(timing[5]) | u32::from(timing[7] & 0xf0) << 4;
    (width > 0 && height > 0).then_some((width, height))
}

/// `1280x800`
pub fn parse_size(text: &str) -> Option<Size> {
    let (width, height) = text.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

/// Index of the mode to use: the requested one, else the native one, else the
/// current one if it is usable, else the largest within the limit.
pub fn choose(
    modes: &[Size],
    requested: Option<Size>,
    native: Option<Size>,
    current: Size,
) -> Option<usize> {
    let find = |wanted: Size| modes.iter().position(|&mode| mode == wanted);
    let largest = |limit: Size| {
        (0..modes.len())
            .filter(|&index| fits(modes[index], limit))
            .max_by_key(|&index| (u64::from(modes[index].0) * u64::from(modes[index].1), index))
    };
    requested
        .and_then(find)
        .or_else(|| native.filter(|&size| fits(size, LIMIT)).and_then(find))
        .or_else(|| {
            (fits(COMFORTABLE, current) && fits(current, LIMIT))
                .then(|| find(current))
                .flatten()
        })
        .or_else(|| largest(LIMIT))
        .or_else(|| find(current))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MODES: [Size; 5] = [
        (640, 480),
        (800, 600),
        (1920, 1200),
        (2560, 1600),
        (3840, 2160),
    ];

    #[test]
    fn order_of_preference() {
        let choose =
            |requested, native, current| MODES[choose(&MODES, requested, native, current).unwrap()];
        assert_eq!(
            choose(Some((800, 600)), Some((1920, 1200)), (640, 480)),
            (800, 600)
        );
        assert_eq!(
            choose(Some((801, 600)), Some((1920, 1200)), (640, 480)),
            (1920, 1200)
        );
        assert_eq!(choose(None, None, (1920, 1200)), (1920, 1200));
        assert_eq!(choose(None, None, (640, 480)), (2560, 1600));
        assert_eq!(choose(None, Some((3840, 2160)), (3840, 2160)), (2560, 1600));
        assert_eq!(super::choose(&[], None, None, (1, 1)), None);
        assert_eq!(
            super::choose(&[(3840, 2160)], None, None, (3840, 2160)),
            Some(0)
        );
    }

    #[test]
    fn edid() {
        let mut block = [0u8; 128];
        block[1..7].fill(0xff);
        assert_eq!(native_size(&block), None);
        block[54..62].copy_from_slice(&[1, 1, 0x80, 0, 0x70, 0xb0, 0, 0x40]);
        assert_eq!(native_size(&block), Some((1920, 1200)));
        assert_eq!(native_size(&block[..100]), None);
        assert_eq!(parse_size("1280x800"), Some((1280, 800)));
        assert_eq!(parse_size("1280"), None);
    }
}
