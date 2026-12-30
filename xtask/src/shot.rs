//! `cargo xtask shot`: boots without a window, acts like a user, takes
//! pictures.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use serde_json::{Value, json};
use synordel_boot::config::{BootConfig, Tries};
use synordel_update::package::TEST_SEED;

use crate::gpt;
use crate::keyboard::{self, Chord, Layout};
use crate::qemu::Video;
use crate::qemu::is_success;
use crate::recording::{self, Stretch};
use crate::session::{MachineOptions, Session};
use crate::test::halting_core;
use crate::tone;
use crate::{bundle, compile, image, package, paths, system};

/// Time between two input events: longer than one USB polling interval.
const GAP: Duration = Duration::from_millis(16);

/// Events that are typed at once. The keyboard of QEMU gives one to each report
/// and keeps 16 until the guest asks; the rest is for a guest that is late.
const QUEUE: usize = 12;

/// Milliseconds in which the desktop has a new size, see issue 17.
const RESIZE_LIMIT: u128 = 100;

const STEPS: &str = "\
Steps, separated by new lines or `;`, `#` starts a comment:
  wait 500ms | 2s                       pause
  wait-line \"text\" [30s]                until a serial line contains the text
  wait-seen \"text\" [30s]                the same, earlier lines count, too
  count \"text\" 1                      exactly this many lines contain the text by now
  wait-exit [30s]                       until the machine is switched off without an error
  again [30s]                           the same, then switched on with the same disks
  settle [10s]                          until the picture stays the same for 0.6 s
  key ctrl+space                        press keys together (names of a US keyboard)
  hold ctrl+tab 500ms                   the same, held for this time; a held key
                                        repeats only after 10 s, unlike a user's
  type \"Grüße\"                          type text with the keyboard layout
  layout de | us                        layout for the following `type` steps
  move X Y                              pointer, in pixels
  click X Y [left|right|middle]         double-click has the same arguments
  drag X1 Y1 X2 Y2 [300ms]              with the left button
  scroll X Y LINES                      positive = down
  nudge DX DY                           movement of a mouse, see `plug`
  resize WxH                            the window of the machine gets this size; the desktop
                                        has to have it within 100 ms
  plug usb-mouse NAME                   connects a USB device
  unplug NAME                           removes it again
  screenshot NAME                       writes OUT/NAME.png
  cut-power                             ends the machine without warning, switches it on again
  listen                                forget what was played before
  heard 2s 3s 10 40 [pause] [30s]       one sound without holes or cut waves since `listen`,
                                        this long, loudest sample this many percent;
                                        `pause`: it has one silence of its own
  silent                                nothing was played since `listen`
  quiet [5s]                            no frame leaves the machine for this long
  put NAME \"text\"                       writes a file into the shared folder
  put-size NAME BYTES                   a file of this size
  put-many NAME COUNT                   files `NAME 1.txt` to `NAME COUNT.txt`
  put-copy NAME FILE                    a copy of a file of the repository
  put-link NAME TARGET                  a symbolic link
  put-locked NAME                       a file nobody may read
  put-tone NAME SECONDS                 a self-made piece, wav, flac or mp3 by its name
  put-cut-tone NAME SECONDS             the same, cut off after two thirds
  put-package NAME VERSION [FLAW]       an update package of the running system,
                                        `unsigned`, `foreign`, `damaged` or
                                        `broken` (its core halts)
  remove NAME                           removes a file of the shared folder
  same NAME NAME                        two files of the folder hold the same bytes
  holds NAME \"text\"                     a file of the folder holds exactly this
  absent NAME                           nothing of this name is in the folder
  no-leftovers                          no staged file is left in the folder
  lock NAME | unlock NAME               a folder that nobody may write, `.` the whole

The first lines of a script can change the system it runs on:
  #! only init pci display              keeps these components of the system
  #! with system/test-surfaces.toml     adds the components of a file
  #! without shell                      removes components
  #! no-sound-device                    a machine that cannot make sound
  #! plain-vga                          a machine whose size cannot change
  #! share                              starts with an empty shared folder, see --share

Example:
  cargo xtask shot -c 'wait-line \"desktop ready\"; key ctrl+space; type \"Notiz\"; settle; screenshot intent'";

#[derive(Args)]
#[command(after_help = STEPS)]
#[group(skip)]
pub struct Options {
    #[command(flatten)]
    compile: compile::Options,
    #[command(flatten)]
    machine: MachineOptions,
    /// File with steps.
    #[arg(long, value_name = "FILE")]
    script: Option<PathBuf>,
    /// Steps on the command line, after those of the script; repeatable.
    #[arg(short = 'c', long = "steps", value_name = "STEPS")]
    steps: Vec<String>,
    /// Directory for pictures, `serial.log` and `sound.wav`; default `<target>/synordel/shot`.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// Keep this data disk (created if missing) instead of an empty one.
    #[arg(long, value_name = "FILE")]
    data: Option<PathBuf>,
    /// Make a block of 4 KiB of the store unreadable, such as 0 or 16 for a
    /// superblock; repeatable. See `docs/store-format.md`.
    #[arg(long, value_name = "BLOCK")]
    bad_block: Vec<u64>,
    /// Command line for kernel and init.
    #[arg(long)]
    cmdline: Option<String>,
    /// Keyboard layout of the guest.
    #[arg(long, default_value = "de")]
    layout: Layout,
    /// Print the complete serial log instead of its last lines.
    #[arg(long)]
    full_log: bool,
    /// After the script, plays steps from standard input until it ends. Each
    /// line is answered with `ok` or `error: …`; an error ends only its line.
    /// `serial.log` is brought up to date after each line.
    #[arg(long)]
    live: bool,
}

#[derive(Clone, Debug, PartialEq)]
enum Step {
    Wait(Duration),
    WaitLine(String, Duration),
    WaitSeen(String, Duration),
    Count(String, usize),
    WaitExit(Duration),
    Again(Duration),
    Settle(Duration),
    Key(Chord),
    Hold(Chord, Duration),
    Type(String),
    Layout(Layout),
    Move(Point),
    Click(Point, String, u32),
    Drag(Point, Point, Duration),
    Scroll(Point, i32),
    Nudge(i32, i32),
    Resize(u16, u16),
    Plug(String, String),
    Unplug(String),
    Screenshot(String),
    CutPower,
    Listen,
    Heard {
        seconds: (Duration, Duration),
        peak: (u32, u32),
        /// The sound has one silence of its own.
        pause: bool,
        timeout: Duration,
    },
    Silent,
    Quiet(Duration),
    /// Changes of the shared folder.
    Put(String, Content),
    Remove(String),
    Same(String, String),
    Holds(String, String),
    Absent(String),
    NoLeftovers,
    Lock(String, bool),
}

/// What a file that a script puts into the shared folder holds.
#[derive(Clone, Debug, PartialEq)]
enum Content {
    Text(String),
    /// A piece of this length for the player.
    Tone(u32),
    /// The same, of which only the first two thirds arrived.
    CutTone(u32),
    /// Bytes of this length that differ from file to file.
    Size(u64),
    /// Files `name 1` … of one line each.
    Many(u32),
    /// A file of the repository.
    Copy(String),
    Link(String),
    /// A file its owner may not read.
    Locked,
    /// Exactly these.
    Bytes(Vec<u8>),
    /// An update package of the running system that says it is this version.
    Package(String, Option<Flaw>),
}

/// What is wrong with a package.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flaw {
    Unsigned,
    Foreign,
    Damaged,
    /// Signed and whole, but its kernel does nothing.
    Broken,
}

type Point = (u32, u32);

/// `#! network` at the beginning of a script plugs the machine into the
/// simulated network; `#! network ahead=3600` also sets the clock of its time
/// server that many seconds ahead. `None`: no network adapter.
pub fn network(script: &str) -> Result<Option<i64>> {
    let mut found = None;
    for line in script.lines().filter_map(|line| line.strip_prefix("#!")) {
        let mut words = line.split_whitespace();
        if words.next() != Some("network") {
            continue;
        }
        let mut ahead = 0;
        for word in words {
            let seconds = word.strip_prefix("ahead=").and_then(|s| s.parse().ok());
            ahead = seconds.with_context(|| format!("unknown word `{word}` after network"))?;
        }
        found = Some(ahead);
    }
    Ok(found)
}

/// Differences between the system and what a script needs, from the comments
/// `#! only ID…`, `#! with FILE` and `#! without ID…` at its beginning, applied
/// in this order.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// Components of the system that stay; empty = all.
    only: Vec<String>,
    with: Vec<String>,
    without: Vec<String>,
}

impl Changes {
    pub fn read(script: &str) -> Changes {
        let mut changes = Changes::default();
        for line in script.lines().filter_map(|line| line.strip_prefix("#!")) {
            let mut words = line.split_whitespace().map(str::to_owned);
            match words.next().as_deref() {
                Some("only") => changes.only.extend(words),
                Some("with") => changes.with.extend(words),
                Some("without") => changes.without.extend(words),
                _ => {}
            }
        }
        changes
    }

    /// Writes the changed image to `path`; without changes the original one
    /// is good.
    pub fn apply(&self, image: &Path, compile: &compile::Options, path: &Path) -> Result<PathBuf> {
        if *self == Changes::default() {
            return Ok(image.to_owned());
        }
        let (loader, mut system) = image::read_system(image)?;
        let mut contents = bundle::read(&system.bundle)?;
        if !self.only.is_empty() {
            system::retain(&mut contents, |id| self.only.iter().any(|own| own == id))?;
        }
        if !self.with.is_empty() {
            for (name, program) in compile::test_components(compile)? {
                let data = fs::read(&program)
                    .with_context(|| format!("cannot read {}", program.display()))?;
                contents.insert(format!("component/{name}"), data);
            }
        }
        for file in &self.with {
            system::add_tests(&mut contents, file)?;
        }
        system::retain(&mut contents, |id| {
            !self.without.iter().any(|own| own == id)
        })?;
        system.bundle = bundle::write(system.number, &contents)?;
        let config = BootConfig {
            default: system.number,
            fallback: None,
            tries: Tries::Confirmed,
            command_line: "",
        };
        image::write_system(path, &loader, &[system], &config)?;
        Ok(path.to_owned())
    }
}

/// The graphics device the script asks for.
pub fn video(script: &str) -> Video {
    let mut lines = script.lines().filter_map(|line| line.strip_prefix("#!"));
    match lines.any(|line| line.trim() == "plain-vga") {
        true => Video::Plain,
        false => Video::Virtio,
    }
}

/// Whether the script asks for a machine without a sound device.
pub fn without_sound(script: &str) -> bool {
    let mut lines = script.lines().filter_map(|line| line.strip_prefix("#!"));
    lines.any(|line| line.trim() == "no-sound-device")
}

pub fn shot(options: &Options) -> Result<()> {
    let mut source = match &options.script {
        Some(path) => {
            fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?
        }
        None => String::new(),
    };
    for steps in &options.steps {
        source.push('\n');
        source.push_str(steps);
    }
    if source.trim().is_empty() && !options.live {
        source = "wait 3s\nsettle 30s\nscreenshot screen".to_owned();
    }
    // Mistakes in the script are reported before anything is compiled.
    parse(&source)?;

    let image = options.machine.image(&options.compile)?;
    let image = Changes::read(&source).apply(
        &image,
        &options.compile,
        &paths::output().join("shot-system.img"),
    )?;
    let out = options
        .out
        .clone()
        .unwrap_or_else(|| paths::output().join("shot"));
    fs::create_dir_all(&out)?;
    let mut session = options.machine.session("shot", &image);
    session.command_line = options.cmdline.clone();
    session.data = options.data.clone();
    session.without_sound = without_sound(&source);
    session.video = video(&source);
    session.network = network(&source)?;
    if session.share.is_none() && wants_share(&source) {
        session.share = Some(new_share(&out.join("share"))?);
    }
    session.unreadable = options
        .bad_block
        .iter()
        .map(|&b| gpt::store_sector(b))
        .collect();
    let mut session = Session::start(&session)?;
    let path = out.join("serial.log");
    let mut result = play(
        &mut session,
        &source,
        options.layout,
        options.machine.patience(),
        &out,
    );
    if options.live && result.is_ok() {
        result = live(
            &mut session,
            options.layout,
            options.machine.patience(),
            &out,
            &path,
        );
    }
    session.keep_recording(&out.join("sound.wav"))?;
    let log = session.log()?;
    fs::write(&path, log)?;
    let lines: Vec<&str> = log.lines().collect();
    let skip = if options.full_log {
        0
    } else {
        lines.len().saturating_sub(30)
    };
    println!("--- {} (from line {})", path.display(), skip + 1);
    for line in &lines[skip..] {
        println!("{line}");
    }
    result
}

/// Plays what arrives on standard input, for a person or an agent who looks at
/// the pictures between the steps.
fn live(
    session: &mut Session,
    layout: Layout,
    patience: u32,
    out: &Path,
    log: &Path,
) -> Result<()> {
    let mut player = Player {
        mark: 0,
        session,
        layout,
        patience,
        out,
    };
    println!("ok");
    for line in std::io::stdin().lines() {
        let result = parse(&line?).and_then(|steps| {
            steps.iter().try_for_each(|(text, step)| {
                player.play(step).with_context(|| format!("step `{text}`"))
            })
        });
        fs::write(log, player.session.log()?)?;
        match result {
            Ok(()) => println!("ok"),
            Err(error) => println!("error: {error:#}"),
        }
    }
    Ok(())
}

/// Runs the steps of a script; pictures go to `out`. `patience` multiplies
/// the time limits of steps that wait for something.
pub fn play(
    session: &mut Session,
    script: &str,
    layout: Layout,
    patience: u32,
    out: &Path,
) -> Result<()> {
    let steps = parse(script)?;
    let mut player = Player {
        session,
        layout,
        patience,
        out,
        mark: 0,
    };
    for (text, step) in &steps {
        let result = player.play(step).with_context(|| format!("step `{text}`"));
        if result.is_err() {
            // Shows what went wrong, if the machine is still there.
            let _ = player.play(&Step::Screenshot("failure".to_owned()));
            return result;
        }
    }
    Ok(())
}

struct Player<'a> {
    session: &'a mut Session,
    layout: Layout,
    patience: u32,
    out: &'a Path,
    /// Samples of the recording that `listen` has forgotten.
    mark: usize,
}

impl Player<'_> {
    fn play(&mut self, step: &Step) -> Result<()> {
        // What it has said can still be asked for.
        let needs_machine = !matches!(
            step,
            Step::Wait(_)
                | Step::WaitLine(..)
                | Step::WaitSeen(..)
                | Step::Count(..)
                | Step::WaitExit(_)
                | Step::Again(_)
        );
        if needs_machine && let Some(status) = self.session.exited()? {
            bail!("the machine has ended ({status})");
        }
        match step {
            Step::Wait(time) => self.session.pause(*time),
            Step::WaitLine(text, timeout) => {
                self.session.wait_line(text, *timeout * self.patience)?;
            }
            Step::WaitSeen(text, timeout) => {
                self.session.wait_seen(text, *timeout * self.patience)?;
            }
            Step::Count(text, expected) => {
                let log = self.session.log()?;
                let found = log.lines().filter(|line| line.contains(text)).count();
                ensure!(found == *expected, "{found} lines contain `{text}`");
            }
            Step::WaitExit(timeout) => self.wait_exit(*timeout)?,
            Step::Again(timeout) => {
                self.wait_exit(*timeout)?;
                self.session.again()?;
            }
            Step::Settle(timeout) => self.settle(*timeout * self.patience)?,
            Step::Key(chord) => self.press(chord, Duration::ZERO)?,
            Step::Hold(chord, time) => self.press(chord, *time)?,
            Step::Type(text) => {
                let mut events = Vec::new();
                for character in text.chars() {
                    for chord in keyboard::strokes(character, self.layout)? {
                        let stroke = keyboard::stroke(&chord);
                        if events.len() + stroke.len() > QUEUE {
                            self.keys(core::mem::take(&mut events))?;
                        }
                        events.extend(stroke);
                    }
                }
                self.keys(events)?;
            }
            Step::Layout(layout) => self.layout = *layout,
            Step::Move(point) => {
                let size = self.size()?;
                self.point(*point, size)?;
            }
            Step::Click(point, button, count) => {
                let size = self.size()?;
                self.point(*point, size)?;
                for _ in 0..*count {
                    self.button(button, true)?;
                    self.button(button, false)?;
                }
            }
            Step::Drag(from, to, time) => self.drag(*from, *to, *time)?,
            Step::Scroll(point, lines) => {
                let size = self.size()?;
                self.point(*point, size)?;
                let button = if *lines > 0 { "wheel-down" } else { "wheel-up" };
                for _ in 0..lines.abs() {
                    self.button(button, true)?;
                    self.button(button, false)?;
                }
            }
            Step::Nudge(dx, dy) => {
                let axis = |axis: &str, value: i32| json!({ "type": "rel", "data": { "axis": axis, "value": value } });
                self.session.input(vec![axis("x", *dx), axis("y", *dy)])?;
                self.session.pause(GAP);
            }
            &Step::Resize(width, height) => self.resize(width, height)?,
            Step::Plug(device, name) => self.session.plug(device, name)?,
            Step::Unplug(name) => self.session.unplug(name)?,
            Step::Screenshot(name) => {
                let path = self.out.join(name).with_extension("png");
                self.session.screenshot(&path)?;
                println!("{}", path.display());
            }
            Step::CutPower => {
                self.session.cut_power();
                self.session.again()?;
                // The recording begins anew.
                self.mark = 0;
            }
            Step::Listen => self.mark = self.session.recording()?.len() / 2 * 2,
            Step::Heard {
                seconds,
                peak,
                pause,
                timeout,
            } => self.heard(*seconds, *peak, *pause, *timeout * self.patience)?,
            Step::Silent => {
                self.session.pause(Duration::from_millis(500));
                let heard = self.played()?;
                ensure!(
                    heard == Stretch::default(),
                    "something was played: {heard:?}"
                );
            }
            &Step::Quiet(time) => {
                let before = self.session.frames()?;
                self.session.pause(time);
                let sent = self.session.frames()? - before;
                ensure!(sent == 0, "the machine has sent {sent} frames");
            }
            Step::Put(name, Content::Package(version, flaw)) => {
                let file = update_package(self.session.system_image(), version, *flaw)?;
                put(self.share()?, name, &Content::Bytes(file))?;
            }
            Step::Put(name, content) => put(self.share()?, name, content)?,
            Step::Remove(name) => fs::remove_file(self.share()?.join(name))
                .with_context(|| format!("cannot remove {name}"))?,
            Step::Same(one, other) => {
                let read = |name: &str| {
                    fs::read(self.share()?.join(name))
                        .with_context(|| format!("cannot read {name}"))
                };
                let (first, second) = (read(one)?, read(other)?);
                ensure!(
                    first == second,
                    "{one} ({} bytes) and {other} ({} bytes) differ",
                    first.len(),
                    second.len()
                );
            }
            Step::Holds(name, text) => {
                let found = fs::read(self.share()?.join(name))
                    .with_context(|| format!("cannot read {name}"))?;
                ensure!(
                    found == text.as_bytes(),
                    "{name} holds {:?}",
                    String::from_utf8_lossy(&found)
                );
            }
            Step::Absent(name) => ensure!(
                self.share()?.join(name).symlink_metadata().is_err(),
                "{name} is there"
            ),
            Step::NoLeftovers => {
                let found = leftovers(self.share()?)?;
                ensure!(found.is_empty(), "staged files are left: {found:?}");
            }
            Step::Lock(name, locked) => {
                let mode = if *locked { 0o555 } else { 0o755 };
                fs::set_permissions(self.share()?.join(name), fs::Permissions::from_mode(mode))
                    .with_context(|| format!("cannot lock {name}"))?;
            }
        }
        Ok(())
    }

    /// Changes the size and measures, in the guest, how long the desktop
    /// takes to have it.
    fn resize(&mut self, width: u16, height: u16) -> Result<()> {
        let line = format!("the desktop has {width}x{height} after ");
        let before = self.session.log()?.matches(&line).count();
        self.session.resize(width, height)?;
        let limit = RESIZE_LIMIT * u128::from(self.patience);
        let deadline = Duration::from_secs(30) * self.patience;
        let start = self.session.now();
        loop {
            let log = self.session.log()?;
            if let Some((_, rest)) = log
                .match_indices(&line)
                .nth(before)
                .map(|(at, _)| log[at..].split_at(line.len()))
                && let Some((milliseconds, _)) = rest.split_once(" ms")
            {
                let milliseconds: u128 = milliseconds.parse().context("unreadable time")?;
                ensure!(
                    milliseconds <= limit,
                    "the new size took {milliseconds} ms, allowed are {limit}"
                );
                return Ok(());
            }
            ensure!(self.session.exited()?.is_none(), "the machine has ended");
            ensure!(
                self.session.now() - start < deadline,
                "the desktop never has {width}x{height}"
            );
            self.session.pause(Duration::from_millis(10));
        }
    }

    fn played(&self) -> Result<Stretch> {
        let samples = self.session.recording()?;
        Ok(recording::measure(
            samples.get(self.mark..).unwrap_or_default(),
        ))
    }

    /// Waits until a sound of at least `least` is over, then judges it.
    fn heard(
        &mut self,
        (least, most): (Duration, Duration),
        (low, high): (u32, u32),
        pause: bool,
        timeout: Duration,
    ) -> Result<()> {
        let end = self.session.now() + timeout;
        let mut before = 0;
        let heard = loop {
            // A device that has stopped writes nothing more.
            self.session.pause(Duration::from_millis(700));
            let length = self.session.recording()?.len();
            let heard = self.played()?;
            if length == before && heard.seconds >= least.as_secs_f64() {
                break heard;
            }
            before = length;
            ensure!(
                self.session.now() < end,
                "no sound of {least:?} after {timeout:?}, only {heard:?}"
            );
        };
        println!("heard {heard:?}");
        ensure!(
            heard.seconds <= most.as_secs_f64()
                && heard.holes <= usize::from(pause)
                && heard.clipped == 0,
            "expected at most {most:?} without holes or cut waves: {heard:?}"
        );
        ensure!(
            (low..=high).contains(&heard.peak),
            "expected a peak of {low} to {high} percent: {heard:?}"
        );
        Ok(())
    }

    fn share(&self) -> Result<&Path> {
        self.session
            .share()
            .context("no shared folder: `#! share` or --share")
    }

    fn wait_exit(&mut self, timeout: Duration) -> Result<()> {
        let status = self
            .session
            .wait_exit(timeout * self.patience)?
            .context("the machine is still running")?;
        ensure!(is_success(status), "the machine ended with {status}");
        Ok(())
    }

    fn settle(&mut self, timeout: Duration) -> Result<()> {
        const STILL: Duration = Duration::from_millis(600);
        let start = self.session.now();
        let mut last = self.session.picture()?;
        let mut since = self.session.now();
        while self.session.now() - since < STILL {
            ensure!(
                self.session.now() - start < timeout,
                "the picture still changes after {} s",
                timeout.as_secs_f32()
            );
            self.session.pause(Duration::from_millis(100));
            let next = self.session.picture()?;
            if next != last {
                last = next;
                since = self.session.now();
            }
        }
        Ok(())
    }

    fn press(&mut self, chord: &[&'static str], time: Duration) -> Result<()> {
        if time.is_zero() {
            return self.keys(keyboard::stroke(chord));
        }
        self.keys(keyboard::events(chord, true))?;
        self.session.pause(time);
        self.keys(keyboard::events(chord, false))
    }

    /// Sends events of the keyboard together, or a pause of a busy host would
    /// hold a key down until it repeats.
    fn keys(&mut self, events: Vec<Value>) -> Result<()> {
        let count = events.len() as u32;
        if count > 0 {
            self.session.input(events)?;
            self.session.pause(GAP * count);
        }
        Ok(())
    }

    fn button(&mut self, button: &str, down: bool) -> Result<()> {
        self.send(json!({ "type": "btn", "data": { "down": down, "button": button } }))
    }

    fn send(&mut self, event: Value) -> Result<()> {
        self.session.input(vec![event])?;
        self.session.pause(GAP);
        Ok(())
    }

    fn size(&mut self) -> Result<Point> {
        let picture = self.session.picture()?;
        Ok((picture.width, picture.height))
    }

    fn point(&mut self, (x, y): Point, (width, height): Point) -> Result<()> {
        ensure!(
            x < width && y < height,
            "{x} {y} is outside of the display ({width}x{height})"
        );
        let axis = |axis: &str, value: u32, size: u32| json!({ "type": "abs", "data": { "axis": axis, "value": tablet(value, size) } });
        self.session
            .input(vec![axis("x", x, width), axis("y", y, height)])?;
        self.session.pause(GAP);
        Ok(())
    }

    fn drag(&mut self, from: Point, to: Point, time: Duration) -> Result<()> {
        let size = self.size()?;
        self.point(from, size)?;
        self.button("left", true)?;
        let steps = (time.as_millis() / GAP.as_millis()).clamp(4, 1000) as i64;
        for step in 1..=steps {
            let along = |a: u32, b: u32| {
                let (a, b) = (i64::from(a), i64::from(b));
                (a + (b - a) * step / steps) as u32
            };
            self.point((along(from.0, to.0), along(from.1, to.1)), size)?;
        }
        self.button("left", false)
    }
}

/// Position of the centre of a pixel on the tablet (0..=32767).
fn tablet(value: u32, size: u32) -> u32 {
    (2 * value + 1) * 32768 / (2 * size)
}

/// Whether a script wants a shared folder: `#! share` at its beginning.
pub fn wants_share(script: &str) -> bool {
    let mut lines = script.lines().filter_map(|line| line.strip_prefix("#!"));
    lines.any(|line| line.trim() == "share")
}

/// An empty folder for the machine of a script.
pub fn new_share(path: &Path) -> Result<PathBuf> {
    if path.exists() {
        // A script that failed may have left the folder locked.
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        fs::remove_dir_all(path)?;
    }
    fs::create_dir_all(path)?;
    Ok(path.to_owned())
}

/// A package of the default generation of `image`.
fn update_package(image: &Path, version: &str, flaw: Option<Flaw>) -> Result<Vec<u8>> {
    let mut parts = package::Parts::read(image, Some(version))?;
    parts.notes_de = vec![
        "Aktualisieren aus dem Austauschordner, sicher auch bei Stromausfall.".into(),
        "Startet eine neue Version nicht, läuft wieder die alte.".into(),
    ];
    parts.notes_en = vec![
        "Update from the exchange folder, safe against a power cut.".into(),
        "If a new version does not start, the old one runs again.".into(),
    ];
    if flaw == Some(Flaw::Broken) {
        parts.core = halting_core();
    }
    let seed = match flaw {
        Some(Flaw::Foreign) => [1; 32],
        _ => TEST_SEED,
    };
    let mut file = parts.sign(seed)?;
    match flaw {
        Some(Flaw::Damaged) => {
            let last = file.last_mut().context("empty package")?;
            *last ^= 1;
        }
        Some(Flaw::Unsigned) => {
            let files = parts.core.len() + parts.bundle.len();
            let at = file.len() - files - 64;
            file[at..at + 64].fill(0);
        }
        _ => {}
    }
    Ok(file)
}

/// A piece named after its file.
fn piece(path: &Path, seconds: u32) -> Result<Vec<u8>> {
    let title = path.file_stem().and_then(|stem| stem.to_str());
    let piece = tone::Piece {
        title: title.context("a name")?,
        artist: "Synordel Prüfklang",
        seconds,
        rate: 44_100,
    };
    Ok(match path.extension().and_then(|e| e.to_str()) {
        Some("wav") => tone::wav(&piece),
        Some("flac") => tone::flac(&piece),
        Some("mp3") => tone::mp3(&piece),
        _ => bail!("expected a name ending in wav, flac or mp3"),
    })
}

/// Writes into the shared folder, never outside of it.
fn put(share: &Path, name: &str, content: &Content) -> Result<()> {
    let inside = Path::new(name)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    ensure!(inside, "`{name}` is not a path inside of the folder");
    let path = share.join(name);
    fs::create_dir_all(path.parent().context("no folder")?)?;
    match content {
        Content::Text(text) => fs::write(&path, text)?,
        Content::Bytes(bytes) => fs::write(&path, bytes)?,
        Content::Package(..) => bail!("a package needs a running system"),
        Content::Tone(seconds) => fs::write(&path, piece(&path, *seconds)?)?,
        Content::CutTone(seconds) => {
            let whole = piece(&path, *seconds)?;
            fs::write(&path, &whole[..whole.len() / 3 * 2])?;
        }
        Content::Size(size) => {
            let mut bytes = Vec::with_capacity(*size as usize);
            bytes.extend((0..*size).map(|at| (at % 251) as u8));
            fs::write(&path, bytes)?;
        }
        Content::Many(count) => {
            for number in 1..=*count {
                let file = share.join(format!("{name} {number}.txt"));
                fs::write(file, format!("{name} {number}\n"))?;
            }
        }
        Content::Copy(from) => {
            fs::copy(paths::root().join(from), &path)
                .with_context(|| format!("cannot copy {from}"))?;
        }
        Content::Link(target) => symlink(target, &path)?,
        Content::Locked => {
            fs::write(&path, "locked")?;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o0))?;
        }
    }
    Ok(())
}

/// Files the export has staged and neither named nor removed.
fn leftovers(folder: &Path) -> Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            found.append(&mut leftovers(&entry.path())?);
        } else if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".synordel-part-")
        {
            found.push(entry.path());
        }
    }
    Ok(found)
}

/// Splits a script into (source text, step).
fn parse(source: &str) -> Result<Vec<(String, Step)>> {
    let mut steps = Vec::new();
    for words in tokens(source)? {
        let text = words.join(" ");
        let step = step(&words).with_context(|| format!("step `{text}`"))?;
        steps.push((text, step));
    }
    Ok(steps)
}

/// Words of every step; quotes keep spaces and `;`, `\` escapes a character
/// inside them (`\n` = new line).
fn tokens(source: &str) -> Result<Vec<Vec<String>>> {
    let mut steps = vec![Vec::new()];
    let mut word: Option<String> = None;
    let mut characters = source.chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => {
                let word = word.get_or_insert_default();
                loop {
                    match characters.next().context("missing closing quote")? {
                        '"' => break,
                        '\\' => match characters.next().context("missing closing quote")? {
                            'n' => word.push('\n'),
                            't' => word.push('\t'),
                            other => word.push(other),
                        },
                        other => word.push(other),
                    }
                }
            }
            '#' if word.is_none() => {
                // The comment ends with the line, and so does the step.
                for skipped in characters.by_ref() {
                    if skipped == '\n' {
                        break;
                    }
                }
                steps.push(Vec::new());
            }
            '\n' | ';' | ' ' | '\t' | '\r' => {
                steps.last_mut().expect("not empty").extend(word.take());
                if matches!(character, '\n' | ';') {
                    steps.push(Vec::new());
                }
            }
            other => word.get_or_insert_default().push(other),
        }
    }
    steps.last_mut().expect("not empty").extend(word);
    steps.retain(|step| !step.is_empty());
    Ok(steps)
}

fn step(words: &[String]) -> Result<Step> {
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let point = |x: &str, y: &str| -> Result<Point> {
        Ok((
            x.parse().context("expected X Y in pixels")?,
            y.parse().context("expected X Y in pixels")?,
        ))
    };
    let click = |x, y, button: &str, count| -> Result<Step> {
        ensure!(
            ["left", "right", "middle"].contains(&button),
            "unknown button `{button}`"
        );
        Ok(Step::Click(point(x, y)?, button.to_owned(), count))
    };
    Ok(match words[..] {
        ["wait", time] => Step::Wait(duration(time)?),
        ["wait-line", text] => Step::WaitLine(text.to_owned(), Duration::from_secs(30)),
        ["wait-line", text, time] => Step::WaitLine(text.to_owned(), duration(time)?),
        ["wait-seen", text] => Step::WaitSeen(text.to_owned(), Duration::from_secs(30)),
        ["wait-seen", text, time] => Step::WaitSeen(text.to_owned(), duration(time)?),
        ["count", text, number] => Step::Count(
            text.to_owned(),
            number.parse().context("expected a number")?,
        ),
        ["wait-exit"] => Step::WaitExit(Duration::from_secs(30)),
        ["wait-exit", time] => Step::WaitExit(duration(time)?),
        ["again"] => Step::Again(Duration::from_secs(30)),
        ["again", time] => Step::Again(duration(time)?),
        ["settle"] => Step::Settle(Duration::from_secs(10)),
        ["settle", time] => Step::Settle(duration(time)?),
        ["key", chord] => Step::Key(keyboard::chord(chord)?),
        ["hold", chord, time] => Step::Hold(keyboard::chord(chord)?, duration(time)?),
        ["type", text] => Step::Type(text.to_owned()),
        ["put", name, text] => Step::Put(name.to_owned(), Content::Text(text.to_owned())),
        ["put-size", name, size] => Step::Put(
            name.to_owned(),
            Content::Size(size.parse().context("expected bytes")?),
        ),
        ["put-many", name, count] => Step::Put(
            name.to_owned(),
            Content::Many(count.parse().context("expected a number")?),
        ),
        ["put-copy", name, from] => Step::Put(name.to_owned(), Content::Copy(from.to_owned())),
        ["put-link", name, target] => Step::Put(name.to_owned(), Content::Link(target.to_owned())),
        ["put-locked", name] => Step::Put(name.to_owned(), Content::Locked),
        ["put-tone", name, seconds] => Step::Put(
            name.to_owned(),
            Content::Tone(seconds.parse().context("expected seconds")?),
        ),
        ["put-cut-tone", name, seconds] => Step::Put(
            name.to_owned(),
            Content::CutTone(seconds.parse().context("expected seconds")?),
        ),
        ["put-package", name, version] => {
            Step::Put(name.to_owned(), Content::Package(version.to_owned(), None))
        }
        ["put-package", name, version, flaw] => {
            let flaw = match flaw {
                "unsigned" => Flaw::Unsigned,
                "foreign" => Flaw::Foreign,
                "damaged" => Flaw::Damaged,
                "broken" => Flaw::Broken,
                _ => bail!("`{flaw}` is no flaw of a package"),
            };
            Step::Put(
                name.to_owned(),
                Content::Package(version.to_owned(), Some(flaw)),
            )
        }
        ["remove", name] => Step::Remove(name.to_owned()),
        ["same", one, other] => Step::Same(one.to_owned(), other.to_owned()),
        ["holds", name, text] => Step::Holds(name.to_owned(), text.to_owned()),
        ["absent", name] => Step::Absent(name.to_owned()),
        ["no-leftovers"] => Step::NoLeftovers,
        ["lock", name] => Step::Lock(name.to_owned(), true),
        ["unlock", name] => Step::Lock(name.to_owned(), false),
        ["layout", "de"] => Step::Layout(Layout::De),
        ["layout", "us"] => Step::Layout(Layout::Us),
        ["move", x, y] => Step::Move(point(x, y)?),
        ["click", x, y] => click(x, y, "left", 1)?,
        ["click", x, y, button] => click(x, y, button, 1)?,
        ["double-click", x, y] => click(x, y, "left", 2)?,
        ["double-click", x, y, button] => click(x, y, button, 2)?,
        ["drag", x1, y1, x2, y2] => {
            Step::Drag(point(x1, y1)?, point(x2, y2)?, Duration::from_millis(300))
        }
        ["drag", x1, y1, x2, y2, time] => {
            Step::Drag(point(x1, y1)?, point(x2, y2)?, duration(time)?)
        }
        ["scroll", x, y, lines] => {
            Step::Scroll(point(x, y)?, lines.parse().context("expected lines")?)
        }
        ["nudge", x, y] => Step::Nudge(
            x.parse().context("expected DX DY")?,
            y.parse().context("expected DX DY")?,
        ),
        ["resize", size] => {
            let (width, height) =
                synordel_boot::video::parse_size(size).context("expected WIDTHxHEIGHT")?;
            Step::Resize(width.try_into()?, height.try_into()?)
        }
        ["plug", device, name] => Step::Plug(device.to_owned(), name.to_owned()),
        ["unplug", name] => Step::Unplug(name.to_owned()),
        ["screenshot", name] => {
            ensure!(
                !name.contains("..") && !name.starts_with('/'),
                "expected a name inside the output directory"
            );
            Step::Screenshot(name.trim_end_matches(".png").to_owned())
        }
        ["cut-power"] => Step::CutPower,
        ["listen"] => Step::Listen,
        ["silent"] => Step::Silent,
        ["heard", least, most, low, high, ref rest @ ..] => {
            let pause = rest.first() == Some(&"pause");
            let rest = &rest[usize::from(pause)..];
            ensure!(rest.len() <= 1, "too many arguments");
            Step::Heard {
                seconds: (duration(least)?, duration(most)?),
                peak: (
                    low.parse().context("expected percent")?,
                    high.parse().context("expected percent")?,
                ),
                pause,
                timeout: rest
                    .first()
                    .map_or(Ok(Duration::from_secs(30)), |t| duration(t))?,
            }
        }
        ["quiet"] => Step::Quiet(Duration::from_secs(5)),
        ["quiet", time] => Step::Quiet(duration(time)?),
        _ => bail!("unknown step or wrong arguments, see `cargo xtask shot --help`"),
    })
}

/// `500ms`, `2s`, `1.5s`
fn duration(text: &str) -> Result<Duration> {
    let (number, unit) = match text.strip_suffix("ms") {
        Some(number) => (number, 0.001),
        None => (text.strip_suffix('s').unwrap_or(text), 1.0),
    };
    let number: f64 = number
        .parse()
        .with_context(|| format!("`{text}` is no time, expected 500ms or 2s"))?;
    ensure!(
        (0.0..=3600.0).contains(&(number * unit)),
        "at most one hour"
    );
    Ok(Duration::from_secs_f64(number * unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(source: &str) -> Vec<Step> {
        parse(source)
            .unwrap()
            .into_iter()
            .map(|(_, step)| step)
            .collect()
    }

    #[test]
    fn scripts() {
        let script =
            "# comment; key x\nwait 1.5s; type \"a; \\\"b\\\"\\n #1\"  # more\n\nclick 3 4 right";
        assert_eq!(
            steps(script),
            [
                Step::Wait(Duration::from_millis(1500)),
                Step::Type("a; \"b\"\n #1".to_owned()),
                Step::Click((3, 4), "right".to_owned(), 1),
            ]
        );
        assert_eq!(steps("type \"\""), [Step::Type(String::new())]);
        assert_eq!(
            steps("wait-line \"desktop ready\" 500ms;screenshot a.png"),
            [
                Step::WaitLine("desktop ready".to_owned(), Duration::from_millis(500)),
                Step::Screenshot("a".to_owned()),
            ]
        );
    }

    #[test]
    fn changes_of_the_system() {
        let changes =
            Changes::read("#! only init\n#! with a.toml\n# text\n#! without shell note\nwait 1s");
        assert_eq!(changes.only, ["init"]);
        assert_eq!(changes.with, ["a.toml"]);
        assert_eq!(changes.without, ["shell", "note"]);
        assert_eq!(Changes::read("wait 1s # with x"), Changes::default());
        assert_eq!(network("#! network").unwrap(), Some(0));
        assert_eq!(network("#! network ahead=60").unwrap(), Some(60));
        assert_eq!(network("#! only init\n# network").unwrap(), None);
        assert!(network("#! network now").is_err());
        assert!(parse("#! with a.toml\n").unwrap().is_empty());
    }

    #[test]
    fn mistakes_are_reported() {
        for script in [
            "jump",
            "click 1",
            "click 1 2 side",
            "wait soon",
            "key ctrl+",
            "type \"open",
            "screenshot ../x",
            "layout fr",
            "hold a",
            "plug mouse",
        ] {
            assert!(parse(script).is_err(), "{script}");
        }
    }

    #[test]
    fn tablet_hits_the_pixel() {
        for size in [800, 1280, 1600, 1920, 2560] {
            for pixel in [0, 1, size / 3, size - 2, size - 1] {
                assert_eq!(tablet(pixel, size) * size / 32768, pixel);
            }
        }
    }
}
