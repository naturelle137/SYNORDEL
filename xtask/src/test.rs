//! `cargo xtask test`: boots the system in several ways and checks what it
//! does.
//!
//! - `loader`: generations, fallback, display modes, error screen
//! - `core`: self test of the kernel (`core-selftest`)
//! - `abi`: system calls and component runtime, from programs that take the
//!   place of `init`
//! - `storage`: the object store across losses of power
//! - `update`: an installation across losses of power
//! - `system`: the tests of `components/testsuite` in the running system, then
//!   one boot for every script in `tests/system/*.steps` (steps of `cargo
//!   xtask shot`)
//!
//! `test system notes` runs one boot of a suite, `test storage` a whole one.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail, ensure};
use clap::{Args, ValueEnum};
use serde::Serialize;
use synordel_abi::boot::KERNEL_BASE;
use synordel_boot::config::{BootConfig, Tries};
use synordel_boot::splash;

use crate::image::{self, Generation};
use crate::keyboard::{self, Layout};
use crate::qemu::is_success;
use crate::session::{self, MachineOptions, Picture, Session};
use crate::symbols::Symbols;
use crate::{bundle, compile, paths, shot, system};

mod storage;
mod update;

/// Suite `abi`: name of the boot and crate that takes the place of `init`.
const INIT_TESTS: [(&str, &str); 2] = [
    ("syscalls", "synordel-abi-test"),
    ("runtime", "synordel-rt-test"),
];
/// Devices for the drivers in `system/test.toml`.
const TEST_DEVICES: [&str; 2] = ["edu,dma_mask=0xffffffffffffffff", "igb,romfile="];
/// A disk without partitions for tests of its driver, in MiB, with blocks of
/// another size than the data disk.
const TEST_DISK_SIZE: u64 = 1024;
const TEST_DISK: &str = "serial=SYNORDEL-TEST,logical_block_size=4096,physical_block_size=4096";
/// `components/testsuite` shows its picture; see `check_test_picture`.
const TEST_PICTURE: &str = "synordel: test picture";
/// The component manager's last words.
const POWER_OFF: &str = "synordel: power off";
/// The loader's last words.
const ENTERING: &str = "loader: entering core generation";

/// The same for a machine with more than the usual options.
fn run_session<T>(
    options: &session::Options,
    log: &mut String,
    check: impl FnOnce(&mut Session) -> Result<T>,
) -> Result<T> {
    let mut session = Session::start(options)?;
    let result = check(&mut session);
    log.push_str(session.log()?);
    result
}

#[derive(Args)]
#[group(skip)]
pub struct Options {
    #[command(flatten)]
    compile: compile::Options,
    #[command(flatten)]
    machine: MachineOptions,
    /// Suites (loader, core, abi, storage, update, system), each optionally followed
    /// by names of its boots, such as `system notes`; default: all.
    #[arg(value_name = "SUITE [NAME]")]
    selection: Vec<String>,
    /// Time limit for one boot in seconds, without the firmware.
    #[arg(long, default_value_t = 60)]
    timeout: u64,
    /// Machines at the same time for the scripts; default: half as many as
    /// there are processors, at most three.
    #[arg(long, value_name = "N")]
    jobs: Option<usize>,
    /// Summary for programs; default `<target>/synordel/test/summary.json`.
    #[arg(long, value_name = "FILE")]
    json: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
enum Suite {
    Loader,
    Core,
    Abi,
    Storage,
    Update,
    System,
}

#[derive(Serialize)]
struct Summary {
    passed: bool,
    boots: Vec<Boot>,
}

/// Result of one start of the machine (or a short series of them).
#[derive(Serialize)]
struct Boot {
    suite: Suite,
    name: String,
    passed: bool,
    error: Option<String>,
    seconds: f64,
    /// Results that the guest has reported.
    tests: Vec<Report>,
    log: PathBuf,
}

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
struct Report {
    name: String,
    outcome: Outcome,
    detail: String,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum Outcome {
    Ok,
    Failed,
    Skipped,
}

/// Which suites to run, and of each which boots; no names = all of them.
fn select(words: &[String]) -> Result<Vec<(Suite, Vec<String>)>> {
    let mut chosen: Vec<(Suite, Vec<String>)> = Vec::new();
    for word in words {
        match (Suite::from_str(word, false), chosen.last_mut()) {
            (Ok(suite), _) => chosen.push((suite, Vec::new())),
            (Err(_), Some((_, names))) => names.push(word.clone()),
            (Err(_), None) => {
                bail!("`{word}` is no suite, expected loader, core, abi, storage, update or system")
            }
        }
    }
    if chosen.is_empty() {
        let all = Suite::value_variants().iter();
        chosen = all.map(|&suite| (suite, Vec::new())).collect();
    }
    Ok(chosen)
}

pub fn test(options: &Options) -> Result<()> {
    // Mistakes are reported before anything is compiled.
    let selection = select(&options.selection)?;
    let image = options.machine.image(&options.compile)?;
    let directory = paths::output().join("test");
    fs::create_dir_all(&directory)?;
    let mut runner = Runner {
        options,
        image,
        directory,
        boots: Vec::new(),
        wanted: Vec::new(),
        offered: Vec::new(),
    };
    for (suite, names) in selection {
        runner.wanted = names;
        runner.offered.clear();
        match suite {
            Suite::Loader => runner.loader(),
            Suite::Core => runner.core(),
            Suite::Abi => runner.abi(),
            Suite::Storage => runner.storage(),
            Suite::Update => runner.update(),
            Suite::System => runner.system()?,
        }
        if let Some(name) = missing(&runner.wanted, &runner.offered) {
            let suite = format!("{suite:?}").to_lowercase();
            bail!(
                "the suite {suite} has no `{name}`, only {}",
                runner.offered.join(", ")
            );
        }
    }

    let summary = Summary {
        passed: runner.boots.iter().all(|boot| boot.passed),
        boots: runner.boots,
    };
    let file = options
        .json
        .clone()
        .unwrap_or_else(|| runner.directory.join("summary.json"));
    fs::write(&file, serde_json::to_string_pretty(&summary)?)
        .with_context(|| format!("cannot write {}", file.display()))?;
    let failed = summary.boots.iter().filter(|boot| !boot.passed).count();
    println!(
        "{} of {} boots passed, summary: {}",
        summary.boots.len() - failed,
        summary.boots.len(),
        file.display()
    );
    ensure!(failed == 0, "{failed} boots failed");
    Ok(())
}

/// One file of `tests/system`.
struct Script {
    name: String,
    text: String,
    image: Result<PathBuf>,
}

struct Runner<'a> {
    options: &'a Options,
    image: PathBuf,
    directory: PathBuf,
    boots: Vec<Boot>,
    /// Names chosen from the running suite; empty = all.
    wanted: Vec<String>,
    /// Names the running suite has.
    offered: Vec<String>,
}

/// Whether the name is to run.
fn is_wanted(wanted: &[String], name: &str) -> bool {
    wanted.is_empty() || wanted.iter().any(|own| own == name)
}

/// Whether a script is only run when it is named: `#! manual`.
fn is_manual(script: &str) -> bool {
    let mut lines = script.lines().filter_map(|line| line.strip_prefix("#!"));
    lines.any(|line| line.trim() == "manual")
}

/// The first chosen name that the suite does not have.
fn missing<'a>(wanted: &'a [String], offered: &[String]) -> Option<&'a String> {
    wanted.iter().find(|name| !offered.contains(name))
}

impl Runner<'_> {
    fn timeout(&self) -> Duration {
        Duration::from_secs(self.options.timeout) * self.options.machine.patience()
    }

    /// Runs one test. `run` appends everything the machine says to its last
    /// argument, also if it fails.
    fn boot(
        &mut self,
        suite: Suite,
        name: &str,
        run: impl FnOnce(&Self, &mut String) -> Result<()>,
    ) {
        self.offered.push(name.to_owned());
        if !is_wanted(&self.wanted, name) {
            return;
        }
        let boot = self.run(suite, name, run);
        self.boots.push(boot);
    }

    fn run(
        &self,
        suite: Suite,
        name: &str,
        run: impl FnOnce(&Self, &mut String) -> Result<()>,
    ) -> Boot {
        let start = Instant::now();
        let mut log = String::new();
        let mut result = run(self, &mut log);
        let tests: Vec<Report> = reports(&log).collect();
        let failed = tests
            .iter()
            .filter(|test| test.outcome == Outcome::Failed)
            .count();
        if result.is_ok() && failed > 0 {
            result = Err(anyhow::anyhow!("{failed} tests failed"));
        }
        let title = format!("{suite:?}").to_lowercase();
        let path = self.directory.join(format!("{title}-{name}.log"));
        if let Err(error) = fs::write(&path, &log) {
            eprintln!("cannot write {}: {error}", path.display());
        }
        let boot = Boot {
            suite,
            name: name.to_owned(),
            passed: result.is_ok(),
            error: result.err().map(|error| format!("{error:#}")),
            seconds: (start.elapsed().as_secs_f64() * 100.0).round() / 100.0,
            tests,
            log: path,
        };
        print(&boot, &title, &log);
        if !boot.passed && suite != Suite::Loader && self.options.machine.image.is_none() {
            let kernel = compile::kernel(&self.options.compile);
            // Only an aid: the failure itself is reported above.
            let names = Symbols::read(&kernel).map(|symbols| symbols.explain(&log));
            for line in names.unwrap_or_default() {
                println!("  {line}");
            }
        }
        boot
    }

    /// Starts the machine, runs `check`, keeps the log in any case.
    fn with_session<T>(
        &self,
        image: &Path,
        command_line: Option<&str>,
        log: &mut String,
        check: impl FnOnce(&mut Session) -> Result<T>,
    ) -> Result<T> {
        let mut options = self.options.machine.session("test", image);
        options.command_line = command_line.map(str::to_owned);
        run_session(&options, log, check)
    }

    /// Boots and expects the guest to leave with success.
    fn until_exit(&self, image: &Path, command_line: &str, log: &mut String) -> Result<()> {
        self.with_session(image, Some(command_line), log, |session| {
            let status = session.wait_exit(self.timeout())?;
            check_status(status)?;
            // Status 0 is not only a machine that was switched off, but also
            // one whose processor gave up after a triple fault.
            ensure!(
                status.and_then(|status| status.code()) == Some(33),
                "the machine stopped before the guest was done"
            );
            Ok(())
        })?;
        ensure!(
            reports(log).next().is_some(),
            "the guest has reported no tests"
        );
        Ok(())
    }

    fn core(&mut self) {
        self.boot(Suite::Core, "selftest", |runner, log| {
            runner.until_exit(&runner.image, "core-selftest", log)
        });
    }

    fn abi(&mut self) {
        for (name, package) in INIT_TESTS {
            self.boot(Suite::Abi, name, |runner, log| {
                let program = compile::component(&runner.options.compile, package)?;
                let (loader, mut system) = image::read_system(&runner.image)?;
                // Everything else stays: the runtime test starts components.
                let mut contents = runner.test_contents(&system)?;
                let program = fs::read(&program)
                    .with_context(|| format!("cannot read {}", program.display()))?;
                contents.insert("component/init".to_owned(), program);
                system.bundle = bundle::write(system.number, &contents)?;
                let image = runner.variant("abi.img", &loader, &[system], None)?;
                runner.until_exit(&image, "test", log)
            });
        }
    }

    /// The bundle of `system` with the programs for tests.
    fn test_contents(&self, system: &Generation) -> Result<bundle::Contents> {
        let mut contents = bundle::read(&system.bundle)?;
        for (name, program) in compile::test_components(&self.options.compile)? {
            let program =
                fs::read(&program).with_context(|| format!("cannot read {}", program.display()))?;
            contents.insert(format!("component/{name}"), program);
        }
        Ok(contents)
    }

    /// The complete system tests itself, then switches off.
    fn components(&mut self) {
        self.boot(Suite::System, "components", |runner, log| {
            let (loader, mut system) = image::read_system(&runner.image)?;
            let mut contents = runner.test_contents(&system)?;
            system::add_tests(&mut contents, "system/test.toml")?;
            // One test draws on the display itself; the desktop would paint
            // over it. The shell has scripts of its own.
            // The test of the network card probe wants that card alone.
            system::retain(&mut contents, |id| id != "shell" && id != "e1000e")?;
            system.bundle = bundle::write(system.number, &contents)?;
            let image = runner.variant("system.img", &loader, &[system], None)?;

            let mut options = runner.options.machine.session("test", &image);
            options.command_line = Some("test=system".to_owned());
            options.devices = TEST_DEVICES.map(str::to_owned).to_vec();
            options.disks = vec![(TEST_DISK_SIZE, TEST_DISK.to_owned())];
            let mut session = Session::start(&options)?;
            let result = (|| {
                session.wait_line(TEST_PICTURE, runner.timeout())?;
                check_test_picture(&session.picture()?)?;
                check_status(session.wait_exit(runner.timeout())?)?;
                // The machine was switched off, not left by the kernel.
                let log = session.log()?;
                ensure!(log.contains(POWER_OFF), "no orderly end");
                Ok(())
            })();
            log.push_str(session.log()?);
            result
        });
    }

    fn system(&mut self) -> Result<()> {
        self.components();
        let directory = paths::root().join("tests/system");
        let mut scripts: Vec<PathBuf> = match fs::read_dir(&directory) {
            Ok(entries) => entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| {
                    path.extension()
                        .is_some_and(|extension| extension == "steps")
                })
                .collect(),
            Err(_) => Vec::new(),
        };
        scripts.sort();
        if scripts.is_empty() {
            self.boot(Suite::System, "scripts", |_, _| {
                bail!("no scripts in {}", directory.display())
            });
        }
        let mut jobs = Vec::new();
        for path in scripts {
            let name = path
                .file_stem()
                .and_then(|name| name.to_str())
                .context("script name is not UTF-8")?
                .to_owned();
            self.offered.push(name.clone());
            let text = fs::read_to_string(&path)?;
            if !is_wanted(&self.wanted, &name) || self.wanted.is_empty() && is_manual(&text) {
                continue;
            }
            // One after the other: they compile, and share what they compile.
            let image = shot::Changes::read(&text).apply(
                &self.image,
                &self.options.compile,
                &self.directory.join(format!("script-{name}.img")),
            );
            jobs.push(Script { name, text, image });
        }
        // Measurements need the computer for themselves, and the import of a
        // thousand files would leave the others none.
        let (alone, together): (Vec<Script>, Vec<Script>) = jobs.into_iter().partition(|script| {
            matches!(
                script.name.as_str(),
                "export"
                    | "import"
                    | "speed"
                    | "sound-load"
                    | "player-load"
                    | "player-load-flac"
                    | "player-ten-minutes"
            )
        });
        self.scripts(together, self.machines());
        self.scripts(alone, 1);
        Ok(())
    }

    /// Machines at the same time: a script mostly waits, but a machine without
    /// a processor of its own is late with everything.
    fn machines(&self) -> usize {
        let processors = thread::available_parallelism().map_or(1, usize::from);
        let limit = match self.options.machine.patience() {
            1 => (processors / 2).clamp(1, 3),
            // Software emulation keeps all processors busy.
            _ => 1,
        };
        self.options.jobs.unwrap_or(limit).max(1)
    }

    fn scripts(&mut self, scripts: Vec<Script>, machines: usize) {
        let runner = &*self;
        let waiting = Mutex::new(scripts.into_iter());
        let work = || {
            let mut boots = Vec::new();
            loop {
                let next = waiting.lock().expect("no thread panics").next();
                let Some(script) = next else {
                    return boots;
                };
                boots.push(runner.run(Suite::System, &script.name, |runner, log| {
                    let pictures = runner.directory.join(&script.name);
                    let mut session = runner.options.machine.session("test", &script.image?);
                    session.network = shot::network(&script.text)?;
                    if shot::wants_share(&script.text) {
                        session.share = Some(shot::new_share(&pictures.join("share"))?);
                    }
                    session.without_sound = shot::without_sound(&script.text);
                    session.video = shot::video(&script.text);
                    run_session(&session, log, |session| {
                        let patience = runner.options.machine.patience();
                        shot::play(session, &script.text, Layout::De, patience, &pictures)
                    })
                }));
            }
        };
        let boots: Vec<Boot> = thread::scope(|scope| {
            let threads: Vec<_> = (0..machines).map(|_| scope.spawn(work)).collect();
            let results = threads.into_iter().map(|thread| thread.join());
            results
                .flat_map(|boots| boots.expect("no thread panics"))
                .collect()
        });
        self.boots.extend(boots);
    }

    // ---- loader -----------------------------------------------------------

    /// Writes an image for one test.
    fn variant(
        &self,
        name: &str,
        loader: &[u8],
        generations: &[Generation],
        tries: Option<u32>,
    ) -> Result<PathBuf> {
        let path = self.directory.join(name);
        let config = BootConfig {
            default: generations.first().context("no generation")?.number,
            fallback: generations.get(1).map(|generation| generation.number),
            tries: tries.map_or(Tries::Confirmed, Tries::Left),
            command_line: "",
        };
        image::write_system(&path, loader, generations, &config)?;
        Ok(path)
    }

    /// The loader of the image and generations 2 and 1 with a kernel that
    /// only halts: these tests must not depend on what the real one does.
    fn two_generations(&self) -> Result<(Vec<u8>, [Generation; 2])> {
        let (loader, system) = image::read_system(&self.image)?;
        let numbered = |number| Generation {
            number,
            core: halting_core(),
            bundle: system.bundle.clone(),
        };
        Ok((loader, [numbered(2), numbered(1)]))
    }

    fn loader(&mut self) {
        self.boot(Suite::Loader, "splash", |runner, log| {
            let (loader, generations) = runner.two_generations()?;
            let image = runner.variant("splash.img", &loader, &generations[..1], None)?;
            runner.with_session(&image, None, log, |session| {
                session.wait_line(ENTERING, runner.timeout())?;
                session.screenshot(&runner.directory.join("loader-splash.png"))?;
                check_splash(&session.picture()?, runner.options.machine.size)
            })
        });

        self.boot(Suite::Loader, "video-option", |runner, log| {
            let (loader, generations) = runner.two_generations()?;
            let image = runner.variant("video.img", &loader, &generations[..1], None)?;
            runner.with_session(&image, Some("video=1024x768"), log, |session| {
                session.wait_line(ENTERING, runner.timeout())?;
                check_splash(&session.picture()?, (1024, 768))
            })
        });

        self.boot(Suite::Loader, "damaged-generation", |runner, log| {
            let (loader, generations) = runner.two_generations()?;
            let image = runner.variant("damaged.img", &loader, &generations, None)?;
            image::damage(&image, "synordel/gen-2/system.bundle")?;
            runner.with_session(&image, None, log, |session| {
                session.wait_line("gen-2/system.bundle: damaged", runner.timeout())?;
                session.wait_line("entering core generation 1", runner.timeout())?;
                Ok(())
            })
        });

        self.boot(Suite::Loader, "unconfirmed-generation", |runner, log| {
            let (loader, generations) = runner.two_generations()?;
            let image = runner.variant("unconfirmed.img", &loader, &generations, Some(2))?;
            for expected in [2, 2, 1, 1] {
                let line = format!("{ENTERING} {expected}");
                let next = runner.directory.join("unconfirmed-next.img");
                runner.with_session(&image, None, log, |session| {
                    session.wait_line(ENTERING, runner.timeout())?;
                    // The machine is cut off here, as by a power failure.
                    fs::copy(session.system_image(), &next)?;
                    let started = session.log()?.contains(&line);
                    ensure!(started, "generation {expected} was not started");
                    Ok(())
                })?;
                fs::rename(&next, &image)?;
            }
            Ok(())
        });

        self.boot(Suite::Loader, "error-screen", |runner, log| {
            let (loader, generations) = runner.two_generations()?;
            let image = runner.variant("error.img", &loader, &generations[..1], None)?;
            image::damage(&image, "synordel/gen-2/core.elf")?;
            runner.with_session(&image, None, log, |session| {
                session.wait_line("loader: error: ", runner.timeout())?;
                session.wait_line("Press a key to restart", runner.timeout())?;
                let pictures = runner.directory.join("loader-error-screen.png");
                session.screenshot(&pictures)?;
                ensure!(session.exited()?.is_none(), "restarted without a key");
                // The machine may be gone before QEMU answers; its end counts.
                let _ = session.input(keyboard::stroke(&keyboard::chord("enter")?));
                let status = session.wait_exit(runner.timeout())?;
                ensure!(status.is_some(), "a key does not restart");
                Ok(())
            })
        });
    }
}

fn check_splash(picture: &Picture, size: (u32, u32)) -> Result<()> {
    let (width, height) = (picture.width, picture.height);
    ensure!((width, height) == size, "display is {width}x{height}");
    let layout = splash::Layout::new(width, height);
    let line = |percent: u32| layout.center_x - layout.width / 2 + layout.width * percent / 100;
    for (x, y, color) in [
        (0, 0, splash::INK),
        (width - 1, height - 1, splash::INK),
        // Middle of the lower part of the mark
        (
            layout.center_x,
            layout.mark_y + layout.mark * 3 / 4,
            splash::BLUE,
        ),
        // Just before and after the end of the loader's progress
        (line(28), layout.line_y, splash::BLUE),
        (line(32), layout.line_y + 1, splash::LINE),
    ] {
        let found = picture.pixel(x, y).context("outside of the picture")?;
        ensure!(
            found == color,
            "pixel {x} {y} is {found:06x}, not {color:06x}"
        );
    }
    Ok(())
}

/// Red and blue show whether the bytes of a pixel are in the right order.
fn check_test_picture(picture: &Picture) -> Result<()> {
    let (width, height) = (picture.width, picture.height);
    for (x, y, color) in [
        (0, 0, 0xc0_3020),
        (width / 2 - 1, height - 1, 0xc0_3020),
        (width / 2, 0, 0x20_40c0),
        (width - 1, height - 1, 0x20_40c0),
        // A second, smaller picture inside of the first one
        (100, 50, 0xf0_f0f0),
        (299, 149, 0xf0_f0f0),
        (99, 50, 0xc0_3020),
        (100, 150, 0xc0_3020),
    ] {
        let found = picture.pixel(x, y).context("outside of the picture")?;
        ensure!(
            found == color,
            "pixel {x} {y} is {found:06x}, not {color:06x}"
        );
    }
    Ok(())
}

/// Smallest kernel: one executable segment with `cli; hlt; jmp`.
pub(crate) fn halting_core() -> Vec<u8> {
    const CODE: [u8; 4] = [0xfa, 0xf4, 0xeb, 0xfc];
    const OFFSET: u64 = 4096;
    let mut file = Vec::new();
    file.extend_from_slice(b"\x7fELF\x02\x01\x01");
    file.resize(16, 0);
    // Executable for x86-64, version 1
    file.extend_from_slice(&[2, 0, 62, 0, 1, 0, 0, 0]);
    for value in [KERNEL_BASE, 64, 0] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    // Flags; sizes of header, program header; one program header
    file.extend_from_slice(&[0, 0, 0, 0, 64, 0, 56, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    // PT_LOAD, readable and executable
    file.extend_from_slice(&[1, 0, 0, 0, 5, 0, 0, 0]);
    let size = CODE.len() as u64;
    for value in [OFFSET, KERNEL_BASE, KERNEL_BASE, size, size, 4096] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.resize(OFFSET as usize, 0);
    file.extend_from_slice(&CODE);
    file
}

fn check_status(status: Option<ExitStatus>) -> Result<()> {
    match status {
        None => bail!("time limit reached"),
        Some(status) if is_success(status) => Ok(()),
        Some(status) if status.code() == Some(35) => bail!("the guest reported a failure"),
        Some(status) => bail!("the machine ended with {status}"),
    }
}

fn print(boot: &Boot, title: &str, log: &str) {
    let result = if boot.passed { "ok" } else { "FAILED" };
    let count = |outcome| {
        boot.tests
            .iter()
            .filter(|test| test.outcome == outcome)
            .count()
    };
    let mut details = String::new();
    if !boot.tests.is_empty() {
        details = format!(", {} tests", count(Outcome::Ok));
        for (outcome, word) in [(Outcome::Failed, "failed"), (Outcome::Skipped, "skipped")] {
            if count(outcome) > 0 {
                details += &format!(", {} {word}", count(outcome));
            }
        }
    }
    println!(
        "{title}/{} ... {result} ({:.1} s{details})",
        boot.name, boot.seconds
    );
    let Some(error) = &boot.error else {
        return;
    };
    println!("  {error}");
    for test in boot
        .tests
        .iter()
        .filter(|test| test.outcome == Outcome::Failed)
    {
        println!("  {}: {}", test.name, test.detail);
    }
    println!("  --- end of {}", boot.log.display());
    let lines: Vec<&str> = log.lines().collect();
    for line in &lines[lines.len().saturating_sub(25)..] {
        println!("  {line}");
    }
}

/// Every result in the log. A line that was never finished has the next one
/// glued to it, so each timestamp of the kernel starts a line of its own.
fn reports(log: &str) -> impl Iterator<Item = Report> {
    log.lines().flat_map(split_glued).filter_map(parse_report)
}

fn split_glued(line: &str) -> impl Iterator<Item = &str> {
    let starts = line.match_indices('[').map(|(at, _)| at);
    let mut cuts: Vec<usize> = starts.filter(|&at| is_timestamp(&line[at..])).collect();
    cuts.insert(0, 0);
    cuts.push(line.len());
    (1..cuts.len()).map(move |i| &line[cuts[i - 1]..cuts[i]])
}

/// `[    1.000002] `, as `core/src/log.rs` writes it.
fn is_timestamp(text: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    text.strip_prefix('[')
        .and_then(|text| text.split_once("] "))
        .and_then(|(time, _)| time.trim_start().split_once('.'))
        .is_some_and(|(seconds, micros)| digits(seconds) && micros.len() == 6 && digits(micros))
}

/// `… test <name> ... ok | FAILED: <reason> | skipped: <reason>`
fn parse_report(line: &str) -> Option<Report> {
    let (head, result) = line.split_once(" ... ")?;
    let (prefix, name) = head.rsplit_once("test ")?;
    if name.is_empty() || !(prefix.is_empty() || prefix.ends_with([' ', ':', ']'])) {
        return None;
    }
    let (word, detail) = result.split_once(':').unwrap_or((result, ""));
    let outcome = match word.trim() {
        "ok" => Outcome::Ok,
        "FAILED" => Outcome::Failed,
        "skipped" => Outcome::Skipped,
        _ => return None,
    };
    Some(Report {
        name: name.trim().to_owned(),
        outcome,
        detail: detail.trim().to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn halting_core_is_a_valid_image() {
        let file = halting_core();
        let image = synordel_boot::elf::Image::parse(&file, KERNEL_BASE).unwrap();
        assert_eq!(image.entry, KERNEL_BASE);
        assert_eq!(image.segments().count(), 1);
    }

    #[test]
    fn one_boot_can_be_chosen() {
        let words =
            |text: &str| -> Vec<String> { text.split_whitespace().map(str::to_owned).collect() };
        assert_eq!(
            select(&words("system notes speed core")).unwrap(),
            [
                (Suite::System, words("notes speed")),
                (Suite::Core, Vec::new())
            ]
        );
        assert_eq!(select(&[]).unwrap().len(), Suite::value_variants().len());
        assert!(select(&words("notes")).is_err());
        assert!(is_wanted(&[], "notes"));
        assert!(is_wanted(&words("notes"), "notes"));
        assert!(!is_wanted(&words("notes"), "apps"));
        let offered = words("apps notes");
        assert_eq!(missing(&words("notes"), &offered), None);
        assert_eq!(missing(&words("notes nots"), &offered).unwrap(), "nots");
    }

    #[test]
    fn a_result_glued_to_an_unfinished_line_counts() {
        let names = |log: &str| -> Vec<String> { reports(log).map(|r| r.name).collect() };
        for log in [
            "[    1.000000] a: reading ... [    1.000001] b: test one ... ok",
            "[    1.000000] a: test cut ... [12345.000001] b: test one ... ok",
            "[    1.000000] a: test cut ... o[    1.000001] b: test one ... ok",
            "loader: half[    1.000001] b: test one ... ok",
        ] {
            assert_eq!(names(log), ["one"], "{log}");
        }
        // The unfinished line comes second.
        let log = "[    1.000000] b: test one ... ok[    1.000001] a: half a li";
        assert_eq!(names(log), ["one"]);
        let log = "[    1.0000] b: test one ... FAILED: got [3] ... ok";
        let report: Vec<Report> = reports(log).collect();
        assert_eq!(report.len(), 1);
        assert_eq!(report[0].outcome, Outcome::Failed);
        assert_eq!(report[0].detail, "got [3] ... ok");
    }

    #[test]
    fn single_reports() {
        let report = |line| parse_report(line).map(|r| (r.name, r.outcome, r.detail));
        assert_eq!(
            report("[0.12] core: test mm::frames ... ok"),
            Some(("mm::frames".into(), Outcome::Ok, String::new()))
        );
        assert_eq!(
            report("test ipc call ... FAILED: got 3: expected 4"),
            Some((
                "ipc call".into(),
                Outcome::Failed,
                "got 3: expected 4".into()
            ))
        );
        assert_eq!(report("starting the latest thing ... ok"), None);
        assert_eq!(report("test x ... running"), None);
        assert_eq!(report("loader: display 1280x800"), None);
    }
}
