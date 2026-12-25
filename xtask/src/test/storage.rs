//! Suite `storage`: the object store when the power goes.
//!
//! The component `test-load` (`components/testsuite/src/load.rs`) writes, says
//! what was stored, and checks at the next start what it finds.
//!
//! - `power-cut`: the machine is killed again and again with the same data
//!   disk. Shows that everything that was answered is there.
//! - `lost-writes`: QEMU records every write and flush. For many moments the
//!   disk is put together as it could look after a loss of power at that very
//!   moment, with only a part of what was not flushed, and examined with the
//!   engine of the store. Some of these disks are booted.
//! - `bad-sector`: QEMU refuses to read the sector under one superblock. The
//!   store opens with everything and reports it.
//! - `no-disk`: the system works without one and says so.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use synordel_store::{BLOCK_SIZE, BlockIo, IoError, Options, Query, Store, Value, run_ready};

use super::{Runner, Suite};
use crate::gpt;
use crate::image::{self, DataOptions};
use crate::session::Session;
use crate::{bundle, system};

/// Times the machine is killed.
const CUTS: u32 = 10;
/// Longest time under load before that.
const LOAD: u64 = 1200;
/// Moments that are examined.
const MOMENTS: usize = 80;
/// How many of them are booted.
const BOOTS: usize = 2;
const VERIFIED: &str = "load: verified";

/// Small generator; the seed is in the log.
pub(super) struct Random(u64);

impl Random {
    pub(super) fn new(log: &mut String) -> Random {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let seed = now.map_or(1, |now| now.as_nanos() as u64) | 1;
        log.push_str(&format!("seed {seed}\n"));
        Random(seed)
    }

    pub(super) fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 8) % end
    }
}

/// Numbers behind `word` in lines such as `load: stored 3 17`, the last one
/// for each worker.
fn numbers(log: &str, word: &str) -> BTreeMap<u64, u64> {
    let mut found = BTreeMap::new();
    for line in log.lines() {
        let Some((_, rest)) = line.split_once(word) else {
            continue;
        };
        let mut words = rest.split_whitespace().map(str::parse);
        if let (Some(Ok(worker)), Some(Ok(number))) = (words.next(), words.next()) {
            found.insert(worker, number);
        }
    }
    found
}

fn check_failures(log: &str) -> Result<()> {
    match log.lines().find(|line| line.contains("load: FAILED")) {
        Some(line) => bail!("{line}"),
        None => Ok(()),
    }
}

impl Runner<'_> {
    pub(super) fn storage(&mut self) {
        self.boot(Suite::Storage, "power-cut", Runner::power_cut);
        self.boot(Suite::Storage, "lost-writes", Runner::lost_writes);
        self.boot(Suite::Storage, "bad-sector", Runner::bad_sector);
        self.boot(Suite::Storage, "no-disk", |runner, log| {
            let mut options = runner.options.machine.session("test", &runner.image);
            options.without_data = true;
            let mut session = Session::start(&options)?;
            let result = session
                .wait_line("store NoDisk", runner.timeout())
                .and_then(|_| session.wait_line("synordel: ready storage", runner.timeout()));
            log.push_str(session.log()?);
            result.map(drop)
        });
    }

    fn load_image(&self) -> Result<std::path::PathBuf> {
        let (loader, mut system) = image::read_system(&self.image)?;
        let mut contents = self.test_contents(&system)?;
        system::add_tests(&mut contents, "system/test-storage.toml")?;
        system.bundle = bundle::write(system.number, &contents)?;
        self.variant("storage.img", &loader, &[system], None)
    }

    /// Boots, lets the load check the disk and work for `load` and until it has
    /// stored `changes`, then cuts the power. Returns the log.
    fn cut(
        &self,
        image: &Path,
        data: &Path,
        record: Option<&Path>,
        load: Duration,
        changes: usize,
        log: &mut String,
    ) -> Result<String> {
        let mut options = self.options.machine.session("test", image);
        options.data = Some(data.to_owned());
        options.data_log = record.map(Path::to_owned);
        let mut session = Session::start(&options)?;
        let verified = session.wait_line(VERIFIED, self.timeout());
        if verified.is_ok() {
            thread::sleep(load);
            let limit = session.now() + self.timeout();
            while session.log()?.matches("load: stored ").count() < changes && session.now() < limit
            {
                session.pause(Duration::from_millis(100));
            }
        }
        session.cut_power();
        let own = session.log()?.to_owned();
        log.push_str(&own);
        check_failures(&own)?;
        verified?;
        Ok(own)
    }

    fn power_cut(&self, log: &mut String) -> Result<()> {
        let image = self.load_image()?;
        let data = self.directory.join("storage-data.img");
        if data.exists() {
            fs::remove_file(&data)?;
        }
        let mut random = Random::new(log);
        let mut stored = BTreeMap::new();
        for round in 0..=CUTS {
            // The last start only checks.
            let load = if round < CUTS { random.below(LOAD) } else { 0 };
            let load = Duration::from_millis(load);
            let own = self.cut(&image, &data, None, load, 0, log)?;
            let found = numbers(&own, "load: found ");
            ensure!(round == 0 || !found.is_empty(), "nothing was found");
            for (worker, number) in &stored {
                let now = found.get(worker).copied().unwrap_or(0);
                ensure!(
                    // More may have been written: without an answer, or the
                    // serial port was behind. The load has checked the content.
                    now >= *number,
                    "start {round}: worker {worker} is at {now}, but {number} was stored"
                );
            }
            stored = found;
            stored.extend(numbers(&own, "load: stored "));
        }
        let total: u64 = stored.values().sum();
        log.push_str(&format!(
            "test storage::{CUTS} losses of power after {total} changes ... ok\n"
        ));
        fs::remove_file(&data)?;
        Ok(())
    }

    /// A sector under one superblock cannot be read, then under the other:
    /// the store opens with everything in it and says so.
    fn bad_sector(&self, log: &mut String) -> Result<()> {
        let image = self.load_image()?;
        let data = self.directory.join("storage-data.img");
        if data.exists() {
            fs::remove_file(&data)?;
        }
        let load = Duration::from_millis(200);
        let first = self.cut(&image, &data, None, load, 6, log)?;
        let mut stored = numbers(&first, "load: stored ");
        for block in [0, 16] {
            let mut options = self.options.machine.session("test", &image);
            options.data = Some(data.clone());
            options.unreadable = vec![gpt::store_sector(block)];
            let mut session = Session::start(&options)?;
            let result = session
                .wait_line("BadSector", self.timeout())
                .and_then(|_| session.wait_line(VERIFIED, self.timeout()));
            session.cut_power();
            let own = session.log()?.to_owned();
            log.push_str(&own);
            check_failures(&own)?;
            result?;
            let found = numbers(&own, "load: found ");
            for (worker, number) in &stored {
                let now = found.get(worker).copied().unwrap_or(0);
                ensure!(now >= *number, "worker {worker} is at {now}, not {number}");
            }
            stored = found;
            stored.extend(numbers(&own, "load: stored "));
        }
        log.push_str("test storage::an unreadable sector under either superblock ... ok\n");
        fs::remove_file(&data)?;
        Ok(())
    }

    fn lost_writes(&self, log: &mut String) -> Result<()> {
        let image = self.load_image()?;
        let data = self.directory.join("storage-data.img");
        let record = self.directory.join("storage-writes.log");
        for file in [&data, &record] {
            if file.exists() {
                fs::remove_file(file)?;
            }
        }
        // QEMU wants the file to be there.
        fs::File::create(&record)?;
        // Enough to lose something of, also with a slow disk below.
        let load = Duration::from_secs(1);
        self.cut(&image, &data, Some(&record), load, 60, log)?;
        let recorded = fs::read(&record)?;
        let entries = entries(&recorded)?;
        fs::remove_file(&record)?;
        fs::remove_file(&data)?;

        let mut random = Random::new(log);
        let mut moments: Vec<usize> = (0..MOMENTS)
            .map(|_| random.below(entries.len() as u64) as usize)
            .collect();
        moments.sort_unstable();
        let mut disk = Disk::default();
        let mut examined = 0;
        let mut newest = 0;
        for (index, entry) in entries.iter().enumerate() {
            while moments.get(examined) == Some(&index) {
                disk.lose_power(&mut random);
                newest = disk
                    .examine()
                    .with_context(|| format!("moment {index} of {}", entries.len()))?;
                examined += 1;
                // The last ones have the most in them.
                if examined + BOOTS > MOMENTS {
                    disk.save(&data)?;
                    self.cut(&image, &data, None, Duration::ZERO, 0, log)?;
                    fs::remove_file(&data)?;
                }
            }
            disk.apply(entry);
        }
        // Otherwise the flushes are missing and nothing was shown.
        ensure!(disk.generation > 20, "only {} flushed", disk.generation);
        log.push_str(&format!(
            "test storage::{examined} disks that lost writes, up to generation {newest}, \
             {} writes and flushes ... ok\n",
            entries.len()
        ));
        Ok(())
    }
}

/// One line of the record.
pub(super) enum Entry<'a> {
    Write { at: u64, data: &'a [u8] },
    Flush,
}

/// Reads the format of `dm-log-writes`: a header, then for each request a
/// header and its data, all in whole sectors.
pub(super) fn entries(record: &[u8]) -> Result<Vec<Entry<'_>>> {
    const MAGIC: u64 = 0x6a_7366_7773_6872;
    const FLUSH: u64 = 1;
    const DISCARD: u64 = 4;
    const SECTOR: usize = 512;
    let field = |at: usize| -> Option<u64> {
        let bytes = record.get(at..at + 8)?;
        Some(u64::from_le_bytes(bytes.try_into().ok()?))
    };
    ensure!(field(0) == Some(MAGIC), "QEMU has recorded nothing");
    let mut entries = Vec::new();
    let mut at = SECTOR;
    // The number in the header is not up to date after a kill; the end of the
    // file may be cut.
    while let (Some(sector), Some(count), Some(flags)) = (field(at), field(at + 8), field(at + 16))
    {
        at += SECTOR;
        if flags & DISCARD != 0 {
            bail!("the guest discards blocks, which this test does not know");
        }
        if flags & FLUSH != 0 {
            // The cache is empty before the data of the same request arrives.
            entries.push(Entry::Flush);
        } else if count == 0 {
            // Reserved for the next entry, but not written any more
            break;
        }
        let length = usize::try_from(count)?
            .checked_mul(SECTOR)
            .context("unreadable record")?;
        let end = at.checked_add(length).context("unreadable record")?;
        let Some(data) = record.get(at..end) else {
            break;
        };
        if !data.is_empty() {
            let at = sector * SECTOR as u64;
            entries.push(Entry::Write { at, data });
        }
        at = end;
    }
    ensure!(
        entries.len() > 100,
        "only {} requests recorded",
        entries.len()
    );
    Ok(entries)
}

type Blocks = HashMap<u64, Box<[u8; BLOCK_SIZE]>>;

/// The partition of the data disk as a loss of power leaves it.
#[derive(Default)]
struct Disk<'a> {
    /// Survives in any case.
    durable: Blocks,
    /// Since the last flush.
    pending: Vec<(u64, &'a [u8])>,
    /// Blocks that differ from `durable` because some of `pending` arrived.
    arrived: Blocks,
    /// What the examination writes itself; a mount does.
    scratch: RefCell<Blocks>,
    /// Highest generation that was flushed.
    generation: u64,
}

const START: u64 = gpt::FIRST * gpt::SECTOR;
const SECTOR: usize = gpt::SECTOR as usize;

fn write(blocks: &mut Blocks, below: Option<&Blocks>, at: u64, sector: &[u8]) {
    let block = blocks
        .entry(at / BLOCK_SIZE as u64)
        .or_insert_with_key(|n| {
            let old = below.and_then(|below| below.get(n));
            old.cloned().unwrap_or_else(|| Box::new([0; BLOCK_SIZE]))
        });
    let offset = (at % BLOCK_SIZE as u64) as usize;
    block[offset..offset + SECTOR].copy_from_slice(sector);
}

impl<'a> Disk<'a> {
    fn apply(&mut self, entry: &Entry<'a>) {
        match entry {
            Entry::Write { at, data } => self.pending.push((at - START, data)),
            Entry::Flush => {
                for (at, data) in self.pending.drain(..) {
                    for (index, sector) in data.chunks(SECTOR).enumerate() {
                        write(
                            &mut self.durable,
                            None,
                            at + (index * SECTOR) as u64,
                            sector,
                        );
                    }
                    // A superblock, see docs/store-format.md
                    let slot = [0, 8, 16, 24]
                        .iter()
                        .any(|block| at == block * BLOCK_SIZE as u64);
                    if slot && data.starts_with(b"SYNSTORE") {
                        let field = data[112..120].try_into().expect("8 bytes");
                        self.generation = self.generation.max(u64::from_le_bytes(field));
                    }
                }
            }
        }
    }

    /// Lets some sectors of what is under way arrive, in any order.
    fn lose_power(&mut self, random: &mut Random) {
        self.arrived.clear();
        // Between nearly nothing and nearly everything
        let share = random.below(101);
        for (at, data) in &self.pending {
            for (index, sector) in data.chunks(SECTOR).enumerate() {
                if random.below(100) < share {
                    let at = at + (index * SECTOR) as u64;
                    write(&mut self.arrived, Some(&self.durable), at, sector);
                }
            }
        }
    }

    /// Opens the store and proves that it is in order and not older than what
    /// was flushed. Returns its generation.
    fn examine(&self) -> Result<u64> {
        if self.generation == 0 {
            // Not even formatted.
            return Ok(0);
        }
        let failed = |error| anyhow!("{error}");
        let examine = async {
            self.scratch.borrow_mut().clear();
            let store = Store::mount(self, Box::new(NoChanges), Options::default()).await;
            let store = store.map_err(failed)?;
            let generation = store.stats().generation;
            ensure!(
                generation >= self.generation,
                "generation {generation} although {} was flushed",
                self.generation
            );
            let report = store.check().await.map_err(failed)?;
            ensure!(report.problems.is_empty(), "{:?}", report.problems);
            let damaged = store.verify().await.map_err(failed)?;
            ensure!(
                damaged.damaged_chunks + damaged.damaged_pages == 0,
                "damage"
            );
            // Both halves of each change of the load
            let of_kind = |kind: &str| Query {
                kinds: vec![kind.into()],
                ..Query::default()
            };
            let notes = store.query(&of_kind("test/note")).await.map_err(failed)?;
            let mirrors = store.query(&of_kind("test/mirror")).await.map_err(failed)?;
            ensure!(notes.len() == mirrors.len(), "half of a pair is missing");
            for note in notes {
                let mirror = mirrors.iter().find(|mirror| mirror.name == note.name);
                let mirror = mirror.context("a note without its mirror")?;
                let number = &mirror.properties.first().context("no number")?.value;
                ensure!(
                    *number == Value::Int(i64::from(note.versions) - 1),
                    "{}: {} versions, but number {number:?}",
                    note.name,
                    note.versions
                );
            }
            Ok(generation)
        };
        run_ready(examine).context("the store waits for something")?
    }

    /// Writes the disk to a file that a machine can use.
    fn save(&self, path: &Path) -> Result<()> {
        image::create_data(&DataOptions {
            path: path.to_owned(),
            size: 16,
        })?;
        let file = OpenOptions::new().write(true).open(path)?;
        for blocks in [&self.durable, &self.arrived] {
            for (block, data) in blocks {
                file.write_all_at(&data[..], START + block * BLOCK_SIZE as u64)?;
            }
        }
        Ok(())
    }
}

impl BlockIo for &Disk<'_> {
    fn blocks(&self) -> u64 {
        // More than the partition of a disk of 16 GiB has
        (16 << 30) / BLOCK_SIZE as u64
    }

    async fn read(&self, block: u64, buffer: &mut [u8]) -> Result<(), IoError> {
        let (parts, _) = buffer.as_chunks_mut::<BLOCK_SIZE>();
        for (block, part) in (block..).zip(parts) {
            let scratch = self.scratch.borrow();
            let found = scratch
                .get(&block)
                .or_else(|| self.arrived.get(&block))
                .or_else(|| self.durable.get(&block));
            match found {
                Some(data) => part.copy_from_slice(&data[..]),
                None => part.fill(0),
            }
        }
        Ok(())
    }

    async fn write(&self, block: u64, data: &[u8]) -> Result<(), IoError> {
        let mut scratch = self.scratch.borrow_mut();
        let (parts, _) = data.as_chunks::<BLOCK_SIZE>();
        for (block, part) in (block..).zip(parts) {
            scratch.insert(block, Box::new(*part));
        }
        Ok(())
    }

    async fn flush(&self) -> Result<(), IoError> {
        // Mounting asks for it; what it writes is for itself only.
        Ok(())
    }
}

/// The store is only read.
struct NoChanges;

impl synordel_store::Environment for NoChanges {
    fn now(&self) -> i64 {
        0
    }

    fn random(&self, out: &mut [u8]) {
        out.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_the_load() {
        let log =
            "[1] x: info load: stored 0 1\nload: stored 1 7\nload: stored 0 2\nload: stored 2";
        let expected = BTreeMap::from([(0, 2), (1, 7)]);
        assert_eq!(numbers(log, "load: stored "), expected);
        assert!(check_failures(log).is_ok());
        assert!(check_failures("info load: FAILED worker").is_err());
    }
}
