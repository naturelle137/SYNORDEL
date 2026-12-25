//! SNTP (RFC 4330): the question, the answer, and which answer may set the
//! clock.

/// Both messages without extensions.
pub const LENGTH: usize = 48;
/// Seconds between 1900, where the time of the protocol begins, and 1970.
const EPOCH: i64 = 2_208_988_800;
const SECOND: i64 = 1_000_000_000;
/// No honest clock shows a time before this: 2026-01-01.
pub const EARLIEST: i64 = 1_767_225_600 * SECOND;
/// Nor after this: 2100-01-01.
pub const LATEST: i64 = 4_102_444_800 * SECOND;
/// A clock that shows a plausible time is not moved further than this.
pub const LARGEST_STEP: i64 = 24 * 3600 * SECOND;

/// A question. `cookie` comes back in the answer; it is random rather than
/// the time, which is nobody's business.
pub fn request(cookie: [u8; 8]) -> [u8; LENGTH] {
    let mut message = [0; LENGTH];
    // Version 4, a client
    message[0] = 0x23;
    message[40..48].copy_from_slice(&cookie);
    message
}

/// Why an answer does not count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Too short, not an answer of a server, or not to this question.
    NotAnAnswer,
    /// The server does not know the time itself.
    Unsynchronised,
    /// A time or a step that cannot be true.
    Implausible,
}

/// The server's time when it sent `answer`, nanoseconds since 1970.
pub fn parse(answer: &[u8], cookie: [u8; 8]) -> Result<i64, Refusal> {
    let answer: &[u8; LENGTH] = answer.first_chunk().ok_or(Refusal::NotAnAnswer)?;
    let version = answer[0] >> 3 & 7;
    if answer[0] & 7 != 4 || !(3..=4).contains(&version) || answer[24..32] != cookie {
        return Err(Refusal::NotAnAnswer);
    }
    // Leap indicator 3: not synchronised. Stratum 0: the server says why not.
    if answer[0] >> 6 == 3 || !(1..=15).contains(&answer[1]) {
        return Err(Refusal::Unsynchronised);
    }
    let word = |at: usize| {
        u32::from_be_bytes([answer[at], answer[at + 1], answer[at + 2], answer[at + 3]])
    };
    let (seconds, fraction) = (word(40), word(44));
    if seconds == 0 {
        return Err(Refusal::Unsynchronised);
    }
    // The counter begins again in 2036; before 1968 nobody asks.
    let era = i64::from(seconds >> 31 == 0) << 32;
    let unix = i64::from(seconds) + era - EPOCH;
    Ok(unix * SECOND + ((i64::from(fraction) * SECOND) >> 32))
}

/// Whether a clock that shows `now` may be set to `then`.
pub fn check(now: i64, then: i64) -> Result<(), Refusal> {
    let plausible = |time: i64| (EARLIEST..LATEST).contains(&time);
    let far = plausible(now) && now.abs_diff(then) > LARGEST_STEP as u64;
    match plausible(then) && !far {
        true => Ok(()),
        false => Err(Refusal::Implausible),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COOKIE: [u8; 8] = [1, 2, 3, 4, 5, 6, 7, 8];

    fn answer(seconds: u32) -> [u8; LENGTH] {
        let mut answer = [0; LENGTH];
        answer[0] = 0x24;
        answer[1] = 2;
        answer[24..32].copy_from_slice(&COOKIE);
        answer[40..44].copy_from_slice(&seconds.to_be_bytes());
        answer[44] = 0x80;
        answer
    }

    #[test]
    fn the_time_of_an_answer() {
        // 2026-12-25 00:00:00 UTC is 1798156800.
        let seconds = (1_798_156_800 + EPOCH) as u32;
        let time = 1_798_156_800 * SECOND + SECOND / 2;
        assert_eq!(parse(&answer(seconds), COOKIE), Ok(time));
        // After the counter has begun again.
        let later = (2_200_000_000 + EPOCH - (1 << 32)) as u32;
        assert_eq!(
            parse(&answer(later), COOKIE).map(|t| t / SECOND),
            Ok(2_200_000_000)
        );
    }

    #[test]
    fn bad_answers_are_refused() {
        let good = answer(4_000_000_000);
        let changed = |at: usize, value: u8| {
            let mut answer = good;
            answer[at] = value;
            parse(&answer, COOKIE)
        };
        assert_eq!(parse(&good[..47], COOKIE), Err(Refusal::NotAnAnswer));
        assert_eq!(parse(&[], COOKIE), Err(Refusal::NotAnAnswer));
        assert_eq!(changed(0, 0x23), Err(Refusal::NotAnAnswer));
        assert_eq!(changed(0, 0x04), Err(Refusal::NotAnAnswer));
        assert_eq!(changed(24, 9), Err(Refusal::NotAnAnswer));
        assert_eq!(changed(0, 0xe4), Err(Refusal::Unsynchronised));
        assert_eq!(changed(1, 0), Err(Refusal::Unsynchronised));
        assert_eq!(changed(1, 16), Err(Refusal::Unsynchronised));
        assert_eq!(parse(&answer(0), COOKIE), Err(Refusal::Unsynchronised));
    }

    #[test]
    fn implausible_steps_are_refused() {
        let now = 1_798_156_800 * SECOND;
        let hour = 3600 * SECOND;
        assert_eq!(check(now, now + 23 * hour), Ok(()));
        assert_eq!(check(now, now - 23 * hour), Ok(()));
        assert_eq!(check(now, now + 25 * hour), Err(Refusal::Implausible));
        assert_eq!(check(now, now - 25 * hour), Err(Refusal::Implausible));
        assert_eq!(check(now, EARLIEST - 1), Err(Refusal::Implausible));
        assert_eq!(check(now, LATEST), Err(Refusal::Implausible));
        // A machine without a working clock takes any plausible time.
        assert_eq!(check(0, now), Ok(()));
        assert_eq!(check(0, 0), Err(Refusal::Implausible));
    }
}
