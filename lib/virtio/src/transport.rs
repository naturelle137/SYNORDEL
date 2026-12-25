//! Registers of a virtio function (virtio 1.2, 4.1.4).

use alloc::rc::Rc;

use synordel_rt::Mapping;
use synordel_rt::time::{Duration, Instant, sleep};

use crate::{Capabilities, Error, Location, Queue, VERSION_1};

/// Access to one BAR. Tests bring a device of their own.
pub trait Registers {
    fn read8(&self, offset: usize) -> u8;
    fn read16(&self, offset: usize) -> u16;
    fn read32(&self, offset: usize) -> u32;
    fn write8(&self, offset: usize, value: u8);
    fn write16(&self, offset: usize, value: u16);
    fn write32(&self, offset: usize, value: u32);
}

impl Registers for Mapping {
    fn read8(&self, offset: usize) -> u8 {
        self.register::<u8>(offset).read()
    }

    fn read16(&self, offset: usize) -> u16 {
        self.register::<u16>(offset).read()
    }

    fn read32(&self, offset: usize) -> u32 {
        self.register::<u32>(offset).read()
    }

    fn write8(&self, offset: usize, value: u8) {
        self.register::<u8>(offset).write(value);
    }

    fn write16(&self, offset: usize, value: u16) {
        self.register::<u16>(offset).write(value);
    }

    fn write32(&self, offset: usize, value: u32) {
        self.register::<u32>(offset).write(value);
    }
}

/// Common configuration.
mod common {
    pub const DEVICE_FEATURE_SELECT: usize = 0x00;
    pub const DEVICE_FEATURE: usize = 0x04;
    pub const DRIVER_FEATURE_SELECT: usize = 0x08;
    pub const DRIVER_FEATURE: usize = 0x0c;
    pub const CONFIG_VECTOR: usize = 0x10;
    pub const QUEUES: usize = 0x12;
    pub const STATUS: usize = 0x14;
    pub const QUEUE_SELECT: usize = 0x16;
    pub const QUEUE_SIZE: usize = 0x18;
    pub const QUEUE_VECTOR: usize = 0x1a;
    pub const QUEUE_ENABLE: usize = 0x1c;
    pub const QUEUE_NOTIFY_OFF: usize = 0x1e;
    pub const QUEUE_DESCRIPTORS: usize = 0x20;
    pub const QUEUE_DRIVER: usize = 0x28;
    pub const QUEUE_DEVICE: usize = 0x30;
    pub const LENGTH: u32 = 0x38;
}

mod status {
    pub const ACKNOWLEDGE: u8 = 1;
    pub const DRIVER: u8 = 2;
    pub const DRIVER_OK: u8 = 4;
    pub const FEATURES_OK: u8 = 8;
    pub const NEEDS_RESET: u8 = 64;
}

const NO_VECTOR: u16 = 0xffff;
/// Time for a device to finish its reset.
const RESET_LIMIT: Duration = Duration::from_secs(1);

/// Part of a BAR.
struct Region<R> {
    bar: Rc<R>,
    base: usize,
    length: usize,
}

impl<R> Region<R> {
    /// The absolute offset of `size` bytes at `offset`, if they are inside.
    fn at(&self, offset: usize, size: usize) -> Option<usize> {
        let end = offset.checked_add(size)?;
        (end <= self.length).then_some(self.base + offset)
    }
}

pub struct Transport<R: Registers> {
    common: Region<R>,
    notify: Region<R>,
    multiplier: u32,
    device: Option<Region<R>>,
}

impl<R: Registers> Transport<R> {
    /// `bar` returns a mapped BAR and its size.
    pub fn new(
        found: &Capabilities,
        bar: impl Fn(u8) -> Option<(Rc<R>, usize)>,
    ) -> Result<Self, Error> {
        let region = |location: Location, least: u32| {
            let (mapped, size) = bar(location.bar).ok_or(Error("a BAR is missing"))?;
            let end = u64::from(location.offset) + u64::from(location.length);
            if end > size as u64 || location.length < least || location.offset % 4 != 0 {
                return Err(Error("a structure does not fit into its BAR"));
            }
            Ok(Region {
                bar: mapped,
                base: location.offset as usize,
                length: location.length as usize,
            })
        };
        Ok(Transport {
            common: region(found.common, common::LENGTH)?,
            notify: region(found.notify, 2)?,
            multiplier: found.notify_multiplier,
            device: found.device.map(|at| region(at, 1)).transpose()?,
        })
    }

    fn read8(&self, offset: usize) -> u8 {
        self.common.bar.read8(self.common.base + offset)
    }

    fn read16(&self, offset: usize) -> u16 {
        self.common.bar.read16(self.common.base + offset)
    }

    fn read32(&self, offset: usize) -> u32 {
        self.common.bar.read32(self.common.base + offset)
    }

    fn write8(&self, offset: usize, value: u8) {
        self.common.bar.write8(self.common.base + offset, value);
    }

    fn write16(&self, offset: usize, value: u16) {
        self.common.bar.write16(self.common.base + offset, value);
    }

    fn write32(&self, offset: usize, value: u32) {
        self.common.bar.write32(self.common.base + offset, value);
    }

    /// Low half first, as the specification allows for 64-bit fields.
    fn write64(&self, offset: usize, value: u64) {
        self.write32(offset, value as u32);
        self.write32(offset + 4, (value >> 32) as u32);
    }

    fn add_status(&self, bit: u8) {
        let old = self.read8(common::STATUS);
        self.write8(common::STATUS, old | bit);
    }

    /// Resets the device and agrees on features; queues come next.
    pub async fn begin(&self, wanted: u64) -> Result<u64, Error> {
        self.write8(common::STATUS, 0);
        let start = Instant::now();
        while self.read8(common::STATUS) != 0 {
            if start.elapsed() > RESET_LIMIT {
                return Err(Error("the device does not finish its reset"));
            }
            sleep(Duration::from_millis(1)).await;
        }
        self.add_status(status::ACKNOWLEDGE);
        self.add_status(status::DRIVER);
        let mut offered = 0;
        for half in 0..2 {
            self.write32(common::DEVICE_FEATURE_SELECT, half);
            offered |= u64::from(self.read32(common::DEVICE_FEATURE)) << (32 * half);
        }
        if offered & VERSION_1 == 0 {
            return Err(Error("the device only knows the old interface"));
        }
        let agreed = offered & (wanted | VERSION_1);
        for half in 0..2 {
            self.write32(common::DRIVER_FEATURE_SELECT, half);
            self.write32(common::DRIVER_FEATURE, (agreed >> (32 * half)) as u32);
        }
        self.add_status(status::FEATURES_OK);
        if self.read8(common::STATUS) & status::FEATURES_OK == 0 {
            return Err(Error("the device refuses the features"));
        }
        // Changes of the device configuration are not announced to anybody.
        self.write16(common::CONFIG_VECTOR, NO_VECTOR);
        Ok(agreed)
    }

    /// Raises vector `vector` when the device configuration changes.
    pub fn announce_config(&self, vector: u16) -> Result<(), Error> {
        self.write16(common::CONFIG_VECTOR, vector);
        match self.read16(common::CONFIG_VECTOR) == vector {
            true => Ok(()),
            false => Err(Error("the device cannot raise the interrupt")),
        }
    }

    /// Entries queue `number` can have, at most `most`.
    pub fn queue_size(&self, number: u16, most: u16) -> Result<u16, Error> {
        if number >= self.read16(common::QUEUES) {
            return Err(Error("the device has too few queues"));
        }
        self.write16(common::QUEUE_SELECT, number);
        let size = self.read16(common::QUEUE_SIZE).min(most);
        // A split queue has a power of two of entries.
        let size = match size {
            0 | 1 => return Err(Error("a queue of the device is too short")),
            size => 1 << size.ilog2(),
        };
        Ok(size)
    }

    pub fn enable_queue(&self, queue: &Queue, vector: u16) -> Result<(), Error> {
        self.write16(common::QUEUE_SELECT, queue.number());
        self.write16(common::QUEUE_SIZE, queue.size());
        self.write16(common::QUEUE_VECTOR, vector);
        if self.read16(common::QUEUE_VECTOR) != vector {
            return Err(Error("the device cannot raise the interrupt"));
        }
        self.write64(common::QUEUE_DESCRIPTORS, queue.descriptors_address());
        self.write64(common::QUEUE_DRIVER, queue.available_address());
        self.write64(common::QUEUE_DEVICE, queue.used_address());
        self.write16(common::QUEUE_ENABLE, 1);
        Ok(())
    }

    /// Lets the device work.
    pub fn ready(&self) -> Result<(), Error> {
        self.add_status(status::DRIVER_OK);
        match self.is_broken() {
            true => Err(Error("the device does not start")),
            false => Ok(()),
        }
    }

    /// The device has given up and has to be reset.
    pub fn is_broken(&self) -> bool {
        self.read8(common::STATUS) & status::NEEDS_RESET != 0
    }

    /// Stops the device: it forgets the queues and touches no memory.
    pub fn reset(&self) {
        self.write8(common::STATUS, 0);
    }

    /// Tells the device that queue `number` has new buffers.
    pub fn notify(&self, number: u16) {
        self.write16(common::QUEUE_SELECT, number);
        let off = self.read16(common::QUEUE_NOTIFY_OFF);
        let offset = u64::from(off) * u64::from(self.multiplier);
        let at = usize::try_from(offset)
            .ok()
            .and_then(|offset| self.notify.at(offset, 2));
        if let Some(at) = at {
            self.notify.bar.write16(at, number);
        }
    }

    /// A word of the device configuration, 0 beyond its end.
    pub fn config32(&self, offset: usize) -> u32 {
        let found = self.device.as_ref();
        let at = found.and_then(|region| Some((region, region.at(offset, 4)?)));
        at.map_or(0, |(region, at)| region.bar.read32(at))
    }

    /// Writes a word of the device configuration; nothing beyond its end.
    pub fn set_config32(&self, offset: usize, value: u32) {
        let found = self.device.as_ref();
        if let Some((region, at)) = found.and_then(|region| Some((region, region.at(offset, 4)?))) {
            region.bar.write32(at, value);
        }
    }

    /// A byte of the device configuration, 0 beyond its end.
    pub fn config8(&self, offset: usize) -> u8 {
        let found = self.device.as_ref();
        let at = found.and_then(|region| Some((region, region.at(offset, 1)?)));
        at.map_or(0, |(region, at)| region.bar.read8(at))
    }
}
