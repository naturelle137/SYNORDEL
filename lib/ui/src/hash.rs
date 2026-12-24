//! Fast 64-bit hash for comparing pictures of the interface with each other.
//! Not for untrusted keys: a crafted collision only costs a missing repaint.

#[derive(Clone, Copy)]
pub struct Hash64(u64);

impl Hash64 {
    pub fn new() -> Self {
        Self(0x9E37_79B9_7F4A_7C15)
    }

    pub fn word(&mut self, value: u64) -> &mut Self {
        // Multiplication carries upwards only; folding the high half back
        // makes every input bit reach every output bit.
        let product = (self.0 ^ value) as u128 * 0xA076_1D64_78BD_642F;
        self.0 = (product as u64 ^ (product >> 64) as u64).wrapping_add(0xE703_7ED1_A0B4_28DB);
        self
    }

    pub fn pair(&mut self, a: i32, b: i32) -> &mut Self {
        self.word(a as u32 as u64 | (b as u32 as u64) << 32)
    }

    pub fn bytes(&mut self, bytes: &[u8]) -> &mut Self {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.word(u64::from_le_bytes(*word));
        }
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        self.word(u64::from_le_bytes(last)).word(bytes.len() as u64)
    }

    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// Lets `derive(Hash)` types go in as well.
impl core::hash::Hasher for Hash64 {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        self.bytes(bytes);
    }

    fn write_u8(&mut self, value: u8) {
        self.word(value as u64);
    }

    fn write_u32(&mut self, value: u32) {
        self.word(value as u64);
    }

    fn write_u64(&mut self, value: u64) {
        self.word(value);
    }

    fn write_usize(&mut self, value: usize) {
        self.word(value as u64);
    }
}

pub fn of(value: &impl core::hash::Hash) -> u64 {
    let mut hash = Hash64::new();
    value.hash(&mut hash);
    hash.finish()
}
