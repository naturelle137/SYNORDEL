//! System bundle: the immutable image of one system generation. A flat
//! archive with page-aligned entries, so programs are mapped, not copied.
//!
//! Layout: [`BundleHeader`], then `count` × [`BundleEntry`], then the data.

pub const BUNDLE_MAGIC: [u8; 8] = *b"SYNBNDL1";

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BundleHeader {
    pub magic: [u8; 8],
    pub count: u32,
    pub generation: u32,
    /// Total size including padding.
    pub size: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BundleEntry {
    /// UTF-8, zero padded, e.g. `component/storage`, `font/inter-regular`.
    pub name: [u8; 64],
    /// Page-aligned offset from the start of the bundle.
    pub offset: u64,
    pub size: u64,
    /// BLAKE3 of the content.
    pub hash: [u8; 32],
}
