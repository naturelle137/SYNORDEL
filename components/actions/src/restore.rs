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

/// What the side files of one listing say. Where several describe a file, a
/// collection or a relation, the latest export holds.
#[derive(Default)]
pub struct Sides {
    /// By the path of the file from the shared folder on, with the place of
    /// its export: 0 is the latest.
    files: BTreeMap<String, (Entry, usize)>,
    /// Collections by their former id, with the side file that names them.
    pub collections: BTreeMap<ObjectId, (Entry, String)>,
    pub links: Vec<Link>,
}

impl Sides {
    /// Takes all side files with their paths, in the order of those.
    pub fn new(mut all: Vec<(String, Side)>) -> Sides {
        // Stable: of two from the same moment the first path holds.
        all.sort_by_key(|(_, side)| core::cmp::Reverse(side.exported));
        let mut sides = Sides::default();
        // The latest export that describes each object. It names all relations
        // the object had then.
        let mut latest: BTreeMap<ObjectId, usize> = BTreeMap::new();
        let mut links = Vec::new();
        for (place, (path, side)) in all.into_iter().enumerate() {
            let base = path.rsplit_once('/').map_or("", |(base, _)| base);
            for entry in side.entries {
                latest.entry(entry.id).or_insert(place);
                if is_container(&entry.kind) {
                    let found = (entry, path.clone());
                    sides.collections.entry(found.0.id).or_insert(found);
                    continue;
                }
                let file = match base {
                    "" => entry.file.clone(),
                    base => alloc::format!("{base}/{}", entry.file),
                };
                sides.files.entry(file).or_insert((entry, place));
            }
            links.extend(side.links.into_iter().map(|link| (place, link)));
        }
        let holds = |(place, link): &(usize, Link)| {
            let ends = [link.from, link.to];
            let described = ends.iter().filter_map(|id| latest.get(id)).min();
            described.is_none_or(|latest| latest == place)
        };
        sides.links = links
            .into_iter()
            .filter(holds)
            .map(|(_, link)| link)
            .collect();
        sides
    }

    pub fn entry(&self, path: &str) -> Option<&Entry> {
        self.files.get(path).map(|(entry, _)| entry)
    }

    /// How old the description of a file is among the exports: the smaller, the
    /// later. Files without one come last.
    pub fn age(&self, path: &str) -> usize {
        self.files.get(path).map_or(usize::MAX, |(_, place)| *place)
    }

    /// The collections that come with these objects: those that hold one of
    /// them, also through others, and empty ones whose side file is wanted.
    pub fn wanted(&self, taken: &BTreeSet<ObjectId>, chosen: impl Fn(&str) -> bool) -> Vec<&Entry> {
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
