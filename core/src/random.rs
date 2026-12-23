//! Random numbers: ChaCha20 with fast key erasure.
//!
//! Seeded from the firmware's generator, the processor's and the time stamp
//! counter. Every request replaces the key, so a later look into the kernel's
//! memory does not reveal earlier output.

use core::arch::asm;

use crate::arch::cpu;
use crate::sync::SpinLock;

const CONSTANTS: [u32; 4] = [0x6170_7865, 0x3320_646e, 0x7962_2d32, 0x6b20_6574];

static KEY: SpinLock<[u32; 8]> = SpinLock::new([0; 8]);

fn block(key: &[u32; 8], counter: u64, nonce: u64) -> [u8; 64] {
    let mut input = [0u32; 16];
    input[..4].copy_from_slice(&CONSTANTS);
    input[4..12].copy_from_slice(key);
    input[12] = counter as u32;
    input[13] = (counter >> 32) as u32;
    input[14] = nonce as u32;
    input[15] = (nonce >> 32) as u32;
    let mut x = input;
    let mut quarter = |a: usize, b: usize, c: usize, d: usize| {
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(16);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(12);
        x[a] = x[a].wrapping_add(x[b]);
        x[d] = (x[d] ^ x[a]).rotate_left(8);
        x[c] = x[c].wrapping_add(x[d]);
        x[b] = (x[b] ^ x[c]).rotate_left(7);
    };
    for _ in 0..10 {
        for i in 0..4 {
            quarter(i, i + 4, i + 8, i + 12);
        }
        quarter(0, 5, 10, 15);
        quarter(1, 6, 11, 12);
        quarter(2, 7, 8, 13);
        quarter(3, 4, 9, 14);
    }
    let mut out = [0; 64];
    for (bytes, (word, start)) in out.chunks_exact_mut(4).zip(x.iter().zip(input)) {
        bytes.copy_from_slice(&word.wrapping_add(start).to_le_bytes());
    }
    out
}

fn words(bytes: &[u8]) -> [u32; 8] {
    let mut words = [0; 8];
    for (word, bytes) in words.iter_mut().zip(bytes.chunks_exact(4)) {
        *word = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    words
}

/// One word from the processor's generator.
fn hardware() -> Option<u64> {
    if cpu::cpuid(1, 0).ecx & 1 << 30 == 0 {
        return None;
    }
    (0..10).find_map(|_| {
        let (value, ok): (u64, u8);
        // SAFETY: the processor has the instruction.
        unsafe { asm!("rdrand {}", "setc {}", out(reg) value, out(reg_byte) ok, options(nomem, nostack)) };
        (ok != 0).then_some(value)
    })
}

/// Mixes the entropy of the firmware and of the processor into the key.
pub fn init(firmware: &[u8; 32], extra: u64) {
    let mut key = KEY.lock();
    let mut sources = u32::from(firmware.iter().any(|b| *b != 0));
    let mut absorb = |data: [u32; 8], nonce: u64| {
        for (key, data) in key.iter_mut().zip(data) {
            *key ^= data;
        }
        *key = words(&block(&key, 0, nonce)[..32]);
    };
    absorb(words(firmware), extra);
    for round in 0..4 {
        let mut data = [0; 8];
        for pair in data.chunks_exact_mut(2) {
            if let Some(value) = hardware() {
                pair[0] = value as u32;
                pair[1] = (value >> 32) as u32;
                sources |= 2;
            }
        }
        absorb(data, cpu::rdtsc() ^ round);
    }
    drop(key);
    if sources == 0 {
        crate::log!("random: neither firmware nor processor provide entropy");
    }
}

/// Fills a buffer of at most 256 bytes.
pub fn fill(out: &mut [u8]) {
    debug_assert!(out.len() <= 256);
    let mut key = KEY.lock();
    let nonce = cpu::rdtsc();
    let first = block(&key, 0, nonce);
    for (counter, chunk) in (1..).zip(out.chunks_mut(64)) {
        chunk.copy_from_slice(&block(&key, counter, nonce)[..chunk.len()]);
    }
    *key = words(&first[..32]);
}

pub fn u64() -> u64 {
    let mut bytes = [0; 8];
    fill(&mut bytes);
    u64::from_le_bytes(bytes)
}

/// In-kernel test: the test vector of RFC 8439, section 2.3.2.
pub fn self_test() -> bool {
    let key: [u8; 32] = core::array::from_fn(|i| i as u8);
    let out = block(&words(&key), 0x0900_0000_0000_0001, 0x0000_0000_4a00_0000);
    out[..16]
        == [
            0x10, 0xf1, 0xe7, 0xe4, 0xd1, 0x3b, 0x59, 0x15, 0x50, 0x0f, 0xdd, 0x1f, 0xa3, 0x20,
            0x71, 0xc4,
        ]
        && out[48..]
            == [
                0xb5, 0x12, 0x9c, 0xd1, 0xde, 0x16, 0x4e, 0xb9, 0xcb, 0xd0, 0x83, 0xe8, 0xa2,
                0x50, 0x3c, 0x4e,
            ]
}
