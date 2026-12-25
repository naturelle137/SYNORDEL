//! Listing and reading the folder.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::exchange::ExchangeError;
use synordel_contracts::exchange::exchange::{Problem, SharedFile};

use crate::p9::{Client, Error, Wire, errno};
use crate::write::{PART, Stage};

/// Files of a listing. Beyond that the listing says that there are more.
pub const MAX_FILES: usize = 2000;
/// Folders in folders that are looked into.
pub const MAX_DEPTH: usize = 4;
/// Names that are looked at for one listing, also those that are not listed.
const MAX_NAMES: usize = 4 * MAX_FILES;
/// Calls of [`Client::read_folder`] for one folder. A server that never ends
/// its answer does not keep the driver for ever.
const MAX_PARTS: usize = 1000;

pub(crate) const TYPE: u32 = 0o170000;
pub(crate) const FOLDER: u32 = 0o040000;
pub(crate) const FILE: u32 = 0o100000;
const LINK: u32 = 0o120000;

/// The fid for whatever is being looked at; requests come one at a time.
pub(crate) const WORK: u32 = 1;

/// Characters that change how other text is read or cannot be seen.
fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
        )
        || matches!(c, '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{feff}' | '\u{fffd}')
}

/// Whether a name is what it looks like: text without control or direction
/// characters that leads nowhere else.
pub fn is_plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains(is_hidden)
}

/// The name as it can be shown.
fn shown(name: &[u8]) -> String {
    String::from_utf8_lossy(name)
        .chars()
        .map(|c| if is_hidden(c) { '\u{fffd}' } else { c })
        .collect()
}

fn convert(error: Error) -> ExchangeError {
    match error {
        Error::Server(errno::ENOENT | errno::ENOTDIR) => ExchangeError::Gone,
        Error::Server(errno::EACCES | errno::EPERM) => ExchangeError::Unreadable,
        Error::Server(errno::ELOOP) => ExchangeError::NotAFile,
        Error::Server(_) => ExchangeError::Unreadable,
        Error::Broken => ExchangeError::Device,
    }
}

pub struct Folder<W> {
    pub(crate) client: Client<W>,
    /// A reply was lost: the server may still hold the work fid.
    stale: bool,
    /// What waits for its name.
    pub(crate) stage: Stage,
}

struct Listing {
    files: Vec<SharedFile>,
    names: usize,
    truncated: bool,
}

impl<W: Wire> Folder<W> {
    pub async fn attach(wire: W) -> Result<Folder<W>, ExchangeError> {
        let client = Client::attach(wire).await.map_err(convert)?;
        Ok(Folder {
            client,
            stale: false,
            stage: Stage::default(),
        })
    }

    /// Runs `use_it` with the work fid at `path` and gives the fid back.
    pub(crate) async fn at<T>(
        &mut self,
        path: &[&[u8]],
        use_it: impl AsyncFnOnce(&mut Client<W>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if self.stale {
            // An error only says that the server did not have it.
            let _ = self.client.clunk(WORK).await;
            self.stale = false;
        }
        let result = match self.client.walk(WORK, path).await {
            Ok(()) => {
                let result = use_it(&mut self.client).await;
                let given_back = self.client.clunk(WORK).await;
                result.and_then(|value| given_back.map(|()| value))
            }
            Err(error) => Err(error),
        };
        self.stale = matches!(result, Err(Error::Broken));
        result
    }

    async fn names(&mut self, path: &[&[u8]]) -> Result<(Vec<Vec<u8>>, bool), Error> {
        self.at(path, async |client| {
            client.open(WORK).await?;
            let (mut all, mut offset) = (Vec::new(), 0);
            for _ in 0..MAX_PARTS {
                let (mut part, next) = client.read_folder(WORK, offset).await?;
                if part.is_empty() {
                    return Ok((all, false));
                }
                all.append(&mut part);
                if all.len() > MAX_NAMES || next == offset {
                    break;
                }
                offset = next;
            }
            Ok((all, true))
        })
        .await
    }

    /// All files, in the order of their paths; `true` if there are more.
    pub async fn list(&mut self) -> Result<(Vec<SharedFile>, bool), ExchangeError> {
        let mut listing = Listing {
            files: Vec::new(),
            names: 0,
            truncated: false,
        };
        // Folders that wait, with their path as it is shown.
        let mut waiting: Vec<(Vec<Vec<u8>>, String)> = Vec::from([(Vec::new(), String::new())]);
        while let Some((folder, prefix)) = waiting.pop() {
            let parts: Vec<&[u8]> = folder.iter().map(Vec::as_slice).collect();
            let (mut names, more) = match self.names(&parts).await {
                Ok(found) => found,
                Err(Error::Broken) => return Err(ExchangeError::Device),
                // The folder itself has to be there.
                Err(error) if folder.is_empty() => return Err(convert(error)),
                Err(_) => {
                    let mut gone = file(prefix, Problem::Unreadable);
                    gone.path.pop();
                    listing.files.push(gone);
                    continue;
                }
            };
            listing.truncated |= more;
            names.sort();
            for name in names {
                // Left by a machine that was switched off while writing.
                if name.starts_with(PART.as_bytes()) && !self.stage.holds(&name) {
                    let part = name.clone();
                    let removed = self
                        .at(&parts, async |client| {
                            client.remove(WORK, &part, false).await
                        })
                        .await;
                    if removed == Err(Error::Broken) {
                        return Err(ExchangeError::Device);
                    }
                }
                // Hidden files, such as half finished downloads.
                if name.first() == Some(&b'.') {
                    continue;
                }
                listing.names += 1;
                if listing.files.len() >= MAX_FILES || listing.names > MAX_NAMES {
                    listing.truncated = true;
                    break;
                }
                let mut path = folder.clone();
                path.push(name.clone());
                let good = core::str::from_utf8(&name)
                    .ok()
                    .filter(|n| is_plain_name(n));
                let shown = alloc::format!("{prefix}{}", shown(&name));
                let parts: Vec<&[u8]> = path.iter().map(Vec::as_slice).collect();
                let attributes = self
                    .at(&parts, async |client| client.attributes(WORK).await)
                    .await;
                let attributes = match attributes {
                    Ok(attributes) => attributes,
                    Err(Error::Broken) => return Err(ExchangeError::Device),
                    // Gone since the folder was read.
                    Err(Error::Server(errno::ENOENT)) => continue,
                    Err(_) => {
                        listing.files.push(file(shown, Problem::Unreadable));
                        continue;
                    }
                };
                let problem = match attributes.mode & TYPE {
                    FOLDER if good.is_some() && path.len() < MAX_DEPTH => {
                        waiting.push((path, alloc::format!("{shown}/")));
                        continue;
                    }
                    FOLDER => {
                        listing.truncated |= good.is_some();
                        if good.is_some() {
                            continue;
                        }
                        Problem::Name
                    }
                    _ if good.is_none() => Problem::Name,
                    FILE => Problem::None,
                    LINK => Problem::Link,
                    _ => Problem::Special,
                };
                listing.files.push(SharedFile {
                    path: shown,
                    size: attributes.size,
                    modified: attributes.modified,
                    problem,
                });
            }
        }
        listing.files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok((listing.files, listing.truncated))
    }

    /// Reads the file at `path` and hands its parts to `take` in order. At
    /// most `limit` bytes; returns how many there were.
    pub async fn read(
        &mut self,
        path: &str,
        limit: u64,
        mut take: impl FnMut(u64, &[u8]) -> bool,
    ) -> Result<u64, ExchangeError> {
        let names: Vec<&str> = path.split('/').collect();
        if names.len() > MAX_DEPTH || !names.iter().all(|name| is_plain_name(name)) {
            return Err(ExchangeError::BadPath);
        }
        let parts: Vec<&[u8]> = names.iter().map(|name| name.as_bytes()).collect();
        let mut failed = None;
        let read = self
            .at(&parts, async |client| {
                let attributes = client.attributes(WORK).await?;
                // A pipe would keep the driver waiting.
                if attributes.mode & TYPE != FILE {
                    failed = Some(ExchangeError::NotAFile);
                    return Ok(0);
                }
                if attributes.size > limit {
                    failed = Some(ExchangeError::TooLarge);
                    return Ok(0);
                }
                client.open(WORK).await?;
                let mut length = 0u64;
                loop {
                    let part = client.read(WORK, length).await?;
                    if part.is_empty() {
                        return Ok(length);
                    }
                    // It has grown since it was looked at.
                    if part.len() as u64 > limit - length {
                        failed = Some(ExchangeError::TooLarge);
                        return Ok(0);
                    }
                    if !take(length, &part) {
                        failed = Some(ExchangeError::Device);
                        return Ok(0);
                    }
                    length += part.len() as u64;
                }
            })
            .await;
        match failed {
            Some(error) => Err(error),
            None => read.map_err(convert),
        }
    }
}

fn file(path: String, problem: Problem) -> SharedFile {
    SharedFile {
        path,
        size: 0,
        modified: 0,
        problem,
    }
}
