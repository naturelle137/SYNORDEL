//! Calendar to UNIX time.

/// Seconds since 1970-01-01 UTC; `None` for impossible dates and dates
/// before 1970. `offset_minutes`: UTC = local time + offset (UEFI rule).
pub fn unix(date: (u16, u8, u8), time: (u8, u8, u8), offset_minutes: i16) -> Option<u64> {
    let (year, month, day) = (i64::from(date.0), i64::from(date.1), i64::from(date.2));
    if !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Years start in March, so the leap day is the last day of a year.
    let shifted = if month > 2 { month - 3 } else { month + 9 };
    let year = if month > 2 { year } else { year - 1 };
    let day_of_year = (153 * shifted + 2) / 5 + day - 1;
    let days = year * 365 + year / 4 - year / 100 + year / 400 + day_of_year - 719_468;
    let seconds = i64::from(time.0) * 3600 + i64::from(time.1) * 60 + i64::from(time.2);
    u64::try_from(days * 86_400 + seconds + i64::from(offset_minutes) * 60).ok()
}

#[cfg(test)]
mod tests {
    use super::unix;

    #[test]
    fn known_dates() {
        assert_eq!(unix((1970, 1, 1), (0, 0, 0), 0), Some(0));
        assert_eq!(unix((2000, 2, 29), (12, 0, 0), 0), Some(951_825_600));
        assert_eq!(unix((2026, 12, 23), (8, 30, 15), 0), Some(1_798_014_615));
        // 09:30 in Berlin is 08:30 UTC
        assert_eq!(unix((2026, 12, 23), (9, 30, 15), -60), Some(1_798_014_615));
        assert_eq!(unix((0, 0, 0), (0, 0, 0), 0), None);
        assert_eq!(unix((2026, 13, 1), (0, 0, 0), 0), None);
    }
}
