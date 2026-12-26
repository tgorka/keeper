//! Saved states of a panel (D-125): `a2ui.state_export` makes the text of one
//! `*.panel.json` file from a live surface, `a2ui.state_check` says whether
//! such a text may be drawn and what is in it, and `a2ui.surface_restore`
//! draws it again, beside what is there or in the place of its own panel. Both
//! take a state keeper kept by itself just as well ([`super::kept`]).
//!
//! A file is a text from outside, whoever saved it: it passes the checks a
//! drawn definition and its `/state` pass, whole or not at all. Its digest
//! only tells that somebody changed it. No owner token, no action and nothing
//! typed is ever written into one, and nothing of a file's content is logged.

use std::collections::BTreeSet;

use keeper_a2ui_api::op::{
    PanelNow, SavedParts, StateCheckInput, StateCheckOutput, StateExportInput, StateExportOutput,
    SurfaceRestoreInput, SurfaceRestoreOutput, ValueChange, ValueDifference,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::saved::{SavedPanel, FORMAT, MEMBERS};
use keeper_a2ui_api::{reason, Change, KeptWhole, SnapshotRow, StateCodec, SurfaceRow, LIMITS};
use keeper_graph_protocol::{okf, tag};
use loro::LoroDoc;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::sync::atomic::AtomicU64;

use super::kept::{last_state, saved_of};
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

pub(super) fn keys_in_order(map: Map<String, Value>) -> Map<String, Value> {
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
    /// Of a damaged kept state: what is left of it, and what is lost.
    parts: Option<SavedParts>,
    /// Its digest is another one, or gone.
    changed: bool,
    /// Why it is not drawn whatever it holds.
    refused: Option<A2uiError>,
}

impl Reading {
    /// Of a state keeper kept by itself.
    fn of_kept(kept: KeptWhole) -> Self {
        let (panel, parts) = saved_of(kept);
        Self {
            refused: panel
                .is_none()
                .then(|| A2uiError::refuse(reason::SAVED_DAMAGED, "the kept state cannot be read")),
            panel,
            parts,
            changed: false,
        }
    }

    fn refused(error: A2uiError) -> Self {
        Self {
            panel: None,
            parts: None,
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
            .filter(|panel| is_a_panel_id(&panel.panel_id))
            .and_then(|panel| {
                let tags = tags_of(panel.tags.as_deref().unwrap_or_default())?;
                Some(SavedPanel { tags, ..panel })
            });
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

/// A saved state that passed every check, ready to be drawn.
struct Drawn {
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

impl Store {
    /// `a2ui.state_export`: a live surface as the text of one `*.panel.json`
    /// file. It writes no file, and it says to an agent what
    /// `a2ui.state_snapshot` says to it, with the panel's id and slot: no
    /// owner token, no action, nothing typed.
    ///
    /// # Errors
    /// As [`Store::state_get`]; `a2ui_tags`; `a2ui_json_depth` for a state nested deeper
    /// than a file can be read.
    pub fn state_export(
        &self,
        caller: Caller,
        input: StateExportInput,
    ) -> Result<StateExportOutput, A2uiError> {
        validate::surface_id(&input.surface_id)?;
        if caller == Caller::Agent && input.tags.is_some() {
            return Err(A2uiError::refuse(
                reason::TAGS,
                "only the person names a saved state's tags",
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

    /// `a2ui.state_check`: whether a file's text, or a kept state, may be drawn, what is in it,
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
        let reading = self.reading(input.text.as_deref(), input.kept_id.as_deref())?;
        let refused = match (&reading.refused, &reading.panel) {
            (Some(refused), _) => Some(refused.clone()),
            (None, None) => Some(damaged()),
            (None, Some(panel)) => match drawable(panel, self.catalogs) {
                Ok(_) => None,
                Err(error) if error.code() == Code::Internal => return Err(error),
                Err(error) => Some(error),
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
                (now, inner.places_of(&panel.panel_id, self))
            }
        };
        Ok(StateCheckOutput {
            drawable: refused.is_none(),
            reason: refused.and_then(|error| error.reason().map(str::to_owned)),
            changed: reading.changed,
            saved: reading.panel,
            parts: reading.parts,
            now,
            here,
        })
    }

    /// The saved state a caller names: a file's text or a kept state's id.
    fn reading(&self, text: Option<&str>, kept_id: Option<&str>) -> Result<Reading, A2uiError> {
        match (text, kept_id) {
            (Some(text), None) => Ok(Reading::of(text)),
            (None, Some(kept_id)) => Ok(Reading::of_kept(self.kept_state(kept_id)?)),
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
        let id = match &input.here {
            Some(here) => here.clone(),
            None => format!("{RESTORED_ID}{}", new_panel_id()?),
        };
        let bytes = input.text.as_ref().map_or(0, String::len);
        traced(&id, bytes, || {
            // Every check of the saved state runs before the write lock, as an
            // upsert's do.
            validate::surface_id(&id)?;
            let reading = self.reading(input.text.as_deref(), input.kept_id.as_deref())?;
            if let Some(refused) = reading.refused {
                return Err(refused);
            }
            let mut panel = reading.panel.ok_or_else(damaged)?;
            let (definition, text) = drawable(&panel, self.catalogs)?;
            let mut doc = self.codec.empty(self.peer)?;
            self.codec
                .set(
                    &mut doc,
                    "/state",
                    &Value::Object(std::mem::take(&mut panel.state)),
                )
                .map_err(path_error)?;
            let drawn = Drawn {
                definition,
                text,
                snapshot: SnapshotRow {
                    bytes: self.codec.snapshot(&doc)?,
                    version: self.codec.version(&doc)?,
                },
                state: LoroCodec::state(&doc),
                doc,
            };
            let (revision, undo) = if input.here.is_some() {
                // A kept state that is drawn in the place of its panel is live again
                // and kept no more: undoing to and fro takes two places among the
                // kept ones and not ten. A look beside takes nothing.
                let taken = input.kept_id.as_ref().map(|kept_id| Change::TakeKept {
                    kept_id: kept_id.clone(),
                });
                self.restore_here(&id, panel, drawn, declared, taken)?
            } else {
                (self.restore_beside(&id, panel, drawn)?, None)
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
    /// The surface stays what it is: its token, its marks and its slot. An agent
    /// that has the token finds `surface_restored` in the action log, and changes
    /// nothing until it has read that ([`Live::heard`]).
    fn restore_here(
        &self,
        id: &str,
        panel: SavedPanel,
        drawn: Drawn,
        declared: &[&str],
        taken: Option<Change>,
    ) -> Result<(u64, Option<String>), A2uiError> {
        let mut inner = self.write()?;
        let live = inner
            .surfaces
            .get(id)
            .ok_or_else(A2uiError::unknown_surface)?;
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
        let mut definition = drawn.definition;
        definition.slot = match &live.definition {
            Some(present) => present.slot.clone(),
            // Its row says no more where it stood; the saved state may, as long
            // as somebody declares that place.
            None => panel.slot.filter(|slot| declared.contains(&slot.as_str())),
        };
        let text = if definition.slot.is_some() {
            definition.stored()?
        } else {
            drawn.text
        };
        let now = self.clock.now_ms();
        let kept = last_state(live, KeptWhy::RestoredOver, now)?;
        if let Some(kept) = &kept {
            self.keepable(kept)?;
        }
        let undo = kept.as_ref().map(|kept| kept.kept_id.clone());
        let mut row = SurfaceRow {
            title: panel.title,
            definition_rev: next_definition_rev(live.row.definition_rev)?,
            definition: Some(text),
            revision: live.row.revision + 1,
            last_active_ms: now,
            epoch: inner.next_epoch(id)?,
            ..live.row.clone()
        };
        let mut actions = live.actions.clone();
        let mut told = Vec::new();
        if live.row.owner_token_sha256.is_some() {
            told = Self::tell_restored(live, &mut row, &mut actions, now)?;
        }
        let mut changes: Vec<Change> = taken.into_iter().collect();
        changes.extend(kept.map(Change::KeepState));
        changes.push(Change::PutSurface(row.clone()));
        changes.push(Change::ReplaceState {
            surface_id: id.to_owned(),
            snapshot: Some(drawn.snapshot),
            covered: live.deltas_held,
        });
        changes.extend(told);

        self.backend.commit(&changes)?;

        let live = inner
            .surfaces
            .get_mut(id)
            .ok_or_else(A2uiError::unknown_surface)?;
        live.row = row;
        live.definition = Some(definition);
        live.doc = drawn.doc;
        live.deltas_held = 0;
        live.actions = actions;
        let batch = full_batch(live, drawn.state, self.catalogs);
        let revision = live.row.revision;
        self.emit(&batch, false);
        Ok((revision, undo))
    }

    /// Draw a saved state as the new surface `id` beside the others. It gets no
    /// slot, keeps the panel's id, and is marked `restored`: nobody holds a
    /// token of it, so it takes no action. It counts as an agent's work
    /// (`wire_authored`), for that is what is drawn: it leaves this device
    /// only to a target the wire reaches. In a full store it takes the place
    /// of a dismissed surface, at once, and never of a live one.
    fn restore_beside(&self, id: &str, panel: SavedPanel, drawn: Drawn) -> Result<u64, A2uiError> {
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
            snapshot: Some(drawn.snapshot),
            covered: 0,
        });

        self.backend.commit(&changes)?;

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
        };
        let revision = live.row.revision;
        let batch = full_batch(&live, drawn.state, self.catalogs);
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
