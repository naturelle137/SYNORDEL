//! Time expressions: `heute`, `letzte Woche`, `the last 3 days`, `seit Montag`,
//! `3. Dezember`, `2026-12-03`.

use synordel_i18n::{DateTime, Zone};

use crate::words::Token;

const SECOND: i64 = 1_000_000_000;
const HOUR: i64 = 3600 * SECOND;
const DAY_SECONDS: i64 = 86_400;

/// `from` ≤ t < `to`; `None` = open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Range {
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl Range {
    pub fn contains(&self, time: i64) -> bool {
        self.from.is_none_or(|from| time >= from) && self.to.is_none_or(|to| time < to)
    }
}

/// Now, in the time zone of the user.
#[derive(Clone, Copy, Debug)]
pub struct Clock {
    pub now: i64,
    pub zone: Zone,
}

/// Days since 1970 of a date; months outside of 1..=12 carry over.
fn day_number(year: i64, month: i64, day: i64) -> i64 {
    let year = year + (month - 1).div_euclid(12);
    let month = (month - 1).rem_euclid(12) + 1;
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let of_era = shifted.rem_euclid(400);
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

impl Clock {
    fn today(&self) -> DateTime {
        DateTime::new(self.now, self.zone)
    }

    fn today_number(&self) -> i64 {
        let at = self.today();
        day_number(at.year, at.month.into(), at.day.into())
    }

    /// The moment a local day begins.
    fn start(&self, day: i64) -> i64 {
        let local = day.saturating_mul(DAY_SECONDS);
        let mut utc = local;
        // The difference to UTC depends on the result; twice is enough.
        for _ in 0..2 {
            let at = DateTime::new(utc.saturating_mul(SECOND), self.zone);
            let shown = day_number(at.year, at.month.into(), at.day.into()) * DAY_SECONDS
                + i64::from(at.hour) * 3600
                + i64::from(at.minute) * 60
                + i64::from(at.second);
            utc += local - shown;
        }
        utc.saturating_mul(SECOND)
    }

    fn days(&self, from: i64, to: i64) -> Range {
        Range {
            from: Some(self.start(from)),
            to: Some(self.start(to)),
        }
    }

    fn day(&self, day: i64) -> Range {
        self.days(day, day + 1)
    }

    fn month(&self, year: i64, month: i64) -> Range {
        self.days(day_number(year, month, 1), day_number(year, month + 1, 1))
    }
}

const NUMBERS: &[(&str, i64)] = &[
    ("ein", 1),
    ("eine", 1),
    ("einem", 1),
    ("einer", 1),
    ("einen", 1),
    ("eins", 1),
    ("a", 1),
    ("an", 1),
    ("one", 1),
    ("zwei", 2),
    ("two", 2),
    ("drei", 3),
    ("three", 3),
    ("vier", 4),
    ("four", 4),
    ("fuenf", 5),
    ("five", 5),
    ("sechs", 6),
    ("six", 6),
    ("sieben", 7),
    ("seven", 7),
    ("acht", 8),
    ("eight", 8),
    ("neun", 9),
    ("nine", 9),
    ("zehn", 10),
    ("ten", 10),
    ("elf", 11),
    ("eleven", 11),
    ("zwoelf", 12),
    ("twelve", 12),
    ("zwanzig", 20),
    ("twenty", 20),
    ("dreissig", 30),
    ("thirty", 30),
];

/// `3`, `drei`, `three`.
pub fn number(token: &Token) -> Option<i64> {
    let word = token.norm.as_str();
    let known = NUMBERS.iter().find(|(name, _)| *name == word);
    known.map(|(_, n)| *n).or_else(|| {
        let digits =
            !word.is_empty() && word.len() <= 6 && word.bytes().all(|b| b.is_ascii_digit());
        digits.then(|| word.parse().ok())?
    })
}

const MONTHS: &[(&str, i64)] = &[
    ("januar", 1),
    ("jan", 1),
    ("january", 1),
    ("februar", 2),
    ("feb", 2),
    ("february", 2),
    ("maerz", 3),
    ("march", 3),
    ("mar", 3),
    ("april", 4),
    ("apr", 4),
    ("mai", 5),
    ("may", 5),
    ("juni", 6),
    ("june", 6),
    ("jun", 6),
    ("juli", 7),
    ("july", 7),
    ("jul", 7),
    ("august", 8),
    ("aug", 8),
    ("september", 9),
    ("sept", 9),
    ("sep", 9),
    ("oktober", 10),
    ("october", 10),
    ("okt", 10),
    ("oct", 10),
    ("november", 11),
    ("nov", 11),
    ("dezember", 12),
    ("december", 12),
    ("dez", 12),
    ("dec", 12),
];

const WEEKDAYS: &[(&str, i64)] = &[
    ("montag", 0),
    ("monday", 0),
    ("dienstag", 1),
    ("tuesday", 1),
    ("mittwoch", 2),
    ("wednesday", 2),
    ("donnerstag", 3),
    ("thursday", 3),
    ("freitag", 4),
    ("friday", 4),
    ("samstag", 5),
    ("sonnabend", 5),
    ("saturday", 5),
    ("sonntag", 6),
    ("sunday", 6),
];

fn lookup(table: &[(&str, i64)], word: &str) -> Option<i64> {
    let word = word.trim_end_matches('.');
    table
        .iter()
        .find(|(name, _)| *name == word)
        .map(|(_, n)| *n)
}

#[derive(Clone, Copy)]
enum Unit {
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Year,
}

fn unit(word: &str) -> Option<Unit> {
    Some(match word {
        "minute" | "minuten" | "minutes" => Unit::Minute,
        "stunde" | "stunden" | "hour" | "hours" => Unit::Hour,
        "tag" | "tage" | "tagen" | "day" | "days" => Unit::Day,
        "woche" | "wochen" | "week" | "weeks" => Unit::Week,
        "monat" | "monate" | "monaten" | "monats" | "month" | "months" => Unit::Month,
        "jahr" | "jahre" | "jahren" | "jahres" | "year" | "years" => Unit::Year,
        _ => return None,
    })
}

impl Clock {
    /// The moment `count` units before now; `unit` is a word such as `Wochen`.
    pub fn before(&self, count: i64, word: &Token) -> Option<i64> {
        let count = Some(count).filter(|count| (0..=100_000).contains(count))?;
        let back = |length: i64| self.now.checked_sub(count.checked_mul(length)?);
        let at = self.today();
        // The same time of day on that date.
        let into = self.now.checked_sub(self.start(self.today_number()))?;
        let months = |months: i64| {
            let day = day_number(at.year, i64::from(at.month) - months, at.day.into());
            self.start(day).checked_add(into)
        };
        match unit(&word.norm)? {
            Unit::Minute => back(60 * SECOND),
            Unit::Hour => back(HOUR),
            Unit::Day => back(DAY_SECONDS * SECOND),
            Unit::Week => back(7 * DAY_SECONDS * SECOND),
            Unit::Month => months(count),
            Unit::Year => months(count.checked_mul(12)?),
        }
    }
}

/// Reads one time expression at the start of `tokens`. Returns the span it
/// means and how many tokens it took.
pub fn parse(tokens: &[Token], clock: &Clock) -> Option<(Range, usize)> {
    let word = |at: usize| match tokens.get(at) {
        Some(token) if token.kind == crate::words::Kind::Word => token.norm.as_str(),
        _ => "",
    };
    // `zwischen X und Y`, `von X bis Y`
    if matches!(word(0), "zwischen" | "between" | "von" | "vom" | "from") {
        let and: &[&str] = match word(0) {
            "zwischen" | "between" => &["und", "and"],
            _ => &["bis", "to", "until", "till"],
        };
        if let Some((first, length)) = plain(&tokens[1..], clock)
            && tokens.get(1 + length).is_some_and(|t| t.is_any(and))
        {
            let mut at = 2 + length;
            while matches!(word(at), "zum" | "dem" | "the") {
                at += 1;
            }
            let (last, more) = parse(tokens.get(at..)?, clock)?;
            let range = Range {
                from: first.from,
                to: last.to,
            };
            return Some((range, at + more));
        }
    }
    let direction: Option<fn(Range) -> Range> = match word(0) {
        "seit" | "since" | "ab" => Some(|r: Range| Range {
            from: r.from,
            to: None,
        }),
        "vor" | "before" => Some(|r: Range| Range {
            from: None,
            to: r.from,
        }),
        "nach" | "after" => Some(|r: Range| Range {
            from: r.to,
            to: None,
        }),
        "bis" | "until" | "till" => Some(|r: Range| Range {
            from: None,
            to: r.to,
        }),
        _ => None,
    };
    if let Some(direction) = direction {
        // `vor drei Tagen`
        if word(0) == "vor"
            && let Some(count) = tokens.get(1).and_then(number)
            && let Some(unit) = unit(word(2))
        {
            return Some((ago(count, unit, clock)?, 3));
        }
        let (range, length) = parse(&tokens[1..], clock)?;
        return Some((direction(range), 1 + length));
    }
    let (mut range, mut length) = plain(tokens, clock)?;
    // `heute und gestern`, if that is one span.
    let rest = &tokens[length..];
    if rest
        .first()
        .is_some_and(|token| token.is_any(&["und", "and"]))
        && let Some((other, more)) = moment(&rest[1..], clock)
        && let (Some(from), Some(start)) = (range.from, other.from)
        && (other.to == range.from || range.to == other.from)
    {
        range.to = if from < start { other.to } else { range.to };
        range.from = Some(from.min(start));
        length += 1 + more;
    }
    Some((range, length))
}

/// One moment with a preposition: `am Montag`, `from yesterday`.
fn plain(tokens: &[Token], clock: &Clock) -> Option<(Range, usize)> {
    let word = |at: usize| match tokens.get(at) {
        Some(token) if token.kind == crate::words::Kind::Word => token.norm.as_str(),
        _ => "",
    };
    let mut at = 0;
    while matches!(
        word(at),
        "am" | "an"
            | "in"
            | "im"
            | "der"
            | "den"
            | "dem"
            | "die"
            | "des"
            | "das"
            | "the"
            | "on"
            | "from"
            | "von"
            | "vom"
            | "aus"
            | "of"
            | "during"
    ) {
        at += 1;
    }
    let (range, length) = moment(&tokens[at..], clock)?;
    Some((range, at + length))
}

fn ago(count: i64, unit: Unit, clock: &Clock) -> Option<Range> {
    let today = clock.today_number();
    let at = clock.today();
    Some(match unit {
        Unit::Minute | Unit::Hour => {
            let length = match unit {
                Unit::Minute => 60 * SECOND,
                _ => HOUR,
            };
            let from = clock.now.checked_sub(count.checked_mul(length)?)?;
            Range {
                from: Some(from - length / 2),
                to: Some(from + length / 2),
            }
        }
        Unit::Day => clock.day(today - count),
        Unit::Week => clock.day(today - 7 * count),
        Unit::Month => clock.month(at.year, i64::from(at.month) - count),
        Unit::Year => clock.days(
            day_number(at.year - count, 1, 1),
            day_number(at.year - count + 1, 1, 1),
        ),
    })
}

/// The last `count` units up to now.
fn last(count: i64, unit: Unit, clock: &Clock) -> Option<Range> {
    let today = clock.today_number();
    let at = clock.today();
    let from = match unit {
        Unit::Minute => clock.now.checked_sub(count.checked_mul(60 * SECOND)?)?,
        Unit::Hour => clock.now.checked_sub(count.checked_mul(HOUR)?)?,
        // Today counts.
        Unit::Day => clock.start(today - count + 1),
        Unit::Week => clock.start(today - 7 * count + 1),
        Unit::Month => clock.start(day_number(
            at.year,
            i64::from(at.month) - count,
            at.day.into(),
        )),
        Unit::Year => clock.start(day_number(at.year - count, at.month.into(), at.day.into())),
    };
    Some(Range {
        from: Some(from),
        to: None,
    })
}

fn moment(tokens: &[Token], clock: &Clock) -> Option<(Range, usize)> {
    let word = |at: usize| match tokens.get(at) {
        Some(token) if token.kind == crate::words::Kind::Word => token.norm.as_str(),
        _ => "",
    };
    let today = clock.today_number();
    let at = clock.today();
    let (year, month) = (at.year, i64::from(at.month));
    match word(0) {
        "heute" | "heutige" | "heutigen" | "heutiger" | "today" | "today's" => {
            let start = clock.start(today);
            let part = |from: i64, to: i64| Range {
                from: Some(start + from * HOUR),
                to: Some(start + to * HOUR),
            };
            return Some(match word(1) {
                "morgen" | "frueh" | "vormittag" => (part(0, 12), 2),
                "mittag" => (part(11, 14), 2),
                "nachmittag" => (part(12, 18), 2),
                "abend" => (part(17, 24), 2),
                _ => (
                    Range {
                        from: Some(start),
                        to: None,
                    },
                    1,
                ),
            });
        }
        "gestern" | "gestrige" | "gestrigen" | "yesterday" | "yesterday's" => {
            return Some((clock.day(today - 1), 1));
        }
        "vorgestern" => return Some((clock.day(today - 2), 1)),
        "day" if word(1) == "before" && word(2) == "yesterday" => {
            return Some((clock.day(today - 2), 3));
        }
        _ => {}
    }
    let weekday = i64::from(at.weekday());
    let this = matches!(
        word(0),
        "diese" | "dieser" | "dieses" | "diesen" | "diesem" | "this" | "laufenden" | "aktuellen"
    );
    let past = matches!(
        word(0),
        "letzte"
            | "letzter"
            | "letzten"
            | "letztes"
            | "letztem"
            | "vorige"
            | "vorigen"
            | "voriges"
            | "voriger"
            | "vergangene"
            | "vergangenen"
            | "vergangener"
            | "last"
            | "past"
            | "previous"
    );
    if this || past {
        let back = i64::from(past);
        if let Some(count) = tokens.get(1).and_then(number)
            && let Some(unit) = unit(word(2))
            && past
        {
            return Some((last(count, unit, clock)?, 3));
        }
        if let Some(day) = lookup(WEEKDAYS, word(1)) {
            // The one before today; `diesen Montag` can be today.
            let mut distance = (weekday - day).rem_euclid(7);
            if distance == 0 && past {
                distance = 7;
            }
            return Some((clock.day(today - distance), 2));
        }
        let range = match unit(word(1))? {
            Unit::Minute if past => last(1, Unit::Minute, clock)?,
            Unit::Hour if past => last(1, Unit::Hour, clock)?,
            Unit::Minute | Unit::Hour => return None,
            Unit::Day => clock.day(today - back),
            Unit::Week => {
                let monday = today - weekday - 7 * back;
                clock.days(monday, monday + 7)
            }
            Unit::Month => clock.month(year, month - back),
            Unit::Year => clock.days(
                day_number(year - back, 1, 1),
                day_number(year - back + 1, 1, 1),
            ),
        };
        return Some((range, 2));
    }
    // `3 days ago`
    if let Some(count) = tokens.first().and_then(number)
        && let Some(unit) = unit(word(1))
        && word(2) == "ago"
    {
        return Some((ago(count, unit, clock)?, 3));
    }
    if let Some(day) = lookup(WEEKDAYS, word(0)) {
        let distance = (weekday - day).rem_euclid(7);
        return Some((clock.day(today - distance), 1));
    }
    date(tokens, clock)
}

fn day_of_month(word: &str) -> Option<i64> {
    let digits = word
        .strip_suffix('.')
        .or_else(|| {
            ["st", "nd", "rd", "th"]
                .iter()
                .find_map(|s| word.strip_suffix(s))
        })
        .unwrap_or(word);
    let day = digits.parse().ok().filter(|_| digits.len() <= 2)?;
    (1..=31).contains(&day).then_some(day)
}

fn year_number(word: &str) -> Option<i64> {
    let year = word.parse().ok().filter(|_| word.len() == 4)?;
    (1970..2200).contains(&year).then_some(year)
}

fn date(tokens: &[Token], clock: &Clock) -> Option<(Range, usize)> {
    let word = |at: usize| match tokens.get(at) {
        Some(token) if token.kind == crate::words::Kind::Word => token.norm.as_str(),
        _ => "",
    };
    let now = clock.today();
    // A date without a year is the last one there was.
    let recent = |month: i64, day: i64| {
        let past = (month, day) <= (i64::from(now.month), i64::from(now.day));
        if past { now.year } else { now.year - 1 }
    };
    let first = word(0);
    if let Some(month) = lookup(MONTHS, first) {
        // `December 3, 2026`, `Dezember 2025`, `Dezember`
        if let Some(day) = day_of_month(word(1)) {
            let mut length = 2;
            let mut year = recent(month, day);
            let next = if tokens.get(2).is_some_and(|t| t.is(",")) {
                3
            } else {
                2
            };
            if let Some(given) = year_number(word(next)) {
                (year, length) = (given, next + 1);
            }
            return Some((clock.day(day_number(year, month, day)), length));
        }
        return Some(match year_number(word(1)) {
            Some(year) => (clock.month(year, month), 2),
            None => (clock.month(recent(month, 1), month), 1),
        });
    }
    if let Some(day) = day_of_month(first)
        && let Some(month) = lookup(MONTHS, if word(1) == "of" { word(2) } else { word(1) })
    {
        let next = if word(1) == "of" { 3 } else { 2 };
        return Some(match year_number(word(next)) {
            Some(year) => (clock.day(day_number(year, month, day)), next + 1),
            None => (clock.day(day_number(recent(month, day), month, day)), next),
        });
    }
    let numbers = |separator: char| -> Option<([i64; 3], usize)> {
        let mut out = [0; 3];
        let mut count = 0;
        for part in first.split(separator).filter(|part| !part.is_empty()) {
            *out.get_mut(count)? = part.parse().ok().filter(|_| part.len() <= 4)?;
            count += 1;
        }
        Some((out, count))
    };
    if first.contains('-')
        && let Some(([year, month, day], 3)) = numbers('-')
        && (1970..2200).contains(&year)
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
    {
        return Some((clock.day(day_number(year, month, day)), 1));
    }
    if first.contains('.')
        && let Some(([day, month, year], count @ 2..=3)) = numbers('.')
        && (1..=12).contains(&month)
        && (1..=31).contains(&day)
    {
        let year = match (count, year) {
            (3, 0..100) => 2000 + year,
            (3, 1970..2200) => year,
            (3, _) => return None,
            _ => recent(month, day),
        };
        return Some((clock.day(day_number(year, month, day)), 1));
    }
    let year = year_number(first)?;
    Some((
        clock.days(day_number(year, 1, 1), day_number(year + 1, 1, 1)),
        1,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::words::tokens;
    use synordel_i18n::{Language, Locale};

    /// Wednesday, 23 December 2026, 14:00 in Berlin.
    const NOW: i64 = 1_798_030_800 * SECOND;

    fn read(text: &str) -> alloc::string::String {
        let clock = Clock {
            now: NOW,
            zone: Zone::CentralEurope,
        };
        let all = tokens(text).0;
        let Some((range, length)) = parse(&all, &clock) else {
            return "-".into();
        };
        assert_eq!(length, all.len(), "{text}");
        let locale = Locale::new(Language::German).zone(Zone::CentralEurope);
        let show = |time: Option<i64>| match time {
            Some(time) => {
                let at = locale.local(time);
                let mut text = alloc::format!("{}.{}.{}", at.day, at.month, at.year);
                if at.hour > 0 {
                    text += &alloc::format!(" {}h", at.hour);
                }
                text
            }
            None => "…".into(),
        };
        alloc::format!("{} - {}", show(range.from), show(range.to))
    }

    #[test]
    fn german() {
        for (text, expected) in [
            ("heute", "23.12.2026 - …"),
            ("von gestern", "22.12.2026 - 23.12.2026"),
            ("vorgestern", "21.12.2026 - 22.12.2026"),
            ("aus dieser Woche", "21.12.2026 - 28.12.2026"),
            ("letzte Woche", "14.12.2026 - 21.12.2026"),
            ("aus dem letzten Monat", "1.11.2026 - 1.12.2026"),
            ("dieses Jahr", "1.1.2026 - 1.1.2027"),
            ("der letzten drei Tage", "21.12.2026 - …"),
            ("in den letzten 2 Stunden", "23.12.2026 12h - …"),
            ("vor 3 Tagen", "20.12.2026 - 21.12.2026"),
            ("seit Montag", "21.12.2026 - …"),
            ("am Mittwoch", "23.12.2026 - 24.12.2026"),
            ("letzten Mittwoch", "16.12.2026 - 17.12.2026"),
            ("vom 3. Dezember", "3.12.2026 - 4.12.2026"),
            ("am 24.12.", "24.12.2025 - 25.12.2025"),
            ("3.12.2024", "3.12.2024 - 4.12.2024"),
            ("vor dem 1. Juli 2026", "… - 1.7.2026"),
            ("bis gestern", "… - 23.12.2026"),
            ("zwischen dem 1. und dem 3. Mai", "-"),
            ("vom 1. Mai bis zum 3. Mai", "1.5.2026 - 4.5.2026"),
            ("im Oktober", "1.10.2026 - 1.11.2026"),
            ("aus 2025", "1.1.2025 - 1.1.2026"),
            ("heute und gestern", "22.12.2026 - …"),
            ("gestern und vorgestern", "21.12.2026 - 23.12.2026"),
            ("heute abend", "23.12.2026 17h - 24.12.2026"),
            ("vor vielen Jahren", "-"),
            ("99.99.2026", "-"),
        ] {
            assert_eq!(read(text), expected, "{text}");
        }
    }

    #[test]
    fn english() {
        for (text, expected) in [
            ("today", "23.12.2026 - …"),
            ("from yesterday", "22.12.2026 - 23.12.2026"),
            ("the day before yesterday", "21.12.2026 - 22.12.2026"),
            ("from the last 3 days", "21.12.2026 - …"),
            ("3 days ago", "20.12.2026 - 21.12.2026"),
            ("last week", "14.12.2026 - 21.12.2026"),
            ("since Monday", "21.12.2026 - …"),
            ("on December 3", "3.12.2026 - 4.12.2026"),
            ("December 3rd, 2025", "3.12.2025 - 4.12.2025"),
            ("3 December", "3.12.2026 - 4.12.2026"),
            ("2026-12-03", "3.12.2026 - 4.12.2026"),
            ("between Monday and Tuesday", "21.12.2026 - 23.12.2026"),
            ("before last month", "… - 1.11.2026"),
        ] {
            assert_eq!(read(text), expected, "{text}");
        }
    }

    #[test]
    fn summer_time() {
        // Midnight on the day clocks change is still midnight.
        let clock = Clock {
            now: NOW,
            zone: Zone::CentralEurope,
        };
        for (year, month, day) in [(2026, 3, 29), (2026, 3, 30), (2026, 10, 25), (2026, 10, 26)] {
            let start = clock.start(day_number(year, month, day));
            let at = DateTime::new(start, Zone::CentralEurope);
            assert_eq!((at.hour, at.minute, i64::from(at.day)), (0, 0, day));
        }
    }
}
