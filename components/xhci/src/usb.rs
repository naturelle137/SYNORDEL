//! Descriptors of USB devices (USB 2.0, chapter 9). They come from the
//! device, so every length is checked.

use alloc::vec::Vec;

pub mod request {
    pub const CLEAR_FEATURE: u8 = 1;
    pub const GET_DESCRIPTOR: u8 = 6;
    pub const SET_CONFIGURATION: u8 = 9;
    /// Requests of the class HID
    pub const GET_REPORT: u8 = 0x01;
    pub const SET_REPORT: u8 = 0x09;
    pub const SET_IDLE: u8 = 0x0A;
    pub const SET_PROTOCOL: u8 = 0x0B;
}

pub mod descriptor {
    pub const DEVICE: u8 = 1;
    pub const CONFIGURATION: u8 = 2;
    pub const INTERFACE: u8 = 4;
    pub const ENDPOINT: u8 = 5;
    pub const HID: u8 = 0x21;
    pub const REPORT: u8 = 0x22;
}

pub const CLASS_HID: u8 = 3;
pub const CLASS_HUB: u8 = 9;

/// The eight bytes that begin a control transfer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Setup {
    pub kind: u8,
    pub request: u8,
    pub value: u16,
    pub index: u16,
    pub length: u16,
}

impl Setup {
    const IN: u8 = 0x80;
    const CLASS: u8 = 0x20;
    const INTERFACE: u8 = 1;
    const ENDPOINT: u8 = 2;

    pub fn is_in(&self) -> bool {
        self.kind & Self::IN != 0
    }

    pub fn words(&self) -> [u32; 2] {
        [
            u32::from(self.kind) | u32::from(self.request) << 8 | u32::from(self.value) << 16,
            u32::from(self.index) | u32::from(self.length) << 16,
        ]
    }

    pub fn descriptor(kind: u8, length: u16) -> Setup {
        Setup {
            kind: Self::IN,
            request: request::GET_DESCRIPTOR,
            value: u16::from(kind) << 8,
            index: 0,
            length,
        }
    }

    pub fn report_descriptor(interface: u8, length: u16) -> Setup {
        Setup {
            kind: Self::IN | Self::INTERFACE,
            request: request::GET_DESCRIPTOR,
            value: u16::from(descriptor::REPORT) << 8,
            index: interface.into(),
            length,
        }
    }

    pub fn configuration(value: u8) -> Setup {
        Setup {
            kind: 0,
            request: request::SET_CONFIGURATION,
            value: value.into(),
            index: 0,
            length: 0,
        }
    }

    fn class(interface: u8, request: u8, value: u16, length: u16) -> Setup {
        Setup {
            kind: Self::CLASS | Self::INTERFACE,
            request,
            value,
            index: interface.into(),
            length,
        }
    }

    /// Reports only when something has changed.
    pub fn idle(interface: u8) -> Setup {
        Self::class(interface, request::SET_IDLE, 0, 0)
    }

    /// 0: boot protocol, 1: reports as described.
    pub fn protocol(interface: u8, protocol: u16) -> Setup {
        Self::class(interface, request::SET_PROTOCOL, protocol, 0)
    }

    pub fn output_report(interface: u8, id: u8, length: u16) -> Setup {
        const OUTPUT: u16 = 2;
        let value = OUTPUT << 8 | u16::from(id);
        Self::class(interface, request::SET_REPORT, value, length)
    }

    /// The report without a number as it is now.
    pub fn input_report(interface: u8, length: u16) -> Setup {
        const INPUT: u16 = 1;
        let mut setup = Self::class(interface, request::GET_REPORT, INPUT << 8, length);
        setup.kind |= Self::IN;
        setup
    }

    /// Ends the halt of an endpoint.
    pub fn clear_halt(endpoint: u8) -> Setup {
        Setup {
            kind: Self::ENDPOINT,
            request: request::CLEAR_FEATURE,
            value: 0,
            index: endpoint.into(),
            length: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Device {
    pub class: u8,
    pub vendor: u16,
    pub product: u16,
}

impl Device {
    pub fn parse(data: &[u8]) -> Option<Device> {
        let word = |at: usize| Some(u16::from_le_bytes([*data.get(at)?, *data.get(at + 1)?]));
        (*data.get(1)? == descriptor::DEVICE).then_some(Device {
            class: *data.get(4)?,
            vendor: word(8)?,
            product: word(10)?,
        })
    }
}

/// Interface of an input device with its endpoint for reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub number: u8,
    /// Supports the boot protocol.
    pub boot: bool,
    /// 1 keyboard, 2 mouse; only for the boot protocol.
    pub protocol: u8,
    /// Length of the report descriptor.
    pub report_descriptor: u16,
    /// Number and direction, 0x81 to 0x8F.
    pub endpoint: u8,
    pub max_packet: u16,
    pub interval: u8,
}

/// What of a configuration matters here.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Configuration {
    pub value: u8,
    pub interfaces: Vec<Interface>,
}

impl Configuration {
    /// More interfaces than this are left alone.
    const INTERFACES: usize = 8;

    /// Total length, from the first bytes.
    pub fn length(data: &[u8]) -> Option<u16> {
        let length = u16::from_le_bytes([*data.get(2)?, *data.get(3)?]);
        (*data.get(1)? == descriptor::CONFIGURATION && length >= 9).then_some(length)
    }

    pub fn parse(data: &[u8]) -> Option<Configuration> {
        let mut result = Configuration {
            value: *data.get(5)?,
            interfaces: Vec::new(),
        };
        /// Interface whose descriptors are being read.
        #[derive(Clone, Copy)]
        struct Open {
            number: u8,
            boot: bool,
            protocol: u8,
            report_descriptor: Option<u16>,
        }
        let mut open: Option<Open> = None;
        let mut rest = data;
        while let [length, kind, ..] = *rest {
            let Some((item, after)) = rest.split_at_checked(usize::from(length)) else {
                break;
            };
            if length < 2 {
                break;
            }
            rest = after;
            match (kind, item) {
                (descriptor::INTERFACE, [_, _, number, setting, _, class, sub, protocol, ..]) => {
                    open = (*class == CLASS_HID && *setting == 0).then_some(Open {
                        number: *number,
                        boot: *sub == 1,
                        protocol: *protocol,
                        report_descriptor: None,
                    });
                }
                (descriptor::HID, [_, _, _, _, _, _, descriptor::REPORT, low, high, ..]) => {
                    if let Some(open) = &mut open {
                        open.report_descriptor = Some(u16::from_le_bytes([*low, *high]));
                    }
                }
                (descriptor::ENDPOINT, [_, _, address, attributes, low, high, interval, ..]) => {
                    const INTERRUPT: u8 = 3;
                    let is_input = address & 0x80 != 0 && address & 0xF != 0;
                    let Some(interface) = open else { continue };
                    let Some(report_descriptor) = interface.report_descriptor else {
                        continue;
                    };
                    let max_packet = u16::from_le_bytes([*low, *high]) & 0x7FF;
                    if attributes & 3 != INTERRUPT || !is_input || max_packet == 0 {
                        continue;
                    }
                    let taken = |other: &Interface| other.endpoint == *address;
                    if result.interfaces.len() < Self::INTERFACES
                        && !result.interfaces.iter().any(taken)
                    {
                        result.interfaces.push(Interface {
                            number: interface.number,
                            boot: interface.boot,
                            protocol: interface.protocol,
                            report_descriptor,
                            endpoint: *address,
                            max_packet,
                            interval: *interval,
                        });
                    }
                    // The first one carries the reports.
                    open = None;
                }
                _ => {}
            }
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Keyboard with a second interface for a mouse.
    const COMBINED: [u8; 59] = [
        9, 2, 59, 0, 2, 1, 0, 0xa0, 50, // configuration 1
        9, 4, 0, 0, 1, 3, 1, 1, 0, // boot keyboard
        9, 0x21, 0x11, 1, 0, 1, 0x22, 63, 0, //
        7, 5, 0x81, 3, 8, 0, 10, //
        9, 4, 1, 0, 1, 3, 0, 0, 0, // other input
        9, 0x21, 0x11, 1, 0, 1, 0x22, 0x2c, 1, //
        7, 5, 0x82, 3, 16, 0, 4,
    ];

    #[test]
    fn configuration() {
        assert_eq!(Configuration::length(&COMBINED[..9]), Some(59));
        let configuration = Configuration::parse(&COMBINED).unwrap();
        assert_eq!(configuration.value, 1);
        assert_eq!(
            configuration.interfaces,
            [
                Interface {
                    number: 0,
                    boot: true,
                    protocol: 1,
                    report_descriptor: 63,
                    endpoint: 0x81,
                    max_packet: 8,
                    interval: 10,
                },
                Interface {
                    number: 1,
                    boot: false,
                    protocol: 0,
                    report_descriptor: 300,
                    endpoint: 0x82,
                    max_packet: 16,
                    interval: 4,
                },
            ]
        );
    }

    #[test]
    fn damaged_configurations_do_no_harm() {
        for length in 0..COMBINED.len() {
            Configuration::parse(&COMBINED[..length]);
            for value in [0, 1, 2, 0x7f, 0xff] {
                let mut data = COMBINED;
                data[length] = value;
                Configuration::parse(&data);
            }
        }
    }

    #[test]
    fn setup_packets() {
        let setup = Setup::descriptor(descriptor::DEVICE, 18);
        assert_eq!(setup.words(), [0x0100_0680, 0x0012_0000]);
        assert!(setup.is_in());
        assert_eq!(
            Setup::input_report(1, 8).words(),
            [0x0100_01A1, 0x0008_0001]
        );
        assert_eq!(
            Setup::output_report(1, 2, 3).words(),
            [0x0202_0921, 0x0003_0001]
        );
    }
}
