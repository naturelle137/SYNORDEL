//! Minimal reader for the statically linked kernel image.

use core::fmt;

pub const WRITE: u32 = 2;
pub const EXECUTE: u32 = 1;

const PAGE: u64 = 4096;
const HUGE: u64 = 2 * 1024 * 1024;
/// More would mean a broken file, not a kernel.
const IMAGE_MAX: u64 = 128 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Segment {
    pub address: u64,
    pub memory_size: u64,
    pub file_offset: u64,
    pub file_size: u64,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    /// Not a 64 bit x86-64 executable with a fixed address.
    Format,
    /// Header or segment points outside of the file.
    Truncated,
    /// Segment outside of the kernel range, unaligned or overlapping.
    Layout,
    /// Segment is writable and executable.
    WriteExecute,
    /// Entry point is not inside an executable segment.
    Entry,
}

impl fmt::Display for ElfError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ElfError::Format => "not a fixed-address x86-64 ELF executable",
            ElfError::Truncated => "file is truncated",
            ElfError::Layout => "segments are not page aligned inside the kernel range",
            ElfError::WriteExecute => "segment is writable and executable",
            ElfError::Entry => "entry point is not executable",
        })
    }
}

/// A kernel image whose headers were checked completely.
#[derive(Clone, Copy, Debug)]
pub struct Image<'a> {
    data: &'a [u8],
    table: usize,
    count: usize,
    pub entry: u64,
    /// Virtual address that corresponds to the physical start of the image,
    /// 2 MiB aligned.
    pub base: u64,
    /// Bytes from `base` to the end of the last segment, whole pages.
    pub size: u64,
}

impl<'a> Image<'a> {
    /// `lowest` is the first address the image may use.
    pub fn parse(data: &'a [u8], lowest: u64) -> Result<Self, ElfError> {
        const IDENT: [u8; 7] = [0x7f, b'E', b'L', b'F', 2, 1, 1];
        if data.len() < 64 {
            return Err(ElfError::Truncated);
        }
        let (kind, machine) = (u16_at(data, 16)?, u16_at(data, 18)?);
        let entry_size = u16_at(data, 54)?;
        if data[..7] != IDENT || kind != 2 || machine != 62 || entry_size != 56 {
            return Err(ElfError::Format);
        }
        let mut image = Image {
            data,
            table: usize::try_from(u64_at(data, 32)?).map_err(|_| ElfError::Truncated)?,
            count: u16_at(data, 56)?.into(),
            entry: u64_at(data, 24)?,
            base: 0,
            size: 0,
        };
        let mut end = lowest;
        let mut first = None;
        let mut entry_found = false;
        for index in 0..image.count {
            let Some(segment) = image.header(index)? else {
                continue;
            };
            let last = segment
                .address
                .checked_add(segment.memory_size)
                .and_then(|end| end.checked_next_multiple_of(PAGE))
                .ok_or(ElfError::Layout)?;
            let base = *first.get_or_insert(segment.address & !(HUGE - 1));
            if segment.address % PAGE != 0
                || segment.address < end
                || segment.file_size > segment.memory_size
                || last - base > IMAGE_MAX
            {
                return Err(ElfError::Layout);
            }
            if segment.flags & WRITE != 0 && segment.flags & EXECUTE != 0 {
                return Err(ElfError::WriteExecute);
            }
            image.bytes(&segment)?;
            let range = segment.address..segment.address + segment.memory_size;
            entry_found |= segment.flags & EXECUTE != 0 && range.contains(&image.entry);
            end = last;
        }
        image.base = first.ok_or(ElfError::Layout)?;
        image.size = end - image.base;
        if !entry_found {
            return Err(ElfError::Entry);
        }
        Ok(image)
    }

    pub fn segments(&self) -> impl Iterator<Item = Segment> + '_ {
        // `parse` has read every header, an error cannot come back.
        (0..self.count).filter_map(|index| self.header(index).ok().flatten())
    }

    /// Bytes of the segment that are stored in the file; the rest is zero.
    pub fn bytes(&self, segment: &Segment) -> Result<&'a [u8], ElfError> {
        let start = usize::try_from(segment.file_offset).map_err(|_| ElfError::Truncated)?;
        let len = usize::try_from(segment.file_size).map_err(|_| ElfError::Truncated)?;
        start
            .checked_add(len)
            .and_then(|end| self.data.get(start..end))
            .ok_or(ElfError::Truncated)
    }

    /// Program header `index` if it is a non-empty `PT_LOAD`.
    fn header(&self, index: usize) -> Result<Option<Segment>, ElfError> {
        let at = self
            .table
            .checked_add(index * 56)
            .ok_or(ElfError::Truncated)?;
        let kind = u32_at(self.data, at)?;
        let segment = Segment {
            flags: u32_at(self.data, at + 4)?,
            file_offset: u64_at(self.data, at + 8)?,
            address: u64_at(self.data, at + 16)?,
            file_size: u64_at(self.data, at + 32)?,
            memory_size: u64_at(self.data, at + 40)?,
        };
        Ok((kind == 1 && segment.memory_size > 0).then_some(segment))
    }
}

fn bytes_at<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], ElfError> {
    data.get(at..)
        .and_then(|rest| rest.first_chunk::<N>())
        .copied()
        .ok_or(ElfError::Truncated)
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, ElfError> {
    bytes_at(data, at).map(u16::from_le_bytes)
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, ElfError> {
    bytes_at(data, at).map(u32::from_le_bytes)
}

fn u64_at(data: &[u8], at: usize) -> Result<u64, ElfError> {
    bytes_at(data, at).map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0xffff_ffff_8000_0000;

    fn build(entry: u64, segments: &[(u64, u64, &[u8], u32)]) -> Vec<u8> {
        let mut file = vec![0u8; 64 + 56 * segments.len()];
        file[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
        file[16] = 2;
        file[18] = 62;
        file[24..32].copy_from_slice(&entry.to_le_bytes());
        file[32] = 64;
        file[54] = 56;
        file[56] = segments.len() as u8;
        for (index, (address, size, data, flags)) in segments.iter().enumerate() {
            let offset = file.len() as u64;
            let at = 64 + 56 * index;
            file[at] = 1;
            file[at + 4] = *flags as u8;
            for (field, value) in [
                (8, offset),
                (16, *address),
                (32, data.len() as u64),
                (40, *size),
            ] {
                file[at + field..at + field + 8].copy_from_slice(&value.to_le_bytes());
            }
            file.extend_from_slice(data);
        }
        file
    }

    #[test]
    fn reads_segments() {
        let file = build(
            BASE + 0x20_1010,
            &[
                (BASE + 0x20_0000, 0x800, b"rodata", 4),
                (BASE + 0x20_1000, 0x1800, b"code", 5),
                (BASE + 0x20_3000, 0x5000, b"data", 6),
            ],
        );
        let image = Image::parse(&file, BASE).unwrap();
        assert_eq!(image.base, BASE + 0x20_0000);
        assert_eq!(image.size, 0x8000);
        let segments: Vec<_> = image.segments().collect();
        assert_eq!(segments.len(), 3);
        assert_eq!(image.bytes(&segments[2]).unwrap(), b"data");
        assert_eq!(segments[2].memory_size, 0x5000);
    }

    #[test]
    fn refuses_bad_images() {
        let parse = |file: &[u8]| Image::parse(file, BASE).map(|_| ()).unwrap_err();
        assert_eq!(
            parse(&build(BASE, &[(BASE, 0x1000, b"x", 7)])),
            ElfError::WriteExecute
        );
        assert_eq!(
            parse(&build(BASE, &[(BASE, 0x1000, b"x", 4)])),
            ElfError::Entry
        );
        assert_eq!(
            parse(&build(BASE, &[(0x10_0000, 0x1000, b"x", 5)])),
            ElfError::Layout
        );
        assert_eq!(
            parse(&build(BASE, &[(BASE, u64::MAX, b"x", 5)])),
            ElfError::Layout
        );
        assert_eq!(
            parse(&build(
                BASE,
                &[(BASE, 0x1001, b"x", 5), (BASE + 0x1000, 1, b"", 4)]
            )),
            ElfError::Layout
        );
        assert_eq!(parse(&build(BASE, &[])), ElfError::Layout);
        assert_eq!(parse(b"MZ"), ElfError::Truncated);
        let mut file = build(BASE, &[(BASE, 0x1000, b"code", 5)]);
        file.truncate(file.len() - 1);
        assert_eq!(parse(&file), ElfError::Truncated);
    }

    #[test]
    fn never_panics_on_damage() {
        let file = build(
            BASE,
            &[(BASE, 0x1000, b"code", 5), (BASE + 0x1000, 9, b"d", 6)],
        );
        for position in 0..file.len() {
            for value in [0, 1, 0x7f, 0xff] {
                let mut damaged = file.clone();
                damaged[position] = value;
                if let Ok(image) = Image::parse(&damaged, BASE) {
                    for segment in image.segments() {
                        image.bytes(&segment).unwrap();
                    }
                }
            }
        }
    }
}
