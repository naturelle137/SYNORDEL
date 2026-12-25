//! Suite `update`: the writes of a real installation in the running system are
//! recorded, and a loss of power is played at random moments of them. Every
//! disk left behind has a version to start, and some of them are started.

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, anyhow, ensure};
use synordel_store::run_ready;
use synordel_update::{Broken, Disk, SECTOR, System};

use super::storage::{Entry, Random, entries};
use super::{Runner, Suite};
use crate::keyboard::Layout;
use crate::session::Session;
use crate::shot;

/// Moments at which the power fails, besides each flush.
const MOMENTS: usize = 120;

/// Installs a package through the configuration, as a user does.
const INSTALL: &str = r#"
wait-line "synordel: desktop ready" 60s
settle
key esc
settle
put-package "synordel-9.9.9.update" 9.9.9
click 28 728
wait-line "synordel: ready configuration"
settle
key ctrl+9
wait 3s
click 507 341
wait-line "version 9.9.9 installed as generation 2" 60s
"#;

/// A disk in memory that is only read.
struct Left<'a>(&'a [u8]);

impl Disk for Left<'_> {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }

    async fn read(&self, lba: u64, data: &mut [u8]) -> Result<(), Broken> {
        let at = usize::try_from(lba).map_err(|_| Broken)? * SECTOR;
        data.copy_from_slice(self.0.get(at..at + data.len()).ok_or(Broken)?);
        Ok(())
    }

    async fn write(&self, _: u64, _: &[u8]) -> Result<(), Broken> {
        Err(Broken)
    }

    async fn flush(&self) -> Result<(), Broken> {
        Err(Broken)
    }
}

/// The generation the loader starts and its alternative are whole. Returns the
/// former.
fn examine(disk: &[u8]) -> Result<u32> {
    let left = Left(disk);
    let examine = async {
        let failed = |error| anyhow!("{error:?}");
        let system = System::open(&left).await.map_err(failed)?;
        let (default, fallback) = system.generations();
        for number in [Some(default), fallback].into_iter().flatten() {
            let whole = system.verify_generation(number).await;
            whole.map_err(|error| anyhow!("generation {number}: {error:?}"))?;
        }
        Ok(default)
    };
    run_ready(examine).context("the disk waits for something")?
}

impl Runner<'_> {
    pub(super) fn update(&mut self) {
        self.boot(Suite::Update, "power-cuts", Runner::cuts_during_an_update);
    }

    fn cuts_during_an_update(&self, log: &mut String) -> Result<()> {
        let record = self.directory.join("update-writes.log");
        if record.exists() {
            fs::remove_file(&record)?;
        }
        // QEMU wants the file to be there.
        fs::File::create(&record)?;
        let before = self.directory.join("update-before.img");
        let pictures = self.directory.join("update");
        let mut options = self.options.machine.session("test", &self.image);
        options.system_log = Some(record.clone());
        options.without_sound = true;
        options.share = Some(shot::new_share(&pictures.join("share"))?);
        let mut session = Session::start(&options)?;
        // The guest has not written yet.
        fs::copy(session.system_image(), &before)?;
        let patience = self.options.machine.patience();
        let played = shot::play(&mut session, INSTALL, Layout::De, patience, &pictures);
        thread::sleep(Duration::from_millis(500));
        session.cut_power();
        log.push_str(session.log()?);
        played?;

        let recorded = fs::read(&record)?;
        let entries = entries(&recorded)?;
        let flushes = entries.iter().filter(|e| matches!(e, Entry::Flush)).count();
        // One after each step that has written: without them the order of the
        // writes would mean nothing.
        ensure!(flushes >= 5, "only {flushes} flushes recorded");

        let mut random = Random::new(log);
        let mut moments: Vec<usize> = (0..MOMENTS)
            .map(|_| random.below(entries.len() as u64) as usize)
            .collect();
        // Around each flush the order of the writes matters most.
        for (index, entry) in entries.iter().enumerate() {
            if matches!(entry, Entry::Flush) {
                moments.extend([index, index + 1]);
            }
        }
        moments.sort_unstable();
        moments.dedup();
        let mut disk = fs::read(&before)?;
        let mut pending: Vec<(usize, &[u8])> = Vec::new();
        let mut started = Vec::new();
        let mut save = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if moments.binary_search(&index).is_ok() {
                // Some of what is under way arrives, in any order.
                let share = random.below(101);
                let mut lost = Vec::new();
                for &(at, data) in &pending {
                    for (part, sector) in data.chunks(SECTOR).enumerate() {
                        if random.below(100) < share {
                            let at = at + part * SECTOR;
                            lost.push((at, disk[at..at + sector.len()].to_vec()));
                            disk[at..at + sector.len()].copy_from_slice(sector);
                        }
                    }
                }
                let next = examine(&disk).with_context(|| format!("write {index}"))?;
                // The first disk of each version and the last one of all.
                if !started.contains(&next) {
                    started.push(next);
                    let path = self.directory.join(format!("update-cut-{index}.img"));
                    fs::write(&path, &disk)?;
                    save.push((path, next));
                }
                for (at, old) in lost.into_iter().rev() {
                    disk[at..at + old.len()].copy_from_slice(&old);
                }
            }
            match entry {
                Entry::Write { at, data } => pending.push((usize::try_from(*at)?, data)),
                Entry::Flush => {
                    for (at, data) in pending.drain(..) {
                        disk[at..at + data.len()].copy_from_slice(data);
                    }
                }
            }
        }
        ensure!(examine(&disk)? == 2, "the new version is not next");
        // The new one is next only once the last sector of the switch is there,
        // which a random moment may or may not see: the last disk has it.
        ensure!(started.first() == Some(&1), "seen generations {started:?}");
        let last = self.directory.join("update-cut-last.img");
        fs::write(&last, &disk)?;
        save.push((last, 2));
        for (image, generation) in &save {
            self.starts(image, *generation, log)?;
            fs::remove_file(image)?;
        }
        log.push_str(&format!(
            "test update::{} moments of {} writes and flushes ... ok\n",
            moments.len(),
            entries.len()
        ));
        fs::remove_file(&before)?;
        fs::remove_file(&record)?;
        Ok(())
    }

    fn starts(&self, image: &Path, generation: u32, log: &mut String) -> Result<()> {
        let mut options = self.options.machine.session("test", image);
        options.without_sound = true;
        let mut session = Session::start(&options)?;
        let entering = format!("entering core generation {generation}");
        let result = session
            .wait_seen(&entering, self.timeout())
            .and_then(|()| session.wait_seen("synordel: desktop ready", self.timeout()));
        log.push_str(session.log()?);
        result
    }
}
