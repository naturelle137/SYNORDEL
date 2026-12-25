//! Decoding through the contract: compared with the pictures that were encoded,
//! turned as Exif says, cut off and changed at random.

use jpeg_encoder::{ColorType, Density, Encoder, SamplingFactor};
use synordel_contracts::CallError;
use synordel_contracts::common::Size;
use synordel_contracts::image::ImageDecoder;
use synordel_contracts::image::image_decoder::{self, Colors, DecodeError, Decoded};
use synordel_rt::exec::block_on;
use synordel_rt::testing::Component;
use synordel_rt::{Access, Memory};

struct Decoder {
    client: image_decoder::Client,
    _component: Component,
}

impl Decoder {
    fn new() -> Decoder {
        let component = Component::spawn("decoder-jpeg", synordel_decoder_jpeg::run);
        let client = component.connect::<ImageDecoder>().unwrap();
        Decoder {
            client,
            _component: component,
        }
    }

    async fn decode(
        &self,
        file: &[u8],
        limit: Option<(u32, u32)>,
    ) -> Result<(Decoded, Vec<u32>), DecodeError> {
        let memory = Memory::create(file.len().max(1)).unwrap();
        memory.write(0, file).unwrap();
        let limit = limit.map(|(width, height)| Size { width, height });
        let answer = self.client.decode(memory, file.len() as u64, limit).await;
        match answer {
            Ok(done) => {
                let map = done.pixels.map(Access::Read).unwrap();
                let count = (done.size.width * done.size.height) as usize;
                let pixels: Vec<u32> = map.as_slice_of::<u32>()[..count].to_vec();
                drop(map);
                Ok((done, pixels))
            }
            Err(CallError::Service(error)) => Err(error),
            Err(error) => panic!("the decoder ended: {error:?}"),
        }
    }
}

/// Smooth colours, which the compression keeps well.
fn smooth(x: u32, y: u32, width: u32, height: u32) -> [u8; 3] {
    [
        (40 + 160 * x / width.max(1)) as u8,
        (40 + 160 * y / height.max(1)) as u8,
        90,
    ]
}

/// Four squares that show how a picture lies.
fn squares(x: u32, y: u32, width: u32, height: u32) -> [u8; 3] {
    match (x < width / 2, y < height / 2) {
        (true, true) => [192, 32, 32],
        (false, true) => [32, 160, 64],
        (true, false) => [32, 64, 192],
        (false, false) => [224, 224, 224],
    }
}

fn grey(rgb: [u8; 3]) -> u8 {
    let [r, g, b] = rgb.map(u32::from);
    ((299 * r + 587 * g + 114 * b) / 1000) as u8
}

#[derive(Clone, Copy)]
struct Picture {
    size: (u32, u32),
    colors: fn(u32, u32, u32, u32) -> [u8; 3],
    sampling: Option<SamplingFactor>,
    progressive: bool,
    orientation: Option<(u16, bool)>,
}

impl Default for Picture {
    fn default() -> Self {
        Picture {
            size: (64, 48),
            colors: smooth,
            sampling: Some(SamplingFactor::R_4_2_0),
            progressive: false,
            orientation: None,
        }
    }
}

/// Exif with the orientation alone, in either byte order.
fn exif(orientation: u16, little: bool) -> Vec<u8> {
    let short = |v: u16| match little {
        true => v.to_le_bytes(),
        false => v.to_be_bytes(),
    };
    let long = |v: u32| match little {
        true => v.to_le_bytes(),
        false => v.to_be_bytes(),
    };
    let mut out = b"Exif\0\0".to_vec();
    out.extend(if little { b"II" } else { b"MM" });
    out.extend(short(42));
    out.extend(long(8));
    out.extend(short(1));
    out.extend(short(0x0112));
    out.extend(short(3));
    out.extend(long(1));
    out.extend(short(orientation));
    out.extend([0; 2]);
    out.extend(long(0));
    out
}

impl Picture {
    fn encode(&self) -> Vec<u8> {
        let (width, height) = self.size;
        let mut data = Vec::new();
        for y in 0..height {
            for x in 0..width {
                let rgb = (self.colors)(x, y, width, height);
                match self.sampling {
                    Some(_) => data.extend(rgb),
                    None => data.push(grey(rgb)),
                }
            }
        }
        let mut out = Vec::new();
        let mut encoder = Encoder::new(&mut out, 92);
        encoder.set_progressive(self.progressive);
        encoder.set_density(Density::Inch { x: 72, y: 72 });
        if let Some(sampling) = self.sampling {
            encoder.set_sampling_factor(sampling);
        }
        if let Some((orientation, little)) = self.orientation {
            encoder
                .add_app_segment(1, &exif(orientation, little))
                .unwrap();
        }
        let color = match self.sampling {
            Some(_) => ColorType::Rgb,
            None => ColorType::Luma,
        };
        encoder
            .encode(&data, width as u16, height as u16, color)
            .unwrap();
        out
    }
}

fn channels(pixel: u32) -> [i32; 4] {
    pixel.to_le_bytes().map(i32::from)
}

/// Mean difference of a channel between the pixels and the expected colours.
fn difference(pixels: &[u32], width: u32, expected: impl Fn(u32, u32) -> [u8; 3]) -> f64 {
    let mut sum = 0;
    for (index, pixel) in pixels.iter().enumerate() {
        let index = index as u32;
        let [r, g, b] = expected(index % width, index / width).map(i32::from);
        let [pb, pg, pr, pa] = channels(*pixel);
        assert_eq!(pa, 255);
        sum += (pr - r).abs() + (pg - g).abs() + (pb - b).abs();
    }
    f64::from(sum) / (3 * pixels.len()) as f64
}

#[test]
fn every_kind_is_read() {
    use SamplingFactor::{R_4_1_1, R_4_2_0, R_4_2_2, R_4_4_0, R_4_4_4};
    block_on(async {
        let decoder = Decoder::new();
        for size in [(1, 1), (17, 9), (200, 120)] {
            for sampling in [R_4_4_4, R_4_4_0, R_4_2_2, R_4_2_0, R_4_1_1]
                .map(Some)
                .into_iter()
                .chain([None])
            {
                for progressive in [false, true] {
                    let file = Picture {
                        size,
                        sampling,
                        progressive,
                        ..Picture::default()
                    }
                    .encode();
                    let (done, pixels) = decoder.decode(&file, None).await.unwrap();
                    let what = format!("{size:?} {sampling:?} progressive {progressive}");
                    assert_eq!((done.size.width, done.size.height), size, "{what}");
                    assert_eq!(done.rows, size.1, "{what}");
                    assert_eq!(done.info.interlaced, progressive, "{what}");
                    let colors = match sampling {
                        Some(_) => Colors::Rgb,
                        None => Colors::Grey,
                    };
                    assert_eq!((done.info.colors, done.info.bits), (colors, 8), "{what}");
                    let density = done.info.density.map(|d| (d.width, d.height));
                    assert_eq!(density, Some((2835, 2835)), "{what}");
                    let off = difference(&pixels, size.0, |x, y| {
                        let rgb = smooth(x, y, size.0, size.1);
                        match sampling {
                            Some(_) => rgb,
                            None => [grey(rgb); 3],
                        }
                    });
                    // Colour of four pixels for one differs more.
                    assert!(off < if size.0 < 100 { 9.0 } else { 3.0 }, "{what}: {off}");
                }
            }
        }
    });
}

#[test]
fn files_of_libjpeg() {
    block_on(async {
        let decoder = Decoder::new();
        let progressive = include_bytes!("files/libjpeg-progressive.jpg");
        let (done, pixels) = decoder.decode(progressive, None).await.unwrap();
        assert_eq!((done.size.width, done.size.height), (64, 48));
        assert!(done.info.interlaced);
        let off = difference(&pixels, 64, |x, y| squares(x, y, 64, 48));
        assert!(off < 3.0, "{off}");

        let file = include_bytes!("files/libjpeg-grey.jpg");
        let (done, pixels) = decoder.decode(file, None).await.unwrap();
        assert_eq!(
            (done.info.colors, done.info.interlaced),
            (Colors::Grey, false)
        );
        let [b, g, r, _] = channels(pixels[0]);
        assert!(b == g && g == r && (60..90).contains(&r), "{r}");
        let [_, _, white, _] = channels(pixels[64 * 48 - 1]);
        assert!((220..230).contains(&white), "{white}");
    });
}

/// Where the upright pixel is in the stored picture of `w` × `h`, as the Exif
/// standard names the sides of the first row and column.
fn stored(orientation: u16, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
    match orientation {
        1 => (x, y),
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (y, h - 1 - x),
        7 => (w - 1 - y, h - 1 - x),
        _ => (w - 1 - y, x),
    }
}

#[test]
fn pictures_stand_as_the_camera_held_them() {
    block_on(async {
        let decoder = Decoder::new();
        // Larger than a band of the turning, and large enough to be read at a
        // part of its size.
        let (w, h) = (320, 200);
        for orientation in 1..=8 {
            for (sampling, little) in [(Some(SamplingFactor::R_4_2_0), true), (None, false)] {
                let file = Picture {
                    size: (w, h),
                    colors: squares,
                    sampling,
                    orientation: Some((orientation, little)),
                    ..Picture::default()
                }
                .encode();
                let upright = if orientation < 5 { (w, h) } else { (h, w) };
                for (limit, size) in [
                    (None, upright),
                    (Some((80, 80)), {
                        if orientation < 5 { (80, 50) } else { (50, 80) }
                    }),
                    (Some((300, 300)), {
                        if orientation < 5 {
                            (300, 188)
                        } else {
                            (188, 300)
                        }
                    }),
                ] {
                    let (done, pixels) = decoder.decode(&file, limit).await.unwrap();
                    let what = format!("{orientation} {limit:?} {sampling:?}");
                    let info = (done.info.size.width, done.info.size.height);
                    assert_eq!(info, upright, "{what}");
                    assert_eq!((done.size.width, done.size.height), size, "{what}");
                    assert_eq!(done.rows, upright.1, "{what}");
                    let off = difference(&pixels, size.0, |x, y| {
                        // Back to the full upright picture, then to the stored.
                        let full = |v: u32, all: u32, of: u32| (v * all + all / 2) / of;
                        let x = full(x, upright.0, size.0).min(upright.0 - 1);
                        let y = full(y, upright.1, size.1).min(upright.1 - 1);
                        let (x, y) = stored(orientation, x, y, w, h);
                        let rgb = squares(x, y, w, h);
                        match sampling {
                            Some(_) => rgb,
                            None => [grey(rgb); 3],
                        }
                    });
                    assert!(off < 6.0, "{what}: {off}");
                }
            }
        }
        // Nonsense in Exif turns nothing.
        for orientation in [0, 9, 600] {
            let file = Picture {
                orientation: Some((orientation, true)),
                ..Picture::default()
            }
            .encode();
            let (done, _) = decoder.decode(&file, None).await.unwrap();
            assert_eq!((done.size.width, done.size.height), (64, 48));
        }
    });
}

/// Noise, so that the file has many bytes for every row.
fn busy(x: u32, y: u32, _: u32, _: u32) -> [u8; 3] {
    let v = (x.wrapping_mul(2_654_435_761) ^ y.wrapping_mul(40_503)).wrapping_mul(2_246_822_519);
    [(v >> 8) as u8, (v >> 16) as u8, (v >> 24) as u8]
}

#[test]
fn a_file_that_ends_early_shows_its_beginning() {
    block_on(async {
        let decoder = Decoder::new();
        for sampling in [Some(SamplingFactor::R_4_2_0), None] {
            let plain = Picture {
                size: (160, 160),
                colors: busy,
                sampling,
                ..Picture::default()
            };
            let file = plain.encode();
            let cut = &file[..file.len() / 2];
            let (whole, all) = decoder.decode(&file, None).await.unwrap();
            let (done, pixels) = decoder.decode(cut, None).await.unwrap();
            assert_eq!(whole.rows, 160);
            assert!((40..120).contains(&done.rows), "{}", done.rows);
            let read = done.rows as usize * 160;
            // The last rows of colour may lack their neighbours below.
            assert_eq!(pixels[..read - 16 * 160], all[..read - 16 * 160]);
            assert!(pixels[read..].iter().all(|pixel| *pixel == 0));
            // A preview of it has the same part.
            let (small, pixels) = decoder.decode(cut, Some((40, 40))).await.unwrap();
            assert_eq!((small.size.width, small.rows), (40, done.rows));
            assert_eq!((pixels[0] >> 24, pixels[40 * 40 - 1]), (255, 0));

            // Turned on its side, the part that is there is a side.
            let turned = Picture {
                orientation: Some((6, true)),
                ..plain
            }
            .encode();
            let cut = &turned[..turned.len() / 2];
            let (done, pixels) = decoder.decode(cut, None).await.unwrap();
            assert!(done.rows < 160);
            assert_eq!((pixels[0], pixels[159] >> 24), (0, 255));

            // A progressive one is all there, coarse.
            let file = Picture {
                progressive: true,
                ..plain
            }
            .encode();
            let cut = &file[..file.len() * 2 / 3];
            let (done, pixels) = decoder.decode(cut, None).await.unwrap();
            assert_eq!(done.rows, 159);
            assert_eq!(pixels[0] >> 24, 255);
        }
        // Nothing but the head.
        let file = Picture::default().encode();
        let scan = file.windows(2).position(|p| p == [0xFF, 0xDA]).unwrap();
        for end in [2, 4, 20, scan, scan + 14] {
            let answer = decoder.decode(&file[..end], None).await;
            assert_eq!(answer.map(drop), Err(DecodeError::Damaged), "{end}");
        }
        // What follows the end, like the further pictures of some cameras,
        // does not matter.
        let mut file = file;
        file.extend([0xAA; 100]);
        let (done, _) = decoder.decode(&file, None).await.unwrap();
        assert_eq!(done.rows, 48);
    });
}

#[test]
fn what_is_refused() {
    block_on(async {
        let decoder = Decoder::new();
        for other in [&b""[..], b"hello", b"\x89PNG\r\n\x1a\n"] {
            let answer = decoder.decode(other, None).await;
            assert_eq!(answer.map(drop), Err(DecodeError::Unsupported));
        }
        let mut cmyk = Vec::new();
        let encoder = Encoder::new(&mut cmyk, 90);
        encoder
            .encode(&[9; 8 * 8 * 4], 8, 8, ColorType::Cmyk)
            .unwrap();
        let answer = decoder.decode(&cmyk, None).await;
        assert_eq!(answer.map(drop), Err(DecodeError::Unsupported));

        // A head that claims 65 535 × 65 535 pixels, before memory is taken.
        let mut file = Picture::default().encode();
        let frame = file.windows(2).position(|p| p == [0xFF, 0xC0]).unwrap();
        file[frame + 5..frame + 9].fill(0xFF);
        let answer = decoder.decode(&file, None).await;
        assert_eq!(answer.map(drop), Err(DecodeError::TooLarge));

        let memory = Memory::create(16).unwrap();
        let answer = decoder.client.decode(memory, u64::MAX, None).await;
        assert!(matches!(
            answer,
            Err(CallError::Service(DecodeError::TooLarge))
        ));
    });
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % limit.max(1) as u64) as usize
    }
}

#[test]
fn changed_files_do_no_harm() {
    let rounds = std::env::var("FUZZ_ROUNDS").map_or(4_000, |n| n.parse().unwrap());
    block_on(async {
        let decoder = Decoder::new();
        let files: Vec<Vec<u8>> = (0..12)
            .map(|i| {
                Picture {
                    size: (1 + i * 5, 40 - i * 3),
                    sampling: [Some(SamplingFactor::R_4_2_0), None][i as usize % 2],
                    progressive: i % 3 == 0,
                    orientation: Some((1 + i as u16 % 8, i % 2 == 0)),
                    ..Picture::default()
                }
                .encode()
            })
            .collect();
        let mut random = Random(0xC0FF_EE00_1234_5678);
        let mut read = 0;
        for round in 0..rounds {
            let mut file = files[random.below(files.len())].clone();
            for _ in 0..1 + random.below(6) {
                if file.len() < 2 {
                    break;
                }
                let at = random.below(file.len());
                match random.below(5) {
                    0 => file[at] = random.below(256) as u8,
                    1 => file[at] ^= 1 << random.below(8),
                    2 => file.truncate(at.max(1)),
                    3 => _ = file.remove(at),
                    _ => file.insert(at, 0xFF),
                }
            }
            let limit = (round % 3 == 0).then_some((8, 8));
            read += u32::from(decoder.decode(&file, limit).await.is_ok());
        }
        assert!(read > rounds / 20, "only {read} of {rounds} were read");
    });
}
