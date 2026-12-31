//! The kept states of panels (D-125): what keeper keeps by itself before a panel
//! goes or is replaced, and what the person keeps of one that stays, on this
//! device alone; and what they see of it.
//!
//! A state is kept by a change of the commit that takes it away, and before it,
//! so there is no moment with neither and none with half. Nothing of its content
//! is logged, and no agent is told that there is one.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::Ordering;

use keeper_a2ui_api::op::{
    KeptListInput, KeptListOutput, KeptPanel, KeptRemoveInput, KeptRemoveOutput, LeftPanel,
    LeftWhy, SavedPart, SavedParts, StateKeepInput, StateKeepOutput,
};
use keeper_a2ui_api::saved::{KeptWhy, SavedPanel, FORMAT};
use keeper_a2ui_api::{
    reason, Change, Floors, KeptContent, KeptRow, KeptState, KeptWhole, OwnerSnapshot,
    StateBackend, StateCodec, StoredSurface, SurfaceRow, TypedOwner, LIMITS,
};
use loro::LoroDoc;
use serde_json::Value;

use super::save_ask::save_ask_batch;
use super::saved::{
    keys_in_order, new_panel_id, parse_kept_definition, parse_kept_json_state, parse_kept_typed,
    Reading,
};
use super::{check_definition, traced, Caller, Inner, Key, Live, Store};
use crate::codec::LoroCodec;
use crate::error::{A2uiError, Code};
use crate::validate;

/// How deep `/state` may nest to be kept as JSON; `serde_json` reads 127.
const JSON_DEPTH: usize = 120;

/// Whether `value` nests deeper than `left` containers.
fn deeper(value: &Value, left: usize) -> bool {
    match value {
        Value::Object(map) => left == 0 || map.values().any(|value| deeper(value, left - 1)),
        Value::Array(items) => left == 0 || items.iter().any(|value| deeper(value, left - 1)),
        _ => false,
    }
}

fn expired(row: &KeptRow) -> bool {
    row.age_ms >= LIMITS.kept_ttl_ms
}

/// What is to be kept of the surface `row`, as `content`.
fn kept_as(
    row: &SurfaceRow,
    why: KeptWhy,
    now: u64,
    content: KeptContent,
) -> Result<KeptState, A2uiError> {
    Ok(KeptState {
        kept_id: new_panel_id()?,
        panel_id: row.panel_id.clone(),
        surface_id: row.surface_id.clone(),
        why,
        kept_at_ms: now,
        wire_authored: row.wire_authored,
        origins: row.origins.clone(),
        content,
        undo_target: None,
    })
}

/// The last state of `live`; `None` for a dismissed panel, which has none.
pub(super) fn last_state(
    live: &Live,
    why: KeptWhy,
    now: u64,
) -> Result<Option<KeptState>, A2uiError> {
    let Some(definition) = live.row.definition.clone() else {
        return Ok(None);
    };
    let title = live.row.title.clone();
    let state = Value::Object(keys_in_order(LoroCodec::state(&live.doc)));
    let content = if deeper(&state, JSON_DEPTH) {
        // Not the panel's own document: its history may be many times the state.
        let mut alone = LoroDoc::new();
        LoroCodec.set(&mut alone, "/state", &state)?;
        KeptContent::Blob {
            title,
            definition,
            snapshot: LoroCodec.snapshot(&alone)?,
        }
    } else {
        KeptContent::Json {
            title,
            definition,
            state: state.to_string(),
        }
    };
    kept_as(&live.row, why, now, content).map(Some)
}

/// What a kept state holds, as a file of it would, and what of it cannot be read,
/// with the rest. The first is `None` where a definition or a state is missing.
pub(super) fn saved_of(kept: KeptWhole) -> (Option<SavedPanel>, Option<SavedParts>) {
    let mut lost = Vec::new();
    if kept.title_lost {
        lost.push(SavedPart::Title);
    }
    let definition = kept.definition.as_deref().and_then(parse_kept_definition);
    if definition.is_none() {
        lost.push(SavedPart::Definition);
    }
    let state = if kept.state_lost {
        None
    } else if let Some(text) = kept.state {
        parse_kept_json_state(&text)
    } else if !kept.row.raw {
        None
    } else {
        let doc = LoroDoc::new();
        let read = kept.blobs.iter().take_while(|blob| {
            LoroCodec::import_status(&doc, blob).is_ok_and(|status| !status.pending)
        });
        let read = read.count();
        if 0 < read && read < kept.blobs.len() {
            lost.push(SavedPart::LastChanges);
        }
        (read > 0).then(|| LoroCodec::state(&doc))
    };
    if state.is_none() {
        lost.push(SavedPart::State);
    }
    let mut typed_lost = kept.typed_lost;
    let typed = if typed_lost {
        None
    } else if let Some(text) = kept.typed.as_deref() {
        if let Some(mut map) = parse_kept_typed(text) {
            if let Some(def) = &definition {
                let secrets = validate::secret_draft_paths(&def.components);
                validate::strip_secret_typed(&mut map, &secrets);
            }
            let ordered = keys_in_order(map);
            (!ordered.is_empty()).then_some(ordered)
        } else {
            typed_lost = true;
            None
        }
    } else {
        None
    };
    if typed_lost {
        lost.push(SavedPart::Typed);
    }
    let title = kept.row.title;
    let parts = (!lost.is_empty()).then(|| SavedParts {
        title: title.clone(),
        catalog_id: definition.as_ref().map(|one| one.catalog_id.clone()),
        components: definition.as_ref().map(|one| one.components.clone()),
        state: state.clone(),
        lost,
    });
    // A state that lacks its last changes or its unsent typed text is not the
    // panel's last state, and is not drawn as if it were.
    let whole = parts
        .as_ref()
        .is_none_or(|parts| parts.lost == [SavedPart::Title]);
    let saved = definition
        .zip(state)
        .filter(|_| whole)
        .map(|(definition, state)| SavedPanel {
            format: FORMAT,
            panel_id: kept.row.panel_id,
            title,
            tags: None,
            saved_at_ms: kept.row.kept_at_ms,
            catalog_id: definition.catalog_id,
            catalog_digest: definition.catalog_digest,
            slot: definition.slot,
            components: definition.components,
            state,
            origin: kept.origins.shown().cloned(),
            typed,
            digest: None,
        });
    (saved, parts)
}

/// Reconstruct the [`KeptWhole`] that reading `state` back from storage would
/// yield, so `restore_here` can validate an undo backup through the exact
/// restore path before replacing a live panel.
pub(super) fn whole_of(state: &KeptState) -> KeptWhole {
    let (title, definition, json, blobs, raw, state_lost) = match &state.content {
        KeptContent::Json {
            title,
            definition,
            state,
        } => (
            title.clone(),
            Some(definition.clone()),
            Some(state.clone()),
            Vec::new(),
            false,
            false,
        ),
        KeptContent::Blob {
            title,
            definition,
            snapshot,
        } => (
            title.clone(),
            Some(definition.clone()),
            None,
            vec![snapshot.clone()],
            true,
            false,
        ),
        KeptContent::Held => (None, None, None, Vec::new(), true, true),
    };
    KeptWhole {
        row: KeptRow {
            kept_id: state.kept_id.clone(),
            panel_id: state.panel_id.clone(),
            surface_id: state.surface_id.clone(),
            title,
            why: state.why,
            kept_at_ms: state.kept_at_ms,
            age_ms: 0,
            wire_authored: state.wire_authored,
            bytes: state.bytes(),
            raw,
            has_typed: false,
        },
        title_lost: false,
        state_lost,
        typed_lost: false,
        definition,
        state: json,
        blobs,
        origins: state.origins.clone(),
        typed: None,
        undo_target: state.undo_target,
    }
}

fn unknown_kept() -> A2uiError {
    A2uiError::refuse(reason::UNKNOWN_KEPT, "no such kept state")
}

impl Inner {
    /// [`last_state`] where the panel stays and is only changed: at most once every
    /// `a2uiKeptReplacedEveryMs` for each panel, by an agent or a replica. The caller
    /// says [`Inner::kept_changed`] once it is committed.
    pub(super) fn keep_changed(
        &self,
        live: &Live,
        why: KeptWhy,
        now: u64,
    ) -> Result<Option<KeptState>, A2uiError> {
        // A clock that was set back keeps one more, never one fewer.
        let lately = self
            .kept_changed
            .get(&live.row.panel_id)
            .and_then(|last| now.checked_sub(*last))
            .is_some_and(|age| age < LIMITS.kept_replaced_every_ms);
        if lately {
            return Ok(None);
        }
        last_state(live, why, now)
    }

    /// What `caller` replaces on this device: the person's own replacement is kept
    /// always, an agent's at most once an hour.
    pub(super) fn keep_replaced(
        &self,
        live: &Live,
        caller: Caller,
        now: u64,
    ) -> Result<Option<KeptState>, A2uiError> {
        match caller {
            Caller::Person => last_state(live, KeptWhy::ReplacedByPerson, now),
            Caller::Agent => self.keep_changed(live, KeptWhy::Replaced, now),
        }
    }

    /// A state [`Inner::keep_changed`] answered was kept; prune stale entries
    /// so `kept_changed` stays bounded as panels come and go.
    pub(super) fn note_changed(&mut self, kept: Option<(String, u64)>, now: u64) {
        self.prune_kept_changed(now);
        if let Some((panel_id, at)) = kept {
            self.kept_changed.insert(panel_id, at);
        }
    }

    /// Drop replacement timestamps whose rate-limit window has elapsed or whose
    /// panel is no longer held in `surfaces`.
    pub(super) fn prune_kept_changed(&mut self, now: u64) {
        self.kept_changed.retain(|panel_id, last| {
            let within_window = now
                .checked_sub(*last)
                .is_none_or(|age| age < LIMITS.kept_replaced_every_ms);
            within_window
                && self
                    .surfaces
                    .values()
                    .any(|live| live.row.panel_id == *panel_id)
        });
    }

    /// Forget a removed panel's replacement timestamp once no held surface
    /// still carries its `panel_id`.
    pub(super) fn drop_kept_changed(&mut self, panel_id: &str) {
        if !self
            .surfaces
            .values()
            .any(|live| live.row.panel_id == panel_id)
        {
            self.kept_changed.remove(panel_id);
        }
    }
}

/// `kept` as what [`Inner::note_changed`] notes.
pub(super) fn noted(kept: Option<&KeptState>) -> Option<(String, u64)> {
    kept.filter(|kept| kept.why != KeptWhy::ReplacedByPerson)
        .map(|kept| (kept.panel_id.clone(), kept.kept_at_ms))
}

/// When each panel was last kept because it was only changed, as the backend
/// remembers it.
pub(super) fn last_changed(kept: &[KeptRow]) -> BTreeMap<String, u64> {
    kept.iter()
        .filter(|row| matches!(row.why, KeptWhy::Replaced | KeptWhy::ChangedElsewhere))
        .map(|row| (row.panel_id.clone(), row.kept_at_ms))
        .collect()
}

/// A stored surface that was left where it lies.
pub(super) struct Left {
    row: SurfaceRow,
    bytes: u64,
    why: LeftWhy,
}

/// A stored surface that cannot be read, and how much of it lies there.
pub(super) struct Unreadable {
    pub(super) row: SurfaceRow,
    pub(super) bytes: u64,
}

impl Unreadable {
    pub(super) fn of(stored: StoredSurface) -> Self {
        let texts = [&stored.row.title, &stored.row.definition];
        let blobs = stored.snapshot.iter().map(|snapshot| snapshot.bytes.len());
        let bytes: usize = texts
            .into_iter()
            .flatten()
            .map(String::len)
            .chain(blobs)
            .chain(stored.deltas.iter().map(Vec::len))
            .sum();
        Self {
            row: stored.row,
            bytes: u64::try_from(bytes).unwrap_or(u64::MAX),
        }
    }
}

/// Let go of what a store cannot draw as it opens, each kept first: the
/// `unreadable` rows as they lie, and every live surface whose definition or
/// `/state` does not pass the checks an arrival's do (E03-REQ-37): a drawn one
/// against its catalog, an undrawn (newer) one against its bounds and grammar,
/// any other catalog id outright. A row written by an older or broken build, or
/// edited on disk, is never drawn or streamed. Its floor rises as an eviction's
/// does; a replica keeps the surface.
///
/// None of them keeps the store from opening. What is too large to be kept, and
/// every one of them where the commit fails (a full disk), stays where it lies:
/// the ids answered are of rows the store has not loaded, draws nothing of, and
/// writes nothing over. The next opening tries again.
///
/// # Errors
/// `INTERNAL`: the catalog does not load.
pub(super) fn let_go_of_refused(
    backend: &dyn StateBackend,
    unreadable: Vec<Unreadable>,
    surfaces: &mut BTreeMap<String, Live>,
    floors: &mut Floors,
    now: u64,
) -> Result<BTreeMap<String, Left>, A2uiError> {
    let mut kept = Vec::new();
    let mut gone = Vec::new();
    let mut left = BTreeMap::new();
    let mut take = |row: SurfaceRow, state: Result<Option<KeptState>, A2uiError>, bytes: u64| {
        let bytes = match &state {
            Ok(Some(state)) => bytes.max(state.bytes()),
            _ => bytes,
        };
        let too_large = bytes > LIMITS.kept_max_bytes;
        match state {
            Ok(state) if !too_large => {
                kept.extend(state);
                gone.push((row, bytes));
            }
            _ => {
                tracing::warn!(
                    bytes,
                    "a2ui: a stored panel that cannot be drawn could not be kept and stays"
                );
                let why = if too_large {
                    LeftWhy::TooLarge
                } else {
                    LeftWhy::NotWritten
                };
                left.insert(row.surface_id.clone(), Left { row, bytes, why });
            }
        }
    };
    for Unreadable { row, bytes } in unreadable {
        let state = kept_as(&row, KeptWhy::Refused, now, KeptContent::Held).map(Some);
        take(row, state, bytes);
    }
    let mut refused = Vec::new();
    for (id, live) in surfaces.iter() {
        let Some(definition) = live.definition.as_ref() else {
            continue;
        };
        let checked = check_definition(definition, live.row.title.as_deref()).and_then(|()| {
            validate::post_state(&LoroCodec::state(&live.doc), &definition.components)
        });
        match checked {
            Ok(()) => {}
            Err(error) if error.code() == Code::Internal => return Err(error),
            Err(error) => {
                tracing::warn!(
                    reason = error.reason().unwrap_or_default(),
                    "a2ui: a stored panel that does not pass the checks is not drawn"
                );
                refused.push(id.clone());
            }
        }
    }
    for id in refused {
        if let Some(live) = surfaces.remove(&id) {
            let state = last_state(&live, KeptWhy::Refused, now);
            take(live.row, state, 0);
        }
    }
    if !gone.is_empty() {
        // One transaction: every one goes and is kept, or none is.
        let evicted = gone.iter().map(|(row, _)| Change::EvictSurface {
            surface_id: row.surface_id.clone(),
        });
        let changes: Vec<Change> = kept
            .into_iter()
            .map(Change::KeepState)
            .chain(evicted)
            .collect();
        match backend.commit(&changes) {
            Ok(()) => {
                for (row, _) in gone {
                    let floor = floors.get(&row.surface_id).copied().unwrap_or_default();
                    floors.insert(row.surface_id.clone(), floor.raised(&row, false));
                }
            }
            Err(error) => {
                tracing::warn!(
                    %error,
                    panels = gone.len(),
                    "a2ui: stored panels that cannot be drawn could not be kept and stay"
                );
                left.extend(gone.into_iter().map(|(row, bytes)| {
                    let why = LeftWhy::NotWritten;
                    (row.surface_id.clone(), Left { row, bytes, why })
                }));
            }
        }
    }
    if !left.is_empty() {
        let ids: Vec<String> = left.keys().cloned().collect();
        backend.set_aside(&ids);
    }
    Ok(left)
}

/// What is kept as the store opens, less what is too old, and whether a
/// pending disk rewrite could not finish yet. No failure of these tables keeps
/// the panels from opening: it is said, and they count as empty.
pub(super) fn kept_at_opening(backend: &dyn StateBackend, now: u64) -> (Vec<KeptRow>, bool) {
    let owner = TypedOwner::local_unpaired();
    let kept = backend.kept(now, &owner).unwrap_or_else(|error| {
        tracing::warn!(%error, "a2ui: the kept states cannot be read");
        Vec::new()
    });
    let_go_of_old(backend, now);
    let erasure_pending = if let Err(error) = backend.wipe(now) {
        tracing::warn!(%error, "a2ui: the file is rewritten later, kept states were removed");
        true
    } else {
        false
    };
    (
        kept.into_iter().filter(|row| !expired(row)).collect(),
        erasure_pending,
    )
}

/// Look at the clock and remove what is too old. Asked also where no row that can
/// be read is: one that cannot grows old too. A store that takes nothing right now
/// answers what it holds all the same.
fn let_go_of_old(backend: &dyn StateBackend, now_ms: u64) {
    if let Err(error) = backend.commit(&[Change::ExpireKept { now_ms }]) {
        tracing::warn!(%error, "a2ui: the kept states were not looked through");
    }
}

impl Store {
    /// Test seam: less room for one state than `limits.json` gives.
    #[cfg(test)]
    pub(crate) fn keep_at_most(&self, bytes: u64) {
        self.keeps_at_most.store(bytes, Ordering::SeqCst);
    }

    /// `state` (plus any live typed bytes carried into `kept_typed`) is what an
    /// undo will need: refuse where it would not be kept.
    pub(super) fn keepable_with_extra(
        &self,
        state: &KeptState,
        extra_bytes: u64,
    ) -> Result<(), A2uiError> {
        if state.bytes().saturating_add(extra_bytes) > self.keeps_at_most.load(Ordering::SeqCst) {
            return Err(A2uiError::refuse(
                reason::KEPT_BYTES,
                "the present state is too large to be kept",
            ));
        }
        Ok(())
    }

    /// `a2ui.state_keep`: put the present state of a live surface among the kept
    /// ones at the person's word, with every account's unsent typed text on it, as
    /// for a panel that goes. The surface stays as it is, and its agent hears
    /// nothing of it. It stands on the person's own shelf, where another save of
    /// theirs takes the place of their oldest; `gave_way` tells how many went.
    ///
    /// # Errors
    /// `NOT_FOUND` for an unknown or dismissed surface; `RESOURCE_EXHAUSTED`
    /// `a2ui_kept_bytes` for one too large to be kept.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn state_keep(&self, input: &StateKeepInput) -> Result<StateKeepOutput, A2uiError> {
        self.retry_erasure();
        let id = input.surface_id.as_str();
        traced(id, 0, || {
            validate::surface_id(id)?;
            // The write lock: what is kept is the state no other call is changing.
            let mut inner = self.write()?;
            let live = Self::reach(&inner, Key::Person, id, false)?;
            let revision = live.row.revision;
            let state = last_state(live, KeptWhy::Saved, self.clock.now_ms())?
                .ok_or_else(A2uiError::unknown_surface)?;
            let typed = self.backend.surface_typed_raw(id)?;
            let typed: usize = typed.iter().flatten().map(String::len).sum();
            self.keepable_with_extra(&state, u64::try_from(typed).unwrap_or(u64::MAX))?;
            let mut out = StateKeepOutput {
                surface_id: id.to_owned(),
                kept_id: state.kept_id.clone(),
                panel_id: state.panel_id.clone(),
                kept_at_ms: state.kept_at_ms,
                gave_way: 0,
            };
            let before = self.saved_by_the_person(state.kept_at_ms)?;
            self.backend.commit(&[Change::KeepState(state)])?;
            // Saving ends any standing ask to save this panel, letting a later
            // ask come again (Story 3.1).
            if inner
                .surfaces
                .get_mut(id)
                .is_some_and(|live| live.save_ask.take().is_some())
            {
                self.emit_person(&save_ask_batch(id, revision, None));
            }
            // It is kept: that what went cannot be counted now makes no failure of it.
            let gone = self
                .saved_by_the_person(out.kept_at_ms)
                .map_or(0, |after| before.difference(&after).count());
            out.gave_way = u64::try_from(gone).unwrap_or(u64::MAX);
            Ok((out, revision))
        })
    }

    /// The ids of what the person saved that is not too old at `now`.
    fn saved_by_the_person(&self, now: u64) -> Result<BTreeSet<String>, A2uiError> {
        let rows = self.backend.kept(now, &self.owner_snapshot()?.owner)?;
        let saved = rows
            .into_iter()
            .filter(|row| row.why == KeptWhy::Saved && !expired(row));
        Ok(saved.map(|row| row.kept_id).collect())
    }

    /// The panel the surface `id` shows, or showed when a state of it was last
    /// kept: of `rows`, which are the oldest first.
    fn panel_of(inner: &Inner, rows: &[KeptRow], id: &str) -> Option<String> {
        let held = inner.surfaces.get(id).map(|live| &live.row);
        held.or_else(|| inner.left.get(id).map(|left| &left.row))
            .map(|row| row.panel_id.clone())
            .or_else(|| {
                let last = rows.iter().rev().find(|row| row.surface_id == id);
                last.map(|row| row.panel_id.clone())
            })
    }

    /// One kept state whole for an explicit `owner`, unless it is too old,
    /// exposing only `owner`'s unsent typed text.
    pub(super) fn kept_state_for(
        &self,
        kept_id: &str,
        owner: &TypedOwner,
    ) -> Result<KeptWhole, A2uiError> {
        self.backend
            .kept_whole(kept_id, self.clock.now_ms(), owner)?
            .filter(|kept| !expired(&kept.row))
            .ok_or_else(unknown_kept)
    }

    /// Eligible `here` destinations for one kept row, validated through the
    /// exact `Reading::of_kept` -> `draw_saved` -> `plan_restore_here` path so
    /// `kept_list.here` and `state_check.here` always agree.
    fn kept_here(
        &self,
        inner: &Inner,
        row: &KeptRow,
        owner: &TypedOwner,
        declared: &[&str],
        now_ms: u64,
    ) -> Vec<String> {
        if !inner
            .surfaces
            .values()
            .any(|live| live.row.panel_id == row.panel_id)
        {
            return Vec::new();
        }
        let whole = match self.backend.kept_whole(&row.kept_id, now_ms, owner) {
            Ok(Some(whole)) if !expired(&whole.row) => whole,
            Ok(_) => return Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "a2ui: a kept state could not be checked for restore");
                return Vec::new();
            }
        };
        let reading = Reading::of_kept(whole);
        if reading.refused.is_some() {
            return Vec::new();
        }
        let Some(panel) = &reading.panel else {
            return Vec::new();
        };
        let Ok(drawn) = self.draw_saved(panel) else {
            return Vec::new();
        };
        self.eligible_here(inner, &reading, &drawn, declared, now_ms)
    }

    /// [`Store::kept_list_declared`] in a composition that declares no slot.
    #[cfg(test)]
    pub(crate) fn kept_list(&self, input: &KeptListInput) -> Result<KeptListOutput, A2uiError> {
        self.kept_list_declared(input, &[])
    }

    /// `a2ui.kept_list`: the states kept on this device, newest first, without
    /// what is in them. The person alone asks. What is too old by now is not
    /// answered, and removed once the clock is believed.
    ///
    /// # Errors
    /// `INVALID_ARGUMENT` `a2ui_saved_source` where a panel and a surface are named.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn kept_list_declared(
        &self,
        input: &KeptListInput,
        declared: &[&str],
    ) -> Result<KeptListOutput, A2uiError> {
        if input.panel_id.is_some() && input.surface_id.is_some() {
            return Err(A2uiError::refuse(
                reason::SAVED_SOURCE,
                "a panel or a surface, not both",
            ));
        }
        self.retry_erasure();
        let now_ms = self.clock.now_ms();
        let owner = self.owner_snapshot()?.owner;
        let rows = self.backend.kept(now_ms, &owner)?;
        let_go_of_old(self.backend.as_ref(), now_ms);
        let typed_dropped = self.backend.typed_dropped(&owner)?;
        let seen = self.erasure_pending.load(Ordering::Acquire);
        match self.backend.wipe(now_ms) {
            Ok(()) => self.clear_erasure_pending(seen),
            Err(error) => {
                self.mark_erasure_pending();
                tracing::warn!(%error, "a2ui: the file is rewritten later, kept states were removed");
            }
        }
        let inner = self.read()?;
        let rows: Vec<KeptRow> = rows.into_iter().filter(|row| !expired(row)).collect();
        let of_surface = input
            .surface_id
            .as_deref()
            .map(|id| Self::panel_of(&inner, &rows, id));
        // A surface nothing is known of has no kept state, and not every one.
        let asked = |panel_id: &str| match &of_surface {
            Some(found) => found.as_deref() == Some(panel_id),
            None => input.panel_id.as_deref().is_none_or(|id| id == panel_id),
        };
        let kept = rows
            .into_iter()
            .rev()
            .filter(|row| asked(&row.panel_id))
            .map(|row| KeptPanel {
                here: self.kept_here(&inner, &row, &owner, declared, now_ms),
                kept_id: row.kept_id,
                panel_id: row.panel_id,
                surface_id: row.surface_id,
                title: row.title,
                why: row.why,
                kept_at_ms: row.kept_at_ms,
                bytes: row.bytes,
                raw: row.raw,
                has_typed: row.has_typed,
            })
            .collect();
        let left = inner
            .left
            .iter()
            .filter(|(_, left)| asked(&left.row.panel_id))
            .map(|(surface_id, left)| LeftPanel {
                surface_id: surface_id.clone(),
                title: left.row.title.clone(),
                bytes: left.bytes,
                why: left.why,
            })
            .collect();
        Ok(KeptListOutput {
            panel_id: of_surface.clone().flatten(),
            kept,
            left,
            typed_dropped,
        })
    }

    /// `a2ui.kept_remove`: remove one kept state, every one of a panel, or a panel
    /// that was left where it lies; from the disk too: the file is rewritten, and
    /// where that cannot be now it is owed. The person alone asks. A panel that is
    /// still there may hold the same values in its history.
    ///
    /// # Errors
    /// `NOT_FOUND` `a2ui_unknown_kept`; `INVALID_ARGUMENT` `a2ui_saved_source` for
    /// none or more than one of the three.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn kept_remove(
        &self,
        input: &KeptRemoveInput,
    ) -> Result<KeptRemoveOutput, A2uiError> {
        self.retry_erasure();
        let now_ms = self.clock.now_ms();
        let initial_owner = self.owner_snapshot()?;
        let removed = match (&input.kept_id, &input.panel_id, &input.surface_id) {
            (Some(kept_id), None, None) => {
                self.backend
                    .remove_kept_guarded(kept_id, &initial_owner.owner, &|| {
                        self.guard_owner_snapshot(&initial_owner)
                    })?
            }
            (None, Some(panel_id), None) => {
                self.backend
                    .remove_kept_of_guarded(panel_id, &initial_owner.owner, &|| {
                        self.guard_owner_snapshot(&initial_owner)
                    })?
            }
            (None, None, Some(surface_id)) => {
                self.remove_left(surface_id, &initial_owner)?;
                1
            }
            _ => {
                return Err(A2uiError::refuse(
                    reason::SAVED_SOURCE,
                    "a kept state, a panel, or a surface that was left, one of the three",
                ));
            }
        };
        let seen = self.erasure_pending.load(Ordering::Acquire);
        let erasure_pending = match self.backend.wipe(now_ms) {
            Ok(()) => {
                self.clear_erasure_pending(seen);
                false
            }
            Err(error) => {
                self.mark_erasure_pending();
                tracing::warn!(%error, "a2ui: the file is rewritten later, a state was removed");
                true
            }
        };
        Ok(KeptRemoveOutput {
            removed,
            erasure_pending,
        })
    }

    /// Remove a surface that was left where it lay, and give its id back. As an
    /// eviction it is this device's alone: a replica keeps the surface. Guarded
    /// against concurrent account switches and refuses with `OtherOwnerTyped`
    /// when another account holds live `typed` text on the left surface.
    fn remove_left(
        &self,
        surface_id: &str,
        initial_owner: &OwnerSnapshot,
    ) -> Result<(), A2uiError> {
        let mut inner = self.write()?;
        if !inner.left.contains_key(surface_id) {
            return Err(unknown_kept());
        }
        self.backend.commit_guarded(
            &[Change::RemoveLeft {
                surface_id: surface_id.to_owned(),
                owner: initial_owner.owner.clone(),
            }],
            &|| self.guard_owner_snapshot(initial_owner),
        )?;
        if let Some(left) = inner.left.remove(surface_id) {
            inner.removed(&left.row, false);
        }
        Ok(())
    }
}
