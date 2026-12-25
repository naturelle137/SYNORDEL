//! The part of 9P2000.L that reading and writing a folder needs.

use alloc::vec::Vec;

/// Largest message.
pub const MSIZE: usize = 64 << 10;

/// Carries one request to the server and brings its reply.
pub trait Wire {
    /// `None`: the server cannot be reached.
    fn call(&mut self, request: &[u8]) -> impl Future<Output = Option<Vec<u8>>>;
}

const RLERROR: u8 = 7;
const TLOPEN: u8 = 12;
const TLCREATE: u8 = 14;
const TGETATTR: u8 = 24;
const TREADDIR: u8 = 40;
const TFSYNC: u8 = 50;
const TLINK: u8 = 70;
const TMKDIR: u8 = 72;
const TRENAMEAT: u8 = 74;
const TUNLINKAT: u8 = 76;
const TVERSION: u8 = 100;
const TATTACH: u8 = 104;
const TWALK: u8 = 110;
const TREAD: u8 = 116;
const TWRITE: u8 = 118;
const TCLUNK: u8 = 120;

/// Linux error numbers the folder tells apart.
pub mod errno {
    pub const EPERM: u32 = 1;
    pub const ENOENT: u32 = 2;
    pub const EACCES: u32 = 13;
    pub const EEXIST: u32 = 17;
    pub const ENOTDIR: u32 = 20;
    pub const ENOSPC: u32 = 28;
    pub const EROFS: u32 = 30;
    pub const ENOSYS: u32 = 38;
    pub const ELOOP: u32 = 40;
    pub const EOPNOTSUPP: u32 = 95;
    pub const EDQUOT: u32 = 122;
}

/// `O_RDONLY | O_NOFOLLOW | O_NONBLOCK`
const OPEN_FLAGS: u32 = 0o400000 | 0o4000;
/// `O_WRONLY | O_CREAT | O_EXCL | O_NOFOLLOW`
const CREATE_FLAGS: u32 = 0o1 | 0o100 | 0o200 | 0o400000;
/// `AT_REMOVEDIR`
const REMOVE_FOLDER: u32 = 0x200;
/// `P9_GETATTR_MODE | SIZE | MTIME`
const ATTRIBUTES: u64 = 0x1 | 0x200 | 0x40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The server says no.
    Server(u32),
    /// No reply, or one that makes no sense.
    Broken,
}

pub type Result<T> = core::result::Result<T, Error>;

pub const ROOT: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attributes {
    pub mode: u32,
    pub size: u64,
    /// Nanoseconds since 1970.
    pub modified: i64,
}

struct Message(Vec<u8>);

impl Message {
    fn new(kind: u8, tag: u16) -> Message {
        let mut bytes = Vec::from([0, 0, 0, 0, kind]);
        bytes.extend(tag.to_le_bytes());
        Message(bytes)
    }

    fn u16(mut self, value: u16) -> Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    fn u32(mut self, value: u32) -> Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    fn u64(mut self, value: u64) -> Self {
        self.0.extend(value.to_le_bytes());
        self
    }

    fn string(self, value: &[u8]) -> Self {
        // Names of files are at most 255 bytes.
        let length = value.len().min(u16::MAX.into());
        let mut this = self.u16(length as u16);
        this.0.extend(&value[..length]);
        this
    }

    fn finish(mut self) -> Vec<u8> {
        let size = self.0.len() as u32;
        self.0[..4].copy_from_slice(&size.to_le_bytes());
        self.0
    }
}

/// Reads a reply; every step checks that the bytes are there.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn bytes(&mut self, length: usize) -> Result<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(length).ok_or(Error::Broken)?;
        self.0 = rest;
        Ok(taken)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        self.bytes(N)?.try_into().map_err(|_| Error::Broken)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.array::<1>()?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        self.array().map(u16::from_le_bytes)
    }

    pub fn u32(&mut self) -> Result<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> Result<u64> {
        self.array().map(u64::from_le_bytes)
    }

    pub fn string(&mut self) -> Result<&'a [u8]> {
        let length = self.u16()?;
        self.bytes(length.into())
    }
}

pub struct Client<W> {
    wire: W,
    tag: u16,
    /// Largest message the server takes.
    msize: u32,
}

impl<W: Wire> Client<W> {
    async fn call(&mut self, kind: u8, build: impl FnOnce(Message) -> Message) -> Result<Vec<u8>> {
        self.tag = self.tag.wrapping_add(1) % 1000;
        let request = build(Message::new(kind, self.tag)).finish();
        let mut reply = self.wire.call(&request).await.ok_or(Error::Broken)?;
        let mut header = Reader(&reply);
        let size = header.u32()? as usize;
        let answer = header.u8()?;
        let tag = header.u16()?;
        if size < 7 || size > reply.len() || tag != u16::from_le_bytes([request[5], request[6]]) {
            return Err(Error::Broken);
        }
        reply.truncate(size);
        if answer == RLERROR {
            return Err(Error::Server(Reader(&reply[7..]).u32()?));
        }
        if answer != kind + 1 {
            return Err(Error::Broken);
        }
        reply.drain(..7);
        Ok(reply)
    }

    /// Agrees on the protocol and attaches the folder as [`ROOT`].
    pub async fn attach(wire: W) -> Result<Client<W>> {
        let mut client = Client {
            wire,
            tag: 0,
            msize: MSIZE as u32,
        };
        let reply = client
            .call(TVERSION, |m| m.u32(MSIZE as u32).string(b"9P2000.L"))
            .await?;
        let mut reader = Reader(&reply);
        let msize = reader.u32()?;
        if reader.string()? != b"9P2000.L" || msize < 4096 {
            return Err(Error::Broken);
        }
        client.msize = msize.min(MSIZE as u32);
        client
            .call(TATTACH, |m| {
                m.u32(ROOT)
                    .u32(u32::MAX)
                    .string(b"synordel")
                    .string(b"")
                    .u32(u32::MAX)
            })
            .await?;
        Ok(client)
    }

    /// Makes `fid` stand for what is at `names` below the folder. The server
    /// follows no symbolic link on the way.
    pub async fn walk(&mut self, fid: u32, names: &[&[u8]]) -> Result<()> {
        let reply = self
            .call(TWALK, |m| {
                let start = m.u32(ROOT).u32(fid).u16(names.len() as u16);
                names.iter().fold(start, |m, name| m.string(name))
            })
            .await?;
        // Fewer steps than names: the new fid does not exist.
        match usize::from(Reader(&reply).u16()?) == names.len() {
            true => Ok(()),
            false => Err(Error::Server(errno::ENOENT)),
        }
    }

    pub async fn clunk(&mut self, fid: u32) -> Result<()> {
        self.call(TCLUNK, |m| m.u32(fid)).await.map(drop)
    }

    pub async fn attributes(&mut self, fid: u32) -> Result<Attributes> {
        let reply = self.call(TGETATTR, |m| m.u32(fid).u64(ATTRIBUTES)).await?;
        let mut reader = Reader(&reply);
        reader.bytes(8 + 13)?;
        let mode = reader.u32()?;
        // uid, gid, nlink, rdev
        reader.bytes(4 + 4 + 8 + 8)?;
        let size = reader.u64()?;
        // blksize, blocks, atime
        reader.bytes(8 + 8 + 16)?;
        let (seconds, nanos) = (reader.u64()? as i64, reader.u64()?);
        let modified = seconds
            .saturating_mul(1_000_000_000)
            .saturating_add(nanos.min(999_999_999) as i64);
        Ok(Attributes {
            mode,
            size,
            modified,
        })
    }

    pub async fn open(&mut self, fid: u32) -> Result<()> {
        self.call(TLOPEN, |m| m.u32(fid).u32(OPEN_FLAGS))
            .await
            .map(drop)
    }

    /// Names from `offset` on, and where to go on; empty at the end.
    pub async fn read_folder(&mut self, fid: u32, offset: u64) -> Result<(Vec<Vec<u8>>, u64)> {
        let count = self.msize - 24;
        let reply = self
            .call(TREADDIR, |m| m.u32(fid).u64(offset).u32(count))
            .await?;
        let mut reader = Reader(&reply);
        let length = reader.u32()?;
        let mut entries = Reader(reader.bytes(length as usize)?);
        let (mut names, mut next) = (Vec::new(), offset);
        while !entries.is_empty() {
            entries.bytes(13)?;
            next = entries.u64()?;
            entries.u8()?;
            names.push(entries.string()?.to_vec());
        }
        Ok((names, next))
    }

    /// Bytes from `offset` on; empty at the end.
    pub async fn read(&mut self, fid: u32, offset: u64) -> Result<Vec<u8>> {
        let count = self.msize - 24;
        let mut reply = self
            .call(TREAD, |m| m.u32(fid).u64(offset).u32(count))
            .await?;
        let length = Reader(&reply).u32()?;
        if length > count || length as usize > reply.len() - 4 {
            return Err(Error::Broken);
        }
        reply.truncate(4 + length as usize);
        reply.drain(..4);
        Ok(reply)
    }

    /// Largest part of a file one request writes.
    pub fn write_size(&self) -> usize {
        self.msize as usize - 24
    }

    /// Makes the file `name` in the folder of `fid`; `fid` then stands for it,
    /// open for writing. `EEXIST`: there is something with this name.
    pub async fn create(&mut self, fid: u32, name: &[u8]) -> Result<()> {
        self.call(TLCREATE, |m| {
            m.u32(fid)
                .string(name)
                .u32(CREATE_FLAGS)
                .u32(0o644)
                .u32(0)
        })
        .await
        .map(drop)
    }

    /// Writes all of `part`, at most [`Client::write_size`] bytes.
    pub async fn write(&mut self, fid: u32, mut offset: u64, mut part: &[u8]) -> Result<()> {
        while !part.is_empty() {
            let reply = self
                .call(TWRITE, |m| {
                    let mut m = m.u32(fid).u64(offset).u32(part.len() as u32);
                    m.0.extend_from_slice(part);
                    m
                })
                .await?;
            let written = Reader(&reply).u32()? as usize;
            if written == 0 || written > part.len() {
                return Err(Error::Broken);
            }
            offset += written as u64;
            part = &part[written..];
        }
        Ok(())
    }

    pub async fn sync(&mut self, fid: u32) -> Result<()> {
        self.call(TFSYNC, |m| m.u32(fid).u32(0)).await.map(drop)
    }

    pub async fn make_folder(&mut self, folder: u32, name: &[u8]) -> Result<()> {
        self.call(TMKDIR, |m| m.u32(folder).string(name).u32(0o755).u32(0))
            .await
            .map(drop)
    }

    /// Gives the file of `fid` a second name; never over an existing one.
    pub async fn link(&mut self, folder: u32, fid: u32, name: &[u8]) -> Result<()> {
        self.call(TLINK, |m| m.u32(folder).u32(fid).string(name))
            .await
            .map(drop)
    }

    /// Renames within one folder, over what has the new name.
    pub async fn rename(&mut self, folder: u32, from: &[u8], to: &[u8]) -> Result<()> {
        self.call(TRENAMEAT, |m| {
            m.u32(folder).string(from).u32(folder).string(to)
        })
        .await
        .map(drop)
    }

    /// Removes a file, or an empty folder.
    pub async fn remove(&mut self, folder: u32, name: &[u8], is_folder: bool) -> Result<()> {
        let flags = if is_folder { REMOVE_FOLDER } else { 0 };
        self.call(TUNLINKAT, |m| m.u32(folder).string(name).u32(flags))
            .await
            .map(drop)
    }
}
