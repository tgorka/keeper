//! Unsent typed text on a live panel (Story 1.4, AD-18): `a2ui.typed_keep` and
//! `a2ui.typed_get`.
//!
//! Typed text lives exclusively in `a2ui.db` on this device (never replicated
//! by `SyncularBackend`, never read by agents), strictly partitioned by the
//! daemon's authoritative [`TypedOwner`] `(server, person)`. Every `typed_get`
//! issues a random 53-bit `turn` token bound to `(owner_snapshot, surface_id,
//! surface_epoch)`, and `typed_keep` requires that exact active token —
//! omitting `turn` is refused during input parsing with `INVALID_ARGUMENT`,
//! while unknown, cross-reopen, unobserved `A -> B -> A`, or pre-restore
//! delayed tokens are refused with `CONFLICT` (`a2ui_typed_owner_changed`).
//! Secret-marked fields are stripped before touching disk, and typed values are
//! never logged or quoted in errors.

use keeper_a2ui_api::op::{TypedGetInput, TypedGetOutput, TypedKeepInput, TypedKeepOutput};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{reason, Change, TypedOwner};
use serde_json::{Map, Value};

use super::kept::last_state;
use super::saved::{keys_in_order, parse_kept_typed};
use super::{components_of, traced, Key, Store};
use crate::error::A2uiError;
use crate::validate;

impl Store {
    /// Read and sanitize `owner`'s live unsent typed map for `surface_id`,
    /// stripping any secret-marked paths bound in `components`. Corrupt or
    /// unreadable rows return an error rather than silently returning an empty
    /// map, without logging payload text.
    pub(super) fn live_typed_for(
        &self,
        surface_id: &str,
        owner: &TypedOwner,
        components: &[Map<String, Value>],
    ) -> Result<Map<String, Value>, A2uiError> {
        let Some(raw) = self.backend.typed_get(surface_id, owner)? else {
            return Ok(Map::new());
        };
        let Some(mut map) = parse_kept_typed(&raw) else {
            tracing::warn!("a2ui: stored live typed row is damaged and cannot be read");
            return Err(A2uiError::refuse(
                reason::SAVED_DAMAGED,
                "stored typed text is damaged and cannot be read",
            ));
        };
        let secrets = validate::secret_draft_paths(components);
        validate::strip_secret_typed(&mut map, &secrets);
        Ok(keys_in_order(map))
    }

    /// `a2ui.typed_keep`: durably persist the current authoritative owner's
    /// unsent typed text for a live surface, or delete and physically erase it
    /// when empty (including when secret stripping empties the map) or when
    /// updating an existing row removes, shortens, or replaces previously
    /// persisted bytes.
    ///
    /// Commits durably to SQLite BEFORE returning `Ok`. Omitting `input.turn`
    /// is refused during input parsing with `INVALID_ARGUMENT`; an unknown or
    /// stale `input.turn` token not matching the current owner snapshot and
    /// live surface document epoch is refused with `CONFLICT`
    /// (`a2ui_typed_owner_changed`) and writes nothing. While nobody can say who
    /// is signed in, and until the first known person's text was read with a turn
    /// given out before, it is refused with `UNAVAILABLE`
    /// (`a2ui_typed_owner_unknown`): a row has to be somebody's, and it replaces
    /// what they had. The first one kept with such a turn puts what it does not hold
    /// of that into the panel's kept states.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn typed_keep(&self, input: TypedKeepInput) -> Result<TypedKeepOutput, A2uiError> {
        self.retry_erasure();
        let surface_id = input.surface_id.clone();
        traced(&surface_id, 0, || {
            validate::surface_id(&input.surface_id)?;
            validate::typed_map(&input.typed)?;
            let now = self.clock.now_ms();
            let (turn, revision, erased) = {
                let inner = self.write()?;
                let live = Self::reach(&inner, Key::Person, &input.surface_id, false)?;
                let live_epoch = live.row.epoch;
                let owner = self.verify_typed_turn(&input.surface_id, live_epoch, input.turn)?;
                let (owner, early) = self.may_keep_typed(&input.surface_id, live_epoch, owner)?;
                let secrets = validate::secret_draft_paths(components_of(live));
                let mut typed = input.typed;
                validate::strip_secret_typed(&mut typed, &secrets);
                let revision = live.row.revision;
                // The turn came with an empty form, so its window may never have shown what
                // was there. That is kept with the panel's state, in the same commit.
                let mut changes: Vec<Change> = Vec::new();
                if early && !self.holds_all_of(&input.surface_id, &owner, &typed) {
                    let former = last_state(live, KeptWhy::ReplacedByPerson, now)?;
                    changes.extend(former.map(Change::KeepState));
                }
                if typed.is_empty() {
                    changes.push(Change::DeleteTyped {
                        surface_id: input.surface_id.clone(),
                        owner,
                    });
                    self.backend.commit_guarded(&changes, &|| {
                        self.guard_typed_turn(&input.surface_id, live_epoch, input.turn)
                    })?;
                    self.typed_was_kept(&input.surface_id, live_epoch)?;
                    (input.turn, revision, true)
                } else {
                    let ordered = keys_in_order(typed);
                    validate::typed_map_stored(&ordered)?;
                    let removed_or_replaced =
                        match self.backend.typed_get(&input.surface_id, &owner) {
                            Ok(None) => false,
                            Ok(Some(old_raw)) => parse_kept_typed(&old_raw).is_none_or(|old_map| {
                                validate::typed_removed_or_replaced(&old_map, &ordered)
                            }),
                            // Overwriting an unreadable/corrupt row removes its old bytes.
                            Err(_) => true,
                        };
                    let json = serde_json::to_string(&ordered)
                        .map_err(|e| A2uiError::internal(e.to_string()))?;
                    let bytes = u64::try_from(json.len()).unwrap_or(u64::MAX);
                    changes.push(Change::PutTyped {
                        surface_id: input.surface_id.clone(),
                        owner,
                        typed: json,
                        bytes,
                        updated_at_ms: now,
                    });
                    self.backend.commit_guarded(&changes, &|| {
                        self.guard_typed_turn(&input.surface_id, live_epoch, input.turn)
                    })?;
                    self.typed_was_kept(&input.surface_id, live_epoch)?;
                    (input.turn, revision, removed_or_replaced)
                }
            };
            let erasure_pending = if erased {
                self.wipe_after_erasure(now)
            } else {
                false
            };
            Ok((
                TypedKeepOutput {
                    surface_id: input.surface_id,
                    turn,
                    erasure_pending,
                },
                revision,
            ))
        })
    }

    /// Whether `typed` holds all that `owner` has typed on the surface. What cannot
    /// be read is not held.
    fn holds_all_of(
        &self,
        surface_id: &str,
        owner: &TypedOwner,
        typed: &Map<String, Value>,
    ) -> bool {
        match self.backend.typed_get(surface_id, owner) {
            Ok(None) => true,
            Ok(Some(raw)) => parse_kept_typed(&raw).is_some_and(|former| {
                former
                    .iter()
                    .all(|(path, value)| typed.get(path) == Some(value))
            }),
            Err(_) => false,
        }
    }

    /// `a2ui.typed_get`: read the current authoritative owner's unsent typed
    /// text for a live surface, along with the active owner + document turn
    /// token. Before anybody was known there is none, and the turn stays good for
    /// whoever is known first.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn typed_get(&self, input: TypedGetInput) -> Result<TypedGetOutput, A2uiError> {
        self.retry_erasure();
        validate::surface_id(&input.surface_id)?;
        let inner = self.read()?;
        let live = Self::reach(&inner, Key::Person, &input.surface_id, false)?;
        let (owner, turn) = self.issue_typed_turn(&input.surface_id, live.row.epoch)?;
        if owner.is_known() {
            // Also where it turns out to be damaged: the first save puts it by as it is.
            self.typed_was_read(&input.surface_id, live.row.epoch)?;
        }
        let typed = self.live_typed_for(&input.surface_id, &owner, components_of(live))?;
        Ok(TypedGetOutput {
            surface_id: input.surface_id,
            typed,
            turn,
        })
    }
}
