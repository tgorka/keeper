//! Where a row stands on its shelf, and the cursor of the page that ends
//! there. A page goes on after the last row it gave, not after a count of
//! them: a row that comes or leaves above it neither skips nor repeats one.

use std::cmp::Reverse;

use keeper_companion_api::Shelf;

/// A row's place on its shelf, first to last: its group, the newest first,
/// then its id. A row with no time comes last in its group.
pub(super) type Place<'a> = (u8, Reverse<Option<u64>>, &'a str);

/// The place a page ended at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Mark {
    group: u8,
    at_ms: Option<u64>,
    id: String,
}

/// A shelf's own letter: no shelf reads another's cursor.
fn letter(shelf: Shelf) -> &'static str {
    match shelf {
        Shelf::Active => "a",
        Shelf::Settled => "s",
        Shelf::Archived => "r",
    }
}

fn digits(text: &str) -> Option<u64> {
    let plain = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

impl Mark {
    pub fn of((group, Reverse(at_ms), id): Place<'_>) -> Self {
        Self {
            group,
            at_ms,
            id: id.to_owned(),
        }
    }

    pub fn place(&self) -> Place<'_> {
        (self.group, Reverse(self.at_ms), &self.id)
    }

    /// The cursor a page of `shelf` answers.
    pub fn cursor(&self, shelf: Shelf) -> String {
        let at_ms = self.at_ms.map(|at| at.to_string()).unwrap_or_default();
        let (letter, group) = (letter(shelf), self.group);
        format!("{letter}.{group}.{at_ms}.{}", self.id)
    }

    /// What [`Mark::cursor`] wrote for the same shelf; `None` for anything
    /// else.
    pub fn read(shelf: Shelf, cursor: &str) -> Option<Self> {
        let mut parts = cursor.splitn(4, '.');
        let (of, group, at_ms, id) = (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        if of != letter(shelf) || id.is_empty() {
            return None;
        }
        Some(Self {
            group: u8::try_from(digits(group)?).ok()?,
            at_ms: match at_ms {
                "" => None,
                at_ms => Some(digits(at_ms)?),
            },
            id: id.to_owned(),
        })
    }
}
