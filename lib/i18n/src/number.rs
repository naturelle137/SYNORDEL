//! Numbers with grouping, shares and amounts of data.

use crate::Locale;
use alloc::format;
use alloc::string::String;

/// Between number and unit: they stay on one line.
const NARROW_SPACE: char = '\u{A0}';

impl Locale {
    /// Whole number in groups of three: `12.480` or `12,480`.
    pub fn number(&self, value: i64) -> String {
        self.group(&format!("{value}"))
    }

    /// Fixed number of digits after the decimal sign.
    pub fn decimal(&self, value: f64, digits: usize) -> String {
        if !value.is_finite() {
            return String::from("–");
        }
        self.group(&format!("{value:.digits$}"))
    }

    /// Share of 1 as whole per cent.
    pub fn percent(&self, share: f64) -> String {
        let mut text = self.decimal(share * 100.0, 0);
        // German sets a space, English does not.
        if let Some(space) = self.pick(Some(NARROW_SPACE), None) {
            text.push(space);
        }
        text.push('%');
        text
    }

    /// Amount of data in decimal units, as storage is sold: `4,2 MB`.
    pub fn size(&self, bytes: u64) -> String {
        self.scaled(bytes, 1000, &["B", "kB", "MB", "GB", "TB", "PB", "EB"])
    }

    /// Amount of memory in binary units: `3,9 GiB`.
    pub fn memory(&self, bytes: u64) -> String {
        self.scaled(
            bytes,
            1024,
            &["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"],
        )
    }

    fn scaled(&self, amount: u64, step: u64, units: &[&str]) -> String {
        let mut unit = 0;
        let mut whole = 1u64;
        // The next unit starts where rounding would show 1000 of this one.
        while unit + 1 < units.len() && amount as u128 * 2 >= whole as u128 * 1999 {
            unit += 1;
            whole *= step;
        }
        let value = amount as f64 / whole as f64;
        let digits = (unit > 0 && value < 9.95) as usize;
        let mut text = self.decimal(value, digits);
        text.push(NARROW_SPACE);
        text.push_str(units[unit]);
        text
    }

    /// Sets the separators in the plain form `-1234.5`.
    fn group(&self, plain: &str) -> String {
        let (group, point) = self.pick(('.', ','), (',', '.'));
        let (sign, plain) = match plain.strip_prefix('-') {
            // "-0" is what rounding leaves of small negative numbers.
            Some(rest) if rest.contains(|c: char| ('1'..='9').contains(&c)) => ("-", rest),
            Some(rest) => ("", rest),
            None => ("", plain),
        };
        let (whole, fraction) = match plain.split_once('.') {
            Some((whole, fraction)) => (whole, Some(fraction)),
            None => (plain, None),
        };
        let mut text = String::from(sign);
        for (at, digit) in whole.chars().enumerate() {
            if at > 0 && (whole.len() - at).is_multiple_of(3) {
                text.push(group);
            }
            text.push(digit);
        }
        if let Some(fraction) = fraction {
            text.push(point);
            text.push_str(fraction);
        }
        text
    }
}

#[cfg(test)]
mod tests {
    use crate::{Language, Locale};

    const DE: Locale = Locale::new(Language::German);
    const EN: Locale = Locale::new(Language::English);

    #[test]
    fn numbers() {
        assert_eq!(DE.number(1_234_567), "1.234.567");
        assert_eq!(EN.number(-1234), "-1,234");
        assert_eq!(DE.number(999), "999");
        assert_eq!(EN.number(i64::MIN), "-9,223,372,036,854,775,808");
        assert_eq!(DE.decimal(1234.56, 1), "1.234,6");
        assert_eq!(DE.decimal(-0.01, 1), "0,0");
        assert_eq!(DE.decimal(f64::NAN, 1), "–");
        assert_eq!(DE.percent(0.423), "42\u{a0}%");
        assert_eq!(EN.percent(1.0), "100%");
    }

    #[test]
    fn sizes_change_the_unit_where_the_number_would_get_long() {
        for (bytes, de) in [
            (0, "0 B"),
            (999, "999 B"),
            (1000, "1,0 kB"),
            (4_240_000, "4,2 MB"),
            (9_960_000, "10 MB"),
            (999_400, "999 kB"),
            (999_600, "1,0 MB"),
            (u64::MAX, "18 EB"),
        ] {
            assert_eq!(DE.size(bytes).replace('\u{a0}', " "), de);
        }
        assert_eq!(EN.memory(4 << 30), "4.0\u{a0}GiB");
        assert_eq!(EN.memory(1536 << 20), "1.5\u{a0}GiB");
    }
}
