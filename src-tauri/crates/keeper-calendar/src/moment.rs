//! When an event is, and which of a zone's days that touches.

use chrono::{DateTime, Days, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc};
use keeper_calendar_api::agenda::Event;

/// When an event is, as its document says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum When {
    /// Whole days, wherever one is: the first and the last.
    Days(NaiveDate, NaiveDate),
    /// From one moment to another, the end not itself of it.
    Moments(DateTime<Utc>, DateTime<Utc>),
}

/// An event as it is on one day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OnDay {
    pub(crate) says: String,
    pub(crate) fills: bool,
    pub(crate) at_ms: i64,
}

/// The first moment of `day` in `zone`: midnight, the first of two where the clocks go
/// back over it, or what comes first where they leave it out.
pub(crate) fn begins<Z: TimeZone>(day: NaiveDate, zone: &Z) -> DateTime<Utc> {
    let midnight = day.and_time(NaiveTime::MIN);
    // A gap is a few hours at the most; where a whole day was left out it is the next one's.
    (0..=96)
        .map(|quarters| midnight + TimeDelta::minutes(15 * quarters))
        .find_map(|at| {
            let found = zone
                .from_local_datetime(&at)
                .map(|at| at.with_timezone(&Utc));
            // In whichever order a zone gives the two. One of them may still be the
            // evening before: that is no moment of the day.
            [found.earliest(), found.latest()]
                .into_iter()
                .flatten()
                .filter(|at| day_of(*at, zone) >= day)
                .min()
        })
        .unwrap_or_else(|| midnight.and_utc())
}

/// The date of `at` in `zone`.
pub(crate) fn day_of<Z: TimeZone>(at: DateTime<Utc>, zone: &Z) -> NaiveDate {
    at.with_timezone(zone).date_naive()
}

/// The clock of `zone` at `at`: `09:05`.
pub(crate) fn clock<Z: TimeZone>(at: DateTime<Utc>, zone: &Z) -> String {
    at.with_timezone(zone)
        .naive_local()
        .format("%H:%M")
        .to_string()
}

impl When {
    /// `None`: the event's times do not read.
    pub(crate) fn of(event: &Event) -> Option<Self> {
        if event.all_day {
            let first: NaiveDate = event.start.parse().ok()?;
            let after: NaiveDate = event.end.parse().ok()?;
            return Some(Self::Days(first, after.pred_opt()?.max(first)));
        }
        let at = |text: &str| Some(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc));
        let start = at(&event.start)?;
        Some(Self::Moments(start, at(&event.end)?.max(start)))
    }

    /// The first and the last day of `zone` it touches.
    pub(crate) fn days<Z: TimeZone>(self, zone: &Z) -> (NaiveDate, NaiveDate) {
        match self {
            Self::Days(first, last) => (first, last),
            Self::Moments(start, end) => {
                let first = day_of(start, zone);
                // What ends at midnight is not on the day that begins there.
                let last = day_of(end - TimeDelta::nanoseconds(1), zone);
                (first, last.max(first))
            }
        }
    }

    /// What it is on `day`, one of [`Self::days`].
    pub(crate) fn on<Z: TimeZone>(self, day: NaiveDate, zone: &Z) -> OnDay {
        let begins_at = begins(day, zone);
        let filling = OnDay {
            says: "All day".to_owned(),
            fills: true,
            at_ms: begins_at.timestamp_millis(),
        };
        let Self::Moments(start, end) = self else {
            return filling;
        };
        let ends_at = begins(day + Days::new(1), zone);
        let (began, goes_on) = (start < begins_at, end > ends_at);
        if start <= begins_at && end >= ends_at {
            return filling;
        }
        let says = match (began, goes_on) {
            (true, _) => format!("Until {}", clock(end, zone)),
            (false, true) => format!("From {}", clock(start, zone)),
            (false, false) if start == end => clock(start, zone),
            (false, false) => format!("{}–{}", clock(start, zone), clock(end, zone)),
        };
        OnDay {
            says,
            fills: false,
            at_ms: start.max(begins_at).timestamp_millis(),
        }
    }
}
