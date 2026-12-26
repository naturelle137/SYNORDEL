//! Commands of virtio-gpu (virtio 1.2, 5.7). Everything is little-endian.

use alloc::vec::Vec;

pub const GET_DISPLAY_INFO: u32 = 0x0100;
pub const RESOURCE_CREATE_2D: u32 = 0x0101;
pub const RESOURCE_UNREF: u32 = 0x0102;
pub const SET_SCANOUT: u32 = 0x0103;
pub const RESOURCE_FLUSH: u32 = 0x0104;
pub const TRANSFER_TO_HOST_2D: u32 = 0x0105;
pub const RESOURCE_ATTACH_BACKING: u32 = 0x0106;
pub const UPDATE_CURSOR: u32 = 0x0300;
pub const MOVE_CURSOR: u32 = 0x0301;

pub const OK_NODATA: u32 = 0x1100;
pub const OK_DISPLAY_INFO: u32 = 0x1101;

/// Pixel formats: B, G, R, A or unused in memory.
pub const B8G8R8A8: u32 = 1;
pub const B8G8R8X8: u32 = 2;

/// Length of the header of commands and responses.
pub const HEADER: usize = 24;
/// A response to `GET_DISPLAY_INFO`: the header and 16 scan-outs of 24 bytes.
pub const DISPLAY_INFO: usize = HEADER + 16 * 24;

/// Device configuration: pending events, and where to acknowledge them.
pub const EVENTS_READ: usize = 0;
pub const EVENTS_CLEAR: usize = 4;
pub const EVENT_DISPLAY: u32 = 1;

/// Part of a picture in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Area {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

fn command(kind: u32, words: &[u32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(HEADER + words.len() * 4);
    bytes.extend_from_slice(&kind.to_le_bytes());
    bytes.resize(HEADER, 0);
    for word in words {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes
}

pub fn display_info() -> Vec<u8> {
    command(GET_DISPLAY_INFO, &[])
}

pub fn create(resource: u32, format: u32, width: u32, height: u32) -> Vec<u8> {
    command(RESOURCE_CREATE_2D, &[resource, format, width, height])
}

/// One piece of contiguous memory holds the pixels of `resource`.
pub fn attach(resource: u32, address: u64, length: u32) -> Vec<u8> {
    let (low, high) = (address as u32, (address >> 32) as u32);
    command(
        RESOURCE_ATTACH_BACKING,
        &[resource, 1, low, high, length, 0],
    )
}

pub fn unref(resource: u32) -> Vec<u8> {
    command(RESOURCE_UNREF, &[resource, 0])
}

pub fn set_scanout(resource: u32, area: Area) -> Vec<u8> {
    command(
        SET_SCANOUT,
        &[area.x, area.y, area.width, area.height, 0, resource],
    )
}

/// `row` is the width of the resource.
pub fn transfer(resource: u32, area: Area, row: u32) -> Vec<u8> {
    let offset = (u64::from(area.y) * u64::from(row) + u64::from(area.x)) * 4;
    command(
        TRANSFER_TO_HOST_2D,
        &[
            area.x,
            area.y,
            area.width,
            area.height,
            offset as u32,
            (offset >> 32) as u32,
            resource,
            0,
        ],
    )
}

pub fn flush(resource: u32, area: Area) -> Vec<u8> {
    command(
        RESOURCE_FLUSH,
        &[area.x, area.y, area.width, area.height, resource, 0],
    )
}

/// `UPDATE_CURSOR` or `MOVE_CURSOR`; resource 0 hides the pointer.
pub fn cursor(kind: u32, x: u32, y: u32, resource: u32, hot: (u32, u32)) -> Vec<u8> {
    command(kind, &[0, x, y, 0, resource, hot.0, hot.1, 0])
}

/// The kind of a response.
pub fn kind(response: &[u8]) -> Option<u32> {
    word(response, 0)
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    let bytes = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// Size the host wants for the first scan-out, `None` if it has none.
pub fn preferred_size(response: &[u8]) -> Option<(u32, u32)> {
    if kind(response) != Some(OK_DISPLAY_INFO) {
        return None;
    }
    let width = word(response, HEADER + 8)?;
    let height = word(response, HEADER + 12)?;
    let enabled = word(response, HEADER + 16)?;
    (enabled != 0 && width > 0 && height > 0).then_some((width, height))
}
