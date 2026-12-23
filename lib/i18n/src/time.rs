//! Dates and times. Moments are nanoseconds since 1970-01-01 UTC, as in the
//! contracts.

use crate::Locale;
use alloc::format;
use alloc::string::String;

const SECOND: i64 = 1_000_000_000;
const DAY_SECONDS: i64 = 86_400;

/// Difference of local time to UTC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Zone {
    #[default]
    Utc,
    /// Minutes east of UTC.
    Fixed(i16),
    /// CET and CEST with the change rule of the European Union.
    CentralEurope,
}

impl Zone {
    /// Seconds to add to UTC at the moment `utc` (seconds since 1970).
    fn offset(self, utc: i64) -> i64 {
        match self {
            Self::Utc => 0,
            Self::Fixed(minutes) => minutes as i64 * 60,
            Self::CentralEurope => {
                // Last Sundays of March and October, 01:00 UTC.
                let year = civil(utc.div_euclid(DAY_SECONDS)).0;
                let change = |month| {
                    let last = days(year, month, 31);
                    let sunday = last - (last + 4).rem_euclid(7);
                    sunday * DAY_SECONDS + 3600
                };
                let summer = (change(3)..change(10)).contains(&utc);
                if summer { 7200 } else { 3600 }
            }
        }
    }
}

/// Local calendar date and time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct DateTime {
    pub year: i64,
    /// 1–12
    pub month: u8,
    /// 1–31
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

/// Days since 1970 of a date in the proleptic Gregorian calendar.
fn days(year: i64, month: u8, day: u8) -> i64 {
    // Years starting in March put the leap day at the end.
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let shifted = (month as i64 + 9) % 12;
    let of_year = (153 * shifted + 2) / 5 + day as i64 - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day; the inverse of [`days`].
fn civil(days: i64) -> (i64, u8, u8) {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let of_era = shifted.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let part = (5 * of_year + 2) / 153;
    let day = (of_year - (153 * part + 2) / 5 + 1) as u8;
    let month = if part < 10 { part + 3 } else { part - 9 } as u8;
    (year + era * 400 + (month <= 2) as i64, month, day)
}

impl DateTime {
    pub fn new(time: i64, zone: Zone) -> Self {
        let utc = time.div_euclid(SECOND);
        let local = utc + zone.offset(utc);
        let (year, month, day) = civil(local.div_euclid(DAY_SECONDS));
        let seconds = local.rem_euclid(DAY_SECONDS);
        Self {
            year,
            month,
            day,
            hour: (seconds / 3600) as u8,
            minute: (seconds / 60 % 60) as u8,
            second: (seconds % 60) as u8,
        }
    }

    fn day_number(&self) -> i64 {
        days(self.year, self.month, self.day)
    }

    /// 0 = Monday … 6 = Sunday.
    pub fn weekday(&self) -> u8 {
        (self.day_number() + 3).rem_euclid(7) as u8
    }
}

const MONTHS: [[&str; 12]; 2] = [
    [
        "Januar",
        "Februar",
        "März",
        "April",
        "Mai",
        "Juni",
        "Juli",
        "August",
        "September",
        "Oktober",
        "November",
        "Dezember",
    ],
    [
        "January",
        "February",
        "March",
        "April",
        "May",
        "June",
        "July",
        "August",
        "September",
        "October",
        "November",
        "December",
    ],
];
const MONTHS_SHORT: [[&str; 12]; 2] = [
    [
        "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.",
        "Dez.",
    ],
    [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ],
];
const WEEKDAYS: [[&str; 7]; 2] = [
    [
        "Montag",
        "Dienstag",
        "Mittwoch",
        "Donnerstag",
        "Freitag",
        "Samstag",
        "Sonntag",
    ],
    [
        "Monday",
        "Tuesday",
        "Wednesday",
        "Thursday",
        "Friday",
        "Saturday",
        "Sunday",
    ],
];

impl Locale {
    pub fn local(&self, time: i64) -> DateTime {
        DateTime::new(time, self.zone)
    }

    pub fn weekday(&self, time: i64) -> &'static str {
        WEEKDAYS[self.language as usize][self.local(time).weekday() as usize]
    }

    /// `23. Dezember 2026` or `23 December 2026`.
    pub fn date(&self, time: i64) -> String {
        let at = self.local(time);
        let month = MONTHS[self.language as usize][at.month as usize - 1];
        let dot = self.pick(".", "");
        format!("{}{dot} {month} {}", at.day, at.year)
    }

    /// `23. Dez. 2026` or `23 Dec 2026`. A name for the month, because the
    /// order of day and month in figures depends on the country.
    pub fn date_short(&self, time: i64) -> String {
        let at = self.local(time);
        let month = MONTHS_SHORT[self.language as usize][at.month as usize - 1];
        let dot = self.pick(".", "");
        format!("{}{dot} {month} {}", at.day, at.year)
    }

    /// `09:05`
    pub fn time(&self, time: i64) -> String {
        let at = self.local(time);
        format!("{:02}:{:02}", at.hour, at.minute)
    }

    pub fn date_time(&self, time: i64) -> String {
        format!("{}, {}", self.date_short(time), self.time(time))
    }

    /// How long ago `then` was, as precise as it matters: minutes and hours,
    /// then yesterday and weekdays with the time, then the date.
    pub fn relative(&self, then: i64, now: i64) -> String {
        let seconds = now.saturating_sub(then).div_euclid(SECOND);
        let (at, today) = (self.local(then), self.local(now));
        let days_ago = today.day_number() - at.day_number();
        // Clocks of two sources differ a little; the near future is now.
        if (-60..45).contains(&seconds) {
            return String::from(self.pick("gerade eben", "just now"));
        }
        if (0..3570).contains(&seconds) {
            let minutes = ((seconds + 30) / 60).max(1);
            return match self.pick(0, 1) {
                0 if minutes == 1 => String::from("vor 1 Minute"),
                0 => format!("vor {minutes} Minuten"),
                _ if minutes == 1 => String::from("1 minute ago"),
                _ => format!("{minutes} minutes ago"),
            };
        }
        if seconds >= 0 && days_ago == 0 {
            let hours = (seconds + 1800) / 3600;
            return match self.pick(0, 1) {
                0 if hours == 1 => String::from("vor 1 Stunde"),
                0 => format!("vor {hours} Stunden"),
                _ if hours == 1 => String::from("1 hour ago"),
                _ => format!("{hours} hours ago"),
            };
        }
        match days_ago {
            0 => format!("{}, {}", self.pick("heute", "today"), self.time(then)),
            1 => format!("{}, {}", self.pick("gestern", "yesterday"), self.time(then)),
            2..7 => format!("{}, {}", self.weekday(then), self.time(then)),
            _ => self.date_short(then),
        }
    }

    /// Length of time in its two largest units: `3 min 20 s`.
    pub fn duration(&self, nanoseconds: u64) -> String {
        let milliseconds = nanoseconds / 1_000_000;
        let seconds = milliseconds / 1000;
        let (days, hours, minutes) = (seconds / 86_400, seconds / 3600 % 24, seconds / 60 % 60);
        let day = self.pick("T", "d");
        let two = |a: u64, unit: &str, b: u64, small: &str| match b {
            0 => format!("{a}\u{a0}{unit}"),
            _ => format!("{a}\u{a0}{unit} {b}\u{a0}{small}"),
        };
        match () {
            _ if days > 0 => two(days, day, hours, "h"),
            _ if hours > 0 => two(hours, "h", minutes, "min"),
            _ if minutes > 0 => two(minutes, "min", seconds % 60, "s"),
            _ if seconds >= 10 || milliseconds.is_multiple_of(1000) && seconds > 0 => {
                format!("{seconds}\u{a0}s")
            }
            _ if seconds > 0 => {
                format!("{}\u{a0}s", self.decimal(milliseconds as f64 / 1000.0, 1))
            }
            _ => format!("{milliseconds}\u{a0}ms"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Language;

    const DE: Locale = Locale::new(Language::German).zone(Zone::CentralEurope);
    const EN: Locale = Locale::new(Language::English);

    fn at(year: i64, month: u8, day: u8, hour: i64, minute: i64) -> i64 {
        (days(year, month, day) * DAY_SECONDS + hour * 3600 + minute * 60) * SECOND
    }

    #[test]
    fn calendar_round_trip() {
        for day in (-800_000..800_000).step_by(37) {
            let (y, m, d) = civil(day);
            assert_eq!(days(y, m, d), day);
            assert!((1..=12).contains(&m) && (1..=31).contains(&d));
        }
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(days(2024, 2, 29) + 1), (2024, 3, 1));
        assert_eq!(DateTime::new(0, Zone::Utc).weekday(), 3);
    }

    #[test]
    fn summer_time() {
        let hour = |t| DateTime::new(t, Zone::CentralEurope).hour;
        // 2026: 29 March and 25 October.
        assert_eq!(hour(at(2026, 3, 29, 0, 59)), 1);
        assert_eq!(hour(at(2026, 3, 29, 1, 0)), 3);
        assert_eq!(hour(at(2026, 10, 25, 0, 59)), 2);
        assert_eq!(hour(at(2026, 10, 25, 1, 0)), 2);
        assert_eq!(hour(at(2026, 12, 23, 23, 30)), 0);
        assert_eq!(
            DateTime::new(at(2026, 1, 1, 0, 0), Zone::Fixed(-90)).hour,
            22
        );
    }

    #[test]
    fn dates() {
        let t = at(2026, 12, 23, 8, 5);
        assert_eq!(DE.date(t), "23. Dezember 2026");
        assert_eq!(EN.date(t), "23 December 2026");
        assert_eq!(DE.date_time(t), "23. Dez. 2026, 09:05");
        assert_eq!(DE.weekday(t), "Mittwoch");
    }

    #[test]
    fn relative_time() {
        let now = at(2026, 12, 23, 13, 0);
        let minutes = |m: i64| now - m * 60 * SECOND;
        for (then, de, en) in [
            (now + SECOND, "gerade eben", "just now"),
            (minutes(1), "vor 1 Minute", "1 minute ago"),
            (minutes(5), "vor 5 Minuten", "5 minutes ago"),
            (minutes(61), "vor 1 Stunde", "1 hour ago"),
            (minutes(180), "vor 3 Stunden", "3 hours ago"),
            (
                at(2026, 12, 22, 13, 0),
                "gestern, 14:00",
                "yesterday, 13:00",
            ),
            (at(2026, 12, 19, 8, 0), "Samstag, 09:00", "Saturday, 08:00"),
            (at(2026, 12, 2, 8, 0), "2. Dez. 2026", "2 Dec 2026"),
            (now + 3 * 3600 * SECOND, "heute, 17:00", "today, 16:00"),
            (at(2027, 1, 2, 8, 0), "2. Jan. 2027", "2 Jan 2027"),
        ] {
            assert_eq!(DE.relative(then, now), de);
            assert_eq!(EN.relative(then, now), en);
        }
    }

    #[test]
    fn durations() {
        let text = |ms: u64| DE.duration(ms * 1_000_000).replace('\u{a0}', " ");
        assert_eq!(text(12), "12 ms");
        assert_eq!(text(1500), "1,5 s");
        assert_eq!(text(2000), "2 s");
        assert_eq!(text(200_000), "3 min 20 s");
        assert_eq!(text(7_200_000), "2 h");
        assert_eq!(text(90_000_000), "1 T 1 h");
    }
}
