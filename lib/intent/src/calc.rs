//! Calculator and conversion of units, for questions such as `15 % von 240`,
//! `wie viel sind 5 km in Meilen` or `(3 + 4) * 2^10`.
//!
//! Arithmetic in `f64`: 15 significant digits, no surprises at the prices and
//! lengths people ask for.

use alloc::string::String;
use alloc::vec::Vec;

use synordel_i18n::{Language, Locale};

use crate::words::fold;

/// What was calculated.
#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    /// The question in one form: `5 km in mi`.
    pub question: String,
    /// The result with unit, written for the user: `3,107 mi`.
    pub result: String,
    pub value: f64,
}

/// Deeper brackets are refused.
const MAX_DEPTH: u32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quantity {
    Length,
    Mass,
    Time,
    Data,
    Volume,
    Area,
    Speed,
    Temperature,
    Angle,
    Energy,
}

struct Unit {
    /// Shown with results.
    symbol: &'static str,
    /// Folded names; the ones with upper case are compared as written first.
    names: &'static [&'static str],
    quantity: Quantity,
    /// Value of one unit in the base unit, and what is added after that.
    factor: f64,
    offset: f64,
}

const fn unit(
    symbol: &'static str,
    names: &'static [&'static str],
    quantity: Quantity,
    factor: f64,
) -> Unit {
    Unit {
        symbol,
        names,
        quantity,
        factor,
        offset: 0.0,
    }
}

use Quantity::*;

const UNITS: &[Unit] = &[
    unit(
        "mm",
        &[
            "mm",
            "millimeter",
            "millimetre",
            "millimeters",
            "millimetern",
        ],
        Length,
        0.001,
    ),
    unit(
        "cm",
        &[
            "cm",
            "zentimeter",
            "zentimetern",
            "centimeter",
            "centimetre",
            "centimeters",
            "centimetres",
        ],
        Length,
        0.01,
    ),
    unit(
        "m",
        &["m", "meter", "metern", "metre", "meters", "metres"],
        Length,
        1.0,
    ),
    unit(
        "km",
        &[
            "km",
            "kilometer",
            "kilometern",
            "kilometre",
            "kilometers",
            "kilometres",
        ],
        Length,
        1000.0,
    ),
    unit(
        "mi",
        &["mi", "meile", "meilen", "mile", "miles"],
        Length,
        1609.344,
    ),
    unit(
        "sm",
        &["sm", "nmi", "seemeile", "seemeilen"],
        Length,
        1852.0,
    ),
    unit("in", &["zoll", "inch", "inches"], Length, 0.0254),
    unit("ft", &["ft", "fuss", "foot", "feet"], Length, 0.3048),
    unit("yd", &["yd", "yard", "yards"], Length, 0.9144),
    unit(
        "mg",
        &["mg", "milligramm", "milligram", "milligrams"],
        Mass,
        1e-6,
    ),
    unit("g", &["g", "gramm", "gram", "grams"], Mass, 0.001),
    unit(
        "kg",
        &["kg", "kilo", "kilogramm", "kilogram", "kilograms", "kilos"],
        Mass,
        1.0,
    ),
    unit("t", &["t", "tonne", "tonnen", "tonnes"], Mass, 1000.0),
    unit("lb", &["lb", "lbs", "pound", "pounds"], Mass, 0.453_592_37),
    unit(
        "oz",
        &["oz", "unze", "unzen", "ounce", "ounces"],
        Mass,
        0.028_349_523_125,
    ),
    unit(
        "ms",
        &[
            "ms",
            "millisekunde",
            "millisekunden",
            "millisecond",
            "milliseconds",
        ],
        Time,
        0.001,
    ),
    unit(
        "s",
        &[
            "s", "sek", "sekunde", "sekunden", "second", "seconds", "sec",
        ],
        Time,
        1.0,
    ),
    unit("min", &["min", "minute", "minuten", "minutes"], Time, 60.0),
    unit(
        "h",
        &["h", "std", "stunde", "stunden", "hour", "hours"],
        Time,
        3600.0,
    ),
    unit(
        "d",
        &["d", "tag", "tage", "tagen", "day", "days"],
        Time,
        86_400.0,
    ),
    unit("wk", &["woche", "wochen", "week", "weeks"], Time, 604_800.0),
    unit(
        "a",
        &["jahr", "jahre", "jahren", "year", "years"],
        Time,
        31_557_600.0,
    ),
    unit("bit", &["bit", "bits"], Data, 0.125),
    unit("B", &["b", "byte", "bytes"], Data, 1.0),
    unit("kB", &["kb", "kilobyte", "kilobytes"], Data, 1e3),
    unit("MB", &["mb", "megabyte", "megabytes"], Data, 1e6),
    unit("GB", &["gb", "gigabyte", "gigabytes"], Data, 1e9),
    unit("TB", &["tb", "terabyte", "terabytes"], Data, 1e12),
    unit("KiB", &["kib"], Data, 1024.0),
    unit("MiB", &["mib"], Data, 1_048_576.0),
    unit("GiB", &["gib"], Data, 1_073_741_824.0),
    unit("TiB", &["tib"], Data, 1_099_511_627_776.0),
    unit(
        "ml",
        &[
            "ml",
            "milliliter",
            "millilitre",
            "milliliters",
            "millilitres",
        ],
        Volume,
        0.001,
    ),
    unit(
        "l",
        &["l", "liter", "litern", "litre", "liters", "litres"],
        Volume,
        1.0,
    ),
    unit(
        "m³",
        &["m3", "m³", "kubikmeter", "kubikmetern"],
        Volume,
        1000.0,
    ),
    unit(
        "gal",
        &["gal", "gallone", "gallonen", "gallon", "gallons"],
        Volume,
        3.785_411_784,
    ),
    unit(
        "m²",
        &["m2", "m²", "qm", "quadratmeter", "quadratmetern"],
        Area,
        1.0,
    ),
    unit(
        "km²",
        &["km2", "km²", "quadratkilometer", "quadratkilometern"],
        Area,
        1e6,
    ),
    unit("ha", &["ha", "hektar", "hectare", "hectares"], Area, 1e4),
    unit(
        "km/h",
        &[
            "km/h",
            "kmh",
            "kph",
            "stundenkilometer",
            "stundenkilometern",
        ],
        Speed,
        1.0 / 3.6,
    ),
    unit("m/s", &["m/s"], Speed, 1.0),
    unit("mph", &["mph"], Speed, 0.447_04),
    unit(
        "kn",
        &["kn", "knoten", "knot", "knots"],
        Speed,
        1852.0 / 3600.0,
    ),
    Unit {
        symbol: "°C",
        names: &[
            "°c",
            "c",
            "celsius",
            "grad",
            "grad celsius",
            "degrees celsius",
        ],
        quantity: Temperature,
        factor: 1.0,
        offset: 273.15,
    },
    Unit {
        symbol: "°F",
        names: &[
            "°f",
            "f",
            "fahrenheit",
            "grad fahrenheit",
            "degrees fahrenheit",
        ],
        quantity: Temperature,
        factor: 5.0 / 9.0,
        offset: 273.15 - 32.0 * 5.0 / 9.0,
    },
    unit("K", &["k", "kelvin"], Temperature, 1.0),
    unit("°", &["°"], Angle, core::f64::consts::PI / 180.0),
    unit("rad", &["rad", "radiant", "radians"], Angle, 1.0),
    unit("J", &["j", "joule"], Energy, 1.0),
    unit("kJ", &["kj", "kilojoule"], Energy, 1000.0),
    unit(
        "kcal",
        &["kcal", "kalorien", "kilokalorien", "calories"],
        Energy,
        4184.0,
    ),
    unit(
        "kWh",
        &["kwh", "kilowattstunde", "kilowattstunden"],
        Energy,
        3.6e6,
    ),
];

fn find_unit(name: &str) -> Option<&'static Unit> {
    let folded = fold(name.trim());
    let folded = folded.split_whitespace().collect::<Vec<_>>().join(" ");
    UNITS
        .iter()
        .find(|unit| unit.names.contains(&folded.as_str()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Number(f64),
    Plus,
    Minus,
    Times,
    Divide,
    Power,
    Percent,
    /// `% von`, `% of`: a part of what follows.
    Of,
    Root,
    Open,
    Close,
}

/// `1.234,5`, `1,234.5`, `3,5`, `3.5`. The user's language decides where a
/// single mark could mean both.
fn number(text: &str, language: Language) -> Option<f64> {
    let point = match (text.rfind(','), text.rfind('.')) {
        (Some(comma), Some(dot)) if comma > dot => ',',
        (Some(_), Some(_)) => '.',
        (Some(_), None) if text.matches(',').count() > 1 => '.',
        (None, Some(_)) if text.matches('.').count() > 1 => ',',
        (Some(at), None) if language == Language::English && text.len() - at == 4 => '.',
        (None, Some(at)) if language == Language::German && text.len() - at == 4 => ',',
        (Some(_), None) => ',',
        (None, _) => '.',
    };
    let mut plain = String::new();
    for (index, c) in text.char_indices() {
        match c {
            '0'..='9' => plain.push(c),
            c if c == point => plain.push('.'),
            ',' | '.' => {
                // Groups have three digits.
                let group = text[index + 1..]
                    .bytes()
                    .take_while(u8::is_ascii_digit)
                    .count();
                if group != 3 {
                    return None;
                }
            }
            _ => return None,
        }
    }
    plain.parse().ok()
}

fn items(text: &str, language: Language) -> Option<Vec<Item>> {
    const WORDS: &[(&str, Item)] = &[
        ("plus", Item::Plus),
        ("und", Item::Plus),
        ("minus", Item::Minus),
        ("weniger", Item::Minus),
        ("mal", Item::Times),
        ("times", Item::Times),
        ("x", Item::Times),
        ("multipliziert mit", Item::Times),
        ("multiplied by", Item::Times),
        ("geteilt durch", Item::Divide),
        ("dividiert durch", Item::Divide),
        ("durch", Item::Divide),
        ("divided by", Item::Divide),
        ("hoch", Item::Power),
        ("to the power of", Item::Power),
        ("prozent", Item::Percent),
        ("percent", Item::Percent),
        ("von", Item::Of),
        ("of", Item::Of),
        ("wurzel aus", Item::Root),
        ("wurzel von", Item::Root),
        ("wurzel", Item::Root),
        ("quadratwurzel aus", Item::Root),
        ("quadratwurzel von", Item::Root),
        ("square root of", Item::Root),
        ("sqrt", Item::Root),
        ("root of", Item::Root),
    ];
    let text = fold(text);
    let mut out = Vec::new();
    let mut rest = text.trim_start();
    while let Some(c) = rest.chars().next() {
        if out.len() > 200 {
            return None;
        }
        let mut length = c.len_utf8();
        let item = match c {
            '+' => Item::Plus,
            '-' | '−' => Item::Minus,
            '*' if rest.starts_with("**") => {
                length = 2;
                Item::Power
            }
            '*' | '×' | '·' => Item::Times,
            '/' | '÷' | ':' => Item::Divide,
            '^' => Item::Power,
            '%' => Item::Percent,
            '√' => Item::Root,
            '(' => Item::Open,
            ')' => Item::Close,
            '0'..='9' => {
                length = rest
                    .find(|c: char| !c.is_ascii_digit() && c != '.' && c != ',')
                    .unwrap_or(rest.len());
                let digits = rest[..length].trim_end_matches(['.', ',']);
                length = digits.len();
                Item::Number(number(digits, language)?)
            }
            _ => {
                let (word, item) = WORDS
                    .iter()
                    .filter(|(word, _)| {
                        rest.strip_prefix(word)
                            .is_some_and(|r| !r.starts_with(|c: char| c.is_alphabetic()))
                    })
                    .max_by_key(|(word, _)| word.len())?;
                length = word.len();
                *item
            }
        };
        out.push(item);
        rest = rest[length..].trim_start();
    }
    Some(out)
}

struct Parser<'a> {
    items: &'a [Item],
    at: usize,
    depth: u32,
}

impl Parser<'_> {
    fn peek(&self) -> Option<Item> {
        self.items.get(self.at).copied()
    }

    fn sum(&mut self) -> Option<f64> {
        let mut value = self.product()?;
        loop {
            let sign = match self.peek() {
                Some(Item::Plus) => 1.0,
                Some(Item::Minus) => -1.0,
                _ => return Some(value),
            };
            self.at += 1;
            let start = self.at;
            let mut other = self.product()?;
            // `200 + 19 %` means 19 % of the 200.
            if self.items[start..self.at].last() == Some(&Item::Percent) {
                other *= value;
            }
            value += sign * other;
        }
    }

    fn product(&mut self) -> Option<f64> {
        let mut value = self.power()?;
        loop {
            match self.peek() {
                Some(Item::Times | Item::Of) => {
                    self.at += 1;
                    value *= self.power()?;
                }
                Some(Item::Divide) => {
                    self.at += 1;
                    value /= self.power()?;
                }
                Some(Item::Open) => value *= self.power()?,
                _ => return Some(value),
            }
        }
    }

    fn power(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let value = match self.peek()? {
            Item::Minus => {
                self.at += 1;
                -self.power()?
            }
            Item::Plus => {
                self.at += 1;
                self.power()?
            }
            Item::Root => {
                self.at += 1;
                root(self.power()?)?
            }
            _ => {
                let mut value = self.atom()?;
                while self.peek() == Some(Item::Percent) {
                    self.at += 1;
                    value /= 100.0;
                }
                if self.peek() == Some(Item::Power) {
                    self.at += 1;
                    value = power(value, self.power()?)?;
                }
                value
            }
        };
        self.depth -= 1;
        Some(value)
    }

    fn atom(&mut self) -> Option<f64> {
        let item = self.peek()?;
        self.at += 1;
        match item {
            Item::Number(value) => Some(value),
            Item::Open => {
                let value = self.sum()?;
                (self.peek()? == Item::Close).then(|| self.at += 1)?;
                Some(value)
            }
            _ => None,
        }
    }
}

/// `core` has no square root without the standard library.
fn root(value: f64) -> Option<f64> {
    if value < 0.0 || !value.is_finite() {
        return None;
    }
    if value == 0.0 {
        return Some(0.0);
    }
    let mut guess = f64::from_bits((value.to_bits() >> 1) + (1023 << 51));
    for _ in 0..6 {
        guess = 0.5 * (guess + value / guess);
    }
    // Exact for squares of whole numbers.
    let whole = (guess + 0.5) as i64 as f64;
    Some(if whole * whole == value { whole } else { guess })
}

/// Whole exponents, and halves through the root.
fn power(base: f64, exponent: f64) -> Option<f64> {
    if exponent < 0.0 {
        return Some(1.0 / power(base, -exponent)?);
    }
    let whole = exponent as u64;
    if exponent - whole as f64 == 0.5 {
        return Some(power(base, whole as f64)? * root(base)?);
    }
    if whole as f64 != exponent || whole > 4096 {
        return None;
    }
    let (mut result, mut square, mut rest) = (1.0, base, whole);
    while rest > 0 {
        if rest & 1 == 1 {
            result *= square;
        }
        square *= square;
        rest >>= 1;
    }
    Some(result)
}

fn evaluate(text: &str, language: Language) -> Option<(f64, usize)> {
    let items = items(text, language)?;
    let mut parser = Parser {
        items: &items,
        at: 0,
        depth: 0,
    };
    let value = parser.sum()?;
    let complete = parser.at == items.len() && value.is_finite();
    complete.then_some((value, items.len()))
}

/// Up to ten significant digits, no zeros at the end.
pub fn show(value: f64, locale: Locale) -> String {
    let size = value.abs();
    if size != 0.0 && !(1e-6..1e15).contains(&size) {
        let text = alloc::format!("{value:e}");
        let (digits, exponent) = text.split_once('e').unwrap_or((&text, "0"));
        let digits: f64 = digits.parse().unwrap_or(0.0);
        return alloc::format!("{} · 10^{exponent}", show(digits, locale));
    }
    let mut digits = 10usize;
    let mut limit = 1.0;
    while limit <= size && digits > 0 {
        limit *= 10.0;
        digits -= 1;
    }
    if size < 1.0 {
        digits = 10;
    }
    let mut text = locale.decimal(value, digits);
    if digits > 0 {
        let end = text.trim_end_matches('0').len();
        text.truncate(end);
        if text.ends_with([',', '.']) {
            text.pop();
        }
    }
    if text == "-0" { "0".into() } else { text }
}

const PREFIXES: &[&str] = &[
    "wie viele",
    "wieviele",
    "wie viel",
    "wieviel",
    "was ist",
    "was sind",
    "was ergibt",
    "was macht",
    "berechne",
    "rechne",
    "rechne aus",
    "how much is",
    "how much are",
    "how many",
    "how much",
    "what is",
    "what are",
    "what's",
    "calculate",
    "compute",
    "convert",
    "konvertiere",
    "rechne um",
    "wandle",
    "ist",
    "sind",
    "is",
    "are",
    "die",
    "the",
];

/// The part before `rest` if `text` starts with these words.
fn after<'a>(text: &'a str, words: &str) -> Option<&'a str> {
    // Folding keeps the length of ASCII, and these words are ASCII.
    let head = text.get(..words.len())?;
    let rest = &text[words.len()..];
    (head.eq_ignore_ascii_case(words) && !rest.starts_with(|c: char| c.is_alphanumeric()))
        .then(|| rest.trim_start())
}

/// Answers a question about numbers, `None` if it is not one.
pub fn calculate(text: &str, locale: Locale) -> Option<Answer> {
    if text.len() > 300 {
        return None;
    }
    let mut text = text.trim().trim_end_matches(['?', '=', '!', ' ']);
    text = text.strip_suffix(" um").unwrap_or(text);
    text = text.strip_suffix(" aus").unwrap_or(text);
    let mut asked = false;
    while let Some(rest) = PREFIXES
        .iter()
        .filter_map(|p| after(text, p))
        .min_by_key(|r| r.len())
    {
        text = rest;
        asked = true;
    }
    // `Meter sind 3 Meilen`, `meters are 3 miles`
    for word in [
        " sind ", " ist ", " are in ", " is in ", " are ", " is ", " hat ", " haben ",
    ] {
        if let Some((target, source)) = text.split_once(word)
            && let Some(target) = find_unit(target)
        {
            return convert(
                source
                    .trim_start_matches("ein ")
                    .trim_start_matches("eine "),
                target,
                locale,
            );
        }
    }
    for word in [" in ", " to ", " nach ", " zu ", " into "] {
        if let Some((source, target)) = text.rsplit_once(word)
            && let Some(target) = find_unit(target)
        {
            return convert(source, target, locale);
        }
    }
    let (value, length) = evaluate(text, locale.language)?;
    // A number alone is no question.
    if length < 2 && !asked {
        return None;
    }
    if length < 2 {
        return None;
    }
    Some(Answer {
        question: text.trim().into(),
        result: show(value, locale),
        value,
    })
}

fn convert(source: &str, target: &Unit, locale: Locale) -> Option<Answer> {
    let source = source.trim();
    let digits = source
        .rfind(|c: char| c.is_ascii_digit() || c == ')')
        .map(|at| at + 1);
    let (amount, name) = match digits {
        // `km²`, `m3` end with a digit.
        Some(at) if at == source.len() => {
            let at = source.rfind(char::is_whitespace)?;
            (&source[..at], &source[at..])
        }
        Some(at) => source.split_at(at),
        None => {
            // `eine Meile`, `a mile`
            let (count, name) = source.split_once(' ').unwrap_or(("1", source));
            let one =
                ["1", "ein", "eine", "einer", "a", "an", "one"].contains(&fold(count).as_str());
            if !one {
                return None;
            }
            ("1", name)
        }
    };
    let from = find_unit(name)?;
    if from.quantity != target.quantity {
        return None;
    }
    let (amount, _) = evaluate(amount, locale.language)?;
    let base = amount * from.factor + from.offset;
    let mut value = (base - target.offset) / target.factor;
    // The last bits are noise of the factors.
    let scale = 1e9;
    let rounded = value * scale;
    if rounded.abs() < 1e15 {
        let half = if rounded < 0.0 { -0.5 } else { 0.5 };
        value = (rounded + half) as i64 as f64 / scale;
    }
    // `12 in in cm` says nothing to anybody who does not know the sign.
    let symbol = |unit: &Unit| match (unit.symbol, locale.language) {
        ("in", Language::German) => "Zoll",
        ("in", Language::English) => "inches",
        (symbol, _) => symbol,
    };
    let (from, target) = (symbol(from), symbol(target));
    Some(Answer {
        question: alloc::format!("{} {from} in {target}", show(amount, locale)),
        result: alloc::format!("{} {target}", show(value, locale)),
        value,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(text: &str, language: Language) -> String {
        calculate(text, Locale::new(language)).map_or("-".into(), |a| a.result)
    }

    #[test]
    fn german() {
        for (text, expected) in [
            ("12*7", "84"),
            ("Was ist 12 mal 7?", "84"),
            ("wie viel ist 15% von 240", "36"),
            ("200 + 19 %", "238"),
            ("200 - 10%", "180"),
            ("3,5 + 1.000", "1.003,5"),
            ("(2 + 3) * 4", "20"),
            ("2 + 3 * 4", "14"),
            ("2^10", "1.024"),
            ("2^3^2", "512"),
            ("-2^2", "-4"),
            ("wurzel aus 16", "4"),
            ("Quadratwurzel von 2", "1,414213562"),
            ("10 geteilt durch 4", "2,5"),
            ("1/3", "0,3333333333"),
            ("1/0", "-"),
            ("5 km in Meilen", "3,106855961 mi"),
            ("Wie viele Meter sind 3 Meilen?", "4.828,032 m"),
            ("100 °F in °C", "37,77777778 °C"),
            ("0 Grad Celsius in Fahrenheit", "32 °F"),
            ("3 Stunden in Minuten", "180 min"),
            ("2 GB in MB", "2.000 MB"),
            ("5 km in Kilogramm", "-"),
            ("eine Meile in km", "1,609344 km"),
            ("rechne 90 km/h in m/s um", "25 m/s"),
            ("7", "-"),
            ("Einkauf", "-"),
            ("3 Notizen", "-"),
            ("(1 + 2", "-"),
            ("1 + + 2", "3"),
            ("", "-"),
        ] {
            assert_eq!(answer(text, Language::German), expected, "{text}");
        }
    }

    #[test]
    fn english() {
        for (text, expected) in [
            ("what is 1,000 / 8", "125"),
            ("1.5 * 3", "4.5"),
            ("20% of 50", "10"),
            ("square root of 81", "9"),
            ("10 miles to km", "16.09344 km"),
            ("how many ounces are in 1 kg", "35.27396195 oz"),
            ("convert 72 F to C", "22.22222222 °C"),
            ("2 to the power of 8", "256"),
        ] {
            assert_eq!(answer(text, Language::English), expected, "{text}");
        }
    }

    #[test]
    fn hostile_input() {
        for text in [
            "((((((((((((((((((((((((((((((1",
            "9^9^9",
            "1..2",
            "%%%",
            "- - - -",
            "√√√√",
            "1e5",
            "10^400",
            "𝟙 + 1",
            "ß in ß",
        ] {
            let _ = answer(text, Language::German);
        }
        let deep = "(".repeat(150) + "1" + &")".repeat(149);
        assert_eq!(answer(&deep, Language::German), "-");
    }
}
