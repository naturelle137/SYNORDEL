//! The vendor capabilities of a virtio function (virtio 1.2, 4.1.4).

use crate::Error;

const STATUS: usize = 0x06;
const STATUS_CAPABILITIES: u8 = 1 << 4;
const FIRST: usize = 0x34;
const VENDOR_SPECIFIC: u8 = 0x09;

const COMMON: u8 = 1;
const NOTIFY: u8 = 2;
const DEVICE: u8 = 4;

/// A structure inside of a BAR.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Location {
    pub bar: u8,
    pub offset: u32,
    pub length: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Capabilities {
    pub common: Location,
    pub notify: Location,
    /// The notification of queue `n` is at `queue_notify_off(n)` times this.
    pub notify_multiplier: u32,
    /// Configuration of the device type, if it has one.
    pub device: Option<Location>,
}

impl Capabilities {
    pub fn locations(&self) -> impl Iterator<Item = Location> {
        [Some(self.common), Some(self.notify), self.device]
            .into_iter()
            .flatten()
    }
}

/// Reads the capability list from the first 256 bytes of configuration space.
/// The list comes from the device, so it may be damaged.
pub fn parse(space: &[u8; 256]) -> Result<Capabilities, Error> {
    let (mut common, mut notify, mut device) = (None, None, None);
    let mut multiplier = 0;
    let mut at = match space[STATUS] & STATUS_CAPABILITIES {
        0 => 0,
        _ => usize::from(space[FIRST] & 0xfc),
    };
    // As many as fit; a circle ends here, too.
    for _ in 0..48 {
        if at < 0x40 || at + 2 > space.len() {
            break;
        }
        let (id, next) = (space[at], usize::from(space[at + 1] & 0xfc));
        if id == VENDOR_SPECIFIC && at + 16 <= space.len() {
            let word = |from: usize| {
                let bytes = [from, from + 1, from + 2, from + 3].map(|i| space[at + i]);
                u32::from_le_bytes(bytes)
            };
            let location = Location {
                bar: space[at + 4],
                offset: word(8),
                length: word(12),
            };
            // The first of a kind is the one the device prefers. Structures in
            // I/O ports or unknown BARs are no use.
            if location.bar < 6 {
                match space[at + 3] {
                    COMMON if common.is_none() => common = Some(location),
                    NOTIFY if notify.is_none() && at + 20 <= space.len() => {
                        notify = Some(location);
                        multiplier = word(16);
                    }
                    DEVICE if device.is_none() => device = Some(location),
                    _ => {}
                }
            }
        }
        at = next;
    }
    Ok(Capabilities {
        common: common.ok_or(Error("the device has no virtio configuration"))?,
        notify: notify.ok_or(Error("the device cannot be notified"))?,
        notify_multiplier: multiplier,
        device,
    })
}
