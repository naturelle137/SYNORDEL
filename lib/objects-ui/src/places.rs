//! Where the members of a collection or context lie in its field.
//!
//! The places are the property [`PROPERTY`] of the collection, as the shell
//! writes it for the desktop: a line `object x y` for each object that has one,
//! in logical pixels. Objects without a place get a free one from
//! [`Places::arranged`].

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use synordel_appkit::contracts::common::{ObjectId, Property, Value};
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::values::{object_id, parse_object_id};

pub const PROPERTY: &str = "tiles";
/// First line of the value.
const VERSION: &str = "1";

/// Size of a tile and the distance from one to the next.
pub const TILE: (i32, i32) = (208, 56);
const STEP: (i32, i32) = (232, 80);
const MARGIN: i32 = 24;
/// Positions beyond any display.
const FURTHEST: i32 = 1 << 15;
/// The properties of an object have 40 KiB.
const MOST: usize = 400;

/// In the order they are drawn: the one moved last is in front.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Places(Vec<(ObjectId, (i32, i32))>);

impl Places {
    pub fn of(collection: &ObjectInfo) -> Places {
        let property = collection.properties.iter().find(|p| p.name == PROPERTY);
        let Some(Value::Bytes(bytes)) = property.map(|p| &p.value) else {
            return Places::default();
        };
        let mut lines = core::str::from_utf8(bytes).unwrap_or("").lines();
        if lines.next() != Some(VERSION) {
            return Places::default();
        }
        let mut places = Places::default();
        for line in lines.take(MOST) {
            let mut words = line.split(' ');
            let mut place = || {
                let id = parse_object_id(words.next()?)?;
                let mut number = || words.next()?.parse::<i32>().ok();
                Some((id, (number()?, number()?)))
            };
            if let Some((id, at)) = place()
                && places.get(&id).is_none()
            {
                places.set(id, at);
            }
        }
        places
    }

    pub fn property(&self) -> Property {
        let mut text = String::from(VERSION);
        for (id, (x, y)) in self.0.iter().take(MOST) {
            text.push_str(&format!("\n{} {x} {y}", object_id(id)));
        }
        Property {
            name: PROPERTY.into(),
            value: match self.0.is_empty() {
                true => Value::None,
                false => Value::Bytes(text.into_bytes()),
            },
        }
    }

    pub fn set(&mut self, id: ObjectId, (x, y): (i32, i32)) {
        self.0.retain(|(other, _)| *other != id);
        let near = |v: i32| v.clamp(-FURTHEST, FURTHEST);
        self.0.push((id, (near(x), near(y))));
    }

    pub fn get(&self, id: &ObjectId) -> Option<(i32, i32)> {
        let found = self.0.iter().find(|(other, _)| other == id);
        found.map(|(_, place)| *place)
    }

    /// Forgets objects that are not in the collection any more.
    pub fn keep(&mut self, members: impl IntoIterator<Item = ObjectId>) {
        let members: BTreeSet<ObjectId> = members.into_iter().collect();
        self.0.retain(|(id, _)| members.contains(id));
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
        let with = |value| ObjectInfo {
            properties: Vec::from([Property {
                name: PROPERTY.into(),
                value,
            }]),
            ..ObjectInfo::default()
        };
        let mut places = Places::default();
        assert_eq!(places.property().value, Value::None);
        places.set(id(1), (24, 24));
        places.set(id(2), (-5, 99_999));
        assert_eq!(Places::of(&with(places.property().value)), places);
        assert_eq!(places.get(&id(2)), Some((-5, FURTHEST)));
        // The format of the desktop.
        let Value::Bytes(bytes) = places.property().value else {
            panic!("bytes")
        };
        let text = String::from_utf8(bytes).unwrap();
        assert!(text.starts_with("1\n01010101010101010101010101010101 24 24\n0202"));
        places.keep([id(2)]);
        assert_eq!(places.get(&id(1)), None);
        for nonsense in [
            Value::Int(3),
            Value::Bytes(b"2\nx".to_vec()),
            Value::Bytes([0xFF, 0xFE].to_vec()),
            Value::Bytes(b"1\nabc 1 2\n01010101010101010101010101010101 x 2\n".to_vec()),
        ] {
            assert_eq!(Places::of(&with(nonsense)), Places::default());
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
