//! Access to the EFI system partition the loader was started from.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use synordel_boot::manifest::FileDigest;
use uefi::proto::media::file::{
    Directory, File, FileAttribute, FileInfo, FileMode, RegularFile,
};
use uefi::{CString16, boot};

/// Small enough for a smooth progress line, large enough for full speed.
const CHUNK: usize = 1024 * 1024;

pub struct Partition {
    root: Directory,
}

impl Partition {
    pub fn open() -> Result<Self, String> {
        let mut system = boot::get_image_file_system(boot::image_handle())
            .map_err(|error| format!("boot partition not readable: {error}"))?;
        let root = system
            .open_volume()
            .map_err(|error| format!("boot partition not readable: {error}"))?;
        Ok(Partition { root })
    }

    fn file(&mut self, path: &str, mode: FileMode) -> Result<RegularFile, String> {
        let name = CString16::try_from(path.replace('/', "\\").as_str())
            .map_err(|_| format!("{path}: invalid name"))?;
        self.root
            .open(&name, mode, FileAttribute::empty())
            .map_err(|error| format!("{path}: {error}"))?
            .into_regular_file()
            .ok_or_else(|| format!("{path}: is a directory"))
    }

    /// Reads a small text file.
    pub fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>, String> {
        let mut file = self.file(path, FileMode::Read)?;
        let size = size_of(&mut file, path)?;
        if size > limit as u64 {
            return Err(format!("{path}: larger than {limit} bytes"));
        }
        let mut data = vec![0; size as usize];
        read_all(&mut file, path, &mut data, |_| {})?;
        Ok(data)
    }

    /// Overwrites a file in place; its size does not change.
    pub fn rewrite(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let mut file = self.file(path, FileMode::ReadWrite)?;
        if size_of(&mut file, path)? != data.len() as u64 {
            return Err(format!("{path}: must be {} bytes", data.len()));
        }
        file.write(data)
            .map_err(|error| format!("{path}: {}", error.status()))?;
        file.flush().map_err(|error| format!("{path}: {error}"))
    }

    /// Opens a file of a generation and checks its size, before memory is
    /// allocated for it.
    pub fn verified(&mut self, path: String, digest: FileDigest) -> Result<Verified, String> {
        let mut file = self.file(&path, FileMode::Read)?;
        if size_of(&mut file, &path)? != digest.size {
            return Err(format!("{path}: wrong size"));
        }
        Ok(Verified { file, path, digest })
    }
}

pub struct Verified {
    file: RegularFile,
    path: String,
    digest: FileDigest,
}

impl Verified {
    /// Fills `target` (exactly the size of the file) and checks the hash.
    /// `progress` receives the number of bytes of each step.
    pub fn load(mut self, target: &mut [u8], progress: impl FnMut(u64)) -> Result<(), String> {
        let hash = read_all(&mut self.file, &self.path, target, progress)?;
        if hash != self.digest.hash {
            return Err(format!("{}: damaged (wrong BLAKE3 hash)", self.path));
        }
        Ok(())
    }
}

fn size_of(file: &mut RegularFile, path: &str) -> Result<u64, String> {
    file.get_boxed_info::<FileInfo>()
        .map(|info| info.file_size())
        .map_err(|error| format!("{path}: {error}"))
}

fn read_all(
    file: &mut RegularFile,
    path: &str,
    target: &mut [u8],
    mut progress: impl FnMut(u64),
) -> Result<[u8; 32], String> {
    let mut hasher = blake3::Hasher::new();
    let mut done = 0;
    while done < target.len() {
        let end = target.len().min(done + CHUNK);
        let count = file
            .read(&mut target[done..end])
            .map_err(|error| format!("{path}: {}", error.status()))?;
        if count == 0 {
            return Err(format!("{path}: ends too early"));
        }
        hasher.update(&target[done..done + count]);
        done += count;
        progress(count as u64);
    }
    Ok(*hasher.finalize().as_bytes())
}
