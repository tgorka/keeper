//! The days of agenda files in several zones, over a drive told in the test.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use chrono::{
    DateTime, Datelike, Days, FixedOffset, MappedLocalTime, NaiveDate, NaiveDateTime, Offset,
    TimeDelta, TimeZone, Utc, Weekday,
};
use keeper_calendar_api::{
    CalendarDaysInput, CalendarDaysVm, CalendarResponse, CalendarSpan, CalendarStatus,
    CalendarTarget,
};
use keeper_runtime_api::{Decide, ErrorCode};
use serde_json::{json, Value};

use crate::journal::{Note, Place};
use crate::ties::{Recording, Tie};
use crate::{days, Connection, Drive, Found, Hand};

/// San Francisco's clocks by the rule of the United States since 2007: eight hours
/// behind, seven from the second Sunday of March to the first of November, both at
/// two at night.
#[derive(Clone, Copy, Debug)]
struct SanFrancisco;

const SUMMER: i32 = -7 * 3600;
const WINTER: i32 = -8 * 3600;

impl SanFrancisco {
    fn hours(seconds: i32) -> FixedOffset {
        FixedOffset::east_opt(seconds).expect("an offset")
    }

    /// Two at night on the `nth` Sunday of `month`, by the clock on the wall.
    fn sunday(year: i32, month: u32, nth: u8) -> NaiveDateTime {
        NaiveDate::from_weekday_of_month_opt(year, month, Weekday::Sun, nth)
            .and_then(|day| day.and_hms_opt(2, 0, 0))
            .expect("a Sunday")
    }
}

impl TimeZone for SanFrancisco {
    type Offset = FixedOffset;

    fn from_offset(_: &FixedOffset) -> Self {
        Self
    }

    fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
        self.offset_from_local_datetime(&local.and_time(chrono::NaiveTime::MIN))
    }

    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
        let (on, off) = (
            Self::sunday(local.year(), 3, 2),
            Self::sunday(local.year(), 11, 1),
        );
        let hour = TimeDelta::hours(1);
        if *local >= on && *local < on + hour {
            MappedLocalTime::None
        } else if *local >= off - hour && *local < off {
            MappedLocalTime::Ambiguous(Self::hours(SUMMER), Self::hours(WINTER))
        } else if *local >= on && *local < off {
            MappedLocalTime::Single(Self::hours(SUMMER))
        } else {
            MappedLocalTime::Single(Self::hours(WINTER))
        }
    }

    fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&utc.and_time(chrono::NaiveTime::MIN))
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        let on = Self::sunday(utc.year(), 3, 2) + TimeDelta::hours(8);
        let off = Self::sunday(utc.year(), 11, 1) + TimeDelta::hours(7);
        Self::hours(if *utc >= on && *utc < off {
            SUMMER
        } else {
            WINTER
        })
    }
}

fn warsaw() -> FixedOffset {
    FixedOffset::east_opt(3600).expect("an offset")
}

/// 23 December 2026, noon in San Francisco.
pub(crate) fn now() -> DateTime<Utc> {
    "2026-12-23T20:00:00Z".parse().expect("a time")
}

#[derive(Default)]
struct Told {
    files: Vec<(String, Result<String, String>)>,
    tied: Vec<String>,
    connections: Vec<Connection>,
    /// The months it was asked for, and the addresses.
    asked: Mutex<(Vec<String>, Vec<String>)>,
}

impl Drive for Told {
    fn agendas(&self, months: &[String]) -> Result<Vec<Found>, String> {
        self.asked.lock().expect("asked").0 = months.to_vec();
        Ok(self
            .files
            .iter()
            .filter(|(path, _)| months.iter().any(|month| path.contains(month.as_str())))
            .map(|(path, text)| Found {
                folder: path.split('/').nth(2).expect("a folder").to_owned(),
                path: path.clone(),
                text: text.clone(),
            })
            .collect())
    }

    fn tied(&self, urls: &[&str]) -> BTreeSet<String> {
        self.asked.lock().expect("asked").1 = urls.iter().map(|url| (*url).to_owned()).collect();
        self.tied.iter().cloned().collect()
    }

    fn connections(&self, _: i64) -> Vec<Connection> {
        self.connections.clone()
    }

    fn recordings(&self, _: bool) -> Result<Vec<Recording>, String> {
        Ok(Vec::new())
    }
    fn decide(&self, _: &[String]) {}
    fn ties_of(&self, _: &[String]) -> Result<Vec<Tie>, String> {
        Ok(Vec::new())
    }
    fn meetings_of(&self, _: &[String]) -> Result<BTreeMap<String, Vec<Tie>>, String> {
        Ok(BTreeMap::new())
    }
    fn notes_of(&self, _: NaiveDate) -> Result<Vec<Note>, String> {
        Ok(Vec::new())
    }
    fn place_of(&self, _: NaiveDate) -> Result<Place, String> {
        Ok(Place::Free)
    }
    fn hand<'a>(&'a self, _: &'a Decide) -> Box<dyn Hand + 'a> {
        unreachable!("the days are only read")
    }
}

/// The document of `calendar` for `month`.
pub(crate) fn document(calendar: &str, month: &str, events: &[Value]) -> String {
    json!({
        "schema": "keeper.agenda.v1",
        "calendar": {
            // design-allow color: a calendar service's own colour, in invented data.
            "id": calendar, "title": "Work", "color": "#3f51b5",
            "url": "https://calendar.example/"
        },
        "month": month,
        "events": events,
    })
    .to_string()
}

pub(crate) fn event(id: &str, start: &str, end: &str) -> Value {
    json!({
        "id": id, "title": format!("Event {id}"), "status": "confirmed",
        "start": start, "end": end, "all_day": start.len() == 10, "place": "Room 2",
        "response": "accepted", "people": [], "url": format!("https://calendar.example/{id}"),
    })
}

fn with(files: &[(&str, &str, &[Value])]) -> Told {
    Told {
        files: files
            .iter()
            .map(|(folder, month, events)| {
                (
                    format!("calendar/agenda/{folder}/{month}.json"),
                    Ok(document("primary", month, events)),
                )
            })
            .collect(),
        ..Told::default()
    }
}

fn asking(from: Option<&str>, to: Option<&str>, span: Option<CalendarSpan>) -> CalendarDaysInput {
    CalendarDaysInput {
        target: CalendarTarget {
            server: "https://hq.example".to_owned(),
            domain: "alpha".to_owned(),
        },
        from: from.map(str::to_owned),
        to: to.map(str::to_owned),
        span,
    }
}

fn between<Z: TimeZone>(drive: &Told, zone: &Z, from: &str, to: &str) -> CalendarDaysVm {
    days(drive, &asking(Some(from), Some(to), None), zone, now()).expect("an answer")
}

/// Each day that has an event, with what each says there.
fn told(answer: &CalendarDaysVm) -> Vec<(&str, Vec<String>)> {
    answer
        .days
        .iter()
        .filter(|day| !day.events.is_empty())
        .map(|day| {
            let events = day.events.iter();
            let said = events.map(|event| format!("{} {}", event.id, event.when));
            (day.date.as_str(), said.collect())
        })
        .collect()
}

/// E10-REQ-04: an event is on its day in this device's zone, whatever offset its
/// document writes, and an all-day one on each of its days in every zone.
#[test]
fn an_event_is_on_its_day_in_this_devices_zone() {
    // In Warsaw on the evening of the 31st, and in the afternoon before in San Francisco.
    let late = event(
        "late",
        "2026-12-31T23:30:00+01:00",
        "2027-01-01T00:30:00+01:00",
    );
    // After midnight in Warsaw, so it is January's there and December's here.
    let early = event(
        "early",
        "2027-01-01T00:30:00+01:00",
        "2027-01-01T01:00:00+01:00",
    );
    let trip = event("trip", "2026-12-30", "2027-01-02");
    let drive = with(&[
        ("work", "2026-12", &[late.clone(), trip.clone()]),
        ("work", "2027-01", &[early, late, trip]),
    ]);
    let here = between(&drive, &SanFrancisco, "2026-12-28", "2027-01-03");
    assert_eq!(
        told(&here),
        [
            ("2026-12-30", vec!["trip All day".to_owned()]),
            (
                "2026-12-31",
                vec![
                    "trip All day".to_owned(),
                    "late 14:30–15:30".to_owned(),
                    "early 15:30–16:00".to_owned(),
                ]
            ),
            ("2027-01-01", vec!["trip All day".to_owned()]),
        ]
    );
    assert_eq!(
        told(&between(&drive, &warsaw(), "2026-12-31", "2027-01-01")),
        [
            (
                "2026-12-31",
                vec!["trip All day".to_owned(), "late From 23:30".to_owned()]
            ),
            (
                "2027-01-01",
                vec![
                    "trip All day".to_owned(),
                    "late Until 00:30".to_owned(),
                    "early 00:30–01:00".to_owned(),
                ]
            ),
        ]
    );
    // The last day of December alone: what stands in January's document is there too.
    let day = between(&drive, &SanFrancisco, "2026-12-31", "2026-12-31");
    assert_eq!(day.days.len(), 1);
    assert_eq!(day.days[0].events.len(), 3);
}

/// E10-REQ-04: a document's month is one of the calendar's own zone. Whoever reads
/// from another one finds what is at the month's edge there in the month beside it.
#[test]
fn a_reader_in_another_zone_finds_what_is_at_the_months_edge() {
    let tokyo = FixedOffset::east_opt(9 * 3600).expect("an offset");
    // Warsaw's January, still December in San Francisco.
    let warsaw = with(&[(
        "work",
        "2027-01",
        &[event(
            "new",
            "2027-01-01T00:15:00+01:00",
            "2027-01-01T01:00:00+01:00",
        )],
    )]);
    let answer = between(&warsaw, &SanFrancisco, "2026-12-28", "2026-12-31");
    assert_eq!(
        warsaw.asked.lock().expect("asked").0,
        ["2026-12", "2027-01"]
    );
    assert_eq!(
        told(&answer),
        [("2026-12-31", vec!["new 15:15–16:00".to_owned()])]
    );
    // San Francisco's December, January already in Tokyo.
    let coast = with(&[(
        "work",
        "2026-12",
        &[event(
            "old",
            "2026-12-31T20:00:00-08:00",
            "2026-12-31T21:00:00-08:00",
        )],
    )]);
    let answer = between(&coast, &tokyo, "2027-01-01", "2027-01-03");
    assert_eq!(coast.asked.lock().expect("asked").0, ["2026-12", "2027-01"]);
    assert_eq!(
        told(&answer),
        [("2027-01-01", vec!["old 13:00–14:00".to_owned()])]
    );
}

/// Two months as a writer leaves them, read where they were written and across the
/// ocean.
#[test]
fn a_writers_own_documents_give_their_days() {
    let mut drive = Told::default();
    for (month, text) in [
        (
            "2026-12",
            include_str!("../../keeper-calendar-api/tests/agenda/2026-12.json"),
        ),
        (
            "2027-01",
            include_str!("../../keeper-calendar-api/tests/agenda/2027-01.json"),
        ),
    ] {
        let path = format!("calendar/agenda/work/{month}.json");
        drive.files.push((path, Ok(text.to_owned())));
    }
    let trip = |date| (date, vec!["trip All day".to_owned()]);
    let standup = |date, id| (date, vec![format!("standup_{id}T080000Z 09:00–09:15")]);
    assert_eq!(
        told(&between(&drive, &warsaw(), "2026-12-28", "2027-01-04")),
        [
            standup("2026-12-28", "20261228"),
            trip("2026-12-30"),
            trip("2026-12-31"),
            trip("2027-01-01"),
            trip("2027-01-02"),
            standup("2027-01-04", "20270104"),
        ]
    );
    let west = between(&drive, &SanFrancisco, "2026-12-23", "2026-12-23");
    assert_eq!(
        told(&west),
        [("2026-12-23", vec!["7r1k 01:00–02:00".to_owned()])]
    );
    let plan = &west.days[0].events[0];
    assert_eq!(plan.response, Some(CalendarResponse::NeedsAction));
    assert_eq!(plan.place.as_deref(), Some("Room 2"));
}

/// E10-REQ-04: on the night the clocks go back, one o'clock comes twice, and on
/// the night they go forward, two o'clock never does.
#[test]
fn a_change_of_the_clocks_moves_no_event_to_another_day() {
    let drive = with(&[(
        "work",
        "2026-11",
        &[
            event(
                "second",
                "2026-11-01T01:30:00-08:00",
                "2026-11-01T01:45:00-08:00",
            ),
            event(
                "first",
                "2026-11-01T01:30:00-07:00",
                "2026-11-01T01:45:00-07:00",
            ),
            event(
                "both",
                "2026-11-01T01:00:00-07:00",
                "2026-11-01T01:00:00-08:00",
            ),
            // The whole of a day of 25 hours.
            event(
                "day",
                "2026-11-01T00:00:00-07:00",
                "2026-11-02T00:00:00-08:00",
            ),
            event(
                "eve",
                "2026-10-31T23:30:00-07:00",
                "2026-11-01T00:00:00-07:00",
            ),
        ],
    )]);
    let answer = between(&drive, &SanFrancisco, "2026-10-31", "2026-11-02");
    assert_eq!(
        told(&answer),
        [
            ("2026-10-31", vec!["eve 23:30–00:00".to_owned()]),
            (
                "2026-11-01",
                vec![
                    "day All day".to_owned(),
                    "both 01:00–01:00".to_owned(),
                    "first 01:30–01:45".to_owned(),
                    "second 01:30–01:45".to_owned(),
                ]
            ),
        ]
    );
    let spring = with(&[(
        "work",
        "2027-03",
        &[
            event(
                "before",
                "2027-03-14T01:59:00-08:00",
                "2027-03-14T03:01:00-07:00",
            ),
            event(
                "after",
                "2027-03-14T23:30:00-07:00",
                "2027-03-15T00:30:00-07:00",
            ),
        ],
    )]);
    let answer = between(&spring, &SanFrancisco, "2027-03-13", "2027-03-15");
    assert_eq!(
        told(&answer),
        [
            (
                "2027-03-14",
                vec![
                    "before 01:59–03:01".to_owned(),
                    "after From 23:30".to_owned()
                ]
            ),
            ("2027-03-15", vec!["after Until 00:30".to_owned()]),
        ]
    );
}

/// A zone whose clocks go back an hour once, at `back`, as the ones that do it at
/// midnight or just before: it gives the two moments of a clock that comes twice the
/// later one first, and takes the end of the hour for one that does, as `Local` does.
#[derive(Clone, Copy, Debug)]
struct Back {
    summer: i32,
    back: &'static str,
}

impl Back {
    fn back(self) -> DateTime<Utc> {
        self.back.parse().expect("a time")
    }

    fn offsets(self) -> (FixedOffset, FixedOffset) {
        let offset = |seconds| FixedOffset::east_opt(seconds).expect("an offset");
        (offset(self.summer), offset(self.summer - 3600))
    }
}

impl TimeZone for Back {
    type Offset = FixedOffset;

    fn from_offset(_: &FixedOffset) -> Self {
        unreachable!("nothing asks for it")
    }

    fn offset_from_local_date(&self, local: &NaiveDate) -> MappedLocalTime<FixedOffset> {
        self.offset_from_local_datetime(&local.and_time(chrono::NaiveTime::MIN))
    }

    fn offset_from_local_datetime(&self, local: &NaiveDateTime) -> MappedLocalTime<FixedOffset> {
        let (summer, winter) = self.offsets();
        let ends = self.back().naive_utc() + summer;
        let begins = self.back().naive_utc() + winter;
        if *local < begins {
            MappedLocalTime::Single(summer)
        } else if *local <= ends {
            MappedLocalTime::Ambiguous(winter, summer)
        } else {
            MappedLocalTime::Single(winter)
        }
    }

    fn offset_from_utc_date(&self, utc: &NaiveDate) -> FixedOffset {
        self.offset_from_utc_datetime(&utc.and_time(chrono::NaiveTime::MIN))
    }

    fn offset_from_utc_datetime(&self, utc: &NaiveDateTime) -> FixedOffset {
        let (summer, winter) = self.offsets();
        if *utc < self.back().naive_utc() {
            summer
        } else {
            winter
        }
    }
}

/// E10-REQ-04: where midnight itself comes twice (the Azores), the day begins with the
/// first; where the clocks go back at midnight to eleven (Santiago), it begins once the
/// evening before is over.
#[test]
fn a_day_begins_at_the_first_midnight_that_is_its_own() {
    let azores = Back {
        summer: 0,
        back: "2026-10-25T01:00:00Z",
    };
    let santiago = Back {
        summer: -3 * 3600,
        back: "2026-04-05T03:00:00Z",
    };
    let begins = |year, month, day, zone: &Back| {
        let day = NaiveDate::from_ymd_opt(year, month, day).expect("a date");
        crate::moment::begins(day, zone).to_rfc3339()
    };
    assert_eq!(begins(2026, 10, 25, &azores), "2026-10-25T00:00:00+00:00");
    assert_eq!(begins(2026, 10, 26, &azores), "2026-10-26T01:00:00+00:00");
    assert_eq!(begins(2026, 4, 5, &santiago), "2026-04-05T04:00:00+00:00");
    assert_eq!(begins(2026, 4, 4, &santiago), "2026-04-04T03:00:00+00:00");

    let drive = with(&[(
        "work",
        "2026-10",
        &[
            event("whole", "2026-10-24T00:00:00Z", "2026-10-25T00:00:00Z"),
            event("early", "2026-10-25T00:15:00Z", "2026-10-25T00:45:00Z"),
        ],
    )]);
    assert_eq!(
        told(&between(&drive, &azores, "2026-10-24", "2026-10-25")),
        [
            ("2026-10-24", vec!["whole All day".to_owned()]),
            ("2026-10-25", vec!["early 00:15–00:45".to_owned()]),
        ]
    );
}

/// An event that takes no time is on its day, one that ends before it begins too,
/// and one over several days fills those between.
#[test]
fn odd_events_have_a_day() {
    let drive = with(&[(
        "work",
        "2026-12",
        &[
            event("moment", "2026-12-23T08:00:00Z", "2026-12-23T08:00:00Z"),
            event("turned", "2026-12-23T18:00:00Z", "2026-12-23T17:00:00Z"),
            event("none", "2026-12-23", "2026-12-23"),
            event("long", "2026-12-21T20:00:00Z", "2026-12-24T12:00:00Z"),
        ],
    )]);
    let answer = between(&drive, &Utc, "2026-12-20", "2026-12-25");
    let says = |date: &str| {
        let day = answer.days.iter().find(|day| day.date == date);
        let events = day.expect("the day").events.iter();
        events
            .map(|event| (event.id.as_str(), event.when.as_str()))
            .collect::<Vec<_>>()
    };
    assert_eq!(says("2026-12-20"), []);
    assert_eq!(says("2026-12-21"), [("long", "From 20:00")]);
    assert_eq!(says("2026-12-22"), [("long", "All day")]);
    assert_eq!(
        says("2026-12-23"),
        [
            ("long", "All day"),
            ("none", "All day"),
            ("moment", "08:00"),
            ("turned", "18:00"),
        ]
    );
    assert_eq!(says("2026-12-24"), [("long", "Until 12:00")]);
}

/// E10-REQ-05: a cancelled event is left out, unless a node of the drive's graph
/// stands for it; then it says that it is cancelled.
#[test]
fn a_cancelled_event_stands_only_where_something_is_tied_to_it() {
    let cancelled = |id: &str| {
        let mut event = event(id, "2026-12-23T10:00:00Z", "2026-12-23T11:00:00Z");
        event["status"] = json!("cancelled");
        event
    };
    let mut nowhere = cancelled("nowhere");
    nowhere["url"] = Value::Null;
    let kept = event("kept", "2026-12-23T12:00:00Z", "2026-12-23T13:00:00Z");
    let mut drive = with(&[(
        "work",
        "2026-12",
        &[cancelled("free"), cancelled("tied"), nowhere, kept],
    )]);
    let shown = |drive: &Told| {
        let answer = between(drive, &Utc, "2026-12-23", "2026-12-23");
        let events = answer.days.into_iter().flat_map(|day| day.events);
        events
            .map(|event| (event.id, event.status))
            .collect::<Vec<_>>()
    };
    let confirmed = ("kept".to_owned(), CalendarStatus::Confirmed);
    assert_eq!(shown(&drive), std::slice::from_ref(&confirmed));
    drive.tied = vec!["https://calendar.example/tied".to_owned()];
    assert_eq!(
        shown(&drive),
        [("tied".to_owned(), CalendarStatus::Cancelled), confirmed]
    );
    // The graph is asked about cancelled events alone.
    assert_eq!(
        drive.asked.lock().expect("asked").1,
        [
            "https://calendar.example/free",
            "https://calendar.example/tied"
        ]
    );
}

/// An event is one, in however many documents it stands; the later month's word
/// about it is the newer one.
#[test]
fn an_event_in_two_documents_is_one_event() {
    let old = event("moved", "2026-12-30T10:00:00Z", "2027-01-01T10:00:00Z");
    let new = event("moved", "2026-12-31T10:00:00Z", "2027-01-01T10:00:00Z");
    let drive = with(&[("work", "2027-01", &[new]), ("work", "2026-12", &[old])]);
    assert_eq!(
        told(&between(&drive, &Utc, "2026-12-28", "2027-01-03")),
        [
            ("2026-12-31", vec!["moved From 10:00".to_owned()]),
            ("2027-01-01", vec!["moved Until 10:00".to_owned()]),
        ]
    );
}

/// The own calendars of two accounts are both `primary`, and may give one id to two
/// events: the folder tells them apart, and the title is the newest document's.
#[test]
fn two_calendars_of_one_id_are_two() {
    let both = event("a", "2026-12-31", "2027-01-02");
    let mut drive = with(&[
        ("work", "2026-12", std::slice::from_ref(&both)),
        ("work-2", "2026-12", std::slice::from_ref(&both)),
    ]);
    let renamed = document("primary", "2027-01", &[both]).replace("Work", "Studio");
    let path = "calendar/agenda/work/2027-01.json".to_owned();
    drive.files.push((path, Ok(renamed)));
    let answer = between(&drive, &Utc, "2026-12-31", "2026-12-31");
    let events = answer.days[0].events.iter();
    let folders: Vec<&str> = events.map(|event| event.folder.as_str()).collect();
    assert_eq!(folders, ["work", "work-2"]);
    let calendars: Vec<(&str, &str, &str)> = answer
        .calendars
        .iter()
        .map(|one| (one.folder.as_str(), one.id.as_str(), one.title.as_str()))
        .collect();
    assert_eq!(
        calendars,
        [("work", "primary", "Studio"), ("work-2", "primary", "Work")]
    );
}

/// The owner's answer in the contract's words; any other word is no answer yet, and an
/// event that asks for none has none.
#[test]
fn an_answer_nobody_knows_is_no_answer() {
    let answer = |word: Option<&str>| {
        let mut asked = event("a", "2026-12-23", "2026-12-24");
        match word {
            Some(word) => asked["response"] = json!(word),
            None => drop(asked.as_object_mut().expect("a map").remove("response")),
        }
        let drive = with(&[("work", "2026-12", &[asked])]);
        between(&drive, &Utc, "2026-12-23", "2026-12-23").days[0].events[0].response
    };
    for (word, said) in [
        ("needs_action", CalendarResponse::NeedsAction),
        ("accepted", CalendarResponse::Accepted),
        ("declined", CalendarResponse::Declined),
        ("tentative", CalendarResponse::Tentative),
        ("perhaps", CalendarResponse::NeedsAction),
    ] {
        assert_eq!(answer(Some(word)), Some(said), "{word}");
    }
    assert_eq!(answer(None), None);
}

/// A file that does not read is named and hides nothing else, one that is not on
/// this device neither.
#[test]
fn a_file_that_does_not_read_is_named_and_hides_nothing_else() {
    let mut drive = with(&[("work", "2026-12", &[event("a", "2026-12-23", "2026-12-24")])]);
    let mut timeless = event("b", "2026-12-23T10:00:00Z", "soon");
    timeless["title"] = json!("Secret plan");
    for (name, text) in [
        ("next", Ok("{\"schema\": \"keeper.agenda.v2\"}".to_owned())),
        ("torn", Ok("{\"schema\": \"keeper.ag".to_owned())),
        ("late", Ok(document("late", "2026-12", &[timeless]))),
        ("away", Err("It is not on this device.".to_owned())),
    ] {
        let path = format!("calendar/agenda/{name}/2026-12.json");
        drive.files.push((path, text));
    }
    let answer = between(&drive, &Utc, "2026-12-23", "2026-12-23");
    assert_eq!(
        told(&answer),
        [("2026-12-23", vec!["a All day".to_owned()])]
    );
    let unread: Vec<(&str, &str)> = answer
        .unread
        .iter()
        .map(|file| (file.path.as_str(), file.sentence.as_str()))
        .collect();
    assert_eq!(
        unread,
        [
            (
                "calendar/agenda/next/2026-12.json",
                "It is not in a format this keeper reads."
            ),
            (
                "calendar/agenda/torn/2026-12.json",
                "It is damaged: it does not read as an agenda."
            ),
            (
                "calendar/agenda/late/2026-12.json",
                "It is damaged: it does not read as an agenda."
            ),
            (
                "calendar/agenda/away/2026-12.json",
                "It is not on this device."
            ),
        ]
    );
}

/// What the answer says is late, each with since when.
fn late(answer: &CalendarDaysVm) -> Vec<(&str, &str)> {
    let late = answer.late.iter();
    late.map(|one| (one.name.as_str(), one.since.as_str()))
        .collect()
}

/// A connection called `account` that brings a calendar `other` and `calendar`.
fn brings(account: &str, target: &str, calendar: &str, since: Option<&str>) -> Connection {
    Connection {
        account: account.to_owned(),
        target: target.to_owned(),
        calendars: vec!["other".to_owned(), calendar.to_owned()],
        late_since_ms: since.map(|since| {
            let since: DateTime<Utc> = since.parse().expect("a time");
            since.timestamp_millis()
        }),
    }
}

/// E10-REQ-06: a calendar is told late with since when, in words of this device's
/// clock. One whose connection is not late, or that has none, is not.
#[test]
fn a_late_calendar_says_since_when() {
    let mut drive = with(&[("work", "2026-12", &[])]);
    let monday = "2026-12-21T17:00:00Z";
    let since = "Monday 21 December, 09:00";
    for (target, calendar, at, said) in [
        ("calendar/agenda", "primary", monday, vec![("Work", since)]),
        // A folder above it, in another case, is where it is too.
        ("Calendar", "primary", monday, vec![("Work", since)]),
        (
            "calendar/agenda",
            "primary",
            "2025-12-21T17:00:00Z",
            vec![("Work", "Sunday 21 December 2025, 09:00")],
        ),
        // It brings another one: that one is late, and has no title here.
        ("calendar/agenda", "someone", monday, vec![("Ada", since)]),
        (
            "calendar/agenda/wor",
            "primary",
            monday,
            vec![("Ada", since)],
        ),
    ] {
        drive.connections = vec![brings("Ada", target, calendar, Some(at))];
        let answer = between(&drive, &SanFrancisco, "2026-12-23", "2026-12-23");
        assert_eq!(late(&answer), said, "{target} {calendar} {at}");
        assert_eq!(answer.calendars.len(), 1);
    }
    for connections in [
        Vec::new(),
        vec![brings("Ada", "calendar/agenda", "primary", None)],
    ] {
        drive.connections = connections;
        let answer = between(&drive, &SanFrancisco, "2026-12-23", "2026-12-23");
        assert_eq!(late(&answer), []);
    }
    // Two accounts' own calendars have one id: the connection that writes nearest to
    // the file is the one that brings it.
    drive.connections = vec![
        brings("Grace", "calendar/agenda", "primary", Some(monday)),
        brings("Ada", "calendar/agenda/work", "primary", None),
    ];
    let answer = between(&drive, &SanFrancisco, "2026-12-23", "2026-12-23");
    assert_eq!(late(&answer), [("Grace", since)]);
}

/// E10-REQ-06: a connection that is late may be why these days have no document, or a
/// damaged one: it is told all the same, by its account.
#[test]
fn a_late_connection_is_told_without_a_document_of_these_days() {
    let monday = "2026-12-21T17:00:00Z";
    let said = [("Ada", "Monday 21 December, 17:00")];
    for files in [
        Vec::new(),
        vec![(
            "calendar/agenda/work/2027-02.json".to_owned(),
            Ok("{\"schema\": \"keeper.ag".to_owned()),
        )],
    ] {
        let drive = Told {
            connections: vec![brings("Ada", "calendar/agenda", "primary", Some(monday))],
            files,
            ..Told::default()
        };
        let answer = between(&drive, &Utc, "2027-02-08", "2027-02-14");
        assert_eq!(late(&answer), said);
        assert!(answer.calendars.is_empty());
    }
}

/// Without a range the answer is the week today is in here, with today marked and
/// the end of it told; the months beside it are asked for where an event may stand
/// in them.
#[test]
fn the_days_asked_for_are_all_there() {
    let drive = with(&[]);
    // The 23rd is over in Warsaw by then, and not in San Francisco.
    let evening: DateTime<Utc> = "2026-12-24T03:00:00Z".parse().expect("a time");
    let week = days(&drive, &asking(None, None, None), &SanFrancisco, evening).expect("a week");
    let dates: Vec<&str> = week.days.iter().map(|day| day.date.as_str()).collect();
    assert_eq!(
        (dates[0], dates[6], dates.len()),
        ("2026-12-21", "2026-12-27", 7)
    );
    let today: Vec<&str> = week
        .days
        .iter()
        .filter(|day| day.today)
        .map(|day| day.name.as_str())
        .collect();
    assert_eq!(today, ["Wednesday 23 December"]);
    assert_eq!(week.span, Some(CalendarSpan::Week));
    assert_eq!(
        week.today_ends_ms,
        "2026-12-24T08:00:00Z"
            .parse::<DateTime<Utc>>()
            .expect("a time")
            .timestamp_millis()
    );
    assert_eq!(drive.asked.lock().expect("asked").0, ["2026-12"]);
    let day = Some(CalendarSpan::Day);
    let here = days(&drive, &asking(None, None, day), &warsaw(), evening).expect("a day");
    assert_eq!(here.days[0].date, "2026-12-24");

    let refused = days(&drive, &asking(Some("soon"), None, None), &Utc, evening);
    assert_eq!(
        refused.expect_err("refused").code,
        ErrorCode::InvalidArgument
    );
}

/// What a calendar says is text on one line, and only a page of the web is a link.
#[test]
fn outside_words_are_one_line_and_a_link_is_the_webs() {
    let mut odd = event("odd", "2026-12-23", "2026-12-24");
    odd["title"] =
        json!("Plan\n\u{202e}  of\tthe \u{7} \u{61c}d\u{200b}ay\u{e0041}\u{feff} 👩\u{200d}🚀");
    odd["place"] = json!("  ");
    odd["url"] = json!("javascript:alert(1)");
    let mut long = event("long", "2026-12-23", "2026-12-24");
    long["title"] = json!("x".repeat(2_000));
    long["url"] = json!("https://calendar.example/a b");
    let mut blank = event("blank", "2026-12-23", "2026-12-24");
    blank["title"] = json!("");
    let mut shut = event("shut", "2026-12-23", "2026-12-24");
    shut["title"] = json!("busy");
    let drive = with(&[("work", "2026-12", &[odd, long, blank, shut])]);
    let answer = between(&drive, &Utc, "2026-12-23", "2026-12-23");
    let of = |id: &str| {
        let mut events = answer.days[0].events.iter();
        events.find(|event| event.id == id).expect("the event")
    };
    // What joins the parts of a picture stays.
    assert_eq!(of("odd").title, "Plan of the day 👩\u{200d}🚀");
    assert_eq!((&of("odd").place, &of("odd").url), (&None, &None));
    assert_eq!(of("long").title.chars().count(), 301);
    assert_eq!(of("long").url, None);
    assert_eq!(of("blank").title, "Untitled event");
    assert_eq!(of("shut").title, "busy");
    assert_eq!(
        of("blank").url.as_deref(),
        Some("https://calendar.example/blank")
    );
}

/// The zone the tests are read in keeps its own rule.
#[test]
fn san_franciscos_clocks_change_twice_a_year() {
    let offset = |text: &str| {
        let at: DateTime<Utc> = text.parse().expect("a time");
        at.with_timezone(&SanFrancisco)
            .offset()
            .fix()
            .local_minus_utc()
    };
    assert_eq!(offset("2027-03-14T09:59:59Z"), WINTER);
    assert_eq!(offset("2027-03-14T10:00:00Z"), SUMMER);
    assert_eq!(offset("2026-11-01T08:59:59Z"), SUMMER);
    assert_eq!(offset("2026-11-01T09:00:00Z"), WINTER);
    let day = NaiveDate::from_ymd_opt(2026, 11, 1).expect("a date");
    let hours = |day: NaiveDate| {
        let ends = crate::moment::begins(day + Days::new(1), &SanFrancisco);
        (ends - crate::moment::begins(day, &SanFrancisco)).num_hours()
    };
    assert_eq!(hours(day), 25);
    assert_eq!(
        hours(NaiveDate::from_ymd_opt(2027, 3, 14).expect("a date")),
        23
    );
}
