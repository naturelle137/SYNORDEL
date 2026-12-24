//! PNG after the W3C recommendation: all colour types, depths and Adam7.
//! Colours are taken as sRGB, whatever the file says about gamma. Damaged
//! files give the rows before the damage.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
/// 192 MiB as pixels.
pub const MAX_PIXELS: u64 = 48 << 20;
/// Unpacked bytes handled at once.
const PORTION: usize = 64 << 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Unsupported,
    Damaged,
    TooLarge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colors {
    Grey,
    GreyAlpha,
    Rgb,
    RgbAlpha,
    Palette,
}

impl Colors {
    fn channels(self) -> usize {
        match self {
            Colors::Grey | Colors::Palette => 1,
            Colors::GreyAlpha => 2,
            Colors::Rgb => 3,
            Colors::RgbAlpha => 4,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub width: u32,
    pub height: u32,
    pub bits: u8,
    pub colors: Colors,
    pub interlaced: bool,
    /// Pixels per metre.
    pub density: Option<(u32, u32)>,
}

impl Header {
    fn bits_per_pixel(&self) -> usize {
        self.colors.channels() * usize::from(self.bits)
    }

    /// Bytes of a row without the filter.
    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.bits_per_pixel()).div_ceil(8)
    }
}

struct Chunk<'a> {
    kind: [u8; 4],
    data: &'a [u8],
    /// Everything is there and the checksum fits.
    good: bool,
}

/// The chunks of a file, up to the first one that has no complete head.
struct Chunks<'a>(&'a [u8]);

impl<'a> Iterator for Chunks<'a> {
    type Item = Chunk<'a>;

    fn next(&mut self) -> Option<Chunk<'a>> {
        let (head, rest) = self.0.split_first_chunk::<8>()?;
        let [a, b, c, d, kind @ ..] = *head;
        let length = u32::from_be_bytes([a, b, c, d]) as usize;
        let Some((data, after)) = rest.split_at_checked(length) else {
            // The end is missing; what is there may still hold rows.
            self.0 = &[];
            return Some(Chunk {
                kind,
                data: rest,
                good: false,
            });
        };
        let sum = after.first_chunk::<4>().map(|sum| u32::from_be_bytes(*sum));
        self.0 = after.get(4..).unwrap_or_default();
        Some(Chunk {
            kind,
            data,
            good: sum == Some(checksum(&kind, data)),
        })
    }
}

const TABLE: [u32; 256] = {
    let mut table = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

fn checksum(kind: &[u8], data: &[u8]) -> u32 {
    let bytes = kind.iter().chain(data);
    !bytes.fold(!0, |c: u32, byte| {
        TABLE[((c ^ u32::from(*byte)) & 0xFF) as usize] ^ (c >> 8)
    })
}

fn word(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk::<4>()?;
    Some(u32::from_be_bytes(*bytes))
}

fn first_header(file: &[u8]) -> Result<(Header, Chunks<'_>), Error> {
    let rest = file.strip_prefix(SIGNATURE).ok_or(Error::Unsupported)?;
    let mut chunks = Chunks(rest);
    let first = chunks.next().ok_or(Error::Damaged)?;
    let (
        b"IHDR",
        true,
        &[
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            bits,
            colors,
            packing,
            filter,
            interlace,
        ],
    ) = (&first.kind, first.good, first.data)
    else {
        return Err(Error::Damaged);
    };
    let size = (word(first.data, 0), word(first.data, 4));
    let (Some(width @ 1..), Some(height @ 1..)) = size else {
        return Err(Error::Damaged);
    };
    let colors = match (colors, bits) {
        (0, 1 | 2 | 4 | 8 | 16) => Colors::Grey,
        (2, 8 | 16) => Colors::Rgb,
        (3, 1 | 2 | 4 | 8) => Colors::Palette,
        (4, 8 | 16) => Colors::GreyAlpha,
        (6, 8 | 16) => Colors::RgbAlpha,
        _ => return Err(Error::Damaged),
    };
    if packing != 0 || filter != 0 || interlace > 1 {
        return Err(Error::Unsupported);
    }
    // An interlaced picture is held a second time until it is complete.
    let limit = if interlace == 1 {
        MAX_PIXELS / 2
    } else {
        MAX_PIXELS
    };
    if u64::from(width) * u64::from(height) > limit {
        return Err(Error::TooLarge);
    }
    let header = Header {
        width,
        height,
        bits,
        colors,
        interlaced: interlace == 1,
        density: None,
    };
    Ok((header, chunks))
}

/// Reads what comes before the pixels.
pub fn header(file: &[u8]) -> Result<Header, Error> {
    let (mut header, chunks) = first_header(file)?;
    for chunk in chunks.take_while(|chunk| chunk.kind != *b"IDAT") {
        if chunk.kind == *b"pHYs" && chunk.good && chunk.data.get(8) == Some(&1) {
            let density = (word(chunk.data, 0), word(chunk.data, 4));
            if let (Some(x @ 1..), Some(y @ 1..)) = density {
                header.density = Some((x, y));
            }
        }
    }
    Ok(header)
}

fn premultiplied(r: u8, g: u8, b: u8, a: u8) -> u32 {
    if a == 255 {
        return u32::from_le_bytes([b, g, r, a]);
    }
    let part = |c: u8| ((u32::from(c) * u32::from(a) + 127) / 255) as u8;
    u32::from_le_bytes([part(b), part(g), part(r), a])
}

/// Everything that turns samples into colours.
struct Palette {
    /// Premultiplied; indices beyond the palette are black.
    entries: [u32; 256],
    /// The colour that is transparent, for pictures without a channel for it.
    clear: Option<[u16; 3]>,
}

impl Palette {
    fn read(header: &Header, colors: Option<&[u8]>, alpha: Option<&[u8]>) -> Result<Self, Error> {
        let mut entries = [premultiplied(0, 0, 0, 255); 256];
        if header.colors == Colors::Palette {
            let colors = colors.ok_or(Error::Damaged)?;
            let alpha = alpha.unwrap_or_default();
            for (index, (entry, rgb)) in entries
                .iter_mut()
                .zip(colors.as_chunks::<3>().0)
                .enumerate()
            {
                let a = alpha.get(index).copied().unwrap_or(255);
                *entry = premultiplied(rgb[0], rgb[1], rgb[2], a);
            }
        }
        let sample = |data: &[u8], index: usize| {
            let bytes = data.get(2 * index..)?.first_chunk::<2>()?;
            Some(u16::from_be_bytes(*bytes))
        };
        let clear = alpha.and_then(|data| match header.colors {
            Colors::Grey => Some([sample(data, 0)?; 3]),
            Colors::Rgb => Some([sample(data, 0)?, sample(data, 1)?, sample(data, 2)?]),
            _ => None,
        });
        Ok(Self { entries, clear })
    }

    /// Hands out the pixels of an unfiltered row.
    fn convert(&self, header: &Header, row: &[u8], width: u32, mut out: impl FnMut(usize, u32)) {
        let width = width as usize;
        let alpha = |samples: [u16; 3]| match self.clear == Some(samples) {
            true => 0,
            false => 255,
        };
        match (header.colors, header.bits) {
            (Colors::Grey | Colors::Palette, bits @ (1 | 2 | 4 | 8)) => {
                let bits = usize::from(bits);
                let most = (1u16 << bits) - 1;
                for x in 0..width {
                    let byte = u16::from(row[x * bits / 8]);
                    let value = (byte >> (8 - bits - x * bits % 8)) & most;
                    out(
                        x,
                        if header.colors == Colors::Palette {
                            self.entries[usize::from(value)]
                        } else {
                            let grey = (value * (255 / most)) as u8;
                            premultiplied(grey, grey, grey, alpha([value; 3]))
                        },
                    );
                }
            }
            (colors, 16) => {
                let channels = colors.channels();
                for (x, pixel) in row.chunks_exact(2 * channels).take(width).enumerate() {
                    let at = |i: usize| u16::from_be_bytes([pixel[2 * i], pixel[2 * i + 1]]);
                    // Rounded to the nearest of 256 steps.
                    let byte = |v: u16| ((u32::from(v) * 255 + 32_895) >> 16) as u8;
                    out(
                        x,
                        match colors {
                            Colors::Rgb | Colors::RgbAlpha => {
                                let rgb = [at(0), at(1), at(2)];
                                let a = match colors {
                                    Colors::Rgb => alpha(rgb),
                                    _ => byte(at(3)),
                                };
                                premultiplied(byte(rgb[0]), byte(rgb[1]), byte(rgb[2]), a)
                            }
                            _ => {
                                let a = match colors {
                                    Colors::GreyAlpha => byte(at(1)),
                                    _ => alpha([at(0); 3]),
                                };
                                let grey = byte(at(0));
                                premultiplied(grey, grey, grey, a)
                            }
                        },
                    );
                }
            }
            (Colors::Rgb, _) => {
                for (x, p) in row.as_chunks::<3>().0.iter().take(width).enumerate() {
                    let a = alpha([p[0], p[1], p[2]].map(u16::from));
                    out(x, premultiplied(p[0], p[1], p[2], a));
                }
            }
            (Colors::RgbAlpha, _) => {
                for (x, p) in row.as_chunks::<4>().0.iter().take(width).enumerate() {
                    out(x, premultiplied(p[0], p[1], p[2], p[3]));
                }
            }
            (Colors::GreyAlpha, _) => {
                for (x, p) in row.as_chunks::<2>().0.iter().take(width).enumerate() {
                    out(x, premultiplied(p[0], p[0], p[0], p[1]));
                }
            }
            // The header allows no other combination.
            _ => {}
        }
    }
}

/// Undoes the filter of a row; `above` is the one before, unfiltered.
fn unfilter(filter: u8, row: &mut [u8], above: &[u8], pixel: usize) -> Result<(), Error> {
    match filter {
        0 => {}
        1 => {
            for i in pixel..row.len() {
                row[i] = row[i].wrapping_add(row[i - pixel]);
            }
        }
        2 => {
            for (byte, up) in row.iter_mut().zip(above) {
                *byte = byte.wrapping_add(*up);
            }
        }
        3 => {
            for i in 0..row.len() {
                let left = if i >= pixel { row[i - pixel] } else { 0 };
                let mean = (u16::from(left) + u16::from(above[i])) / 2;
                row[i] = row[i].wrapping_add(mean as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let (left, corner) = match i.checked_sub(pixel) {
                    Some(before) => (row[before], above[before]),
                    None => (0, 0),
                };
                row[i] = row[i].wrapping_add(paeth(left, above[i], corner));
            }
        }
        _ => return Err(Error::Damaged),
    }
    Ok(())
}

fn paeth(left: u8, up: u8, corner: u8) -> u8 {
    let (a, b, c) = (i16::from(left), i16::from(up), i16::from(corner));
    let (pa, pb, pc) = ((b - c).abs(), (a - c).abs(), (a + b - 2 * c).abs());
    if pa <= pb && pa <= pc {
        left
    } else if pb <= pc {
        up
    } else {
        corner
    }
}

/// Start and step of the columns and rows of a pass.
struct Pass {
    x: (u32, u32),
    y: (u32, u32),
}

const WHOLE: [Pass; 1] = [Pass {
    x: (0, 1),
    y: (0, 1),
}];

const fn pass(x: u32, dx: u32, y: u32, dy: u32) -> Pass {
    Pass {
        x: (x, dx),
        y: (y, dy),
    }
}

const ADAM7: [Pass; 7] = [
    pass(0, 8, 0, 8),
    pass(4, 8, 0, 8),
    pass(0, 4, 4, 8),
    pass(2, 4, 0, 4),
    pass(0, 2, 2, 4),
    pass(1, 2, 0, 2),
    pass(0, 1, 1, 2),
];

impl Pass {
    fn size(&self, header: &Header) -> (u32, u32) {
        let count = |all: u32, (start, step): (u32, u32)| all.saturating_sub(start).div_ceil(step);
        match (count(header.width, self.x), count(header.height, self.y)) {
            // Such a pass has no rows at all.
            (0, _) | (_, 0) => (0, 0),
            size => size,
        }
    }
}

/// Puts unpacked bytes together to rows.
struct Rows<'a> {
    header: Header,
    palette: Palette,
    passes: &'static [Pass],
    /// Current pass and row in it.
    at: (usize, u32),
    size: (u32, u32),
    /// Filter and bytes of the row being filled, and of the one before.
    row: Vec<u8>,
    filled: usize,
    above: Vec<u8>,
    /// For interlaced pictures the whole one, else one row.
    pixels: Vec<u32>,
    done: u32,
    out: &'a mut dyn FnMut(u32, &[u32]),
}

impl Rows<'_> {
    /// Goes to the next pass that has rows.
    fn begin(&mut self) {
        while let Some(pass) = self.passes.get(self.at.0) {
            self.size = pass.size(&self.header);
            if self.size.1 > 0 {
                let bytes = self.header.row_bytes(self.size.0);
                self.row.clear();
                self.row.resize(bytes + 1, 0);
                self.above.clear();
                self.above.resize(bytes, 0);
                return;
            }
            self.at.0 += 1;
        }
    }

    fn is_complete(&self) -> bool {
        self.at.0 >= self.passes.len()
    }

    fn feed(&mut self, mut bytes: &[u8]) -> Result<(), Error> {
        while !bytes.is_empty() && !self.is_complete() {
            let wanted = self.row.len() - self.filled;
            let (part, rest) = bytes.split_at(wanted.min(bytes.len()));
            self.row[self.filled..self.filled + part.len()].copy_from_slice(part);
            self.filled += part.len();
            bytes = rest;
            if self.filled == self.row.len() {
                self.filled = 0;
                self.finish_row()?;
            }
        }
        Ok(())
    }

    fn finish_row(&mut self) -> Result<(), Error> {
        let pixel = self.header.bits_per_pixel().div_ceil(8);
        let (filter, row) = self.row.split_at_mut(1);
        unfilter(filter[0], row, &self.above, pixel)?;
        let pass = &self.passes[self.at.0];
        let y = pass.y.0 + self.at.1 * pass.y.1;
        let start = if self.header.interlaced {
            y as usize * self.header.width as usize
        } else {
            0
        };
        let line = &mut self.pixels[start..start + self.header.width as usize];
        let (first, step) = (pass.x.0 as usize, pass.x.1 as usize);
        self.palette
            .convert(&self.header, row, self.size.0, |x, color| {
                line[first + x * step] = color;
            });
        self.above.copy_from_slice(row);
        if !self.header.interlaced {
            (self.out)(y, line);
            self.done += 1;
        }
        self.at.1 += 1;
        if self.at.1 == self.size.1 {
            self.at = (self.at.0 + 1, 0);
            self.begin();
        }
        Ok(())
    }

    /// Hands out an interlaced picture and returns the number of rows.
    fn finish(self) -> u32 {
        if !self.header.interlaced {
            return self.done;
        }
        let height = self.header.height;
        let rows = |passes: &[Pass]| -> u64 {
            let sizes = passes.iter().map(|pass| pass.size(&self.header));
            sizes.map(|(w, h)| u64::from(w) * u64::from(h)).sum()
        };
        let known = if self.is_complete() {
            u64::from(height)
        } else {
            // In proportion to the pixels, because each pass covers all rows.
            let here = u64::from(self.size.0) * u64::from(self.at.1);
            let known = rows(&self.passes[..self.at.0]) + here;
            let all = rows(self.passes);
            (known * u64::from(height))
                .div_ceil(all)
                .min(u64::from(height) - 1)
        };
        if known > 0 {
            let lines = self.pixels.chunks_exact(self.header.width as usize);
            for (y, line) in lines.enumerate() {
                (self.out)(y as u32, line);
            }
        }
        known as u32
    }
}

/// Hands the rows to `out`, from the top. Returns how many the file has: fewer
/// than its height if it is damaged, but at least one.
pub fn decode(file: &[u8], out: &mut dyn FnMut(u32, &[u32])) -> Result<u32, Error> {
    let (header, chunks) = first_header(file)?;
    let (mut colors, mut alpha) = (None, None);
    let mut rows: Option<Rows<'_>> = None;
    let mut out = Some(out);
    let mut packed: Box<InflateState> = InflateState::new_boxed(DataFormat::Zlib);
    let mut portion = vec![0; PORTION];
    for chunk in chunks {
        match &chunk.kind {
            b"PLTE" if chunk.good => colors = Some(chunk.data),
            b"tRNS" if chunk.good => alpha = Some(chunk.data),
            b"IDAT" => {
                if rows.is_none() {
                    let pixels = match header.interlaced {
                        true => header.width as usize * header.height as usize,
                        false => header.width as usize,
                    };
                    let mut new = Rows {
                        palette: Palette::read(&header, colors, alpha)?,
                        header,
                        passes: if header.interlaced { &ADAM7 } else { &WHOLE },
                        at: (0, 0),
                        size: (0, 0),
                        row: Vec::new(),
                        filled: 0,
                        above: Vec::new(),
                        pixels: vec![0; pixels],
                        done: 0,
                        out: out.take().ok_or(Error::Damaged)?,
                    };
                    new.begin();
                    rows = Some(new);
                }
                let Some(rows) = &mut rows else { continue };
                let complete = unpack(&mut packed, chunk.data, &mut portion, rows);
                // Bytes behind a wrong one mean nothing.
                if !chunk.good || !matches!(complete, Ok(true)) {
                    break;
                }
            }
            b"IEND" => break,
            // A part that must be understood and is not.
            kind if kind[0].is_ascii_uppercase() && chunk.good => return Err(Error::Unsupported),
            _ if chunk.good => {}
            _ => break,
        }
    }
    match rows.map(Rows::finish) {
        None | Some(0) => Err(Error::Damaged),
        Some(rows) => Ok(rows),
    }
}

/// Unpacks one chunk. Returns whether more is wanted.
fn unpack(
    packed: &mut InflateState,
    mut data: &[u8],
    portion: &mut [u8],
    rows: &mut Rows<'_>,
) -> Result<bool, Error> {
    loop {
        let result = inflate(packed, data, portion, MZFlush::None);
        data = &data[result.bytes_consumed..];
        rows.feed(&portion[..result.bytes_written])?;
        if rows.is_complete() {
            return Ok(false);
        }
        match result.status {
            Ok(MZStatus::Ok) if result.bytes_consumed + result.bytes_written > 0 => {}
            // Nothing left in this chunk.
            Ok(MZStatus::Ok) | Err(miniz_oxide::MZError::Buf) if data.is_empty() => {
                return Ok(true);
            }
            _ => return Err(Error::Damaged),
        }
    }
}
