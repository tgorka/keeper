//! What a live module says (D-78). `activity` and `settings` have no text of
//! their own in the graph: theirs is made from readings, and from the values in
//! force, at the moment somebody reads it. A rule makes it and no model, so it
//! has no mark and is never out of date, and nothing of it is stored.
//!
//! This is the port. Whoever owns a reading says it in a [`LiveSaid`], through
//! [`LiveReads`]; the composition root hands the graph module what it has, as
//! [`Live`]. How the three levels are made of that is the graph module's, once
//! for all of them.
//!
//! **Who hears it.** Everybody who may read the domain, an agent on the local
//! socket too, and the port does not say who asks. So a part says only what each
//! of them may read already, and never a secret or where one is kept, an
//! account, a path outside the drives, or anything of another domain. A figure
//! that is for keeper's own window alone is no part.

use std::sync::Arc;

/// The module that says what keeper does for a domain now.
pub const ACTIVITY: &str = "activity";
/// The module that says which values are in force for a domain.
pub const SETTINGS: &str = "settings";

/// What one thing of keeper's says now.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveSaid {
    /// In a few words, with no full stop: `2 running, 1 failed`. The sentence of
    /// the module it is a part of is made of these.
    pub brief: String,
    /// One sentence that stands alone.
    pub sentence: String,
    /// What there is to it, a line each, what matters most first.
    pub lines: Vec<String>,
}

/// Reads one thing of keeper's. It is asked at every reading of a level, may
/// wait for a disk, and writes nothing.
pub trait LiveReads: Send + Sync {
    /// Whether `domain` has this at all. Where it has not, no level names it: what
    /// is a person's alone is not there in a drive of several people.
    fn stands_in(&self, _server: &str, _domain: &str) -> bool {
        true
    }

    /// What it says of `domain` on `server` now.
    ///
    /// # Errors
    ///
    /// Why that is not known, to stand after a colon: no capital, no full stop,
    /// and no path. Never a zero in its place.
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String>;
}

/// A part of a live module.
#[derive(Clone)]
pub struct LivePart {
    /// The module id (`keeper:module`) of the node that is this part: where the
    /// graph has one, it answers with the same.
    pub module: &'static str,
    /// What a person calls it.
    pub title: &'static str,
    pub reads: Arc<dyn LiveReads>,
}

/// What a composition can read, each list in the order it is said in.
#[derive(Clone, Default)]
pub struct Live {
    pub activity: Vec<LivePart>,
    pub settings: Vec<LivePart>,
}

/// `1 file`, `2 files`.
#[must_use]
pub fn counted(count: usize, one: &str) -> String {
    let plural = if count == 1 { "" } else { "s" };
    format!("{count} {one}{plural}")
}

/// `ms` since the epoch as `2026-12-23 14:05 UTC`. A text that is read later must
/// not say "an hour ago".
#[must_use]
pub fn utc_minute(ms: u64) -> String {
    // Howard Hinnant's civil_from_days, for days on or after 1970-01-01.
    let (days, minutes) = (ms / 86_400_000, ms / 60_000 % 1_440);
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    let (hour, minute) = (minutes / 60, minutes % 60);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_said_to_the_minute() {
        for (ms, said) in [
            (0, "1970-01-01 00:00 UTC"),
            (951_782_340_000, "2000-02-28 23:59 UTC"),
            (951_868_799_999, "2000-02-29 23:59 UTC"),
            (1_735_689_600_000, "2025-01-01 00:00 UTC"),
            (1_798_034_700_000, "2026-12-23 14:05 UTC"),
        ] {
            assert_eq!(utc_minute(ms), said);
        }
    }

    #[test]
    fn a_count_agrees_with_its_word() {
        let said = [0, 1, 2].map(|n| counted(n, "file"));
        assert_eq!(said, ["0 files", "1 file", "2 files"]);
    }
}
