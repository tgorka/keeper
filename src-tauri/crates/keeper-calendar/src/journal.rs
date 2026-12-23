//! A day's journal page (D-69): the note of the drive tagged [`TAG`] whose date is
//! that day's. A drive has its own, and it is made once: what stands where it would
//! be written is the page.

use chrono::NaiveDate;
use keeper_calendar_api::{CalendarJournalVm, CalendarPageInput, CalendarPageVm};
use keeper_runtime_api::{ErrorCode, OpError};

use crate::{range, titled, Drive, Hand};

/// The tag of the pages of a day.
pub const TAG: &str = "journal/daily";

/// A note tagged [`TAG`], or one below it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Note {
    pub node: Option<String>,
    pub title: String,
    /// The date the note says it is of.
    pub date: Option<String>,
    /// Its path in the drive, when it is a file of it.
    pub path: Option<String>,
}

/// What stands where the page of a day would be written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Place {
    /// A file: then that is the page, whatever it says of itself.
    Taken(Note),
    Free,
    /// No page can be made in this drive: the sentence of why.
    Closed(String),
}

/// The day `text` begins with.
fn begins(text: &str) -> Option<NaiveDate> {
    let day = text.get(..10)?;
    // `2026-12-23` alone, or something after it that is no more of a number.
    let ends = text[10..]
        .chars()
        .next()
        .is_none_or(|c| !c.is_alphanumeric() || c == 'T');
    day.parse().ok().filter(|_| ends)
}

impl Note {
    /// The day it is of: its own word for it, else what its file or its title begins with.
    fn day(&self) -> Option<NaiveDate> {
        if let Some(date) = self.date.as_deref() {
            return begins(date);
        }
        let name = self
            .path
            .as_deref()
            .and_then(|path| path.rsplit('/').next());
        name.and_then(begins).or_else(|| begins(&self.title))
    }
}

/// The page of `day` among `notes`. Of several the one that says the date itself, then
/// the first by path: every device leads to the same.
#[must_use]
pub fn page_of(day: NaiveDate, notes: &[Note]) -> Option<&Note> {
    notes
        .iter()
        .filter(|note| note.day() == Some(day))
        .min_by_key(|note| (note.date.is_none(), &note.path, &note.node))
}

fn vm(day: NaiveDate, page: Option<&Note>, closed: Option<String>) -> CalendarPageVm {
    CalendarPageVm {
        date: day.to_string(),
        name: range::name(day),
        page: page.map(|note| CalendarJournalVm {
            title: titled(&note.title, &day.to_string()),
            node: note.node.clone(),
            path: note.path.clone(),
        }),
        closed,
    }
}

/// `calendar.page`.
///
/// # Errors
/// `INVALID_ARGUMENT` for a date that is none; `UNAVAILABLE` when the drive cannot be
/// read.
pub fn page(drive: &dyn Drive, input: &CalendarPageInput) -> Result<CalendarPageVm, OpError> {
    let day = range::date("/date", &input.date)?;
    let not_open = |sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence);
    let notes = drive.notes_of(day).map_err(not_open)?;
    if let Some(page) = page_of(day, &notes) {
        return Ok(vm(day, Some(page), None));
    }
    Ok(match drive.place_of(day).map_err(not_open)? {
        Place::Taken(note) => vm(day, Some(&note), None),
        Place::Free => vm(day, None, None),
        Place::Closed(sentence) => vm(day, None, Some(sentence)),
    })
}

/// `calendar.write_day`: the page that is there, else one from the drive's template.
///
/// # Errors
/// As [`page`]; `UNAVAILABLE` with why the page was not made.
pub fn write_day(
    drive: &dyn Drive,
    hand: &dyn Hand,
    input: &CalendarPageInput,
) -> Result<CalendarPageVm, OpError> {
    let now = page(drive, input)?;
    if now.page.is_some() || now.closed.is_some() {
        return Ok(now);
    }
    let day = range::date("/date", &input.date)?;
    let made = hand
        .write_day(day)
        .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_written", sentence))?;
    Ok(vm(day, Some(&made), None))
}
