//! What the device says about itself. All of it is foreign data.

use alloc::string::String;

use crate::registers::PAGE;

/// Answer to `IDENTIFY`, copied out of device memory.
pub type Answer = [u8; PAGE];

fn u16_at(answer: &Answer, at: usize) -> u16 {
    u16::from_le_bytes([answer[at], answer[at + 1]])
}

fn u32_at(answer: &Answer, at: usize) -> u32 {
    u32::from_le_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]])
}

/// ASCII padded with spaces; anything unprintable is replaced.
fn text(bytes: &[u8]) -> String {
    let text: String = bytes
        .iter()
        .take_while(|&&byte| byte != 0)
        .map(|&byte| match byte {
            b' '..=b'~' => char::from(byte),
            _ => '?',
        })
        .collect();
    text.trim().into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ControllerInfo {
    pub model: String,
    pub serial: String,
    /// Bytes that one command may move; `None` = no limit.
    pub max_transfer: Option<u64>,
    /// Written data may be lost with the power until it is flushed.
    pub volatile_cache: bool,
}

impl ControllerInfo {
    pub fn parse(answer: &Answer) -> ControllerInfo {
        let limit = answer[77];
        ControllerInfo {
            serial: text(&answer[4..24]),
            model: text(&answer[24..64]),
            max_transfer: (1..32).contains(&limit).then(|| (PAGE as u64) << limit),
            volatile_cache: answer[525] & 1 != 0,
        }
    }
}

/// The first of the active namespaces, which are listed in ascending order;
/// this is number 1 on nearly every disk.
pub fn first_namespace(answer: &Answer) -> Option<u32> {
    Some(u32_at(answer, 0)).filter(|&number| number != 0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NamespaceInfo {
    pub blocks: u64,
    pub block_size: u32,
}

impl NamespaceInfo {
    /// `Err` with the reason why the namespace cannot be used.
    pub fn parse(answer: &Answer) -> Result<NamespaceInfo, &'static str> {
        let mut blocks = [0; 8];
        blocks.copy_from_slice(&answer[..8]);
        let blocks = u64::from_le_bytes(blocks);
        if blocks == 0 {
            return Err("the namespace is empty");
        }
        let formatted = answer[26];
        let index = usize::from(formatted & 0x0f | (formatted >> 5 & 3) << 4);
        let format = u32_at(answer, 128 + 4 * index);
        if format & 0xffff != 0 {
            return Err("the namespace is formatted with metadata");
        }
        let shift = format >> 16 & 0xff;
        if shift != 9 && shift != 12 {
            return Err("the namespace has blocks of an unusual size");
        }
        let block_size = 1 << shift;
        if blocks.checked_mul(block_size.into()).is_none() {
            return Err("the namespace has an impossible size");
        }
        Ok(NamespaceInfo { blocks, block_size })
    }
}

/// Whether the controller takes queue entries of the usual size.
pub fn fits_entries(answer: &Answer) -> bool {
    let sizes = u16_at(answer, 512);
    let accepts = |field: u16, size: u16| field & 0xf <= size && size <= field >> 4 & 0xf;
    accepts(sizes, 6) && accepts(sizes >> 8, 4)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn namespace(format: u8, formats: &[(usize, u32)]) -> Answer {
        let mut answer = [0; PAGE];
        answer[..8].copy_from_slice(&1000u64.to_le_bytes());
        answer[26] = format;
        for (index, value) in formats {
            answer[128 + 4 * index..][..4].copy_from_slice(&value.to_le_bytes());
        }
        answer
    }

    #[test]
    fn controller() {
        let mut answer = [0; PAGE];
        answer[4..24].copy_from_slice(b"SYNORDEL-DATA       ");
        answer[24..30].copy_from_slice(b"QEMU\xff ");
        answer[77] = 7;
        answer[525] = 1;
        answer[512] = 0x66;
        answer[513] = 0x44;
        let info = ControllerInfo::parse(&answer);
        assert_eq!(info.serial, "SYNORDEL-DATA");
        assert_eq!(info.model, "QEMU?");
        assert_eq!(info.max_transfer, Some(512 << 10));
        assert!(info.volatile_cache);
        assert!(fits_entries(&answer));
        answer[512] = 0x77;
        assert!(!fits_entries(&answer));
        answer[77] = 0xff;
        assert_eq!(ControllerInfo::parse(&answer).max_transfer, None);
    }

    #[test]
    fn namespaces() {
        let info = NamespaceInfo::parse(&namespace(0, &[(0, 9 << 16)]));
        assert_eq!(
            info,
            Ok(NamespaceInfo {
                blocks: 1000,
                block_size: 512
            })
        );
        let info = NamespaceInfo::parse(&namespace(4, &[(0, 9 << 16), (4, 12 << 16)]));
        assert_eq!(info.unwrap().block_size, 4096);
        // Index above 15 in the additional bits
        let info = NamespaceInfo::parse(&namespace(1 << 5, &[(16, 12 << 16)]));
        assert_eq!(info.unwrap().block_size, 4096);
        for format in [0, 12 << 16 | 8, 8 << 16, 13 << 16, u32::MAX] {
            assert!(NamespaceInfo::parse(&namespace(0, &[(0, format)])).is_err());
        }
        let mut huge = namespace(0, &[(0, 12 << 16)]);
        huge[..8].fill(0xff);
        assert!(NamespaceInfo::parse(&huge).is_err());
        assert!(NamespaceInfo::parse(&[0; PAGE]).is_err());
        assert!(NamespaceInfo::parse(&[0xff; PAGE]).is_err());
    }

    #[test]
    fn list_of_namespaces() {
        let mut answer = [0; PAGE];
        assert_eq!(first_namespace(&answer), None);
        answer[0] = 1;
        answer[4] = 2;
        assert_eq!(first_namespace(&answer), Some(1));
    }
}
