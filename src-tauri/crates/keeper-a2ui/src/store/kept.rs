//! The last states of panels (D-125): what keeper keeps by itself before a panel
//! goes or is replaced, on this device alone, and what the person sees of it.
//!
//! A state is kept by a change of the commit that takes it away, and before it,
//! so there is no moment with neither and none with half. Nothing of its content
//! is logged, and no agent is told that there is one.

use std::collections::BTreeMap;

use keeper_a2ui_api::op::{
    KeptListInput, KeptListOutput, KeptPanel, KeptRemoveInput, KeptRemoveOutput,
};
use keeper_a2ui_api::saved::{KeptWhy, SavedPanel, FORMAT};
use keeper_a2ui_api::{
    reason, Change, Floors, KeptContent, KeptRow, KeptState, KeptWhole, StateBackend, StateCodec,
    SurfaceRow, LIMITS,
};
use serde_json::{Map, Value};

use super::saved::{keys_in_order, new_panel_id};
use super::{check_definition, Definition, Inner, Live, Store};
use crate::codec::LoroCodec;
use crate::error::{A2uiError, Code};
use crate::validate;

/// Whether a panel the person dismisses, or its agent deletes, leaves its last
/// state behind as one that goes any other way does. The owner has not decided
/// it yet: `true` here turns it on, and nothing else has to change (D-125).
pub(crate) const KEEPS_WHAT_IS_DISMISSED: bool = false;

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

/// Whether what counts from `since` is `length` old at `now`. A clock that says
/// a time before `since` makes nothing old.
fn is_past(since: u64, now: u64, length: u64) -> bool {
    now.checked_sub(since).is_some_and(|age| age >= length)
}

fn expired(row: &KeptRow, now: u64) -> bool {
    is_past(row.counted_from_ms, now, LIMITS.kept_ttl_ms)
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
        counted_from_ms: now.max(row.last_active_ms),
        wire_authored: row.wire_authored,
        content,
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
        KeptContent::Blob {
            title,
            definition,
            snapshot: LoroCodec.snapshot(&live.doc)?,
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

/// What a kept state holds, as a file of it would. `None`: it cannot be read.
pub(super) fn saved_of(kept: KeptWhole) -> Option<SavedPanel> {
    let definition: Definition = serde_json::from_str(kept.definition.as_deref()?).ok()?;
    let state: Map<String, Value> = match kept.state {
        Some(state) => serde_json::from_str(&state).ok()?,
        None => {
            let doc = loro::LoroDoc::new();
            for blob in &kept.blobs {
                if LoroCodec::import_status(&doc, blob).ok()?.pending {
                    return None;
                }
            }
            LoroCodec::state(&doc)
        }
    };
    Some(SavedPanel {
        format: FORMAT,
        panel_id: kept.row.panel_id,
        title: kept.row.title,
        saved_at_ms: kept.row.kept_at_ms,
        catalog_id: definition.catalog_id,
        catalog_digest: definition.catalog_digest,
        slot: definition.slot,
        components: definition.components,
        state,
        origin: None,
        typed: None,
        digest: None,
    })
}

fn unknown_kept() -> A2uiError {
    A2uiError::refuse(reason::UNKNOWN_KEPT, "no such kept state")
}

impl Inner {
    /// [`last_state`] where the panel stays and is only changed: at most once every
    /// `a2uiKeptReplacedEveryMs` for each panel, whoever changes it. The caller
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

    /// A state [`Inner::keep_changed`] answered was kept.
    pub(super) fn note_changed(&mut self, kept: Option<(String, u64)>) {
        if let Some((panel_id, at)) = kept {
            self.kept_changed.insert(panel_id, at);
        }
    }

    /// The held surfaces a saved state of `panel_id` can be put in the place of:
    /// every one of that panel, the dismissed too, but one drawn from a newer
    /// catalog, which nothing here could bring back.
    pub(super) fn places_of(&self, panel_id: &str, store: &Store) -> Vec<String> {
        self.surfaces
            .values()
            .filter(|live| live.row.panel_id == panel_id)
            .filter(|live| !live.is_live() || live.drawn(store.catalogs))
            .map(|live| live.row.surface_id.clone())
            .collect()
    }
}

/// `kept` as what [`Inner::note_changed`] notes.
pub(super) fn noted(kept: Option<&KeptState>) -> Option<(String, u64)> {
    kept.map(|kept| (kept.panel_id.clone(), kept.kept_at_ms))
}

/// When each panel was last kept because it was only changed, as the backend
/// remembers it.
pub(super) fn last_changed(kept: &[KeptRow]) -> BTreeMap<String, u64> {
    kept.iter()
        .filter(|row| matches!(row.why, KeptWhy::Replaced | KeptWhy::ChangedElsewhere))
        .map(|row| (row.panel_id.clone(), row.kept_at_ms))
        .collect()
}

/// Let go of what a store cannot draw as it opens, each kept first: the
/// `unreadable` rows as they lie, and every live surface whose definition or
/// `/state` does not pass the checks an arrival's do (E03-REQ-37): a drawn one
/// against its catalog, an undrawn (newer) one against its bounds and grammar,
/// any other catalog id outright. A row written by an older or broken build, or
/// edited on disk, is never drawn or streamed, and never keeps the store from
/// opening. Its floor rises as an eviction's does; a replica keeps the surface.
///
/// # Errors
/// `INTERNAL`: the catalog does not load, or the commit failed.
pub(super) fn let_go_of_refused(
    backend: &dyn StateBackend,
    unreadable: Vec<SurfaceRow>,
    surfaces: &mut BTreeMap<String, Live>,
    floors: &mut Floors,
    now: u64,
) -> Result<(), A2uiError> {
    let mut kept = Vec::new();
    for row in &unreadable {
        kept.push(kept_as(row, KeptWhy::Refused, now, KeptContent::Held)?);
    }
    let mut gone = unreadable;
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
                    "a2ui: a stored panel that does not pass the checks was kept and evicted"
                );
                kept.extend(last_state(live, KeptWhy::Refused, now)?);
                refused.push(id.clone());
            }
        }
    }
    gone.extend(
        refused
            .iter()
            .filter_map(|id| surfaces.remove(id).map(|live| live.row)),
    );
    if gone.is_empty() {
        return Ok(());
    }
    // One transaction: every refused row goes and is kept, or none is.
    let evicted = gone.iter().map(|row| Change::EvictSurface {
        surface_id: row.surface_id.clone(),
    });
    let changes: Vec<Change> = kept
        .into_iter()
        .map(Change::KeepState)
        .chain(evicted)
        .collect();
    backend.commit(&changes)?;
    for row in gone {
        let floor = floors.get(&row.surface_id).copied().unwrap_or_default();
        floors.insert(row.surface_id.clone(), floor.raised(&row, false));
    }
    Ok(())
}

/// Remove what has been kept long enough, if anything has.
pub(super) fn let_go_of_old(
    backend: &dyn StateBackend,
    kept: &mut Vec<KeptRow>,
    now: u64,
) -> Result<(), A2uiError> {
    if kept.iter().any(|row| expired(row, now)) {
        backend.commit(&[Change::ExpireKept { now_ms: now }])?;
        kept.retain(|row| !expired(row, now));
    }
    Ok(())
}

impl Store {
    /// Keep the last state of `live` where the person dismisses it or its agent
    /// deletes it, if that is on ([`KEEPS_WHAT_IS_DISMISSED`]).
    pub(super) fn keep_dismissed(
        &self,
        live: &Live,
        why: KeptWhy,
    ) -> Result<Option<Change>, A2uiError> {
        if !self.keeps_what_is_dismissed {
            return Ok(None);
        }
        Ok(last_state(live, why, self.clock.now_ms())?.map(Change::KeepState))
    }

    /// Test seam: the switch as it will be once the owner has said yes.
    #[cfg(test)]
    pub(crate) fn keeping_what_is_dismissed(mut self) -> Self {
        self.keeps_what_is_dismissed = true;
        self
    }

    /// One kept state whole, unless it is too old.
    pub(super) fn kept_state(&self, kept_id: &str) -> Result<KeptWhole, A2uiError> {
        let now = self.clock.now_ms();
        self.backend
            .kept_whole(kept_id)?
            .filter(|kept| !expired(&kept.row, now))
            .ok_or_else(unknown_kept)
    }

    /// `a2ui.kept_list`: the states keeper kept by itself, newest first, without
    /// what is in them. The person alone asks. What is too old by now is removed
    /// as it is read.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn kept_list(&self, input: &KeptListInput) -> Result<KeptListOutput, A2uiError> {
        let mut rows = self.backend.kept()?;
        let_go_of_old(self.backend.as_ref(), &mut rows, self.clock.now_ms())?;
        let inner = self.read()?;
        let kept = rows
            .into_iter()
            .rev()
            .filter(|row| input.panel_id.as_ref().is_none_or(|id| *id == row.panel_id))
            .map(|row| KeptPanel {
                here: inner.places_of(&row.panel_id, self),
                kept_id: row.kept_id,
                panel_id: row.panel_id,
                surface_id: row.surface_id,
                title: row.title,
                why: row.why,
                kept_at_ms: row.kept_at_ms,
                bytes: row.bytes,
                raw: row.raw,
            })
            .collect();
        Ok(KeptListOutput { kept })
    }

    /// `a2ui.kept_remove`: remove one kept state for good, from the disk too. The
    /// person alone asks.
    ///
    /// # Errors
    /// `NOT_FOUND` `a2ui_unknown_kept`.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn kept_remove(
        &self,
        input: &KeptRemoveInput,
    ) -> Result<KeptRemoveOutput, A2uiError> {
        self.kept_state(&input.kept_id)?;
        self.backend.commit(&[Change::RemoveKept {
            kept_id: input.kept_id.clone(),
        }])?;
        Ok(KeptRemoveOutput {
            kept_id: input.kept_id.clone(),
        })
    }
}
