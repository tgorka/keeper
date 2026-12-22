//! Dates as this graph holds them: text in ISO form, which compares as such
//! (JS/AD-4). `date` and `datetime` write that form; a [`Duration`] moves
//! it, so “the last thirty days” can be asked for.
//!
//! A moment keeps the clock it was written by: an hour past midnight in
//! Warsaw is that day and hour 1, though in UTC it is the day before. Two
//! moments with their time stand to each other as they happen ([`instant`]),
//! whatever clock and however many digits each is written with; a moment
//! beside a day alone is of the day its own clock shows ([`beside`]).

use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

/// A length of time. Months and days have no fixed number of seconds, so
/// each is kept apart.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Duration {
    pub months: i64,
    pub days: i64,
    pub seconds: i64,
}

/// A day, and a time of it when the text had one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Moment {
    /// Days since 1970-01-01, by its own clock.
    pub day: i64,
    /// Milliseconds of that day, by its own clock.
    pub ms: Option<i64>,
    /// How many minutes that clock is ahead of UTC.
    pub zone: i64,
}

const DAY_MS: i64 = 86_400_000;
const MINUTE_MS: i64 = 60_000;
/// No date and no length of time is written longer, its zone's name
/// included.
const LONGEST: usize = 80;
/// Year 9999 and back as far: outside it no ISO text is written.
const FARTHEST: i64 = 2_932_896;

/// Days since 1970-01-01 of a date of the Gregorian calendar.
fn day_of(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year.rem_euclid(400);
    let of_year = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// Year, month and day of a day since 1970-01-01.
fn date_of(day: i64) -> (i64, i64, i64) {
    let day = day + 719_468;
    let era = day.div_euclid(146_097);
    let of_era = day.rem_euclid(146_097);
    let year = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year + year / 4 - year / 100);
    let shifted = (5 * of_year + 2) / 153;
    let month = if shifted < 10 {
        shifted + 3
    } else {
        shifted - 9
    };
    (
        year + era * 400 + i64::from(month <= 2),
        month,
        of_year - (153 * shifted + 2) / 5 + 1,
    )
}

fn month_days(year: i64, month: i64) -> i64 {
    let (next_year, next) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    day_of(next_year, next, 1) - day_of(year, month, 1)
}

/// `text`'s first `digits` digits as a number, and the rest.
fn digits(text: &str, digits: usize) -> Option<(i64, &str)> {
    let (head, rest) = (text.get(..digits)?, text.get(digits..)?);
    head.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| head.parse().ok())
        .flatten()
        .map(|n| (n, rest))
}

impl Moment {
    pub fn new(year: i64, month: i64, day: i64, ms: Option<i64>) -> Option<Self> {
        ((0..=9999).contains(&year)
            && (1..=12).contains(&month)
            && (1..=month_days(year, month)).contains(&day))
        .then(|| Self {
            day: day_of(year, month, day),
            ms,
            zone: 0,
        })
    }

    /// `ms` milliseconds after 1970 began, in UTC.
    pub fn at(ms: i64) -> Self {
        Self::by_clock(ms, 0)
    }

    /// The same, by a clock `zone` minutes ahead and as it shows it.
    fn by_clock(ms: i64, zone: i64) -> Self {
        Self {
            day: ms.div_euclid(DAY_MS),
            ms: Some(ms.rem_euclid(DAY_MS)),
            zone,
        }
        .near()
    }

    /// This moment by the clock `zone` minutes ahead. A day alone is that
    /// day by every clock.
    fn seen_from(self, zone: i64) -> Self {
        match self.ms {
            Some(_) => Self::by_clock(self.epoch_ms() + zone * MINUTE_MS, zone),
            None => Self { zone, ..self },
        }
    }

    /// Both by one clock: that of the first with a time.
    fn together(self, other: Self) -> (Self, Self) {
        let zone = if self.ms.is_some() { self } else { other }.zone;
        (self.seen_from(zone), other.seen_from(zone))
    }

    /// Kept where an ISO text can say it.
    fn near(self) -> Self {
        Self {
            day: self.day.clamp(-719_528, FARTHEST),
            ..self
        }
    }

    pub fn epoch_ms(self) -> i64 {
        self.day * DAY_MS + self.ms.unwrap_or(0) - self.zone * MINUTE_MS
    }

    /// `2026`, `2026-12`, `2026-12-22` or `20261222`, and after a `T` or a
    /// blank a time with its zone.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() > LONGEST {
            return None;
        }
        let (year, rest) = digits(text, 4)?;
        if rest.is_empty() {
            return Self::new(year, 1, 1, None);
        }
        let (dashed, rest) = match rest.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, rest),
        };
        let (month, rest) = digits(rest, 2)?;
        if rest.is_empty() && dashed {
            return Self::new(year, month, 1, None);
        }
        let rest = if dashed {
            rest.strip_prefix('-')?
        } else {
            rest
        };
        let (day, rest) = digits(rest, 2)?;
        let date = Self::new(year, month, day, None)?;
        if rest.is_empty() {
            return Some(date);
        }
        let (ms, zone) = clock_ms(rest.strip_prefix(['T', 't', ' '])?)?;
        Some(Self::by_clock(date.day * DAY_MS + ms, zone))
    }

    pub fn date_text(self) -> String {
        let (year, month, day) = date_of(self.day);
        format!("{year:04}-{month:02}-{day:02}")
    }

    /// The day and what its clock shows, always to the millisecond: with
    /// fewer digits some moments would stand before earlier ones. As bytes,
    /// since a range of dates asks for it at every node.
    fn clock(self) -> [u8; 23] {
        let mut out = *b"0000-00-00T00:00:00.000";
        let (year, month, day) = date_of(self.day);
        let ms = self.ms.unwrap_or(0);
        let seconds = ms / 1000;
        for (end, digits, mut n) in [
            (4, 4, year),
            (7, 2, month),
            (10, 2, day),
            (13, 2, seconds / 3600),
            (16, 2, seconds / 60 % 60),
            (19, 2, seconds % 60),
            (23, 3, ms % 1000),
        ] {
            for place in out[..end].iter_mut().rev().take(digits) {
                *place += u8::try_from(n % 10).unwrap_or(0);
                n /= 10;
            }
        }
        out
    }

    fn clock_text(self) -> String {
        self.clock().map(char::from).iter().collect()
    }

    pub fn text(self) -> String {
        if self.ms.is_none() {
            return self.date_text();
        }
        let (sign, ahead) = (if self.zone < 0 { '-' } else { '+' }, self.zone.abs());
        let clock = self.clock_text();
        if ahead == 0 {
            format!("{clock}Z")
        } else {
            format!("{clock}{sign}{:02}:{:02}", ahead / 60, ahead % 60)
        }
    }

    /// One part of it by name.
    pub fn part(self, name: &str) -> Option<i64> {
        let (year, month, day) = date_of(self.day);
        let ms = self.ms.unwrap_or(0);
        // Monday is 1.
        let weekday = (self.day + 3).rem_euclid(7) + 1;
        Some(match name {
            "year" => year,
            "quarter" => (month + 2) / 3,
            "month" => month,
            "week" => {
                // The week's Thursday says which year it belongs to.
                let thursday = self.day + 4 - weekday;
                (thursday - day_of(date_of(thursday).0, 1, 1)) / 7 + 1
            }
            "day" => day,
            "dayofweek" | "weekday" => weekday,
            "dayofyear" | "ordinalday" => self.day - day_of(year, 1, 1) + 1,
            "hour" => ms / 3_600_000,
            "minute" => ms / 60_000 % 60,
            "second" => ms / 1000 % 60,
            "millisecond" => ms % 1000,
            "epochseconds" => self.epoch_ms().div_euclid(1000),
            "epochmillis" => self.epoch_ms(),
            _ => return None,
        })
    }

    /// This moment moved by `duration`, `times` 1 or -1: months first, on
    /// the last day a shorter month has.
    pub fn shift(self, duration: Duration, times: i64) -> Option<Self> {
        let (year, month, day) = date_of(self.day);
        let months = (year * 12 + month - 1).checked_add(duration.months.checked_mul(times)?)?;
        let (year, month) = (months.div_euclid(12), months.rem_euclid(12) + 1);
        if !(0..=9999).contains(&year) {
            return None;
        }
        let day = day_of(year, month, day.min(month_days(year, month)));
        let day = day.checked_add(duration.days.checked_mul(times)?)?;
        let seconds = duration.seconds.checked_mul(times)?;
        let moved = if seconds == 0 {
            Self { day, ..self }
        } else {
            let ms = day
                .checked_mul(DAY_MS)?
                .checked_add(self.ms.unwrap_or(0))?
                .checked_add(seconds.checked_mul(1000)?)?;
            Self {
                day: ms.div_euclid(DAY_MS),
                ms: Some(ms.rem_euclid(DAY_MS)),
                ..self
            }
        };
        (moved.near() == moved).then_some(moved)
    }

    /// From this moment to `other`, in months, days and seconds.
    pub fn until(self, other: Self) -> Duration {
        let (one, two) = self.together(other);
        let (from, to, times) = if one.epoch_ms() <= two.epoch_ms() {
            (one, two, 1)
        } else {
            (two, one, -1)
        };
        let (y1, m1, d1) = date_of(from.day);
        let (y2, m2, d2) = date_of(to.day);
        let mut months = (y2 - y1) * 12 + m2 - m1;
        let moved = |months: i64| {
            from.shift(
                Duration {
                    months,
                    ..Duration::default()
                },
                1,
            )
            .unwrap_or(from)
        };
        // From 31 January to 28 February is no whole month yet.
        if d2 < d1 || moved(months).epoch_ms() > to.epoch_ms() {
            months -= 1;
        }
        let left = to.epoch_ms() - moved(months).epoch_ms();
        Duration {
            months: months * times,
            days: left / DAY_MS * times,
            seconds: left % DAY_MS / 1000 * times,
        }
    }

    /// The same in whole days alone.
    pub fn days_until(self, other: Self) -> Duration {
        let (from, to) = self.together(other);
        Duration {
            days: (to.epoch_ms() - from.epoch_ms()) / DAY_MS,
            ..Duration::default()
        }
    }
}

/// `text` when all of it is a day with its time, joined by a `T` or, where it
/// has seconds, by a blank: a title may begin with a day and an hour.
fn moment(text: &str) -> Option<Moment> {
    let bytes = text.as_bytes();
    if !(13..=LONGEST).contains(&bytes.len()) || (bytes[4], bytes[7]) != (b'-', b'-') {
        return None;
    }
    let seconds = || [13, 16].iter().all(|at| bytes.get(*at) == Some(&b':'));
    let formed = bytes[10] == b'T' || (bytes[10] == b' ' && seconds());
    formed.then(|| Moment::parse(text)).flatten()
}

/// The digits of a second that a moment's text has past the milliseconds.
fn finer(text: &str) -> &str {
    let fraction = text.split_once(['.', ',']).map_or("", |(_, after)| after);
    let end = fraction.find(|c: char| !c.is_ascii_digit());
    let digits = &fraction[..end.unwrap_or(fraction.len())];
    digits.get(3..).unwrap_or_default().trim_end_matches('0')
}

/// How two texts stand to each other under `<`. Two moments stand as they
/// happen; anything else as it is written.
///
/// Two rules, on purpose (JS/AD-4): `<`, `<=`, `>` and `>=` between a moment
/// and a day alone go by the moment's own clock, so a day holds every moment
/// written on it; `ORDER BY`, `min` and `max` need one order for all texts and
/// put a moment at its UTC instant ([`instant`]). They can differ for a moment
/// with an offset near midnight.
pub(crate) fn beside(a: &str, b: &str) -> Ordering {
    match (moment(a), moment(b)) {
        (Some(one), Some(two)) => {
            (one.epoch_ms().cmp(&two.epoch_ms())).then_with(|| finer(a).cmp(finer(b)))
        }
        (Some(a), None) => a.clock().as_slice().cmp(b.as_bytes()),
        (None, Some(b)) => a.as_bytes().cmp(b.clock().as_slice()),
        (None, None) => a.cmp(b),
    }
}

/// A moment with its time in the one spelling all of them have here: UTC, to
/// the millisecond and further only where the text goes further. So two such
/// stand to each other as they happen, and are one when they are. Any other
/// text, a day alone among them, is itself.
pub(crate) fn instant(text: &str) -> Cow<'_, str> {
    let Some(moment) = moment(text) else {
        return Cow::Borrowed(text);
    };
    let bytes = text.as_bytes();
    // Most are written so already.
    if bytes.len() == 24
        && (bytes[10], bytes[19], bytes[23]) == (b'T', b'.', b'Z')
        && bytes[17] < b'6'
    {
        return Cow::Borrowed(&text[..23]);
    }
    Cow::Owned(Moment::at(moment.epoch_ms()).clock_text() + finer(text))
}

/// `10:20:30.5+02:00` as milliseconds of the day by its own clock, and how
/// many minutes that is ahead of UTC.
fn clock_ms(text: &str) -> Option<(i64, i64)> {
    let (clock, zone) = match text.find(['Z', 'z', '+', '-']) {
        Some(at) => text.split_at(at),
        None => (text, ""),
    };
    let mut parts = clock.trim_end().split(':');
    let (hour, rest) = digits(parts.next()?, 2)?;
    let (minute, last) = match parts.next() {
        Some(minute) => digits(minute, 2)?,
        None => (0, ""),
    };
    let (second, fraction) = match parts.next() {
        Some(second) => digits(second, 2)?,
        None => (0, ""),
    };
    if parts.next().is_some()
        || !rest.is_empty()
        || !last.is_empty()
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let ms = match fraction.strip_prefix(['.', ',']) {
        Some(digits) if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => {
            let of = |b: u8| i64::from(b - b'0');
            let three = digits.bytes().chain(std::iter::repeat(b'0')).take(3);
            three.fold(0, |ms, b| ms * 10 + of(b))
        }
        None if fraction.is_empty() => 0,
        _ => return None,
    };
    let clock = ((hour * 60 + minute) * 60 + second) * 1000 + ms;
    Some((clock, zone_minutes(zone)?))
}

/// `Z`, `+02:00`, `-0800` or nothing, in minutes ahead of UTC. A zone by its
/// name (`Europe/Warsaw`) needs a calendar nobody has here.
pub(crate) fn zone_minutes(text: &str) -> Option<i64> {
    // `+02:00[Europe/Warsaw]` says both.
    let text = match text.split_once('[') {
        Some((offset, name)) => {
            name.strip_suffix(']')
                .filter(|name| !name.contains([' ', '[', ']']))?;
            offset
        }
        None => text,
    };
    let Some(offset) = text.strip_prefix(['+', '-']) else {
        return ["", "Z", "z"].contains(&text).then_some(0);
    };
    let (hours, rest) = digits(offset, 2)?;
    let rest = rest.strip_prefix(':').unwrap_or(rest);
    let (minutes, rest) = if rest.is_empty() {
        (0, "")
    } else {
        digits(rest, 2)?
    };
    let ahead = hours * 60 + minutes;
    (rest.is_empty() && hours < 24 && minutes < 60).then_some(if text.starts_with('-') {
        -ahead
    } else {
        ahead
    })
}

impl Duration {
    /// `P1Y2M10DT2H30M`, `P2W`.
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.len() > LONGEST {
            return None;
        }
        let (times, text) = match text.strip_prefix('-') {
            Some(text) => (-1, text),
            None => (1, text),
        };
        let mut rest = text.strip_prefix(['P', 'p'])?;
        let mut out = Self::default();
        let mut clock = false;
        let mut any = false;
        while !rest.is_empty() {
            if let Some(after) = rest.strip_prefix(['T', 't']) {
                if clock {
                    return None;
                }
                clock = true;
                rest = after;
                continue;
            }
            let end = rest.find(|c: char| !c.is_ascii_digit() && c != '-')?;
            let n: i64 = rest[..end].parse().ok()?;
            let unit = rest[end..].chars().next()?.to_ascii_uppercase();
            out = out.plus(match (clock, unit) {
                (false, 'Y') => Self::of("years", n)?,
                (false, 'M') => Self::of("months", n)?,
                (false, 'W') => Self::of("weeks", n)?,
                (false, 'D') => Self::of("days", n)?,
                (true, 'H') => Self::of("hours", n)?,
                (true, 'M') => Self::of("minutes", n)?,
                (true, 'S') => Self::of("seconds", n)?,
                _ => return None,
            })?;
            any = true;
            rest = &rest[end + 1..];
        }
        any.then(|| out.times(times)).flatten()
    }

    /// `n` of a unit by its name.
    pub(crate) fn of(unit: &str, n: i64) -> Option<Self> {
        let zero = Self::default();
        Some(match unit {
            "years" => Self {
                months: n.checked_mul(12)?,
                ..zero
            },
            "quarters" => Self {
                months: n.checked_mul(3)?,
                ..zero
            },
            "months" => Self { months: n, ..zero },
            "weeks" => Self {
                days: n.checked_mul(7)?,
                ..zero
            },
            "days" => Self { days: n, ..zero },
            "hours" => Self {
                seconds: n.checked_mul(3600)?,
                ..zero
            },
            "minutes" => Self {
                seconds: n.checked_mul(60)?,
                ..zero
            },
            "seconds" => Self { seconds: n, ..zero },
            _ => return None,
        })
    }

    pub(crate) fn plus(self, other: Self) -> Option<Self> {
        Some(Self {
            months: self.months.checked_add(other.months)?,
            days: self.days.checked_add(other.days)?,
            seconds: self.seconds.checked_add(other.seconds)?,
        })
    }

    pub(crate) fn times(self, n: i64) -> Option<Self> {
        Some(Self {
            months: self.months.checked_mul(n)?,
            days: self.days.checked_mul(n)?,
            seconds: self.seconds.checked_mul(n)?,
        })
    }

    pub(crate) fn part(self, name: &str) -> Option<i64> {
        Some(match name {
            "years" => self.months / 12,
            "months" => self.months,
            "weeks" => self.days / 7,
            "days" => self.days,
            "hours" => self.seconds / 3600,
            "minutes" => self.seconds / 60,
            "seconds" => self.seconds,
            _ => return None,
        })
    }

    /// About how many seconds it is, to put two in order.
    pub(crate) fn about(self) -> i128 {
        i128::from(self.months) * 2_629_746
            + i128::from(self.days) * 86_400
            + i128::from(self.seconds)
    }
}

impl fmt::Display for Duration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("P")?;
        let days = [
            (self.months / 12, 'Y'),
            (self.months % 12, 'M'),
            (self.days, 'D'),
        ];
        for (n, unit) in days.into_iter().filter(|(n, _)| *n != 0) {
            write!(f, "{n}{unit}")?;
        }
        let s = self.seconds;
        let clock = [(s / 3600, 'H'), (s / 60 % 60, 'M'), (s % 60, 'S')];
        if s != 0 || (self.months == 0 && self.days == 0) {
            f.write_str("T")?;
            if s == 0 {
                f.write_str("0S")?;
            }
        }
        for (n, unit) in clock.into_iter().filter(|(n, _)| *n != 0) {
            write!(f, "{n}{unit}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moved(text: &str, by: &str, times: i64) -> String {
        Moment::parse(text)
            .and_then(|m| m.shift(Duration::parse(by)?, times))
            .map_or_else(|| "none".to_owned(), Moment::text)
    }

    #[test]
    fn days_count_from_1970_both_ways() {
        assert_eq!(day_of(1970, 1, 1), 0);
        assert_eq!(day_of(2000, 3, 1), 11_017);
        for day in [-719_528, -1, 0, 59, 60, 11_016, 20_809, FARTHEST] {
            let (y, m, d) = date_of(day);
            assert_eq!(day_of(y, m, d), day);
        }
    }

    #[test]
    fn an_iso_text_is_read_in_its_usual_forms() {
        let text = |t: &str| Moment::parse(t).map(Moment::text);
        assert_eq!(text("2026-12-22").as_deref(), Some("2026-12-22"));
        assert_eq!(text("20261222").as_deref(), Some("2026-12-22"));
        assert_eq!(text("2026-12").as_deref(), Some("2026-12-01"));
        assert_eq!(text("2026").as_deref(), Some("2026-01-01"));
        assert_eq!(
            text("2026-12-22T01:30:05.25+02:00").as_deref(),
            Some("2026-12-22T01:30:05.250+02:00")
        );
        assert_eq!(
            text("2026-12-22 08:05").as_deref(),
            Some("2026-12-22T08:05:00.000Z")
        );
        assert_eq!(
            text("2026-12-22T10:00:00.5-0130[America/X]").as_deref(),
            Some("2026-12-22T10:00:00.500-01:30")
        );
        for wrong in [
            "2026-12-22T10:00Zulu",
            "2026-12-22T10:00+2",
            "",
            "soon",
            "2026-13-01",
            "2026-02-30",
            "2026-1-5",
            "2026-12-22T25:00",
        ] {
            assert_eq!(text(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn a_duration_moves_a_date() {
        assert_eq!(moved("2026-12-22", "P30D", -1), "2026-11-22");
        assert_eq!(moved("2026-01-31", "P1M", 1), "2026-02-28");
        assert_eq!(moved("2024-02-29", "P1Y", 1), "2025-02-28");
        assert_eq!(
            moved("2026-12-22T10:00:00Z", "PT36H", 1),
            "2026-12-23T22:00:00.000Z"
        );
        assert_eq!(
            moved("2026-12-22T01:00:00+02:00", "P1D", -1),
            "2026-12-21T01:00:00.000+02:00"
        );
        assert_eq!(moved("9999-12-31", "P1D", 1), "none");
        assert_eq!(
            Duration::parse("P1Y2M10DT2H30M")
                .map(|d| d.to_string())
                .as_deref(),
            Some("P1Y2M10DT2H30M")
        );
        assert_eq!(Duration::default().to_string(), "PT0S");
        assert_eq!(Duration::parse("30 days"), None);
        assert_eq!(Duration::parse("P"), None);
    }

    #[test]
    fn the_time_between_two_dates_counts_whole_months() {
        let between = |a: &str, b: &str| {
            Moment::parse(a)
                .zip(Moment::parse(b))
                .map_or_else(String::new, |(a, b)| a.until(b).to_string())
        };
        assert_eq!(between("2026-01-15", "2026-03-20"), "P2M5D");
        assert_eq!(between("2026-01-31", "2026-02-28"), "P28D");
        assert_eq!(between("2026-03-20", "2026-01-15"), "P-2M-5D");
        // By the clock of the first that has one.
        assert_eq!(
            between("2026-12-22T01:00:00+02:00", "2026-12-21T23:30:00Z"),
            "PT30M"
        );
        assert_eq!(between("2026-12-22", "2026-12-22T01:00:00+02:00"), "PT1H");
    }

    /// A moment is one however it is written, and stands before another when
    /// it happens before.
    #[test]
    fn moments_stand_as_they_happen() {
        for same in [
            [
                "2026-12-22T01:00:00+02:00",
                "2026-12-21T23:00:00Z",
                "2026-12-21T23:00",
                "2026-12-21T23:00:00.000Z",
                "2026-12-21T23:00:00,0000Z",
                "2026-12-21T22:59:60Z",
                "2026-12-22 01:00:00+02:00",
            ],
            [
                "2026-12-22T10:00:00.1234Z",
                "2026-12-22T10:00:00.123400Z",
                "2026-12-22T12:00:00.1234+02:00",
                "2026-12-22T05:00:00.1234-05",
                "2026-12-22T10:00:00.1234",
                "2026-12-22T10:00:00.1234Z ",
                "2026-12-22 10:00:00.1234",
            ],
        ] {
            for text in same {
                assert_eq!(instant(text), instant(same[0]), "{text}");
            }
        }
        let in_turn = [
            "2026-12-21",
            "2026-12-22T01:00:00+02:00",
            "2026-12-21T23:59:59.999Z",
            "2026-12-22",
            "2026-12-22T09:59:59Z",
            "2026-12-22T10:00:00Z",
            "2026-12-22T10:00:00.001Z",
            "2026-12-22T10:00:00.001001Z",
            "2026-12-22T10:00:00.002Z",
            "2026-12-22T10:00:01Z",
            "2026-13-22T10:00:00Z",
        ];
        for two in in_turn.windows(2) {
            assert!(instant(two[0]) < instant(two[1]), "{two:?}");
        }
        // What is no moment is itself.
        for other in [
            "2026-12-22",
            "2026-12-22 10",
            "2026-12-22 10:00",
            "2026-12-22 10:00:0",
            "2026-12-22 10:00 Meeting",
            "2026-13-22T10:00:00Z",
            "2026-12-22T10:00+01:00[Europe/Warsaw] and more",
            "",
        ] {
            assert_eq!(instant(other), other);
        }
    }

    #[test]
    fn parts_of_a_date_have_names() {
        let day = Moment::parse("2027-01-01").expect("a date");
        assert_eq!(day.part("year"), Some(2027));
        assert_eq!(day.part("dayofweek"), Some(5));
        assert_eq!(day.part("week"), Some(53));
        assert_eq!(day.part("quarter"), Some(1));
        assert_eq!(day.part("colour"), None);
        // By the clock it is written with.
        let night = Moment::parse("2026-12-22T01:00:00+02:00").expect("a moment");
        assert_eq!((night.part("day"), night.part("hour")), (Some(22), Some(1)));
        assert_eq!(night.date_text(), "2026-12-22");
        assert_eq!(night.part("epochmillis"), Some(1_797_894_000_000));
    }
}
