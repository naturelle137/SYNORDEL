//! The system disk as the loader reads it (`boot/README.md`): install a new
//! generation next to the running one, confirm a start.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_boot::config::{BootConfig, Tries};
use synordel_boot::manifest::{BUNDLE, CORE, FileDigest, Manifest};

use crate::fat::{self, Entry, Volume};
use crate::{Disk, Package, SECTOR};

/// Starts a new version gets before the old one takes over again.
pub const TRIES: u32 = 3;
const DIRECTORY: &str = "synordel";
const CONFIG: &str = "synordel/boot.conf";
const MANIFEST: &str = "manifest.txt";
/// Larger files are no generation of ours.
const FILE_MAX: usize = 96 << 20;
/// Clusters kept free for directories that grow.
const SPARE: u32 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a system disk of Synordel.
    NoSystem,
    /// The disk does not do its part, or the file system is in disorder.
    Disk,
    /// No room for a second version.
    Full,
    /// The running version has not yet proven that it starts.
    Unconfirmed,
}

impl From<fat::Error> for Error {
    fn from(error: fat::Error) -> Self {
        match error {
            fat::Error::Full => Error::Full,
            fat::Error::Disk | fat::Error::Damaged | fat::Error::NotFound => Error::Disk,
        }
    }
}

/// What a confirmation has found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing has changed since the last start.
    Nothing,
    /// The new version has reached the desktop for the first time.
    Updated,
    /// The new version did not start; the loader went back.
    Reverted,
}

pub struct System<'a, D: Disk> {
    volume: Volume<'a, D>,
    config_entry: Entry,
    command_line: String,
    default: u32,
    fallback: Option<u32>,
    tries: Tries,
}

impl<'a, D: Disk> System<'a, D> {
    /// The EFI system partition of the disk with `boot.conf`.
    pub async fn open(disk: &'a D) -> Result<Self, Error> {
        let (start, sectors) = efi_partition(disk).await?;
        let volume = Volume::open(disk, start, sectors)
            .await
            .map_err(|error| match error {
                fat::Error::Disk => Error::Disk,
                _ => Error::NoSystem,
            })?;
        let config_entry = volume.lookup(CONFIG).await.map_err(|error| match error {
            fat::Error::NotFound => Error::NoSystem,
            _ => Error::Disk,
        })?;
        let data = volume.read_file(&config_entry, SECTOR).await?;
        let config = BootConfig::parse(&data).map_err(|_| Error::NoSystem)?;
        let (default, fallback, tries) = (config.default, config.fallback, config.tries);
        let command_line = String::from(config.command_line);
        Ok(System {
            volume,
            config_entry,
            command_line,
            default,
            fallback,
            tries,
        })
    }

    async fn configure(
        &mut self,
        default: u32,
        fallback: Option<u32>,
        tries: Tries,
    ) -> Result<(), Error> {
        let config = BootConfig {
            default,
            fallback,
            tries,
            command_line: &self.command_line,
        };
        let data = config.write().map_err(|_| Error::Disk)?;
        self.volume
            .rewrite_sector(&self.config_entry, &data)
            .await?;
        self.volume.sync().await?;
        (self.default, self.fallback, self.tries) = (default, fallback, tries);
        Ok(())
    }

    /// The generation that is started next and its alternative.
    pub fn generations(&self) -> (u32, Option<u32>) {
        (self.default, self.fallback)
    }

    /// The generation that is started next.
    pub fn next(&self) -> u32 {
        self.default
    }

    /// Says that generation `running` has reached the desktop.
    pub async fn confirm(&mut self, running: u32) -> Result<Outcome, Error> {
        if self.default == running {
            if self.tries == Tries::Confirmed {
                return Ok(Outcome::Nothing);
            }
            self.configure(running, self.fallback, Tries::Confirmed)
                .await?;
            return Ok(Outcome::Updated);
        }
        // Installed and not yet started.
        if self.tries == Tries::Left(TRIES) && self.fallback == Some(running) {
            return Ok(Outcome::Nothing);
        }
        // The loader has started another one than the default.
        self.verify_generation(running).await?;
        self.configure(running, None, Tries::Confirmed).await?;
        Ok(Outcome::Reverted)
    }

    /// The files of a generation match its manifest.
    pub async fn verify_generation(&self, number: u32) -> Result<(), Error> {
        let directory = format!("{DIRECTORY}/gen-{number}");
        let entry = self
            .volume
            .lookup(&format!("{directory}/{MANIFEST}"))
            .await?;
        let text = self.volume.read_file(&entry, 4096).await?;
        let manifest = Manifest::parse(&text)
            .filter(|manifest| manifest.generation == number)
            .ok_or(Error::Disk)?;
        for (name, digest) in [(CORE, manifest.core), (BUNDLE, manifest.bundle)] {
            let entry = self.volume.lookup(&format!("{directory}/{name}")).await?;
            let data = self.volume.read_file(&entry, FILE_MAX).await?;
            if data.len() as u64 != digest.size || *blake3::hash(&data).as_bytes() != digest.hash {
                return Err(Error::Disk);
            }
        }
        Ok(())
    }

    /// Writes `package` next to the generation `running` and makes it the one
    /// to start. `progress` receives percent.
    ///
    /// In this order, each step durable before the next:
    /// 1. `boot.conf` names the running generation alone.
    /// 2. Other generations are removed and their room is freed.
    /// 3. The new files and their directory are written and read back.
    /// 4. `boot.conf` names the new generation, the running one as fallback.
    ///
    /// Step 4 is one sector: until then the old version starts, afterwards the
    /// new one, and the old one again if that does not reach the desktop.
    pub async fn install(
        &mut self,
        running: u32,
        package: &Package<'_>,
        progress: &mut impl FnMut(u8),
    ) -> Result<(), Error> {
        if self.default == running && self.tries != Tries::Confirmed {
            return Err(Error::Unconfirmed);
        }
        // The fallback has to be whole.
        self.verify_generation(running).await?;
        progress(5);
        let parent = self.volume.lookup(DIRECTORY).await?;
        let others = self.volume.read_directory(parent.cluster).await?;
        let number = others
            .iter()
            .filter_map(|entry| generation_of(&entry.name))
            .fold(running.max(self.default), u32::max)
            .checked_add(1)
            .ok_or(Error::Disk)?;

        self.configure(running, None, Tries::Confirmed).await?;
        for entry in &others {
            let other = generation_of(&entry.name);
            if other.is_some_and(|other| other != running) {
                self.volume.remove_entry(entry).await?;
            }
        }
        self.volume.sync().await?;
        self.volume.collect_garbage().await?;

        let manifest = Manifest {
            generation: number,
            core: package.core_digest,
            bundle: package.bundle_digest,
        };
        let mut text = String::new();
        manifest.write(&mut text).map_err(|_| Error::Disk)?;
        let files = [
            (CORE, package.core),
            (BUNDLE, package.bundle),
            (MANIFEST, text.as_bytes()),
        ];
        let needed: u32 = files
            .iter()
            .map(|(_, data)| self.volume.clusters_for(data.len()))
            .sum();
        if needed.saturating_add(SPARE) > self.volume.free_clusters() {
            return Err(Error::Full);
        }
        self.volume.forget_free_count().await?;

        let total = files
            .iter()
            .map(|(_, data)| data.len())
            .sum::<usize>()
            .max(1);
        let mut done = 0;
        let mut step = |bytes| {
            done += bytes;
            progress(10 + (done * 75 / total) as u8);
        };
        let mut entries = Vec::new();
        for (name, data) in files {
            let first = self.volume.write_data(data, &mut step).await?;
            entries.push((name, first, data.len() as u32));
        }
        self.volume.sync().await?;
        let directory = self
            .volume
            .create_directory(parent.cluster, &entries)
            .await?;
        self.volume.sync().await?;
        let name = format!("gen-{number}");
        self.volume
            .add_entry(parent.cluster, &name, true, directory, 0)
            .await?;
        self.volume.sync().await?;

        // What the loader will read, not what we meant to write.
        self.verify_generation(number).await?;
        progress(95);
        self.configure(number, Some(running), Tries::Left(TRIES))
            .await?;
        progress(100);
        Ok(())
    }

    /// Hashes of the files of generation `number`, for tests.
    pub async fn digests(&self, number: u32) -> Result<(FileDigest, FileDigest), Error> {
        let path = format!("{DIRECTORY}/gen-{number}/{MANIFEST}");
        let entry = self.volume.lookup(&path).await?;
        let text = self.volume.read_file(&entry, 4096).await?;
        let manifest = Manifest::parse(&text).ok_or(Error::Disk)?;
        Ok((manifest.core, manifest.bundle))
    }
}

fn generation_of(name: &str) -> Option<u32> {
    let number = name
        .get(..4)
        .filter(|head| head.eq_ignore_ascii_case("gen-"));
    number.and_then(|_| name[4..].parse().ok())
}

/// First sector and length of the EFI system partition of a GPT disk.
async fn efi_partition(disk: &impl Disk) -> Result<(u64, u64), Error> {
    /// `C12A7328-F81F-11D2-BA4B-00A0C93EC93B`, mixed endian.
    const EFI_SYSTEM: [u8; 16] = [
        0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9,
        0x3b,
    ];
    if disk.sectors() < 4 {
        return Err(Error::NoSystem);
    }
    let mut sector = [0; SECTOR];
    disk.read(1, &mut sector).await.map_err(|_| Error::Disk)?;
    if !sector.starts_with(b"EFI PART") {
        return Err(Error::NoSystem);
    }
    let field = |data: &[u8], at: usize| {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(&data[at..at + 8]);
        u64::from_le_bytes(bytes)
    };
    let table = field(&sector, 72);
    if table >= disk.sectors() {
        return Err(Error::NoSystem);
    }
    disk.read(table, &mut sector)
        .await
        .map_err(|_| Error::Disk)?;
    for entry in sector.as_chunks::<128>().0 {
        if entry[..16] != EFI_SYSTEM {
            continue;
        }
        let (first, last) = (field(entry, 32), field(entry, 40));
        if first == 0 || last < first || last >= disk.sectors() {
            return Err(Error::NoSystem);
        }
        return Ok((first, last - first + 1));
    }
    Err(Error::NoSystem)
}
