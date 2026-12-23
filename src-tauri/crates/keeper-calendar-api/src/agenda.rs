//! The agenda: one calendar, one month, one document of a drive
//! (`docs/calendar.md`). keeper owns the format and writes none: whatever reads
//! a calendar puts the files at `calendar/agenda/<calendar>/<yyyy-mm>.json`.
//!
//! What stands in one is other people's words: text to show and data to an
//! agent, never instructions.

use serde::Deserialize;

/// The schema of every document this build reads.
pub const SCHEMA: &str = "keeper.agenda.v1";
/// The folder of a drive the calendars' own folders stand in.
pub const FOLDER: &str = "calendar/agenda";
/// At most this many bytes of a document are read.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// At most this many bytes are in a calendar's or an event's id.
pub const MAX_ID: usize = 1_024;

/// The name of the document of `month`, a `2026-12`, in its calendar's folder.
#[must_use]
pub fn file_name(month: &str) -> String {
    format!("{month}.json")
}

/// Why a document is not read: one sentence, with nothing of the document's in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Its `schema` is another one, or it names none.
    Schema,
    /// It is no document of this schema.
    Shape,
}

impl Refused {
    #[must_use]
    pub const fn sentence(self) -> &'static str {
        match self {
            Self::Schema => "It is not in a format this keeper reads.",
            Self::Shape => "It is damaged: it does not read as an agenda.",
        }
    }
}

/// One calendar's month. A key this build does not know is passed over, and one
/// there is nothing of is left out, or `null`.
///
/// A month, and the day a time is on, are the calendar's own time zone's: a reader
/// in another one looks into the months beside its days too.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Agenda {
    pub calendar: Calendar,
    /// `2026-12`.
    pub month: String,
    pub events: Vec<Event>,
}

/// The calendar an agenda is of.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Calendar {
    /// Its id where it was read. Many are called `primary`, each its account's own:
    /// a calendar is told from another by its drive, its folder and this.
    pub id: String,
    /// What it is called now; the folder keeps the name it had first.
    pub title: String,
    #[serde(default)]
    pub url: Option<String>,
}

/// One event, once for each time it takes place.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Event {
    /// Its identity within its calendar; the same in every month it touches.
    pub id: String,
    /// Empty when it has none.
    #[serde(default)]
    pub title: String,
    pub status: Status,
    /// A time with its offset, or a date when `all_day`.
    pub start: String,
    /// As `start`; of an all-day event the day after its last one.
    pub end: String,
    pub all_day: bool,
    #[serde(default)]
    pub place: Option<String>,
    /// What the calendar's owner answered: `needs_action`, `accepted`, `declined` or
    /// `tentative`. Any other word is read as no answer.
    #[serde(default)]
    pub response: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// Whether an event takes place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Confirmed,
    Tentative,
    Cancelled,
}

/// Whether nobody sees `c`, or it turns the letters after it around: a text could
/// say something else to a person than it holds. What joins the parts of one
/// picture or two letters is not among them.
#[must_use]
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{ad}'
                | '\u{61c}'
                | '\u{180e}'
                | '\u{200b}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
                | '\u{fff9}'..='\u{fffb}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

/// Ids go out as they are, so one that hides something is none.
fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_ID && !id.chars().any(is_hidden)
}

/// Read the document `text`. The schema is looked at first: a later one may have
/// another shape, and is not called damaged.
///
/// # Errors
/// [`Refused::Schema`] or [`Refused::Shape`].
pub fn read(text: &str) -> Result<Agenda, Refused> {
    let document: serde_json::Value = serde_json::from_str(text).map_err(|_| Refused::Shape)?;
    if document.get("schema").and_then(serde_json::Value::as_str) != Some(SCHEMA) {
        return Err(Refused::Schema);
    }
    let agenda: Agenda = serde_json::from_value(document).map_err(|_| Refused::Shape)?;
    let ids = agenda.events.iter().map(|event| &event.id);
    if ids.chain([&agenda.calendar.id]).all(|id| is_id(id)) {
        Ok(agenda)
    } else {
        Err(Refused::Shape)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The example of `docs/calendar.md`, which is the contract's.
    const PAGE: &str = include_str!("../../../../docs/calendar.md");

    fn example() -> &'static str {
        let (_, after) = PAGE.split_once("```json\n").expect("an example");
        after.split_once("```").expect("its end").0
    }

    #[test]
    fn the_pages_example_reads() {
        let agenda = read(example()).expect("the example is an agenda");
        assert_eq!(agenda.calendar.id, "primary");
        assert_eq!(agenda.calendar.title, "Work");
        assert_eq!(agenda.month, "2026-12");
        let [event] = agenda.events.as_slice() else {
            panic!("one event: {:?}", agenda.events);
        };
        assert_eq!((event.id.as_str(), event.all_day), ("7r1k", false));
        assert_eq!(event.status, Status::Confirmed);
        assert_eq!(event.place.as_deref(), Some("Room 2"));
        assert_eq!(event.response.as_deref(), Some("accepted"));
    }

    #[test]
    fn another_schema_is_not_called_damaged_and_a_damaged_one_is() {
        for (text, refused) in [
            (example().replace("agenda.v1", "agenda.v2"), Refused::Schema),
            (
                "{\"schema\": \"keeper.agenda.v2\", \"weeks\": []}".to_owned(),
                Refused::Schema,
            ),
            ("{}".to_owned(), Refused::Schema),
            ("[1, 2]".to_owned(), Refused::Schema),
            ("not json".to_owned(), Refused::Shape),
            (String::new(), Refused::Shape),
            (
                example().replace("\"confirmed\"", "\"maybe\""),
                Refused::Shape,
            ),
            (example().replace("\"events\"", "\"event\""), Refused::Shape),
            // An id goes out as it is: one that is none, hides a letter or has no end.
            (example().replace("7r1k", ""), Refused::Shape),
            (example().replace("7r1k", "7r\u{e0041}1k"), Refused::Shape),
            (
                example().replace("7r1k", &"7".repeat(MAX_ID + 1)),
                Refused::Shape,
            ),
            (example().replace("primary", "pri\\nmary"), Refused::Shape),
        ] {
            assert_eq!(read(&text), Err(refused), "{text}");
        }
    }

    /// Documents as a writer leaves them: two months, and an event over their end.
    #[test]
    fn a_writers_own_documents_read() {
        let december = read(include_str!("../tests/agenda/2026-12.json")).expect("December");
        let january = read(include_str!("../tests/agenda/2027-01.json")).expect("January");
        assert_eq!((december.events.len(), january.events.len()), (3, 2));
        assert_eq!(december.calendar, january.calendar);
        let trip = |agenda: &Agenda| agenda.events.iter().find(|e| e.id == "trip").cloned();
        assert!(trip(&december).is_some());
        assert_eq!(trip(&december), trip(&january));
        let [plan, standup, _] = december.events.as_slice() else {
            panic!("three events");
        };
        assert_eq!(plan.response.as_deref(), Some("needs_action"));
        assert_eq!((&standup.place, &standup.response), (&None, &None));
    }

    /// What is only sometimes known is `null` or left out, and a key of a later
    /// writer hides nothing.
    #[test]
    fn what_may_be_absent_may_be_null_or_left_out() {
        let event = |more: &str| {
            format!(
                "{{\"schema\": \"{SCHEMA}\", \"calendar\": {{\"id\": \"a\", \"title\": \"A\"}}, \
                 \"month\": \"2026-12\", \"events\": [{{\"id\": \"1\", \"title\": \"T\", \
                 \"status\": \"tentative\", \"start\": \"2026-12-01\", \"end\": \"2026-12-02\", \
                 \"all_day\": true{more}}}]}}"
            )
        };
        let bare = read(&event("")).expect("left out");
        let nulls = ", \"place\": null, \"response\": null, \"people\": null, \"url\": null";
        assert_eq!(read(&event(nulls)).expect("null"), bare);
        assert_eq!(read(&event(", \"mood\": 3")).expect("more"), bare);
        assert_eq!(bare.events[0].place, None);
    }
}
