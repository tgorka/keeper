//! What leads from the calendar, over drives told in the test: which meeting a
//! recording is of, what an event is tied to, and a day's journal page. Every change
//! asked of a drive is written down, so that a test can say there was none.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, FixedOffset, NaiveDate, TimeDelta, Utc};
use keeper_calendar_api::{
    CalendarEventAt, CalendarEventInput, CalendarMeetingsVm, CalendarPageInput, CalendarTarget,
    CalendarTieInput, CalendarTiedKind,
};
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::Decide;
use serde_json::{json, Value};

use crate::journal::{page, page_of, write_day, Note, Place};
use crate::module::{CalendarBinding, CalendarModule};
use crate::tests::{document, event as whole, now};
use crate::ties::{
    event, fit, meetings, node_id, tie, tie_by_time, EventNode, Fit, Made, Recording, Span, Tie, To,
};
use crate::{Connection, Drive, Found, Hand};

const SERVER: &str = "https://hq.example";

fn span(from: &str, to: &str) -> Span {
    let ms = |clock: &str| {
        let at: DateTime<Utc> = format!("2026-12-23T{clock}Z").parse().expect("a time");
        at.timestamp_millis()
    };
    Span {
        from_ms: ms(from),
        to_ms: ms(to),
    }
}

/// E10-REQ-14 and E10-REQ-15, the rule alone. The recording goes from 10:00 to 11:40,
/// a hundred minutes.
#[test]
fn a_recording_is_of_the_one_event_that_holds_half_of_it() {
    let recording = span("10:00:00", "11:40:00");
    let one = |from, to| vec![span(from, to)];
    let two = |a: (&str, &str), b: (&str, &str)| vec![span(a.0, a.1), span(b.0, b.1)];
    for (events, says) in [
        // Half of it, and not a second less.
        (one("09:00:00", "10:50:00"), Fit::One(0)),
        (one("09:00:00", "10:49:59"), Fit::Parts(vec![0])),
        (one("09:00:00", "10:49:00"), Fit::Parts(vec![0])),
        (one("10:50:00", "12:00:00"), Fit::One(0)),
        // It lies in it, or the event lies in it.
        (one("09:00:00", "12:00:00"), Fit::One(0)),
        (one("10:10:00", "11:10:00"), Fit::One(0)),
        (one("10:10:00", "10:40:00"), Fit::Parts(vec![0])),
        // It ends as the event begins.
        (one("11:40:00", "12:00:00"), Fit::Nothing),
        (vec![], Fit::Nothing),
        // Two at the same time, and one after the other with half of it each.
        (
            two(("10:00:00", "11:40:00"), ("10:00:00", "12:00:00")),
            Fit::Several(vec![0, 1]),
        ),
        (
            two(("09:00:00", "10:50:00"), ("10:50:00", "12:00:00")),
            Fit::Several(vec![0, 1]),
        ),
        // More of it in one than in the other: the one that has half of it.
        (
            two(("09:00:00", "10:51:00"), ("10:51:00", "12:00:00")),
            Fit::One(0),
        ),
        (
            two(("10:00:00", "10:20:00"), ("11:20:00", "12:00:00")),
            Fit::Parts(vec![0, 1]),
        ),
    ] {
        assert_eq!(fit(recording, &events), says, "{events:?}");
    }
    // Of an odd length half is half.
    let odd = Span {
        from_ms: 0,
        to_ms: 3,
    };
    let of = |to_ms| fit(odd, &[Span { from_ms: 0, to_ms }]);
    assert_eq!((of(1), of(2)), (Fit::Parts(vec![0]), Fit::One(0)));
    let none = span("10:00:00", "10:00:00");
    assert_eq!(fit(none, &one("09:00:00", "12:00:00")), Fit::Nothing);
}

/// An event's node has one id on every device, and no other event has it: not one of
/// another drive, calendar or folder, nor one whose names are cut elsewhere.
#[test]
fn an_events_node_has_one_id() {
    let id = node_id("alpha", "work", "primary", "plan");
    assert_eq!(id, node_id("alpha", "work", "primary", "plan"));
    // Any other keeper, whenever it is built: this one is written down.
    assert_eq!(id, "2VPHGM6GZEN7DGVR5KPRBEKD8S");
    for (domain, folder, calendar, event) in [
        ("beta", "work", "primary", "plan"),
        ("alpha", "home", "primary", "plan"),
        ("alpha", "work", "other", "plan"),
        ("alpha", "work", "primary", "plans"),
        ("alpha", "workp", "rimary", "plan"),
    ] {
        assert_ne!(id, node_id(domain, folder, calendar, event));
    }
}

#[derive(Default)]
struct Graph {
    ties: Vec<Tie>,
    /// Every change that was asked for, in words.
    changes: Vec<String>,
    decided: BTreeSet<String>,
    pages: Vec<Note>,
    /// The months whose agendas were read, in order.
    months: Vec<String>,
}

/// One drive: its agendas, its recordings, and the graph beside it.
struct Told {
    agendas: Vec<(String, Result<String, String>)>,
    recordings: Vec<Recording>,
    place: Place,
    /// What the graph says instead of a tie.
    refuses: Option<Made>,
    /// While it is held the times of the recordings are still being read.
    slow: Arc<Mutex<()>>,
    graph: Mutex<Graph>,
}

impl Told {
    fn new(events: &[Value], recordings: &[(&str, Span)]) -> Self {
        let path = "calendar/agenda/work/2026-12.json".to_owned();
        Self {
            agendas: vec![(path, Ok(document("primary", "2026-12", events)))],
            recordings: recordings
                .iter()
                .map(|(name, span)| Recording {
                    entry: format!("entry-{name}"),
                    folder: format!("media/recordings/2026/{name}"),
                    title: (*name).to_owned(),
                    same: Vec::new(),
                    span: Some(*span),
                    uncertain: false,
                    decided: false,
                })
                .collect(),
            place: Place::Free,
            refuses: None,
            slow: Arc::default(),
            graph: Mutex::default(),
        }
    }

    fn changes(&self) -> Vec<String> {
        self.graph.lock().expect("the graph").changes.clone()
    }

    /// What this device remembers is gone, as after its list was built anew.
    fn forget(&self) {
        self.graph.lock().expect("the graph").decided.clear();
    }

    /// What the list says once the rule was asked.
    fn meetings(&self) -> CalendarMeetingsVm {
        self.meetings_at(now())
    }

    fn meetings_at(&self, now: DateTime<Utc>) -> CalendarMeetingsVm {
        self.ruled_at(now);
        self.listed_at(now)
    }

    fn ruled_at(&self, now: DateTime<Utc>) -> (u32, u32) {
        let said = tie_by_time(self, &Writes(self), &target("alpha"), &Utc, now);
        let said = said.expect("an answer");
        (said.tied, said.left)
    }

    /// What the list says, which asks nothing of the rule.
    fn listed_at(&self, now: DateTime<Utc>) -> CalendarMeetingsVm {
        meetings(self, &target("alpha"), &Utc, now).expect("an answer")
    }
}

impl Drive for Told {
    fn agendas(&self, months: &[String]) -> Result<Vec<Found>, String> {
        let mut graph = self.graph.lock().expect("the graph");
        graph.months.extend(months.iter().cloned());
        drop(graph);
        let of = |path: &str| months.iter().any(|month| path.contains(month.as_str()));
        Ok(self
            .agendas
            .iter()
            .filter(|(path, _)| of(path))
            .map(|(path, text)| Found {
                folder: path.split('/').nth(2).expect("a folder").to_owned(),
                path: path.clone(),
                text: text.clone(),
            })
            .collect())
    }
    fn tied(&self, _: &[&str]) -> BTreeSet<String> {
        BTreeSet::new()
    }
    fn connections(&self, _: i64) -> Vec<Connection> {
        Vec::new()
    }
    fn recordings(&self, look: bool) -> Result<Vec<Recording>, String> {
        let _slow = look.then(|| self.slow.lock().expect("read"));
        let graph = self.graph.lock().expect("the graph");
        let mut recordings = self.recordings.clone();
        for one in &mut recordings {
            one.decided = graph.decided.contains(&one.entry);
        }
        Ok(recordings)
    }
    fn decide(&self, entries: &[String]) {
        let mut graph = self.graph.lock().expect("the graph");
        graph.decided.extend(entries.iter().cloned());
    }
    fn ties_of(&self, events: &[String]) -> Result<Vec<Tie>, String> {
        let graph = self.graph.lock().expect("the graph");
        let of = |tie: &&Tie| events.contains(&tie.event);
        Ok(graph.ties.iter().filter(of).cloned().collect())
    }
    fn meetings_of(&self, entries: &[String]) -> Result<BTreeMap<String, Vec<Tie>>, String> {
        let graph = self.graph.lock().expect("the graph");
        let mut out: BTreeMap<String, Vec<Tie>> = BTreeMap::new();
        for tie in &graph.ties {
            if let Some(entry) = tie.entry.as_ref().filter(|entry| entries.contains(entry)) {
                out.entry(entry.clone()).or_default().push(tie.clone());
            }
        }
        Ok(out)
    }
    fn notes_of(&self, _: NaiveDate) -> Result<Vec<Note>, String> {
        Ok(self.graph.lock().expect("the graph").pages.clone())
    }
    fn place_of(&self, _: NaiveDate) -> Result<Place, String> {
        Ok(self.place.clone())
    }
    fn hand<'a>(&'a self, _: &'a Decide) -> Box<dyn Hand + 'a> {
        Box::new(Writes(self))
    }
}

struct Writes<'a>(&'a Told);

impl Hand for Writes<'_> {
    fn tie(&self, event: &EventNode, to: &To, by_time: bool) -> Made {
        if let Some(refused) = &self.0.refuses {
            return refused.clone();
        }
        let mut graph = self.0.graph.lock().expect("the graph");
        let (To::Entry(name) | To::Node(name)) = to;
        let edge = format!("{}/{name}/{by_time}", event.id);
        graph.changes.push(format!("tie {} to {name}", event.title));
        if let Some(tie) = graph.ties.iter_mut().find(|tie| tie.edge == edge) {
            if by_time {
                return Made::Never("It was taken away.".to_owned());
            }
            tie.active = true;
            return Made::Tied("Saved.".to_owned());
        }
        graph.ties.push(Tie {
            edge,
            event: event.id.clone(),
            event_title: event.title.clone(),
            node: format!("node-{name}"),
            title: name.clone(),
            entry: matches!(to, To::Entry(_)).then(|| name.clone()),
            kind: match to {
                To::Entry(_) => CalendarTiedKind::Recording,
                To::Node(_) => CalendarTiedKind::Page,
            },
            by_time,
            active: true,
            waiting: false,
        });
        Made::Tied("Saved.".to_owned())
    }

    fn untie(&self, edge: &str) -> (bool, String) {
        let mut graph = self.0.graph.lock().expect("the graph");
        graph.changes.push("untie".to_owned());
        for tie in graph.ties.iter_mut().filter(|tie| tie.edge == edge) {
            tie.active = false;
        }
        (true, "Saved.".to_owned())
    }

    fn write_day(&self, day: NaiveDate) -> Result<Note, String> {
        let mut graph = self.0.graph.lock().expect("the graph");
        graph.changes.push(format!("write {day}"));
        let note = Note {
            node: Some(format!("page-{day}")),
            title: day.to_string(),
            date: Some(day.to_string()),
            path: Some(format!("wiki/journal/2026/{day}.md")),
        };
        graph.pages.push(note.clone());
        Ok(note)
    }
}

fn target(domain: &str) -> CalendarTarget {
    CalendarTarget {
        server: SERVER.to_owned(),
        domain: domain.to_owned(),
    }
}

/// An event of 23 December, from one clock to another in UTC.
fn event_at(id: &str, from: &str, to: &str) -> Value {
    whole(
        id,
        &format!("2026-12-23T{from}:00Z"),
        &format!("2026-12-23T{to}:00Z"),
    )
}

fn at(id: &str) -> CalendarEventAt {
    CalendarEventAt {
        folder: "work".to_owned(),
        calendar: "primary".to_owned(),
        id: id.to_owned(),
        on: "2026-12-23".to_owned(),
    }
}

fn opened(drive: &Told, id: &str) -> keeper_calendar_api::CalendarEventTiesVm {
    let input = CalendarEventInput {
        target: target("alpha"),
        event: at(id),
    };
    event(drive, &input, &Utc).expect("the event")
}

/// The meeting of the one recording in `answer`, and the titles offered for it.
fn said(answer: &CalendarMeetingsVm) -> (Option<&str>, Vec<&str>) {
    let Some(one) = answer.recordings.first() else {
        return (None, Vec::new());
    };
    let meeting = one.meeting.as_ref().map(|meeting| meeting.title.as_str());
    (
        meeting,
        one.offered.iter().map(|one| one.title.as_str()).collect(),
    )
}

/// E10-REQ-14: half of a recording in one event ties the two, by one change that says
/// it was by time; less than half is offered on both sides and changes nothing.
#[test]
fn half_of_a_recording_ties_it_and_less_is_offered() {
    let talk = [("talk", span("10:00:00", "11:40:00"))];
    let half = Told::new(&[event_at("plan", "09:00", "10:50")], &talk);
    // Until the rule was asked it is offered: a list that is read ties nothing.
    for _ in 0..2 {
        assert_eq!(said(&half.listed_at(now())), (None, vec!["Event plan"]));
    }
    assert_eq!(half.changes(), [""; 0]);
    assert_eq!(
        (half.ruled_at(now()), half.ruled_at(now())),
        ((1, 0), (0, 0))
    );
    let answer = half.listed_at(now());
    assert_eq!(said(&answer), (Some("Event plan"), vec![]));
    let meeting = answer.recordings[0].meeting.as_ref().expect("a meeting");
    assert!(meeting.by_time && !meeting.waiting);
    assert_eq!(meeting.at, Some(at("plan")));
    assert_eq!(
        meeting.when.as_deref(),
        Some("Wednesday 23 December, 09:00–10:50")
    );
    assert_eq!(
        meeting.node.as_deref(),
        Some(&*node_id("alpha", "work", "primary", "plan"))
    );
    assert_eq!(half.changes(), ["tie Event plan to entry-talk"]);
    let [tied] = &opened(&half, "plan").tied[..] else {
        panic!("one tie");
    };
    assert_eq!(
        (tied.kind, tied.by_time),
        (CalendarTiedKind::Recording, true)
    );

    let less = Told::new(&[event_at("plan", "09:00", "10:49")], &talk);
    assert_eq!(less.ruled_at(now()), (0, 1));
    assert_eq!(said(&less.listed_at(now())), (None, vec!["Event plan"]));
    let of = opened(&less, "plan");
    assert!(of.tied.is_empty());
    let [offer] = &of.offered[..] else {
        panic!("one offer: {of:?}");
    };
    assert_eq!((&*offer.entry, &*offer.when), ("entry-talk", "10:00–11:40"));
    assert!(!offer.taken_away);
    assert_eq!(less.changes(), [""; 0]);
}

/// E10-REQ-15: two events at the same time are both offered, and nothing is changed.
#[test]
fn a_recording_that_fits_two_events_is_tied_to_neither() {
    let drive = Told::new(
        &[
            event_at("plan", "10:00", "11:00"),
            event_at("standup", "10:00", "11:00"),
        ],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    for _ in 0..2 {
        let answer = drive.meetings();
        assert_eq!(said(&answer), (None, vec!["Event plan", "Event standup"]));
    }
    for id in ["plan", "standup"] {
        assert_eq!(opened(&drive, id).offered.len(), 1);
    }
    assert_eq!(drive.changes(), [""; 0]);

    // A person says which: then it is of that one, and offered no more.
    let input = CalendarTieInput {
        target: target("alpha"),
        event: at("standup"),
        entry: Some("entry-talk".to_owned()),
        node: None,
    };
    assert!(tie(&drive, &Writes(&drive), &input, &Utc).expect("tied").ok);
    assert_eq!(said(&drive.meetings()), (Some("Event standup"), vec![]));
    assert!(opened(&drive, "plan").offered.is_empty());
}

/// Whole days, what does not take place and what was declined are no meeting of a
/// recording. An answer nobody gave yet is no refusal.
#[test]
fn some_events_never_match_by_time() {
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let with = |key: &str, value: Value| {
        let mut one = event_at("odd", "10:00", "11:00");
        one[key] = value;
        one
    };
    for never in [
        whole("odd", "2026-12-23", "2026-12-24"),
        with("status", json!("cancelled")),
        with("response", json!("declined")),
    ] {
        let drive = Told::new(&[never], &talk);
        assert_eq!(drive.meetings().recordings, []);
        assert_eq!(drive.changes(), [""; 0]);
    }
    let asked = Told::new(&[with("response", json!("needs_action"))], &talk);
    assert_eq!(said(&asked.meetings()), (Some("Event odd"), vec![]));
}

/// E10-REQ-14: *Not this meeting* holds: not when the rule is asked again, nor when this
/// device's list was built anew. The person finds it where they took it away.
#[test]
fn not_this_meeting_is_never_tied_by_time_again() {
    let drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    let edge = drive.meetings().recordings[0]
        .meeting
        .as_ref()
        .and_then(|meeting| meeting.edge.clone())
        .expect("the relation");
    assert!(Writes(&drive).untie(&edge).0);
    let before = drive.changes();
    for _ in 0..2 {
        assert_eq!(drive.meetings().recordings, []);
        drive.forget();
    }
    assert_eq!(drive.changes(), before);
    let of = opened(&drive, "plan");
    assert!(of.tied.is_empty() && of.offered[0].taken_away);
    // And a day before anybody would look again: it has an answer already.
    assert_eq!(drive.graph.lock().expect("the graph").decided.len(), 0);
    drive.meetings();
    assert_eq!(drive.graph.lock().expect("the graph").decided.len(), 1);
}

/// What a person tied and took away again is no more tied by time than what the rule
/// tied: not on a device that never asked the rule for it either.
#[test]
fn what_a_person_took_away_is_not_tied_by_time() {
    let drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    let node = EventNode {
        id: node_id("alpha", "work", "primary", "plan"),
        title: "Event plan".to_owned(),
        url: "https://calendar.example/event".to_owned(),
        start: "2026-12-23T10:00:00Z".to_owned(),
    };
    let talk = To::Entry("entry-talk".to_owned());
    assert!(matches!(
        Writes(&drive).tie(&node, &talk, false),
        Made::Tied(_)
    ));
    let edge = opened(&drive, "plan").tied[0].edge.clone();
    assert!(Writes(&drive).untie(&edge).0);
    let before = drive.changes();
    assert_eq!(drive.meetings().recordings, []);
    drive.forget();
    assert_eq!(drive.meetings().recordings, []);
    assert_eq!(drive.changes(), before);
}

/// A time its source does not vouch for ties nothing by itself, however well it fits: the
/// event is offered, with that word, and a person may say so. A source that vouches for
/// it later has the rule asked, as by the memory of the device.
#[test]
fn an_uncertain_time_is_offered_and_never_tied_by_itself() {
    let mut drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    drive.recordings[0].uncertain = true;
    assert_eq!(
        (drive.ruled_at(now()), drive.ruled_at(now())),
        ((0, 1), (0, 0))
    );
    assert_eq!(said(&drive.listed_at(now())), (None, vec!["Event plan"]));
    let of = opened(&drive, "plan");
    assert!(of.tied.is_empty());
    assert_eq!(of.offered[0].when, "10:05–10:55, time uncertain");
    assert_eq!(drive.changes(), [""; 0]);
    let input = CalendarTieInput {
        target: target("alpha"),
        event: at("plan"),
        entry: Some("entry-talk".to_owned()),
        node: None,
    };
    assert!(tie(&drive, &Writes(&drive), &input, &Utc).expect("tied").ok);
    assert_eq!(said(&drive.meetings()), (Some("Event plan"), vec![]));

    let mut drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    drive.recordings[0].uncertain = true;
    drive.meetings();
    drive.recordings[0].uncertain = false;
    drive.forget();
    assert_eq!(said(&drive.meetings()), (Some("Event plan"), vec![]));
}

/// A drive with two events, whose recording was tied to the first while another folder of
/// it counted; `by_time` as the rule or a person did.
fn corrected(by_time: bool) -> Told {
    let events = [
        event_at("plan", "10:00", "11:00"),
        event_at("standup", "12:00", "13:00"),
    ];
    let mut drive = Told::new(&events, &[("old", span("10:05:00", "10:55:00"))]);
    if by_time {
        assert_eq!(drive.ruled_at(now()), (1, 0));
    } else {
        let input = CalendarTieInput {
            target: target("alpha"),
            event: at("plan"),
            entry: Some("entry-old".to_owned()),
            node: None,
        };
        assert!(tie(&drive, &Writes(&drive), &input, &Utc).expect("tied").ok);
    }
    drive.recordings[0] = Recording {
        entry: "entry-new".to_owned(),
        folder: "media/recordings/2026/new".to_owned(),
        title: "new".to_owned(),
        same: vec!["entry-old".to_owned()],
        span: Some(span("12:05:00", "12:55:00")),
        uncertain: false,
        decided: false,
    };
    drive
}

/// Of two folders of one recording the one that counts is tied: what the rule tied of the
/// other goes to it, by its own time. What a person said of the other they said of it.
#[test]
fn of_two_folders_of_one_recording_the_one_that_counts_is_tied() {
    let drive = corrected(true);
    // Until the rule was asked the meeting it had is the one it has.
    assert_eq!(said(&drive.listed_at(now())).0, Some("Event plan"));
    assert_eq!(
        (drive.ruled_at(now()), drive.ruled_at(now())),
        ((1, 0), (0, 0))
    );
    assert_eq!(
        said(&drive.listed_at(now())),
        (Some("Event standup"), vec![])
    );
    assert!(opened(&drive, "plan").tied.is_empty());
    let [tied] = &opened(&drive, "standup").tied[..] else {
        panic!("one tie");
    };
    assert_eq!(tied.node, "node-entry-new");

    let drive = corrected(false);
    let before = drive.changes();
    assert_eq!(said(&drive.meetings()), (Some("Event plan"), vec![]));
    assert_eq!(drive.changes(), before);

    // Taken away of the one, it is not tied of the other.
    let drive = corrected(true);
    let edge = opened(&drive, "plan").tied[0].edge.clone();
    assert!(Writes(&drive).untie(&edge).0);
    let before = drive.changes();
    drive.meetings();
    drive.forget();
    drive.meetings();
    assert_eq!(drive.changes(), before);
}

/// A recording that says it went on for days was written down wrong: it is of nothing,
/// and no agenda of all its months is read for it.
#[test]
fn a_recording_without_a_true_length_is_of_nothing() {
    let day = 24 * 3_600_000;
    let end = span("10:05:00", "10:55:00").to_ms;
    for from_ms in [i64::MIN, 0, end - 3 * day, end + 1] {
        let wrong = Span {
            from_ms,
            to_ms: end,
        };
        let drive = Told::new(&[event_at("plan", "10:00", "11:00")], &[("talk", wrong)]);
        assert_eq!(drive.meetings().recordings, []);
        assert_eq!(drive.graph.lock().expect("the graph").months, [""; 0]);
        assert!(opened(&drive, "plan").offered.is_empty());
        assert_eq!(drive.changes(), [""; 0]);
    }
}

/// A person on one device and the rule on another tied the same two: that is one thing
/// on the event, and the person said so.
#[test]
fn what_is_tied_twice_is_listed_once() {
    let drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    assert_eq!(said(&drive.meetings()), (Some("Event plan"), vec![]));
    let input = CalendarTieInput {
        target: target("alpha"),
        event: at("plan"),
        entry: Some("entry-talk".to_owned()),
        node: None,
    };
    assert!(tie(&drive, &Writes(&drive), &input, &Utc).expect("tied").ok);
    assert_eq!(drive.graph.lock().expect("the graph").ties.len(), 2);
    let [tied] = &opened(&drive, "plan").tied[..] else {
        panic!("one row");
    };
    assert!(!tied.by_time);
    let answer = drive.meetings();
    let meeting = answer.recordings[0].meeting.as_ref().expect("a meeting");
    assert!(!meeting.by_time);
}

/// The rule is asked once for a recording. One that fits nothing yet is looked at for a
/// day, since its meeting may come with the calendar's next reading.
#[test]
fn the_rule_decides_once() {
    let ended: DateTime<Utc> = "2026-12-23T10:55:00Z".parse().expect("a time");
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let other = event_at("other", "14:00", "15:00");
    let mut drive = Told::new(std::slice::from_ref(&other), &talk);
    let with = |events: &[Value]| {
        let path = "calendar/agenda/work/2026-12.json".to_owned();
        vec![(path, Ok(document("primary", "2026-12", events)))]
    };
    drive.meetings_at(ended + TimeDelta::hours(1));
    drive.agendas = with(&[other.clone(), event_at("plan", "10:00", "11:00")]);
    let answer = drive.meetings_at(ended + TimeDelta::hours(2));
    assert_eq!(said(&answer).0, Some("Event plan"));

    let mut late = Told::new(std::slice::from_ref(&other), &talk);
    late.meetings_at(ended + TimeDelta::days(1));
    late.agendas = with(&[other, event_at("plan", "10:00", "11:00")]);
    let answer = late.meetings_at(ended + TimeDelta::days(2));
    // It is still said, for a person to tie.
    assert_eq!(said(&answer), (None, vec!["Event plan"]));
    assert_eq!(late.changes(), [""; 0]);
    let answer = late.meetings_at(ended + TimeDelta::days(63));
    assert_eq!(answer.recordings, []);
}

/// While a calendar was not read the one event known of may not be the only one: it is
/// offered, and tied once the other says nothing against it. What the graph does not
/// take now is asked for again; what it never takes is not.
#[test]
fn the_rule_waits_for_every_calendar_and_for_the_graph() {
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let mut drive = Told::new(&[event_at("plan", "10:00", "11:00")], &talk);
    let team = "calendar/agenda/team/2026-12.json".to_owned();
    drive
        .agendas
        .push((team, Err("It is not here.".to_owned())));
    assert_eq!(said(&drive.meetings()), (None, vec!["Event plan"]));
    assert_eq!(drive.changes(), [""; 0]);
    drive.agendas.pop();
    drive.refuses = Some(Made::Later("The graph is not here.".to_owned()));
    assert_eq!(said(&drive.meetings()), (None, vec!["Event plan"]));
    drive.refuses = None;
    assert_eq!(said(&drive.meetings()).0, Some("Event plan"));

    let mut never = Told::new(&[event_at("plan", "10:00", "11:00")], &talk);
    never.refuses = Some(Made::Never("It is archived.".to_owned()));
    never.meetings();
    never.refuses = None;
    never.meetings();
    assert_eq!(never.changes(), [""; 0]);
}

/// An event that moved keeps its node, and a recording leads to where it is now; one
/// that is gone from the agenda keeps the title its node has.
#[test]
fn an_event_that_moved_or_went_is_still_the_meeting() {
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let mut drive = Told::new(&[event_at("plan", "10:00", "11:00")], &talk);
    drive.meetings();
    let path = "calendar/agenda/work/2026-12.json".to_owned();
    let mut moved = whole("plan", "2026-12-28T08:00:00Z", "2026-12-28T09:00:00Z");
    moved["title"] = json!("Planning, moved");
    drive.agendas = vec![(path.clone(), Ok(document("primary", "2026-12", &[moved])))];
    let answer = drive.meetings();
    let meeting = answer.recordings[0].meeting.as_ref().expect("a meeting");
    assert_eq!(meeting.title, "Planning, moved");
    let on = meeting.at.as_ref().map(|at| at.on.as_str());
    assert_eq!(on, Some("2026-12-28"));

    drive.agendas = vec![(path, Ok(document("primary", "2026-12", &[])))];
    let answer = drive.meetings();
    let meeting = answer.recordings[0].meeting.as_ref().expect("a meeting");
    assert_eq!((&*meeting.title, &meeting.at), ("Event plan", &None));
    assert!(meeting.node.is_some());
    assert_eq!(drive.changes().len(), 1);
}

/// An event without an address of its own cannot have a node: it is said, by the event
/// and to whoever tries. One that is not in the calendar on that day is no event.
#[test]
fn an_event_without_an_address_is_tied_to_nothing() {
    let mut bare = event_at("bare", "10:00", "11:00");
    bare["url"] = Value::Null;
    let drive = Told::new(&[bare], &[("talk", span("10:05:00", "10:55:00"))]);
    assert_eq!(said(&drive.meetings()), (None, vec!["Event bare"]));
    let why = opened(&drive, "bare").untieable.expect("a sentence");
    let input = |id: &str, node: Option<&str>, entry: Option<&str>| CalendarTieInput {
        target: target("alpha"),
        event: at(id),
        entry: entry.map(str::to_owned),
        node: node.map(str::to_owned),
    };
    let asked = tie(
        &drive,
        &Writes(&drive),
        &input("bare", Some("n"), None),
        &Utc,
    );
    let asked = asked.expect("an answer");
    assert!(!asked.ok && asked.sentence == why);
    for (id, node, entry, reason) in [
        ("gone", Some("n"), None, "no_event"),
        ("bare", None, None, "/entry"),
        ("bare", Some("n"), Some("e"), "/entry"),
    ] {
        let refused = tie(&drive, &Writes(&drive), &input(id, node, entry), &Utc);
        assert_eq!(refused.expect_err("refused").reason, reason);
    }
    assert_eq!(drive.changes(), [""; 0]);
}

// ── through the module, as a window asks ───────────────────────────────

/// A window over these drives, each with its domain.
fn window(drives: &[(&str, Arc<Told>)]) -> LocalDispatcher {
    let bindings = drives.iter().map(|(domain, drive)| CalendarBinding {
        server: SERVER.to_owned(),
        domain: (*domain).to_owned(),
        drive: Arc::clone(drive) as Arc<dyn Drive>,
    });
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let module = Arc::new(CalendarModule::new(bindings.collect()));
    keeper_runtime::Runtime::build(info, vec![module])
        .expect("starts")
        .1
}

/// INV-5: ten events opened, and the days they are on, make no node and ask the graph
/// for no change.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_ten_events_changes_nothing() {
    let ids: Vec<String> = (0..10).map(|n| format!("event-{n}")).collect();
    let events: Vec<Value> = ids
        .iter()
        .map(|id| event_at(id, "10:00", "11:00"))
        .collect();
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let drive = Arc::new(Told::new(&events, &talk));
    let window = window(&[("alpha", Arc::clone(&drive))]);
    let of = |more: Value| {
        let mut input = json!({"target": target("alpha")});
        for (key, value) in more.as_object().expect("fields") {
            input[key] = value.clone();
        }
        input
    };
    for id in &ids {
        let event = at(id);
        let answer = window
            .call("calendar.event", of(json!({"event": event})))
            .await;
        assert_eq!(answer.expect("the event")["event"]["id"], json!(id));
    }
    for (asked, more) in [
        ("calendar.days", json!({"from": "2026-12-23"})),
        ("calendar.page", json!({"date": "2026-12-23"})),
        ("calendar.meetings", json!({})),
    ] {
        assert!(window.call(asked, of(more)).await.is_ok(), "{asked}");
    }
    assert_eq!(drive.changes(), [""; 0]);
    assert!(drive.graph.lock().expect("the graph").ties.is_empty());
}

/// E10-REQ-16: a private recording during a company's meeting. Each drive is asked by
/// itself, nothing is tied in either, and neither answer has a word of the other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recording_is_never_tied_to_another_drives_meeting() {
    let mine = Arc::new(Told::new(&[], &[("lullaby", span("10:05:00", "10:55:00"))]));
    let team = Arc::new(Told::new(&[event_at("merger", "10:00", "11:00")], &[]));
    let window = window(&[("alpha", Arc::clone(&mine)), ("beta", Arc::clone(&team))]);
    let mut said = Vec::new();
    for domain in ["alpha", "beta"] {
        let input = || json!({"target": target(domain)});
        let ruled = window.call("calendar.tie_by_time", input()).await;
        assert_eq!(ruled.expect("an answer"), json!({"tied": 0, "left": 0}));
        let answer = window.call("calendar.meetings", input()).await;
        said.push(answer.expect("an answer").to_string());
    }
    let input = json!({"target": target("beta"), "event": at("merger")});
    let answer = window
        .call("calendar.event", input)
        .await
        .expect("the event");
    assert_eq!(
        (&answer["tied"], &answer["offered"]),
        (&json!([]), &json!([]))
    );
    said.push(answer.to_string());
    assert!(!said[0].contains("merger") && !said[0].contains("beta"));
    for of_team in &said[1..] {
        assert!(!of_team.contains("lullaby") && !of_team.contains("alpha"));
    }
    assert_eq!((mine.changes(), team.changes()), (vec![], vec![]));
    // The id of a node says nothing of another drive that has the same event.
    let ids = ["alpha", "beta"].map(|domain| node_id(domain, "work", "primary", "merger"));
    assert_ne!(ids[0], ids[1]);
}

/// E10-REQ-12: a day's page is made once, however often and however fast it is asked for.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_day_is_written_once() {
    let drive = Arc::new(Told::new(&[], &[]));
    let window = window(&[("alpha", Arc::clone(&drive))]);
    let input = || json!({"target": target("alpha"), "date": "2026-12-23"});
    let before = window.call("calendar.page", input()).await.expect("a day");
    assert_eq!(
        (&before["page"], &before["closed"]),
        (&Value::Null, &Value::Null)
    );
    assert_eq!(before["name"], "Wednesday 23 December");
    let (first, second) = tokio::join!(
        window.call("calendar.write_day", input()),
        window.call("calendar.write_day", input()),
    );
    let first = first.expect("a page");
    assert_eq!(first, second.expect("the same page"));
    assert_eq!(first["page"]["node"], "page-2026-12-23");
    assert_eq!(drive.changes(), ["write 2026-12-23"]);
    let after = window.call("calendar.page", input()).await.expect("a day");
    assert_eq!(after, first);
}

/// While the rule still reads one drive's recordings a person ties and writes, in that
/// drive and in any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nobody_waits_for_the_rule() {
    let talk = [("talk", span("10:05:00", "10:55:00"))];
    let drives = ["alpha", "beta"].map(|domain| {
        let drive = Told::new(&[event_at("plan", "10:00", "11:00")], &talk);
        (domain, Arc::new(drive))
    });
    let window = Arc::new(window(&drives));
    let slow = Arc::clone(&drives[0].1.slow);
    let (hold, held) = std::sync::mpsc::channel::<()>();
    let (ready, is_ready) = std::sync::mpsc::channel::<()>();
    let reading = std::thread::spawn(move || {
        let _slow = slow.lock().expect("read");
        ready.send(()).expect("heard");
        let _ = held.recv();
    });
    is_ready.recv().expect("it is read");
    let asked = Arc::clone(&window);
    let rule = tokio::spawn(async move {
        let input = json!({"target": target("alpha")});
        asked.call("calendar.tie_by_time", input).await
    });
    for domain in ["alpha", "beta"] {
        let input = json!({"target": target(domain), "date": "2026-12-23"});
        let written = window.call("calendar.write_day", input);
        let written = tokio::time::timeout(std::time::Duration::from_secs(20), written).await;
        assert!(written.expect("it did not wait").is_ok(), "{domain}");
    }
    assert!(!rule.is_finished());
    hold.send(()).expect("let go");
    reading.join().expect("ended");
    let ruled = rule.await.expect("ended").expect("an answer");
    assert_eq!(ruled, json!({"tied": 1, "left": 0}));
}

// ── a day's page ───────────────────────────────────────────────────────

fn note(node: &str, title: &str, date: Option<&str>, path: Option<&str>) -> Note {
    Note {
        node: Some(node.to_owned()),
        title: title.to_owned(),
        date: date.map(str::to_owned),
        path: path.map(str::to_owned),
    }
}

/// E10-REQ-12: the page is the note that says the day, or is called after it, and of two
/// the same on every device. A note's own date is its word, whatever it is called.
#[test]
fn a_days_page_is_the_note_of_that_date() {
    let day: NaiveDate = "2026-12-23".parse().expect("a date");
    for (one, is) in [
        (note("a", "A quiet day", Some("2026-12-23"), None), true),
        (
            note("a", "A quiet day", Some("2026-12-23T07:30:00+01:00"), None),
            true,
        ),
        (note("a", "2026-12-23", None, None), true),
        (note("a", "2026-12-23 at sea", None, None), true),
        (
            note("a", "Log", None, Some("wiki/journal/2026/2026-12-23.md")),
            true,
        ),
        (note("a", "2026-12-23", Some("2026-12-22"), None), false),
        (note("a", "2026-12-231", None, None), false),
        (note("a", "Log of 2026-12-23", None, None), false),
        (note("a", "Łódź", None, Some("ąęśćźż.md")), false),
    ] {
        assert_eq!(
            page_of(day, std::slice::from_ref(&one)).is_some(),
            is,
            "{one:?}"
        );
    }
    let named = note("a", "2026-12-23", None, Some("a/2026-12-23.md"));
    let dated = note("b", "Log", Some("2026-12-23"), Some("z/log.md"));
    let twin = note("c", "Log", Some("2026-12-23"), Some("y/log.md"));
    let of = |notes: &[Note]| page_of(day, notes).and_then(|note| note.node.clone());
    let all = [named, dated, twin];
    assert_eq!(of(&all).as_deref(), Some("c"));
    let [a, b, c] = all;
    assert_eq!(of(&[c, b, a]).as_deref(), Some("c"));
}

/// A file where the page would be written is the page, and a drive that keeps no notes
/// says why it has none.
#[test]
fn what_stands_in_the_pages_place_is_the_page() {
    let input = CalendarPageInput {
        target: target("alpha"),
        date: "2026-12-23".to_owned(),
    };
    let mut drive = Told::new(&[], &[]);
    let file = Note {
        path: Some("wiki/journal/2026/2026-12-23.md".to_owned()),
        title: "2026-12-23".to_owned(),
        ..Note::default()
    };
    drive.place = Place::Taken(file);
    for answer in [
        page(&drive, &input),
        write_day(&drive, &Writes(&drive), &input),
    ] {
        let page = answer.expect("a day").page.expect("a page");
        assert_eq!(
            page.path.as_deref(),
            Some("wiki/journal/2026/2026-12-23.md")
        );
    }
    drive.place = Place::Closed("This drive keeps no notes.".to_owned());
    for answer in [
        page(&drive, &input),
        write_day(&drive, &Writes(&drive), &input),
    ] {
        let answer = answer.expect("a day");
        assert_eq!(answer.page, None);
        assert_eq!(answer.closed.as_deref(), Some("This drive keeps no notes."));
    }
    assert_eq!(drive.changes(), [""; 0]);
    let wrong = CalendarPageInput {
        date: "today".to_owned(),
        ..input
    };
    assert_eq!(page(&drive, &wrong).expect_err("no date").reason, "/date");
}

/// The words of a day and a clock are this device's.
#[test]
fn a_meetings_time_is_told_on_this_devices_clock() {
    let drive = Told::new(
        &[event_at("plan", "10:00", "11:00")],
        &[("talk", span("10:05:00", "10:55:00"))],
    );
    let warsaw = FixedOffset::east_opt(3600).expect("an offset");
    let answer = meetings(&drive, &target("alpha"), &warsaw, now());
    let answer = answer.expect("an answer");
    let when = answer.recordings[0].offered[0].when.as_deref();
    assert_eq!(when, Some("Wednesday 23 December, 11:00–12:00"));
}
