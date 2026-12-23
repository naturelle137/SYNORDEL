//! Reading the metadata tree, committed or inside a transaction.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::inner::Inner;
use crate::io::BlockIo;
use crate::page::{MAX_VALUE, Page, Ptr};

/// Bytes per piece of a long record. A record is a sequence of entries whose
/// keys end in a 16-bit number; the first piece shorter than this is the last.
pub(crate) const SEGMENT: usize = 1000;
const _: () = assert!(SEGMENT <= MAX_VALUE);

/// Pages a transaction created: temporary address → page.
pub(crate) type Dirty = BTreeMap<u64, Rc<Page>>;

/// A root and where its pages come from.
pub(crate) struct Tree<'a, B: BlockIo> {
    pub inner: &'a Rc<Inner<B>>,
    pub root: Ptr,
    pub dirty: Option<&'a Dirty>,
}

impl<B: BlockIo> Clone for Tree<'_, B> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<B: BlockIo> Copy for Tree<'_, B> {}

impl<'a, B: BlockIo> Tree<'a, B> {
    pub async fn page(&self, ptr: Ptr) -> Result<Rc<Page>> {
        if ptr.is_temp() {
            let page = self.dirty.and_then(|d| d.get(&ptr.addr));
            return page.cloned().ok_or(Error::Corrupt);
        }
        self.inner.load_page(ptr, true).await
    }

    /// Loads child `i`. Levels must decrease, so a damaged pointer cannot
    /// send a search in circles.
    pub async fn child(&self, parent: &Page, i: usize) -> Result<Rc<Page>> {
        let page = self.page(parent.child(i)).await?;
        if page.level() + 1 != parent.level() {
            return Err(Error::Corrupt);
        }
        Ok(page)
    }

    async fn leaf(&self, key: &[u8]) -> Result<Option<Rc<Page>>> {
        if self.root.is_null() {
            return Ok(None);
        }
        let mut page = self.page(self.root).await?;
        while page.level() > 0 {
            page = self.child(&page, page.child_for(key)).await?;
        }
        Ok(Some(page))
    }

    pub async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.get_with(key, <[u8]>::to_vec).await
    }

    /// Looks at a value without copying it.
    pub async fn get_with<R>(&self, key: &[u8], f: impl FnOnce(&[u8]) -> R) -> Result<Option<R>> {
        Ok(match self.leaf(key).await? {
            Some(page) => page.find(key).ok().map(|i| f(page.cell(i).value)),
            None => None,
        })
    }

    /// First entry at or after `key`.
    pub async fn seek(&self, key: &[u8]) -> Result<Cursor<'a, B>> {
        let mut cursor = Cursor {
            tree: *self,
            path: Vec::new(),
            key: Vec::new(),
        };
        if self.root.is_null() {
            return Ok(cursor);
        }
        let mut page = self.page(self.root).await?;
        while page.level() > 0 {
            let i = page.child_for(key);
            let child = self.child(&page, i).await?;
            cursor.path.push((page, i));
            page = child;
        }
        let i = page.find(key).unwrap_or_else(|i| i);
        cursor.path.push((page, i));
        cursor.settle().await?;
        Ok(cursor)
    }

    /// Reads a record stored in segments under `prefix`.
    pub async fn get_long(&self, prefix: &[u8]) -> Result<Option<Vec<u8>>> {
        let mut key = prefix.to_vec();
        key.extend_from_slice(&[0, 0]);
        // Most records are one segment: a plain lookup is enough.
        let Some(mut record) = self.get(&key).await? else {
            return Ok(None);
        };
        if record.len() < SEGMENT {
            return Ok(Some(record));
        }
        let mut cursor = self.seek(&key).await?;
        for n in 1..=u16::MAX {
            cursor.next().await?;
            let expected = cursor
                .key()
                .and_then(|k| k.strip_prefix(prefix))
                .is_some_and(|k| *k == n.to_be_bytes());
            if !expected {
                return Err(Error::Corrupt);
            }
            record.extend_from_slice(cursor.value());
            if cursor.value().len() < SEGMENT {
                return Ok(Some(record));
            }
        }
        Err(Error::Corrupt)
    }

    /// Up to `limit` long records whose keys start with `prefix`, with their
    /// keys (without segment number).
    pub async fn long_records(
        &self,
        prefix: &[u8],
        limit: usize,
    ) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
        let mut cursor = self.seek(prefix).await?;
        while let Some(key) = cursor.key()
            && key.starts_with(prefix)
        {
            let (key, segment) = key.split_last_chunk::<2>().ok_or(Error::Corrupt)?;
            let full = out.len() >= limit;
            match out.last_mut() {
                Some((last, record)) if last == key => record.extend_from_slice(cursor.value()),
                _ if *segment != [0, 0] => return Err(Error::Corrupt),
                _ if full => break,
                _ => out.push((key.to_vec(), cursor.value().to_vec())),
            }
            cursor.next().await?;
        }
        Ok(out)
    }

    /// Up to `limit` keys that start with `prefix`.
    pub async fn keys(&self, prefix: &[u8], limit: usize) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let mut cursor = self.seek(prefix).await?;
        while out.len() < limit
            && let Some(key) = cursor.key()
            && key.starts_with(prefix)
        {
            out.push(key.to_vec());
            cursor.next().await?;
        }
        Ok(out)
    }
}

/// Position in the tree, moving in key order.
pub(crate) struct Cursor<'a, B: BlockIo> {
    tree: Tree<'a, B>,
    path: Vec<(Rc<Page>, usize)>,
    key: Vec<u8>,
}

impl<B: BlockIo> Cursor<'_, B> {
    /// `None` after the last entry.
    pub fn key(&self) -> Option<&[u8]> {
        (!self.path.is_empty()).then_some(&self.key)
    }

    pub fn value(&self) -> &[u8] {
        match self.path.last() {
            Some((page, i)) => page.cell(*i).value,
            None => &[],
        }
    }

    pub async fn next(&mut self) -> Result<()> {
        if let Some((_, i)) = self.path.last_mut() {
            *i += 1;
        }
        self.settle().await
    }

    /// Moves to the next page while the position is behind the end of one.
    async fn settle(&mut self) -> Result<()> {
        while let Some((page, i)) = self.path.last() {
            if *i < page.len() {
                if page.level() == 0 {
                    let cell = page.cell(*i);
                    self.key.clear();
                    self.key.extend_from_slice(cell.prefix);
                    self.key.extend_from_slice(cell.suffix);
                    return Ok(());
                }
                let child = self.tree.child(page, *i).await?;
                self.path.push((child, 0));
            } else {
                self.path.pop();
                if let Some((_, i)) = self.path.last_mut() {
                    *i += 1;
                }
            }
        }
        Ok(())
    }
}
