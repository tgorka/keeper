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
//!   answers for them.
//! - **Only that person is told names.** Whoever runs it otherwise may be a
//!   program that hands on what it reads, and nobody has judged here which of
//!   these files are marked private. It gets the numbers and the reasons.
//! - **Nothing else goes out.** Preview and steps run on a private state beside
//!   the person's, empty at first and removed at the end (after a kill, by the
//!   next run). So no put, edit or commit that waits on this device is sent by
//!   it, whatever the answer. What waits is only read, and its file left alone.
//! - **A file comes back where the person saw it.** The history is read once
//!   more right before each step: a file that changed, or whose folder was moved
//!   or renamed, since the preview is left alone. What happens in the moment
//!   between that look and the step only the server could refuse, and for a
//!   folder's name it does not: so the end says where each file really is.
//! - **The mark that a text is its person's own** (D-59) comes off before other
//!   bytes go into its file, for one file at a time and right before its own
//!   step, and is looked for once more after. The gap: a mark that somebody sets
//!   in the very moment after that second look stays over the older text, and no
//!   later run guesses at it, as it might take off a rightful one.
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
//! Exit codes: [`EXITS`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{BufRead as _, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, LocalResult, NaiveDateTime, TimeZone, Timelike as _};
use keeper_files::versions::Waiting;
use keeper_files::{Files, FilesError, Layout};
use keeper_files_api::history::{HistoryFilter, HistoryItem, HistoryParams, LIMIT_MAX};
use keeper_files_api::ids::{drive_key, EMPTY_CONTENT_ID};
use keeper_files_api::names::{fold, FileMode};
use keeper_files_api::refusal::{Code, Refusal};
use keeper_files_api::reversal::{Preview, PreviewStatus};
use keeper_files_api::rows::{EntityType, Event, Op, Operation};
use keeper_files_api::wire::WireOp;
use keeper_graph::client::{GraphClient, GraphClientError};
use keeper_graph::protocol::okf::WRITTEN;
use keeper_hq_client::databases;
use keeper_ports::server::ServerUrl;
use keeper_ports::{ErrorClass, ReplicaError, Source};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use super::{admit, arrived, busy, failure, files_failure, files_over, open, replica_code, Args};
use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

/// What the exit code says, for `--help`.
pub(crate) const EXITS: &str = "Exit codes:
  0  everything is back
  5  everything is back but what was left alone, whole or in part; it is named
  1  something is still open; the same command goes on from there
  4  nothing was changed: there was no terminal to ask at, or no `yes`
  2  the command is not right, or the server allows you none of it

Nothing leaves this computer but what you said yes to. The command works on a
state of its own, so files and edits that wait here to be sent are not sent by
it; a file of the burst that has such a change is left alone and named.";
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
/// How many questions the preview asks the server at once.
const AT_ONCE: usize = 4;
/// The folder in the person's state that holds the private ones, and the file by
/// which each of those is known to be one: nothing without it is ever removed.
const PRIVATE: &str = "keeper-undo-burst-private";
const PRIVATE_MARKER: &str = ".made-by-keeper-undo-burst";
const PRIVATE_SAYS: &str = "A state of one run of files undo-burst; the next run removes it.\n";
/// How long the rows are waited for to say where the files are at the end.
const WHERE_WAIT: Duration = Duration::from_secs(20);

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
    /// zone, or with an offset (RFC 3339). To the second; no fractions.
    #[arg(long, conflicts_with_all = ["from_seq", "to_seq"])]
    from: Option<String>,
    /// The span's last moment, written alike; that whole second is in it.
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
        // A fraction would be read otherwise than it is written: a span goes by
        // whole seconds. Nor is a leap second one of those.
        return if at.nanosecond() == 0 && !text.contains('.') {
            Ok(at.timestamp_millis())
        } else {
            Err(format!(
                "{flag}: `{text}` has a part of a second; write it to the second"
            ))
        };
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

/// [`clock`] with the offset and to the millisecond, for the one line that names
/// the span: its bounds as they are used.
fn clock_exact(at_ms: i64) -> String {
    match Local.timestamp_millis_opt(at_ms) {
        LocalResult::Single(at) => at.format("%Y-%m-%d %H:%M:%S%.3f %:z").to_string(),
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

/// What is done now, counted on the error stream: one line that a terminal shows
/// growing, and elsewhere every hundredth.
struct Progress {
    what: &'static str,
    total: usize,
    done: AtomicUsize,
}

impl Progress {
    fn new(what: &'static str, total: usize) -> Self {
        Self {
            what,
            total,
            done: AtomicUsize::new(0),
        }
    }

    fn one_more(&self) {
        let done = self.done.fetch_add(1, Ordering::Relaxed) + 1;
        let mut out = std::io::stderr().lock();
        let last = done == self.total;
        let _ = if out.is_terminal() {
            write!(out, "\r{}{done} of {}", self.what, self.total).and_then(|()| {
                if last {
                    writeln!(out)
                } else {
                    Ok(())
                }
            })
        } else if last || done.is_multiple_of(100) {
            writeln!(out, "{}{done} of {}", self.what, self.total)
        } else {
            Ok(())
        };
        let _ = out.flush();
    }

    /// End the line of a count that stopped before its end.
    fn end(&self) {
        let done = self.done.load(Ordering::Relaxed);
        let mut out = std::io::stderr().lock();
        if done > 0 && done < self.total && out.is_terminal() {
            let _ = writeln!(out);
        }
    }
}

/// Ask again, later each time, while the server is busy or away; `busy` is told.
fn patient<T>(busy: &AtomicBool, ask: &dyn Fn() -> Result<T, FilesError>) -> Result<T, FilesError> {
    let mut waits = AGAIN_MS.iter();
    loop {
        match ask() {
            Err(FilesError::Offline(why)) => {
                busy.store(true, Ordering::Relaxed);
                let Some(wait) = waits.next() else {
                    return Err(FilesError::Offline(why));
                };
                std::thread::sleep(Duration::from_millis(*wait));
            }
            answered => return answered,
        }
    }
}

/// The answer to `ask` for each of `items`, in their order, [`AT_ONCE`] at a
/// time; one at a time from when the server says that it is busy.
fn at_once<I: Sync, T: Send>(
    what: &'static str,
    items: &[I],
    ask: impl Fn(&I) -> Result<T, FilesError> + Sync,
) -> Result<Vec<T>, FilesError> {
    // A round of a step is not counted, only the steps are.
    let progress = (!what.is_empty()).then(|| Progress::new(what, items.len()));
    let (next, busy) = (AtomicUsize::new(0), AtomicBool::new(false));
    let answers: Mutex<BTreeMap<usize, T>> = Mutex::new(BTreeMap::new());
    let failed: Mutex<Option<FilesError>> = Mutex::new(None);
    let lane = |lane: usize| loop {
        if lane > 0 && busy.load(Ordering::Relaxed) || locked(&failed).is_some() {
            return;
        }
        let at = next.fetch_add(1, Ordering::Relaxed);
        let Some(item) = items.get(at) else {
            return;
        };
        match patient(&busy, &|| ask(item)) {
            Ok(answer) => {
                locked(&answers).insert(at, answer);
                if let Some(progress) = &progress {
                    progress.one_more();
                }
            }
            Err(error) => {
                locked(&failed).get_or_insert(error);
            }
        }
    };
    std::thread::scope(|scope| {
        for number in 1..AT_ONCE.min(items.len()) {
            let lane = &lane;
            scope.spawn(move || lane(number));
        }
        lane(0);
    });
    if let Some(progress) = &progress {
        progress.end();
    }
    if let Some(error) = locked(&failed).take() {
        return Err(error);
    }
    let answers = std::mem::take(&mut *locked(&answers));
    Ok(answers.into_values().collect())
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    /// It is the device's, in the span and in this drive.
    own: bool,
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

/// A version of a file: the revision that gave it, its content and the device.
type Version = (String, String, String);

/// The versions entry `entity_id` was given, the oldest first. The same bytes
/// given once more are no version of their own ([`Files::versions`]): the text
/// stays whose it was.
fn given(files: &Files, entity_id: &str) -> Result<Vec<Version>, FilesError> {
    let mut all = Vec::new();
    each_event(files, 0, Some(entity_id), &mut |item| {
        for op in &item.ops {
            let gives = matches!(op.operation, Operation::Create | Operation::Replace);
            if let (true, Some(revision), Some(content)) =
                (gives, &op.after_revision, &op.after_content_id)
            {
                if all
                    .last()
                    .is_some_and(|(_, standing, _): &Version| standing == content)
                {
                    continue;
                }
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
fn judged(op: &Op, versions: &[Version], device: &str) -> Result<Did, Kept> {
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

/// The drive `op` took its entry out of, and when.
fn moved_out(seq: u64, op: &Op) -> Option<(u64, String)> {
    if op.operation != Operation::Move {
        return None;
    }
    let before = op.before_value.as_ref()?.get("drive_key")?.as_str()?;
    Some((seq, before.to_owned()))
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

    /// The folders from `id`'s own up to the drive's root.
    fn above(&mut self, id: &str) -> Result<Vec<String>, FilesError> {
        let mut above = Vec::new();
        let mut at = id.to_owned();
        while let Some(row) = self.of(&at)? {
            if row.parent_id == at || above.len() > keeper_files_api::MAX_DEPTH {
                break;
            }
            above.push(row.parent_id.clone());
            at = row.parent_id;
        }
        Ok(above)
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
    /// The folders it lies in, by which it is known whether one moved.
    above: Vec<String>,
    /// The device made it in the span, too.
    made: bool,
}

impl Item {
    /// Whether the file gets other bytes.
    fn gives_bytes(&self) -> bool {
        self.ops
            .iter()
            .any(|op| matches!(op, WireOp::Replace { .. }))
    }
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
    entity: String,
    path: String,
    why: String,
    /// The server does not allow it, whatever the files hold.
    forbidden: bool,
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
    /// How many files lose the mark that their text is their person's own.
    marks: usize,
    /// The last event that was looked at.
    through: u64,
    /// What was read of the unsent changes of keeper on this computer.
    elsewhere: Option<&'static str>,
    /// That could not be told, which the person was shown before their yes.
    untold: bool,
}

impl Plan {
    /// What comes back: each change's kind and its place, in the steps' order.
    fn coming(&self) -> impl Iterator<Item = (&Step, &Item)> {
        self.steps
            .iter()
            .flat_map(|step| step.items.iter().map(move |item| (step, item)))
    }

    fn entities(&self) -> HashSet<&str> {
        self.coming()
            .map(|(_, item)| item.entity.as_str())
            .collect()
    }

    /// What of the burst stays of files that come back otherwise, and the files
    /// that are left alone whole.
    fn left_in_part(&self) -> (Vec<Left>, Vec<Left>) {
        let coming = self.entities();
        self.left
            .iter()
            .cloned()
            .partition(|left| coming.contains(left.entity.as_str()))
    }

    /// Take every name out of it, for whoever is no person at a terminal.
    fn without_names(&mut self) {
        for item in self.steps.iter_mut().flat_map(|step| &mut step.items) {
            item.path.clear();
        }
        for left in &mut self.left {
            left.path.clear();
            if left.why.starts_with(NAME_TAKEN) {
                left.why = NAME_TAKEN.to_owned();
            }
        }
        self.kept
            .values_mut()
            .flatten()
            .for_each(|path| path.clear());
    }

    /// Whether there is nothing here but what the server does not allow.
    fn forbidden(&self) -> bool {
        self.steps.is_empty() && !self.left.is_empty() && self.left.iter().all(|one| one.forbidden)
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
    /// The versions of the files that were looked at closer.
    versions: HashMap<String, Vec<Version>>,
    /// The revision each entry had at the last of these events that names it.
    latest: HashMap<String, u64>,
    /// The last event that was looked at.
    through: u64,
}

/// In which drive an entry was at each of `changes`, each a sequence number and
/// the drive the change took it out of: where it is `now`, but for the moves
/// after. The answer is of the moment `seq`.
fn drive_at(moves: &[(u64, String)], now: Option<&str>, seq: u64) -> Option<String> {
    moves
        .iter()
        .find(|(moved, _)| *moved >= seq)
        .map(|(_, before)| before.clone())
        .or_else(|| now.map(str::to_owned))
}

fn revision_of(op: &Op) -> Option<u64> {
    op.after_revision.as_ref()?.parse().ok()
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
    let mut latest: HashMap<String, u64> = HashMap::new();
    let through = each_event(files, after, None, &mut |item| {
        let seq = seq_of(&item.event)?;
        let own = item.event.client_id == device && span.holds(seq, item.event.recorded_at_ms);
        let mut ops = item.ops;
        ops.retain(|op| op.entity_type == EntityType::Entry);
        for op in &ops {
            if let Some(revision) = revision_of(op) {
                latest.insert(op.entity_id.clone(), revision);
            }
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

    // Of each entry only what was done to it in this drive counts, and of the
    // events only those that did something here.
    let mut here: HashSet<(u64, String)> = HashSet::new();
    let mut closer: Vec<String> = Vec::new();
    for (entity, changes) in &touched {
        let now = rows.of(entity)?.map(|row| row.drive_key);
        let moves: Vec<(u64, String)> = changes
            .iter()
            .filter_map(|(seq, _, op)| moved_out(*seq, op))
            .collect();
        for (seq, event, op) in changes {
            let own = is_own(op)
                && event.client_id == device
                && span.holds(*seq, event.recorded_at_ms)
                && drive_at(&moves, now.as_deref(), *seq).as_deref() == Some(key);
            if !own {
                continue;
            }
            here.insert((*seq, entity.clone()));
            if plain(op) == Err(Kept::Edited) && !closer.contains(entity) {
                closer.push(entity.clone());
            }
        }
    }
    let here_at: HashSet<u64> = here.iter().map(|(seq, _)| *seq).collect();
    events.retain(|seq, _| here_at.contains(seq));
    let read = at_once("Reading versions: ", &closer, |entity| given(files, entity))?;
    let versions: HashMap<String, Vec<Version>> = closer.into_iter().zip(read).collect();

    let mut kept: BTreeMap<Kept, Vec<String>> = BTreeMap::new();
    let mut piles = HashMap::new();
    for (entity, changes) in touched {
        let mut pile = Pile::default();
        for (seq, event, op) in changes {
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
            let own = is_own(&op) && here.contains(&(seq, entity.clone()));
            let mut did = None;
            if own {
                let what = if undone.is_some() {
                    Err(Kept::Reversal)
                } else {
                    match plain(&op) {
                        Err(Kept::Edited) => {
                            let versions = versions.get(&entity).map(Vec::as_slice);
                            judged(&op, versions.unwrap_or_default(), device)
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
                own,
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
        versions,
        latest,
        through,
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
const UNSENT_ELSEWHERE: &str = "keeper on this computer has a change of it that was not sent yet";
const NO_LONGER_TOLD: &str =
    "whether keeper on this computer has a change of it can no longer be told";
const UNMARKED: &str = "not changed, but no longer marked as a person's own words";
const FOLDER_MOVED: &str = "its folder was renamed or moved meanwhile";
const FOLDER_GONE: &str = "its folder is not there";
const CHANGED_NOW: &str = "it was changed after this list was made";

const NAME_TAKEN: &str = "something newer has its name";

fn name_taken(name: &str) -> String {
    format!("{NAME_TAKEN}: {name}")
}

/// The changes that wait on this computer and are not sent by this command.
struct Unsent<'a> {
    files: &'a Files,
    args: &'a Args,
    /// The commits and graph edits of the person's own state, as text: each
    /// names the entries it writes. The state is held, so nothing is added.
    waiting: Vec<String>,
}

/// What waits, read once for a round of questions about many files.
struct Round<'a> {
    unsent: &'a Unsent<'a>,
    own: Waiting,
    /// Of keeper on this computer, where it has another state: `Err` where that
    /// cannot be told.
    other: Option<Result<Waiting, FilesError>>,
}

impl<'a> Unsent<'a> {
    fn read(files: &'a Files, args: &'a Args) -> Result<Self, FilesError> {
        let mut waiting = Vec::new();
        for (file, sql) in [
            (
                super::replica_path(args),
                "SELECT ops_json FROM _syncular_outbox",
            ),
            (
                keeper_graph::ui::queue_file(&args.state, &args.database),
                "SELECT COALESCE(request_jcs, '') FROM graph_intents",
            ),
        ] {
            waiting.extend(texts(&file, sql).map_err(|error| {
                FilesError::Storage(format!("what waits in {}: {error}", file.display()))
            })?);
        }
        Ok(Self {
            files,
            args,
            waiting,
        })
    }

    fn round(&'a self) -> Result<Round<'a>, FilesError> {
        Ok(Round {
            unsent: self,
            own: self.files.waiting()?,
            other: app_files(self.args).map(|layout| Waiting::read(&layout)),
        })
    }
}

impl Round<'_> {
    /// Why entry `id` is left alone for what waits here; `None` where nothing
    /// does, or where that cannot be told of the other keeper.
    fn of(&self, id: &str) -> Result<Option<&'static str>, FilesError> {
        let files = self.unsent.files;
        let texts = &self.unsent.waiting;
        if files.holds_unsent(id, &self.own)? || texts.iter().any(|text| text.contains(id)) {
            return Ok(Some(UNSENT));
        }
        let (Some(Ok(other)), Some(entry)) = (&self.other, files.entry(id)?) else {
            return Ok(None);
        };
        Ok(other.holds(&entry).then_some(UNSENT_ELSEWHERE))
    }

    /// Whether the other keeper's state is there and cannot be read.
    fn untold(&self) -> bool {
        matches!(&self.other, Some(Err(_)))
    }

    /// What the preview says of the other keeper's changes.
    fn said(&self) -> Option<&'static str> {
        self.other.as_ref()?;
        Some(if self.untold() {
            "Whether keeper on this computer has changes of these files that it has not sent yet \
             cannot be told."
        } else {
            "Of what keeper on this computer has not sent yet, waiting files and drafts were looked \
             at; other changes are not seen here."
        })
    }
}

/// The first column of `sql` over the database `file`, which is only read; none
/// where there is no such file or table.
fn texts(file: &Path, sql: &str) -> Result<Vec<String>, rusqlite::Error> {
    if !file.exists() {
        return Ok(Vec::new());
    }
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let db = rusqlite::Connection::open_with_flags(file, flags)?;
    let mut found = match db.prepare(sql) {
        Ok(found) => found,
        Err(error) if error.to_string().contains("no such table") => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let rows = found.query_map([], |row| row.get(0))?;
    rows.collect()
}

/// Where the app keeps this person's files state of this domain, if it has one
/// on this computer.
fn app_files(args: &Args) -> Option<Layout> {
    let data = crate::state::app_data_dir()?;
    let server = ServerUrl::parse(&args.url).ok()??;
    let at = |of: fn(&Path, &ServerUrl, &str, &str) -> PathBuf| {
        of(&data, &server, &args.database, &args.actor)
    };
    let state = at(databases::files_state);
    // One that cannot be looked at may be there.
    let there = |path: &Path| path.try_exists().unwrap_or(true);
    (there(&state) || there(&at(databases::replica))).then(|| Layout::under(&state))
}

/// Whether file `entity` has the mark that its text is its person's own; `None`
/// where that cannot be told. Where the graph is not this person's to see there
/// is none to take.
fn mark_of(source: &Source, entity: &str) -> Result<Option<bool>, FilesError> {
    let client = GraphClient::new(source.clone());
    let answered = |error: GraphClientError| match error {
        error if error.is_unreached() => Err(FilesError::Offline(error.to_string())),
        GraphClientError::Replica(ReplicaError::Remote {
            message,
            retryable: true,
            ..
        }) => Err(FilesError::Offline(message)),
        GraphClientError::Replica(error)
            if matches!(error.class(), ErrorClass::Forbidden | ErrorClass::Revoked) =>
        {
            Ok(Some(false))
        }
        _ => Ok(None),
    };
    let found = match client.resource_of(entity) {
        Ok(found) => found,
        Err(error) => return answered(error),
    };
    for node in found
        .iter()
        .filter_map(|row| row.get("node_id").and_then(Value::as_str))
    {
        match client.get_node(node, true) {
            Ok(node) => {
                let marked = node.is_some_and(|node| {
                    node.image
                        .get("properties")
                        .and_then(|held| held.get(WRITTEN))
                        .is_some_and(|value| *value != json!(false))
                });
                if marked {
                    return Ok(Some(true));
                }
            }
            Err(error) => return answered(error),
        }
    }
    Ok(Some(false))
}

/// Go through the burst from its newest event to its oldest, as the undoing
/// will, and say of each file whether it comes back.
fn planned(
    unsent: &Unsent<'_>,
    source: &Source,
    rows: &mut Rows<'_>,
    burst: Burst,
    device: &str,
    span: Span,
) -> Result<Plan, FilesError> {
    let files = unsent.files;
    let waits = unsent.round()?;
    let Burst {
        mut piles,
        events,
        kept,
        versions,
        through,
        ..
    } = burst;
    let open: HashSet<String> = piles
        .values()
        .flat_map(|pile| &pile.layers)
        .filter(|layer| layer.did.is_some())
        .map(|layer| layer.event.id.clone())
        .collect();
    let open: Vec<String> = open.into_iter().collect();
    let judgements: HashMap<String, Preview> = open
        .iter()
        .cloned()
        .zip(at_once("Looking at changes: ", &open, |event| {
            files.preview_reversal(event)
        })?)
        .collect();
    let removed = removed_versions(files, &piles, &judgements, versions)?;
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
        let judgement = judgements.get(&event.id);
        let refused = judgement
            .filter(|judgement| judgement.status == PreviewStatus::Rejected)
            .and_then(|judgement| judgement.code);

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
            let mut stays_for = |why: String, forbidden: bool| {
                left.entry(entity.clone()).or_insert(Left {
                    entity: entity.clone(),
                    path: path.clone(),
                    why,
                    forbidden,
                });
            };
            let mut stays = |why: String| stays_for(why, false);
            if top.did.is_none() || top.event.id != event.id {
                // A later change of the burst that stays was named already.
                stays(afterwards(files, top, device));
                continue;
            }
            match refused {
                Some(Code::ContentAbsent) if entities.len() == 1 => {
                    stays(gone(judgement.and_then(|one| one.detail.as_ref())));
                    continue;
                }
                None | Some(Code::ContentAbsent) => {}
                Some(code) => {
                    stays_for(
                        format!("the server does not let you undo it ({})", word(code)),
                        true,
                    );
                    continue;
                }
            }
            if let Some(why) = waits.of(entity)? {
                stays(why.to_owned());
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
            let went = pile.layers[from..]
                .iter()
                .find_map(|layer| removed.get(&(entity.clone(), layer.event.id.clone())));
            if let Some(at_ms) = went {
                stays(format!(
                    "its earlier content was removed, {}",
                    clock(*at_ms)
                ));
                continue;
            }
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
                above: rows.above(entity)?,
                made: pile
                    .layers
                    .iter()
                    .any(|layer| layer.own && layer.op.operation == Operation::Create),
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
            left.insert(
                entity.clone(),
                Left {
                    entity: entity.clone(),
                    path,
                    why,
                    forbidden: false,
                },
            );
        }
    }
    let coming: Vec<String> = steps
        .iter()
        .flat_map(|step: &Step| &step.items)
        .filter(|item| item.gives_bytes())
        .map(|item| item.entity.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let marked: HashSet<String> = at_once("Looking at files: ", &coming, |entity| {
        // The step asks again, and leaves the file alone where it must.
        Ok((mark_of(source, entity)? == Some(true)).then(|| entity.clone()))
    })?
    .into_iter()
    .flatten()
    .collect();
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
        marks: marked.len(),
        through,
        elsewhere: waits.said(),
        untold: waits.untold(),
    })
}

/// The changes whose earlier content was removed, by file and event, and when:
/// asked for each file whose reversals the server cannot judge one by one, as
/// several lie over each other or the event has other files.
fn removed_versions(
    files: &Files,
    piles: &HashMap<String, Pile>,
    judgements: &HashMap<String, Preview>,
    mut versions: HashMap<String, Vec<Version>>,
) -> Result<HashMap<(String, String), i64>, FilesError> {
    let absent = |layer: &Layer| {
        judgements
            .get(&layer.event.id)
            .is_some_and(|judgement| judgement.code == Some(Code::ContentAbsent))
    };
    let asked: Vec<&String> = piles
        .iter()
        .filter(|(_, pile)| {
            let mut did = pile.layers.iter().filter(|layer| layer.did.is_some());
            let replaces = did
                .clone()
                .any(|layer| layer.op.operation == Operation::Replace);
            replaces && (did.clone().count() > 1 || did.any(absent))
        })
        .map(|(entity, _)| entity)
        .collect();
    let unread: Vec<&String> = asked
        .iter()
        .copied()
        .filter(|entity| !versions.contains_key(*entity))
        .collect();
    let read = at_once("Reading versions: ", &unread, |entity| given(files, entity))?;
    versions.extend(unread.into_iter().cloned().zip(read));
    let removed = at_once("Looking at versions: ", &asked, |entity| {
        files.removed_of(entity)
    })?;
    let mut found = HashMap::new();
    for (entity, removed) in asked.into_iter().zip(removed) {
        let versions = &versions[entity];
        for layer in &piles[entity].layers {
            if layer.op.operation != Operation::Replace {
                continue;
            }
            // The version the change replaced is the last one given before it.
            let at = versions
                .iter()
                .position(|(revision, ..)| Some(revision) == layer.op.after_revision.as_ref());
            let went = at
                .and_then(|at| at.checked_sub(1))
                .and_then(|at| removed.get(&versions[at].0));
            if let Some(at_ms) = went {
                found.insert((entity.clone(), layer.event.id.clone()), *at_ms);
            }
        }
    }
    Ok(found)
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

/// Whether the rows of `entities`, and of the folders they are in, are as new as
/// `latest` says.
fn as_new(
    rows: &mut Rows<'_>,
    entities: &mut dyn Iterator<Item = &String>,
    latest: &HashMap<String, u64>,
) -> Result<bool, FilesError> {
    for entity in entities {
        for id in std::iter::once(entity.clone()).chain(rows.above(entity)?) {
            let row = rows
                .of(&id)?
                .and_then(|row| row.revision.parse::<u64>().ok());
            if let (Some(row), Some(latest)) = (row, latest.get(&id)) {
                if row < *latest {
                    return Ok(false);
                }
            }
        }
    }
    Ok(true)
}

/// Wait until this device's rows are as new as the history that was read, so
/// that names and folders are judged as they are.
fn caught_up(source: &Source, burst: &Burst, limit: Duration) -> Result<(), Value> {
    let started = Instant::now();
    loop {
        let mut rows = Rows::new(source);
        let new = as_new(&mut rows, &mut burst.piles.keys(), &burst.latest);
        if new.map_err(|e| files_failure(&e))? {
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
    if paths.iter().all(|path| path.is_empty()) {
        return;
    }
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
fn left_lines(out: &mut String, left: &[Left], again: &str) {
    if left.iter().all(|one| one.path.is_empty()) {
        let mut whys: BTreeMap<&str, usize> = BTreeMap::new();
        for one in left {
            *whys.entry(&one.why).or_default() += 1;
        }
        for (why, count) in whys {
            let _ = writeln!(out, "    {count}: {}", plain_text(why));
        }
        return;
    }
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
            "    Give the newer one another name and run {again}, and the old one comes back \
             beside it."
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

/// The command that goes on: the list it wrote is not written over, so it is
/// not asked for again.
fn again(undo: &UndoArgs) -> &'static str {
    if undo.list_to.is_some() {
        "the same command without --list-to, or with a new file for it"
    } else {
        "the same command again"
    }
}

const IN_PART: &str = "Back only in part, for something of it stays";

/// What a person sees before they are asked.
fn preview(undo: &UndoArgs, plan: &Plan) -> String {
    let (drive, again) = (undo.drive.as_str(), again(undo));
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
    let entities = plan.entities().len();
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
        let mut made: Vec<&str> = of
            .iter()
            .filter(|item| item.made && did == Did::Deleted)
            .map(|item| item.path.as_str())
            .collect();
        if !made.is_empty() {
            made.sort_unstable();
            let _ = writeln!(
                out,
                "  Of these made and deleted in this time: {}",
                made.len()
            );
            grouped(&mut out, &made);
        }
    }
    if plan.marks > 0 {
        let _ = writeln!(
            out,
            "\nThe mark that its text is its person's own is taken off {}, as the text becomes \
             another.",
            counted(plan.marks, "file", "files")
        );
    }
    let (in_part, left) = plan.left_in_part();
    if !in_part.is_empty() {
        let _ = writeln!(out, "\n{IN_PART}: {}.", in_part.len());
        left_lines(&mut out, &in_part, again);
    }
    if !left.is_empty() {
        let _ = writeln!(out, "\nLeft alone: {}.", left.len());
        left_lines(&mut out, &left, again);
    }
    if !plan.kept.is_empty() {
        let _ = writeln!(out, "\nNot undone, for this takes back no such change:");
        for (kept, paths) in &plan.kept {
            let _ = writeln!(out, "  {}: {}", kept.title(), paths.len());
            let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
            grouped(&mut out, &paths);
        }
    }
    if let Some(said) = plan.elsewhere {
        let _ = writeln!(out, "\n{said}");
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

/// `text`, or nothing where the names were taken out.
fn told(text: &str) -> Option<&str> {
    Some(text).filter(|text| !text.is_empty())
}

fn listed(plan: &Plan) -> Value {
    let comes: Vec<Value> = plan
        .coming()
        .map(|(step, item)| {
            json!({
                "path": told(&item.path),
                "entry_id": told(&item.path).map(|_| &item.entity),
                "kind": if item.is_dir { "dir" } else { "file" },
                "was": item.did.iter().map(|did| did.word()).collect::<Vec<_>>(),
                "event_id": step.event,
                "seq": step.seq,
                "made_in_span": item.made,
            })
        })
        .collect();
    let (in_part, left) = plan.left_in_part();
    let in_part: Vec<Value> = in_part.iter().map(left_json).collect();
    let left: Vec<Value> = left.iter().map(left_json).collect();
    let kept: Map<String, Value> = plan
        .kept
        .iter()
        .map(|(kept, paths)| {
            let paths: Vec<_> = paths.iter().map(|path| told(path)).collect();
            (kept.word().to_owned(), json!(paths))
        })
        .collect();
    json!({
        "device": plan.device,
        "events": plan.ends.map(|((first, _), (last, _))| [first, last]),
        "comes_back": comes,
        "steps": plan.steps.len(),
        "left_alone": left,
        "in_part": in_part,
        "marks": plan.marks,
        "other_state": plan.elsewhere,
        "not_undone": kept,
        "taken_back_before": plan.back,
    })
}

fn left_json(left: &Left) -> Value {
    json!({ "path": told(&left.path), "why": left.why })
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
    let (in_part, left) = plan.left_in_part();
    for (title, left) in [(IN_PART, in_part), ("Left alone", left)] {
        let _ = writeln!(out, "\n{title}: {}", left.len());
        for one in &left {
            let _ = writeln!(out, "{}: {}", plain_text(&one.path), plain_text(&one.why));
        }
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

/// Whether the mark is off a file.
enum Mark {
    Off,
    Stays(String),
    Untold,
}

struct Undoing<'a> {
    files: &'a Files,
    source: &'a Source,
    unsent: &'a Unsent<'a>,
}

/// What came after the preview, by anybody else: read once more before each step.
struct Since {
    after: u64,
    /// The events and change sets this command's own steps are known by.
    undone: HashSet<String>,
    changed: HashSet<String>,
    moved: HashSet<String>,
    latest: HashMap<String, u64>,
}

impl Since {
    fn new(plan: &Plan) -> Self {
        let undone = plan
            .steps
            .iter()
            .flat_map(|step| [step.event.clone(), undoes(&step.event)])
            .collect();
        Self {
            after: plan.through,
            undone,
            changed: HashSet::new(),
            moved: HashSet::new(),
            latest: HashMap::new(),
        }
    }

    /// [`Since::look`], again while the server is busy. Nothing is lost by looking
    /// twice at an event.
    fn look_patiently(&mut self, undoing: &Undoing<'_>) -> Result<(), FilesError> {
        let mut waits = AGAIN_MS.iter();
        loop {
            match self.look(undoing) {
                Err(FilesError::Offline(why)) => {
                    let Some(wait) = waits.next() else {
                        return Err(FilesError::Offline(why));
                    };
                    std::thread::sleep(Duration::from_millis(*wait));
                }
                looked => return looked,
            }
        }
    }

    fn look(&mut self, undoing: &Undoing<'_>) -> Result<(), FilesError> {
        let client = &undoing.source.client;
        let through = each_event(undoing.files, self.after, None, &mut |item| {
            let event = &item.event;
            let known = [&event.reverses_event_id, &event.change_set_id]
                .into_iter()
                .flatten()
                .any(|of| self.undone.contains(of));
            let mine = known && event.client_id == *client;
            for op in &item.ops {
                if op.entity_type != EntityType::Entry {
                    continue;
                }
                if let Some(revision) = revision_of(op) {
                    self.latest.insert(op.entity_id.clone(), revision);
                }
                if !mine {
                    self.changed.insert(op.entity_id.clone());
                    if op.operation == Operation::Move {
                        self.moved.insert(op.entity_id.clone());
                    }
                }
            }
            Ok(())
        })?;
        self.after = through;
        Ok(())
    }

    /// Why `item` is left alone for what came meanwhile.
    fn stops(&self, item: &Item) -> Option<&'static str> {
        if self.changed.contains(&item.entity) {
            Some(CHANGED_NOW)
        } else if item.above.iter().any(|id| self.moved.contains(id)) {
            Some(FOLDER_MOVED)
        } else {
            None
        }
    }
}

impl Undoing<'_> {
    /// What the server can be asked that speaks against `step`, which gives
    /// `item` other bytes and is about to take its mark: why, and whether it is
    /// that this person may not.
    fn against(&self, step: &Step, item: &Item) -> Result<Option<(String, bool)>, FilesError> {
        let judged = self.files.preview_reversal(&step.event)?;
        let refused = |code: Code| {
            let forbidden = !matches!(code, Code::Conflict | Code::ContentAbsent);
            (refusal_said(code, judged.detail.as_ref()), forbidden)
        };
        // Of a step that is not the event as it is, the server's judgement of the
        // event says only whether this person may.
        if let Some((why, forbidden)) = judged.code.map(refused) {
            if step.reverse || forbidden {
                return Ok(Some((why, forbidden)));
            }
        }
        let removed = self.files.removed_of(&item.entity)?;
        if removed.is_empty() {
            return Ok(None);
        }
        let versions = given(self.files, &item.entity)?;
        Ok(item.ops.iter().find_map(|op| {
            let WireOp::Replace { content_id, .. } = op else {
                return None;
            };
            let at_ms = versions
                .iter()
                .filter(|(_, content, _)| content == content_id)
                .find_map(|(revision, ..)| removed.get(revision))?;
            let why = format!("its earlier content was removed, {}", clock(*at_ms));
            Some((why, false))
        }))
    }

    /// Take the mark that its text is its person's own off file `entity`.
    fn mark_off(&self, entity: &str) -> Result<Mark, FilesError> {
        let mut waits = AGAIN_MS.iter();
        loop {
            match self.files.take_mark(entity) {
                Ok(true) => return Ok(Mark::Off),
                Ok(false) | Err(FilesError::Offline(_)) => {}
                Err(FilesError::Marked(why)) => return Ok(Mark::Stays(why)),
                Err(error) => return Err(error),
            }
            let Some(wait) = waits.next() else {
                return Ok(Mark::Untold);
            };
            std::thread::sleep(Duration::from_millis(*wait));
        }
    }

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
        self.files.refuse_if_looking(&ops)?;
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
    /// The entries of which something came back, each with where it was shown.
    done: BTreeMap<String, String>,
    left: Vec<Left>,
    /// What is still to be done, by entry, with its path, and why the run
    /// stopped or went on without it.
    open: BTreeMap<String, String>,
    stopped: Option<String>,
    /// Where each entry that came back is now, where that could be read.
    places: BTreeMap<String, String>,
    /// The entries whose mark came off and that were not changed, each with
    /// where it was shown.
    unmarked: BTreeMap<String, String>,
}

impl Outcome {
    fn stays(&mut self, item: &Item, why: String, forbidden: bool) {
        self.left.push(Left {
            entity: item.entity.clone(),
            path: item.path.clone(),
            why,
            forbidden,
        });
    }
}

/// How each file of the burst ended, each once.
struct Ends {
    back: Vec<String>,
    /// Something of it came back, and something stays.
    in_part: Vec<Left>,
    left: Vec<Left>,
    open: Vec<String>,
}

fn ends(plan: &Plan, outcome: &Outcome) -> Ends {
    let mut seen = HashSet::new();
    // What a run met is nearer than what the preview said.
    let (in_part, left) = outcome
        .left
        .iter()
        .chain(&plan.left)
        .filter(|one| !outcome.open.contains_key(&one.entity) && seen.insert(one.entity.clone()))
        .cloned()
        .map(|mut one| {
            // What came back of it is where it is now.
            if let Some(place) = outcome.places.get(&one.entity) {
                one.path.clone_from(place);
            }
            one
        })
        .partition(|one: &Left| outcome.done.contains_key(&one.entity));
    let back = outcome
        .done
        .keys()
        .filter(|entity| !seen.contains(*entity) && !outcome.open.contains_key(*entity))
        .cloned()
        .collect();
    Ends {
        back,
        in_part,
        left,
        open: outcome.open.values().cloned().collect(),
    }
}

/// Each of `items` as a step of its own, for the steps still to do.
fn one_by_one(waiting: &mut Vec<(usize, Step)>, at: usize, step: Step) {
    let Step {
        event, seq, items, ..
    } = step;
    for item in items.into_iter().rev() {
        waiting.push((
            at,
            Step {
                event: event.clone(),
                seq,
                reverse: false,
                items: vec![item],
            },
        ));
    }
}

/// Do the steps, the newest first. A file one step could not bring back is not
/// touched by the steps after it, which rest on that one.
fn undo(undoing: &Undoing<'_>, plan: &Plan) -> Outcome {
    let mut outcome = Outcome::default();
    let mut held: HashSet<String> = HashSet::new();
    let mut waiting: Vec<(usize, Step)> = plan.steps.iter().cloned().enumerate().rev().collect();
    let progress = Progress::new("", plan.steps.len());
    let mut since = Since::new(plan);
    while let Some((at, mut step)) = waiting.pop() {
        let before = step.items.len();
        let judged = judged_again(
            undoing,
            plan,
            &mut since,
            &mut step,
            &mut held,
            &mut outcome,
        );
        match judged {
            Ok(Judged::Go) => {}
            Ok(Judged::Apart(marked)) => {
                // Each file with a mark by itself, after those that have none.
                let (single, rest): (Vec<Item>, Vec<Item>) = step
                    .items
                    .into_iter()
                    .partition(|item| marked.contains(&item.entity));
                let part = |items| Step {
                    event: step.event.clone(),
                    seq: step.seq,
                    reverse: false,
                    items,
                };
                one_by_one(&mut waiting, at, part(single));
                if !rest.is_empty() {
                    waiting.push((at, part(rest)));
                }
                continue;
            }
            Ok(Judged::Stop(why)) => {
                waiting.push((at, step));
                outcome.stopped = Some(why);
                break;
            }
            Err(FilesError::Offline(why)) => {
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
        if step.items.is_empty() {
            continue;
        }
        // Some of the event stays, so what is left of it goes file by file.
        if step.items.len() < before && step.items.len() > 1 {
            one_by_one(&mut waiting, at, step);
            continue;
        }
        match undoing.send(&step) {
            Ok(Sent::Done) => {
                for item in &step.items {
                    outcome.done.insert(item.entity.clone(), item.path.clone());
                    outcome.unmarked.remove(&item.entity);
                    // Somebody may have marked it since it was asked.
                    if item.gives_bytes()
                        && !matches!(undoing.mark_off(&item.entity), Ok(Mark::Off))
                    {
                        outcome.stays(
                            item,
                            "whether it was marked as a person's own words in that very moment \
                             could not be looked at"
                                .to_owned(),
                            false,
                        );
                    }
                }
                if waiting.last().is_none_or(|(next, _)| *next != at) {
                    progress.one_more();
                }
            }
            Ok(Sent::Refused {
                code: Code::Conflict | Code::ContentAbsent,
                ..
            }) if step.items.len() > 1 => {
                // One of its files moved on: the others by themselves.
                one_by_one(&mut waiting, at, step);
            }
            Ok(Sent::Refused { code, detail }) => {
                let forbidden = !matches!(code, Code::Conflict | Code::ContentAbsent);
                for item in &step.items {
                    held.insert(item.entity.clone());
                    let mut why = refusal_said(code, detail.as_ref());
                    if outcome.unmarked.remove(&item.entity).is_some() {
                        why = format!("{UNMARKED}: {why}");
                    }
                    outcome.stays(item, why, forbidden);
                }
            }
            Ok(Sent::Failed(why)) => {
                for item in &step.items {
                    held.insert(item.entity.clone());
                    outcome.open.insert(item.entity.clone(), item.path.clone());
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
    progress.end();
    for item in waiting.iter().flat_map(|(_, step)| &step.items) {
        if !held.contains(&item.entity) {
            outcome.open.insert(item.entity.clone(), item.path.clone());
        }
    }
    if outcome.stopped.is_none() || outcome.open.is_empty() {
        outcome.places = places(undoing, &mut since, &outcome).unwrap_or_default();
    }
    outcome
}

/// What becomes of a step in the moment before it is made.
enum Judged {
    Go,
    /// These of its files have a mark, or may have one: each goes by itself.
    Apart(HashSet<String>),
    /// The server is away, for this reason.
    Stop(String),
}

/// Judge `step` in the moment before it is made: what an earlier step left as it
/// is, what somebody changed since the preview, and what waits on this computer.
/// The items that stay are taken out of it. The mark of a file that is a step by
/// itself comes off now, once nothing that can be asked speaks against the step.
fn judged_again(
    undoing: &Undoing<'_>,
    plan: &Plan,
    since: &mut Since,
    step: &mut Step,
    held: &mut HashSet<String>,
    outcome: &mut Outcome,
) -> Result<Judged, FilesError> {
    let busy = AtomicBool::new(false);
    since.look_patiently(undoing)?;
    let waits = undoing.unsent.round()?;
    let before = step.items.len();
    let mut stay = Vec::new();
    for item in &step.items {
        if held.contains(&item.entity) {
            stay.push(item.entity.clone());
            continue;
        }
        let why = match since.stops(item) {
            Some(why) => Some(why),
            // The person said yes to what could be told then.
            None if waits.untold() && !plan.untold => Some(NO_LONGER_TOLD),
            None => waits.of(&item.entity)?,
        };
        if let Some(why) = why {
            held.insert(item.entity.clone());
            outcome.stays(item, why.to_owned(), false);
            stay.push(item.entity.clone());
        }
    }
    step.items.retain(|item| !stay.contains(&item.entity));
    step.reverse &= step.items.len() == before;
    let step_ops: Vec<WireOp> = step
        .items
        .iter()
        .flat_map(|item| item.ops.iter().cloned())
        .collect();
    undoing.files.refuse_if_looking(&step_ops)?;
    if step.items.len() != before && step.items.len() != 1 {
        return Ok(Judged::Go);
    }

    let given: Vec<&Item> = step
        .items
        .iter()
        .filter(|item| item.gives_bytes())
        .collect();
    let marks = at_once("", &given, |item| mark_of(undoing.source, &item.entity))?;
    let marked: HashSet<String> = given
        .iter()
        .zip(&marks)
        .filter(|(_, mark)| **mark != Some(false))
        .map(|(item, _)| item.entity.clone())
        .collect();
    if marked.is_empty() {
        return Ok(Judged::Go);
    }
    if step.items.len() > 1 {
        return Ok(Judged::Apart(marked));
    }
    let Some(item) = step.items.first() else {
        return Ok(Judged::Go);
    };
    let mut against = patient(&busy, &|| undoing.against(step, item))?;
    if against.is_none() {
        since.look_patiently(undoing)?;
        against = since.stops(item).map(|why| (why.to_owned(), false));
    }
    let why = match against {
        Some(against) => Some(against),
        None => {
            let off = undoing.mark_off(&item.entity)?;
            let gone = match off {
                Mark::Off => marks.first() == Some(&Some(true)),
                // One of several may have gone.
                Mark::Stays(_) | Mark::Untold => {
                    marks.first() == Some(&Some(true))
                        && mark_of(undoing.source, &item.entity).is_ok_and(|m| m == Some(false))
                }
            };
            if gone {
                let (entity, path) = (item.entity.clone(), item.path.clone());
                outcome.unmarked.insert(entity, path);
            }
            match off {
                Mark::Off => None,
                Mark::Stays(why) => Some((why, false)),
                Mark::Untold => {
                    return Ok(Judged::Stop(
                        "the mark that a text is its person's own, which the server did not \
                         answer about"
                            .to_owned(),
                    ))
                }
            }
        }
    };
    if let Some((why, forbidden)) = why {
        held.insert(item.entity.clone());
        outcome.stays(item, why, forbidden);
        step.items.clear();
    }
    Ok(Judged::Go)
}

/// Where the entries that came back are now, read from rows that have every
/// event of the server; an error where they did not come in time.
fn places(
    undoing: &Undoing<'_>,
    since: &mut Since,
    outcome: &Outcome,
) -> Result<BTreeMap<String, String>, FilesError> {
    since.look(undoing)?;
    let started = Instant::now();
    loop {
        let mut rows = Rows::new(undoing.source);
        if as_new(&mut rows, &mut outcome.done.keys(), &since.latest)? {
            return outcome
                .done
                .keys()
                .map(|entity| Ok((entity.clone(), rows.names(entity)?.join("/"))))
                .collect();
        }
        if started.elapsed() >= WHERE_WAIT {
            return Err(FilesError::Offline("the rows did not come".to_owned()));
        }
        undoing.source.replica.sync_now();
        std::thread::sleep(super::SETTLE_POLL);
    }
}

fn report(undo: &UndoArgs, outcome: &Outcome, ends: &Ends) -> String {
    let again = again(undo);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "Back: {}.",
        counted(ends.back.len(), "file or folder", "files and folders")
    );
    let mut elsewhere = Vec::new();
    let mut at: Vec<&str> = Vec::new();
    for entity in &ends.back {
        let shown = outcome.done[entity].as_str();
        let place = outcome.places.get(entity).map_or(shown, String::as_str);
        at.push(place);
        if place != shown {
            elsewhere.push((shown, place));
        }
    }
    at.sort_unstable();
    grouped(&mut out, &at);
    if !elsewhere.is_empty() {
        let _ = writeln!(
            out,
            "Not where the list had it, as a folder was renamed or moved in that very moment: {}.",
            elsewhere.len()
        );
        for (shown, place) in elsewhere.iter().take(LEFT_SHOWN) {
            let _ = writeln!(
                out,
                "    {} is now {}",
                plain_text(shown),
                plain_text(place)
            );
        }
    }
    if outcome.places.is_empty() && !ends.back.is_empty() {
        let _ = writeln!(
            out,
            "These are the places of the list; where they are now could not be read."
        );
    }
    if !ends.in_part.is_empty() {
        let _ = writeln!(out, "{IN_PART}: {}.", ends.in_part.len());
        left_lines(&mut out, &ends.in_part, again);
    }
    if !ends.left.is_empty() {
        let _ = writeln!(out, "Left alone: {}.", ends.left.len());
        left_lines(&mut out, &ends.left, again);
    }
    if !outcome.unmarked.is_empty() {
        let _ = writeln!(out, "{UNMARKED}: {}.", outcome.unmarked.len());
        let paths: Vec<&str> = outcome.unmarked.values().map(String::as_str).collect();
        grouped(&mut out, &paths);
    }
    if ends.open.is_empty() {
        let _ = writeln!(out, "Nothing is open.");
    } else {
        let _ = writeln!(
            out,
            "Still open: {}{}.",
            counted(ends.open.len(), "file or folder", "files and folders"),
            outcome
                .stopped
                .as_ref()
                .map(|why| format!(", for {}", plain_text(why)))
                .unwrap_or_default()
        );
        let mut open: Vec<&str> = ends.open.iter().map(String::as_str).collect();
        open.sort_unstable();
        grouped(&mut out, &open);
        let _ = writeln!(
            out,
            "Run {again}: it goes on from here, and nothing is done twice."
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
    // Where an entry was at an event is known only once every later move of it
    // was read, as for the preview.
    let mut singles: HashSet<String> = HashSet::new();
    let mut moves: HashMap<String, Vec<(u64, String)>> = HashMap::new();
    let mut found: Vec<(u64, i64, (String, String), Op)> = Vec::new();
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
        let who = (item.event.client_id, item.event.actor_id);
        for op in item.ops {
            if let Some(out) = moved_out(seq, &op) {
                moves.entry(op.entity_id.clone()).or_default().push(out);
            }
            let counts = matches!(plain(&op), Ok(_) | Err(Kept::Edited));
            if !undo && counts && is_own(&op) && span.holds(seq, at_ms) {
                found.push((seq, at_ms, who.clone(), op));
            }
        }
        Ok(())
    })?;
    let mut all: Vec<Seen> = Vec::new();
    let mut open: HashMap<(String, String), usize> = HashMap::new();
    for (seq, at_ms, who, op) in found {
        let now = rows.of(&op.entity_id)?.map(|row| row.drive_key);
        let moves = moves.get(&op.entity_id).map(Vec::as_slice);
        if drive_at(moves.unwrap_or_default(), now.as_deref(), seq).as_deref() != Some(key) {
            continue;
        }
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
        match plain(&op) {
            Ok(Did::Deleted) => seen.deleted += 1,
            Ok(_) => seen.emptied += 1,
            Err(_) => seen.replaced.push(op),
        }
    }
    all.retain(|seen| seen.size() + seen.replaced.len() >= at_least);
    let closer: Vec<String> = all
        .iter()
        .flat_map(|seen| &seen.replaced)
        .map(|op| op.entity_id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let read = at_once("Reading versions: ", &closer, |entity| given(files, entity))?;
    let versions: HashMap<String, Vec<Version>> = closer.into_iter().zip(read).collect();
    for seen in &mut all {
        let device = &seen.device;
        seen.set_back = std::mem::take(&mut seen.replaced)
            .iter()
            .filter(|op| judged(op, &versions[&op.entity_id], device).is_ok())
            .count();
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

/// Whether a person sits at a terminal and reads what this says.
fn is_person(printer: &Printer) -> bool {
    !printer.is_json() && std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

fn opened(args: &Args, undo: &UndoArgs, printer: &Printer) -> Result<Ending, Value> {
    let (device, span) = asked(undo)?;
    if undo.list_to.is_some() && !is_person(printer) {
        return Err(failure(
            "usage",
            "--list-to writes the files' names, which only a person at a terminal is told: run it \
             at one, without --json",
        ));
    }
    let token = super::token(args)?;
    let holder = format!("keeper-cli files undo-burst, pid {}", std::process::id());
    let _lock = crate::modes::hold(&args.state, &holder).map_err(|refusal| busy(&refusal))?;
    if let Err(error) = &admit(args, &token)? {
        return Err(failure(&replica_code(error), &error.to_string()));
    }
    let private = private_state(&args.state)?;
    say("Reading the drive from the server.");
    let own = Args {
        state: private.path().to_owned(),
        url: args.url.clone(),
        database: args.database.clone(),
        actor: args.actor.clone(),
        client: args.client.clone(),
        opening: super::Opening::with_file(PathBuf::new(), args.opening.wait),
    };
    let source = open(&own, &token, &[])?;
    let ending = with_source(
        args,
        undo,
        printer,
        &source,
        &token,
        device.as_deref(),
        span,
        &own,
    );
    source.replica.close();
    source.replica.join();
    let place = private.path().to_owned();
    if let Err(error) = private.close() {
        say(&format!(
            "The private state of this run could not be removed: {}: {error}",
            place.display()
        ));
    }
    ending
}

fn say(text: &str) {
    let mut out = std::io::stderr().lock();
    let _ = writeln!(out, "{text}").and_then(|()| out.flush());
}

/// A state of this run's own, in the person's, which this process holds: empty,
/// so nothing waits in it to be sent, and gone when the run ends. One that a
/// killed run left goes now, known by its marker; whatever else lies there is
/// somebody's and stays, and nothing is removed through a link.
fn private_state(state: &Path) -> Result<tempfile::TempDir, Value> {
    let failed = |error: std::io::Error| failure("storage", &format!("a private state: {error}"));
    let all = state.join(PRIVATE);
    match std::fs::create_dir(&all) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => {
            return Err(failed(error))
        }
        _ => {}
    }
    if !std::fs::symlink_metadata(&all).map_err(failed)?.is_dir() {
        return Err(failure(
            "config",
            &format!("{} is no folder; move it away", all.display()),
        ));
    }
    for found in std::fs::read_dir(&all).map_err(failed)? {
        let found = found.map_err(failed)?;
        // `file_type` is of the name itself, never of what a link leads to.
        if !found.file_type().map_err(failed)?.is_dir() || !is_private(&found.path()) {
            continue;
        }
        if let Err(error) = std::fs::remove_dir_all(found.path()) {
            say(&format!(
                "The private state of an earlier run could not be removed: {}: {error}",
                found.path().display()
            ));
        }
    }
    let made = tempfile::Builder::new()
        .prefix("run-")
        .tempdir_in(&all)
        .map_err(failed)?;
    std::fs::write(made.path().join(PRIVATE_MARKER), PRIVATE_SAYS).map_err(failed)?;
    Ok(made)
}

/// Whether the folder `dir` carries the marker this command writes.
fn is_private(dir: &Path) -> bool {
    let marker = dir.join(PRIVATE_MARKER);
    std::fs::symlink_metadata(&marker).is_ok_and(|found| found.is_file())
        && std::fs::read(&marker).is_ok_and(|says| says == PRIVATE_SAYS.as_bytes())
}

#[allow(clippy::too_many_arguments)]
fn with_source(
    args: &Args,
    undo: &UndoArgs,
    printer: &Printer,
    source: &Source,
    token: &str,
    device: Option<&str>,
    span: Span,
    own: &Args,
) -> Result<Ending, Value> {
    let url = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    // No bytes travel: the server has every content that comes back. The puts,
    // drafts and folders are the person's, only read; the marks come off by a
    // graph queue of the private state, so no edit that waits goes along.
    let files =
        files_over(url, source, None, &layout, &own.state, None)?.with_receipt_wait(RECEIPT_WAIT);
    let wait = if args.opening.wait_given {
        args.opening.wait
    } else {
        WAIT
    };
    arrived(source, &files, &undo.drive, wait)?;
    receipts_here(source, wait)?;
    let door = crate::shut::door_over(
        &own.state,
        &args.url,
        std::slice::from_ref(source),
        Some(token),
    );
    let was = crate::shut::whole(&door, &args.url, source, None)
        .map_err(|e| failure(&e.reason, &e.detail))?;
    let files = files.behind(&door);
    let guarded = door.source(&args.url, source);
    let finish = |mut ending: Ending| -> Result<Ending, Value> {
        let now = crate::shut::whole(&door, &args.url, source, Some(&was))
            .map_err(|e| failure(&e.reason, &e.detail))?;
        if !was.is_unbroken(&now) {
            return Err(failure(
                keeper_private::BEHIND,
                keeper_private::BEHIND_SENTENCE,
            ));
        }
        let filtered = door
            .without(&args.url, source, ending.answer)
            .map_err(|error| match error {
                keeper_ports::ReplicaError::Remote { code, message, .. }
                    if code == keeper_private::BEHIND =>
                {
                    failure(&code, &message)
                }
                other => failure("replica", &other.to_string()),
            })?
            .ok_or_else(|| {
                let refused = crate::shut::refused();
                failure(&refused.reason, &refused.detail)
            })?;
        ending.answer = filtered;
        Ok(ending)
    };
    let failed = |error: FilesError| files_failure(&error);
    let key = drive_key(&args.database, &undo.drive);
    let mut rows = Rows::new(&guarded);
    let Some(device) = device else {
        let all = bursts(&files, &mut rows, &key, span, undo.at_least).map_err(failed)?;
        let all: Vec<(Seen, String)> = all
            .into_iter()
            .map(|seen| {
                let name = files.actor_name(&seen.actor);
                (seen, name)
            })
            .collect();
        return finish(Ending {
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
    caught_up(source, &burst, wait)?;
    let mut rows = Rows::new(&guarded);
    let unsent = Unsent::read(&files, args).map_err(failed)?;
    let mut plan = planned(&unsent, &guarded, &mut rows, burst, device, span).map_err(failed)?;
    let now = crate::shut::whole(&door, &args.url, source, Some(&was))
        .map_err(|e| failure(&e.reason, &e.detail))?;
    if !was.is_unbroken(&now) {
        return Err(failure(
            keeper_private::BEHIND,
            keeper_private::BEHIND_SENTENCE,
        ));
    }
    let person = is_person(printer);
    if !person {
        plan.without_names();
    }
    if let Some(file) = &undo.list_to {
        write_list(&files, file, &whole_list(&undo.drive, &plan))?;
    }
    let mut answer = listed(&plan);
    answer["ok"] = json!(true);
    answer["at"] = json!(files.at());
    answer["drive"] = json!(undo.drive);
    answer["changed"] = json!(false);
    let shown = preview(undo, &plan);
    let settled = if plan.left.is_empty() {
        EXIT_OK
    } else if plan.forbidden() {
        EXIT_CONFIG
    } else {
        EXIT_LEFT_ALONE
    };
    if plan.steps.is_empty() {
        return finish(Ending {
            answer,
            words: format!("{shown}\nThere is nothing to undo. Nothing was changed."),
            code: settled,
        });
    }
    if !person {
        return finish(Ending {
            answer,
            words: format!(
                "{shown}\nNothing was changed: there is no terminal to ask at. Run it at one to \
                 see which files these are and to undo this."
            ),
            code: EXIT_DEFERRED,
        });
    }
    if !confirmed(&format!("{shown}{}", question(&undo.drive, &plan))) {
        return finish(Ending {
            answer,
            words: "Nothing was changed.".to_owned(),
            code: EXIT_DEFERRED,
        });
    }
    let undoing = Undoing {
        files: &files,
        source: &guarded,
        unsent: &unsent,
    };
    let outcome = self::undo(&undoing, &plan);
    let ends = ends(&plan, &outcome);
    let stays = ends.in_part.iter().chain(&ends.left);
    let code = if !ends.open.is_empty() {
        EXIT_FAILURE
    } else if ends.in_part.is_empty() && ends.left.is_empty() {
        EXIT_OK
    } else if outcome.done.is_empty() && stays.clone().all(|one| one.forbidden) {
        EXIT_CONFIG
    } else {
        EXIT_LEFT_ALONE
    };
    Ok(Ending {
        answer,
        words: report(undo, &outcome, &ends),
        code,
    })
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
