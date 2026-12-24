//! Dynamically typed values as the user reads and writes them.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use synordel_contracts::common::{ObjectId, Value, ValueType};
use synordel_i18n::{DateTime, Locale};

use crate::texts::Texts;

const SECOND: i64 = 1_000_000_000;

/// Whether an object of `kind` belongs to `pattern`: the kind itself, a group
/// such as `image/*`, or `*`.
pub fn kind_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(group) => kind.starts_with(group),
        None => pattern == kind,
    }
}

/// Whether one of `patterns` fits; an empty list accepts everything.
pub fn kind_accepted<S: AsRef<str>>(patterns: &[S], kind: &str) -> bool {
    patterns.is_empty() || patterns.iter().any(|p| kind_matches(p.as_ref(), kind))
}

/// Identity of an object in figures, for the console and the log.
pub fn object_id(id: &ObjectId) -> String {
    id.bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The inverse of [`object_id`].
pub fn parse_object_id(text: &str) -> Option<ObjectId> {
    let digits = text.as_bytes().as_chunks::<2>();
    if digits.0.len() != 16 || !digits.1.is_empty() {
        return None;
    }
    let mut bytes = [0; 16];
    for (byte, pair) in bytes.iter_mut().zip(digits.0) {
        let digit = |c: u8| char::from(c).to_digit(16);
        *byte = (digit(pair[0])? * 16 + digit(pair[1])?) as u8;
    }
    Some(ObjectId { bytes })
}

pub fn type_of(value: &Value) -> ValueType {
    match value {
        Value::None => ValueType::None,
        Value::Bool(_) => ValueType::Bool,
        Value::Int(_) => ValueType::Int,
        Value::Float(_) => ValueType::Float,
        Value::Text(_) => ValueType::Text,
        Value::Time(_) => ValueType::Time,
        Value::Object(_) => ValueType::Object,
        Value::Bytes(_) => ValueType::Bytes,
        Value::List(_) => ValueType::List,
    }
}

/// A value for people. Objects are shown by [`object_id`]; whoever knows their
/// names shows those.
pub fn show(value: &Value, locale: Locale) -> String {
    match value {
        Value::None => String::from("–"),
        Value::Bool(value) => {
            let t = Texts::new(locale);
            let word = if *value {
                t.value_true()
            } else {
                t.value_false()
            };
            word.to_string()
        }
        Value::Int(value) => locale.number(*value),
        Value::Float(value) => {
            // At most four digits, without zeros at the end.
            let rounded = format!("{value:.4}");
            let digits = match rounded.trim_end_matches('0').split_once('.') {
                Some((_, fraction)) => fraction.len(),
                None => 0,
            };
            locale.decimal(*value, digits)
        }
        Value::Text(text) => text.clone(),
        Value::Time(time) => locale.date_time(*time),
        Value::Object(id) => object_id(id),
        Value::Bytes(bytes) => locale.size(bytes.len() as u64),
        Value::List(values) => {
            let shown: Vec<String> = values.iter().map(|value| show(value, locale)).collect();
            shown.join(", ")
        }
    }
}

fn number(text: &str, locale: Locale) -> Option<f64> {
    // `1.5` is one and a half in every language, `1,5` only where the comma
    // is the decimal sign.
    let plain = match locale.language {
        synordel_i18n::Language::German if !text.contains('.') => text.replace(',', "."),
        _ => text.to_string(),
    };
    plain.parse().ok().filter(|value: &f64| value.is_finite())
}

/// Reads what the user typed as a value of `wanted`. Objects are not named by
/// text here, except by their identity.
pub fn parse(text: &str, wanted: ValueType, now: i64, locale: Locale) -> Option<Value> {
    let trimmed = text.trim();
    Some(match wanted {
        ValueType::None => Value::None,
        ValueType::Bool => match trimmed.to_lowercase().as_str() {
            "ja" | "yes" | "true" | "wahr" | "an" | "on" | "1" => Value::Bool(true),
            "nein" | "no" | "false" | "falsch" | "aus" | "off" | "0" => Value::Bool(false),
            _ => return None,
        },
        ValueType::Int => Value::Int(trimmed.parse().ok()?),
        ValueType::Float => Value::Float(number(trimmed, locale)?),
        ValueType::Text => Value::Text(text.to_string()),
        ValueType::Time => Value::Time(parse_time(trimmed, now, locale)?),
        ValueType::Object => Value::Object(parse_object_id(trimmed)?),
        ValueType::Bytes => Value::Bytes(text.as_bytes().to_vec()),
        ValueType::List => {
            let parts = trimmed.split(',').map(str::trim).filter(|p| !p.is_empty());
            Value::List(parts.map(|part| Value::Text(part.to_string())).collect())
        }
    })
}

/// Days since 1970 of a date, by the rule of the Gregorian calendar.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let (year, month) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * month + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Moment whose clock in the user's zone shows the given values.
fn from_local(day_number: i64, seconds: i64, locale: Locale) -> Option<i64> {
    let local = day_number
        .checked_mul(86_400)?
        .checked_add(seconds)?
        .checked_mul(SECOND)?;
    // The difference to UTC is that of the moment itself, not of the guess, so
    // it is taken twice; that matters when the clocks change.
    let offset = |utc: i64| {
        let shown = DateTime::new(utc, locale.zone);
        let date = days(shown.year, shown.month.into(), shown.day.into());
        let clock =
            i64::from(shown.hour) * 3600 + i64::from(shown.minute) * 60 + i64::from(shown.second);
        (date * 86_400 + clock) * SECOND - utc.div_euclid(SECOND) * SECOND
    };
    let guess = local.checked_sub(offset(local))?;
    local.checked_sub(offset(guess))
}

/// `2026-12-24`, `24.12.2026`, `24.12.`, `18:00`, both together, and the words
/// for today, yesterday, tomorrow and now.
pub fn parse_time(text: &str, now: i64, locale: Locale) -> Option<i64> {
    let today = DateTime::new(now, locale.zone);
    let today_number = days(today.year, today.month.into(), today.day.into());
    let mut date = None;
    let mut clock = None;
    for word in text.split([' ', 'T']).filter(|word| !word.is_empty()) {
        let lower = word.trim_end_matches(',').to_lowercase();
        match lower.as_str() {
            "jetzt" | "now" => return Some(now),
            "heute" | "today" => date = Some(today_number),
            "gestern" | "yesterday" => date = Some(today_number - 1),
            "morgen" | "tomorrow" => date = Some(today_number + 1),
            "um" | "at" | "uhr" => {}
            other if other.contains(':') => {
                let mut parts = other.split(':').map(|part| part.parse::<i64>().ok());
                let hour = parts.next()??;
                let minute = parts.next()??;
                let second = parts.next().unwrap_or(Some(0))?;
                let valid = (0..24).contains(&hour)
                    && (0..60).contains(&minute)
                    && (0..60).contains(&second)
                    && parts.next().is_none();
                if !valid {
                    return None;
                }
                clock = Some(hour * 3600 + minute * 60 + second);
            }
            other => date = Some(parse_date(other, today.year)?),
        }
    }
    if date.is_none() && clock.is_none() {
        return None;
    }
    from_local(date.unwrap_or(today_number), clock.unwrap_or(0), locale)
}

fn parse_date(text: &str, this_year: i64) -> Option<i64> {
    let (year, month, day) = if text.contains('.') {
        let mut parts = text.split('.');
        let (day, month) = (parts.next()?, parts.next()?);
        let year = match parts.next() {
            None | Some("") => this_year,
            Some(year) => year.parse().ok()?,
        };
        (year, month, day)
    } else {
        let mut parts = text.split('-');
        let (year, month, day) = (parts.next()?, parts.next()?, parts.next()?);
        (year.parse().ok()?, month, day)
    };
    let (month, day): (i64, i64) = (month.parse().ok()?, day.parse().ok()?);
    if !(1600..3000).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let number = days(year, month, day);
    // The 31st of a shorter month would be a day of the next one.
    let first_of_next = if month == 12 {
        days(year + 1, 1, 1)
    } else {
        days(year, month + 1, 1)
    };
    (number < first_of_next).then_some(number)
}

#[cfg(test)]
mod tests {
    use super::*;
    use synordel_i18n::{Language, Zone};

    const DE: Locale = Locale::new(Language::German).zone(Zone::CentralEurope);
    const EN: Locale = Locale::new(Language::English);
    /// 23 December 2026, 09:02 in Berlin.
    const NOW: i64 = 1_798_012_920 * SECOND;

    #[test]
    fn identities_survive_the_way_through_text() {
        let id = ObjectId {
            bytes: core::array::from_fn(|i| (i * 17) as u8),
        };
        let text = object_id(&id);
        assert_eq!(text, "00112233445566778899aabbccddeeff");
        assert_eq!(parse_object_id(&text), Some(id));
        for bad in ["", "00", &text[1..], "zz112233445566778899aabbccddeeff"] {
            assert_eq!(parse_object_id(bad), None, "{bad}");
        }
        assert_eq!(parse_object_id("ä0112233445566778899aabbccddeef"), None);
    }

    #[test]
    fn kinds() {
        assert!(kind_matches("image/*", "image/png"));
        assert!(!kind_matches("image/*", "text/note"));
        assert!(kind_matches("*", "text/note"));
        assert!(!kind_matches("text/note", "text/notes"));
        assert!(kind_accepted::<&str>(&[], "anything"));
    }

    #[test]
    fn times() {
        let at = |text: &str| parse_time(text, NOW, DE).map(|time| DE.date_time(time));
        assert_eq!(at("2026-12-24 18:00").unwrap(), "24. Dez. 2026, 18:00");
        assert_eq!(at("24.12.2026").unwrap(), "24. Dez. 2026, 00:00");
        assert_eq!(at("1.7. um 07:30 Uhr").unwrap(), "1. Juli 2026, 07:30");
        assert_eq!(at("gestern").unwrap(), "22. Dez. 2026, 00:00");
        assert_eq!(at("morgen, 23:59").unwrap(), "24. Dez. 2026, 23:59");
        assert_eq!(at("18:00").unwrap(), "23. Dez. 2026, 18:00");
        assert_eq!(parse_time("now", NOW, EN), Some(NOW));
        for bad in [
            "",
            "31.2.2026",
            "25:00",
            "12:60",
            "2026-13-01",
            "x",
            "um",
            "1:2:3:4",
        ] {
            assert_eq!(at(bad), None, "{bad}");
        }
        // Both sides of the changes to and from summer time.
        for text in ["2026-03-29 01:59", "2026-03-29 03:00", "2026-10-25 03:00"] {
            let time = parse_time(text, NOW, DE).unwrap();
            let shown = DateTime::new(time, DE.zone);
            let wanted = &text[11..];
            assert_eq!(format!("{:02}:{:02}", shown.hour, shown.minute), wanted);
        }
    }

    #[test]
    fn values() {
        assert_eq!(
            parse("1,5", ValueType::Float, NOW, DE),
            Some(Value::Float(1.5))
        );
        assert_eq!(
            parse("1.5", ValueType::Float, NOW, DE),
            Some(Value::Float(1.5))
        );
        assert_eq!(parse("inf", ValueType::Float, NOW, DE), None);
        assert_eq!(
            parse("Ja", ValueType::Bool, NOW, DE),
            Some(Value::Bool(true))
        );
        assert_eq!(parse("x", ValueType::Int, NOW, DE), None);
        assert_eq!(show(&Value::Float(0.25), DE), "0,25");
        assert_eq!(show(&Value::Float(3.0), EN), "3");
        assert_eq!(show(&Value::Bool(true), DE), "ja");
        let list = parse("a, b,", ValueType::List, NOW, DE).unwrap();
        assert_eq!(show(&list, DE), "a, b");
    }
}
