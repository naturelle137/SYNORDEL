//! The other end of the network cable of a scripted machine: a thread that
//! runs `synordel-netpeer` behind QEMU's `-netdev stream`. Nothing reaches a
//! real network.

use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result};
use synordel_netpeer::Peer;

/// How often the peer looks at its timers when nothing arrives.
const TICK: Duration = Duration::from_millis(5);
/// Longer than any frame: what announces more is no frame.
const LARGEST: usize = 64 << 10;

pub struct Cable {
    socket: PathBuf,
    peer: Arc<Mutex<Peer>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn locked(peer: &Mutex<Peer>) -> MutexGuard<'_, Peer> {
    peer.lock().expect("the peer has not panicked")
}

impl Cable {
    /// Listens on `socket`, where the machine connects each time it starts.
    pub fn new(socket: &Path, peer: Peer) -> Result<Cable> {
        if socket.exists() {
            fs::remove_file(socket)?;
        }
        let listener = UnixListener::bind(socket)
            .with_context(|| format!("cannot listen on {}", socket.display()))?;
        listener.set_nonblocking(true)?;
        let peer = Arc::new(Mutex::new(peer));
        let stop = Arc::new(AtomicBool::new(false));
        let (served, stopped) = (peer.clone(), stop.clone());
        let thread = thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                match listener.accept() {
                    // Ends with the machine; the next one connects anew.
                    Ok((stream, _)) => {
                        let _ = serve(stream, &served, &stopped);
                    }
                    Err(_) => thread::sleep(TICK),
                }
            }
        });
        Ok(Cable {
            socket: socket.to_owned(),
            peer,
            stop,
            thread: Some(thread),
        })
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Frames the machine has sent so far.
    pub fn frames(&self) -> u64 {
        locked(&self.peer).frames
    }
}

impl Drop for Cable {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// QEMU sends each frame behind its length, four bytes, high first.
fn serve(mut stream: UnixStream, peer: &Mutex<Peer>, stop: &AtomicBool) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(TICK))?;
    stream.set_write_timeout(Some(Duration::from_secs(1)))?;
    let mut arrived = Vec::new();
    let mut buffer = [0; 4096];
    while !stop.load(Ordering::Relaxed) {
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(length) => arrived.extend_from_slice(&buffer[..length]),
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(error) => return Err(error),
        }
        let answers = {
            let mut peer = locked(peer);
            while let Some(length) = arrived.first_chunk::<4>() {
                let length = u32::from_be_bytes(*length) as usize;
                if length > LARGEST {
                    return Err(ErrorKind::InvalidData.into());
                }
                let Some(frame) = arrived.get(4..4 + length) else {
                    break;
                };
                peer.receive(frame);
                arrived.drain(..4 + length);
            }
            peer.poll()
        };
        for frame in answers {
            stream.write_all(&(frame.len() as u32).to_be_bytes())?;
            stream.write_all(&frame)?;
        }
    }
    Ok(())
}
