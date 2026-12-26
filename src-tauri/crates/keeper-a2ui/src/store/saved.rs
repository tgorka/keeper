//! Saved states of a panel (D-125): `a2ui.state_export` makes the text of one
//! `*.panel.json` file from a live surface, `a2ui.state_check` says whether
//! such a text may be drawn and what is in it, and `a2ui.surface_restore`
//! draws it again, beside what is there.
//!
//! A file is a text from outside, whoever saved it: it passes the checks a
//! drawn definition and its `/state` pass, whole or not at all. Its digest
//! only tells that somebody changed it. No owner token, no action and nothing
//! typed is ever written into one, and nothing of a file's content is logged.

use std::collections::BTreeSet;

use keeper_a2ui_api::op::{
    PanelNow, StateCheckInput, StateCheckOutput, StateExportOutput, SurfaceInput,
    SurfaceRestoreInput, SurfaceRestoreOutput, ValueChange, ValueDifference,
};
use keeper_a2ui_api::saved::{SavedPanel, FORMAT, MEMBERS};
use keeper_a2ui_api::{reason, Change, SnapshotRow, StateCodec, SurfaceRow, LIMITS};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use super::{
    canonical_json, check_definition, full_batch, next_definition_rev, path_error, random,
    recorded_digest, state_key_pointer, traced, Caller, Definition, Inner, Key, Live, Store,
};
use crate::codec::LoroCodec;
use crate::error::{A2uiError, Code};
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

fn keys_in_order(map: Map<String, Value>) -> Map<String, Value> {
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
    if past_the_files_bound(text.len() + 1) {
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

/// What could be read of a file's text.
struct Reading {
    /// Its members, where they are what they should be. A newer file's are
    /// those this keeper knows, to be looked at and never drawn.
    panel: Option<SavedPanel>,
    /// Its digest is another one, or gone.
    changed: bool,
    /// Why it is not drawn whatever it holds.
    refused: Option<A2uiError>,
}

impl Reading {
    fn refused(error: A2uiError) -> Self {
        Self {
            panel: None,
            changed: false,
            refused: Some(error),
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
        // What another format's digest covers is not known here.
        let changed = format == FORMAT
            && file.get(DIGEST).and_then(Value::as_str) != Some(digest_of(&file).as_str());
        let known: Map<String, Value> = file
            .into_iter()
            .filter(|(key, _)| MEMBERS.contains(&key.as_str()))
            .collect();
        let panel = serde_json::from_value::<SavedPanel>(Value::Object(known))
            .ok()
            .filter(|panel| is_a_panel_id(&panel.panel_id));
        let refused = if from_newer {
            Some(newer())
        } else {
            panel.is_none().then(damaged)
        };
        Self {
            panel,
            changed,
            refused,
        }
    }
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
    validate::post_state(&panel.state, &panel.components)?;
    Ok((definition, text))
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

impl Store {
    /// `a2ui.state_export`: a live surface as the text of one `*.panel.json`
    /// file. It writes no file, and it says to an agent what
    /// `a2ui.state_snapshot` says to it, with the panel's id and slot: no
    /// owner token, no action, nothing typed.
    ///
    /// # Errors
    /// As [`Store::state_get`]; `a2ui_json_depth` for a state nested deeper
    /// than a file can be read.
    pub fn state_export(
        &self,
        caller: Caller,
        input: SurfaceInput,
    ) -> Result<StateExportOutput, A2uiError> {
        validate::surface_id(&input.surface_id)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let (panel, revision) = {
            let inner = self.read()?;
            let live = Self::reach(&inner, key, &input.surface_id, false)?;
            let definition = live
                .definition
                .as_ref()
                .ok_or_else(A2uiError::unknown_surface)?;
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
                saved_at_ms: self.clock.now_ms(),
                catalog_id: definition.catalog_id.clone(),
                catalog_digest: digest,
                slot: definition.slot.clone(),
                components: definition.components.clone(),
                state: LoroCodec::state(&live.doc),
                origin: None,
                typed: None,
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

    /// `a2ui.state_check`: whether a file's text may be drawn, what is in it,
    /// and how the panels of its id that are shown now differ from it. What
    /// is wrong with the text is the answer, not an error. The person alone
    /// asks.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn state_check(
        &self,
        input: &StateCheckInput,
    ) -> Result<StateCheckOutput, A2uiError> {
        let reading = Reading::of(&input.text);
        let refused = match (&reading.refused, &reading.panel) {
            (Some(refused), _) => Some(refused.clone()),
            (None, None) => Some(damaged()),
            (None, Some(panel)) => match drawable(panel, self.catalogs) {
                Ok(_) => None,
                Err(error) if error.code() == Code::Internal => return Err(error),
                Err(error) => Some(error),
            },
        };
        let now = match &reading.panel {
            None => Vec::new(),
            Some(panel) => self
                .read()?
                .surfaces
                .values()
                .filter(|live| live.is_live() && live.row.panel_id == panel.panel_id)
                .map(|live| compared(live, panel))
                .collect(),
        };
        Ok(StateCheckOutput {
            drawable: refused.is_none(),
            reason: refused.and_then(|error| error.reason().map(str::to_owned)),
            changed: reading.changed,
            saved: reading.panel,
            now,
        })
    }

    /// `a2ui.surface_restore`: draw a file's text as a new surface beside the
    /// others, all of it or nothing. It gets an id of keeper's own and no
    /// slot, keeps the panel's id, and is marked `restored`: nobody holds a
    /// token of it, so it takes no action. It counts as an agent's work
    /// (`wire_authored`), for that is what is drawn: it leaves this device
    /// only to a target the wire reaches. In a full store it takes the place
    /// of a dismissed surface, at once, and never of a live one.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_restore(
        &self,
        input: &SurfaceRestoreInput,
    ) -> Result<SurfaceRestoreOutput, A2uiError> {
        let id = format!("{RESTORED_ID}{}", new_panel_id()?);
        traced(&id, input.text.len(), || {
            self.restore(&id, &input.text).map(|out| {
                let revision = out.revision;
                (out, revision)
            })
        })
    }

    fn restore(&self, id: &str, text: &str) -> Result<SurfaceRestoreOutput, A2uiError> {
        // Every check runs before the write lock, as an upsert's do.
        validate::surface_id(id)?;
        let reading = Reading::of(text);
        if let Some(refused) = reading.refused {
            return Err(refused);
        }
        let panel = reading.panel.ok_or_else(damaged)?;
        let (definition, definition_text) = drawable(&panel, self.catalogs)?;
        let mut doc = self.codec.empty(self.peer)?;
        self.codec
            .set(&mut doc, "/state", &Value::Object(panel.state))
            .map_err(path_error)?;
        let snapshot = SnapshotRow {
            bytes: self.codec.snapshot(&doc)?,
            version: self.codec.version(&doc)?,
        };
        let state = LoroCodec::state(&doc);

        let mut inner = self.write()?;
        if inner.surfaces.contains_key(id) {
            return Err(A2uiError::internal("a random surface id came twice"));
        }
        let given_up = Self::dismissed_places(&inner)?;
        let row = SurfaceRow {
            surface_id: id.to_owned(),
            title: panel.title,
            definition_rev: next_definition_rev(0)?,
            definition: Some(definition_text),
            revision: inner.first_revision(id),
            owner_token_sha256: None,
            last_active_ms: self.clock.now_ms(),
            action_seq: 0,
            epoch: inner.next_epoch(id)?,
            wire_authored: true,
            panel_id: panel.panel_id,
            restored: true,
        };
        let mut changes: Vec<Change> = given_up
            .iter()
            .map(|victim| Change::EvictSurface {
                surface_id: victim.clone(),
            })
            .collect();
        changes.push(Change::PutSurface(row.clone()));
        changes.push(Change::ReplaceState {
            surface_id: id.to_owned(),
            snapshot: Some(snapshot),
            covered: 0,
        });

        self.backend.commit(&changes)?;

        for victim in given_up {
            self.evicted(&mut inner, &victim);
        }
        let live = Live {
            row,
            definition: Some(definition),
            doc,
            deltas_held: 0,
            actions: Vec::new(),
        };
        let revision = live.row.revision;
        let batch = full_batch(&live, state, self.catalogs);
        inner.surfaces.insert(id.to_owned(), live);
        self.emit(&batch, false);
        Ok(SurfaceRestoreOutput {
            surface_id: id.to_owned(),
            revision,
            changed: reading.changed,
        })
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
