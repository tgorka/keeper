//! Dependency-free civil dates and UTC conflict stamps.

/// A wall-clock millisecond count as `(year, month, day, hour, minute, second)`.
///
/// Hand-rolled because `keeper-sync` deliberately has no `chrono`: the engine
/// is time-agnostic and takes wall-clock milliseconds from this port. The
/// civil-date arithmetic is Howard Hinnant's `days_from_civil` inverse, which
/// is exact for every date we can represent.
///
/// **One copy, shared by every caller that formats an instant.**
/// Two consumers now format an instant into words a person reads — the
/// conflict filename `in the sync engine` stamps and the `.trashinfo` stamp
/// `in the sync writer` writes — and they want different separators over the
/// identical decomposition. Two copies of a leap-year calculation is two
/// chances to get 2100 wrong, and only one of them would be found.
///
/// Takes whatever `ms` it is given and says nothing about its zone: the caller
/// decides whether it is handing over UTC or a local clock, because the two
/// consumers genuinely differ (a conflict filename must be comparable across
/// machines; a `DeletionDate` is defined as local time).
pub fn civil_from_unix_ms(ms: i64) -> (i64, u32, u32, u32, u32, u32) {
    let secs = ms.div_euclid(1_000);
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (hour, minute, second) = (tod / 3_600, (tod % 3_600) / 60, tod % 60);

    // Shift the epoch to 0000-03-01 so leap days land at the end of the cycle.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = era * 400 + yoe + i64::from(month <= 2);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    (
        year,
        month as u32,
        day as u32,
        hour as u32,
        minute as u32,
        second as u32,
    )
}

/// UTC `yyyymmdd-hhmmss` for a conflict filename.
///
/// UTC deliberately, unlike the `.trashinfo` `DeletionDate`
/// the sync writer writes: this name has to sort and compare the same
/// on both machines that produced the conflict, and a local stamp would put
/// two names an hour apart on one event.
///
/// The civil-date arithmetic itself is
/// [`civil_from_unix_ms`], which is where it lives now that
/// two modules format an instant into words.
pub fn conflict_stamp(now_ms: i64) -> String {
    let (year, month, day, hh, mm, ss) = civil_from_unix_ms(now_ms);
    format!("{year:04}{month:02}{day:02}-{hh:02}{mm:02}{ss:02}")
}

/// Milliseconds since the Unix epoch for an RFC 3339 stamp, or `None` when the
/// stamp is not one.
///
/// The manifest records `startedAt`/`endedAt` as RFC 3339 with the offset the
/// machine was in (Story 21.5), because a session folder is portable text. The
/// archive needs an *instant* — 42.2 filters a date range on it and 42.3 orders
/// by it — and lexicographic ordering of stamps carrying different offsets is
/// subtly wrong, so the column is an integer and this is the conversion.
/// No crate that needs it takes a date dependency, so the arithmetic is here;
/// the parse is positional because RFC 3339's date-time is fixed-width by
/// specification.
///
/// An offset (`Z` or `±HH:MM`/`±HHMM`) is REQUIRED: without one the stamp names
/// no instant, and guessing UTC would silently move a recording by hours. Such a
/// stamp yields `None`, and the column stores the missing value as missing.
/// Fractional seconds of any length are accepted and truncated — never rounded —
/// to milliseconds. The day is checked against the real length of its month
/// (leap years included) rather than a flat `1..=31`, because
/// [`days_from_civil`] is a closed-form identity that would otherwise roll an
/// impossible date such as `2026-02-30` forward to March 2 and store an instant
/// the recording never happened at. Nothing a caller can pass makes this
/// function panic: a stamp it does not recognise — including one whose offset
/// tail is not ASCII — is `None`, so the offset is read byte-wise instead of by
/// slicing a `&str` at positions that may not be char boundaries.
pub fn epoch_ms_from_rfc3339(stamp: &str) -> Option<i64> {
    let bytes = stamp.as_bytes();
    if bytes.len() < 19 {
        return None;
    }
    if bytes[4] != b'-' || bytes[7] != b'-' || bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    if !matches!(bytes[10], b'T' | b't' | b' ') {
        return None;
    }
    let field = |from: usize, to: usize| -> Option<i64> {
        let slice = stamp.get(from..to)?;
        if !slice.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        slice.parse::<i64>().ok()
    };
    let (year, month, day) = (field(0, 4)?, field(5, 7)?, field(8, 10)?);
    let (hour, minute, second) = (field(11, 13)?, field(14, 16)?, field(17, 19)?);
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
        return None;
    }
    // A leap second (`:60`) is a real RFC 3339 value; it lands on the next
    // second rather than being refused.
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let mut rest = stamp.get(19..)?;
    let mut millis = 0i64;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction
            .as_bytes()
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count();
        if digits == 0 {
            return None;
        }
        // Millisecond precision is what the column stores; anything finer is
        // truncated rather than rounded, so the value never moves forward past
        // an instant that did happen. The loop is bounded by the *digit run*,
        // not by three bytes of whatever follows the dot: `…00.5Z` has one
        // digit, and reading a second byte would fold the `Z` (or, worse, the
        // `+` of an offset) into the milliseconds.
        for (place, digit) in fraction.bytes().take(digits.min(3)).enumerate() {
            millis += i64::from(digit - b'0') * 10i64.pow(2 - place as u32);
        }
        rest = fraction.get(digits..)?;
    }
    let offset_ms = match rest.as_bytes() {
        [b'Z' | b'z'] => 0,
        [sign @ (b'+' | b'-'), tail @ ..] => {
            // Byte patterns, not `&str` slicing: `tail.len()` is a *byte*
            // length, so a multi-byte tail (`+€1` is four bytes) would make
            // `&tail[0..2]` panic on a char boundary in a function documented to
            // answer `None` for anything that is not a stamp.
            let [h_tens, h_ones, m_tens, m_ones] = match tail {
                [h_tens, h_ones, b':', m_tens, m_ones] | [h_tens, h_ones, m_tens, m_ones] => {
                    [h_tens, h_ones, m_tens, m_ones]
                }
                _ => return None,
            };
            let two_digits = |tens: u8, ones: u8| -> Option<i64> {
                if !tens.is_ascii_digit() || !ones.is_ascii_digit() {
                    return None;
                }
                Some(i64::from(tens - b'0') * 10 + i64::from(ones - b'0'))
            };
            let hours = two_digits(*h_tens, *h_ones)?;
            let minutes = two_digits(*m_tens, *m_ones)?;
            if hours > 23 || minutes > 59 {
                return None;
            }
            let magnitude = (hours * 60 + minutes) * 60_000;
            if *sign == b'-' {
                -magnitude
            } else {
                magnitude
            }
        }
        // No offset names no instant, and this module refuses to invent one.
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    Some(days * 86_400_000 + (hour * 3_600 + minute * 60 + second) * 1_000 + millis - offset_ms)
}

/// Days from 1970-01-01 for a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`, the standard branch-free formulation).
///
/// keeper-core's `notes::query` carries the same eight lines for its `date:`
/// predicate: a closed-form identity with a test on both sides cannot drift.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = (if y >= 0 { y } else { y - 399 }) / 400;
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The number of days in `month` of `year`, proleptic Gregorian.
///
/// The stamp parser needs this because a flat `1..=31` day check lets
/// `2026-02-30` and `2023-02-29` through, and [`days_from_civil`] is a
/// closed-form identity with no notion of an invalid date: it rolls such a day
/// forward (`2026-02-30` becomes March 2) rather than refusing it. A silently
/// shifted instant in the column 42.2 range-filters and 42.3 orders by is worse
/// than a missing one, so an impossible day is refused at the parse.
///
/// keeper-core's `notes::query` carries these same five arms, as it does those of
/// [`days_from_civil`]: the leap rule is fixed for all time and tested on both
/// sides.
fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        // The Gregorian leap rule in full: every fourth year is long, except
        // centuries, except every fourth century — 1900 and 2100 are short,
        // 2000 is not.
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        // The month is range-checked before this is ever called; a month that
        // does not exist has no days, which refuses the date either way.
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::{conflict_stamp, days_from_civil, days_in_month, epoch_ms_from_rfc3339};

    #[test]
    fn conflict_stamps_are_correct_utc_civil_dates() {
        // Hand-rolled civil-date arithmetic is exactly the kind of code that is
        // silently wrong for years, so pin real epochs including a leap day and
        // the pre-epoch direction.
        assert_eq!(conflict_stamp(0), "19700101-000000");
        assert_eq!(conflict_stamp(1_000), "19700101-000001");
        assert_eq!(conflict_stamp(951_782_400_000), "20000229-000000");
        assert_eq!(conflict_stamp(1_709_164_800_000), "20240229-000000");
        assert_eq!(conflict_stamp(1_753_444_800_000), "20250725-120000");
        // A clock before the epoch must not produce a negative-looking name.
        assert_eq!(conflict_stamp(-1_000), "19691231-235959");
    }

    #[test]
    fn rfc3339_stamps_parse_to_epoch_milliseconds() {
        assert_eq!(epoch_ms_from_rfc3339("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            epoch_ms_from_rfc3339("2026-08-08T12:00:00Z"),
            // 20 673 days from the epoch to 2026-08-08, plus twelve hours.
            Some(1_786_190_400_000)
        );
        // Before the epoch the value is negative; the last second of 1969 is one
        // second short of zero. Nothing in the arithmetic clamps at the epoch.
        assert_eq!(epoch_ms_from_rfc3339("1969-12-31T23:59:59Z"), Some(-1_000));
        assert_eq!(
            epoch_ms_from_rfc3339("1900-01-01T00:00:00Z"),
            Some(-2_208_988_800_000)
        );
        // A leap second is a real RFC 3339 value and lands on the next second
        // rather than being refused: 11:59:60 is noon.
        assert_eq!(
            epoch_ms_from_rfc3339("2026-08-08T11:59:60Z"),
            Some(1_786_190_400_000)
        );
        // The date/time separator is `T`, `t` or a space, and `Z` may be either
        // case; all three name the same instant as the canonical spelling.
        for spelling in [
            "2026-08-08t12:00:00Z",
            "2026-08-08 12:00:00Z",
            "2026-08-08T12:00:00z",
        ] {
            assert_eq!(
                epoch_ms_from_rfc3339(spelling),
                Some(1_786_190_400_000),
                "{spelling}"
            );
        }
        // A stamp with no offset names no instant, and is refused rather than
        // guessed at.
        assert_eq!(epoch_ms_from_rfc3339("2026-08-08T12:00:00"), None);
        for bad in [
            "",
            "2026-08-08",
            "2026-13-08T12:00:00Z",
            "2026-00-08T12:00:00Z",
            "2026-08-08T24:00:00Z",
            "2026-08-08T12:60:00Z",
            "2026-08-08T12:00:61Z",
            "2026-08-08T12:00:00.Z",
            "2026-08-08T12:00:00+1:00",
            "2026-08-08T12:00:00+24:00",
            "2026-08-08T12:00:00+01:60",
            "2026-08-08T12:00:00+01:0",
            "2026-08-08T12:00:00Zulu",
            "2026/08/08T12:00:00Z",
            "not a timestamp at all",
        ] {
            assert_eq!(epoch_ms_from_rfc3339(bad), None, "{bad}");
        }
    }

    /// Offsets carry a sign, and the sign has a direction: a stamp written at
    /// `+02:00` happened two hours *earlier* in UTC than its wall clock reads,
    /// so the offset is subtracted from the epoch value. Every case here asserts
    /// the absolute instant rather than equality with another parse, because two
    /// parses that are wrong in the same direction agree with each other.
    #[test]
    fn rfc3339_offsets_are_subtracted_from_the_epoch_value_in_both_spellings() {
        const NOON: i64 = 1_786_190_400_000;
        for spelling in [
            "2026-08-08T12:00:00Z",
            "2026-08-08T14:00:00+02:00",
            "2026-08-08T14:00:00+0200",
            "2026-08-08T07:00:00-05:00",
            "2026-08-08T07:00:00-0500",
            "2026-08-08T23:45:00+11:45",
            "2026-08-08T11:30:00-00:30",
            "2026-08-08T12:00:00+00:00",
        ] {
            assert_eq!(epoch_ms_from_rfc3339(spelling), Some(NOON), "{spelling}");
        }
    }

    /// Fractional seconds are truncated to milliseconds, and the digit run is
    /// what gets read: a one-digit fraction is tenths, not tenths plus whatever
    /// byte happens to follow the digit. Reading a fixed three bytes past the dot
    /// folded the trailing `Z` into the value (`.5Z` became 920 ms) and made a
    /// one-digit fraction in front of a `+HH:MM` offset underflow on `b'+'`.
    #[test]
    fn rfc3339_fractional_seconds_read_only_the_digit_run_and_truncate() {
        const NOON: i64 = 1_786_190_400_000;
        for (stamp, expected) in [
            ("2026-08-08T12:00:00.5Z", NOON + 500),
            ("2026-08-08T12:00:00.05Z", NOON + 50),
            ("2026-08-08T12:00:00.12Z", NOON + 120),
            ("2026-08-08T12:00:00.281Z", NOON + 281),
            ("2026-08-08T12:00:00.2817Z", NOON + 281),
            ("2026-08-08T12:00:00.999999999Z", NOON + 999),
            ("2026-08-08T12:00:00.0009Z", NOON),
            ("2026-08-08T12:00:00.5z", NOON + 500),
            // The panic case: one fractional digit and then a signed offset.
            ("2026-08-08T13:00:00.5+01:00", NOON + 500),
            ("2026-08-08T13:00:00.5+0100", NOON + 500),
            ("2026-08-08T11:00:00.25-01:00", NOON + 250),
            ("2026-08-08T13:00:00.2817+01:00", NOON + 281),
        ] {
            assert_eq!(epoch_ms_from_rfc3339(stamp), Some(expected), "{stamp}");
        }
        // A dot with no digits after it is not a fraction.
        assert_eq!(epoch_ms_from_rfc3339("2026-08-08T12:00:00.+01:00"), None);
    }

    /// The offset is parsed byte-wise, so a tail that is not ASCII answers `None`
    /// like any other unrecognised stamp. Slicing the tail as a `&str` by byte
    /// offsets panicked instead — `+€1` is four bytes, so it took the `±HHMM`
    /// branch and cut the euro sign in half — and this function is documented to
    /// refuse, never to panic, whatever `&str` a manifest hands it.
    #[test]
    fn rfc3339_offset_tails_that_are_not_ascii_are_refused_rather_than_panicking() {
        for bad in [
            "2026-08-08T12:00:00+\u{20ac}1",
            "2026-08-08T12:00:00-\u{20ac}1",
            "2026-08-08T12:00:00.5+\u{20ac}1",
            "2026-08-08T12:00:00+0\u{20ac}",
            "2026-08-08T12:00:00+\u{20ac}:1",
            "2026-08-08T12:00:00+\u{fc}12",
            "2026-08-08T12:00:00+01:\u{fc}",
            "2026-08-08T12:00:00\u{20ac}",
        ] {
            assert_eq!(epoch_ms_from_rfc3339(bad), None, "{bad}");
        }
    }

    /// A day is only valid inside its own month. A flat `1..=31` check let
    /// `2026-02-30` through, and [`days_from_civil`] has no notion of an invalid
    /// date — it rolled that day forward to March 2 and stored an instant the
    /// recording never happened at, in the column 42.2 range-filters and 42.3
    /// orders by.
    #[test]
    fn rfc3339_days_are_validated_against_the_length_of_their_own_month() {
        for bad in [
            "2026-02-30T12:00:00Z",
            "2026-02-29T12:00:00Z",
            "2023-02-29T12:00:00Z",
            "2026-04-31T12:00:00Z",
            "2026-06-31T12:00:00Z",
            "2026-09-31T12:00:00Z",
            "2026-11-31T12:00:00Z",
            "2026-08-32T12:00:00Z",
            "2026-08-00T12:00:00Z",
            // Centuries are short unless they divide by 400.
            "1900-02-29T12:00:00Z",
            "2100-02-29T12:00:00Z",
        ] {
            assert_eq!(epoch_ms_from_rfc3339(bad), None, "{bad}");
        }
        // The days that do exist still parse, to their own instants.
        assert_eq!(
            epoch_ms_from_rfc3339("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(
            epoch_ms_from_rfc3339("2000-02-29T00:00:00Z"),
            Some(951_782_400_000)
        );
        assert_eq!(
            epoch_ms_from_rfc3339("2026-01-31T00:00:00Z"),
            Some(1_769_817_600_000)
        );
        assert_eq!(
            epoch_ms_from_rfc3339("2026-04-30T00:00:00Z"),
            Some(1_777_507_200_000)
        );
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2023, 2), 28);
        assert_eq!(days_in_month(1900, 2), 28);
        assert_eq!(days_in_month(2000, 2), 29);
        assert_eq!(days_in_month(2026, 4), 30);
        assert_eq!(days_in_month(2026, 12), 31);
    }

    /// Absolute day numbers, not differences: a constant offset error in
    /// [`days_from_civil`] cancels out of any subtraction of two of its results,
    /// so every case here names the day number it must produce. The years are
    /// chosen to evaluate the terms that exist for them — 1900 for `yoe / 100`,
    /// 2000 for the 400-year era, and years at or below zero for the `y < 0`
    /// branch that no test reached before.
    #[test]
    fn days_from_civil_matches_known_day_numbers_on_both_sides_of_the_epoch() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(days_from_civil(1969, 12, 31), -1);
        assert_eq!(days_from_civil(1900, 1, 1), -25_567);
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        assert_eq!(days_from_civil(2024, 2, 29), 19_782);
        assert_eq!(days_from_civil(2026, 8, 8), 20_673);
        // The era term's own anchor, and the two dates either side of it that
        // take the `y - 399` path.
        assert_eq!(days_from_civil(0, 3, 1), -719_468);
        assert_eq!(days_from_civil(0, 1, 1), -719_528);
        assert_eq!(days_from_civil(-1, 3, 1), -719_834);
    }
}
