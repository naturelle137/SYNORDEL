//! Where the members of a collection or context lie in its field.
//!
//! The places are the property [`PROPERTY`] of the collection, as the shell
//! writes it for the desktop: a line `object x y` for each object that has one,
//! in logical pixels. Objects without a place get a free one from
//! [`Places::arranged`].

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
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
    /// and for the others the first free ones in rows. If nothing has a place
    /// yet, objects with relations stand in layers, from what something comes
    /// from down to what became of it (`links`: from, to).
    pub fn arranged(
        &self,
        members: &[ObjectId],
        links: &[(ObjectId, ObjectId)],
        width: i32,
    ) -> Vec<(i32, i32)> {
        let columns = ((width - MARGIN) / STEP.0).max(1);
        let known: Vec<Option<(i32, i32)>> = members.iter().map(|id| self.get(id)).collect();
        if !links.is_empty() && known.iter().all(Option::is_none) {
            return layers(members, links, columns);
        }
        // The cells do not overlap each other, only what was put somewhere.
        let taken: Vec<(i32, i32)> = known.iter().flatten().copied().collect();
        let mut next = 0;
        let mut free = || loop {
            let place = cell(next, columns);
            next += 1;
            let is_free = |other: &(i32, i32)| {
                (other.0 - place.0).abs() >= TILE.0 || (other.1 - place.1).abs() >= TILE.1
            };
            if taken.iter().all(is_free) {
                return place;
            }
        };
        known
            .into_iter()
            .map(|place| place.unwrap_or_else(&mut free))
            .collect()
    }
}

fn cell(index: i32, columns: i32) -> (i32, i32) {
    (
        MARGIN + index % columns * STEP.0,
        MARGIN + index / columns * STEP.1,
    )
}

/// Room for the line and its name between two layers.
const LAYER: i32 = 112;

fn layers(members: &[ObjectId], links: &[(ObjectId, ObjectId)], columns: i32) -> Vec<(i32, i32)> {
    let index: BTreeMap<ObjectId, usize> = members.iter().copied().zip(0..).collect();
    let links: Vec<(usize, usize)> = links
        .iter()
        .filter_map(|(from, to)| Some((*index.get(from)?, *index.get(to)?)))
        .filter(|(from, to)| from != to)
        .collect();
    let mut depth = vec![0usize; members.len()];
    // Circles end after as many rounds as there are objects.
    for _ in 0..members.len() {
        let mut changed = false;
        for &(from, to) in &links {
            if depth[to] <= depth[from] && depth[from] + 1 < members.len() {
                depth[to] = depth[from] + 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let linked = |i: usize| links.iter().any(|(from, to)| *from == i || *to == i);
    let mut places = vec![(0, 0); members.len()];
    let mut top = MARGIN;
    let deepest = depth.iter().copied().max().unwrap_or(0);
    for layer in 0..=deepest {
        let mut own: Vec<usize> = (0..members.len())
            .filter(|i| depth[*i] == layer && linked(*i))
            .collect();
        // Below what they come from.
        own.sort_by_key(|i| {
            let mut above = links.iter().filter(|(_, to)| to == i);
            above.next().map(|(from, _)| places[*from].0)
        });
        if own.is_empty() {
            continue;
        }
        for (at, i) in own.iter().enumerate() {
            let (x, y) = cell(at as i32, columns);
            places[*i] = (x, top + y - MARGIN);
        }
        let rows = (own.len() as i32 - 1) / columns;
        top += rows * STEP.1 + LAYER;
    }
    let others = (0..members.len()).filter(|i| !linked(*i));
    for (at, i) in others.enumerate() {
        let (x, y) = cell(at as i32, columns);
        places[i] = (x, top + y - MARGIN);
    }
    places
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
        let all = places.arranged(&members, &[], 700);
        assert_eq!(all[2], (100, 30));
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert!((a.0 - b.0).abs() >= TILE.0 || (a.1 - b.1).abs() >= TILE.1);
            }
            assert!(a.0 >= 0 && a.0 + TILE.0 <= 700);
        }
        // Too narrow for a single tile.
        assert_eq!(
            places.arranged(&members[..2], &[], 10),
            [(24, 24), (24, 104)]
        );
    }

    #[test]
    fn related_objects_stand_in_layers() {
        let members: Vec<ObjectId> = (1..=6).map(id).collect();
        // 2 comes from 1; 3 and 4 come from 2; 5 and 6 are alone.
        let links = [(id(1), id(2)), (id(2), id(3)), (id(2), id(4))];
        let all = Places::default().arranged(&members, &links, 560);
        assert_eq!(
            all,
            [
                (24, 24),
                (24, 136),
                (24, 248),
                (256, 248),
                (24, 360),
                (256, 360)
            ]
        );
        // Circles and unknown objects do no harm.
        let links = [
            (id(1), id(2)),
            (id(2), id(1)),
            (id(3), id(3)),
            (id(9), id(1)),
        ];
        let all = Places::default().arranged(&members, &links, 560);
        let unique: BTreeSet<(i32, i32)> = all.iter().copied().collect();
        assert_eq!(unique.len(), 6);
    }
}
