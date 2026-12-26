//! A headless machine under control: serial output, input, pictures.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};

use crate::clock::Clock;
use crate::image::{self, DataOptions};
use crate::peer::Cable;
use crate::qemu::{Accel, Display, Machine, Network, Running, Sound, Video};
use crate::qmp::Qmp;
use crate::vnc::Viewer;
use crate::{compile, paths, qemu};

const POLL: Duration = Duration::from_millis(10);

/// Nobody types into these machines, scripts do. A guest that is late sees the
/// release of a key late and would repeat it ("erstelleee"), so keys repeat
/// only when they are held for longer than this, see the step `hold`.
const REPEAT_FLOOR: &str = "key-repeat-floor=10000";

/// The command line of a machine that a script controls.
fn scripted(command_line: &str) -> String {
    let mut words: Vec<&str> = command_line.split_whitespace().collect();
    // An image that was taken from a session has the word already.
    if !words
        .iter()
        .any(|word| word.starts_with("key-repeat-floor="))
    {
        words.push(REPEAT_FLOOR);
    }
    words.join(" ")
}

/// First line of the loader.
pub const LOADER: &str = "loader: Synordel loader";

/// On an overloaded host OVMF has ended in an endless loop when it had to use
/// an NVMe disk (a failed assertion after freeing memory twice), and it can
/// need many seconds where one is normal. After this time it never gets
/// anywhere, and only a restart helps. Not seen since the system disk is a
/// virtio disk, see `Machine::command`.
pub const FIRMWARE_LIMIT: Duration = Duration::from_secs(60);
pub const FIRMWARE_ATTEMPTS: u32 = 4;

pub struct Options {
    /// Name of the working directory, also for messages.
    pub name: String,
    pub image: PathBuf,
    /// Replaces the command line of the image.
    pub command_line: Option<String>,
    /// Data disk to use; `None` creates an empty one for this session.
    pub data: Option<PathBuf>,
    /// See `Machine::system_log`.
    pub system_log: Option<PathBuf>,
    /// See `Machine::data_log`.
    pub data_log: Option<PathBuf>,
    pub without_data: bool,
    /// See `Machine::unreadable`.
    pub unreadable: Vec<u64>,
    /// Further empty NVMe disks: MiB and properties of the device.
    pub disks: Vec<(u64, String)>,
    pub accel: Option<Accel>,
    pub size: (u32, u32),
    pub cpus: u32,
    pub memory_mib: u32,
    /// Further devices, see `Machine::devices`.
    pub devices: Vec<String>,
    /// A machine without a sound device; otherwise what it plays is recorded.
    pub without_sound: bool,
    pub video: Video,
    /// A network adapter wired to a simulated network whose clock is ahead by
    /// this many seconds; `None`: no adapter.
    pub network: Option<i64>,
    /// See `Machine::share`.
    pub share: Option<PathBuf>,
}

impl Options {
    pub fn new(name: &str, image: &Path) -> Self {
        Options {
            name: name.to_owned(),
            image: image.to_owned(),
            command_line: None,
            data: None,
            system_log: None,
            data_log: None,
            without_data: false,
            unreadable: Vec::new(),
            disks: Vec::new(),
            accel: None,
            size: (1280, 800),
            cpus: 4,
            memory_mib: 2048,
            devices: Vec::new(),
            without_sound: false,
            video: Video::Virtio,
            network: None,
            share: None,
        }
    }
}

pub struct Session {
    // Ends the machine first, then its files go.
    running: Running,
    clock: Clock,
    qmp: Option<Qmp>,
    viewer: Option<Viewer>,
    log: Log,
    started: Instant,
    /// When the loader took over from the firmware.
    pub loader_time: Duration,
    cable: Option<Cable>,
    _directory: Workspace,
    machine: Machine,
}

/// Working directory that is removed with the session.
struct Workspace(PathBuf);

impl Drop for Workspace {
    fn drop(&mut self) {
        // Nothing depends on success; the directory is below `target`.
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Directories of processes that were killed. `<name>-<number>-<process>`
fn remove_leftovers(machines: &Path) {
    let Ok(entries) = fs::read_dir(machines) else {
        return;
    };
    for path in entries.filter_map(|entry| Some(entry.ok()?.path())) {
        let process = path
            .file_name()
            .and_then(|name| name.to_str()?.rsplit_once('-')?.1.parse::<u32>().ok());
        if process.is_some_and(|id| !Path::new(&format!("/proc/{id}")).exists()) {
            // Another start may be doing the same.
            let _ = fs::remove_dir_all(&path);
        }
    }
}

impl Session {
    /// Starts a machine and waits for the loader, so that limits and pauses
    /// of the caller count only what belongs to Synordel.
    pub fn start(options: &Options) -> Result<Self> {
        let machines = paths::output().join("machines");
        remove_leftovers(&machines);
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let number = NUMBER.fetch_add(1, Ordering::Relaxed);
        let process = std::process::id();
        let directory = machines.join(format!("{}-{number}-{process}", options.name));
        if directory.exists() {
            fs::remove_dir_all(&directory)?;
        }
        fs::create_dir_all(&directory)?;
        let workspace = Workspace(directory.clone());
        let system = directory.join("system.img");
        fs::copy(&options.image, &system)
            .with_context(|| format!("cannot copy {}", options.image.display()))?;
        let command_line = match &options.command_line {
            Some(command_line) => command_line.clone(),
            None => image::command_line(&system)?,
        };
        image::set_command_line(&system, &scripted(&command_line))?;
        let data = match &options.data {
            Some(path) => path.clone(),
            None => directory.join("data.img"),
        };
        if !options.without_data && !data.exists() {
            image::create_data(&DataOptions {
                path: data.clone(),
                size: 16,
            })?;
        }
        let mut disks = Vec::new();
        for (index, (size, properties)) in options.disks.iter().enumerate() {
            let path = directory.join(format!("disk{index}.img"));
            File::create(&path)?.set_len(size << 20)?;
            disks.push((path, properties.clone()));
        }
        let sound = match options.without_sound {
            true => Sound::Absent,
            false => Sound::Recorded(directory.join("sound.wav")),
        };
        let cable = options
            .network
            .map(|ahead| {
                let mut peer = synordel_netpeer::Peer::new();
                peer.time_offset = ahead;
                Cable::new(&directory.join("net.sock"), peer)
            })
            .transpose()?;
        let machine = Machine {
            network: cable
                .as_ref()
                .map(|cable| Network::Peer(cable.socket().to_owned())),
            sound,
            flushes: false,
            directory,
            system,
            data: (!options.without_data).then_some(data),
            system_log: options.system_log.clone(),
            data_log: options.data_log.clone(),
            unreadable: options.unreadable.clone(),
            disks,
            accel: options.accel.unwrap_or_else(Accel::detect),
            cpus: options.cpus,
            memory_mib: options.memory_mib,
            size: options.size,
            video: options.video,
            display: Display::None,
            terminal: false,
            exit_on_reset: true,
            devices: options.devices.clone(),
            share: options.share.clone(),
        };
        let running = machine.start()?;
        let mut session = Session {
            clock: Clock::new(running.id()),
            running,
            qmp: None,
            viewer: None,
            log: Log::new(machine.serial_log()),
            started: Instant::now(),
            loader_time: Duration::ZERO,
            cable,
            _directory: workspace,
            machine,
        };
        session.wait_loader()?;
        Ok(session)
    }

    /// Waits for the loader; a firmware that hangs gets another chance.
    fn wait_loader(&mut self) -> Result<()> {
        let limit = FIRMWARE_LIMIT * patience(self.machine.accel);
        for attempt in 1.. {
            match self.wait_line(LOADER, limit) {
                Ok(time) => {
                    self.loader_time = time;
                    break;
                }
                Err(_) if attempt < FIRMWARE_ATTEMPTS && self.running.exited()?.is_none() => {
                    eprintln!("note: the firmware hangs, starting the machine again");
                    self.running.stop();
                    self.switch_on()?;
                }
                Err(error) => return Err(error).context("the firmware did not start the loader"),
            }
        }
        Ok(())
    }

    fn switch_on(&mut self) -> Result<()> {
        self.running = self.machine.start()?;
        self.qmp = None;
        self.viewer = None;
        self.log = Log::new(self.machine.serial_log());
        self.started = Instant::now();
        self.clock = Clock::new(self.running.id());
        Ok(())
    }

    /// Switches the machine on again after it has ended, with the same disks.
    /// The log begins anew.
    pub fn again(&mut self) -> Result<()> {
        self.switch_on()?;
        self.wait_loader()
    }

    /// Frames the machine has sent into the simulated network.
    pub fn frames(&self) -> Result<u64> {
        let cable = self.cable.as_ref();
        Ok(cable.context("the machine has no `#! network`")?.frames())
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// Lets time pass for the machine, see [`Clock`].
    pub fn pause(&mut self, time: Duration) {
        let end = self.clock.now() + time;
        loop {
            let left = end.saturating_sub(self.clock.now());
            if left.is_zero() {
                return;
            }
            thread::sleep(left.min(Duration::from_millis(50)));
        }
    }

    /// Time of the machine since it was switched on.
    pub fn now(&mut self) -> Duration {
        self.clock.now()
    }

    /// Samples of both channels that have been played since the machine was
    /// switched on. Empty without a device.
    pub fn recording(&self) -> Result<Vec<i16>> {
        /// Header of the file, whose sizes are written only at the end.
        const HEADER: usize = 44;
        let Sound::Recorded(path) = &self.machine.sound else {
            return Ok(Vec::new());
        };
        // QEMU creates it a moment after its start.
        let data = fs::read(path).unwrap_or_default();
        let (samples, _) = data.get(HEADER..).unwrap_or_default().as_chunks::<2>();
        Ok(samples.iter().map(|s| i16::from_le_bytes(*s)).collect())
    }

    /// Keeps the recording, which would go with the working directory.
    pub fn keep_recording(&self, path: &Path) -> Result<()> {
        if let Sound::Recorded(recorded) = &self.machine.sound
            && recorded.exists()
        {
            fs::copy(recorded, path)?;
        }
        Ok(())
    }

    /// Disk the machine was started from, with all changes made so far.
    pub fn system_image(&self) -> &Path {
        &self.machine.system
    }

    /// Everything the serial port has sent, without terminal control codes.
    pub fn log(&mut self) -> Result<&str> {
        self.log.update()?;
        Ok(&self.log.text)
    }

    /// Waits until a line contains `text`. Output that an earlier wait has
    /// consumed does not count, so that repeated lines can be awaited.
    pub fn wait_line(&mut self, text: &str, timeout: Duration) -> Result<Duration> {
        let deadline = self.clock.now() + timeout;
        loop {
            // Order matters: output written before the exit must be seen.
            let exited = self.running.exited()?;
            self.log.update()?;
            if self.log.find(text) {
                return Ok(self.elapsed());
            }
            if let Some(status) = exited {
                bail!("the machine ended ({status}) before `{text}`");
            }
            ensure!(
                self.clock.now() < deadline,
                "no line with `{text}` after {} s",
                timeout.as_secs_f32()
            );
            thread::sleep(POLL);
        }
    }

    /// Ends the machine without warning. What it has said stays readable.
    pub fn cut_power(&mut self) {
        self.running.stop();
    }

    /// Waits until any line contains `text`, also an earlier one. For things
    /// that happen in no particular order.
    pub fn wait_seen(&mut self, text: &str, timeout: Duration) -> Result<()> {
        let deadline = self.clock.now() + timeout;
        while !self.log()?.lines().any(|line| line.contains(text)) {
            ensure!(
                self.exited()?.is_none(),
                "the machine ended before `{text}`"
            );
            ensure!(
                self.clock.now() < deadline,
                "no line with `{text}` after {} s",
                timeout.as_secs_f32()
            );
            thread::sleep(POLL);
        }
        Ok(())
    }

    /// Waits for the end of the machine; `None` after `timeout`.
    pub fn wait_exit(&mut self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let deadline = self.clock.now() + timeout;
        loop {
            if let Some(status) = self.exited()? {
                return Ok(Some(status));
            }
            if self.clock.now() > deadline {
                return Ok(None);
            }
            thread::sleep(POLL);
        }
    }

    pub fn exited(&mut self) -> Result<Option<ExitStatus>> {
        self.running.exited()
    }

    fn execute(&mut self, command: &str, arguments: Value) -> Result<Value> {
        let qmp = match &mut self.qmp {
            Some(qmp) => qmp,
            slot => slot.insert(Qmp::connect(
                &self.machine.qmp_socket(),
                Duration::from_secs(10),
            )?),
        };
        qmp.execute(command, arguments)
    }

    /// The size of the window of the machine changes.
    pub fn resize(&mut self, width: u16, height: u16) -> Result<()> {
        let viewer = match &mut self.viewer {
            Some(viewer) => viewer,
            slot => slot.insert(Viewer::connect(&self.machine.vnc_socket())?),
        };
        viewer.resize(width, height)
    }

    /// The shared folder of this machine.
    pub fn share(&self) -> Option<&Path> {
        self.machine.share.as_deref()
    }

    /// Plugs in a USB device, for example `usb-mouse`.
    pub fn plug(&mut self, device: &str, id: &str) -> Result<()> {
        let arguments = json!({ "driver": device, "id": id, "bus": "usb.0" });
        self.execute("device_add", arguments)?;
        Ok(())
    }

    pub fn unplug(&mut self, id: &str) -> Result<()> {
        self.execute("device_del", json!({ "id": id }))?;
        Ok(())
    }

    /// Sends input events that take effect at the same moment.
    pub fn input(&mut self, events: Vec<Value>) -> Result<()> {
        self.execute("input-send-event", json!({ "events": events }))?;
        Ok(())
    }

    pub fn screenshot(&mut self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let path = std::path::absolute(path)?;
        let name = path.to_str().context("path is not UTF-8")?;
        self.execute("screendump", json!({ "filename": name, "format": "png" }))?;
        Ok(())
    }

    pub fn picture(&mut self) -> Result<Picture> {
        let path = self.machine.directory.join("screen.ppm");
        let name = path.to_str().context("path is not UTF-8")?;
        self.execute("screendump", json!({ "filename": name, "format": "ppm" }))?;
        Picture::parse(&fs::read(&path)?).context("QEMU wrote an unreadable picture")
    }
}

/// Reads a growing serial log.
pub struct Log {
    path: PathBuf,
    offset: u64,
    /// Incomplete escape sequence or character at the end.
    rest: Vec<u8>,
    text: String,
    /// Start of the first line that no wait has consumed.
    position: usize,
}

impl Log {
    pub fn new(path: PathBuf) -> Self {
        Log {
            path,
            offset: 0,
            rest: Vec::new(),
            text: String::new(),
            position: 0,
        }
    }

    /// Reads what is new.
    pub fn update(&mut self) -> Result<()> {
        // QEMU creates the file a moment after its start.
        let Ok(mut file) = File::open(&self.path) else {
            return Ok(());
        };
        file.seek(SeekFrom::Start(self.offset))?;
        let mut new = Vec::new();
        self.offset += file.read_to_end(&mut new)? as u64;
        self.rest.extend_from_slice(&new);
        let used = clean(&self.rest, &mut self.text);
        self.rest.drain(..used);
        Ok(())
    }

    /// Whether a complete line since the last hit contains `text`.
    pub fn find(&mut self, text: &str) -> bool {
        let open = &self.text[self.position..];
        let Some(end) = open.rfind('\n') else {
            return false;
        };
        let mut start = 0;
        for line in open[..=end].split_inclusive('\n') {
            start += line.len();
            if line.contains(text) {
                self.position += start;
                return true;
            }
        }
        false
    }
}

/// Appends serial output to `text` without carriage returns and the terminal
/// control codes of the firmware. Returns the number of bytes consumed; an
/// unfinished sequence at the end stays for the next call.
fn clean(data: &[u8], text: &mut String) -> usize {
    let mut at = 0;
    while at < data.len() {
        let rest = &data[at..];
        if rest[0] == 0x1b {
            if rest.len() < 2 {
                break;
            }
            if rest[1] != b'[' {
                at += 2;
                continue;
            }
            match rest[2..]
                .iter()
                .position(|byte| (0x40..=0x7e).contains(byte))
            {
                Some(end) => at += end + 3,
                None => break,
            }
            continue;
        }
        let run = rest
            .iter()
            .position(|&byte| byte == 0x1b)
            .unwrap_or(rest.len());
        let (valid, skip) = match std::str::from_utf8(&rest[..run]) {
            Ok(valid) => (valid, run),
            Err(error) => {
                let good = error.valid_up_to();
                let valid = std::str::from_utf8(&rest[..good]).expect("checked");
                match error.error_len() {
                    Some(bad) => (valid, good + bad),
                    // Cut in the middle of a character: more will come
                    None if run == rest.len() => {
                        text.extend(valid.chars().filter(|&c| c != '\r'));
                        return at + good;
                    }
                    None => (valid, run),
                }
            }
        };
        text.extend(valid.chars().filter(|&c| c != '\r'));
        at += skip;
    }
    at
}

/// Contents of the display.
#[derive(PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    data: Vec<u8>,
}

impl Picture {
    /// Binary PPM, 8 bit.
    fn parse(file: &[u8]) -> Option<Self> {
        let mut rest = file;
        let mut fields = [""; 4];
        for field in &mut fields {
            let end = rest.iter().position(u8::is_ascii_whitespace)?;
            *field = std::str::from_utf8(&rest[..end]).ok()?;
            rest = &rest[end + 1..];
        }
        let (width, height) = (fields[1].parse().ok()?, fields[2].parse().ok()?);
        let size = 3 * usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        (fields[0] == "P6" && fields[3] == "255" && rest.len() == size).then(|| Picture {
            width,
            height,
            data: rest.to_vec(),
        })
    }

    /// Colour as 0xRRGGBB, `None` outside.
    pub fn pixel(&self, x: u32, y: u32) -> Option<u32> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let at = 3 * (y as usize * self.width as usize + x as usize);
        let [r, g, b] = self.data[at..at + 3].try_into().ok()?;
        Some(u32::from_be_bytes([0, r, g, b]))
    }
}

/// Options shared by the commands that boot without a window.
#[derive(clap::Args, Clone)]
pub struct MachineOptions {
    /// Boot this image instead of building one.
    #[arg(long)]
    pub image: Option<PathBuf>,
    /// Default: KVM if available.
    #[arg(long)]
    pub accel: Option<Accel>,
    /// Size of the display.
    #[arg(long, default_value = "1280x800", value_parser = qemu::parse_size)]
    pub size: (u32, u32),
    #[arg(long, default_value_t = 4)]
    pub cpus: u32,
    /// MiB
    #[arg(long, default_value_t = 2048)]
    pub memory: u32,
    /// Folder whose files the guest may import, see `Machine::share`.
    #[arg(long, value_name = "DIR")]
    pub share: Option<PathBuf>,
}

impl MachineOptions {
    /// The given image, or a new one from the sources.
    pub fn image(&self, compile: &compile::Options) -> Result<PathBuf> {
        match &self.image {
            Some(image) => Ok(image.clone()),
            None => image::build(&image::Options {
                compile: compile.clone(),
                ..Default::default()
            }),
        }
    }

    pub fn session(&self, name: &str, image: &Path) -> Options {
        Options {
            accel: self.accel,
            size: self.size,
            cpus: self.cpus,
            memory_mib: self.memory,
            share: self.share.clone(),
            ..Options::new(name, image)
        }
    }

    pub fn patience(&self) -> u32 {
        patience(self.accel.unwrap_or_else(Accel::detect))
    }
}

/// Factor for time limits: software emulation needs longer for everything.
pub fn patience(accel: Accel) -> u32 {
    match accel {
        Accel::Kvm => 1,
        Accel::Tcg => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_control_codes_disappear() {
        let mut text = String::new();
        let data = "\x1b[2J\x1b[01;01HBds\r\n\x1b[=3hgrün\x1b[0".as_bytes();
        let used = clean(data, &mut text);
        assert_eq!(text, "Bds\ngrün");
        assert_eq!(&data[used..], b"\x1b[0");
        // Every way to cut the stream gives the same text.
        let data = &data[..used];
        for cut in 0..data.len() {
            let mut text = String::new();
            let first = clean(&data[..cut], &mut text);
            clean(&data[first..], &mut text);
            assert_eq!(text, "Bds\ngrün");
        }
        let mut text = String::new();
        assert_eq!(clean(b"a\xffb", &mut text), 3);
        assert_eq!(text, "ab");
    }

    #[test]
    fn scripts_do_not_repeat_keys_by_accident() {
        assert_eq!(scripted(""), REPEAT_FLOOR);
        let once = scripted("test=system");
        assert_eq!(once, format!("test=system {REPEAT_FLOOR}"));
        assert_eq!(scripted(&once), once);
        assert_eq!(scripted("key-repeat-floor=0"), "key-repeat-floor=0");
    }

    #[test]
    fn waits_consume_lines() {
        let mut log = Log::new(PathBuf::new());
        log.text = "one\ntwo\none\nthr".to_owned();
        assert!(log.find("one"));
        assert!(log.find("one"));
        assert!(!log.find("one"));
        assert!(!log.find("thr"));
        log.text.push_str("ee\n");
        assert!(log.find("three"));
    }

    #[test]
    fn pictures() {
        let picture = Picture::parse(b"P6\n2 1\n255\n\x10\x18\x20\n\n\n").unwrap();
        assert_eq!(picture.pixel(0, 0), Some(0x101820));
        assert_eq!(picture.pixel(1, 0), Some(0x0a0a0a));
        assert_eq!(picture.pixel(2, 0), None);
        assert!(Picture::parse(b"P6\n2 2\n255\n\x10").is_none());
    }
}
