//! Key space of the one tree that holds all metadata. The first byte is the
//! table; `docs/store-format.md` describes every record.

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::text::IN_NAME;
use crate::types::*;

/// object id, segment → object record
pub(crate) const OBJECT: u8 = 0x01;
/// object id, version id, segment → version record
pub(crate) const VERSION: u8 = 0x02;
/// object id, branch name → version id
pub(crate) const BRANCH: u8 = 0x03;
/// source, kind, target → relation
pub(crate) const RELATION: u8 = 0x04;
/// target, kind, source → nothing
pub(crate) const REVERSE: u8 = 0x05;
/// hash → chunk record
pub(crate) const CHUNK: u8 = 0x06;
/// kind, 0, object id → nothing
pub(crate) const KIND: u8 = 0x07;
/// inverted modification time, object id → nothing
pub(crate) const RECENT: u8 = 0x08;
/// term → nothing
pub(crate) const TERM: u8 = 0x09;
/// 0 = in the name or 1 = only elsewhere, term, 0, object id → places
pub(crate) const POSTING: u8 = 0x0a;
/// object id, segment → terms of the object
pub(crate) const TERMS_OF: u8 = 0x0b;
/// generation → snapshot
pub(crate) const SNAPSHOT: u8 = 0x0c;
/// snapshot, generation, number → extents only snapshots still need
pub(crate) const DEAD: u8 = 0x0d;
/// token, segment → undo record
pub(crate) const UNDO: u8 = 0x0e;
/// upload, number → hashes an unfinished upload refers to
pub(crate) const UPLOAD: u8 = 0x0f;
/// object id → nothing: erased, records still to be removed
pub(crate) const ERASED: u8 = 0x10;
/// hash → nothing: unreferenced node whose children are still counted
pub(crate) const ORPHAN: u8 = 0x11;

pub(crate) struct Key(pub Vec<u8>);

impl Key {
    pub fn new(table: u8) -> Self {
        let mut key = Vec::with_capacity(64);
        key.push(table);
        Key(key)
    }
    pub fn raw(mut self, part: &[u8]) -> Self {
        self.0.extend_from_slice(part);
        self
    }
    pub fn id(self, id: &ObjectId) -> Self {
        self.raw(&id.0)
    }
    pub fn u64(self, n: u64) -> Self {
        self.raw(&n.to_be_bytes())
    }
    pub fn u32(self, n: u32) -> Self {
        self.raw(&n.to_be_bytes())
    }
    /// Length-prefixed, so that no kind is the prefix of another.
    pub fn sized(self, text: &str) -> Self {
        self.raw(&[text.len() as u8]).raw(text.as_bytes())
    }
    pub fn done(self) -> Vec<u8> {
        self.0
    }
}

pub(crate) fn object(id: &ObjectId) -> Vec<u8> {
    Key::new(OBJECT).id(id).done()
}
pub(crate) fn version(id: &ObjectId, version: &VersionId) -> Vec<u8> {
    Key::new(VERSION).id(id).raw(&version.0).done()
}
pub(crate) fn branch(id: &ObjectId, name: &str) -> Vec<u8> {
    Key::new(BRANCH).id(id).raw(name.as_bytes()).done()
}
pub(crate) fn relation(table: u8, from: &ObjectId, kind: &str, to: &ObjectId) -> Vec<u8> {
    Key::new(table).id(from).sized(kind).id(to).done()
}
pub(crate) fn chunk(table: u8, hash: &ContentHash) -> Vec<u8> {
    Key::new(table).raw(&hash.0).done()
}
pub(crate) fn kind(kind: &str, id: &ObjectId) -> Vec<u8> {
    Key::new(KIND).raw(kind.as_bytes()).raw(&[0]).id(id).done()
}
pub(crate) fn recent(modified: i64, id: &ObjectId) -> Vec<u8> {
    // Newest first: flip the sign bit for order, then invert everything.
    let n = !((modified as u64) ^ (1 << 63));
    Key::new(RECENT).u64(n).id(id).done()
}
/// Start of the postings of a term, in names or elsewhere.
pub(crate) fn postings(in_name: bool, term: &[u8]) -> Vec<u8> {
    Key::new(POSTING)
        .raw(&[!in_name as u8])
        .raw(term)
        .raw(&[0])
        .done()
}
pub(crate) fn posting(term: &str, places: u8, id: &ObjectId) -> Vec<u8> {
    Key(postings(places & IN_NAME != 0, term.as_bytes()))
        .id(id)
        .done()
}
pub(crate) fn term(term: &str) -> Vec<u8> {
    Key::new(TERM).raw(term.as_bytes()).done()
}

/// The object id a key ends with.
pub(crate) fn trailing_id(key: &[u8]) -> Result<ObjectId> {
    key.last_chunk::<16>()
        .map(|id| ObjectId(*id))
        .ok_or(Error::Corrupt)
}

/// Kind and far end of a relation key.
pub(crate) fn relation_parts(key: &[u8]) -> Result<(&str, ObjectId)> {
    let len = usize::from(*key.get(17).ok_or(Error::Corrupt)?);
    let kind = key.get(18..18 + len).ok_or(Error::Corrupt)?;
    let id = key.get(18 + len..).ok_or(Error::Corrupt)?;
    Ok((
        core::str::from_utf8(kind).map_err(|_| Error::Corrupt)?,
        ObjectId(id.try_into().map_err(|_| Error::Corrupt)?),
    ))
}

/// The object id most keys have after the table byte.
pub(crate) fn leading_id(key: &[u8]) -> Result<ObjectId> {
    key.get(1..17)
        .and_then(|id| id.try_into().ok())
        .map(ObjectId)
        .ok_or(Error::Corrupt)
}

pub(crate) fn hash_at(key: &[u8], at: usize) -> Result<[u8; 32]> {
    key.get(at..at + 32)
        .and_then(|h| h.try_into().ok())
        .ok_or(Error::Corrupt)
}

pub(crate) fn u64_at(key: &[u8], at: usize) -> Result<u64> {
    key.get(at..at + 8)
        .and_then(|h| h.try_into().ok())
        .map(u64::from_be_bytes)
        .ok_or(Error::Corrupt)
}
