//! Sentences about calls: `Rename {object} to {name}` with real names.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use synordel_contracts::actions::{ActionDescriptor, Effect, Parameter};
use synordel_contracts::common::{ObjectId, Property, Value};
use synordel_i18n::Locale;

use crate::Texts;

/// Longest text that is shown as a whole.
const SHOWN: usize = 60;
/// Values of a list that a sentence names; the user has to know everything that
/// cannot be brought back, as far as it can be read.
const FEW: usize = 2;
const MANY: usize = 20;

/// Names of objects, without quotation marks.
pub trait Names {
    fn name(&self, id: ObjectId) -> Option<String>;

    /// What tells the object from others with the same name.
    fn remark(&self, _: ObjectId) -> Option<String> {
        None
    }

    /// Values of a list a sentence names before it counts them.
    fn most(&self) -> usize {
        FEW
    }

    /// Says more about a longer list than the first names would.
    fn group(&self, _: &[Value]) -> Option<String> {
        None
    }
}

impl<F: Fn(ObjectId) -> Option<String>> Names for F {
    fn name(&self, id: ObjectId) -> Option<String> {
        self(id)
    }
}

/// `„Einkauf“`, one line, cut if it is long.
pub fn quote(text: &str, locale: Locale) -> String {
    let mut line = String::new();
    let mut rest = text.split_whitespace();
    for word in rest.by_ref() {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if line.chars().count() > SHOWN {
            line = line.chars().take(SHOWN - 1).collect();
            line.push('…');
            break;
        }
    }
    Texts::new(locale).list_quoted(&line)
}

/// `A`, `A und B`, `A und 3 weitere`.
pub fn join(names: &[String], locale: Locale) -> String {
    join_most(names, FEW, locale)
}

/// Names all if they are not more than `most`.
fn join_most(names: &[String], most: usize, locale: Locale) -> String {
    let texts = Texts::new(locale);
    match names {
        [] => texts.list_objects(0),
        [one] => one.clone(),
        [first @ .., last] if names.len() <= most => texts.list_two(first.join(", "), last),
        names => {
            let (first, rest) = names.split_at(most - 1);
            let count = locale.number(rest.len() as i64);
            texts.list_more(first.join(", "), &count)
        }
    }
}

/// A value for a sentence. Texts and names are quoted, chosen values appear
/// with their label.
pub fn plain_value(
    parameter: &Parameter,
    value: &Value,
    names: &impl Names,
    locale: Locale,
    now: i64,
) -> String {
    value_text(parameter, value, names, FEW, (locale, now))
}

fn value_text(
    parameter: &Parameter,
    value: &Value,
    names: &impl Names,
    most: usize,
    (locale, now): (Locale, i64),
) -> String {
    let texts = Texts::new(locale);
    if let Some(choice) = parameter.choices.iter().find(|c| c.value == *value) {
        return choice.label.clone();
    }
    match value {
        Value::None => String::new(),
        Value::Bool(true) => texts.list_on().into(),
        Value::Bool(false) => texts.list_off().into(),
        Value::Int(number) => locale.number(*number),
        Value::Float(number) => {
            let mut text = locale.decimal(*number, 3);
            while text.ends_with('0') {
                text.pop();
            }
            text.trim_end_matches([',', '.']).into()
        }
        Value::Text(text) => quote(text, locale),
        Value::Time(time) => moment(*time, now, locale),
        Value::Object(id) => match names.name(*id) {
            Some(name) => match names.remark(*id) {
                Some(remark) => alloc::format!("{} ({remark})", quote(&name, locale)),
                None => quote(&name, locale),
            },
            None => texts.list_objects(1),
        },
        Value::Bytes(bytes) => {
            let mut text = String::new();
            for byte in bytes.iter().take(4) {
                let _ = write!(text, "{byte:02x}");
            }
            text
        }
        Value::List(items) => {
            if items.len() > most
                && let Some(group) = names.group(items)
            {
                return group;
            }
            let all: Vec<String> = items
                .iter()
                .map(|item| match item {
                    // Lists are flat here; deeper ones say how long they are.
                    Value::List(inner) => locale.number(inner.len() as i64),
                    item => value_text(parameter, item, names, most, (locale, now)),
                })
                .collect();
            join_most(&all, most, locale)
        }
    }
}

/// A day is a day, everything else has a time.
fn moment(time: i64, now: i64, locale: Locale) -> String {
    let texts = Texts::new(locale);
    let at = locale.local(time);
    if (at.hour, at.minute, at.second) != (0, 0, 0) {
        return locale.date_time(time);
    }
    const DAY: i64 = 86_400_000_000_000;
    let day = locale.date_short(time);
    if day == locale.date_short(now) {
        texts.list_today().into()
    } else if day == locale.date_short(now.saturating_sub(DAY)) {
        texts.list_yesterday().into()
    } else {
        day
    }
}

/// Fills `sentence` of a descriptor. `[… {a} …]` is left out when `a` has no
/// value; `[… {a}|other]` has a replacement. An empty sentence becomes the
/// label.
pub fn fill(
    descriptor: &ActionDescriptor,
    arguments: &[Property],
    names: &impl Names,
    locale: Locale,
    now: i64,
) -> String {
    if descriptor.sentence.is_empty() {
        return descriptor.label.clone();
    }
    let most = match descriptor.effect {
        Effect::Irreversible => MANY.max(names.most()),
        _ => names.most(),
    };
    let value = |name: &str| {
        let parameter = descriptor.parameters.iter().find(|p| p.name == name)?;
        let argument = arguments.iter().find(|a| a.name == name)?;
        (argument.value != Value::None)
            .then(|| value_text(parameter, &argument.value, names, most, (locale, now)))
    };
    let mut out = String::new();
    let mut rest = descriptor.sentence.as_str();
    while let Some(open) = rest.find('[') {
        let (before, after) = rest.split_at(open);
        out.push_str(&part(before, &value).0);
        let end = after.find(']').unwrap_or(after.len());
        for alternative in after[1..end].split('|') {
            let (text, complete) = part(alternative, &value);
            if complete {
                out.push_str(&text);
                break;
            }
        }
        rest = after.get(end + 1..).unwrap_or("");
    }
    out.push_str(&part(rest, &value).0);
    let mut chars = out.trim().chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => descriptor.label.clone(),
    }
}

/// Fills in one part; false if a value is missing.
fn part(text: &str, value: &impl Fn(&str) -> Option<String>) -> (String, bool) {
    let mut out = String::new();
    let mut complete = true;
    let mut rest = text;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let end = after.find('}').unwrap_or(after.len());
        match value(&after[..end]) {
            Some(text) => out.push_str(&text),
            None => {
                out.push('…');
                complete = false;
            }
        }
        rest = after.get(end + 1..).unwrap_or("");
    }
    out.push_str(rest);
    (out, complete)
}
