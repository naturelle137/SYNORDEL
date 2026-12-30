//! What a view shows and in which order.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use synordel_appkit::contracts::common::ObjectId;
use synordel_appkit::contracts::storage::ObjectInfo;

use crate::library::{COLLECTION, CONTEXT, Library, is_container, is_internal};

/// Objects under "Recent".
const RECENT: usize = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Notes,
    Pictures,
    /// Kinds no application here knows.
    Others,
    /// What components keep for themselves.
    Internal,
}

impl Kind {
    pub const ALL: [Kind; 4] = [Kind::Notes, Kind::Pictures, Kind::Others, Kind::Internal];

    pub fn has(self, kind: &str) -> bool {
        match self {
            Kind::Notes => kind.starts_with("text/"),
            Kind::Pictures => kind.starts_with("image/"),
            Kind::Others => {
                !is_internal(kind)
                    && !kind.starts_with("text/")
                    && !kind.starts_with("image/")
                    && !kind.starts_with("system/")
            }
            Kind::Internal => is_internal(kind),
        }
    }
}

/// What the system keeps for itself no action erases, even in Recovery.
pub fn can_be_erased(kind: &str) -> bool {
    !kind.starts_with("system/") || is_container(kind)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    All,
    Recent,
    /// What is left to do in the notes; it holds lines, no objects.
    Tasks,
    /// A collection or context.
    In(ObjectId),
    Kind(Kind),
    Recovery,
    /// The folder of the host; it holds files, no objects.
    Exchange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    Field,
    List,
    Days,
    Graph,
}

pub const LOOKS: [Look; 4] = [Look::Field, Look::List, Look::Days, Look::Graph];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    Name,
    Kind,
    Modified,
    Size,
    Versions,
}

pub const COLUMNS: [Column; 5] = [
    Column::Name,
    Column::Kind,
    Column::Modified,
    Column::Size,
    Column::Versions,
];

impl Place {
    /// How the place is shown until the user wants something else.
    pub fn look(self) -> Look {
        match self {
            Place::In(_) => Look::Field,
            Place::Recent => Look::Days,
            _ => Look::List,
        }
    }

    pub fn has(self, library: &Library, info: &ObjectInfo) -> bool {
        match self {
            Place::Exchange | Place::Tasks => false,
            Place::Recovery => info.recovery,
            _ if info.recovery => false,
            // Contexts are places to work in, not things in them.
            Place::All | Place::Recent => !is_internal(&info.kind) && info.kind != CONTEXT,
            Place::Kind(kind) => kind.has(&info.kind),
            Place::In(id) => library.members(&id).contains(&info.id),
        }
    }

    /// The objects of the place in the order of a column.
    pub fn objects(self, library: &Library, sort: (Column, bool)) -> Vec<Rc<ObjectInfo>> {
        let mut found: Vec<Rc<ObjectInfo>> = match self {
            Place::In(id) => library.present(&id).cloned().collect(),
            _ => {
                let all = library.objects.values();
                all.filter(|info| self.has(library, info))
                    .cloned()
                    .collect()
            }
        };
        if self == Place::Recent {
            found.sort_by_key(|info| core::cmp::Reverse(info.modified));
            found.truncate(RECENT);
        }
        order(&mut found, sort);
        found
    }

    pub fn count(self, library: &Library) -> usize {
        match self {
            Place::In(id) => library.present(&id).count(),
            _ => {
                let all = library.objects.values();
                all.filter(|info| self.has(library, info)).count()
            }
        }
    }
}

/// Names in the order people expect: without case, numbers by their value.
pub fn compare_names(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let number = |digits: &mut core::iter::Peekable<core::str::Chars<'_>>| {
                    let mut value = 0u128;
                    while let Some(digit) = digits.next_if(char::is_ascii_digit) {
                        value = value.saturating_mul(10);
                        value = value.saturating_add(u128::from(digit as u8 - b'0'));
                    }
                    value
                };
                let order = number(&mut a).cmp(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                let order = letter(x).cmp(&letter(y));
                if order != Ordering::Equal {
                    return order;
                }
                a.next();
                b.next();
            }
        }
    }
}

/// Umlauts stand with their vowel.
fn letter(c: char) -> char {
    match c {
        'ä' | 'Ä' => 'a',
        'ö' | 'Ö' => 'o',
        'ü' | 'Ü' => 'u',
        'ß' => 's',
        _ => c.to_lowercase().next().unwrap_or(c),
    }
}

pub fn order(objects: &mut [Rc<ObjectInfo>], (column, ascending): (Column, bool)) {
    objects.sort_by(|a, b| {
        let names = || compare_names(&a.name, &b.name);
        let order = match column {
            Column::Name => {
                // Collections before what lies in no particular order.
                let group = |info: &ObjectInfo| info.kind != COLLECTION;
                return group(a)
                    .cmp(&group(b))
                    .then_with(|| {
                        if ascending {
                            names()
                        } else {
                            names().reverse()
                        }
                    })
                    .then_with(|| a.id.cmp(&b.id));
            }
            Column::Kind => a.kind.cmp(&b.kind),
            Column::Modified => a.modified.cmp(&b.modified),
            Column::Size => a.size.cmp(&b.size),
            Column::Versions => a.versions.cmp(&b.versions),
        };
        let order = if ascending { order } else { order.reverse() };
        order.then_with(names).then_with(|| a.id.cmp(&b.id))
    });
}

/// Tags of an object, as the action service keeps them.
pub fn tags(info: &ObjectInfo) -> Vec<String> {
    use synordel_appkit::contracts::common::Value;
    let property = info.properties.iter().find(|p| p.name == "tags");
    let Some(Value::List(tags)) = property.map(|p| &p.value) else {
        return Vec::new();
    };
    let tags = tags.iter().filter_map(|tag| match tag {
        Value::Text(tag) => Some(tag.clone()),
        _ => None,
    });
    tags.collect()
}

/// Properties programs keep for themselves.
pub fn is_private(property: &str) -> bool {
    const PRIVATE: [&str; 8] = [
        "tags", "tiles", "views", "order", "active", "draft", "setup", "field",
    ];
    PRIVATE.contains(&property)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_order() {
        let mut names = [
            "Notiz 10", "apfel", "Notiz 9", "Zebra", "Äpfel", "Notiz", "notiz 9b",
        ];
        names.sort_by(|a, b| compare_names(a, b));
        assert_eq!(
            names,
            [
                "apfel", "Äpfel", "Notiz", "Notiz 9", "notiz 9b", "Notiz 10", "Zebra"
            ]
        );
        let long = "9".repeat(80);
        assert_eq!(compare_names(&long, &long), Ordering::Equal);
    }

    #[test]
    fn places_leave_internal_objects_out() {
        let mut library = Library::default();
        for (n, kind, recovery) in [
            (1u8, "text/note", false),
            (2, "image/png", false),
            (3, "system/collection", false),
            (4, "system/audit", false),
            (5, "text/note", true),
            (6, "audio/ogg", false),
        ] {
            let info = ObjectInfo {
                id: ObjectId { bytes: [n; 16] },
                kind: kind.into(),
                recovery,
                ..ObjectInfo::default()
            };
            library.objects.insert(info.id, Rc::new(info));
        }
        let count = |place: Place| place.count(&library);
        assert_eq!(count(Place::All), 4);
        assert_eq!(count(Place::Recovery), 1);
        assert_eq!(count(Place::Kind(Kind::Notes)), 1);
        assert_eq!(count(Place::Kind(Kind::Others)), 1);
        assert_eq!(count(Place::Kind(Kind::Internal)), 1);
    }
}
