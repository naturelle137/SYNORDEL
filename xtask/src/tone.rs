//! Self-made pieces for tests of the player, in all formats it reads. Also a
//! module of the tests of `components/decoder-audio`.

/// What a piece says and how it sounds.
pub struct Piece<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub seconds: u32,
    pub rate: u32,
}

/// A triangle of about 440 Hz whose loudness rises and falls in steps, so
/// that the waveform has a shape; never silent.
pub fn samples(seconds: u32, rate: u32) -> Vec<i16> {
    const LEVELS: [i32; 8] = [30, 55, 100, 70, 40, 85, 60, 25];
    let wave = i64::from(rate / 440).max(4);
    let total = i64::from(seconds) * i64::from(rate);
    (0..total)
        .map(|n| {
            let level = LEVELS[(n * 24 / total.max(1)) as usize % LEVELS.len()];
            let at = n % wave;
            let up = (4 * at - 2 * wave).abs() - wave;
            (up * i64::from(level) * 160 / wave) as i16
        })
        .collect()
}

/// 16 bit mono with an `INFO` list.
pub fn wav(piece: &Piece) -> Vec<u8> {
    let mut info = b"INFO".to_vec();
    for (id, value) in [(b"INAM", piece.title), (b"IART", piece.artist)] {
        let mut value = value.as_bytes().to_vec();
        value.push(0);
        info.extend_from_slice(id);
        info.extend_from_slice(&(value.len() as u32).to_le_bytes());
        info.extend_from_slice(&value);
        info.resize(info.len().next_multiple_of(2), 0);
    }
    let mut format = Vec::new();
    format.extend_from_slice(&1u16.to_le_bytes());
    format.extend_from_slice(&1u16.to_le_bytes());
    format.extend_from_slice(&piece.rate.to_le_bytes());
    format.extend_from_slice(&(piece.rate * 2).to_le_bytes());
    format.extend_from_slice(&2u16.to_le_bytes());
    format.extend_from_slice(&16u16.to_le_bytes());
    let data: Vec<u8> = samples(piece.seconds, piece.rate)
        .into_iter()
        .flat_map(i16::to_le_bytes)
        .collect();
    let mut body = b"WAVE".to_vec();
    for (id, content) in [(b"fmt ", format), (b"LIST", info), (b"data", data)] {
        body.extend_from_slice(id);
        body.extend_from_slice(&(content.len() as u32).to_le_bytes());
        body.extend_from_slice(&content);
    }
    let mut file = b"RIFF".to_vec();
    file.extend_from_slice(&(body.len() as u32).to_le_bytes());
    file.extend(body);
    file
}

/// 16 bit mono with a comment block.
pub fn flac(piece: &Piece) -> Vec<u8> {
    let samples: Vec<i32> = samples(piece.seconds, piece.rate)
        .into_iter()
        .map(i32::from)
        .collect();
    let mut encoder = rusty_flac::Encoder::new(piece.rate, 1, 16).expect("a usual format");
    encoder
        .push_interleaved(&samples)
        .expect("samples in range");
    let mut file = encoder.finish();

    let comments = [
        format!("TITLE={}", piece.title),
        format!("ARTIST={}", piece.artist),
    ];
    let mut block = 0u32.to_le_bytes().to_vec();
    block.extend_from_slice(&(comments.len() as u32).to_le_bytes());
    for comment in comments {
        block.extend_from_slice(&(comment.len() as u32).to_le_bytes());
        block.extend_from_slice(comment.as_bytes());
    }
    let mut header = (block.len() as u32).to_be_bytes();
    header[0] = 4;
    // Behind STREAMINFO, which is no longer the last block.
    if file[4] & 0x80 != 0 {
        file[4] &= 0x7f;
        header[0] |= 0x80;
    }
    file.splice(42..42, header.into_iter().chain(block));
    file
}

struct Bits {
    bytes: Vec<u8>,
    used: usize,
}

impl Bits {
    fn put(&mut self, value: u32, count: u32) {
        for bit in (0..count).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            if value >> bit & 1 != 0 {
                let last = self.bytes.len() - 1;
                self.bytes[last] |= 0x80 >> (self.used % 8);
            }
            self.used += 1;
        }
    }
}

/// MPEG-1 layer III, mono, 44.1 kHz, with an ID3v2 tag: one spectral line in
/// every granule, which is a hum of a few hundred hertz. `rate` is ignored.
pub fn mp3(piece: &Piece) -> Vec<u8> {
    let mut tag = Vec::new();
    for (id, value) in [(b"TIT2", piece.title), (b"TPE1", piece.artist)] {
        tag.extend_from_slice(id);
        tag.extend_from_slice(&(value.len() as u32 + 1).to_be_bytes());
        tag.extend_from_slice(&[0, 0, 3]);
        tag.extend_from_slice(value.as_bytes());
    }
    let size = tag.len() as u32;
    let mut file = b"ID3\x03\x00\x00".to_vec();
    file.extend((0..4).rev().map(|i| (size >> (7 * i)) as u8 & 0x7f));
    file.extend(tag);

    // The pair of lines that carries the tone, about 400 Hz.
    const PAIR: u32 = 10;
    let frames = (u64::from(piece.seconds) * 44_100).div_ceil(1152);
    // Padding keeps 128 kbit/s: 417.96 bytes for each frame.
    let mut rest = 0;
    for _ in 0..frames {
        rest += 144 * 128_000 % 44_100;
        let padding = u32::from(rest >= 44_100);
        rest %= 44_100;
        let mut side = Bits {
            bytes: Vec::new(),
            used: 0,
        };
        side.put(0, 9 + 5 + 4);
        for _ in 0..2 {
            side.put(PAIR + 3, 12); // bits of the main data
            side.put(PAIR + 1, 9); // pairs with values
            side.put(196, 8); // gain
            side.put(0, 4 + 1); // no scale factors, long blocks
            side.put(1, 5); // table 1 for all three regions
            side.put(1, 5);
            side.put(1, 5);
            side.put(7, 4);
            side.put(7, 3);
            side.put(0, 3);
        }
        let mut main = Bits {
            bytes: Vec::new(),
            used: 0,
        };
        for _ in 0..2 {
            for _ in 0..PAIR {
                main.put(1, 1); // (0, 0)
            }
            main.put(0b01, 2); // (1, 0)
            main.put(0, 1); // positive
        }
        let start = file.len();
        file.extend_from_slice(&[0xff, 0xfb, 0x90 | (padding << 1) as u8, 0xc4]);
        file.extend(side.bytes);
        file.extend(main.bytes);
        file.resize(start + 417 + padding as usize, 0);
    }
    file
}
