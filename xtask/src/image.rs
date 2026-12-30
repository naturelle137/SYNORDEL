//! System disk (GPT, EFI system partition) and data disk.

use std::fs::{self, File, OpenOptions};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use clap::Args;
use fatfs::{
    Date, DateTime, FatType, FileSystem, FormatVolumeOptions, FsOptions, Time, TimeProvider,
};
use synordel_boot::config::{BootConfig, Tries};
use synordel_boot::manifest::{BUNDLE, CORE, FileDigest, Manifest};
use synordel_update::package;

use crate::bundle::{self, Contents};
use crate::{compile, gpt, paths, system};

const MIB: u64 = 1024 * 1024;
const LOADER: &str = "EFI/BOOT/BOOTX64.EFI";
const CONFIG: &str = "synordel/boot.conf";
/// Bundle entry with the trusted key, see `system/system.toml`.
pub const KEY: &str = "update/key";

#[derive(Args, Clone)]
#[group(skip)]
pub struct Options {
    #[command(flatten)]
    pub compile: compile::Options,
    /// Number of the system generation.
    #[arg(long, default_value_t = 1)]
    pub generation: u32,
    /// Command line for kernel and init.
    #[arg(long, default_value = "")]
    pub cmdline: String,
    /// Existing image whose default generation becomes the fallback.
    #[arg(long, value_name = "IMAGE")]
    pub previous: Option<PathBuf>,
    /// Starts without confirmation before the loader uses the fallback.
    #[arg(long, default_value_t = 3, requires = "previous")]
    pub tries: u32,
    /// For a release: the system trusts no key for update packages, so none
    /// is installed.
    #[arg(long)]
    pub release: bool,
    /// Result; default `<target>/synordel/system.img`.
    #[arg(long)]
    pub output: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            compile: compile::Options::default(),
            generation: 1,
            cmdline: String::new(),
            previous: None,
            tries: 3,
            release: false,
            output: None,
        }
    }
}

/// Date of all files in an image, so that equal input gives equal bytes.
#[derive(Debug)]
struct FixedTime;

static FIXED_TIME: FixedTime = FixedTime;

impl TimeProvider for FixedTime {
    fn get_current_date(&self) -> Date {
        Date {
            year: 2026,
            month: 1,
            day: 1,
        }
    }

    fn get_current_date_time(&self) -> DateTime {
        DateTime {
            date: self.get_current_date(),
            time: Time {
                hour: 0,
                min: 0,
                sec: 0,
                millis: 0,
            },
        }
    }
}

/// Files of one generation.
#[derive(Clone)]
pub struct Generation {
    pub number: u32,
    pub core: Vec<u8>,
    pub bundle: Vec<u8>,
}

pub fn build(options: &Options) -> Result<PathBuf> {
    let artifacts = compile::build(&options.compile)?;
    let mut contents = Contents::new();
    for (name, program) in &artifacts.components {
        contents.insert(format!("component/{name}"), read(program)?);
    }
    // Whose update packages count: the public test key in development, and
    // one byte, which is no key, in a release.
    let key = match options.release {
        true => vec![0],
        false => package::public_key(package::TEST_SEED).to_vec(),
    };
    contents.insert(KEY.to_owned(), key);
    system::add(&mut contents)?;
    let generation = Generation {
        number: options.generation,
        core: read(&artifacts.core)?,
        bundle: bundle::write(options.generation, &contents)?,
    };
    let mut generations = vec![generation];
    let mut config = BootConfig {
        default: options.generation,
        fallback: None,
        tries: Tries::Confirmed,
        command_line: &options.cmdline,
    };
    if let Some(previous) = &options.previous {
        let (_, previous) = read_system(previous)?;
        ensure!(
            previous.number != options.generation,
            "{} already contains generation {}; choose another with --generation",
            options
                .previous
                .as_ref()
                .unwrap_or(&PathBuf::new())
                .display(),
            previous.number
        );
        config.fallback = Some(previous.number);
        config.tries = Tries::Left(options.tries);
        generations.push(previous);
    }
    let output = options
        .output
        .clone()
        .unwrap_or_else(|| paths::output().join("system.img"));
    write_system(&output, &read(&artifacts.loader)?, &generations, &config)?;
    Ok(output)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    fs::read(path).with_context(|| format!("cannot read {}", path.display()))
}

/// Writes a system disk. Equal input gives equal bytes: no time stamps, and
/// identifiers are derived from the content.
pub fn write_system(
    path: &Path,
    loader: &[u8],
    generations: &[Generation],
    config: &BootConfig,
) -> Result<()> {
    let config = config
        .write()
        .map_err(|error| anyhow::anyhow!("boot.conf: {error}"))?;
    let mut files = vec![
        (LOADER.to_owned(), loader.to_vec()),
        (CONFIG.to_owned(), config.to_vec()),
    ];
    for generation in generations {
        let manifest = Manifest {
            generation: generation.number,
            core: digest(&generation.core),
            bundle: digest(&generation.bundle),
        };
        let mut text = String::new();
        manifest.write(&mut text)?;
        let directory = format!("synordel/gen-{}", generation.number);
        files.push((format!("{directory}/manifest.txt"), text.into_bytes()));
        files.push((format!("{directory}/{CORE}"), generation.core.clone()));
        files.push((format!("{directory}/{BUNDLE}"), generation.bundle.clone()));
    }

    let mut hasher = blake3::Hasher::new();
    let mut content = 0;
    for (name, data) in &files {
        hasher.update(name.as_bytes());
        hasher.update(blake3::hash(data).as_bytes());
        content += data.len() as u64;
    }
    let mut identity = hasher.finalize_xof();
    let mut take = || {
        let mut bytes = [0; 16];
        identity.fill(&mut bytes);
        gpt::unique(bytes)
    };
    let (disk_id, partition_id, volume_id) = (take(), take(), take());

    // Room for a second generation that is much larger than this one, so
    // that an update can be written next to it. The file is sparse.
    let size = (content * 4).next_multiple_of(MIB).max(128 * MIB);
    let mut partition = Cursor::new(vec![0; size as usize]);
    let options = FormatVolumeOptions::new()
        .fat_type(FatType::Fat32)
        .bytes_per_cluster(if size < 512 * MIB { 512 } else { 4096 })
        .volume_id(u32::from_le_bytes([0, 1, 2, 3].map(|i| volume_id[i])))
        .volume_label(*b"SYNORDEL   ");
    fatfs::format_volume(&mut partition, options)?;
    {
        let volume = FileSystem::new(&mut partition, FsOptions::new().time_provider(&FIXED_TIME))?;
        for (name, data) in &files {
            let mut directory = volume.root_dir();
            let (parents, file) = name.rsplit_once('/').context("file in the root")?;
            for parent in parents.split('/') {
                directory = directory.create_dir(parent)?;
            }
            directory.create_file(file)?.write_all(data)?;
        }
        volume.unmount()?;
    }

    let sectors = gpt::Layout::disk_sectors(size / gpt::SECTOR);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    // A running machine keeps the old file; the new one appears complete.
    let temporary = path.with_extension("new");
    let mut disk = File::create(&temporary)
        .with_context(|| format!("cannot create {}", temporary.display()))?;
    disk.set_len(sectors * gpt::SECTOR)?;
    gpt::Layout {
        disk: disk_id,
        partition_type: gpt::EFI_SYSTEM,
        partition: partition_id,
        name: "Synordel system",
        sectors,
    }
    .write(&mut disk)?;
    write_sparse(&mut disk, gpt::FIRST * gpt::SECTOR, partition.get_ref())?;
    drop(disk);
    fs::rename(&temporary, path)?;
    Ok(())
}

fn digest(data: &[u8]) -> FileDigest {
    FileDigest {
        size: data.len() as u64,
        hash: *blake3::hash(data).as_bytes(),
    }
}

/// Leaves blocks of zeros as holes.
fn write_sparse(file: &mut File, start: u64, data: &[u8]) -> Result<()> {
    const BLOCK: usize = 64 * 1024;
    for (index, block) in data.chunks(BLOCK).enumerate() {
        if block.iter().any(|&byte| byte != 0) {
            file.seek(SeekFrom::Start(start + (index * BLOCK) as u64))?;
            file.write_all(block)?;
        }
    }
    Ok(())
}

type Volume<'a> = FileSystem<&'a mut Cursor<Vec<u8>>>;

/// Runs `edit` on the EFI system partition of an image and writes back what
/// it changed.
fn with_partition<T>(path: &Path, edit: impl FnOnce(&Volume) -> Result<T>) -> Result<T> {
    let open = || -> Result<T> {
        let mut disk = OpenOptions::new().read(true).write(true).open(path)?;
        let (kind, offset, size) = gpt::first_partition(&mut disk)?;
        ensure!(kind == gpt::EFI_SYSTEM, "not a Synordel system disk");
        let mut original = vec![0; usize::try_from(size)?];
        disk.seek(SeekFrom::Start(offset))?;
        disk.read_exact(&mut original)?;
        let mut changed = Cursor::new(original.clone());
        let volume = FileSystem::new(&mut changed, FsOptions::new())?;
        let result = edit(&volume)?;
        volume.unmount()?;
        const BLOCK: usize = 4096;
        let blocks = original.chunks(BLOCK).zip(changed.get_ref().chunks(BLOCK));
        for (index, (old, new)) in blocks.enumerate() {
            if old != new {
                disk.seek(SeekFrom::Start(offset + (index * BLOCK) as u64))?;
                disk.write_all(new)?;
            }
        }
        Ok(result)
    };
    open().with_context(|| format!("system disk {}", path.display()))
}

fn read_file(volume: &Volume, name: &str) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    volume
        .root_dir()
        .open_file(name)
        .and_then(|mut file| file.read_to_end(&mut data))
        .with_context(|| format!("cannot read {name}"))?;
    Ok(data)
}

/// The command line of the image.
pub fn command_line(image: &Path) -> Result<String> {
    with_partition(image, |volume| {
        let file = read_file(volume, CONFIG)?;
        Ok(parse_config(&file)?.command_line.to_owned())
    })
}

/// Replaces the command line of an existing image.
pub fn set_command_line(image: &Path, command_line: &str) -> Result<()> {
    with_partition(image, |volume| {
        let file = read_file(volume, CONFIG)?;
        let config = BootConfig {
            command_line,
            ..parse_config(&file)?
        };
        let data = config
            .write()
            .map_err(|error| anyhow::anyhow!("boot.conf: {error}"))?;
        volume.root_dir().open_file(CONFIG)?.write_all(&data)?;
        Ok(())
    })
}

fn parse_config(file: &[u8]) -> Result<BootConfig<'_>> {
    BootConfig::parse(file).map_err(|error| anyhow::anyhow!("boot.conf: {error}"))
}

/// Loader and default generation of an existing image.
pub fn read_system(image: &Path) -> Result<(Vec<u8>, Generation)> {
    with_partition(image, |volume| {
        let config = read_file(volume, CONFIG)?;
        let number = parse_config(&config)?.default;
        let directory = format!("synordel/gen-{number}");
        let generation = Generation {
            number,
            core: read_file(volume, &format!("{directory}/{CORE}"))?,
            bundle: read_file(volume, &format!("{directory}/{BUNDLE}"))?,
        };
        Ok((read_file(volume, LOADER)?, generation))
    })
}

/// Flips one bit in the middle of a file, for tests.
pub fn damage(image: &Path, name: &str) -> Result<()> {
    with_partition(image, |volume| {
        let mut data = read_file(volume, name)?;
        let middle = data.len() / 2;
        *data.get_mut(middle).context("empty file")? ^= 1;
        volume.root_dir().open_file(name)?.write_all(&data)?;
        Ok(())
    })
}

#[derive(Args, Clone)]
pub struct DataOptions {
    /// File to create.
    pub path: PathBuf,
    /// Size in GiB; the file is sparse and grows with its content.
    #[arg(long, default_value_t = 16)]
    pub size: u64,
}

/// Creates an empty data disk. An existing file is user data and stays.
pub fn create_data(options: &DataOptions) -> Result<()> {
    ensure!((1..=2048).contains(&options.size), "1 to 2048 GiB");
    if options.path.exists() {
        bail!("{} exists already", options.path.display());
    }
    if let Some(parent) = options.path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut random = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let (disk_id, partition_id) = random.split_at(16);
    let sectors = options.size * 1024 * MIB / gpt::SECTOR;
    let mut disk = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&options.path)
        .with_context(|| format!("cannot create {}", options.path.display()))?;
    disk.set_len(sectors * gpt::SECTOR)?;
    gpt::Layout {
        disk: gpt::unique(disk_id.try_into()?),
        partition_type: gpt::SYNORDEL_STORE,
        partition: gpt::unique(partition_id.try_into()?),
        name: "Synordel data",
        sectors,
    }
    .write(&mut disk)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation(number: u32) -> Generation {
        Generation {
            number,
            core: vec![number as u8; 5000],
            bundle: (0..300_000u32).map(|i| (i * number) as u8).collect(),
        }
    }

    #[test]
    fn images_are_reproducible_and_readable() {
        let directory = std::env::temp_dir().join(format!("synordel-image-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let config = BootConfig {
            default: 2,
            fallback: Some(1),
            tries: Tries::Left(3),
            command_line: "lang=de",
        };
        let generations = [generation(2), generation(1)];
        let (one, two) = (directory.join("one.img"), directory.join("two.img"));
        for path in [&one, &two] {
            write_system(path, b"MZ loader", &generations, &config).unwrap();
        }
        assert!(fs::read(&one).unwrap() == fs::read(&two).unwrap());

        let (loader, system) = read_system(&one).unwrap();
        assert_eq!(loader, b"MZ loader");
        assert_eq!(system.number, 2);
        assert!(system.bundle == generations[0].bundle);

        set_command_line(&one, "lang=en test").unwrap();
        let changed = with_partition(&one, |volume| read_file(volume, CONFIG)).unwrap();
        let changed = parse_config(&changed).unwrap();
        assert_eq!(changed.command_line, "lang=en test");
        assert_eq!(changed.tries, Tries::Left(3));
        assert!(set_command_line(&one, &"x".repeat(300)).is_err());

        damage(&one, "synordel/gen-2/core.elf").unwrap();
        assert!(read_system(&one).unwrap().1.core != generations[0].core);
        fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn data_disks_are_never_overwritten() {
        let path = std::env::temp_dir().join(format!("synordel-data-{}.img", std::process::id()));
        let options = DataOptions {
            path: path.clone(),
            size: 1,
        };
        create_data(&options).unwrap();
        let mut disk = File::open(&path).unwrap();
        let (kind, _, size) = gpt::first_partition(&mut disk).unwrap();
        assert_eq!(kind, gpt::SYNORDEL_STORE);
        assert!(size > 1000 * MIB);
        assert!(create_data(&options).is_err());
        fs::remove_file(&path).unwrap();
    }
}
