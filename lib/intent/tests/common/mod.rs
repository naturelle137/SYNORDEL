//! The world of the corpus: Wednesday, 23 December 2026, 14:00 in Berlin.

use std::collections::{BTreeMap, BTreeSet};

use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_contracts::components::components::Info;
use synordel_contracts::storage::ObjectInfo;
use synordel_i18n::{Locale, Zone};
use synordel_interpreter::{
    COLLECTION, Catalogue, Goal, Index, Misunderstanding, Proposal, Reading, Search, World, read,
};

pub const HOUR: i64 = 3_600_000_000_000;
pub const DAY: i64 = 24 * HOUR;
pub const NOW: i64 = 1_798_030_800_000_000_000;

pub struct Fixture {
    pub index: Index,
    pub catalogue: Catalogue,
    pub ids: BTreeMap<String, ObjectId>,
    pub content: Vec<(ObjectId, String)>,
}

pub fn locale(tag: &str) -> Locale {
    Locale::from_tag(tag).zone(Zone::CentralEurope)
}

pub fn applications() -> Vec<Info> {
    let info = |id: &str, label: &str, application| Info {
        id: id.into(),
        label: label.into(),
        application,
        ..Info::default()
    };
    vec![
        info("console", "Konsole", true),
        info("object-space", "Objektraum", true),
        info("monitor", "Systemmonitor", true),
        info("configuration", "Konfiguration", true),
        info("storage", "Speicherdienst", false),
        info("display", "Bildschirm", false),
        info("time", "Netzwerkzeit", false),
    ]
}

/// Name, kind, days ago created and changed, collection, tag, content.
pub type Row = (
    &'static str,
    &'static str,
    f64,
    f64,
    &'static str,
    &'static str,
    &'static str,
);

const ROWS: &[Row] = &[
    ("Arbeit", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Rezepte", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Archiv", COLLECTION, 90.0, 60.0, "", "", ""),
    ("Reisen", COLLECTION, 90.0, 60.0, "", "", ""),
    (
        "Einkauf",
        "text/note",
        0.2,
        0.15,
        "Reisen",
        "",
        "Milch, Brot",
    ),
    (
        "Ideen",
        "text/note",
        0.02,
        0.01,
        "",
        "",
        "Ein Drachen aus Papier",
    ),
    (
        "Urlaubsplan",
        "text/note",
        1.2,
        1.1,
        "Reisen",
        "",
        "Erst Rom, dann Neapel",
    ),
    (
        "Meeting Protokoll",
        "text/note",
        2.1,
        2.05,
        "Arbeit",
        "wichtig",
        "Anwesend: alle",
    ),
    ("Shopping List", "text/note", 14.0, 13.0, "", "", "milk"),
    (
        "Flight Plan",
        "text/note",
        16.0,
        15.0,
        "Arbeit",
        "",
        "EDDF to EDDM",
    ),
    (
        "Tragflächen",
        "text/note",
        22.0,
        20.0,
        "Arbeit",
        "",
        "Profil und Auftrieb",
    ),
    (
        "Strömungslehre",
        "text/note",
        30.0,
        18.0,
        "Arbeit",
        "",
        "Wie Tragflächen Auftrieb erzeugen",
    ),
    (
        "Apfelkuchen Rezept",
        "text/note",
        48.0,
        48.0,
        "Rezepte",
        "",
        "Äpfel, Zimt",
    ),
    (
        "Steuererklärung 2025",
        "text/plain",
        300.0,
        280.0,
        "",
        "",
        "Formular",
    ),
    ("Logo", "image/png", 80.0, 80.0, "Arbeit", "", ""),
    ("Strand", "image/jpeg", 1.3, 1.3, "Reisen", "", ""),
    ("Alte Liste", "text/note", 200.0, 100.0, "", "", ""),
    ("Entwurf", "text/note", 150.0, 99.0, "", "", ""),
    ("Old Draft", "text/note", 150.0, 98.0, "", "", ""),
    (
        "Configuration",
        "system/configuration",
        100.0,
        0.0,
        "",
        "",
        "",
    ),
];

/// Bytes of the content: the text of notes, and pictures of some size.
fn size(name: &str, kind: &str, text: &str) -> u64 {
    match name {
        "Strand" => 900_000,
        "Meer" => 800_000,
        "Berg" => 700_000,
        "Logo" => 9_000,
        "Apfelkuchen Rezept" => 400,
        "Einkauf" => 1,
        "Ideen" => 2,
        _ if kind == COLLECTION => 0,
        _ => 10 + text.len() as u64,
    }
}

pub fn id(number: usize) -> ObjectId {
    let mut bytes = [0xA5; 16];
    bytes[..8].copy_from_slice(&(number as u64 + 1).to_be_bytes());
    ObjectId { bytes }
}

pub fn info(number: usize, name: &str, kind: &str, created: i64, modified: i64) -> ObjectInfo {
    ObjectInfo {
        id: id(number),
        name: name.into(),
        kind: kind.into(),
        created,
        modified,
        ..ObjectInfo::default()
    }
}

impl Fixture {
    pub fn new(language: &str) -> Fixture {
        Fixture::with(language, &[])
    }

    /// The world with more objects. A row in Recovery has `-` in front of its
    /// name; a collection named twice has its members as `Name#2`.
    pub fn with(language: &str, more: &[Row]) -> Fixture {
        let mut index = Index::default();
        let mut ids = BTreeMap::new();
        let mut content = Vec::new();
        let mut members: BTreeMap<&str, BTreeSet<ObjectId>> = BTreeMap::new();
        let mut named: BTreeMap<&str, usize> = BTreeMap::new();
        for (number, row) in ROWS.iter().chain(more).enumerate() {
            let (name, kind, created, changed, collection, tag, text) = *row;
            let (name, deleted) = match name.strip_prefix('-') {
                Some(name) => (name, true),
                None => (name, false),
            };
            let ago = |days: f64| NOW - (days * DAY as f64) as i64;
            let mut object = info(number, name, kind, ago(created), ago(changed));
            object.recovery = deleted || (16..19).contains(&number);
            object.size = size(name, kind, text);
            if !tag.is_empty() {
                object.properties.push(Property {
                    name: "tags".into(),
                    value: Value::List(vec![Value::Text(tag.into())]),
                });
            }
            index.insert(&object);
            let count = named.entry(name).or_default();
            *count += 1;
            match *count {
                1 => ids.insert(name.to_string(), object.id),
                again => ids.insert(format!("{name}#{again}"), object.id),
            };
            content.push((object.id, text.to_lowercase()));
            if !collection.is_empty() {
                members.entry(collection).or_default().insert(object.id);
            }
        }
        // In two collections at once.
        if let Some(&mountain) = ids.get("Berg") {
            members.entry("Archiv").or_default().insert(mountain);
        }
        for (name, members) in members {
            index.set_members(ids[name], members);
        }
        let descriptors = synordel_actions::catalogue::describe(locale(language), &applications());
        let catalogue = Catalogue::new(descriptors);
        assert_eq!(catalogue.problems, Vec::<String>::new());
        Fixture {
            index,
            catalogue,
            ids,
            content,
        }
    }

    pub fn goal<'a>(&self, text: &'a str, focus: Option<ObjectId>, language: &str) -> Goal<'a> {
        Goal {
            text,
            focus,
            now: NOW,
            locale: locale(language),
            given: None,
        }
    }

    pub fn search(&self, wanted: &Search) -> Vec<ObjectId> {
        let text = wanted.text.to_lowercase();
        let has = |own: &str| match wanted.whole {
            true => own
                .split(|c: char| !c.is_alphanumeric())
                .any(|word| word == text),
            false => own.contains(&text),
        };
        // As the store: names and contents.
        let found = self.content.iter().filter(|(id, own)| {
            let name = self.index.get(*id).map(|entry| entry.name.to_lowercase());
            has(own) || name.is_some_and(|name| has(&name))
        });
        found.map(|(id, _)| *id).collect()
    }

    pub fn read(&self, goal: &Goal<'_>) -> Result<Vec<Proposal>, Misunderstanding> {
        let mut searches = BTreeMap::new();
        loop {
            let world = World {
                index: &self.index,
                catalogue: &self.catalogue,
                searches: &searches,
            };
            match read(goal, &world) {
                Reading::Plans(plans) => return Ok(plans),
                Reading::Not(why) => return Err(why),
                Reading::Search(wanted) => {
                    let found = self.search(&wanted);
                    assert!(searches.insert(wanted, found).is_none(), "asked twice");
                }
            }
        }
    }
}
