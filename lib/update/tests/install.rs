//! Install and confirm on a disk in memory whose file system another
//! implementation (`fatfs`) has made and reads back, with the power cut at
//! every write.

use std::cell::{Cell, RefCell};
use std::io::{Cursor, Read, Write};

use synordel_boot::config::{BootConfig, Tries};
use synordel_boot::manifest::{BUNDLE, CORE, FileDigest, Manifest};
use synordel_store::run_ready;
use synordel_update::package::{self, Contents, TEST_SEED, public_key};
use synordel_update::{Broken, Disk, Error, Outcome, Package, SECTOR, System, Version};

const FIRST: usize = 2048;
const EFI_SYSTEM: [u8; 16] = [
    0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
];

#[derive(Clone)]
enum Event {
    Write(u64, Vec<u8>),
    Flush,
}

struct Memory {
    data: RefCell<Vec<u8>>,
    events: RefCell<Vec<Event>>,
    /// Writes and flushes left before the disk stops answering.
    left: Cell<usize>,
}

impl Memory {
    fn new(data: Vec<u8>) -> Memory {
        Memory {
            data: RefCell::new(data),
            events: RefCell::default(),
            left: Cell::new(usize::MAX),
        }
    }

    fn copy(&self) -> Vec<u8> {
        self.data.borrow().clone()
    }

    fn spend(&self) -> Result<(), Broken> {
        let left = self.left.get().checked_sub(1).ok_or(Broken)?;
        self.left.set(left);
        Ok(())
    }
}

impl Disk for Memory {
    fn sectors(&self) -> u64 {
        (self.data.borrow().len() / SECTOR) as u64
    }

    async fn read(&self, lba: u64, data: &mut [u8]) -> Result<(), Broken> {
        let at = lba as usize * SECTOR;
        let disk = self.data.borrow();
        data.copy_from_slice(disk.get(at..at + data.len()).ok_or(Broken)?);
        Ok(())
    }

    async fn write(&self, lba: u64, data: &[u8]) -> Result<(), Broken> {
        assert_eq!(data.len() % SECTOR, 0);
        self.spend()?;
        let at = lba as usize * SECTOR;
        let mut disk = self.data.borrow_mut();
        disk.get_mut(at..at + data.len())
            .ok_or(Broken)?
            .copy_from_slice(data);
        self.events
            .borrow_mut()
            .push(Event::Write(lba, data.to_vec()));
        Ok(())
    }

    async fn flush(&self) -> Result<(), Broken> {
        self.spend()?;
        self.events.borrow_mut().push(Event::Flush);
        Ok(())
    }
}

/// Core and bundle of generation `number`, recognisable.
fn files(number: u8, size: usize) -> (Vec<u8>, Vec<u8>) {
    let core = (0..40_000)
        .map(|i| (i as u8).wrapping_add(number))
        .collect();
    let bundle = (0..size).map(|i| (i / 7) as u8 ^ number).collect();
    (core, bundle)
}

fn digest(data: &[u8]) -> FileDigest {
    FileDigest {
        size: data.len() as u64,
        hash: *blake3::hash(data).as_bytes(),
    }
}

/// A system disk with generation 1 confirmed, as `cargo xtask image` makes it.
fn disk(megabytes: usize, size: usize) -> Vec<u8> {
    let sectors = megabytes * 2048;
    let mut partition = Cursor::new(vec![0; sectors * SECTOR]);
    let options = fatfs::FormatVolumeOptions::new()
        .fat_type(fatfs::FatType::Fat32)
        .bytes_per_cluster(512);
    fatfs::format_volume(&mut partition, options).unwrap();
    {
        let volume = fatfs::FileSystem::new(&mut partition, fatfs::FsOptions::new()).unwrap();
        let root = volume.root_dir();
        root.create_dir("EFI")
            .unwrap()
            .create_dir("BOOT")
            .unwrap()
            .create_file("BOOTX64.EFI")
            .unwrap()
            .write_all(&[0x4d; 100_000])
            .unwrap();
        let system = root.create_dir("synordel").unwrap();
        let config = BootConfig {
            default: 1,
            fallback: None,
            tries: Tries::Confirmed,
            command_line: "lang=de",
        };
        system
            .create_file("boot.conf")
            .unwrap()
            .write_all(&config.write().unwrap())
            .unwrap();
        let generation = system.create_dir("gen-1").unwrap();
        let (core, bundle) = files(1, size);
        let manifest = Manifest {
            generation: 1,
            core: digest(&core),
            bundle: digest(&bundle),
        };
        let mut text = String::new();
        manifest.write(&mut text).unwrap();
        for (name, data) in [
            ("manifest.txt", text.as_bytes()),
            (CORE, &core),
            (BUNDLE, &bundle),
        ] {
            generation
                .create_file(name)
                .unwrap()
                .write_all(data)
                .unwrap();
        }
    }
    let mut disk = vec![0; (FIRST + sectors) * SECTOR];
    disk[SECTOR..SECTOR + 8].copy_from_slice(b"EFI PART");
    disk[SECTOR + 72..SECTOR + 80].copy_from_slice(&2u64.to_le_bytes());
    let entry = &mut disk[2 * SECTOR..];
    entry[..16].copy_from_slice(&EFI_SYSTEM);
    entry[32..40].copy_from_slice(&(FIRST as u64).to_le_bytes());
    entry[40..48].copy_from_slice(&((FIRST + sectors - 1) as u64).to_le_bytes());
    disk[FIRST * SECTOR..].copy_from_slice(partition.get_ref());
    disk
}

fn package_of(number: u8, size: usize) -> Vec<u8> {
    let (core, bundle) = files(number, size);
    let contents = Contents {
        version: Version([0, number.into(), 0]),
        notes_de: &[],
        notes_en: &[],
        core: &core,
        bundle: &bundle,
    };
    package::write(&contents, TEST_SEED).unwrap()
}

/// What a loader finds: the plan of `boot.conf` and, for each generation in
/// it, whether the files match the manifest.
fn inspect(disk: &[u8]) -> (BootConfigOwned, Vec<(u32, Option<u8>)>) {
    let mut partition = Cursor::new(disk[FIRST * SECTOR..].to_vec());
    let volume = fatfs::FileSystem::new(&mut partition, fatfs::FsOptions::new()).unwrap();
    let read = |path: &str| -> Option<Vec<u8>> {
        let mut data = Vec::new();
        let mut file = volume.root_dir().open_file(path).ok()?;
        file.read_to_end(&mut data).ok()?;
        Some(data)
    };
    let config = read("synordel/boot.conf").expect("boot.conf");
    let config = BootConfig::parse(&config).expect("boot.conf");
    let owned = BootConfigOwned {
        default: config.default,
        fallback: config.fallback,
        tries: config.tries,
    };
    let generation = |number: u32| -> Option<u8> {
        let directory = format!("synordel/gen-{number}");
        let manifest = Manifest::parse(&read(&format!("{directory}/manifest.txt"))?)?;
        let core = read(&format!("{directory}/core.elf"))?;
        let bundle = read(&format!("{directory}/system.bundle"))?;
        let good = manifest.generation == number
            && digest(&core) == manifest.core
            && digest(&bundle) == manifest.bundle;
        // The first byte of the core tells which version it is.
        good.then(|| core[0])
    };
    let numbers = [Some(config.default), config.fallback];
    let found = numbers
        .into_iter()
        .flatten()
        .map(|number| (number, generation(number)))
        .collect();
    (owned, found)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BootConfigOwned {
    default: u32,
    fallback: Option<u32>,
    tries: Tries,
}

/// The version the loader starts is whole, and so is its alternative.
fn check_bootable(disk: &[u8], versions: &[u8], moment: &str) -> u8 {
    let (config, found) = inspect(disk);
    for (number, version) in &found {
        assert!(
            version.is_some(),
            "{moment}: generation {number} of {config:?} is broken"
        );
    }
    let version = found[0].1.unwrap();
    assert!(versions.contains(&version), "{moment}: version {version}");
    version
}

async fn install(disk: &Memory, running: u32, package: &[u8]) -> Result<(), Error> {
    let key = public_key(TEST_SEED);
    let package = Package::open(package, &key).expect("a good package");
    let mut system = System::open(disk).await?;
    let mut last = 0;
    system
        .install(running, &package, &mut |percent| {
            assert!(percent >= last, "progress goes back");
            last = percent;
        })
        .await?;
    assert_eq!(last, 100);
    Ok(())
}

async fn confirm(disk: &Memory, running: u32) -> Outcome {
    let mut system = System::open(disk).await.unwrap();
    system.confirm(running).await.unwrap()
}

const SIZE: usize = 300_000;

#[test]
fn a_new_generation_stands_next_to_the_running_one_and_is_confirmed() {
    run_ready(async {
        let memory = Memory::new(disk(40, SIZE));
        install(&memory, 1, &package_of(2, SIZE)).await.unwrap();
        let (config, found) = inspect(&memory.copy());
        assert_eq!(
            config,
            BootConfigOwned {
                default: 2,
                fallback: Some(1),
                tries: Tries::Left(3)
            }
        );
        assert_eq!(found, [(2, Some(2)), (1, Some(1))]);
        // The command line stays.
        let raw = memory.copy();
        assert!(raw.windows(16).any(|w| w == b"cmdline=lang=de\n"));

        // Before the restart the old one still runs: nothing to confirm.
        assert_eq!(confirm(&memory, 1).await, Outcome::Nothing);
        assert_eq!(inspect(&memory.copy()).0, config);

        // The loader has started the new one, which reaches the desktop.
        assert_eq!(confirm(&memory, 2).await, Outcome::Updated);
        let (config, _) = inspect(&memory.copy());
        assert_eq!(config.tries, Tries::Confirmed);
        assert_eq!(config.fallback, Some(1));
        assert_eq!(confirm(&memory, 2).await, Outcome::Nothing);
    })
    .unwrap();
}

#[test]
fn a_version_that_does_not_start_gives_way() {
    run_ready(async {
        let memory = Memory::new(disk(40, SIZE));
        install(&memory, 1, &package_of(2, SIZE)).await.unwrap();
        // Three starts of the loader without a confirmation, then the old one.
        let mut data = memory.copy();
        for tries in [2, 1, 0] {
            let (config, _) = inspect(&data);
            let plan = BootConfig {
                default: config.default,
                fallback: config.fallback,
                tries: config.tries,
                command_line: "",
            }
            .plan();
            assert_eq!((plan.first, plan.new_tries), (2, Some(tries)));
            data = count(data, tries);
        }
        let memory = Memory::new(data);
        assert_eq!(confirm(&memory, 1).await, Outcome::Reverted);
        let (config, found) = inspect(&memory.copy());
        assert_eq!((config.default, config.fallback), (1, None));
        assert_eq!(config.tries, Tries::Confirmed);
        assert_eq!(found, [(1, Some(1))]);
        assert_eq!(confirm(&memory, 1).await, Outcome::Nothing);
        // And the next update replaces the broken one.
        install(&memory, 1, &package_of(3, SIZE)).await.unwrap();
        assert_eq!(inspect(&memory.copy()).1, [(3, Some(3)), (1, Some(1))]);
    })
    .unwrap();
}

/// What the loader does before a start of an unconfirmed generation.
fn count(disk: Vec<u8>, tries: u32) -> Vec<u8> {
    let mut partition = Cursor::new(disk[FIRST * SECTOR..].to_vec());
    {
        let volume = fatfs::FileSystem::new(&mut partition, fatfs::FsOptions::new()).unwrap();
        let mut file = volume.root_dir().open_file("synordel/boot.conf").unwrap();
        let mut data = Vec::new();
        file.read_to_end(&mut data).unwrap();
        let config = BootConfig::parse(&data).unwrap();
        let next = BootConfig {
            tries: Tries::Left(tries),
            ..config
        }
        .write()
        .unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        file.write_all(&next).unwrap();
    }
    let mut out = disk;
    out[FIRST * SECTOR..].copy_from_slice(partition.get_ref());
    out
}

#[test]
fn updates_follow_each_other_and_leave_nothing_behind() {
    run_ready(async {
        // Room for two versions and little more.
        let memory = Memory::new(disk(34, 8_000_000));
        let mut running = 1;
        for version in 2..8 {
            install(&memory, running, &package_of(version, 8_000_000))
                .await
                .unwrap();
            running = System::open(&memory).await.unwrap().next();
            assert_eq!(confirm(&memory, running).await, Outcome::Updated);
            assert_eq!(
                inspect(&memory.copy()).1,
                [(running, Some(version)), (running - 1, Some(version - 1))]
            );
        }
    })
    .unwrap();
}

#[test]
fn a_version_that_does_not_fit_leaves_the_running_one() {
    run_ready(async {
        let memory = Memory::new(disk(34, 8_000_000));
        let big = package_of(2, 30_000_000);
        assert_eq!(install(&memory, 1, &big).await, Err(Error::Full));
        assert_eq!(check_bootable(&memory.copy(), &[1], "full"), 1);
        install(&memory, 1, &package_of(2, 8_000_000))
            .await
            .unwrap();
    })
    .unwrap();
}

#[test]
fn nothing_is_installed_over_an_unproven_start() {
    run_ready(async {
        let memory = Memory::new(disk(40, SIZE));
        install(&memory, 1, &package_of(2, SIZE)).await.unwrap();
        // Running 2, not yet confirmed.
        let again = install(&memory, 2, &package_of(3, SIZE)).await;
        assert_eq!(again, Err(Error::Unconfirmed));
        // Before the restart a newer package replaces the waiting one.
        install(&memory, 1, &package_of(3, SIZE)).await.unwrap();
        let (config, found) = inspect(&memory.copy());
        assert_eq!(config.fallback, Some(1));
        assert_eq!(found[0].1, Some(3));
    })
    .unwrap();
}

/// A small deterministic source.
struct Random(u64);

impl Random {
    fn below(&mut self, end: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % end
    }
}

/// The disks a loss of power can leave: after every write, what was flushed is
/// there, and of the rest some sectors in any order.
fn cut_everywhere(before: &[u8], events: &[Event], versions: &[u8]) -> (usize, Vec<u8>) {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut durable = before.to_vec();
    let mut pending: Vec<(usize, Vec<u8>)> = Vec::new();
    let mut seen = Vec::new();
    let mut moments = 0;
    for (index, event) in events.iter().enumerate() {
        match event {
            Event::Write(lba, data) => {
                for (part, sector) in data.chunks(SECTOR).enumerate() {
                    pending.push(((*lba as usize + part) * SECTOR, sector.to_vec()));
                }
            }
            Event::Flush => {
                for (at, sector) in pending.drain(..) {
                    durable[at..at + SECTOR].copy_from_slice(&sector);
                }
            }
        }
        // Nothing, everything and two random halves of what is under way.
        for share in [0, 100, 50, 85] {
            let mut disk = durable.clone();
            for (at, sector) in &pending {
                if random.below(100) < share {
                    disk[*at..*at + SECTOR].copy_from_slice(sector);
                }
            }
            seen.push(check_bootable(&disk, versions, &format!("event {index}")));
            moments += 1;
            if pending.is_empty() {
                break;
            }
        }
    }
    seen.dedup();
    (moments, seen)
}

#[test]
fn a_loss_of_power_at_any_moment_leaves_the_old_or_the_new_version() {
    run_ready(async {
        const SMALL: usize = 60_000;
        // A first update, then one that has to remove and reuse.
        let memory = Memory::new(disk(34, SMALL));
        install(&memory, 1, &package_of(2, SMALL)).await.unwrap();
        let events = memory.events.take();
        let before = disk(34, SMALL);
        let (moments, seen) = cut_everywhere(&before, &events, &[1, 2]);
        assert!(moments > 60, "{moments}");
        // While the switch is under way either may come up.
        assert_eq!((seen.first(), seen.last()), (Some(&1), Some(&2)));

        assert_eq!(confirm(&memory, 2).await, Outcome::Updated);
        memory.events.take();
        let before = memory.copy();
        install(&memory, 2, &package_of(3, SMALL + 30_000))
            .await
            .unwrap();
        let events = memory.events.take();
        let (_, seen) = cut_everywhere(&before, &events, &[2, 3]);
        assert_eq!((seen.first(), seen.last()), (Some(&2), Some(&3)));
    })
    .unwrap();
}

#[test]
fn a_disk_that_stops_at_any_write_keeps_a_version_to_start() {
    run_ready(async {
        const SMALL: usize = 60_000;
        let start = {
            let memory = Memory::new(disk(34, SMALL));
            install(&memory, 1, &package_of(2, SMALL)).await.unwrap();
            assert_eq!(confirm(&memory, 2).await, Outcome::Updated);
            memory.copy()
        };
        let package = package_of(3, SMALL);
        let mut stops = 0;
        loop {
            let memory = Memory::new(start.clone());
            memory.left.set(stops);
            let result = install(&memory, 2, &package).await;
            check_bootable(&memory.copy(), &[2, 3], &format!("stopped after {stops}"));
            stops += 1;
            if result.is_ok() {
                break;
            }
            // Afterwards the same update succeeds: nothing is stuck.
            memory.left.set(usize::MAX);
            if stops % 5 == 0 {
                let mut system = System::open(&memory).await.unwrap();
                if system.next() == 2 {
                    system.confirm(2).await.unwrap();
                    install(&memory, 2, &package).await.unwrap();
                    check_bootable(&memory.copy(), &[3], "after the retry");
                }
            }
        }
        assert!(stops > 20, "{stops}");
    })
    .unwrap();
}

#[test]
fn other_disks_are_not_system_disks() {
    run_ready(async {
        for data in [vec![0; 1 << 20], vec![0; 1024], Vec::new()] {
            assert_eq!(
                System::open(&Memory::new(data)).await.err(),
                Some(Error::NoSystem)
            );
        }
    })
    .unwrap();
}
