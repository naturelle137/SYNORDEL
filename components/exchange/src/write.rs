//! Writing into the folder. A file is written under a hidden name beside its
//! place and gets its name with the others ([`Folder::publish`]), so nothing
//! half is ever seen under a name, and a failure changes nothing.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange_writer::Found;

use crate::folder::{FILE, FOLDER, Folder, MAX_DEPTH, TYPE, WORK, is_plain_name};
use crate::p9::{Error, Result as Reply, Wire, errno};

/// Staged files are called so; the listing removes those nobody has staged.
pub const PART: &str = ".synordel-part-";
/// Files that wait for `publish` at one time.
pub const MAX_STAGED: usize = 8192;
/// Longest name a host takes.
const MAX_NAME: usize = 255;
/// A second fid, for the file that is linked.
const OTHER: u32 = 2;

#[derive(Debug)]
pub(crate) struct Staged {
    /// Folder of the file.
    at: Vec<String>,
    name: String,
    part: String,
    replace: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Stage {
    pub(crate) files: Vec<Staged>,
    /// Folders that were made for them, outer ones first.
    folders: Vec<Vec<String>>,
}

impl Stage {
    pub(crate) fn holds(&self, part: &[u8]) -> bool {
        self.files.iter().any(|file| file.part.as_bytes() == part)
    }
}

/// What the host said no with.
fn convert(error: Error) -> ExchangeError {
    match error {
        Error::Server(errno::ENOSPC | errno::EDQUOT) => ExchangeError::NoSpace,
        Error::Server(errno::EROFS | errno::EACCES | errno::EPERM) => ExchangeError::ReadOnly,
        Error::Server(errno::EEXIST | errno::ENOTDIR) => ExchangeError::Exists,
        Error::Server(errno::ENOENT) => ExchangeError::Gone,
        Error::Server(_) => ExchangeError::Unreadable,
        Error::Broken => ExchangeError::Device,
    }
}

/// The names of a path that can be written: what the listing would show.
fn names(path: &str) -> Result<Vec<String>, ExchangeError> {
    let names: Vec<String> = path.split('/').map(String::from).collect();
    let fine = |name: &String| {
        is_plain_name(name) && !name.starts_with('.') && name.len() <= MAX_NAME
    };
    match names.len() <= MAX_DEPTH && names.iter().all(fine) {
        true => Ok(names),
        false => Err(ExchangeError::BadPath),
    }
}

fn bytes(path: &[String]) -> Vec<&[u8]> {
    path.iter().map(|name| name.as_bytes()).collect()
}

/// The hidden name a file is staged under (FNV-1a of its own).
fn part_of(name: &str) -> String {
    let hash = name.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{PART}{hash:016x}")
}

impl<W: Wire> Folder<W> {
    pub async fn look(&mut self, path: &str) -> Result<(Found, u64), ExchangeError> {
        let names = names(path)?;
        let found = self
            .at(&bytes(&names), async |client| client.attributes(WORK).await)
            .await;
        match found {
            Ok(attributes) => Ok(match attributes.mode & TYPE {
                FILE => (Found::File, attributes.size),
                FOLDER => (Found::Folder, 0),
                _ => (Found::Other, 0),
            }),
            // Something on the way is no folder: nothing is at this path.
            Err(Error::Server(errno::ENOENT | errno::ENOTDIR)) => Ok((Found::Nothing, 0)),
            Err(error) => Err(convert(error)),
        }
    }

    /// Makes the folders of `path` that are missing.
    async fn folders(&mut self, path: &[String]) -> Result<(), ExchangeError> {
        for depth in 1..=path.len() {
            let found = self
                .at(&bytes(&path[..depth]), async |client| {
                    client.attributes(WORK).await
                })
                .await;
            match found {
                Ok(attributes) if attributes.mode & TYPE == FOLDER => continue,
                Ok(_) => return Err(ExchangeError::Exists),
                Err(Error::Server(errno::ENOENT)) => {}
                Err(error) => return Err(convert(error)),
            }
            let name = path[depth - 1].clone();
            self.at(&bytes(&path[..depth - 1]), async |client| {
                client.make_folder(WORK, name.as_bytes()).await
            })
            .await
            .map_err(convert)?;
            self.stage.folders.push(path[..depth].to_vec());
        }
        Ok(())
    }

    /// Writes `size` bytes under a hidden name for `path`. `source` fills the
    /// part that begins at the given offset.
    pub async fn stage(
        &mut self,
        path: &str,
        size: u64,
        replace: bool,
        mut source: impl FnMut(u64, &mut [u8]) -> bool,
    ) -> Result<(), ExchangeError> {
        let mut at = names(path)?;
        let name = at.pop().ok_or(ExchangeError::BadPath)?;
        if self.stage.files.len() >= MAX_STAGED {
            return Err(ExchangeError::TooLarge);
        }
        let part = part_of(&name);
        if self
            .stage
            .files
            .iter()
            .any(|file| file.part == part && file.at == at)
        {
            return Err(ExchangeError::Exists);
        }
        self.folders(&at).await?;
        let mut failed = None;
        let largest = self.client.write_size();
        let written: Reply<()> = self
            .at(&bytes(&at), async |client| {
                if let Err(error) = client.create(WORK, part.as_bytes()).await {
                    if error != Error::Server(errno::EEXIST) {
                        return Err(error);
                    }
                    // Left by a machine that was switched off while writing.
                    client.remove(WORK, part.as_bytes(), false).await?;
                    client.create(WORK, part.as_bytes()).await?;
                }
                let mut buffer = alloc::vec![0; largest];
                let mut offset = 0;
                while offset < size {
                    let length = (size - offset).min(largest as u64) as usize;
                    if !source(offset, &mut buffer[..length]) {
                        failed = Some(ExchangeError::Device);
                        return Ok(());
                    }
                    client.write(WORK, offset, &buffer[..length]).await?;
                    offset += length as u64;
                }
                client.sync(WORK).await
            })
            .await;
        let result = match failed {
            Some(error) => Err(error),
            None => written.map_err(convert),
        };
        match result {
            Ok(()) => {
                self.stage.files.push(Staged {
                    at,
                    name,
                    part,
                    replace,
                });
                Ok(())
            }
            Err(error) => {
                // Full: the half file goes at once.
                let _ = self.unlink(&at, part.as_bytes(), false).await;
                Err(error)
            }
        }
    }

    async fn unlink(&mut self, at: &[String], name: &[u8], folder: bool) -> Reply<()> {
        self.at(&bytes(at), async |client| {
            client.remove(WORK, name, folder).await
        })
        .await
    }

    /// Gives every staged file its name.
    pub async fn publish(&mut self) -> Result<(), ExchangeError> {
        // Nothing gets a name if one of them may not.
        for index in 0..self.stage.files.len() {
            let file = &self.stage.files[index];
            let mut path = file.at.clone();
            path.push(file.name.clone());
            let replace = file.replace;
            let (found, _) = self.look(&path.join("/")).await?;
            if found == Found::Folder || found != Found::Nothing && !replace {
                return Err(ExchangeError::Exists);
            }
        }
        while let Some(file) = self.stage.files.first() {
            let (at, name, part) = (file.at.clone(), file.name.clone(), file.part.clone());
            self.name_it(&at, &name, &part, file.replace).await?;
            self.stage.files.remove(0);
        }
        self.stage.folders.clear();
        Ok(())
    }

    async fn name_it(
        &mut self,
        at: &[String],
        name: &str,
        part: &str,
        replace: bool,
    ) -> Result<(), ExchangeError> {
        if !replace {
            let mut path = at.to_vec();
            path.push(part.into());
            // A second name cannot replace anything, unlike a new one.
            let linked = self
                .with_file(&bytes(&path), &bytes(at), async |client| {
                    client.link(WORK, OTHER, name.as_bytes()).await
                })
                .await;
            match linked {
                Ok(()) => {
                    // The file has its name; a leftover is removed later.
                    let _ = self.unlink(at, part.as_bytes(), false).await;
                    return Ok(());
                }
                // Hosts without links: `publish` has just looked.
                Err(Error::Server(
                    errno::EPERM | errno::EOPNOTSUPP | errno::ENOSYS,
                )) => {}
                Err(error) => return Err(convert(error)),
            }
        }
        self.at(&bytes(at), async |client| {
            client.rename(WORK, part.as_bytes(), name.as_bytes()).await
        })
        .await
        .map_err(convert)
    }

    /// Runs `use_it` with the fid `OTHER` at `file` and `WORK` at `folder`.
    async fn with_file(
        &mut self,
        file: &[&[u8]],
        folder: &[&[u8]],
        use_it: impl AsyncFnOnce(&mut crate::p9::Client<W>) -> Reply<()>,
    ) -> Reply<()> {
        self.client.walk(OTHER, file).await?;
        let result = self.at(folder, use_it).await;
        let given_back = self.client.clunk(OTHER).await;
        result.and(given_back)
    }

    /// Removes what is staged and the folders made for it, as far as the host
    /// lets it.
    pub async fn discard(&mut self) {
        let stage = core::mem::take(&mut self.stage);
        for file in stage.files {
            let _ = self.unlink(&file.at, file.part.as_bytes(), false).await;
        }
        for folder in stage.folders.iter().rev() {
            if let Some((name, at)) = folder.split_last() {
                let _ = self.unlink(at, name.as_bytes(), true).await;
            }
        }
    }
}
