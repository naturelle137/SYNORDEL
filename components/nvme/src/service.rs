//! `contracts/block.sidl` for one client.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use core::cell::{Cell, RefCell};

use synordel_contracts::block::block::{self, AllocateBufferResult, BlockError, Info};

use crate::buffers::Buffer;
use crate::controller::{CommandError, Controller};

/// Transfer memory of one client.
const MAX_CLIENT: u64 = 16 << 20;

pub struct Service {
    controller: Rc<Controller>,
    buffers: RefCell<BTreeMap<u32, (Rc<Buffer>, u64)>>,
    next: Cell<u32>,
}

impl Service {
    pub fn new(controller: &Rc<Controller>) -> Service {
        Service {
            controller: controller.clone(),
            buffers: RefCell::default(),
            next: Cell::new(1),
        }
    }

    async fn transfer(
        &self,
        write: bool,
        (buffer, offset): (u32, u64),
        lba: u64,
        blocks: u32,
    ) -> Result<(), BlockError> {
        // Holds the buffer until the device is done with it.
        let buffer = self.buffers.borrow().get(&buffer).map(|b| b.0.clone());
        let buffer = buffer.ok_or(BlockError::BadBuffer)?;
        let info = self.controller.info();
        let end = lba.checked_add(blocks.into());
        if end.is_none_or(|end| end > info.blocks) {
            return Err(BlockError::OutOfRange);
        }
        let length = u64::from(blocks) * u64::from(info.block_size);
        let data = buffer.range(offset, length)?;
        if length > info.max_transfer.into() {
            return Err(BlockError::BadBuffer);
        }
        if blocks == 0 {
            return Ok(());
        }
        let transfer = self.controller.transfer(write, lba, blocks, data);
        transfer.await.map_err(convert)
    }
}

fn convert(error: CommandError) -> BlockError {
    match error {
        CommandError::Device(status) if status.is_out_of_range() => BlockError::OutOfRange,
        CommandError::Device(status) if status.is_not_ready() => BlockError::NotReady,
        CommandError::Device(_) | CommandError::NoAnswer => BlockError::Device,
    }
}

impl block::Server for Service {
    async fn info(&self, _: &block::Context) -> Info {
        self.controller.info()
    }

    async fn allocate_buffer(
        &self,
        _: &block::Context,
        size: u64,
    ) -> Result<AllocateBufferResult, BlockError> {
        let used: u64 = self.buffers.borrow().values().map(|b| b.1).sum();
        if size > MAX_CLIENT.saturating_sub(used) {
            return Err(BlockError::BadBuffer);
        }
        let (own, buffer) = self.controller.pool.lend(size).await?;
        let mut buffers = self.buffers.borrow_mut();
        let mut id = self.next.get();
        while buffers.contains_key(&id) {
            id = id.wrapping_add(1);
        }
        self.next.set(id.wrapping_add(1));
        buffers.insert(id, (Rc::new(own), size));
        Ok(AllocateBufferResult { id, buffer })
    }

    async fn release_buffer(&self, _: &block::Context, id: u32) -> Result<(), BlockError> {
        let released = self.buffers.borrow_mut().remove(&id);
        released.map(drop).ok_or(BlockError::BadBuffer)
    }

    async fn read(
        &self,
        _: &block::Context,
        buffer: u32,
        offset: u64,
        lba: u64,
        blocks: u32,
    ) -> Result<(), BlockError> {
        self.transfer(false, (buffer, offset), lba, blocks).await
    }

    async fn write(
        &self,
        _: &block::Context,
        buffer: u32,
        offset: u64,
        lba: u64,
        blocks: u32,
    ) -> Result<(), BlockError> {
        self.transfer(true, (buffer, offset), lba, blocks).await
    }

    async fn flush(&self, _: &block::Context) -> Result<(), BlockError> {
        self.controller.flush().await.map_err(convert)
    }
}
