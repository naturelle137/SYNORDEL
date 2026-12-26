//! How an action is taken back, in a form that survives a restart as a word in
//! the audit log.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use synordel_action_kit::Failure;
use synordel_contracts::common::{ObjectId, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Undo {
    /// Token of a transaction of the store.
    Store(u64),
    /// Moves an object to Recovery that was made in several steps.
    Discard(ObjectId),
    Snapshot(u64),
    Setting {
        key: String,
        old: Value,
        new: Value,
    },
    /// The sign of one task: the line of a note, and the hash of its words so
    /// that nothing else is changed back. `done` is what was set.
    Task {
        note: ObjectId,
        line: u32,
        words: [u8; 32],
        done: bool,
    },
    /// Gives the network access of a component back.
    Unblock(String),
    /// Token of another provider. Ends with its connection.
    Provider {
        provider: u64,
        token: u64,
    },
}

/// Why an action was not taken back.
#[derive(Debug)]
pub struct Obstacle {
    pub failure: Failure,
    /// The same will happen again until something else changes, unlike a
    /// service that is just not there.
    pub lasting: bool,
}

impl Obstacle {
    pub fn lasting(failure: Failure) -> Obstacle {
        Obstacle {
            failure,
            lasting: true,
        }
    }

    pub fn passing(failure: Failure) -> Obstacle {
        Obstacle {
            failure,
            lasting: false,
        }
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::new();
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.is_ascii() || !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&text[at..at + 2], 16).ok())
        .collect()
}

fn value_text(value: &Value) -> Option<String> {
    Some(match value {
        Value::Text(text) => alloc::format!("t{}", hex(text.as_bytes())),
        Value::Int(number) => alloc::format!("i{number}"),
        Value::Bool(value) => alloc::format!("b{}", *value as u8),
        _ => return None,
    })
}

fn parse_value(text: &str) -> Option<Value> {
    let rest = text.get(1..)?;
    match text.as_bytes()[0] {
        b't' => String::from_utf8(unhex(rest)?).ok().map(Value::Text),
        b'i' => rest.parse().ok().map(Value::Int),
        b'b' => Some(Value::Bool(rest == "1")),
        _ => None,
    }
}

impl Undo {
    /// Empty if it means nothing later.
    pub fn text(&self) -> String {
        match self {
            Undo::Store(token) => alloc::format!("store:{token}"),
            Undo::Discard(id) => alloc::format!("discard:{}", hex(&id.bytes)),
            Undo::Snapshot(generation) => alloc::format!("snapshot:{generation}"),
            Undo::Setting { key, old, new } => match (value_text(old), value_text(new)) {
                (Some(old), Some(new)) => alloc::format!("setting:{key}:{old}:{new}"),
                _ => String::new(),
            },
            Undo::Task {
                note,
                line,
                words,
                done,
            } => alloc::format!(
                "task:{}:{line}:{}:{}",
                hex(&note.bytes),
                u8::from(*done),
                hex(words)
            ),
            Undo::Unblock(component) => alloc::format!("unblock:{component}"),
            Undo::Provider { .. } => String::new(),
        }
    }

    pub fn parse(text: &str) -> Option<Undo> {
        let (kind, rest) = text.split_once(':')?;
        match kind {
            "store" => rest.parse().ok().map(Undo::Store),
            "snapshot" => rest.parse().ok().map(Undo::Snapshot),
            "discard" => {
                let bytes = unhex(rest)?.try_into().ok()?;
                Some(Undo::Discard(ObjectId { bytes }))
            }
            "task" => {
                let mut parts = rest.split(':');
                let note = unhex(parts.next()?)?.try_into().ok()?;
                let line = parts.next()?.parse().ok()?;
                let done = parts.next()? == "1";
                let words = unhex(parts.next()?)?.try_into().ok()?;
                let undo = Undo::Task {
                    note: ObjectId { bytes: note },
                    line,
                    words,
                    done,
                };
                parts.next().is_none().then_some(undo)
            }
            "unblock" => {
                let id = (!rest.is_empty() && !rest.contains(':')).then_some(rest);
                id.map(|id| Undo::Unblock(id.into()))
            }
            "setting" => {
                let mut parts = rest.split(':');
                let undo = Undo::Setting {
                    key: parts.next()?.into(),
                    old: parse_value(parts.next()?)?,
                    new: parse_value(parts.next()?)?,
                };
                parts.next().is_none().then_some(undo)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_back() {
        for undo in [
            Undo::Store(u64::MAX),
            Undo::Snapshot(7),
            Undo::Unblock("test-reach".into()),
            Undo::Discard(ObjectId { bytes: [0xAB; 16] }),
            Undo::Task {
                note: ObjectId { bytes: [2; 16] },
                line: 12,
                words: [0xC3; 32],
                done: true,
            },
            Undo::Setting {
                key: "appearance.theme".into(),
                old: Value::Text("dunkel: ü".into()),
                new: Value::Int(-3),
            },
        ] {
            assert_eq!(Undo::parse(&undo.text()), Some(undo));
        }
        for text in [
            "",
            "store:",
            "store:x",
            "unblock:",
            "discard:ab",
            "setting:a:b",
            "task:ab:1:1:cd",
            "setting:a:tzz:i1",
            "setting:::",
            "x:1",
            "discard:ää",
        ] {
            assert_eq!(Undo::parse(text), None, "{text}");
        }
    }
}
