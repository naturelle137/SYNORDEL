//! The side file of an export: what an ordinary file cannot say. A subset of
//! TOML that this module writes and reads.
//!
//! It is read from the folder of the host, so it is data of another domain:
//! whatever does not fit is refused as a whole, and every value is limited.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use synordel_contracts::common::ObjectId;

/// A file that ends like this describes the files beside and below it.
pub use synordel_contracts::SIDE_ENDING as ENDING;
/// Largest side file that is read.
pub const LARGEST: u64 = 8 << 20;
const VERSION: i64 = 1;
const MOST_ENTRIES: usize = 8192;
const MOST_LINKS: usize = 32_768;
const MOST_TAGS: usize = 64;
const MOST_TEXT: usize = 1024;

const DAY: i64 = 86_400;
const SECOND: i64 = 1_000_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub id: ObjectId,
    /// Path from the folder of the side file; `.` is that folder itself.
    pub file: String,
    pub name: String,
    pub kind: String,
    pub size: u64,
    /// Nanoseconds since 1970-01-01 UTC.
    pub created: i64,
    pub modified: i64,
    pub tags: Vec<String>,
    /// Further properties that are text.
    pub properties: Vec<(String, String)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Link {
    pub from: ObjectId,
    pub to: ObjectId,
    pub kind: String,
    pub confidence: u32,
    /// For the reader only.
    pub from_name: String,
    pub to_name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Side {
    /// When it was written last, in nanoseconds since 1970-01-01 UTC. Of two
    /// descriptions of one thing the later one holds.
    pub exported: i64,
    pub entries: Vec<Entry>,
    pub links: Vec<Link>,
}

// ---- writing ----------------------------------------------------------------

fn quoted(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn line(out: &mut String, key: &str, value: &str) {
    out.push_str(key);
    out.push_str(" = ");
    quoted(out, value);
    out.push('\n');
}

fn hex(id: ObjectId) -> String {
    let mut out = String::new();
    for byte in id.bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Year, month and day of a day since 1970-01-01 (H. Hinnant).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let m = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * m + 2) / 5 + 1;
    let month = if m < 10 { m + 3 } else { m - 9 };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `2026-12-25T10:30:00.000000001Z`
fn time(nanos: i64) -> String {
    let (seconds, nanos) = (nanos.div_euclid(SECOND), nanos.rem_euclid(SECOND));
    let (year, month, day) = civil(seconds.div_euclid(DAY));
    let second = seconds.rem_euclid(DAY);
    alloc::format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{nanos:09}Z",
        second / 3600,
        second / 60 % 60,
        second % 60
    )
}

/// The reverse of [`time`]; `None` for anything else.
fn read_time(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let shape = b"0000-00-00T00:00:00.000000000Z";
    let fits = |(byte, wanted): (&u8, &u8)| match wanted {
        b'0' => byte.is_ascii_digit(),
        wanted => byte == wanted,
    };
    if bytes.len() != shape.len() || !bytes.iter().zip(shape).all(fits) {
        return None;
    }
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
    let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
    let date = days(year, month, day);
    if civil(date) != (year, month, day) || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let seconds = date * DAY + hour * 3600 + minute * 60 + second;
    seconds.checked_mul(SECOND)?.checked_add(number(20, 29)?)
}

const STAMP: &str = "exported";

/// Whether two side files differ in nothing but the time of their export.
pub fn same_but_time(one: &[u8], other: &[u8]) -> bool {
    fn rest(text: &[u8]) -> impl Iterator<Item = &[u8]> {
        let lines = text.split(|&byte| byte == b'\n');
        lines.filter(|line| !line.starts_with(STAMP.as_bytes()))
    }
    rest(one).eq(rest(other))
}

pub fn write(side: &Side) -> String {
    let mut out = String::from(
        "# Synordel export: names, kinds, tags, relations and times of the files\n\
         # beside this one. Importing them again reads it.\n",
    );
    let _ = writeln!(out, "version = {VERSION}");
    line(&mut out, STAMP, &time(side.exported));
    for entry in &side.entries {
        out.push_str("\n[[object]]\n");
        line(&mut out, "file", &entry.file);
        line(&mut out, "name", &entry.name);
        line(&mut out, "kind", &entry.kind);
        let _ = writeln!(out, "size = {}", entry.size);
        line(&mut out, "created", &time(entry.created));
        line(&mut out, "modified", &time(entry.modified));
        out.push_str("tags = [");
        for (index, tag) in entry.tags.iter().enumerate() {
            if index > 0 {
                out.push_str(", ");
            }
            quoted(&mut out, tag);
        }
        out.push_str("]\n");
        line(&mut out, "id", &hex(entry.id));
        if !entry.properties.is_empty() {
            out.push_str("[object.properties]\n");
            for (name, value) in &entry.properties {
                quoted(&mut out, name);
                out.push_str(" = ");
                quoted(&mut out, value);
                out.push('\n');
            }
        }
    }
    for link in &side.links {
        out.push_str("\n[[relation]]\n");
        line(&mut out, "kind", &link.kind);
        line(&mut out, "from_name", &link.from_name);
        line(&mut out, "to_name", &link.to_name);
        let _ = writeln!(out, "confidence = {}", link.confidence);
        line(&mut out, "from", &hex(link.from));
        line(&mut out, "to", &hex(link.to));
    }
    out
}

// ---- reading ----------------------------------------------------------------

enum Value {
    Text(String),
    Number(i64),
    List(Vec<String>),
}

/// A string at the start of `text` and what follows it.
fn string(text: &str) -> Option<(String, &str)> {
    let mut chars = text.strip_prefix('"')?.char_indices();
    let mut out = String::new();
    while let Some((at, c)) = chars.next() {
        match c {
            '"' => return Some((out, &text[at + 2..])),
            '\\' => out.push(match chars.next()?.1 {
                '"' => '"',
                '\\' => '\\',
                'n' => '\n',
                't' => '\t',
                'r' => '\r',
                'u' => {
                    let mut code = 0;
                    for _ in 0..4 {
                        code = code * 16 + chars.next()?.1.to_digit(16)?;
                    }
                    char::from_u32(code)?
                }
                _ => return None,
            }),
            c => out.push(c),
        }
        if out.len() > MOST_TEXT * 4 {
            return None;
        }
    }
    None
}

fn value(text: &str) -> Option<Value> {
    if let Some(mut rest) = text.strip_prefix('[') {
        let mut all = Vec::new();
        loop {
            rest = rest.trim_start();
            if rest == "]" {
                return Some(Value::List(all));
            }
            let (one, after) = string(rest)?;
            all.push(one);
            if all.len() > MOST_TAGS {
                return None;
            }
            rest = after.trim_start();
            rest = rest.strip_prefix(',').unwrap_or(rest);
        }
    }
    if text.starts_with('"') {
        let (value, rest) = string(text)?;
        return rest.is_empty().then_some(Value::Text(value));
    }
    text.parse().ok().map(Value::Number)
}

/// Kinds that are objects of the user.
pub fn is_user_kind(kind: &str) -> bool {
    let plain = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+-._".contains(&b))
    };
    let own = ["system/", "console/"];
    let container = kind == "system/collection" || kind == "system/context";
    kind.len() <= 96
        && matches!(kind.split_once('/'), Some((group, name)) if plain(group) && plain(name))
        && (container || !own.iter().any(|prefix| kind.starts_with(prefix)))
}

fn id(text: &str) -> Option<ObjectId> {
    if text.len() != 32 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut bytes = [0; 16];
    for (index, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16).ok()?;
    }
    Some(ObjectId { bytes })
}

#[derive(Clone, Copy, PartialEq)]
enum Table {
    Top,
    Object,
    Properties,
    Relation,
}

/// `None`: not a side file of this system.
pub fn read(text: &str) -> Option<Side> {
    let mut side = Side::default();
    let mut table = Table::Top;
    let mut version = None;
    for raw in text.lines() {
        let raw = raw.trim();
        if raw.is_empty() || raw.starts_with('#') {
            continue;
        }
        match raw {
            "[[object]]" => {
                side.entries.push(Entry::default());
                table = Table::Object;
            }
            "[object.properties]" if table == Table::Object => table = Table::Properties,
            "[[relation]]" => {
                side.links.push(Link {
                    confidence: 100,
                    ..Link::default()
                });
                table = Table::Relation;
            }
            _ => {
                let (key, rest) = match raw.starts_with('"') {
                    true => string(raw)?,
                    false => {
                        let at = raw.find(['=', ' '])?;
                        (String::from(&raw[..at]), &raw[at..])
                    }
                };
                let rest = rest.trim_start().strip_prefix('=')?.trim();
                let value = value(rest)?;
                set(&mut side, table, &mut version, &key, value)?;
            }
        }
        if side.entries.len() > MOST_ENTRIES || side.links.len() > MOST_LINKS {
            return None;
        }
    }
    let good = |entry: &Entry| {
        !entry.file.is_empty()
            && !entry.name.trim().is_empty()
            && entry.name.len() <= MOST_TEXT
            && !entry.name.contains(char::is_control)
            && is_user_kind(&entry.kind)
    };
    let kind = |link: &Link| {
        !link.kind.is_empty()
            && link.kind.len() <= 64
            && link
                .kind
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b == b'-' || b == b'_')
    };
    (version == Some(VERSION) && side.entries.iter().all(good) && side.links.iter().all(kind))
        .then_some(side)
}

fn set(
    side: &mut Side,
    table: Table,
    version: &mut Option<i64>,
    key: &str,
    value: Value,
) -> Option<()> {
    let text = |value: Value| match value {
        Value::Text(text) => Some(text),
        _ => None,
    };
    let number = |value: Value| match value {
        Value::Number(number) => u64::try_from(number).ok(),
        _ => None,
    };
    match table {
        Table::Top => {
            if key == "version" {
                *version = number(value).and_then(|n| i64::try_from(n).ok());
            } else if key == STAMP {
                side.exported = read_time(&text(value)?)?;
            }
        }
        Table::Object => {
            let entry = side.entries.last_mut()?;
            match key {
                "id" => entry.id = id(&text(value)?)?,
                "file" => entry.file = text(value)?,
                "name" => entry.name = text(value)?,
                "kind" => entry.kind = text(value)?,
                "size" => entry.size = number(value)?,
                "created" => entry.created = read_time(&text(value)?)?,
                "modified" => entry.modified = read_time(&text(value)?)?,
                "tags" => match value {
                    Value::List(tags) if tags.iter().all(|tag| tag.len() <= MOST_TEXT) => {
                        entry.tags = tags;
                    }
                    _ => return None,
                },
                // Of a later version.
                _ => {}
            }
        }
        Table::Properties => {
            let entry = side.entries.last_mut()?;
            let value = text(value)?;
            let fits = key.len() <= MOST_TEXT && entry.properties.len() < MOST_TAGS;
            (fits && value.len() <= MOST_TEXT).then_some(())?;
            entry.properties.push((key.into(), value));
        }
        Table::Relation => {
            let link = side.links.last_mut()?;
            match key {
                "kind" => link.kind = text(value)?,
                "from" => link.from = id(&text(value)?)?,
                "to" => link.to = id(&text(value)?)?,
                "from_name" => link.from_name = text(value)?,
                "to_name" => link.to_name = text(value)?,
                "confidence" => link.confidence = u32::try_from(number(value)?.min(100)).ok()?,
                _ => {}
            }
        }
    }
    Some(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Side {
        let id = |n| ObjectId { bytes: [n; 16] };
        Side {
            exported: 1_798_200_000_000_000_007,
            entries: Vec::from([Entry {
                id: id(0xab),
                file: "Grüße \"1\".md".into(),
                name: "Grüße \"1\" \\ 2".into(),
                kind: "text/note".into(),
                size: 12,
                created: 0,
                modified: 1_798_200_000_123_456_789,
                tags: Vec::from(["a, b".into(), "]".into()]),
                properties: Vec::from([("Ort = hier".into(), "Köln\nBonn\t\u{1}".into())]),
            }]),
            links: Vec::from([Link {
                from: id(1),
                to: id(0xab),
                kind: "contains".into(),
                confidence: 90,
                from_name: "Urlaub".into(),
                to_name: "Grüße".into(),
            }]),
        }
    }

    #[test]
    fn what_is_written_is_read() {
        let side = sample();
        let text = write(&side);
        assert!(text.contains("modified = \"2026-12-25T"), "{text}");
        assert_eq!(read(&text), Some(side.clone()));
        let later = write(&Side {
            exported: side.exported + 1,
            ..side.clone()
        });
        assert!(same_but_time(text.as_bytes(), later.as_bytes()));
        let other = text.replace("size = 12", "size = 13");
        assert!(!same_but_time(other.as_bytes(), later.as_bytes()));
    }

    #[test]
    fn times() {
        assert_eq!(time(0), "1970-01-01T00:00:00.000000000Z");
        assert_eq!(time(-1), "1969-12-31T23:59:59.999999999Z");
        for nanos in [0, -1, 951_827_696_000_000_005, i64::MAX, i64::MIN + SECOND] {
            assert_eq!(read_time(&time(nanos)), Some(nanos));
        }
        for wrong in [
            "",
            "2026-02-30T00:00:00.000000000Z",
            "2026-01-01T24:00:00.000000000Z",
            "9999-01-01T00:00:00.000000000Z",
            "2026-01-01 00:00:00.000000000Z",
        ] {
            assert_eq!(read_time(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn what_does_not_fit_is_refused_as_a_whole() {
        let good = write(&sample());
        for (from, to) in [
            ("version = 1", "version = 2"),
            ("text/note", "system/settings"),
            ("text/note", "console/history"),
            ("text/note", "nonsense"),
            ("size = 12", "size = -1"),
            ("\"contains\"", "\"CON TAINS\""),
            ("[[object]]", "[[object]]\nbroken"),
            ("[[object]]", "[[object]]\nname = \"open"),
        ] {
            assert_eq!(read(&good.replacen(from, to, 1)), None, "{to}");
        }
        assert_eq!(read("title = \"something else\""), None);
        for text in ["[", "\"", "a = [", "a = \"\\u12", "= 1", "a ="] {
            assert_eq!(read(text), None, "{text}");
        }
    }
}
