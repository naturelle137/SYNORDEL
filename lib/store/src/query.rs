//! Finding objects.
//!
//! A word of three or more characters is found anywhere inside another (so
//! `erklärung` finds `Steuererklärung`) by going through the list of all
//! terms. One or two characters match the beginning of words in the name and
//! whole words elsewhere; anything else would be noise. Names count more than properties, properties more
//! than content; within the same score the most recent change comes first.

use alloc::vec::Vec;

use crate::error::{Error, Result};
use crate::io::BlockIo;
use crate::keys::{self, Key};
use crate::text::{IN_NAME, IN_PROPERTY, Word, query_words};
use crate::tree::Tree;
use crate::types::*;

/// Characters from which on a word may be anywhere in another.
const ANYWHERE: usize = 3;

/// Candidates sorted by id, with a score.
type Hits = Vec<(ObjectId, u32)>;

fn unique(mut hits: Hits) -> Hits {
    // Best score first within an id, then keep the first.
    hits.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
    hits.dedup_by_key(|h| h.0);
    hits
}

/// Keeps what is in both; scores add up. `None` = everything.
fn intersect(a: Option<Hits>, b: Hits) -> Hits {
    let Some(a) = a else { return b };
    let mut b = b.into_iter().peekable();
    a.into_iter()
        .filter_map(|(id, score)| {
            while b.next_if(|(other, _)| *other < id).is_some() {}
            b.next_if(|(other, _)| *other == id)
                .map(|(_, more)| (id, score + more))
        })
        .collect()
}

fn kind_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(group) => kind.starts_with(group),
        None => kind == pattern,
    }
}

impl<B: BlockIo> Tree<'_, B> {
    pub async fn query(&self, query: &Query) -> Result<Vec<ObjectInfo>> {
        let limit = match query.limit {
            0 => usize::MAX,
            n => n as usize,
        };
        let words = query_words(&query.text);
        if words.is_empty() && !query.text.trim().is_empty() {
            return Ok(Vec::new());
        }
        let mut hits: Option<Hits> = None;
        if let Some(collection) = &query.collection {
            if !self.object_exists(collection).await? {
                return Err(Error::NotFound);
            }
            let members = self
                .related(keys::RELATION, collection, Some(CONTAINS))
                .await?;
            hits = Some(unique(members.into_iter().map(|id| (id, 0)).collect()));
        }
        if let Some(object) = &query.related_to {
            if !self.object_exists(object).await? {
                return Err(Error::NotFound);
            }
            let mut related = self.related(keys::RELATION, object, None).await?;
            related.extend(self.related(keys::REVERSE, object, None).await?);
            let related = unique(related.into_iter().map(|id| (id, 0)).collect());
            hits = Some(intersect(hits, related));
        }
        for word in &words {
            let found = self.find_word(word, query.whole_words).await?;
            hits = Some(intersect(hits, found));
        }
        if hits.is_none() && !query.kinds.is_empty() {
            let mut found = Vec::new();
            for kind in &query.kinds {
                let prefix = Key::new(keys::KIND);
                let prefix = match kind.strip_suffix('*') {
                    Some(group) => prefix.raw(group.as_bytes()),
                    None => prefix.raw(kind.as_bytes()).raw(&[0]),
                };
                for key in self.keys(&prefix.done(), usize::MAX).await? {
                    found.push((keys::trailing_id(&key)?, 0));
                }
            }
            hits = Some(unique(found));
        }
        match hits {
            Some(hits) => self.load_hits(query, hits, limit).await,
            None => self.most_recent(query.recovery, limit).await,
        }
    }

    async fn load_hits(&self, query: &Query, hits: Hits, limit: usize) -> Result<Vec<ObjectInfo>> {
        let mut order = Vec::new();
        let mut leaf = None;
        for (id, score) in hits {
            // Erased objects stay in the indices until they are cleaned up.
            if let Some((recovery, modified)) = self.object_glance(&id, &mut leaf).await?
                && wanted(query.recovery, recovery)
            {
                order.push((score, modified, id));
            }
        }
        order.sort_unstable_by_key(|(score, modified, id)| {
            (core::cmp::Reverse((*score, *modified)), *id)
        });
        let mut out = Vec::new();
        for (_, _, id) in order {
            if out.len() == limit {
                break;
            }
            let object = self.object(&id).await?;
            let kinds = &query.kinds;
            if kinds.is_empty() || kinds.iter().any(|k| kind_matches(k, &object.kind)) {
                out.push(object.info(id));
            }
        }
        Ok(out)
    }

    async fn most_recent(&self, filter: RecoveryFilter, limit: usize) -> Result<Vec<ObjectInfo>> {
        let mut out = Vec::new();
        let mut cursor = self.seek(&[keys::RECENT]).await?;
        while out.len() < limit
            && let Some(key) = cursor.key()
            && key[0] == keys::RECENT
        {
            let id = keys::trailing_id(key)?;
            let object = self.object(&id).await?;
            if wanted(filter, object.recovery) {
                out.push(object.info(id));
            }
            cursor.next().await?;
        }
        Ok(out)
    }

    async fn find_word(&self, word: &Word, whole: bool) -> Result<Hits> {
        let mut hits = Vec::new();
        for text in [Some(&word.plain), word.spelled.as_ref()]
            .into_iter()
            .flatten()
        {
            let short = text.chars().count() < ANYWHERE;
            let text = text.as_bytes();
            if whole {
                for term in endings(text) {
                    for in_name in [true, false] {
                        let prefix = keys::postings(in_name, &term);
                        self.add_postings(&prefix, text, &mut hits).await?;
                    }
                }
                continue;
            }
            if short {
                // Beginnings in names, but only the whole word elsewhere.
                let mut names = keys::postings(true, text);
                names.pop();
                self.add_postings(&names, text, &mut hits).await?;
                let elsewhere = keys::postings(false, text);
                self.add_postings(&elsewhere, text, &mut hits).await?;
                continue;
            }
            for term in self.terms_with(text).await? {
                for in_name in [true, false] {
                    let prefix = keys::postings(in_name, &term);
                    self.add_postings(&prefix, text, &mut hits).await?;
                }
            }
        }
        Ok(unique(hits))
    }

    /// Scores all postings whose keys start with `prefix`.
    async fn add_postings(&self, prefix: &[u8], text: &[u8], hits: &mut Hits) -> Result<()> {
        let mut cursor = self.seek(prefix).await?;
        while let Some(key) = cursor.key()
            && key.starts_with(prefix)
        {
            let place = match cursor.value().first().copied().unwrap_or(0) {
                p if p & IN_NAME != 0 => 300,
                p if p & IN_PROPERTY != 0 => 200,
                _ => 100,
            };
            let (term, id) = key.split_last_chunk::<16>().ok_or(Error::Corrupt)?;
            let end = term.len().saturating_sub(1);
            let term = term.get(2..end).ok_or(Error::Corrupt)?;
            let quality = match term.strip_prefix(text) {
                Some([]) => 30,
                Some(_) => 20,
                None => 10,
            };
            hits.push((ObjectId(*id), place + quality));
            cursor.next().await?;
        }
        Ok(())
    }

    async fn terms_with(&self, text: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        let mut cursor = self.seek(&[keys::TERM]).await?;
        while let Some(term) = cursor.key().and_then(|k| k.strip_prefix(&[keys::TERM])) {
            if term.windows(text.len()).any(|w| w == text) {
                out.push(term.to_vec());
            }
            cursor.next().await?;
        }
        Ok(out)
    }
}

/// Endings a word may gain or lose and still be the word.
const ENDINGS: [&[u8]; 8] = [b"", b"e", b"en", b"er", b"em", b"es", b"n", b"s"];

/// The word with its other endings: `rezept`, `rezepte`, but not `rezeption`.
/// Words of less than four characters stay as they are.
fn endings(word: &[u8]) -> Vec<Vec<u8>> {
    let mut out = alloc::vec![word.to_vec()];
    for ending in ENDINGS {
        let Some(stem) = word.strip_suffix(ending).filter(|stem| stem.len() >= 4) else {
            continue;
        };
        for other in ENDINGS {
            let term = [stem, other].concat();
            if !out.contains(&term) {
                out.push(term);
            }
        }
    }
    out
}

fn wanted(filter: RecoveryFilter, recovery: bool) -> bool {
    match filter {
        RecoveryFilter::Exclude => !recovery,
        RecoveryFilter::Include => true,
        RecoveryFilter::Only => recovery,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn intersection_adds_scores() {
        let id = |n| ObjectId([n; 16]);
        let a = unique(vec![(id(3), 1), (id(1), 5), (id(3), 9), (id(7), 1)]);
        assert_eq!(a, [(id(1), 5), (id(3), 9), (id(7), 1)]);
        let b = vec![(id(2), 1), (id(3), 1), (id(7), 2), (id(9), 1)];
        assert_eq!(intersect(Some(a), b), [(id(3), 10), (id(7), 3)]);
    }
}
