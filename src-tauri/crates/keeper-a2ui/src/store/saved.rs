//! Saved states of a panel (D-125): `a2ui.state_export` makes the text of one
//! `*.panel.json` file from a live surface, `a2ui.state_check` says whether
//! such a text may be drawn and what is in it, and `a2ui.surface_restore`
//! draws it again, beside what is there or in the place of its own panel. Both
//! take a state keeper kept by itself just as well ([`super::kept`]).
//!
//! A file is a text from outside, whoever saved it: it passes the checks a
//! drawn definition and its `/state` pass, whole or not at all. Its digest
//! only tells that somebody changed it. No owner token, no action and no
//! secret field is ever written into one; unsent typed text is left out by
//! default and included only when the person opts in via `include_typed: true`,
//! the id of the T3 conversation it was drawn in only where the person's window
//! asks for it, and nothing of a file's content is logged.

use std::collections::BTreeSet;

use keeper_a2ui_api::op::{
    PanelNow, SavedParts, StateCheckInput, StateCheckOutput, StateExportInput, StateExportOutput,
    SurfaceRestoreInput, SurfaceRestoreOutput, ValueChange, ValueDifference,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::saved::{SavedPanel, FORMAT, MEMBERS};
use keeper_a2ui_api::{
    reason, Change, KeptState, KeptWhole, OwnerSnapshot, PanelOrigins, SavedWord, SnapshotRow,
    StateCodec, SurfaceRow, TypedOwner, UndoTarget, LIMITS,
};
use keeper_graph_protocol::{okf, tag};
use loro::LoroDoc;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicU64;

use super::kept::{last_state, saved_of, whole_of};
use super::{
    blob_bytes, canonical_json, check_definition, full_batch, has_epoch_headroom, known,
    next_definition_rev, random, recorded_digest, state_key_pointer, traced, Caller, Definition,
    Inner, Key, Live, Store,
};
use crate::codec::LoroCodec;
use crate::error::{A2uiError, Code};
use crate::origin;
use crate::validate::{self, Validators};

/// The member that holds a file's own digest, and is no part of it.
const DIGEST: &str = "digest";

/// How many differing values an answer names; it counts all of them.
const DIFFERENCES: usize = 100;

/// What the id of a restored surface starts with: keeper's own, 32 random hex
/// characters after it.
const RESTORED_ID: &str = "restored_";

/// 16 random bytes, hex: a panel's own id.
pub(super) fn new_panel_id() -> Result<String, A2uiError> {
    let mut bytes = [0_u8; 16];
    random(&mut bytes)?;
    Ok(hex::encode(bytes))
}

/// Whether `id` is a panel's id: 32 lowercase hex characters.
fn is_a_panel_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `tags` as a file has them: each in the canonical text the drives' one policy
/// gives it, once, with no more levels than a drive's tag; `None` inside where
/// there are none. `None`: one of them is no tag, or there are too many.
fn tags_of(tags: &[String]) -> Option<Option<Vec<String>>> {
    if u64::try_from(tags.len()).unwrap_or(u64::MAX) > LIMITS.kept_file_max_tags {
        return None;
    }
    let mut read: Vec<String> = Vec::new();
    for tag in tags {
        let tag = tag::normalise(tag).filter(|tag| okf::admits_tag(&Value::from(tag.as_str())))?;
        if !read.contains(&tag) {
            read.push(tag);
        }
    }
    Some(Some(read).filter(|read| !read.is_empty()))
}

fn past_the_files_bound(bytes: usize) -> bool {
    u64::try_from(bytes).unwrap_or(u64::MAX) > LIMITS.kept_file_max_bytes
}

fn damaged() -> A2uiError {
    A2uiError::refuse(reason::SAVED_DAMAGED, "the text is no saved state")
}

fn newer() -> A2uiError {
    A2uiError::refuse(
        reason::SAVED_NEWER,
        "the saved state is from a newer keeper",
    )
}

/// The digest of a file: over every member but the digest itself, as the file
/// reads, so the spaces and the order of its text do not count.
fn digest_of(file: &Map<String, Value>) -> String {
    let rest: Map<String, Value> = file
        .iter()
        .filter(|(key, _)| key.as_str() != DIGEST)
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    let mut canonical = String::new();
    canonical_json(&Value::Object(rest), &mut canonical);
    hex::encode(Sha256::digest(canonical.as_bytes()))
}

/// `value` with every object's keys in order: a CRDT map has none, and the
/// same state gives the same text.
fn in_order(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(keys_in_order(map)),
        Value::Array(items) => Value::Array(items.into_iter().map(in_order).collect()),
        scalar => scalar,
    }
}

pub(crate) fn keys_in_order(map: Map<String, Value>) -> Map<String, Value> {
    let mut entries: Vec<(String, Value)> = map.into_iter().collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    entries
        .into_iter()
        .map(|(key, value)| (key, in_order(value)))
        .collect()
}

/// The text of `panel`'s file, its digest in it: in readable lines, or
/// without them where those would pass `a2uiKeptFileMaxBytes`.
///
/// # Errors
/// `a2ui_json_depth`: it nests deeper than a reader takes, so nobody could
/// restore it. `a2ui_saved_bytes`: it is too large either way, which a
/// surface within its bounds never is.
fn sealed(mut panel: SavedPanel) -> Result<String, A2uiError> {
    let internal = |e: serde_json::Error| A2uiError::internal(e.to_string());
    panel.digest = None;
    let plain = serde_json::to_string(&panel).map_err(internal)?;
    let read: Map<String, Value> = serde_json::from_str(&plain).map_err(|_| {
        A2uiError::refuse(
            reason::JSON_DEPTH,
            "a state nested deeper than a saved one can be read",
        )
    })?;
    panel.digest = Some(digest_of(&read));
    let mut text = serde_json::to_string_pretty(&panel).map_err(internal)?;
    let typed_past_bound = panel.typed.as_ref().is_some_and(|typed| {
        top_level_typed_span(&text)
            .ok()
            .flatten()
            .is_none_or(|span| !typed_span_within_limits(span, typed))
    });
    if past_the_files_bound(text.len() + 1) || typed_past_bound {
        text = serde_json::to_string(&panel).map_err(internal)?;
    }
    text.push('\n');
    if past_the_files_bound(text.len()) {
        return Err(A2uiError::refuse(
            reason::SAVED_BYTES,
            "a saved state larger than a2uiKeptFileMaxBytes",
        ));
    }
    Ok(text)
}

/// Lex RFC 8259 JSON text before `serde_json::from_str` parses it and verify
/// every numeric literal outside strings is representable without silent
/// precision loss:
/// - Bare integer literals (no `.`, no `e`/`E`) must parse as `i64` (so
///   literals `< i64::MIN` like `-9223372036854775809` and `> i64::MAX` like
///   `9223372036854775808` or `18446744073709551617` are rejected before
///   `serde_json` rounds them into `f64`). `-0` parses cleanly as `0_i64` and
///   round-trips as `-0.0`.
/// - Floating-point literals (with `.` or `e`/`E`) must parse as finite `f64`.
///
/// String literals (`\"`, `\\`, `\uXXXX`, etc.) are skipped so digits inside
/// strings are ignored.
fn raw_json_numbers_supported(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => {
                i += 1;
                let mut closed = false;
                while i < bytes.len() {
                    match bytes[i] {
                        b'\\' => {
                            i += 1;
                            if i >= bytes.len() {
                                return false;
                            }
                            i += 1;
                        }
                        b'"' => {
                            i += 1;
                            closed = true;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                if !closed {
                    return false;
                }
            }
            b'-' | b'0'..=b'9' => {
                let start = i;
                if bytes[i] == b'-' {
                    i += 1;
                    if i >= bytes.len() {
                        return false;
                    }
                }
                match bytes[i] {
                    b'0' => i += 1,
                    b'1'..=b'9' => {
                        i += 1;
                        while i < bytes.len() && bytes[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                    _ => return false,
                }
                let mut is_float = false;
                if i < bytes.len() && bytes[i] == b'.' {
                    is_float = true;
                    i += 1;
                    let frac_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == frac_start {
                        return false;
                    }
                }
                if i < bytes.len() && matches!(bytes[i], b'e' | b'E') {
                    is_float = true;
                    i += 1;
                    if i < bytes.len() && matches!(bytes[i], b'+' | b'-') {
                        i += 1;
                    }
                    let exp_start = i;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    if i == exp_start {
                        return false;
                    }
                }
                if i < bytes.len()
                    && !matches!(
                        bytes[i],
                        b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}' | b':'
                    )
                {
                    return false;
                }
                let token = &text[start..i];
                if is_float {
                    if !token.parse::<f64>().is_ok_and(f64::is_finite) {
                        return false;
                    }
                } else if token.parse::<i64>().is_err() {
                    return false;
                }
            }
            _ => i += 1,
        }
    }
    true
}

/// Whether a raw JSON slice for `"typed"` obeys both physical bounds shared
/// with SQLite's [`parse_kept_typed`]: raw bytes within
/// [`validate::STORED_TYPED_RAW_MAX_BYTES`] and effective bytes within
/// `a2uiTypedMaxBytes`.
fn typed_span_within_limits(raw_span: &str, typed: &Map<String, Value>) -> bool {
    let Ok(raw_bytes) = u64::try_from(raw_span.len()) else {
        return false;
    };
    raw_bytes <= validate::STORED_TYPED_RAW_MAX_BYTES
        && validate::effective_typed_bytes(raw_bytes, typed) <= LIMITS.typed_max_bytes
}

/// Scan an RFC 8259 JSON object at the top level and return the exact raw byte
/// slice of its `"typed"` member's value (excluding surrounding whitespace).
///
/// - Recognizes Unicode-escaped member names (e.g. `"\u0074yped"`).
/// - Rejects duplicate top-level `"typed"` members, non-objects, or malformed
///   structure (`Err(())`).
/// - Uses an explicit stack rather than recursion so deeply nested hostile
///   input cannot overflow the stack.
fn top_level_typed_span(text: &str) -> Result<Option<&str>, ()> {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let skip_ws = |mut i: usize| -> usize {
        while i < len && matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        i
    };
    let skip_string = |mut i: usize| -> Result<usize, ()> {
        if i >= len || bytes[i] != b'"' {
            return Err(());
        }
        i += 1;
        while i < len {
            match bytes[i] {
                b'\\' => {
                    i += 1;
                    if i >= len {
                        return Err(());
                    }
                    i += 1;
                }
                b'"' => return Ok(i + 1),
                0x00..=0x1f => return Err(()),
                _ => i += 1,
            }
        }
        Err(())
    };
    let skip_value = |start: usize| -> Result<usize, ()> {
        let mut i = start;
        if i >= len {
            return Err(());
        }
        match bytes[i] {
            b'"' => skip_string(i),
            b'{' | b'[' => {
                let mut stack: Vec<u8> = Vec::new();
                stack.push(if bytes[i] == b'{' { b'}' } else { b']' });
                i += 1;
                while i < len && !stack.is_empty() {
                    match bytes[i] {
                        b'"' => i = skip_string(i)?,
                        b'{' => {
                            stack.push(b'}');
                            i += 1;
                        }
                        b'[' => {
                            stack.push(b']');
                            i += 1;
                        }
                        b'}' | b']' => {
                            if stack.pop() != Some(bytes[i]) {
                                return Err(());
                            }
                            i += 1;
                        }
                        _ => i += 1,
                    }
                }
                if !stack.is_empty() {
                    return Err(());
                }
                Ok(i)
            }
            _ => {
                while i < len
                    && !matches!(bytes[i], b' ' | b'\t' | b'\n' | b'\r' | b',' | b'}' | b']')
                {
                    i += 1;
                }
                if i == start {
                    return Err(());
                }
                Ok(i)
            }
        }
    };

    let mut i = skip_ws(0);
    if i >= len || bytes[i] != b'{' {
        return Err(());
    }
    i = skip_ws(i + 1);
    if i < len && bytes[i] == b'}' {
        i = skip_ws(i + 1);
        return if i == len { Ok(None) } else { Err(()) };
    }
    let mut found: Option<&str> = None;
    loop {
        let key_start = i;
        let key_end = skip_string(key_start)?;
        let key_raw = &text[key_start..key_end];
        let is_typed = if key_raw.as_bytes().contains(&b'\\') {
            serde_json::from_str::<String>(key_raw).map_err(|_| ())? == "typed"
        } else {
            &key_raw[1..key_raw.len() - 1] == "typed"
        };
        i = skip_ws(key_end);
        if i >= len || bytes[i] != b':' {
            return Err(());
        }
        i = skip_ws(i + 1);
        let val_start = i;
        let val_end = skip_value(val_start)?;
        if is_typed {
            if found.is_some() {
                return Err(());
            }
            found = Some(&text[val_start..val_end]);
        }
        i = skip_ws(val_end);
        if i >= len {
            return Err(());
        }
        match bytes[i] {
            b',' => i = skip_ws(i + 1),
            b'}' => {
                i = skip_ws(i + 1);
                if i != len {
                    return Err(());
                }
                return Ok(found);
            }
            _ => return Err(()),
        }
    }
}

/// What could be read of a file's text.
pub(super) struct Reading {
    /// Its members, where they are what they should be. A newer file's are
    /// those this keeper knows, to be looked at and never drawn.
    pub(super) panel: Option<SavedPanel>,
    /// Of a damaged kept state: what is left of it, and what is lost.
    parts: Option<SavedParts>,
    /// Its digest is another one, or gone.
    changed: bool,
    /// Why it is not drawn whatever it holds.
    pub(super) refused: Option<A2uiError>,
    /// Originating `(surface_id, UndoTarget)` when the source is an Undo backup
    /// (`KeptWhy::RestoredOver`) with a recorded post-restore target.
    terminal_undo: Option<(String, UndoTarget)>,
    /// The person kept it themselves (`KeptWhy::Saved`): it stays in the list when
    /// it is drawn in the place of its panel, as a file of it stays.
    by_person: bool,
    /// Who drew it as the store itself remembers it, of a state it kept; `None` of
    /// a file, which says that itself.
    kept: Option<PanelOrigins>,
}

impl Reading {
    /// Of a state keeper kept by itself.
    pub(super) fn of_kept(kept: KeptWhole) -> Self {
        let terminal_undo = (kept.row.why == KeptWhy::RestoredOver)
            .then(|| {
                kept.undo_target
                    .map(|target| (kept.row.surface_id.clone(), target))
            })
            .flatten();
        let by_person = kept.row.why == KeptWhy::Saved;
        let origins = kept.origins.clone();
        let (panel, parts) = saved_of(kept);
        Self {
            kept: Some(origins),
            refused: panel
                .is_none()
                .then(|| A2uiError::refuse(reason::SAVED_DAMAGED, "the kept state cannot be read")),
            panel,
            parts,
            changed: false,
            terminal_undo,
            by_person,
        }
    }

    fn refused(error: A2uiError) -> Self {
        Self {
            panel: None,
            parts: None,
            changed: false,
            refused: Some(error),
            terminal_undo: None,
            by_person: false,
            kept: None,
        }
    }

    fn of(text: &str) -> Self {
        if past_the_files_bound(text.len()) {
            return Self::refused(A2uiError::refuse(
                reason::SAVED_BYTES,
                "a saved state larger than a2uiKeptFileMaxBytes",
            ));
        }
        // A mark an editor put there is no part of the text.
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let numbers_ok = raw_json_numbers_supported(text);
        let Ok(file) = serde_json::from_str::<Map<String, Value>>(text) else {
            return Self::refused(damaged());
        };
        let Some(format) = file
            .get("format")
            .and_then(Value::as_u64)
            .filter(|n| *n > 0)
        else {
            return Self::refused(damaged());
        };
        let from_newer = format > FORMAT || file.keys().any(|key| !MEMBERS.contains(&key.as_str()));
        if !from_newer && !numbers_ok {
            return Self::refused(damaged());
        }
        // What another format's digest covers is not known here.
        let changed = format == FORMAT
            && file.get(DIGEST).and_then(Value::as_str) != Some(digest_of(&file).as_str());
        let known: Map<String, Value> = file
            .into_iter()
            .filter(|(key, _)| MEMBERS.contains(&key.as_str()))
            .collect();
        // An `origin` is an object or it is damage; what is in it is read by its
        // own rule, and what is none is not known.
        let mut known = known;
        if let Some(Value::Object(held)) = known.get("origin") {
            let origin = origin::of_object(held).and_then(|read| serde_json::to_value(read).ok());
            known.insert("origin".to_owned(), origin.unwrap_or(Value::Null));
        }
        // `tags`, whenever present, must be a JSON array (`null` is not a list);
        // `typed`, whenever present, must be a JSON object (`null` is not a map).
        let tags_ok = known.get("tags").is_none_or(Value::is_array);
        let typed_ok = known.get("typed").is_none_or(Value::is_object);
        let panel = (tags_ok && typed_ok)
            .then(|| serde_json::from_value::<SavedPanel>(Value::Object(known)).ok())
            .flatten()
            .filter(|panel| is_a_panel_id(&panel.panel_id))
            .and_then(|panel| {
                let tags = tags_of(panel.tags.as_deref().unwrap_or_default())?;
                Some(SavedPanel { tags, ..panel })
            });
        // Enforce physical `"typed"` JSON span limits on imported files, matching SQLite's
        // `parse_kept_typed` (raw bytes <= STORED_TYPED_RAW_MAX_BYTES and effective bytes <=
        // a2uiTypedMaxBytes), and reject duplicate top-level `"typed"` members.
        let typed_span_ok = if from_newer {
            true
        } else {
            match top_level_typed_span(text) {
                Ok(None) => true,
                Ok(Some(span)) => panel
                    .as_ref()
                    .and_then(|p| p.typed.as_ref())
                    .is_some_and(|typed| typed_span_within_limits(span, typed)),
                Err(()) => false,
            }
        };
        let panel = typed_span_ok.then_some(panel).flatten();
        let refused = if from_newer {
            Some(newer())
        } else {
            panel.is_none().then(damaged)
        };
        Self {
            panel,
            parts: None,
            changed,
            refused,
            terminal_undo: None,
            by_person: false,
            kept: None,
        }
    }
}

/// Every value in a saved `/state` must survive Loro round-tripping unchanged:
/// no `null` object member (which `LoroCodec`'s merge-patch drops) and no
/// integer past `i64::MAX` (`u64` only, which Loro cannot store as an integer).
fn lossless_saved_value(value: &Value) -> Result<(), A2uiError> {
    match value {
        Value::Null | Value::Bool(_) | Value::String(_) => Ok(()),
        Value::Number(n) => {
            if n.is_i64() || (!n.is_u64() && n.as_f64().is_some_and(f64::is_finite)) {
                Ok(())
            } else {
                Err(A2uiError::refuse(
                    reason::SAVED_DAMAGED,
                    "a saved state holds a number that cannot be restored unchanged",
                ))
            }
        }
        Value::Array(items) => items.iter().try_for_each(lossless_saved_value),
        Value::Object(map) => lossless_saved_map(map),
    }
}

fn lossless_saved_map(map: &Map<String, Value>) -> Result<(), A2uiError> {
    for value in map.values() {
        if value.is_null() {
            return Err(A2uiError::refuse(
                reason::SAVED_DAMAGED,
                "a saved state holds a null object member that cannot be restored unchanged",
            ));
        }
        lossless_saved_value(value)?;
    }
    Ok(())
}

/// Parse a retained `definition` JSON column through the real [`Definition`]
/// deserializer (`deny_unknown_fields`, object components, optional string
/// `catalog_digest` and `slot`, full UTF-16 surrogate decoding, and
/// `serde_json`'s recursion limit) after checking lossless RFC 8259 numeric
/// literals. Shared by [`super::kept::saved_of`] and `sqlite::kept::trim` so
/// retention validation and `state_check` never diverge.
pub(crate) fn parse_kept_definition(text: &str) -> Option<Definition> {
    (!text.is_empty() && raw_json_numbers_supported(text))
        .then(|| serde_json::from_str::<Definition>(text).ok())
        .flatten()
}

/// Parse and validate a retained JSON `/state` column through the exact
/// lossless rules `state_check` and `surface_restore` enforce: non-empty,
/// lossless RFC 8259 numeric literals, full `serde_json::from_str::<Map<String, Value>>`
/// deserialization (rejecting unpaired Unicode surrogates and nesting past
/// `serde_json`'s recursion limit), and recursive [`lossless_saved_map`]
/// validation (rejecting `null` object members and non-lossless numbers).
/// Shared by [`super::kept::saved_of`] and `sqlite::kept::trim` so retention
/// validation and `state_check` never diverge.
pub(crate) fn parse_kept_json_state(text: &str) -> Option<Map<String, Value>> {
    if text.is_empty() || !raw_json_numbers_supported(text) {
        return None;
    }
    let state = serde_json::from_str::<Map<String, Value>>(text).ok()?;
    lossless_saved_map(&state).ok()?;
    Some(state)
}

/// Parse and validate a stored `typed` / `kept_typed` JSON column through the
/// exact rules live reads, `state_check`, `surface_restore`, and
/// `sqlite::kept::trim` enforce: non-empty, physical length within
/// [`validate::STORED_TYPED_RAW_MAX_BYTES`], lossless RFC 8259 numeric
/// literals, valid non-empty JSON object, passing [`validate::typed_map_stored`],
/// and physical [`validate::effective_typed_bytes`] within `a2uiTypedMaxBytes`.
pub(crate) fn parse_kept_typed(text: &str) -> Option<Map<String, Value>> {
    let raw_bytes = u64::try_from(text.len()).ok()?;
    if text.is_empty()
        || raw_bytes > validate::STORED_TYPED_RAW_MAX_BYTES
        || !raw_json_numbers_supported(text)
    {
        return None;
    }
    let typed = serde_json::from_str::<Map<String, Value>>(text).ok()?;
    if typed.is_empty() {
        return None;
    }
    validate::typed_map_stored(&typed).ok()?;
    if validate::effective_typed_bytes(raw_bytes, &typed) > LIMITS.typed_max_bytes {
        return None;
    }
    Some(typed)
}

/// Exact value equality, distinguishing integer vs float and `-0.0` vs `+0.0`.
fn exact_value_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => {
            if let (Some(xi), Some(yi)) = (x.as_i64(), y.as_i64()) {
                xi == yi
            } else if let (Some(xu), Some(yu)) = (x.as_u64(), y.as_u64()) {
                xu == yu
            } else if let (Some(xf), Some(yf)) = (x.as_f64(), y.as_f64()) {
                !x.is_i64()
                    && !x.is_u64()
                    && !y.is_i64()
                    && !y.is_u64()
                    && xf.to_bits() == yf.to_bits()
            } else {
                false
            }
        }
        (Value::Array(xs), Value::Array(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys.iter()).all(|(x, y)| exact_value_eq(x, y))
        }
        (Value::Object(xs), Value::Object(ys)) => exact_map_eq(xs, ys),
        _ => false,
    }
}

fn exact_map_eq(a: &Map<String, Value>, b: &Map<String, Value>) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|(k, v)| b.get(k).is_some_and(|w| exact_value_eq(v, w)))
}

/// `panel` as the definition a surface drawn from it will store, with its text:
/// checked as an upsert's is, its `/state` too, which may be as large as patches
/// could make it. It is drawn now, so it records the catalog that draws it now,
/// and it has no slot, for a slot shows one panel. That text is what the bound
/// holds: it is what the next start reads.
fn drawable(panel: &SavedPanel, catalogs: &Validators) -> Result<(Definition, String), A2uiError> {
    let mut definition = Definition {
        catalog_id: panel.catalog_id.clone(),
        components: panel.components.clone(),
        catalog_digest: panel.catalog_digest.clone(),
        slot: None,
    };
    if let Some(digest) = &definition.catalog_digest {
        validate::catalog_digest(digest)?;
    }
    // A catalog of keeper's own that this one does not hold: nothing of it
    // is known well enough to be refused for anything else.
    if !definition.drawn(catalogs)
        && (catalogs.by_id(&definition.catalog_id).is_some()
            || validate::newer_catalog_id(&definition.catalog_id))
    {
        return Err(newer());
    }
    definition.catalog_digest = catalogs
        .catalog(&definition.catalog_id)
        .and_then(recorded_digest);
    let text = definition.stored()?;
    if let Some(slot) = &panel.slot {
        validate::slot_id(slot)?;
    }
    check_definition(&definition, panel.title.as_deref())?;
    validate::scan_map(&panel.state, false)?;
    lossless_saved_map(&panel.state)?;
    validate::post_state(&panel.state, &panel.components)?;
    if let Some(typed) = &panel.typed {
        validate::typed_map_stored(typed)?;
    }
    Ok((definition, text))
}

/// A saved state that passed every check, ready to be drawn.
pub(super) struct Drawn {
    /// Without a slot.
    definition: Definition,
    /// `definition` as a row keeps it.
    text: String,
    /// Of `doc`.
    snapshot: SnapshotRow,
    state: Map<String, Value>,
    doc: LoroDoc,
}

/// The values that differ between two states, each once: a value is a scalar
/// or an empty container, and a list is compared place by place.
#[derive(Default)]
struct Differences {
    path: String,
    count: u64,
    first: Vec<ValueDifference>,
}

impl Differences {
    fn found(&mut self, change: ValueChange) {
        self.count += 1;
        if self.first.len() < DIFFERENCES {
            self.first.push(ValueDifference {
                path: self.path.clone(),
                change,
            });
        }
    }

    /// Compare under the segment `key`, already escaped.
    fn under(&mut self, key: &str, saved: Option<&Value>, now: Option<&Value>) {
        let from = self.path.len();
        self.path.push_str(key);
        self.compare(saved, now);
        self.path.truncate(from);
    }

    fn compare(&mut self, saved: Option<&Value>, now: Option<&Value>) {
        match (saved, now) {
            (None, None) => {}
            (Some(Value::Object(a)), Some(Value::Object(b))) => {
                let keys: BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                for key in keys {
                    self.under(&segment(key), a.get(key), b.get(key));
                }
            }
            (Some(Value::Array(a)), Some(Value::Array(b))) => {
                for i in 0..a.len().max(b.len()) {
                    self.under(&format!("/{i}"), a.get(i), b.get(i));
                }
            }
            (Some(a), Some(b)) => {
                if a != b {
                    self.found(ValueChange::Changed);
                }
            }
            (Some(gone), None) => self.each(gone, ValueChange::Removed),
            (None, Some(come)) => self.each(come, ValueChange::Added),
        }
    }

    /// Every value in `value`, which only one side has.
    fn each(&mut self, value: &Value, change: ValueChange) {
        let removed = change == ValueChange::Removed;
        let sides = |value| {
            if removed {
                (Some(value), None)
            } else {
                (None, Some(value))
            }
        };
        match value {
            Value::Object(map) if !map.is_empty() => {
                let keys: BTreeSet<&String> = map.keys().collect();
                for key in keys {
                    let (saved, now) = map.get(key).map_or((None, None), sides);
                    self.under(&segment(key), saved, now);
                }
            }
            Value::Array(items) if !items.is_empty() => {
                for (i, item) in items.iter().enumerate() {
                    let (saved, now) = sides(item);
                    self.under(&format!("/{i}"), saved, now);
                }
            }
            _ => self.found(change),
        }
    }
}

/// `/<key>`, escaped as a pointer's segment.
fn segment(key: &str) -> String {
    let pointer = state_key_pointer(key);
    pointer
        .strip_prefix("/state")
        .map_or_else(|| pointer.clone(), str::to_owned)
}

/// How the live surface `live` differs from `saved`.
fn compared(live: &Live, saved: &SavedPanel) -> PanelNow {
    let state = LoroCodec::state(&live.doc);
    let mut differences = Differences {
        path: "/state".to_owned(),
        ..Differences::default()
    };
    let keys: BTreeSet<&String> = saved.state.keys().chain(state.keys()).collect();
    for key in keys {
        differences.under(&segment(key), saved.state.get(key), state.get(key));
    }
    PanelNow {
        surface_id: live.row.surface_id.clone(),
        restored: live.row.restored,
        title_differs: live.row.title != saved.title,
        drawing_differs: live.definition.as_ref().is_none_or(|definition| {
            definition.catalog_id != saved.catalog_id || definition.components != saved.components
        }),
        values_differ: differences.count,
        values: differences.first,
    }
}

/// A validated in-place restore plan for one destination surface.
struct HerePlan {
    definition: Definition,
    text: String,
    kept: Option<KeptState>,
    offer_undo: bool,
    definition_rev: u64,
    epoch: u64,
}

impl Store {
    /// `a2ui.state_export`: a live surface as the text of one `*.panel.json`
    /// file. It writes no file, and it says to an agent what
    /// `a2ui.state_snapshot` says to it, with the panel's id and slot: no
    /// owner token, no action, the name its agent gave itself, and only where the
    /// person asks for them unsent typed text (`include_typed: true`; secret fields
    /// are never written) and the conversation's id (`include_conversation_id:
    /// true`). Nobody here knows who reads the place the text goes to, so an agent's
    /// has no id either, not even its own.
    ///
    /// # Errors
    /// As [`Store::state_get`]; `a2ui_tags`; `a2ui_json_depth` for a state nested deeper
    /// than a file can be read.
    pub fn state_export(
        &self,
        caller: Caller,
        input: StateExportInput,
    ) -> Result<StateExportOutput, A2uiError> {
        self.retry_erasure();
        validate::surface_id(&input.surface_id)?;
        if caller == Caller::Agent && input.tags.is_some() {
            return Err(A2uiError::refuse(
                reason::TAGS,
                "only the person names a saved state's tags",
            ));
        }
        if caller == Caller::Agent && input.include_typed.is_some() {
            return Err(A2uiError::refuse(
                reason::TYPED,
                "only the person chooses whether a saved state includes unsent typing",
            ));
        }
        if caller == Caller::Agent && input.include_conversation_id.is_some() {
            return Err(A2uiError::refuse(
                reason::ORIGIN,
                "only the person chooses whether a saved state names its conversation",
            ));
        }
        let tags = match &input.tags {
            Some(tags) => tags_of(tags).ok_or_else(|| {
                A2uiError::refuse(
                    reason::TAGS,
                    "a tag of at most two levels, and at most a2uiKeptFileMaxTags of them",
                )
            })?,
            None => None,
        };
        let key = Key::of(caller, input.owner_token.as_deref());
        let (panel, revision) = {
            let inner = self.read()?;
            let live = Self::reach(&inner, key, &input.surface_id, false)?;
            let definition = live
                .definition
                .as_ref()
                .ok_or_else(A2uiError::unknown_surface)?;
            let typed = if caller == Caller::Person && input.include_typed == Some(true) {
                let owner = known(self.owner_snapshot()?.owner)?;
                let map = self.live_typed_for(&input.surface_id, &owner, &definition.components)?;
                (!map.is_empty()).then_some(map)
            } else {
                None
            };
            // The digest it was drawn at is always said, a baseline's too.
            let digest = definition.catalog_digest.clone().or_else(|| {
                self.catalogs
                    .catalog(&definition.catalog_id)
                    .map(|catalog| catalog.baseline().to_owned())
            });
            let panel = SavedPanel {
                format: FORMAT,
                panel_id: live.row.panel_id.clone(),
                title: live.row.title.clone(),
                tags,
                saved_at_ms: self.clock.now_ms(),
                catalog_id: definition.catalog_id.clone(),
                catalog_digest: digest,
                slot: definition.slot.clone(),
                components: definition.components.clone(),
                state: LoroCodec::state(&live.doc),
                origin: match caller {
                    Caller::Person => live.origin(),
                    Caller::Agent => origin::of_the_panel(&live.row.origins),
                }
                .and_then(|told| {
                    origin::in_a_file(told, input.include_conversation_id == Some(true))
                }),
                typed,
                digest: None,
            };
            (panel, live.row.revision)
        };
        let state = keys_in_order(panel.state);
        Ok(StateExportOutput {
            surface_id: input.surface_id,
            revision,
            text: sealed(SavedPanel { state, ..panel })?,
        })
    }

    /// The one shared validation and conversion path used by `a2ui.state_check`,
    /// `a2ui.surface_restore`, and undo-backup verification: validates the
    /// definition and `/state`, builds the Loro document, verifies lossless
    /// round-trip equality, and checks all live bounds on the resulting state
    /// and snapshot.
    pub(super) fn draw_saved(&self, panel: &SavedPanel) -> Result<Drawn, A2uiError> {
        let (definition, text) = drawable(panel, self.catalogs)?;
        let mut doc = self.codec.empty(self.peer)?;
        self.codec
            .set(&mut doc, "/state", &Value::Object(panel.state.clone()))
            .map_err(|error| match error {
                keeper_a2ui_api::PortError::Codec(_) => A2uiError::refuse(
                    reason::SAVED_DAMAGED,
                    "a saved state holds a value that cannot be restored unchanged",
                ),
                other => A2uiError::from(other),
            })?;
        let state = LoroCodec::state(&doc);
        if !exact_map_eq(&panel.state, &state) {
            return Err(A2uiError::refuse(
                reason::SAVED_DAMAGED,
                "a saved state holds a value that cannot be restored unchanged",
            ));
        }
        validate::scan_map(&state, false)?;
        validate::post_state(&state, &definition.components)?;
        let snapshot = SnapshotRow {
            bytes: self.codec.snapshot(&doc)?,
            version: self.codec.version(&doc)?,
        };
        blob_bytes(snapshot.bytes.len())?;
        Ok(Drawn {
            definition,
            text,
            snapshot,
            state,
            doc,
        })
    }

    /// Validate that `panel` (already validated into `drawn_definition` /
    /// `drawn_text`) can be restored in place onto `live`: checks panel
    /// identity, catalog drawability, destination-specific `slot` +
    /// `catalog_digest` envelope size (`a2uiBatchMaxBytes`), counter headroom
    /// for both the restore and an immediate Undo transition within `MAX_SAFE`
    /// (allowing the final counter slot ONLY for an unmodified immediate Undo
    /// targeting the originating `surface_id` at its exact post-restore
    /// `(epoch, definition_rev, revision)`), and ALWAYS preserves the displaced
    /// live state transactionally in `kept` (omitting `undo` from the response
    /// when no further in-place transition remains).
    ///
    /// Used by `a2ui.state_check`, `a2ui.kept_list`, and
    /// `a2ui.surface_restore(here = Some(..))` so advertised destinations and
    /// actual restore eligibility cannot diverge.
    #[allow(clippy::too_many_arguments, reason = "one shared restore-here planner")]
    fn plan_restore_here(
        &self,
        inner: &Inner,
        live: &Live,
        panel: &SavedPanel,
        drawn_definition: &Definition,
        drawn_text: &str,
        declared: &[&str],
        terminal_undo: Option<&(String, UndoTarget)>,
        now: u64,
    ) -> Result<HerePlan, A2uiError> {
        if live.row.panel_id != panel.panel_id {
            return Err(A2uiError::refuse(
                reason::OTHER_PANEL,
                "a saved state takes the place of its own panel only",
            ));
        }
        if live.is_live() && !live.drawn(self.catalogs) {
            // Kept it would be, and nothing here could draw it again: that would
            // be no undo.
            return Err(A2uiError::refuse(
                reason::SAVED_NEWER,
                "the present panel is from a newer keeper and stays",
            ));
        }
        let mut definition = drawn_definition.clone();
        definition.slot = match &live.definition {
            Some(present) => present.slot.clone(),
            // Its row says no more where it stood; the saved state may, as long
            // as somebody declares that place.
            None => panel
                .slot
                .as_ref()
                .filter(|slot| declared.contains(&slot.as_str()))
                .cloned(),
        };
        let text = if definition.slot.is_some() {
            definition.stored()?
        } else {
            drawn_text.to_owned()
        };

        // Ensure counter headroom for the restore transition AND an immediate
        // Undo transition. The final single counter slot is permitted ONLY for
        // an immediate, unmodified Undo targeting the originating `surface_id`
        // at its exact post-restore `(epoch, definition_rev, revision)`.
        let definition_rev = next_definition_rev(live.row.definition_rev)?;
        let epoch = inner.next_epoch(&live.row.surface_id)?;
        let def_has_second = next_definition_rev(definition_rev).is_ok();
        let epoch_has_second = has_epoch_headroom(epoch, 1);
        let terminal_undo_match = terminal_undo.is_some_and(|(origin_surface, target)| {
            live.is_live()
                && live.row.surface_id == *origin_surface
                && live.row.epoch == target.epoch
                && live.row.definition_rev == target.definition_rev
                && live.row.revision == target.revision
        });
        let offer_undo = if !live.is_live() {
            false
        } else if def_has_second && epoch_has_second {
            true
        } else if terminal_undo_match {
            false
        } else if !def_has_second {
            return Err(A2uiError::internal(
                "the surface's definition revisions are exhausted",
            ));
        } else {
            return Err(A2uiError::internal("the surface epochs are exhausted"));
        };

        // Never skip keeping the displaced live state: even on the final
        // counter slot, preserve it transactionally in `kept` and refuse
        // replacement if preservation cannot be guaranteed.
        let kept = if live.is_live() {
            let mut state = last_state(live, KeptWhy::RestoredOver, now)?;
            if offer_undo {
                if let Some(state) = &mut state {
                    state.undo_target = Some(UndoTarget {
                        epoch,
                        definition_rev,
                        revision: live.row.revision + 1,
                    });
                }
            }
            state
        } else {
            None
        };
        if let Some(kept) = &kept {
            // Validate every owner's live typed row on the displaced surface
            // before replacing it so Restore here never produces an unusable
            // Undo backup (H9).
            let live_typed_rows = self.backend.surface_typed_raw(&live.row.surface_id)?;
            let mut live_typed_bytes: u64 = 0;
            for raw in &live_typed_rows {
                let Some(text) = raw.as_deref().filter(|t| parse_kept_typed(t).is_some()) else {
                    return Err(A2uiError::refuse(
                        reason::SAVED_DAMAGED,
                        "the present panel's unsent typed text is damaged and cannot be kept",
                    ));
                };
                live_typed_bytes =
                    live_typed_bytes.saturating_add(u64::try_from(text.len()).unwrap_or(u64::MAX));
            }
            self.keepable_with_extra(kept, live_typed_bytes)?;
            // Validate the backup through the exact restore path (including any
            // digest and slot envelope added when restoring back `here`) so we
            // never replace a live panel with an unusable backup (D-125).
            let backup_reading = Reading::of_kept(whole_of(kept));
            if let Some(refused) = backup_reading.refused {
                return Err(refused);
            }
            let backup_panel = backup_reading.panel.ok_or_else(damaged)?;
            let backup_drawn = self.draw_saved(&backup_panel)?;
            if offer_undo && definition.slot.is_some() {
                let mut undo_definition = backup_drawn.definition;
                undo_definition.slot.clone_from(&definition.slot);
                undo_definition.stored()?;
            }
        }

        Ok(HerePlan {
            definition,
            text,
            kept,
            offer_undo,
            definition_rev,
            epoch,
        })
    }

    /// All held surfaces of `panel`'s `panel_id` that pass
    /// [`Store::plan_restore_here`], shared by `state_check` and `kept_list`.
    pub(super) fn eligible_here(
        &self,
        inner: &Inner,
        reading: &Reading,
        drawn: &Drawn,
        declared: &[&str],
        now: u64,
    ) -> Vec<String> {
        let Some(panel) = &reading.panel else {
            return Vec::new();
        };
        inner
            .surfaces
            .values()
            .filter(|live| live.row.panel_id == panel.panel_id)
            .filter(|live| {
                self.plan_restore_here(
                    inner,
                    live,
                    panel,
                    &drawn.definition,
                    &drawn.text,
                    declared,
                    reading.terminal_undo.as_ref(),
                    now,
                )
                .is_ok()
            })
            .map(|live| live.row.surface_id.clone())
            .collect()
    }

    /// [`Store::state_check_declared`] in a composition that declares no slot.
    #[cfg(test)]
    pub(crate) fn state_check(
        &self,
        input: &StateCheckInput,
    ) -> Result<StateCheckOutput, A2uiError> {
        self.state_check_declared(input, &[])
    }

    /// `a2ui.state_check`: whether a file's text, or a kept state, may be drawn, what is in it,
    /// and how the panels of its id that are shown now differ from it. What
    /// is wrong with the text is the answer, not an error. The person alone
    /// asks.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn state_check_declared(
        &self,
        input: &StateCheckInput,
        declared: &[&str],
    ) -> Result<StateCheckOutput, A2uiError> {
        self.retry_erasure();
        let owner = self.owner_snapshot()?.owner;
        let reading = self.reading_for(input.text.as_deref(), input.kept_id.as_deref(), &owner)?;
        let (drawn, refused) = match (&reading.refused, &reading.panel) {
            (Some(refused), _) => (None, Some(refused.clone())),
            (None, None) => (None, Some(damaged())),
            (None, Some(panel)) => match self.draw_saved(panel) {
                Ok(drawn) => (Some(drawn), None),
                Err(error) if error.code() == Code::Internal => return Err(error),
                Err(error) => (None, Some(error)),
            },
        };
        let (now, here) = match &reading.panel {
            None => (Vec::new(), Vec::new()),
            Some(panel) => {
                let inner = self.read()?;
                let now = inner
                    .surfaces
                    .values()
                    .filter(|live| live.is_live() && live.row.panel_id == panel.panel_id)
                    .map(|live| compared(live, panel))
                    .collect();
                let here = match &drawn {
                    None => Vec::new(),
                    Some(drawn) => {
                        let check_now = self.clock.now_ms();
                        self.eligible_here(&inner, &reading, drawn, declared, check_now)
                    }
                };
                (now, here)
            }
        };
        let mut saved = reading.panel;
        if let Some(panel) = &mut saved {
            let secrets = validate::secret_draft_paths(&panel.components);
            if !secrets.is_empty() {
                if let Some(mut typed) = panel.typed.take() {
                    validate::strip_secret_typed(&mut typed, &secrets);
                    panel.typed = (!typed.is_empty()).then_some(typed);
                }
            }
        }
        Ok(StateCheckOutput {
            drawable: refused.is_none(),
            reason: refused.and_then(|error| error.reason().map(str::to_owned)),
            changed: reading.changed,
            saved,
            parts: reading.parts,
            now,
            here,
        })
    }

    /// The saved state a caller names: a file's text or a kept state's id,
    /// exposing kept unsent typing strictly for `owner`.
    fn reading_for(
        &self,
        text: Option<&str>,
        kept_id: Option<&str>,
        owner: &TypedOwner,
    ) -> Result<Reading, A2uiError> {
        match (text, kept_id) {
            (Some(text), None) => Ok(Reading::of(text)),
            (None, Some(kept_id)) => Ok(Reading::of_kept(self.kept_state_for(kept_id, owner)?)),
            _ => Err(A2uiError::refuse(
                reason::SAVED_SOURCE,
                "a file's text or a kept state's id, one of the two",
            )),
        }
    }

    /// [`Store::surface_restore_declared`] in a composition that declares no
    /// slot.
    #[cfg(test)]
    pub(crate) fn surface_restore(
        &self,
        input: &SurfaceRestoreInput,
    ) -> Result<SurfaceRestoreOutput, A2uiError> {
        self.surface_restore_declared(input, &[])
    }

    /// `a2ui.surface_restore`: draw a file's text or a kept state, all of it or
    /// nothing: beside the others ([`Store::restore_beside`]), or `here`, in the
    /// place of the same panel ([`Store::restore_here`]). `declared` are the
    /// slots the composition's modules declare.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_restore_declared(
        &self,
        input: &SurfaceRestoreInput,
        declared: &[&str],
    ) -> Result<SurfaceRestoreOutput, A2uiError> {
        self.retry_erasure();
        let id = match &input.here {
            Some(here) => here.clone(),
            None => format!("{RESTORED_ID}{}", new_panel_id()?),
        };
        let bytes = input.text.as_ref().map_or(0, String::len);
        traced(&id, bytes, || {
            // Capture the authoritative owner snapshot ONCE before reading any
            // kept typing, and revalidate it under the store write lock right
            // before committing so an account switch mid-restore can never
            // transfer A's draft to B (C1).
            validate::surface_id(&id)?;
            let initial_owner = self.owner_snapshot()?;
            let reading = self.reading_for(
                input.text.as_deref(),
                input.kept_id.as_deref(),
                &initial_owner.owner,
            )?;
            if let Some(refused) = reading.refused {
                return Err(refused);
            }
            let panel = reading.panel.ok_or_else(damaged)?;
            if panel.typed.as_ref().is_some_and(|typed| !typed.is_empty()) {
                // What was typed is drawn with it and gets a row, which has to be somebody's.
                known(initial_owner.owner.clone())?;
            }
            let drawn = self.draw_saved(&panel)?;
            let (revision, undo) = if input.here.is_some() {
                // A kept state that is drawn in the place of its panel is live again
                // and kept no more for this owner (while preserving the row if
                // another account holds `kept_typed` on it). A look beside takes
                // nothing, and what the person kept themselves stays.
                let taken = input.kept_id.as_ref().filter(|_| !reading.by_person);
                let taken = taken.map(|kept_id| Change::TakeKept {
                    kept_id: kept_id.clone(),
                    owner: initial_owner.owner.clone(),
                });
                self.restore_here(
                    &id,
                    panel,
                    drawn,
                    declared,
                    taken,
                    reading.terminal_undo.as_ref(),
                    reading.kept,
                    &initial_owner,
                )?
            } else {
                (
                    self.restore_beside(&id, panel, drawn, &initial_owner)?,
                    None,
                )
            };
            let out = SurfaceRestoreOutput {
                surface_id: id.clone(),
                revision,
                changed: reading.changed,
                undo,
            };
            Ok((out, revision))
        })
    }

    /// Draw a saved state in the place of the surface `id`, which is of the same
    /// panel: as a new document, so that no change made of the present one
    /// anywhere merges into it. The present state is kept in the same commit, and
    /// its kept id is what undoes this; where it cannot be kept nothing happens. A
    /// dismissed surface has none.
    ///
    /// The surface stays what it is: its token, its marks and its slot. What was
    /// told of who drew it stays too, and stands behind what the saved state says
    /// until the agent draws anew ([`origin::put_here`]). An agent
    /// that has the token finds `surface_restored` in the action log, and changes
    /// nothing until it has read that ([`Live::heard`]).
    #[allow(
        clippy::too_many_arguments,
        reason = "one cohesive restore-here commit"
    )]
    fn restore_here(
        &self,
        id: &str,
        panel: SavedPanel,
        drawn: Drawn,
        declared: &[&str],
        taken: Option<Change>,
        terminal_undo: Option<&(String, UndoTarget)>,
        kept: Option<PanelOrigins>,
        initial_owner: &OwnerSnapshot,
    ) -> Result<(u64, Option<String>), A2uiError> {
        let mut inner = self.write()?;
        let live = inner
            .surfaces
            .get(id)
            .ok_or_else(A2uiError::unknown_surface)?;
        let now = self.clock.now_ms();
        let plan = self.plan_restore_here(
            &inner,
            live,
            &panel,
            &drawn.definition,
            &drawn.text,
            declared,
            terminal_undo,
            now,
        )?;
        let undo = plan
            .offer_undo
            .then(|| plan.kept.as_ref().map(|kept| kept.kept_id.clone()))
            .flatten();
        let mut row = SurfaceRow {
            origins: origin::put_here(&live.row, panel.origin, kept),
            title: panel.title,
            definition_rev: plan.definition_rev,
            definition: Some(plan.text),
            revision: live.row.revision + 1,
            last_active_ms: now,
            epoch: plan.epoch,
            ..live.row.clone()
        };
        let mut actions = live.actions.clone();
        let mut told = Vec::new();
        if live.row.owner_token_sha256.is_some() {
            told = Self::tell_restored(live, &mut row, &mut actions, now)?;
        }
        let secrets = validate::secret_draft_paths(&drawn.definition.components);
        let restored_typed = panel
            .typed
            .clone()
            .map(|mut map| {
                validate::strip_secret_typed(&mut map, &secrets);
                keys_in_order(map)
            })
            .filter(|map| !map.is_empty());
        let had_live_backup = plan.kept.is_some();
        let strip_secrets_on_disk = !secrets.is_empty();
        let mut changes: Vec<Change> = taken.into_iter().collect();
        if strip_secrets_on_disk {
            changes.push(Change::StripTypedSecrets {
                surface_id: id.to_owned(),
                secret_paths: secrets.into_iter().collect(),
            });
        }
        changes.extend(plan.kept.map(Change::KeepState));
        changes.push(Change::PutSurface(row.clone()));
        changes.push(Change::ReplaceState {
            surface_id: id.to_owned(),
            snapshot: Some(drawn.snapshot),
            covered: live.deltas_held,
        });
        if had_live_backup {
            changes.push(Change::ClearSurfaceTyped {
                surface_id: id.to_owned(),
            });
        }
        if let Some(typed) = restored_typed {
            validate::typed_map_stored(&typed)?;
            let json =
                serde_json::to_string(&typed).map_err(|e| A2uiError::internal(e.to_string()))?;
            let bytes = u64::try_from(json.len()).unwrap_or(u64::MAX);
            changes.push(Change::PutTyped {
                surface_id: id.to_owned(),
                owner: initial_owner.owner.clone(),
                typed: json,
                bytes,
                updated_at_ms: now,
            });
        } else if !had_live_backup {
            changes.push(Change::DeleteTyped {
                surface_id: id.to_owned(),
                owner: initial_owner.owner.clone(),
            });
        }
        changes.extend(told);

        // Revalidate owner snapshot inside the write lock and atomically inside
        // the backend write transaction right before commit (C1).
        if self.owner_snapshot()? != *initial_owner {
            return Err(A2uiError::refuse(
                reason::TYPED_OWNER_CHANGED,
                "the signed-in account changed during restore; try again",
            ));
        }

        self.backend
            .commit_guarded(&changes, &|| self.guard_owner_snapshot(initial_owner))?;
        self.prune_typed_turns(id, Some(row.epoch));

        let live = inner
            .surfaces
            .get_mut(id)
            .ok_or_else(A2uiError::unknown_surface)?;
        live.row = row;
        live.definition = Some(plan.definition);
        live.doc = drawn.doc;
        live.deltas_held = 0;
        live.actions = actions;
        live.save_ask = None;
        let turn = self.batch_turn(id, live.row.epoch);
        let batch = full_batch(live, drawn.state, self.catalogs, turn);
        let revision = live.row.revision;
        self.emit(&batch, false);
        drop(inner);
        if strip_secrets_on_disk {
            let _ = self.wipe_after_erasure(now);
        }
        Ok((revision, undo))
    }

    /// Draw a saved state as the new surface `id` beside the others. It gets no
    /// slot, keeps the panel's id, and is marked `restored`: nobody holds a
    /// token of it, so it takes no action. It counts as an agent's work
    /// (`wire_authored`), for that is what is drawn: it leaves this device
    /// only to a target the wire reaches. In a full store it takes the place
    /// of a dismissed surface, at once, and never of a live one.
    fn restore_beside(
        &self,
        id: &str,
        panel: SavedPanel,
        drawn: Drawn,
        initial_owner: &OwnerSnapshot,
    ) -> Result<u64, A2uiError> {
        let mut inner = self.write()?;
        if inner.surfaces.contains_key(id) {
            return Err(A2uiError::internal("a random surface id came twice"));
        }
        let given_up = Self::dismissed_places(&inner)?;
        let row = SurfaceRow {
            surface_id: id.to_owned(),
            title: panel.title,
            definition_rev: next_definition_rev(0)?,
            definition: Some(drawn.text),
            revision: inner.first_revision(id),
            owner_token_sha256: None,
            last_active_ms: self.clock.now_ms(),
            action_seq: 0,
            epoch: inner.next_epoch(id)?,
            wire_authored: true,
            panel_id: panel.panel_id,
            restored: true,
            unread_restore: 0,
            // Nobody told of this panel: what is known is what the file, or the
            // kept state, says.
            origins: PanelOrigins {
                own: None,
                saved: Some(SavedWord(panel.origin)),
            },
        };
        let restored_typed = panel
            .typed
            .clone()
            .map(|mut map| {
                let secrets = validate::secret_draft_paths(&drawn.definition.components);
                validate::strip_secret_typed(&mut map, &secrets);
                keys_in_order(map)
            })
            .filter(|map| !map.is_empty());
        let mut changes: Vec<Change> = given_up
            .iter()
            .map(|victim| Change::EvictSurface {
                surface_id: victim.clone(),
            })
            .collect();
        changes.push(Change::PutSurface(row.clone()));
        changes.push(Change::ReplaceState {
            surface_id: id.to_owned(),
            snapshot: Some(drawn.snapshot),
            covered: 0,
        });
        if let Some(typed) = restored_typed {
            validate::typed_map_stored(&typed)?;
            let json =
                serde_json::to_string(&typed).map_err(|e| A2uiError::internal(e.to_string()))?;
            let bytes = u64::try_from(json.len()).unwrap_or(u64::MAX);
            changes.push(Change::PutTyped {
                surface_id: id.to_owned(),
                owner: initial_owner.owner.clone(),
                typed: json,
                bytes,
                updated_at_ms: row.last_active_ms,
            });
        }

        // Revalidate owner snapshot inside the write lock and atomically inside
        // the backend write transaction right before commit (C1).
        if self.owner_snapshot()? != *initial_owner {
            return Err(A2uiError::refuse(
                reason::TYPED_OWNER_CHANGED,
                "the signed-in account changed during restore; try again",
            ));
        }

        self.backend
            .commit_guarded(&changes, &|| self.guard_owner_snapshot(initial_owner))?;

        for victim in given_up {
            self.evicted(&mut inner, &victim);
        }
        let live = Live {
            row,
            definition: Some(drawn.definition),
            doc: drawn.doc,
            deltas_held: 0,
            actions: Vec::new(),
            told: AtomicU64::new(0),
            save_ask: None,
        };
        let revision = live.row.revision;
        let turn = self.batch_turn(id, live.row.epoch);
        let batch = full_batch(&live, drawn.state, self.catalogs, turn);
        inner.surfaces.insert(id.to_owned(), live);
        self.emit(&batch, false);
        Ok(revision)
    }

    /// The dismissed surfaces a restored one takes the place of, the longest
    /// at rest first: none while it fits, and `SURFACE_LIMIT` when too few
    /// are dismissed. A live one never gives way, however long it has rested:
    /// a person who looks back loses nothing that is open.
    fn dismissed_places(inner: &Inner) -> Result<Vec<String>, A2uiError> {
        let max = usize::try_from(LIMITS.max_surfaces).unwrap_or(usize::MAX);
        let excess = (inner.surfaces.len() + 1).saturating_sub(max);
        let mut dismissed: Vec<&SurfaceRow> = inner
            .surfaces
            .values()
            .filter(|live| !live.is_live())
            .map(|live| &live.row)
            .collect();
        if dismissed.len() < excess {
            return Err(A2uiError::refuse(
                reason::SURFACE_LIMIT,
                "a2uiMaxSurfaces surfaces and too few dismissed",
            ));
        }
        dismissed.sort_by_key(|row| (row.last_active_ms, row.surface_id.clone()));
        Ok(dismissed
            .into_iter()
            .take(excess)
            .map(|row| row.surface_id.clone())
            .collect())
    }
}
