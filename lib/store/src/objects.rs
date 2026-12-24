//! Object, version and relation records, and reading them.

use alloc::collections::{BTreeSet, BinaryHeap};
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use crate::codec::{Dec, Enc};
use crate::content::Body;
use crate::error::{Error, Result};
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::page::Page;
use crate::tree::Tree;
use crate::types::*;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Object {
    pub recovery: bool,
    pub modified: i64,
    pub created: i64,
    /// Generation of the last change to this record.
    pub touched: u64,
    pub size: u64,
    pub head: VersionId,
    pub versions: u32,
    pub branch: String,
    pub kind: String,
    pub name: String,
    pub properties: Vec<Property>,
}

pub(crate) fn encode_properties(e: &mut Enc, properties: &[Property]) {
    e.uint(properties.len() as u64);
    for p in properties {
        e.str(&p.name).value(&p.value);
    }
}

impl Object {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        // Recovery and time first: queries read them without the rest.
        e.u8(self.recovery as u8)
            .i64(self.modified)
            .i64(self.created)
            .uint(self.touched)
            .uint(self.size)
            .raw(&self.head.0)
            .uint(u64::from(self.versions))
            .str(&self.branch)
            .str(&self.kind)
            .str(&self.name);
        encode_properties(&mut e, &self.properties);
        e.0
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        let mut d = Dec(raw);
        let mut object = Object {
            recovery: d.u8()? != 0,
            modified: d.i64()?,
            created: d.i64()?,
            touched: d.uint()?,
            size: d.uint()?,
            head: VersionId(d.array()?),
            versions: d.u32()?,
            branch: d.str()?,
            kind: d.str()?,
            name: d.str()?,
            properties: Vec::new(),
        };
        for _ in 0..d.count()? {
            object.properties.push(Property {
                name: d.str()?,
                value: d.value()?,
            });
        }
        d.end()?;
        Ok(object)
    }

    pub fn info(self, id: ObjectId) -> ObjectInfo {
        ObjectInfo {
            id,
            kind: self.kind,
            name: self.name,
            size: self.size,
            created: self.created,
            modified: self.modified,
            head: self.head,
            versions: self.versions,
            branch: self.branch,
            properties: self.properties,
            recovery: self.recovery,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Version {
    pub parents: Vec<VersionId>,
    pub generation: u64,
    pub time: i64,
    pub origin: Origin,
    pub author: String,
    pub message: String,
    pub branch: String,
    pub body: Body,
}

impl Version {
    pub fn encode(&self) -> Vec<u8> {
        let mut e = Enc::default();
        e.uint(self.parents.len() as u64);
        for p in &self.parents {
            e.raw(&p.0);
        }
        e.uint(self.generation)
            .i64(self.time)
            .origin(self.origin)
            .str(&self.author)
            .str(&self.message)
            .str(&self.branch);
        self.body.encode(&mut e);
        e.0
    }

    pub fn decode(raw: &[u8]) -> Result<Self> {
        let mut d = Dec(raw);
        let mut parents = Vec::new();
        for _ in 0..d.count()? {
            parents.push(VersionId(d.array()?));
        }
        let version = Version {
            parents,
            generation: d.uint()?,
            time: d.i64()?,
            origin: d.origin()?,
            author: d.str()?,
            message: d.str()?,
            branch: d.str()?,
            body: Body::decode(&mut d)?,
        };
        d.end()?;
        Ok(version)
    }

    /// The identity covers everything, including the parents' identities.
    pub fn id(object: &ObjectId, record: &[u8]) -> VersionId {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&object.0).update(record);
        VersionId(*hasher.finalize().as_bytes())
    }

    pub fn info(self, id: VersionId) -> VersionInfo {
        VersionInfo {
            id,
            size: self.body.size(),
            parents: self.parents,
            time: self.time,
            origin: self.origin,
            author: self.author,
            message: self.message,
            branch: self.branch,
            generation: self.generation,
        }
    }
}

pub(crate) fn encode_relation(r: &Relation) -> Vec<u8> {
    let mut e = Enc::default();
    e.origin(r.origin).u8(r.confidence).i64(r.time);
    e.0
}

pub(crate) fn decode_relation(
    source: ObjectId,
    kind: &str,
    target: ObjectId,
    raw: &[u8],
) -> Result<Relation> {
    let mut d = Dec(raw);
    let relation = Relation {
        source,
        target,
        kind: kind.into(),
        origin: d.origin()?,
        confidence: d.u8()?,
        time: d.i64()?,
    };
    d.end()?;
    Ok(relation)
}

impl<B: BlockIo> Tree<'_, B> {
    pub async fn object(&self, id: &ObjectId) -> Result<Object> {
        let raw = self.get_long(&keys::object(id)).await?;
        Object::decode(&raw.ok_or(Error::NotFound)?)
    }

    pub async fn object_exists(&self, id: &ObjectId) -> Result<bool> {
        Ok(self.object_glance(id, &mut None).await?.is_some())
    }

    /// Recovery state and modification time, without decoding the record.
    /// `leaf` keeps the page for the next call; ids in order find it there.
    pub async fn object_glance(
        &self,
        id: &ObjectId,
        leaf: &mut Option<Rc<Page>>,
    ) -> Result<Option<(bool, i64)>> {
        let key = Key::new(keys::OBJECT).id(id).raw(&[0, 0]).done();
        if !leaf.as_ref().is_some_and(|page| page.spans(&key)) {
            *leaf = self.leaf(&key).await?;
        }
        let Some(page) = leaf else { return Ok(None) };
        let Ok(i) = page.find(&key) else {
            return Ok(None);
        };
        let mut d = Dec(page.cell(i).value);
        Ok(Some((d.u8()? != 0, d.i64()?)))
    }

    pub async fn version(&self, id: &ObjectId, version: &VersionId) -> Result<Version> {
        let raw = self.get_long(&keys::version(id, version)).await?;
        Version::decode(&raw.ok_or(Error::NotFound)?)
    }

    /// Versions reachable from the head, newest first.
    pub async fn history(&self, id: &ObjectId, limit: usize) -> Result<Vec<VersionInfo>> {
        let head = self.object(id).await?.head;
        let mut seen = BTreeSet::from([head]);
        // Parents are older than children, so by generation is by descent.
        let mut next = BinaryHeap::new();
        next.push((self.version(id, &head).await?.generation, head));
        let mut out = Vec::new();
        while out.len() < limit
            && let Some((_, at)) = next.pop()
        {
            let info = self.version(id, &at).await?.info(at);
            for parent in &info.parents {
                if seen.insert(*parent) {
                    next.push((self.version(id, parent).await?.generation, *parent));
                }
            }
            out.push(info);
        }
        Ok(out)
    }

    /// Versions on all branches, newest first.
    pub async fn versions(&self, id: &ObjectId) -> Result<Vec<VersionInfo>> {
        if !self.object_exists(id).await? {
            return Err(Error::NotFound);
        }
        let prefix = Key::new(keys::VERSION).id(id).done();
        let mut out = Vec::new();
        for (key, raw) in self.long_records(&prefix, usize::MAX).await? {
            out.push(Version::decode(&raw)?.info(VersionId(keys::hash_at(&key, 17)?)));
        }
        out.sort_by_key(|v| core::cmp::Reverse((v.generation, v.id)));
        Ok(out)
    }

    pub async fn branch_head(&self, id: &ObjectId, name: &str) -> Result<Option<VersionId>> {
        let raw = self.get(&keys::branch(id, name)).await?;
        raw.map(|raw| keys::hash_at(&raw, 0).map(VersionId))
            .transpose()
    }

    pub async fn branches(&self, id: &ObjectId) -> Result<Vec<(String, VersionId)>> {
        if !self.object_exists(id).await? {
            return Err(Error::NotFound);
        }
        let prefix = Key::new(keys::BRANCH).id(id).done();
        let mut out = Vec::new();
        let mut cursor = self.seek(&prefix).await?;
        while let Some(name) = cursor.key().and_then(|k| k.strip_prefix(&prefix[..])) {
            let name = core::str::from_utf8(name).map_err(|_| Error::Corrupt)?;
            out.push((name.into(), VersionId(keys::hash_at(cursor.value(), 0)?)));
            cursor.next().await?;
        }
        Ok(out)
    }

    pub async fn relation(
        &self,
        source: &ObjectId,
        kind: &str,
        target: &ObjectId,
    ) -> Result<Option<Relation>> {
        let raw = self
            .get(&keys::relation(keys::RELATION, source, kind, target))
            .await?;
        raw.map(|raw| decode_relation(*source, kind, *target, &raw))
            .transpose()
    }

    /// Relations from and to an object. Erased objects do not appear, even
    /// while their records are still being removed.
    pub async fn relations(&self, id: &ObjectId) -> Result<Vec<Relation>> {
        if !self.object_exists(id).await? {
            return Err(Error::NotFound);
        }
        let mut out = Vec::new();
        for table in [keys::RELATION, keys::REVERSE] {
            let prefix = Key::new(table).id(id).done();
            let mut cursor = self.seek(&prefix).await?;
            while let Some(key) = cursor.key()
                && key.starts_with(&prefix)
            {
                let (kind, other) = keys::relation_parts(key)?;
                if table == keys::RELATION {
                    if self.object_exists(&other).await? {
                        out.push(decode_relation(*id, kind, other, cursor.value())?);
                    }
                } else if other != *id && self.object_exists(&other).await? {
                    let relation = self.relation(&other, kind, id).await?;
                    out.push(relation.ok_or(Error::Corrupt)?);
                }
                cursor.next().await?;
            }
        }
        Ok(out)
    }

    /// Everything `from` points to with a relation of `kind`, or of any kind.
    pub async fn related(
        &self,
        table: u8,
        from: &ObjectId,
        kind: Option<&str>,
    ) -> Result<Vec<ObjectId>> {
        let mut prefix = Key::new(table).id(from);
        if let Some(kind) = kind {
            prefix = prefix.sized(kind);
        }
        let keys = self.keys(&prefix.done(), usize::MAX).await?;
        keys.iter().map(|key| keys::trailing_id(key)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn records_round_trip_and_reject_truncation() {
        let object = Object {
            recovery: true,
            modified: -5,
            created: 7,
            touched: 900,
            size: 1 << 40,
            head: VersionId([9; 32]),
            versions: 3,
            branch: "main".into(),
            kind: "text/note".into(),
            name: "Übersicht".into(),
            properties: vec![Property {
                name: "a".into(),
                value: Value::List(vec![Value::Int(1)]),
            }],
        };
        let raw = object.encode();
        assert_eq!(Object::decode(&raw).unwrap(), object);
        let version = Version {
            parents: vec![VersionId([1; 32]), VersionId([2; 32])],
            generation: 12,
            time: 13,
            origin: Origin::Agent,
            author: "a".into(),
            message: "m".into(),
            branch: "main".into(),
            body: Body::Inline(vec![1, 2, 3]),
        };
        let raw_version = version.encode();
        assert_eq!(Version::decode(&raw_version).unwrap(), version);
        for cut in 0..raw.len() {
            assert!(Object::decode(&raw[..cut]).is_err());
        }
        for cut in 0..raw_version.len() {
            assert!(Version::decode(&raw_version[..cut]).is_err());
        }
    }
}
