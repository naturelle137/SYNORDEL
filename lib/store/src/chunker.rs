//! Content-defined chunking (FastCDC with normalised chunk sizes): a cut
//! depends only on the bytes before it, so an edit changes the chunks around
//! it and leaves the others identical.

pub(crate) const MIN_CHUNK: usize = 16 << 10;
const AVERAGE: usize = 64 << 10;
pub(crate) const MAX_CHUNK: usize = 256 << 10;

/// 18 bits before the average size, 14 after it: sizes gather around it.
/// The highest bits depend on the last 64 bytes, the lower ones on fewer.
const MASK_BEFORE: u64 = 0x3_ffff << 46;
const MASK_AFTER: u64 = 0x3fff << 50;

/// Random numbers per byte value. Part of the format in the sense that
/// changing them loses deduplication against existing content.
const GEAR: [u64; 256] = {
    let mut table = [0; 256];
    let mut state = 0x53594e4f5244454cu64;
    let mut i = 0;
    while i < 256 {
        // splitmix64
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        table[i] = z ^ (z >> 31);
        i += 1;
    }
    table
};

/// Length of the first chunk of `data`. The answer is final if `data` holds
/// `MAX_CHUNK` bytes or is the rest of the content.
pub(crate) fn cut(data: &[u8]) -> usize {
    let end = data.len().min(MAX_CHUNK);
    if end <= MIN_CHUNK {
        return end;
    }
    let mut hash = 0u64;
    for (i, byte) in data[..end].iter().enumerate().skip(MIN_CHUNK) {
        hash = (hash << 1).wrapping_add(GEAR[usize::from(*byte)]);
        let mask = if i < AVERAGE { MASK_BEFORE } else { MASK_AFTER };
        if hash & mask == 0 {
            return i + 1;
        }
    }
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn chunks(mut data: &[u8]) -> Vec<&[u8]> {
        let mut out = Vec::new();
        while !data.is_empty() {
            let (head, tail) = data.split_at(cut(data));
            out.push(head);
            data = tail;
        }
        out
    }

    #[test]
    fn sizes_and_resynchronisation() {
        let mut x = 1u64;
        let data: Vec<u8> = (0..8 << 20)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect();
        let before = chunks(&data);
        let average = data.len() / before.len();
        assert!((55 << 10..85 << 10).contains(&average), "{average}");
        assert!(before.iter().all(|c| c.len() <= MAX_CHUNK));
        let mut edited = data.clone();
        edited.splice(3_000_000..3_000_000, *b"inserted");
        let after = chunks(&edited);
        let same = after.iter().filter(|c| before.contains(c)).count();
        assert!(same + 4 >= before.len(), "{same} of {}", before.len());
        // Constant data has no cut points and must still end.
        assert_eq!(cut(&[0; MAX_CHUNK + 5]), MAX_CHUNK);
    }
}
