//! Where the members of a collection lie in its field.
//!
//! The places are the property [`PROPERTY`] of the collection: a list with
//! `[object, x, y]` for each object that has one, in logical pixels. Objects
//! without a place get a free one from [`Places::arranged`].

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::storage::ObjectInfo;

pub const PROPERTY: &str = "field";

/// Size of a tile and the distance from one to the next.
pub const TILE: (i32, i32) = (200, 56);
const STEP: (i32, i32) = (224, 80);
const MARGIN: i32 = 24;
/// Nobody finds things further away.
const FURTHEST: i32 = 20_000;
/// The properties of an object have 40 KiB.
const MOST: usize = 500;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places(BTreeMap<ObjectId, (i32, i32)>);

impl Places {
    pub fn of(collection: &ObjectInfo) -> Places {
        let property = collection.properties.iter().find(|p| p.name == PROPERTY);
        let Some(Value::List(entries)) = property.map(|p| &p.value) else {
            return Places::default();
        };
        let entry = |entry: &Value| match entry {
            Value::List(parts) => match parts.as_slice() {
                [Value::Object(id), Value::Int(x), Value::Int(y)] => {
                    let near = |v: i64| v.clamp(0, FURTHEST.into()) as i32;
                    Some((*id, (near(*x), near(*y))))
                }
                _ => None,
            },
            _ => None,
        };
        Places(entries.iter().take(MOST).filter_map(entry).collect())
    }

    pub fn property(&self) -> Property {
        let entries = self.0.iter().take(MOST).map(|(id, (x, y))| {
            Value::List(vec![
                Value::Object(*id),
                Value::Int((*x).into()),
                Value::Int((*y).into()),
            ])
        });
        Property {
            name: PROPERTY.into(),
            value: match self.0.is_empty() {
                true => Value::None,
                false => Value::List(entries.collect()),
            },
        }
    }

    pub fn set(&mut self, id: ObjectId, (x, y): (i32, i32)) {
        self.0
            .insert(id, (x.clamp(0, FURTHEST), y.clamp(0, FURTHEST)));
    }

    pub fn get(&self, id: &ObjectId) -> Option<(i32, i32)> {
        self.0.get(id).copied()
    }

    /// Forgets objects that are not in the collection any more.
    pub fn keep(&mut self, members: impl IntoIterator<Item = ObjectId>) {
        let members: BTreeSet<ObjectId> = members.into_iter().collect();
        self.0.retain(|id, _| members.contains(id));
    }

    /// Places for all `members` in a field `width` pixels wide: the known ones,
    /// and for the others the first free ones in rows.
    pub fn arranged(&self, members: &[ObjectId], width: i32) -> Vec<(i32, i32)> {
        let columns = ((width - MARGIN) / STEP.0).max(1);
        let mut taken: Vec<(i32, i32)> = members.iter().filter_map(|id| self.get(id)).collect();
        let mut next = 0;
        members
            .iter()
            .map(|id| {
                if let Some(place) = self.get(id) {
                    return place;
                }
                loop {
                    let place = (
                        MARGIN + next % columns * STEP.0,
                        MARGIN + next / columns * STEP.1,
                    );
                    next += 1;
                    let is_free = |other: &(i32, i32)| {
                        (other.0 - place.0).abs() >= TILE.0 || (other.1 - place.1).abs() >= TILE.1
                    };
                    if taken.iter().all(is_free) {
                        taken.push(place);
                        return place;
                    }
                }
            })
            .collect()
    }
}

/// Number of an object for widgets. Identities are random, so half of one is
/// enough to tell the objects of a view apart.
pub fn key(id: &ObjectId) -> u64 {
    let [low, _] = id.bytes.as_chunks::<8>().0 else {
        return 0;
    };
    u64::from_le_bytes(*low)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u8) -> ObjectId {
        ObjectId { bytes: [n; 16] }
    }

    #[test]
    fn places_survive_as_a_property() {
        let mut places = Places::default();
        assert_eq!(places.property().value, Value::None);
        places.set(id(1), (24, 24));
        places.set(id(2), (-5, 99_999));
        let collection = ObjectInfo {
            properties: vec![places.property()],
            ..ObjectInfo::default()
        };
        assert_eq!(Places::of(&collection), places);
        assert_eq!(places.get(&id(2)), Some((0, FURTHEST)));
        places.keep([id(2)]);
        assert_eq!(places.get(&id(1)), None);
        // Something else under this name.
        for value in [
            Value::Int(3),
            Value::List(vec![Value::Int(1), Value::List(vec![Value::Object(id(1))])]),
        ] {
            let collection = ObjectInfo {
                properties: vec![Property {
                    name: PROPERTY.into(),
                    value,
                }],
                ..ObjectInfo::default()
            };
            assert_eq!(Places::of(&collection), Places::default());
        }
    }

    #[test]
    fn new_objects_find_free_places() {
        let mut places = Places::default();
        places.set(id(3), (100, 30));
        let members: Vec<ObjectId> = (1..12).map(id).collect();
        let all = places.arranged(&members, 700);
        assert_eq!(all[2], (100, 30));
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!((a.0 - b.0).abs() >= TILE.0 || (a.1 - b.1).abs() >= TILE.1);
            }
            assert!(a.0 >= 0 && a.0 + TILE.0 <= 700);
        }
        // Too narrow for a single tile.
        assert_eq!(places.arranged(&members[..2], 10), [(24, 24), (24, 104)]);
    }
}
