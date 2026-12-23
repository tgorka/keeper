//! What is tied to an event (D-69): the id of an event's node, the rule by time over
//! one drive's recordings and events, and the answers of `calendar.event`,
//! `calendar.meetings`, `calendar.tie_by_time` and `calendar.tie`.
//!
//! The rule is [`fit`]: a recording is of the one event that holds at least half of
//! it. It looks at what one [`Drive`] lends, so no event of another drive is known to
//! it. What it ties it ties once: the drive remembers for which recordings it was
//! asked, and a tie somebody took away is found taken away on every device.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, TimeZone, Utc};
use keeper_calendar_api::agenda::{Event, Status};
use keeper_calendar_api::{
    CalendarByTimeVm, CalendarEventAt, CalendarEventInput, CalendarEventTiesVm, CalendarMeetingVm,
    CalendarMeetingsVm, CalendarOfferVm, CalendarRecordingVm, CalendarSpan, CalendarStatus,
    CalendarTarget, CalendarTieInput, CalendarTieVm, CalendarTiedKind, CalendarTiedVm,
};
use keeper_runtime_api::{ErrorCode, OpError};
use sha2::{Digest as _, Sha256};

use crate::moment::{self, When};
use crate::range::{self, Range};
use crate::{gathered, line, titled, web, Agendas, Drive, Hand, Named, UNTITLED_EVENT};

/// How long after its end a recording that no event holds half of is looked at again:
/// its meeting may come with the calendar's next reading.
const WAITS: TimeDelta = TimeDelta::days(1);
/// How long after its end a recording is still said to fit an event, or several.
const OFFERED: TimeDelta = TimeDelta::days(62);
/// Of how many of a drive's recordings the meeting is said, the newest: a list of them
/// has no more, and each may be of another month.
const LISTED: usize = 50;
/// A recording that says it is longer was written down wrong: it is of no meeting, and
/// the agendas of all the months it names are not read.
const LONGEST: TimeDelta = TimeDelta::days(2);
/// Said beside a time that whoever wrote it down does not vouch for.
const UNCERTAIN: &str = "time uncertain";
/// What a recording nobody gave a title is called.
const UNTITLED: &str = "Recording";
/// Said of an event the drive's agendas do not have on that day.
const GONE: &str = "This event is not in the calendar on that day any more.";
/// Said of an event whose document gives it no address.
const NO_ADDRESS: &str = "This event has no page of its own, so nothing can be tied to it.";

/// From one moment to another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub from_ms: i64,
    pub to_ms: i64,
}

impl Span {
    fn of(when: When) -> Option<Self> {
        match when {
            When::Moments(from, to) => Some(Self {
                from_ms: from.timestamp_millis(),
                to_ms: to.timestamp_millis(),
            }),
            When::Days(..) => None,
        }
    }

    fn length(self) -> i64 {
        self.to_ms.saturating_sub(self.from_ms)
    }

    /// How long it and `other` go on together.
    fn shared_ms(self, other: Self) -> i64 {
        (self.to_ms.min(other.to_ms) - self.from_ms.max(other.from_ms)).max(0)
    }
}

/// What the times of a recording say of its meeting, as places in the events' list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fit {
    /// At least half of it is in this one and in no other.
    One(usize),
    /// Half of it or more is in each of these: a person says which.
    Several(Vec<usize>),
    /// None holds half of it, and these a part.
    Parts(Vec<usize>),
    Nothing,
}

/// The rule: which of `events` the `recording` is of. Whole days, and what does not
/// take place or was declined, are never among `events`.
#[must_use]
pub fn fit(recording: Span, events: &[Span]) -> Fit {
    let length = recording.length();
    if length <= 0 {
        return Fit::Nothing;
    }
    let shared = |least: i64| -> Vec<usize> {
        let of = |(at, event): (usize, &Span)| {
            // Doubled, so that half of an odd number is half.
            let twice = recording.shared_ms(*event).saturating_mul(2);
            (twice >= least).then_some(at)
        };
        events.iter().enumerate().filter_map(of).collect()
    };
    let halves = shared(length);
    match halves.as_slice() {
        [one] => Fit::One(*one),
        [] => match shared(1) {
            parts if parts.is_empty() => Fit::Nothing,
            parts => Fit::Parts(parts),
        },
        _ => Fit::Several(halves),
    }
}

/// The id of the node of the event `id` of `calendar`, whose agendas are in `folder`,
/// in the graph of `domain`: a ULID made of these alone, so that every device makes
/// the same. The domain is in it, so no graph has an id that says what another holds.
#[must_use]
pub fn node_id(domain: &str, folder: &str, calendar: &str, id: &str) -> String {
    let mut hash = Sha256::new();
    for part in ["keeper.calendar.event", domain, folder, calendar, id] {
        // Its length before it: no two events are made of the same letters.
        hash.update((part.len() as u64).to_be_bytes());
        hash.update(part.as_bytes());
    }
    let digest = hash.finalize();
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    ulid::Ulid::from_bytes(bytes).to_string()
}

/// A recording of the drive the calendars are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    /// The entry of its folder, and the folder's path in the drive.
    pub entry: String,
    pub folder: String,
    pub title: String,
    /// The folders that hold the same recording and do not count, as its other
    /// revisions: what was said of them was said of it.
    pub same: Vec<String>,
    /// When it was made; `None` while that is not known, or it is not finished.
    pub span: Option<Span>,
    /// Whoever wrote that down does not vouch for it: a person may say what it is of.
    pub uncertain: bool,
    /// The rule has decided for it on this device.
    pub decided: bool,
}

impl Recording {
    /// When it was made, where that can be of a meeting.
    fn made(&self) -> Option<Span> {
        self.span
            .filter(|span| (0..=LONGEST.num_milliseconds()).contains(&span.length()))
    }
}

/// One relation between an event's node and something else.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tie {
    pub edge: String,
    /// The event's node, and its title.
    pub event: String,
    pub event_title: String,
    pub node: String,
    pub title: String,
    /// The entry it is, when it is a file or a folder.
    pub entry: Option<String>,
    pub kind: CalendarTiedKind,
    pub by_time: bool,
    /// Not taken away.
    pub active: bool,
    pub waiting: bool,
}

/// An event's node, as it is made with the first tie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventNode {
    pub id: String,
    pub title: String,
    /// `https`.
    pub url: String,
    /// When it begins, as its agenda says it.
    pub start: String,
}

/// What is tied to an event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum To {
    Entry(String),
    Node(String),
}

/// What came of asking for a tie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Made {
    /// Tied now, or already.
    Tied(String),
    /// Somebody took this tie away, or the graph will never take it: the sentence.
    Never(String),
    /// Not now: the sentence.
    Later(String),
}

/// An event of the drive that a recording can be of.
struct Meeting<'a> {
    of: Named<'a>,
    event: &'a Event,
    when: When,
    span: Span,
}

/// The events of `agendas` that take place at a time of day and were not declined.
fn meetings_in(agendas: &Agendas) -> Vec<Meeting<'_>> {
    agendas
        .events()
        .into_iter()
        .filter(|((_, _), (event, _))| {
            event.status != Status::Cancelled && event.response.as_deref() != Some("declined")
        })
        .filter_map(|((of, _), (event, when))| {
            let span = Span::of(when)?;
            Some(Meeting {
                of,
                event,
                when,
                span,
            })
        })
        .collect()
}

fn event_node(domain: &str, (folder, calendar): Named<'_>, event: &Event) -> Option<EventNode> {
    Some(EventNode {
        id: node_id(domain, folder, calendar, &event.id),
        title: titled(&event.title, UNTITLED_EVENT),
        url: web(event.url.as_deref())?,
        start: event.start.clone(),
    })
}

/// `10:02–10:41` on the clock of `zone`, with the day before it when asked.
fn clocked<Z: TimeZone>(span: Span, zone: &Z, dated: bool) -> String {
    let at = |ms| DateTime::from_timestamp_millis(ms).unwrap_or_default();
    let (from, to) = (at(span.from_ms), at(span.to_ms));
    let times = if span.from_ms == span.to_ms {
        moment::clock(from, zone)
    } else {
        format!("{}–{}", moment::clock(from, zone), moment::clock(to, zone))
    };
    if dated {
        format!("{}, {times}", range::name(moment::day_of(from, zone)))
    } else {
        times
    }
}

fn not_open(sentence: String) -> OpError {
    OpError::new(ErrorCode::Unavailable, "not_open", sentence)
}

/// The event `at` names, as its agenda has it on that day.
fn found<'a, Z: TimeZone>(
    agendas: &'a Agendas,
    at: &CalendarEventAt,
    zone: &Z,
) -> Result<(Named<'a>, &'a Event, When), OpError> {
    let on = range::date("/event/on", &at.on)?;
    agendas
        .events()
        .into_iter()
        .find(|(((folder, calendar), id), _)| {
            *folder == at.folder && *calendar == at.calendar && *id == at.id
        })
        .map(|((of, _), (event, when))| (of, event, when))
        .filter(|(.., when)| {
            let (first, last) = when.days(zone);
            (first..=last).contains(&on)
        })
        .ok_or_else(|| OpError::new(ErrorCode::NotFound, "no_event", GONE))
}

fn agendas_of(drive: &dyn Drive, at: &CalendarEventAt) -> Result<Agendas, OpError> {
    let on = range::date("/event/on", &at.on)?;
    gathered(drive, &Range::of(CalendarSpan::Day, on).months())
}

/// `calendar.event`.
///
/// # Errors
/// `INVALID_ARGUMENT` naming a day that is none; `NOT_FOUND` for an event that is not
/// in the drive's agendas on that day; `UNAVAILABLE` when the drive or its graph
/// cannot be read.
pub fn event<Z: TimeZone>(
    drive: &dyn Drive,
    input: &CalendarEventInput,
    zone: &Z,
) -> Result<CalendarEventTiesVm, OpError> {
    let at = &input.event;
    let agendas = agendas_of(drive, at)?;
    let ((folder, calendar), event, when) = found(&agendas, at, zone)?;
    let on = range::date("/event/on", &at.on)?;
    let node = node_id(&input.target.domain, folder, calendar, &event.id);
    let mut ties = drive
        .ties_of(std::slice::from_ref(&node))
        .map_err(not_open)?;
    // A person on one device and the rule on another may both have tied the same: it is
    // one thing, and the person said so.
    ties.retain(|tie| tie.active);
    ties.sort_by_key(|tie| tie.by_time);
    let mut seen = BTreeSet::new();
    ties.retain(|tie| seen.insert(tie.node.clone()));
    let tied = ties.iter().map(|tie| {
        let title = titled(&tie.title, UNTITLED);
        CalendarTiedVm {
            edge: tie.edge.clone(),
            node: tie.node.clone(),
            title,
            kind: tie.kind,
            by_time: tie.by_time,
            waiting: tie.waiting,
        }
    });
    let status = match event.status {
        Status::Confirmed => CalendarStatus::Confirmed,
        Status::Tentative => CalendarStatus::Tentative,
        Status::Cancelled => CalendarStatus::Cancelled,
    };
    let offered = match Span::of(when) {
        Some(span) => offers(drive, &node, span, zone)?,
        None => Vec::new(),
    };
    let untieable = event_node(&input.target.domain, (folder, calendar), event)
        .is_none()
        .then(|| NO_ADDRESS.to_owned());
    Ok(CalendarEventTiesVm {
        at: at.clone(),
        event: crate::event_vm((folder, calendar), event, when.on(on, zone), status),
        day: range::name(on),
        tied: tied.collect(),
        offered,
        untieable,
    })
}

/// The recordings known here whose time an event of `span` shares and that are tied
/// to nothing.
fn offers<Z: TimeZone>(
    drive: &dyn Drive,
    event: &str,
    span: Span,
    zone: &Z,
) -> Result<Vec<CalendarOfferVm>, OpError> {
    let mut near: Vec<(Recording, Span)> = drive
        .recordings(false)
        .map_err(not_open)?
        .into_iter()
        .filter_map(|recording| {
            let of = recording.made()?;
            (of.shared_ms(span) > 0).then_some((recording, of))
        })
        .collect();
    near.sort_by_key(|(_, span)| span.from_ms);
    let mut ties = ties_by_recording(drive, near.iter().map(|(one, _)| one))?;
    Ok(near
        .into_iter()
        .filter_map(|(recording, of)| {
            let ties = ties.remove(&recording.entry).unwrap_or_default();
            if is_tied(&ties) {
                return None;
            }
            Some(CalendarOfferVm {
                taken_away: taken_away(&ties, event),
                entry: recording.entry,
                title: titled(&recording.title, UNTITLED),
                when: match clocked(of, zone, false) {
                    when if recording.uncertain => format!("{when}, {UNCERTAIN}"),
                    when => when,
                },
            })
        })
        .collect())
}

/// What each of `recordings` is tied to, by its entry: itself, and the folders that hold
/// the same one.
fn ties_by_recording<'a>(
    drive: &dyn Drive,
    recordings: impl IntoIterator<Item = &'a Recording>,
) -> Result<BTreeMap<String, Vec<Tie>>, OpError> {
    let recordings: Vec<&Recording> = recordings.into_iter().collect();
    let folders = |one: &'a Recording| std::iter::once(&one.entry).chain(&one.same).cloned();
    let entries: Vec<String> = recordings.iter().flat_map(|one| folders(one)).collect();
    let mut ties = drive.meetings_of(&entries).map_err(not_open)?;
    Ok(recordings
        .into_iter()
        .map(|one| {
            let of = folders(one).filter_map(|entry| ties.remove(&entry));
            (one.entry.clone(), of.flatten().collect())
        })
        .collect())
}

/// The recordings of one drive with what each is tied to, and the agendas around some.
struct Listed {
    recordings: Vec<Recording>,
    ties: BTreeMap<String, Vec<Tie>>,
    agendas: Agendas,
}

impl Listed {
    /// Only the months around a recording that `wanted` names are read.
    fn of<Z: TimeZone>(
        drive: &dyn Drive,
        recordings: Vec<Recording>,
        zone: &Z,
        wanted: impl Fn(&Recording, Span, &[Tie]) -> bool,
    ) -> Result<Self, OpError> {
        let ties = ties_by_recording(drive, &recordings)?;
        let day = |ms| DateTime::from_timestamp_millis(ms).map(|at| moment::day_of(at, zone));
        let mut months = BTreeSet::new();
        for recording in &recordings {
            let Some(span) = recording.made() else {
                continue;
            };
            let of = ties.get(&recording.entry).map(Vec::as_slice);
            if wanted(recording, span, of.unwrap_or_default()) {
                let days = day(span.from_ms).zip(day(span.to_ms));
                let days = days.map(|(from, to)| Range { from, to });
                months.extend(days.into_iter().flat_map(Range::months));
            }
        }
        let months: Vec<String> = months.into_iter().collect();
        Ok(Self {
            agendas: gathered(drive, &months)?,
            recordings,
            ties,
        })
    }

    fn ties(&self, recording: &Recording) -> &[Tie] {
        let of = self.ties.get(&recording.entry).map(Vec::as_slice);
        of.unwrap_or_default()
    }
}

/// Whether what ended with `span` did so less than `long` before `now`.
fn within(now: DateTime<Utc>, span: Span, long: TimeDelta) -> bool {
    now.timestamp_millis() - span.to_ms < long.num_milliseconds()
}

fn is_tied(ties: &[Tie]) -> bool {
    ties.iter().any(|tie| tie.active)
}

/// Whether somebody said that a recording with these `ties` is not of `event`, a node.
fn taken_away(ties: &[Tie], event: &str) -> bool {
    ties.iter().any(|tie| tie.event == event && !tie.active)
}

/// `calendar.tie_by_time`: the rule, asked for the recordings of the drive it has not
/// decided for on this device. While an agenda was not read it waits, since the one
/// event it knows of may not be the only one.
///
/// # Errors
/// `UNAVAILABLE` when the drive or its graph cannot be read.
pub fn tie_by_time<Z: TimeZone>(
    drive: &dyn Drive,
    hand: &dyn Hand,
    target: &CalendarTarget,
    zone: &Z,
    now: DateTime<Utc>,
) -> Result<CalendarByTimeVm, OpError> {
    // The rule's own tie of a folder that counts no more is no answer: it goes to the one
    // that does.
    let outdated = |recording: &Recording, tie: &Tie| {
        tie.by_time && tie.active && tie.entry.as_ref() != Some(&recording.entry)
    };
    // A tie of the rule that was taken away stays so on every device.
    let answered = |recording: &Recording, ties: &[Tie]| {
        ties.iter()
            .any(|tie| (tie.active || tie.by_time) && !outdated(recording, tie))
    };
    let recordings = drive.recordings(true).map_err(not_open)?;
    let listed = Listed::of(drive, recordings, zone, |recording, _, ties| {
        !recording.decided && !answered(recording, ties)
    })?;
    let events = meetings_in(&listed.agendas);
    let spans: Vec<Span> = events.iter().map(|meeting| meeting.span).collect();
    let whole = listed.agendas.unread.is_empty();

    let mut said = CalendarByTimeVm::default();
    let mut decided = Vec::new();
    for recording in listed.recordings.iter().filter(|one| !one.decided) {
        let Some(span) = recording.made() else {
            continue;
        };
        let ties = listed.ties(recording);
        // Its meeting may come with the calendar's next reading.
        let late = !events.is_empty() && !within(now, span, WAITS);
        let concluded = answered(recording, ties)
            || match fit(span, &spans) {
                Fit::Nothing => whole && late,
                // A time nobody vouches for ties nothing by itself.
                _ if recording.uncertain => {
                    said.left += 1;
                    whole
                }
                Fit::Parts(_) => {
                    said.left += 1;
                    whole && late
                }
                Fit::Several(_) => {
                    said.left += 1;
                    whole
                }
                Fit::One(at) => {
                    let Meeting { of, event, .. } = &events[at];
                    let node = event_node(&target.domain, *of, event);
                    // Of what somebody took away nothing is said again, nor of an event
                    // that can have no node.
                    let node = node.filter(|node| !taken_away(ties, &node.id));
                    let to = To::Entry(recording.entry.clone());
                    match node
                        .filter(|_| whole)
                        .map(|node| hand.tie(&node, &to, true))
                    {
                        Some(Made::Tied(_)) => {
                            said.tied += 1;
                            for tie in ties.iter().filter(|tie| outdated(recording, tie)) {
                                hand.untie(&tie.edge);
                            }
                            true
                        }
                        Some(Made::Later(_)) => {
                            said.left += 1;
                            false
                        }
                        Some(Made::Never(_)) | None => {
                            said.left += 1;
                            whole
                        }
                    }
                }
            };
        if concluded {
            decided.push(recording.entry.clone());
        }
    }
    drive.decide(&decided);
    Ok(said)
}

/// `calendar.meetings`: the meeting of each recording this device knows, or those it
/// could be of. It changes nothing: what ties by time is [`tie_by_time`].
///
/// # Errors
/// `UNAVAILABLE` when the drive or its graph cannot be read.
pub fn meetings<Z: TimeZone>(
    drive: &dyn Drive,
    target: &CalendarTarget,
    zone: &Z,
    now: DateTime<Utc>,
) -> Result<CalendarMeetingsVm, OpError> {
    let mut recordings = drive.recordings(false).map_err(not_open)?;
    recordings.sort_by_key(|one| Reverse(one.span.map(|span| span.from_ms)));
    recordings.truncate(LISTED);
    let listed = Listed::of(drive, recordings, zone, |_, span, ties| {
        is_tied(ties) || within(now, span, OFFERED)
    })?;
    let agendas = &listed.agendas;
    let events = meetings_in(agendas);
    let spans: Vec<Span> = events.iter().map(|meeting| meeting.span).collect();

    let vm = |at: usize| {
        let Meeting {
            of: (folder, calendar),
            event,
            when,
            span,
        } = &events[at];
        CalendarMeetingVm {
            at: Some(CalendarEventAt {
                folder: (*folder).to_owned(),
                calendar: (*calendar).to_owned(),
                id: event.id.clone(),
                on: when.days(zone).0.to_string(),
            }),
            title: titled(&event.title, UNTITLED_EVENT),
            when: Some(clocked(*span, zone, true)),
            node: None,
            edge: None,
            by_time: false,
            waiting: false,
        }
    };
    // Every event by its node, whatever a rule may say of it.
    let by_node: BTreeMap<String, (Named<'_>, &Event, When)> = agendas
        .events()
        .into_iter()
        .map(|((of, id), (event, when))| {
            let node = node_id(&target.domain, of.0, of.1, id);
            (node, (of, event, when))
        })
        .collect();
    let of_tie = |tie: &Tie| {
        let event = by_node.get(&tie.event);
        CalendarMeetingVm {
            at: event.map(|((folder, calendar), event, when)| CalendarEventAt {
                folder: (*folder).to_owned(),
                calendar: (*calendar).to_owned(),
                id: event.id.clone(),
                on: when.days(zone).0.to_string(),
            }),
            title: match event {
                Some((_, event, _)) => titled(&event.title, UNTITLED_EVENT),
                None => titled(&tie.event_title, UNTITLED_EVENT),
            },
            when: event.map(|(_, _, when)| match Span::of(*when) {
                Some(span) => clocked(span, zone, true),
                None => range::name(when.days(zone).0),
            }),
            node: Some(tie.event.clone()),
            edge: Some(tie.edge.clone()),
            by_time: tie.by_time,
            waiting: tie.waiting,
        }
    };
    let recordings = listed
        .recordings
        .iter()
        .filter_map(|recording| {
            let ties = listed.ties(recording);
            // A person's tie before one by time.
            let meeting = ties
                .iter()
                .filter(|tie| tie.active)
                .min_by_key(|tie| tie.by_time)
                .map(of_tie);
            let near = recording.made().filter(|span| within(now, *span, OFFERED));
            let fits = match near.map(|span| fit(span, &spans)) {
                Some(Fit::One(at)) if meeting.is_none() => vec![at],
                Some(Fit::Several(fits) | Fit::Parts(fits)) if meeting.is_none() => fits,
                _ => Vec::new(),
            };
            // Whoever said that it is of no such meeting is not asked again here.
            let offered: Vec<CalendarMeetingVm> = fits
                .into_iter()
                .filter(|at| {
                    let Meeting { of, event, .. } = &events[*at];
                    !taken_away(ties, &node_id(&target.domain, of.0, of.1, &event.id))
                })
                .map(vm)
                .collect();
            (meeting.is_some() || !offered.is_empty()).then(|| CalendarRecordingVm {
                entry: recording.entry.clone(),
                folder: recording.folder.clone(),
                meeting,
                offered,
            })
        })
        .collect();
    Ok(CalendarMeetingsVm { recordings })
}

/// `calendar.tie`.
///
/// # Errors
/// As [`event`]; `INVALID_ARGUMENT` when not exactly one thing is named to tie.
pub fn tie<Z: TimeZone>(
    drive: &dyn Drive,
    hand: &dyn Hand,
    input: &CalendarTieInput,
    zone: &Z,
) -> Result<CalendarTieVm, OpError> {
    let to = match (&input.entry, &input.node) {
        (Some(entry), None) => To::Entry(entry.clone()),
        (None, Some(node)) => To::Node(node.clone()),
        _ => return Err(OpError::invalid_argument("/entry", "an entry or a node")),
    };
    let agendas = agendas_of(drive, &input.event)?;
    let (of, event, _) = found(&agendas, &input.event, zone)?;
    let Some(node) = event_node(&input.target.domain, of, event) else {
        return Ok(CalendarTieVm {
            ok: false,
            sentence: NO_ADDRESS.to_owned(),
        });
    };
    let said = match hand.tie(&node, &to, false) {
        Made::Tied(sentence) => (true, sentence),
        Made::Never(sentence) | Made::Later(sentence) => (false, sentence),
    };
    Ok(CalendarTieVm {
        ok: said.0,
        sentence: line(&said.1),
    })
}
