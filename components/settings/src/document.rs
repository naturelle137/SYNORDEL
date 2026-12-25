//! The text the configuration is stored as. One setting a line, so that two
//! versions can be compared by eye:
//!
//! ```text
//! synordel configuration 1
//! appearance.theme = "dark"
//! appearance.scale = 125
//! ```
//!
//! Only settings that differ from the default are written. Lines this version
//! does not understand are kept, so nothing is lost when an older generation
//! of the system runs for a while.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use synordel_contracts::common::Value;

pub const HEADER: &str = "synordel configuration 1";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Document {
    pub values: BTreeMap<String, Value>,
    /// Lines without a meaning today.
    unknown: Vec<String>,
}

impl Document {
    /// Never fails: what cannot be read is not a setting.
    pub fn parse(text: &str) -> Document {
        let mut document = Document::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line == HEADER {
                continue;
            }
            let parsed = line.split_once('=').and_then(|(key, value)| {
                let key = key.trim();
                let good = !key.is_empty()
                    && key.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(&b)
                    });
                Some((good.then_some(key)?, parse_value(value.trim())?))
            });
            match parsed {
                Some((key, value)) => {
                    document.values.insert(key.into(), value);
                }
                None => document.unknown.push(line.into()),
            }
        }
        document
    }

    pub fn text(&self) -> String {
        let mut out = String::from(HEADER);
        out.push('\n');
        for (key, value) in &self.values {
            let _ = write!(out, "{key} = ");
            write_value(&mut out, value);
            out.push('\n');
        }
        for line in &self.unknown {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

fn parse_value(text: &str) -> Option<Value> {
    match text {
        "true" => return Some(Value::Bool(true)),
        "false" => return Some(Value::Bool(false)),
        _ => {}
    }
    if let Some(inner) = text.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = inner.chars();
        loop {
            match chars.next()? {
                '"' => return chars.next().is_none().then_some(Value::Text(out)),
                '\\' => out.push(match chars.next()? {
                    'n' => '\n',
                    c @ ('"' | '\\') => c,
                    _ => return None,
                }),
                c => out.push(c),
            }
        }
    }
    text.parse().ok().map(Value::Int)
}

/// Settings are texts, numbers and switches; others do not occur.
fn write_value(out: &mut String, value: &Value) {
    match value {
        Value::Bool(value) => {
            let _ = write!(out, "{value}");
        }
        Value::Int(value) => {
            let _ = write!(out, "{value}");
        }
        Value::Text(text) => {
            out.push('"');
            for c in text.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    c => out.push(c),
                }
            }
            out.push('"');
        }
        _ => out.push_str("none"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_and_back() {
        let mut document = Document::default();
        document.values.insert(
            "general.name".into(),
            Value::Text("A \"B\"\\\nC = d".into()),
        );
        document
            .values
            .insert("appearance.scale".into(), Value::Int(-5));
        document
            .values
            .insert("appearance.motion".into(), Value::Bool(false));
        assert_eq!(Document::parse(&document.text()), document);
    }

    #[test]
    fn keeps_what_it_does_not_understand() {
        let text = "synordel configuration 1\nfuture.thing = [1, 2]\n\nnonsense\nnew.key = 3\n\"x\nx = \"open\n";
        let document = Document::parse(text);
        assert_eq!(document.values.len(), 1);
        let again = document.text();
        for line in ["future.thing = [1, 2]", "nonsense", "new.key = 3", "\"x"] {
            assert!(again.contains(line), "{again}");
        }
        assert_eq!(Document::parse(&again), document);
    }
}
