//! `files.versions`, `files.compare` and `files.restore` (graph-modules E09
//! S1), `files.copy` (S3), `files.old_versions` and `files.start_removal` (S5), and which lines
//! differ between two texts: by the library, the algorithm and the lines around a change that a
//! note's own history uses.

use std::ops::Range;
use std::time::{Duration, Instant};

use keeper_files_api::catalogue::{
    CompareInput, CopyInput, OldVersionsInput, RestoreInput, StartRemovalInput, VersionsInput,
};
use keeper_files_api::retention::{self, State, Sum};
use keeper_files_api::rows::Entry;
use keeper_files_api::versions::{
    ComparedLine, ComparedPart, FileVersion, LineChange, LineEnds, NotCompared, TextComparison,
    TextEnds, PAGE_MAX, TEXT_MAX_BYTES,
};
use keeper_runtime_api::OpError;
use serde_json::{json, Value};
use similar::{capture_diff_slices_deadline, group_diff_ops, Algorithm, DiffTag};

use super::{no_text, op_error, target, usage};
use crate::{Copied, Files, FilesError, Restored, Started, Target};

/// How many lines stand before and after what changed.
const AROUND: usize = 3;
/// The most lines a comparison answers.
const LINES_MAX: usize = 5_000;
/// The most characters of one line it answers.
const LINE_MAX: usize = 2_000;
/// The most bytes of lines it answers.
const TEXT_MAX: usize = 1024 * 1024;
/// How long the shortest way from one text to the other is looked for: then
/// what is left counts as changed whole.
const PATIENCE: Duration = Duration::from_secs(2);

/// `files.versions`: a page of the versions of a file, the newest first.
///
/// # Errors
/// A usage error, or the history cannot be read.
pub fn versions(files: &Files, input: &VersionsInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    if input.limit == 0 || input.limit > PAGE_MAX {
        return Err(usage(&format!("--limit is 1 to {PAGE_MAX}")));
    }
    let limit = usize::try_from(input.limit).unwrap_or(usize::MAX);
    let page = files
        .versions(&at, input.before.as_deref(), limit, input.named)
        .map_err(|e| op_error(&e))?;
    let mut answer = json!({
        "entry": page.entry,
        "versions": page.versions,
        "next": page.next,
        "newest": page.newest,
        "can_name": page.can_name,
    });
    // Told with the first page alone, and never in the way of the list.
    if input.before.is_none() {
        match files.outside_texts(&at) {
            Ok(texts) if texts.is_empty() => {}
            Ok(texts) => answer["outside"] = json!(texts),
            Err(error) => tracing::warn!(%error, "files: the texts from outside were not read"),
        }
    }
    Ok(answer)
}

/// `files.copy`: a new file that holds what another holds now.
///
/// # Errors
/// A usage error, a name no drive allows, the server not reached or its refusal.
pub fn copy(files: &Files, input: &CopyInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let done = files
        .copy(&at, input.beside.as_deref(), &input.name)
        .map_err(|e| op_error(&e))?;
    Ok(match done {
        Copied::Made { entry_id, path } => {
            json!({"outcome": "copied", "entry_id": entry_id, "path": path})
        }
        Copied::Taken => json!({"outcome": "taken"}),
        Copied::Unsent => json!({"outcome": "unsent"}),
    })
}

/// `files.restore`: a version put back over the newest one.
///
/// # Errors
/// A usage error, the server not reached or its refusal, or no such version.
pub fn restore(files: &Files, input: &RestoreInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let done = files
        .restore(&at, &input.revision, &input.over)
        .map_err(|e| op_error(&e))?;
    let mut answer = json!({
        "outcome": match done {
            Restored::Restored => "restored",
            Restored::Unchanged => "unchanged",
            Restored::Changed => "changed",
            Restored::Unsent => "unsent",
            Restored::Removed { .. } => "removed",
        },
    });
    if let Restored::Removed { at_ms } = done {
        answer["removed_at_ms"] = json!(at_ms);
    }
    Ok(answer)
}

/// `files.old_versions`: a page of what may go, as the server judged it. A server
/// that does not know the question keeps everything, and the answer says so.
///
/// # Errors
/// A usage error, the server cannot be asked or its refusal.
pub fn old_versions(files: &Files, input: &OldVersionsInput) -> Result<Value, OpError> {
    let most = retention::PAGE_MAX;
    if !(1..=most).contains(&input.limit) {
        return Err(usage(&format!("--limit is 1 to {most}")));
    }
    let found = files
        .old_versions(input.entry.as_deref(), input.after.as_deref(), input.limit)
        .map_err(|e| op_error(&e))?;
    let Some(found) = found else {
        let none = Sum { count: 0, bytes: 0 };
        return Ok(json!({
            "known": false,
            "setting": null,
            "layer": null,
            "state": State::Off,
            "now_ms": null,
            "due": none,
            "waiting": none,
            "versions": [],
            "next": null,
        }));
    };
    let page = found.page;
    Ok(json!({
        "known": true,
        "setting": page.setting,
        "layer": page.layer,
        "state": page.state,
        "now_ms": page.now_ms,
        "due": page.due,
        "waiting": page.waiting,
        "versions": found.versions,
        "next": page.next,
    }))
}

/// `files.start_removal`: the owner's start, for the setting they were shown.
///
/// # Errors
/// The server not reached or its refusal: nothing was started, but for
/// `unanswered`, where nobody can say.
pub(super) fn start_removal(files: &Files, input: &StartRemovalInput) -> Result<Value, OpError> {
    let done = files
        .start_removal(&input.setting)
        .map_err(|e| op_error(&e))?;
    Ok(json!({
        "outcome": match done {
            Started::Started => "started",
            Started::Moved => "moved",
        },
    }))
}

/// `files.compare`: two versions of a file, or one of it and one of the text
/// from outside beside it, and what differs between their lines when they are
/// texts of a size the text viewer shows. Nothing is fetched of a file that is
/// known to be neither.
///
/// # Errors
/// A usage error, the history or a version cannot be read.
pub fn compare(files: &Files, input: &CompareInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let ((entry, from), (other, to)) = match &input.to_entry {
        None => {
            let (entry, [from, to]) = files
                .versions_at(&at, [&input.from, &input.to])
                .map_err(|e| op_error(&e))?;
            ((entry.clone(), from), (entry, to))
        }
        Some(other) => {
            let side = |target: &Target, revision: &str| {
                files.version_at(target, revision).map_err(|e| op_error(&e))
            };
            (
                side(&at, &input.from)?,
                side(&Target::Entry(other.clone()), &input.to)?,
            )
        }
    };
    let too_large = |version: &FileVersion| version.size.is_some_and(|size| size > TEXT_MAX_BYTES);
    let is_no_text = |file: &Entry| file.media_type.as_deref().is_some_and(no_text);
    let compared = if is_no_text(&entry) || is_no_text(&other) {
        Err(NotCompared::NotText)
    } else if too_large(&from) || too_large(&to) {
        Err(NotCompared::TooLarge)
    } else {
        let read = |file: &Entry, version: &FileVersion| -> Result<Option<String>, FilesError> {
            let fetched = files.get_version(file, version, &mut |_| {})?;
            let bytes = std::fs::read(&fetched.file)
                .map_err(|error| FilesError::storage("read a version", &error))?;
            Ok(text_of(bytes))
        };
        match (
            read(&entry, &from).map_err(|e| op_error(&e))?,
            read(&other, &to).map_err(|e| op_error(&e))?,
        ) {
            (Some(before), Some(after)) => Ok(between(&before, &after)),
            _ => Err(NotCompared::NotText),
        }
    };
    let mut answer = json!({ "from": from, "to": to });
    match compared {
        Ok(text) => answer["text"] = json!(text),
        Err(why) => answer["not_compared"] = json!(why),
    }
    Ok(answer)
}

/// `bytes` as a text; `None` where they are none.
pub(super) fn text_of(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// The lines of `text` without their ends, and how it ends them.
fn lines_of(text: &str) -> (Vec<&str>, TextEnds) {
    let bytes = text.as_bytes();
    let mut lines = Vec::new();
    let mut ends = LineEnds::None;
    let (mut start, mut at) = (0, 0);
    while at < bytes.len() {
        let (end, long) = match (bytes[at], bytes.get(at + 1)) {
            (b'\r', Some(b'\n')) => (LineEnds::Crlf, 2),
            (b'\r', _) => (LineEnds::Cr, 1),
            (b'\n', _) => (LineEnds::Lf, 1),
            _ => {
                at += 1;
                continue;
            }
        };
        ends = match ends {
            LineEnds::None => end,
            same if same == end => same,
            _ => LineEnds::Mixed,
        };
        // An end is one byte wide or two, and never within a character.
        lines.push(&text[start..at]);
        at += long;
        start = at;
    }
    let last = start == bytes.len() && start > 0;
    if start < bytes.len() {
        lines.push(&text[start..]);
    }
    (lines, TextEnds { lines: ends, last })
}

/// What an answer still has room for.
struct Room {
    lines: usize,
    bytes: usize,
    cut: bool,
}

impl Room {
    /// `lines` as far as there is room, each as `change`.
    fn take(&mut self, lines: &[&str], change: LineChange, into: &mut Vec<ComparedLine>) {
        for line in lines {
            let mut text: String = line.chars().take(LINE_MAX).collect();
            if text.len() < line.len() {
                text.push('…');
                self.cut = true;
            }
            if self.lines == 0 || self.bytes < text.len() {
                self.lines = 0;
                self.cut = true;
                return;
            }
            self.lines -= 1;
            self.bytes -= text.len();
            into.push(ComparedLine { change, text });
        }
    }
}

fn count(range: &Range<usize>) -> u32 {
    u32::try_from(range.len()).unwrap_or(u32::MAX)
}

fn number(line: usize) -> u32 {
    u32::try_from(line).unwrap_or(u32::MAX).saturating_add(1)
}

/// The lines that were added and removed from `before` to `after`. How the
/// lines end is told beside them: a file that only went from one kind of end to
/// another has no changed line.
fn between(before: &str, after: &str) -> TextComparison {
    let (from, from_ends) = lines_of(before);
    let (to, to_ends) = lines_of(after);
    let ops = capture_diff_slices_deadline(
        Algorithm::Histogram,
        &from,
        &to,
        Some(Instant::now() + PATIENCE),
    );
    let (mut added, mut removed) = (0_u32, 0_u32);
    for op in ops.iter().filter(|op| op.tag() != DiffTag::Equal) {
        removed = removed.saturating_add(count(&op.old_range()));
        added = added.saturating_add(count(&op.new_range()));
    }
    let mut room = Room {
        lines: LINES_MAX,
        bytes: TEXT_MAX,
        cut: false,
    };
    let mut parts = Vec::new();
    for group in group_diff_ops(ops, AROUND) {
        let Some(first) = group.first() else {
            continue;
        };
        if room.lines == 0 {
            room.cut = true;
            break;
        }
        let mut lines = Vec::new();
        for op in &group {
            if op.tag() == DiffTag::Equal {
                room.take(&from[op.old_range()], LineChange::Same, &mut lines);
            } else {
                room.take(&from[op.old_range()], LineChange::Removed, &mut lines);
                room.take(&to[op.new_range()], LineChange::Added, &mut lines);
            }
        }
        parts.push(ComparedPart {
            from_line: number(first.old_range().start),
            to_line: number(first.new_range().start),
            lines,
        });
    }
    TextComparison {
        added,
        removed,
        parts,
        cut: room.cut,
        from_ends,
        to_ends,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(comparison: &TextComparison) -> Vec<String> {
        comparison
            .parts
            .iter()
            .flat_map(|part| &part.lines)
            .map(|line| {
                let sign = match line.change {
                    LineChange::Same => ' ',
                    LineChange::Added => '+',
                    LineChange::Removed => '-',
                };
                format!("{sign}{}", line.text)
            })
            .collect()
    }

    /// E09-REQ-04: one line and every line end differ: one line changed, and
    /// the line ends are named.
    #[test]
    fn one_line_and_the_line_ends_differ() {
        let compared = between(
            "one\ntwo\nthree\nfour\nfive\nsix\n",
            "one\r\ntwo\r\nthree\r\n4\r\nfive\r\nsix\r\n",
        );
        assert_eq!((compared.added, compared.removed), (1, 1));
        assert_eq!(
            shown(&compared),
            [" one", " two", " three", "-four", "+4", " five", " six"]
        );
        assert_eq!(compared.from_ends.lines, LineEnds::Lf);
        assert_eq!(compared.to_ends.lines, LineEnds::Crlf);
        assert!(!compared.cut);
    }

    #[test]
    fn a_text_that_only_ends_its_lines_otherwise_has_no_changed_line() {
        let compared = between("a\nb\n", "a\r\nb");
        assert_eq!((compared.added, compared.removed), (0, 0));
        assert!(compared.parts.is_empty());
        assert_eq!(
            (compared.from_ends, compared.to_ends),
            (
                TextEnds {
                    lines: LineEnds::Lf,
                    last: true
                },
                TextEnds {
                    lines: LineEnds::Crlf,
                    last: false
                }
            )
        );
    }

    #[test]
    fn how_a_text_ends_its_lines() {
        for (text, lines, ends, last) in [
            ("", 0, LineEnds::None, false),
            ("one", 1, LineEnds::None, false),
            ("\n", 1, LineEnds::Lf, true),
            ("a\rb\r", 2, LineEnds::Cr, true),
            ("a\r\n\r\nb", 3, LineEnds::Crlf, false),
            ("ż\nółć\r\n", 2, LineEnds::Mixed, true),
        ] {
            let (found, of) = lines_of(text);
            assert_eq!(found.len(), lines, "{text:?}");
            assert_eq!((of.lines, of.last), (ends, last), "{text:?}");
        }
    }

    /// Each part says where it stands in either text.
    #[test]
    fn two_places_are_two_parts() {
        let line = |n: usize| format!("line {n}\n");
        let before: String = (1..=40).map(line).collect();
        let after = before
            .replace("line 5\n", "")
            .replace("line 30\n", "line 30\nnew\n");
        let compared = between(&before, &after);
        assert_eq!((compared.added, compared.removed), (1, 1));
        let at: Vec<_> = compared
            .parts
            .iter()
            .map(|part| (part.from_line, part.to_line))
            .collect();
        assert_eq!(at, [(2, 2), (28, 27)]);
    }

    /// A comparison that would fill a frame is cut, says so, and still counts
    /// every line.
    #[test]
    fn a_large_comparison_is_cut_and_counted_whole() {
        let after: String = (0..LINES_MAX + 10).map(|n| format!("{n}\n")).collect();
        let compared = between("", &after);
        assert!(compared.cut);
        assert_eq!(compared.added as usize, LINES_MAX + 10);
        assert_eq!(shown(&compared).len(), LINES_MAX);

        let wide = "ż".repeat(LINE_MAX + 1);
        let compared = between("", &wide);
        assert!(compared.cut);
        assert_eq!(compared.added, 1);
        assert_eq!(
            compared.parts[0].lines[0].text.chars().count(),
            LINE_MAX + 1
        );
    }
}
