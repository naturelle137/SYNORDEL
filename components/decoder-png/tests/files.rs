//! Compared with the `png` crate, on files it has written and on broken ones.

use png::{BitDepth, ColorType, Transformations};
use synordel_decoder_png::png as ours;

/// Small generator, so that failures can be repeated.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
}

const KINDS: [(ColorType, &[BitDepth]); 5] = {
    use BitDepth::{Eight, Four, One, Sixteen, Two};
    [
        (ColorType::Grayscale, &[One, Two, Four, Eight, Sixteen]),
        (ColorType::Rgb, &[Eight, Sixteen]),
        (ColorType::Indexed, &[One, Two, Four, Eight]),
        (ColorType::GrayscaleAlpha, &[Eight, Sixteen]),
        (ColorType::Rgba, &[Eight, Sixteen]),
    ]
};

fn file(random: &mut Random, width: u32, height: u32, color: ColorType, bits: BitDepth) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(bits);
    let filters = [
        png::Filter::NoFilter,
        png::Filter::Sub,
        png::Filter::Up,
        png::Filter::Avg,
        png::Filter::Paeth,
        png::Filter::Adaptive,
    ];
    encoder.set_filter(filters[random.below(filters.len())]);
    if color == ColorType::Indexed {
        let entries = 1 << bits as u8;
        let palette: Vec<u8> = (0..entries * 3).map(|_| random.next() as u8).collect();
        encoder.set_palette(palette);
        if random.below(2) == 0 {
            encoder.set_trns(
                (0..entries / 2 + 1)
                    .map(|_| random.next() as u8)
                    .collect::<Vec<_>>(),
            );
        }
    }
    let mut writer = encoder.write_header().unwrap();
    let channels = color.samples();
    let row = (width as usize * channels * bits as usize).div_ceil(8);
    // Smooth areas and noise, so that all kinds of blocks appear.
    let mut last = 0u8;
    let data: Vec<u8> = (0..row * height as usize)
        .map(|_| {
            if random.below(3) == 0 {
                last = random.next() as u8;
            }
            last
        })
        .collect();
    writer.write_image_data(&data).unwrap();
    writer.finish().unwrap();
    out
}

fn premultiplied(rgba: [u8; 4]) -> u32 {
    let [r, g, b, a] = rgba;
    let part = |c: u8| ((c as u32 * a as u32 + 127) / 255) as u8;
    u32::from_le_bytes([part(b), part(g), part(r), a])
}

fn reference(file: &[u8]) -> Option<Vec<u32>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(file));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let mut data = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut data).ok()?;
    let data = &data[..info.buffer_size()];
    let samples = info.color_type.samples();
    let color = |p: &[u8]| {
        premultiplied(match *p {
            [g] => [g, g, g, 255],
            [g, a] => [g, g, g, a],
            [r, g, b] => [r, g, b, 255],
            [r, g, b, a] => [r, g, b, a],
            _ => unreachable!(),
        })
    };
    Some(data.chunks_exact(samples).map(color).collect())
}

fn decoded(file: &[u8]) -> Result<(ours::Header, Vec<u32>, u32), ours::Error> {
    let header = ours::header(file)?;
    let mut pixels = Vec::new();
    let mut next = 0;
    let rows = ours::decode(file, &mut |row, line| {
        assert_eq!((row, line.len()), (next, header.width as usize));
        next += 1;
        pixels.extend_from_slice(line);
    })?;
    assert!(rows >= 1 && rows <= header.height);
    Ok((header, pixels, rows))
}

#[test]
fn every_kind_is_read_like_the_reference() {
    let mut random = Random(0x5EED_1234_5678_9ABC);
    for round in 0..40 {
        for (color, depths) in KINDS {
            for &bits in depths {
                let (width, height) = (1 + random.below(70) as u32, 1 + random.below(50) as u32);
                let file = file(&mut random, width, height, color, bits);
                let (header, pixels, rows) = decoded(&file).unwrap();
                assert_eq!((header.width, header.height, rows), (width, height, height));
                let wanted = reference(&file).unwrap();
                let near = |a: u32, b: u32| {
                    let (a, b) = (a.to_le_bytes(), b.to_le_bytes());
                    // The reference cuts 16 bits off, this one rounds.
                    a.into_iter()
                        .zip(b)
                        .all(|(a, b)| a.abs_diff(b) <= (bits == BitDepth::Sixteen) as u8 * 2)
                };
                let same = pixels.iter().zip(&wanted).all(|(a, b)| near(*a, *b));
                assert!(
                    same && pixels.len() == wanted.len(),
                    "{color:?} {bits:?} {round}"
                );
            }
        }
    }
}

/// The encoder does not write Adam7: rearrange the pixels by hand.
fn interlaced(width: u32, height: u32, pixels: &[[u8; 3]]) -> Vec<u8> {
    let passes = [
        (0, 8, 0, 8),
        (4, 8, 0, 8),
        (0, 4, 4, 8),
        (2, 4, 0, 4),
        (0, 2, 2, 4),
        (1, 2, 0, 2),
        (0, 1, 1, 2),
    ];
    let mut raw = Vec::new();
    for (x0, dx, y0, dy) in passes {
        for y in (y0..height).step_by(dy) {
            let row: Vec<u8> = (x0..width)
                .step_by(dx)
                .flat_map(|x| pixels[(y * width + x) as usize])
                .collect();
            if !row.is_empty() {
                raw.push(0);
                raw.extend(row);
            }
        }
    }
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend((data.len() as u32).to_be_bytes());
        let body = [kind, data].concat();
        out.extend(&body);
        out.extend(crc(&body).to_be_bytes());
    };
    let mut head = Vec::new();
    head.extend(width.to_be_bytes());
    head.extend(height.to_be_bytes());
    head.extend([8, 2, 0, 0, 1]);
    chunk(b"IHDR", &head);
    chunk(b"pHYs", &[0, 0, 0x0B, 0x13, 0, 0, 0x0B, 0x13, 1]);
    let packed = miniz_oxide::deflate::compress_to_vec_zlib(&raw, 6);
    for part in packed.chunks(100) {
        chunk(b"IDAT", part);
    }
    chunk(b"IEND", &[]);
    out
}

fn crc(data: &[u8]) -> u32 {
    !data.iter().fold(!0u32, |mut c, byte| {
        c ^= *byte as u32;
        for _ in 0..8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        c
    })
}

#[test]
fn interlaced_pictures() {
    let mut random = Random(77);
    for (width, height) in (1..12)
        .flat_map(|w| (1..12).map(move |h| (w, h)))
        .chain([(61, 47)])
    {
        let pixels: Vec<[u8; 3]> = (0..width * height)
            .map(|_| core::array::from_fn(|_| random.next() as u8))
            .collect();
        let file = interlaced(width, height, &pixels);
        let (header, read, rows) = decoded(&file).unwrap();
        assert!(header.interlaced && rows == height);
        assert_eq!(header.density, Some((2835, 2835)));
        assert_eq!(read, reference(&file).unwrap());
        let wanted: Vec<u32> = pixels
            .iter()
            .map(|p| premultiplied([p[0], p[1], p[2], 255]))
            .collect();
        assert_eq!(read, wanted, "{width} x {height}");
    }
}

#[test]
fn a_file_that_ends_early_shows_its_beginning() {
    let mut random = Random(3);
    let file = file(&mut random, 64, 64, ColorType::Rgb, BitDepth::Eight);
    let whole = decoded(&file).unwrap().1;
    let mut last = 0;
    for end in (0..file.len()).step_by(37) {
        if let Ok((_, pixels, rows)) = decoded(&file[..end]) {
            assert!(rows >= last);
            last = rows;
            let known = rows as usize * 64;
            assert_eq!(pixels[..known], whole[..known]);
        }
    }
    assert!(last >= 40, "{last}");
}

/// Changed bytes, with the checksums of the chunks corrected in half of the
/// cases, so that the damage gets deeper. Nothing may panic, and whatever is
/// returned has the promised size.
#[test]
fn broken_files_do_no_harm() {
    let rounds = std::env::var("FUZZ_ROUNDS").map_or(6_000, |n| n.parse().unwrap());
    let mut random = Random(0xC0FF_EE00_1234_5678);
    let mut read = 0;
    for round in 0..rounds {
        let (color, depths) = KINDS[random.below(KINDS.len())];
        let bits = depths[random.below(depths.len())];
        let (width, height) = (1 + random.below(40) as u32, 1 + random.below(40) as u32);
        let mut file = if round % 5 == 0 {
            let pixels = vec![[round as u8, 9, 200]; (width * height) as usize];
            interlaced(width, height, &pixels)
        } else {
            file(&mut random, width, height, color, bits)
        };
        for _ in 0..1 + random.below(6) {
            let at = random.below(file.len());
            match random.below(4) {
                0 => file[at] = random.next() as u8,
                1 => file[at] ^= 1 << random.below(8),
                2 => file.truncate(at.max(1)),
                _ => _ = file.remove(at),
            }
            if file.len() < 2 {
                break;
            }
        }
        if round % 2 == 0 {
            correct_sums(&mut file);
        }
        read += decoded(&file).is_ok() as u32;
    }
    assert!(
        read > rounds / 20,
        "{read} of {rounds} files were still pictures"
    );
}

fn correct_sums(file: &mut [u8]) {
    let mut at = 8;
    while let Some(head) = file.get(at..at + 8) {
        let length = u32::from_be_bytes(head[..4].try_into().unwrap()) as usize;
        let end = at + 8 + length;
        if length > file.len() || end + 4 > file.len() {
            return;
        }
        let sum = crc(&file[at + 4..end]);
        file[end..end + 4].copy_from_slice(&sum.to_be_bytes());
        at = end + 4;
    }
}

#[test]
fn sizes_are_checked_before_memory_is_taken() {
    let mut random = Random(5);
    let mut file = file(&mut random, 4, 4, ColorType::Rgb, BitDepth::Eight);
    file[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
    correct_sums(&mut file);
    assert_eq!(decoded(&file).unwrap_err(), ours::Error::TooLarge);
    file[16..20].copy_from_slice(&[0; 4]);
    correct_sums(&mut file);
    assert_eq!(decoded(&file).unwrap_err(), ours::Error::Damaged);
    assert_eq!(decoded(b"GIF89a").unwrap_err(), ours::Error::Unsupported);
    assert_eq!(decoded(b"").unwrap_err(), ours::Error::Unsupported);
}
