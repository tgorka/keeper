//! The calendar module (D-62, D-69): the events of a drive's agenda files
//! (`docs/calendar.md`) on this device's days, what is tied to them ([`ties`]) and the
//! journal page of a day ([`journal`]). The contract, `keeper-calendar-api`, says what
//! is asked and answered.
//!
//! It reads one drive at a time, through what its composition root lends it
//! ([`Drive`]); only [`Hand`] changes something, and only a person's operation is given
//! one: an event that is only looked at is no node of the graph. What it reads is other
//! people's words, so it goes into the answer as one line of text each, an address only
//! as `https`.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Datelike as _, Days, NaiveDate, TimeZone, Utc};
use keeper_calendar_api::agenda::{self, Agenda, Event, Refused, Status};
use keeper_calendar_api::{
    CalendarDayVm, CalendarDaysInput, CalendarDaysVm, CalendarEventVm, CalendarLateVm,
    CalendarResponse, CalendarStatus, CalendarUnreadVm, CalendarVm,
};
use keeper_runtime_api::{Decide, ErrorCode, OpError};

pub mod journal;
pub mod module;
mod moment;
mod range;
pub mod ties;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod ties_tests;

use journal::{Note, Place};
use moment::{OnDay, When};
use range::Range;
use ties::{EventNode, Made, Recording, Tie, To};

/// What a calendar without a title is called.
const UNTITLED: &str = "Untitled calendar";
const UNTITLED_EVENT: &str = "Untitled event";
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

    /// The recordings of this drive, and of no other. With `look` the newest it lists now:
    /// when one that is new to this device was made is read from the document in its
    /// folder, which is brought here when only the server has it. Else those already
    /// known here. Of the folders that hold one recording only the one that counts.
    ///
    /// # Errors
    /// The drive itself cannot be read: one sentence.
    fn recordings(&self, look: bool) -> Result<Vec<Recording>, String>;

    /// Remember that the rule by time has decided for these recordings.
    fn decide(&self, entries: &[String]);

    /// What the nodes `events` of the drive's graph are tied to, taken away ties too.
    ///
    /// # Errors
    /// The graph cannot be read here: one sentence.
    fn ties_of(&self, events: &[String]) -> Result<Vec<Tie>, String>;

    /// The events each of `entries` is tied to, by entry, taken away ties too.
    ///
    /// # Errors
    /// As [`Drive::ties_of`].
    fn meetings_of(&self, entries: &[String]) -> Result<BTreeMap<String, Vec<Tie>>, String>;

    /// The notes tagged [`journal::TAG`] that say they are of `day`, or are called after it.
    ///
    /// # Errors
    /// The drive cannot be read: one sentence.
    fn notes_of(&self, day: NaiveDate) -> Result<Vec<Note>, String>;

    /// What stands where the page of `day` would be written.
    ///
    /// # Errors
    /// The drive cannot be read: one sentence.
    fn place_of(&self, day: NaiveDate) -> Result<Place, String>;

    /// What a person's operation changes the drive with.
    fn hand<'a>(&'a self, by: &'a Decide) -> Box<dyn Hand + 'a>;
}

/// What changes something of one drive, for the person alone.
pub trait Hand {
    /// Tie `to` to `event`, as one change of the graph that makes the event's node when
    /// it has none. `by_time`: the rule asks, and not the person.
    fn tie(&self, event: &EventNode, to: &To, by_time: bool) -> Made;

    /// Take the relation `edge` away, as one change of the graph: whether that is done,
    /// or kept to be sent, and the sentence of it.
    fn untie(&self, edge: &str) -> (bool, String);

    /// Make the page of `day`.
    ///
    /// # Errors
    /// It was not made: one sentence.
    fn write_day(&self, day: NaiveDate) -> Result<Note, String>;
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

impl Read {
    fn named(&self) -> Named<'_> {
        (&self.folder, &self.agenda.calendar.id)
    }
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

/// The agendas of some months, and the files that gave none.
struct Agendas {
    documents: Vec<Read>,
    unread: Vec<CalendarUnreadVm>,
}

/// Each event of [`Agendas`] by its calendar and id.
type Events<'a> = BTreeMap<(Named<'a>, &'a str), (&'a Event, When)>;

/// The agendas of `months`.
fn gathered(drive: &dyn Drive, months: &[String]) -> Result<Agendas, OpError> {
    let found = if months.is_empty() {
        Vec::new()
    } else {
        drive
            .agendas(months)
            .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence))?
    };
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
    Ok(Agendas { documents, unread })
}

impl Agendas {
    /// By folder and id: the own calendars of two accounts have one id, and the later
    /// month's title is what the calendar is called now.
    fn calendars(&self) -> BTreeMap<Named<'_>, &Read> {
        let named = self.documents.iter().map(|one| (one.named(), one));
        named.collect()
    }

    fn events(&self) -> Events<'_> {
        let mut events = BTreeMap::new();
        for document in &self.documents {
            for (event, when) in document.agenda.events.iter().zip(&document.when) {
                events.insert((document.named(), event.id.as_str()), (event, *when));
            }
        }
        events
    }
}

/// `event` of the calendar `of` as it is on one day.
fn event_vm(of: Named<'_>, event: &Event, on: OnDay, status: CalendarStatus) -> CalendarEventVm {
    CalendarEventVm {
        folder: of.0.to_owned(),
        calendar: of.1.to_owned(),
        id: event.id.clone(),
        title: titled(&event.title, UNTITLED_EVENT),
        when: on.says,
        all_day: on.fills,
        at_ms: on.at_ms,
        place: said(event.place.as_deref()),
        status,
        response: answered(event.response.as_deref()),
        url: web(event.url.as_deref()),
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
    let agendas = gathered(drive, &range.months())?;
    let calendars = agendas.calendars();
    let shown: Vec<_> = agendas
        .events()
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
            day.events
                .push(event_vm((folder, calendar), event, on, status));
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
        unread: agendas.unread,
        ways: range.ways(today),
    })
}
