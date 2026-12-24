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

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use keeper_files_api::live_file::{
    live_key_for, live_presence_scope_key, refusal_sentence, LiveCheckpointAnswer, LiveEditAnswer,
    LiveJoinAnswer, LiveJoinStatus, LiveLeaveAnswer, LivePeerVm, LivePresenceDoc, LiveRole,
    LiveTextSplice, LiveUnsavedDraft, EDIT_TOO_LARGE_LIVE_MESSAGE, ENTRY_DELETED_LIVE_MESSAGE,
    FILES_LIVE_LIMITS, LIVE_SCOPE_VARIABLE, LIVE_TABLE, LIVE_YJS_TEXT_NAME,
    NO_ELIGIBLE_WRITER_MESSAGE, OFFLINE_LIVE_MESSAGE, READ_ONLY_LIVE_MESSAGE,
    ROLE_LOST_LIVE_MESSAGE, SERVER_CMD_LIVE_CHECKPOINT, SERVER_CMD_LIVE_CLOSE,
    SERVER_CMD_LIVE_OPEN, SERVER_QUERY_LIVE_STATUS, TOO_LARGE_FOR_LIVE_MESSAGE,
    TOO_MANY_OPEN_LIVE_MESSAGE,
};
use keeper_ports::{ErrorClass, LinkState, Replica, ReplicaError, RowOp, Source, Unit, WindowBase};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};
use ulid::Ulid;
use yrs::updates::decoder::Decode;
use yrs::{
    Doc, GetString, OffsetKind, Options, Origin, ReadTxn, StateVector, Text, Transact, UndoManager,
    Update,
};

/// Default coalescing interval for rapid local edits before pushing a Yjs delta to Syncular.
pub const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(250);

/// Local transaction origin tracked by [`UndoManager`].
const LOCAL_ORIGIN: &str = "keeper:live:local";
/// Remote/server transaction origin excluded from [`UndoManager`].
const REMOTE_ORIGIN: &str = "keeper:live:remote";

/// How long `join` / `checkpoint` waits for a freshly opened or checkpointed `files_live` row
/// to replicate into SQLite after a server command returns.
const DEFAULT_SYNC_WAIT: Duration = Duration::from_secs(5);

/// Maximum Myers diff distance for line-level 3-way merge (mirrors `server/src/files/live.ts`).
const MAX_MYERS_D: usize = 1024;
/// Maximum hunk size for UTF-16 char-level refinement (mirrors `server/src/files/live.ts`).
const MAX_CHAR_REFINE: usize = 4096;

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
enum TextOp {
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

fn push_op(ops: &mut Vec<TextOp>, op: TextOp) {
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
                push_op(&mut ops, TextOp::Delete(a_mid.len()));
                push_op(&mut ops, TextOp::Insert(b_mid.to_vec()));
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
                        let p = common_prefix_u16(&del_buf, &ins_buf);
                        let s = common_suffix_u16(&del_buf, &ins_buf, p);
                        push_op(&mut ops, TextOp::Equal(p));
                        push_op(&mut ops, TextOp::Delete(del_buf.len() - p - s));
                        push_op(
                            &mut ops,
                            TextOp::Insert(ins_buf[p..ins_buf.len() - s].to_vec()),
                        );
                        push_op(&mut ops, TextOp::Equal(s));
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

/// Transforms `local_ops` (`ancestor -> local`) against `other_ops` (`ancestor -> other`) into an
/// edit script over `other`, preserving both sides' non-overlapping edits and keeping both
/// insertions at overlapping offsets.
fn transform_against(local_ops: &[TextOp], other_ops: &[TextOp]) -> Vec<TextOp> {
    let mut result = Vec::new();
    let mut li = 0usize;
    let mut oi = 0usize;
    let op_len = |op: Option<&TextOp>| -> usize {
        match op {
            None => 0,
            Some(TextOp::Equal(n) | TextOp::Delete(n)) => *n,
            Some(TextOp::Insert(u)) => u.len(),
        }
    };
    let mut lrem = op_len(local_ops.first());
    let mut orem = op_len(other_ops.first());

    while li < local_ops.len() || oi < other_ops.len() {
        let l = local_ops.get(li);
        let o = other_ops.get(oi);
        if let Some(TextOp::Insert(other_ins)) = o {
            if let Some(TextOp::Insert(local_ins)) = l {
                push_op(&mut result, TextOp::Equal(other_ins.len()));
                if local_ins != other_ins {
                    push_op(&mut result, TextOp::Insert(local_ins.clone()));
                }
                li += 1;
                oi += 1;
                lrem = op_len(local_ops.get(li));
                orem = op_len(other_ops.get(oi));
            } else {
                push_op(&mut result, TextOp::Equal(other_ins.len()));
                oi += 1;
                orem = op_len(other_ops.get(oi));
            }
            continue;
        }
        if let Some(TextOp::Insert(local_ins)) = l {
            push_op(&mut result, TextOp::Insert(local_ins.clone()));
            li += 1;
            lrem = op_len(local_ops.get(li));
            continue;
        }
        let (Some(l), Some(o)) = (l, o) else {
            break;
        };
        let step = lrem.min(orem);
        match (l, o) {
            (TextOp::Equal(_), TextOp::Equal(_)) => push_op(&mut result, TextOp::Equal(step)),
            (TextOp::Delete(_), TextOp::Equal(_)) => push_op(&mut result, TextOp::Delete(step)),
            // If `o` deleted these ancestor code units already, omit from `other` ops.
            _ => {}
        }
        lrem -= step;
        orem -= step;
        if lrem == 0 {
            li += 1;
            lrem = op_len(local_ops.get(li));
        }
        if orem == 0 {
            oi += 1;
            orem = op_len(other_ops.get(oi));
        }
    }
    result
}

/// Computes UTF-16 splices that merge `(ancestor -> local)` onto `current`.
#[must_use]
pub fn compute_three_way_splices(
    ancestor: &str,
    local: &str,
    current: &str,
) -> Vec<LiveTextSplice> {
    if ancestor == local || local == current {
        return Vec::new();
    }
    let anc_u16: Vec<u16> = ancestor.encode_utf16().collect();
    let loc_u16: Vec<u16> = local.encode_utf16().collect();
    let cur_u16: Vec<u16> = current.encode_utf16().collect();

    let local_ops = diff_u16(&anc_u16, &loc_u16);
    let ops = if current == ancestor {
        local_ops
    } else {
        let current_ops = diff_u16(&anc_u16, &cur_u16);
        transform_against(&local_ops, &current_ops)
    };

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
        Self { doc, undo }
    }

    /// Loads a [`LiveCrdtDoc`] from stored server Yjs-v1 bytes.
    pub fn from_crdt_bytes(bytes: &[u8]) -> Result<Self, String> {
        let mut live = Self::new();
        if !bytes.is_empty() {
            live.apply_remote_update(bytes)?;
        }
        live.undo.clear_all();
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
        live
    }

    /// Materializes `Y.Text("text")` as a UTF-8 `String`.
    #[must_use]
    pub fn text(&self) -> String {
        let ytext = self.doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
        ytext.get_string(&self.doc.transact())
    }

    /// Current state vector of the Yjs document.
    #[must_use]
    pub fn state_vector(&self) -> StateVector {
        self.doc.transact().state_vector()
    }

    /// Encodes ONLY the incremental Yjs-v1 delta since `since`.
    #[must_use]
    pub fn encode_delta_since(&self, since: &StateVector) -> Vec<u8> {
        self.doc.transact().encode_state_as_update_v1(since)
    }

    /// Encodes the full Yjs-v1 state (used for measuring full-state vs delta push).
    #[must_use]
    pub fn encode_full_state(&self) -> Vec<u8> {
        self.doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }

    /// Applies one or more sequential UTF-16 splices under [`LOCAL_ORIGIN`], validating bounds.
    /// Returns `true` when at least one character changed.
    pub fn apply_local_splices(&mut self, splices: &[LiveTextSplice]) -> Result<bool, String> {
        if splices.is_empty() {
            return Ok(false);
        }
        let ytext = self.doc.get_or_insert_text(LIVE_YJS_TEXT_NAME);
        let mut changed = false;
        {
            let mut txn = self.doc.transact_mut_with(LOCAL_ORIGIN);
            for splice in splices {
                if splice.to < splice.from {
                    return Err("live edit splice has to < from".to_owned());
                }
                let current_len = ytext.len(&txn);
                if splice.to > current_len {
                    return Err(format!(
                        "live edit range {}..{} past text length {current_len}",
                        splice.from, splice.to
                    ));
                }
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
    crdt: Vec<u8>,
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
    let rows = replica.query(
        "SELECT id, base_revision, base_content_id, crdt, opened_by_actor, opened_at_ms, \
         checkpoint_at_ms, _sync_version AS row_version FROM files_live WHERE id = ?1",
        &[Value::from(entry_id)],
    )?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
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
        row_version: row.get("row_version").and_then(Value::as_i64),
    }))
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

fn is_empty_yjs_update(bytes: &[u8]) -> bool {
    // Yjs-v1 empty update is `[0x00, 0x00]` (0 structs, 0 delete sets).
    bytes.is_empty() || bytes == [0, 0]
}

// ---------------------------------------------------------------------------
// LiveSession: full lifecycle of one open live file
// ---------------------------------------------------------------------------

/// Result of a sync refresh from the SQLite replica.
#[derive(Debug, Clone)]
pub struct LiveSyncSnapshot {
    pub doc_version: u64,
    pub text_changed: bool,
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
    entry_id: String,
    live_key: String,
    role: LiveRole,
    doc: LiveCrdtDoc,
    pushed_sv: StateVector,
    last_synced_text: String,
    last_checkpointed_text: String,
    base_revision: String,
    base_content_id: String,
    opened_by_actor: String,
    opened_at_ms: i64,
    checkpoint_at_ms: Option<i64>,
    row_version: Option<i64>,
    doc_version: u64,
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
        if let Err(err) = source
            .replica
            .set_window(&WindowBase::along(LIVE_SCOPE_VARIABLE), &units)
        {
            tracing::warn!(%err, "failed to widen files_live sync window");
        }
        source.replica.sync_now();

        let row = match Self::wait_for_live_row(&source, entry_id, DEFAULT_SYNC_WAIT) {
            Some(row) => row,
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
        let Ok(doc) = LiveCrdtDoc::from_crdt_bytes(&row.crdt) else {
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
                    message: Some(refusal_sentence("files_live.invalid_crdt").to_owned()),
                },
                None,
            );
        };
        let pushed_sv = doc.state_vector();
        let server_text = doc.text();
        let dirty_vs_drive = sha256_content_id(&server_text) != row.base_content_id;
        let now = now_ms();
        let last_ckpt = row.checkpoint_at_ms.unwrap_or(row.opened_at_ms);
        let no_eligible_writer = role == LiveRole::Editor
            && !offline_resume
            && source.replica.state().link == LinkState::Connected
            && dirty_vs_drive
            && now.saturating_sub(last_ckpt) > FILES_LIVE_LIMITS.checkpoint_interval_ms as i64;

        let mut session = Self {
            source,
            entry_id: entry_id.to_owned(),
            live_key: live_key.clone(),
            role,
            doc,
            pushed_sv,
            last_synced_text: server_text.clone(),
            last_checkpointed_text: if dirty_vs_drive {
                unsaved
                    .as_ref()
                    .map(|u| u.base_text.clone())
                    .unwrap_or_else(|| server_text.clone())
            } else {
                server_text.clone()
            },
            base_revision: row.base_revision.clone(),
            base_content_id: row.base_content_id.clone(),
            opened_by_actor: row.opened_by_actor,
            opened_at_ms: row.opened_at_ms,
            checkpoint_at_ms: row.checkpoint_at_ms,
            row_version: row.row_version,
            doc_version: 1,
            pending_local_edits: false,
            last_edit_at: None,
            coalesce_window,
            handled_refused_commits: BTreeSet::new(),
            refused_code: None,
            message: if offline_resume {
                Some(OFFLINE_LIVE_MESSAGE.to_owned())
            } else if role == LiveRole::Reader {
                Some(READ_ONLY_LIVE_MESSAGE.to_owned())
            } else if no_eligible_writer {
                Some(NO_ELIGIBLE_WRITER_MESSAGE.to_owned())
            } else {
                None
            },
            no_eligible_writer,
            closed: false,
            last_presence: None,
            push_count: 0,
            pushed_crdt_bytes: 0,
            approx_utf8_len: server_text.len(),
        };

        // Ordinary -> live hand-over with unsaved text: merge `(base_text -> draft_text)` into
        // the live Yjs document as local undoable edits and flush immediately!
        if role == LiveRole::Editor {
            if let Some(draft) = unsaved {
                if draft.draft_text != draft.base_text {
                    let splices = compute_three_way_splices(
                        &draft.base_text,
                        &draft.draft_text,
                        &server_text,
                    );
                    if !splices.is_empty() {
                        let _ = session.edit(&splices, true);
                        session.doc.stop_undo_capture();
                    }
                }
            }
        }

        // Publish initial unfocused presence so other people know we joined.
        let _ = session.set_presence(None, None);

        let text = session.doc.text();
        let dirty = session.is_dirty_text(&text);
        let peers = session.peers();
        let answer = LiveJoinAnswer {
            status: if role == LiveRole::Editor {
                LiveJoinStatus::Live
            } else {
                LiveJoinStatus::ReadOnly
            },
            role,
            live_key: Some(live_key),
            text: Some(text),
            base_revision: Some(session.base_revision.clone()),
            dirty,
            can_undo: session.doc.can_undo(),
            can_redo: session.doc.can_redo(),
            no_eligible_writer: session.no_eligible_writer,
            link_state: link_state_word(session.source.replica.state().link).to_owned(),
            peers,
            doc_version: session.doc_version,
            message: session.message.clone(),
        };
        (answer, Some(session))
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

    fn outbox_pending(&self) -> u32 {
        self.source
            .replica
            .row_writes(LIVE_TABLE, &self.entry_id, None)
            .map(|rw| u32::try_from(rw.pending.len()).unwrap_or(u32::MAX))
            .unwrap_or(0)
    }

    /// Applies local UTF-16 splices to the Yjs doc and pushes a delta immediately when `flush` is
    /// true or when the coalesce window has elapsed.
    pub fn edit(&mut self, splices: &[LiveTextSplice], flush: bool) -> LiveEditAnswer {
        if self.role != LiveRole::Editor || self.closed {
            let code = if self.role == LiveRole::Reader {
                "files_live.not_editor"
            } else {
                self.refused_code
                    .as_deref()
                    .unwrap_or("files_live.not_editor")
            };
            let msg = if self.role == LiveRole::Reader {
                READ_ONLY_LIVE_MESSAGE.to_owned()
            } else {
                refusal_sentence(code).to_owned()
            };
            return LiveEditAnswer {
                doc_version: self.doc_version,
                dirty: self.is_dirty(),
                can_undo: self.doc.can_undo(),
                can_redo: self.doc.can_redo(),
                flushed: false,
                outbox_pending: self.outbox_pending(),
                refused_code: Some(code.to_owned()),
                message: Some(msg),
            };
        }

        if !splices.is_empty() {
            // Fast O(1) 512 KiB pre-check; only materialize the full string when near the limit.
            let added_bytes: usize = splices.iter().map(|s| s.insert.len()).sum();
            let removed_u16: usize = splices
                .iter()
                .map(|s| s.to.saturating_sub(s.from) as usize)
                .sum();
            if self.approx_utf8_len.saturating_add(added_bytes)
                > FILES_LIVE_LIMITS.max_bytes + removed_u16 * 4
            {
                let current_len = self.doc.text().len();
                self.approx_utf8_len = current_len;
                if current_len.saturating_add(added_bytes)
                    > FILES_LIVE_LIMITS.max_bytes + removed_u16 * 4
                {
                    return LiveEditAnswer {
                        doc_version: self.doc_version,
                        dirty: self.is_dirty(),
                        can_undo: self.doc.can_undo(),
                        can_redo: self.doc.can_redo(),
                        flushed: false,
                        outbox_pending: self.outbox_pending(),
                        refused_code: Some("files_live.too_large".to_owned()),
                        message: Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned()),
                    };
                }
            }

            if let Err(err) = self.doc.apply_local_splices(splices) {
                tracing::warn!(
                    domain = %self.source.database,
                    entry_id = %self.entry_id,
                    "live edit splice refused: {err}"
                );
                return LiveEditAnswer {
                    doc_version: self.doc_version,
                    dirty: self.is_dirty(),
                    can_undo: self.doc.can_undo(),
                    can_redo: self.doc.can_redo(),
                    flushed: false,
                    outbox_pending: self.outbox_pending(),
                    refused_code: Some("files_live.invalid_request".to_owned()),
                    message: Some(refusal_sentence("files_live.invalid_request").to_owned()),
                };
            }

            self.approx_utf8_len = self
                .approx_utf8_len
                .saturating_add(added_bytes)
                .saturating_sub(removed_u16);

            // Exact UTF-8 size check when the upper bound could exceed 512 KiB.
            if self.approx_utf8_len > FILES_LIVE_LIMITS.max_bytes {
                let exact_len = self.doc.text().len();
                self.approx_utf8_len = exact_len;
                if exact_len > FILES_LIVE_LIMITS.max_bytes {
                    let _ = self.doc.undo();
                    self.approx_utf8_len = self.doc.text().len();
                    return LiveEditAnswer {
                        doc_version: self.doc_version,
                        dirty: self.is_dirty(),
                        can_undo: self.doc.can_undo(),
                        can_redo: self.doc.can_redo(),
                        flushed: false,
                        outbox_pending: self.outbox_pending(),
                        refused_code: Some("files_live.too_large".to_owned()),
                        message: Some(EDIT_TOO_LARGE_LIVE_MESSAGE.to_owned()),
                    };
                }
            }

            self.doc_version = self.doc_version.saturating_add(1);
            self.pending_local_edits = true;
            if self.last_edit_at.is_none() {
                self.last_edit_at = Some(Instant::now());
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
        if !self.pending_local_edits || self.role != LiveRole::Editor || self.closed {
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
        if self.role != LiveRole::Editor || self.closed {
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
        let commit_res = self.source.replica.mutate(vec![op]);
        match commit_res {
            Ok(_commit_id) => {
                let len = delta.len();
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
                    let _ = self.recover_reopened_row(Vec::new());
                    return Ok(0);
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
        if changed {
            self.doc_version = self.doc_version.saturating_add(1);
            self.pending_local_edits = true;
            let _ = self.flush_now();
        }
        let text = self.doc.text();
        self.approx_utf8_len = text.len();
        (changed, text)
    }

    /// Redoes ONLY this person's own undone edit batch and flushes the delta immediately.
    pub fn redo(&mut self) -> (bool, String) {
        if self.role != LiveRole::Editor || self.closed {
            return (false, self.doc.text());
        }
        let changed = self.doc.redo();
        if changed {
            self.doc_version = self.doc_version.saturating_add(1);
            self.pending_local_edits = true;
            let _ = self.flush_now();
        }
        let text = self.doc.text();
        self.approx_utf8_len = text.len();
        (changed, text)
    }

    /// Flushes local edits, waits briefly for outbox delivery, and asks the server to checkpoint
    /// `files_live` through `files.put`.
    pub fn checkpoint(&mut self) -> Result<LiveCheckpointAnswer, String> {
        if self.role != LiveRole::Editor {
            return Err(refusal_sentence("files_live.not_editor").to_owned());
        }
        let _ = self.flush_now();
        self.wait_for_outbox_drain(DEFAULT_SYNC_WAIT);

        // Refresh before checkpointing in case our push triggered a refusal or row-missing recovery.
        let snap = self.sync_from_replica(now_ms());
        if snap.role_lost {
            return Err(ROLE_LOST_LIVE_MESSAGE.to_owned());
        }

        let req_id = Ulid::new().to_string();
        let cmd_res = self.source.replica.remote_command(
            SERVER_CMD_LIVE_CHECKPOINT,
            &req_id,
            live_command_envelope(&req_id, json!({ "entry_id": self.entry_id })),
        );

        match cmd_res {
            Ok(_) => {
                self.source.replica.sync_now();
                // Wait briefly for the updated base_revision/checkpoint_at_ms to pull back.
                let deadline = Instant::now() + Duration::from_millis(500);
                let prev_rev = self.base_revision.clone();
                while Instant::now() < deadline {
                    let _ = self.sync_from_replica(now_ms());
                    if self.base_revision != prev_rev || !self.is_dirty() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                let text = self.doc.text();
                self.last_checkpointed_text = text.clone();
                self.base_content_id = sha256_content_id(&text);
                self.checkpoint_at_ms = Some(now_ms());
                self.no_eligible_writer = false;
                if self.message.as_deref() == Some(NO_ELIGIBLE_WRITER_MESSAGE) {
                    self.message = None;
                }
                let merged_outside = self.base_revision != prev_rev && !prev_rev.is_empty();
                Ok(LiveCheckpointAnswer {
                    checkpointed: true,
                    merged_outside,
                    base_revision: self.base_revision.clone(),
                    text,
                    doc_version: self.doc_version,
                    dirty: false,
                    no_eligible_writer: false,
                    message: None,
                })
            }
            Err(err) => {
                let code = extract_server_refusal_code(&err);
                if matches!(code, Some("files_live.not_editor" | "sync.forbidden")) {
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
                        self.wait_for_outbox_drain(DEFAULT_SYNC_WAIT);
                        let retry_id = Ulid::new().to_string();
                        if self
                            .source
                            .replica
                            .remote_command(
                                SERVER_CMD_LIVE_CHECKPOINT,
                                &retry_id,
                                live_command_envelope(
                                    &retry_id,
                                    json!({ "entry_id": self.entry_id }),
                                ),
                            )
                            .is_ok()
                        {
                            let text = self.doc.text();
                            self.last_checkpointed_text = text.clone();
                            self.base_content_id = sha256_content_id(&text);
                            self.checkpoint_at_ms = Some(now_ms());
                            self.no_eligible_writer = false;
                            return Ok(LiveCheckpointAnswer {
                                checkpointed: true,
                                merged_outside: true,
                                base_revision: self.base_revision.clone(),
                                text,
                                doc_version: self.doc_version,
                                dirty: false,
                                no_eligible_writer: false,
                                message: None,
                            });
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

    /// Publishes or clears this client's ephemeral cursor/selection presence on `files_live:{live_key}`.
    pub fn set_presence(&mut self, anchor: Option<u32>, head: Option<u32>) -> bool {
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
        // Flush any due coalesced edits before reading state.
        let _ = self.flush_if_due();

        let replica_state = self.source.replica.state();
        let mut text_changed = false;
        let mut role_lost = false;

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
                match code {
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
                    "sync.row_missing" | "files_live.open_via_command" => {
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
        if replica_state.link == LinkState::Connected {
            let base = WindowBase::along(LIVE_SCOPE_VARIABLE);
            if let Ok(revoked) = self.source.replica.revoked_units(&base) {
                if revoked.contains(&self.live_key) {
                    if self.role == LiveRole::Editor {
                        self.role = LiveRole::None;
                        role_lost = true;
                    }
                    self.refused_code = Some("files_live.not_editor".to_owned());
                    self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                }
            }
        }

        // Pull latest `files_live` row from SQLite and merge into our Yjs doc (idempotent!).
        match read_live_row(self.source.replica.as_ref(), &self.entry_id) {
            Ok(Some(row)) => {
                if let Ok(changed) = self.doc.apply_remote_update(&row.crdt) {
                    if changed {
                        text_changed = true;
                        self.doc_version = self.doc_version.saturating_add(1);
                    }
                }
                let outbox_empty = self.outbox_pending() == 0 && !self.pending_local_edits;
                let current_text = self.doc.text();
                self.approx_utf8_len = current_text.len();
                if outbox_empty {
                    self.last_synced_text = current_text.clone();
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
            Ok(None) => {
                // Row vanished from replica (closed by last peer or idle reaper).
                if self.role == LiveRole::Editor
                    && replica_state.link == LinkState::Connected
                    && (self.pending_local_edits
                        || self.outbox_pending() > 0
                        || self.doc.text() != self.last_synced_text)
                {
                    if let Ok(changed) = self.recover_reopened_row(Vec::new()) {
                        text_changed |= changed;
                    }
                } else if replica_state.link == LinkState::Connected
                    && self.refused_code.is_none()
                    && !self.closed
                {
                    self.closed = true;
                }
            }
            Err(_) => {}
        }

        let current_text = self.doc.text();
        let dirty = self.is_dirty_text(&current_text);
        let last_ckpt = self.checkpoint_at_ms.unwrap_or(self.opened_at_ms);
        self.no_eligible_writer = self.role == LiveRole::Editor
            && replica_state.link == LinkState::Connected
            && dirty
            && self.outbox_pending() == 0
            && !self.pending_local_edits
            && current_ms.saturating_sub(last_ckpt)
                > FILES_LIVE_LIMITS.checkpoint_interval_ms as i64;

        // Recompute user-facing status message in priority order.
        if self.refused_code.is_some() {
            // Keep standing refusal message (e.g., role lost, too large, entry deleted).
        } else if replica_state.link == LinkState::Offline
            || replica_state.link == LinkState::Connecting
        {
            self.message = Some(OFFLINE_LIVE_MESSAGE.to_owned());
        } else if self.no_eligible_writer {
            self.message = Some(NO_ELIGIBLE_WRITER_MESSAGE.to_owned());
        } else if self.role == LiveRole::Reader {
            self.message = Some(READ_ONLY_LIVE_MESSAGE.to_owned());
        } else {
            self.message = None;
        }

        LiveSyncSnapshot {
            doc_version: self.doc_version,
            text_changed,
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
        let local_text = self.doc.text();
        let req_id = Ulid::new().to_string();
        self.source
            .replica
            .remote_command(
                SERVER_CMD_LIVE_OPEN,
                &req_id,
                live_command_envelope(&req_id, json!({ "entry_id": self.entry_id })),
            )
            .map_err(|err| {
                if matches!(
                    extract_server_refusal_code(&err),
                    Some("files_live.not_editor" | "sync.forbidden")
                ) {
                    self.role = LiveRole::None;
                    self.refused_code = Some("files_live.not_editor".to_owned());
                    self.message = Some(ROLE_LOST_LIVE_MESSAGE.to_owned());
                }
                err.to_string()
            })?;

        let _ = self
            .source
            .replica
            .subscribe(Unit::of(LIVE_SCOPE_VARIABLE, &self.live_key));
        self.source.replica.sync_now();

        let Some(reopened) =
            Self::wait_for_live_row(&self.source, &self.entry_id, DEFAULT_SYNC_WAIT)
        else {
            return Err("reopened live row did not replicate".to_owned());
        };
        let mut new_doc = LiveCrdtDoc::from_crdt_bytes(&reopened.crdt)?;
        let reopened_sv = new_doc.state_vector();
        let reopened_text = new_doc.text();
        let splices =
            compute_three_way_splices(&self.last_synced_text, &local_text, &reopened_text);
        if !splices.is_empty() {
            new_doc.apply_local_splices(&splices)?;
        }
        let merged_text = new_doc.text();
        let text_changed = merged_text != local_text;

        let delta = new_doc.encode_delta_since(&reopened_sv);
        self.doc = new_doc;
        self.base_revision = reopened.base_revision;
        self.base_content_id = reopened.base_content_id;
        self.opened_by_actor = reopened.opened_by_actor;
        self.opened_at_ms = reopened.opened_at_ms;
        self.checkpoint_at_ms = reopened.checkpoint_at_ms;
        self.row_version = reopened.row_version;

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
            if res.is_ok() {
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
        self.last_synced_text = reopened_text;
        if text_changed {
            self.doc_version = self.doc_version.saturating_add(1);
        }
        Ok(text_changed)
    }

    fn wait_for_outbox_drain(&self, timeout: Duration) {
        if self.source.replica.state().link != LinkState::Connected {
            return;
        }
        let deadline = Instant::now() + timeout;
        while self.outbox_pending() > 0 && Instant::now() < deadline {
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
        let _ = self.flush_now();
        let scope_key = live_presence_scope_key(&self.live_key);
        let _ = self.source.replica.set_presence(&scope_key, None);

        let mut closed_on_server = false;
        let mut leave_message: Option<String> = None;

        let link = self.source.replica.state().link;
        if self.role == LiveRole::Editor && link == LinkState::Connected {
            self.wait_for_outbox_drain(Duration::from_secs(2));
            let _ = self.sync_from_replica(now_ms());

            let alone = self.peers().is_empty();
            if close_if_alone && alone && !self.closed {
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
                        let text = self.doc.text();
                        self.last_checkpointed_text = text.clone();
                        self.base_content_id = sha256_content_id(&text);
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
}
