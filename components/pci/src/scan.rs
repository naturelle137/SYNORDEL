//! Finds all functions: the root bus and, through the bus numbers that the
//! firmware has given them, everything behind bridges.

use alloc::collections::BTreeSet;
use alloc::vec::Vec;

use synordel_contracts::pci::{PciAddress, PciInfo};

use crate::machine::Machine;
use crate::registers::*;

const HEADER_BRIDGE: u8 = 1;
const HEADER_MULTIPLE: u8 = 1 << 7;

/// A function that exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub info: PciInfo,
    /// Has the ordinary header with six BARs, so a driver can use it.
    pub usable: bool,
}

pub fn scan(machine: &dyn Machine) -> Vec<Found> {
    let mut found = Vec::new();
    let mut known = BTreeSet::from([machine.buses().0]);
    let mut pending = Vec::from([machine.buses().0]);
    while let Some(bus) = pending.pop() {
        for device in 0..32 {
            let functions = |function| PciAddress {
                bus,
                device,
                function,
            };
            let Some(first) = read_function(machine, functions(0)) else {
                continue;
            };
            let header = machine.read(first.info.address, HEADER_TYPE, 1) as u8;
            let count = if header & HEADER_MULTIPLE != 0 { 8 } else { 1 };
            let others = (1..count).filter_map(|f| read_function(machine, functions(f)));
            for function in core::iter::once(first).chain(others) {
                let address = function.info.address;
                let header = machine.read(address, HEADER_TYPE, 1) as u8 & !HEADER_MULTIPLE;
                if header == HEADER_BRIDGE {
                    let behind = machine.read(address, SECONDARY_BUS, 1) as u8;
                    // 0: not set up. Known: wrong numbers must not lead into
                    // an endless loop.
                    if behind != 0 && known.insert(behind) {
                        pending.push(behind);
                    }
                }
                found.push(function);
            }
        }
    }
    found.sort_by_key(|function| {
        let address = function.info.address;
        (address.bus, address.device, address.function)
    });
    found
}

fn read_function(machine: &dyn Machine, address: PciAddress) -> Option<Found> {
    let identity = machine.read(address, VENDOR, 4);
    let vendor = identity as u16;
    if vendor == 0xffff || vendor == 0 {
        return None;
    }
    let [_, interface, subclass, class] = machine.read(address, CLASS, 4).to_le_bytes();
    let header = machine.read(address, HEADER_TYPE, 1) as u8 & !HEADER_MULTIPLE;
    Some(Found {
        info: PciInfo {
            address,
            vendor,
            device: (identity >> 16) as u16,
            class,
            subclass,
            interface,
        },
        usable: header == 0 && class != class::BRIDGE,
    })
}
