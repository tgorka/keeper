//! The calendar module (D-62): the events of a drive's agenda files
//! (`docs/calendar.md`) on this device's days. The contract,
//! `keeper-calendar-api`, says what is asked and answered.
//!
//! It reads one drive at a time, through what its composition root lends it
//! ([`Drive`]), and writes nothing: an event that is only looked at is no node of
//! the graph. What it reads is other people's words, so it goes into the answer as
//! one line of text each, an address only as `https`.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike as _, Days, TimeZone, Utc};
use keeper_calendar_api::agenda::{self, Agenda, Event, Refused, Status};
use keeper_calendar_api::{
    CalendarDayVm, CalendarDaysInput, CalendarDaysVm, CalendarEventVm, CalendarResponse,
    CalendarStatus, CalendarUnreadVm, CalendarVm,
};
use keeper_runtime_api::{ErrorCode, OpError};

pub mod module;
mod moment;
mod range;

#[cfg(test)]
mod tests;

use moment::When;
use range::Range;

/// The longest a title or a place is in an answer.
const MAX_CHARS: usize = 300;
/// The longest address an answer holds.
const MAX_URL: usize = 2_048;

/// One agenda file of the drive: its calendar's folder, its path, and its text or why
/// it was not read, as one sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The folder's name alone.
    pub folder: String,
    pub path: String,
    pub text: Result<String, String>,
}

/// What the composition root lends of one drive.
pub trait Drive: Send + Sync {
    /// The files of `months` (`2026-12`) in every calendar's folder. One that is
    /// only on the server is brought here first.
    ///
    /// # Errors
    /// The drive itself cannot be read: one sentence.
    fn agendas(&self, months: &[String]) -> Result<Vec<Found>, String>;

    /// Those of `urls` that something in the drive's graph is tied to: a node
    /// stands for the event there.
    fn tied(&self, urls: &[&str]) -> BTreeSet<String>;

    /// The connections that bring calendars into the drive, as they stand at `now_ms`.
    fn connections(&self, now_ms: i64) -> Vec<Connection>;
}

/// A connection that brings calendars.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The folder of the drive it writes.
    pub target: String,
    /// The ids of its calendars.
    pub calendars: Vec<String>,
    /// Since when it is late; `None` while it is not, or when nobody can say.
    pub late_since_ms: Option<i64>,
}

impl Connection {
    /// Whether it brings `calendar`, whose file is at `path`. A drive takes a
    /// folder's name in any case for one folder.
    fn brings(&self, calendar: &str, path: &str) -> bool {
        let (target, path) = (self.target.to_lowercase(), path.to_lowercase());
        self.calendars.iter().any(|id| id == calendar)
            && path
                .strip_prefix(target.as_str())
                .is_some_and(|below| below.starts_with('/'))
    }
}

/// Since when `calendar`, whose file is at `path`, is late. Two accounts' own calendars
/// have one id, so of several connections the one that writes nearest to it brings it.
fn late_since(connections: &[Connection], calendar: &str, path: &str) -> Option<i64> {
    connections
        .iter()
        .filter(|connection| connection.brings(calendar, path))
        .max_by_key(|connection| connection.target.len())?
        .late_since_ms
}

/// `text` as one line: no control character and none that turns the letters after
/// it around, and never longer than a title is.
fn line(text: &str) -> String {
    let seen: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .filter(|c| !matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .collect();
    let line = seen.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(MAX_CHARS) {
        Some((at, _)) => format!("{}…", line[..at].trim_end()),
        None => line,
    }
}

fn said(text: Option<&str>) -> Option<String> {
    text.map(line).filter(|text| !text.is_empty())
}

fn titled(text: &str, without: &str) -> String {
    said(Some(text)).unwrap_or_else(|| without.to_owned())
}

/// `url` when a browser may be sent there.
fn web(url: Option<&str>) -> Option<String> {
    url.filter(|url| {
        url.len() <= MAX_URL
            && url
                .strip_prefix("https://")
                .is_some_and(|rest| !rest.is_empty())
            && !url.chars().any(|c| c.is_whitespace() || c.is_control())
    })
    .map(str::to_owned)
}

/// The owner's answer; a word this build does not know is none yet.
fn answered(response: Option<&str>) -> Option<CalendarResponse> {
    response.map(|word| match word {
        "accepted" => CalendarResponse::Accepted,
        "declined" => CalendarResponse::Declined,
        "tentative" => CalendarResponse::Tentative,
        _ => CalendarResponse::NeedsAction,
    })
}

/// A calendar of the drive: its folder and its id.
type Named<'a> = (&'a str, &'a str);

/// A document whose every event has its times.
struct Read {
    folder: String,
    path: String,
    agenda: Agenda,
    when: Vec<When>,
}

fn read(folder: String, path: String, text: &str) -> Result<Read, CalendarUnreadVm> {
    let agenda = agenda::read(text).and_then(|agenda| {
        let when: Option<Vec<When>> = agenda.events.iter().map(When::of).collect();
        Ok((when.ok_or(Refused::Shape)?, agenda))
    });
    match agenda {
        Ok((when, agenda)) => Ok(Read {
            folder,
            path,
            agenda,
            when,
        }),
        Err(refused) => Err(CalendarUnreadVm {
            path: line(&path),
            sentence: refused.sentence().to_owned(),
        }),
    }
}

/// `calendar.days` over `drive` at `now`, on the days of `zone`.
///
/// # Errors
/// `INVALID_ARGUMENT` naming the field that is no range; `UNAVAILABLE` when the
/// drive cannot be read.
pub fn days<Z: TimeZone>(
    drive: &dyn Drive,
    input: &CalendarDaysInput,
    zone: &Z,
    now: DateTime<Utc>,
) -> Result<CalendarDaysVm, OpError> {
    let today = moment::day_of(now, zone);
    let range = Range::asked(input, today)?;
    let found = drive
        .agendas(&range.months())
        .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence))?;

    let mut unread = Vec::new();
    let mut documents = Vec::new();
    for Found { folder, path, text } in found {
        match text {
            Ok(text) => match read(folder, path, &text) {
                Ok(document) => documents.push(document),
                Err(refused) => unread.push(refused),
            },
            Err(sentence) => unread.push(CalendarUnreadVm {
                path: line(&path),
                sentence,
            }),
        }
    }
    // An event stands in every month of its calendar's it touches. Where two of them differ, the later
    // month's is the newer: a writer leaves the oldest months as they are.
    documents.sort_by(|a, b| (&a.agenda.month, &a.path).cmp(&(&b.agenda.month, &b.path)));

    // By folder and id: the own calendars of two accounts have one id, and the later
    // month's title is what the calendar is called now.
    let mut calendars: BTreeMap<Named<'_>, &Read> = BTreeMap::new();
    let mut events: BTreeMap<(Named<'_>, &str), (&Event, When)> = BTreeMap::new();
    for document in &documents {
        let of = (
            document.folder.as_str(),
            document.agenda.calendar.id.as_str(),
        );
        calendars.insert(of, document);
        for (event, when) in document.agenda.events.iter().zip(&document.when) {
            events.insert((of, &event.id), (event, *when));
        }
    }
    let shown: Vec<_> = events
        .into_iter()
        .map(|((calendar, _), (event, when))| (calendar, event, when, when.days(zone)))
        .filter(|(.., (first, last))| *first <= range.to && *last >= range.from)
        .collect();
    let cancelled: Vec<&str> = shown
        .iter()
        .filter(|(_, event, ..)| event.status == Status::Cancelled)
        .filter_map(|(_, event, ..)| event.url.as_deref())
        .collect();
    let tied = if cancelled.is_empty() {
        BTreeSet::new()
    } else {
        drive.tied(&cancelled)
    };

    let mut days: Vec<CalendarDayVm> = range
        .days()
        .map(|day| CalendarDayVm {
            date: day.to_string(),
            name: range::name(day),
            today: day == today,
            events: Vec::new(),
        })
        .collect();
    for ((folder, calendar), event, when, (first, last)) in shown {
        let status = match event.status {
            Status::Confirmed => CalendarStatus::Confirmed,
            Status::Tentative => CalendarStatus::Tentative,
            Status::Cancelled if event.url.as_ref().is_some_and(|url| tied.contains(url)) => {
                CalendarStatus::Cancelled
            }
            Status::Cancelled => continue,
        };
        for (date, day) in range.days().zip(&mut days) {
            if date < first || date > last {
                continue;
            }
            let on = when.on(date, zone);
            day.events.push(CalendarEventVm {
                folder: folder.to_owned(),
                calendar: calendar.to_owned(),
                id: event.id.clone(),
                title: titled(&event.title, "Untitled event"),
                when: on.says,
                all_day: on.fills,
                at_ms: on.at_ms,
                place: said(event.place.as_deref()),
                status,
                response: answered(event.response.as_deref()),
                url: web(event.url.as_deref()),
            });
        }
    }
    for day in &mut days {
        day.events
            .sort_by(|a, b| (!a.all_day, a.at_ms, &a.title).cmp(&(!b.all_day, b.at_ms, &b.title)));
    }

    let since = |at: DateTime<Utc>| {
        let day = moment::day_of(at, zone);
        let year = if day.year() == today.year() {
            String::new()
        } else {
            format!(" {}", day.year())
        };
        format!("{}{year}, {}", range::name(day), moment::clock(at, zone))
    };
    let connections = if calendars.is_empty() {
        Vec::new()
    } else {
        drive.connections(now.timestamp_millis())
    };
    let calendars = calendars
        .into_iter()
        .map(|((folder, id), Read { path, agenda, .. })| CalendarVm {
            folder: folder.to_owned(),
            id: id.to_owned(),
            title: titled(&agenda.calendar.title, "Untitled calendar"),
            url: web(agenda.calendar.url.as_deref()),
            late_since: late_since(&connections, id, path)
                .and_then(DateTime::from_timestamp_millis)
                .map(since),
        })
        .collect();

    Ok(CalendarDaysVm {
        range: range.vm(),
        title: range.title(),
        span: range.span(),
        today_ends_ms: moment::begins(today + Days::new(1), zone).timestamp_millis(),
        days,
        calendars,
        unread,
        ways: range.ways(today),
    })
}
