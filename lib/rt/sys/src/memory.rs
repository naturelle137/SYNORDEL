//! Memory objects and mappings.

use core::fmt;
use core::marker::PhantomData;
use core::mem::{align_of, size_of};

use synordel_abi::{
    CacheMode, CpuStats, DomainStats, Error, PAGE_SIZE, Result, SystemStats, Topic, memory_flags,
};

use crate::handle::Handle;
use crate::object::{Authority, owned_handle};
use crate::{local, raw};

/// Types for which every bit pattern is a valid value and which contain no
/// padding a reader could observe.
///
/// # Safety
/// Implementors guarantee exactly that.
pub unsafe trait Pod: Copy + 'static {}

macro_rules! pod {
    ($($name:ty),* $(,)?) => {
        $(
            // SAFETY: plain integers, floats or `repr(C)` structures made of
            // them without implicit padding.
            unsafe impl Pod for $name {}
        )*
    };
}
pod!(
    u8,
    u16,
    u32,
    u64,
    u128,
    usize,
    i8,
    i16,
    i32,
    i64,
    i128,
    isize,
    f32,
    f64,
    DomainStats,
    SystemStats,
    CpuStats,
);
// SAFETY: an array has the layout of its elements in sequence.
unsafe impl<T: Pod, const N: usize> Pod for [T; N] {}

/// Permitted access of a mapping. Writable and executable at once does not
/// exist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    ReadWrite,
    ReadExecute,
}

impl Access {
    pub const fn flags(self) -> u32 {
        match self {
            Access::Read => memory_flags::READ,
            Access::ReadWrite => memory_flags::READ | memory_flags::WRITE,
            Access::ReadExecute => memory_flags::READ | memory_flags::EXECUTE,
        }
    }
}

owned_handle! {
    /// Shareable memory. Pages are zero and appear on first touch.
    Memory
}

impl Memory {
    /// `size` is rounded up to whole pages.
    pub fn create(size: usize) -> Result<Memory> {
        Self::create_with(size, 0)
    }

    /// With all pages allocated now, so later use cannot run out of memory.
    pub fn create_committed(size: usize) -> Result<Memory> {
        Self::create_with(size, memory_flags::COMMIT)
    }

    fn create_with(size: usize, flags: u32) -> Result<Memory> {
        let size = page_ceil(size)?;
        raw::memory_create(size as u64, flags).map(|raw| Handle::from_raw(raw).into())
    }

    /// Device registers or other fixed physical addresses. Needs `MMIO`.
    pub fn create_physical(
        authority: &Authority,
        address: u64,
        size: usize,
        mode: CacheMode,
    ) -> Result<Memory> {
        raw::memory_create_physical(authority.raw(), address, size as u64, mode)
            .map(|raw| Handle::from_raw(raw).into())
    }

    /// Contiguous memory for a device, with its bus address. Needs `DMA`.
    pub fn create_dma(authority: &Authority, size: usize) -> Result<(Memory, u64)> {
        let size = page_ceil(size)?;
        let (raw, address) = raw::memory_create_dma(authority.raw(), size as u64)?;
        Ok((Handle::from_raw(raw).into(), address))
    }

    /// Size in bytes, a multiple of the page size.
    pub fn size(&self) -> Result<usize> {
        let size: u64 = crate::system::read_info(self, Topic::MemorySize)?;
        usize::try_from(size).map_err(|_| Error::Internal)
    }

    /// Copies out without mapping.
    pub fn read(&self, offset: usize, buffer: &mut [u8]) -> Result<()> {
        raw::memory_read(self.raw(), offset as u64, buffer)
    }

    /// Copies in without mapping.
    pub fn write(&self, offset: usize, data: &[u8]) -> Result<()> {
        raw::memory_write(self.raw(), offset as u64, data)
    }

    /// Memory object over the pages of a part of this one.
    pub fn slice(&self, offset: usize, len: usize) -> Result<Memory> {
        raw::memory_slice(self.raw(), offset as u64, len as u64)
            .map(|raw| Handle::from_raw(raw).into())
    }

    /// Maps everything.
    pub fn map(&self, access: Access) -> Result<Mapping> {
        self.map_range(0, self.size()?, access)
    }

    /// Maps the pages containing `offset..offset + len`; the mapping starts
    /// exactly at `offset`, which must be page-aligned.
    pub fn map_range(&self, offset: usize, len: usize, access: Access) -> Result<Mapping> {
        let mapped = page_ceil(len)?;
        let address = raw::memory_map(
            local::domain(),
            self.raw(),
            offset as u64,
            mapped as u64,
            0,
            access.flags(),
        )?;
        Ok(Mapping {
            address: address as *mut u8,
            len,
            access,
        })
    }
}

fn page_ceil(size: usize) -> Result<usize> {
    match size.checked_next_multiple_of(PAGE_SIZE) {
        Some(0) | None => Err(Error::Invalid),
        Some(size) => Ok(size),
    }
}

/// Memory mapped into the calling domain; unmapped on drop.
///
/// Slices are for memory with one writer at a time, which is what the
/// contracts establish (a buffer belongs to one side between submission and
/// completion). When the other side is not trusted to keep to that, copy with
/// [`Mapping::read_bytes`] first and check the copy. Device registers go
/// through [`Mapping::register`].
pub struct Mapping {
    address: *mut u8,
    len: usize,
    access: Access,
}

// SAFETY: a mapping belongs to the whole domain, not to a thread; mutation
// needs `&mut` or goes through volatile accesses.
unsafe impl Send for Mapping {}
// SAFETY: as above.
unsafe impl Sync for Mapping {}

impl Mapping {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_ptr(&self) -> *const u8 {
        self.address
    }

    pub fn as_mut_ptr(&mut self) -> *mut u8 {
        self.address
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: mapped readable for `len` bytes until drop.
        unsafe { core::slice::from_raw_parts(self.address, self.len) }
    }

    /// # Panics
    /// If the mapping is not writable.
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        assert!(self.access == Access::ReadWrite, "mapping is read-only");
        // SAFETY: mapped writable for `len` bytes until drop, borrowed
        // exclusively.
        unsafe { core::slice::from_raw_parts_mut(self.address, self.len) }
    }

    /// The mapping as elements of `T`; a rest shorter than `T` is left out.
    pub fn as_slice_of<T: Pod>(&self) -> &[T] {
        const { assert!(size_of::<T>() > 0 && align_of::<T>() <= PAGE_SIZE) };
        // SAFETY: mappings start at a page boundary, `T` accepts any bytes.
        unsafe { core::slice::from_raw_parts(self.address.cast(), self.len / size_of::<T>()) }
    }

    /// # Panics
    /// If the mapping is not writable.
    pub fn as_mut_slice_of<T: Pod>(&mut self) -> &mut [T] {
        const { assert!(size_of::<T>() > 0 && align_of::<T>() <= PAGE_SIZE) };
        assert!(self.access == Access::ReadWrite, "mapping is read-only");
        // SAFETY: as in `as_slice_of`, borrowed exclusively.
        unsafe { core::slice::from_raw_parts_mut(self.address.cast(), self.len / size_of::<T>()) }
    }

    fn check(&self, offset: usize, len: usize) -> Result<()> {
        match offset.checked_add(len) {
            Some(end) if end <= self.len => Ok(()),
            _ => Err(Error::Invalid),
        }
    }

    /// Copies out of memory that others may change at the same time.
    pub fn read_bytes(&self, offset: usize, buffer: &mut [u8]) -> Result<()> {
        self.check(offset, buffer.len())?;
        // SAFETY: bounds checked.
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.address.add(offset),
                buffer.as_mut_ptr(),
                buffer.len(),
            );
        }
        // Keeps the compiler from reading the shared bytes again later.
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    pub fn write_bytes(&self, offset: usize, data: &[u8]) -> Result<()> {
        self.check(offset, data.len())?;
        if self.access != Access::ReadWrite {
            return Err(Error::Denied);
        }
        core::sync::atomic::compiler_fence(core::sync::atomic::Ordering::SeqCst);
        // SAFETY: bounds and access checked.
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.address.add(offset), data.len());
        }
        Ok(())
    }

    /// Volatile access to one value, for device registers and rings.
    ///
    /// # Panics
    /// If it does not lie inside the mapping or is misaligned: offsets are
    /// constants of the driver or were checked before.
    pub fn register<T: Pod>(&self, offset: usize) -> Register<'_, T> {
        assert!(
            self.check(offset, size_of::<T>()).is_ok() && offset.is_multiple_of(align_of::<T>()),
            "register {offset:#x} outside of the mapping"
        );
        Register {
            // SAFETY: inside the mapping.
            address: unsafe { self.address.add(offset) }.cast(),
            writable: self.access == Access::ReadWrite,
            mapping: PhantomData,
        }
    }

    /// Keeps the memory mapped for the rest of the component's life.
    pub fn leak(self) -> &'static [u8] {
        // SAFETY: never unmapped, because the destructor does not run.
        let slice = unsafe { core::slice::from_raw_parts(self.address, self.len) };
        core::mem::forget(self);
        slice
    }
}

impl fmt::Debug for Mapping {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Mapping")
            .field("address", &self.address)
            .field("len", &self.len)
            .field("access", &self.access)
            .finish()
    }
}

impl Drop for Mapping {
    fn drop(&mut self) {
        let len = self.len.next_multiple_of(PAGE_SIZE) as u64;
        // SAFETY: all borrows of the mapping have ended.
        let _ = unsafe { raw::memory_unmap(local::domain(), self.address as u64, len) };
    }
}

/// One volatile value inside a mapping.
#[derive(Clone, Copy, Debug)]
pub struct Register<'a, T> {
    address: *mut T,
    writable: bool,
    mapping: PhantomData<&'a Mapping>,
}

impl<T: Pod> Register<'_, T> {
    #[inline]
    pub fn read(&self) -> T {
        // SAFETY: valid and aligned, see `Mapping::register`.
        unsafe { self.address.read_volatile() }
    }

    /// # Panics
    /// If the mapping is not writable.
    #[inline]
    pub fn write(&self, value: T) {
        assert!(self.writable, "register is read-only");
        // SAFETY: valid, aligned and writable.
        unsafe { self.address.write_volatile(value) }
    }

    #[inline]
    pub fn update(&self, change: impl FnOnce(T) -> T) {
        self.write(change(self.read()));
    }
}
