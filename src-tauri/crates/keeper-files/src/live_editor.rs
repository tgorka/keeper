//! Live collaborative text file engine (CV/AD-12, epic-rooms story 6.6; C6-REQ-14, C6-REQ-15).
//!
//! Owns one open live file's `yrs::Doc` (`OffsetKind::Utf16`, `Y.Text("text")`), per-client
//! `yrs::UndoManager` (tracking ONLY local edits so Undo never reverts another person's text),
//! incremental Yjs delta pushing with 250 ms coalescing (flushed immediately on blur, close, save,
//! undo, and redo), ephemeral Syncular presence on `files_live:{live_key}`, offline recovery when
//! the server closed the row during a disconnect, outside-change reception without conflict copies,
//! and lossless hand-over in both directions with ordinary file editing.
//!
//! **Privacy invariant:** never logs a single character of file text, CRDT bytes, or splice
//! payloads.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_files_api::live_file::{
    live_key_for, live_presence_scope_key, refusal_sentence, LiveCheckpointAnswer, LiveEditAnswer,
    LiveJoinAnswer, LiveJoinStatus, LiveLeaveAnswer, LivePeerVm, LivePresenceDoc, LiveRole,
    LiveTextSplice, LiveUnsavedDraft, DRAFT_NOT_KEPT_LIVE_MESSAGE, EDIT_TOO_LARGE_LIVE_MESSAGE,
    ENTRY_DELETED_LIVE_MESSAGE, FILES_LIVE_LIMITS, LIVE_SCOPE_VARIABLE, LIVE_TABLE,
    LIVE_YJS_HOLDS_NAME, LIVE_YJS_TEXT_NAME, NO_ELIGIBLE_WRITER_MESSAGE, OFFLINE_LIVE_MESSAGE,
    READ_ONLY_LIVE_MESSAGE, RESYNC_CODE, ROLE_LOST_LIVE_MESSAGE, SERVER_CMD_LIVE_CHECKPOINT,
    SERVER_CMD_LIVE_CLOSE, SERVER_CMD_LIVE_OPEN, SERVER_QUERY_LIVE_STATUS,
    TOO_LARGE_FOR_LIVE_MESSAGE, TOO_MANY_OPEN_LIVE_MESSAGE,
};
use keeper_ports::{ErrorClass, LinkState, Replica, ReplicaError, RowOp, Source, WindowBase};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use ulid::Ulid;
use yrs::block::{ClientID, ID};
use yrs::types::Delta;
use yrs::updates::decoder::Decode;
use yrs::{
    Any, Doc, GetString, IdSet, Map as _, Observable as _, OffsetKind, Options, Origin, ReadTxn,
    StateVector, Text, Transact, UndoManager, Update,
};

use crate::live_draft::{ClaimedDrafts, DraftStep, LiveDraft, LiveDrafts, OwnedDraft, SavedDraft};
use crate::page_lines::{bounded, is_page_name, page_ops, with_arrived, without_removed};
use crate::FilesError;

/// Default coalescing interval for rapid local edits before pushing a Yjs delta to Syncular.
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(250);

/// Local transaction origin tracked by [`UndoManager`].
const LOCAL_ORIGIN: &str = "keeper:live:local";
/// Remote/server transaction origin excluded from [`UndoManager`].
const REMOTE_ORIGIN: &str = "keeper:live:remote";
/// Origin of what this device's files bring into the page: sent like a local edit, and no
/// step of the person's Undo.
const FILE_ORIGIN: &str = "keeper:live:file";
/// Origin of what is written down beside the text: no step of the person's Undo either.
const HOLDS_ORIGIN: &str = "keeper:live:holds";

/// How long an edit may be on its way over a standing connection before it is kept as a draft.
const OWED_GRACE: Duration = Duration::from_secs(1);
/// The least time between two drafts of one page, but for the one before the app is left.
const DRAFT_EVERY: Duration = Duration::from_secs(1);
/// How many writers of one page are remembered.
const WRITERS_KEPT: usize = 32;

/// How long `join` / `checkpoint` waits for a freshly opened or checkpointed `files_live` row
/// to replicate into SQLite after a server command returns.
const DEFAULT_SYNC_WAIT: Duration = Duration::from_secs(5);
/// How long a page that is left waits for the server to take its last words.
pub(crate) const LEAVE_WAIT: Duration = Duration::from_secs(2);
/// How long the drive's row may take to say what the server saved.
const FILE_ROW_WAIT: Duration = Duration::from_secs(2);
/// How long the text may take to be what the file holds.
const TEXT_WAIT: Duration = Duration::from_millis(500);

/// Maximum Myers diff distance for line-level 3-way merge (mirrors `server/src/files/live.ts`).
const MAX_MYERS_D: usize = 1024;
/// Maximum hunk size for UTF-16 char-level refinement (mirrors `server/src/files/live.ts`).
const MAX_CHAR_REFINE: usize = 4096;
/// Maximum token count and edit distance for bounded char-level Myers diff on single-line hunks.
const MAX_CHAR_MYERS_LEN: usize = 2048;
const MAX_CHAR_MYERS_D: usize = 256;
/// Default bounded number of historical doc versions retained for `base_version` rebasing before
/// requesting `files_live.resync`.
pub const DEFAULT_VERSION_HISTORY_CAP: usize = 64;

/// Applies sequential UTF-16 `splices` to `base` with full upfront validation (bounds + surrogate
/// boundaries), returning the resulting UTF-8 string or an error without partial side effects.
pub fn apply_splices_to_str(base: &str, splices: &[LiveTextSplice]) -> Result<String, String> {
    if splices.is_empty() {
        return Ok(base.to_owned());
    }
    let mut u16_buf: Vec<u16> = base.encode_utf16().collect();
    // A keystroke is one splice; a comparison of two pages may be thousands.
    if splices.len() > 1 && one_after_the_other(splices) {
        return apply_in_order(&u16_buf, splices);
    }
    for splice in splices {
        if splice.to < splice.from {
            return Err("live edit splice has to < from".to_owned());
        }
        let from = splice.from as usize;
        let to = splice.to as usize;
        if to > u16_buf.len() {
            return Err(format!(
                "live edit range {from}..{to} past text length {}",
                u16_buf.len()
            ));
        }
        // Reject splits inside a UTF-16 surrogate pair.
        if from > 0
            && from < u16_buf.len()
            && is_high_surrogate(u16_buf[from - 1])
            && is_low_surrogate(u16_buf[from])
        {
            return Err("live edit splice splits UTF-16 surrogate pair at start".to_owned());
        }
        if to > 0
            && to < u16_buf.len()
            && is_high_surrogate(u16_buf[to - 1])
            && is_low_surrogate(u16_buf[to])
        {
            return Err("live edit splice splits UTF-16 surrogate pair at end".to_owned());
        }
        let ins: Vec<u16> = splice.insert.encode_utf16().collect();
        u16_buf.splice(from..to, ins);
    }
    String::from_utf16(&u16_buf).map_err(|_| "live edit produced invalid UTF-16".to_owned())
}

/// How one version of the page became the next.
#[derive(Debug, Clone)]
enum Change {
    /// The scripts that made it, one after the other: exactly what was edited.
    Exact(Vec<Vec<TextOp>>),
    /// Another document took its place: two texts are all there is.
    Replaced(String),
}

/// Whether each of the sequential `splices` begins behind what the one before it put in, as those
/// of a script do: then one walk through the text applies them all.
fn one_after_the_other(splices: &[LiveTextSplice]) -> bool {
    let mut behind = 0;
    splices.iter().all(|splice| {
        let after = splice.from >= behind && splice.to >= splice.from;
        let put = u32::try_from(splice.insert.encode_utf16().count()).unwrap_or(u32::MAX);
        behind = splice.from.saturating_add(put);
        after
    })
}

/// [`apply_splices_to_str`] of splices [`one_after_the_other`], with the same refusals.
fn apply_in_order(base: &[u16], splices: &[LiveTextSplice]) -> Result<String, String> {
    let mut out: Vec<u16> = Vec::with_capacity(base.len());
    let mut at = 0;
    for splice in splices {
        let from = at + (splice.from as usize - out.len());
        let to = from + (splice.to - splice.from) as usize;
        if to > base.len() {
            return Err(format!(
                "live edit range {}..{} past text length {}",
                splice.from,
                splice.to,
                out.len() + base.len() - at.min(base.len())
            ));
        }
        out.extend_from_slice(&base[at..from]);
        let torn = |before: Option<&u16>, behind: Option<&u16>| {
            before.is_some_and(|unit| is_high_surrogate(*unit))
                && behind.is_some_and(|unit| is_low_surrogate(*unit))
        };
        if torn(out.last(), base.get(from)) {
            return Err("live edit splice splits UTF-16 surrogate pair at start".to_owned());
        }
        let before_end = if to > from {
            base.get(to - 1)
        } else {
            out.last()
        };
        if torn(before_end, base.get(to)) {
            return Err("live edit splice splits UTF-16 surrogate pair at end".to_owned());
        }
        out.extend(splice.insert.encode_utf16());
        at = to;
    }
    out.extend_from_slice(&base[at..]);
    String::from_utf16(&out).map_err(|_| "live edit produced invalid UTF-16".to_owned())
}

#[derive(Debug, Clone)]
struct VersionStep {
    version: u64,
    change: Change,
}

/// Bounded per-session version history: the exact change that made each version, in the units of
/// the version before it. A version that typing made costs what was typed (O(1) per keystroke on
/// 400 KiB files), one that arrived as a Yjs update what the update changed.
#[derive(Debug, Clone)]
struct VersionHistory {
    cap: usize,
    /// Whether the texts are a page's ([`page_ops`]).
    page: bool,
    anchor_version: u64,
    anchor_text: String,
    steps: VecDeque<VersionStep>,
}

impl VersionHistory {
    fn new(initial_version: u64, initial_text: String, cap: usize, page: bool) -> Self {
        Self {
            cap: cap.max(1),
            page,
            anchor_version: initial_version,
            anchor_text: initial_text,
            steps: VecDeque::new(),
        }
    }

    fn set_cap(&mut self, cap: usize) {
        self.cap = cap.max(1);
        self.trim();
    }

    fn latest_version(&self) -> u64 {
        self.steps
            .back()
            .map_or(self.anchor_version, |step| step.version)
    }

    fn push(&mut self, version: u64, change: Change) {
        if version <= self.latest_version() {
            return;
        }
        self.steps.push_back(VersionStep { version, change });
        self.trim();
    }

    fn trim(&mut self) {
        while self.steps.len() > self.cap {
            if let Some(oldest) = self.steps.pop_front() {
                self.anchor_text = after(std::mem::take(&mut self.anchor_text), &oldest.change);
                self.anchor_version = oldest.version;
            }
        }
    }

    fn contains(&self, version: u64) -> bool {
        version == self.anchor_version || self.steps.iter().any(|step| step.version == version)
    }

    fn text_at(&self, version: u64) -> Option<String> {
        self.contains(version).then(|| {
            self.steps
                .iter()
                .take_while(|step| step.version <= version)
                .fold(self.anchor_text.clone(), |text, step| {
                    after(text, &step.change)
                })
        })
    }

    /// `splices`, written on `version`, as the same edit of the latest version: carried over
    /// every change made since, never found again by comparing texts. What two people wrote at
    /// one place stands side by side, and what one removed takes nothing from what the other
    /// wrote. `None`: that version is no longer kept.
    fn carry(&self, version: u64, splices: &[LiveTextSplice]) -> Option<Vec<LiveTextSplice>> {
        let mut text = self.text_at(version)?;
        let mut ops = ops_of_splices(text.encode_utf16().count(), splices);
        for step in self.steps.iter().filter(|step| step.version > version) {
            match &step.change {
                Change::Exact(scripts) => {
                    for script in scripts {
                        ops = transform(&ops, script, Same::Both);
                    }
                }
                // Another opening's text. What is carried was not in this session yet, so it is in
                // none: the same words there are somebody else's.
                Change::Replaced(next) if self.page => {
                    let mine = apply_splices_to_str(&text, &splices_of_ops(&ops)).ok()?;
                    let merged = merge_as(Same::Both, true, &text, &mine, next);
                    ops = ops_of_splices(next.encode_utf16().count(), &merged);
                }
                Change::Replaced(next) => {
                    ops = transform(&ops, &diff_texts(false, &text, next), Same::Both);
                }
            }
            text = after(text, &step.change);
        }
        Some(splices_of_ops(&ops))
    }
}

/// `text` after `change`.
fn after(text: String, change: &Change) -> String {
    match change {
        Change::Replaced(next) => next.clone(),
        Change::Exact(scripts) => scripts.iter().fold(text, |text, script| {
            apply_splices_to_str(&text, &splices_of_ops(script)).unwrap_or(text)
        }),
    }
}

/// One splice as a script that says nothing of what follows it.
fn script_of_splice(splice: &LiveTextSplice) -> Vec<TextOp> {
    let mut ops = Vec::new();
    push_op(&mut ops, TextOp::Equal(splice.from as usize));
    push_op(&mut ops, TextOp::Delete((splice.to - splice.from) as usize));
    push_op(
        &mut ops,
        TextOp::Insert(splice.insert.encode_utf16().collect()),
    );
    ops
}

/// Sequential `splices` of a text of `len` units as one script over it.
fn ops_of_splices(len: usize, splices: &[LiveTextSplice]) -> Vec<TextOp> {
    /// A run of the old text (from, length), or new text.
    enum Piece {
        Kept(usize, usize),
        New(Vec<u16>),
    }
    if one_after_the_other(splices) {
        let mut ops = Vec::new();
        // Of the old text and of the new one: how far they are told.
        let (mut at, mut told) = (0, 0);
        for splice in splices {
            let (from, to) = (splice.from as usize, splice.to as usize);
            let put: Vec<u16> = splice.insert.encode_utf16().collect();
            push_op(&mut ops, TextOp::Equal(from - told));
            at += from - told + (to - from);
            told = from + put.len();
            push_op(&mut ops, TextOp::Insert(put));
            push_op(&mut ops, TextOp::Delete(to - from));
        }
        push_op(&mut ops, TextOp::Equal(len.saturating_sub(at)));
        return ops;
    }
    let mut pieces = vec![Piece::Kept(0, len)];
    for splice in splices {
        let (from, to) = (splice.from as usize, splice.to as usize);
        let mut next = Vec::with_capacity(pieces.len() + 2);
        let mut written = false;
        let mut at = 0;
        for piece in pieces {
            let size = match &piece {
                Piece::Kept(_, size) => *size,
                Piece::New(units) => units.len(),
            };
            let (start, end) = (at, at + size);
            at = end;
            // Of this piece, what lies before the replaced range and what lies behind it.
            let head = from.clamp(start, end) - start;
            let tail = to.clamp(start, end).max(start + head) - start;
            let (before, behind) = match piece {
                Piece::Kept(old, size) => {
                    (Piece::Kept(old, head), Piece::Kept(old + tail, size - tail))
                }
                Piece::New(mut units) => {
                    let behind = units.split_off(tail);
                    units.truncate(head);
                    (Piece::New(units), Piece::New(behind))
                }
            };
            next.push(before);
            if !written && from <= end {
                written = true;
                next.push(Piece::New(splice.insert.encode_utf16().collect()));
            }
            next.push(behind);
        }
        if !written {
            next.push(Piece::New(splice.insert.encode_utf16().collect()));
        }
        next.retain(|piece| match piece {
            Piece::Kept(_, size) => *size > 0,
            Piece::New(units) => !units.is_empty(),
        });
        pieces = next;
    }
    let mut ops = Vec::new();
    let mut at = 0;
    for piece in pieces {
        match piece {
            Piece::New(units) => push_op(&mut ops, TextOp::Insert(units)),
            Piece::Kept(from, size) => {
                push_op(&mut ops, TextOp::Delete(from - at));
                push_op(&mut ops, TextOp::Equal(size));
                at = from + size;
            }
        }
    }
    push_op(&mut ops, TextOp::Delete(len - at));
    ops
}

/// UTF-8 SHA-256 content id (`sha256:<64 hex>`), matching `files_entries.content_id`.
#[must_use]
pub fn sha256_content_id(text: &str) -> String {
    format!("sha256:{:x}", Sha256::digest(text.as_bytes()))
}

/// Current UTC epoch milliseconds.
#[must_use]
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_millis()).ok())
        .unwrap_or_default()
}

/// Stable string label for a replica [`LinkState`].
#[must_use]
pub fn link_state_word(state: LinkState) -> &'static str {
    match state {
        LinkState::Local => "local",
        LinkState::Connecting => "connecting",
        LinkState::Connected => "connected",
        LinkState::Offline => "offline",
        LinkState::Refused => "refused",
        LinkState::Closed => "closed",
    }
}

// ---------------------------------------------------------------------------
// Minimal UTF-16 text diff + 3-way transform (mirrors server/src/files/live.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TextOp {
    Equal(usize),
    Delete(usize),
    Insert(Vec<u16>),
}

fn is_high_surrogate(u: u16) -> bool {
    (0xd800..=0xdbff).contains(&u)
}

fn is_low_surrogate(u: u16) -> bool {
    (0xdc00..=0xdfff).contains(&u)
}

fn common_prefix_u16(a: &[u16], b: &[u16]) -> usize {
    let limit = a.len().min(b.len());
    let mut i = 0;
    while i < limit && a[i] == b[i] {
        i += 1;
    }
    if i > 0
        && is_high_surrogate(a[i - 1])
        && ((i < a.len() && is_low_surrogate(a[i])) || (i < b.len() && is_low_surrogate(b[i])))
    {
        i -= 1;
    }
    i
}

fn common_suffix_u16(a: &[u16], b: &[u16], prefix: usize) -> usize {
    let max = a.len().min(b.len()).saturating_sub(prefix);
    let mut i = 0;
    while i < max && a[a.len() - 1 - i] == b[b.len() - 1 - i] {
        i += 1;
    }
    if i > 0
        && is_low_surrogate(a[a.len() - i])
        && ((a.len() > i && is_high_surrogate(a[a.len() - i - 1]))
            || (b.len() > i && is_high_surrogate(b[b.len() - i - 1])))
    {
        i -= 1;
    }
    i
}

pub(crate) fn push_op(ops: &mut Vec<TextOp>, op: TextOp) {
    match op {
        TextOp::Insert(mut units) => {
            if units.is_empty() {
                return;
            }
            if let Some(TextOp::Insert(prev)) = ops.last_mut() {
                prev.append(&mut units);
            } else {
                ops.push(TextOp::Insert(units));
            }
        }
        TextOp::Equal(len) => {
            if len == 0 {
                return;
            }
            if let Some(TextOp::Equal(prev)) = ops.last_mut() {
                *prev += len;
            } else {
                ops.push(TextOp::Equal(len));
            }
        }
        TextOp::Delete(len) => {
            if len == 0 {
                return;
            }
            if let Some(TextOp::Delete(prev)) = ops.last_mut() {
                *prev += len;
            } else {
                ops.push(TextOp::Delete(len));
            }
        }
    }
}

fn split_lines_u16(units: &[u16]) -> Vec<&[u16]> {
    if units.is_empty() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let mut start = 0;
    for (i, &u) in units.iter().enumerate() {
        if u == u16::from(b'\n') {
            lines.push(&units[start..=i]);
            start = i + 1;
        }
    }
    if start < units.len() {
        lines.push(&units[start..]);
    }
    lines
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineEdit<'a> {
    Equal(&'a [u16]),
    Delete(&'a [u16]),
    Insert(&'a [u16]),
}

fn myers_diff_lines<'a>(a: &[&'a [u16]], b: &[&'a [u16]]) -> Option<Vec<LineEdit<'a>>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = (n + m).min(MAX_MYERS_D as isize);
    let offset = max;
    let mut v = vec![0isize; (2 * max + 1) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    for d in 0..=max {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let x = if k == -d
                || (k != d && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut x = x;
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n && y >= m {
                let mut edits = Vec::new();
                let mut cx = n;
                let mut cy = m;
                for step in (1..=d).rev() {
                    let prev_v = &trace[step as usize];
                    let ck = cx - cy;
                    let prev_k = if ck == -step
                        || (ck != step
                            && prev_v[(offset + ck - 1) as usize]
                                < prev_v[(offset + ck + 1) as usize])
                    {
                        ck + 1
                    } else {
                        ck - 1
                    };
                    let prev_x = prev_v[(offset + prev_k) as usize];
                    let prev_y = prev_x - prev_k;
                    while cx > prev_x && cy > prev_y {
                        edits.push(LineEdit::Equal(a[(cx - 1) as usize]));
                        cx -= 1;
                        cy -= 1;
                    }
                    if cx == prev_x {
                        edits.push(LineEdit::Insert(b[prev_y as usize]));
                    } else {
                        edits.push(LineEdit::Delete(a[prev_x as usize]));
                    }
                    cx = prev_x;
                    cy = prev_y;
                }
                while cx > 0 && cy > 0 {
                    edits.push(LineEdit::Equal(a[(cx - 1) as usize]));
                    cx -= 1;
                    cy -= 1;
                }
                edits.reverse();
                return Some(edits);
            }
            k += 2;
        }
    }
    None
}

/// Packs UTF-16 code units into surrogate-safe scalar tokens (`u32`):
/// BMP code unit `u` -> `u32::from(u)`; surrogate pair `(hi, lo)` -> `((hi as u32) << 16) | (lo as u32)`.
fn pack_utf16_tokens(units: &[u16]) -> Vec<u32> {
    let mut out = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        if is_high_surrogate(units[i]) && i + 1 < units.len() && is_low_surrogate(units[i + 1]) {
            out.push((u32::from(units[i]) << 16) | u32::from(units[i + 1]));
            i += 2;
        } else {
            out.push(u32::from(units[i]));
            i += 1;
        }
    }
    out
}

fn token_u16_len(tok: u32) -> usize {
    if tok > 0xffff {
        2
    } else {
        1
    }
}

fn push_token_u16(buf: &mut Vec<u16>, tok: u32) {
    if tok > 0xffff {
        buf.push((tok >> 16) as u16);
        buf.push((tok & 0xffff) as u16);
    } else {
        buf.push(tok as u16);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TokenEdit {
    Equal(u32),
    Delete(u32),
    Insert(u32),
}

pub(crate) fn myers_diff_u32(a: &[u32], b: &[u32]) -> Option<Vec<TokenEdit>> {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let max = (n + m).min(MAX_CHAR_MYERS_D as isize);
    let offset = max;
    let mut v = vec![0isize; (2 * max + 1) as usize];
    let mut trace: Vec<Vec<isize>> = Vec::new();

    for d in 0..=max {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let x = if k == -d
                || (k != d && v[(offset + k - 1) as usize] < v[(offset + k + 1) as usize])
            {
                v[(offset + k + 1) as usize]
            } else {
                v[(offset + k - 1) as usize] + 1
            };
            let mut x = x;
            let mut y = x - k;
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(offset + k) as usize] = x;
            if x >= n && y >= m {
                let mut edits = Vec::new();
                let mut cx = n;
                let mut cy = m;
                for step in (1..=d).rev() {
                    let prev_v = &trace[step as usize];
                    let ck = cx - cy;
                    let prev_k = if ck == -step
                        || (ck != step
                            && prev_v[(offset + ck - 1) as usize]
                                < prev_v[(offset + ck + 1) as usize])
                    {
                        ck + 1
                    } else {
                        ck - 1
                    };
                    let prev_x = prev_v[(offset + prev_k) as usize];
                    let prev_y = prev_x - prev_k;
                    while cx > prev_x && cy > prev_y {
                        edits.push(TokenEdit::Equal(a[(cx - 1) as usize]));
                        cx -= 1;
                        cy -= 1;
                    }
                    if cx == prev_x {
                        edits.push(TokenEdit::Insert(b[prev_y as usize]));
                    } else {
                        edits.push(TokenEdit::Delete(a[prev_x as usize]));
                    }
                    cx = prev_x;
                    cy = prev_y;
                }
                while cx > 0 && cy > 0 {
                    edits.push(TokenEdit::Equal(a[(cx - 1) as usize]));
                    cx -= 1;
                    cy -= 1;
                }
                edits.reverse();
                return Some(edits);
            }
            k += 2;
        }
    }
    None
}

/// Refines a single changed UTF-16 hunk (`del_buf` -> `ins_buf`) using bounded char-level Myers
/// diff so multiple disjoint edits on the same line never collapse into one coarse replacement.
fn refine_hunk_u16(ops: &mut Vec<TextOp>, del_buf: &[u16], ins_buf: &[u16]) {
    if del_buf.is_empty() {
        push_op(ops, TextOp::Insert(ins_buf.to_vec()));
        return;
    }
    if ins_buf.is_empty() {
        push_op(ops, TextOp::Delete(del_buf.len()));
        return;
    }
    let p = common_prefix_u16(del_buf, ins_buf);
    let s = common_suffix_u16(del_buf, ins_buf, p);
    let d_mid = &del_buf[p..del_buf.len() - s];
    let i_mid = &ins_buf[p..ins_buf.len() - s];
    push_op(ops, TextOp::Equal(p));
    if d_mid.is_empty() {
        push_op(ops, TextOp::Insert(i_mid.to_vec()));
    } else if i_mid.is_empty() {
        push_op(ops, TextOp::Delete(d_mid.len()));
    } else if d_mid.len() <= MAX_CHAR_MYERS_LEN && i_mid.len() <= MAX_CHAR_MYERS_LEN {
        let a_toks = pack_utf16_tokens(d_mid);
        let b_toks = pack_utf16_tokens(i_mid);
        if let Some(tok_ops) = myers_diff_u32(&a_toks, &b_toks) {
            for op in tok_ops {
                match op {
                    TokenEdit::Equal(t) => push_op(ops, TextOp::Equal(token_u16_len(t))),
                    TokenEdit::Delete(t) => push_op(ops, TextOp::Delete(token_u16_len(t))),
                    TokenEdit::Insert(t) => {
                        let mut u = Vec::with_capacity(2);
                        push_token_u16(&mut u, t);
                        push_op(ops, TextOp::Insert(u));
                    }
                }
            }
        } else {
            push_op(ops, TextOp::Delete(d_mid.len()));
            push_op(ops, TextOp::Insert(i_mid.to_vec()));
        }
    } else {
        push_op(ops, TextOp::Delete(d_mid.len()));
        push_op(ops, TextOp::Insert(i_mid.to_vec()));
    }
    push_op(ops, TextOp::Equal(s));
}

/// How much two lists have in common at their beginning and, behind that, at their end.
pub(crate) fn common_affix<T: PartialEq>(a: &[T], b: &[T]) -> (usize, usize) {
    let head = a.iter().zip(b).take_while(|(a, b)| a == b).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (head, tail)
}

/// The script from `a` to `b` where two texts are all there is.
pub(crate) fn diff_texts(page: bool, a: &str, b: &str) -> Vec<TextOp> {
    if page {
        return page_ops(a, b);
    }
    let (a, b): (Vec<u16>, Vec<u16>) = (a.encode_utf16().collect(), b.encode_utf16().collect());
    diff_u16(&a, &b)
}

fn diff_u16(a: &[u16], b: &[u16]) -> Vec<TextOp> {
    if a == b {
        return if a.is_empty() {
            Vec::new()
        } else {
            vec![TextOp::Equal(a.len())]
        };
    }
    let prefix = common_prefix_u16(a, b);
    let suffix = common_suffix_u16(a, b, prefix);
    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let mut ops = Vec::new();
    push_op(&mut ops, TextOp::Equal(prefix));
    if a_mid.is_empty() {
        push_op(&mut ops, TextOp::Insert(b_mid.to_vec()));
    } else if b_mid.is_empty() {
        push_op(&mut ops, TextOp::Delete(a_mid.len()));
    } else {
        let a_lines = split_lines_u16(a_mid);
        let b_lines = split_lines_u16(b_mid);
        let line_diff = if a_lines.len() > 1 || b_lines.len() > 1 {
            myers_diff_lines(&a_lines, &b_lines)
        } else {
            None
        };
        match line_diff {
            None => {
                refine_hunk_u16(&mut ops, a_mid, b_mid);
            }
            Some(line_ops) => {
                let mut i = 0;
                while i < line_ops.len() {
                    if let LineEdit::Equal(line) = line_ops[i] {
                        push_op(&mut ops, TextOp::Equal(line.len()));
                        i += 1;
                        continue;
                    }
                    let mut del_buf = Vec::new();
                    let mut ins_buf = Vec::new();
                    while i < line_ops.len() {
                        match line_ops[i] {
                            LineEdit::Equal(_) => break,
                            LineEdit::Delete(line) => del_buf.extend_from_slice(line),
                            LineEdit::Insert(line) => ins_buf.extend_from_slice(line),
                        }
                        i += 1;
                    }
                    if !del_buf.is_empty()
                        && !ins_buf.is_empty()
                        && del_buf.len() <= MAX_CHAR_REFINE
                        && ins_buf.len() <= MAX_CHAR_REFINE
                    {
                        refine_hunk_u16(&mut ops, &del_buf, &ins_buf);
                    } else {
                        push_op(&mut ops, TextOp::Delete(del_buf.len()));
                        push_op(&mut ops, TextOp::Insert(ins_buf));
                    }
                }
            }
        }
    }
    push_op(&mut ops, TextOp::Equal(suffix));
    ops
}

/// What two equal insertions at one place are.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Same {
    /// One change that came by two ways: all that two texts can say.
    Once,
    /// The same, and one of them may be the other before it was finished: some of it arrived, and
    /// the rest did not.
    Grown,
    /// Two people's, each of them exactly known.
    Both,
}

/// Whether an insertion is long enough, or a whole line, for nobody else to have begun theirs with
/// it by chance. A letter that stands twice is mended; one that is gone is not.
fn is_telling(units: &[u16]) -> bool {
    units.len() >= 8 || (units.len() > 1 && units.last() == Some(&u16::from(b'\n')))
}

/// `ops` over `text` with each insertion as far back as it says the same there: "\nword" before a
/// line's end and "word\n" behind it are one insertion, and two scripts meet only at one place.
fn slid(text: &str, ops: Vec<TextOp>) -> Vec<TextOp> {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut result = Vec::new();
    let mut pos = 0usize;
    let mut slid_over = 0usize;
    let mut ops = ops.into_iter().peekable();
    while let Some(op) = ops.next() {
        match op {
            TextOp::Equal(n) => {
                let rest = n - std::mem::take(&mut slid_over);
                pos += rest;
                push_op(&mut result, TextOp::Equal(rest));
            }
            TextOp::Delete(n) => {
                pos += n;
                push_op(&mut result, TextOp::Delete(n));
            }
            TextOp::Insert(mut insert) => {
                let room = match ops.peek() {
                    Some(TextOp::Equal(n)) => *n,
                    _ => 0,
                };
                let after_delete = matches!(result.last(), Some(TextOp::Delete(_)));
                let ahead = units.get(pos..pos + room).unwrap_or_default();
                let by = if after_delete || insert.is_empty() {
                    0
                } else {
                    ahead
                        .iter()
                        .zip(insert.iter().cycle())
                        .take_while(|(there, mine)| there == mine)
                        .count()
                };
                push_op(&mut result, TextOp::Equal(by));
                pos += by;
                slid_over = by;
                if !insert.is_empty() {
                    let turn = by % insert.len();
                    insert.rotate_left(turn);
                }
                push_op(&mut result, TextOp::Insert(insert));
            }
        }
    }
    result
}

/// Transforms `local_ops` against `other_ops`, both scripts over one text, into the same change of
/// the text `other_ops` makes: both sides' edits stand, and where both insert, both insertions. A
/// script that ends early leaves the rest as it is.
fn transform(local_ops: &[TextOp], other_ops: &[TextOp], same: Same) -> Vec<TextOp> {
    let op_len = |op: Option<&TextOp>| -> usize {
        match op {
            None => 0,
            Some(TextOp::Equal(n) | TextOp::Delete(n)) => *n,
            Some(TextOp::Insert(u)) => u.len(),
        }
    };
    let mut result = Vec::new();
    let (mut li, mut oi) = (0usize, 0usize);
    let mut lrem = op_len(local_ops.first());
    let mut orem = op_len(other_ops.first());
    loop {
        match (local_ops.get(li), other_ops.get(oi)) {
            (Some(TextOp::Insert(mine)), Some(TextOp::Insert(theirs))) => {
                let (short, long) = if mine.len() < theirs.len() {
                    (mine, theirs)
                } else {
                    (theirs, mine)
                };
                if same == Same::Grown && is_telling(short) && long.starts_with(short) {
                    push_op(&mut result, TextOp::Equal(theirs.len()));
                    push_op(
                        &mut result,
                        TextOp::Insert(mine[short.len().min(mine.len())..].to_vec()),
                    );
                } else {
                    push_op(&mut result, TextOp::Equal(theirs.len()));
                    if same == Same::Both || mine != theirs {
                        push_op(&mut result, TextOp::Insert(mine.clone()));
                    }
                }
                (li, oi) = (li + 1, oi + 1);
                lrem = op_len(local_ops.get(li));
                orem = op_len(other_ops.get(oi));
            }
            (_, Some(TextOp::Insert(theirs))) => {
                push_op(&mut result, TextOp::Equal(theirs.len()));
                oi += 1;
                orem = op_len(other_ops.get(oi));
            }
            (Some(TextOp::Insert(mine)), _) => {
                push_op(&mut result, TextOp::Insert(mine.clone()));
                li += 1;
                lrem = op_len(local_ops.get(li));
            }
            // Nothing more of mine: the rest is theirs as it is.
            (None, _) => break,
            (Some(mine), theirs) => {
                let step = match theirs {
                    Some(_) => lrem.min(orem),
                    None => lrem,
                };
                match (mine, theirs) {
                    // They took these units out already.
                    (_, Some(TextOp::Delete(_))) => {}
                    (TextOp::Delete(_), _) => push_op(&mut result, TextOp::Delete(step)),
                    _ => push_op(&mut result, TextOp::Equal(step)),
                }
                lrem -= step;
                if lrem == 0 {
                    li += 1;
                    lrem = op_len(local_ops.get(li));
                }
                if theirs.is_some() {
                    orem -= step;
                    if orem == 0 {
                        oi += 1;
                        orem = op_len(other_ops.get(oi));
                    }
                }
            }
        }
    }
    result
}

/// Computes UTF-16 splices that merge `(ancestor -> local)` onto `current`, where the three texts
/// are all there is.
#[must_use]
pub fn compute_three_way_splices(
    ancestor: &str,
    local: &str,
    current: &str,
) -> Vec<LiveTextSplice> {
    merge_texts(false, ancestor, local, current)
}

/// [`compute_three_way_splices`]; a `page`'s texts are compared line by line ([`page_ops`]).
fn merge_texts(page: bool, ancestor: &str, local: &str, current: &str) -> Vec<LiveTextSplice> {
    let same = if page { Same::Once } else { Same::Grown };
    merge_as(same, page, ancestor, local, current)
}

fn merge_as(
    same: Same,
    page: bool,
    ancestor: &str,
    local: &str,
    current: &str,
) -> Vec<LiveTextSplice> {
    // Two texts that are the same may still be two people's words.
    if ancestor == local || (local == current && same != Same::Both) {
        return Vec::new();
    }
    let common;
    let ancestor = if page {
        common = with_arrived(ancestor, local, current);
        &common
    } else {
        ancestor
    };
    let script = |to: &str| {
        let ops = diff_texts(page, ancestor, to);
        if page {
            ops
        } else {
            slid(ancestor, ops)
        }
    };
    let mut ops = script(local);
    if current != ancestor {
        let current_ops = script(current);
        ops = transform(&ops, &current_ops, same);
        if page {
            let merged = apply_splices_to_str(current, &splices_of_ops(&ops)).unwrap_or_default();
            if let Some(merged) = without_removed(ancestor, local, current, &merged) {
                ops = page_ops(current, &merged);
            }
        }
    }
    if page {
        ops = bounded(current, ops);
    }
    splices_of_ops(&ops)
}

/// A script as sequential splices.
pub(crate) fn splices_of_ops(ops: &[TextOp]) -> Vec<LiveTextSplice> {
    let mut splices = Vec::new();
    let mut pos = 0u32;
    let mut i = 0usize;
    while i < ops.len() {
        match &ops[i] {
            TextOp::Equal(n) => {
                pos = pos.saturating_add(*n as u32);
                i += 1;
            }
            TextOp::Delete(n) => {
                let del_len = *n as u32;
                let mut insert = String::new();
                if let Some(TextOp::Insert(units)) = ops.get(i + 1) {
                    insert = String::from_utf16_lossy(units);
                    i += 2;
                } else {
                    i += 1;
                }
                let ins_len = insert.encode_utf16().count() as u32;
                splices.push(LiveTextSplice {
                    from: pos,
                    to: pos.saturating_add(del_len),
                    insert,
                });
                pos = pos.saturating_add(ins_len);
            }
            TextOp::Insert(units) => {
                let insert = String::from_utf16_lossy(units);
                let ins_len = insert.encode_utf16().count() as u32;
                splices.push(LiveTextSplice {
                    from: pos,
                    to: pos,
                    insert,
                });
                pos = pos.saturating_add(ins_len);
                i += 1;
            }
        }
    }
    splices
}

// ---------------------------------------------------------------------------
// LiveCrdtDoc: Yjs Doc + per-client UndoManager
// ---------------------------------------------------------------------------

/// One live file's Yjs document and per-client undo stack (`OffsetKind::Utf16`).
pub struct LiveCrdtDoc {
    doc: Doc,
    undo: UndoManager,
    /// What was changed by anything but a local edit since it was last asked: one script a
    /// transaction, as Yjs itself tells it.
    changes: Arc<Mutex<Vec<Vec<TextOp>>>>,
}

impl LiveCrdtDoc {
    /// Creates an empty UTF-16 `Y.Doc` with an `UndoManager` tracking only [`LOCAL_ORIGIN`].
    #[must_use]
    pub fn new() -> Self {
        let doc = Doc::with_options(Options {
            offset_kind: OffsetKind::Utf16,
            ..Options::default()
        });
        let ytext = doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
        let mut undo_opts = yrs::undo::Options::default();
        undo_opts.tracked_origins.insert(Origin::from(LOCAL_ORIGIN));
        let mut undo = UndoManager::with_options(undo_opts);
        undo.expand_scope(&doc, &ytext);
        let changes: Arc<Mutex<Vec<Vec<TextOp>>>> = Arc::default();
        ytext.observe("keeper:live:changes", {
            let changes = Arc::clone(&changes);
            move |txn, event| {
                // Whoever makes a local edit has its splices; its script is not looked up in
                // the whole document at every keystroke.
                if txn.origin() == Some(&Origin::from(LOCAL_ORIGIN)) {
                    return;
                }
                let mut script = Vec::new();
                for delta in event.delta(txn) {
                    push_op(
                        &mut script,
                        match delta {
                            Delta::Retain(len, _) => TextOp::Equal(*len as usize),
                            Delta::Deleted(len) => TextOp::Delete(*len as usize),
                            Delta::Inserted(text, _) => {
                                TextOp::Insert(text.clone().to_string(txn).encode_utf16().collect())
                            }
                        },
                    );
                }
                changes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(script);
            }
        });
        Self { doc, undo, changes }
    }

    /// The scripts of what changed since this was last asked, but for local edits.
    fn take_changes(&mut self) -> Vec<Vec<TextOp>> {
        std::mem::take(&mut *self.changes.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Loads a [`LiveCrdtDoc`] from stored server Yjs-v1 bytes.
    pub fn from_crdt_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut live = Self::new();
        if !bytes.is_empty() {
            live.apply_remote_update(bytes)?;
        }
        live.undo.clear_all();
        live.take_changes();
        Ok(live)
    }

    /// Seeds a fresh [`LiveCrdtDoc`] with `text` under [`REMOTE_ORIGIN`] (not undoable).
    #[must_use]
    pub fn from_seed_text(text: &str) -> Self {
        let mut live = Self::new();
        if !text.is_empty() {
            let ytext = live.doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
            let mut txn = live.doc.transact_mut_with(REMOTE_ORIGIN);
            ytext.insert(&mut txn, 0, text);
        }
        live.undo.clear_all();
        live.take_changes();
        live
    }

    /// Materializes `Y.Text("text")` as a UTF-8 `String`.
    #[must_use]
    pub fn text(&self) -> String {
        let ytext = self.doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
        ytext.get_string(&self.doc.transact())
    }

    /// Which acts of its own a page put into the text, for each of its windows the last one
    /// ([`keeper_files_api::live_file::LiveEditInput::holds`]).
    #[must_use]
    pub fn holds(&self) -> BTreeMap<String, u64> {
        let mut held = BTreeMap::new();
        for (key, last) in self.holds_by_device() {
            let window = key
                .split_once('/')
                .map_or(key.as_str(), |(_, window)| window);
            let most: &mut u64 = held.entry(window.to_owned()).or_default();
            *most = (*most).max(last);
        }
        held
    }

    /// Those that `client` wrote down.
    fn holds_of(&self, client: &str) -> BTreeMap<String, u64> {
        self.holds_by_device()
            .into_iter()
            .filter_map(|(key, last)| {
                let window = key.strip_prefix(client)?.strip_prefix('/')?;
                Some((window.to_owned(), last))
            })
            .collect()
    }

    fn holds_by_device(&self) -> Vec<(String, u64)> {
        let map = self.doc.get_or_insert_map(LIVE_YJS_HOLDS_NAME);
        let txn = self.doc.transact();
        let held = map
            .iter(&txn)
            .filter_map(|(key, value)| match value {
                yrs::Out::Any(Any::Number(last)) => {
                    let last = last.as_i64().and_then(|last| u64::try_from(last).ok())?;
                    Some((key.to_owned(), last))
                }
                _ => None,
            })
            .collect();
        held
    }

    /// Write down that the text holds these. A device writes under its own name only: of two that
    /// wrote one entry, the lower number could win.
    fn note_holds(&mut self, client: &str, holds: &BTreeMap<String, u64>) {
        let held = self.holds_of(client);
        let map = self.doc.get_or_insert_map(LIVE_YJS_HOLDS_NAME);
        let mut txn = self.doc.transact_mut_with(HOLDS_ORIGIN);
        for (window, last) in holds {
            if *last == 0 {
                if held.contains_key(window) {
                    map.remove(&mut txn, &format!("{client}/{window}"));
                }
            } else if held.get(window).is_none_or(|before| before < last) {
                let Ok(last) = Any::try_from(*last) else {
                    continue;
                };
                map.insert(&mut txn, format!("{client}/{window}"), last);
            }
        }
    }

    /// Current state vector of the Yjs document.
    #[must_use]
    pub fn state_vector(&self) -> StateVector {
        self.doc.transact().state_vector()
    }

    /// Encodes ONLY the incremental Yjs-v1 delta since `since`: what is in the document. What the
    /// server's row has of another opening lies there with no place in it, and is not sent on.
    #[must_use]
    pub fn encode_delta_since(&self, since: &StateVector) -> Vec<u8> {
        self.doc.transact().encode_diff_v1(since)
    }

    /// This document with `edits` in it. `None`: they are not of this document, or cannot be read.
    fn with(&self, edits: &[OnItsWay]) -> Option<(Self, Vec<Sent>)> {
        let clean =
            Self::from_crdt_bytes(&self.encode_delta_since(&StateVector::default())).ok()?;
        let (all, sent) = clean.under(edits)?;
        (!all.misses_some()).then_some((all, sent))
    }

    /// [`Self::with`], also where an edit leans on what is not here: its letters are missing from
    /// the texts then.
    fn under(&self, edits: &[OnItsWay]) -> Option<(Self, Vec<Sent>)> {
        let mut all = Self::from_crdt_bytes(&self.encode_full_state()).ok()?;
        let mut sent = Vec::new();
        for edit in edits {
            let before = all.state_vector();
            all.apply_remote_update(&edit.update).ok()?;
            let after = all.state_vector();
            let (client, clock) = edit.last.unwrap_or_else(|| {
                after
                    .iter()
                    .find(|(client, clock)| before.get(client) < **clock)
                    .map_or((0, 0), |(client, clock)| (client.get(), *clock))
            });
            sent.push(Sent {
                commit: edit.known_commit(),
                client,
                clock,
                text: all.text(),
            });
        }
        all.undo.clear_all();
        all.take_changes();
        Some((all, sent))
    }

    /// Whether it was given edits that lean on what it does not have: another document's.
    fn misses_some(&self) -> bool {
        self.doc.transact().has_missing_updates()
    }

    /// The letters that have their place in this document.
    fn letters(&self) -> Option<Letters> {
        // Not the full state: what lies here without a place is no letter of this document.
        let has = self.doc.transact().encode_diff_v1(&StateVector::default());
        Letters::of(&has)
    }

    /// Encodes the full Yjs-v1 state (used for measuring full-state vs delta push).
    #[must_use]
    pub fn encode_full_state(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    /// Applies one or more sequential UTF-16 splices under [`LOCAL_ORIGIN`], validating ALL
    /// splices upfront BEFORE mutating `Y.Text` so a later invalid splice never leaves earlier
    /// splices partially applied (review Finding 2).
    /// Returns `true` when at least one character changed.
    pub fn apply_local_splices(&mut self, splices: &[LiveTextSplice]) -> Result<bool, String> {
        self.apply_splices(splices, LOCAL_ORIGIN)
    }

    fn apply_splices(
        &mut self,
        splices: &[LiveTextSplice],
        origin: &'static str,
    ) -> Result<bool, String> {
        if splices.is_empty() {
            return Ok(false);
        }
        let ytext = self.doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
        // Phase 1: atomic upfront validation (bounds + surrogate-pair boundaries) BEFORE acquiring
        // a write transaction, so a failing splice never leaves earlier splices partially applied.
        {
            let txn = self.doc.transact();
            let current = ytext.get_string(&txn);
            let _ = apply_splices_to_str(&current, splices)?;
        }
        // Phase 2: apply every splice in one transaction (all bounds already verified).
        let mut changed = false;
        {
            let mut txn = self.doc.transact_mut_with(origin);
            for splice in splices {
                let del_len = splice.to - splice.from;
                if del_len > 0 {
                    ytext.remove_range(&mut txn, splice.from, del_len);
                    changed = true;
                }
                if !splice.insert.is_empty() {
                    ytext.insert(&mut txn, splice.from, &splice.insert);
                    changed = true;
                }
            }
        }
        Ok(changed)
    }

    /// Ends the current undo capture batch so subsequent edits form a distinct undo step.
    pub fn stop_undo_capture(&mut self) {
        self.undo.reset();
    }

    /// Applies a remote or server-merged Yjs-v1 update under [`REMOTE_ORIGIN`] (never captured
    /// by this client's [`UndoManager`]). Returns `true` iff the materialized text changed.
    pub fn apply_remote_update(&mut self, bytes: &[u8]) -> Result<bool, String> {
        if bytes.is_empty() {
            return Ok(false);
        }
        let before = self.text();
        let update =
            Update::decode_v1(bytes).map_err(|_| "malformed Yjs update bytes".to_owned())?;
        self.doc
            .transact_mut_with(REMOTE_ORIGIN)
            .apply_update(update)
            .map_err(|_| "failed to apply Yjs update".to_owned())?;
        let after = self.text();
        Ok(after != before)
    }

    /// Undoes ONLY this client's own latest edit batch.
    pub fn undo(&mut self) -> bool {
        self.undo.undo_blocking()
    }

    /// Redoes ONLY this client's own undone edit batch.
    pub fn redo(&mut self) -> bool {
        self.undo.redo_blocking()
    }

    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.undo.can_undo()
    }

    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.undo.can_redo()
    }
}

impl Default for LiveCrdtDoc {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Replicated row helpers
// ---------------------------------------------------------------------------

struct LiveRow {
    base_revision: String,
    base_content_id: String,
    /// The document as the server sent it.
    crdt: Vec<u8>,
    /// The edits made here that have not come back with it, oldest first.
    waiting: Vec<OnItsWay>,
    opened_by_actor: String,
    opened_at_ms: i64,
    checkpoint_at_ms: Option<i64>,
    row_version: Option<i64>,
}

fn decode_bytes_cell(value: Option<&Value>) -> Option<Vec<u8>> {
    let hex_str = value?.as_object()?.get("$bytes")?.as_str()?;
    hex::decode(hex_str).ok()
}

fn read_live_row(replica: &dyn Replica, entry_id: &str) -> Result<Option<LiveRow>, ReplicaError> {
    // Not the row a query sees: while an edit waits, that has the edit alone in the place of the
    // document, and neither its letters nor what another opening has in it.
    let Some(served) = replica.served_row(LIVE_TABLE, entry_id)? else {
        return Ok(None);
    };
    let row = &served.values;
    let Some(crdt) = decode_bytes_cell(row.get("crdt")) else {
        return Err(ReplicaError::Client(
            "files_live row holds unreadable crdt bytes".to_owned(),
        ));
    };
    Ok(Some(LiveRow {
        base_revision: row
            .get("base_revision")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        base_content_id: row
            .get("base_content_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        crdt,
        waiting: served
            .waiting
            .iter()
            .filter_map(|(commit, written)| {
                Some(OnItsWay {
                    before: Vec::new(),
                    commit: commit.clone(),
                    last: None,
                    update: decode_bytes_cell(written.get("crdt"))?,
                })
            })
            .collect(),
        opened_by_actor: row
            .get("opened_by_actor")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        opened_at_ms: row
            .get("opened_at_ms")
            .and_then(Value::as_i64)
            .unwrap_or_default(),
        checkpoint_at_ms: row.get("checkpoint_at_ms").and_then(Value::as_i64),
        row_version: served.version,
    }))
}

impl LiveDraft {
    /// Its document, if that says the same as its text. One that does not is damaged, however well
    /// it reads, and proves nothing: then the text is all there is.
    fn document(&self) -> Option<LiveCrdtDoc> {
        LiveCrdtDoc::from_crdt_bytes(&hex::decode(&self.crdt).ok()?)
            .ok()
            .filter(|document| document.text() == self.text)
    }

    /// The letters of its document.
    fn letters(&self) -> Option<Letters> {
        self.document()?.letters()
    }
}

/// What this device's disk says of the edits of `draft`: nobody is asked. An edit that the server
/// took, whose row is back, while that row is still the opening it was made in, has arrived there,
/// whatever becomes of the text. `None`: nothing new. Otherwise what is left of the draft, or
/// nothing at all.
pub(crate) fn less_what_arrived(
    replica: &dyn Replica,
    draft: &LiveDraft,
) -> Option<Option<LiveDraft>> {
    // What is on its way, before the row: an edit comes back with it.
    let mut waiting = replica
        .row_writes(LIVE_TABLE, &draft.entry_id, None)
        .ok()?
        .pending;
    waiting.extend(replica.row_unheard(LIVE_TABLE, &draft.entry_id).ok()?);
    let row = read_live_row(replica, &draft.entry_id).ok()??;
    if row.opened_at_ms != draft.opened_at_ms || row.opened_by_actor != draft.opened_by_actor {
        return None;
    }
    let arrived = |commit: &String| {
        !waiting.contains(commit) && replica.delivery(commit) == Ok(keeper_ports::Delivery::Applied)
    };
    // All of it: the server's document has every letter, and has taken out what it took out.
    let served = LiveCrdtDoc::from_crdt_bytes(&row.crdt).ok()?.letters()?;
    if served.has(&draft.letters()?) {
        return Some(None);
    }
    // Taken, and with its place there: a letter has one only behind all before it.
    let known = draft
        .sent
        .iter()
        .take_while(|step| {
            arrived(&step.commit) && (step.clock == 0 || served.has_letter(step.client, step.clock))
        })
        .count();
    draft
        .over_the_first(known, |applied, commit| {
            if applied == known {
                arrived(commit)
            } else {
                draft.sent[..applied]
                    .iter()
                    .any(|step| !step.commit.is_empty() && step.commit == *commit)
            }
        })
        .map(Some)
}

/// What waits of a live file in the outbox of a replica that nobody edits it over.
pub(crate) enum Waits {
    Nothing,
    /// It leans on another opening than the one this device has, and finds no place in it: no text
    /// can be made of it.
    NoPlace,
    /// The draft its session would have written of it.
    Draft(Box<LiveDraft>),
}

/// The draft of the edits of `entry_id` that no draft names and the outbox alone has. The ground is
/// the document as the server sent it last, which has none of them. `before`: a draft of the same
/// opening from earlier, whose letters go along.
pub(crate) fn draft_of_what_waits(
    replica: &dyn Replica,
    entry_id: &str,
    actor: &str,
    before: Option<&LiveDraft>,
) -> Result<Waits, FilesError> {
    let Some(row) = read_live_row(replica, entry_id)? else {
        return Ok(Waits::NoPlace);
    };
    if row.waiting.is_empty() {
        return Ok(Waits::Nothing);
    }
    let unreadable = |_| FilesError::Row("a live file's document cannot be read".to_owned());
    let served = LiveCrdtDoc::from_crdt_bytes(&row.crdt).map_err(unreadable)?;
    let synced_text = served.text();
    let before = before.filter(|before| {
        before.opened_at_ms == row.opened_at_ms && before.opened_by_actor == row.opened_by_actor
    });
    let before_doc = before.and_then(LiveDraft::document);
    let (mut document, sent, before_merged) =
        if let Some((mut document, sent)) = served.with(&row.waiting) {
            let merged = if let Some(doc) = &before_doc {
                document
                    .apply_remote_update(&doc.encode_delta_since(&StateVector::default()))
                    .map_err(unreadable)?;
                true
            } else {
                false
            };
            (document, sent, merged)
        } else if let Some(doc) = &before_doc {
            let mut base =
                LiveCrdtDoc::from_crdt_bytes(&served.encode_delta_since(&StateVector::default()))
                    .map_err(unreadable)?;
            base.apply_remote_update(&doc.encode_delta_since(&StateVector::default()))
                .map_err(unreadable)?;
            if base.misses_some() {
                return Ok(Waits::NoPlace);
            }
            let Some((document, _)) = base.with(&row.waiting) else {
                return Ok(Waits::NoPlace);
            };
            (document, Vec::new(), true)
        } else {
            return Ok(Waits::NoPlace);
        };
    let mut commits: Vec<String> = row.waiting.into_iter().map(|edit| edit.commit).collect();
    if before_merged {
        if let Some(before) = before {
            let more = before.commits.iter().filter(|one| !commits.contains(one));
            let more: Vec<String> = more.cloned().collect();
            commits.extend(more);
        }
    }
    document.undo.clear_all();
    document.take_changes();
    Ok(Waits::Draft(Box::new(LiveDraft {
        entry_id: entry_id.to_owned(),
        actor: actor.to_owned(),
        opened_at_ms: row.opened_at_ms,
        opened_by_actor: row.opened_by_actor,
        sent: LiveDraft::steps_of(&synced_text, &sent),
        synced_text,
        ground_is_sure: true,
        text: document.text(),
        crdt: hex::encode(document.encode_full_state()),
        commits,
        domain: None,
        membership: None,
        membership_unverified: false,
        ambiguous_owner: false,
    })))
}

impl LiveDraft {
    /// Whether `other` is of the same opening, and every letter of it is in this one too.
    pub(crate) fn has_all_of(&self, other: &Self) -> bool {
        self.opened_at_ms == other.opened_at_ms
            && self.opened_by_actor == other.opened_by_actor
            && match (self.letters(), other.letters()) {
                (Some(mine), Some(theirs)) => mine.has(&theirs),
                _ => false,
            }
    }
}

fn read_entry_size_and_revision(
    replica: &dyn Replica,
    entry_id: &str,
) -> Result<Option<(Option<i64>, String, String)>, ReplicaError> {
    let rows = replica.query(
        "SELECT size, revision, lifecycle FROM files_entries WHERE id = ?1",
        &[Value::from(entry_id)],
    )?;
    Ok(rows.first().map(|row| {
        (
            row.get("size").and_then(Value::as_i64),
            row.get("revision")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            row.get("lifecycle")
                .and_then(Value::as_str)
                .unwrap_or("live")
                .to_owned(),
        )
    }))
}

/// The revision and the content the drive's row says a file has. `Ok(None)`: the row is not on this
/// device. A file that was removed has none.
fn read_file_content(
    replica: &dyn Replica,
    entry_id: &str,
) -> Result<Option<FileContent>, ReplicaError> {
    let rows = replica.query(
        "SELECT revision, content_id, lifecycle FROM files_entries WHERE id = ?1",
        &[Value::from(entry_id)],
    )?;
    Ok(rows.first().map(|row| {
        let word = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or_default();
        let live = word("lifecycle") == "live";
        FileContent {
            revision: word("revision").to_owned(),
            content_id: if live { word("content_id") } else { "" }.to_owned(),
        }
    }))
}

/// What a file holds.
struct FileContent {
    revision: String,
    content_id: String,
}

/// Ask for the rows of `units`, `live_key` among them. A unit the server took back with a closed
/// file, in this process or an earlier one, is asked for again only as a new one.
fn set_live_window(replica: &dyn Replica, live_key: &str, units: &[String]) {
    let base = WindowBase::along(LIVE_SCOPE_VARIABLE);
    let revoked = replica
        .revoked_units(&base)
        .is_ok_and(|revoked| revoked.iter().any(|unit| unit == live_key));
    if revoked {
        let others: Vec<String> = units
            .iter()
            .filter(|unit| *unit != live_key)
            .cloned()
            .collect();
        if let Err(err) = replica.set_window(&base, &others) {
            tracing::warn!(%err, "failed to renew files_live sync window");
        }
    }
    if let Err(err) = replica.set_window(&base, units) {
        tracing::warn!(%err, "failed to widen files_live sync window");
    }
}

/// Whether the file is a Keeperbook page: by its name, or by what it says of itself where the
/// name is not here.
fn is_page(replica: &dyn Replica, entry_id: &str, text: &str) -> bool {
    let rows = replica
        .query(
            "SELECT name FROM files_entries WHERE id = ?1",
            &[Value::from(entry_id)],
        )
        .unwrap_or_default();
    match rows.first().and_then(|row| row.get("name")?.as_str()) {
        Some(name) => is_page_name(name),
        None => text
            .lines()
            .take(3)
            .any(|line| line.starts_with("<html") && line.contains(" data-keeper-page=\"")),
    }
}

fn directory_names(replica: &dyn Replica) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let Ok(rows) = replica.query("SELECT id, display_name FROM actors", &[]) else {
        return map;
    };
    for row in rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(name) = row.get("display_name").and_then(Value::as_str) else {
            continue;
        };
        if !name.trim().is_empty() {
            map.insert(id.to_owned(), name.trim().to_owned());
        }
    }
    map
}

fn actor_display_name(names: &BTreeMap<String, String>, actor_id: &str, fallback: &str) -> String {
    if let Some(name) = names.get(actor_id) {
        return name.clone();
    }
    if !fallback.trim().is_empty() {
        return fallback.trim().to_owned();
    }
    actor_id.to_owned()
}

fn extract_server_refusal_code(err: &ReplicaError) -> Option<&str> {
    match err {
        ReplicaError::Remote { code, message, .. } | ReplicaError::Rejected { code, message } => {
            if message.starts_with("files_live.") {
                Some(message.as_str())
            } else if code.starts_with("files_live.") || code == "operation.unknown" {
                Some(code.as_str())
            } else {
                Some(message.as_str())
            }
        }
        _ => None,
    }
}

fn live_command_envelope(request_id: &str, payload: Value) -> Value {
    json!({
        "version": 1,
        "request_id": request_id,
        "context_id": null,
        "payload": payload,
    })
}

/// Which letters an update writes, and which it takes out, each by its author and number. An edit
/// has arrived in a document when the document has all it wrote and has taken out all it took out:
/// that says so of this very edit. That nothing waits to be sent does not, for an outbox may be
/// lost, or have been refused; nor that two texts are the same, for two people may write the same.
#[derive(Default)]
struct Letters {
    written: IdSet,
    taken_out: IdSet,
}

impl Letters {
    fn of(update: &[u8]) -> Option<Self> {
        let update = Update::decode_v1(update).ok()?;
        Some(Self {
            written: update.insertions(true),
            taken_out: update.delete_set().clone(),
        })
    }

    fn has(&self, edit: &Self) -> bool {
        edit.written.diff(&self.written).is_empty()
            && edit.taken_out.diff(&self.taken_out).is_empty()
    }

    /// Whether letter `clock` of `client`, counted from one, has its place here.
    fn has_letter(&self, client: u64, clock: u32) -> bool {
        clock > 0
            && self
                .written
                .contains(&ID::new(ClientID::new(client), clock - 1))
    }
}

fn is_empty_yjs_update(bytes: &[u8]) -> bool {
    // Yjs-v1 empty update is `[0x00, 0x00]` (0 structs, 0 delete sets).
    bytes.is_empty() || bytes == [0, 0]
}

// ---------------------------------------------------------------------------
// LiveSession: full lifecycle of one open live file
// ---------------------------------------------------------------------------

/// How long words may lie unsaved with the server before its save counts as missed. Its timer goes
/// round every `checkpoint_interval_ms` and leaves out a file saved less than that ago, by the end
/// of that save: while somebody writes on it saves at every second round. That is the longest a
/// save is due; half a round more is room for a slow one.
const SAVE_MISSED_MS: i64 = FILES_LIVE_LIMITS.checkpoint_interval_ms as i64 * 5 / 2;

/// How often at most what the server lacks, and the outbox does not have, is handed over again.
const SEND_AGAIN_EVERY: Duration = Duration::from_secs(5);

/// The edits on their way as a draft has them, over the document the server has.
struct Steps {
    /// The commit of each.
    commits: Vec<String>,
    steps: Vec<DraftStep>,
    /// The text before the last, and after it.
    ground: String,
    text: String,
}

/// What became of an earlier session's draft.
enum Taken {
    /// It is in the text, and on its way. `kept` is `true` only once our new verified draft is
    /// durably on disk (or everything already arrived), so the caller may safely unlink the prior.
    Over { kept: bool },
    /// With it the file is too large. It stays where it is.
    DoesNotFit,
    /// The ground it was written on is not known, and the file is another text now. Merged, it
    /// could make words nobody wrote.
    Doubtful,
}

/// When a draft of what is owed is written ([`LiveSession::keep_owed`]).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keep {
    /// Whatever stands: the process may end, or a file waits for it.
    Now,
    /// An edit went into the outbox. It is written with each of them that does not arrive at once:
    /// the outbox alone brings an edit into its own opening only, and the process may be killed
    /// without a word before the next one.
    Flushed,
    /// An edit did not get into the outbox: nothing has it but this session.
    NotSent,
    /// At a look at the row, which is many times a second.
    Looking,
}

/// How many edits on their way are told apart. Of more, the last ones count as one.
const SENT_KEPT: usize = 64;

#[derive(Clone)]
struct OnItsWay {
    commit: String,
    /// The commits of the edits before it that count as one with it.
    before: Vec<String>,
    /// Whose letters it has in the document, and how many of them there were with it; found when
    /// it is laid over a document where that was not noted.
    last: Option<(u64, u32)>,
    update: Vec<u8>,
}

impl OnItsWay {
    fn commits(&self) -> impl Iterator<Item = &String> {
        self.before.iter().chain(std::iter::once(&self.commit))
    }

    /// The commit that speaks for it. None of several: what became of the last of them says nothing
    /// of the others.
    fn known_commit(&self) -> String {
        if self.before.is_empty() {
            self.commit.clone()
        } else {
            String::new()
        }
    }
}

/// What a look at this disk alone has shown of the opening a session is in: the page has not been
/// told of it, and its text and what it says of itself are as they were.
struct SeenOnDisk {
    version: Option<i64>,
    /// The letters of the server's document.
    letters: Letters,
}

/// An edit on its way, with the text it makes over what the server has.
pub(crate) struct Sent {
    pub(crate) commit: String,
    /// Whose letters it has in the document, and how many of them there were with it.
    pub(crate) client: u64,
    pub(crate) clock: u32,
    /// The whole text: what both sides have, this edit, and those before it.
    pub(crate) text: String,
}

/// What the server says of a file whose live scope this device lost. The scope is granted while
/// the file is open live, so losing it says nothing of the person's role yet.
enum Standing {
    Open,
    Closed,
    NoRole,
    /// It was not reached.
    Unheard,
}

/// Result of a sync refresh from the SQLite replica.
#[derive(Debug, Clone)]
pub struct LiveSyncSnapshot {
    pub doc_version: u64,
    pub last_applied_edit_id: u64,
    pub applied: BTreeMap<String, u64>,
    pub text_changed: bool,
    /// Moves with every change of the text that is not the page's own edit: what tells a
    /// follower that it has not seen this text, whoever read the change first.
    pub text_seq: u64,
    pub text: String,
    pub base_revision: String,
    pub dirty: bool,
    pub role: LiveRole,
    pub can_undo: bool,
    pub can_redo: bool,
    pub no_eligible_writer: bool,
    pub link_state: String,
    pub outbox_pending: u32,
    pub peers: Vec<LivePeerVm>,
    pub refused_code: Option<String>,
    pub message: Option<String>,
    pub closed: bool,
    pub role_lost: bool,
}

/// One open live collaborative file session backed by a [`Source`] (real SQLite replica).
pub struct LiveSession {
    source: Source,
    /// Target replica from a `move_to` that was deferred because membership continuity could not
    /// be confirmed while the local store was unreadable. Never installed until `held_again`
    /// returns `Confirmed`; cleared on `Departed` or session close.
    pending_rebind: Option<Source>,
    entry_id: String,
    live_key: String,
    role: LiveRole,
    doc: LiveCrdtDoc,
    pushed_sv: StateVector,
    last_synced_text: String,
    /// The document of [`Self::last_synced_text`], as the server sent it: with what others wrote,
    /// also while edits of this device were on their way. What is not in it, and not made of it by
    /// one of those, is nobody else's.
    served: Vec<u8>,
    /// The letters of that document: whatever is in it has arrived, and nothing else has.
    arrived: Letters,
    /// What the text of that document is called in the drive.
    served_content_id: String,
    /// The edits handed to the outbox that are not in that document, oldest first.
    sent: Vec<OnItsWay>,
    /// Whether all of this session's document is in the server's, for the version looked at last.
    all_there: Option<(u64, bool)>,
    /// When what the outbox did not have any more was handed to it once more.
    sent_again_at: Option<Instant>,
    last_checkpointed_text: String,
    base_revision: String,
    base_content_id: String,
    opened_by_actor: String,
    opened_at_ms: i64,
    checkpoint_at_ms: Option<i64>,
    /// Since when this device sees the server have words that are not in the file, by its own
    /// clock. A save begins it anew: what is unsaved then was written after it.
    unsaved_since: Option<i64>,
    /// When it looked last.
    looked_at: i64,
    row_version: Option<i64>,
    /// What this disk has shown since the page looked. It holds until the page has seen as much, or
    /// is in another opening: a later look that is not answered takes nothing back.
    seen: Option<SeenOnDisk>,
    doc_version: u64,
    last_applied_edit_id: u64,
    /// The highest edit of each writer that is in the document, and the writers by when they
    /// were last heard.
    applied: BTreeMap<String, u64>,
    writers: VecDeque<String>,
    /// How many windows have the page open over this session.
    windows: usize,
    version_history: VersionHistory,
    /// Whether the file is a Keeperbook page.
    page: bool,
    pending_local_edits: bool,
    last_edit_at: Option<Instant>,
    coalesce_window: Duration,
    handled_refused_commits: BTreeSet<String>,
    refused_code: Option<String>,
    message: Option<String>,
    no_eligible_writer: bool,
    closed: bool,
    /// Optional last cursor published so reconnects can re-publish if desired.
    last_presence: Option<(Option<u32>, Option<u32>)>,
    /// Counts how many delta commits this session has pushed (for metrics & tests).
    push_count: u64,
    /// Total CRDT bytes pushed by this session (for metrics & tests).
    pushed_crdt_bytes: u64,
    /// Upper-bound UTF-8 byte length tracked across local edits so normal typing on large
    /// documents (e.g. 400 KiB) avoids full-string materialization & SHA-256 on every keystroke.
    approx_utf8_len: usize,
    /// [`LiveSyncSnapshot::text_seq`].
    text_seq: u64,
    /// The page was away (no connection, or the app behind others) since it last saw its file
    /// open: a file closed meanwhile was closed on an open page, and is opened again.
    away: bool,
    /// The connection stood at the last look.
    was_connected: bool,
    /// Where unsent work is kept, and since when there is some.
    drafts: Option<LiveDrafts>,
    /// The steps of the last draft ([`Self::steps_on_their_way`]).
    steps: Option<Steps>,
    /// This session's exclusively locked draft among them, from when it is written first until
    /// everything arrived or the session ends.
    draft_place: Option<OwnedDraft>,
    /// The last draft could not be written.
    draft_failed: bool,
    owed_since: Option<Instant>,
    draft_kept: Option<(u64, Instant)>,
}

impl LiveSession {
    /// Opens or joins live collaborative editing for `entry_id` on `source`.
    ///
    /// - If the server does not know `files.live_*` (`operation.unknown`), returns
    ///   `Ok((LiveJoinAnswer { status: Unsupported, .. }, None))` — nothing is offered.
    /// - If the file is over 512 KiB (`filesLiveMaxBytes`), returns `TooLarge` with plain words.
    /// - If the caller is a `reader` (`files_live.not_editor` on `files.live_open`), queries
    ///   `files.live_status` and joins read-only if live.
    /// - If `unsaved` is present (ordinary -> live hand-over), merges `(base_text -> draft_text)`
    ///   into the live doc as local undoable edits and flushes immediately so no letter is lost.
    pub fn join(
        source: Source,
        entry_id: &str,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
        active_live_keys: &[String],
    ) -> (LiveJoinAnswer, Option<Self>) {
        Self::join_or_again(
            source,
            entry_id,
            unsaved,
            coalesce_window,
            active_live_keys,
            true,
        )
    }

    /// [`Self::join`]; `again`: the server is asked once more when it let this person in, and the
    /// row did not come although the connection stands. Whoever left last may have closed the
    /// file between the two, and then that row never comes; the next opening has its own.
    fn join_or_again(
        source: Source,
        entry_id: &str,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
        active_live_keys: &[String],
        again: bool,
    ) -> (LiveJoinAnswer, Option<Self>) {
        let link = source.replica.state().link;
        let link_word = link_state_word(link).to_owned();
        if matches!(
            link,
            LinkState::Local | LinkState::Closed | LinkState::Refused
        ) {
            return (
                LiveJoinAnswer {
                    status: LiveJoinStatus::Unavailable,
                    role: LiveRole::None,
                    live_key: None,
                    text: None,
                    base_revision: None,
                    dirty: false,
                    can_undo: false,
                    can_redo: false,
                    no_eligible_writer: false,
                    link_state: link_word,
                    peers: Vec::new(),
                    doc_version: 0,
                    applied: BTreeMap::new(),
                    holds: None,
                    opening: None,
                    message: None,
                },
                None,
            );
        }

        // Pre-flight 512 KiB check from replicated `files_entries` metadata when known.
        if let Ok(Some((Some(size), _, lifecycle))) =
            read_entry_size_and_revision(source.replica.as_ref(), entry_id)
        {
            if lifecycle != "live" {
                return (
                    LiveJoinAnswer {
                        status: LiveJoinStatus::Unavailable,
                        role: LiveRole::None,
                        live_key: None,
                        text: None,
                        base_revision: None,
                        dirty: false,
                        can_undo: false,
                        can_redo: false,
                        no_eligible_writer: false,
                        link_state: link_word,
                        peers: Vec::new(),
                        doc_version: 0,
                        applied: BTreeMap::new(),
                        holds: None,
                        opening: None,
                        message: Some(refusal_sentence("files_live.entry_not_found").to_owned()),
                    },
                    None,
                );
            }
            if size as usize > FILES_LIVE_LIMITS.max_bytes {
                return (
                    LiveJoinAnswer {
                        status: LiveJoinStatus::TooLarge,
                        role: LiveRole::None,
                        live_key: None,
                        text: None,
                        base_revision: None,
                        dirty: false,
                        can_undo: false,
                        can_redo: false,
                        no_eligible_writer: false,
                        link_state: link_word,
                        peers: Vec::new(),
                        doc_version: 0,
                        applied: BTreeMap::new(),
                        holds: None,
                        opening: None,
                        message: Some(TOO_LARGE_FOR_LIVE_MESSAGE.to_owned()),
                    },
                    None,
                );
            }
        }

        if let Some(ref draft) = unsaved {
            if draft.draft_text.len() > FILES_LIVE_LIMITS.max_bytes {
                return (
                    LiveJoinAnswer {
                        status: LiveJoinStatus::TooLarge,
                        role: LiveRole::None,
                        live_key: None,
                        text: None,
                        base_revision: None,
                        dirty: false,
                        can_undo: false,
                        can_redo: false,
                        no_eligible_writer: false,
                        link_state: link_word,
                        peers: Vec::new(),
                        doc_version: 0,
                        applied: BTreeMap::new(),
                        holds: None,
                        opening: None,
                        message: Some(TOO_LARGE_FOR_LIVE_MESSAGE.to_owned()),
                    },
                    None,
                );
            }
        }

        // Attempt `files.live_open` (idempotent when already open; refuses readers with
        // `files_live.not_editor` and older servers with `operation.unknown`).
        let req_id = Ulid::new().to_string();
        let open_res = source.replica.remote_command(
            SERVER_CMD_LIVE_OPEN,
            &req_id,
            live_command_envelope(&req_id, json!({ "entry_id": entry_id })),
        );

        let role = match open_res {
            Ok(_) => LiveRole::Editor,
            Err(err) => {
                if err.class() == ErrorClass::Unavailable
                    || extract_server_refusal_code(&err) == Some("operation.unknown")
                {
                    return (
                        LiveJoinAnswer {
                            status: LiveJoinStatus::Unsupported,
                            role: LiveRole::None,
                            live_key: None,
                            text: None,
                            base_revision: None,
                            dirty: false,
                            can_undo: false,
                            can_redo: false,
                            no_eligible_writer: false,
                            link_state: link_word,
                            peers: Vec::new(),
                            doc_version: 0,
                            applied: BTreeMap::new(),
                            holds: None,
                            opening: None,
                            message: None,
                        },
                        None,
                    );
                }
                match extract_server_refusal_code(&err) {
                    Some("files_live.too_large") => {
                        return (
                            LiveJoinAnswer {
                                status: LiveJoinStatus::TooLarge,
                                role: LiveRole::None,
                                live_key: None,
                                text: None,
                                base_revision: None,
                                dirty: false,
                                can_undo: false,
                                can_redo: false,
                                no_eligible_writer: false,
                                link_state: link_word,
                                peers: Vec::new(),
                                doc_version: 0,
                                applied: BTreeMap::new(),
                                holds: None,
                                opening: None,
                                message: Some(TOO_LARGE_FOR_LIVE_MESSAGE.to_owned()),
                            },
                            None,
                        );
                    }
                    Some("files_live.not_text") => {
                        return (
                            LiveJoinAnswer {
                                status: LiveJoinStatus::NotText,
                                role: LiveRole::None,
                                live_key: None,
                                text: None,
                                base_revision: None,
                                dirty: false,
                                can_undo: false,
                                can_redo: false,
                                no_eligible_writer: false,
                                link_state: link_word,
                                peers: Vec::new(),
                                doc_version: 0,
                                applied: BTreeMap::new(),
                                holds: None,
                                opening: None,
                                message: Some(refusal_sentence("files_live.not_text").to_owned()),
                            },
                            None,
                        );
                    }
                    Some("files_live.too_many_open") => {
                        return (
                            LiveJoinAnswer {
                                status: LiveJoinStatus::TooManyOpen,
                                role: LiveRole::None,
                                live_key: None,
                                text: None,
                                base_revision: None,
                                dirty: false,
                                can_undo: false,
                                can_redo: false,
                                no_eligible_writer: false,
                                link_state: link_word,
                                peers: Vec::new(),
                                doc_version: 0,
                                applied: BTreeMap::new(),
                                holds: None,
                                opening: None,
                                message: Some(TOO_MANY_OPEN_LIVE_MESSAGE.to_owned()),
                            },
                            None,
                        );
                    }
                    Some("files_live.agent_refused") => {
                        return (
                            LiveJoinAnswer {
                                status: LiveJoinStatus::Unavailable,
                                role: LiveRole::None,
                                live_key: None,
                                text: None,
                                base_revision: None,
                                dirty: false,
                                can_undo: false,
                                can_redo: false,
                                no_eligible_writer: false,
                                link_state: link_word,
                                peers: Vec::new(),
                                doc_version: 0,
                                applied: BTreeMap::new(),
                                holds: None,
                                opening: None,
                                message: Some(
                                    refusal_sentence("files_live.agent_refused").to_owned(),
                                ),
                            },
                            None,
                        );
                    }
                    Some("files_live.not_editor") => {
                        // Reader path: check `files.live_status` to watch live read-only.
                        match source.replica.remote_query(
                            SERVER_QUERY_LIVE_STATUS,
                            json!({ "version": 1, "entry_id": entry_id }),
                        ) {
                            Ok(rows) => {
                                let is_live = rows
                                    .first()
                                    .and_then(|r| r.get("live"))
                                    .and_then(Value::as_bool)
                                    .unwrap_or(false);
                                if !is_live {
                                    return (
                                        LiveJoinAnswer {
                                            status: LiveJoinStatus::ReadOnly,
                                            role: LiveRole::Reader,
                                            live_key: None,
                                            text: None,
                                            base_revision: None,
                                            dirty: false,
                                            can_undo: false,
                                            can_redo: false,
                                            no_eligible_writer: false,
                                            link_state: link_word,
                                            peers: Vec::new(),
                                            doc_version: 0,
                                            applied: BTreeMap::new(),
                                            holds: None,
                                            opening: None,
                                            message: Some(READ_ONLY_LIVE_MESSAGE.to_owned()),
                                        },
                                        None,
                                    );
                                }
                                LiveRole::Reader
                            }
                            Err(status_err) => {
                                if status_err.class() == ErrorClass::Unavailable {
                                    return (
                                        LiveJoinAnswer {
                                            status: LiveJoinStatus::Unsupported,
                                            role: LiveRole::None,
                                            live_key: None,
                                            text: None,
                                            base_revision: None,
                                            dirty: false,
                                            can_undo: false,
                                            can_redo: false,
                                            no_eligible_writer: false,
                                            link_state: link_word,
                                            peers: Vec::new(),
                                            doc_version: 0,
                                            applied: BTreeMap::new(),
                                            holds: None,
                                            opening: None,
                                            message: None,
                                        },
                                        None,
                                    );
                                }
                                return (
                                    LiveJoinAnswer {
                                        status: LiveJoinStatus::ReadOnly,
                                        role: LiveRole::Reader,
                                        live_key: None,
                                        text: None,
                                        base_revision: None,
                                        dirty: false,
                                        can_undo: false,
                                        can_redo: false,
                                        no_eligible_writer: false,
                                        link_state: link_word,
                                        peers: Vec::new(),
                                        doc_version: 0,
                                        applied: BTreeMap::new(),
                                        holds: None,
                                        opening: None,
                                        message: Some(READ_ONLY_LIVE_MESSAGE.to_owned()),
                                    },
                                    None,
                                );
                            }
                        }
                    }
                    _ => {
                        // Offline or unreachable: if we already hold the `files_live` row locally,
                        // resume offline editing; otherwise report `Offline` so ordinary editing
                        // proceeds cleanly.
                        if matches!(err, ReplicaError::Unheard { .. } | ReplicaError::NotSyncing)
                            || link == LinkState::Offline
                        {
                            if let Ok(Some(row)) = read_live_row(source.replica.as_ref(), entry_id)
                            {
                                return Self::finish_join_with_row(
                                    source,
                                    entry_id,
                                    LiveRole::Editor,
                                    row,
                                    unsaved,
                                    coalesce_window,
                                    true,
                                );
                            }
                            return (
                                LiveJoinAnswer {
                                    status: LiveJoinStatus::Offline,
                                    role: LiveRole::None,
                                    live_key: None,
                                    text: None,
                                    base_revision: None,
                                    dirty: false,
                                    can_undo: false,
                                    can_redo: false,
                                    no_eligible_writer: false,
                                    link_state: link_state_word(LinkState::Offline).to_owned(),
                                    peers: Vec::new(),
                                    doc_version: 0,
                                    applied: BTreeMap::new(),
                                    holds: None,
                                    opening: None,
                                    message: Some(OFFLINE_LIVE_MESSAGE.to_owned()),
                                },
                                None,
                            );
                        }
                        return (
                            LiveJoinAnswer {
                                status: LiveJoinStatus::Unavailable,
                                role: LiveRole::None,
                                live_key: None,
                                text: None,
                                base_revision: None,
                                dirty: false,
                                can_undo: false,
                                can_redo: false,
                                no_eligible_writer: false,
                                link_state: link_word,
                                peers: Vec::new(),
                                doc_version: 0,
                                applied: BTreeMap::new(),
                                holds: None,
                                opening: None,
                                message: extract_server_refusal_code(&err)
                                    .map(|c| refusal_sentence(c).to_owned()),
                            },
                            None,
                        );
                    }
                }
            }
        };

        let live_key = live_key_for(&source.database, entry_id);
        let mut units: Vec<String> = active_live_keys.to_vec();
        if !units.contains(&live_key) {
            units.push(live_key.clone());
        }
        set_live_window(source.replica.as_ref(), &live_key, &units);
        source.replica.sync_now();

        let row = match Self::wait_for_live_row(&source, entry_id, DEFAULT_SYNC_WAIT) {
            Some(row) => row,
            None if again && source.replica.state().link == LinkState::Connected => {
                return Self::join_or_again(
                    source,
                    entry_id,
                    unsaved,
                    coalesce_window,
                    active_live_keys,
                    false,
                );
            }
            None => {
                return (
                    LiveJoinAnswer {
                        status: LiveJoinStatus::Offline,
                        role: LiveRole::None,
                        live_key: None,
                        text: None,
                        base_revision: None,
                        dirty: false,
                        can_undo: false,
                        can_redo: false,
                        no_eligible_writer: false,
                        link_state: link_state_word(source.replica.state().link).to_owned(),
                        peers: Vec::new(),
                        doc_version: 0,
                        applied: BTreeMap::new(),
                        holds: None,
                        opening: None,
                        message: Some(OFFLINE_LIVE_MESSAGE.to_owned()),
                    },
                    None,
                );
            }
        };

        Self::finish_join_with_row(source, entry_id, role, row, unsaved, coalesce_window, false)
    }

    fn wait_for_live_row(source: &Source, entry_id: &str, timeout: Duration) -> Option<LiveRow> {
        let deadline = Instant::now() + timeout;
        let mut rx = source.replica.watch();
        loop {
            if let Ok(Some(row)) = read_live_row(source.replica.as_ref(), entry_id) {
                return Some(row);
            }
            if Instant::now() >= deadline {
                return None;
            }
            source.replica.sync_now();
            // Short sleep bounded by deadline; real watcher triggers rows_rev quickly.
            let prev_rows = rx.borrow_and_update().rows;
            let step_deadline = Instant::now() + Duration::from_millis(25);
            while Instant::now() < step_deadline && Instant::now() < deadline {
                if rx.borrow_and_update().rows != prev_rows {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    fn finish_join_with_row(
        source: Source,
        entry_id: &str,
        role: LiveRole,
        row: LiveRow,
        unsaved: Option<LiveUnsavedDraft>,
        coalesce_window: Duration,
        offline_resume: bool,
    ) -> (LiveJoinAnswer, Option<Self>) {
        let live_key = live_key_for(&source.database, entry_id);
        let Ok(served) = LiveCrdtDoc::from_crdt_bytes(&row.crdt) else {
            return (
                LiveJoinAnswer {
                    status: LiveJoinStatus::Unavailable,
                    role: LiveRole::None,
                    live_key: None,
                    text: None,
                    base_revision: None,
                    dirty: false,
                    can_undo: false,
                    can_redo: false,
                    no_eligible_writer: false,
                    link_state: link_state_word(source.replica.state().link).to_owned(),
                    peers: Vec::new(),
                    doc_version: 0,
                    applied: BTreeMap::new(),
                    holds: None,
                    opening: None,
                    message: Some(refusal_sentence("files_live.invalid_crdt").to_owned()),
                },
                None,
            );
        };
        // What both sides have, and what this device still has over it.
        let synced_text = served.text();
        let arrived = served.letters().unwrap_or_default();
        let (doc, sent) = served
            .with(&row.waiting)
            .unwrap_or_else(|| (served, Vec::new()));
        let sent = sent
            .into_iter()
            .zip(row.waiting)
            .map(|(there, edit)| OnItsWay {
                last: Some((there.client, there.clock)),
                ..edit
            })
            .collect();
        let pushed_sv = doc.state_vector();
        let server_text = doc.text();
        let page = is_page(source.replica.as_ref(), entry_id, &server_text);
        let dirty_vs_drive = sha256_content_id(&server_text) != row.base_content_id;
        let now = now_ms();

        let mut session = Self {
            source,
            pending_rebind: None,
            entry_id: entry_id.to_owned(),
            live_key: live_key.clone(),
            role,
            doc,
            pushed_sv,
            served_content_id: sha256_content_id(&synced_text),
            last_synced_text: synced_text.clone(),
            arrived,
            served: row.crdt,
            all_there: None,
            sent_again_at: None,
            sent,
            // What the file has is not known here when the live text is another; what the server
            // has comes nearest, and nothing that waits on this device is saved for certain.
            last_checkpointed_text: if dirty_vs_drive {
                unsaved
                    .as_ref()
                    .map_or_else(|| synced_text.clone(), |u| u.base_text.clone())
            } else {
                server_text.clone()
            },
            base_revision: row.base_revision.clone(),
            base_content_id: row.base_content_id.clone(),
            opened_by_actor: row.opened_by_actor,
            opened_at_ms: row.opened_at_ms,
            checkpoint_at_ms: row.checkpoint_at_ms,
            unsaved_since: None,
            looked_at: now,
            row_version: row.row_version,
            seen: None,
            doc_version: 1,
            last_applied_edit_id: 0,
            applied: BTreeMap::new(),
            writers: VecDeque::new(),
            windows: 1,
            version_history: VersionHistory::new(
                1,
                server_text.clone(),
                DEFAULT_VERSION_HISTORY_CAP,
                page,
            ),
            page,
            pending_local_edits: false,
            last_edit_at: None,
            coalesce_window,
            handled_refused_commits: BTreeSet::new(),
            refused_code: None,
            message: if offline_resume {
                Some(OFFLINE_LIVE_MESSAGE.to_owned())
            } else if role == LiveRole::Reader {
                Some(READ_ONLY_LIVE_MESSAGE.to_owned())
            } else {
                None
            },
            // How long the words of others have been unsaved nobody says: it shows from here on.
            no_eligible_writer: false,
            closed: false,
            last_presence: None,
            push_count: 0,
            pushed_crdt_bytes: 0,
            approx_utf8_len: server_text.len(),
            text_seq: 0,
            // Whoever has just opened the file was not seen by the last one to leave it, who may
            // have closed it at that moment.
            away: true,
            was_connected: !offline_resume,
            drafts: None,
            steps: None,
            draft_place: None,
            draft_failed: false,
            owed_since: None,
            draft_kept: None,
        };

        // Ordinary -> live hand-over with unsaved text: merge `(base_text -> draft_text)` into
        // the live Yjs document as local undoable edits and flush immediately!
        if role == LiveRole::Editor {
            if let Some(draft) = unsaved {
                if draft.draft_text != draft.base_text {
                    let splices =
                        merge_texts(page, &draft.base_text, &draft.draft_text, &server_text);
                    if !splices.is_empty() {
                        if !session.edit(&splices, true).accepted {
                            return (session.hand_over_refused(), None);
                        }
                        session.doc.stop_undo_capture();
                    }
                }
            }
        }

        // Publish initial unfocused presence so other people know we joined.
        let _ = session.set_presence(None, None);

        (session.join_answer(), Some(session))
    }

    /// What a page that joins this session is told of it.
    #[must_use]
    pub fn join_answer(&self) -> LiveJoinAnswer {
        let text = self.doc.text();
        let dirty = self.is_dirty_text(&text);
        LiveJoinAnswer {
            status: if self.role == LiveRole::Editor {
                LiveJoinStatus::Live
            } else {
                LiveJoinStatus::ReadOnly
            },
            role: self.role,
            live_key: Some(self.live_key.clone()),
            text: Some(text),
            base_revision: Some(self.base_revision.clone()),
            dirty,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            no_eligible_writer: self.no_eligible_writer,
            link_state: link_state_word(self.source.replica.state().link).to_owned(),
            peers: self.peers(),
            doc_version: self.doc_version,
            applied: self.applied.clone(),
            holds: Some(self.doc.holds()),
            opening: Some(format!("{}:{}", self.opened_at_ms, self.opened_by_actor)),
            message: self.message.clone(),
        }
    }

    // -----------------------------------------------------------------------
    // A page that is left, comes back, or finds its file under another roof
    // -----------------------------------------------------------------------

    /// Keep unsent work in `drafts` from now on, and when `recover_prior` is true take over any
    /// unlocked draft an earlier session on this file left there. Active drafts locked by another
    /// live session are skipped untouched. Words that cannot be merged for certain are set aside
    /// for a copy beside the file ([`crate::Files::place_copies`]).
    pub(crate) fn keep_drafts_in(&mut self, drafts: LiveDrafts, recover_prior: bool) {
        let ClaimedDrafts {
            drafts: left,
            unreadable,
        } = if recover_prior && self.role == LiveRole::Editor {
            drafts.of_actor_claimed(&self.entry_id, &self.source.actor)
        } else {
            ClaimedDrafts::default()
        };
        if unreadable > 0 {
            tracing::warn!(
                unreadable,
                entry_id = %self.entry_id,
                "files: unreadable live draft kept untouched on this device"
            );
        }
        self.drafts = Some(drafts);
        // One goes on, and of several the one that has the others in it, or else the last. One whose
        // document cannot be read is in none.
        let letters: Vec<_> = left.iter().map(|(_, draft)| draft.letters()).collect();
        let has = |one: usize, other: usize| match (&letters[one], &letters[other]) {
            (Some(one), Some(other)) => one.has(other),
            _ => false,
        };
        let has_all = |one: &usize| (0..left.len()).all(|other| *one == other || has(*one, other));
        let goes_on = (0..left.len()).find(has_all).unwrap_or(0);
        let mut chosen = None;
        for (n, (owned, draft)) in left.into_iter().enumerate() {
            if n == goes_on {
                chosen = Some((owned, draft));
            } else if has(goes_on, n) {
                owned.remove();
            } else {
                self.set_aside(owned, &draft);
            }
        }
        if let Some((owned, draft)) = chosen {
            // Keep this session's own unique locked draft separate from `owned` so we never
            // clobber or unlink a concurrent writer's file.
            self.draft_place = None;
            match self.take_over(&draft) {
                Taken::Over { kept } => {
                    if kept {
                        owned.remove();
                    }
                }
                Taken::DoesNotFit => self.draft_place = None,
                Taken::Doubtful => {
                    self.draft_place = None;
                    self.set_aside(owned, &draft);
                }
            }
        }
        // What was handed over with the question to join, or waits in the outbox: no draft has it.
        if self.draft_kept.is_none() && !self.everything_arrived() {
            self.keep_owed(Keep::Now);
        }
    }

    fn set_aside(&self, owned: OwnedDraft, draft: &LiveDraft) {
        match self
            .drafts
            .as_ref()
            .map(|drafts| drafts.set_aside_owned(owned, draft))
        {
            Some(Ok(crate::live_draft::SetAside::Moved)) | None => {}
            Some(Ok(crate::live_draft::SetAside::DestinationOccupied)) => {
                tracing::warn!(
                    entry_id = %self.entry_id,
                    "files: conflict copy destination already occupied; preserving draft"
                );
            }
            Some(Err(error)) => {
                tracing::warn!(%error, entry_id = %self.entry_id, "files: a live draft was not set aside");
            }
        }
    }

    fn take_over(&mut self, draft: &LiveDraft) -> Taken {
        let same_opening = draft.opened_at_ms == self.opened_at_ms
            && draft.opened_by_actor == self.opened_by_actor;
        if !same_opening {
            if let Some(row) = self.answered_row(self.opened_at_ms, &self.opened_by_actor) {
                if let Ok(changed) = self.doc.apply_remote_update(&row.crdt) {
                    if changed {
                        self.text_moved();
                    }
                    self.see_what_is_served(row.crdt);
                }
            }
        }
        let mut standing = Vec::new();
        for commit in &draft.commits {
            if !matches!(
                self.source.replica.delivery(commit),
                Ok(keeper_ports::Delivery::Applied)
            ) {
                standing.push(commit.clone());
            }
        }
        // The document itself, in the opening it was written in: merged once, however often it
        // already was.
        let before = self.doc.state_vector();
        let old = draft.document();
        let merged = same_opening
            && old.is_some()
            && hex::decode(&draft.crdt).is_ok_and(|bytes| {
                match self.doc.apply_remote_update(&bytes) {
                    Ok(changed) => {
                        if changed {
                            self.text_moved();
                        }
                        true
                    }
                    Err(_) => false,
                }
            });
        if merged {
            if !is_empty_yjs_update(&self.doc.encode_delta_since(&before)) {
                self.pushed_sv = before;
                self.pending_local_edits = true;
            }
        } else {
            // Another opening is another document. That the server took the commits says nothing
            // there: it takes them whenever the file has a row, and they find no place in it.
            let current = self.doc.text();
            let splices = if draft.ground_is_sure && old.is_some() {
                self.carried(&self.doc, &draft.synced_text, &draft.sent(), &draft.text)
            } else if draft.text == current {
                Vec::new()
            } else if draft.synced_text == current {
                // Nobody else changed it: whatever the ground was, the draft is what comes of it.
                merge_as(Same::Both, self.page, &current, &draft.text, &current)
            } else {
                return Taken::Doubtful;
            };
            if self.merge_in(&current, &splices).is_err() {
                self.refused_code = Some("files_live.too_large".to_owned());
                self.message = Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned());
                return Taken::DoesNotFit;
            }
            let held = old
                .map(|old| old.holds_of(&self.source.client))
                .unwrap_or_default();
            self.doc.note_holds(&self.source.client, &held);
            self.pending_local_edits |= !held.is_empty();
        }
        // The refusals of its old commits are answered by this.
        self.handled_refused_commits
            .extend(draft.commits.iter().cloned());
        // From here it is a draft of this opening and of what is known of it now, on the disk
        // under this session's own locked path before anything is sent. The caller removes the
        // prior draft (while holding its lock) only when `kept` is true.
        self.draft_kept = None;
        let kept = self.keep_owed(Keep::Now);
        let _ = self.push(standing);
        self.keep_owed(Keep::Looking);
        Taken::Over { kept }
    }

    /// Merge what a file of this device says (`base` -> `mine`) into the page: sent like an
    /// edit, shown to the page once, and no step of its Undo. `true` once it lasts: the server
    /// has it, or this device's disk has all of the page. `false`: it is in memory at most, and
    /// whoever gave it keeps it.
    pub(crate) fn take_in(&mut self, base: &str, mine: &str) -> bool {
        if self.role != LiveRole::Editor || self.closed {
            return false;
        }
        let _ = self.sync_from_replica(now_ms());
        if self.role != LiveRole::Editor || self.closed || self.merge_text(base, mine).is_err() {
            return false;
        }
        let pushed = self.push(Vec::new());
        let kept = self.keep_owed(Keep::Now);
        // Too large to be sent: it does not wait to be sent again either.
        kept && (pushed.is_ok() || self.pending_local_edits)
    }

    fn merge_text(&mut self, base: &str, mine: &str) -> Result<(), String> {
        let current = self.doc.text();
        let splices = merge_texts(self.page, base, mine, &current);
        self.merge_in(&current, &splices)
    }

    /// What brings `local` onto `now`, the document of another opening. Whatever arrived in its own
    /// is in `synced`; of the rest nothing is known to have, and it is brought in as it is, also
    /// beside the same words of somebody else, or beside its own where the server had taken them
    /// and this device was not told. Only an edit whose very letters have their place in `now` is
    /// there: one that was written over an empty text leans on nothing of its own document.
    fn carried(
        &self,
        now: &LiveCrdtDoc,
        synced: &str,
        sent: &[Sent],
        local: &str,
    ) -> Vec<LiveTextSplice> {
        let letters = now.letters().unwrap_or_default();
        let mut before = synced;
        let there = sent
            .iter()
            .take_while(|sent| {
                let writes = diff_texts(false, before, &sent.text)
                    .iter()
                    .any(|op| matches!(op, TextOp::Insert(_)));
                before = &sent.text;
                // One that only takes away has no letter to be known by.
                writes && letters.has_letter(sent.client, sent.clock)
            })
            .last()
            .map_or(synced, |sent| sent.text.as_str());
        merge_as(Same::Both, self.page, there, local, &now.text())
    }

    /// The row of `opening`, once the server has answered what is on its way: until then nobody
    /// can say what lies in it. As it is, when that takes too long.
    fn answered_row(&self, opened_at_ms: i64, opened_by_actor: &str) -> Option<LiveRow> {
        self.wait_for_outbox_drain(LEAVE_WAIT);
        read_live_row(self.source.replica.as_ref(), &self.entry_id)
            .ok()
            .flatten()
            .filter(|row| {
                row.opened_at_ms == opened_at_ms && row.opened_by_actor == opened_by_actor
            })
    }

    fn merge_in(&mut self, current: &str, splices: &[LiveTextSplice]) -> Result<(), String> {
        if splices.is_empty() {
            return Ok(());
        }
        if apply_splices_to_str(current, splices)?.len() > FILES_LIVE_LIMITS.max_bytes {
            return Err("files_live.too_large".to_owned());
        }
        if self.doc.apply_splices(splices, FILE_ORIGIN)? {
            self.text_moved();
            self.pending_local_edits = true;
            self.last_edit_at.get_or_insert_with(Instant::now);
        }
        Ok(())
    }

    /// The text changed by something other than the page's own edit.
    fn text_moved(&mut self) {
        self.approx_utf8_len = self.doc.text().len();
        self.text_seq = self.text_seq.saturating_add(1);
        self.new_version(Vec::new());
    }

    /// The text is another version now: `made` by a local edit, or by what the document itself
    /// tells of.
    fn new_version(&mut self, made: Vec<TextOp>) {
        let mut scripts = self.doc.take_changes();
        if !made.is_empty() {
            scripts.push(made);
        }
        self.doc_version = self.doc_version.saturating_add(1);
        self.version_history
            .push(self.doc_version, Change::Exact(scripts));
    }

    fn is_departed_or_closed(&self) -> bool {
        self.closed || self.drafts.as_ref().is_some_and(LiveDrafts::left)
    }

    fn close_departed(&mut self) {
        self.pending_rebind = None;
        if let Some(place) = self.draft_place.take() {
            place.release_lock_only();
        }
        self.draft_kept = None;
        self.closed = true;
    }

    /// Retry any `move_to` target that was deferred while the local store was unreadable.
    /// Installs `pending_rebind` only on positive `Confirmed` continuity; closes and discards
    /// it on `Departed`; keeps waiting on `Deferred`.
    fn finish_pending_rebind(&mut self) {
        if self.closed {
            self.pending_rebind = None;
            return;
        }
        let Some(target) = self.pending_rebind.clone() else {
            return;
        };
        let Some(drafts) = &mut self.drafts else {
            self.pending_rebind = None;
            self.source = target;
            self.came_back();
            self.open_window();
            return;
        };
        match drafts.held_again() {
            crate::live_draft::RebindContinuity::Confirmed => {
                self.pending_rebind = None;
                self.source = target;
                self.came_back();
                self.open_window();
            }
            crate::live_draft::RebindContinuity::Departed => {
                self.close_departed();
            }
            crate::live_draft::RebindContinuity::Deferred => {}
        }
    }

    /// The app is being left and may be killed: what the server has not taken is kept as a draft,
    /// and everything typed goes into the outbox, both on the disk when this returns. The draft
    /// goes first. A replica in the middle of a round takes an edit only after it, and a server
    /// that does not answer makes that longer than a phone gives an app that was left.
    pub fn suspend(&mut self) {
        self.suspend_draft();
        self.suspend_push();
    }

    /// Pass 1 of [`Self::suspend`]: keep the draft on disk without waiting on the replica's writer
    /// thread.
    pub(crate) fn suspend_draft(&mut self) {
        if self.is_departed_or_closed() {
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            return;
        }
        self.keep_owed(Keep::Now);
    }

    /// Pass 2 of [`Self::suspend`]: hand any pending local edits over to the outbox and refresh
    /// the draft so it names the new commit. If another edit arrived after Pass 1 released this
    /// session's lock, keep its draft before blocking on `push()` (or before returning when that
    /// edit flushed within `OWED_GRACE`).
    pub(crate) fn suspend_push(&mut self) {
        if self.is_departed_or_closed() {
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            return;
        }
        if !self
            .draft_kept
            .is_some_and(|(version, _)| version == self.doc_version)
            && !self.everything_arrived()
            && !self.all_seen_on_disk()
        {
            self.keep_owed(Keep::Now);
        }
        if self.pending_local_edits {
            let _ = self.push(Vec::new());
            // From here on it names the edit: whether that arrived is asked of its commit.
            self.keep_owed(Keep::Now);
        }
    }

    /// The app is in front again. The server may have closed the file meanwhile, and nobody
    /// sees this person's cursor any more.
    pub fn came_back(&mut self) {
        if self.is_departed_or_closed() {
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            return;
        }
        self.away = true;
        self.was_connected = false;
        // What was saved meanwhile is not here yet.
        self.unsaved_since = None;
        self.source.replica.sync_now();
    }

    /// Follow the same file on `source`: the domain's replica was opened anew over the same
    /// file on this disk, with its outbox. Requires positive membership continuity (`Ok(true)`)
    /// before installing a new replica: if the domain departed, closes the session and discards
    /// any draft without touching `self.source`; if the store is temporarily unreadable, defers
    /// rebinding and keeps the existing `self.source` and baseline generation untouched.
    pub fn move_to(&mut self, source: Source) {
        if self.closed {
            return;
        }
        if let Some(drafts) = &mut self.drafts {
            match drafts.held_again() {
                crate::live_draft::RebindContinuity::Confirmed => {
                    self.pending_rebind = None;
                }
                crate::live_draft::RebindContinuity::Departed => {
                    self.close_departed();
                    return;
                }
                crate::live_draft::RebindContinuity::Deferred => {
                    self.pending_rebind = Some(source);
                    return;
                }
            }
        } else {
            self.pending_rebind = None;
        }
        self.source = source;
        self.came_back();
        self.open_window();
    }

    /// The domain is no longer held here: the page hears that its file closed. Its text stays
    /// on the screen. A replica that is closed by now is asked nothing, and nothing new is
    /// written of a domain that may just have been left: the draft from before stays, or went
    /// with the domain.
    pub fn end(&mut self) {
        self.pending_rebind = None;
        if self.closed {
            return;
        }
        if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
            self.close_departed();
            return;
        }
        self.keep_owed(Keep::Now);
        self.draft_place = None;
        self.closed = true;
    }

    /// Ask for this file's rows beside those of every other page open in the domain.
    fn open_window(&self) {
        let base = WindowBase::along(LIVE_SCOPE_VARIABLE);
        let mut units = self
            .source
            .replica
            .window_state(&base)
            .map(|window| window.units)
            .unwrap_or_default();
        if !units.contains(&self.live_key) {
            units.push(self.live_key.clone());
        }
        set_live_window(self.source.replica.as_ref(), &self.live_key, &units);
    }

    fn ask_standing(&self) -> Standing {
        let answer = self.source.replica.remote_query(
            SERVER_QUERY_LIVE_STATUS,
            json!({ "version": 1, "entry_id": self.entry_id }),
        );
        match answer {
            Ok(rows) => {
                let live = rows.first().and_then(|row| row.get("live")?.as_bool());
                if live == Some(true) {
                    Standing::Open
                } else {
                    Standing::Closed
                }
            }
            Err(error) => match extract_server_refusal_code(&error) {
                Some("files_live.not_editor" | "files_live.agent_refused" | "sync.forbidden") => {
                    Standing::NoRole
                }
                Some("files_live.entry_deleted" | "files_live.entry_not_found") => Standing::Closed,
                // Refused for a reason of its own, or not answered: nothing of this person.
                _ => Standing::Unheard,
            },
        }
    }

    /// Whether `code`, which the server refused a command with, says that this person may not edit
    /// the file. Only the server takes a role, and only by saying so.
    fn takes_the_role(&self, code: Option<&str>) -> bool {
        match code {
            Some("files_live.not_editor") => true,
            Some("sync.forbidden") => matches!(self.ask_standing(), Standing::NoRole),
            _ => false,
        }
    }

    /// Keep a draft of what the server has not taken, and let go of it once it has. `true`: nothing
    /// is owed, or a draft of this very text is on the disk.
    fn keep_owed(&mut self, when: Keep) -> bool {
        if self.is_departed_or_closed() {
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            return false;
        }
        let Some(drafts) = self.drafts.clone() else {
            return false;
        };
        // It goes on one ground alone: the server's document has every letter of this one.
        if self.everything_arrived() {
            return self.owes_nothing();
        }
        let since = *self.owed_since.get_or_insert_with(Instant::now);
        // When an unverified draft sits on disk (`draft_place.is_some()` and `draft_kept.is_none()`),
        // retry validation immediately once the store becomes readable, without waiting for a new
        // keystroke or grace window (skipping redundant passive rewrites while still unreadable).
        let unverified_on_disk = self.draft_place.is_some() && self.draft_kept.is_none();
        let pending_verify = unverified_on_disk && !drafts.still_unknown();
        if when == Keep::Looking && unverified_on_disk && !pending_verify {
            return false;
        }
        if when != Keep::Now && !pending_verify {
            let arriving = when != Keep::NotSent
                && self.source.replica.state().link == LinkState::Connected
                && since.elapsed() < OWED_GRACE;
            let fresh = self.draft_kept.is_some_and(|(version, at)| {
                version == self.doc_version || (when == Keep::Looking && at.elapsed() < DRAFT_EVERY)
            });
            if arriving || fresh {
                return false;
            }
        }
        // Look at this disk before claiming a lock file or hex-encoding the full document: if
        // everything has already arrived on disk, nothing is owed and no draft path is touched.
        self.look_at_the_disk();
        if self.all_seen_on_disk() {
            return self.owes_nothing();
        }
        // The words are kept whether or not the outbox can be read: without it only the commits
        // known here are named.
        let replica = &self.source.replica;
        let mut owed: Vec<String> = Vec::new();
        // In the order a commit goes, so that none slips by between the two.
        if let Ok(writes) = replica.row_writes(LIVE_TABLE, &self.entry_id, None) {
            let refused = writes.refused.into_iter().map(|refusal| refusal.commit_id);
            owed.extend(refused.filter(|commit| !self.handled_refused_commits.contains(commit)));
            owed.extend(writes.pending);
        }
        owed.extend(
            replica
                .row_unheard(LIVE_TABLE, &self.entry_id)
                .unwrap_or_default(),
        );
        for commit in self.sent.iter().flat_map(OnItsWay::commits) {
            if !owed.contains(commit) {
                owed.push(commit.clone());
            }
        }
        // Each session gets its own unique, OS-locked draft file so concurrent writers never collide.
        let mut place = match self.draft_place.take() {
            Some(place) => place,
            None => match drafts.claim_new_place(&self.entry_id) {
                Ok(place) => place,
                Err(error) => {
                    if drafts.left() {
                        return false;
                    }
                    tracing::warn!(%error, entry_id = %self.entry_id, "files: a live draft was not kept");
                    return self.draft_was_not_kept();
                }
            },
        };
        let text = self.doc.text();
        let draft = LiveDraft {
            entry_id: self.entry_id.clone(),
            actor: self.source.actor.clone(),
            opened_at_ms: self.opened_at_ms,
            opened_by_actor: self.opened_by_actor.clone(),
            synced_text: self.last_synced_text.clone(),
            ground_is_sure: true,
            sent: self.steps_on_their_way(&text),
            text,
            crdt: hex::encode(self.doc.encode_full_state()),
            commits: owed,
            domain: None,
            membership: None,
            membership_unverified: false,
            ambiguous_owner: false,
        };
        let draft = self.less_what_came_unseen(draft);
        match drafts.save(&mut place, &draft) {
            Ok(SavedDraft::Verified) => {
                self.draft_kept = Some((self.doc_version, Instant::now()));
                self.draft_place = Some(place);
                self.draft_failed = false;
                true
            }
            Ok(SavedDraft::Unverified) => {
                // Keep retrying validation on subsequent ticks without needing a new keystroke;
                // never treat an unverified draft as durably kept.
                self.draft_kept = None;
                self.draft_place = Some(place);
                self.draft_failed = false;
                false
            }
            Err(error) => {
                if drafts.left() {
                    place.release_lock_only();
                    self.draft_kept = None;
                    return false;
                }
                if self.draft_kept.is_some() || place.path().exists() {
                    // One from before is still there; keep holding its lock.
                    self.draft_place = Some(place);
                } else {
                    place.remove();
                }
                tracing::warn!(%error, entry_id = %self.entry_id, "files: a live draft was not kept");
                self.draft_was_not_kept()
            }
        }
    }

    /// The server's document has every letter: no draft is kept, and there is nothing to say.
    fn owes_nothing(&mut self) -> bool {
        self.owed_since = None;
        self.draft_failed = false;
        if let Some(place) = self.draft_place.take() {
            place.remove();
        }
        self.draft_kept = None;
        true
    }

    /// Whether every insertion, deletion, and hold of this session's document is already present
    /// in what [`Self::look_at_the_disk`] has seen for this opening.
    fn all_seen_on_disk(&self) -> bool {
        let Some(seen) = &self.seen else {
            return false;
        };
        self.doc
            .letters()
            .is_some_and(|mine| seen.letters.has(&mine))
    }

    /// `draft` without the edits whose row came to this disk after the page's last look. The line
    /// may be gone and the app killed before the next look, and an edit that the draft calls on its
    /// way is brought once more into a file that others have opened anew. Where the disk does not
    /// answer, only what it has shown before is left out: twice is bad, and lost is worse.
    fn less_what_came_unseen(&self, draft: LiveDraft) -> LiveDraft {
        if self.seen.is_none() {
            return draft;
        }
        // A step for each edit, or none at all where they could not be told apart.
        let there = self.seen_to_have_arrived();
        let less = draft.over_the_first(there, |applied, commit| {
            self.sent[..applied]
                .iter()
                .flat_map(OnItsWay::commits)
                .any(|c| c == commit)
        });
        less.unwrap_or(draft)
    }

    /// Note what the row on this disk has, as long as it is this opening's. The document is read
    /// only for a row newer than the page or an earlier look has seen.
    fn look_at_the_disk(&mut self) {
        let replica = self.source.replica.as_ref();
        let Ok(version) = replica.served_version(LIVE_TABLE, &self.entry_id) else {
            return;
        };
        let before = self.seen.as_ref().and_then(|seen| seen.version);
        if matches!((version, self.row_version), (Some(v), Some(r)) if v <= r)
            || matches!((version, before), (Some(v), Some(b)) if v <= b)
        {
            return;
        }
        let Ok(Some(row)) = read_live_row(replica, &self.entry_id) else {
            return;
        };
        if row.opened_at_ms != self.opened_at_ms || row.opened_by_actor != self.opened_by_actor {
            return;
        }
        let served = LiveCrdtDoc::from_crdt_bytes(&row.crdt).ok();
        if let Some(letters) = served.and_then(|served| served.letters()) {
            self.seen = Some(SeenOnDisk {
                version: row.row_version,
                letters,
            });
        }
    }

    /// How many of the edits on their way, from the first on, have arrived by what this disk has
    /// shown: by the same rule as in [`Self::see_what_is_served`].
    fn seen_to_have_arrived(&self) -> usize {
        let Some(seen) = &self.seen else {
            return 0;
        };
        let there = self.sent.iter().take_while(|edit| {
            Letters::of(&edit.update).is_some_and(|edit| seen.letters.has(&edit))
        });
        there.count()
    }

    /// The person is told: until everything arrived, their last words are on the screen alone.
    fn draft_was_not_kept(&mut self) -> bool {
        self.draft_failed = true;
        if self.refused_code.is_none() {
            self.message = Some(DRAFT_NOT_KEPT_LIVE_MESSAGE.to_owned());
        }
        false
    }

    #[must_use]
    pub fn live_key(&self) -> &str {
        &self.live_key
    }

    #[must_use]
    pub fn entry_id(&self) -> &str {
        &self.entry_id
    }

    #[must_use]
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Whether this session has ended: left, or closed by the server or the domain.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.closed
    }

    #[must_use]
    pub fn role(&self) -> LiveRole {
        self.role
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.doc.text()
    }

    #[must_use]
    pub fn doc_version(&self) -> u64 {
        self.doc_version
    }

    #[must_use]
    pub fn last_applied_edit_id(&self) -> u64 {
        self.last_applied_edit_id
    }

    /// Configures the bounded version history capacity (used by tests exercising `files_live.resync`).
    pub fn set_version_history_cap(&mut self, cap: usize) {
        self.version_history.set_cap(cap);
    }

    #[must_use]
    pub fn push_stats(&self) -> (u64, u64) {
        (self.push_count, self.pushed_crdt_bytes)
    }

    #[must_use]
    pub fn is_dirty(&self) -> bool {
        self.is_dirty_text(&self.doc.text())
    }

    fn is_dirty_text(&self, text: &str) -> bool {
        sha256_content_id(text) != self.base_content_id
    }

    fn note_sent(&mut self, commit: String, update: Vec<u8>) {
        let client = self.doc.doc.client_id();
        let mut edit = OnItsWay {
            before: Vec::new(),
            commit,
            last: Some((client.get(), self.doc.state_vector().get(&client))),
            update,
        };
        // Of more than are told apart the last ones count as one.
        if self.sent.len() >= SENT_KEPT {
            if let Some(before) = self.sent.pop() {
                match yrs::merge_updates_v1([&before.update, &edit.update]) {
                    Ok(both) => {
                        edit.update = both;
                        edit.before = before.before;
                        edit.before.push(before.commit);
                    }
                    Err(_) => self.sent.push(before),
                }
            }
        }
        self.sent.push(edit);
        // The draft on the disk does not name this commit yet.
        self.draft_kept = self.draft_kept.map(|(_, at)| (0, at));
    }

    /// [`Self::sent_over_served`] as a draft has them; `text` is the session's now. While the server
    /// is as it was, one more edit is one more step: to lay all of them again over a large file at
    /// each keystroke would take longer than typing it.
    fn steps_on_their_way(&mut self, text: &str) -> Vec<DraftStep> {
        let commits: Vec<String> = self.sent.iter().map(|edit| edit.commit.clone()).collect();
        // The document is what the server has and these edits, and nothing besides.
        let all_sent = !self.pending_local_edits && self.doc.state_vector() == self.pushed_sv;
        if let (Some(kept), Some((_, known))) = (&mut self.steps, commits.split_last()) {
            if kept.commits == commits {
                return kept.steps.clone();
            }
            let last = &self.sent[known.len()];
            let one_more = kept.commits == known && last.before.is_empty();
            // Of more than are told apart the last ones count as one, and that one has grown.
            let grown = kept.commits.split_last().is_some_and(|(_, k)| k == known)
                && last.before.last() == kept.commits.last();
            if let (true, true, Some((client, clock))) = (all_sent, one_more || grown, last.last) {
                if grown {
                    kept.steps.pop();
                } else {
                    kept.ground = std::mem::take(&mut kept.text);
                }
                let sent = Sent {
                    commit: last.known_commit(),
                    client,
                    clock,
                    text: text.to_owned(),
                };
                kept.steps.extend(LiveDraft::steps_of(
                    &kept.ground,
                    std::slice::from_ref(&sent),
                ));
                kept.text = sent.text;
                kept.commits = commits;
                return kept.steps.clone();
            }
        }
        let sent = self.sent_over_served();
        let steps = LiveDraft::steps_of(&self.last_synced_text, &sent);
        let text_after = |n: usize| {
            let sent = n.checked_sub(1).and_then(|n| sent.get(n));
            sent.map_or(&self.last_synced_text, |sent| &sent.text)
                .clone()
        };
        self.steps = (steps.len() == commits.len()).then(|| Steps {
            ground: text_after(sent.len().saturating_sub(1)),
            text: text_after(sent.len()),
            commits,
            steps: steps.clone(),
        });
        steps
    }

    /// The edits on their way, each with the text it makes over what the server has: the letters
    /// of others are in the ground of all of them, whenever they came. One that cannot be laid
    /// there leaves its letters out of the texts, and then they count as never sent: brought in
    /// once more at worst, and not lost.
    fn sent_over_served(&self) -> Vec<Sent> {
        LiveCrdtDoc::from_crdt_bytes(&self.served)
            .ok()
            .and_then(|served| served.under(&self.sent))
            .map(|(_, sent)| sent)
            .unwrap_or_default()
    }

    /// `crdt` is this opening's document as the server has it now, and its letters are in this
    /// session's. It is what both sides have, whatever is on its way: what others wrote is theirs
    /// from here on, and of this device's edits those have arrived that are in it.
    fn see_what_is_served(&mut self, crdt: Vec<u8>) {
        let news = crdt != self.served;
        if news {
            let Ok(served) = LiveCrdtDoc::from_crdt_bytes(&crdt) else {
                return;
            };
            let Some(letters) = served.letters() else {
                return;
            };
            self.last_synced_text = served.text();
            self.served_content_id = sha256_content_id(&self.last_synced_text);
            self.served = crdt;
            self.steps = None;
            self.arrived = letters;
            self.all_there = None;
            self.seen = None;
        }
        // Also of a document that is as it was: an edit may have brought nothing new to it.
        let (arrived, before) = (&self.arrived, self.sent.len());
        self.sent
            .retain(|edit| !Letters::of(&edit.update).is_some_and(|edit| arrived.has(&edit)));
        if news || self.sent.len() < before {
            // The draft on the disk does not say so yet.
            self.draft_kept = self.draft_kept.map(|(_, at)| (0, at));
        }
    }

    /// Whether every letter of this session is in the server's document, and everything it took
    /// out is out of it.
    fn everything_arrived(&mut self) -> bool {
        if self.pending_local_edits || !self.sent.is_empty() {
            return false;
        }
        match self.all_there {
            Some((version, there)) if version == self.doc_version => there,
            _ => {
                let mine = self.doc.letters();
                let there = mine.is_some_and(|mine| self.arrived.has(&mine));
                self.all_there = Some((self.doc_version, there));
                there
            }
        }
    }

    /// The outbox has nothing more of this file, and not everything has arrived: a replica that
    /// was made anew never had it, or it went another way. What the server does not have is
    /// handed over once more. What it refused waits for the reason to be known.
    fn send_what_is_missing(&mut self) {
        let lately = self
            .sent_again_at
            .is_some_and(|at| at.elapsed() < SEND_AGAIN_EVERY);
        if lately
            || self.role != LiveRole::Editor
            || self.is_departed_or_closed()
            || self.refused_code.is_some()
        {
            return;
        }
        if self.everything_arrived() || self.pending_local_edits {
            return;
        }
        let refused = self.sent.iter().flat_map(OnItsWay::commits).any(|commit| {
            matches!(
                self.source.replica.delivery(commit),
                Ok(keeper_ports::Delivery::Refused(_)) | Err(_)
            )
        });
        if refused {
            return;
        }
        if let Ok(served) = LiveCrdtDoc::from_crdt_bytes(&self.served) {
            self.sent_again_at = Some(Instant::now());
            self.pushed_sv = served.state_vector();
            self.pending_local_edits = true;
            let _ = self.push(Vec::new());
        }
    }

    /// Whether the server had words that are not in the file, and let a save of them that was due
    /// go by. `unsaved`: it can be reached, and its document is not what the file has. This
    /// device's own words count from when they are in that document: before, there was nothing the
    /// server could have saved, and whatever is on its way changes nothing for them. The time counts
    /// from when it had the first of them, as this device saw it; anew after a time without a
    /// connection, or without a look (a device that slept), in which a save may have been made
    /// that is not here yet, and after which the server had no chance to save what it is sent;
    /// and when the clock was set back, or it would count for as long as it was.
    fn save_was_missed(&mut self, now: i64, unsaved: bool) -> bool {
        let slept =
            now.saturating_sub(self.looked_at) > FILES_LIVE_LIMITS.checkpoint_interval_ms as i64;
        let set_back = now < self.looked_at;
        self.looked_at = now;
        if !unsaved || slept || set_back {
            self.unsaved_since = None;
        }
        if unsaved && self.unsaved_since.is_none() {
            self.unsaved_since = Some(now);
        }
        self.unsaved_since
            .is_some_and(|since| now.saturating_sub(since) > SAVE_MISSED_MS)
    }

    /// The commits of this file that wait for the server, or that it took and whose row is not
    /// back. `None`: it cannot be read. Of what has arrived this says nothing: see [`Letters`].
    fn on_their_way(&self) -> Option<Vec<String>> {
        let replica = &self.source.replica;
        let mut waiting = replica
            .row_writes(LIVE_TABLE, &self.entry_id, None)
            .ok()?
            .pending;
        waiting.extend(replica.row_unheard(LIVE_TABLE, &self.entry_id).ok()?);
        Some(waiting)
    }

    /// How many edits of this file have not arrived, by the letters of the server's document
    /// ([`Letters`]) or because their commits are on their way. One, when that cannot be read:
    /// what is not known may be waiting.
    fn outbox_pending(&self) -> u32 {
        self.on_their_way().map_or(1, |mut waiting| {
            for commit in self.sent.iter().flat_map(OnItsWay::commits) {
                if !waiting.contains(commit) {
                    waiting.push(commit.clone());
                }
            }
            u32::try_from(waiting.len()).unwrap_or(u32::MAX)
        })
    }

    /// Applies local UTF-16 splices against the current `doc_version` (convenience wrapper over
    /// [`Self::edit_at`]).
    pub fn edit(&mut self, splices: &[LiveTextSplice], flush: bool) -> LiveEditAnswer {
        self.edit_at(None, 0, splices, flush)
    }

    /// [`Self::edit_by`] of a caller that names no writer.
    pub fn edit_at(
        &mut self,
        base_version: Option<u64>,
        client_edit_id: u64,
        splices: &[LiveTextSplice],
        flush: bool,
    ) -> LiveEditAnswer {
        self.edit_by(None, base_version, client_edit_id, splices, flush)
    }

    /// Edit `client_edit_id` of `writer` is in the document: of that writer alone, for two
    /// windows count by themselves.
    fn note_applied(&mut self, writer: Option<&str>, client_edit_id: u64) {
        let Some(writer) = writer else {
            self.last_applied_edit_id = self.last_applied_edit_id.max(client_edit_id);
            return;
        };
        let held = self.applied.entry(writer.to_owned()).or_default();
        *held = (*held).max(client_edit_id);
        self.writers.retain(|heard| heard != writer);
        self.writers.push_back(writer.to_owned());
        while self.writers.len() > WRITERS_KEPT {
            if let Some(oldest) = self.writers.pop_front() {
                self.applied.remove(&oldest);
            }
        }
    }

    /// Whether every act an edit names is in the text already; not of one that names none.
    fn has_all(&self, holds: &BTreeMap<String, u64>) -> bool {
        let held = self.doc.holds();
        let mut named = holds.iter().filter(|(_, last)| **last > 0).peekable();
        named.peek().is_some()
            && named.all(|(window, last)| held.get(window).is_some_and(|held| held >= last))
    }

    /// How many windows have the page open: what one of them writes is news to the others.
    pub fn set_windows(&mut self, windows: usize) {
        self.windows = windows;
    }

    fn tell_the_other_windows(&mut self) {
        if self.windows > 1 {
            self.text_seq = self.text_seq.saturating_add(1);
        }
    }

    /// Another window opens the page over this session. `None`: the session is of no use to it
    /// any more, and it opens the file by itself.
    pub fn join_again(&mut self, unsaved: Option<LiveUnsavedDraft>) -> Option<LiveJoinAnswer> {
        let _ = self.sync_from_replica(now_ms());
        if self.closed || self.role == LiveRole::None || self.refused_code.is_some() {
            return None;
        }
        if let Some(draft) = unsaved.filter(|_| self.role == LiveRole::Editor) {
            let current = self.doc.text();
            let splices = merge_texts(self.page, &draft.base_text, &draft.draft_text, &current);
            if !splices.is_empty() {
                if !self.edit(&splices, true).accepted {
                    return Some(self.hand_over_refused());
                }
                self.doc.stop_undo_capture();
            }
        }
        Some(self.join_answer())
    }

    /// The words handed over with the question to join did not go in: with them the file is larger
    /// than a live one may be. Not live, so whoever asked keeps them and goes on alone.
    fn hand_over_refused(&self) -> LiveJoinAnswer {
        LiveJoinAnswer {
            status: LiveJoinStatus::TooLarge,
            role: LiveRole::None,
            live_key: None,
            text: None,
            base_revision: None,
            can_undo: false,
            can_redo: false,
            no_eligible_writer: false,
            peers: Vec::new(),
            doc_version: 0,
            applied: BTreeMap::new(),
            holds: None,
            opening: None,
            message: Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned()),
            ..self.join_answer()
        }
    }

    /// One of several windows leaves: the others keep the page, and it takes the text with it.
    pub fn hand_over(&mut self) -> LiveLeaveAnswer {
        let _ = self.flush_now();
        let text = self.doc.text();
        let dirty = self.is_dirty_text(&text);
        LiveLeaveAnswer {
            saved_text: if dirty {
                self.last_checkpointed_text.clone()
            } else {
                text.clone()
            },
            text,
            dirty,
            closed: false,
            message: None,
        }
    }

    /// Applies local UTF-16 splices anchored at `base_version` with full atomic pre-validation
    /// (review Findings 1 & 2):
    /// - If `base_version` is `Some(bv)` and `bv` is no longer in the bounded version history,
    ///   refuses with `files_live.resync` and returns the authoritative `(doc_version, text)`.
    /// - If `bv < self.doc_version`, rebases `splices` from `bv`'s text onto the present document
    ///   using [`compute_three_way_splices`] and returns `text: Some(merged_text)`.
    /// - Validates EVERY splice and the 512 KiB UTF-8 byte bound BEFORE mutating `self.doc` so
    ///   a refusal never partially applies splices or rolls back an earlier undo batch.
    pub fn edit_by(
        &mut self,
        writer: Option<&str>,
        base_version: Option<u64>,
        client_edit_id: u64,
        splices: &[LiveTextSplice],
        flush: bool,
    ) -> LiveEditAnswer {
        self.edit_holding(
            writer,
            base_version,
            client_edit_id,
            splices,
            &BTreeMap::new(),
            flush,
        )
    }

    /// [`Self::edit_by`], with which of the page's own acts the text holds then. That goes into
    /// the document in this same call, before anything is pushed or kept: whatever is on a disk
    /// has both, or neither.
    pub fn edit_holding(
        &mut self,
        writer: Option<&str>,
        base_version: Option<u64>,
        client_edit_id: u64,
        splices: &[LiveTextSplice],
        holds: &BTreeMap<String, u64>,
        flush: bool,
    ) -> LiveEditAnswer {
        if self.role != LiveRole::Editor || self.is_departed_or_closed() {
            // Closed is not forbidden: whoever hears of it may open the file again.
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            let code = match (self.role, self.refused_code.as_deref()) {
                (LiveRole::Reader, _) | (LiveRole::None, None) => "files_live.not_editor",
                (_, Some(code)) => code,
                (LiveRole::Editor, None) => "files_live.not_open",
            };
            let msg = if self.role == LiveRole::Reader {
                READ_ONLY_LIVE_MESSAGE.to_owned()
            } else {
                refusal_sentence(code).to_owned()
            };
            return LiveEditAnswer {
                doc_version: self.doc_version,
                last_applied_edit_id: self.last_applied_edit_id,
                applied: self.applied.clone(),
                accepted: false,
                text: Some(self.doc.text()),
                dirty: self.is_dirty(),
                can_undo: self.doc.can_undo(),
                can_redo: self.doc.can_redo(),
                flushed: false,
                outbox_pending: self.outbox_pending(),
                refused_code: Some(code.to_owned()),
                message: Some(msg),
            };
        }
        if !splices.is_empty() && self.has_all(holds) {
            // An edit nobody waited for any longer, behind the one that brought the same acts:
            // it is in the text, which the call below cannot know of an edit it does not see.
            self.note_applied(writer, client_edit_id);
            let mut answer =
                self.edit_holding(writer, None, client_edit_id, &[], &BTreeMap::new(), flush);
            answer.text = Some(self.doc.text());
            return answer;
        }

        let mut rebased_reply_text: Option<String> = None;

        if !splices.is_empty() {
            let needs_rebase = match base_version {
                None => false,
                Some(bv) if bv == self.doc_version => false,
                Some(bv) => {
                    if !self.version_history.contains(bv) {
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(self.doc.text()),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some(RESYNC_CODE.to_owned()),
                            message: Some(refusal_sentence(RESYNC_CODE).to_owned()),
                        };
                    }
                    true
                }
            };

            if needs_rebase {
                let bv = base_version.unwrap_or(self.doc_version);
                let Some(base_text) = self.version_history.text_at(bv) else {
                    return LiveEditAnswer {
                        doc_version: self.doc_version,
                        last_applied_edit_id: self.last_applied_edit_id,
                        applied: self.applied.clone(),
                        accepted: false,
                        text: Some(self.doc.text()),
                        dirty: self.is_dirty(),
                        can_undo: self.doc.can_undo(),
                        can_redo: self.doc.can_redo(),
                        flushed: false,
                        outbox_pending: self.outbox_pending(),
                        refused_code: Some(RESYNC_CODE.to_owned()),
                        message: Some(refusal_sentence(RESYNC_CODE).to_owned()),
                    };
                };
                // Validate ALL splices against `base_text` atomically before any mutation.
                match apply_splices_to_str(&base_text, splices) {
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            domain = %self.source.database,
                            entry_id = %self.entry_id,
                            "live edit splice refused on base_version {bv}: {err}"
                        );
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(self.doc.text()),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.invalid_request".to_owned()),
                            message: Some(
                                refusal_sentence("files_live.invalid_request").to_owned(),
                            ),
                        };
                    }
                };
                let current_text = self.doc.text();
                // Carried over what was changed since, not found again in the texts.
                let rebased = self.version_history.carry(bv, splices).unwrap_or_default();
                let post_text = match apply_splices_to_str(&current_text, &rebased) {
                    Ok(t) => t,
                    Err(_) => {
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(current_text),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.invalid_request".to_owned()),
                            message: Some(
                                refusal_sentence("files_live.invalid_request").to_owned(),
                            ),
                        };
                    }
                };
                if post_text.len() > FILES_LIVE_LIMITS.max_bytes {
                    return LiveEditAnswer {
                        doc_version: self.doc_version,
                        last_applied_edit_id: self.last_applied_edit_id,
                        applied: self.applied.clone(),
                        accepted: false,
                        text: Some(current_text),
                        dirty: self.is_dirty(),
                        can_undo: self.doc.can_undo(),
                        can_redo: self.doc.can_redo(),
                        flushed: false,
                        outbox_pending: self.outbox_pending(),
                        refused_code: Some("files_live.too_large".to_owned()),
                        message: Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned()),
                    };
                }
                if !rebased.is_empty() {
                    if let Err(err) = self.doc.apply_local_splices(&rebased) {
                        tracing::warn!(
                            domain = %self.source.database,
                            entry_id = %self.entry_id,
                            "live rebased edit refused: {err}"
                        );
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(self.doc.text()),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.invalid_request".to_owned()),
                            message: Some(
                                refusal_sentence("files_live.invalid_request").to_owned(),
                            ),
                        };
                    }
                }
                self.approx_utf8_len = post_text.len();
                self.new_version(ops_of_splices(
                    current_text.encode_utf16().count(),
                    &rebased,
                ));
                self.note_applied(writer, client_edit_id);
                self.doc.note_holds(&self.source.client, holds);
                self.tell_the_other_windows();
                rebased_reply_text = Some(post_text);
                self.pending_local_edits = true;
                if self.last_edit_at.is_none() {
                    self.last_edit_at = Some(Instant::now());
                }
            } else {
                // Fast path (`base_version == self.doc_version` or `None`):
                // Check size & ALL splice bounds BEFORE any mutation to `self.doc` (Finding 2).
                let added_bytes: usize = splices.iter().map(|s| s.insert.len()).sum();
                let removed_u16: usize = splices
                    .iter()
                    .map(|s| s.to.saturating_sub(s.from) as usize)
                    .sum();
                let near_limit =
                    self.approx_utf8_len.saturating_add(added_bytes) > FILES_LIVE_LIMITS.max_bytes;
                if near_limit {
                    let current_text = self.doc.text();
                    self.approx_utf8_len = current_text.len();
                    let post_text = match apply_splices_to_str(&current_text, splices) {
                        Ok(t) => t,
                        Err(err) => {
                            tracing::warn!(
                                domain = %self.source.database,
                                entry_id = %self.entry_id,
                                "live edit splice refused: {err}"
                            );
                            return LiveEditAnswer {
                                doc_version: self.doc_version,
                                last_applied_edit_id: self.last_applied_edit_id,
                                applied: self.applied.clone(),
                                accepted: false,
                                text: Some(current_text),
                                dirty: self.is_dirty(),
                                can_undo: self.doc.can_undo(),
                                can_redo: self.doc.can_redo(),
                                flushed: false,
                                outbox_pending: self.outbox_pending(),
                                refused_code: Some("files_live.invalid_request".to_owned()),
                                message: Some(
                                    refusal_sentence("files_live.invalid_request").to_owned(),
                                ),
                            };
                        }
                    };
                    if post_text.len() > FILES_LIVE_LIMITS.max_bytes {
                        // Refused cleanly BEFORE touching `self.doc` — older undo batch intact!
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(current_text),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.too_large".to_owned()),
                            message: Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned()),
                        };
                    }
                    if let Err(err) = self.doc.apply_local_splices(splices) {
                        tracing::warn!(
                            domain = %self.source.database,
                            entry_id = %self.entry_id,
                            "live edit splice refused: {err}"
                        );
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(self.doc.text()),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.invalid_request".to_owned()),
                            message: Some(
                                refusal_sentence("files_live.invalid_request").to_owned(),
                            ),
                        };
                    }
                    self.approx_utf8_len = post_text.len();
                } else {
                    // Below 512 KiB even in worst case: `apply_local_splices` validates ALL
                    // splices upfront in Phase 1 before mutating anything!
                    if let Err(err) = self.doc.apply_local_splices(splices) {
                        tracing::warn!(
                            domain = %self.source.database,
                            entry_id = %self.entry_id,
                            "live edit splice refused: {err}"
                        );
                        return LiveEditAnswer {
                            doc_version: self.doc_version,
                            last_applied_edit_id: self.last_applied_edit_id,
                            applied: self.applied.clone(),
                            accepted: false,
                            text: Some(self.doc.text()),
                            dirty: self.is_dirty(),
                            can_undo: self.doc.can_undo(),
                            can_redo: self.doc.can_redo(),
                            flushed: false,
                            outbox_pending: self.outbox_pending(),
                            refused_code: Some("files_live.invalid_request".to_owned()),
                            message: Some(
                                refusal_sentence("files_live.invalid_request").to_owned(),
                            ),
                        };
                    }
                    self.approx_utf8_len = self
                        .approx_utf8_len
                        .saturating_add(added_bytes)
                        .saturating_sub(removed_u16);
                }

                let scripts = splices.iter().map(script_of_splice).collect();
                self.doc_version = self.doc_version.saturating_add(1);
                self.note_applied(writer, client_edit_id);
                self.doc.note_holds(&self.source.client, holds);
                self.tell_the_other_windows();
                self.version_history
                    .push(self.doc_version, Change::Exact(scripts));
                self.pending_local_edits = true;
                if self.last_edit_at.is_none() {
                    self.last_edit_at = Some(Instant::now());
                }
            }
        } else {
            // A call without an edit applies none. A window that names no writer has always
            // counted them.
            if writer.is_none() {
                self.note_applied(None, client_edit_id);
            }
            // It says nothing of a text it did not bring; what nobody asks for any more may go.
            let done: BTreeMap<String, u64> = self
                .doc
                .holds_of(&self.source.client)
                .into_keys()
                .filter(|window| holds.get(window) == Some(&0))
                .map(|window| (window, 0))
                .collect();
            if !done.is_empty() {
                self.doc.note_holds(&self.source.client, &done);
                self.pending_local_edits = true;
            }
        }

        let due = flush
            || self.coalesce_window.is_zero()
            || self
                .last_edit_at
                .is_some_and(|t| t.elapsed() >= self.coalesce_window);
        let flushed = if due && self.pending_local_edits {
            self.flush_now().is_ok()
        } else {
            false
        };

        let dirty = if self.approx_utf8_len != self.last_checkpointed_text.len() {
            true
        } else {
            self.is_dirty()
        };

        LiveEditAnswer {
            doc_version: self.doc_version,
            last_applied_edit_id: self.last_applied_edit_id,
            applied: self.applied.clone(),
            accepted: true,
            text: rebased_reply_text,
            dirty,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            flushed,
            outbox_pending: self.outbox_pending(),
            refused_code: self.refused_code.clone(),
            message: self.message.clone(),
        }
    }

    /// Flushes coalesced edits if the coalesce window has elapsed.
    pub fn flush_if_due(&mut self) -> bool {
        if !self.pending_local_edits
            || self.role != LiveRole::Editor
            || self.is_departed_or_closed()
        {
            return false;
        }
        let due = self.coalesce_window.is_zero()
            || self
                .last_edit_at
                .is_some_and(|t| t.elapsed() >= self.coalesce_window);
        if due {
            self.flush_now().is_ok()
        } else {
            false
        }
    }

    /// Immediately encodes and enqueues the incremental Yjs delta since `self.pushed_sv` into
    /// the Syncular outbox as a sparse `files_live` CRDT patch (`{ id, crdt }`, no `base_version`).
    pub fn flush_now(&mut self) -> Result<usize, String> {
        let pushed = self.push(Vec::new());
        self.keep_owed(if pushed.is_ok() {
            Keep::Flushed
        } else {
            Keep::NotSent
        });
        pushed
    }

    /// [`Self::flush_now`], the new commit standing in for `earlier` ones.
    fn push(&mut self, earlier: Vec<String>) -> Result<usize, String> {
        if self.role != LiveRole::Editor || self.is_departed_or_closed() {
            return Ok(0);
        }
        let delta = self.doc.encode_delta_since(&self.pushed_sv);
        self.pending_local_edits = false;
        self.last_edit_at = None;
        if is_empty_yjs_update(&delta) {
            return Ok(0);
        }
        if delta.len() > FILES_LIVE_LIMITS.crdt_max_bytes {
            self.refused_code = Some("files_live.too_large".to_owned());
            self.message = Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned());
            return Err("files_live.too_large".to_owned());
        }
        let mut values = Map::new();
        values.insert("id".to_owned(), Value::from(self.entry_id.clone()));
        values.insert("crdt".to_owned(), json!({ "$bytes": hex::encode(&delta) }));
        let op = RowOp::Patch {
            table: LIVE_TABLE.to_owned(),
            values,
            base_version: None,
        };
        let commit_res = if earlier.is_empty() {
            self.source.replica.mutate(vec![op])
        } else {
            self.source.replica.mutate_superseding(vec![op], earlier)
        };
        match commit_res {
            Ok(commit) => {
                let len = delta.len();
                self.note_sent(commit, delta);
                self.pushed_sv = self.doc.state_vector();
                self.push_count = self.push_count.saturating_add(1);
                self.pushed_crdt_bytes = self.pushed_crdt_bytes.saturating_add(len as u64);
                tracing::debug!(
                    domain = %self.source.database,
                    entry_id = %self.entry_id,
                    delta_bytes = len,
                    "enqueued live file crdt delta"
                );
                self.source.replica.sync_now();
                Ok(len)
            }
            Err(err) => {
                // If local row disappeared (closed while offline), trigger recovery when online.
                let msg = err.to_string();
                if msg.contains("sync.row_missing") {
                    self.pending_local_edits = true;
                    self.recover_reopened_row(Vec::new())?;
                    return if self.pending_local_edits {
                        Err(msg)
                    } else {
                        Ok(0)
                    };
                }
                self.pending_local_edits = true;
                Err(msg)
            }
        }
    }

    /// Undoes ONLY this person's own latest edit batch and flushes the delta immediately.
    pub fn undo(&mut self) -> (bool, String) {
        if self.role != LiveRole::Editor || self.closed {
            return (false, self.doc.text());
        }
        let changed = self.doc.undo();
        let text = self.doc.text();
        if changed {
            self.new_version(Vec::new());
            self.tell_the_other_windows();
            self.pending_local_edits = true;
            let _ = self.flush_now();
        }
        self.approx_utf8_len = text.len();
        (changed, text)
    }

    /// Redoes ONLY this person's own undone edit batch and flushes the delta immediately.
    pub fn redo(&mut self) -> (bool, String) {
        if self.role != LiveRole::Editor || self.closed {
            return (false, self.doc.text());
        }
        let changed = self.doc.redo();
        let text = self.doc.text();
        if changed {
            self.new_version(Vec::new());
            self.tell_the_other_windows();
            self.pending_local_edits = true;
            let _ = self.flush_now();
        }
        self.approx_utf8_len = text.len();
        (changed, text)
    }

    /// Send what this device has, and wait a while for the server to take it: whether it took all
    /// of it. What cannot be known was not taken.
    fn deliver(&mut self, wait: Duration) -> bool {
        let start = Instant::now();
        let _ = self.flush_now();
        self.wait_for_outbox_drain(wait);
        // What came back refused is sent anew by this.
        let _ = self.sync_from_replica(now_ms());
        if !self.took_all() {
            self.wait_for_outbox_drain(wait.saturating_sub(start.elapsed()));
            let _ = self.sync_from_replica(now_ms());
        }
        self.took_all()
    }

    fn took_all(&self) -> bool {
        !self.pending_local_edits && self.refused_code.is_none() && self.sent.is_empty()
    }

    /// What the file holds: the drive's row says it, or, when that row is not on this device,
    /// what the server wrote of it into the live row. `None`: it cannot be read.
    fn in_the_file(&self) -> Option<FileContent> {
        read_file_content(self.source.replica.as_ref(), &self.entry_id)
            .ok()
            .map(|file| {
                file.unwrap_or_else(|| FileContent {
                    revision: self.base_revision.clone(),
                    content_id: self.base_content_id.clone(),
                })
            })
    }

    /// Sends the local edits, waits briefly for their delivery, and asks the server to save the
    /// live file through `files.put`.
    ///
    /// The answer is what the file holds, and not what this device has. `checkpointed`: the
    /// server had taken everything written here, and the drive's row names a text this page had
    /// since. `dirty`: the text answered is not what that row names.
    pub fn checkpoint(&mut self) -> Result<LiveCheckpointAnswer, String> {
        if self.role != LiveRole::Editor {
            return Err(refusal_sentence("files_live.not_editor").to_owned());
        }
        if self.is_departed_or_closed() {
            if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
                self.close_departed();
            }
            return Err(refusal_sentence("files_live.not_open").to_owned());
        }
        let taken = self.deliver(DEFAULT_SYNC_WAIT);
        if self.role != LiveRole::Editor {
            return Err(ROLE_LOST_LIVE_MESSAGE.to_owned());
        }

        let prev_rev = self.base_revision.clone();
        match self.ask_checkpoint() {
            Ok(()) => {
                let mut answer = self.after_checkpoint(taken);
                answer.merged_outside = answer.base_revision != prev_rev && !prev_rev.is_empty();
                Ok(answer)
            }
            Err(err) => {
                let code = extract_server_refusal_code(&err);
                if self.takes_the_role(code) {
                    self.role = LiveRole::None;
                    self.refused_code = Some("files_live.not_editor".to_owned());
                    self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                    return Err(ROLE_LOST_LIVE_MESSAGE.to_owned());
                }
                if code == Some("files_live.entry_deleted") {
                    self.refused_code = Some("files_live.entry_deleted".to_owned());
                    self.message = Some(ENTRY_DELETED_LIVE_MESSAGE.to_owned());
                    return Err(ENTRY_DELETED_LIVE_MESSAGE.to_owned());
                }
                if code == Some("files_live.not_open") {
                    // Row was closed while we were editing: reopen, merge local diff, checkpoint!
                    if self.recover_reopened_row(Vec::new()).is_ok() {
                        let taken = self.deliver(DEFAULT_SYNC_WAIT);
                        if self.ask_checkpoint().is_ok() {
                            let mut answer = self.after_checkpoint(taken);
                            answer.merged_outside = true;
                            return Ok(answer);
                        }
                    }
                }
                if matches!(err, ReplicaError::Unheard { .. } | ReplicaError::NotSyncing) {
                    self.message = Some(OFFLINE_LIVE_MESSAGE.to_owned());
                    return Err(OFFLINE_LIVE_MESSAGE.to_owned());
                }
                Err(code
                    .map(refusal_sentence)
                    .unwrap_or("Could not save live changes to the drive.")
                    .to_owned())
            }
        }
    }

    fn ask_checkpoint(&self) -> Result<(), ReplicaError> {
        let req_id = Ulid::new().to_string();
        self.source
            .replica
            .remote_command(
                SERVER_CMD_LIVE_CHECKPOINT,
                &req_id,
                live_command_envelope(&req_id, json!({ "entry_id": self.entry_id })),
            )
            .map(|_| ())
    }

    /// The server saved the live file. Look at what the file holds then; `taken`: the server had
    /// everything of this device when it was asked.
    fn after_checkpoint(&mut self, taken: bool) -> LiveCheckpointAnswer {
        // Every text since the server took all of this device's: each has all of it in it.
        let mut texts = HashSet::from([sha256_content_id(&self.doc.text())]);
        self.source.replica.sync_now();
        let start = Instant::now();
        let (in_file, text, same) = loop {
            let _ = self.sync_from_replica(now_ms());
            let text = self.doc.text();
            let content_id = sha256_content_id(&text);
            let in_file = self.in_the_file().filter(|file| {
                taken && (file.content_id == content_id || texts.contains(&file.content_id))
            });
            let same = in_file
                .as_ref()
                .is_some_and(|file| file.content_id == content_id);
            texts.insert(content_id);
            // Somebody else may write on and on: the text need not meet the file at all.
            let wait = if in_file.is_some() {
                TEXT_WAIT
            } else {
                FILE_ROW_WAIT
            };
            if same || !taken || start.elapsed() >= wait {
                break (in_file, text, same);
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        self.checkpoint_at_ms = Some(now_ms());
        self.unsaved_since = None;
        self.no_eligible_writer = false;
        if self.message.as_deref() == Some(NO_ELIGIBLE_WRITER_MESSAGE) {
            self.message = None;
        }
        let checkpointed = in_file.is_some();
        if let Some(file) = in_file {
            self.base_revision = file.revision;
            self.base_content_id = file.content_id;
        }
        if same {
            self.last_checkpointed_text = text.clone();
        }
        LiveCheckpointAnswer {
            checkpointed,
            merged_outside: false,
            base_revision: self.base_revision.clone(),
            text,
            doc_version: self.doc_version,
            last_applied_edit_id: self.last_applied_edit_id,
            applied: self.applied.clone(),
            dirty: !same,
            no_eligible_writer: false,
            message: self.message.clone(),
        }
    }

    /// Publishes or clears this client's ephemeral cursor/selection presence on `files_live:{live_key}`.
    pub fn set_presence(&mut self, anchor: Option<u32>, head: Option<u32>) -> bool {
        if self.is_departed_or_closed() {
            return false;
        }
        self.last_presence = Some((anchor, head));
        let names = directory_names(self.source.replica.as_ref());
        let display_name = actor_display_name(&names, &self.source.actor, &self.source.actor);
        let doc = LivePresenceDoc {
            actor_id: self.source.actor.clone(),
            client_id: self.source.client.clone(),
            display_name,
            anchor,
            head,
            updated_at_ms: now_ms(),
        };
        let Ok(value) = serde_json::to_value(&doc) else {
            return false;
        };
        if value.to_string().len() > FILES_LIVE_LIMITS.presence_max_bytes {
            return false;
        }
        let scope_key = live_presence_scope_key(&self.live_key);
        self.source
            .replica
            .set_presence(&scope_key, Some(value))
            .is_ok()
    }

    /// Reads other peers currently present on `files_live:{live_key}`, resolving each person's
    /// display name from the domain's directory (`actors`).
    #[must_use]
    pub fn peers(&self) -> Vec<LivePeerVm> {
        let scope_key = live_presence_scope_key(&self.live_key);
        let Ok(raw_peers) = self.source.replica.presence(&scope_key) else {
            return Vec::new();
        };
        let names = directory_names(self.source.replica.as_ref());
        let mut out = Vec::new();
        for peer in raw_peers {
            if peer.actor_id == self.source.actor && peer.client_id == self.source.client {
                continue;
            }
            let fallback_name = peer
                .doc
                .get("display_name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let display_name = actor_display_name(&names, &peer.actor_id, fallback_name);
            let anchor = peer
                .doc
                .get("anchor")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let head = peer
                .doc
                .get("head")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let updated_at_ms = peer
                .doc
                .get("updated_at_ms")
                .and_then(Value::as_i64)
                .unwrap_or_default();
            out.push(LivePeerVm {
                actor_id: peer.actor_id,
                client_id: peer.client_id,
                display_name,
                anchor,
                head,
                updated_at_ms,
            });
        }
        out.sort_by(|a, b| {
            a.actor_id
                .cmp(&b.actor_id)
                .then_with(|| a.client_id.cmp(&b.client_id))
        });
        out
    }

    /// Polls the SQLite replica for remote CRDT merges, outside-change merges, outbox refusals,
    /// role revocation, `no_eligible_writer`, and presence updates.
    pub fn sync_from_replica(&mut self, current_ms: i64) -> LiveSyncSnapshot {
        self.finish_pending_rebind();
        if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
            self.close_departed();
        }
        if self.closed {
            self.draft_place = None;
            let current_text = self.doc.text();
            let dirty = self.is_dirty_text(&current_text);
            return LiveSyncSnapshot {
                doc_version: self.doc_version,
                last_applied_edit_id: self.last_applied_edit_id,
                applied: self.applied.clone(),
                text_changed: false,
                text_seq: self.text_seq,
                text: current_text,
                base_revision: self.base_revision.clone(),
                dirty,
                role: self.role,
                can_undo: self.doc.can_undo(),
                can_redo: self.doc.can_redo(),
                no_eligible_writer: self.no_eligible_writer,
                link_state: link_state_word(self.source.replica.state().link).to_owned(),
                outbox_pending: 0,
                peers: Vec::new(),
                refused_code: self.refused_code.clone(),
                message: self.message.clone(),
                closed: true,
                role_lost: false,
            };
        }
        // Flush any due coalesced edits before reading state.
        let _ = self.flush_if_due();

        let replica_state = self.source.replica.state();
        let mut text_changed = false;
        let mut role_lost = false;
        let connected = replica_state.link == LinkState::Connected;
        if connected && !self.was_connected {
            // A cursor lives as long as its connection.
            self.away = true;
            if let Some((anchor, head)) = self.last_presence {
                self.set_presence(anchor, head);
            }
        }
        self.was_connected = connected;

        // Check outbox refusals for this live row.
        if let Ok(writes) = self
            .source
            .replica
            .row_writes(LIVE_TABLE, &self.entry_id, None)
        {
            let mut needs_reopen = Vec::new();
            for refusal in &writes.refused {
                if self.handled_refused_commits.contains(&refusal.commit_id) {
                    continue;
                }
                let code = if refusal.rejection.message.starts_with("files_live.") {
                    refusal.rejection.message.as_str()
                } else {
                    refusal.rejection.code.as_str()
                };
                let standing = matches!(code, "sync.forbidden" | "sync.scope_revoked")
                    .then(|| self.ask_standing());
                match code {
                    // The scope went with the closed file, not with the role.
                    _ if matches!(standing, Some(Standing::Open | Standing::Closed)) => {
                        self.handled_refused_commits
                            .insert(refusal.commit_id.clone());
                        needs_reopen.push(refusal.commit_id.clone());
                    }
                    // No answer: the refusal stands, and is asked about again.
                    _ if matches!(standing, Some(Standing::Unheard)) => {}
                    "files_live.not_editor" | "sync.forbidden" | "sync.scope_revoked" => {
                        self.handled_refused_commits
                            .insert(refusal.commit_id.clone());
                        if self.role == LiveRole::Editor {
                            self.role = LiveRole::None;
                            role_lost = true;
                        }
                        self.refused_code = Some("files_live.not_editor".to_owned());
                        self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                    }
                    // Its row went while the edit was on its way, or before.
                    "sync.row_missing" | "sync.row_deleted" | "files_live.open_via_command" => {
                        self.handled_refused_commits
                            .insert(refusal.commit_id.clone());
                        needs_reopen.push(refusal.commit_id.clone());
                    }
                    "files_live.too_large" => {
                        self.handled_refused_commits
                            .insert(refusal.commit_id.clone());
                        self.refused_code = Some("files_live.too_large".to_owned());
                        self.message = Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned());
                    }
                    _ => {
                        self.handled_refused_commits
                            .insert(refusal.commit_id.clone());
                        self.refused_code = Some(code.to_owned());
                        self.message = Some(refusal_sentence(code).to_owned());
                    }
                }
            }
            if !needs_reopen.is_empty()
                && self.role == LiveRole::Editor
                && replica_state.link == LinkState::Connected
            {
                if let Ok(changed) = self.recover_reopened_row(needs_reopen) {
                    text_changed |= changed;
                }
            }
        }

        // Check if our `files_live` scope unit was revoked by the server (e.g. role downgraded
        // to none while connected).
        // Until it is known, or on its way here, a missing row says nothing.
        let mut unsettled = false;
        if replica_state.link == LinkState::Connected && self.refused_code.is_none() {
            let base = WindowBase::along(LIVE_SCOPE_VARIABLE);
            if let Ok(revoked) = self.source.replica.revoked_units(&base) {
                let standing = revoked
                    .contains(&self.live_key)
                    .then(|| self.ask_standing());
                match standing {
                    // The rows below say so too: they went with the scope.
                    None | Some(Standing::Closed) => {}
                    Some(Standing::Unheard) => unsettled = true,
                    Some(Standing::Open) => {
                        self.open_window();
                        unsettled = true;
                    }
                    Some(Standing::NoRole) => {
                        if self.role == LiveRole::Editor {
                            self.role = LiveRole::None;
                            role_lost = true;
                        }
                        self.refused_code = Some("files_live.not_editor".to_owned());
                        self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                    }
                }
            }
        }

        // Asked before the row is read: what has left the outbox by now is in the row, if it is to
        // come at all.
        let nothing_waits = self
            .on_their_way()
            .is_some_and(|waiting| waiting.is_empty());
        // Pull latest `files_live` row from SQLite and merge into our Yjs doc (idempotent!).
        match read_live_row(self.source.replica.as_ref(), &self.entry_id) {
            // Closed and opened again while this page was not looking. The row is a new
            // document with the whole text in it: merged as an update it would double the page.
            Ok(Some(row))
                if row.opened_at_ms != self.opened_at_ms
                    || row.opened_by_actor != self.opened_by_actor =>
            {
                // What waits was made for the old document, and says nothing to this one.
                let waiting = self
                    .source
                    .replica
                    .row_writes(LIVE_TABLE, &self.entry_id, None)
                    .map(|writes| writes.pending)
                    .unwrap_or_default();
                if let Ok(changed) = self.move_onto(row, waiting) {
                    text_changed |= changed;
                }
            }
            Ok(Some(mut row)) => {
                let crdt = std::mem::take(&mut row.crdt);
                let merged = self.doc.apply_remote_update(&crdt);
                if merged == Ok(true) {
                    text_changed = true;
                    self.text_moved();
                }
                let current_text = self.doc.text();
                self.approx_utf8_len = current_text.len();
                // Not in the text here: were it said to be what both sides have, the words of
                // others would look like taken out by this person.
                if merged.is_ok() {
                    self.see_what_is_served(crdt);
                    if nothing_waits && connected {
                        self.send_what_is_missing();
                    }
                }
                if row.checkpoint_at_ms != self.checkpoint_at_ms {
                    self.unsaved_since = None;
                }
                let checkpoint_advanced = row.base_content_id != self.base_content_id
                    || row.checkpoint_at_ms != self.checkpoint_at_ms;
                self.base_revision = row.base_revision;
                self.base_content_id = row.base_content_id;
                self.opened_by_actor = row.opened_by_actor;
                self.opened_at_ms = row.opened_at_ms;
                self.checkpoint_at_ms = row.checkpoint_at_ms;
                self.row_version = row.row_version;
                if checkpoint_advanced && !self.is_dirty_text(&current_text) {
                    self.last_checkpointed_text = current_text;
                }
            }
            Ok(None) if unsettled => {}
            Ok(None) => {
                // Row vanished from replica (closed by last peer or idle reaper).
                if self.role == LiveRole::Editor
                    && replica_state.link == LinkState::Connected
                    && ((self.away && self.refused_code.is_none())
                        || self.outbox_pending() > 0
                        || !self.everything_arrived())
                {
                    // One opening for one absence: a file closed again before this page's
                    // eyes stays closed.
                    if let Ok(changed) = self.recover_reopened_row(Vec::new()) {
                        text_changed |= changed;
                        self.away = false;
                    }
                } else if replica_state.link == LinkState::Connected
                    && self.refused_code.is_none()
                    && !self.closed
                {
                    // It may have been the row of an opening before this one: closed, opened
                    // again, and joined before this device heard of either.
                    match self.ask_standing() {
                        Standing::Open => self.open_window(),
                        Standing::Unheard => {}
                        Standing::Closed | Standing::NoRole => self.closed = true,
                    }
                }
            }
            Err(_) => {}
        }

        let current_text = self.doc.text();
        let dirty = self.is_dirty_text(&current_text);
        let unsaved_there = self.served_content_id != self.base_content_id;
        self.no_eligible_writer = self.save_was_missed(current_ms, connected && unsaved_there)
            && self.role == LiveRole::Editor;

        // Recompute user-facing status message in priority order.
        if self.refused_code.is_some() {
            // Keep standing refusal message (e.g., role lost, too large, entry deleted).
        } else if self.draft_failed {
            self.message = Some(DRAFT_NOT_KEPT_LIVE_MESSAGE.to_owned());
        } else if matches!(
            replica_state.link,
            LinkState::Offline | LinkState::Connecting | LinkState::Closed
        ) {
            self.message = Some(OFFLINE_LIVE_MESSAGE.to_owned());
        } else if self.no_eligible_writer {
            self.message = Some(NO_ELIGIBLE_WRITER_MESSAGE.to_owned());
        } else if self.role == LiveRole::Reader {
            self.message = Some(READ_ONLY_LIVE_MESSAGE.to_owned());
        } else {
            self.message = None;
        }
        self.keep_owed(Keep::Looking);
        if self.closed {
            self.draft_place = None;
        }

        LiveSyncSnapshot {
            doc_version: self.doc_version,
            last_applied_edit_id: self.last_applied_edit_id,
            applied: self.applied.clone(),
            text_changed,
            text_seq: self.text_seq,
            text: current_text,
            base_revision: self.base_revision.clone(),
            dirty,
            role: self.role,
            can_undo: self.doc.can_undo(),
            can_redo: self.doc.can_redo(),
            no_eligible_writer: self.no_eligible_writer,
            link_state: link_state_word(replica_state.link).to_owned(),
            outbox_pending: self.outbox_pending(),
            peers: self.peers(),
            refused_code: self.refused_code.clone(),
            message: self.message.clone(),
            closed: self.closed,
            role_lost,
        }
    }

    /// Reopens a `files_live` row that the server closed while this client was offline, then
    /// merges the local diff `(last_synced_text -> local_text)` onto the reopened Yjs doc so zero
    /// letters are lost (C6-REQ-14).
    fn recover_reopened_row(&mut self, earlier_refused: Vec<String>) -> Result<bool, String> {
        if self.is_departed_or_closed() {
            return Ok(false);
        }
        let req_id = Ulid::new().to_string();
        self.source
            .replica
            .remote_command(
                SERVER_CMD_LIVE_OPEN,
                &req_id,
                live_command_envelope(&req_id, json!({ "entry_id": self.entry_id })),
            )
            .map_err(|err| {
                // An answer, and no silence: the file is not to be had again (it was removed),
                // so the page hears that it closed rather than ask for ever.
                if extract_server_refusal_code(&err).is_some() {
                    self.away = false;
                }
                if self.takes_the_role(extract_server_refusal_code(&err)) {
                    self.role = LiveRole::None;
                    self.refused_code = Some("files_live.not_editor".to_owned());
                    self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                }
                err.to_string()
            })?;

        self.open_window();
        self.source.replica.sync_now();

        let Some(reopened) =
            Self::wait_for_live_row(&self.source, &self.entry_id, DEFAULT_SYNC_WAIT)
        else {
            return Err("reopened live row did not replicate".to_owned());
        };
        if reopened.opened_at_ms == self.opened_at_ms
            && reopened.opened_by_actor == self.opened_by_actor
        {
            // This very opening: what was refused was for one before it, or is refused again until
            // the row of the next is here. A document knows what it has in common with itself; two
            // texts do not.
            return self.send_again(&reopened, earlier_refused);
        }
        self.move_onto(reopened, earlier_refused)
    }

    /// Send whatever the server's row of this opening does not have.
    fn send_again(&mut self, row: &LiveRow, earlier: Vec<String>) -> Result<bool, String> {
        if self.is_departed_or_closed() {
            return Ok(false);
        }
        let changed = self.doc.apply_remote_update(&row.crdt)?;
        if changed {
            self.text_moved();
        }
        let theirs = LiveCrdtDoc::from_crdt_bytes(&row.crdt)?;
        let theirs = theirs.with(&row.waiting).map_or(theirs, |(all, _)| all);
        self.pushed_sv = theirs.state_vector();
        self.pending_local_edits = true;
        self.push(earlier)?;
        Ok(changed)
    }

    /// Carry what this device changed since both sides last agreed onto another opening of the
    /// file.
    fn move_onto(
        &mut self,
        reopened: LiveRow,
        earlier_refused: Vec<String>,
    ) -> Result<bool, String> {
        if self.is_departed_or_closed() {
            return Ok(false);
        }
        let answered = if self.sent.is_empty() {
            None
        } else {
            self.answered_row(reopened.opened_at_ms, &reopened.opened_by_actor)
        };
        let reopened = answered.unwrap_or(reopened);
        let local_text = self.doc.text();
        let mut new_doc = LiveCrdtDoc::from_crdt_bytes(&reopened.crdt)?;
        let reopened_sv = new_doc.state_vector();
        let reopened_text = new_doc.text();
        let sent = self.sent_over_served();
        // What this disk has shown to be in the opening from before was taken along by whoever
        // opened the file anew.
        let there = self.seen_to_have_arrived().min(sent.len());
        let (there, left) = sent.split_at(there);
        let ground = there
            .last()
            .map_or(&self.last_synced_text, |sent| &sent.text);
        let splices = self.carried(&new_doc, ground, left, &local_text);
        if !splices.is_empty() {
            new_doc.apply_local_splices(&splices)?;
        }
        new_doc.note_holds(&self.source.client, &self.doc.holds_of(&self.source.client));
        let merged_text = new_doc.text();
        let text_changed = merged_text != local_text;

        let delta = new_doc.encode_delta_since(&reopened_sv);
        self.doc = new_doc;
        self.sent.clear();
        // Until it is written: what the new document still has to send is all of `delta`.
        self.pushed_sv = reopened_sv;
        self.pending_local_edits = true;
        self.base_revision = reopened.base_revision;
        self.base_content_id = reopened.base_content_id;
        self.opened_by_actor = reopened.opened_by_actor;
        self.opened_at_ms = reopened.opened_at_ms;
        self.checkpoint_at_ms = reopened.checkpoint_at_ms;
        self.unsaved_since = None;
        self.row_version = reopened.row_version;
        self.seen = None;
        self.arrived = LiveCrdtDoc::from_crdt_bytes(&reopened.crdt)?
            .letters()
            .unwrap_or_default();
        self.all_there = None;
        self.sent_again_at = None;
        self.served_content_id = sha256_content_id(&reopened_text);
        self.last_synced_text = reopened_text;
        self.served = reopened.crdt;
        self.steps = None;
        if !splices.is_empty() || self.draft_kept.is_some() {
            // A draft on the disk is of this opening before anything is sent to it, as in
            // [`Self::take_over`]: the one from before knows nothing of what was carried over.
            self.keep_owed(Keep::Now);
        }

        if !is_empty_yjs_update(&delta) {
            let mut values = Map::new();
            values.insert("id".to_owned(), Value::from(self.entry_id.clone()));
            values.insert("crdt".to_owned(), json!({ "$bytes": hex::encode(&delta) }));
            let op = RowOp::Patch {
                table: LIVE_TABLE.to_owned(),
                values,
                base_version: None,
            };
            let res = if earlier_refused.is_empty() {
                self.source.replica.mutate(vec![op])
            } else {
                self.source
                    .replica
                    .mutate_superseding(vec![op], earlier_refused)
            };
            if let Ok(commit) = res {
                self.note_sent(commit, delta.clone());
                self.pushed_sv = self.doc.state_vector();
                self.push_count = self.push_count.saturating_add(1);
                self.pushed_crdt_bytes = self.pushed_crdt_bytes.saturating_add(delta.len() as u64);
                self.pending_local_edits = false;
                self.last_edit_at = None;
                self.source.replica.sync_now();
            }
        } else {
            self.pushed_sv = self.doc.state_vector();
            self.pending_local_edits = false;
            self.last_edit_at = None;
        }
        self.approx_utf8_len = merged_text.len();
        if text_changed {
            // The new document tells nothing of the old one.
            self.doc.take_changes();
            self.approx_utf8_len = merged_text.len();
            self.doc_version = self.doc_version.saturating_add(1);
            self.text_seq = self.text_seq.saturating_add(1);
            self.version_history
                .push(self.doc_version, Change::Replaced(merged_text));
        }
        Ok(text_changed)
    }

    fn wait_for_outbox_drain(&self, timeout: Duration) {
        if self.source.replica.state().link != LinkState::Connected {
            return;
        }
        let deadline = Instant::now() + timeout;
        let waits = || {
            self.on_their_way()
                .is_none_or(|waiting| !waiting.is_empty())
        };
        while waits() && Instant::now() < deadline {
            self.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Leaves live mode cleanly, returning all text and dirty state for lossless hand-over back
    /// to ordinary file editing.
    pub fn leave(
        &mut self,
        close_if_alone: bool,
        remaining_live_keys: &[String],
    ) -> LiveLeaveAnswer {
        self.leave_within(LEAVE_WAIT, close_if_alone, remaining_live_keys)
    }

    /// Whether everything of this device has arrived; asked at each step of a wait for it.
    pub(crate) fn all_arrived(&mut self) -> bool {
        self.source.replica.sync_now();
        let _ = self.sync_from_replica(now_ms());
        self.closed || self.took_all()
    }

    /// A page takes this session over from whoever made it: its edits go together for
    /// `coalesce_window` from now on.
    pub(crate) fn coalesce_for(&mut self, coalesce_window: Duration) {
        self.coalesce_window = coalesce_window;
    }

    /// [`Self::leave`], waiting `wait` for the server to take the last words.
    pub(crate) fn leave_within(
        &mut self,
        wait: Duration,
        close_if_alone: bool,
        remaining_live_keys: &[String],
    ) -> LiveLeaveAnswer {
        if self.drafts.as_ref().is_some_and(LiveDrafts::left) {
            self.close_departed();
            let text = self.doc.text();
            let dirty = self.is_dirty_text(&text);
            let saved_text = if dirty {
                self.last_checkpointed_text.clone()
            } else {
                text.clone()
            };
            return LiveLeaveAnswer {
                text,
                saved_text,
                dirty,
                closed: false,
                message: None,
            };
        }
        let _ = self.flush_now();
        let scope_key = live_presence_scope_key(&self.live_key);
        let _ = self.source.replica.set_presence(&scope_key, None);

        let mut closed_on_server = false;
        let mut leave_message: Option<String> = None;

        let link = self.source.replica.state().link;
        if self.role == LiveRole::Editor && link == LinkState::Connected {
            let taken = self.deliver(wait);

            let alone = self.peers().is_empty();
            // A file closed before it has everything would refuse what still comes.
            if close_if_alone && alone && taken && !self.closed {
                let mut payload = Map::new();
                payload.insert("entry_id".to_owned(), Value::from(self.entry_id.clone()));
                if let Some(ver) = self.row_version {
                    payload.insert("expected_row_version".to_owned(), Value::from(ver));
                }
                let req_id = Ulid::new().to_string();
                match self.source.replica.remote_command(
                    SERVER_CMD_LIVE_CLOSE,
                    &req_id,
                    live_command_envelope(&req_id, Value::Object(payload)),
                ) {
                    Ok(_) => {
                        closed_on_server = true;
                        self.source.replica.sync_now();
                        let text = self.doc.text();
                        let content_id = sha256_content_id(&text);
                        let start = Instant::now();
                        let same = loop {
                            // Without the drive's row here, the server's word is all there is:
                            // it had all of this and has just saved it.
                            let same = match read_file_content(
                                self.source.replica.as_ref(),
                                &self.entry_id,
                            ) {
                                Ok(file) => file.is_none_or(|file| file.content_id == content_id),
                                Err(_) => false,
                            };
                            if same || start.elapsed() >= FILE_ROW_WAIT {
                                break same;
                            }
                            std::thread::sleep(Duration::from_millis(10));
                        };
                        if same {
                            self.last_checkpointed_text = text;
                            self.base_content_id = content_id;
                        }
                    }
                    Err(err) => {
                        let code = extract_server_refusal_code(&err);
                        if code != Some("files_live.conflict") {
                            leave_message = code.map(|c| refusal_sentence(c).to_owned());
                        }
                    }
                }
            }
        }

        // Remove this live_key from the window so the subscription evicts once outbox drains.
        let _ = self
            .source
            .replica
            .set_window(&WindowBase::along(LIVE_SCOPE_VARIABLE), remaining_live_keys);

        self.keep_owed(Keep::Now);
        self.draft_place = None;
        self.closed = true;
        let text = self.doc.text();
        let dirty = self.is_dirty_text(&text);
        let saved_text = if dirty {
            self.last_checkpointed_text.clone()
        } else {
            text.clone()
        };

        LiveLeaveAnswer {
            text,
            saved_text,
            dirty,
            closed: closed_on_server,
            message: leave_message,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf16_polish_diacritics_and_emoji_offsets_match_yjs() {
        let mut doc = LiveCrdtDoc::from_seed_text("Zażółć gęślą 😀 jaźń");
        // "Zażółć " = 7 UTF-16 code units; "gęślą " = 6; "😀" = 2 (surrogate pair).
        let emoji_start = "Zażółć gęślą ".encode_utf16().count() as u32;
        assert_eq!(emoji_start, 13);
        doc.apply_local_splices(&[LiveTextSplice {
            from: emoji_start + 2,
            to: emoji_start + 2,
            insert: " Łódź".to_owned(),
        }])
        .expect("insert after surrogate pair");
        assert_eq!(doc.text(), "Zażółć gęślą 😀 Łódź jaźń");

        // Undo reverts only the local insertion, preserving Polish letters and emoji.
        assert!(doc.undo());
        assert_eq!(doc.text(), "Zażółć gęślą 😀 jaźń");
        assert!(doc.redo());
        assert_eq!(doc.text(), "Zażółć gęślą 😀 Łódź jaźń");
    }

    #[test]
    fn per_client_undo_reverts_only_own_edits_leaving_remote_intact() {
        let seed = LiveCrdtDoc::from_seed_text("hello world").encode_full_state();
        let mut a = LiveCrdtDoc::from_crdt_bytes(&seed).expect("doc a");
        let mut b = LiveCrdtDoc::from_crdt_bytes(&seed).expect("doc b");

        let sv_a = a.state_vector();
        let sv_b = b.state_vector();

        // Both edit at the same boundary concurrently.
        a.apply_local_splices(&[LiveTextSplice {
            from: 5,
            to: 5,
            insert: " [A]".to_owned(),
        }])
        .expect("a edit");
        b.apply_local_splices(&[LiveTextSplice {
            from: 5,
            to: 5,
            insert: " [B]".to_owned(),
        }])
        .expect("b edit");

        let delta_a = a.encode_delta_since(&sv_a);
        let delta_b = b.encode_delta_since(&sv_b);
        a.apply_remote_update(&delta_b).expect("a merges b");
        b.apply_remote_update(&delta_a).expect("b merges a");
        assert_eq!(a.text(), b.text());
        assert!(a.text().contains("[A]") && a.text().contains("[B]"));

        // A undoes: ONLY [A] disappears, [B] remains!
        let sv_a_undo = a.state_vector();
        assert!(a.undo());
        let undo_delta = a.encode_delta_since(&sv_a_undo);
        b.apply_remote_update(&undo_delta).expect("b merges a undo");

        assert_eq!(a.text(), "hello [B] world");
        assert_eq!(b.text(), "hello [B] world");
    }

    #[test]
    fn three_way_splices_preserve_both_sides_on_handover() {
        let ancestor = "line 1\nline 2\nline 3\n";
        let local = "line 1 (unsaved)\nline 2\nline 3\n";
        let server = "line 1\nline 2\nline 3 (remote)\n";
        let splices = compute_three_way_splices(ancestor, local, server);
        let mut doc = LiveCrdtDoc::from_seed_text(server);
        doc.apply_local_splices(&splices).expect("apply handover");
        assert_eq!(doc.text(), "line 1 (unsaved)\nline 2\nline 3 (remote)\n");
    }

    /// Of two edits one arrived, and its author never heard of it: it is not there twice.
    #[test]
    fn three_way_splices_add_only_what_has_not_arrived() {
        for (local, server, merged) in [
            (
                "one\nfirst\nsecond\n",
                "one\nfirst\n",
                "one\nfirst\nsecond\n",
            ),
            (
                "one\nfirst\nsecond\n",
                "zero\none\nfirst\n",
                "zero\none\nfirst\nsecond\n",
            ),
            (
                "one\nfirst\n",
                "one\nfirst\ntheirs\n",
                "one\nfirst\ntheirs\n",
            ),
            ("one\nfirst\n", "one\nfirst\n", "one\nfirst\n"),
            // Nobody can tell whose letter this is: both stay.
            ("one\nab", "one\na", "one\naab"),
        ] {
            let splices = compute_three_way_splices("one\n", local, server);
            assert_eq!(
                apply_splices_to_str(server, &splices).as_deref(),
                Ok(merged)
            );
        }
    }

    /// An edit that leans on what the server's document does not have cannot be laid over it. Its
    /// letters are not in the text then: they count as this person's and never sent, which may
    /// bring them twice, and loses nothing.
    #[test]
    fn an_edit_that_cannot_be_laid_is_left_over() {
        let served = LiveCrdtDoc::from_seed_text("start\n");
        let mut mine = LiveCrdtDoc::from_crdt_bytes(&served.encode_full_state()).expect("a copy");
        let mut put = |at: u32, words: &str| {
            let before = mine.state_vector();
            let splice = LiveTextSplice {
                from: at,
                to: at,
                insert: words.to_owned(),
            };
            mine.apply_local_splices(&[splice]).expect("applies");
            OnItsWay {
                before: Vec::new(),
                commit: words.to_owned(),
                last: None,
                update: mine.encode_delta_since(&before),
            }
        };
        let (_lost, second, third) = (put(5, "A"), put(6, "B"), put(0, "C"));
        assert!(served.with(std::slice::from_ref(&second)).is_none());
        let (_, sent) = served.under(&[second, third]).expect("texts all the same");
        let texts: Vec<_> = sent.iter().map(|sent| sent.text.as_str()).collect();
        // The third leans on nothing that is missing.
        assert_eq!(texts, ["start\n", "Cstart\n"]);
        // What is left over is brought, also beside the same letters of somebody else.
        let splices = merge_as(Same::Both, false, texts[1], &mine.text(), "CstartB\n");
        let merged = apply_splices_to_str("CstartB\n", &splices).expect("applies");
        for (letter, times) in [('A', 1), ('B', 2), ('C', 1)] {
            assert_eq!(merged.matches(letter).count(), times, "{merged}");
        }
    }

    /// Even when the served document already carries foreign unplaced updates from an earlier
    /// opening, `with()` still rejects a waiting edit whose predecessor is missing.
    #[test]
    fn with_rejects_foreign_updates_when_base_already_has_missing_updates() {
        let mut served = LiveCrdtDoc::from_seed_text("start\n");
        let mut other = LiveCrdtDoc::from_seed_text("other\n");
        let before1 = other.state_vector();
        other
            .apply_local_splices(&[LiveTextSplice {
                from: 5,
                to: 5,
                insert: "1".to_owned(),
            }])
            .expect("edit 1");
        let _e1 = other.encode_delta_since(&before1);
        let before2 = other.state_vector();
        other
            .apply_local_splices(&[LiveTextSplice {
                from: 6,
                to: 6,
                insert: "2".to_owned(),
            }])
            .expect("edit 2");
        let foreign_base_update = other.encode_delta_since(&before2);
        let before3 = other.state_vector();
        other
            .apply_local_splices(&[LiveTextSplice {
                from: 7,
                to: 7,
                insert: "3".to_owned(),
            }])
            .expect("edit 3");
        let foreign_waiting = OnItsWay {
            before: Vec::new(),
            commit: "c-foreign".to_owned(),
            last: None,
            update: other.encode_delta_since(&before3),
        };
        // Seed `served` with an unplaced foreign update so `served.misses_some()` is true.
        served
            .apply_remote_update(&foreign_base_update)
            .expect("foreign pending");
        assert!(served.misses_some());
        assert!(
            served
                .with(std::slice::from_ref(&foreign_waiting))
                .is_none(),
            "foreign waiting edit must not pass just because served already had missing updates"
        );
        // Meanwhile, a legitimate edit built over `served` still integrates cleanly.
        let mut valid = LiveCrdtDoc::from_crdt_bytes(&served.encode_full_state()).expect("copy");
        let before_v = valid.state_vector();
        valid
            .apply_local_splices(&[LiveTextSplice {
                from: 5,
                to: 5,
                insert: "ok".to_owned(),
            }])
            .expect("valid edit");
        let valid_waiting = OnItsWay {
            before: Vec::new(),
            commit: "c-valid".to_owned(),
            last: None,
            update: valid.encode_delta_since(&before_v),
        };
        let (merged, _) = served
            .with(std::slice::from_ref(&valid_waiting))
            .expect("valid edit integrates cleanly");
        assert_eq!(merged.text(), "startok\n");
    }

    /// `draft_of_what_waits` merges a valid prior draft before applying dependent outbox edits
    /// (so `C2` depending on `E1` in `before` does not hit `Waits::NoPlace`), and skips `before`'s
    /// commits when `before.document()` is unreadable/corrupt.
    #[test]
    fn draft_of_what_waits_merges_valid_before_and_skips_corrupt_before_commits() {
        use keeper_ports::{Opener as _, ReplicaSpec};
        use keeper_replica::SyncularOpener;

        let dir = tempfile::tempdir().expect("dir");
        let entry = "01J0000000000000000000KB99";
        let spec = ReplicaSpec {
            database: "alpha".to_owned(),
            path: dir.path().join("alpha.sqlite"),
            client_id: Some("ana.dev".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let replica = SyncularOpener.open(spec.clone()).expect("opens");
        replica.close();
        replica.join();

        let served_doc = LiveCrdtDoc::from_seed_text("one\n");
        let mut session =
            LiveCrdtDoc::from_crdt_bytes(&served_doc.encode_full_state()).expect("copy");
        // E1 lives only in `before` (not in `served_doc`, not in `row.waiting`).
        session
            .apply_local_splices(&[LiveTextSplice {
                from: 4,
                to: 4,
                insert: "first\n".to_owned(),
            }])
            .expect("E1");
        let before_crdt = hex::encode(session.encode_full_state());
        let before_text = session.text();
        let before_c2 = session.state_vector();
        // C2 depends on E1 and sits alone in the outbox.
        session
            .apply_local_splices(&[LiveTextSplice {
                from: 10,
                to: 10,
                insert: "second\n".to_owned(),
            }])
            .expect("C2");
        let c2_update = session.encode_delta_since(&before_c2);

        let conn = rusqlite::Connection::open(&spec.path).expect("sqlite");
        for table in ["_syncular_base_files_live", "files_live"] {
            conn.execute(
                &format!(
                    "INSERT INTO \"{table}\" (id, domain, live_key, drive_key, base_revision, \
                     base_content_id, crdt, opened_by_actor, opened_at_ms, updated_at_ms, \
                     author_actor, author_client, _syncular_version) \
                     VALUES (?1, 'alpha', 'k', 'alpha/notes', '1', 'sha256:0', ?2, 'ben', 7, 7, \
                     'ben', 'ben.1', 3)"
                ),
                rusqlite::params![entry, served_doc.encode_full_state()],
            )
            .expect("row");
        }
        drop(conn);

        let replica = SyncularOpener.open(spec).expect("opens");
        let Value::Object(values) =
            json!({ "id": entry, "crdt": { "$bytes": hex::encode(&c2_update) } })
        else {
            unreachable!("literal object");
        };
        let c2_id = replica
            .mutate(vec![RowOp::Patch {
                table: LIVE_TABLE.to_owned(),
                values,
                base_version: None,
            }])
            .expect("outbox");

        // Without `before`, C2 cannot integrate on its own.
        assert!(matches!(
            draft_of_what_waits(replica.as_ref(), entry, "ana", None).expect("checks"),
            Waits::NoPlace
        ));

        // With valid `before` holding E1, E1 + C2 integrate cleanly and commits include both.
        let valid_before = LiveDraft {
            entry_id: entry.to_owned(),
            actor: "ana".to_owned(),
            opened_at_ms: 7,
            opened_by_actor: "ben".to_owned(),
            synced_text: "one\n".to_owned(),
            ground_is_sure: true,
            sent: Vec::new(),
            text: before_text,
            crdt: before_crdt,
            commits: vec!["c-before".to_owned()],
            domain: None,
            membership: None,
            membership_unverified: false,
            ambiguous_owner: false,
        };
        let Waits::Draft(merged) =
            draft_of_what_waits(replica.as_ref(), entry, "ana", Some(&valid_before))
                .expect("draft")
        else {
            panic!("expected Waits::Draft when before holds predecessor E1");
        };
        assert_eq!(merged.text, "one\nfirst\nsecond\n");
        assert!(merged.commits.contains(&c2_id));
        assert!(merged.commits.contains(&"c-before".to_owned()));

        // Now add an independent waiting edit over `served_doc` and pass a corrupt `before`:
        // `before.commits` must NOT be carried over when `before.document()` is None.
        let dir2 = tempfile::tempdir().expect("dir2");
        let spec2 = ReplicaSpec {
            database: "alpha".to_owned(),
            path: dir2.path().join("alpha.sqlite"),
            client_id: Some("ana.dev".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        };
        let r2 = SyncularOpener.open(spec2.clone()).expect("opens");
        r2.close();
        r2.join();
        let conn2 = rusqlite::Connection::open(&spec2.path).expect("sqlite");
        for table in ["_syncular_base_files_live", "files_live"] {
            conn2
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" (id, domain, live_key, drive_key, base_revision, \
                         base_content_id, crdt, opened_by_actor, opened_at_ms, updated_at_ms, \
                         author_actor, author_client, _syncular_version) \
                         VALUES (?1, 'alpha', 'k', 'alpha/notes', '1', 'sha256:0', ?2, 'ben', 7, 7, \
                         'ben', 'ben.1', 3)"
                    ),
                    rusqlite::params![entry, served_doc.encode_full_state()],
                )
                .expect("row");
        }
        drop(conn2);
        let r2 = SyncularOpener.open(spec2).expect("opens");
        let mut ind = LiveCrdtDoc::from_crdt_bytes(&served_doc.encode_full_state()).expect("copy");
        let sv0 = ind.state_vector();
        ind.apply_local_splices(&[LiveTextSplice {
            from: 4,
            to: 4,
            insert: "alone\n".to_owned(),
        }])
        .expect("edit");
        let Value::Object(vals2) =
            json!({ "id": entry, "crdt": { "$bytes": hex::encode(ind.encode_delta_since(&sv0)) } })
        else {
            unreachable!("literal object");
        };
        let c_alone = r2
            .mutate(vec![RowOp::Patch {
                table: LIVE_TABLE.to_owned(),
                values: vals2,
                base_version: None,
            }])
            .expect("outbox");
        let corrupt_before = LiveDraft {
            crdt: "not-valid-hex".to_owned(),
            commits: vec!["c-corrupt".to_owned()],
            ..valid_before
        };
        let Waits::Draft(d2) =
            draft_of_what_waits(r2.as_ref(), entry, "ana", Some(&corrupt_before)).expect("draft")
        else {
            panic!("expected Waits::Draft");
        };
        assert_eq!(d2.text, "one\nalone\n");
        assert_eq!(d2.commits, vec![c_alone]);

        replica.close();
        replica.join();
        r2.close();
        r2.join();
    }

    /// Whether an edit has arrived is asked of its own letters: not of its author's, of whom others
    /// may be there, nor of the text, which two people may have written alike.
    #[test]
    fn an_edit_is_known_by_its_own_letters() {
        let mut server = LiveCrdtDoc::from_seed_text("start\nend\n");
        let mut mine = LiveCrdtDoc::from_crdt_bytes(&server.encode_full_state()).expect("a copy");
        let mut theirs = LiveCrdtDoc::from_crdt_bytes(&server.encode_full_state()).expect("a copy");
        let edit = |doc: &mut LiveCrdtDoc, from: u32, to: u32, words: &str| {
            let before = doc.state_vector();
            let insert = words.to_owned();
            doc.apply_local_splices(&[LiveTextSplice { from, to, insert }])
                .expect("applies");
            doc.encode_delta_since(&before)
        };
        let has = |server: &LiveCrdtDoc, update: &[u8]| {
            let letters = server.letters().expect("read");
            letters.has(&Letters::of(update).expect("read"))
        };
        let (first, second) = (edit(&mut mine, 5, 5, "Z"), edit(&mut mine, 6, 6, "Y"));
        let cut = edit(&mut mine, 0, 1, "");
        let same = edit(&mut theirs, 5, 5, "Z");
        server.apply_remote_update(&same).expect("applies");
        assert!(!has(&server, &first), "the letter there is somebody else's");
        server.apply_remote_update(&first).expect("applies");
        assert!(has(&server, &first));
        assert!(!has(&server, &second), "its author has another one there");
        server.apply_remote_update(&second).expect("applies");
        assert!(!has(&server, &cut), "what it takes out is there still");
        server.apply_remote_update(&cut).expect("applies");
        assert!(has(&server, &cut));
        assert!(has(&server, &mine.encode_full_state()));
    }

    #[test]
    fn three_way_splices_preserve_disjoint_edits_on_single_line_without_duplication() {
        // Exact regression for Seed 6: two disjoint edits on the same line (with emoji too).
        let ancestor = "ab😀cd";
        let local = "Xa😀bYc";
        let server = "aZb😀cd";
        let splices = compute_three_way_splices(ancestor, local, server);
        let mut doc = LiveCrdtDoc::from_seed_text(server);
        doc.apply_local_splices(&splices)
            .expect("apply single-line rebase");
        let merged = doc.text();
        assert!(merged.contains('X'), "missing X in {merged}");
        assert!(merged.contains('Y'), "missing Y in {merged}");
        assert!(merged.contains('Z'), "missing Z in {merged}");
        assert_eq!(
            merged.matches('😀').count(),
            1,
            "emoji duplicated in {merged}"
        );
        assert_eq!(merged.matches('b').count(), 1, "b duplicated in {merged}");
    }

    #[test]
    fn apply_local_splices_is_atomic_on_second_splice_failure() {
        let mut doc = LiveCrdtDoc::from_seed_text("hello 😀");
        // First splice is valid, second splits the surrogate pair inside 😀!
        let err = doc.apply_local_splices(&[
            LiveTextSplice {
                from: 0,
                to: 0,
                insert: "A".to_owned(),
            },
            LiveTextSplice {
                from: 8,
                to: 8,
                insert: "B".to_owned(),
            },
        ]);
        assert!(err.is_err());
        // Document must remain completely untouched!
        assert_eq!(doc.text(), "hello 😀");
    }
}

#[cfg(test)]
#[path = "live_editor_page_tests.rs"]
mod page_tests;
