//! A `drive_write` approval's card on a deciding person's device (story
//! 120.2, UX-DR-E120-2, UX-DR-E120-4): what the change is, drawn from the
//! tool call's own arguments and the file as the drive's domain holds it,
//! fetched under the files download grant; who else it reaches, read from
//! the server for that approval (`files.authority`); and what became of it,
//! from the outcome the server wrote on the approval.
//!
//! Nothing here writes a drive. Allowing the call is the ordinary decision
//! ([`super::decide`]); the agent then sends the change to the drive's own
//! domain itself, and the server alone marks the approval `consumed` or
//! `refused` (*An agent's write*, schema 17).
//!
//! *Allow* is withheld while the card cannot show the whole change: until
//! its file and the server's answer were read, when it holds hidden or
//! reordering characters, or when it is past the card's caps — the person
//! sees what they allow.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::{Files, FilesError, Target};
use keeper_files_api::agent_write::{Authority, KIND_RELEASE};
use keeper_files_api::names::FileMode;
use keeper_files_api::rows::Kind;
use keeper_files_api::wire::WireOp;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{AgentApprovalActionVm, AgentApprovalVm};
use crate::sessions::{json as json_column, opt_text, read, text};
use keeper_core::agents::drive_write::{self, FilesCall, LineKind, Op, Parked, Preview, Request};
use keeper_ports::Source;

/// How long one look at a request's file and authority is shown before it
/// is looked at again.
pub const LOOK_FOR: Duration = Duration::from_secs(30);

/// Said, and Allow withheld, until the file and the server's answer for the
/// approval were read.
pub const READING: &str = "Reading the file and who it reaches…";

/// Said, and Allow withheld, when the file could not be read for the card.
pub const UNREAD: &str = "The file could not be read here, so the change cannot be shown.";

/// Said, and Allow withheld, on a release whose answer could not be read:
/// the person must see what leaves and whom it reaches.
pub const UNANSWERED: &str = "The server's answer for this release could not be read.";

/// Said, and Allow withheld, on a release this person may not give.
pub const NOT_YOURS: &str = "You may not release this file.";

/// Said, and Allow withheld, when the agent's new text, the path or a
/// move's `to` holds a character a reader cannot see or one that reorders
/// what they read (contract § 8 as amended, R606-03); the card shows each
/// escaped ([`escaped`]).
pub const HIDDEN: &str = "This change contains hidden or reordering characters.";

/// Said, and Allow withheld, when the card cannot show all of the agent's
/// change (contract § 8 as amended, R606-04).
pub const TOO_LARGE: &str = "This change is too large to show in full.";

/// The most diff lines a card shows (contract § 8 as amended, R606-05): a
/// change that needs more withholds Allow as [`TOO_LARGE`], and its view
/// model carries only how many lines it has.
pub const CARD_LINES: usize = 5_000;

/// The most characters one line on a card may take, counted as drawn
/// (escapes included): past it, Allow is withheld as [`TOO_LARGE`] and the
/// card carries no lines (contract § 8 as amended, R606-09).
pub const LINE_CHARS: usize = 10_000;

/// The most characters a whole card may take, counted as drawn: its diff,
/// excerpts, path, `to`, summary and exact action (R606-09).
pub const CARD_CHARS: usize = 400_000;

/// Bound actual rendered spans and their named accessibility nodes, not
/// just glyphs. Adjacent equivalent markers share a run; alternating ones
/// still cost separate nodes. Enforced while building, before allocating
/// another run.
pub const CARD_RUNS: usize = 2_000;

/// Said above the diff when a line on it holds right-to-left text, which
/// the card draws in stored order (R606-06).
pub const RTL_NOTE: &str = "Right-to-left text is shown in stored order.";

/// Said under a changed line that differs from its old line only in
/// whitespace, both drawn with the whitespace visible (R606-07).
pub const WHITESPACE_ONLY: &str = "Only whitespace changes on this line.";

/// Lines of unchanged text a preview keeps around each change (§ 8 as
/// amended: ±5).
pub const AROUND: usize = 5;

/// An approval of a session in `origin` as another domain names it: the
/// qualified id `<origin>/<approval>` (*An agent's write*).
pub fn qualified(origin: &str, approval: &str) -> String {
    format!("{origin}/{approval}")
}

// ─── The card ────────────────────────────────────────────────────────────────

/// What the write does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AgentDriveWriteOpVm {
    Create,
    Replace,
    Edit,
    Append,
    Move,
    Delete,
}

impl From<Op> for AgentDriveWriteOpVm {
    fn from(op: Op) -> Self {
        match op {
            Op::Create => Self::Create,
            Op::Replace => Self::Replace,
            Op::Edit => Self::Edit,
            Op::Append => Self::Append,
            Op::Move => Self::Move,
            Op::Delete => Self::Delete,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum AgentWriteLineKindVm {
    Context,
    Add,
    Remove,
}

/// One line of a preview, its text without the line break. Text, never
/// markup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWriteLineVm {
    pub kind: AgentWriteLineKindVm,
    pub text: String,
    /// It holds right-to-left text: drawn in stored order, left to right
    /// (R606-06).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtl: Option<bool>,
    /// What the card says under it ([`WHITESPACE_ONLY`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
    /// The line as runs when it holds markers: adjacent equivalent markers
    /// share a run, whose accessible name must include their exact count.
    /// Literal marker glyphs are escaped, never drawn as markers.
    /// `text` is the same line as one string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub runs: Option<Vec<AgentWriteRunVm>>,
}

/// A piece of a line: text, or consecutive equivalent markers (`mark`
/// names one: "space", "tab", …; the renderer also announces their count).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWriteRunVm {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mark: Option<String>,
}

/// One run of changes and up to three lines of context around it; the
/// 1-based numbers of its first line on each side.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWriteHunkVm {
    pub old_start: u32,
    pub new_start: u32,
    pub lines: Vec<AgentWriteLineVm>,
}

/// A text's first lines, and how many more it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWriteExcerptVm {
    pub lines: Vec<String>,
    pub more: u32,
    /// A line of it holds right-to-left text: every line drawn in stored
    /// order (R606-06).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtl: Option<bool>,
}

/// What the person is shown of the change: a line diff's hunks; or the new
/// text's beginning (`whole`) when a side is too long to diff; or the
/// deleted text's beginning. Empty for a move, and wherever this device did
/// not look at the file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWritePreviewVm {
    pub hunks: Vec<AgentWriteHunkVm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub whole: Option<AgentWriteExcerptVm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deleted: Option<AgentWriteExcerptVm>,
    /// The change turns the file's line breaks from one kind to another
    /// ("Line endings change: CRLF → LF."): lines a diff shows removed and
    /// added with the same text differ only in how they end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub line_endings: Option<String>,
    /// [`RTL_NOTE`], when a line shown holds right-to-left text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtl_note: Option<String>,
    /// Why nothing of the change is shown: which cap it is past
    /// ([`CARD_LINES`], [`LINE_CHARS`], [`CARD_CHARS`], [`CARD_RUNS`]).
    /// Allow is withheld by the same assessment at draw, Allow and effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub too_large: Option<String>,
}

/// How a text's lines end: `CRLF`, `LF`, `mixed`, or `None` with no line
/// break at all.
fn endings(text: &str) -> Option<&'static str> {
    let crlf = text.matches("\r\n").count();
    let lf = text.matches('\n').count() - crlf;
    match (crlf, lf) {
        (0, 0) => None,
        (_, 0) => Some("CRLF"),
        (0, _) => Some("LF"),
        _ => Some("mixed"),
    }
}

/// The card's sentence when `before` and `after` end their lines
/// differently; `None` when either has no line break or both end alike.
fn line_endings_change(before: &str, after: &str) -> Option<String> {
    match (endings(before), endings(after)) {
        (Some(was), Some(now)) if was != now => {
            Some(format!("Line endings change: {was} → {now}."))
        }
        _ => None,
    }
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Whether the character at `at` of `text` may not stand unescaped on a card
/// (R606-03): one [`keeper_core::agents::push::unreadable_at`] refuses on a lock
/// screen (R1066K-05: a control character, a bidirectional control, a
/// format or default-ignorable character, a variation selector, a tag; the
/// characters an emoji sequence is made of excepted) — except a tab and a
/// line break between lines.
fn hides(text: &[char], at: usize) -> bool {
    let c = text[at];
    let line_break = c == '\n' || (c == '\r' && text.get(at + 1) == Some(&'\n'));
    c != '\t' && !line_break && keeper_core::agents::push::unreadable_at(text, at)
}

/// Whether `text` holds a character the card has to escape ([`hides`]).
fn holds_hidden(text: &str) -> bool {
    let chars: Vec<char> = text.chars().collect();
    (0..chars.len()).any(|at| hides(&chars, at))
}

/// `text` as a card shows it: hidden characters written out, and literal
/// escape delimiters and marker glyphs escaped too. The convention is
/// injective: content cannot impersonate an escape or a drawn CR marker.
pub fn escaped(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (at, c) in chars.iter().enumerate() {
        if hides(&chars, at) || escape_literal(*c) {
            out.push_str(&escape_form(*c));
        } else {
            out.push(*c);
        }
    }
    out
}

/// How a card writes out a character [`hides`] answers for: a carriage
/// return not ending a line as `⏎` (never stripped, R606-07), a tag as
/// `⟨TAG U+E0049⟩`, any other as `⟨U+202E⟩`.
fn escape_form(c: char) -> String {
    let code = u32::from(c);
    if c == '\r' {
        "⏎".to_owned()
    } else if (0xe0000..=0xe007f).contains(&code) {
        format!("⟨TAG U+{code:04X}⟩")
    } else {
        format!("⟨U+{code:04X}⟩")
    }
}

/// Escape syntax itself is data too. Always escape both delimiters and
/// literal marker glyphs in metadata and diff text alike.
fn escape_literal(c: char) -> bool {
    matches!(c, '⟨' | '⟩') || MARKERS.contains(&c)
}

/// Whether `c` is a strong right-to-left character (Bidi_Class R or AL, by
/// block: Hebrew through Arabic Extended-A, the Hebrew and Arabic
/// presentation forms, and the right-to-left supplementary blocks).
fn strong_rtl(c: char) -> bool {
    matches!(u32::from(c), 0x0590..=0x08ff | 0xfb1d..=0xfdff | 0xfe70..=0xfefe | 0x10800..=0x10fff | 0x1e800..=0x1efff)
}

/// Whether `old` and `new` differ, and only in whitespace (R606-07).
fn whitespace_only(old: &str, new: &str) -> bool {
    let bare = |text: &str| {
        text.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    old != new && bare(old) == bare(new)
}

/// The characters content may hold that look like the card's markers: on
/// a line that draws a marker, each is escaped, so none can pass for one
/// (R606-13).
const MARKERS: [char; 5] = ['·', '⍽', '→', '⏎', '↵'];

/// `raw`, a line with its break, as the card draws it: the text and, when
/// it draws a marker, the runs ([`AgentWriteRunVm`]).
///
/// With `whitespace` — the line is one of a pair differing only in
/// whitespace, `Some(final_break)` saying whether the pair differs in
/// ending the file with a line break — every space, no-break space, tab and
/// carriage return is a marker (`·` `⍽` `→` `⏎`), other whitespace an
/// escape (`⟨U+2003⟩`), and the line break a marker `↵` when `final_break`
/// (R606-07). Without, a carriage return ending no line is a marker `⏎`.
/// Everywhere, hidden characters and literal escape syntax are escaped.
fn render_line_bounded(
    raw: &str,
    whitespace: Option<bool>,
    run_count: &mut usize,
) -> Result<(String, Option<Vec<AgentWriteRunVm>>), TooLarge> {
    let (body, broke) = match raw.strip_suffix('\n') {
        Some(body) => (body, true),
        None => (raw, false),
    };
    // Drawn as it is, a CR before the line's LF is its ending, not shown.
    let body = match (whitespace, broke) {
        (None, true) => body.strip_suffix('\r').unwrap_or(body),
        _ => body,
    };
    let chars: Vec<char> = body.chars().collect();
    let mark_at = |at: usize| -> Option<(&'static str, &'static str)> {
        match (whitespace.is_some(), chars[at]) {
            (true, ' ') => Some(("·", "space")),
            (true, '\u{a0}') => Some(("⍽", "no-break space")),
            (true, '\t') => Some(("→", "tab")),
            (true, '\r') => Some(("⏎", "carriage return")),
            (false, '\r') if hides(&chars, at) => Some(("⏎", "carriage return")),
            _ => None,
        }
    };
    let final_mark = whitespace == Some(true) && broke;
    let marked = final_mark || (0..chars.len()).any(|at| mark_at(at).is_some());
    // Plain lines cost one row, already bounded by CARD_LINES. Only
    // structured runs create extra spans/accessibility nodes.
    let mut plain_count = 0;
    let run_count = if marked { run_count } else { &mut plain_count };
    let mut runs: Vec<AgentWriteRunVm> = Vec::new();
    let piece = |runs: &mut Vec<AgentWriteRunVm>,
                 run_count: &mut usize,
                 text: &str,
                 mark: Option<&str>|
     -> Result<(), TooLarge> {
        if let Some(last) = runs.last_mut() {
            if last.mark.as_deref() == mark {
                last.text.push_str(text);
                return Ok(());
            }
        }
        if *run_count == CARD_RUNS {
            return Err(TooLarge::Runs);
        }
        *run_count += 1;
        runs.push(AgentWriteRunVm {
            text: text.to_owned(),
            mark: mark.map(str::to_owned),
        });
        Ok(())
    };
    let mut one = [0u8; 4];
    for (at, c) in chars.iter().enumerate() {
        if let Some((glyph, name)) = mark_at(at) {
            piece(&mut runs, run_count, glyph, Some(name))?;
        } else if hides(&chars, at) {
            piece(&mut runs, run_count, &escape_form(*c), None)?;
        } else if (whitespace.is_some() && c.is_whitespace()) || escape_literal(*c) {
            piece(
                &mut runs,
                run_count,
                &format!("⟨U+{:04X}⟩", u32::from(*c)),
                None,
            )?;
        } else {
            piece(&mut runs, run_count, c.encode_utf8(&mut one), None)?;
        }
    }
    if final_mark {
        piece(
            &mut runs,
            run_count,
            "↵",
            Some("line break at the end of the file"),
        )?;
    }
    let text = runs.iter().map(|run| run.text.as_str()).collect();
    Ok((text, marked.then_some(runs)))
}

/// `text`'s lines, each with its line break.
fn lines_of(text: &str) -> Vec<&str> {
    text.split_inclusive('\n').collect()
}

/// A preview line with its raw text, line break included: the card's
/// rendering ([`card_lines`]) decides how it is drawn.
fn line(kind: LineKind, text: &str) -> drive_write::PreviewLine {
    drive_write::PreviewLine {
        kind,
        text: text.to_owned(),
    }
}

/// What a command's one file change does to the file, as its card draws
/// it: the operation the server would take, never the model's op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shown {
    Create,
    Replace,
    Move,
    Delete,
}

impl From<Shown> for AgentDriveWriteOpVm {
    fn from(shown: Shown) -> Self {
        match shown {
            Shown::Create => Self::Create,
            Shown::Replace => Self::Replace,
            Shown::Move => Self::Move,
            Shown::Delete => Self::Delete,
        }
    }
}

/// What the person is shown of a change (contract § 8 as amended,
/// R606-04, R606-05): always the change itself, never the file's first
/// lines, its lines raw ([`card_lines`] draws them). `Err` when it cannot be
/// shown in full: with how many lines it would take past [`CARD_LINES`], or
/// `None` when K1's diff cannot compare what changed.
///
/// - a create: every line of the new text;
/// - a replace: the lines the two sides share at the start and the end are
///   set aside, K1's line diff runs over what is left between, and its
///   changes are shown with [`AROUND`] lines of context, two changes at
///   most twice that far apart in one hunk. When what is left is too long
///   for K1's diff, the change cannot be shown in full;
/// - a delete: the deleted text's beginning, as K1 shows it; a move changes
///   no text.
fn change_preview(
    change: Shown,
    before: Option<&str>,
    after: Option<&str>,
) -> Result<Preview, Option<usize>> {
    let capped = |n: usize| if n > CARD_LINES { Err(Some(n)) } else { Ok(()) };
    match change {
        Shown::Move => Ok(Preview::default()),
        Shown::Delete => Ok(drive_write::preview(before, None)),
        Shown::Create => {
            let content = after.unwrap_or("");
            capped(content.split_inclusive('\n').count())?;
            let lines: Vec<_> = lines_of(content)
                .into_iter()
                .map(|l| line(LineKind::Add, l))
                .collect();
            Ok(if lines.is_empty() {
                Preview::default()
            } else {
                Preview {
                    hunks: vec![drive_write::Hunk {
                        old_start: 0,
                        new_start: 1,
                        lines,
                    }],
                    ..Preview::default()
                }
            })
        }
        Shown::Replace => {
            let (old, new) = (
                lines_of(before.unwrap_or("")),
                lines_of(after.unwrap_or("")),
            );
            let prefix = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
            let suffix = old[prefix..]
                .iter()
                .rev()
                .zip(new[prefix..].iter().rev())
                .take_while(|(a, b)| a == b)
                .count();
            let (mid_old, mid_new) = (
                &old[prefix..old.len() - suffix],
                &new[prefix..new.len() - suffix],
            );
            let diffed = drive_write::preview(Some(&mid_old.concat()), Some(&mid_new.concat()));
            if diffed.whole.is_some() {
                return Err(None);
            }
            // The whole alignment: equal lines, then K1's hunks over the
            // middle (whose lines between hunks are equal), then equal lines.
            let mut steps: Vec<(LineKind, &str)> = old[..prefix]
                .iter()
                .map(|l| (LineKind::Context, *l))
                .collect();
            let (mut i, mut j) = (0, 0);
            for hunk in &diffed.hunks {
                let start = if hunk.lines.iter().any(|l| l.kind != LineKind::Add) {
                    hunk.old_start.saturating_sub(1)
                } else {
                    hunk.old_start
                };
                while i < start {
                    steps.push((LineKind::Context, mid_old[i]));
                    i += 1;
                    j += 1;
                }
                for shown in &hunk.lines {
                    match shown.kind {
                        LineKind::Context => {
                            steps.push((LineKind::Context, mid_old[i]));
                            i += 1;
                            j += 1;
                        }
                        LineKind::Remove => {
                            steps.push((LineKind::Remove, mid_old[i]));
                            i += 1;
                        }
                        LineKind::Add => {
                            steps.push((LineKind::Add, mid_new[j]));
                            j += 1;
                        }
                    }
                }
            }
            steps.extend(mid_old[i..].iter().map(|l| (LineKind::Context, *l)));
            steps.extend(
                old[old.len() - suffix..]
                    .iter()
                    .map(|l| (LineKind::Context, *l)),
            );
            let hunks = regroup(&steps);
            capped(hunks.iter().map(|hunk| hunk.lines.len()).sum())?;
            Ok(Preview {
                hunks,
                ..Preview::default()
            })
        }
    }
}

/// `steps`, a whole file's alignment, as hunks: each change with [`AROUND`]
/// lines of context, two changes at most twice that apart in one hunk.
fn regroup(steps: &[(LineKind, &str)]) -> Vec<drive_write::Hunk> {
    // The 1-based line each step's sides are at before it.
    let mut at = Vec::with_capacity(steps.len());
    let (mut old, mut new) = (1, 1);
    for (kind, _) in steps {
        at.push((old, new));
        match kind {
            LineKind::Context => {
                old += 1;
                new += 1;
            }
            LineKind::Remove => old += 1,
            LineKind::Add => new += 1,
        }
    }
    let changes: Vec<usize> = (0..steps.len())
        .filter(|&k| steps[k].0 != LineKind::Context)
        .collect();
    let mut hunks = Vec::new();
    let mut k = 0;
    while k < changes.len() {
        let first = changes[k];
        let mut last = first;
        while k + 1 < changes.len() && changes[k + 1] - last <= 2 * AROUND + 1 {
            k += 1;
            last = changes[k];
        }
        k += 1;
        let from = first.saturating_sub(AROUND);
        let to = (last + AROUND + 1).min(steps.len());
        let window = &steps[from..to];
        let (old_at, new_at) = at[from];
        let shows_old = window.iter().any(|(kind, _)| *kind != LineKind::Add);
        let shows_new = window.iter().any(|(kind, _)| *kind != LineKind::Remove);
        hunks.push(drive_write::Hunk {
            old_start: if shows_old { old_at } else { old_at - 1 },
            new_start: if shows_new { new_at } else { new_at - 1 },
            lines: window
                .iter()
                .map(|(kind, text)| line(*kind, text))
                .collect(),
        });
    }
    hunks
}

/// A hunk's raw lines as the card draws them: hidden characters escaped
/// (R606-03); right-to-left text marked to be drawn in stored order
/// (R606-06); a removed line and the added line paired with it (the n-th
/// of a run of removals with the n-th of the additions after it) that
/// differ only in whitespace drawn with their whitespace visible, the added
/// one saying so (R606-07).
fn card_lines(
    lines: &[drive_write::PreviewLine],
    run_count: &mut usize,
) -> Result<Vec<AgentWriteLineVm>, TooLarge> {
    let mut whitespace = vec![None; lines.len()];
    let mut at = 0;
    while at < lines.len() {
        let removed = lines[at..]
            .iter()
            .take_while(|l| l.kind == LineKind::Remove)
            .count();
        let added = lines[at + removed..]
            .iter()
            .take_while(|l| l.kind == LineKind::Add)
            .count();
        for k in 0..removed.min(added) {
            let (old, new) = (&lines[at + k].text, &lines[at + removed + k].text);
            if whitespace_only(old, new) {
                let final_break = old.ends_with('\n') != new.ends_with('\n');
                whitespace[at + k] = Some(final_break);
                whitespace[at + removed + k] = Some(final_break);
            }
        }
        at += (removed + added).max(1);
    }
    lines
        .iter()
        .zip(whitespace)
        .map(|(line, whitespace)| {
            let (text, runs) = render_line_bounded(&line.text, whitespace, run_count)?;
            Ok(AgentWriteLineVm {
                kind: match line.kind {
                    LineKind::Context => AgentWriteLineKindVm::Context,
                    LineKind::Add => AgentWriteLineKindVm::Add,
                    LineKind::Remove => AgentWriteLineKindVm::Remove,
                },
                text,
                rtl: line.text.chars().any(strong_rtl).then_some(true),
                note: (whitespace.is_some() && line.kind == LineKind::Add)
                    .then(|| WHITESPACE_ONLY.to_owned()),
                runs,
            })
        })
        .collect()
}

impl From<Preview> for AgentWritePreviewVm {
    fn from(preview: Preview) -> Self {
        render_preview(preview).unwrap_or_else(too_large_preview)
    }
}

/// Build only bounded render work. A refusal drops the partial VM; no
/// over-budget runs ever cross IPC.
fn render_preview(preview: Preview) -> Result<AgentWritePreviewVm, TooLarge> {
    let mut run_count = 0;
    let excerpt = |e: drive_write::Excerpt| AgentWriteExcerptVm {
        rtl: e
            .lines
            .iter()
            .any(|l| l.chars().any(strong_rtl))
            .then_some(true),
        lines: e.lines.iter().map(|line| escaped(line)).collect(),
        more: count(e.more),
    };
    let mut vm = AgentWritePreviewVm {
        hunks: preview
            .hunks
            .into_iter()
            .map(|hunk| {
                Ok(AgentWriteHunkVm {
                    old_start: count(hunk.old_start),
                    new_start: count(hunk.new_start),
                    lines: card_lines(&hunk.lines, &mut run_count)?,
                })
            })
            .collect::<Result<_, TooLarge>>()?,
        whole: preview.whole.map(excerpt),
        deleted: preview.deleted.map(excerpt),
        ..AgentWritePreviewVm::default()
    };
    let rtl = vm
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|l| l.rtl.is_some())
        || vm.whole.iter().chain(&vm.deleted).any(|e| e.rtl.is_some());
    vm.rtl_note = rtl.then(|| RTL_NOTE.to_owned());
    Ok(vm)
}

/// Which of the card's caps a change is past (R606-05, R606-09).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TooLarge {
    /// It takes this many lines, past [`CARD_LINES`].
    Lines(usize),
    /// K1's diff cannot compare what changed.
    Compare,
    /// One line takes this many characters as drawn, past [`LINE_CHARS`].
    LineChars(usize),
    /// The card takes this many characters as drawn, past [`CARD_CHARS`].
    CardChars(usize),
    /// More rendered runs would exceed [`CARD_RUNS`].
    Runs,
}

impl TooLarge {
    /// The card's line for it, naming the cap.
    fn sentence(self) -> String {
        match self {
            Self::Lines(n) => format!("It takes {n} lines; a card shows at most {CARD_LINES}."),
            Self::Compare => "Too many lines change to compare them here.".to_owned(),
            Self::LineChars(n) => format!(
                "A line of it takes {n} characters; a card shows at most {LINE_CHARS} on one line."
            ),
            Self::CardChars(n) => {
                format!("It takes {n} characters; a card shows at most {CARD_CHARS}.")
            }
            Self::Runs => format!("It needs more than {CARD_RUNS} text or marker runs; a card shows at most {CARD_RUNS}."),
        }
    }
}

/// Whether a card drawing `preview` and `words` (its path, `to`, summary,
/// exact action, each as drawn) is past a character cap: one line over
/// [`LINE_CHARS`], or all of it over [`CARD_CHARS`] (R606-09). Counted as
/// drawn: escapes and markers included.
fn over_chars(preview: &AgentWritePreviewVm, words: &[&str]) -> Option<TooLarge> {
    let lines = preview
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter().map(|line| line.text.as_str()))
        .chain(
            preview
                .whole
                .iter()
                .chain(&preview.deleted)
                .flat_map(|excerpt| excerpt.lines.iter().map(String::as_str)),
        )
        .chain(words.iter().flat_map(|text| text.split('\n')));
    let (mut longest, mut total) = (0, 0);
    for line in lines {
        let n = line.chars().count();
        longest = longest.max(n);
        total += n;
    }
    if longest > LINE_CHARS {
        Some(TooLarge::LineChars(longest))
    } else if total > CARD_CHARS {
        Some(TooLarge::CardChars(total))
    } else {
        None
    }
}

/// The card's view of a change too large to show: no lines, the cap it is
/// past.
fn too_large_preview(too_large: TooLarge) -> AgentWritePreviewVm {
    AgentWritePreviewVm {
        too_large: Some(too_large.sentence()),
        ..AgentWritePreviewVm::default()
    }
}

/// The sentence for a file over [`drive_write::MAX_FILE_BYTES`] on this
/// device (contract as ruled, R606-10): no op changes it.
fn over_one_mb(path: &str) -> String {
    format!("\"{path}\" is over 1 MB; agents can't change files that large.")
}

/// A write's exact action as its card shows it: the call's arguments as
/// pretty JSON, escaped. A call parked in the contract's shape names its
/// bodies by content id; an older call's text arguments (`content`,
/// `old_text`, `new_text`, `text`) are said by their size, since inside the
/// JSON each would be one line as long as the text (R606-09). The digest
/// binds the whole call.
fn shown_action(args: &Value) -> String {
    let mut shown = args.clone();
    if let Some(object) = shown.as_object_mut() {
        for key in ["content", "old_text", "new_text", "text"] {
            if let Some(Value::String(text)) = object.get(key) {
                let said = format!("({} bytes of text)", text.len());
                object.insert(key.to_owned(), Value::String(said));
            }
        }
    }
    escaped(&serde_json::to_string_pretty(&shown).unwrap_or_default())
}

/// Said, and Allow withheld, on a call a keeper-hq older than 120.2 parked
/// in the model's own arguments: shown, and it may be denied, but no drive's
/// domain takes it, so it is never allowed.
pub const OLDER: &str =
    "An older version of keeper-hq made this request: it can be denied, not allowed.";

/// Said, and Allow withheld, when the command is not one file's change
/// (with the folders it makes) that the card can show.
pub const UNSHOWN: &str = "This change is not one the card can show.";

/// Said, and Allow withheld, when the file or a folder the change names is
/// not as the agent read it: changed since, gone, or never there.
pub const MOVED_ON: &str = "The file changed since the agent read it.";

/// Said, and Allow withheld, when the agent's new content is not text.
pub const NOT_TEXT: &str = "The agent's new content is not text, so it cannot be shown.";

/// Said, and Allow withheld, when the change would make a file executable:
/// an agent never sets the executable bit through a drive write.
pub const EXECUTABLE: &str = "This change makes the file executable, which an agent may not do.";

/// Whether any of `operations` sets a mode other than `normal` on a file.
pub(crate) fn sets_executable(operations: &[WireOp]) -> bool {
    operations.iter().any(|op| {
        matches!(
            op,
            WireOp::Create { mode: Some(mode), .. } | WireOp::Replace { mode: Some(mode), .. }
                if *mode != FileMode::Normal
        )
    })
}

/// A release the approval gives (UX-DR-E120-4): the domains whose content
/// leaves and whom it reaches in the drive's domain, as the server answers
/// for this approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentReleaseVm {
    pub sources: Vec<String>,
    /// By name, where this device knows it.
    pub audience: Vec<String>,
    /// What the card says of it: one file, released.
    pub sentence: String,
}

/// A file of the change the card does not show as text: its size, media
/// type and where to open it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentWriteFileVm {
    #[ts(type = "number")]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub media_type: Option<String>,
    /// `keeper-hq-file://file/<domain>/<entry>`: the body this device
    /// fetched for the card.
    pub url: String,
}

/// A `drive_write` request on its card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentDriveWriteVm {
    pub op: AgentDriveWriteOpVm,
    /// The drive, which is also its domain's name.
    pub drive: String,
    /// The file, escaped, as the drive's domain names it; empty until that
    /// domain was read.
    pub path: String,
    /// A move's new path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub to: Option<String>,
    /// Every path the change touches, escaped, in its order: the folders it
    /// makes, the file, a move's new path. Absent until read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub touched: Option<Vec<String>>,
    /// The content ids the command's payload sets: the agent's new bodies,
    /// which the change shown is drawn from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub content_ids: Option<Vec<String>>,
    /// Parked by an older keeper-hq in the model's own arguments: shown,
    /// never allowed ([`OLDER`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub older: Option<bool>,
    /// The revision of the file the agent read, which the change replaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base: Option<String>,
    /// The drive's domain is not the session's: the change lands there.
    pub elsewhere: bool,
    pub preview: AgentWritePreviewVm,
    /// The file as the drive holds it, when it is not shown as text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file: Option<AgentWriteFileVm>,
    /// The change sets the file's mode: `true` it becomes executable (Allow
    /// withheld as [`EXECUTABLE`]), `false` it stops being executable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub executable: Option<bool>,
    /// The session read outside content: the card says so, beside the
    /// session's own marker.
    pub untrusted: bool,
    /// The release it gives, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub release: Option<AgentReleaseVm>,
    /// Why *Allow* is not offered on this device: the card offers *Deny*
    /// only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub blocked: Option<String>,
    /// What became of it, as the server wrote it on the approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub outcome: Option<String>,
    /// The request's own words — its path, `to`, summary or exact action —
    /// hold right-to-left text: each drawn in stored order (R606-12).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rtl: Option<bool>,
}

// ─── The rows a card is read from ────────────────────────────────────────────

/// A `drive_write` approval and its call, as this replica holds them.
#[derive(Debug, Clone)]
struct Call {
    approval: String,
    digest: String,
    args: Value,
    summary: String,
    untrusted: bool,
    kind: Option<String>,
    outcome: Value,
}

/// An approval joins only a call of its own session.
const CALL: &str = "SELECT a.id AS id, a.binding_digest AS digest, a.kind AS kind, \
     a.outcome AS outcome, t.args AS args, s.trust AS trust, a.summary AS summary \
     FROM approvals a JOIN tool_calls t ON t.id = a.tool_call_id AND t.session_id = a.session_id \
     JOIN sessions s ON s.id = a.session_id";

impl Call {
    fn read(source: &Source, approval: &str) -> Option<Call> {
        let rows = read(
            source,
            &format!("{CALL} WHERE a.id = ?1 AND t.name = ?2"),
            &[Value::from(approval), Value::from(drive_write::TOOL)],
        );
        let row = rows.first()?;
        Some(Call {
            approval: opt_text(row, "id")?,
            digest: text(row, "digest").to_owned(),
            args: json_column(row, "args"),
            summary: text(row, "summary").to_owned(),
            untrusted: text(row, "trust") == "untrusted",
            kind: opt_text(row, "kind"),
            outcome: json_column(row, "outcome"),
        })
    }

    fn is_release(&self) -> bool {
        self.kind.as_deref() == Some(KIND_RELEASE)
    }
}

/// The card's line for the outcome the server wrote on the approval.
fn outcome_line(outcome: &Value, release: bool) -> Option<String> {
    let said = |key: &str| outcome.get(key).and_then(Value::as_str).unwrap_or_default();
    match said("outcome") {
        "accepted" if release => Some(format!("Released to {}.", said("domain"))),
        "accepted" => Some(format!("The agent wrote it to {}.", said("domain"))),
        "refused" => Some(format!(
            "Not written: {} refused it ({}).",
            said("domain"),
            said("reason")
        )),
        _ => None,
    }
}

/// A refusal of the request's arguments, as the card says it.
fn reason_of(refusal: &drive_write::Refusal) -> String {
    let said = refusal.to_string();
    said.strip_suffix(" Nothing was asked.")
        .map_or(said.clone(), str::to_owned)
}

// ─── What a card reads beyond the replica ────────────────────────────────────

/// An entry of a drive as its domain holds it; a file's body fetched into
/// this device's cache under the files download grant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFile {
    pub entry_id: String,
    /// Drive-relative, as the drive's domain derives it (`""`: the root).
    pub path: String,
    pub dir: bool,
    pub revision: String,
    pub size: u64,
    pub media_type: Option<String>,
    /// A file's body, when it is at most [`drive_write::MAX_FILE_BYTES`].
    pub bytes: Option<Vec<u8>>,
    /// A file's mode is executable.
    pub executable: bool,
}

/// What a card reads beyond the session's replica: the drive's entries,
/// the agent's new body and the server's answer for the approval. Read on a
/// thread of its own, never while a view is drawn.
pub trait CardReads {
    /// The live entry `id` of `domain`; `None` when it has none.
    ///
    /// # Errors
    /// The entry could not be read: its sentence.
    fn entry(&self, domain: &str, id: &str) -> Result<Option<DriveFile>, String>;
    /// The body `content_id` (`size` bytes) the call of the qualified
    /// `approval` names, fetched from `domain` under that approval's
    /// download grant.
    ///
    /// # Errors
    /// The body could not be read: its sentence.
    fn body(
        &self,
        domain: &str,
        approval: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Vec<u8>, String>;
    /// `files.authority` in `domain` for the qualified approval.
    ///
    /// # Errors
    /// No answer: its sentence.
    fn authority(&self, domain: &str, approval: &str) -> Result<Authority, String>;
    /// `actors` by name, as `domain`'s directory here names them.
    fn names(&self, domain: &str, actors: &[String]) -> Vec<String>;
}

/// Opens a domain's files with the store's transfer (the shell's, which
/// builds the download grant's client).
pub trait DriveFiles: Send + Sync {
    /// # Errors
    /// The domain cannot be opened here: its sentence.
    fn open(&self, domain: &str) -> Result<Files, String>;
}

/// [`CardReads::entry`] over opened files: the entry, its path and, for a
/// file, its body.
///
/// # Errors
/// The entry could not be read: its sentence.
pub fn drive_entry(files: &Files, id: &str) -> Result<Option<DriveFile>, String> {
    let entry = match files.resolve(&Target::Entry(id.to_owned())) {
        Ok(entry) => entry,
        Err(FilesError::NotFound(_)) => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    let (_, path) = files.path_of(&entry).map_err(|error| error.to_string())?;
    let dir = entry.kind == Kind::Dir;
    let size = entry.size.unwrap_or_default();
    let bytes = if dir {
        None
    } else {
        let fetched = files
            .get(&Target::Entry(entry.id.clone()), &mut |_| {})
            .map_err(|error| error.to_string())?;
        if usize::try_from(size).is_ok_and(|size| size <= drive_write::MAX_FILE_BYTES) {
            Some(std::fs::read(&fetched.file).map_err(|error| error.to_string())?)
        } else {
            None
        }
    };
    Ok(Some(DriveFile {
        entry_id: entry.id,
        path,
        dir,
        revision: entry.revision,
        size,
        media_type: entry.media_type,
        bytes,
        executable: entry.mode == FileMode::Executable,
    }))
}

/// [`CardReads::body`] over opened files.
///
/// # Errors
/// The body could not be fetched or read: its sentence.
pub fn approved_body(
    files: &Files,
    approval: &str,
    content_id: &str,
    size: u64,
) -> Result<Vec<u8>, String> {
    let file = files
        .get_approved(approval, content_id, size)
        .map_err(|error| error.to_string())?;
    std::fs::read(file).map_err(|error| error.to_string())
}

// ─── The command's one file change ───────────────────────────────────────────

/// One file's change, read off a command's operations: what its card
/// shows ([`plan`]).
#[derive(Debug, Clone)]
struct Plan {
    shown: Shown,
    /// The file's entry: an existing one, or the one a create makes.
    entry: String,
    /// Where a create puts the file, or a move moves it: parent and name.
    place: Option<(String, String)>,
    /// The revision the change replaces (`expected_revision`).
    base: Option<String>,
    /// The body a create or replace sets: its content id and size.
    content: Option<(String, u64)>,
    /// The mode a create or replace sets.
    mode: Option<FileMode>,
    /// The folders the change makes: id, parent, name.
    dirs: Vec<(String, String, String)>,
}

/// The one file change of `operations`, with the folders it makes; `None`
/// for anything else (two files, a restore, a folder moved or deleted).
fn plan(operations: &[WireOp]) -> Option<Plan> {
    let mut dirs = Vec::new();
    let mut file = None;
    for op in operations {
        let (shown, entry, place, base, content) = match op {
            WireOp::Create {
                id,
                kind: Kind::Dir,
                parent_id: Some(parent),
                name,
                ..
            } => {
                dirs.push((id.clone(), parent.clone(), name.clone()));
                continue;
            }
            WireOp::Create {
                id,
                kind: Kind::File,
                parent_id: Some(parent),
                name,
                content_id: Some(content_id),
                size: Some(size),
                ..
            } => (
                Shown::Create,
                id,
                Some((parent.clone(), name.clone())),
                None,
                Some((content_id.clone(), *size)),
            ),
            WireOp::Replace {
                id,
                expected_revision,
                content_id,
                size,
                ..
            } => (
                Shown::Replace,
                id,
                None,
                Some(expected_revision.clone()),
                Some((content_id.clone(), *size)),
            ),
            WireOp::Move {
                id,
                expected_revision,
                parent_id,
                name,
                ..
            } => (
                Shown::Move,
                id,
                Some((parent_id.clone(), name.clone())),
                Some(expected_revision.clone()),
                None,
            ),
            WireOp::Delete {
                id,
                expected_revision,
                ..
            } => (
                Shown::Delete,
                id,
                None,
                Some(expected_revision.clone()),
                None,
            ),
            _ => return None,
        };
        let mode = match op {
            WireOp::Create { mode, .. } | WireOp::Replace { mode, .. } => *mode,
            _ => None,
        };
        let this = Plan {
            shown,
            entry: entry.clone(),
            place,
            base,
            content,
            mode,
            dirs: Vec::new(),
        };
        if file.replace(this).is_some() {
            return None;
        }
    }
    let mut plan = file?;
    plan.dirs = dirs;
    Some(plan)
}

/// The content id an operation sets.
fn content_of(op: &WireOp) -> Option<String> {
    match op {
        WireOp::Create { content_id, .. } => content_id.clone(),
        WireOp::Replace { content_id, .. } => Some(content_id.clone()),
        _ => None,
    }
}

impl Plan {
    fn made(&self, id: &str) -> bool {
        self.dirs.iter().any(|(made, _, _)| made == id)
    }

    /// The existing entries the card reads: the file, unless the change
    /// makes it, and every parent the change names that it does not make.
    fn reads(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if self.shown != Shown::Create {
            ids.push(self.entry.clone());
        }
        let parents = self.dirs.iter().map(|(_, parent, _)| parent);
        for parent in parents.chain(self.place.iter().map(|(parent, _)| parent)) {
            if !self.made(parent) && !ids.contains(parent) {
                ids.push(parent.clone());
            }
        }
        ids
    }

    /// The path of `name` under `parent`, through the folders the change
    /// makes down from a folder the drive holds; `None` where a parent is
    /// neither. For the card's eyes only: never a path anything is written
    /// to.
    fn under(
        &self,
        parent: &str,
        name: &str,
        entries: &HashMap<String, DriveFile>,
    ) -> Option<String> {
        let mut names = vec![name];
        let mut at = parent;
        for _ in 0..=self.dirs.len() {
            if let Some((_, up, made)) = self.dirs.iter().find(|(made, _, _)| made == at) {
                names.push(made);
                at = up;
                continue;
            }
            let folder = entries.get(at).filter(|entry| entry.dir)?;
            let mut path = folder.path.clone();
            for name in names.iter().rev() {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(name);
            }
            return Some(path);
        }
        None
    }
}

// ─── The looks ───────────────────────────────────────────────────────────────

/// The database and the approval.
pub type Key = (String, String);

/// What a look read.
#[derive(Debug, Clone)]
struct Seen {
    /// The existing entries the change names ([`Plan::reads`]), by id;
    /// one the drive does not hold is absent.
    entries: HashMap<String, DriveFile>,
    /// The body the change sets, when it is at most
    /// [`drive_write::MAX_FILE_BYTES`].
    body: Option<Vec<u8>>,
    authority: Option<Authority>,
    audience: Vec<String>,
}

/// One look at a request, kept for [`LOOK_FOR`].
#[derive(Debug, Clone)]
struct Look {
    at: Instant,
    /// The binding the look read for: a changed request is looked at anew.
    digest: String,
    seen: Result<Seen, String>,
}

/// This device's approval cards: what each last read.
#[derive(Default)]
pub struct Cards {
    files: OnceLock<Arc<dyn DriveFiles>>,
    looks: Mutex<HashMap<Key, Look>>,
    busy: Mutex<HashSet<Key>>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Cards {
    /// Set how a domain's files are opened, once; a later call is ignored.
    pub fn set_files(&self, files: Arc<dyn DriveFiles>) {
        if self.files.set(files).is_err() {
            tracing::debug!("the cards' file opener was set already");
        }
    }

    /// How a domain's files are opened, once set.
    pub fn files(&self) -> Option<Arc<dyn DriveFiles>> {
        self.files.get().cloned()
    }

    /// Draw every `drive_write` request among `approvals` from what its last
    /// look read; the requests to look at again, off this thread.
    pub fn draw(&self, source: &Source, approvals: &mut [&mut AgentApprovalVm]) -> Vec<Key> {
        let mut stale = Vec::new();
        for approval in approvals.iter_mut() {
            if approval.tool_name != drive_write::TOOL || approval.database != source.database {
                continue;
            }
            if let Some(key) = self.draw_one(source, approval) {
                stale.push(key);
            }
        }
        stale
    }

    fn draw_one(&self, source: &Source, approval: &mut AgentApprovalVm) -> Option<Key> {
        let call = Call::read(source, &approval.id)?;
        let parked = match Parked::parse(&call.args) {
            Ok(parked) => parked,
            Err(refusal) => {
                // Nothing a person could allow: the runtime never parks it.
                approval
                    .actions
                    .retain(|action| *action != AgentApprovalActionVm::AllowOnce);
                if approval.can_decide {
                    approval.sentence = reason_of(&refusal);
                }
                return None;
            }
        };
        let (mut vm, stale) = match &parked {
            Parked::Older(request) => (older_card(source, &call, request), None),
            Parked::Files(files) => {
                let key = (source.database.clone(), call.approval.clone());
                let look = lock(&self.looks)
                    .get(&key)
                    .filter(|look| look.digest == call.digest)
                    .cloned();
                let stale = look
                    .as_ref()
                    .is_none_or(|look| look.at.elapsed() >= LOOK_FOR)
                    .then(|| key.clone());
                let vm = card(source, &call, files, look.as_ref().map(|l| &l.seen));
                (vm, stale)
            }
        };
        if approval.can_decide {
            if let Some(reason) = vm.blocked.take() {
                approval
                    .actions
                    .retain(|action| *action != AgentApprovalActionVm::AllowOnce);
                vm.blocked = Some(escaped(&reason));
            }
        } else {
            vm.blocked = None;
        }
        // Every place the card shows the request's words shows them escaped
        // (R606-03), in stored order when they hold right-to-left text
        // (R606-12).
        approval.summary = escaped(&call.summary);
        approval.action = approval.action.is_some().then(|| shown_action(&call.args));
        let rtl = [
            Some(vm.path.as_str()),
            vm.to.as_deref(),
            Some(approval.summary.as_str()),
            approval.action.as_deref(),
        ]
        .iter()
        .flatten()
        .any(|text| text.chars().any(strong_rtl));
        if rtl {
            vm.rtl = Some(true);
            vm.preview.rtl_note = Some(RTL_NOTE.to_owned());
        }
        // Never carry the exact action beside an omitted change.
        if vm.preview.too_large.is_some() {
            approval.action = None;
            approval.summary = "Drive write too large to show in full.".to_owned();
        }
        approval.write = Some(vm);
        stale
    }

    /// Look at `approval`'s request: the entries it names, the body it sets
    /// and the server's answer, kept for the next draw. One look per request
    /// at a time; blocking. A call an older runtime parked is not looked at:
    /// it is never allowed.
    pub fn look(&self, reads: &dyn CardReads, source: &Source, approval: &str) {
        let key = (source.database.clone(), approval.to_owned());
        if !lock(&self.busy).insert(key.clone()) {
            return;
        }
        if let Some(call) = Call::read(source, approval) {
            if let Ok(Parked::Files(files)) = Parked::parse(&call.args) {
                let seen = seen(reads, source, &call, &files);
                lock(&self.looks).insert(
                    key.clone(),
                    Look {
                        at: Instant::now(),
                        digest: call.digest,
                        seen,
                    },
                );
            }
        }
        lock(&self.busy).remove(&key);
    }
}

/// Read what the card of `call` shows beyond the replica.
fn seen(
    reads: &dyn CardReads,
    source: &Source,
    call: &Call,
    files: &FilesCall,
) -> Result<Seen, String> {
    let domain = files.drive.as_str();
    let approval = qualified(&source.database, &call.approval);
    let mut entries = HashMap::new();
    let mut body = None;
    if let Some(plan) = plan(&files.operations) {
        for id in plan.reads() {
            if let Some(entry) = reads.entry(domain, &id)? {
                entries.insert(id, entry);
            }
        }
        if let Some((content_id, size)) = &plan.content {
            if usize::try_from(*size).is_ok_and(|size| size <= drive_write::MAX_FILE_BYTES) {
                body = Some(reads.body(domain, &approval, content_id, *size)?);
            }
        }
    }
    let authority = reads
        .authority(domain, &approval)
        .map_err(|error| tracing::debug!(%error, "files.authority was not answered"))
        .ok();
    let audience = authority
        .as_ref()
        .and_then(|authority| authority.release.as_ref())
        .map(|release| {
            reads
                .names(domain, &release.audience)
                .iter()
                .map(String::as_str)
                .map(escaped)
                .collect()
        })
        .unwrap_or_default();
    Ok(Seen {
        entries,
        body,
        authority,
        audience,
    })
}

/// The card of a call an older keeper-hq parked in the model's own
/// arguments: what it asked, read-only, Allow withheld as [`OLDER`]. No
/// drive's domain takes such a call, so nothing is read for it.
fn older_card(source: &Source, call: &Call, request: &Request) -> AgentDriveWriteVm {
    AgentDriveWriteVm {
        op: request.op().into(),
        drive: request.drive.clone(),
        path: escaped(&request.path),
        to: request.to().map(escaped),
        touched: None,
        content_ids: None,
        older: Some(true),
        base: request.expected.clone(),
        elsewhere: request.drive != source.database,
        preview: AgentWritePreviewVm::default(),
        file: None,
        executable: None,
        untrusted: call.untrusted,
        release: None,
        blocked: Some(OLDER.to_owned()),
        outcome: outcome_line(&call.outcome, call.is_release()),
        rtl: None,
    }
}

/// The card of `call`, the command `files`, from what was seen of it
/// (`None`: nothing yet). Its `blocked` is why Allow is withheld,
/// unescaped.
fn card(
    source: &Source,
    call: &Call,
    files: &FilesCall,
    seen: Option<&Result<Seen, String>>,
) -> AgentDriveWriteVm {
    let plan = plan(&files.operations);
    let mut vm = AgentDriveWriteVm {
        op: plan
            .as_ref()
            .map_or(AgentDriveWriteOpVm::Replace, |plan| plan.shown.into()),
        drive: files.drive.clone(),
        path: String::new(),
        to: None,
        touched: None,
        content_ids: Some(files.operations.iter().filter_map(content_of).collect())
            .filter(|ids: &Vec<String>| !ids.is_empty()),
        older: None,
        base: plan.as_ref().and_then(|plan| plan.base.clone()),
        elsewhere: files.drive != source.database,
        preview: AgentWritePreviewVm::default(),
        file: None,
        executable: None,
        untrusted: call.untrusted,
        release: None,
        blocked: None,
        outcome: outcome_line(&call.outcome, call.is_release()),
        rtl: None,
    };
    if sets_executable(&files.operations) {
        vm.executable = Some(true);
        vm.blocked = Some(EXECUTABLE.to_owned());
    }
    let Some(plan) = plan else {
        vm.blocked.get_or_insert_with(|| UNSHOWN.to_owned());
        return vm;
    };
    let seen = match seen {
        None => {
            vm.blocked.get_or_insert_with(|| READING.to_owned());
            return vm;
        }
        Some(Err(error)) => {
            tracing::debug!(%error, "a drive write's file could not be read");
            vm.blocked.get_or_insert_with(|| UNREAD.to_owned());
            return vm;
        }
        Some(Ok(seen)) => seen,
    };
    if call.is_release() {
        let release = seen
            .authority
            .as_ref()
            .and_then(|authority| authority.release.as_ref());
        match release {
            Some(release) => {
                vm.release = Some(AgentReleaseVm {
                    sources: release.sources.clone(),
                    audience: seen.audience.clone(),
                    sentence: format!(
                        "You release one file: its content leaves {} and reaches {}.",
                        release.sources.join(", "),
                        if seen.audience.is_empty() {
                            "nobody else".to_owned()
                        } else {
                            seen.audience.join(", ")
                        }
                    ),
                });
                if !release.releasers.contains(&source.actor) {
                    vm.blocked.get_or_insert_with(|| NOT_YOURS.to_owned());
                }
            }
            None => {
                vm.blocked.get_or_insert_with(|| UNANSWERED.to_owned());
            }
        }
    }
    // Where the change lands, as the drive's domain holds it now.
    let file = seen
        .entries
        .get(&plan.entry)
        .filter(|file| !file.dir && plan.shown != Shown::Create);
    let path = match (plan.shown, &plan.place) {
        (Shown::Create, Some((parent, name))) => plan.under(parent, name, &seen.entries),
        _ => file.map(|file| file.path.clone()),
    };
    let to = match (plan.shown, &plan.place) {
        (Shown::Move, Some((parent, name))) => plan.under(parent, name, &seen.entries).map(Some),
        _ => Some(None),
    };
    let (Some(path), Some(to)) = (path, to) else {
        vm.blocked.get_or_insert_with(|| MOVED_ON.to_owned());
        return vm;
    };
    vm.path = escaped(&path);
    vm.to = to.as_deref().map(escaped);
    vm.touched = Some(
        plan.dirs
            .iter()
            .filter_map(|(_, parent, name)| plan.under(parent, name, &seen.entries))
            .chain([path.clone()])
            .chain(to.clone())
            .map(|touched| escaped(&touched))
            .collect(),
    );
    if plan
        .base
        .as_ref()
        .is_some_and(|base| file.is_none_or(|file| &file.revision != base))
    {
        vm.blocked.get_or_insert_with(|| MOVED_ON.to_owned());
        return vm;
    }
    if plan.mode == Some(FileMode::Normal) && file.is_some_and(|file| file.executable) {
        vm.executable = Some(false);
    }
    let before_bytes = file.and_then(|file| file.bytes.as_deref());
    let before = before_bytes.and_then(|bytes| std::str::from_utf8(bytes).ok());
    if let Some(file) = file.filter(|_| before.is_none()) {
        vm.file = Some(AgentWriteFileVm {
            size: file.size,
            media_type: file.media_type.clone(),
            url: format!(
                "{}://file/{}/{}",
                keeper_files::readonly::FILE_SCHEME,
                files.drive,
                file.entry_id
            ),
        });
    }
    if plan.shown == Shown::Replace {
        if before_bytes.is_none() {
            vm.blocked.get_or_insert_with(|| over_one_mb(&path));
            return vm;
        }
        if before.is_none() {
            let refusal = drive_write::Refusal::Binary { path: path.clone() };
            vm.blocked.get_or_insert_with(|| reason_of(&refusal));
            return vm;
        }
    }
    let after = match &plan.content {
        None => None,
        Some((_, size))
            if usize::try_from(*size).is_ok_and(|size| size <= drive_write::MAX_FILE_BYTES) =>
        {
            match seen.body.as_deref().map(std::str::from_utf8) {
                Some(Ok(text)) => Some(text),
                _ => {
                    vm.blocked.get_or_insert_with(|| NOT_TEXT.to_owned());
                    return vm;
                }
            }
        }
        Some(_) => {
            vm.blocked.get_or_insert_with(|| over_one_mb(&path));
            return vm;
        }
    };
    let words = [
        vm.path.clone(),
        vm.to.clone().unwrap_or_default(),
        escaped(&call.summary),
        shown_action(&call.args),
    ];
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let preview = change_preview(plan.shown, before, after)
        .map_err(|lines| lines.map_or(TooLarge::Compare, TooLarge::Lines))
        .and_then(|shown| {
            let mut preview = render_preview(shown)?;
            if let (Some(before), Some(after)) = (before, after) {
                preview.line_endings = line_endings_change(before, after);
            }
            match over_chars(&preview, &words) {
                Some(too_large) => Err(too_large),
                None => Ok(preview),
            }
        });
    let hidden = holds_hidden(&path)
        || to.as_deref().is_some_and(holds_hidden)
        || after.is_some_and(holds_hidden);
    match preview {
        Ok(preview) => vm.preview = preview,
        Err(too_large) => {
            vm.preview = too_large_preview(too_large);
            vm.blocked.get_or_insert_with(|| TOO_LARGE.to_owned());
        }
    }
    if hidden {
        vm.blocked.get_or_insert_with(|| HIDDEN.to_owned());
    }
    vm
}

#[cfg(test)]
#[path = "card_tests.rs"]
mod tests;
