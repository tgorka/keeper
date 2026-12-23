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
    CalendarDayVm, CalendarDaysInput, CalendarDaysVm, CalendarEventVm, CalendarLateVm,
    CalendarResponse, CalendarStatus, CalendarUnreadVm, CalendarVm,
};
use keeper_runtime_api::{ErrorCode, OpError};

pub mod module;
mod moment;
mod range;

#[cfg(test)]
mod tests;

use moment::When;
use range::Range;

/// What a calendar without a title is called.
const UNTITLED: &str = "Untitled calendar";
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
    /// What it is called for people.
    pub account: String,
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

/// What is late, and since when: the calendars each late connection brings, or its
/// account where none of them has a document here. Two accounts' own calendars have one
/// id, so of several connections the one that writes nearest to a file brings it.
fn late(connections: &[Connection], calendars: &[(&str, &str, String)]) -> Vec<(String, i64)> {
    let mut brought: Vec<Vec<String>> = vec![Vec::new(); connections.len()];
    for (id, path, title) in calendars {
        let nearest = connections
            .iter()
            .enumerate()
            .filter(|(_, connection)| connection.brings(id, path))
            .max_by_key(|(_, connection)| connection.target.len());
        if let Some((at, _)) = nearest {
            brought[at].push(title.clone());
        }
    }
    let mut late = Vec::new();
    for (connection, mut names) in connections.iter().zip(brought) {
        let Some(since) = connection.late_since_ms else {
            continue;
        };
        if names.is_empty() {
            names.push(titled(&connection.account, "A calendar"));
        }
        late.extend(names.into_iter().map(|name| (name, since)));
    }
    late
}

/// `text` as one line: no letter that hides or turns those after it around
/// ([`agenda::is_hidden`]), and never longer than a title is.
fn line(text: &str) -> String {
    let seen: String = text
        .chars()
        .filter(|c| c.is_whitespace() || !agenda::is_hidden(*c))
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
    let named: Vec<(&str, &str, String)> = calendars
        .iter()
        .map(|((_, id), Read { path, agenda, .. })| {
            let title = titled(&agenda.calendar.title, UNTITLED);
            (*id, path.as_str(), title)
        })
        .collect();
    // Asked whatever was read: a connection that is late may have left these days
    // without a document.
    let late = late(&drive.connections(now.timestamp_millis()), &named)
        .into_iter()
        .filter_map(|(name, at)| {
            Some(CalendarLateVm {
                name,
                since: since(DateTime::from_timestamp_millis(at)?),
            })
        })
        .collect();
    let calendars = calendars
        .iter()
        .zip(named)
        .map(
            |(((folder, id), Read { agenda, .. }), (_, _, title))| CalendarVm {
                folder: (*folder).to_owned(),
                id: (*id).to_owned(),
                title,
                url: web(agenda.calendar.url.as_deref()),
            },
        )
        .collect();

    Ok(CalendarDaysVm {
        range: range.vm(),
        title: range.title(),
        span: range.span(),
        today_ends_ms: moment::begins(today + Days::new(1), zone).timestamp_millis(),
        days,
        calendars,
        late,
        unread,
        ways: range.ways(today),
    })
}
