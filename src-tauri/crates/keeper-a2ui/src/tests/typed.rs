//! Story 1.4 ("Typed text comes back with its panel", D-125, AD-18) against a
//! real `a2ui.db` and real `SyncularBackend` replicas.

use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptRemoveInput, SavedPart, StateCheckInput,
    StateExportInput, StateKeepInput, StatePatch, StatePatchInput, StateWatchInput, SurfaceInput,
    SurfaceRestoreInput, SurfaceUpsertInput, TypedGetInput, TypedKeepInput,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    reason, Arrival, OwnerProvider, OwnerSnapshot, Receipt, Remote, TypedOwner, CATALOG_ID, LIMITS,
};
use keeper_ports::Replica;
use keeper_testkit::hub::Hub;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::{object, upsert, ManualClock, T0};
use crate::syncular::SyncPolicy;
use crate::{compose_with_owner, validate, Caller, Code, Store, SyncLink};

/// Test harness with switchable authoritative owner identity and monotonic
/// transition epoch (matching `keeper-hq-client`'s `owner_epoch`).
struct SwitchableOwner {
    current: Arc<Mutex<OwnerSnapshot>>,
}

impl SwitchableOwner {
    fn new(initial: TypedOwner) -> Self {
        Self {
            current: Arc::new(Mutex::new(OwnerSnapshot::new(initial, 1))),
        }
    }

    fn provider(&self) -> OwnerProvider {
        let current = Arc::clone(&self.current);
        Arc::new(move || current.lock().expect("owner lock").clone())
    }

    fn set(&self, next: TypedOwner) {
        let mut guard = self.current.lock().expect("owner lock");
        let epoch = guard.epoch.wrapping_add(1);
        *guard = OwnerSnapshot::new(next, epoch);
    }
}

fn turn_for(store: &Store, surface_id: &str) -> u64 {
    store
        .typed_get(TypedGetInput {
            surface_id: surface_id.to_owned(),
        })
        .expect("typed_get for turn")
        .turn
}

fn form_upsert(surface_id: &str) -> SurfaceUpsertInput {
    SurfaceUpsertInput {
        surface_id: surface_id.to_owned(),
        owner_token: None,
        title: Some("Booking form".to_owned()),
        catalog_id: CATALOG_ID.to_owned(),
        components: vec![
            object(
                json!({"id": "root", "component": "Column", "children": ["name_in", "note_in", "send"]}),
            ),
            object(json!({
                "id": "name_in",
                "component": "TextField",
                "label": "Passenger",
                "value": {"@path": "/draft/name"}
            })),
            object(json!({
                "id": "note_in",
                "component": "TextField",
                "label": "Notes",
                "value": {"@path": "/draft/note"}
            })),
            object(json!({
                "id": "send",
                "component": "Button",
                "label": "Send",
                "action": {"event": {"name": "send", "context": {"name": {"@path": "/draft/name"}}}}
            })),
        ],
        state: Some(object(json!({"title": "Ferry at seven"}))),
        send_data_model: None,
        slot: None,
        origin: None,
    }
}

fn raw_disk_contains(dir: &Path, needle: &str) -> bool {
    let base = dir.join("a2ui/a2ui.db");
    for path in [
        base.clone(),
        base.with_extension("db-wal"),
        base.with_extension("db-shm"),
    ] {
        let bytes = std::fs::read(&path).unwrap_or_default();
        if bytes.windows(needle.len()).any(|w| w == needle.as_bytes()) {
            return true;
        }
    }
    false
}

/// A state the person keeps on this device has what they typed and did not send,
/// for each account its own, and the panel keeps it too. Nobody sees another's.
#[test]
fn a_state_the_person_keeps_has_what_they_typed() {
    let dir = tempfile::tempdir().expect("dir");
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "user_a"));
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open store");
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn");
    let typed = object(json!({"/draft/note": "Window seat please"}));
    let turn = turn_for(&store, "booking");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "booking".to_owned(),
            typed: typed.clone(),
            turn,
        })
        .expect("typed");
    let kept = store
        .state_keep(&StateKeepInput {
            surface_id: "booking".to_owned(),
        })
        .expect("kept");
    let seen = || {
        let list = store.kept_list(&KeptListInput::default()).expect("a list");
        let checked = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept.kept_id.clone()),
            })
            .expect("read");
        (list.kept[0].has_typed, checked.saved.expect("whole").typed)
    };
    assert_eq!(seen(), (true, Some(typed.clone())));
    let live = store.typed_get(TypedGetInput {
        surface_id: "booking".to_owned(),
    });
    let live = live.expect("the panel's own");
    assert_eq!((live.typed, live.turn), (typed, turn), "it stays typed");
    owner.set(TypedOwner::paired("https://hq.example", "user_b"));
    assert_eq!(seen(), (false, None), "another account's");
}

/// Type `text` on the booking form, or clear it.
fn type_note(store: &Store, id: &str, text: &str) {
    let typed = if text.is_empty() {
        json!({})
    } else {
        json!({"/draft/note": text})
    };
    store
        .typed_keep(TypedKeepInput {
            surface_id: id.to_owned(),
            typed: object(typed),
            turn: turn_for(store, id),
        })
        .expect("typed");
}

/// The form `id` as its agent draws it the `n`th time.
fn redraw(store: &Store, id: &str, token: &Option<String>, n: u64) {
    let mut again = form_upsert(id);
    again.owner_token.clone_from(token);
    again.title = Some(format!("Booking form {n}"));
    store.surface_upsert(Caller::Agent, again).expect("redrawn");
}

fn person_keeps(store: &Store, id: &str) -> keeper_a2ui_api::op::StateKeepOutput {
    store
        .state_keep(&StateKeepInput {
            surface_id: id.to_owned(),
        })
        .expect("kept")
}

fn whys_of(store: &Store) -> Vec<KeptWhy> {
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    list.kept.iter().map(|one| one.why).collect()
}

/// How many of `whys` are `why`.
fn many(whys: &[KeptWhy], why: KeptWhy) -> u64 {
    u64::try_from(whys.iter().filter(|one| **one == why).count()).expect("n")
}

/// The person dismisses `id`, or its agent, which has its token, deletes it.
fn takes_away(store: &Store, id: &str, owner_token: Option<String>) {
    let caller = if owner_token.is_some() {
        Caller::Agent
    } else {
        Caller::Person
    };
    let surface_id = id.to_owned();
    let gone = SurfaceInput {
        surface_id,
        owner_token,
    };
    store.surface_delete(caller, gone).expect("gone");
}

/// A redraw of an agent takes nothing the person saved, also where each of ten and
/// more carries typed text and the saved one has none: they stand on two shelves.
#[test]
fn no_redraw_of_an_agent_pushes_out_what_the_person_saved() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open store");
    let token = store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn")
        .owner_token;
    assert_eq!(person_keeps(&store, "booking").gave_way, 0);
    type_note(&store, "booking", "half a note");
    for n in 0..LIMITS.kept_max_states + 2 {
        clock.advance(LIMITS.kept_replaced_every_ms);
        redraw(&store, "booking", &token, n);
    }
    let whys = whys_of(&store);
    assert_eq!(many(&whys, KeptWhy::Replaced), LIMITS.kept_max_states);
    assert_eq!(many(&whys, KeptWhy::Saved), 1);
}

/// Ten redraws that carry typed text leave room for what the person does then with
/// nothing typed: a restore here has its undo, and a dismissal leaves its state.
#[test]
fn a_persons_act_leaves_its_state_beside_an_agents_typed_ones() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open store");
    let token = store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn")
        .owner_token;
    type_note(&store, "booking", "half a note");
    for n in 0..LIMITS.kept_max_states {
        clock.advance(LIMITS.kept_replaced_every_ms);
        redraw(&store, "booking", &token, n);
    }
    assert_eq!(whys_of(&store), [KeptWhy::Replaced; 10]);
    type_note(&store, "booking", "");
    let saved = person_keeps(&store, "booking");
    let restored = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(saved.kept_id),
            here: Some("booking".to_owned()),
        })
        .expect("here");
    assert!(restored.undo.is_some());
    assert_eq!(whys_of(&store)[0], KeptWhy::RestoredOver);
    takes_away(&store, "booking", None);
    let whys = whys_of(&store);
    assert_eq!(whys[..2], [KeptWhy::Dismissed, KeptWhy::Saved]);
    assert_eq!(many(&whys, KeptWhy::Replaced), LIMITS.kept_max_states - 1);
}

/// The eleventh state the person saves of a panel takes their oldest, and tells.
#[test]
fn the_eleventh_saved_state_takes_the_oldest_and_tells() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open store");
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn");
    let first = person_keeps(&store, "booking").kept_id;
    for _ in 1..LIMITS.kept_max_states {
        assert_eq!(person_keeps(&store, "booking").gave_way, 0);
    }
    assert_eq!(person_keeps(&store, "booking").gave_way, 1, "the eleventh");
    assert_eq!(whys_of(&store), [KeptWhy::Saved; 10]);
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    assert!(list.kept.iter().all(|one| one.kept_id != first));
}

/// Ten saved states take nothing from what goes: an agent's delete and the
/// person's dismissal leave their states with what was typed, and all ten stay.
#[test]
fn a_panel_that_goes_beside_ten_saved_states_leaves_its_draft() {
    for (by_agent, why) in [(true, KeptWhy::Deleted), (false, KeptWhy::Dismissed)] {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open store");
        let token = store
            .surface_upsert(Caller::Agent, form_upsert("booking"))
            .expect("drawn")
            .owner_token;
        for _ in 0..LIMITS.kept_max_states {
            person_keeps(&store, "booking");
        }
        type_note(&store, "booking", "half a note");
        takes_away(&store, "booking", token.filter(|_| by_agent));
        let list = store.kept_list(&KeptListInput::default()).expect("a list");
        assert!(list.kept[0].why == why && list.kept[0].has_typed);
        assert_eq!(many(&whys_of(&store), KeptWhy::Saved), 10);
    }
}

/// So does a panel that an agent's new one pushes out of a full store.
#[test]
fn an_eviction_beside_ten_saved_states_leaves_its_draft() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open store");
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn");
    for _ in 0..LIMITS.kept_max_states {
        person_keeps(&store, "booking");
    }
    type_note(&store, "booking", "half a note");
    clock.advance(LIMITS.surface_idle_ttl_ms);
    for n in 0..LIMITS.max_surfaces {
        store
            .surface_upsert(Caller::Agent, upsert(&format!("other_{n}")))
            .expect("drawn");
    }
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    assert!(list.kept[0].why == KeptWhy::Evicted && list.kept[0].has_typed);
    assert_eq!(many(&whys_of(&store), KeptWhy::Saved), 10);
}

/// Twenty panels with a saved state leave room for a restore here and a dismissal
/// of another one, and none of them goes for it.
#[test]
fn twenty_saved_panels_leave_room_for_a_restore_here_and_a_dismissal() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open store");
    for n in 0..LIMITS.kept_max_panels {
        let id = format!("other_{n}");
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(&id))
            .expect("drawn")
            .owner_token;
        person_keeps(&store, &id);
        // No more than `a2uiMaxSurfaces` at once.
        takes_away(&store, &id, token);
    }
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn");
    let text = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "booking".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: None,
                include_conversation_id: None,
            },
        )
        .expect("exported")
        .text;
    let restored = store
        .surface_restore(&SurfaceRestoreInput {
            text: Some(text),
            kept_id: None,
            here: Some("booking".to_owned()),
        })
        .expect("here");
    assert!(restored.undo.is_some());
    takes_away(&store, "booking", None);
    let whys = whys_of(&store);
    assert_eq!(whys[0], KeptWhy::Dismissed);
    assert_eq!(many(&whys, KeptWhy::Saved), LIMITS.kept_max_panels);
    // The twenty-first panel the person saves takes one of those, and tells.
    store
        .surface_upsert(Caller::Agent, form_upsert("last"))
        .expect("drawn");
    assert_eq!(person_keeps(&store, "last").gave_way, 1);
}

/// Panels full of typed text, deleted by their agents, take nothing the person
/// saved of another, though that has none.
#[test]
fn twenty_panels_of_typed_text_take_no_saved_state() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open store");
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("drawn");
    person_keeps(&store, "booking");
    for n in 0..=LIMITS.kept_max_panels {
        let id = format!("other_{n}");
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(&id))
            .expect("drawn")
            .owner_token;
        type_note(&store, &id, "a draft");
        takes_away(&store, &id, token);
    }
    let whys = whys_of(&store);
    assert_eq!(many(&whys, KeptWhy::Saved), 1);
    assert_eq!(many(&whys, KeptWhy::Deleted), LIMITS.kept_max_panels);
}

/// Half-typed form -> agent deletes -> restart/reopen -> typed text is in the
/// kept state (`has_typed: true`, `state_check.saved.typed`) -> restore beside
/// and restore here bring typed text back to `typed_get`, and Undo restores the
/// displaced panel's typed text too.
#[test]
fn half_typed_form_survives_agent_delete_restart_and_restore_with_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "user_a"));
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    let initial = store
        .typed_get(TypedGetInput {
            surface_id: "booking".to_owned(),
        })
        .expect("initial typed_get");
    assert!(initial.typed.is_empty());
    assert!(initial.turn > 0);

    let kept_res = store
        .typed_keep(TypedKeepInput {
            surface_id: "booking".to_owned(),
            typed: object(json!({
                "/draft/name": "Person A",
                "/draft/note": "Window seat please"
            })),
            turn: initial.turn,
        })
        .expect("typed_keep");
    assert_eq!(kept_res.turn, initial.turn);
    assert!(!kept_res.erasure_pending);

    // Agent deletes the panel while the user has unsent typed text.
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "booking".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("agent delete");

    // Simulate process kill / restart.
    drop(store);
    let reopened =
        Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider()).expect("reopen");

    let list = reopened
        .kept_list(&KeptListInput::default())
        .expect("kept_list");
    assert_eq!(list.kept.len(), 1);
    assert_eq!(list.kept[0].why, KeptWhy::Deleted);
    assert!(list.kept[0].has_typed);
    assert_eq!(list.typed_dropped, 0);
    let kept_id = list.kept[0].kept_id.clone();

    let checked = reopened
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("state_check");
    assert!(checked.drawable);
    assert_eq!(
        checked.saved.as_ref().and_then(|s| s.typed.as_ref()),
        Some(&object(json!({
            "/draft/name": "Person A",
            "/draft/note": "Window seat please"
        })))
    );

    // Restore beside: typed text comes back immediately via `typed_get`.
    let beside = reopened
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: None,
        })
        .expect("restore beside");
    let beside_typed = reopened
        .typed_get(TypedGetInput {
            surface_id: beside.surface_id.clone(),
        })
        .expect("typed_get beside");
    assert_eq!(
        beside_typed.typed,
        object(json!({
            "/draft/name": "Person A",
            "/draft/note": "Window seat please"
        }))
    );

    // Edit typed text on the restored surface, then Restore here from the kept
    // state and verify Undo brings back the edited typed text!
    reopened
        .typed_keep(TypedKeepInput {
            surface_id: beside.surface_id.clone(),
            typed: object(json!({"/draft/name": "Edited before restore-here"})),
            turn: beside_typed.turn,
        })
        .expect("edit restored");
    let here = reopened
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id),
            here: Some(beside.surface_id.clone()),
        })
        .expect("restore here");
    let undo_id = here.undo.expect("undo id");
    let after_here = reopened
        .typed_get(TypedGetInput {
            surface_id: beside.surface_id.clone(),
        })
        .expect("typed_get after here");
    assert_eq!(
        after_here.typed,
        object(json!({
            "/draft/name": "Person A",
            "/draft/note": "Window seat please"
        }))
    );

    // Undo restores "Edited before restore-here"!
    reopened
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(undo_id),
            here: Some(beside.surface_id.clone()),
        })
        .expect("undo restore here");
    let after_undo = reopened
        .typed_get(TypedGetInput {
            surface_id: beside.surface_id,
        })
        .expect("typed_get after undo");
    assert_eq!(
        after_undo.typed,
        object(json!({"/draft/name": "Edited before restore-here"}))
    );
}

/// Strict per-account isolation across paired Account A, paired Account B, and
/// signed-out local-unpaired: another account sees none, cannot overwrite or
/// delete Account A's rows, and a stale turn token is refused with `CONFLICT`.
#[test]
fn account_switch_isolates_live_and_kept_typed_text_and_refuses_stale_turn() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let unpaired = TypedOwner::local_unpaired();
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("shared_panel"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    // Account A types under its issued turn.
    let user_a_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("user_a get");
    assert!(user_a_get.turn > 0);
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Account A private note"})),
            turn: user_a_get.turn,
        })
        .expect("user_a keep");

    // Switch to Account B.
    owner.set(user_b.clone());

    // Stale debounce from Account A's window MUST be refused with CONFLICT
    // and write nothing under Account B or Account A!
    let stale_err = store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Stale Account A debounce"})),
            turn: user_a_get.turn,
        })
        .expect_err("stale turn refused");
    assert_eq!(stale_err.code(), Code::Conflict);
    assert_eq!(stale_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // Account B reads live typed text -> sees none, gets a distinct turn.
    let user_b_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("user_b get");
    assert!(user_b_get.typed.is_empty());
    assert_ne!(user_b_get.turn, user_a_get.turn);

    // Account B writes and then clears its own row: Account A's row MUST remain intact!
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Account B draft"})),
            turn: user_b_get.turn,
        })
        .expect("user_b keep");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: Map::new(),
            turn: user_b_get.turn,
        })
        .expect("user_b clear");

    // Signed-out / unpaired sees none and writes its own isolated row.
    owner.set(unpaired.clone());
    let unpaired_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("unpaired get");
    assert!(unpaired_get.typed.is_empty());
    assert_ne!(unpaired_get.turn, user_b_get.turn);
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Offline guest draft"})),
            turn: unpaired_get.turn,
        })
        .expect("unpaired keep");

    // Agent deletes the panel -> kept state carries Account A's and Unpaired's rows.
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "shared_panel".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("delete");

    // Account B sees has_typed = false and saved.typed = None on the kept state.
    owner.set(user_b);
    let user_b_list = store
        .kept_list(&KeptListInput::default())
        .expect("user_b list");
    assert_eq!(user_b_list.kept.len(), 1);
    assert!(!user_b_list.kept[0].has_typed);
    let kept_id = user_b_list.kept[0].kept_id.clone();
    let user_b_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("user_b check");
    assert!(user_b_check.saved.expect("saved").typed.is_none());

    // Switch back to Account A -> sees ONLY Account A's kept text (not Unpaired's!).
    owner.set(user_a);
    let user_a_list = store
        .kept_list(&KeptListInput::default())
        .expect("user_a list");
    assert!(user_a_list.kept[0].has_typed);
    let user_a_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("user_a check");
    assert_eq!(
        user_a_check.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": "Account A private note"})))
    );

    // Switch back to Unpaired -> sees ONLY Unpaired's kept text.
    owner.set(unpaired);
    let unpaired_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id),
        })
        .expect("unpaired check");
    assert_eq!(
        unpaired_check.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": "Offline guest draft"})))
    );
}

/// With `SyncularBackend` enabled (`wire_reach = true`, `sync_actions = true`),
/// zero characters of typed text ever reach any replica table or another device.
#[test]
fn zero_characters_of_typed_text_reach_the_syncular_replica() {
    const SENTINEL: &str = "TYPED-NEVER-REPLICATES-7741";
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let (source_a, replica_a) = hub.source("personal", "user_a", "dev-a");
    let (source_b, replica_b) = hub.source("personal", "user_a", "dev-b");
    let dir_a = tempfile::tempdir().expect("dir_a");
    let dir_b = tempfile::tempdir().expect("dir_b");
    let policy = SyncPolicy {
        sync_actions: true,
        wire_reach: true,
    }
    .fixed();
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "user_a"));

    let composed_a = compose_with_owner(
        dir_a.path(),
        clock.clone(),
        Some(SyncLink {
            source: source_a,
            policy: policy.clone(),
        }),
        owner.provider(),
    )
    .expect("compose a");
    let composed_b = compose_with_owner(
        dir_b.path(),
        clock.clone(),
        Some(SyncLink {
            source: source_b,
            policy,
        }),
        owner.provider(),
    )
    .expect("compose b");
    let sync_a = composed_a.sync.expect("sync a");
    let sync_b = composed_b.sync.expect("sync b");

    let created = composed_a
        .store
        .surface_upsert(Caller::Agent, form_upsert("synced_form"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    let turn = turn_for(&composed_a.store, "synced_form");
    composed_a
        .store
        .typed_keep(TypedKeepInput {
            surface_id: "synced_form".to_owned(),
            typed: object(json!({"/draft/name": SENTINEL})),
            turn,
        })
        .expect("typed_keep");

    clock.advance(LIMITS.coalesce_window_ms + 1);
    sync_a.flush_all().expect("flush a");
    replica_a.sync_now();
    replica_b.sync_now();
    sync_b.pull().expect("pull b");

    // Device B received the surface, NOT the typed text.
    let b_typed = composed_b
        .store
        .typed_get(TypedGetInput {
            surface_id: "synced_form".to_owned(),
        })
        .expect("b typed_get");
    assert!(b_typed.typed.is_empty());

    // Delete on A, restore beside on A, flush all.
    composed_a
        .store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "synced_form".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("delete");
    let kept_id = composed_a
        .store
        .kept_list(&KeptListInput::default())
        .expect("kept")
        .kept[0]
        .kept_id
        .clone();
    composed_a
        .store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id),
            here: None,
        })
        .expect("restore beside");
    clock.advance(LIMITS.coalesce_window_ms + 1);
    sync_a.flush_all().expect("flush a again");
    replica_a.sync_now();
    replica_b.sync_now();
    sync_b.pull().expect("pull b again");

    // Scan every A2UI table in both replicas for the sentinel.
    for replica in [&replica_a, &replica_b] {
        for table in [
            "a2ui_surfaces",
            "a2ui_snapshots",
            "a2ui_deltas",
            "a2ui_actions",
        ] {
            let rows = replica
                .query(&format!("SELECT * FROM {table}"), &[])
                .expect("query replica");
            let serialized = serde_json::to_string(&rows).expect("json");
            assert!(
                !serialized.contains(SENTINEL),
                "typed text leaked into replica table {table}"
            );
        }
    }
}

/// `state_export` excludes typed text by default (and with `include_typed: false`),
/// refuses `Caller::Agent` on `include_typed` (both true and false), and includes
/// non-secret typed text covered by canonical SHA-256 digest when `Caller::Person`
/// explicitly sets `include_typed: true`.
#[test]
fn state_export_excludes_typed_by_default_and_includes_only_for_person_choice() {
    const TYPED_TEXT: &str = "UNSENT-EXPORT-TEXT-3319";
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "user_a"));
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("export_form"))
        .expect("upsert");
    let token = created.owner_token.expect("token");
    let turn = turn_for(&store, "export_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "export_form".to_owned(),
            typed: object(json!({"/draft/name": TYPED_TEXT})),
            turn,
        })
        .expect("typed_keep");

    // Default export (include_typed: None) and explicit false exclude typed completely.
    for include_typed in [None, Some(false)] {
        let out = store
            .state_export(
                Caller::Person,
                StateExportInput {
                    surface_id: "export_form".to_owned(),
                    owner_token: None,
                    tags: None,
                    include_typed,
                    include_conversation_id: None,
                },
            )
            .expect("export default");
        assert!(
            !out.text.contains(TYPED_TEXT),
            "typed text leaked into default export"
        );
        let checked = store
            .state_check(&StateCheckInput {
                text: Some(out.text),
                kept_id: None,
            })
            .expect("check");
        assert!(checked.drawable && !checked.changed);
        assert!(checked.saved.expect("saved").typed.is_none());
    }

    // Agent is refused on include_typed (both Some(true) and Some(false)).
    for include_typed in [Some(true), Some(false)] {
        let err = store
            .state_export(
                Caller::Agent,
                StateExportInput {
                    surface_id: "export_form".to_owned(),
                    owner_token: Some(token.clone()),
                    tags: None,
                    include_typed,
                    include_conversation_id: None,
                },
            )
            .expect_err("agent refused on include_typed");
        assert_eq!(err.code(), Code::InvalidArgument);
        assert_eq!(err.reason(), Some(reason::TYPED));
    }

    // Person explicit `include_typed: Some(true)` embeds typed text covered by digest.
    let included = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "export_form".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(true),
                include_conversation_id: None,
            },
        )
        .expect("export with typed");
    assert!(included.text.contains(TYPED_TEXT));
    let checked = store
        .state_check(&StateCheckInput {
            text: Some(included.text.clone()),
            kept_id: None,
        })
        .expect("check included");
    assert!(checked.drawable);
    assert!(!checked.changed, "digest covers typed");
    assert_eq!(
        checked.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": TYPED_TEXT})))
    );

    // Tampering with typed in the file flips `changed: true`.
    let tampered = included.text.replace(TYPED_TEXT, "TAMPERED-VALUE");
    let checked_tampered = store
        .state_check(&StateCheckInput {
            text: Some(tampered),
            kept_id: None,
        })
        .expect("check tampered");
    assert!(checked_tampered.drawable);
    assert!(checked_tampered.changed);

    // Restoring the exported file brings typed text back to `typed_get`.
    let restored = store
        .surface_restore(&SurfaceRestoreInput {
            text: Some(included.text),
            kept_id: None,
            here: None,
        })
        .expect("restore");
    let got = store
        .typed_get(TypedGetInput {
            surface_id: restored.surface_id,
        })
        .expect("typed_get restored");
    assert_eq!(got.typed, object(json!({"/draft/name": TYPED_TEXT})));
}

/// Canonical secret-field predicate strips secret-marked `/draft/...` paths
/// (exact, descendant, and nested inside ancestor objects) so secret text NEVER
/// reaches `a2ui.db`, `a2ui.db-wal`, `a2ui.db-shm`, `kept_typed`, `*.panel.json`,
/// or error messages.
#[test]
fn secret_fields_never_reach_disk_kept_or_export() {
    const SECRET_A: &str = "SECRET-TOKEN-NEVER-ON-DISK-9988";
    const SECRET_B: &str = "OBSCURED-PIN-NEVER-ON-DISK-7766";
    const SECRET_C: &str = "PASSWORD-WIDGET-NEVER-ON-DISK-5544";
    const PUBLIC: &str = "PUBLIC-VISIBLE-FIELD-1122";

    // Unit-check every form of the canonical secret predicate.
    let components = vec![
        object(
            json!({"id": "root", "component": "Column", "children": ["pub", "s1", "s2", "s3", "s4"]}),
        ),
        object(
            json!({"id": "pub", "component": "TextField", "label": "Note", "value": {"@path": "/draft/public"}}),
        ),
        object(
            json!({"id": "s1", "component": "TextField", "label": "Key", "secret": true, "value": {"@path": "/draft/api_key"}}),
        ),
        object(
            json!({"id": "s2", "component": "TextField", "label": "PIN", "variant": "obscured", "value": {"@path": "/draft/auth/pin"}}),
        ),
        object(
            json!({"id": "s3", "component": "PasswordInput", "label": "Pass", "value": {"@path": "/draft/pw"}}),
        ),
        object(
            json!({"id": "s4", "component": "TextField", "label": "Tok", "inputType": "password", "value": {"@path": "/draft/tok"}}),
        ),
    ];
    let secrets = validate::secret_draft_paths(&components);
    assert!(secrets.contains("/draft/api_key"));
    assert!(secrets.contains("/draft/auth/pin"));
    assert!(secrets.contains("/draft/pw"));
    assert!(secrets.contains("/draft/tok"));
    assert!(!secrets.contains("/draft/public"));

    let mut mixed = object(json!({
        "/draft/public": PUBLIC,
        "/draft/api_key": SECRET_A,
        "/draft/api_key/nested": SECRET_A,
        "/draft/auth": {"pin": SECRET_B, "user": "user_a"},
        "/draft/pw": SECRET_C,
    }));
    validate::strip_secret_typed(&mut mixed, &secrets);
    assert_eq!(
        mixed,
        object(json!({
            "/draft/public": PUBLIC,
            "/draft/auth": {"user": "user_a"},
        }))
    );

    // End-to-end live `Store` + SQLite raw file scan using a `keeper:a2ui/v2`
    // surface carrying secret-marked inputs.
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock).expect("open");
    let def_v2 = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": components,
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "secret_form".to_owned(),
            remote: Remote::Surface {
                epoch: 1,
                definition_rev: 1,
                title: Some("Secrets".to_owned()),
                definition: Some(def_v2),
            },
        }),
        Receipt::Applied
    );

    let secret_turn = turn_for(&store, "secret_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "secret_form".to_owned(),
            typed: object(json!({
                "/draft/public": PUBLIC,
                "/draft/api_key": SECRET_A,
                "/draft/auth/pin": SECRET_B,
                "/draft/pw": SECRET_C,
            })),
            turn: secret_turn,
        })
        .expect("typed_keep");

    // Raw DB / WAL / SHM scan: zero secret bytes anywhere on disk!
    for secret in [SECRET_A, SECRET_B, SECRET_C] {
        assert!(
            !raw_disk_contains(dir.path(), secret),
            "secret {secret} reached disk"
        );
    }
    assert!(raw_disk_contains(dir.path(), PUBLIC));

    let got = store
        .typed_get(TypedGetInput {
            surface_id: "secret_form".to_owned(),
        })
        .expect("typed_get");
    assert_eq!(got.typed, object(json!({"/draft/public": PUBLIC})));

    // Export with include_typed: true also contains ZERO secret bytes.
    let exported = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "secret_form".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(true),
                include_conversation_id: None,
            },
        )
        .expect("export");
    assert!(exported.text.contains(PUBLIC));
    for secret in [SECRET_A, SECRET_B, SECRET_C] {
        assert!(!exported.text.contains(secret));
    }

    // Sending ONLY secret fields empties the row and physically erases PUBLIC!
    store
        .typed_keep(TypedKeepInput {
            surface_id: "secret_form".to_owned(),
            typed: object(json!({"/draft/api_key": SECRET_A})),
            turn: got.turn,
        })
        .expect("secret-only typed_keep erases");
    assert!(!raw_disk_contains(dir.path(), SECRET_A));
    assert!(!raw_disk_contains(dir.path(), PUBLIC));
}

/// Clearing typed text (`typed: {}`) and removing kept states physically erases
/// all bytes from `a2ui.db`, `a2ui.db-wal`, and `a2ui.db-shm`; a concurrent
/// SQLite reader delays erasure with `erasure_pending: true` and retries cleanly
/// once released.
#[test]
fn physical_erasure_on_clear_and_kept_remove_with_concurrent_reader_retry() {
    const LIVE_SENTINEL: &str = "LIVE-TYPED-ERASE-SENTINEL-4412";
    const BUSY_SENTINEL: &str = "BUSY-TYPED-ERASE-SENTINEL-5523";
    const KEPT_SENTINEL: &str = "KEPT-TYPED-ERASE-SENTINEL-6634";

    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock).expect("open");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("erase_form"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    // 1. Write and clear live typed text -> zero bytes on disk.
    let turn = turn_for(&store, "erase_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: object(json!({"/draft/note": LIVE_SENTINEL})),
            turn,
        })
        .expect("keep");
    assert!(raw_disk_contains(dir.path(), LIVE_SENTINEL));

    let cleared = store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: Map::new(),
            turn,
        })
        .expect("clear");
    assert!(!cleared.erasure_pending);
    assert!(
        !raw_disk_contains(dir.path(), LIVE_SENTINEL),
        "cleared typed text must not remain in db/wal/shm"
    );

    // 2. Concurrent reader delays WAL truncation -> `erasure_pending: true`,
    //    then releasing the reader allows the next call to complete erasure.
    store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: object(json!({"/draft/note": BUSY_SENTINEL})),
            turn,
        })
        .expect("keep busy");
    assert!(raw_disk_contains(dir.path(), BUSY_SENTINEL));

    let reader = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("reader conn");
    reader
        .execute_batch("BEGIN DEFERRED; SELECT COUNT(*) FROM kept;")
        .expect("hold read lock");
    let pending = store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: Map::new(),
            turn,
        })
        .expect("clear while reader busy");
    assert!(pending.erasure_pending);
    assert!(store.has_erasure_pending());

    reader.execute_batch("COMMIT;").expect("release read lock");
    drop(reader);

    // Next store operation retries erasure automatically.
    let _ = store
        .typed_get(TypedGetInput {
            surface_id: "erase_form".to_owned(),
        })
        .expect("retry on typed_get");
    assert!(!store.has_erasure_pending());
    assert!(
        !raw_disk_contains(dir.path(), BUSY_SENTINEL),
        "erasure must complete once reader releases"
    );

    // 3. Kept state with typed text -> `kept_remove` erases `kept_typed` off disk.
    store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: object(json!({"/draft/note": KEPT_SENTINEL})),
            turn,
        })
        .expect("keep for kept_remove");
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "erase_form".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("delete");
    assert!(raw_disk_contains(dir.path(), KEPT_SENTINEL));
    let kept_id = store
        .kept_list(&KeptListInput::default())
        .expect("kept_list")
        .kept[0]
        .kept_id
        .clone();
    let removed = store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_id),
            ..KeptRemoveInput::default()
        })
        .expect("kept_remove");
    assert_eq!(removed.removed, 1);
    assert!(!removed.erasure_pending);
    assert!(
        !raw_disk_contains(dir.path(), KEPT_SENTINEL),
        "kept_remove must physically erase kept_typed off disk"
    );
}

/// Bounds, lossless validation, and AD-18 zero-leak error messages on `typed_keep`.
#[test]
fn typed_bounds_validation_and_zero_leak_errors() {
    const LEAK_MARKER: &str = "NEVER-IN-ERROR-MESSAGE-8899";
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock).expect("open");
    store
        .surface_upsert(Caller::Agent, form_upsert("bounds_form"))
        .expect("upsert");

    // Exact a2uiTypedMaxBytes (65536) succeeds; 65537 is refused with a2ui_typed_bytes.
    let mut exact = Map::new();
    // 8 keys of 8000 bytes each = ~64120 bytes; pad last key to exact 65536 bytes.
    for i in 0..8 {
        exact.insert(format!("/draft/k{i}"), Value::String("a".repeat(8000)));
    }
    exact.insert("/draft/pad".to_owned(), Value::String(String::new()));
    let base_len = serde_json::to_vec(&exact).expect("json").len();
    let needed = usize::try_from(LIMITS.typed_max_bytes).expect("usize") - base_len;
    exact.insert("/draft/pad".to_owned(), Value::String("b".repeat(needed)));
    assert_eq!(
        serde_json::to_vec(&exact).expect("json").len(),
        usize::try_from(LIMITS.typed_max_bytes).expect("usize")
    );
    let turn = turn_for(&store, "bounds_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "bounds_form".to_owned(),
            typed: exact.clone(),
            turn,
        })
        .expect("exact 65536 bytes fits");

    exact.insert(
        "/draft/pad".to_owned(),
        Value::String("b".repeat(needed + 1)),
    );
    let over_err = store
        .typed_keep(TypedKeepInput {
            surface_id: "bounds_form".to_owned(),
            typed: exact,
            turn,
        })
        .expect_err("65537 bytes refused");
    assert_eq!(over_err.code(), Code::ResourceExhausted);
    assert_eq!(over_err.reason(), Some(reason::TYPED_BYTES));

    // Invalid pointer outside /draft/, null value, forbidden segment, overlong
    // string, excessive depth, and u64 > i64::MAX are all refused without
    // quoting any typed value in the error message.
    let mut deep = Value::String(LEAK_MARKER.to_owned());
    for _ in 0..=LIMITS.json_max_depth {
        let mut wrapper = Map::new();
        wrapper.insert("x".to_owned(), deep);
        deep = Value::Object(wrapper);
    }
    let bad_cases: Vec<(Map<String, Value>, &'static str)> = vec![
        (object(json!({"/state/x": LEAK_MARKER})), reason::TYPED),
        (object(json!({"/draft": LEAK_MARKER})), reason::TYPED),
        (object(json!({"/draft/a~2b": LEAK_MARKER})), reason::TYPED),
        (object(json!({"/draft/note": null})), reason::TYPED),
        (
            object(json!({"/draft/obj": {"inner": null}})),
            reason::TYPED,
        ),
        (object(json!({"/draft/big": u64::MAX})), reason::TYPED),
        (
            object(json!({"/draft/__proto__": LEAK_MARKER})),
            reason::FORBIDDEN_SEGMENT,
        ),
        (
            object(
                json!({"/draft/long": format!("{LEAK_MARKER}{}", "z".repeat(usize::try_from(LIMITS.string_max_bytes).expect("n")))}),
            ),
            reason::STRING_LENGTH,
        ),
        (
            {
                let mut m = Map::new();
                m.insert("/draft/deep".to_owned(), deep);
                m
            },
            reason::JSON_DEPTH,
        ),
    ];
    for (bad_typed, expected_reason) in bad_cases {
        let err = store
            .typed_keep(TypedKeepInput {
                surface_id: "bounds_form".to_owned(),
                typed: bad_typed,
                turn,
            })
            .expect_err("invalid typed refused");
        assert_eq!(err.reason(), Some(expected_reason));
        assert!(
            !err.message().contains(LEAK_MARKER),
            "typed value leaked into error message: {}",
            err.message()
        );
    }
}

/// Retention priority: panels without typed text go before panels with typed
/// text (even when untyped panels were dismissed by the person), and when a
/// kept panel holding typed text IS dropped under a bound, `kept_list.typed_dropped`
/// reports it strictly for that owner.
#[test]
fn retention_prioritizes_typed_panels_and_reports_typed_drops_per_owner() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a);
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    // 1. One agent-deleted panel WITH Account A's typed text (weight 1, has_typed = true).
    let created = store
        .surface_upsert(Caller::Agent, form_upsert("typed_first"))
        .expect("upsert");
    let token = created.owner_token.expect("token");
    let turn = turn_for(&store, "typed_first");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "typed_first".to_owned(),
            typed: object(json!({"/draft/name": "Keep me"})),
            turn,
        })
        .expect("keep");
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "typed_first".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("delete");

    // 2. Dismiss 20 OTHER panels WITHOUT typed text (weight 3, has_typed = false).
    for i in 0..LIMITS.kept_max_panels {
        let id = format!("untyped_{i}");
        let mut up = upsert(&id);
        up.state = Some(object(json!({"title": id})));
        let tok = store
            .surface_upsert(Caller::Agent, up)
            .expect("upsert")
            .owner_token
            .expect("tok");
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: id.clone(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
        store
            .surface_delete(
                Caller::Agent,
                SurfaceInput {
                    surface_id: id,
                    owner_token: Some(tok),
                },
            )
            .expect("clear dismissed row");
    }

    let list = store
        .kept_list(&KeptListInput::default())
        .expect("kept_list");
    assert_eq!(
        list.kept.len(),
        usize::try_from(LIMITS.kept_max_panels).expect("n")
    );
    assert!(
        list.kept
            .iter()
            .any(|k| k.surface_id == "typed_first" && k.has_typed),
        "panel with typed text must survive 20 untyped dismissals"
    );
    assert_eq!(list.typed_dropped, 0);

    // 3. Now fill 20 MORE panels WITH Account A's typed text -> oldest typed panel
    //    ("typed_first") must finally drop and increment `typed_dropped` for Account A ONLY.
    for i in 0..LIMITS.kept_max_panels {
        let id = format!("typed_more_{i}");
        let created = store
            .surface_upsert(Caller::Agent, form_upsert(&id))
            .expect("upsert");
        let tok = created.owner_token.expect("tok");
        let turn = turn_for(&store, &id);
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.clone(),
                typed: object(json!({"/draft/name": format!("Draft {i}")})),
                turn,
            })
            .expect("keep");
        store
            .surface_delete(
                Caller::Agent,
                SurfaceInput {
                    surface_id: id,
                    owner_token: Some(tok),
                },
            )
            .expect("delete");
    }

    let user_a_list = store
        .kept_list(&KeptListInput::default())
        .expect("user_a list");
    assert_eq!(user_a_list.typed_dropped, 1);
    assert!(!user_a_list
        .kept
        .iter()
        .any(|k| k.surface_id == "typed_first"));

    // Account B's `typed_dropped` stays 0!
    owner.set(user_b);
    let user_b_list = store
        .kept_list(&KeptListInput::default())
        .expect("user_b list");
    assert_eq!(user_b_list.typed_dropped, 0);
}

/// Dismissing a token-holding panel carries typed text into `kept_typed` and
/// clears live `typed` so redrawing the same `surface_id` does not inherit
/// dismissed typing.
#[test]
fn person_dismiss_carries_typed_to_kept_and_clears_live_typed() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock).expect("open");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("dismiss_me"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    let turn = turn_for(&store, "dismiss_me");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "dismiss_me".to_owned(),
            typed: object(json!({"/draft/name": "Before dismiss"})),
            turn,
        })
        .expect("keep");

    // Person dismisses (row stays as tombstone because agent holds a token).
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "dismiss_me".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");

    let list = store
        .kept_list(&KeptListInput::default())
        .expect("kept_list");
    assert_eq!(list.kept.len(), 1);
    assert_eq!(list.kept[0].why, KeptWhy::Dismissed);
    assert!(list.kept[0].has_typed);
    let checked = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(list.kept[0].kept_id.clone()),
        })
        .expect("check dismissed kept");
    assert!(checked.drawable);
    assert_eq!(
        checked.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": "Before dismiss"})))
    );

    // Agent redraws the dismissed surface id -> live typed MUST be empty!
    let mut redraw = form_upsert("dismiss_me");
    redraw.owner_token = Some(token);
    store.surface_upsert(Caller::Agent, redraw).expect("redraw");
    let live = store
        .typed_get(TypedGetInput {
            surface_id: "dismiss_me".to_owned(),
        })
        .expect("typed_get after redraw");
    assert!(
        live.typed.is_empty(),
        "redrawn surface must not inherit old dismissed typed text"
    );
}

/// The step to v9 (Story 2.2) touches nothing a person typed: what a store of v8
/// holds of it, on a live panel and with a kept state, is there afterwards, and who
/// drew either panel is not known.
#[test]
fn schema_v8_opens_as_v9_with_every_typed_text() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open");
    let words = |id: &str| object(json!({"/draft/name": format!("typed on {id}")}));
    for id in ["live_v8", "gone_v8"] {
        store
            .surface_upsert(Caller::Person, form_upsert(id))
            .expect("drawn");
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                typed: words(id),
                turn: turn_for(&store, id),
            })
            .expect("typed");
    }
    let gone = SurfaceInput {
        surface_id: "gone_v8".to_owned(),
        owner_token: None,
    };
    store
        .surface_delete(Caller::Person, gone)
        .expect("dismissed");
    drop(store);

    crate::sqlite::back_to(8, dir.path());
    let store = Store::open_local(dir.path(), clock).expect("the step to v9");
    let live = store.typed_get(TypedGetInput {
        surface_id: "live_v8".to_owned(),
    });
    assert_eq!(live.expect("read").typed, words("live_v8"));
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    assert_eq!((list.kept.len(), list.typed_dropped), (1, 0));
    assert!(list.kept[0].has_typed);
    let checked = store.state_check(&StateCheckInput {
        text: None,
        kept_id: Some(list.kept[0].kept_id.clone()),
    });
    let saved = checked.expect("an answer").saved.expect("read");
    assert_eq!(saved.typed, Some(words("gone_v8")));
    assert_eq!(saved.origin, None);
}

/// Schema v7 -> v8 migration preserves existing surfaces & kept states and
/// enables `typed_keep` / `typed_get` immediately.
#[test]
fn schema_v7_migrates_cleanly_to_v8() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("legacy_v7"))
        .expect("upsert");
    store
        .surface_upsert(Caller::Person, form_upsert("gone_v7"))
        .expect("upsert gone");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "gone_v7".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss gone");
    drop(store);

    // Roll back to v7 schema and reopen.
    crate::sqlite::back_to(7, dir.path());
    let upgraded = Store::open_local(dir.path(), clock).expect("migrate v7 -> v8");
    let list = upgraded
        .kept_list(&KeptListInput::default())
        .expect("kept_list after v8");
    assert_eq!(list.kept.len(), 1);
    assert!(!list.kept[0].has_typed);
    assert_eq!(list.typed_dropped, 0);

    let turn = turn_for(&upgraded, "legacy_v7");
    upgraded
        .typed_keep(TypedKeepInput {
            surface_id: "legacy_v7".to_owned(),
            typed: object(json!({"/draft/name": "After v8 upgrade"})),
            turn,
        })
        .expect("typed_keep after upgrade");
    let got = upgraded
        .typed_get(TypedGetInput {
            surface_id: "legacy_v7".to_owned(),
        })
        .expect("typed_get after upgrade");
    assert_eq!(
        got.typed,
        object(json!({"/draft/name": "After v8 upgrade"}))
    );
}

/// HIGH 7: Partial clearing (removing one of two fields) and editing/replacing
/// persisted typed text must trigger the exact same physical erasure path
/// (`VACUUM` + `wal_checkpoint(TRUNCATE)` + ABA-free `erasure_pending` retry)
/// as a full clear, leaving zero raw occurrences of removed text in `a2ui.db`,
/// `a2ui.db-wal`, and `a2ui.db-shm` while keeping the remaining field intact.
#[test]
fn partial_clear_and_edit_physically_erase_old_bytes_with_concurrent_reader_retry() {
    const MARKER_ONE: &str = "PARTIAL-ERASE-MARKER-ONE-8172";
    const MARKER_TWO: &str = "PARTIAL-ERASE-MARKER-TWO-9283";
    const REPLACED_TWO: &str = "PARTIAL-ERASE-REPLACED-TWO-3344";

    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = Store::open_local(dir.path(), clock.clone()).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("partial_erase"))
        .expect("upsert");

    let initial = object(json!({
        "/draft/name": MARKER_ONE,
        "/draft/note": MARKER_TWO,
    }));
    let turn = turn_for(&store, "partial_erase");
    let kept = store
        .typed_keep(TypedKeepInput {
            surface_id: "partial_erase".to_owned(),
            typed: initial,
            turn,
        })
        .expect("keep two fields");
    assert!(!kept.erasure_pending);
    assert!(raw_disk_contains(dir.path(), MARKER_ONE));
    assert!(raw_disk_contains(dir.path(), MARKER_TWO));

    // Hold a real concurrent SQLite reader while removing MARKER_ONE.
    let reader = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("reader");
    reader
        .execute_batch("BEGIN DEFERRED; SELECT typed FROM typed;")
        .expect("hold snapshot");

    let partial = store
        .typed_keep(TypedKeepInput {
            surface_id: "partial_erase".to_owned(),
            typed: object(json!({"/draft/note": MARKER_TWO})),
            turn: kept.turn,
        })
        .expect("partial clear");
    assert!(
        partial.erasure_pending,
        "clearing one of two fields while a reader holds the prior snapshot must report erasure_pending"
    );
    assert!(store.has_erasure_pending());
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "partial_erase".to_owned(),
            })
            .expect("typed_get")
            .typed,
        object(json!({"/draft/note": MARKER_TWO}))
    );

    // Release reader and trigger follow-up operation to complete physical erasure.
    reader.execute_batch("COMMIT;").expect("release reader");
    drop(reader);

    let after_retry = store
        .typed_get(TypedGetInput {
            surface_id: "partial_erase".to_owned(),
        })
        .expect("retry on typed_get");
    assert!(!store.has_erasure_pending());
    assert_eq!(
        after_retry.typed,
        object(json!({"/draft/note": MARKER_TWO}))
    );
    assert!(
        !raw_disk_contains(dir.path(), MARKER_ONE),
        "removed field must have zero raw byte occurrences in db/wal/shm"
    );
    assert!(raw_disk_contains(dir.path(), MARKER_TWO));

    // Replacing/editing an existing field also triggers physical erasure and retry.
    let reader2 = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("reader2");
    reader2
        .execute_batch("BEGIN DEFERRED; SELECT typed FROM typed;")
        .expect("hold snapshot 2");
    let edited = store
        .typed_keep(TypedKeepInput {
            surface_id: "partial_erase".to_owned(),
            typed: object(json!({"/draft/note": REPLACED_TWO})),
            turn: after_retry.turn,
        })
        .expect("replace field");
    assert!(
        edited.erasure_pending,
        "replacing existing typed text while reader is open must schedule erasure"
    );
    reader2.execute_batch("COMMIT;").expect("release reader 2");
    drop(reader2);
    drop(store);

    // Reopen retries and finishes erasure.
    let reopened = Store::open_local(dir.path(), clock).expect("reopen");
    assert!(!reopened.has_erasure_pending());
    assert!(
        !raw_disk_contains(dir.path(), MARKER_TWO),
        "replaced field value must have zero raw byte occurrences after reopen"
    );
    assert_eq!(
        reopened
            .typed_get(TypedGetInput {
                surface_id: "partial_erase".to_owned(),
            })
            .expect("typed_get after reopen")
            .typed,
        object(json!({"/draft/note": REPLACED_TWO}))
    );

    // Purely additive update (adding a new field while existing field stays identical)
    // does not report erasure_pending even while a reader is held.
    let reopened_turn = turn_for(&reopened, "partial_erase");
    let reader3 = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("reader3");
    reader3
        .execute_batch("BEGIN DEFERRED; SELECT typed FROM typed;")
        .expect("hold snapshot 3");
    let added = reopened
        .typed_keep(TypedKeepInput {
            surface_id: "partial_erase".to_owned(),
            typed: object(json!({
                "/draft/note": REPLACED_TWO,
                "/draft/name": "Added sibling"
            })),
            turn: reopened_turn,
        })
        .expect("additive update");
    assert!(!added.erasure_pending);
    reader3.execute_batch("COMMIT;").expect("release reader 3");
}

/// MEDIUM 8: Expiring a kept panel with typed text after 30 days increments
/// `kept_typed_dropped` per owner (both on `kept_list` and across reopen),
/// leaving other owners unaffected.
#[test]
fn thirty_day_expiry_increments_typed_dropped_per_owner() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    store
        .surface_upsert(Caller::Person, form_upsert("expiring_panel"))
        .expect("upsert");
    let turn = turn_for(&store, "expiring_panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "expiring_panel".to_owned(),
            typed: object(json!({"/draft/note": "user_a unsent note"})),
            turn,
        })
        .expect("keep");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "expiring_panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");

    let initial = store
        .kept_list(&KeptListInput::default())
        .expect("initial list");
    assert_eq!(initial.kept.len(), 1);
    assert!(initial.kept[0].has_typed);
    assert_eq!(initial.typed_dropped, 0);

    // Advance day by day to day 30 so the clock is believed.
    let step = LIMITS.kept_ttl_ms / 30;
    for _ in 0..29 {
        clock.advance(step);
        let mid = store.kept_list(&KeptListInput::default()).expect("mid");
        assert_eq!(mid.kept.len(), 1);
        assert_eq!(mid.typed_dropped, 0);
    }
    clock.advance(step);
    let expired_now = store
        .kept_list(&KeptListInput::default())
        .expect("expired list");
    assert!(expired_now.kept.is_empty());
    assert_eq!(
        expired_now.typed_dropped, 1,
        "day-30 expiry must immediately report typed_dropped for Account A"
    );

    // Reopen must keep count at 1 for Account A (persisted, not double-counted) and 0 for Account B.
    drop(store);
    let reopened =
        Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider()).expect("reopen");
    assert_eq!(
        reopened
            .kept_list(&KeptListInput::default())
            .expect("user_a after reopen")
            .typed_dropped,
        1
    );
    owner.set(user_b.clone());
    assert_eq!(
        reopened
            .kept_list(&KeptListInput::default())
            .expect("user_b after reopen")
            .typed_dropped,
        0
    );

    // Also test startup expiry on reopen (`kept_at_opening`): create a second typed panel for Account A,
    // advance clock to day 29, close store, advance past day 30, and reopen.
    owner.set(user_a);
    reopened
        .surface_upsert(Caller::Person, form_upsert("expiring_on_reopen"))
        .expect("upsert 2");
    let turn2 = turn_for(&reopened, "expiring_on_reopen");
    reopened
        .typed_keep(TypedKeepInput {
            surface_id: "expiring_on_reopen".to_owned(),
            typed: object(json!({"/draft/note": "user_a second note"})),
            turn: turn2,
        })
        .expect("keep 2");
    reopened
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "expiring_on_reopen".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss 2");
    for _ in 0..29 {
        clock.advance(step);
        let _ = reopened.kept_list(&KeptListInput::default()).expect("tick");
    }
    drop(reopened);
    clock.advance(step);

    let reopened2 =
        Store::open_local_with_owner(dir.path(), clock, owner.provider()).expect("reopen 2");
    let user_a_after = reopened2
        .kept_list(&KeptListInput::default())
        .expect("user_a list 2");
    assert!(user_a_after.kept.is_empty());
    assert_eq!(user_a_after.typed_dropped, 2);
    owner.set(user_b);
    assert_eq!(
        reopened2
            .kept_list(&KeptListInput::default())
            .expect("user_b list 2")
            .typed_dropped,
        0
    );
}

/// MEDIUM 9: Damaged `kept_typed.typed` (invalid UTF-8, malformed JSON, or
/// invalid typed map structure) is reported via `SavedPart::Typed` +
/// `a2ui_saved_damaged` on `state_check`, refused without consuming the row on
/// `surface_restore`, demoted below intact history during `trim()`, leaves
/// other owners unaffected, and damaged live `typed` rows return an error on
/// `typed_get` and `state_export(include_typed: true)`.
#[test]
fn damaged_kept_typed_and_live_typed_are_reported_never_silently_dropped() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    for id in ["badjson", "badutf", "badshape", "intact", "shared"] {
        store
            .surface_upsert(Caller::Person, form_upsert(id))
            .expect("upsert");
        let turn_a = turn_for(&store, id);
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                typed: object(json!({"/draft/note": "user_a sample"})),
                turn: turn_a,
            })
            .expect("user_a keep");
        if id == "shared" {
            owner.set(user_b.clone());
            let turn_b = turn_for(&store, id);
            store
                .typed_keep(TypedKeepInput {
                    surface_id: id.to_owned(),
                    typed: object(json!({"/draft/note": "user_b sample"})),
                    turn: turn_b,
                })
                .expect("user_b keep");
            owner.set(user_a.clone());
        }
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: id.to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
    }

    // Also create a live panel with corrupt live `typed` for Account A (and intact live `typed` for Account B).
    store
        .surface_upsert(Caller::Person, form_upsert("live_damaged"))
        .expect("upsert live");
    let live_turn_a = turn_for(&store, "live_damaged");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "live_damaged".to_owned(),
            typed: object(json!({"/draft/note": "user_a live"})),
            turn: live_turn_a,
        })
        .expect("user_a live keep");
    owner.set(user_b.clone());
    let live_turn_b = turn_for(&store, "live_damaged");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "live_damaged".to_owned(),
            typed: object(json!({"/draft/note": "user_b live"})),
            turn: live_turn_b,
        })
        .expect("user_b live keep");
    owner.set(user_a.clone());
    drop(store);

    // Corrupt cells directly in SQLite.
    let db = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    db.execute_batch(
        "UPDATE kept_typed SET typed = '{' \
           WHERE kept_seq = (SELECT seq FROM kept WHERE surface_id = 'badjson'); \
         UPDATE kept_typed SET typed = CAST(x'ff' AS TEXT) \
           WHERE kept_seq = (SELECT seq FROM kept WHERE surface_id = 'badutf'); \
         UPDATE kept_typed SET typed = '{\"/state/nope\":\"x\"}' \
           WHERE kept_seq = (SELECT seq FROM kept WHERE surface_id = 'badshape'); \
         UPDATE kept_typed SET bytes = 9223372036854775807 \
           WHERE kept_seq = (SELECT seq FROM kept WHERE surface_id = 'intact'); \
         UPDATE kept_typed SET typed = '{' \
           WHERE kept_seq = (SELECT seq FROM kept WHERE surface_id = 'shared') \
             AND owner_person = 'user_a'; \
         UPDATE typed SET typed = '{' \
           WHERE surface_id = 'live_damaged' AND owner_person = 'user_a';",
    )
    .expect("corrupt cells");
    drop(db);

    let store =
        Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider()).expect("reopen");
    let list = store
        .kept_list(&KeptListInput::default())
        .expect("user_a list");
    assert_eq!(list.kept.len(), 5);

    let mut shared_kept_id = String::new();
    for row in &list.kept {
        assert!(row.has_typed);
        let checked = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(row.kept_id.clone()),
            })
            .expect("state_check");
        if row.surface_id == "shared" {
            shared_kept_id.clone_from(&row.kept_id);
        }
        if row.surface_id == "intact" {
            assert!(checked.drawable);
            assert!(checked.parts.is_none());
            assert_eq!(
                checked.saved.expect("saved").typed,
                Some(object(json!({"/draft/note": "user_a sample"})))
            );
        } else {
            assert!(!checked.drawable, "{} must not be drawable", row.surface_id);
            assert_eq!(checked.reason.as_deref(), Some(reason::SAVED_DAMAGED));
            assert!(checked.saved.is_none());
            let parts = checked.parts.expect("readable parts reported");
            assert!(parts.lost.contains(&SavedPart::Typed));
            assert!(parts.components.is_some());
            assert!(parts.state.is_some());
            // surface_restore refuses with a2ui_saved_damaged and preserves the kept row.
            let restore_err = store
                .surface_restore(&SurfaceRestoreInput {
                    text: None,
                    kept_id: Some(row.kept_id.clone()),
                    here: None,
                })
                .expect_err("refuse damaged restore");
            assert_eq!(restore_err.reason(), Some(reason::SAVED_DAMAGED));
        }
    }
    assert_eq!(
        store
            .kept_list(&KeptListInput::default())
            .expect("list after refused restores")
            .kept
            .len(),
        5,
        "damaged kept rows must stay preserved after refused restore"
    );

    // Account B is completely unaffected on the shared kept row and on the live panel.
    owner.set(user_b);
    let user_b_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(shared_kept_id),
        })
        .expect("user_b check");
    assert!(user_b_check.drawable);
    assert!(user_b_check.parts.is_none());
    assert_eq!(
        user_b_check.saved.expect("user_b saved").typed,
        Some(object(json!({"/draft/note": "user_b sample"})))
    );
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "live_damaged".to_owned(),
            })
            .expect("user_b live typed_get")
            .typed,
        object(json!({"/draft/note": "user_b live"}))
    );

    // Account A's damaged live `typed` row returns an error on `typed_get` and
    // `state_export(include_typed: true)`, while `include_typed: false` still works.
    owner.set(user_a);
    let live_err = store
        .typed_get(TypedGetInput {
            surface_id: "live_damaged".to_owned(),
        })
        .expect_err("corrupt live json must error");
    assert_eq!(live_err.reason(), Some(reason::SAVED_DAMAGED));
    let export_err = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "live_damaged".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(true),
                include_conversation_id: None,
            },
        )
        .expect_err("corrupt live typed must fail include_typed export");
    assert_eq!(export_err.reason(), Some(reason::SAVED_DAMAGED));
    assert!(store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "live_damaged".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(false),
                include_conversation_id: None,
            },
        )
        .is_ok());

    // Also test invalid UTF-8 in live `typed`: unissued turn after reopen is
    // refused (C2), whereas a live session that already held a valid turn heals it.
    drop(store);
    let db2 = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db2");
    db2.execute(
        "UPDATE typed SET typed = CAST(x'ff' AS TEXT) \
         WHERE surface_id = 'live_damaged' AND owner_person = 'user_a'",
        [],
    )
    .expect("corrupt utf8 live");
    drop(db2);
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("reopen 2");
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "live_damaged".to_owned(),
        })
        .is_err());
    assert_eq!(
        store
            .typed_keep(TypedKeepInput {
                surface_id: "live_damaged".to_owned(),
                typed: object(json!({"/draft/note": "forged"})),
                turn: live_turn_a,
            })
            .expect_err("stale pre-reopen turn must be refused")
            .code(),
        Code::Conflict
    );

    // Live panel with valid turn before disk corruption heals cleanly.
    store
        .surface_upsert(Caller::Person, form_upsert("live_heal"))
        .expect("upsert heal");
    let heal_turn = turn_for(&store, "live_heal");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "live_heal".to_owned(),
            typed: object(json!({"/draft/note": "before corrupt"})),
            turn: heal_turn,
        })
        .expect("seed heal");
    let db3 = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db3");
    db3.execute(
        "UPDATE typed SET typed = CAST(x'ff' AS TEXT) \
         WHERE surface_id = 'live_heal' AND owner_person = 'user_a'",
        [],
    )
    .expect("corrupt utf8 live_heal");
    drop(db3);
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "live_heal".to_owned(),
        })
        .is_err());
    store
        .typed_keep(TypedKeepInput {
            surface_id: "live_heal".to_owned(),
            typed: object(json!({"/draft/note": "healed"})),
            turn: heal_turn,
        })
        .expect("valid turn heals corrupt live typed");
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "live_heal".to_owned(),
            })
            .expect("healed typed_get")
            .typed,
        object(json!({"/draft/note": "healed"}))
    );

    // trim() demotes corrupt kept_typed rows below all intact history:
    // adding 19 valid untyped panels (plus `intact` = 20 = a2uiKeptMaxPanels) evicts all 4 corrupt
    // rows while keeping `intact` and all 19 new valid panels!
    for i in 0..(LIMITS.kept_max_panels - 1) {
        let id = format!("valid_panel_{i}");
        let tok = store
            .surface_upsert(Caller::Agent, upsert(&id))
            .expect("upsert valid")
            .owner_token
            .expect("tok");
        store
            .surface_delete(
                Caller::Agent,
                SurfaceInput {
                    surface_id: id,
                    owner_token: Some(tok),
                },
            )
            .expect("delete valid");
    }
    let after_trim = store
        .kept_list(&KeptListInput::default())
        .expect("after trim");
    assert_eq!(
        after_trim.kept.len(),
        usize::try_from(LIMITS.kept_max_panels).expect("n")
    );
    assert!(after_trim.kept.iter().any(|r| r.surface_id == "intact"));
    for corrupt in ["badjson", "badutf", "badshape", "shared"] {
        assert!(
            !after_trim.kept.iter().any(|r| r.surface_id == corrupt),
            "corrupt kept_typed row {corrupt} must be demoted and evicted before valid history"
        );
    }
}

/// C1: Switching the authoritative owner between reading Account A's kept state
/// and committing `surface_restore` (both Restore beside and Restore here) MUST
/// abort with `CONFLICT` (`a2ui_typed_owner_changed`), leaving Account B with
/// zero typed text from A and keeping A's kept state intact.
#[test]
fn c1_restore_beside_and_restore_here_abort_on_mid_call_owner_switch() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock, owner.provider()).expect("open");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("c1_panel"))
        .expect("upsert");
    let _token = created.owner_token.expect("token");
    let turn = turn_for(&store, "c1_panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "c1_panel".to_owned(),
            typed: object(json!({"/draft/name": "Account A draft"})),
            turn,
        })
        .expect("keep A");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "c1_panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");
    let kept_id = store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .kept[0]
        .kept_id
        .clone();

    // 1. Restore beside: first snapshot returns A (reading kept), second returns B (commit).
    let calls_beside = AtomicUsize::new(0);
    let a1 = user_a.clone();
    let b1 = user_b.clone();
    store.set_owner_provider(Arc::new(move || {
        if calls_beside.fetch_add(1, Ordering::SeqCst) == 0 {
            OwnerSnapshot::new(a1.clone(), 10)
        } else {
            OwnerSnapshot::new(b1.clone(), 11)
        }
    }));
    let beside_err = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: None,
        })
        .expect_err("restore beside must abort on mid-call owner switch");
    assert_eq!(beside_err.code(), Code::Conflict);
    assert_eq!(beside_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // Verify no restored panel was created for B, no typed row written, and A's kept state is intact.
    owner.set(user_b.clone());
    store.set_owner_provider(owner.provider());
    assert_eq!(
        store
            .watch(
                Caller::Person,
                keeper_a2ui_api::op::StateWatchInput::default()
            )
            .expect("watch")
            .opening(),
        0
    );
    let conn_c1 = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let live_typed_count: i64 = conn_c1
        .query_row("SELECT COUNT(*) FROM typed", [], |r| r.get(0))
        .expect("count");
    assert_eq!(live_typed_count, 0);
    drop(conn_c1);
    owner.set(user_a.clone());
    assert_eq!(
        store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id.clone()),
            })
            .expect("check A")
            .saved
            .expect("saved")
            .typed,
        Some(object(json!({"/draft/name": "Account A draft"})))
    );

    // 2. Restore here: switch owner between reading kept state and commit.
    let calls_here = AtomicUsize::new(0);
    let a2 = user_a.clone();
    let b2 = user_b.clone();
    store.set_owner_provider(Arc::new(move || {
        if calls_here.fetch_add(1, Ordering::SeqCst) == 0 {
            OwnerSnapshot::new(a2.clone(), 20)
        } else {
            OwnerSnapshot::new(b2.clone(), 21)
        }
    }));
    let here_err = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: Some("c1_panel".to_owned()),
        })
        .expect_err("restore here must abort on mid-call owner switch");
    assert_eq!(here_err.code(), Code::Conflict);
    assert_eq!(here_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // Verify c1_panel stays dismissed (not restored for B), and A's kept row is untouched.
    owner.set(user_b);
    store.set_owner_provider(owner.provider());
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "c1_panel".to_owned(),
        })
        .is_err());
    owner.set(user_a);
    assert_eq!(
        store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id),
            })
            .expect("check A after aborted restore here")
            .saved
            .expect("saved")
            .typed,
        Some(object(json!({"/draft/name": "Account A draft"})))
    );
}

/// C2: `TypedKeepInput.turn` is required in the wire contract and `typed_keep`
/// refuses any unissued or forged turn token with `CONFLICT`.
#[test]
fn c2_typed_keep_requires_active_rust_issued_turn() {
    // Missing `turn` must fail deserialization.
    let missing_turn: Result<TypedKeepInput, _> = serde_json::from_value(json!({
        "surface_id": "panel",
        "typed": {"/draft/name": "unscoped"}
    }));
    assert!(
        missing_turn.is_err(),
        "turnless TypedKeepInput must fail decode"
    );

    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("panel"))
        .expect("upsert");

    for forged in [0_u64, 1, 42, u64::MAX] {
        let err = store
            .typed_keep(TypedKeepInput {
                surface_id: "panel".to_owned(),
                typed: object(json!({"/draft/name": "forged"})),
                turn: forged,
            })
            .expect_err("unissued turn must be refused");
        assert_eq!(err.code(), Code::Conflict);
        assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));
    }
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "panel".to_owned(),
        })
        .expect("typed_get")
        .typed
        .is_empty());
}

/// H1: Unobserved `A -> B -> A` (where epoch advances without calling the store
/// while on B) and reopening the store (under B or even under A) MUST invalidate
/// every previously issued turn token.
#[test]
fn h1_unobserved_aba_and_reopen_invalidate_prior_turns() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store =
        Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider()).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("panel"))
        .expect("upsert");

    let turn_a1 = turn_for(&store, "panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "initial A"})),
            turn: turn_a1,
        })
        .expect("seed A");

    // Unobserved A -> B -> A: no store call happens while B is active.
    owner.set(user_b.clone());
    owner.set(user_a.clone());
    let aba_err = store
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "stale ABA"})),
            turn: turn_a1,
        })
        .expect_err("unobserved A -> B -> A must reject stale turn");
    assert_eq!(aba_err.code(), Code::Conflict);
    assert_eq!(aba_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    let turn_a2 = turn_for(&store, "panel");
    assert_ne!(turn_a2, turn_a1);
    drop(store);

    // Reopen under B: pre-reopen turn must be rejected with CONFLICT.
    owner.set(user_b);
    let reopened_b = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("reopen B");
    let reopen_b_err = reopened_b
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "stale across reopen B"})),
            turn: turn_a2,
        })
        .expect_err("reopen under B must reject prior store turn");
    assert_eq!(reopen_b_err.code(), Code::Conflict);
    assert_eq!(reopen_b_err.reason(), Some(reason::TYPED_OWNER_CHANGED));
    drop(reopened_b);

    // Reopen even under A: prior store lifetime's turn must still be rejected.
    owner.set(user_a);
    let reopened_a =
        Store::open_local_with_owner(dir.path(), clock, owner.provider()).expect("reopen A");
    let reopen_a_err = reopened_a
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "stale across reopen A"})),
            turn: turn_a2,
        })
        .expect_err("reopen under A must reject prior store turn");
    assert_eq!(reopen_a_err.code(), Code::Conflict);
    assert_eq!(reopen_a_err.reason(), Some(reason::TYPED_OWNER_CHANGED));
}

/// H2: Account B cannot destroy Account A's recoverable `kept_typed` via
/// `kept_remove(kept_id)`, `kept_remove(panel_id)`, or `surface_restore(here)`.
#[test]
fn h2_other_owner_cannot_destroy_kept_typed_via_remove_or_restore_here() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock, owner.provider()).expect("open");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("shared_kept"))
        .expect("upsert");
    let tok = created.owner_token.expect("tok");
    let turn_a = turn_for(&store, "shared_kept");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_kept".to_owned(),
            typed: object(json!({"/draft/name": "A kept text"})),
            turn: turn_a,
        })
        .expect("keep A");
    // Dismiss once (creates kept row #1 with A's typed text).
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "shared_kept".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss 1");
    let list1 = store.kept_list(&KeptListInput::default()).expect("list 1");
    let kept_id_a = list1.kept[0].kept_id.clone();
    let panel_id = list1.kept[0].panel_id.clone();

    // Redraw same panel (same panel_id), dismiss untyped (creates kept row #2 without A's typing).
    let mut redraw = form_upsert("shared_kept");
    redraw.owner_token = Some(tok);
    store.surface_upsert(Caller::Agent, redraw).expect("redraw");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "shared_kept".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss 2 untyped");

    // Switch to B.
    owner.set(user_b.clone());

    // 1. B calling kept_remove(kept_id) on A's typed kept row MUST refuse with CONFLICT.
    let rm_one_err = store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_id_a.clone()),
            ..KeptRemoveInput::default()
        })
        .expect_err("B cannot delete A's kept_id");
    assert_eq!(rm_one_err.code(), Code::Conflict);
    assert_eq!(rm_one_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // 2. B calling kept_remove(panel_id) removes ONLY the untyped row and preserves A's row.
    let rm_panel = store
        .kept_remove(&KeptRemoveInput {
            panel_id: Some(panel_id.clone()),
            ..KeptRemoveInput::default()
        })
        .expect("B removes untyped row of panel");
    assert_eq!(rm_panel.removed, 1);

    // A second panel-wide remove by B when ONLY A's typed row remains MUST refuse with CONFLICT.
    let rm_panel_again = store
        .kept_remove(&KeptRemoveInput {
            panel_id: Some(panel_id),
            ..KeptRemoveInput::default()
        })
        .expect_err("B cannot delete panel's remaining A-typed row");
    assert_eq!(rm_panel_again.code(), Code::Conflict);
    assert_eq!(rm_panel_again.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // 3. B calling surface_restore(here) on A's kept row MUST preserve A's kept_typed!
    store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id_a.clone()),
            here: Some("shared_kept".to_owned()),
        })
        .expect("B restore here succeeds while preserving A's kept row");
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "shared_kept".to_owned(),
        })
        .expect("B live typed empty")
        .typed
        .is_empty());

    // Switch back to A -> A STILL recovers its exact kept typed text!
    owner.set(user_a);
    let a_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id_a),
        })
        .expect("A still reads kept row");
    assert!(a_check.drawable);
    assert_eq!(
        a_check.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": "A kept text"})))
    );
}

/// H6: A delayed `typed_keep` carrying the pre-restore turn token MUST be
/// rejected with `CONFLICT` after `surface_restore(here)` bumps the surface
/// epoch, never overwriting freshly restored text.
#[test]
fn h6_delayed_typed_keep_cannot_overwrite_restored_panel() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("panel"))
        .expect("upsert");
    let t0 = turn_for(&store, "panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "Restored text"})),
            turn: t0,
        })
        .expect("seed");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");
    let kept_id = store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .kept[0]
        .kept_id
        .clone();
    let copy_id = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: None,
        })
        .expect("restore beside")
        .surface_id;
    let old_turn = turn_for(&store, &copy_id);

    // Restore here bumps the surface epoch and invalidates `old_turn`.
    store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id),
            here: Some(copy_id.clone()),
        })
        .expect("restore here");

    let err = store
        .typed_keep(TypedKeepInput {
            surface_id: copy_id.clone(),
            typed: object(json!({"/draft/name": "Delayed outdated edit"})),
            turn: old_turn,
        })
        .expect_err("delayed pre-restore typed_keep must be refused");
    assert_eq!(err.code(), Code::Conflict);
    assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: copy_id,
            })
            .expect("typed_get after delayed write")
            .typed,
        object(json!({"/draft/name": "Restored text"}))
    );
}

/// H8: Secret-field filtering covers arrays + RFC 6901 escapes
/// (`/draft/a~1b/0/p~0in`), root `/draft` bindings in saved files, and
/// definition updates that reclassify an ordinary field as secret.
#[test]
fn h8_secret_filtering_covers_arrays_root_draft_and_definition_reclassification() {
    const ARRAY_SECRET: &str = "SYNTHETIC-ARRAY-SECRET-930154";
    const RECLASSIFIED_SECRET: &str = "SYNTHETIC-RECLASSIFIED-SECRET-448821";
    const VISIBLE: &str = "VISIBLE-SIBLING-112233";

    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");

    // 1. Secret nested inside array with RFC 6901 escaped segments.
    let def_array = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": [
            {"id": "root", "component": "TextField", "secret": true, "value": {"@path": "/draft/a~1b/0/p~0in"}}
        ]
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "arr_form".to_owned(),
            remote: Remote::Surface {
                epoch: 1,
                definition_rev: 1,
                title: None,
                definition: Some(def_array),
            },
        }),
        Receipt::Applied
    );
    let arr_turn = turn_for(&store, "arr_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "arr_form".to_owned(),
            typed: object(json!({
                "/draft/a~1b": [{"p~in": ARRAY_SECRET, "visible": VISIBLE}]
            })),
            turn: arr_turn,
        })
        .expect("keep array");
    assert!(
        !raw_disk_contains(dir.path(), ARRAY_SECRET),
        "secret inside array must never reach disk"
    );
    assert!(raw_disk_contains(dir.path(), VISIBLE));
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "arr_form".to_owned(),
            })
            .expect("get array")
            .typed,
        object(json!({"/draft/a~1b": [{"visible": VISIBLE}]}))
    );

    // 2. Root `/draft` secret in saved file strips all descendants even when refused.
    store
        .surface_upsert(Caller::Person, form_upsert("root_sec"))
        .expect("upsert root_sec");
    let root_turn = turn_for(&store, "root_sec");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "root_sec".to_owned(),
            typed: object(json!({"/draft/name": "root descendant"})),
            turn: root_turn,
        })
        .expect("seed root_sec");
    let file = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "root_sec".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(true),
                include_conversation_id: None,
            },
        )
        .expect("export");
    let mut val: Value = serde_json::from_str(&file.text).expect("json");
    val["components"][1]["secret"] = json!(true);
    val["components"][1]["value"]["@path"] = json!("/draft");
    let checked = store
        .state_check(&StateCheckInput {
            text: Some(val.to_string()),
            kept_id: None,
        })
        .expect("check root secret");
    assert!(!checked.drawable);
    assert!(
        checked.saved.and_then(|s| s.typed).is_none(),
        "root /draft secret must strip all descendants from state_check output"
    );

    // 3. Definition update reclassifying an ordinary field as secret strips
    //    live `typed` and physically erases it off disk (and out of replaced kept rows).
    let def_pub = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": [
            {"id": "root", "component": "Column", "children": ["pub", "sec"]},
            {"id": "pub", "component": "TextField", "value": {"@path": "/draft/public"}},
            {"id": "sec", "component": "TextField", "value": {"@path": "/draft/reclass"}}
        ]
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "reclass_form".to_owned(),
            remote: Remote::Surface {
                epoch: 1,
                definition_rev: 1,
                title: None,
                definition: Some(def_pub),
            },
        }),
        Receipt::Applied
    );
    let reclass_turn = turn_for(&store, "reclass_form");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "reclass_form".to_owned(),
            typed: object(json!({
                "/draft/public": VISIBLE,
                "/draft/reclass": RECLASSIFIED_SECRET
            })),
            turn: reclass_turn,
        })
        .expect("seed before reclass");
    assert!(raw_disk_contains(dir.path(), RECLASSIFIED_SECRET));

    // Same-document definition update marks `/draft/reclass` as secret!
    let def_sec = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": [
            {"id": "root", "component": "Column", "children": ["pub", "sec"]},
            {"id": "pub", "component": "TextField", "value": {"@path": "/draft/public"}},
            {"id": "sec", "component": "TextField", "secret": true, "value": {"@path": "/draft/reclass"}}
        ]
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "reclass_form".to_owned(),
            remote: Remote::Surface {
                epoch: 1,
                definition_rev: 2,
                title: None,
                definition: Some(def_sec),
            },
        }),
        Receipt::Applied
    );
    assert!(
        !raw_disk_contains(dir.path(), RECLASSIFIED_SECRET),
        "reclassified secret must be physically erased from db/wal/shm"
    );
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "reclass_form".to_owned(),
            })
            .expect("get after reclass")
            .typed,
        object(json!({"/draft/public": VISIBLE}))
    );
}

/// H9: Corrupt live `typed` JSON on the destination panel MUST refuse
/// `surface_restore(here)` cleanly without modifying the live panel, creating an
/// unusable Undo backup, or consuming the source kept state.
#[test]
fn h9_corrupt_live_typed_refuses_restore_here_without_creating_broken_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    store
        .surface_upsert(Caller::Person, form_upsert("panel"))
        .expect("upsert");
    let t0 = turn_for(&store, "panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "Good kept text"})),
            turn: t0,
        })
        .expect("seed");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");
    let kept_id = store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .kept[0]
        .kept_id
        .clone();
    let copy_id = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: None,
        })
        .expect("restore beside")
        .surface_id;

    // Corrupt live `typed` JSON directly on disk.
    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    conn.execute(
        "UPDATE typed SET typed = '[' WHERE surface_id = ?1",
        [&copy_id],
    )
    .expect("corrupt");
    drop(conn);

    // Restore here must refuse with SAVED_DAMAGED and leave kept_id unconsumed.
    let err = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id.clone()),
            here: Some(copy_id.clone()),
        })
        .expect_err("corrupt live typed must refuse restore here");
    assert_eq!(err.reason(), Some(reason::SAVED_DAMAGED));

    let kept_after = store
        .kept_list(&KeptListInput::default())
        .expect("kept after");
    assert_eq!(kept_after.kept.len(), 1);
    assert_eq!(kept_after.kept[0].kept_id, kept_id);
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: copy_id,
        })
        .is_err());
}

/// M1: Corrupt drop counters (`i64::MAX` or negative values in
/// `kept_typed_dropped`) MUST NOT block 30-day expiry or suppress drop
/// notifications.
#[test]
fn m1_corrupt_drop_counter_max_and_negative_do_not_break_expiry() {
    // Case 1: i64::MAX saturates without SQLite integer overflow and physically expires draft.
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = Store::open_local(dir.path(), clock.clone()).expect("open");
        store
            .surface_upsert(Caller::Person, form_upsert("panel"))
            .expect("upsert");
        let turn = turn_for(&store, "panel");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "panel".to_owned(),
                typed: object(json!({"/draft/name": "EXPIRE-MAX-MARKER"})),
                turn,
            })
            .expect("keep");
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: "panel".to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        conn.execute(
            "INSERT INTO kept_typed_dropped VALUES ('', '', 9223372036854775807)",
            [],
        )
        .expect("seed max");
        for _ in 0..31 {
            clock.advance(LIMITS.kept_ttl_ms / 30);
            let _ = store.kept_list(&KeptListInput::default()).expect("list");
        }
        let remaining: i64 = conn
            .query_row("SELECT COUNT(*) FROM kept_typed", [], |r| r.get(0))
            .expect("count");
        assert_eq!(
            remaining, 0,
            "expired draft must be deleted even at i64::MAX"
        );
        let list = store.kept_list(&KeptListInput::default()).expect("list");
        assert!(list.kept.is_empty());
        assert_eq!(list.typed_dropped, i64::MAX as u64);
    }

    // Case 2: negative counter is clamped to 0 so later drops are reported accurately.
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let user_a = TypedOwner::paired("https://hq.example", "user_a");
        let owner = SwitchableOwner::new(user_a);
        let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
            .expect("open");
        store
            .surface_upsert(Caller::Person, form_upsert("panel"))
            .expect("upsert");
        let turn = turn_for(&store, "panel");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "panel".to_owned(),
                typed: object(json!({"/draft/name": "EXPIRE-NEG-MARKER"})),
                turn,
            })
            .expect("keep");
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: "panel".to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        conn.execute(
            "INSERT INTO kept_typed_dropped VALUES ('https://hq.example', 'user_a', -5)",
            [],
        )
        .expect("seed negative");
        drop(conn);

        assert_eq!(
            store
                .kept_list(&KeptListInput::default())
                .expect("read negative clamped")
                .typed_dropped,
            0
        );
        for _ in 0..31 {
            clock.advance(LIMITS.kept_ttl_ms / 30);
            let _ = store.kept_list(&KeptListInput::default()).expect("list");
        }
        let after = store.kept_list(&KeptListInput::default()).expect("after");
        assert!(after.kept.is_empty());
        assert_eq!(
            after.typed_dropped, 1,
            "negative metadata must be clamped before recording a drop"
        );
    }
}

/// M2: `kept_list.bytes` reports only owner-visible bytes (base kept bytes plus
/// ONLY the caller's own `kept_typed` bytes), never leaking another account's
/// typed byte count.
#[test]
fn m2_kept_list_bytes_excludes_other_owners_kept_typed() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let user_a = TypedOwner::paired("https://hq.example", "user_a");
    let user_b = TypedOwner::paired("https://hq.example", "user_b");
    let owner = SwitchableOwner::new(user_a.clone());
    let store = Store::open_local_with_owner(dir.path(), clock, owner.provider()).expect("open");

    store
        .surface_upsert(Caller::Person, form_upsert("panel"))
        .expect("upsert");
    let turn_a = turn_for(&store, "panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "panel".to_owned(),
            typed: object(json!({"/draft/name": "A-private-26-byte-payload"})),
            turn: turn_a,
        })
        .expect("keep A");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let (total_bytes, a_typed_bytes): (u64, u64) = conn
        .query_row(
            "SELECT k.bytes, kt.bytes FROM kept k JOIN kept_typed kt ON k.seq = kt.kept_seq",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("bytes");
    assert!(a_typed_bytes > 0);

    // Account A sees base + A's typed bytes.
    let list_a = store.kept_list(&KeptListInput::default()).expect("list A");
    assert!(list_a.kept[0].has_typed);
    assert_eq!(list_a.kept[0].bytes, total_bytes);

    // Account B sees base bytes ONLY (zero leakage of A's typed size).
    owner.set(user_b);
    let list_b = store.kept_list(&KeptListInput::default()).expect("list B");
    assert!(!list_b.kept[0].has_typed);
    assert_eq!(list_b.kept[0].bytes, total_bytes - a_typed_bytes);
}

/// H7: Reclassifying a field as secret scrubs both live `typed` and ALL
/// historical `kept_typed` rows for the panel (across all owners), updates
/// `kept.bytes`, and physically erases the reclassified bytes from `a2ui.db`,
/// `-wal`, and `-shm`.
#[test]
fn h7_secret_reclassification_scrubs_historical_kept_typed_and_erases_disk() {
    // 1. Single-owner full strip via remote arrival: live row and prior kept
    //    snapshot are both scrubbed and physically erased off disk.
    {
        let dir = tempfile::tempdir().expect("temp");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        const MARKER: &str = "SYNTHETIC-RECLASS-PRIOR-11800";
        let arrival = |rev: u64, secret: bool| {
            let def = json!({
                "catalog_id": "keeper:a2ui/v2",
                "components": [
                    {
                        "id": "root",
                        "component": "TextField",
                        "secret": secret,
                        "value": {"@path": "/draft/name"}
                    }
                ]
            })
            .to_string();
            assert_eq!(
                store.arrive(Arrival {
                    surface_id: "review_panel".to_owned(),
                    remote: Remote::Surface {
                        epoch: 1,
                        definition_rev: rev,
                        title: Some(format!("title_{rev}")),
                        definition: Some(def),
                    },
                }),
                Receipt::Applied
            );
        };

        arrival(1, false);
        store
            .typed_keep(TypedKeepInput {
                surface_id: "review_panel".to_owned(),
                typed: object(json!({"/draft/name": MARKER})),
                turn: turn_for(&store, "review_panel"),
            })
            .expect("seed");
        // rev 2 changes the title, creating a historical `ChangedElsewhere` kept row.
        arrival(2, false);
        let list_before = store.kept_list(&KeptListInput::default()).expect("list");
        assert_eq!(list_before.kept.len(), 1);
        assert!(list_before.kept[0].has_typed);
        let kept_id = list_before.kept[0].kept_id.clone();

        // rev 3 reclassifies `/draft/name` as secret.
        arrival(3, true);

        let live = store
            .typed_get(TypedGetInput {
                surface_id: "review_panel".to_owned(),
            })
            .expect("live");
        assert!(live.typed.is_empty());

        let checked = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id),
            })
            .expect("check");
        assert!(
            checked.saved.and_then(|p| p.typed).is_none(),
            "historical kept snapshot must not return reclassified secret"
        );
        let list_after = store.kept_list(&KeptListInput::default()).expect("list");
        assert!(!list_after.kept[0].has_typed);
        assert!(list_after.kept[0].bytes < list_before.kept[0].bytes);

        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let count: u64 = conn
            .query_row(
                "SELECT count(*) FROM kept_typed WHERE instr(typed, ?1) > 0",
                [MARKER],
                |r| r.get(0),
            )
            .expect("count");
        assert_eq!(count, 0, "kept_typed must retain zero copies of secret");
        assert!(
            !raw_disk_contains(dir.path(), MARKER),
            "reclassified secret must be physically erased from db, wal, and shm"
        );
    }

    // 2. Multi-owner partial strip across an account switch: another account's
    //    historical `kept_typed` row has only the reclassified secret stripped
    //    while its public field stays intact, `kept.bytes` reflects the new
    //    length, and the secret is erased off disk.
    {
        let dir = tempfile::tempdir().expect("temp");
        let alpha = TypedOwner::paired("https://example.test", "alpha");
        let beta = TypedOwner::paired("https://example.test", "beta");
        let switch = SwitchableOwner::new(alpha.clone());
        let store =
            Store::open_local_with_owner(dir.path(), ManualClock::at(T0), switch.provider())
                .expect("open");
        const SECRET_A: &str = "SYNTHETIC-MULTI-OWNER-SECRET-9941";
        const PUBLIC_A: &str = "alpha-public-stays";

        let arrive_v2 = |rev: u64, secret: bool| {
            let def = json!({
                "catalog_id": "keeper:a2ui/v2",
                "components": [
                    {"id": "root", "component": "Column", "children": ["name", "note"]},
                    {"id": "name", "component": "TextField", "secret": secret, "value": {"@path": "/draft/name"}},
                    {"id": "note", "component": "TextField", "value": {"@path": "/draft/note"}}
                ]
            })
            .to_string();
            assert_eq!(
                store.arrive(Arrival {
                    surface_id: "review_panel".to_owned(),
                    remote: Remote::Surface {
                        epoch: 1,
                        definition_rev: rev,
                        title: Some(format!("v{rev}")),
                        definition: Some(def),
                    },
                }),
                Receipt::Applied
            );
        };

        arrive_v2(1, false);
        store
            .typed_keep(TypedKeepInput {
                surface_id: "review_panel".to_owned(),
                typed: object(json!({"/draft/name": SECRET_A, "/draft/note": PUBLIC_A})),
                turn: turn_for(&store, "review_panel"),
            })
            .expect("seed alpha");

        // rev 2 snapshots alpha's draft into `kept_typed`.
        arrive_v2(2, false);
        let bytes_before = store
            .kept_list(&KeptListInput::default())
            .expect("list before")
            .kept[0]
            .bytes;

        // Switch to beta and reclassify `/draft/name` as secret.
        switch.set(beta);
        arrive_v2(3, true);

        assert!(
            !raw_disk_contains(dir.path(), SECRET_A),
            "other account's reclassified secret must leave disk immediately"
        );

        // Switch back to alpha: public field survived in historical kept row, secret is gone,
        // and `kept.bytes` reflects the reduced typed payload.
        switch.set(alpha);
        let list = store.kept_list(&KeptListInput::default()).expect("list");
        assert!(!list.kept.is_empty());
        assert!(list.kept[0].bytes < bytes_before);
        for row in &list.kept {
            let checked = store
                .state_check(&StateCheckInput {
                    text: None,
                    kept_id: Some(row.kept_id.clone()),
                })
                .expect("check");
            assert_eq!(
                checked.saved.and_then(|p| p.typed),
                Some(object(json!({"/draft/note": PUBLIC_A})))
            );
        }
    }
}

/// Shared `kept` row with both Account A and Account B `kept_typed` rows:
/// B removing by `panel_id` or restoring here clears only B's `kept_typed`
/// while preserving A's kept typing intact.
#[test]
fn shared_kept_remove_and_restore_preserve_other_owner_typed() {
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");

    for do_restore in [false, true] {
        let dir = tempfile::tempdir().expect("tmp");
        let switch = SwitchableOwner::new(alpha.clone());
        let store =
            Store::open_local_with_owner(dir.path(), ManualClock::at(T0), switch.provider())
                .expect("store");
        store
            .surface_upsert(Caller::Person, form_upsert("review_panel"))
            .expect("create");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "review_panel".to_owned(),
                typed: object(json!({"/draft/name": "alpha-marker"})),
                turn: turn_for(&store, "review_panel"),
            })
            .expect("seed alpha");
        switch.set(beta.clone());
        store
            .typed_keep(TypedKeepInput {
                surface_id: "review_panel".to_owned(),
                typed: object(json!({"/draft/name": "beta-marker"})),
                turn: turn_for(&store, "review_panel"),
            })
            .expect("seed beta");
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: "review_panel".to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
        let list = store.kept_list(&KeptListInput::default()).expect("list");
        let kept_id = list.kept[0].kept_id.clone();
        let panel_id = list.kept[0].panel_id.clone();

        if do_restore {
            store
                .surface_restore(&SurfaceRestoreInput {
                    text: None,
                    kept_id: Some(kept_id.clone()),
                    here: Some("review_panel".to_owned()),
                })
                .expect("beta restore");
            assert_eq!(
                store
                    .typed_get(TypedGetInput {
                        surface_id: "review_panel".to_owned(),
                    })
                    .expect("beta live")
                    .typed["/draft/name"],
                "beta-marker"
            );
        } else {
            store
                .kept_remove(&KeptRemoveInput {
                    panel_id: Some(panel_id),
                    ..Default::default()
                })
                .expect("shared panel removal");
        }

        let beta_check = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id.clone()),
            })
            .expect("beta check");
        assert!(beta_check.saved.expect("beta saved").typed.is_none());

        switch.set(alpha.clone());
        let alpha_check = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id),
            })
            .expect("alpha check");
        assert_eq!(
            alpha_check
                .saved
                .expect("alpha saved")
                .typed
                .expect("alpha typed")["/draft/name"],
            "alpha-marker"
        );
    }
}

/// An action context property named `call` and mixed numeric/named `/draft`
/// keys are both accepted by the catalog validator and round-trip cleanly.
#[test]
fn event_key_call_and_mixed_numeric_draft_paths_are_accepted() {
    let dir = tempfile::tempdir().expect("tmp");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    let mut form = form_upsert("mixed_panel");
    form.components[1].insert("value".to_owned(), json!({"@path": "/draft/0"}));
    form.components[2].insert("value".to_owned(), json!({"@path": "/draft/b"}));
    form.components[3].insert(
        "action".to_owned(),
        json!({"event": {"name": "send", "context": {"call": {"@path": "/draft/0"}}}}),
    );
    store
        .surface_upsert(Caller::Agent, form)
        .expect("mixed form accepted");
    let typed = object(json!({"/draft/0": "zero", "/draft/b": "named"}));
    store
        .typed_keep(TypedKeepInput {
            surface_id: "mixed_panel".to_owned(),
            typed: typed.clone(),
            turn: turn_for(&store, "mixed_panel"),
        })
        .expect("keep");
    assert_eq!(
        store
            .typed_get(TypedGetInput {
                surface_id: "mixed_panel".to_owned(),
            })
            .expect("get")
            .typed,
        typed
    );
}

fn arrive_name_surface(store: &Store, id: &str, epoch: u64, rev: u64, secret: bool) {
    let def = json!({
        "catalog_id": "keeper:a2ui/v2",
        "components": [
            {"id": "root", "component": "TextField", "secret": secret, "value": {"@path": "/draft/name"}}
        ]
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: id.to_owned(),
            remote: Remote::Surface {
                epoch,
                definition_rev: rev,
                title: Some(format!("rev_{rev}")),
                definition: Some(def),
            },
        }),
        Receipt::Applied
    );
}

fn count_marker_in_db_files(dir: &Path, marker: &str) -> [usize; 3] {
    ["", "-wal", "-shm"].map(
        |ext| match std::fs::read(dir.join(format!("a2ui/a2ui.db{ext}"))) {
            Ok(bytes) => bytes
                .windows(marker.len())
                .filter(|window| *window == marker.as_bytes())
                .count(),
            Err(err) if !ext.is_empty() && err.kind() == std::io::ErrorKind::NotFound => 0,
            Err(err) => panic!("reading synthetic db: {err}"),
        },
    )
}

/// Reusing a `surface_id` for a distinct new panel (`panel_id` differs) and
/// marking a field secret on the new panel must never strip kept history that
/// belongs to the prior panel.
#[test]
fn distinct_panels_reusing_surface_id_preserve_prior_account_history() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");
    let owner = SwitchableOwner::new(alpha.clone());
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");

    let token = store
        .surface_upsert(Caller::Agent, form_upsert("reused_panel"))
        .expect("create")
        .owner_token;
    store
        .typed_keep(TypedKeepInput {
            surface_id: "reused_panel".to_owned(),
            typed: object(json!({"/draft/name": "first-panel-text"})),
            turn: turn_for(&store, "reused_panel"),
        })
        .expect("save alpha");
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "reused_panel".to_owned(),
                owner_token: token,
            },
        )
        .expect("delete");
    let old = store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .kept[0]
        .clone();
    assert!(old.has_typed);

    owner.set(beta);
    store
        .surface_upsert(Caller::Person, form_upsert("reused_panel"))
        .expect("recreate");
    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let new_pid: String = conn
        .query_row(
            "SELECT panel_id FROM surface WHERE surface_id = 'reused_panel'",
            [],
            |row| row.get(0),
        )
        .expect("new panel_id");
    assert_ne!(new_pid, old.panel_id);
    let live_epoch: u64 = conn
        .query_row(
            "SELECT epoch FROM surface WHERE surface_id = 'reused_panel'",
            [],
            |row| row.get(0),
        )
        .expect("live epoch");
    arrive_name_surface(&store, "reused_panel", live_epoch, 4, true);
    let rev: u64 = conn
        .query_row(
            "SELECT definition_rev FROM surface WHERE surface_id = 'reused_panel'",
            [],
            |row| row.get(0),
        )
        .expect("new rev");
    assert_eq!(rev, 4);

    owner.set(alpha);
    let prior = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(old.kept_id),
        })
        .expect("prior check")
        .saved
        .expect("drawable")
        .typed;
    assert_eq!(
        prior,
        Some(object(json!({"/draft/name": "first-panel-text"})))
    );
}

/// Secret reclassification while another reader holds `a2ui.db` defers physical
/// disk erasure until the reader releases, then retries cleanly across every
/// account while preserving non-secret sibling fields and shrinking kept bytes.
#[test]
fn held_reader_secret_reclassification_retries_and_preserves_other_fields() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");
    let owner = SwitchableOwner::new(alpha.clone());
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");
    arrive_name_surface(&store, "held_panel", 1, 1, false);
    let marker_a = "SYNTHETIC-HELD-MARKER-AA-4612";
    let marker_b = "SYNTHETIC-HELD-MARKER-BB-7091";
    for (account, marker) in [(&alpha, marker_a), (&beta, marker_b)] {
        owner.set(account.clone());
        store
            .typed_keep(TypedKeepInput {
                surface_id: "held_panel".to_owned(),
                typed: object(json!({"/draft/name": marker, "/draft/note": "retained café"})),
                turn: turn_for(&store, "held_panel"),
            })
            .expect("seed");
    }
    arrive_name_surface(&store, "held_panel", 1, 2, false);
    let old = store
        .kept_list(&KeptListInput::default())
        .expect("before")
        .kept[0]
        .clone();
    assert!(old.has_typed);

    let reader = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("reader");
    reader
        .execute_batch("BEGIN; SELECT typed FROM kept_typed;")
        .expect("hold");
    for marker in [marker_a, marker_b] {
        assert!(
            count_marker_in_db_files(dir.path(), marker)
                .iter()
                .sum::<usize>()
                >= 2
        );
    }
    arrive_name_surface(&store, "held_panel", 1, 3, true);
    assert!(store.has_erasure_pending());
    reader.execute_batch("COMMIT").expect("release");

    for (account, marker) in [(&alpha, marker_a), (&beta, marker_b)] {
        owner.set(account.clone());
        let expected = object(json!({"/draft/note": "retained café"}));
        assert_eq!(
            store
                .typed_get(TypedGetInput {
                    surface_id: "held_panel".to_owned(),
                })
                .expect("live")
                .typed,
            expected
        );
        assert!(!store.has_erasure_pending());
        assert_eq!(
            store
                .state_check(&StateCheckInput {
                    text: None,
                    kept_id: Some(old.kept_id.clone()),
                })
                .expect("check")
                .saved
                .expect("drawn")
                .typed,
            Some(expected)
        );
        assert_eq!(count_marker_in_db_files(dir.path(), marker), [0, 0, 0]);
        assert!(
            store
                .kept_list(&KeptListInput::default())
                .expect("after")
                .kept[0]
                .bytes
                < old.bytes
        );
    }
}

/// Reclassifying a field as secret must physically erase reclassified bytes
/// even from a damaged `kept_typed` row while retaining a damage sentinel so
/// `state_check` still reports `SavedPart::Typed` lost and `surface_restore`
/// refuses destructive restore.
#[test]
fn damaged_history_secret_reclassification_erases_bytes_and_preserves_damage_report() {
    let dir = tempfile::tempdir().expect("tmp");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    arrive_name_surface(&store, "damaged_panel", 1, 1, false);
    let marker = "SYNTHETIC-DAMAGED-MARKER-91405";
    store
        .typed_keep(TypedKeepInput {
            surface_id: "damaged_panel".to_owned(),
            typed: object(json!({"/draft/name": marker})),
            turn: turn_for(&store, "damaged_panel"),
        })
        .expect("seed");
    arrive_name_surface(&store, "damaged_panel", 1, 2, false);
    let kept_id = store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .kept[0]
        .kept_id
        .clone();

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("conn");
    assert_eq!(
        conn.execute("UPDATE kept_typed SET typed = typed || '}'", [])
            .expect("corrupt"),
        1
    );
    arrive_name_surface(&store, "damaged_panel", 1, 3, true);
    assert!(store
        .typed_get(TypedGetInput {
            surface_id: "damaged_panel".to_owned(),
        })
        .expect("live")
        .typed
        .is_empty());
    let copies: u64 = conn
        .query_row(
            "SELECT count(*) FROM kept_typed WHERE instr(typed, ?1) > 0",
            [marker],
            |row| row.get(0),
        )
        .expect("count");
    assert_eq!(copies, 0);
    assert_eq!(count_marker_in_db_files(dir.path(), marker), [0, 0, 0]);

    let checked = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("check");
    assert!(!checked.drawable);
    assert_eq!(checked.reason.as_deref(), Some(reason::SAVED_DAMAGED));
    assert!(checked
        .parts
        .expect("parts")
        .lost
        .contains(&SavedPart::Typed));
    let refused = store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept_id),
            here: None,
        })
        .expect_err("refuse damaged restore");
    assert_eq!(refused.reason(), Some(reason::SAVED_DAMAGED));
}

/// `a2ui.action_emit` verifies `turn` atomically inside the store write lock:
/// switching accounts after `typed_get` rejects the stale turn (and missing
/// turn on draft-bearing buttons) with `CONFLICT` `a2ui_typed_owner_changed`
/// and appends zero actions, while valid same-owner turns and non-draft buttons
/// without a turn continue to succeed.
#[test]
fn action_emit_validates_turn_atomically_across_owner_change() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");
    let owner = SwitchableOwner::new(alpha);
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");
    let token = store
        .surface_upsert(Caller::Agent, form_upsert("action_panel"))
        .expect("form")
        .owner_token;
    let turn = turn_for(&store, "action_panel");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "action_panel".to_owned(),
            typed: object(json!({"/draft/name": "synthetic old field"})),
            turn,
        })
        .expect("seed");
    let verified = store
        .typed_get(TypedGetInput {
            surface_id: "action_panel".to_owned(),
        })
        .expect("verify");
    assert_eq!(verified.turn, turn);

    // Owner changes between preflight verification and action commit.
    owner.set(beta);
    let stale_err = store
        .action_emit(ActionEmitInput {
            surface_id: "action_panel".to_owned(),
            action_id: "01J00000000000000000000001".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: object(json!({"name": verified.typed["/draft/name"]})),
            turn: Some(verified.turn),
        })
        .expect_err("stale turn refused");
    assert_eq!(stale_err.code(), Code::Conflict);
    assert_eq!(stale_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    let missing_err = store
        .action_emit(ActionEmitInput {
            surface_id: "action_panel".to_owned(),
            action_id: "01J00000000000000000000002".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: object(json!({"name": verified.typed["/draft/name"]})),
            turn: None,
        })
        .expect_err("missing turn on draft action refused");
    assert_eq!(missing_err.code(), Code::Conflict);
    assert_eq!(missing_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    let polled = store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: "action_panel".to_owned(),
                owner_token: token.clone(),
                cursor: None,
                limit: None,
            },
        )
        .expect("poll")
        .actions;
    assert!(polled.is_empty());

    // Valid turn for current owner B commits cleanly.
    let turn_b = turn_for(&store, "action_panel");
    store
        .action_emit(ActionEmitInput {
            surface_id: "action_panel".to_owned(),
            action_id: "01J00000000000000000000003".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: object(json!({"name": "beta value"})),
            turn: Some(turn_b),
        })
        .expect("valid beta turn commits");

    // Non-draft action without `turn` stays backward-compatible.
    store
        .surface_upsert(Caller::Agent, upsert("plain_panel"))
        .expect("plain");
    store
        .action_emit(ActionEmitInput {
            surface_id: "plain_panel".to_owned(),
            action_id: "01J00000000000000000000004".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: Map::new(),
            turn: None,
        })
        .expect("non-draft without turn commits");
}

/// `a2ui.state_watch` stamps the authoritative `(owner, document)` turn on
/// opening, definition, and `/state`-only batches for `Caller::Person`,
/// advances it immediately after an owner switch, and omits it for agents.
#[test]
fn state_watch_stamps_authoritative_turn_for_person_and_omits_for_agent() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");
    let owner = SwitchableOwner::new(alpha);
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");
    let token = store
        .surface_upsert(Caller::Agent, form_upsert("watch_panel"))
        .expect("create")
        .owner_token;
    let turn_a = turn_for(&store, "watch_panel");

    let mut person_rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("person watch");
    let mut agent_rx = store
        .watch(
            Caller::Agent,
            StateWatchInput {
                surface_id: Some("watch_panel".to_owned()),
                owner_token: token.clone(),
            },
        )
        .expect("agent watch");

    let person_open = person_rx.try_recv().expect("person opening");
    let agent_open = agent_rx.try_recv().expect("agent opening");
    assert_eq!(person_open.turn, Some(turn_a));
    assert_eq!(agent_open.turn, None);

    owner.set(beta);
    store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "watch_panel".to_owned(),
                owner_token: token,
                patches: vec![StatePatch {
                    path: "/state/count".to_owned(),
                    value: json!(42),
                }],
            },
        )
        .expect("patch");

    let turn_b = turn_for(&store, "watch_panel");
    assert_ne!(turn_b, turn_a);
    let person_patch = person_rx.try_recv().expect("person patch");
    let agent_patch = agent_rx.try_recv().expect("agent patch");
    assert_eq!(person_patch.turn, Some(turn_b));
    assert_eq!(agent_patch.turn, None);
}

/// Switching the active account AFTER `emit_action`'s initial turn check
/// (during `Clock::now_ms` or right before `LocalSqliteBackend`'s SQLite
/// `COMMIT`) must refuse `emit_action` with `CONFLICT`
/// (`a2ui_typed_owner_changed`), roll back the transaction, leave 0 actions in
/// SQLite, and deliver nothing to the agent. The same commit-time guard also
/// protects `typed_keep` and `surface_restore`.
#[test]
fn emit_action_and_typed_commits_refuse_owner_switch_right_before_sqlite_commit() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Barrier, Condvar};

    use keeper_a2ui_api::{
        Change, Floors, KeptRow, KeptWhole, PeerId, PortError, RemoteCallback, StateBackend,
        StoredSurface,
    };

    use crate::{Clock, LocalSqliteBackend};

    // 1. Owner switch while `emit_action` is paused inside `Clock::now_ms`
    //    (after initial `verify_typed_turn` has already succeeded).
    {
        struct PausingClock {
            base: u64,
            arm: AtomicBool,
            entered: Barrier,
            release: (Mutex<bool>, Condvar),
        }

        impl Clock for PausingClock {
            fn now_ms(&self) -> u64 {
                if self.arm.swap(false, Ordering::SeqCst) {
                    self.entered.wait();
                    let (lock, cv) = &self.release;
                    let mut ready = lock.lock().expect("lock");
                    while !*ready {
                        ready = cv.wait(ready).expect("wait");
                    }
                }
                self.base
            }
        }

        let dir = tempfile::tempdir().expect("tmp");
        let alpha = TypedOwner::paired("https://example.test", "alpha");
        let beta = TypedOwner::paired("https://example.test", "beta");
        let owner = SwitchableOwner::new(alpha);
        let clock = Arc::new(PausingClock {
            base: T0,
            arm: AtomicBool::new(false),
            entered: Barrier::new(2),
            release: (Mutex::new(false), Condvar::new()),
        });
        let store = Arc::new(
            Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
                .expect("open"),
        );
        let token = store
            .surface_upsert(Caller::Agent, form_upsert("clock_race_panel"))
            .expect("upsert")
            .owner_token;
        let turn_a = turn_for(&store, "clock_race_panel");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "clock_race_panel".to_owned(),
                typed: object(json!({"/draft/name": "alpha-draft"})),
                turn: turn_a,
            })
            .expect("seed");

        clock.arm.store(true, Ordering::SeqCst);
        let store_for_thread = Arc::clone(&store);
        let handle = std::thread::spawn(move || {
            store_for_thread.action_emit(ActionEmitInput {
                surface_id: "clock_race_panel".to_owned(),
                action_id: "01J00000000000000000000010".to_owned(),
                source_component_id: "send".to_owned(),
                event: "send".to_owned(),
                context: object(json!({"name": "alpha-draft"})),
                turn: Some(turn_a),
            })
        });

        // Wait until `emit_action` passed initial verification and entered `clock.now_ms()`.
        clock.entered.wait();
        // Verify SQLite still holds 0 actions before switching owner A -> B.
        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let before: i64 = conn
            .query_row("SELECT count(*) FROM action", [], |r| r.get(0))
            .expect("count before");
        assert_eq!(before, 0);

        owner.set(beta);
        {
            let (lock, cv) = &clock.release;
            *lock.lock().expect("lock") = true;
            cv.notify_all();
        }

        let err = handle
            .join()
            .expect("thread")
            .expect_err("must refuse after owner switch");
        assert_eq!(err.code(), Code::Conflict);
        assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));

        let after: i64 = conn
            .query_row("SELECT count(*) FROM action", [], |r| r.get(0))
            .expect("count after");
        assert_eq!(after, 0);
        let actions = store
            .action_poll(
                Caller::Agent,
                ActionPollInput {
                    surface_id: "clock_race_panel".to_owned(),
                    owner_token: token,
                    cursor: None,
                    limit: None,
                },
            )
            .expect("poll")
            .actions;
        assert!(actions.is_empty());
    }

    // 2. Owner switch right before `LocalSqliteBackend::commit_guarded` commits
    //    must roll back `emit_action`, `typed_keep`, and `surface_restore`.
    {
        type GuardHook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

        struct SwitchOnCommitBackend {
            inner: LocalSqliteBackend,
            on_guarded: GuardHook,
        }

        impl StateBackend for SwitchOnCommitBackend {
            fn peer_id(&self) -> Result<PeerId, PortError> {
                self.inner.peer_id()
            }
            fn load(&self) -> Result<Vec<StoredSurface>, PortError> {
                self.inner.load()
            }
            fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError> {
                self.inner.surface(surface_id)
            }
            fn floors(&self) -> Result<Floors, PortError> {
                self.inner.floors()
            }
            fn kept(&self, now_ms: u64, owner: &TypedOwner) -> Result<Vec<KeptRow>, PortError> {
                self.inner.kept(now_ms, owner)
            }
            fn kept_whole(
                &self,
                kept_id: &str,
                now_ms: u64,
                owner: &TypedOwner,
            ) -> Result<Option<KeptWhole>, PortError> {
                self.inner.kept_whole(kept_id, now_ms, owner)
            }
            fn typed_get(
                &self,
                surface_id: &str,
                owner: &TypedOwner,
            ) -> Result<Option<String>, PortError> {
                self.inner.typed_get(surface_id, owner)
            }
            fn surface_typed_raw(
                &self,
                surface_id: &str,
            ) -> Result<Vec<Option<String>>, PortError> {
                self.inner.surface_typed_raw(surface_id)
            }
            fn typed_dropped(&self, owner: &TypedOwner) -> Result<u64, PortError> {
                self.inner.typed_dropped(owner)
            }
            fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
                self.inner.remove_kept(kept_id, owner)
            }
            fn remove_kept_guarded(
                &self,
                kept_id: &str,
                owner: &TypedOwner,
                guard: &dyn Fn() -> Result<(), PortError>,
            ) -> Result<u64, PortError> {
                if let Some(hook) = self.on_guarded.lock().expect("hook").take() {
                    hook();
                }
                self.inner.remove_kept_guarded(kept_id, owner, guard)
            }
            fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
                self.inner.remove_kept_of(panel_id, owner)
            }
            fn remove_kept_of_guarded(
                &self,
                panel_id: &str,
                owner: &TypedOwner,
                guard: &dyn Fn() -> Result<(), PortError>,
            ) -> Result<u64, PortError> {
                if let Some(hook) = self.on_guarded.lock().expect("hook").take() {
                    hook();
                }
                self.inner.remove_kept_of_guarded(panel_id, owner, guard)
            }
            fn wipe(&self, now_ms: u64) -> Result<(), PortError> {
                self.inner.wipe(now_ms)
            }
            fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
                self.inner.commit(changes)
            }
            fn commit_guarded(
                &self,
                changes: &[Change],
                guard: &dyn Fn() -> Result<(), PortError>,
            ) -> Result<(), PortError> {
                if let Some(hook) = self.on_guarded.lock().expect("hook").take() {
                    hook();
                }
                self.inner.commit_guarded(changes, guard)
            }
            fn on_remote(&self, callback: RemoteCallback) {
                self.inner.on_remote(callback);
            }
        }

        let dir = tempfile::tempdir().expect("tmp");
        let alpha = TypedOwner::paired("https://example.test", "alpha");
        let beta = TypedOwner::paired("https://example.test", "beta");
        let gamma = TypedOwner::paired("https://example.test", "gamma");
        let owner = Arc::new(SwitchableOwner::new(alpha.clone()));
        let on_guarded: GuardHook = Arc::new(Mutex::new(None));
        let backend = SwitchOnCommitBackend {
            inner: LocalSqliteBackend::open(dir.path()).expect("sqlite"),
            on_guarded: Arc::clone(&on_guarded),
        };
        let store =
            Store::open_with_owner(Box::new(backend), ManualClock::at(T0), owner.provider())
                .expect("open");
        let token = store
            .surface_upsert(Caller::Agent, form_upsert("commit_race_panel"))
            .expect("upsert")
            .owner_token;
        let turn_a = turn_for(&store, "commit_race_panel");

        // Arm switch alpha -> beta right before SQLite commit in `emit_action`.
        {
            let owner_clone = Arc::clone(&owner);
            let beta_clone = beta.clone();
            *on_guarded.lock().expect("hook") = Some(Box::new(move || owner_clone.set(beta_clone)));
        }
        let err = store
            .action_emit(ActionEmitInput {
                surface_id: "commit_race_panel".to_owned(),
                action_id: "01J00000000000000000000011".to_owned(),
                source_component_id: "send".to_owned(),
                event: "send".to_owned(),
                context: object(json!({"name": "alpha-only"})),
                turn: Some(turn_a),
            })
            .expect_err("emit_action rolled back");
        assert_eq!(err.code(), Code::Conflict);
        assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));

        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let action_count: i64 = conn
            .query_row("SELECT count(*) FROM action", [], |r| r.get(0))
            .expect("count");
        assert_eq!(action_count, 0);
        assert!(store
            .action_poll(
                Caller::Agent,
                ActionPollInput {
                    surface_id: "commit_race_panel".to_owned(),
                    owner_token: token.clone(),
                    cursor: None,
                    limit: None,
                },
            )
            .expect("poll")
            .actions
            .is_empty());

        // Arm switch beta -> gamma right before SQLite commit in `typed_keep`.
        let turn_b = turn_for(&store, "commit_race_panel");
        {
            let owner_clone = Arc::clone(&owner);
            let gamma_clone = gamma.clone();
            *on_guarded.lock().expect("hook") =
                Some(Box::new(move || owner_clone.set(gamma_clone)));
        }
        let keep_err = store
            .typed_keep(TypedKeepInput {
                surface_id: "commit_race_panel".to_owned(),
                typed: object(json!({"/draft/name": "beta-only"})),
                turn: turn_b,
            })
            .expect_err("typed_keep rolled back");
        assert_eq!(keep_err.code(), Code::Conflict);
        assert_eq!(keep_err.reason(), Some(reason::TYPED_OWNER_CHANGED));
        let typed_count: i64 = conn
            .query_row("SELECT count(*) FROM typed", [], |r| r.get(0))
            .expect("count");
        assert_eq!(typed_count, 0);

        // Arm switch gamma -> alpha right before SQLite commit in `surface_restore`.
        let turn_g = turn_for(&store, "commit_race_panel");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "commit_race_panel".to_owned(),
                typed: object(json!({"/draft/name": "gamma-saved"})),
                turn: turn_g,
            })
            .expect("seed gamma");
        let mut replacement = form_upsert("commit_race_panel");
        replacement.title = Some("Replaced panel".to_owned());
        replacement.owner_token = token;
        store
            .surface_upsert(Caller::Agent, replacement)
            .expect("replace to keep");
        let kept_id = store
            .kept_list(&KeptListInput::default())
            .expect("list")
            .kept[0]
            .kept_id
            .clone();
        {
            let owner_clone = Arc::clone(&owner);
            let alpha_clone = alpha.clone();
            *on_guarded.lock().expect("hook") =
                Some(Box::new(move || owner_clone.set(alpha_clone)));
        }
        let restore_err = store
            .surface_restore(&SurfaceRestoreInput {
                text: None,
                kept_id: Some(kept_id),
                here: Some("commit_race_panel".to_owned()),
            })
            .expect_err("surface_restore rolled back");
        assert_eq!(restore_err.code(), Code::Conflict);
        assert_eq!(restore_err.reason(), Some(reason::TYPED_OWNER_CHANGED));
        assert!(store
            .typed_get(TypedGetInput {
                surface_id: "commit_race_panel".to_owned(),
            })
            .expect("alpha typed")
            .typed
            .is_empty());
    }
}

/// Corrupt `owner_server` or `owner_person` columns (invalid UTF-8, `BLOB`, or
/// `INTEGER`) on both live `typed` and historical `kept_typed` rows must never
/// be skipped during secret reclassification; every reclassified byte must be
/// replaced with the damaged sentinel and physically wiped from `.db`, `-wal`,
/// and `-shm`.
#[test]
fn corrupt_owner_columns_are_wiped_during_secret_reclassification() {
    let dir = tempfile::tempdir().expect("tmp");
    let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
    arrive_name_surface(&store, "corrupt_owner_panel", 1, 1, false);

    let live_utf8 = "SYNTHETIC-CORRUPT-LIVE-UTF8-55101";
    let kept_utf8 = "SYNTHETIC-CORRUPT-KEPT-UTF8-55102";
    let live_blob = "SYNTHETIC-CORRUPT-LIVE-BLOB-55103";
    let kept_int = "SYNTHETIC-CORRUPT-KEPT-INT-55104";

    store
        .typed_keep(TypedKeepInput {
            surface_id: "corrupt_owner_panel".to_owned(),
            typed: object(json!({"/draft/name": kept_utf8})),
            turn: turn_for(&store, "corrupt_owner_panel"),
        })
        .expect("seed kept");
    arrive_name_surface(&store, "corrupt_owner_panel", 1, 2, false);
    store
        .typed_keep(TypedKeepInput {
            surface_id: "corrupt_owner_panel".to_owned(),
            typed: object(json!({"/draft/name": live_utf8})),
            turn: turn_for(&store, "corrupt_owner_panel"),
        })
        .expect("seed live");

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("conn");
    let kept_seq: i64 = conn
        .query_row(
            "SELECT seq FROM kept WHERE surface_id = 'corrupt_owner_panel' LIMIT 1",
            [],
            |r| r.get(0),
        )
        .expect("kept seq");

    // 1. Corrupt existing live & kept owner columns with invalid UTF-8 TEXT.
    assert_eq!(
        conn.execute(
            "UPDATE typed SET owner_server = CAST(X'fffe' AS TEXT) \
             WHERE surface_id = 'corrupt_owner_panel'",
            [],
        )
        .expect("corrupt live utf8"),
        1
    );
    assert_eq!(
        conn.execute(
            "UPDATE kept_typed SET owner_person = CAST(X'80ff' AS TEXT) \
             WHERE kept_seq = ?1",
            [kept_seq],
        )
        .expect("corrupt kept utf8"),
        1
    );

    // 2. Also simulate non-STRICT storage corruption (BLOB / INTEGER in owner
    //    columns) by recreating the tables without STRICT and inserting rows
    //    holding BLOB and INTEGER owner values alongside valid JSON secrets.
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE typed RENAME TO typed_old;
         CREATE TABLE typed (
             surface_id TEXT NOT NULL,
             owner_server TEXT,
             owner_person TEXT,
             typed TEXT NOT NULL,
             bytes INTEGER NOT NULL,
             updated_at_ms INTEGER NOT NULL
         );
         INSERT INTO typed SELECT * FROM typed_old;
         DROP TABLE typed_old;
         ALTER TABLE kept_typed RENAME TO kept_typed_old;
         CREATE TABLE kept_typed (
             kept_seq INTEGER NOT NULL,
             owner_server TEXT,
             owner_person TEXT,
             typed TEXT NOT NULL,
             bytes INTEGER NOT NULL
         );
         INSERT INTO kept_typed SELECT * FROM kept_typed_old;
         DROP TABLE kept_typed_old;
         PRAGMA foreign_keys = ON;",
    )
    .expect("relax strict for corruption fixture");

    let live_blob_json = json!({"/draft/name": live_blob}).to_string();
    conn.execute(
        "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, updated_at_ms) \
         VALUES ('corrupt_owner_panel', X'deadbeef', NULL, ?1, ?2, ?3)",
        rusqlite::params![
            live_blob_json,
            i64::try_from(live_blob_json.len()).expect("len"),
            i64::try_from(T0).expect("t0")
        ],
    )
    .expect("insert blob/null live row");

    let kept_int_json = json!({"/draft/name": kept_int}).to_string();
    conn.execute(
        "INSERT INTO kept_typed (kept_seq, owner_server, owner_person, typed, bytes) \
         VALUES (?1, 42, X'c0ffee', ?2, ?3)",
        rusqlite::params![
            kept_seq,
            kept_int_json,
            i64::try_from(kept_int_json.len()).expect("len")
        ],
    )
    .expect("insert int/blob kept row");

    // Sanity check: all four synthetic markers exist on disk before reclassification.
    for marker in [live_utf8, kept_utf8, live_blob, kept_int] {
        assert!(
            count_marker_in_db_files(dir.path(), marker)
                .iter()
                .sum::<usize>()
                >= 1,
            "marker {marker} should be present before reclassification"
        );
    }

    // Reclassify `/draft/name` as secret -> every row (regardless of corrupt owner
    // column) must be replaced with the damaged sentinel and wiped off disk.
    arrive_name_surface(&store, "corrupt_owner_panel", 1, 3, true);
    assert!(!store.has_erasure_pending());

    for marker in [live_utf8, kept_utf8, live_blob, kept_int] {
        assert_eq!(
            count_marker_in_db_files(dir.path(), marker),
            [0, 0, 0],
            "marker {marker} leaked on disk after secret reclassification"
        );
    }

    let live_sentinels: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT typed FROM typed WHERE surface_id = 'corrupt_owner_panel'")
            .expect("stmt");
        stmt.query_map([], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("collect")
    };
    assert_eq!(live_sentinels, vec!["[damaged]", "[damaged]"]);

    let kept_sentinels: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT typed FROM kept_typed WHERE kept_seq = ?1")
            .expect("stmt");
        stmt.query_map([kept_seq], |r| r.get(0))
            .expect("rows")
            .collect::<Result<_, _>>()
            .expect("collect")
    };
    assert_eq!(kept_sentinels, vec!["[damaged]", "[damaged]"]);
}

/// Concurrent `kept_remove` (both single `kept_id` and `panel_id` remove-all)
/// must roll back with `CONFLICT` / `a2ui_typed_owner_changed` if the
/// authoritative signed-in account switches after the initial owner snapshot
/// while waiting for `BEGIN IMMEDIATE`, leaving the prior account's kept state
/// and unsent typed text untouched.
#[test]
fn kept_remove_blocks_commit_across_concurrent_begin_immediate_owner_switch() {
    use std::sync::mpsc;

    for remove_by_panel in [false, true] {
        let dir = tempfile::tempdir().expect("tmp");
        let alpha = TypedOwner::paired("https://example.test", "alpha");
        let beta = TypedOwner::paired("https://example.test", "beta");
        let owner = Arc::new(SwitchableOwner::new(alpha.clone()));
        let signal_tx: Arc<Mutex<Option<mpsc::Sender<()>>>> = Arc::new(Mutex::new(None));

        let owner_for_provider = Arc::clone(&owner);
        let tx_for_provider = Arc::clone(&signal_tx);
        let provider: OwnerProvider = Arc::new(move || {
            let snap = owner_for_provider.provider()();
            if let Some(tx) = tx_for_provider.lock().expect("tx").take() {
                let _ = tx.send(());
            }
            snap
        });

        let store = Arc::new(
            Store::open_local_with_owner(dir.path(), ManualClock::at(T0), provider).expect("open"),
        );
        let surface_id = if remove_by_panel {
            "kept_remove_all_race"
        } else {
            "kept_remove_one_race"
        };
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(surface_id))
            .expect("upsert")
            .owner_token;
        let turn_a = turn_for(&store, surface_id);
        store
            .typed_keep(TypedKeepInput {
                surface_id: surface_id.to_owned(),
                typed: object(json!({"/draft/name": "alpha-draft-must-survive"})),
                turn: turn_a,
            })
            .expect("seed alpha typed");

        // Replace the surface so alpha's draft moves into `kept` + `kept_typed`.
        let mut replacement = form_upsert(surface_id);
        replacement.title = Some("Replaced panel".to_owned());
        replacement.owner_token = token;
        store
            .surface_upsert(Caller::Agent, replacement)
            .expect("replace to keep");

        let listed = store.kept_list(&KeptListInput::default()).expect("list");
        assert_eq!(listed.kept.len(), 1);
        let kept_id = listed.kept[0].kept_id.clone();
        let panel_id = listed.kept[0].panel_id.clone();

        // Hold SQLite's write lock with `BEGIN IMMEDIATE` on a second connection.
        let blocker = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("blocker conn");
        blocker
            .execute_batch("BEGIN IMMEDIATE")
            .expect("hold BEGIN IMMEDIATE");

        let (tx, rx) = mpsc::channel();
        *signal_tx.lock().expect("arm signal") = Some(tx);

        let store_for_worker = Arc::clone(&store);
        let input = if remove_by_panel {
            KeptRemoveInput {
                kept_id: None,
                panel_id: Some(panel_id),
                surface_id: None,
            }
        } else {
            KeptRemoveInput {
                kept_id: Some(kept_id.clone()),
                panel_id: None,
                surface_id: None,
            }
        };
        let worker = std::thread::spawn(move || store_for_worker.kept_remove(&input));

        // Wait until `kept_remove` has taken its initial owner snapshot (alpha)
        // and is blocked on SQLite `BEGIN IMMEDIATE`.
        rx.recv().expect("snapshot captured");
        // Switch authoritative account to beta while `BEGIN IMMEDIATE` is held,
        // then release the SQLite write lock so the worker enters the transaction.
        owner.set(beta);
        blocker.execute_batch("ROLLBACK").expect("release lock");

        let err = worker
            .join()
            .expect("worker join")
            .expect_err("kept_remove must fail after owner switch");
        assert_eq!(err.code(), Code::Conflict);
        assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));

        // Switch back to alpha and verify alpha's kept state and draft survived intact.
        owner.set(alpha.clone());
        let after = store
            .kept_list(&KeptListInput::default())
            .expect("list after");
        assert_eq!(after.kept.len(), 1);
        assert_eq!(after.kept[0].kept_id, kept_id);
        assert!(after.kept[0].has_typed);
        let checked = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_id),
            })
            .expect("state_check");
        assert_eq!(
            checked.saved.and_then(|p| p.typed),
            Some(object(json!({"/draft/name": "alpha-draft-must-survive"})))
        );
    }
}

/// Secret array element filtering must never push a valid `TYPED_MAX_BYTES`
/// draft over `a2uiTypedMaxBytes` and make it unreadable (`a2ui_saved_damaged`),
/// across `typed_keep`, live `typed` reclassification, and historical
/// `kept_typed` reclassification.
#[test]
fn secret_array_filtering_never_overflows_typed_max_bytes_on_keep_or_reclassification() {
    let max_bytes = usize::try_from(LIMITS.typed_max_bytes).expect("usize");
    let max_str = usize::try_from(LIMITS.string_max_bytes).expect("usize");

    let build_surface_def = |secret_idx0: bool, secret_idx1: bool| -> String {
        json!({
            "catalog_id": "keeper:a2ui/v2",
            "components": [
                {"id": "root", "component": "Column", "children": ["f0", "f1", "f2"]},
                {"id": "f0", "component": "TextField", "label": "Zero", "secret": secret_idx0, "value": {"@path": "/draft/items/0"}},
                {"id": "f1", "component": "TextField", "label": "One", "secret": secret_idx1, "value": {"@path": "/draft/items/1"}},
                {"id": "f2", "component": "TextField", "label": "Two", "value": {"@path": "/draft/items/2"}},
            ],
        })
        .to_string()
    };

    // Build a valid `typed` map of exact length `max_bytes` respecting
    // `a2uiStringMaxBytes` (8 KiB) by adding `/draft/pad_0..` sibling strings
    // alongside `/draft/items`.
    let pad_to_max = |items: Value| -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("/draft/items".to_owned(), items);
        let mut idx = 0usize;
        loop {
            let cur = serde_json::to_string(&map).expect("json").len();
            assert!(cur <= max_bytes);
            if cur == max_bytes {
                return map;
            }
            let key = format!("/draft/pad_{idx}");
            idx += 1;
            let overhead = format!(",\"{key}\":\"\"").len();
            let remaining = max_bytes - cur;
            assert!(remaining >= overhead);
            let chunk_len = (remaining - overhead).min(max_str);
            map.insert(key, Value::String("p".repeat(chunk_len)));
        }
    };

    // 1. `typed_keep` at exact `TYPED_MAX_BYTES`:
    //    - 2-element array with secret `""` or `0` at index 0 compacts to `/draft/items/1`
    //    - multi-element array with secret `""`, `"s"`, or 1-byte `0` at index 0 strips cleanly to
    //      `null` (never `[damaged]`, zero secret bytes on disk, `effective_typed_bytes <= max_bytes`)
    //    - trailing secret `""` at index 1 trims cleanly
    {
        let dir = tempfile::tempdir().expect("tmp");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        assert_eq!(
            store.arrive(Arrival {
                surface_id: "max_keep_arr".to_owned(),
                remote: Remote::Surface {
                    epoch: 1,
                    definition_rev: 1,
                    title: Some("Max Keep".to_owned()),
                    definition: Some(build_surface_def(true, false)),
                },
            }),
            Receipt::Applied
        );

        for secret_val in [json!(""), json!(0)] {
            let draft = pad_to_max(json!([secret_val, "keep-public"]));
            let turn = turn_for(&store, "max_keep_arr");
            store
                .typed_keep(TypedKeepInput {
                    surface_id: "max_keep_arr".to_owned(),
                    typed: draft,
                    turn,
                })
                .expect("typed_keep compacts secret array without overflow");
            let got = store
                .typed_get(TypedGetInput {
                    surface_id: "max_keep_arr".to_owned(),
                })
                .expect("typed_get must succeed cleanly");
            assert_eq!(got.typed.get("/draft/items/1"), Some(&json!("keep-public")));
            assert!(serde_json::to_string(&got.typed).expect("json").len() <= max_bytes);
        }

        // Multi-element array with secret `""`, `"s"`, and 1-byte `0` at index 0 strips cleanly to
        // `null` while staying 100% readable under `typed_map_stored`.
        for secret_val in [json!(""), json!("s"), json!(0)] {
            let draft = pad_to_max(json!([secret_val, "first-public", "second-public"]));
            let turn = turn_for(&store, "max_keep_arr");
            store
                .typed_keep(TypedKeepInput {
                    surface_id: "max_keep_arr".to_owned(),
                    typed: draft,
                    turn,
                })
                .expect("multi-element secret array fits without overflow");
            let got = store
                .typed_get(TypedGetInput {
                    surface_id: "max_keep_arr".to_owned(),
                })
                .expect("typed_get multi-element must succeed cleanly");
            assert_eq!(
                got.typed.get("/draft/items"),
                Some(&json!([null, "first-public", "second-public"]))
            );
            let raw = serde_json::to_string(&got.typed).expect("json");
            assert!(
                validate::effective_typed_bytes(u64::try_from(raw.len()).expect("u64"), &got.typed)
                    <= LIMITS.typed_max_bytes
            );
        }

        // Trailing secret element at index 1 shrinks by popping trailing null.
        assert_eq!(
            store.arrive(Arrival {
                surface_id: "max_keep_trail".to_owned(),
                remote: Remote::Surface {
                    epoch: 1,
                    definition_rev: 1,
                    title: Some("Max Trail".to_owned()),
                    definition: Some(build_surface_def(false, true)),
                },
            }),
            Receipt::Applied
        );
        let trail_draft = pad_to_max(json!(["keep-head", ""]));
        let turn_t = turn_for(&store, "max_keep_trail");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "max_keep_trail".to_owned(),
                typed: trail_draft,
                turn: turn_t,
            })
            .expect("trailing secret shrinks cleanly");
        let got_t = store
            .typed_get(TypedGetInput {
                surface_id: "max_keep_trail".to_owned(),
            })
            .expect("typed_get trail");
        assert_eq!(got_t.typed.get("/draft/items"), Some(&json!(["keep-head"])));

        // Caller write admission still strictly refuses > 65,536 raw bytes even with array nulls.
        let mut over_with_null = pad_to_max(json!([null, "a", "b"]));
        over_with_null.insert("/draft/extra".to_owned(), json!("x"));
        let err = store
            .typed_keep(TypedKeepInput {
                surface_id: "max_keep_arr".to_owned(),
                typed: over_with_null,
                turn: turn_for(&store, "max_keep_arr"),
            })
            .expect_err("caller write > 65536 raw bytes refused");
        assert_eq!(err.code(), Code::ResourceExhausted);
        assert_eq!(err.reason(), Some(reason::TYPED_BYTES));
    }

    // 2. Reclassification of BOTH live (`typed`) and historical (`kept_typed`) rows at exact
    //    `TYPED_MAX_BYTES` with `[0, "a", "b"]` keeps both live and kept rows 100% readable
    //    (NEVER `[damaged]`), preserves every non-secret element & index, erases all secret bytes,
    //    and round-trips through `state_export(include_typed: true)` -> `state_check` ->
    //    `surface_restore`.
    {
        let v1_components = || -> Vec<Map<String, Value>> {
            serde_json::from_value(json!([
                {"id": "root", "component": "Column", "children": ["f0", "f1", "f2"]},
                {"id": "f0", "component": "TextField", "label": "Zero", "value": {"@path": "/draft/items/0"}},
                {"id": "f1", "component": "TextField", "label": "One", "value": {"@path": "/draft/items/1"}},
                {"id": "f2", "component": "TextField", "label": "Two", "value": {"@path": "/draft/items/2"}},
            ]))
            .expect("v1 components")
        };

        let dir = tempfile::tempdir().expect("tmp");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        let token = store
            .surface_upsert(
                Caller::Agent,
                SurfaceUpsertInput {
                    surface_id: "reclass_max_arr".to_owned(),
                    owner_token: None,
                    title: Some("Reclass Max".to_owned()),
                    catalog_id: CATALOG_ID.to_owned(),
                    slot: None,
                    send_data_model: None,
                    origin: None,
                    components: v1_components(),
                    state: Some(Map::new()),
                },
            )
            .expect("upsert v1")
            .owner_token;

        // Kept row: exact 65,536 bytes with `[0, "kept-a", "kept-b"]`.
        let kept_draft = pad_to_max(json!([0, "kept-a", "kept-b"]));
        store
            .typed_keep(TypedKeepInput {
                surface_id: "reclass_max_arr".to_owned(),
                typed: kept_draft,
                turn: turn_for(&store, "reclass_max_arr"),
            })
            .expect("seed kept draft");

        // Replace definition (still non-secret) so the draft moves into `kept_typed`.
        store
            .surface_upsert(
                Caller::Agent,
                SurfaceUpsertInput {
                    surface_id: "reclass_max_arr".to_owned(),
                    owner_token: token.clone(),
                    title: Some("Reclass Max v2".to_owned()),
                    catalog_id: CATALOG_ID.to_owned(),
                    slot: None,
                    send_data_model: None,
                    origin: None,
                    components: v1_components(),
                    state: None,
                },
            )
            .expect("upsert v2");

        // Live row: exact 65,536 bytes with `[0, "a", "b"]`.
        let live_draft = pad_to_max(json!([0, "a", "b"]));
        store
            .typed_keep(TypedKeepInput {
                surface_id: "reclass_max_arr".to_owned(),
                typed: live_draft,
                turn: turn_for(&store, "reclass_max_arr"),
            })
            .expect("seed live draft");

        // Reclassify `/draft/items/0` as secret via a newer-catalog definition arrival!
        let live_epoch: u64 = {
            let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
            let e: i64 = conn
                .query_row(
                    "SELECT epoch FROM surface WHERE surface_id = 'reclass_max_arr'",
                    [],
                    |r| r.get(0),
                )
                .expect("epoch");
            u64::try_from(e).expect("u64")
        };
        assert_eq!(
            store.arrive(Arrival {
                surface_id: "reclass_max_arr".to_owned(),
                remote: Remote::Surface {
                    epoch: live_epoch,
                    definition_rev: 3,
                    title: Some("Reclass Max v3".to_owned()),
                    definition: Some(build_surface_def(true, false)),
                },
            }),
            Receipt::Applied
        );

        // Live row stays readable with `[null, "a", "b"]` (NEVER `[damaged]`).
        let got_live = store
            .typed_get(TypedGetInput {
                surface_id: "reclass_max_arr".to_owned(),
            })
            .expect("live typed_get must stay readable after reclassification");
        assert_eq!(
            got_live.typed.get("/draft/items"),
            Some(&json!([null, "a", "b"]))
        );

        // Kept row stays readable with `[null, "kept-a", "kept-b"]` (no `SavedPart::Typed` loss).
        let listed = store.kept_list(&KeptListInput::default()).expect("list");
        let kept_with_typed = listed
            .kept
            .iter()
            .find(|row| row.has_typed)
            .expect("kept row with typed");
        let checked = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept_with_typed.kept_id.clone()),
            })
            .expect("state_check kept");
        assert!(checked.drawable);
        assert!(checked.parts.is_none());
        let checked_typed = checked.saved.and_then(|p| p.typed).expect("kept typed");
        assert_eq!(
            checked_typed.get("/draft/items"),
            Some(&json!([null, "kept-a", "kept-b"]))
        );

        // Neither live nor kept SQLite row became `[damaged]`.
        let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let live_raw: String = conn
            .query_row(
                "SELECT typed FROM typed WHERE surface_id = 'reclass_max_arr'",
                [],
                |r| r.get(0),
            )
            .expect("live raw");
        assert_ne!(live_raw, "[damaged]");
        let kept_raw: String = conn
            .query_row("SELECT typed FROM kept_typed LIMIT 1", [], |r| r.get(0))
            .expect("kept raw");
        assert_ne!(kept_raw, "[damaged]");

        // Update back to drawable `keeper:a2ui/v1` (preserving the 65,536+3-byte reclassified live
        // row) and verify `state_export(include_typed: true)` -> `state_check` -> `surface_restore`
        // round-trips `[null, "a", "b"]` cleanly.
        store
            .surface_upsert(
                Caller::Agent,
                SurfaceUpsertInput {
                    surface_id: "reclass_max_arr".to_owned(),
                    owner_token: token,
                    title: Some("Reclass Max v4".to_owned()),
                    catalog_id: CATALOG_ID.to_owned(),
                    slot: None,
                    send_data_model: None,
                    origin: None,
                    components: v1_components(),
                    state: None,
                },
            )
            .expect("upsert back to v1");

        let exported = store
            .state_export(
                Caller::Person,
                StateExportInput {
                    surface_id: "reclass_max_arr".to_owned(),
                    owner_token: None,
                    tags: None,
                    include_typed: Some(true),
                    include_conversation_id: None,
                },
            )
            .expect("state_export include_typed");
        let checked_export = store
            .state_check(&StateCheckInput {
                text: Some(exported.text.clone()),
                kept_id: None,
            })
            .expect("state_check exported file");
        assert!(checked_export.drawable);
        assert!(checked_export.parts.is_none());
        assert_eq!(
            checked_export
                .saved
                .as_ref()
                .and_then(|s| s.typed.as_ref())
                .and_then(|t| t.get("/draft/items")),
            Some(&json!([null, "a", "b"]))
        );
        let restored = store
            .surface_restore(&SurfaceRestoreInput {
                text: Some(exported.text),
                kept_id: None,
                here: None,
            })
            .expect("surface_restore beside");
        let restored_typed = store
            .typed_get(TypedGetInput {
                surface_id: restored.surface_id,
            })
            .expect("typed_get restored");
        assert_eq!(
            restored_typed.typed.get("/draft/items"),
            Some(&json!([null, "a", "b"]))
        );
    }

    // 3. Alternating worst-case `[0, 1, 0, 1, ...]` at exact 65,536 bytes stripped on every even
    //    index (~114,688 raw bytes, effective <= 65,536) passes `typed_map_stored`, while tampered
    //    > 65,536 plain strings (0 array nulls) and > 131,072 raw bytes are strictly rejected.
    {
        use std::collections::BTreeSet;
        let prefix = r#"{"/draft/items":["#;
        let suffix = "]}";
        let pair_count = (max_bytes - prefix.len() - suffix.len() - 2) / 4;
        let mut arr = Vec::with_capacity(pair_count * 2 + 1);
        for _ in 0..pair_count {
            arr.push(json!(0));
            arr.push(json!(1));
        }
        let mut alt = Map::new();
        alt.insert("/draft/items".to_owned(), Value::Array(arr));
        let cur_len = serde_json::to_string(&alt).expect("json").len();
        assert!(cur_len <= max_bytes);
        validate::typed_map(&alt).expect("initial alternating array fits 65536");

        let secrets: BTreeSet<String> = (0..pair_count)
            .map(|i| format!("/draft/items/{}", i * 2))
            .collect();
        validate::strip_secret_typed(&mut alt, &secrets);
        let stripped_json = serde_json::to_string(&alt).expect("json");
        assert!(stripped_json.len() > max_bytes);
        assert!(stripped_json.len() <= max_bytes * 2);
        validate::typed_map_stored(&alt).expect("stripped alternating array stays readable");
        assert!(crate::store::parse_kept_typed(&stripped_json).is_some());

        // Tampered plain strings > 65,536 bytes (0 array nulls) must still be rejected.
        let mut plain_over = pad_to_max(json!(["plain"]));
        plain_over.insert("/draft/over".to_owned(), json!("x"));
        assert!(validate::typed_map_stored(&plain_over).is_err());
        assert!(
            crate::store::parse_kept_typed(&serde_json::to_string(&plain_over).expect("json"))
                .is_none()
        );

        // Tampered payload > STORED_TYPED_RAW_MAX_BYTES (163,840 bytes, even filled with array
        // nulls) and whitespace-padded payloads exceeding 65,536 effective bytes below the raw cap
        // must both be rejected.
        let huge_nulls: Vec<Value> = std::iter::repeat_n(Value::Null, 32_765).collect();
        let mut raw_over = Map::new();
        raw_over.insert("/draft/items".to_owned(), Value::Array(huge_nulls));
        let raw_over_json = serde_json::to_string(&raw_over).expect("json");
        assert!(
            u64::try_from(raw_over_json.len()).expect("u64") > validate::STORED_TYPED_RAW_MAX_BYTES
        );
        assert!(validate::typed_map_stored(&raw_over).is_err());
        assert!(crate::store::parse_kept_typed(&raw_over_json).is_none());

        let compact_small = serde_json::to_string(&object(json!({"/draft/a": 1}))).expect("json");
        let padded_below_raw = format!("{compact_small}{}", " ".repeat(70_000));
        assert!(
            u64::try_from(padded_below_raw.len()).expect("u64")
                < validate::STORED_TYPED_RAW_MAX_BYTES
        );
        assert!(crate::store::parse_kept_typed(&padded_below_raw).is_none());
    }
}

/// On malformed (non-STRICT) schemas where `kept_typed` has a `NULL`
/// `owner_server` or `owner_person` while the other owner column matches the
/// active account, SQLite `IS NOT` comparisons must still isolate byte counts
/// and protect the row from removal (`kept_remove` single & panel-all) and
/// destructive `surface_restore` (`take`).
#[test]
fn malformed_null_owner_columns_preserve_byte_isolation_and_removal_protection() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let owner = Arc::new(SwitchableOwner::new(alpha.clone()));
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");

    let token = store
        .surface_upsert(Caller::Agent, form_upsert("null_owner_panel"))
        .expect("upsert")
        .owner_token;
    store
        .typed_keep(TypedKeepInput {
            surface_id: "null_owner_panel".to_owned(),
            typed: object(json!({"/draft/name": "alpha-draft"})),
            turn: turn_for(&store, "null_owner_panel"),
        })
        .expect("seed alpha");

    // Dismiss #1: creates kept row #1 with alpha's typed text.
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "null_owner_panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss 1");

    // Redraw same panel and dismiss #2 without alpha typed text: creates kept row #2.
    let mut redraw = form_upsert("null_owner_panel");
    redraw.owner_token = token;
    store.surface_upsert(Caller::Agent, redraw).expect("redraw");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "null_owner_panel".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss 2");

    let before = store.kept_list(&KeptListInput::default()).expect("list");
    assert_eq!(before.kept.len(), 2);
    let shared_kept = before
        .kept
        .iter()
        .find(|row| row.has_typed)
        .expect("kept row with alpha typed")
        .clone();
    let other_only_kept = before
        .kept
        .iter()
        .find(|row| !row.has_typed)
        .expect("kept row without alpha typed")
        .clone();
    let shared_bytes_before = shared_kept.bytes;
    let other_only_bytes_before = other_only_kept.bytes;

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let shared_seq: i64 = conn
        .query_row(
            "SELECT seq FROM kept WHERE kept_id = ?1",
            [&shared_kept.kept_id],
            |r| r.get(0),
        )
        .expect("shared seq");
    let other_only_seq: i64 = conn
        .query_row(
            "SELECT seq FROM kept WHERE kept_id = ?1",
            [&other_only_kept.kept_id],
            |r| r.get(0),
        )
        .expect("other seq");

    // Relax `kept_typed` to a malformed non-STRICT nullable schema and insert
    // rows where one owner column matches `alpha` and the other is `NULL`.
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE kept_typed RENAME TO kept_typed_old;
         CREATE TABLE kept_typed (
             kept_seq INTEGER NOT NULL,
             owner_server TEXT,
             owner_person TEXT,
             typed TEXT NOT NULL,
             bytes INTEGER NOT NULL
         );
         INSERT INTO kept_typed SELECT * FROM kept_typed_old;
         DROP TABLE kept_typed_old;
         PRAGMA foreign_keys = ON;",
    )
    .expect("relax kept_typed");

    let null_owner_payload = json!({"/draft/name": "x".repeat(200)}).to_string();
    let payload_len = i64::try_from(null_owner_payload.len()).expect("len");
    conn.execute(
        "INSERT INTO kept_typed (kept_seq, owner_server, owner_person, typed, bytes) \
         VALUES (?1, ?2, NULL, ?3, ?4)",
        rusqlite::params![shared_seq, alpha.server, null_owner_payload, payload_len],
    )
    .expect("insert shared null-person row");
    conn.execute(
        "UPDATE kept SET bytes = bytes + ?2 WHERE seq = ?1",
        rusqlite::params![shared_seq, payload_len],
    )
    .expect("bump shared kept.bytes");

    conn.execute(
        "INSERT INTO kept_typed (kept_seq, owner_server, owner_person, typed, bytes) \
         VALUES (?1, NULL, ?2, ?3, ?4)",
        rusqlite::params![
            other_only_seq,
            alpha.person,
            null_owner_payload,
            payload_len
        ],
    )
    .expect("insert other null-server row");
    conn.execute(
        "UPDATE kept SET bytes = bytes + ?2 WHERE seq = ?1",
        rusqlite::params![other_only_seq, payload_len],
    )
    .expect("bump other kept.bytes");

    // 1. Byte isolation: `kept_list` must subtract the malformed NULL-owner rows'
    //    bytes so alpha sees exact pre-injection byte counts.
    let listed = store
        .kept_list(&KeptListInput::default())
        .expect("list after");
    let shared_now = listed
        .kept
        .iter()
        .find(|row| row.kept_id == shared_kept.kept_id)
        .expect("shared row");
    let other_now = listed
        .kept
        .iter()
        .find(|row| row.kept_id == other_only_kept.kept_id)
        .expect("other row");
    assert_eq!(shared_now.bytes, shared_bytes_before);
    assert_eq!(other_now.bytes, other_only_bytes_before);
    assert!(!other_now.has_typed);

    // 2. Single-ID removal must refuse both kept states with `TYPED_OWNER_CHANGED`.
    for target_id in [&shared_kept.kept_id, &other_only_kept.kept_id] {
        let err = store
            .kept_remove(&KeptRemoveInput {
                kept_id: Some(target_id.clone()),
                panel_id: None,
                surface_id: None,
            })
            .expect_err("null-owner kept_typed must block single kept_remove");
        assert_eq!(err.code(), Code::Conflict);
        assert_eq!(err.reason(), Some(reason::TYPED_OWNER_CHANGED));
    }

    // 3. Panel-all removal must delete ONLY alpha's own `kept_typed` from the
    //    shared row while keeping BOTH `kept` rows and BOTH NULL-owner rows intact.
    let out = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: Some(shared_kept.panel_id.clone()),
            surface_id: None,
        })
        .expect("panel remove clears alpha own typed from shared row");
    assert_eq!(out.removed, 0);

    // Second panel-all removal has no alpha rows left and must refuse with `TYPED_OWNER_CHANGED`.
    let err2 = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: Some(shared_kept.panel_id),
            surface_id: None,
        })
        .expect_err("only null-owner rows left must refuse");
    assert_eq!(err2.code(), Code::Conflict);
    assert_eq!(err2.reason(), Some(reason::TYPED_OWNER_CHANGED));

    let surviving_kept: i64 = conn
        .query_row("SELECT COUNT(*) FROM kept", [], |r| r.get(0))
        .expect("kept count");
    assert_eq!(surviving_kept, 2);
    let surviving_null_typed: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM kept_typed WHERE owner_server IS NULL OR owner_person IS NULL",
            [],
            |r| r.get(0),
        )
        .expect("null typed count");
    assert_eq!(surviving_null_typed, 2);
}

/// `kept_remove(surface_id)` (`remove_left`) must refuse with `OtherOwnerTyped`
/// when another account (or a malformed `NULL`-owner row) holds live `typed`
/// text on the left surface, and must guard against a concurrent account switch
/// inside the SQLite `BEGIN IMMEDIATE` transaction via `commit_guarded`.
#[test]
fn kept_remove_surface_id_guards_owner_and_blocks_cross_account_or_null_owner_typed() {
    use std::sync::atomic::{AtomicBool, Ordering};

    use keeper_a2ui_api::{Change, PortError, RemoteCallback, StateBackend};

    use crate::LocalSqliteBackend;

    type GuardHook = Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>;

    struct LeftGuardBackend {
        inner: LocalSqliteBackend,
        fail_refused_keep: Arc<AtomicBool>,
        on_guarded: GuardHook,
    }

    impl StateBackend for LeftGuardBackend {
        fn peer_id(&self) -> Result<keeper_a2ui_api::PeerId, PortError> {
            self.inner.peer_id()
        }
        fn load(&self) -> Result<Vec<keeper_a2ui_api::StoredSurface>, PortError> {
            self.inner.load()
        }
        fn surface(
            &self,
            surface_id: &str,
        ) -> Result<Option<keeper_a2ui_api::StoredSurface>, PortError> {
            self.inner.surface(surface_id)
        }
        fn floors(&self) -> Result<keeper_a2ui_api::Floors, PortError> {
            self.inner.floors()
        }
        fn kept(
            &self,
            now_ms: u64,
            owner: &TypedOwner,
        ) -> Result<Vec<keeper_a2ui_api::KeptRow>, PortError> {
            self.inner.kept(now_ms, owner)
        }
        fn kept_whole(
            &self,
            kept_id: &str,
            now_ms: u64,
            owner: &TypedOwner,
        ) -> Result<Option<keeper_a2ui_api::KeptWhole>, PortError> {
            self.inner.kept_whole(kept_id, now_ms, owner)
        }
        fn typed_get(
            &self,
            surface_id: &str,
            owner: &TypedOwner,
        ) -> Result<Option<String>, PortError> {
            self.inner.typed_get(surface_id, owner)
        }
        fn surface_typed_raw(&self, surface_id: &str) -> Result<Vec<Option<String>>, PortError> {
            self.inner.surface_typed_raw(surface_id)
        }
        fn typed_dropped(&self, owner: &TypedOwner) -> Result<u64, PortError> {
            self.inner.typed_dropped(owner)
        }
        fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
            self.inner.remove_kept(kept_id, owner)
        }
        fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
            self.inner.remove_kept_of(panel_id, owner)
        }
        fn wipe(&self, now_ms: u64) -> Result<(), PortError> {
            self.inner.wipe(now_ms)
        }
        fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
            if self.fail_refused_keep.load(Ordering::SeqCst)
                && changes
                    .iter()
                    .any(|c| matches!(c, Change::KeepState(s) if s.why == KeptWhy::Refused))
            {
                return Err(PortError::Storage(
                    "simulated disk full on refused keep".to_owned(),
                ));
            }
            self.inner.commit(changes)
        }
        fn commit_guarded(
            &self,
            changes: &[Change],
            guard: &dyn Fn() -> Result<(), PortError>,
        ) -> Result<(), PortError> {
            if let Some(hook) = self.on_guarded.lock().expect("hook").take() {
                hook();
            }
            self.inner.commit_guarded(changes, guard)
        }
        fn on_remote(&self, callback: RemoteCallback) {
            self.inner.on_remote(callback);
        }
    }

    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let beta = TypedOwner::paired("https://example.test", "beta");
    let owner = Arc::new(SwitchableOwner::new(alpha.clone()));

    // Seed a live surface with alpha's typed text, then corrupt its stored definition so reopening
    // puts it into `inner.left` while its `surface` + `typed` rows remain on disk.
    {
        let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
            .expect("open seed");
        store
            .surface_upsert(Caller::Agent, form_upsert("left_panel"))
            .expect("upsert");
        store
            .typed_keep(TypedKeepInput {
                surface_id: "left_panel".to_owned(),
                typed: object(json!({"/draft/name": "alpha-left-secret"})),
                turn: turn_for(&store, "left_panel"),
            })
            .expect("seed alpha typed");
    }
    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    conn.execute(
        "UPDATE surface SET definition = '{\"catalog_id\":\"unknown:bad/v1\",\"components\":[]}' \
         WHERE surface_id = 'left_panel'",
        [],
    )
    .expect("corrupt definition");

    let on_guarded: GuardHook = Arc::new(Mutex::new(None));
    let fail_refused_keep = Arc::new(AtomicBool::new(true));
    let backend = LeftGuardBackend {
        inner: LocalSqliteBackend::open(dir.path()).expect("sqlite"),
        fail_refused_keep: Arc::clone(&fail_refused_keep),
        on_guarded: Arc::clone(&on_guarded),
    };
    let store = Store::open_with_owner(Box::new(backend), ManualClock::at(T0), owner.provider())
        .expect("reopen with left");
    fail_refused_keep.store(false, Ordering::SeqCst);

    let listed = store.kept_list(&KeptListInput::default()).expect("list");
    assert_eq!(listed.left.len(), 1);
    assert_eq!(listed.left[0].surface_id, "left_panel");

    // 1. Account B cannot delete the left surface while Account A holds live `typed` text on it.
    owner.set(beta.clone());
    let err_b = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: None,
            surface_id: Some("left_panel".to_owned()),
        })
        .expect_err("beta must not delete left surface holding alpha typed");
    assert_eq!(err_b.code(), Code::Conflict);
    assert_eq!(err_b.reason(), Some(reason::TYPED_OWNER_CHANGED));

    let typed_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM typed WHERE surface_id = 'left_panel'",
            [],
            |r| r.get(0),
        )
        .expect("typed count");
    assert_eq!(typed_count, 1);

    // 2. Concurrent account switch inside `BEGIN IMMEDIATE` rolls back `remove_left` cleanly.
    owner.set(alpha.clone());
    {
        let owner_clone = Arc::clone(&owner);
        let beta_clone = beta.clone();
        *on_guarded.lock().expect("hook") = Some(Box::new(move || owner_clone.set(beta_clone)));
    }
    let err_race = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: None,
            surface_id: Some("left_panel".to_owned()),
        })
        .expect_err("concurrent switch must roll back remove_left");
    assert_eq!(err_race.code(), Code::Conflict);
    assert_eq!(err_race.reason(), Some(reason::TYPED_OWNER_CHANGED));
    assert_eq!(
        store
            .kept_list(&KeptListInput::default())
            .expect("list")
            .left
            .len(),
        1
    );
    let typed_after_race: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM typed WHERE surface_id = 'left_panel'",
            [],
            |r| r.get(0),
        )
        .expect("typed after race");
    assert_eq!(typed_after_race, 1);

    // 3. A malformed `NULL`-owner row in `typed` also blocks removal even by Account A.
    owner.set(alpha.clone());
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE typed RENAME TO typed_old;
         CREATE TABLE typed (
             surface_id TEXT NOT NULL,
             owner_server TEXT,
             owner_person TEXT,
             typed TEXT NOT NULL,
             bytes INTEGER NOT NULL,
             updated_at_ms INTEGER NOT NULL
         );
         INSERT INTO typed SELECT * FROM typed_old;
         DROP TABLE typed_old;
         PRAGMA foreign_keys = ON;",
    )
    .expect("relax typed");
    conn.execute(
        "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, updated_at_ms) \
         VALUES ('left_panel', ?1, NULL, '{\"/draft/name\":\"orphan\"}', 25, ?2)",
        rusqlite::params![alpha.server, i64::try_from(T0).expect("i64")],
    )
    .expect("insert null-owner typed");
    let err_null = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: None,
            surface_id: Some("left_panel".to_owned()),
        })
        .expect_err("null-owner typed row must block remove_left");
    assert_eq!(err_null.code(), Code::Conflict);
    assert_eq!(err_null.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // 4. Removing the malformed row allows Account A to cleanly remove its own left surface.
    conn.execute("DELETE FROM typed WHERE owner_person IS NULL", [])
        .expect("cleanup null row");
    let out = store
        .kept_remove(&KeptRemoveInput {
            kept_id: None,
            panel_id: None,
            surface_id: Some("left_panel".to_owned()),
        })
        .expect("alpha removes own left surface");
    assert_eq!(out.removed, 1);
    assert!(store
        .kept_list(&KeptListInput::default())
        .expect("list")
        .left
        .is_empty());
}

/// On malformed (non-STRICT) schemas where a `kept_typed` row has a `NULL`
/// `owner_server` or `owner_person`, `trim()` must classify that kept row as
/// corrupt (`rank = -1`, `has_typed = false`) and evict it FIRST before any
/// readable intact draft.
#[test]
fn malformed_null_owner_kept_typed_row_is_evicted_before_readable_draft_during_trim() {
    let dir = tempfile::tempdir().expect("tmp");
    let alpha = TypedOwner::paired("https://example.test", "alpha");
    let owner = Arc::new(SwitchableOwner::new(alpha.clone()));
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open");

    let max_states = usize::try_from(LIMITS.kept_max_states).expect("usize");
    let token = store
        .surface_upsert(Caller::Agent, form_upsert("trim_null_owner"))
        .expect("upsert")
        .owner_token;

    // Create `max_states - 1` readable kept states with valid alpha drafts, plus 1 newest kept
    // state whose `kept_typed` row will be given a malformed `NULL` owner column.
    for i in 0..max_states {
        if i > 0 {
            let mut redraw = form_upsert("trim_null_owner");
            redraw.owner_token = token.clone();
            store.surface_upsert(Caller::Agent, redraw).expect("redraw");
        }
        store
            .typed_keep(TypedKeepInput {
                surface_id: "trim_null_owner".to_owned(),
                typed: object(json!({"/draft/name": format!("draft-{i}")})),
                turn: turn_for(&store, "trim_null_owner"),
            })
            .expect("seed draft");
        store
            .surface_delete(
                Caller::Person,
                SurfaceInput {
                    surface_id: "trim_null_owner".to_owned(),
                    owner_token: None,
                },
            )
            .expect("dismiss");
    }

    let before = store.kept_list(&KeptListInput::default()).expect("list");
    assert_eq!(before.kept.len(), max_states);
    let newest_kept_id = before.kept[0].kept_id.clone();

    let conn = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    let newest_seq: i64 = conn
        .query_row(
            "SELECT seq FROM kept WHERE kept_id = ?1",
            [&newest_kept_id],
            |r| r.get(0),
        )
        .expect("newest seq");

    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         ALTER TABLE kept_typed RENAME TO kept_typed_old;
         CREATE TABLE kept_typed (
             kept_seq INTEGER NOT NULL,
             owner_server TEXT,
             owner_person TEXT,
             typed TEXT NOT NULL,
             bytes INTEGER NOT NULL
         );
         INSERT INTO kept_typed SELECT * FROM kept_typed_old;
         DROP TABLE kept_typed_old;
         PRAGMA foreign_keys = ON;",
    )
    .expect("relax kept_typed");
    conn.execute(
        "UPDATE kept_typed SET owner_person = NULL WHERE kept_seq = ?1",
        [newest_seq],
    )
    .expect("nullify owner_person on newest kept row");

    // Add one more readable kept state to trigger `trim()` over `a2uiKeptMaxStates`.
    let mut final_redraw = form_upsert("trim_null_owner");
    final_redraw.owner_token = token;
    store
        .surface_upsert(Caller::Agent, final_redraw)
        .expect("final redraw");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "trim_null_owner".to_owned(),
            typed: object(json!({"/draft/name": "draft-final"})),
            turn: turn_for(&store, "trim_null_owner"),
        })
        .expect("seed final draft");
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "trim_null_owner".to_owned(),
                owner_token: None,
            },
        )
        .expect("final dismiss");

    // The malformed NULL-owner row (even though it was newer!) must be evicted FIRST, keeping all
    // `max_states` readable alpha drafts intact.
    let after = store
        .kept_list(&KeptListInput::default())
        .expect("list after");
    assert_eq!(after.kept.len(), max_states);
    assert!(
        after.kept.iter().all(|row| row.kept_id != newest_kept_id),
        "malformed NULL-owner kept row must be evicted before any readable draft"
    );
    assert!(
        after.kept.iter().all(|row| row.has_typed),
        "all surviving kept states must be readable drafts"
    );
    assert_eq!(after.typed_dropped, 0);
}

/// Round 8b blockers:
/// 1. Dense 32,759-element / 21,846-slot secret reclassification across live `typed` and
///    historical `kept_typed` (reaching 131,074 raw bytes with 65,536 effective bytes) preserves
///    every public value under the exact mathematical cap (`STORED_TYPED_RAW_MAX_BYTES = 163,840`)
///    and round-trips through `typed_get`, `state_export`, `state_check`, `surface_restore`, and
///    reopen without ever turning valid rows into `[damaged]`.
/// 2. `parse_kept_typed` enforces BOTH the physical raw cap (`163,840`) and physical effective
///    size (`<= 65,536`), rejecting whitespace-padded SQLite `typed` / `kept_typed` columns in
///    live `typed_get`, `state_check`, `surface_restore`, and evicting them first during `trim()`.
#[test]
fn round8_dense_reclassification_and_physical_stored_limits() {
    let max_bytes = usize::try_from(LIMITS.typed_max_bytes).expect("usize");

    // 1. Dense 32,759-element / 21,846-slot reclassification across live & kept.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        let db = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let id = "dense_panel";
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(id))
            .expect("upsert")
            .owner_token;

        let positions: Vec<usize> = (0..32_759).filter(|v| v % 4 != 3).take(21_846).collect();
        let mut arr = vec![json!(1); 32_759];
        for &i in &positions {
            arr[i] = json!(0);
        }
        let mut expected = object(json!({"/draft/items": arr}));
        assert_eq!(serde_json::to_vec(&expected).expect("len").len(), max_bytes);

        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                turn: turn_for(&store, id),
                typed: expected.clone(),
            })
            .expect("keep");

        // Trigger a kept backup holding the exact 65,536-byte array too.
        let mut backup_upsert = form_upsert(id);
        backup_upsert.owner_token = token.clone();
        backup_upsert.title = Some("backup".to_owned());
        backup_upsert.state = None;
        store
            .surface_upsert(Caller::Agent, backup_upsert)
            .expect("backup");
        let kept_id = store
            .kept_list(&KeptListInput::default())
            .expect("kept list")
            .kept[0]
            .kept_id
            .clone();

        let epoch: i64 = db
            .query_row(
                "SELECT epoch FROM surface WHERE surface_id = ?1",
                [id],
                |r| r.get(0),
            )
            .expect("epoch");
        let epoch = u64::try_from(epoch).expect("u64");
        for (rev, chunk) in (3_u64..).zip(
            positions[..positions.len() - 1]
                .chunks(2_000)
                .chain(std::iter::once(&positions[positions.len() - 1..])),
        ) {
            let paths: Vec<Value> = chunk
                .iter()
                .map(|i| json!({"@path": format!("/draft/items/{i}")}))
                .collect();
            let def = json!({
                "catalog_id": "keeper:a2ui/v2",
                "components": [{"component": "TextField", "id": "root", "secret": true, "value": paths}],
            })
            .to_string();
            assert_eq!(
                store.arrive(Arrival {
                    surface_id: id.to_owned(),
                    remote: Remote::Surface {
                        epoch,
                        definition_rev: rev,
                        title: Some("reclassified".to_owned()),
                        definition: Some(def),
                    },
                }),
                Receipt::Applied
            );
            for &i in chunk {
                expected["/draft/items"][i] = Value::Null;
            }
        }

        let wanted = serde_json::to_string(&expected).expect("wanted");
        assert_eq!(wanted.len(), 131_074);
        assert_eq!(
            validate::effective_typed_bytes(u64::try_from(wanted.len()).expect("u64"), &expected),
            LIMITS.typed_max_bytes
        );

        let live_raw: String = db
            .query_row("SELECT typed FROM typed WHERE surface_id = ?1", [id], |r| {
                r.get(0)
            })
            .expect("live raw");
        let kept_raw: String = db
            .query_row("SELECT typed FROM kept_typed LIMIT 1", [], |r| r.get(0))
            .expect("kept raw");
        assert_eq!(live_raw, wanted);
        assert_eq!(kept_raw, wanted);

        let live_read = store
            .typed_get(TypedGetInput {
                surface_id: id.to_owned(),
            })
            .expect("live read");
        assert_eq!(live_read.typed, expected);

        // Return to drawable v1 definition so export/check/restore can validate and draw it.
        let mut drawable = form_upsert(id);
        drawable.owner_token = token;
        drawable.state = None;
        store
            .surface_upsert(Caller::Agent, drawable)
            .expect("drawable");

        let exported = store
            .state_export(
                Caller::Person,
                StateExportInput {
                    surface_id: id.to_owned(),
                    owner_token: None,
                    tags: None,
                    include_typed: Some(true),
                    include_conversation_id: None,
                },
            )
            .expect("export")
            .text;

        for (file, kid) in [(None, Some(kept_id)), (Some(exported), None)] {
            let checked = store
                .state_check(&StateCheckInput {
                    text: file.clone(),
                    kept_id: kid.clone(),
                })
                .expect("check");
            assert!(checked.drawable && checked.parts.is_none());
            assert_eq!(
                checked.saved.expect("saved").typed.as_ref(),
                Some(&expected)
            );
            let restored = store
                .surface_restore(&SurfaceRestoreInput {
                    text: file,
                    kept_id: kid,
                    here: None,
                })
                .expect("restore");
            let restored_typed = store
                .typed_get(TypedGetInput {
                    surface_id: restored.surface_id,
                })
                .expect("restored typed");
            assert_eq!(restored_typed.typed, expected);
        }

        drop(store);
        let reopened = Store::open_local(dir.path(), ManualClock::at(T0)).expect("reopen");
        assert_eq!(
            reopened
                .typed_get(TypedGetInput {
                    surface_id: id.to_owned(),
                })
                .expect("reopened typed")
                .typed,
            expected
        );
    }

    // 2. Physical raw & effective size enforcement on whitespace-padded live and kept rows.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        let db = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let id = "padded_panel";
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(id))
            .expect("create")
            .owner_token;

        // Live whitespace-padded column (131,073 bytes, 0 nulls) must fail typed_get.
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                turn: turn_for(&store, id),
                typed: object(json!({"/draft/a": 1})),
            })
            .expect("write");
        let good: String = db
            .query_row("SELECT typed FROM typed WHERE surface_id = ?1", [id], |r| {
                r.get(0)
            })
            .expect("good");
        let padded_live = format!("{good}{}", " ".repeat(131_073 - good.len()));
        db.execute(
            "UPDATE typed SET typed = ?1, bytes = 131073 WHERE surface_id = ?2",
            rusqlite::params![padded_live, id],
        )
        .expect("pad live");
        let err = store
            .typed_get(TypedGetInput {
                surface_id: id.to_owned(),
            })
            .expect_err("whitespace-padded live typed must fail");
        assert_eq!(err.reason(), Some(reason::SAVED_DAMAGED));
        db.execute(
            "UPDATE typed SET typed = ?1, bytes = ?2 WHERE surface_id = ?3",
            rusqlite::params![good, i64::try_from(good.len()).expect("i64"), id],
        )
        .expect("restore valid live row");

        // 1-null 65,539-byte map padded by even 1 space (65,540 bytes -> effective 65,537) fails.
        let mut one_null = object(json!({"/draft/items": [null, "a", "b"]}));
        let cur = serde_json::to_vec(&one_null).expect("len").len();
        let diff = 65_539 - cur;
        let k = diff.div_ceil(7_000);
        let mut chars = diff;
        for i in 0..k {
            let key = format!("/draft/p{i}");
            chars -= key.len() + 6;
            one_null.insert(key, json!(""));
        }
        for i in 0..k {
            let count = chars.div_ceil(k - i);
            one_null.insert(format!("/draft/p{i}"), json!("p".repeat(count)));
            chars -= count;
        }
        let compact_one_null = serde_json::to_string(&one_null).expect("compact");
        assert_eq!(compact_one_null.len(), 65_539);
        assert!(crate::store::parse_kept_typed(&compact_one_null).is_some());
        assert!(crate::store::parse_kept_typed(&format!("{compact_one_null} ")).is_none());

        // Oversized whitespace-padded kept_typed row is rejected by state_check and evicted first
        // by trim() without displacing older valid drafts.
        let max_states = usize::try_from(LIMITS.kept_max_states).expect("usize");
        let add_kept = |i: usize| {
            store
                .typed_keep(TypedKeepInput {
                    surface_id: id.to_owned(),
                    turn: turn_for(&store, id),
                    typed: object(json!({"/draft/name": format!("entry-{i}")})),
                })
                .expect("write");
            let mut u = form_upsert(id);
            u.owner_token = token.clone();
            u.title = Some(format!("title-{i}"));
            store.surface_upsert(Caller::Person, u).expect("backup");
        };
        for i in 0..max_states {
            add_kept(i);
        }
        let padded_kept = format!(
            "{compact_one_null}{}",
            " ".repeat(131_073 - compact_one_null.len())
        );
        assert_eq!(padded_kept.len(), 131_073);
        let newest_seq: i64 = db
            .query_row("SELECT max(seq) FROM kept", [], |r| r.get(0))
            .expect("max seq");
        let oldest_seq: i64 = db
            .query_row("SELECT min(seq) FROM kept", [], |r| r.get(0))
            .expect("min seq");
        db.execute(
            "UPDATE kept_typed SET typed = ?1, bytes = 131073 WHERE kept_seq = ?2",
            rusqlite::params![padded_kept, newest_seq],
        )
        .expect("tamper kept");
        let tampered_id: String = db
            .query_row(
                "SELECT kept_id FROM kept WHERE seq = ?1",
                [newest_seq],
                |r| r.get(0),
            )
            .expect("kept_id");
        let report = store
            .state_check(&StateCheckInput {
                text: None,
                kept_id: Some(tampered_id),
            })
            .expect("check");
        assert!(!report.drawable);

        add_kept(max_states);
        let oldest_left: i64 = db
            .query_row(
                "SELECT count(*) FROM kept WHERE seq = ?1",
                [oldest_seq],
                |r| r.get(0),
            )
            .expect("oldest");
        let tampered_left: i64 = db
            .query_row(
                "SELECT count(*) FROM kept WHERE seq = ?1",
                [newest_seq],
                |r| r.get(0),
            )
            .expect("tampered");
        assert_eq!((oldest_left, tampered_left), (1, 0));
    }
}

/// Round 9b-2: enforce exact physical `"typed"` JSON span limits on saved-file
/// import (`state_check` & `surface_restore`) matching SQLite's
/// `parse_kept_typed`, and automatically fall back to compact serialization in
/// `state_export` whenever pretty-printing `"typed"` would cross either physical
/// limit (`STORED_TYPED_RAW_MAX_BYTES = 163,840` or
/// `effective_typed_bytes <= 65,536`).
#[test]
fn round9_saved_file_physical_typed_span_and_compact_export_fallback() {
    let max_bytes = usize::try_from(LIMITS.typed_max_bytes).expect("usize");

    // 1. Dense exports with 21,846 nulls (131,074-byte compact `typed`) and
    //    28,000 nulls (149,536-byte compact `typed`) automatically fall back to
    //    compact serialization, pass `state_check` + `surface_restore`, and
    //    reject inserting even a single space into the compact `"typed"` map.
    for null_count in [21_846_usize, 28_000_usize] {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        let db = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
        let id = "dense_export";
        let token = store
            .surface_upsert(Caller::Agent, form_upsert(id))
            .expect("upsert")
            .owner_token;

        // 32,759 single-digit elements occupy exactly 65,536 bytes in compact JSON.
        let positions: Vec<usize> = (0..32_759)
            .filter(|v| {
                if null_count == 21_846 {
                    v % 4 != 3
                } else {
                    *v < 28_000
                }
            })
            .take(null_count)
            .collect();
        assert_eq!(positions.len(), null_count);
        let mut arr = vec![json!(1); 32_759];
        for &i in &positions {
            arr[i] = json!(0);
        }
        let mut expected = object(json!({"/draft/items": arr}));
        assert_eq!(serde_json::to_vec(&expected).expect("len").len(), max_bytes);

        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                turn: turn_for(&store, id),
                typed: expected.clone(),
            })
            .expect("keep");

        let epoch: i64 = db
            .query_row(
                "SELECT epoch FROM surface WHERE surface_id = ?1",
                [id],
                |r| r.get(0),
            )
            .expect("epoch");
        let epoch = u64::try_from(epoch).expect("u64");
        for (rev, chunk) in (2_u64..).zip(positions.chunks(2_000)) {
            let paths: Vec<Value> = chunk
                .iter()
                .map(|i| json!({"@path": format!("/draft/items/{i}")}))
                .collect();
            let def = json!({
                "catalog_id": "keeper:a2ui/v2",
                "components": [{"component": "TextField", "id": "root", "secret": true, "value": paths}],
            })
            .to_string();
            assert_eq!(
                store.arrive(Arrival {
                    surface_id: id.to_owned(),
                    remote: Remote::Surface {
                        epoch,
                        definition_rev: rev,
                        title: Some("reclassified".to_owned()),
                        definition: Some(def),
                    },
                }),
                Receipt::Applied
            );
            for &i in chunk {
                expected["/draft/items"][i] = Value::Null;
            }
        }

        let mut drawable = form_upsert(id);
        drawable.owner_token = token;
        drawable.state = None;
        store
            .surface_upsert(Caller::Agent, drawable)
            .expect("drawable");

        let exported = store
            .state_export(
                Caller::Person,
                StateExportInput {
                    surface_id: id.to_owned(),
                    owner_token: None,
                    tags: None,
                    include_typed: Some(true),
                    include_conversation_id: None,
                },
            )
            .expect("export")
            .text;

        // Compact fallback: single JSON line plus trailing newline, well below
        // pretty-printed ~378 KB.
        assert_eq!(
            exported.lines().count(),
            1,
            "dense export with {null_count} nulls must fall back to compact JSON"
        );
        let expected_typed_len = max_bytes + 3 * null_count;
        assert_eq!(
            serde_json::to_string(&expected).expect("compact").len(),
            expected_typed_len
        );
        assert!(
            exported.len() < 160_000,
            "compact file len={}",
            exported.len()
        );

        let checked = store
            .state_check(&StateCheckInput {
                text: Some(exported.clone()),
                kept_id: None,
            })
            .expect("check");
        assert!(
            checked.drawable && checked.parts.is_none(),
            "null_count={null_count} reason={:?}",
            checked.reason
        );
        assert_eq!(
            checked.saved.expect("saved").typed.as_ref(),
            Some(&expected)
        );
        let restored = store
            .surface_restore(&SurfaceRestoreInput {
                text: Some(exported.clone()),
                kept_id: None,
                here: None,
            })
            .expect("restore");
        assert_eq!(
            store
                .typed_get(TypedGetInput {
                    surface_id: restored.surface_id,
                })
                .expect("restored typed")
                .typed,
            expected
        );

        // Inserting a single space inside the compact `"typed"` object pushes
        // effective bytes from 65,536 to 65,537 (e.g. 131,075 for 21,846 nulls)
        // and MUST be refused by both `state_check` and `surface_restore`.
        let spaced = exported.replacen("\"typed\":{", "\"typed\":{ ", 1);
        assert_eq!(spaced.len(), exported.len() + 1);
        let bad_check = store
            .state_check(&StateCheckInput {
                text: Some(spaced.clone()),
                kept_id: None,
            })
            .expect("check spaced");
        assert!(!bad_check.drawable);
        assert_eq!(bad_check.reason.as_deref(), Some(reason::SAVED_DAMAGED));
        let bad_restore = store
            .surface_restore(&SurfaceRestoreInput {
                text: Some(spaced),
                kept_id: None,
                here: None,
            })
            .expect_err("1-space-padded dense typed file must fail restore");
        assert_eq!(bad_restore.reason(), Some(reason::SAVED_DAMAGED));
    }

    // 2. Whitespace-padded files at 65,540 / 131,073 / 163,840 / 163,841 bytes,
    //    Unicode-escaped `"typed"` keys, duplicate top-level `"typed"` members,
    //    32,761-null boundary + 1-space rejection, small pretty-print export,
    //    and newer-format preservation.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = Store::open_local(dir.path(), ManualClock::at(T0)).expect("open");
        let id = "span_checks";
        store
            .surface_upsert(Caller::Agent, form_upsert(id))
            .expect("create");
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.to_owned(),
                turn: turn_for(&store, id),
                typed: object(json!({"/draft/text": "café 🛶"})),
            })
            .expect("keep small");

        // Small typed export stays pretty-printed (multi-line).
        let small_export = store
            .state_export(
                Caller::Person,
                StateExportInput {
                    surface_id: id.to_owned(),
                    owner_token: None,
                    tags: None,
                    include_typed: Some(true),
                    include_conversation_id: None,
                },
            )
            .expect("small export")
            .text;
        assert!(small_export.lines().count() > 5);
        assert!(
            store
                .state_check(&StateCheckInput {
                    text: Some(small_export.clone()),
                    kept_id: None,
                })
                .expect("small check")
                .drawable
        );

        let mut base_file: Value = serde_json::from_str(&small_export).expect("parse");
        base_file["typed"] = json!("__TYPED_PLACEHOLDER__");
        let template = base_file.to_string();

        let small = object(json!({"/draft/text": "café 🛶"}));
        let compact_small = serde_json::to_string(&small).expect("compact");
        for padded_len in [65_540_usize, 131_073, 163_840, 163_841] {
            let spaced = compact_small.replacen(
                '{',
                &format!("{{{}", " ".repeat(padded_len - compact_small.len())),
                1,
            );
            assert_eq!(spaced.len(), padded_len);
            assert!(crate::store::parse_kept_typed(&spaced).is_none());
            let text = template.replace("\"__TYPED_PLACEHOLDER__\"", &spaced);
            let checked = store
                .state_check(&StateCheckInput {
                    text: Some(text.clone()),
                    kept_id: None,
                })
                .expect("check padded");
            assert!(
                !checked.drawable,
                "padded file at {padded_len} bytes must not be drawable"
            );
            assert_eq!(checked.reason.as_deref(), Some(reason::SAVED_DAMAGED));
            let err = store
                .surface_restore(&SurfaceRestoreInput {
                    text: Some(text),
                    kept_id: None,
                    here: None,
                })
                .expect_err("padded file restore must fail");
            assert_eq!(err.reason(), Some(reason::SAVED_DAMAGED));
        }

        // Unicode-escaped key `"\u0074yped"` cannot bypass physical span check.
        let spaced_65540 = compact_small.replacen(
            '{',
            &format!("{{{}", " ".repeat(65_540 - compact_small.len())),
            1,
        );
        let escaped_key_file = template.replace(
            "\"typed\":\"__TYPED_PLACEHOLDER__\"",
            &format!("\"\\u0074yped\":{spaced_65540}"),
        );
        let esc_checked = store
            .state_check(&StateCheckInput {
                text: Some(escaped_key_file),
                kept_id: None,
            })
            .expect("check escaped");
        assert!(!esc_checked.drawable);
        assert_eq!(esc_checked.reason.as_deref(), Some(reason::SAVED_DAMAGED));

        // Duplicate top-level `"typed"` members (plain or escaped) are refused.
        for dup_pair in [
            format!("\"typed\":{compact_small},\"typed\":{compact_small}"),
            format!("\"typed\":{compact_small},\"\\u0074yped\":{compact_small}"),
        ] {
            let dup_file = template.replace("\"typed\":\"__TYPED_PLACEHOLDER__\"", &dup_pair);
            let dup_checked = store
                .state_check(&StateCheckInput {
                    text: Some(dup_file),
                    kept_id: None,
                })
                .expect("check dup");
            assert!(!dup_checked.drawable);
            assert_eq!(dup_checked.reason.as_deref(), Some(reason::SAVED_DAMAGED));
        }

        // Max valid nulls: 32,761 nulls -> 163,819 bytes (effective 65,536) passes;
        // +1 space inside `"typed"` (163,820 bytes, effective 65,537) fails.
        let max_nulls = object(json!({"/draft/a": vec![Value::Null; 32_761]}));
        let raw_max = serde_json::to_string(&max_nulls).expect("max nulls");
        assert_eq!(raw_max.len(), 163_819);
        assert_eq!(
            validate::effective_typed_bytes(u64::try_from(raw_max.len()).expect("u64"), &max_nulls),
            LIMITS.typed_max_bytes
        );
        let valid_max_file = template.replace("\"__TYPED_PLACEHOLDER__\"", &raw_max);
        let ok_max = store
            .state_check(&StateCheckInput {
                text: Some(valid_max_file.clone()),
                kept_id: None,
            })
            .expect("check max");
        assert!(ok_max.drawable);
        let restored_max = store
            .surface_restore(&SurfaceRestoreInput {
                text: Some(valid_max_file),
                kept_id: None,
                here: None,
            })
            .expect("restore max");
        assert_eq!(
            store
                .typed_get(TypedGetInput {
                    surface_id: restored_max.surface_id,
                })
                .expect("read max")
                .typed,
            max_nulls
        );
        let spaced_max = raw_max.replacen('{', "{ ", 1);
        let bad_max_file = template.replace("\"__TYPED_PLACEHOLDER__\"", &spaced_max);
        let bad_max = store
            .state_check(&StateCheckInput {
                text: Some(bad_max_file),
                kept_id: None,
            })
            .expect("check bad max");
        assert!(!bad_max.drawable);
        assert_eq!(bad_max.reason.as_deref(), Some(reason::SAVED_DAMAGED));

        // Newer-format file with `"typed"` still reports `SAVED_NEWER`.
        let mut newer_file: Value = serde_json::from_str(&small_export).expect("parse");
        newer_file["format"] = json!(99);
        let newer_checked = store
            .state_check(&StateCheckInput {
                text: Some(newer_file.to_string()),
                kept_id: None,
            })
            .expect("check newer");
        assert!(!newer_checked.drawable);
        assert_eq!(newer_checked.reason.as_deref(), Some(reason::SAVED_NEWER));
    }
}

/// Typed before this device knows who is signed in (the secret store does not
/// answer yet): nothing is kept or given out, a click goes through, and what was
/// typed is the first known person's under the same turn. Once somebody was
/// known, not knowing any more refuses, and the next person sees none of it.
#[test]
fn typed_text_waits_until_it_is_known_whose_it_is() {
    const TYPED: &str = "zirkon-unknown-owner";
    let dir = tempfile::tempdir().expect("dir");
    let owner = SwitchableOwner::new(TypedOwner::unknown());
    let store = Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
        .expect("open store");
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("upsert");
    let get = || {
        store.typed_get(TypedGetInput {
            surface_id: "booking".to_owned(),
        })
    };
    let keep = |turn: u64| {
        store.typed_keep(TypedKeepInput {
            surface_id: "booking".to_owned(),
            typed: object(json!({"/draft/name": TYPED})),
            turn,
        })
    };
    let export = || {
        store.state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "booking".to_owned(),
                owner_token: None,
                tags: None,
                include_typed: Some(true),
                include_conversation_id: None,
            },
        )
    };
    let unknown = |error: crate::A2uiError| {
        assert_eq!(error.code(), Code::Unavailable, "{error}");
        assert_eq!(error.reason(), Some(reason::TYPED_OWNER_UNKNOWN));
    };

    let first = get().expect("an empty form, and a turn");
    assert!(first.typed.is_empty());
    unknown(keep(first.turn).expect_err("a row has to be somebody's"));
    unknown(export().expect_err("nor is it left out of a file without a word"));
    assert!(!raw_disk_contains(dir.path(), TYPED));
    store
        .action_emit(ActionEmitInput {
            surface_id: "booking".to_owned(),
            action_id: "01J00000000000000000000001".to_owned(),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: object(json!({"name": "Ada"})),
            turn: Some(first.turn),
        })
        .expect("a click needs no owner of what is typed");

    // Ana had typed on this panel before: the empty form read above is not what is there,
    // and keeping goes over the whole of it.
    let ana = TypedOwner::paired("https://hq.example", "ana");
    let earlier = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("open");
    earlier
        .execute(
            "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, updated_at_ms)
             VALUES ('booking', ?1, ?2, ?3, 22, 1)",
            (&ana.server, &ana.person, r#"{"/draft/note":"window seat"}"#),
        )
        .expect("ana's earlier text");
    drop(earlier);
    owner.set(ana.clone());
    unknown(keep(first.turn).expect_err("they have not read what is there"));
    let read = get().expect("read");
    assert_eq!(read.typed, object(json!({"/draft/note": "window seat"})));
    assert_eq!(read.turn, first.turn, "the turn stayed good for them");
    keep(first.turn).expect("read since");
    // The window had shown an empty form, and gave back less than there was. What it did not
    // hold is a kept state of the panel now, with what it was typed on; a second save adds none.
    keep(first.turn).expect("again");
    let kept = store.kept_list(&KeptListInput::default()).expect("kept");
    assert_eq!(kept.kept.len(), 1);
    assert_eq!(kept.kept[0].why, KeptWhy::ReplacedByPerson);
    let former = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept.kept[0].kept_id.clone()),
        })
        .expect("check");
    assert_eq!(
        former.saved.expect("readable").typed,
        Some(object(json!({"/draft/note": "window seat"})))
    );
    assert!(raw_disk_contains(dir.path(), TYPED));
    let with_typed = export().expect("export").text;

    owner.set(TypedOwner::unknown());
    unknown(get().expect_err("it may be another person by now"));
    unknown(keep(first.turn).expect_err("nor is anything kept"));
    let restore = |text: &str| {
        store.surface_restore(&SurfaceRestoreInput {
            text: Some(text.to_owned()),
            kept_id: None,
            here: None,
        })
    };
    unknown(restore(&with_typed).expect_err("its typed text would be nobody's"));

    owner.set(TypedOwner::paired("https://hq.example", "bo"));
    let bo = get().expect("read");
    assert!(bo.typed.is_empty());
    assert_ne!(bo.turn, first.turn);
    owner.set(TypedOwner::local_unpaired());
    assert!(get().expect("read").typed.is_empty(), "nor does nobody");
    owner.set(ana);
    assert_eq!(
        get().expect("read").typed,
        object(json!({"/draft/name": TYPED}))
    );
}

/// As above, where the first thing kept with a turn from before is that nothing is
/// typed any more (the form was sent), and where the window did hold all of it.
#[test]
fn what_the_first_known_person_had_outlives_the_first_save_of_an_early_turn() {
    for (sent, typed) in [
        (true, json!({})),
        (
            false,
            json!({"/draft/note": "window seat", "/draft/name": "Ada"}),
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let ana = TypedOwner::paired("https://hq.example", "ana");
        let owner = SwitchableOwner::new(ana.clone());
        let open = || {
            Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
                .expect("open store")
        };
        let get = |store: &Store| {
            store
                .typed_get(TypedGetInput {
                    surface_id: "booking".to_owned(),
                })
                .expect("typed_get")
        };
        let keep = |store: &Store, turn: u64, typed: Value| {
            store.typed_keep(TypedKeepInput {
                surface_id: "booking".to_owned(),
                typed: object(typed),
                turn,
            })
        };
        let store = open();
        store
            .surface_upsert(Caller::Agent, form_upsert("booking"))
            .expect("upsert");
        let turn = turn_for(&store, "booking");
        keep(&store, turn, json!({"/draft/note": "window seat"})).expect("ana types");
        drop(store);

        // keeper starts again, and the secret store does not answer yet.
        owner.set(TypedOwner::unknown());
        let store = open();
        let early = get(&store);
        assert!(early.typed.is_empty());
        owner.set(ana);
        assert_eq!(get(&store).turn, early.turn);
        keep(&store, early.turn, typed).expect("kept");
        let kept = store.kept_list(&KeptListInput::default()).expect("kept");
        assert_eq!(kept.kept.len(), usize::from(sent), "sent: {sent}");
        assert!(kept.kept.iter().all(|row| row.has_typed));
    }
}

/// A row of theirs that cannot be read does not keep the first known person from
/// saving: it goes to the kept states as it is, which say that it is damaged.
#[test]
fn a_damaged_row_does_not_keep_an_early_turn_from_saving() {
    let dir = tempfile::tempdir().expect("dir");
    let ana = TypedOwner::paired("https://hq.example", "ana");
    let owner = SwitchableOwner::new(ana.clone());
    let open = || {
        Store::open_local_with_owner(dir.path(), ManualClock::at(T0), owner.provider())
            .expect("open store")
    };
    let keep = |store: &Store, turn: u64| {
        store.typed_keep(TypedKeepInput {
            surface_id: "booking".to_owned(),
            typed: object(json!({"/draft/name": "Ada"})),
            turn,
        })
    };
    let store = open();
    store
        .surface_upsert(Caller::Agent, form_upsert("booking"))
        .expect("upsert");
    keep(&store, turn_for(&store, "booking")).expect("ana types");
    drop(store);
    let db = Connection::open(dir.path().join("a2ui/a2ui.db")).expect("db");
    db.execute("UPDATE typed SET typed = '{broken'", [])
        .expect("damage");
    drop(db);

    owner.set(TypedOwner::unknown());
    let store = open();
    let early = turn_for(&store, "booking");
    owner.set(ana);
    let read = || {
        store.typed_get(TypedGetInput {
            surface_id: "booking".to_owned(),
        })
    };
    assert_eq!(
        read().expect_err("damaged").reason(),
        Some(reason::SAVED_DAMAGED)
    );
    keep(&store, early).expect("saved over the damaged row");
    assert_eq!(
        read().expect("whole again").typed,
        object(json!({"/draft/name": "Ada"}))
    );
    let kept = store.kept_list(&KeptListInput::default()).expect("kept");
    assert_eq!(kept.kept.len(), 1);
}
