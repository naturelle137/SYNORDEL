//! The reference machine: QEMU q35 with OVMF, NVMe for data, xHCI.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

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

/// What the machine shows its picture on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Display {
    Gtk,
    Sdl,
    None,
}

#[derive(Clone, Debug)]
pub struct Machine {
    /// Directory for firmware variables, socket and logs of this machine.
    pub directory: PathBuf,
    pub system: PathBuf,
    pub data: Option<PathBuf>,
    /// Every write to the data disk is also recorded in this file, in the
    /// format of the Linux target `dm-log-writes`.
    pub data_log: Option<PathBuf>,
    /// Further NVMe disks: file and properties of the device.
    pub disks: Vec<(PathBuf, String)>,
    pub accel: Accel,
    pub cpus: u32,
    pub memory_mib: u32,
    pub size: (u32, u32),
    pub display: Display,
    /// Serial output also on the terminal.
    pub terminal: bool,
    /// Leave QEMU instead of restarting the machine.
    pub exit_on_reset: bool,
    /// Further devices, as for `-device`.
    pub devices: Vec<String>,
}

impl Machine {
    pub fn serial_log(&self) -> PathBuf {
        self.directory.join("serial.log")
    }

    pub fn qmp_socket(&self) -> PathBuf {
        self.directory.join("qmp.sock")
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
        for file in [self.serial_log(), self.qmp_socket()] {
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
        command.args([
            "-drive",
            &drive("system", &self.system, "none,discard=unmap")?,
        ]);
        // Not NVMe: on a busy host the firmware often ends in an endless loop
        // while it asks such a disk for its namespaces. It connects only the
        // disk it starts from, so the data disk is left alone.
        command.args([
            "-device",
            "virtio-blk-pci,drive=system,serial=SYNORDEL-SYSTEM,bootindex=0",
        ]);
        if let Some(data) = &self.data {
            match &self.data_log {
                None => command.args(["-drive", &drive("data", data, "none,discard=unmap")?]),
                Some(log) => command.args([
                    "-blockdev",
                    &format!(
                        "driver=blklogwrites,node-name=data,file.driver=file,file.filename={},\
                         log.driver=file,log.filename={}",
                        option_path(data)?,
                        option_path(log)?
                    ),
                ]),
            };
            command.args(["-device", "nvme,drive=data,serial=SYNORDEL-DATA"]);
        }
        for (index, (file, properties)) in self.disks.iter().enumerate() {
            let id = format!("disk{index}");
            command.args(["-drive", &drive(&id, file, "none,discard=unmap")?]);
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
        command.args([
            "-device",
            &format!("VGA,vgamem_mb=64,edid=on,xres={width},yres={height}"),
        ]);
        for device in &self.devices {
            command.args(["-device", device]);
        }
        command.args([
            "-display",
            match self.display {
                Display::Gtk => "gtk,zoom-to-fit=off,show-menubar=off",
                Display::Sdl => "sdl",
                Display::None => "none",
            },
        ]);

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

    /// Waits for the end; `None` after `timeout`.
    pub fn wait_timeout(&mut self, timeout: Duration) -> Result<Option<ExitStatus>> {
        let start = Instant::now();
        loop {
            if let Some(status) = self.exited()? {
                return Ok(Some(status));
            }
            if start.elapsed() > timeout {
                return Ok(None);
            }
            thread::sleep(Duration::from_millis(20));
        }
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
