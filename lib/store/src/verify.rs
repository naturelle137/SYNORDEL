//! Integrity: `verify` reads everything in steps while the store is in use;
//! `check` proves that all structures agree with each other.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::content::{Body, Chunk, decode_node};
use crate::error::{Error, Result};
use crate::inner::Inner;
use crate::io::{BLOCK_SIZE, BlockIo};
use crate::keys;
use crate::objects::{Object, Version};
use crate::ops::decode_terms;
use crate::page::{Page, Ptr};
use crate::space::GROUP;
use crate::tree::Tree;
use crate::txn::decode_dead;
use crate::types::*;

/// Progress and result of a verification. Start with `default()` and pass it
/// to `Store::verify_step` until `finished`.
#[derive(Clone, Debug, Default)]
pub struct Verification {
    /// Metadata pages with records.
    pub pages: u64,
    pub chunks: u64,
    /// Content read.
    pub bytes: u64,
    /// Pages that cannot be read; the records on them are lost.
    pub damaged_pages: u64,
    pub damaged_chunks: u64,
    pub finished: bool,
    /// Where the next step continues.
    position: Vec<u8>,
}

/// Result of `Store::check`.
#[derive(Clone, Debug, Default)]
pub struct CheckReport {
    /// Contradictions, at most 100. Empty = consistent.
    pub problems: Vec<String>,
    pub pages: u64,
    pub entries: u64,
}

impl CheckReport {
    fn expect(&mut self, ok: bool, problem: impl FnOnce() -> String) {
        if !ok && self.problems.len() < 100 {
            self.problems.push(problem());
        }
    }
}

/// Smallest key behind the current child, looking from the bottom up.
fn fence(stack: &[(Rc<Page>, usize)]) -> Option<Vec<u8>> {
    stack
        .iter()
        .rev()
        .find(|(page, i)| page.level() > 0 && i + 1 < page.len())
        .map(|(page, i)| page.cell(i + 1).key())
}

impl<B: BlockIo> Inner<B> {
    pub async fn verify_step(self: &Rc<Self>, v: &mut Verification, blocks: u64) -> Result<()> {
        let state = self.state.get();
        let _guard = self.guard(state.generation);
        let geometry = self.space.borrow().geometry.clone();
        let mut damaged: Vec<ContentHash> = Vec::new();
        let mut read = 0;
        // The path to the current position; pages come from the device, not
        // from the cache, because the device is what is being tested.
        let mut stack: Vec<(Rc<Page>, usize)> = Vec::new();
        let mut next = (!state.root.is_null()).then_some((state.root, None));
        while let Some((ptr, level)) = next.take() {
            read += 1;
            let mut below = None;
            match self.load_page(ptr, false).await {
                Ok(page) if level.is_none_or(|l| l == page.level()) => {
                    if page.level() > 0 {
                        let i = page.child_for(&v.position);
                        below = Some((page.child(i), Some(page.level() - 1)));
                        stack.push((page, i));
                    } else {
                        v.pages += 1;
                        let start = page.find(&v.position).unwrap_or_else(|i| i);
                        for cell in page.cells().skip(start) {
                            let key = cell.key();
                            if key[0] != keys::CHUNK {
                                continue;
                            }
                            let hash = ContentHash(keys::hash_at(&key, 1)?);
                            let chunk = Chunk::decode(cell.value, &geometry)?;
                            v.chunks += 1;
                            v.bytes += u64::from(chunk.len);
                            read += u64::from(chunk.len).div_ceil(BLOCK_SIZE as u64);
                            match self.read_chunk_at(&hash, &chunk).await {
                                Ok(_) => {}
                                Err(Error::Corrupt | Error::Device) => {
                                    v.damaged_chunks += 1;
                                    if !chunk.damaged {
                                        damaged.push(hash);
                                    }
                                }
                                Err(e) => return Err(e),
                            }
                        }
                    }
                }
                Ok(_) | Err(Error::Corrupt | Error::Device) => v.damaged_pages += 1,
                Err(e) => return Err(e),
            }
            if below.is_some() {
                next = below;
                continue;
            }
            // Behind this leaf (or damaged page).
            let Some(position) = fence(&stack) else {
                v.finished = true;
                break;
            };
            v.position = position;
            if read >= blocks {
                break;
            }
            while let Some((page, i)) = stack.last_mut() {
                *i += 1;
                if *i < page.len() {
                    next = Some((page.child(*i), Some(page.level() - 1)));
                    break;
                }
                stack.pop();
            }
        }
        if state.root.is_null() {
            v.finished = true;
        }
        if !damaged.is_empty() {
            self.mark_damaged(&damaged).await?;
        }
        Ok(())
    }

    /// Remembers unreadable chunks, so that storing the same content again
    /// replaces them instead of referring to them.
    async fn mark_damaged(self: &Rc<Self>, hashes: &[ContentHash]) -> Result<()> {
        let mut txn = self.write(false).await?;
        for hash in hashes {
            if let Some(mut chunk) = txn.tree().chunk(hash).await? {
                chunk.damaged = true;
                txn.put(&keys::chunk(keys::CHUNK, hash), &chunk.encode())
                    .await?;
            }
        }
        match txn.commit().await {
            // Only a hint; a full or read-only store must still be verifiable.
            Ok(_) | Err(Error::NoSpace | Error::Device) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// All pages and entries below `root`.
    async fn walk(
        &self,
        root: Ptr,
        report: &mut CheckReport,
        mut page_at: impl FnMut(u64),
        mut entry: impl FnMut(&[u8], &[u8]),
    ) -> Result<()> {
        let mut todo = vec![(root, None)];
        let mut last: Vec<u8> = Vec::new();
        while let Some((ptr, level)) = todo.pop() {
            if ptr.is_null() {
                continue;
            }
            let page = match self.load_page(ptr, false).await {
                Ok(page) if level.is_none_or(|l| l == page.level()) => page,
                Ok(_) | Err(Error::Corrupt) => {
                    report.expect(false, || format!("page {} is damaged", ptr.addr));
                    continue;
                }
                Err(e) => return Err(e),
            };
            report.pages += 1;
            page_at(ptr.addr);
            if page.level() > 0 {
                let below = Some(page.level() - 1);
                todo.extend((0..page.len()).rev().map(|i| (page.child(i), below)));
            } else {
                for cell in page.cells() {
                    let key = cell.key();
                    report.expect(last < key, || format!("keys out of order in {}", ptr.addr));
                    report.entries += 1;
                    entry(&key, cell.value);
                    last = key;
                }
            }
        }
        Ok(())
    }

    /// Compares every structure with every other. Holds the writer lock and
    /// needs memory in proportion to the store: for tools and tests.
    pub async fn check(self: &Rc<Self>) -> Result<CheckReport> {
        let _txn = self.write(true).await?;
        let state = self.state.get();
        let mut report = CheckReport::default();
        let geometry = self.space.borrow().geometry.clone();
        let tree = Tree {
            inner: self,
            root: state.root,
            dirty: None,
        };

        let mut live: BTreeSet<u64> = BTreeSet::new();
        let mut twice = Vec::new();
        let mut entries: BTreeMap<Vec<u8>, Vec<u8>> = BTreeMap::new();
        self.walk(
            state.root,
            &mut report,
            |addr| {
                if !live.insert(addr) {
                    twice.push(addr);
                }
            },
            |key, value| {
                entries.insert(key.to_vec(), value.to_vec());
            },
        )
        .await?;
        let table = |t: u8| {
            entries
                .range(vec![t]..vec![t + 1])
                .map(|(k, v)| (&k[..], &v[..]))
        };

        // Chunks: places, references, totals.
        let mut chunks: BTreeMap<ContentHash, Chunk> = BTreeMap::new();
        for (key, value) in table(keys::CHUNK) {
            let chunk = Chunk::decode(value, &geometry)?;
            for block in chunk.runs.iter().flat_map(|r| r.start..r.end()) {
                if !live.insert(block) {
                    twice.push(block);
                }
            }
            chunks.insert(ContentHash(keys::hash_at(key, 1)?), chunk);
        }
        report.expect(twice.is_empty(), || format!("blocks used twice: {twice:?}"));
        let mut refs: BTreeMap<ContentHash, u64> = BTreeMap::new();
        let mut count = |hash: ContentHash| *refs.entry(hash).or_insert(0) += 1;
        for (hash, chunk) in chunks.iter().filter(|(_, c)| c.level > 0) {
            match self.read_chunk_at(hash, chunk).await {
                Ok(data) => {
                    let children = decode_node(chunk.level, &data)?;
                    children.into_iter().for_each(|(hash, _)| count(hash));
                }
                Err(e) => report.expect(false, || format!("node {hash:?}: {e}")),
            }
        }
        let mut versions: BTreeMap<ObjectId, BTreeSet<VersionId>> = BTreeMap::new();
        for (key, raw) in tree.long_records(&[keys::VERSION], usize::MAX).await? {
            let id = ObjectId(key[1..17].try_into().map_err(|_| Error::Corrupt)?);
            let version = VersionId(keys::hash_at(&key, 17)?);
            report.expect(Version::id(&id, &raw) == version, || {
                format!("version {version:?} has another content")
            });
            if let Body::Tree { root, .. } = Version::decode(&raw)?.body {
                count(root);
            }
            versions.entry(id).or_default().insert(version);
        }
        for (_, raw) in tree.long_records(&[keys::UPLOAD], usize::MAX).await? {
            let (hashes, _) = raw.as_chunks::<32>();
            hashes.iter().for_each(|h| count(ContentHash(*h)));
        }
        let mut saved = 0;
        for (hash, chunk) in &chunks {
            let expected = refs.remove(hash).unwrap_or(0);
            report.expect(chunk.refs == expected, || {
                format!(
                    "chunk {hash:?} counts {} of {expected} references",
                    chunk.refs
                )
            });
            let orphan = entries.contains_key(&keys::chunk(keys::ORPHAN, hash));
            report.expect(orphan == (chunk.refs == 0), || {
                format!("chunk {hash:?} is not queued correctly")
            });
            saved += chunk.refs.saturating_sub(1) * chunk.logical;
        }
        report.expect(refs.is_empty(), || {
            format!("{} chunks are missing", refs.len())
        });

        // Objects and their indices.
        let mut objects = BTreeMap::new();
        for (key, raw) in tree.long_records(&[keys::OBJECT], usize::MAX).await? {
            objects.insert(keys::trailing_id(&key)?, Object::decode(&raw)?);
        }
        let erased: BTreeSet<ObjectId> = table(keys::ERASED)
            .map(|(key, _)| keys::trailing_id(key))
            .collect::<Result<_>>()?;
        for (id, object) in &objects {
            let own = versions.get(id);
            let head = keys::branch(id, &object.branch);
            let ok = own.is_some_and(|v| v.contains(&object.head))
                && own.is_some_and(|v| v.len() == object.versions as usize)
                && entries.get(&head).is_some_and(|v| v[..] == object.head.0)
                && entries.contains_key(&keys::recent(object.modified, id))
                && entries.contains_key(&keys::kind(&object.kind, id));
            report.expect(ok && !erased.contains(id), || {
                format!("object {id:?} is inconsistent")
            });
        }
        let known = |id: &ObjectId| objects.contains_key(id) || erased.contains(id);
        report.expect(versions.keys().all(known), || {
            "versions without object".into()
        });
        report.expect(
            table(keys::RECENT).count() == objects.len()
                && table(keys::KIND).count() == objects.len(),
            || "time or kind index has wrong entries".into(),
        );
        for (key, value) in table(keys::BRANCH) {
            let id = ObjectId(key[1..17].try_into().map_err(|_| Error::Corrupt)?);
            let at = VersionId(keys::hash_at(value, 0)?);
            let ok = erased.contains(&id) || versions.get(&id).is_some_and(|v| v.contains(&at));
            report.expect(ok, || format!("a branch of {id:?} leads nowhere"));
        }
        for (table_id, other) in [
            (keys::RELATION, keys::REVERSE),
            (keys::REVERSE, keys::RELATION),
        ] {
            for (key, _) in table(table_id) {
                let from = ObjectId(key[1..17].try_into().map_err(|_| Error::Corrupt)?);
                let (kind, to) = keys::relation_parts(key)?;
                let ok = entries.contains_key(&keys::relation(other, &to, kind, &from))
                    && known(&from)
                    && known(&to);
                report.expect(ok, || {
                    format!("relation {from:?} {kind} {to:?} is one-sided")
                });
            }
        }

        // Text index: terms per object, postings and the list of terms.
        let mut postings = BTreeSet::new();
        let mut terms = BTreeSet::new();
        for (key, raw) in tree.long_records(&[keys::TERMS_OF], usize::MAX).await? {
            let id = keys::trailing_id(&key)?;
            for (term, places) in decode_terms(&raw)? {
                let key = keys::posting(&term, &id);
                report.expect(entries.get(&key).is_some_and(|p| p[..] == [places]), || {
                    format!("term {term} of {id:?} is not indexed")
                });
                postings.insert(key);
                terms.insert(keys::term(&term));
            }
        }
        report.expect(
            table(keys::POSTING).all(|(key, _)| postings.contains(key))
                && table(keys::TERM).all(|(key, _)| terms.contains(key))
                && table(keys::TERM).count() == terms.len(),
            || "text index has wrong entries".into(),
        );

        // Totals.
        let c = &state.counters;
        let undo = table(keys::UNDO).filter(|(key, _)| key.ends_with(&[0, 0]));
        let all_versions: usize = versions.values().map(BTreeSet::len).sum();
        let totals = [
            ("objects", c.objects, objects.len() as u64),
            ("versions", c.versions, all_versions as u64),
            ("chunks", c.chunks, chunks.len() as u64),
            ("saved bytes", c.saved, saved),
            ("undo records", c.undo, undo.count() as u64),
        ];
        for (name, counted, actual) in totals {
            report.expect(counted == actual, || {
                format!("{name}: {counted}, not {actual}")
            });
        }

        // Space: what the map calls used is exactly what something refers to.
        let snapshots = tree.snapshots().await?;
        let newest = snapshots.last().map_or(0, |(generation, _)| *generation);
        report.expect(newest == c.last_snapshot, || "wrong newest snapshot".into());
        let mut dead = BTreeSet::new();
        for (_, value) in table(keys::DEAD) {
            for (extent, _) in decode_dead(value)? {
                for block in extent.start..extent.end() {
                    report.expect(dead.insert(block) && !live.contains(&block), || {
                        format!("block {block} is wrongly recorded as dead")
                    });
                }
            }
        }
        let mut old = BTreeSet::new();
        for (_, snapshot) in snapshots.iter().filter(|(_, s)| !s.deleted) {
            let mut extents = Vec::new();
            self.walk(
                snapshot.root,
                &mut report,
                |addr| {
                    old.insert(addr);
                },
                |key, value| {
                    if key[0] == keys::CHUNK {
                        extents.push(Chunk::decode(value, &geometry));
                    }
                },
            )
            .await?;
            for chunk in extents {
                old.extend(chunk?.runs.iter().flat_map(|r| r.start..r.end()));
            }
        }
        let lost = old
            .iter()
            .filter(|b| !live.contains(b) && !dead.contains(b));
        let lost = lost.count();
        report.expect(lost == 0, || {
            format!("{lost} snapshot blocks are not protected")
        });
        if snapshots.iter().all(|(_, s)| !s.deleted) {
            let stale = dead.difference(&old).count();
            report.expect(stale == 0, || {
                format!("{stale} dead blocks belong to nothing")
            });
        }
        let (mut leaked, mut unmarked, mut free) = (0, 0, 0);
        for group in 0..geometry.groups() {
            let bitmap = self.group_bitmap(group).await?;
            for bit in 0..GROUP {
                let block = group * GROUP + bit;
                let used = bitmap[(bit / 8) as usize] & 1 << (bit % 8) != 0;
                if block < geometry.first_data || block >= geometry.capacity {
                    unmarked += u64::from(!used);
                    continue;
                }
                let wanted = live.contains(&block) || dead.contains(&block);
                leaked += u64::from(used && !wanted);
                unmarked += u64::from(!used && wanted);
                free += u64::from(!used);
            }
        }
        report.expect(leaked == 0, || format!("{leaked} blocks are leaked"));
        report.expect(unmarked == 0, || {
            format!("{unmarked} used blocks are marked free")
        });
        let counted = self.space.borrow().free();
        report.expect(free == counted, || {
            format!("free blocks: {counted}, not {free}")
        });
        Ok(report)
    }
}
