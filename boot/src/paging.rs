//! Builds the page tables the kernel is entered with.

pub const PRESENT: u64 = 1;
pub const WRITABLE: u64 = 1 << 1;
pub const NO_EXECUTE: u64 = 1 << 63;
const LARGE: u64 = 1 << 7;
const ADDRESS: u64 = 0x000f_ffff_ffff_f000;

const SIZE_4K: u64 = 1 << 12;
const SIZE_2M: u64 = 1 << 21;
const SIZE_1G: u64 = 1 << 30;

pub type Table = [u64; 512];

/// Memory for page tables.
pub trait Frames {
    /// Physical address of a new, zeroed frame.
    fn allocate(&mut self) -> Option<u64>;
    /// Access to a frame returned by `allocate`.
    fn table(&mut self, address: u64) -> &mut Table;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    NoMemory,
    /// The range is already mapped, unaligned or not canonical.
    Conflict,
}

pub struct Mapper<F: Frames> {
    pub frames: F,
    pub root: u64,
    /// The processor supports 1 GiB pages.
    pub giant_pages: bool,
}

impl<F: Frames> Mapper<F> {
    pub fn new(mut frames: F, giant_pages: bool) -> Result<Self, MapError> {
        let root = frames.allocate().ok_or(MapError::NoMemory)?;
        Ok(Mapper {
            frames,
            root,
            giant_pages,
        })
    }

    /// Maps `size` bytes with the largest pages that fit. `flags` are
    /// [`WRITABLE`] and [`NO_EXECUTE`].
    pub fn map(
        &mut self,
        mut virt: u64,
        mut phys: u64,
        mut size: u64,
        flags: u64,
    ) -> Result<(), MapError> {
        if !(virt | phys | size).is_multiple_of(SIZE_4K) {
            return Err(MapError::Conflict);
        }
        while size > 0 {
            let fits = |page: u64| (virt | phys).is_multiple_of(page) && size >= page;
            let (page, levels) = if self.giant_pages && fits(SIZE_1G) {
                (SIZE_1G, 1)
            } else if fits(SIZE_2M) {
                (SIZE_2M, 2)
            } else {
                (SIZE_4K, 3)
            };
            self.map_page(virt, phys, levels, flags)?;
            virt = virt.wrapping_add(page);
            phys += page;
            size -= page;
        }
        Ok(())
    }

    fn map_page(
        &mut self,
        virt: u64,
        phys: u64,
        levels: u32,
        flags: u64,
    ) -> Result<(), MapError> {
        let mut address = self.root;
        for level in 0..levels {
            let index = index(virt, level);
            let entry = self.frames.table(address)[index];
            if entry & PRESENT == 0 {
                let next = self.frames.allocate().ok_or(MapError::NoMemory)?;
                // Rights are decided by the last level only.
                self.frames.table(address)[index] = next | PRESENT | WRITABLE;
                address = next;
            } else if entry & LARGE != 0 {
                return Err(MapError::Conflict);
            } else {
                address = entry & ADDRESS;
            }
        }
        let large = if levels < 3 { LARGE } else { 0 };
        let entry = &mut self.frames.table(address)[index(virt, levels)];
        if *entry & PRESENT != 0 {
            return Err(MapError::Conflict);
        }
        *entry = phys | flags | large | PRESENT;
        Ok(())
    }
}

fn index(virt: u64, level: u32) -> usize {
    (virt >> (39 - 9 * level) & 0x1ff) as usize
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Arena(Vec<Box<Table>>);

    impl Frames for Arena {
        fn allocate(&mut self) -> Option<u64> {
            self.0.push(Box::new([0; 512]));
            Some(self.0.len() as u64 * SIZE_4K)
        }
        fn table(&mut self, address: u64) -> &mut Table {
            &mut self.0[(address / SIZE_4K) as usize - 1]
        }
    }

    /// Walks like the processor: (physical address, flags, page size).
    fn translate(mapper: &mut Mapper<Arena>, virt: u64) -> Option<(u64, u64, u64)> {
        let mut address = mapper.root;
        for level in 0..4 {
            let entry = mapper.frames.table(address)[index(virt, level)];
            if entry & PRESENT == 0 {
                return None;
            }
            let page = SIZE_4K << (9 * (3 - level));
            if level == 3 || entry & LARGE != 0 {
                let base = entry & ADDRESS & !(page - 1);
                let flags = entry & (WRITABLE | NO_EXECUTE);
                return Some((base + virt % page, flags, page));
            }
            address = entry & ADDRESS;
        }
        None
    }

    const MAP: u64 = 0xffff_8000_0000_0000;

    #[test]
    fn uses_the_largest_fitting_pages() {
        for giant in [true, false] {
            let mut mapper = Mapper::new(Arena(Vec::new()), giant).unwrap();
            let flags = WRITABLE | NO_EXECUTE;
            let (start, end) = (0x3000, 3 * SIZE_1G + 5 * SIZE_2M + 0x2000);
            mapper.map(MAP + start, start, end - start, flags).unwrap();
            let big = if giant { SIZE_1G } else { SIZE_2M };
            for (phys, page) in [
                (0x3000, SIZE_4K),
                (0x1f_ffff, SIZE_4K),
                (0x20_0000, SIZE_2M),
                (SIZE_1G + 12345, big),
                (3 * SIZE_1G - 1, big),
                (3 * SIZE_1G + SIZE_2M, SIZE_2M),
                (end - 1, SIZE_4K),
            ] {
                assert_eq!(
                    translate(&mut mapper, MAP + phys),
                    Some((phys, flags, page))
                );
            }
            assert_eq!(translate(&mut mapper, MAP + 0x2fff), None);
            assert_eq!(translate(&mut mapper, MAP + end), None);
        }
    }

    #[test]
    fn top_of_address_space_and_conflicts() {
        let mut mapper = Mapper::new(Arena(Vec::new()), true).unwrap();
        let kernel = 0xffff_ffff_8000_0000;
        mapper.map(kernel, SIZE_2M, 0x1000, 0).unwrap();
        mapper
            .map(0u64.wrapping_sub(0x1000), 0x5000, 0x1000, NO_EXECUTE)
            .unwrap();
        assert_eq!(
            translate(&mut mapper, kernel + 5),
            Some((SIZE_2M + 5, 0, SIZE_4K))
        );
        assert_eq!(translate(&mut mapper, u64::MAX).unwrap().0, 0x5fff);
        assert_eq!(
            mapper.map(kernel, 0, 0x1000, 0),
            Err(MapError::Conflict)
        );
        assert_eq!(mapper.map(1, 0, 0x1000, 0), Err(MapError::Conflict));
    }
}
