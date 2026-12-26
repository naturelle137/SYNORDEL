//! What the file says around the pixels: its segments up to the first scan,
//! whether it has an end, and the orientation in Exif.

/// What the segments before the first scan say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Segments {
    pub progressive: bool,
    /// Pixels per metre, from JFIF.
    pub density: Option<(u32, u32)>,
    /// The end-of-image marker is there. Without it the file is cut off.
    pub ended: bool,
}

pub fn segments(file: &[u8]) -> Segments {
    let mut found = Segments::default();
    // Behind the start-of-image marker.
    let mut rest = file.get(2..).unwrap_or_default();
    while let [0xFF, marker, tail @ ..] = rest {
        match marker {
            // Fill bytes.
            0xFF => {
                rest = &rest[1..];
                continue;
            }
            // Without a length.
            0x01 | 0xD0..=0xD8 => {
                rest = tail;
                continue;
            }
            0xD9 => break,
            _ => {}
        }
        let Some(&[high, low]) = tail.first_chunk::<2>() else {
            break;
        };
        let length = usize::from(u16::from_be_bytes([high, low]));
        let Some(body) = tail.get(2..length) else {
            break;
        };
        match marker {
            0xC2 | 0xC6 | 0xCA | 0xCE => found.progressive = true,
            0xE0 => found.density = density(body).or(found.density),
            // Inside of the scans a 0xFF of the data is followed by 0, so the
            // end marker cannot be mistaken. What follows it (further pictures
            // of some cameras) does not matter.
            0xDA => {
                let data = &tail[length..];
                found.ended = data.windows(2).any(|pair| pair == [0xFF, 0xD9]);
                break;
            }
            _ => {}
        }
        rest = &tail[length..];
    }
    found
}

fn density(body: &[u8]) -> Option<(u32, u32)> {
    let &[unit, a, b, c, d] = body.strip_prefix(b"JFIF\0")?.get(2..)?.first_chunk()?;
    let (x, y) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
    // Dots per inch or per centimetre; 0 is only a proportion.
    let metre = |value: u16| match unit {
        1 => Some((u32::from(value) * 10_000 + 127) / 254),
        2 => Some(u32::from(value) * 100),
        _ => None,
    };
    match (metre(x)?, metre(y)?) {
        (x @ 1.., y @ 1..) => Some((x, y)),
        _ => None,
    }
}

/// Orientation (1 to 8) in Exif data, which begins with the TIFF header; 1 if
/// it says nothing sensible.
pub fn orientation(exif: &[u8]) -> u8 {
    read_orientation(exif).unwrap_or(1)
}

fn read_orientation(exif: &[u8]) -> Option<u8> {
    let little = match exif.get(..2)? {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let short = |at: usize| {
        let bytes = *exif.get(at..)?.first_chunk::<2>()?;
        Some(match little {
            true => u16::from_le_bytes(bytes),
            false => u16::from_be_bytes(bytes),
        })
    };
    let long = |at: usize| {
        let bytes = *exif.get(at..)?.first_chunk::<4>()?;
        Some(match little {
            true => u32::from_le_bytes(bytes),
            false => u32::from_be_bytes(bytes),
        })
    };
    if short(2)? != 42 {
        return None;
    }
    let directory = usize::try_from(long(4)?).ok()?;
    let count = usize::from(short(directory)?);
    let entry = (0..count)
        .map(|index| directory.saturating_add(2 + 12 * index))
        .find(|&at| short(at) == Some(0x0112))?;
    // A short, held in the entry itself.
    if short(entry + 2)? != 3 {
        return None;
    }
    u8::try_from(short(entry + 8)?)
        .ok()
        .filter(|value| (1..=8).contains(value))
}
