//! `keeper-cli files undo-burst`: take back what ONE device did to ONE drive in
//! ONE span of time — files and folders it deleted, files it emptied, files it
//! set back to an earlier version.
//!
//! The server keeps what that needs: a deletion is soft, a replaced version
//! stays, and every event names its device. So this reads `files.history` from
//! the span to its end and sends reversals; nothing is kept on this device.
//!
//! - **It shows first and then asks**, a person at a terminal, who answers
//!   `yes`. Without a terminal, or under `--json`, it only shows. No flag
//!   answers for them. It never flushes this device's queue: that would be a
//!   change before the answer.
//! - **A later change stays.** Of each file the changes since the span are a
//!   pile; only what lies on top and is the burst's is taken off, the newest
//!   first. Whatever else lies there, anybody's, ends it for that file. Each
//!   reversal names the revision it was planned on, so the server judges it
//!   again in the moment it is made.
//! - **An event goes back whole** (`files.reverse`), or, where one of its files
//!   moved on, each other file by itself (`files.change`).
//! - **It can be killed and started again.** The next run reads the history
//!   anew and finds what is back. The request id of a step is made of the event
//!   it undoes and the revisions it acts on, so a step that was sent and not
//!   heard of is answered from its receipt. A step that was refused gets the
//!   next id, for a receipt says the same for ever.
//!
//! Exit codes: `0` everything the burst took is back · `5` everything is back
//! but what was left alone, which is named · `1` something is still open: the
//! same command goes on · `2` the invocation is wrong · `4` nothing was changed:
//! no terminal, or no `yes`.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone};
use keeper_files::{Files, FilesError, Layout};
use keeper_files_api::history::{HistoryFilter, HistoryItem, HistoryParams, LIMIT_MAX};
use keeper_files_api::ids::{drive_key, EMPTY_CONTENT_ID};
use keeper_files_api::names::{fold, FileMode};
use keeper_files_api::refusal::{Code, Refusal};
use keeper_files_api::reversal::PreviewStatus;
use keeper_files_api::rows::{EntityType, Event, Op, Operation};
use keeper_files_api::wire::WireOp;
use keeper_ports::{ErrorClass, Source};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use super::{admit, arrived, busy, failure, files_failure, files_over, open, replica_code, Args};
use crate::output::Printer;
use crate::{EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

/// What the exit code says, for `--help`.
pub(crate) const EXITS: &str = "Exit codes:
  0  everything is back
  5  everything is back but what was left alone, which is named
  1  something is still open; the same command goes on from there
  4  nothing was changed: there was no terminal to ask at, or no `yes`
  2  the command is not right, or the server refused it";
/// Everything is back but what was left alone.
const EXIT_LEFT_ALONE: u8 = 5;
/// How long the drive's rows are waited for when `--wait-ms` does not say.
const WAIT: Duration = Duration::from_secs(600);
/// How long a step's receipt is waited for.
const RECEIPT_WAIT: Duration = Duration::from_secs(20);
/// The waits before a step the server did not answer is sent again.
const AGAIN_MS: [u64; 4] = [500, 1_000, 2_000, 4_000];
/// How far back `--list` looks when no span is given.
const LIST_DAYS: i64 = 30;
/// A device that did nothing for this long began another burst.
const PAUSE_MS: i64 = 10 * 60 * 1000;
/// The server's clock may step back a little between two events: a span by time
/// begins to read this much earlier.
const CLOCK_STEP_MS: i64 = 10 * 60 * 1000;
/// How many folders of a group, names of a folder and files left alone a
/// preview prints; the full list goes to `--list-to`.
const FOLDERS_SHOWN: usize = 12;
const NAMES_SHOWN: usize = 4;
const LEFT_SHOWN: usize = 40;

const ALL_IN_FILE: &str = "--list-to <file> writes the whole list";

/// `files undo-burst`'s own arguments.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct UndoArgs {
    /// The drive's name.
    #[arg(long)]
    drive: String,
    /// The device whose changes are taken back, by its client id (`--list`
    /// shows them). It is never guessed.
    #[arg(long)]
    device: Option<String>,
    /// Show the bursts of the drive, by device, and change nothing: over the
    /// span, or over the last 30 days.
    #[arg(long, conflicts_with_all = ["device", "list_to"])]
    list: bool,
    /// How many files and folders a burst has at least, for `--list`.
    #[arg(long, default_value_t = 10, requires = "list")]
    at_least: usize,
    /// The span's first moment, `YYYY-MM-DD HH:MM[:SS]` in this computer's time
    /// zone, or with an offset (RFC 3339).
    #[arg(long, conflicts_with_all = ["from_seq", "to_seq"])]
    from: Option<String>,
    /// The span's last moment, that second included.
    #[arg(long, conflicts_with_all = ["from_seq", "to_seq"])]
    to: Option<String>,
    /// The sequence number of the span's first event, for a script.
    #[arg(long)]
    from_seq: Option<u64>,
    /// The sequence number of the span's last event.
    #[arg(long)]
    to_seq: Option<u64>,
    /// Write the whole list of the preview to this new file, which only you can
    /// read; never over a file that is there, nor into a drive's folder.
    #[arg(long)]
    list_to: Option<PathBuf>,
}

// ---------------------------------------------------------------- the span

/// The events looked at: by time (the server's), or by sequence number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Span {
    Times { from: i64, to: i64 },
    Seqs { from: u64, to: u64 },
}

impl Span {
    fn holds(self, seq: u64, at_ms: i64) -> bool {
        match self {
            Self::Times { from, to } => (from..=to).contains(&at_ms),
            Self::Seqs { from, to } => (from..=to).contains(&seq),
        }
    }
}

/// A moment as typed, in epoch milliseconds: with an offset, or in `zone`.
fn moment<Z: TimeZone>(flag: &str, text: &str, zone: &Z) -> Result<i64, String> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Ok(at.timestamp_millis());
    }
    let naive = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y-%m-%dT%H:%M",
    ]
    .iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .ok_or_else(|| {
        format!("{flag}: `{text}` is no time; write it as YYYY-MM-DD HH:MM or HH:MM:SS")
    })?;
    match zone.from_local_datetime(&naive) {
        LocalResult::Single(at) => Ok(at.timestamp_millis()),
        LocalResult::Ambiguous(..) => Err(format!(
            "{flag}: the clocks went back, so `{text}` came twice; give it with its offset, or \
             use --from-seq and --to-seq"
        )),
        LocalResult::None => Err(format!(
            "{flag}: the clocks went forward, so there was no `{text}`; give another time, or \
             use --from-seq and --to-seq"
        )),
    }
}

/// The span asked for; `None` when none was.
fn span_of(undo: &UndoArgs) -> Result<Option<Span>, String> {
    let span = match (&undo.from, &undo.to, undo.from_seq, undo.to_seq) {
        (None, None, None, None) => return Ok(None),
        (Some(from), Some(to), None, None) => Span::Times {
            from: moment("--from", from, &Local)?,
            // The second that was typed is in it to its end.
            to: moment("--to", to, &Local)?.saturating_add(999),
        },
        (None, None, Some(from), Some(to)) => Span::Seqs { from, to },
        _ => {
            return Err(
                "a span has two ends: --from and --to, or --from-seq and --to-seq".to_owned(),
            )
        }
    };
    let ends = match span {
        Span::Times { from, to } => from <= to,
        Span::Seqs { from, to } => from <= to && from > 0,
    };
    if ends {
        Ok(Some(span))
    } else {
        Err("the span ends before it begins".to_owned())
    }
}

/// This computer's time zone by its name.
fn zone_name() -> String {
    std::env::var("TZ")
        .ok()
        .map(|zone| zone.trim_start_matches(':').to_owned())
        .filter(|zone| !zone.is_empty())
        .or_else(|| iana_time_zone::get_timezone().ok())
        .unwrap_or_else(|| "this computer's zone".to_owned())
}

fn clock(at_ms: i64) -> String {
    match Local.timestamp_millis_opt(at_ms) {
        LocalResult::Single(at) => at.format("%Y-%m-%d %H:%M:%S").to_string(),
        _ => format!("{at_ms} ms"),
    }
}

/// [`clock`] with the offset, for the one line that names the span.
fn clock_exact(at_ms: i64) -> String {
    match Local.timestamp_millis_opt(at_ms) {
        LocalResult::Single(at) => at.format("%Y-%m-%d %H:%M:%S %:z").to_string(),
        _ => format!("{at_ms} ms"),
    }
}

// ------------------------------------------------------------- the history

fn seq_of(event: &Event) -> Result<u64, FilesError> {
    event
        .seq
        .parse()
        .map_err(|_| FilesError::Row(format!("event {}: seq {}", event.id, event.seq)))
}

fn page(
    files: &Files,
    after: u64,
    limit: u32,
    entity_id: Option<&str>,
) -> Result<(Vec<HistoryItem>, u64), FilesError> {
    let page = files.history(&HistoryParams {
        version: 1,
        after: after.to_string(),
        limit,
        filter: HistoryFilter {
            entity_id: entity_id.map(str::to_owned),
            ..HistoryFilter::default()
        },
    })?;
    let through = page
        .scanned_through
        .parse()
        .map_err(|_| FilesError::Row(format!("files.history: {}", page.scanned_through)))?;
    Ok((page.events, through))
}

/// Every event after `after`, the oldest first, to the end; the last sequence
/// number looked at.
fn each_event(
    files: &Files,
    mut after: u64,
    entity_id: Option<&str>,
    each: &mut dyn FnMut(HistoryItem) -> Result<(), FilesError>,
) -> Result<u64, FilesError> {
    loop {
        let (events, through) = page(files, after, LIMIT_MAX, entity_id)?;
        let full = events.len() >= LIMIT_MAX as usize;
        for item in events {
            each(item)?;
        }
        if !full || through <= after {
            return Ok(through.max(after));
        }
        after = through;
    }
}

/// The sequence number after which every event of `at_ms` or later lies, found
/// by halving: a long history is not read from its beginning.
fn before_moment(files: &Files, at_ms: i64) -> Result<u64, FilesError> {
    let at_ms = at_ms.saturating_sub(CLOCK_STEP_MS);
    let later = |after: u64| -> Result<bool, FilesError> {
        let (events, _) = page(files, after, 1, None)?;
        Ok(events
            .first()
            .is_none_or(|item| item.event.recorded_at_ms >= at_ms))
    };
    if later(0)? {
        return Ok(0);
    }
    let (mut low, mut high) = (0_u64, 1_u64);
    while !later(high)? {
        low = high;
        high = high.saturating_mul(2);
    }
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if later(middle)? {
            high = middle;
        } else {
            low = middle;
        }
    }
    Ok(high)
}

/// An entry's operation; none for a review, or for what a folder carried along
/// into another drive, which its folder's own move says.
fn is_own(op: &Op) -> bool {
    op.entity_type == EntityType::Entry && !is_carried(op)
}

fn is_carried(op: &Op) -> bool {
    op.operation == Operation::Move
        && op
            .after_value
            .as_ref()
            .and_then(Value::as_object)
            .is_some_and(|fields| fields.len() == 1 && fields.contains_key("drive_key"))
}

/// 26 characters of a ULID made of `parts` alone: the same parts, the same id.
fn fixed_id(parts: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update(part.len().to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    ulid::Ulid::from_bytes(bytes).to_string()
}

/// The change set every single reversal of `event_id` carries, by which the next
/// run knows it.
fn undoes(event_id: &str) -> String {
    fixed_id(&["files undo-burst", event_id])
}

// ---------------------------------------------------------- what was done

/// What of a burst is taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Did {
    Deleted,
    Emptied,
    SetBack,
}

impl Did {
    const ALL: [Self; 3] = [Self::Deleted, Self::Emptied, Self::SetBack];

    fn word(self) -> &'static str {
        match self {
            Self::Deleted => "deleted",
            Self::Emptied => "emptied",
            Self::SetBack => "set_back",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Deleted => "Deleted",
            Self::Emptied => "Emptied",
            Self::SetBack => "Set back to an earlier version",
        }
    }
}

/// What of a burst is only shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kept {
    Moved,
    Created,
    Edited,
    BroughtBack,
    OwnWords,
    Reversal,
}

impl Kept {
    fn word(self) -> &'static str {
        match self {
            Self::Moved => "moved",
            Self::Created => "created",
            Self::Edited => "edited",
            Self::BroughtBack => "brought_back",
            Self::OwnWords => "own_version_set_back",
            Self::Reversal => "reversal",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Moved => "Moved or renamed",
            Self::Created => "Created",
            Self::Edited => "Edited",
            Self::BroughtBack => "Brought back",
            Self::OwnWords => "Set back, but the version it replaced was this device's own",
            Self::Reversal => "Changed by undoing something",
        }
    }
}

/// One operation of the pile of an entry's changes since the burst touched it.
#[derive(Debug, Clone)]
struct Layer {
    event: Event,
    op: Op,
    /// It is the device's, in the span and in this drive, and it is taken back.
    did: Option<Did>,
    /// It undid an earlier undoing of the burst: what that brought back is gone
    /// again, as somebody wanted.
    again: bool,
}

/// An entry the device touched in the span.
#[derive(Debug, Default)]
struct Pile {
    layers: Vec<Layer>,
    /// The entry's revision now.
    revision: String,
    /// Burst changes that were taken back before this run.
    back: usize,
    /// The events that did so.
    undoings: HashSet<String>,
}

/// The versions entry `entity_id` was given, the oldest first: the revision, the
/// content and the device.
fn given(files: &Files, entity_id: &str) -> Result<Vec<(String, String, String)>, FilesError> {
    let mut all = Vec::new();
    each_event(files, 0, Some(entity_id), &mut |item| {
        for op in &item.ops {
            let gives = matches!(op.operation, Operation::Create | Operation::Replace);
            if let (true, Some(revision), Some(content)) =
                (gives, &op.after_revision, &op.after_content_id)
            {
                all.push((
                    revision.clone(),
                    content.clone(),
                    item.event.client_id.clone(),
                ));
            }
        }
        Ok(())
    })?;
    Ok(all)
}

/// What `device`'s replace is: it emptied the file, it gave it a content it had
/// held before in place of another device's, or it is an edit.
fn judged(op: &Op, versions: &[(String, String, String)], device: &str) -> Result<Did, Kept> {
    let (Some(before), Some(after)) = (&op.before_content_id, &op.after_content_id) else {
        return Err(Kept::Edited);
    };
    if before == after {
        return Err(Kept::Edited);
    }
    let end = versions
        .iter()
        .position(|(revision, ..)| Some(revision) == op.after_revision.as_ref())
        .unwrap_or(versions.len());
    // The version it replaced is the last one given before it.
    let Some(((_, _, whose), older)) = versions[..end].split_last() else {
        return Err(Kept::Edited);
    };
    if !older.iter().any(|(_, content, _)| content == after) {
        return Err(Kept::Edited);
    }
    if whose == device {
        return Err(Kept::OwnWords);
    }
    Ok(Did::SetBack)
}

fn emptied(op: &Op) -> bool {
    op.operation == Operation::Replace
        && op.after_content_id.as_deref() == Some(EMPTY_CONTENT_ID)
        && op.before_content_id.as_deref() != Some(EMPTY_CONTENT_ID)
}

fn plain(op: &Op) -> Result<Did, Kept> {
    match op.operation {
        Operation::Delete => Ok(Did::Deleted),
        Operation::Create => Err(Kept::Created),
        Operation::Move => Err(Kept::Moved),
        Operation::Restore => Err(Kept::BroughtBack),
        Operation::Replace if emptied(op) => Ok(Did::Emptied),
        Operation::Replace => Err(Kept::Edited),
    }
}

fn drive_before(op: &Op) -> Option<&str> {
    op.before_value.as_ref()?.get("drive_key")?.as_str()
}

// ---------------------------------------------------------------- the rows

/// What this device's rows say of an entry, whatever its lifecycle.
#[derive(Debug, Clone)]
struct Row {
    drive_key: String,
    parent_id: String,
    name: String,
    is_dir: bool,
    live: bool,
    revision: String,
}

/// The rows of the drive, read as they are asked for.
struct Rows<'s> {
    source: &'s Source,
    known: HashMap<String, Option<Row>>,
}

impl<'s> Rows<'s> {
    fn new(source: &'s Source) -> Self {
        Self {
            source,
            known: HashMap::new(),
        }
    }

    fn of(&mut self, id: &str) -> Result<Option<Row>, FilesError> {
        if let Some(row) = self.known.get(id) {
            return Ok(row.clone());
        }
        let found = self.source.replica.query(
            "SELECT drive_key, parent_id, name, kind, lifecycle, revision FROM files_entries \
             WHERE id = ?",
            &[json!(id)],
        )?;
        let row = found.first().map(row_of).transpose()?;
        self.known.insert(id.to_owned(), row.clone());
        Ok(row)
    }

    /// The names from the drive's root down to `id`, without the root's.
    fn names(&mut self, id: &str) -> Result<Vec<String>, FilesError> {
        let mut names = Vec::new();
        let mut at = id.to_owned();
        while let Some(row) = self.of(&at)? {
            if row.parent_id == at || names.len() > keeper_files_api::MAX_DEPTH {
                break;
            }
            names.push(row.name);
            at = row.parent_id;
        }
        names.reverse();
        Ok(names)
    }

    /// The live entry other than `id` with this name in `parent_id`, as the
    /// server tells names apart: by neither case nor Unicode form.
    fn namesake(
        &self,
        id: &str,
        parent_id: &str,
        folded: &str,
    ) -> Result<Option<String>, FilesError> {
        let found = self.source.replica.query(
            "SELECT name FROM files_entries WHERE parent_id = ? AND name_fold = ? \
             AND lifecycle = 'live' AND id <> ? AND id <> parent_id LIMIT 1",
            &[json!(parent_id), json!(folded), json!(id)],
        )?;
        Ok(found
            .first()
            .and_then(|row| row.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned))
    }
}

fn row_of(row: &Map<String, Value>) -> Result<Row, FilesError> {
    let text = |name: &str| match row.get(name) {
        Some(Value::String(text)) => Ok(text.clone()),
        Some(Value::Number(number)) => Ok(number.to_string()),
        _ => Err(FilesError::Row(format!("files_entries: no {name}"))),
    };
    Ok(Row {
        drive_key: text("drive_key")?,
        parent_id: text("parent_id")?,
        name: text("name")?,
        is_dir: text("kind")? == "dir",
        live: text("lifecycle")? == "live",
        revision: text("revision")?,
    })
}

// ---------------------------------------------------------------- the plan

/// One file or folder that a step brings back.
#[derive(Debug, Clone)]
struct Item {
    entity: String,
    path: String,
    is_dir: bool,
    did: Vec<Did>,
    ops: Vec<WireOp>,
}

/// One request: the whole of an event, or one file of it.
#[derive(Debug, Clone)]
struct Step {
    event: String,
    seq: u64,
    /// `files.reverse` does it; else `files.change` with the items' operations.
    reverse: bool,
    items: Vec<Item>,
}

/// A file or folder the burst changed that stays as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Left {
    path: String,
    why: String,
}

struct Plan {
    device: String,
    /// Who the device's changes in the span were made as.
    people: BTreeSet<String>,
    span: Span,
    /// The first and the last event of the device in the span: number and time.
    ends: Option<((u64, i64), (u64, i64))>,
    steps: Vec<Step>,
    left: Vec<Left>,
    kept: BTreeMap<Kept, Vec<String>>,
    /// Changes of the burst that were taken back before.
    back: usize,
}

impl Plan {
    /// What comes back: each change's kind and its place, in the steps' order.
    fn coming(&self) -> impl Iterator<Item = (&Step, &Item)> {
        self.steps
            .iter()
            .flat_map(|step| step.items.iter().map(move |item| (step, item)))
    }

    fn entities(&self) -> usize {
        self.coming()
            .map(|(_, item)| item.entity.as_str())
            .collect::<HashSet<_>>()
            .len()
    }

    fn count(&self, did: Did) -> usize {
        self.coming()
            .flat_map(|(_, item)| &item.did)
            .filter(|one| **one == did)
            .count()
    }
}

/// The device's events in the span and everything that came over them.
struct Burst {
    piles: HashMap<String, Pile>,
    /// The device's events in the span, by sequence number, with their own
    /// operations.
    events: BTreeMap<u64, (Event, Vec<Op>)>,
    kept: BTreeMap<Kept, Vec<String>>,
}

/// Read the burst: one pass over the history from the span to its end.
fn read_burst(
    files: &Files,
    rows: &mut Rows<'_>,
    key: &str,
    device: &str,
    span: Span,
) -> Result<Burst, FilesError> {
    let after = match span {
        Span::Seqs { from, .. } => from.saturating_sub(1),
        Span::Times { from, .. } => before_moment(files, from)?,
    };
    let mut events: BTreeMap<u64, (Event, Vec<Op>)> = BTreeMap::new();
    let mut touched: HashMap<String, Vec<(u64, Event, Op)>> = HashMap::new();
    each_event(files, after, None, &mut |item| {
        let seq = seq_of(&item.event)?;
        let own = item.event.client_id == device && span.holds(seq, item.event.recorded_at_ms);
        let mut ops = item.ops;
        ops.retain(|op| op.entity_type == EntityType::Entry);
        for op in &ops {
            if own && is_own(op) {
                touched.entry(op.entity_id.clone()).or_default();
            }
            if let Some(changes) = touched.get_mut(&op.entity_id) {
                changes.push((seq, item.event.clone(), op.clone()));
            }
        }
        if own {
            ops.retain(is_own);
            events.insert(seq, (item.event, ops));
        }
        Ok(())
    })?;

    // What each single reversal undoes, by the change set it carries.
    let singles: HashMap<String, String> = events
        .values()
        .map(|(event, _)| (undoes(&event.id), event.id.clone()))
        .collect();
    let undone_by = |event: &Event| -> Option<String> {
        event.reverses_event_id.clone().or_else(|| {
            let set = event.change_set_id.as_ref()?;
            singles.get(set).cloned()
        })
    };

    let mut kept: BTreeMap<Kept, Vec<String>> = BTreeMap::new();
    let mut piles = HashMap::new();
    for (entity, changes) in touched {
        let now = rows.of(&entity)?;
        // The drive an entry was in is what its next move out of one says, else
        // where it is now.
        let mut drive = now.as_ref().map(|row| row.drive_key.clone());
        let mut here = vec![false; changes.len()];
        for (at, (_, _, op)) in changes.iter().enumerate().rev() {
            here[at] = drive.as_deref() == Some(key);
            if let (Operation::Move, Some(before)) = (op.operation, drive_before(op)) {
                drive = Some(before.to_owned());
                here[at] = here[at] || before == key;
            }
        }
        let mut pile = Pile::default();
        let mut versions: Option<Vec<(String, String, String)>> = None;
        for ((seq, event, op), here) in changes.into_iter().zip(here) {
            if let Some(revision) = &op.after_revision {
                pile.revision.clone_from(revision);
            }
            let undone = undone_by(&event);
            if let Some(undone) = &undone {
                if pile
                    .layers
                    .last()
                    .is_some_and(|top| top.did.is_some() && top.event.id == *undone)
                {
                    pile.layers.pop();
                    pile.back += 1;
                    pile.undoings.insert(event.id);
                    continue;
                }
            }
            let again = undone
                .as_ref()
                .is_some_and(|undone| pile.undoings.contains(undone));
            let own = here
                && is_own(&op)
                && event.client_id == device
                && span.holds(seq, event.recorded_at_ms);
            let mut did = None;
            if own {
                let what = if undone.is_some() {
                    Err(Kept::Reversal)
                } else {
                    match plain(&op) {
                        Err(Kept::Edited) => {
                            if versions.is_none() {
                                versions = Some(given(files, &entity)?);
                            }
                            judged(&op, versions.as_deref().unwrap_or_default(), device)
                        }
                        what => what,
                    }
                };
                match what {
                    Ok(what) => did = Some(what),
                    Err(why) => {
                        let path = shown_path(rows, &entity, &op)?;
                        let paths = kept.entry(why).or_default();
                        if !paths.contains(&path) {
                            paths.push(path);
                        }
                    }
                }
            }
            pile.layers.push(Layer {
                event,
                op,
                did,
                again,
            });
        }
        if pile.back > 0 || pile.layers.iter().any(|layer| layer.did.is_some()) {
            piles.insert(entity, pile);
        }
    }
    for paths in kept.values_mut() {
        paths.sort();
    }
    Ok(Burst {
        piles,
        events,
        kept,
    })
}

/// Where an entry is, or was when it was deleted; its last name, or its id,
/// where this device has no row of it any more.
fn shown_path(rows: &mut Rows<'_>, entity: &str, op: &Op) -> Result<String, FilesError> {
    let names = rows.names(entity)?;
    if !names.is_empty() {
        return Ok(names.join("/"));
    }
    Ok([&op.before_value, &op.after_value]
        .into_iter()
        .flatten()
        .find_map(|value| value.get("name")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| entity.to_owned()))
}

/// What came over a burst's change, in a person's words.
fn afterwards(files: &Files, top: &Layer, device: &str) -> String {
    let what = if top.again {
        "it was brought back, and that was undone"
    } else if top.event.reverses_event_id.is_some() {
        "changed by undoing something"
    } else {
        match top.op.operation {
            Operation::Create => "made",
            Operation::Replace => "changed",
            Operation::Move => "moved or renamed",
            Operation::Delete => "deleted",
            Operation::Restore => "brought back",
        }
    };
    let who = files.actor_name(&top.event.actor_id);
    let where_ = if top.event.client_id == device {
        "on the same device".to_owned()
    } else {
        format!("on {}", top.event.client_id)
    };
    format!(
        "{what} afterwards by {who} {where_}, {}",
        clock(top.event.recorded_at_ms)
    )
}

fn inverse(op: &Op, expected: &str) -> Result<WireOp, FilesError> {
    let id = op.entity_id.clone();
    let expected_revision = expected.to_owned();
    if op.operation == Operation::Delete {
        return Ok(WireOp::Restore {
            id,
            expected_revision,
            provenance: None,
        });
    }
    let bad = || FilesError::Row(format!("operation {} does not say what was before", op.id));
    let before = op.before_value.as_ref().ok_or_else(bad)?;
    let mode = match before.get("mode") {
        None | Some(Value::Null) => None,
        Some(mode) => Some(serde_json::from_value::<FileMode>(mode.clone()).map_err(|_| bad())?),
    };
    Ok(WireOp::Replace {
        id,
        expected_revision,
        content_id: op.before_content_id.clone().ok_or_else(bad)?,
        size: before.get("size").and_then(Value::as_u64).ok_or_else(bad)?,
        mtime_ms: before.get("mtime_ms").and_then(Value::as_i64),
        mode,
        git_mode: None,
        provenance: None,
    })
}

/// The revision an entry has after one more event on it.
fn next_revision(revision: &str) -> Result<String, FilesError> {
    revision
        .parse::<u64>()
        .map(|number| number.saturating_add(1).to_string())
        .map_err(|_| FilesError::Row(format!("revision {revision}")))
}

const UNSENT: &str = "this device has a change of it that was not sent yet";
const FOLDER_GONE: &str = "its folder is not there";
const CHANGED_NOW: &str = "it was changed after this list was made";

const NAME_TAKEN: &str = "something newer has its name";

fn name_taken(name: &str) -> String {
    format!("{NAME_TAKEN}: {name}")
}

/// Go through the burst from its newest event to its oldest, as the undoing
/// will, and say of each file whether it comes back.
fn planned(
    files: &Files,
    rows: &mut Rows<'_>,
    burst: Burst,
    device: &str,
    span: Span,
) -> Result<Plan, FilesError> {
    let Burst {
        mut piles,
        events,
        kept,
    } = burst;
    let ends = events.first_key_value().zip(events.last_key_value()).map(
        |((a, (first, _)), (b, (last, _)))| ((*a, first.recorded_at_ms), (*b, last.recorded_at_ms)),
    );
    let people = events
        .values()
        .map(|(event, _)| files.actor_name(&event.actor_id))
        .collect();
    let back = piles.values().map(|pile| pile.back).sum();

    let mut left: BTreeMap<String, Left> = BTreeMap::new();
    let mut steps = Vec::new();
    // What the steps before this one brought back: folders, and names in them.
    let mut live: HashSet<String> = HashSet::new();
    let mut names: HashMap<(String, String), String> = HashMap::new();

    for (seq, (event, ops)) in events.iter().rev() {
        // Each entry of the event that still has something of it to take back,
        // the folders before what is in them.
        let mut entities: Vec<(usize, String)> = Vec::new();
        for op in ops {
            let open = piles.get(&op.entity_id).is_some_and(|pile| {
                pile.layers
                    .iter()
                    .any(|layer| layer.did.is_some() && layer.event.id == event.id)
            });
            if open && !entities.iter().any(|(_, id)| *id == op.entity_id) {
                entities.push((rows.names(&op.entity_id)?.len(), op.entity_id.clone()));
            }
        }
        if entities.is_empty() {
            continue;
        }
        entities.sort();
        let judgement = files.preview_reversal(&event.id)?;
        let refused = (judgement.status == PreviewStatus::Rejected)
            .then_some(judgement.code)
            .flatten();

        let mut items: Vec<Item> = Vec::new();
        let mut taken = 0;
        let mut fresh = true;
        for (_, entity) in &entities {
            let Some(pile) = piles.get_mut(entity) else {
                continue;
            };
            let row = rows.of(entity)?;
            let Some(top) = pile.layers.last() else {
                continue;
            };
            let path = shown_path(rows, entity, &top.op)?;
            let mut stays = |why: String| {
                left.entry(entity.clone()).or_insert(Left {
                    path: path.clone(),
                    why,
                });
            };
            if top.did.is_none() || top.event.id != event.id {
                // A later change of the burst that stays was named already.
                stays(afterwards(files, top, device));
                continue;
            }
            match refused {
                Some(Code::ContentAbsent) if entities.len() == 1 => {
                    stays(gone(judgement.detail.as_ref()));
                    continue;
                }
                None | Some(Code::ContentAbsent) => {}
                Some(code) => {
                    stays(format!(
                        "the server does not let you undo it ({})",
                        word(code)
                    ));
                    continue;
                }
            }
            if files.holds_unsent(entity)? {
                stays(UNSENT.to_owned());
                continue;
            }
            let Some(row) = row else {
                stays(FOLDER_GONE.to_owned());
                continue;
            };
            let from = pile
                .layers
                .iter()
                .rposition(|layer| layer.did.is_none() || layer.event.id != event.id)
                .map_or(0, |at| at + 1);
            let restores = pile.layers[from..]
                .iter()
                .any(|layer| layer.op.operation == Operation::Delete);
            let folded = (row.parent_id.clone(), fold(&row.name));
            if restores && row.parent_id != *entity {
                let parent = live.contains(&row.parent_id)
                    || rows.of(&row.parent_id)?.is_some_and(|parent| parent.live);
                if !parent {
                    stays(FOLDER_GONE.to_owned());
                    continue;
                }
                let namesake = match names.get(&folded) {
                    Some(name) => Some(name.clone()),
                    None => rows.namesake(entity, &folded.0, &folded.1)?,
                };
                if let Some(name) = namesake {
                    stays(name_taken(&name));
                    continue;
                }
            }
            let mut item = Item {
                entity: entity.clone(),
                path,
                is_dir: row.is_dir,
                did: Vec::new(),
                ops: Vec::new(),
            };
            for layer in pile.layers.drain(from..).rev() {
                fresh &= layer.op.after_revision.as_deref() == Some(pile.revision.as_str());
                item.ops.push(inverse(&layer.op, &pile.revision)?);
                item.did.extend(layer.did);
                taken += 1;
            }
            pile.revision = next_revision(&pile.revision)?;
            if restores {
                live.insert(entity.clone());
                names.insert(folded, row.name);
            }
            items.push(item);
        }
        let step = |reverse, items| Step {
            event: event.id.clone(),
            seq: *seq,
            reverse,
            items,
        };
        if items.is_empty() {
            continue;
        }
        if taken == ops.len() {
            steps.push(step(fresh, items));
        } else {
            steps.extend(items.into_iter().map(|item| step(false, vec![item])));
        }
    }
    for (entity, pile) in &piles {
        let Some(layer) = pile.layers.iter().find(|layer| layer.again) else {
            continue;
        };
        if !left.contains_key(entity) {
            let path = shown_path(rows, entity, &layer.op)?;
            let why = afterwards(files, layer, device);
            left.insert(entity.clone(), Left { path, why });
        }
    }
    let mut left: Vec<Left> = left.into_values().collect();
    left.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(Plan {
        device: device.to_owned(),
        people,
        span,
        ends,
        steps,
        left,
        kept,
        back,
    })
}

fn word(code: Code) -> String {
    json!(code).as_str().unwrap_or("refused").to_owned()
}

/// Why a content cannot come back, and since when where the server says it.
fn gone(detail: Option<&Value>) -> String {
    let refusal = Refusal {
        code: Code::ContentAbsent,
        detail: detail.cloned(),
    };
    match refusal.removed_at_ms() {
        Some(at_ms) => format!("its earlier content was removed, {}", clock(at_ms)),
        None => "the server does not have its earlier content".to_owned(),
    }
}

/// Wait until this device's rows are as new as the history that was read, so
/// that names and folders are judged as they are.
fn caught_up(source: &Source, burst: &Burst, key: &str, limit: Duration) -> Result<(), Value> {
    let started = Instant::now();
    loop {
        let mut rows = Rows::new(source);
        let mut behind = false;
        for (entity, pile) in &burst.piles {
            let row = rows.of(entity).map_err(|e| files_failure(&e))?;
            behind |= row.is_some_and(|row| {
                row.drive_key == key
                    && row.revision.parse::<u64>().ok() < pile.revision.parse::<u64>().ok()
            });
        }
        if !behind {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err(super::not_here_yet());
        }
        source.replica.sync_now();
        std::thread::sleep(super::SETTLE_POLL * 5);
    }
}

// --------------------------------------------------------------- the words

/// A name as a terminal may print it.
fn plain_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '\u{fffd}' } else { c })
        .collect()
}

fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// `paths` by their folder: some names of each, and how many more.
fn grouped(out: &mut String, paths: &[&str]) {
    let mut folders: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for path in paths {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        folders.entry(folder).or_default().push(name);
    }
    for (folder, names) in folders.iter().take(FOLDERS_SHOWN) {
        let shown: Vec<String> = names
            .iter()
            .take(NAMES_SHOWN)
            .map(|name| plain_text(name))
            .collect();
        let more = names.len().saturating_sub(NAMES_SHOWN);
        let more = if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "    {}/: {}{more}",
            plain_text(folder),
            shown.join(", ")
        );
    }
    let more = folders.len().saturating_sub(FOLDERS_SHOWN);
    if more > 0 {
        let _ = writeln!(
            out,
            "    and {} ({ALL_IN_FILE})",
            counted(more, "more folder", "more folders")
        );
    }
}

/// The files left alone, each with its reason; what stays away only for its
/// folder does is counted at that folder.
fn left_lines(out: &mut String, left: &[Left]) {
    let paths: HashSet<&str> = left.iter().map(|one| one.path.as_str()).collect();
    let topmost = |one: &Left| -> Option<String> {
        let mut top = None;
        let mut at = one.path.as_str();
        while let Some((above, _)) = at.rsplit_once('/').filter(|_| one.why == FOLDER_GONE) {
            if paths.contains(above) {
                top = Some(above.to_owned());
            }
            at = above;
        }
        top
    };
    let mut below: HashMap<String, usize> = HashMap::new();
    let mut shown = Vec::new();
    for one in left {
        match topmost(one) {
            Some(top) => *below.entry(top).or_default() += 1,
            None => shown.push(one),
        }
    }
    for one in shown.iter().take(LEFT_SHOWN) {
        let with = below
            .get(&one.path)
            .map_or(String::new(), |count| format!(" and {count} in it"));
        let _ = writeln!(
            out,
            "    {}{with}: {}",
            plain_text(&one.path),
            plain_text(&one.why)
        );
    }
    let more = shown.len().saturating_sub(LEFT_SHOWN);
    if more > 0 {
        let _ = writeln!(out, "    and {more} more ({ALL_IN_FILE})");
    }
    if shown.iter().any(|one| one.why.starts_with(NAME_TAKEN)) {
        let _ = writeln!(
            out,
            "    Give the newer one another name and run the same command again, and the old one \
             comes back beside it."
        );
    }
}

fn device_named(plan: &Plan) -> String {
    let people: Vec<String> = plan.people.iter().map(|name| plain_text(name)).collect();
    if people.is_empty() {
        plain_text(&plan.device)
    } else {
        format!("{} ({})", plain_text(&plan.device), people.join(", "))
    }
}

fn span_named(plan: &Plan) -> String {
    match (plan.span, plan.ends) {
        (Span::Times { from, to }, _) => {
            format!(
                "{} to {} ({})",
                clock_exact(from),
                clock_exact(to),
                zone_name()
            )
        }
        (Span::Seqs { from, to }, Some(((_, first), (_, last)))) => format!(
            "events {from} to {to}, {} to {} ({})",
            clock_exact(first),
            clock_exact(last),
            zone_name()
        ),
        (Span::Seqs { from, to }, None) => format!("events {from} to {to}"),
    }
}

/// What a person sees before they are asked.
fn preview(drive: &str, plan: &Plan) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Drive {}, device {}, {}.",
        plain_text(drive),
        device_named(plan),
        span_named(plan)
    );
    match plan.ends {
        None => {
            let _ = writeln!(out, "The device changed nothing in this drive then.");
            return out;
        }
        Some(((first, _), (last, _))) => {
            let _ = writeln!(out, "Its events there: {first} to {last}.");
        }
    }
    if plan.back > 0 {
        let _ = writeln!(
            out,
            "Taken back before: {}.",
            counted(plan.back, "change", "changes")
        );
    }
    let entities = plan.entities();
    let _ = writeln!(
        out,
        "\nComes back: {}.",
        counted(entities, "file or folder", "files and folders")
    );
    for did in Did::ALL {
        let of: Vec<&Item> = plan
            .coming()
            .map(|(_, item)| item)
            .filter(|item| item.did.contains(&did))
            .collect();
        if of.is_empty() {
            continue;
        }
        let folders = of.iter().filter(|item| item.is_dir).count();
        let folders = if folders > 0 {
            format!(", {} of them", counted(folders, "folder", "folders"))
        } else {
            String::new()
        };
        let _ = writeln!(out, "  {}: {}{folders}", did.title(), of.len());
        let mut paths: Vec<&str> = of.iter().map(|item| item.path.as_str()).collect();
        paths.sort_unstable();
        grouped(&mut out, &paths);
    }
    if !plan.left.is_empty() {
        let _ = writeln!(out, "\nLeft alone: {}.", plan.left.len());
        left_lines(&mut out, &plan.left);
    }
    if !plan.kept.is_empty() {
        let _ = writeln!(out, "\nNot undone, for this takes back no such change:");
        for (kept, paths) in &plan.kept {
            let _ = writeln!(out, "  {}: {}", kept.title(), paths.len());
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            grouped(&mut out, &paths);
        }
    }
    out
}

/// The question, the last thing on the screen.
fn question(drive: &str, plan: &Plan) -> String {
    let mut what = Vec::new();
    for (did, one, many) in [
        (Did::Deleted, "deletion", "deletions"),
        (Did::Emptied, "emptied file", "emptied files"),
        (
            Did::SetBack,
            "file set back to an earlier version",
            "files set back to an earlier version",
        ),
    ] {
        let count = plan.count(did);
        if count > 0 {
            what.push(counted(count, one, many));
        }
    }
    let what = match what.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    format!(
        "\nUndo what device {} did to drive {}: {what}?\nType yes to do it; anything else \
         changes nothing: ",
        device_named(plan),
        plain_text(drive)
    )
}

fn listed(plan: &Plan) -> Value {
    let comes: Vec<Value> = plan
        .coming()
        .map(|(step, item)| {
            json!({
                "path": item.path,
                "entry_id": item.entity,
                "kind": if item.is_dir { "dir" } else { "file" },
                "was": item.did.iter().map(|did| did.word()).collect::<Vec<_>>(),
                "event_id": step.event,
                "seq": step.seq,
            })
        })
        .collect();
    let left: Vec<Value> = plan.left.iter().map(left_json).collect();
    let kept: Map<String, Value> = plan
        .kept
        .iter()
        .map(|(kept, paths)| (kept.word().to_owned(), json!(paths)))
        .collect();
    json!({
        "device": plan.device,
        "events": plan.ends.map(|((first, _), (last, _))| [first, last]),
        "comes_back": comes,
        "steps": plan.steps.len(),
        "left_alone": left,
        "not_undone": kept,
        "taken_back_before": plan.back,
    })
}

fn left_json(left: &Left) -> Value {
    json!({ "path": left.path, "why": left.why })
}

/// The whole list, one line for each file.
fn whole_list(drive: &str, plan: &Plan) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Drive {}, device {}, {}.",
        plain_text(drive),
        device_named(plan),
        span_named(plan)
    );
    for did in Did::ALL {
        let mut paths: Vec<&str> = plan
            .coming()
            .filter(|(_, item)| item.did.contains(&did))
            .map(|(_, item)| item.path.as_str())
            .collect();
        paths.sort_unstable();
        let _ = writeln!(out, "\nComes back. {}: {}", did.title(), paths.len());
        for path in paths {
            let _ = writeln!(out, "{}", plain_text(path));
        }
    }
    let _ = writeln!(out, "\nLeft alone: {}", plan.left.len());
    for one in &plan.left {
        let _ = writeln!(out, "{}: {}", plain_text(&one.path), plain_text(&one.why));
    }
    for (kept, paths) in &plan.kept {
        let _ = writeln!(out, "\nNot undone. {}: {}", kept.title(), paths.len());
        for path in paths {
            let _ = writeln!(out, "{}", plain_text(path));
        }
    }
    out
}

/// Whether `dir` lies in the folder of a drive: one this state knows, or one
/// that keeper marked as such.
fn in_a_drive(files: &Files, dir: &Path) -> Result<bool, FilesError> {
    for drive in files.local_store().drives()? {
        if let Some(folder) = drive.folder {
            if std::fs::canonicalize(folder).is_ok_and(|folder| dir.starts_with(folder)) {
                return Ok(true);
            }
        }
    }
    Ok(dir
        .ancestors()
        .any(|above| above.join(".keeper-sync").exists()))
}

/// Write `text` to the new file `file`, for its owner alone.
fn write_list(files: &Files, file: &Path, text: &str) -> Result<(), Value> {
    let refused = |why: &str| failure("usage", &format!("--list-to {}: {why}", file.display()));
    let whole = std::path::absolute(file).map_err(|e| refused(&e.to_string()))?;
    let dir = whole
        .parent()
        .ok_or_else(|| refused("not a file's name"))?
        .canonicalize()
        .map_err(|e| refused(&e.to_string()))?;
    if in_a_drive(files, &dir).map_err(|e| files_failure(&e))? {
        return Err(refused("it would lie in a drive; choose a place outside"));
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut out = options.open(&whole).map_err(|e| {
        if e.kind() == std::io::ErrorKind::AlreadyExists {
            refused("there is a file already; name a new one")
        } else {
            refused(&e.to_string())
        }
    })?;
    out.write_all(text.as_bytes())
        .and_then(|()| out.sync_all())
        .map_err(|e| failure("storage", &format!("--list-to: {e}")))
}

// --------------------------------------------------------------- the steps

/// What became of a step.
enum Sent {
    Done,
    /// The server refused it for what the drive holds now.
    Refused {
        code: Code,
        detail: Option<Value>,
    },
    /// The server was not heard: it may have been done.
    Away(String),
    /// It failed for a reason that says nothing of the files.
    Failed(String),
}

struct Undoing<'a> {
    files: &'a Files,
    source: &'a Source,
}

impl Undoing<'_> {
    /// Whether this device's receipts say that request `id` was refused.
    fn was_refused(&self, descriptor: &str, id: &str) -> Result<bool, FilesError> {
        let scope = keeper_files::client_scope(&self.source.actor, &self.source.client);
        let found = self.source.replica.query(
            "SELECT outcome FROM files_receipts WHERE id = ?",
            &[json!(format!("{descriptor}/{id}/{scope}"))],
        )?;
        Ok(found
            .first()
            .and_then(|row| row.get("outcome"))
            .and_then(Value::as_str)
            .is_some_and(|outcome| outcome != "accepted"))
    }

    fn send(&self, step: &Step) -> Result<Sent, FilesError> {
        let ops: Vec<WireOp> = step
            .items
            .iter()
            .flat_map(|item| item.ops.clone())
            .collect();
        let descriptor = if step.reverse {
            "files.reverse"
        } else {
            "files.change"
        };
        // What it undoes and the revisions it acts on, the same in every run.
        let made_of = json!(ops).to_string();
        let mut attempt = 0_u32;
        let id = loop {
            let id = fixed_id(&[descriptor, &step.event, &made_of, &attempt.to_string()]);
            if !self.was_refused(descriptor, &id)? {
                break id;
            }
            attempt += 1;
        };
        match self.ask(step, &ops, &id)? {
            // The server answers a request that broke down with the same words
            // for ever, and leaves no receipt of it. One more under an id of
            // this moment: had the first been done after all, the revisions
            // would refuse this one.
            Sent::Failed(_) => {
                let now = chrono::Utc::now().timestamp_millis().to_string();
                self.ask(step, &ops, &fixed_id(&[&id, &now]))
            }
            sent => Ok(sent),
        }
    }

    fn ask(&self, step: &Step, ops: &[WireOp], id: &str) -> Result<Sent, FilesError> {
        let mut waits = AGAIN_MS.iter();
        loop {
            let done = if step.reverse {
                self.files.reverse_as(&step.event, id)
            } else {
                self.files.change_as(ops, &undoes(&step.event), id)
            };
            let why = match done {
                Ok(_) => return Ok(Sent::Done),
                Err(FilesError::Refused { code, detail }) => {
                    return Ok(Sent::Refused { code, detail })
                }
                Err(FilesError::Offline(why)) => why,
                Err(FilesError::Unanswered(_)) => "the server did not answer".to_owned(),
                Err(FilesError::Replica(error))
                    if !matches!(
                        error.class(),
                        ErrorClass::Credential | ErrorClass::Revoked | ErrorClass::Unavailable
                    ) =>
                {
                    return Ok(Sent::Failed(error.to_string()))
                }
                Err(error) => return Err(error),
            };
            let Some(wait) = waits.next() else {
                return Ok(Sent::Away(why));
            };
            std::thread::sleep(Duration::from_millis(*wait));
        }
    }
}

/// Why the server left a file as it is, in a person's words.
fn refusal_said(code: Code, detail: Option<&Value>) -> String {
    match code {
        Code::ContentAbsent => gone(detail),
        Code::Conflict => {
            let precondition = detail
                .and_then(|detail| detail.get("precondition"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            match precondition {
                "name" => NAME_TAKEN.to_owned(),
                "dependency" => FOLDER_GONE.to_owned(),
                _ => CHANGED_NOW.to_owned(),
            }
        }
        code => format!("the server does not let you undo it ({})", word(code)),
    }
}

/// What a run did.
#[derive(Default)]
struct Outcome {
    /// Entries that came back.
    done: HashSet<String>,
    left: Vec<Left>,
    /// What is still to be done, by its path, and why the run stopped or went on
    /// without it.
    open: BTreeSet<String>,
    stopped: Option<String>,
}

impl Outcome {
    fn stays(&mut self, item: &Item, why: String) {
        self.left.push(Left {
            path: item.path.clone(),
            why,
        });
    }
}

/// Do the steps, the newest first. A file one step could not bring back is not
/// touched by the steps after it, which rest on that one.
fn undo(undoing: &Undoing<'_>, plan: &Plan, say: &mut dyn FnMut(usize, usize)) -> Outcome {
    let mut outcome = Outcome::default();
    let mut held: HashSet<String> = HashSet::new();
    let mut waiting: Vec<(usize, Step)> = plan.steps.iter().cloned().enumerate().rev().collect();
    let total = plan.steps.len();
    while let Some((at, mut step)) = waiting.pop() {
        // Judged again in this moment: what a step before it left as it is, and
        // what somebody wrote on this device meanwhile.
        let before = step.items.len();
        let mut failed = None;
        step.items.retain(|item| {
            if held.contains(&item.entity) {
                return false;
            }
            match undoing.files.holds_unsent(&item.entity) {
                Ok(false) => true,
                Ok(true) => {
                    held.insert(item.entity.clone());
                    outcome.stays(item, UNSENT.to_owned());
                    false
                }
                Err(error) => {
                    failed = Some(error.to_string());
                    true
                }
            }
        });
        if step.items.len() < before && step.items.len() > 1 {
            for item in step.items.into_iter().rev() {
                waiting.push((
                    at,
                    Step {
                        event: step.event.clone(),
                        seq: step.seq,
                        reverse: false,
                        items: vec![item],
                    },
                ));
            }
            continue;
        }
        if step.items.is_empty() {
            continue;
        }
        step.reverse &= step.items.len() == before;
        let sent = match failed {
            Some(why) => Ok(Sent::Away(why)),
            None => undoing.send(&step),
        };
        match sent {
            Ok(Sent::Done) => {
                for item in &step.items {
                    outcome.done.insert(item.entity.clone());
                }
                if waiting.last().is_none_or(|(next, _)| *next != at) {
                    say(at + 1, total);
                }
            }
            Ok(Sent::Refused {
                code: Code::Conflict | Code::ContentAbsent,
                ..
            }) if step.items.len() > 1 => {
                // One of its files moved on: the others by themselves.
                for item in step.items.into_iter().rev() {
                    waiting.push((
                        at,
                        Step {
                            event: step.event.clone(),
                            seq: step.seq,
                            reverse: false,
                            items: vec![item],
                        },
                    ));
                }
            }
            Ok(Sent::Refused { code, detail }) => {
                for item in &step.items {
                    held.insert(item.entity.clone());
                    outcome.stays(item, refusal_said(code, detail.as_ref()));
                }
            }
            Ok(Sent::Failed(why)) => {
                for item in &step.items {
                    held.insert(item.entity.clone());
                    outcome.open.insert(item.path.clone());
                }
                outcome.stopped = Some(why);
            }
            Ok(Sent::Away(why)) => {
                waiting.push((at, step));
                outcome.stopped = Some(why);
                break;
            }
            Err(error) => {
                waiting.push((at, step));
                outcome.stopped = Some(error.to_string());
                break;
            }
        }
    }
    outcome.open.extend(
        waiting
            .iter()
            .flat_map(|(_, step)| &step.items)
            .filter(|item| !held.contains(&item.entity))
            .map(|item| item.path.clone()),
    );
    outcome
}

fn report(plan: &Plan, outcome: &Outcome) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Back: {}.",
        counted(outcome.done.len(), "file or folder", "files and folders")
    );
    let left = plan.left.len() + outcome.left.len();
    if left > 0 {
        let _ = writeln!(out, "Left alone: {left}.");
        let all: Vec<Left> = outcome.left.iter().chain(&plan.left).cloned().collect();
        left_lines(&mut out, &all);
    }
    if outcome.open.is_empty() {
        let _ = writeln!(out, "Nothing is open.");
    } else {
        let _ = writeln!(
            out,
            "Still open: {}{}.",
            counted(outcome.open.len(), "file or folder", "files and folders"),
            outcome
                .stopped
                .as_ref()
                .map(|why| format!(", for {}", plain_text(why)))
                .unwrap_or_default()
        );
        let open: Vec<&str> = outcome.open.iter().map(String::as_str).collect();
        grouped(&mut out, &open);
        let _ = writeln!(
            out,
            "The same command goes on from here; nothing is done twice."
        );
    }
    out
}

// ---------------------------------------------------------------- the list

/// A device's changes with no long pause between them.
struct Seen {
    device: String,
    actor: String,
    first: (u64, i64),
    last: (u64, i64),
    deleted: usize,
    emptied: usize,
    /// Replaces to look at closer: only for a burst that may be shown.
    replaced: Vec<Op>,
    set_back: usize,
}

impl Seen {
    fn size(&self) -> usize {
        self.deleted + self.emptied + self.set_back
    }
}

/// The bursts of the drive, the newest first.
fn bursts(
    files: &Files,
    rows: &mut Rows<'_>,
    key: &str,
    span: Span,
    at_least: usize,
) -> Result<Vec<Seen>, FilesError> {
    let after = match span {
        Span::Seqs { from, .. } => from.saturating_sub(1),
        Span::Times { from, .. } => before_moment(files, from)?,
    };
    let mut all: Vec<Seen> = Vec::new();
    let mut open: HashMap<(String, String), usize> = HashMap::new();
    let mut singles: HashSet<String> = HashSet::new();
    each_event(files, after, None, &mut |item| {
        let seq = seq_of(&item.event)?;
        let at_ms = item.event.recorded_at_ms;
        let undo = item.event.reverses_event_id.is_some()
            || item
                .event
                .change_set_id
                .as_ref()
                .is_some_and(|set| singles.contains(set));
        singles.insert(undoes(&item.event.id));
        if undo || !span.holds(seq, at_ms) {
            return Ok(());
        }
        let (mut deleted, mut emptied, mut replaced) = (0, 0, Vec::new());
        for op in item.ops.into_iter().filter(is_own) {
            if !rows
                .of(&op.entity_id)?
                .is_some_and(|row| row.drive_key == key)
            {
                continue;
            }
            match plain(&op) {
                Ok(Did::Deleted) => deleted += 1,
                Ok(_) => emptied += 1,
                Err(Kept::Edited) => replaced.push(op),
                Err(_) => {}
            }
        }
        if deleted + emptied + replaced.len() == 0 {
            return Ok(());
        }
        let who = (item.event.client_id, item.event.actor_id);
        let at = match open.get(&who) {
            Some(at) if at_ms - all[*at].last.1 <= PAUSE_MS => *at,
            _ => {
                all.push(Seen {
                    device: who.0.clone(),
                    actor: who.1.clone(),
                    first: (seq, at_ms),
                    last: (seq, at_ms),
                    deleted: 0,
                    emptied: 0,
                    replaced: Vec::new(),
                    set_back: 0,
                });
                open.insert(who, all.len() - 1);
                all.len() - 1
            }
        };
        let seen = &mut all[at];
        seen.last = (seq, at_ms);
        seen.deleted += deleted;
        seen.emptied += emptied;
        seen.replaced.extend(replaced);
        Ok(())
    })?;
    all.retain(|seen| seen.size() + seen.replaced.len() >= at_least);
    for seen in &mut all {
        let mut versions: HashMap<String, Vec<(String, String, String)>> = HashMap::new();
        for op in std::mem::take(&mut seen.replaced) {
            if !versions.contains_key(&op.entity_id) {
                versions.insert(op.entity_id.clone(), given(files, &op.entity_id)?);
            }
            if judged(&op, &versions[&op.entity_id], &seen.device).is_ok() {
                seen.set_back += 1;
            }
        }
    }
    all.retain(|seen| seen.size() >= at_least);
    all.reverse();
    Ok(all)
}

fn bursts_said(drive: &str, span: Span, all: &[(Seen, String)]) -> String {
    let mut out = String::new();
    let looked = match span {
        Span::Times { from, to } => format!("{} to {}", clock(from), clock(to)),
        Span::Seqs { from, to } => format!("events {from} to {to}"),
    };
    let _ = writeln!(
        out,
        "Bursts in drive {}, {looked}, times in {}: {}",
        plain_text(drive),
        zone_name(),
        all.len()
    );
    for (seen, name) in all {
        let _ = writeln!(
            out,
            "\n{} to {}\n  device {} ({})\n  {} deleted, {} emptied, {} set back to an earlier \
             version\n  --device {} --from-seq {} --to-seq {}",
            clock(seen.first.1),
            clock(seen.last.1),
            plain_text(&seen.device),
            plain_text(name),
            seen.deleted,
            seen.emptied,
            seen.set_back,
            plain_text(&seen.device),
            seen.first.0,
            seen.last.0,
        );
    }
    out
}

// ----------------------------------------------------------------- the run

/// How a run ended: its answer under `--json`, its words, its exit code.
struct Ending {
    answer: Value,
    words: String,
    code: u8,
}

pub(crate) fn run(args: &Args, undo: &UndoArgs, printer: &Printer) -> u8 {
    match opened(args, undo, printer) {
        Ok(ending) => {
            printer.answer(&ending.answer, |_| ending.words.trim_end().to_owned());
            ending.code
        }
        Err(refused) => {
            printer.answer(&refused, super::sentence);
            super::exit_code(&refused)
        }
    }
}

/// What must be named, and is; checked before anything is opened.
fn asked(undo: &UndoArgs) -> Result<(Option<String>, Span), Value> {
    let usage = |why: &str| failure("usage", why);
    let span = span_of(undo).map_err(|why| usage(&why))?;
    if undo.list {
        let now = chrono::Utc::now().timestamp_millis();
        return Ok((
            None,
            span.unwrap_or(Span::Times {
                from: now - LIST_DAYS * 24 * 60 * 60 * 1000,
                to: i64::MAX,
            }),
        ));
    }
    let device = undo
        .device
        .clone()
        .filter(|device| !device.is_empty())
        .ok_or_else(|| {
            usage("name the device with --device; --list shows which devices changed the drive")
        })?;
    let span = span.ok_or_else(|| {
        usage("name the span with --from and --to, or --from-seq and --to-seq; --list shows them")
    })?;
    Ok((Some(device), span))
}

fn opened(args: &Args, undo: &UndoArgs, printer: &Printer) -> Result<Ending, Value> {
    let (device, span) = asked(undo)?;
    let token = super::token(args)?;
    let holder = format!("keeper-cli files undo-burst, pid {}", std::process::id());
    let _lock = crate::modes::hold(&args.state, &holder).map_err(|refusal| busy(&refusal))?;
    if let Err(error) = &admit(args, &token)? {
        return Err(failure(&replica_code(error), &error.to_string()));
    }
    let source = open(args, &token, &[])?;
    let ending = with_source(args, undo, printer, &source, device.as_deref(), span);
    source.replica.close();
    source.replica.join();
    ending
}

fn with_source(
    args: &Args,
    undo: &UndoArgs,
    printer: &Printer,
    source: &Source,
    device: Option<&str>,
    span: Span,
) -> Result<Ending, Value> {
    let url = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    // No bytes travel: the server has every content that comes back.
    let files =
        files_over(url, source, None, &layout, &args.state, None)?.with_receipt_wait(RECEIPT_WAIT);
    let wait = if args.opening.wait_given {
        args.opening.wait
    } else {
        WAIT
    };
    arrived(source, &files, &undo.drive, wait)?;
    receipts_here(source, wait)?;
    let failed = |error: FilesError| files_failure(&error);
    let key = drive_key(&args.database, &undo.drive);
    let mut rows = Rows::new(source);
    let Some(device) = device else {
        let all = bursts(&files, &mut rows, &key, span, undo.at_least).map_err(failed)?;
        let all: Vec<(Seen, String)> = all
            .into_iter()
            .map(|seen| {
                let name = files.actor_name(&seen.actor);
                (seen, name)
            })
            .collect();
        return Ok(Ending {
            answer: json!({
                "ok": true,
                "at": files.at(),
                "drive": undo.drive,
                "bursts": all.iter().map(|(seen, name)| json!({
                    "device": seen.device,
                    "actor_id": seen.actor,
                    "actor": name,
                    "from_seq": seen.first.0,
                    "to_seq": seen.last.0,
                    "from_ms": seen.first.1,
                    "to_ms": seen.last.1,
                    "deleted": seen.deleted,
                    "emptied": seen.emptied,
                    "set_back": seen.set_back,
                })).collect::<Vec<_>>(),
            }),
            words: bursts_said(&undo.drive, span, &all),
            code: EXIT_OK,
        });
    };

    let burst = read_burst(&files, &mut rows, &key, device, span).map_err(failed)?;
    caught_up(source, &burst, &key, wait)?;
    let mut rows = Rows::new(source);
    let plan = planned(&files, &mut rows, burst, device, span).map_err(failed)?;
    if let Some(file) = &undo.list_to {
        write_list(&files, file, &whole_list(&undo.drive, &plan))?;
    }
    let mut answer = listed(&plan);
    answer["ok"] = json!(true);
    answer["at"] = json!(files.at());
    answer["drive"] = json!(undo.drive);
    answer["changed"] = json!(false);
    let shown = preview(&undo.drive, &plan);
    let settled = if plan.left.is_empty() {
        EXIT_OK
    } else {
        EXIT_LEFT_ALONE
    };
    if plan.steps.is_empty() {
        return Ok(Ending {
            answer,
            words: format!("{shown}\nThere is nothing to undo. Nothing was changed."),
            code: settled,
        });
    }
    let person =
        !printer.is_json() && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    if !person {
        return Ok(Ending {
            answer,
            words: format!(
                "{shown}\nNothing was changed: there is no terminal to ask at. Run it at one to \
                 undo this."
            ),
            code: EXIT_DEFERRED,
        });
    }
    if !confirmed(&format!("{shown}{}", question(&undo.drive, &plan))) {
        return Ok(Ending {
            answer,
            words: "Nothing was changed.".to_owned(),
            code: EXIT_DEFERRED,
        });
    }
    let undoing = Undoing {
        files: &files,
        source,
    };
    let outcome = self::undo(&undoing, &plan, &mut |done, of| {
        let mut out = std::io::stdout().lock();
        let _ = write!(out, "\r{done} of {of}").and_then(|()| out.flush());
    });
    end_line();
    let code = if !outcome.open.is_empty() {
        EXIT_FAILURE
    } else if outcome.left.is_empty() {
        settled
    } else {
        EXIT_LEFT_ALONE
    };
    Ok(Ending {
        answer,
        words: report(&plan, &outcome),
        code,
    })
}

/// End the line the steps were counted on.
fn end_line() {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out).and_then(|()| out.flush());
}

/// Show `text`, whose end is the question, and read one line: whether it is the
/// whole word `yes`.
fn confirmed(text: &str) -> bool {
    let mut out = std::io::stdout().lock();
    if write!(out, "{text}").and_then(|()| out.flush()).is_err() {
        return false;
    }
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line).is_ok() && line.trim() == "yes"
}

/// Wait until this device's own receipts are here: they say which steps an
/// earlier run was refused.
fn receipts_here(source: &Source, limit: Duration) -> Result<(), Value> {
    let started = Instant::now();
    let scope = keeper_files::client_scope(&source.actor, &source.client);
    loop {
        let granted = source
            .replica
            .granted("files_receipts", keeper_files::CLIENT_VARIABLE)
            .map_err(|e| failure(&replica_code(&e), &e.to_string()))?;
        if granted.contains(&scope) {
            return Ok(());
        }
        if started.elapsed() >= limit {
            return Err(super::not_here_yet());
        }
        source.replica.sync_now();
        std::thread::sleep(super::SETTLE_POLL);
    }
}

#[cfg(test)]
#[path = "undo_burst_tests.rs"]
mod tests;
