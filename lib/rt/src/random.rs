//! Cryptographically secure random numbers from the kernel.

use synordel_sys::raw;

/// # Panics
/// If the kernel cannot provide randomness: going on with predictable
/// identifiers would be worse.
pub fn fill(buffer: &mut [u8]) {
    if let Err(error) = raw::random_get(buffer) {
        panic!("no random numbers: {error:?}");
    }
}

pub fn bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    fill(&mut bytes);
    bytes
}

pub fn u64() -> u64 {
    u64::from_le_bytes(bytes())
}
