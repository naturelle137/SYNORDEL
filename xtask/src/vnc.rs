//! Just enough of the remote framebuffer protocol (RFC 6143) to tell the
//! machine that its window has another size, as a viewer would: QEMU has no
//! command of its own for that.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};

/// Pseudo-encoding of a viewer that may change the size of the desktop.
const EXTENDED_DESKTOP_SIZE: i32 = -308;
const SET_ENCODINGS: u8 = 2;
const SET_DESKTOP_SIZE: u8 = 251;

/// A viewer that stays connected, so that QEMU keeps the size it asked for.
pub struct Viewer {
    stream: UnixStream,
}

fn read<const N: usize>(stream: &mut UnixStream) -> Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes).context("QEMU closed VNC")?;
    Ok(bytes)
}

impl Viewer {
    pub fn connect(socket: &Path) -> Result<Viewer> {
        let mut stream = UnixStream::connect(socket).context("cannot connect to VNC")?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        let version = read::<12>(&mut stream)?;
        stream.write_all(&version)?;
        let [count] = read(&mut stream)?;
        let mut types = vec![0; count.into()];
        stream.read_exact(&mut types)?;
        ensure!(types.contains(&1), "VNC asks for a password");
        stream.write_all(&[1])?;
        ensure!(read::<4>(&mut stream)? == [0; 4], "VNC refuses");
        // Shared with other viewers.
        stream.write_all(&[1])?;
        // Width, height and pixel format, then the name.
        read::<20>(&mut stream)?;
        let length = u32::from_be_bytes(read(&mut stream)?);
        ensure!(length < 4096, "VNC sends a huge name");
        stream.read_exact(&mut vec![0; length as usize])?;
        let mut encodings = vec![SET_ENCODINGS, 0, 0, 1];
        encodings.extend(EXTENDED_DESKTOP_SIZE.to_be_bytes());
        stream.write_all(&encodings)?;
        Ok(Viewer { stream })
    }

    /// Asks for one screen of this size.
    pub fn resize(&mut self, width: u16, height: u16) -> Result<()> {
        let mut message = vec![SET_DESKTOP_SIZE, 0];
        message.extend(width.to_be_bytes());
        message.extend(height.to_be_bytes());
        message.extend([1, 0]);
        // The screen: number, position, size, flags.
        message.extend([0; 8]);
        message.extend(width.to_be_bytes());
        message.extend(height.to_be_bytes());
        message.extend([0; 4]);
        self.stream.write_all(&message).context("QEMU closed VNC")
    }
}
