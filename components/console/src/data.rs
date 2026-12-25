//! What flows between the commands of a chain: typed values and tables of
//! them, never text that somebody has to read again.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use synordel_appkit::contracts::actions::ActionDescriptor;
use synordel_appkit::contracts::common::{Value, ValueType};
use synordel_appkit::contracts::components::components::State;
use synordel_appkit::contracts::storage::ObjectInfo;
use synordel_appkit::values::{kind_matches, object_id, parse, parse_time, show};
use synordel_appkit::{MAIN, branch_name, kind_name, relation_name, state_name};
use synordel_i18n::Locale;

/// How a value is written for people. The value itself stays what it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Format {
    #[default]
    Plain,
    /// Bytes on a disk.
    Size,
    /// Bytes in memory.
    Memory,
    /// Nanoseconds.
    Duration,
    /// Kind of an object, such as `text/note`.
    Kind,
    /// State of a component by its English name in small letters.
    State,
    /// Kind of a relation, with `INCOMING` in front if it leads here.
    Relation,
    /// Branch of a history.
    Branch,
}

/// Mark of relations that lead to the object they were asked for.
pub const INCOMING: &str = "<";

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    /// Name in commands.
    pub name: &'static str,
    /// Heading in the user's language.
    pub label: String,
    pub kind: ValueType,
    pub format: Format,
    /// Logical width; 0 shares what is left.
    pub width: i32,
    /// Part of the picture without being asked for with `select`.
    pub shown: bool,
}

impl Column {
    pub fn is_number(&self) -> bool {
        matches!(self.kind, ValueType::Int | ValueType::Float)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub cells: Vec<Value>,
    /// The object the row stands for: this is what an action gets.
    pub object: Option<Rc<ObjectInfo>>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Table {
    pub columns: Rc<Vec<Column>>,
    pub rows: Rc<Vec<Row>>,
}

/// One value with a name, as in `status`.
#[derive(Clone, Debug, PartialEq)]
pub struct Fact {
    pub name: &'static str,
    pub label: String,
    pub value: Value,
    pub format: Format,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Data {
    #[default]
    Nothing,
    Value(Value),
    /// A longer text, such as the content of a note.
    Text(String),
    Table(Table),
    Facts(Rc<Vec<Fact>>),
    /// Explanation of one command.
    Help(Rc<ActionDescriptor>),
}

pub fn state_word(state: State) -> &'static str {
    match state {
        State::Stopped => "stopped",
        State::Starting => "starting",
        State::Running => "running",
        State::Restarting => "restarting",
        State::Failed => "failed",
    }
}

pub fn state_of(word: &str) -> Option<State> {
    let mut states = State::ALL.iter().copied();
    states.find(|state| state_word(*state) == word)
}

/// Writes a value the way its column wants it.
pub fn write(value: &Value, format: Format, locale: Locale, now: i64) -> String {
    match (format, value) {
        (_, Value::None) => String::new(),
        (Format::Size, Value::Int(bytes)) => locale.size((*bytes).max(0) as u64),
        (Format::Memory, Value::Int(bytes)) => locale.memory((*bytes).max(0) as u64),
        (Format::Duration, Value::Int(time)) => locale.duration((*time).max(0) as u64),
        (Format::Kind, Value::Text(kind)) => kind_name(kind, locale).into(),
        (Format::State, Value::Text(word)) => {
            state_of(word).map_or(word.clone(), |state| state_name(state, locale).into())
        }
        (Format::Relation, Value::Text(kind)) => match kind.strip_prefix(INCOMING) {
            Some(kind) => relation_name(kind, false, locale),
            None => relation_name(kind, true, locale),
        },
        (Format::Branch, Value::Text(name)) => branch_name(name, locale),
        (_, Value::Time(time)) => locale.relative(*time, now),
        (_, value) => show(value, locale),
    }
}

/// Order of two values. Nothing comes last, different types keep a fixed
/// order, texts ignore capital letters.
pub fn compare(a: &Value, b: &Value) -> Ordering {
    let number = |value: &Value| match value {
        Value::Int(value) => Some(*value as f64),
        Value::Float(value) => Some(*value),
        _ => None,
    };
    match (a, b) {
        (Value::None, Value::None) => Ordering::Equal,
        (Value::None, _) => Ordering::Greater,
        (_, Value::None) => Ordering::Less,
        (Value::Int(a), Value::Int(b)) => a.cmp(b),
        (Value::Time(a), Value::Time(b)) => a.cmp(b),
        (Value::Bool(a), Value::Bool(b)) => a.cmp(b),
        (Value::Text(a), Value::Text(b)) => a
            .to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b)),
        (Value::Object(a), Value::Object(b)) => a.bytes.cmp(&b.bytes),
        (Value::List(a), Value::List(b)) => {
            let pairs = a.iter().zip(b).map(|(a, b)| compare(a, b));
            let differs = pairs.into_iter().find(|order| order.is_ne());
            differs.unwrap_or_else(|| a.len().cmp(&b.len()))
        }
        _ => match (number(a), number(b)) {
            (Some(a), Some(b)) => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
            _ => {
                let rank = |value| synordel_appkit::values::type_of(value) as u32;
                rank(a).cmp(&rank(b))
            }
        },
    }
}

/// Comparison in `where`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operator {
    Is,
    IsNot,
    Less,
    More,
    AtMost,
    AtLeast,
    Contains,
}

pub const OPERATORS: [(&str, Operator); 7] = [
    ("=", Operator::Is),
    ("!=", Operator::IsNot),
    ("<", Operator::Less),
    (">", Operator::More),
    ("<=", Operator::AtMost),
    (">=", Operator::AtLeast),
    ("~", Operator::Contains),
];

impl Operator {
    pub fn parse(text: &str) -> Option<Operator> {
        let text = if text == "==" { "=" } else { text };
        let found = OPERATORS.iter().find(|(name, _)| *name == text);
        found.map(|(_, operator)| *operator)
    }

    /// Whether `value` compares like this with `wanted`.
    pub fn holds(self, value: &Value, wanted: &Value, format: Format) -> bool {
        if let Value::List(items) = value
            && !matches!(wanted, Value::List(_))
        {
            // One of several, such as a tag.
            return match self {
                Operator::IsNot => items.iter().all(|item| self.holds(item, wanted, format)),
                _ => items.iter().any(|item| self.holds(item, wanted, format)),
            };
        }
        let same = || match (format, value, wanted) {
            (Format::Kind, Value::Text(kind), Value::Text(pattern)) => kind_matches(pattern, kind),
            (_, Value::Text(a), Value::Text(b)) => a.to_lowercase() == b.to_lowercase(),
            _ => compare(value, wanted).is_eq(),
        };
        match self {
            Operator::Is => same(),
            Operator::IsNot => !same(),
            Operator::Contains => match (value, wanted) {
                (Value::Text(text), Value::Text(part)) => {
                    text.to_lowercase().contains(&part.to_lowercase())
                }
                _ => same(),
            },
            // What is not there is neither more nor less.
            _ if *value == Value::None => false,
            Operator::Less => compare(value, wanted).is_lt(),
            Operator::More => compare(value, wanted).is_gt(),
            Operator::AtMost => compare(value, wanted).is_le(),
            Operator::AtLeast => compare(value, wanted).is_ge(),
        }
    }
}

/// `1500`, `1,5 MB`, `64k`: an amount of bytes. `step` is 1000 or 1024.
fn parse_size(text: &str, step: f64) -> Option<i64> {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && !matches!(c, '.' | ','))
        .unwrap_or(text.len());
    let number: f64 = text[..end].replace(',', ".").parse().ok()?;
    let unit = text[end..].trim().to_lowercase();
    let power = match unit.trim_end_matches('b').trim_end_matches('i') {
        "" => 0,
        "k" => 1,
        "m" => 2,
        "g" => 3,
        "t" => 4,
        _ => return None,
    };
    let bytes = (0..power).fold(number, |bytes, _| bytes * step);
    (bytes < 9e18).then_some(bytes as i64)
}

/// `90s`, `15min`, `3h`, `7d`: nanoseconds.
fn parse_duration(text: &str) -> Option<i64> {
    let end = text.find(|c: char| !c.is_ascii_digit())?;
    let number: i64 = text[..end].parse().ok()?;
    let seconds = match text[end..].trim() {
        "ms" => return number.checked_mul(1_000_000),
        "s" => 1,
        "min" | "m" => 60,
        "h" => 3600,
        "d" | "t" => 86_400,
        "w" => 7 * 86_400,
        _ => return None,
    };
    number.checked_mul(seconds)?.checked_mul(1_000_000_000)
}

/// Reads what the user compares a column with.
pub fn read_for(text: &str, column: &Column, now: i64, locale: Locale) -> Option<Value> {
    let text = text.trim();
    match (column.format, column.kind) {
        (Format::Size, _) => parse_size(text, 1000.0).map(Value::Int),
        (Format::Memory, _) => parse_size(text, 1024.0).map(Value::Int),
        (Format::Duration, _) => parse_duration(text).map(Value::Int),
        (Format::Kind, _) => Some(Value::Text(kind_pattern(text, locale))),
        (Format::State, _) => {
            let word = text.to_lowercase();
            let state = State::ALL.iter().copied().find(|state| {
                state_word(*state) == word || state_name(*state, locale).to_lowercase() == word
            });
            state.map(|state| Value::Text(state_word(state).into()))
        }
        (Format::Relation, _) => {
            let word = text.to_lowercase();
            let mut kinds = RELATIONS.iter().flat_map(|kind| {
                [
                    (String::from(*kind), true),
                    (alloc::format!("{INCOMING}{kind}"), false),
                ]
            });
            let known = kinds.find(|(value, outward)| {
                let name = relation_name(value.trim_start_matches(INCOMING), *outward, locale);
                name.to_lowercase() == word
            });
            Some(Value::Text(known.map_or(text.into(), |(value, _)| value)))
        }
        (Format::Branch, _) if text.eq_ignore_ascii_case(&branch_name(MAIN, locale)) => {
            Some(Value::Text(MAIN.into()))
        }
        // `7d` is the moment seven days ago.
        (_, ValueType::Time) => parse_time(text, now, locale)
            .or_else(|| now.checked_sub(parse_duration(text)?))
            .map(Value::Time),
        // Lists are compared by one of their values.
        (_, ValueType::List | ValueType::Text) => Some(Value::Text(text.into())),
        (_, kind) => parse(text, kind, now, locale),
    }
}

/// Relations with a name for people.
const RELATIONS: [&str; 5] = ["contains", "derived-from", "about", "related", "mentions"];

/// Kinds have a name for people; both are understood.
const KINDS: [&str; 6] = [
    "text/note",
    "system/collection",
    "system/context",
    "image/*",
    "audio/*",
    "text/*",
];

pub fn kinds(locale: Locale) -> impl Iterator<Item = (&'static str, &'static str)> {
    KINDS
        .into_iter()
        .map(move |kind| (kind, kind_name(kind, locale)))
}

/// `notiz` stands for `text/note`; anything else stays as it is.
pub fn kind_pattern(text: &str, locale: Locale) -> String {
    let word = text.to_lowercase();
    let mut names = kinds(locale);
    let found = names.find(|(_, name)| {
        let name = name.to_lowercase();
        // `notizen` and `notes` as well.
        name == word || (word.len() <= name.len() + 2 && word.starts_with(&name))
    });
    found.map_or(text.into(), |(kind, _)| kind.into())
}

impl Table {
    pub fn new(columns: Vec<Column>, rows: Vec<Row>) -> Table {
        Table {
            columns: Rc::new(columns),
            rows: Rc::new(rows),
        }
    }

    /// A column by its name or its heading.
    pub fn column(&self, name: &str) -> Option<usize> {
        let wanted = name.to_lowercase();
        let mut columns = self.columns.iter();
        columns.position(|column| column.name == wanted || column.label.to_lowercase() == wanted)
    }

    pub fn with_rows(&self, rows: Vec<Row>) -> Table {
        Table {
            columns: self.columns.clone(),
            rows: Rc::new(rows),
        }
    }

    pub fn sorted(&self, column: usize, ascending: bool) -> Table {
        let mut rows: Vec<Row> = self.rows.to_vec();
        rows.sort_by(|a, b| {
            let (a, b) = (&a.cells[column], &b.cells[column]);
            let order = compare(a, b);
            // Rows without a value stay at the end in both directions.
            if ascending || *a == Value::None || *b == Value::None {
                order
            } else {
                order.reverse()
            }
        });
        self.with_rows(rows)
    }

    /// Only these columns, in this order, all visible.
    pub fn select(&self, columns: &[usize]) -> Table {
        let chosen = columns.iter().map(|&index| Column {
            shown: true,
            ..self.columns[index].clone()
        });
        let rows = self.rows.iter().map(|row| Row {
            cells: columns
                .iter()
                .map(|&index| row.cells[index].clone())
                .collect(),
            object: row.object.clone(),
        });
        Table::new(chosen.collect(), rows.collect())
    }

    pub fn objects(&self) -> impl Iterator<Item = &Rc<ObjectInfo>> {
        self.rows.iter().filter_map(|row| row.object.as_ref())
    }

    /// Visible columns with tabs between them, for other programs.
    pub fn to_text(&self, rows: impl Iterator<Item = usize>, locale: Locale, now: i64) -> String {
        let shown = || {
            self.columns
                .iter()
                .enumerate()
                .filter(|(_, column)| column.shown)
        };
        let mut lines: Vec<String> = Vec::new();
        lines.push(join(shown().map(|(_, column)| column.label.clone())));
        for row in rows.filter_map(|index| self.rows.get(index)) {
            let cells =
                shown().map(|(index, column)| write(&row.cells[index], column.format, locale, now));
            lines.push(join(cells));
        }
        lines.join("\n")
    }
}

fn join(cells: impl Iterator<Item = String>) -> String {
    // A cell must not look like two.
    let cells: Vec<String> = cells.map(|cell| cell.replace(['\t', '\n'], " ")).collect();
    cells.join("\t")
}

impl Data {
    /// Number of things in it.
    pub fn count(&self) -> usize {
        match self {
            Data::Nothing => 0,
            Data::Table(table) => table.rows.len(),
            Data::Facts(facts) => facts.len(),
            Data::Value(Value::List(values)) => values.len(),
            Data::Value(_) | Data::Text(_) | Data::Help(_) => 1,
        }
    }

    /// Everything as text, for the clipboard.
    pub fn to_text(&self, locale: Locale, now: i64) -> String {
        match self {
            Data::Nothing => String::new(),
            Data::Value(value) => show(value, locale),
            Data::Text(text) => text.clone(),
            Data::Table(table) => table.to_text(0..table.rows.len(), locale, now),
            Data::Facts(facts) => {
                let line = |fact: &Fact| {
                    format!(
                        "{}\t{}",
                        fact.label,
                        write(&fact.value, fact.format, locale, now)
                    )
                };
                facts.iter().map(line).collect::<Vec<_>>().join("\n")
            }
            Data::Help(help) => format!("{}\n{}", help.id, help.description),
        }
    }

    /// One value for a parameter that takes any type.
    pub fn to_value(&self) -> Value {
        match self {
            Data::Value(value) => value.clone(),
            Data::Text(text) => Value::Text(text.clone()),
            Data::Table(table) => {
                let value = |row: &Row| match &row.object {
                    Some(object) => Value::Object(object.id),
                    None => row.cells.first().cloned().unwrap_or_default(),
                };
                let mut values: Vec<Value> = table.rows.iter().map(value).collect();
                match values.len() {
                    1 => values.remove(0),
                    _ => Value::List(values),
                }
            }
            Data::Facts(facts) => {
                Value::List(facts.iter().map(|fact| fact.value.clone()).collect())
            }
            Data::Nothing | Data::Help(_) => Value::None,
        }
    }
}

/// Cells of an object in the order of [`object_columns`].
pub fn object_row(object: Rc<ObjectInfo>) -> Row {
    let tags = object.properties.iter().find(|p| p.name == TAGS);
    let tags = tags.map_or(Value::None, |property| match &property.value {
        Value::Text(tag) => Value::List(Vec::from([Value::Text(tag.clone())])),
        value => value.clone(),
    });
    let cells = Vec::from([
        Value::Text(object.name.clone()),
        Value::Text(object.kind.clone()),
        Value::Time(object.modified),
        Value::Int(object.size as i64),
        Value::Int(object.versions.into()),
        tags,
        Value::Time(object.created),
        Value::Text(object.branch.clone()),
        Value::Bool(object.recovery),
        Value::Text(object_id(&object.id)),
    ]);
    Row {
        cells,
        object: Some(object),
    }
}

/// Property with the tags of an object.
pub const TAGS: &str = "tags";

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_i18n::{Language, Zone};

    const DE: Locale = Locale::new(Language::German).zone(Zone::CentralEurope);
    const NOW: i64 = 1_798_012_920_000_000_000;

    fn text(text: &str) -> Value {
        Value::Text(text.into())
    }

    fn column(kind: ValueType, format: Format) -> Column {
        Column {
            name: "x",
            label: "X".into(),
            kind,
            format,
            width: 0,
            shown: true,
        }
    }

    #[test]
    fn relations_and_branches_have_names() {
        let relation = |kind| write(&text(kind), Format::Relation, DE, NOW);
        assert_eq!(relation("derived-from"), "entstanden aus");
        assert_eq!(relation("<contains"), "liegt in");
        assert_eq!(relation("cites"), "cites");
        assert_eq!(write(&text("main"), Format::Branch, DE, NOW), "Hauptzweig");
    }

    #[test]
    fn order_of_values() {
        assert!(compare(&text("apfel"), &text("Birne")).is_lt());
        assert!(compare(&Value::Int(2), &Value::Float(2.5)).is_lt());
        assert!(compare(&Value::None, &Value::Int(i64::MAX)).is_gt());
        let list = |items: &[&str]| Value::List(items.iter().map(|item| text(item)).collect());
        assert!(compare(&list(&["a"]), &list(&["a", "b"])).is_lt());
    }

    #[test]
    fn values_of_comparisons() {
        let read = |word, kind, format| read_for(word, &column(kind, format), NOW, DE);
        let size = |word| read(word, ValueType::Int, Format::Size);
        assert_eq!(size("1,5 MB"), Some(Value::Int(1_500_000)));
        assert_eq!(size("2kB"), Some(Value::Int(2000)));
        assert_eq!(size("7"), Some(Value::Int(7)));
        assert_eq!(size("viel"), None);
        assert_eq!(size("1 parsec"), None);
        let memory = read("64 MiB", ValueType::Int, Format::Memory);
        assert_eq!(memory, Some(Value::Int(64 << 20)));
        let week = read("7d", ValueType::Time, Format::Plain);
        assert_eq!(week, Some(Value::Time(NOW - 7 * 86_400_000_000_000)));
        assert_eq!(
            read("Notizen", ValueType::Text, Format::Kind),
            Some(text("text/note"))
        );
        let relation = |word| read(word, ValueType::Text, Format::Relation);
        assert_eq!(relation("Enthält"), Some(text("contains")));
        assert_eq!(relation("daraus entstanden"), Some(text("<derived-from")));
        assert_eq!(relation("about"), Some(text("about")));
        let branch = |word| read(word, ValueType::Text, Format::Branch);
        assert_eq!(branch("hauptzweig"), Some(text("main")));
        assert_eq!(branch("Südseite"), Some(text("Südseite")));
        assert_eq!(
            read("video/mp4", ValueType::Text, Format::Kind),
            Some(text("video/mp4"))
        );
        assert_eq!(
            read("Läuft", ValueType::Text, Format::State),
            Some(text("running"))
        );
        assert_eq!(read("schläft", ValueType::Text, Format::State), None);
        // Neither overflow nor strange letters end the console.
        for word in [
            "99999999999999999999d",
            "9999999999999999 TB",
            "ä",
            "",
            "1ä",
        ] {
            let _ = (size(word), read(word, ValueType::Time, Format::Plain));
        }
    }

    #[test]
    fn operators() {
        let tags = Value::List(Vec::from([text("Reise"), text("wichtig")]));
        assert!(Operator::Is.holds(&tags, &text("reise"), Format::Plain));
        assert!(!Operator::IsNot.holds(&tags, &text("reise"), Format::Plain));
        assert!(Operator::Contains.holds(&text("Lissabon 2026"), &text("lissa"), Format::Plain));
        assert!(Operator::Is.holds(&text("image/png"), &text("image/*"), Format::Kind));
        assert!(!Operator::Less.holds(&Value::None, &Value::Int(5), Format::Plain));
        assert!(Operator::AtLeast.holds(&Value::Int(5), &Value::Int(5), Format::Plain));
        assert_eq!(Operator::parse("=="), Some(Operator::Is));
        assert_eq!(Operator::parse("=>"), None);
    }

    #[test]
    fn tables() {
        let row = |name: &str, size: Value| Row {
            cells: Vec::from([text(name), size]),
            object: None,
        };
        let mut size = column(ValueType::Int, Format::Size);
        size.name = "size";
        size.label = "Größe".into();
        let table = Table::new(
            Vec::from([column(ValueType::Text, Format::Plain), size]),
            Vec::from([
                row("b", Value::Int(2000)),
                row("a\tc", Value::None),
                row("c", Value::Int(1)),
            ]),
        );
        assert_eq!(table.column("GRÖSSE"), None);
        assert_eq!(table.column("größe"), Some(1));
        let names = |table: &Table| -> Vec<String> {
            table
                .rows
                .iter()
                .map(|row| show(&row.cells[0], DE))
                .collect()
        };
        assert_eq!(names(&table.sorted(1, true)), ["c", "b", "a\tc"]);
        assert_eq!(names(&table.sorted(1, false)), ["b", "c", "a\tc"]);
        let copied = table.to_text(0..2, DE, NOW).replace('\u{a0}', " ");
        assert_eq!(copied, "X\tGröße\nb\t2,0 kB\na c\t");
        assert_eq!(table.select(&[1]).columns.len(), 1);
    }
}
