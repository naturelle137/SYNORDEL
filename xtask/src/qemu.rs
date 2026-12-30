//! The reference machine: QEMU q35 with OVMF, NVMe for data, xHCI, e1000e.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::{env, fs};

use anyhow::{Context, Result, bail, ensure};
use clap::ValueEnum;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Accel {
    Kvm,
    Tcg,
}

impl Accel {
    /// KVM if this user may use it.
    pub fn detect() -> Self {
        let device = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/kvm");
        if device.is_ok() {
            Accel::Kvm
        } else {
            Accel::Tcg
        }
    }
}

/// The graphics device of the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Video {
    /// `virtio-vga`: virtio-gpu that also carries the framebuffer of the
    /// firmware. [`Video::Plain`] if this QEMU has none.
    Virtio,
    /// VGA only: the size does not change.
    Plain,
}

/// What the machine shows its picture on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Display {
    Gtk,
    Sdl,
    None,
}

impl Display {
    /// SDL if this QEMU has it: its window can be made smaller again. The GTK
    /// window never gets smaller than the picture of the guest.
    pub fn of_host() -> Self {
        window(&help("-display"))
    }
}

fn window(help: &str) -> Display {
    if help.lines().any(|line| line.trim() == "sdl") {
        Display::Sdl
    } else {
        Display::Gtk
    }
}

/// What QEMU lists for `<option> help`; empty if it cannot be asked.
fn help(option: &str) -> String {
    Command::new("qemu-system-x86_64")
        .args([option, "help"])
        .output()
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default()
}

/// Where the sound of the machine goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sound {
    /// The machine has no sound device.
    Absent,
    /// A device whose sound goes to this QEMU audio backend.
    Backend(String),
    /// A device whose sound is recorded in this file, 48 kHz 16 bit stereo.
    Recorded(PathBuf),
}

impl Sound {
    /// The host's own sound server if this QEMU can reach one, else nowhere.
    pub fn of_host() -> Self {
        let help = help("-audiodev");
        let runtime = env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
        let socket = |name: &str| runtime.as_ref().is_some_and(|dir| dir.join(name).exists());
        let pulse = env::var_os("PULSE_SERVER").is_some() || socket("pulse/native");
        Sound::Backend(backend(&help, socket("pipewire-0"), pulse).into())
    }
}

/// `pipewire` or `pa` if QEMU has it and the server is there, else `none`.
/// A backend without its server would keep the machine from starting.
fn backend(help: &str, pipewire: bool, pulse: bool) -> &'static str {
    let has = |name: &str| help.lines().any(|line| line.trim() == name);
    if pipewire && has("pipewire") {
        "pipewire"
    } else if pulse && has("pa") {
        "pa"
    } else {
        "none"
    }
}

/// Where the network adapter of a machine leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Network {
    /// QEMU's own router: to the network of the host and from there on.
    User,
    /// The socket of a [`crate::peer::Cable`]: to the simulated network only.
    Peer(PathBuf),
}

#[derive(Clone, Debug)]
pub struct Machine {
    /// An Intel 82574 (`e1000e`); `None` is a machine without network adapter.
    pub network: Option<Network>,
    /// A flush of the guest reaches the disk of the host. Without it only a
    /// crash of the host loses something, and a busy host answers at once.
    pub flushes: bool,
    /// Directory for firmware variables, socket and logs of this machine.
    pub directory: PathBuf,
    pub system: PathBuf,
    pub data: Option<PathBuf>,
    /// Every write to the data disk is also recorded in this file, in the
    /// format of the Linux target `dm-log-writes`.
    pub data_log: Option<PathBuf>,
    /// The same for the system disk.
    pub system_log: Option<PathBuf>,
    /// Sectors of the data disk that cannot be read.
    pub unreadable: Vec<u64>,
    /// Further NVMe disks: file and properties of the device.
    pub disks: Vec<(PathBuf, String)>,
    pub accel: Accel,
    pub cpus: u32,
    pub memory_mib: u32,
    pub size: (u32, u32),
    pub video: Video,
    pub display: Display,
    /// Serial output also on the terminal.
    pub terminal: bool,
    /// Leave QEMU instead of restarting the machine.
    pub exit_on_reset: bool,
    /// Further devices, as for `-device`.
    pub devices: Vec<String>,
    pub sound: Sound,
    /// Folder of the host the guest reads through `virtio-9p-pci`; left out if
    /// this QEMU has no such device.
    pub share: Option<PathBuf>,
}

impl Machine {
    pub fn serial_log(&self) -> PathBuf {
        self.directory.join("serial.log")
    }

    pub fn qmp_socket(&self) -> PathBuf {
        self.directory.join("qmp.sock")
    }

    /// Where a viewer can change the size of a machine without window.
    pub fn vnc_socket(&self) -> PathBuf {
        self.directory.join("vnc.sock")
    }

    pub fn start(&self) -> Result<Running> {
        let mut command = self.command()?;
        let child = command
            .spawn()
            .with_context(|| format!("cannot start {}", command.get_program().display()))?;
        Ok(Running { child })
    }

    fn command(&self) -> Result<Command> {
        fs::create_dir_all(&self.directory)?;
        let (code, variables) = firmware()?;
        let own_variables = self.directory.join("firmware-variables.fd");
        fs::copy(&variables, &own_variables)
            .with_context(|| format!("cannot copy {}", variables.display()))?;
        for file in [self.serial_log(), self.qmp_socket(), self.vnc_socket()] {
            if file.exists() {
                fs::remove_file(file)?;
            }
        }

        // The machine ends with this process, even if it is killed.
        let mut command = Command::new("setpriv");
        command.args(["--pdeathsig", "KILL", "qemu-system-x86_64"]);
        command.args(["-name", "Synordel", "-nodefaults", "-no-user-config"]);
        command.args(["-machine", "q35,smm=off", "-rtc", "base=utc"]);
        match self.accel {
            Accel::Kvm => {
                command.args(["-accel", "kvm"]);
                // The TSC rate must be invariant (hardware baseline).
                command.args(["-cpu", "host,migratable=no,+invtsc,la57=off"]);
            }
            Accel::Tcg => {
                command.args(["-accel", "tcg,thread=multi", "-cpu", "max,la57=off"]);
            }
        }
        command.args(["-smp", &self.cpus.to_string()]);
        command.args(["-m", &format!("{}M", self.memory_mib)]);

        command.args([
            "-drive",
            &drive("firmware", &code, "pflash,unit=0,readonly=on")?,
        ]);
        command.args([
            "-drive",
            &drive("variables", &own_variables, "pflash,unit=1")?,
        ]);
        let disk = match self.flushes {
            true => "none,discard=unmap",
            false => "none,discard=unmap,cache=unsafe",
        };
        match &self.system_log {
            None => command.args(["-drive", &drive("system", &self.system, disk)?]),
            Some(log) => command.args(["-blockdev", &recorded("system", &self.system, log)?]),
        };
        // Not NVMe: on a busy host the firmware often ends in an endless loop
        // while it asks such a disk for its namespaces. It connects only the
        // disk it starts from, so the data disk is left alone.
        command.args([
            "-device",
            "virtio-blk-pci,drive=system,serial=SYNORDEL-SYSTEM,bootindex=0",
        ]);
        if let Some(data) = &self.data {
            match &self.data_log {
                None if !self.unreadable.is_empty() => {
                    command.args(["-blockdev", &unreadable(data, &self.unreadable)?])
                }
                None => command.args(["-drive", &drive("data", data, disk)?]),
                Some(log) => command.args(["-blockdev", &recorded("data", data, log)?]),
            };
            command.args(["-device", "nvme,drive=data,serial=SYNORDEL-DATA"]);
        }
        for (index, (file, properties)) in self.disks.iter().enumerate() {
            let id = format!("disk{index}");
            command.args(["-drive", &drive(&id, file, disk)?]);
            command.args(["-device", &format!("nvme,drive={id},{properties}")]);
        }

        command.args(["-device", "qemu-xhci,id=usb"]);
        command.args([
            "-device",
            "usb-kbd,bus=usb.0",
            "-device",
            "usb-tablet,bus=usb.0",
        ]);
        let (width, height) = self.size;
        let video = match self.video {
            Video::Virtio if has_device(VIRTIO_VGA)? => VIRTIO_VGA.to_owned(),
            Video::Virtio => {
                eprintln!("note: this QEMU has no {VIRTIO_VGA}, the size will not follow");
                "VGA,vgamem_mb=64".to_owned()
            }
            Video::Plain => "VGA,vgamem_mb=64".to_owned(),
        };
        command.args([
            "-device",
            &format!("{video},edid=on,xres={width},yres={height}"),
        ]);
        let audio = match &self.sound {
            Sound::Absent => None,
            Sound::Backend(backend) => Some(format!("{backend},id=snd")),
            Sound::Recorded(file) => Some(format!(
                "wav,id=snd,path={},out.frequency=48000,out.channels=2,out.format=s16",
                option_path(file)?
            )),
        };
        if let Some(audio) = audio {
            command.args(["-audiodev", &audio]);
            command.args(["-device", "ich9-intel-hda"]);
            // A recording has to hold every sample the guest played. The codec
            // on its own timer drops some when the host is busy.
            let timer = match self.sound {
                Sound::Recorded(_) => ",use-timer=off",
                _ => "",
            };
            command.args(["-device", &format!("hda-output,audiodev=snd{timer}")]);
        }
        if let Some(network) = &self.network {
            let backend = match network {
                Network::User => "user,id=net".to_owned(),
                Network::Peer(socket) => format!(
                    "stream,id=net,server=off,addr.type=unix,addr.path={}",
                    option_path(socket)?
                ),
            };
            command.args(["-netdev", &backend]);
            command.args(["-device", "e1000e,netdev=net,romfile="]);
        }
        for device in &self.devices {
            command.args(["-device", device]);
        }
        if let Some(share) = &self.share {
            attach(&mut command, share)?;
        }
        command.args([
            "-display",
            match self.display {
                Display::Gtk => "gtk,zoom-to-fit=off,show-menubar=off",
                Display::Sdl => "sdl",
                Display::None => "none",
            },
        ]);
        if self.display == Display::None {
            let socket = option_path(&self.vnc_socket())?;
            command.args(["-vnc", &format!("unix:{socket}")]);
        }

        let log = option_path(&self.serial_log())?;
        if self.terminal {
            command.args([
                "-chardev",
                &format!("stdio,id=serial,signal=on,logfile={log}"),
            ]);
        } else {
            command.args(["-chardev", &format!("file,id=serial,path={log}")]);
            command.stdin(Stdio::null());
        }
        command.args(["-serial", "chardev:serial", "-monitor", "none"]);
        let socket = option_path(&self.qmp_socket())?;
        command.args(["-qmp", &format!("unix:{socket},server=on,wait=off")]);
        command.args(["-device", "isa-debug-exit,iobase=0xf4,iosize=0x04"]);
        if self.exit_on_reset {
            command.arg("-no-reboot");
        }
        Ok(command)
    }
}

fn drive(id: &str, file: &Path, interface: &str) -> Result<String> {
    let file = option_path(file)?;
    Ok(format!("id={id},format=raw,file={file},if={interface}"))
}

/// A disk behind QEMU's `blklogwrites`: every write and flush is recorded.
fn recorded(node: &str, file: &Path, log: &Path) -> Result<String> {
    Ok(format!(
        "driver=blklogwrites,node-name={node},\
         file.driver=file,file.filename={},file.cache.no-flush=on,\
         log.driver=file,log.filename={},log.cache.no-flush=on",
        option_path(file)?,
        option_path(log)?
    ))
}

const VIRTIO_VGA: &str = "virtio-vga";

/// Whether this QEMU knows a device.
fn has_device(name: &str) -> Result<bool> {
    let help = Command::new("qemu-system-x86_64")
        .args(["-device", "help"])
        .output()
        .context("cannot ask qemu-system-x86_64 for its devices")?;
    Ok(String::from_utf8_lossy(&help.stdout).contains(&format!("\"{name}\"")))
}

/// The device behind the shared folder.
const SHARE: &str = "virtio-9p-pci";

/// Attaches a folder for reading, or says why it is left out: the machine must
/// start without it.
fn attach(command: &mut Command, share: &Path) -> Result<()> {
    if !share.is_dir() {
        eprintln!("note: {} is no folder, not shared", share.display());
        return Ok(());
    }
    if !has_device(SHARE)? {
        eprintln!("note: this QEMU has no {SHARE}, the folder is not shared");
        return Ok(());
    }
    command.args([
        "-fsdev",
        &format!(
            "local,id=exchange,security_model=none,readonly=on,path={}",
            option_path(share)?
        ),
    ]);
    command.args([
        "-device",
        &format!("{SHARE},fsdev=exchange,mount_tag=synordel"),
    ]);
    Ok(())
}

/// The data disk behind QEMU's `blkdebug`: reading one of `sectors` fails.
fn unreadable(data: &Path, sectors: &[u64]) -> Result<String> {
    let mut node = format!(
        "driver=blkdebug,node-name=data,image.driver=file,image.filename={},\
         image.cache.no-flush=on",
        option_path(data)?
    );
    for (index, sector) in sectors.iter().enumerate() {
        node += &format!(
            ",inject-error.{index}.event=none,inject-error.{index}.iotype=read,\
             inject-error.{index}.sector={sector},inject-error.{index}.errno=5"
        );
    }
    Ok(node)
}

/// A path inside a QEMU option: commas are doubled.
fn option_path(path: &Path) -> Result<String> {
    let text = path.to_str().context("path is not UTF-8")?;
    Ok(text.replace(',', ",,"))
}

/// OVMF code and variable template of the distribution.
fn firmware() -> Result<(PathBuf, PathBuf)> {
    if let (Some(code), Some(variables)) = (env::var_os("OVMF_CODE"), env::var_os("OVMF_VARS")) {
        return Ok((code.into(), variables.into()));
    }
    const PLACES: [(&str, &str); 4] = [
        (
            "/usr/share/edk2/ovmf/OVMF_CODE.fd",
            "/usr/share/edk2/ovmf/OVMF_VARS.fd",
        ),
        (
            "/usr/share/OVMF/OVMF_CODE_4M.fd",
            "/usr/share/OVMF/OVMF_VARS_4M.fd",
        ),
        (
            "/usr/share/OVMF/OVMF_CODE.fd",
            "/usr/share/OVMF/OVMF_VARS.fd",
        ),
        (
            "/usr/share/edk2/x64/OVMF_CODE.4m.fd",
            "/usr/share/edk2/x64/OVMF_VARS.4m.fd",
        ),
    ];
    for (code, variables) in PLACES {
        if Path::new(code).exists() && Path::new(variables).exists() {
            return Ok((code.into(), variables.into()));
        }
    }
    bail!("OVMF firmware not found; install it or set OVMF_CODE and OVMF_VARS")
}

/// Switched off (0), or the guest reported success through isa-debug-exit
/// (2 * 0x10 + 1, see `core/README.md`).
pub fn is_success(status: ExitStatus) -> bool {
    matches!(status.code(), Some(0 | 33))
}

/// A machine that runs until this value is dropped.
pub struct Running {
    child: Child,
}

impl Running {
    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Cuts the power.
    pub fn stop(&mut self) {
        // Fails only if it has ended already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    pub fn wait(&mut self) -> Result<ExitStatus> {
        Ok(self.child.wait()?)
    }

    /// `None` while the machine is running.
    pub fn exited(&mut self) -> Result<Option<ExitStatus>> {
        Ok(self.child.try_wait()?)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `1280x800`
pub fn parse_size(text: &str) -> Result<(u32, u32)> {
    let size = synordel_boot::video::parse_size(text);
    let (width, height) = size.context("expected WIDTHxHEIGHT")?;
    ensure!(
        (640..=2560).contains(&width) && (480..=1600).contains(&height) && width % 8 == 0,
        "640x480 to 2560x1600, width divisible by 8"
    );
    Ok((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sound_server_at_hand_is_chosen() {
        let host = "Available audio drivers:\nnone\nalsa\npa\npipewire\nwav\n";
        assert_eq!(backend(host, true, true), "pipewire");
        assert_eq!(backend(host, false, true), "pa");
        assert_eq!(backend(host, false, false), "none");
        assert_eq!(
            backend("Available audio drivers:\nnone\nwav\n", true, true),
            "none"
        );
    }

    #[test]
    fn the_window_is_one_that_can_shrink_if_there_is_one() {
        let both = "Available display backend types:\nnone\ngtk\nsdl\n";
        assert_eq!(window(both), Display::Sdl);
        assert_eq!(window("none\ngtk\n"), Display::Gtk);
    }
}
