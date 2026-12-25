//! What the side files of an export say about the files of the folder, and
//! what of it an import brings back.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use synordel_contracts::common::ObjectId;

use crate::catalogue::{COLLECTION, CONTEXT};
use crate::side::{Entry, Link, Side};

pub const CONTAINS: &str = "contains";

pub fn is_container(kind: &str) -> bool {
    kind == COLLECTION || kind == CONTEXT
}

/// The side files of one listing.
#[derive(Default)]
pub struct Sides {
    /// By the path of the file from the shared folder on.
    files: BTreeMap<String, Entry>,
    /// Collections by their former id, with the side file that names them.
    pub collections: BTreeMap<ObjectId, (Entry, String)>,
    pub links: Vec<Link>,
}

impl Sides {
    /// Takes the side file at `path`.
    pub fn add(&mut self, path: &str, side: Side) {
        let base = path.rsplit_once('/').map_or("", |(base, _)| base);
        for entry in side.entries {
            if is_container(&entry.kind) {
                let found = (entry, String::from(path));
                self.collections.entry(found.0.id).or_insert(found);
                continue;
            }
            let file = match base {
                "" => entry.file.clone(),
                base => alloc::format!("{base}/{}", entry.file),
            };
            self.files.entry(file).or_insert(entry);
        }
        self.links.extend(side.links);
    }

    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.files.get(path)
    }

    /// The collections that come with these objects: those that hold one of
    /// them, also through others, and empty ones whose side file is wanted.
    pub fn wanted(
        &self,
        taken: &BTreeSet<ObjectId>,
        chosen: impl Fn(&str) -> bool,
    ) -> Vec<&Entry> {
        let members = |id: ObjectId| {
            let links = self.links.iter();
            links.filter(move |link| link.from == id && link.kind == CONTAINS)
        };
        let mut found: BTreeSet<ObjectId> = self
            .collections
            .iter()
            .filter(|(id, (_, side))| members(**id).next().is_none() && chosen(side))
            .map(|(id, _)| *id)
            .collect();
        loop {
            let more: Vec<ObjectId> = self
                .collections
                .keys()
                .filter(|id| !found.contains(*id))
                .filter(|&&id| {
                    members(id).any(|link| taken.contains(&link.to) || found.contains(&link.to))
                })
                .copied()
                .collect();
            if more.is_empty() {
                break;
            }
            found.extend(more);
        }
        found
            .iter()
            .filter_map(|id| self.collections.get(id).map(|(entry, _)| entry))
            .collect()
    }
}

/// Whether adding `from` contains `to` to these would close a circle.
pub fn closes_circle(links: &[(ObjectId, ObjectId)], from: ObjectId, to: ObjectId) -> bool {
    let mut open = Vec::from([to]);
    let mut seen = BTreeSet::new();
    while let Some(next) = open.pop() {
        if next == from {
            return true;
        }
        if seen.insert(next) {
            let inside = links.iter().filter(|(source, _)| *source == next);
            open.extend(inside.map(|(_, target)| *target));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_circle_is_seen() {
        let id = |n| ObjectId { bytes: [n; 16] };
        let links = [(id(1), id(2)), (id(2), id(3))];
        assert!(closes_circle(&links, id(3), id(1)));
        assert!(closes_circle(&links, id(1), id(1)));
        assert!(!closes_circle(&links, id(1), id(3)));
    }
}
