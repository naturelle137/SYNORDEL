//! Start of `init`, the one component that is started by the kernel.

use alloc::string::String;
use core::mem::{offset_of, size_of};

use synordel_sys::abi::boot::{BOOT_MAGIC, Framebuffer, InitMessage, init_handle};
use synordel_sys::{Authority, Handle, Memory, Message};

use crate::startup::Environment;

/// What the kernel hands to `init`:
///
/// ```ignore
/// #[synordel_rt::main]
/// async fn main(boot: Boot) { … }
/// ```
#[derive(Debug)]
pub struct Boot {
    /// Number of the running system generation.
    pub generation: u32,
    pub framebuffer: Framebuffer,
    /// `None` on a machine without a display.
    pub framebuffer_memory: Option<Memory>,
    pub acpi_rsdp: u64,
    pub pcie_ecam_base: u64,
    pub pcie_first_bus: u32,
    pub pcie_last_bus: u32,
    pub command_line: String,
    /// All bits; `init` restricts it for each component.
    pub authority: Authority,
    /// Read/execute memory with the system bundle, see [`crate::bundle`].
    pub bundle: Memory,
}

impl Boot {
    /// Value of `name=value` on the command line, empty for a bare `name`.
    pub fn option(&self, name: &str) -> Option<&str> {
        self.command_line.split_whitespace().find_map(|word| {
            let (key, value) = word.split_once('=').unwrap_or((word, ""));
            (key == name).then_some(value)
        })
    }
}

impl Environment for Boot {
    fn from_message(message: Message) -> Result<Self, &'static str> {
        let bytes: &[u8; size_of::<InitMessage>()] = message
            .bytes
            .as_slice()
            .try_into()
            .map_err(|_| "the init message has the wrong size")?;
        // SAFETY: the size matches, every bit pattern is valid for the plain
        // integers in `InitMessage`, and the read does not need alignment.
        let init: InitMessage = unsafe { bytes.as_ptr().cast::<InitMessage>().read_unaligned() };
        if init.magic != BOOT_MAGIC {
            return Err("the init message has a wrong magic number");
        }
        let mut handles = message.handles.into_iter().enumerate();
        let mut take = |index| {
            let (_, handle) = handles.find(|(at, _)| *at == index)?;
            handle.is_valid().then_some(handle)
        };
        let authority = take(init_handle::AUTHORITY).ok_or("the authority is missing")?;
        // Now the reason of a failure can be reported.
        if let Ok(log) = authority.duplicate_handle(synordel_sys::Rights::SAME) {
            crate::log::set_authority(log.into());
        }
        let bundle = take(init_handle::BUNDLE).ok_or("the bundle is missing")?;
        let framebuffer = take(init_handle::FRAMEBUFFER);
        let command_line = init
            .command_line
            .get(..init.command_line_len as usize)
            .ok_or("the command line is too long")?;
        Ok(Boot {
            generation: init.generation,
            framebuffer: init.framebuffer,
            framebuffer_memory: framebuffer.map(Handle::into),
            acpi_rsdp: init.acpi_rsdp,
            pcie_ecam_base: init.pcie_ecam_base,
            pcie_first_bus: init.pcie_first_bus,
            pcie_last_bus: init.pcie_last_bus,
            command_line: String::from_utf8_lossy(command_line).into_owned(),
            authority: authority.into(),
            bundle: bundle.into(),
        })
    }
}

const _: () = assert!(offset_of!(InitMessage, command_line) + 256 == size_of::<InitMessage>());

#[cfg(test)]
mod tests {
    use alloc::vec;
    use alloc::vec::Vec;

    use synordel_sys::raw::host::create_authority;

    use super::*;

    fn message(handles: Vec<Handle>) -> Message {
        let mut bytes = vec![0; size_of::<InitMessage>()];
        bytes[..8].copy_from_slice(&BOOT_MAGIC.to_le_bytes());
        let text = b"quiet demo=notes";
        let at = offset_of!(InitMessage, command_line);
        bytes[at..at + text.len()].copy_from_slice(text);
        bytes[offset_of!(InitMessage, command_line_len)] = text.len() as u8;
        bytes[offset_of!(InitMessage, generation)] = 4;
        Message { bytes, handles }
    }

    #[test]
    fn boot_message_is_read() {
        let authority = Handle::from_raw(create_authority(u32::MAX));
        let bundle = Memory::create(1).unwrap().into();
        let boot = Boot::from_message(message(vec![authority, bundle])).unwrap();
        assert_eq!(boot.generation, 4);
        assert_eq!(boot.option("demo"), Some("notes"));
        assert_eq!(boot.option("quiet"), Some(""));
        assert_eq!(boot.option("other"), None);
        assert!(boot.framebuffer_memory.is_none());
    }

    #[test]
    fn incomplete_messages_are_refused() {
        assert!(Boot::from_message(message(Vec::new())).is_err());
        let mut short = message(Vec::new());
        short.bytes.pop();
        assert!(Boot::from_message(short).is_err());
    }
}
