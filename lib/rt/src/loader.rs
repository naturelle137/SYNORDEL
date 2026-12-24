//! Starts programs in new domains. Used by `init`.
//!
//! Programs are static position-independent ELF files. Code and constants are
//! mapped straight from the bundle and shared by all instances; writable data
//! is copied and relocated. Every start uses new random addresses.

use alloc::vec::Vec;
use core::fmt;

use synordel_contracts::startup::Startup;
use synordel_idl::{EncodeError, wire};
use synordel_sys::abi::{Class, DomainOptions, PAGE_SIZE, Profile, domain_flags};
use synordel_sys::{Access, Authority, Channel, Domain, Error, Memory, thread};

use crate::random;

/// Largest address range a program may occupy.
const MAX_IMAGE: u64 = 1 << 30;

/// Programs and stacks get disjoint halves of the lower address space; what
/// the program maps later is placed by the kernel.
const IMAGE_AREA: (u64, u64) = (0x1000_0000_0000, 0x4000_0000_0000);
const STACK_AREA: (u64, u64) = (0x6000_0000_0000, 0x7000_0000_0000);

pub const DEFAULT_STACK: usize = 256 * 1024;

/// What is wrong with a program file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ElfError {
    /// Not a 64-bit x86 position-independent ELF file.
    BadFormat,
    /// A header or segment lies outside of the file.
    OutOfBounds,
    /// Segments overlap, are not page-aligned or do not fit together.
    BadLayout,
    /// A segment is writable and executable at once.
    WritableCode,
    /// The program needs a dynamic linker or an unknown relocation.
    BadRelocation,
}

/// Loadable part of a program, addresses relative to the load address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Segment {
    address: u64,
    memory_size: u64,
    file_offset: u64,
    file_size: u64,
    access: Access,
}

impl Segment {
    fn first_page(&self) -> u64 {
        self.address / PAGE * PAGE
    }

    /// Exclusive; cannot overflow, see `MAX_IMAGE`.
    fn end_page(&self) -> u64 {
        (self.address + self.memory_size).next_multiple_of(PAGE)
    }

    /// Offset in the segment's file content of `length` bytes at `address`.
    fn file_range(&self, address: u64, length: u64) -> Option<usize> {
        let offset = address.checked_sub(self.address)?;
        let end = offset.checked_add(length)?;
        (end <= self.file_size).then_some(offset as usize)
    }
}

const PAGE: u64 = PAGE_SIZE as u64;

/// A checked program file.
#[derive(Debug)]
pub struct Program<'a> {
    file: &'a [u8],
    segments: Vec<Segment>,
    entry: u64,
    /// File range of the relocation table.
    relocations: &'a [u8],
    /// Range that becomes read-only after relocation.
    sealed: Option<(u64, u64)>,
}

fn field<const N: usize>(bytes: &[u8], offset: usize) -> Result<[u8; N], ElfError> {
    bytes
        .get(offset..)
        .and_then(|rest| rest.first_chunk())
        .copied()
        .ok_or(ElfError::OutOfBounds)
}

fn u16_at(bytes: &[u8], offset: usize) -> Result<u16, ElfError> {
    field(bytes, offset).map(u16::from_le_bytes)
}

fn u32_at(bytes: &[u8], offset: usize) -> Result<u32, ElfError> {
    field(bytes, offset).map(u32::from_le_bytes)
}

fn u64_at(bytes: &[u8], offset: usize) -> Result<u64, ElfError> {
    field(bytes, offset).map(u64::from_le_bytes)
}

const PT_LOAD: u32 = 1;
const PT_DYNAMIC: u32 = 2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;
const PT_GNU_RELRO: u32 = 0x6474_e552;
const PF_X: u32 = 1;
const PF_W: u32 = 2;

const DT_NULL: u64 = 0;
const DT_NEEDED: u64 = 1;
const DT_PLTRELSZ: u64 = 2;
const DT_RELA: u64 = 7;
const DT_RELASZ: u64 = 8;
const DT_RELAENT: u64 = 9;
const DT_REL: u64 = 17;
const DT_RELR: u64 = 36;

const RELOCATION_SIZE: usize = 24;
const R_X86_64_NONE: u32 = 0;
const R_X86_64_RELATIVE: u32 = 8;

impl<'a> Program<'a> {
    pub fn parse(file: &'a [u8]) -> Result<Program<'a>, ElfError> {
        // 64 bit, little endian, version 1; ET_DYN; x86-64.
        let is_program = file.starts_with(b"\x7fELF\x02\x01\x01")
            && u16_at(file, 16)? == 3
            && u16_at(file, 18)? == 62
            && u16_at(file, 54)? == 56;
        if !is_program {
            return Err(ElfError::BadFormat);
        }
        let entry = u64_at(file, 24)?;
        let headers = usize::try_from(u64_at(file, 32)?).map_err(|_| ElfError::OutOfBounds)?;
        let headers = file.get(headers..).ok_or(ElfError::OutOfBounds)?;

        let mut segments: Vec<Segment> = Vec::new();
        let mut dynamic = None;
        let mut sealed = None;
        for index in 0..usize::from(u16_at(file, 56)?) {
            let header = headers
                .get(index * 56..)
                .and_then(|rest| rest.first_chunk::<56>())
                .ok_or(ElfError::OutOfBounds)?;
            let flags = u32_at(header, 4)?;
            let segment = Segment {
                file_offset: u64_at(header, 8)?,
                address: u64_at(header, 16)?,
                file_size: u64_at(header, 32)?,
                memory_size: u64_at(header, 40)?,
                // Both at once is refused below.
                access: if flags & PF_W != 0 {
                    Access::ReadWrite
                } else if flags & PF_X != 0 {
                    Access::ReadExecute
                } else {
                    Access::Read
                },
            };
            match u32_at(header, 0)? {
                PT_LOAD if segment.memory_size > 0 => {
                    if flags & (PF_W | PF_X) == PF_W | PF_X {
                        return Err(ElfError::WritableCode);
                    }
                    check_segment(file, &segment, segments.last(), u64_at(header, 48)?)?;
                    segments.push(segment);
                }
                PT_DYNAMIC => dynamic = Some(segment),
                PT_GNU_RELRO => sealed = Some((segment.address, segment.memory_size)),
                PT_INTERP | PT_TLS => return Err(ElfError::BadRelocation),
                _ => {}
            }
        }

        let mut program = Program {
            file,
            segments,
            entry,
            relocations: &[],
            sealed: None,
        };
        let is_code = program.segments.iter().any(|segment| {
            segment.access == Access::ReadExecute && segment.file_range(entry, 1).is_some()
        });
        if !is_code {
            return Err(ElfError::BadLayout);
        }
        if let Some((address, size)) = sealed {
            program.sealed = program.sealed_pages(address, size)?;
        }
        if let Some(dynamic) = dynamic {
            program.relocations = program.relocation_table(&dynamic)?;
        }
        Ok(program)
    }

    /// Content of `length` bytes at a relative address.
    fn content(&self, address: u64, length: u64) -> Result<&'a [u8], ElfError> {
        self.segments
            .iter()
            .find_map(|segment| {
                let offset = segment.file_range(address, length)?;
                let start = segment.file_offset as usize + offset;
                self.file.get(start..start + length as usize)
            })
            .ok_or(ElfError::OutOfBounds)
    }

    /// Whole pages of the range the linker wants to be read-only. The last
    /// page is left writable if it is shared with other data.
    fn sealed_pages(&self, address: u64, size: u64) -> Result<Option<(u64, u64)>, ElfError> {
        let end = address.checked_add(size).ok_or(ElfError::OutOfBounds)?;
        let segment = self
            .segments
            .iter()
            .find(|segment| {
                segment.access == Access::ReadWrite
                    && segment.address <= address
                    && end <= segment.end_page()
            })
            .ok_or(ElfError::BadLayout)?;
        let start = if address == segment.address {
            segment.first_page()
        } else {
            address.next_multiple_of(PAGE)
        };
        let end = if end >= segment.address + segment.memory_size {
            segment.end_page()
        } else {
            end / PAGE * PAGE
        };
        Ok((start < end).then_some((start, end - start)))
    }

    fn relocation_table(&self, dynamic: &Segment) -> Result<&'a [u8], ElfError> {
        let entries = self.content(dynamic.address, dynamic.file_size)?;
        let mut table = None;
        let mut size = 0;
        for entry in entries.as_chunks::<16>().0 {
            let value = u64_at(entry, 8)?;
            match u64_at(entry, 0)? {
                DT_NULL => break,
                DT_RELA => table = Some(value),
                DT_RELASZ => size = value,
                DT_RELAENT if value != RELOCATION_SIZE as u64 => {
                    return Err(ElfError::BadRelocation);
                }
                DT_NEEDED | DT_PLTRELSZ | DT_REL | DT_RELR => return Err(ElfError::BadRelocation),
                _ => {}
            }
        }
        match table {
            Some(address) if size > 0 => self.content(address, size),
            _ => Ok(&[]),
        }
    }

    /// Writable segments with their content for the load address `base`.
    fn relocated_data(&self, base: u64) -> Result<Vec<(Segment, Vec<u8>)>, ElfError> {
        let mut data = Vec::new();
        for segment in &self.segments {
            if segment.access == Access::ReadWrite {
                let start = segment.file_offset as usize;
                let content = &self.file[start..start + segment.file_size as usize];
                data.push((*segment, content.to_vec()));
            }
        }
        for relocation in self.relocations.as_chunks::<RELOCATION_SIZE>().0 {
            let address = u64_at(relocation, 0)?;
            let addend = u64_at(relocation, 16)?;
            match u32_at(relocation, 8)? {
                R_X86_64_NONE => continue,
                R_X86_64_RELATIVE => {}
                _ => return Err(ElfError::BadRelocation),
            }
            let (offset, content) = data
                .iter_mut()
                .find_map(|(segment, content)| Some((segment.file_range(address, 8)?, content)))
                .ok_or(ElfError::BadRelocation)?;
            let value = base.wrapping_add(addend);
            content[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
        }
        Ok(data)
    }

    /// First address after the program, relative to its start.
    fn size(&self) -> u64 {
        self.segments.last().map_or(0, Segment::end_page)
    }
}

fn check_segment(
    file: &[u8],
    segment: &Segment,
    previous: Option<&Segment>,
    alignment: u64,
) -> Result<(), ElfError> {
    let file_end = segment.file_offset.checked_add(segment.file_size);
    let end = segment.address.checked_add(segment.memory_size);
    if file_end.is_none_or(|end| end > file.len() as u64) || end.is_none_or(|end| end > MAX_IMAGE) {
        return Err(ElfError::OutOfBounds);
    }
    let fits = segment.file_size <= segment.memory_size
        && segment.address % PAGE == segment.file_offset % PAGE
        && alignment <= PAGE
        // Mapped from the file, so there is nothing to fill up with zeros.
        && (segment.access == Access::ReadWrite || segment.file_size == segment.memory_size)
        && previous.is_none_or(|previous| previous.end_page() <= segment.first_page());
    if fits {
        Ok(())
    } else {
        Err(ElfError::BadLayout)
    }
}

/// Why a program could not be started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartError {
    Program(ElfError),
    /// The startup message is too large or has more than 16 grants.
    Startup(EncodeError),
    Kernel(Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl core::error::Error for StartError {}

impl From<ElfError> for StartError {
    fn from(error: ElfError) -> Self {
        StartError::Program(error)
    }
}

impl From<EncodeError> for StartError {
    fn from(error: EncodeError) -> Self {
        StartError::Startup(error)
    }
}

impl From<Error> for StartError {
    fn from(error: Error) -> Self {
        StartError::Kernel(error)
    }
}

/// How to run a program.
#[derive(Debug)]
pub struct Options<'a> {
    /// Name of the domain in logs and statistics.
    pub name: &'a str,
    pub limits: DomainOptions,
    pub stack: usize,
    /// Scheduling of the first thread; classes above `Normal` need an
    /// authority with `SCHEDULING`. If the processors are reserved already, a
    /// thread with a deadline becomes an interactive one.
    pub profile: Option<(Profile, Option<&'a Authority>)>,
}

impl<'a> Options<'a> {
    pub fn new(name: &'a str) -> Options<'a> {
        Options {
            name,
            limits: DomainOptions::default(),
            stack: DEFAULT_STACK,
            profile: None,
        }
    }
}

/// Starts the program at `offset..offset + size` of `file` (normally a bundle
/// entry; `file` needs `READ`, `MAP` and `EXECUTE`) in a new domain and gives
/// it `startup` as its first message. `content` is the same range as mapped
/// here.
pub fn start(
    authority: &Authority,
    file: &Memory,
    offset: usize,
    content: &[u8],
    options: &Options<'_>,
    startup: Startup,
) -> Result<Domain, StartError> {
    let program = Program::parse(content)?;
    let mut message = wire::encode_message(startup)?;
    let mut limits = options.limits;
    // A background program stays one: its domain gets that ceiling.
    if let Some((profile, _)) = &options.profile
        && profile.class == Class::Background as u32
    {
        limits.flags |= domain_flags::BACKGROUND;
    }
    let domain = Domain::create(authority, options.name, &limits)?;
    let result = (|| {
        let entry = load(&domain, file, offset, &program)?;
        let stack_top = map_stack(&domain, options.stack)?;
        let main = domain.create_thread("main")?;
        if let Some((profile, authority)) = &options.profile {
            match main.set_profile(profile, *authority) {
                Err(Error::Full) => {
                    crate::warn!("no processor time left to reserve for {}", options.name);
                    main.set_profile(&thread::profile(Class::Interactive), *authority)?;
                }
                result => result?,
            }
        }
        let (ours, theirs) = Channel::create()?;
        ours.write(&message.bytes, &mut message.handles)?;
        domain.start(&main, entry, stack_top, theirs, 0)?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(domain),
        Err(error) => {
            // Never ran; frees what was already mapped.
            let _ = domain.kill(-1);
            Err(error)
        }
    }
}

/// Maps the program and returns its entry address.
fn load(
    domain: &Domain,
    file: &Memory,
    offset: usize,
    program: &Program<'_>,
) -> Result<u64, StartError> {
    let base = random_address(IMAGE_AREA, program.size());
    for segment in &program.segments {
        if segment.access == Access::ReadWrite {
            continue;
        }
        let start = segment.first_page();
        let in_file = offset as u64 + segment.file_offset / PAGE * PAGE;
        let length = segment.end_page() - start;
        domain.map(file, in_file, length, Some(base + start), segment.access)?;
    }
    for (segment, content) in program.relocated_data(base)? {
        let start = segment.first_page();
        let length = segment.end_page() - start;
        let memory = Memory::create(length as usize)?;
        memory.write((segment.address - start) as usize, &content)?;
        domain.map(&memory, 0, length, Some(base + start), Access::ReadWrite)?;
    }
    if let Some((start, length)) = program.sealed {
        // SAFETY: the domain does not run yet and is not the calling one.
        unsafe { domain.protect(base + start, length, Access::Read) }?;
    }
    Ok(base + program.entry)
}

/// Maps a stack with a read-only page below it and returns its end.
fn map_stack(domain: &Domain, size: usize) -> Result<u64, StartError> {
    let size = size.max(PAGE_SIZE) as u64;
    if size > MAX_IMAGE {
        return Err(Error::Invalid.into());
    }
    let length = size.next_multiple_of(PAGE) + PAGE;
    let memory = Memory::create(length as usize)?;
    let start = random_address(STACK_AREA, length);
    domain.map(&memory, 0, length, Some(start), Access::ReadWrite)?;
    // SAFETY: as in `load`.
    unsafe { domain.protect(start, PAGE, Access::Read) }?;
    Ok(start + length)
}

/// Page-aligned start for `size` bytes inside `area`.
fn random_address((start, end): (u64, u64), size: u64) -> u64 {
    let pages = (end - start - size) / PAGE;
    start + random::u64() % pages * PAGE
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;

    const DATA: u64 = 0x2100;
    const DATA_FILE: usize = 0x1100;

    fn put(file: &mut [u8], at: usize, bytes: &[u8]) {
        file[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn header(kind: u32, flags: u32, offset: u64, address: u64, sizes: (u64, u64)) -> [u8; 56] {
        let mut header = [0; 56];
        put(&mut header, 0, &kind.to_le_bytes());
        put(&mut header, 4, &flags.to_le_bytes());
        for (index, value) in [offset, address, address, sizes.0, sizes.1, PAGE]
            .into_iter()
            .enumerate()
        {
            put(&mut header, 8 + index * 8, &value.to_le_bytes());
        }
        header
    }

    /// Code at 0, data at 0x2100 with one relocation at 0x2108 and a zeroed
    /// rest up to 0x5000; the relocation table and the dynamic section are in
    /// the data.
    fn sample() -> Vec<u8> {
        let mut file = vec![0; 0x1300];
        put(&mut file, 0, b"\x7fELF\x02\x01\x01");
        put(&mut file, 16, &3u16.to_le_bytes());
        put(&mut file, 18, &62u16.to_le_bytes());
        put(&mut file, 24, &0x800u64.to_le_bytes());
        put(&mut file, 32, &64u64.to_le_bytes());
        put(&mut file, 54, &56u16.to_le_bytes());
        put(&mut file, 56, &4u16.to_le_bytes());
        put(&mut file, 64, &header(PT_LOAD, 5, 0, 0, (0x1000, 0x1000)));
        put(
            &mut file,
            120,
            &header(PT_LOAD, 6, 0x1100, DATA, (0x100, 0x2f00)),
        );
        put(
            &mut file,
            176,
            &header(PT_DYNAMIC, 6, 0x1140, DATA + 0x40, (64, 64)),
        );
        put(
            &mut file,
            232,
            &header(PT_GNU_RELRO, 4, 0x1100, DATA, (0xf00, 0xf00)),
        );
        put(&mut file, DATA_FILE, b"content");
        let dynamic = [
            (DT_RELA, DATA + 0x80),
            (DT_RELASZ, 24),
            (DT_RELAENT, 24),
            (0, 0),
        ];
        for (index, (tag, value)) in dynamic.into_iter().enumerate() {
            put(&mut file, DATA_FILE + 0x40 + index * 16, &tag.to_le_bytes());
            put(
                &mut file,
                DATA_FILE + 0x48 + index * 16,
                &value.to_le_bytes(),
            );
        }
        put(&mut file, DATA_FILE + 0x80, &(DATA + 8).to_le_bytes());
        put(&mut file, DATA_FILE + 0x88, &8u64.to_le_bytes());
        put(&mut file, DATA_FILE + 0x90, &0x123u64.to_le_bytes());
        file
    }

    #[test]
    fn program_is_understood_and_relocated() {
        let file = sample();
        let program = Program::parse(&file).unwrap();
        assert_eq!(program.entry, 0x800);
        assert_eq!(program.size(), 0x5000);
        assert_eq!(program.sealed, Some((0x2000, 0x1000)));
        let data = program.relocated_data(0x10_0000).unwrap();
        assert_eq!(data.len(), 1);
        let (segment, content) = &data[0];
        assert_eq!((segment.first_page(), segment.end_page()), (0x2000, 0x5000));
        assert_eq!(content[..7], *b"content");
        assert_eq!(content[8..16], 0x10_0123u64.to_le_bytes());
        assert_eq!(content.len(), 0x100);
    }

    #[test]
    fn unsafe_programs_are_refused() {
        let cases: [(usize, &[u8], ElfError); 12] = [
            (4, &[1], ElfError::BadFormat),
            (16, &[2], ElfError::BadFormat),
            (24, &0x2100u64.to_le_bytes(), ElfError::BadLayout),
            (68, &[7], ElfError::WritableCode),
            (128, &0x1101u64.to_le_bytes(), ElfError::BadLayout),
            (136, &0x100u64.to_le_bytes(), ElfError::BadLayout),
            (136, &(u64::MAX - 0xff).to_le_bytes(), ElfError::OutOfBounds),
            (152, &0x201u64.to_le_bytes(), ElfError::OutOfBounds),
            (160, &(1u64 << 31).to_le_bytes(), ElfError::OutOfBounds),
            (176, &PT_INTERP.to_le_bytes(), ElfError::BadRelocation),
            (0x1140, &DT_NEEDED.to_le_bytes(), ElfError::BadRelocation),
            (0x1168, &25u64.to_le_bytes(), ElfError::BadRelocation),
        ];
        for (at, bytes, expected) in cases {
            let mut file = sample();
            put(&mut file, at, bytes);
            assert_eq!(Program::parse(&file).err(), Some(expected), "{at:#x}");
        }
        // A relocation into code or of an unknown kind.
        for (at, value) in [(0x1180, 0x10u64), (0x1188, 1), (0x1180, DATA + 0xfd)] {
            let mut file = sample();
            put(&mut file, at, &value.to_le_bytes());
            let program = Program::parse(&file).unwrap();
            assert_eq!(
                program.relocated_data(0).err(),
                Some(ElfError::BadRelocation)
            );
        }
    }

    #[test]
    fn damaged_programs_never_panic() {
        let good = sample();
        let interesting = [0, 1, 0x7f, 0x80, 0xff];
        for at in (0..288).chain(0x1100..0x1200) {
            for value in interesting {
                for width in [1, 2, 8] {
                    let mut file = good.clone();
                    let end = (at + width).min(file.len());
                    file[at..end].fill(value);
                    if let Ok(program) = Program::parse(&file) {
                        let _ = program.relocated_data(0x1000);
                    }
                }
            }
        }
        for length in 0..good.len() {
            if let Ok(program) = Program::parse(&good[..length]) {
                let _ = program.relocated_data(0x1000);
            }
        }
    }

    #[test]
    fn addresses_are_random_and_inside_their_area() {
        let addresses: Vec<u64> = (0..100)
            .map(|_| random_address(STACK_AREA, 0x10_0000))
            .collect();
        for address in &addresses {
            assert!(address.is_multiple_of(PAGE));
            assert!(*address >= STACK_AREA.0 && address + 0x10_0000 <= STACK_AREA.1);
        }
        assert!(addresses.iter().any(|address| *address != addresses[0]));
    }
}
