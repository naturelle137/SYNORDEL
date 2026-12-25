//! A small system in memory that the commands work on.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

use synordel_appkit::contracts::network::{OpenConnection, Protocol, Reached, Target, Usage};
use synordel_appkit::contracts::actions::actions::AuditEntry;
use synordel_appkit::contracts::actions::{
    ActionDescriptor, Effect, Outcome, Parameter, ParameterChoice,
};
use synordel_appkit::contracts::common::{ObjectId, Origin, Property, Value, ValueType};
use synordel_appkit::contracts::components::components::{Info, State, System};
use synordel_appkit::contracts::storage::object_store::{Medium, Place, Snapshot, Stats};
use synordel_appkit::contracts::storage::{ObjectInfo, Query, Relation, VersionInfo};
use synordel_appkit::values::kind_accepted;
use synordel_console::world::{ActionReport, Answer, Limits, World};
use synordel_i18n::Locale;

/// 23 December 2026, 08:02 UTC, as in the stage of the toolkit.
pub const NOW: i64 = 1_798_012_920_000_000_000;
const HOUR: i64 = 3_600_000_000_000;

pub fn id(n: u8) -> ObjectId {
    ObjectId { bytes: [n; 16] }
}

fn object(n: u8, kind: &str, name: &str, hours: i64, size: u64, tags: &[&str]) -> ObjectInfo {
    let tags: Vec<Value> = tags.iter().map(|tag| Value::Text((*tag).into())).collect();
    ObjectInfo {
        id: id(n),
        kind: kind.into(),
        name: name.into(),
        size,
        created: NOW - 900 * HOUR,
        modified: NOW - hours * HOUR,
        versions: u32::from(n) * 3 % 11 + 1,
        branch: "main".into(),
        properties: match tags.is_empty() {
            true => vec![],
            false => vec![Property {
                name: "tags".into(),
                value: Value::List(tags),
            }],
        },
        ..Default::default()
    }
}

fn parameter(name: &str, label: &str, r#type: ValueType) -> Parameter {
    Parameter {
        name: name.into(),
        label: label.into(),
        r#type,
        required: true,
        ..Default::default()
    }
}

fn actions() -> Vec<ActionDescriptor> {
    let one = || parameter("object", "Objekt", ValueType::Object);
    let many = || Parameter {
        many: true,
        ..one()
    };
    let action = |id: &str, label: &str, icon: &str, effect, parameters| ActionDescriptor {
        id: id.into(),
        label: label.into(),
        description: format!("{label}. Mit dieser Aktion geht das für jedes Objekt."),
        icon: icon.into(),
        effect,
        parameters,
        applies_to: vec!["*".into()],
        ..Default::default()
    };
    let text = |name: &str, label: &str| parameter(name, label, ValueType::Text);
    vec![
        action(
            "object.rename",
            "Umbenennen",
            "edit",
            Effect::Reversible,
            vec![one(), text("name", "Name")],
        ),
        action(
            "object.tag",
            "Schlagwort geben",
            "pin",
            Effect::Reversible,
            vec![many(), text("tag", "Schlagwort")],
        ),
        action(
            "object.discard",
            "Entfernen",
            "recovery",
            Effect::Reversible,
            vec![many()],
        ),
        action(
            "object.erase",
            "Endgültig löschen",
            "close",
            Effect::Irreversible,
            vec![many()],
        ),
        action(
            "object.open",
            "Öffnen",
            "view",
            Effect::Observe,
            vec![one()],
        ),
        action(
            "object.create_note",
            "Notiz anlegen",
            "note",
            Effect::Reversible,
            vec![text("title", "Titel")],
        ),
        action(
            "collection.create",
            "Sammlung anlegen",
            "collection",
            Effect::Reversible,
            vec![text("name", "Name")],
        ),
        action(
            "collection.add",
            "In Sammlung legen",
            "plus",
            Effect::Reversible,
            vec![
                many(),
                Parameter {
                    kinds: vec!["system/collection".into()],
                    creator: "collection.create".into(),
                    ..parameter("collection", "Sammlung", ValueType::Object)
                },
            ],
        ),
        action(
            "system.theme",
            "Erscheinungsbild ändern",
            "theme-dark",
            Effect::Reversible,
            vec![Parameter {
                choices: vec![
                    ParameterChoice {
                        value: Value::Text("light".into()),
                        label: "Hell".into(),
                        words: vec!["weiß".into()],
                    },
                    ParameterChoice {
                        value: Value::Text("dark".into()),
                        label: "Dunkel".into(),
                        words: vec![],
                    },
                ],
                ..text("theme", "Erscheinungsbild")
            }],
        ),
    ]
}

pub struct Fake {
    pub objects: RefCell<Vec<ObjectInfo>>,
    /// Actions as `id name=value …`.
    pub calls: RefCell<Vec<String>>,
    pub undone: RefCell<Vec<u64>>,
    pub limits: RefCell<Option<Limits>>,
    pub saved: RefCell<Vec<String>>,
    /// The action that fails, and why.
    pub broken: RefCell<Option<(String, String)>>,
    pub store_away: Cell<bool>,
    /// A change that cannot be undone.
    pub kept: Cell<Option<u64>>,
    next: Cell<u64>,
}

impl Default for Fake {
    fn default() -> Self {
        let collection = "system/collection";
        Fake {
            objects: RefCell::new(vec![
                object(
                    1,
                    "text/note",
                    "Ideen für Lissabon",
                    2,
                    3_400,
                    &["reise", "wichtig"],
                ),
                object(2, "text/note", "Packliste", 30, 900, &["reise"]),
                object(3, collection, "Reise", 40, 0, &[]),
                object(4, "image/png", "Tram 28", 41, 4_200_000, &["reise"]),
                object(5, "text/note", "Einkauf", 1, 210, &[]),
                object(
                    6,
                    "text/note",
                    "Protokoll Teamtreffen",
                    100,
                    8_800,
                    &["arbeit"],
                ),
                object(
                    7,
                    "text/note",
                    "Notizen zum Kernel",
                    200,
                    22_000,
                    &["arbeit", "wichtig"],
                ),
                object(8, "text/note", "Doppelt", 300, 10, &[]),
                object(9, "text/note", "Doppelt", 301, 10, &[]),
            ]),
            calls: RefCell::default(),
            undone: RefCell::default(),
            limits: RefCell::new(None),
            saved: RefCell::new(vec!["status".into(), "objects | count".into()]),
            broken: RefCell::new(None),
            store_away: Cell::new(false),
            kept: Cell::new(None),
            next: Cell::new(1),
        }
    }
}

fn show(value: &Value) -> String {
    match value {
        Value::Object(id) => format!("#{}", id.bytes[0]),
        Value::List(items) => items.iter().map(show).collect::<Vec<_>>().join("+"),
        Value::Text(text) => text.clone(),
        value => format!("{value:?}"),
    }
}

fn call(action: &str, arguments: &[Property]) -> String {
    let mut text = String::from(action);
    for argument in arguments {
        text += &format!(" {}={}", argument.name, show(&argument.value));
    }
    text
}

fn ready<T: 'static>(value: Result<T, String>) -> Answer<T> {
    Box::pin(async move { value })
}

impl World for Fake {
    fn objects(&self, query: Query) -> Answer<Vec<ObjectInfo>> {
        if self.store_away.get() {
            return ready(Err("Der Objektspeicher antwortet nicht.".into()));
        }
        let words: Vec<String> = query
            .text
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        let mut found: Vec<ObjectInfo> = self
            .objects
            .borrow()
            .iter()
            .filter(|object| {
                let name = object.name.to_lowercase();
                kind_accepted(&query.kinds, &object.kind)
                    && (query.include_recovery || !object.recovery)
                    && words.iter().all(|word| name.contains(word))
            })
            .cloned()
            .collect();
        found.sort_by_key(|object| -object.modified);
        if query.limit > 0 {
            found.truncate(query.limit as usize);
        }
        ready(Ok(found))
    }

    fn object(&self, id: ObjectId) -> Answer<ObjectInfo> {
        let objects = self.objects.borrow();
        let found = objects.iter().find(|object| object.id == id).cloned();
        ready(found.ok_or("Dieses Objekt gibt es nicht mehr.".into()))
    }

    fn content(&self, id: ObjectId, limit: usize) -> Answer<Vec<u8>> {
        let text = format!(
            "Objekt {}\n\nMit der Linie 28 durch die Altstadt, abends am Miradouro da Graça. \
             Tisch bestellen, Regenjacke einpacken.\n\n- Belém am Vormittag\n- Pastéis nicht vergessen\n",
            id.bytes[0]
        );
        ready(Ok(text.into_bytes().into_iter().take(limit).collect()))
    }

    fn versions(&self, _: ObjectId) -> Answer<Vec<VersionInfo>> {
        let version = |n: i64| VersionInfo {
            time: NOW - n * 5 * HOUR,
            author: "note".into(),
            message: ["Tippfehler", "", "Abschnitt Belém"][n as usize % 3].into(),
            size: 3400 - 200 * n as u64,
            branch: "main".into(),
            ..Default::default()
        };
        ready(Ok((0..4).map(version).collect()))
    }

    fn relations(&self, id_: ObjectId) -> Answer<Vec<Relation>> {
        let relation = |source, target, kind: &str| Relation {
            source,
            target,
            kind: kind.into(),
            origin: Origin::User,
            confidence: 100,
            time: NOW,
        };
        ready(Ok(vec![
            relation(id(3), id_, "contains"),
            relation(id_, id(4), "about"),
        ]))
    }

    fn components(&self) -> Answer<Vec<Info>> {
        let info = |id: &str, label: &str, state, megabytes: u64, restarts| Info {
            id: id.into(),
            label: label.into(),
            state,
            memory: megabytes << 20,
            cpu_ns: megabytes * 70_000_000,
            restarts,
            ..Default::default()
        };
        ready(Ok(vec![
            info("storage", "Objektspeicher", State::Running, 31, 0),
            info("display", "Bildschirm", State::Running, 5, 2),
            info("compositor", "Fensterverwaltung", State::Running, 78, 0),
            info("intent", "Absicht", State::Failed, 0, 7),
        ]))
    }

    fn system(&self) -> Answer<System> {
        ready(Ok(System {
            generation: 12,
            uptime_ns: 5_400_000_000_000,
            processors: 4,
            cpu_busy_ns: vec![100_000_000_000; 4],
            memory_total: 4 << 30,
            memory_free: 3 << 30,
            version: "0.1.0".into(),
            commit: "a3f3035c1b2d".into(),
        }))
    }

    fn log(&self, lines: u32) -> Answer<Vec<String>> {
        let all = [
            "[    0.135048] xhci#9: info synordel_xhci: 8 ports",
            "[    0.139936] display: info synordel_display_gop: 1280 x 800 pixels",
            "[   12.500100] init: warn synordel_init::supervisor: display ended with code 1",
            "[   12.500400] init: info synordel_init::host: synordel: ready display",
            "[   30.000001] core: fault: domain \"intent\" (77): page fault reading address 0x0",
        ];
        let start = all.len().saturating_sub(lines as usize);
        ready(Ok(all[start..].iter().map(|line| (*line).into()).collect()))
    }

    fn store(&self) -> Answer<(Stats, Medium)> {
        let stats = Stats {
            objects: 9,
            versions: 40,
            chunks: 100,
            capacity: 64_000_000_000,
            used: 4_240_000,
            deduplicated: 310_000,
            generation: 88,
        };
        let medium = Medium {
            place: Place::Disk,
            disk: "QEMU NVMe Ctrl".into(),
            health: Default::default(),
        };
        ready(Ok((stats, medium)))
    }

    fn network(&self) -> Answer<Vec<Usage>> {
        let target = Target {
            host: "ptbtime1.ptb.de".into(),
            port: 123,
            protocol: Protocol::Udp,
        };
        let usage = Usage {
            component: "time".into(),
            blocked: false,
            granted: vec![target.clone()],
            reached: vec![Reached {
                target,
                sent: 48,
                received: 48,
                last: 1,
            }],
            sent: 48,
            received: 48,
            last: 1,
            refused_total: 2,
            ..Usage::default()
        };
        ready(Ok(vec![usage]))
    }

    fn connections(&self) -> Answer<Vec<OpenConnection>> {
        ready(Ok(vec![]))
    }

    fn snapshots(&self) -> Answer<Vec<Snapshot>> {
        ready(Ok(vec![]))
    }

    fn audit(&self, _: u32) -> Answer<Vec<AuditEntry>> {
        let entry = |action: &str, summary: &str| AuditEntry {
            time: NOW - HOUR,
            holder: "console".into(),
            origin: Origin::User,
            action: action.into(),
            summary: summary.into(),
            allowed: true,
            undo: 1,
            undone: false,
        };
        ready(Ok(vec![entry("object.rename", "In „Reise“ umbenannt")]))
    }

    fn preview(&self, action: &str, arguments: Vec<Property>) -> Answer<String> {
        ready(Ok(format!("Würde ausführen: {}", call(action, &arguments))))
    }

    fn invoke(&self, action: &str, arguments: Vec<Property>) -> Answer<Outcome> {
        if let Some((broken, reason)) = &*self.broken.borrow()
            && broken == action
        {
            return ready(Err(reason.clone()));
        }
        self.calls.borrow_mut().push(call(action, &arguments));
        let undo = self.next.replace(self.next.get() + 1);
        let mut value = Value::None;
        if action == "collection.create" || action == "object.create_note" {
            let n = 100 + undo as u8;
            let kind = if action == "collection.create" {
                "system/collection"
            } else {
                "text/note"
            };
            let name = show(&arguments[0].value);
            self.objects
                .borrow_mut()
                .push(object(n, kind, &name, 0, 0, &[]));
            value = Value::Object(id(n));
        }
        let descriptor = actions().into_iter().find(|a| a.id == action);
        ready(Ok(Outcome {
            value,
            summary: format!(
                "Erledigt: {}",
                descriptor.map_or(String::new(), |a| a.label)
            ),
            undo,
        }))
    }

    fn undo(&self, token: u64) -> Answer<String> {
        if self.kept.get() == Some(token) {
            return ready(Err("Das wurde inzwischen geändert.".into()));
        }
        self.undone.borrow_mut().push(token);
        ready(Ok(format!("Schritt {token} rückgängig gemacht")))
    }

    fn limit(&self, limits: Option<Limits>) -> Answer<()> {
        self.limits.replace(limits);
        ready(Ok(()))
    }

    fn set_locale(&self, _: Locale) {}

    fn watch_actions(&self, report: ActionReport) -> Pin<Box<dyn Future<Output = ()>>> {
        report(Rc::new(actions()));
        Box::pin(std::future::pending())
    }

    fn history(&self) -> Answer<Vec<String>> {
        ready(Ok(self.saved.borrow().clone()))
    }

    fn remember(&self, lines: Vec<String>) -> Answer<()> {
        self.saved.borrow_mut().extend(lines);
        ready(Ok(()))
    }
}

pub fn all_actions() -> Rc<Vec<ActionDescriptor>> {
    Rc::new(actions())
}
