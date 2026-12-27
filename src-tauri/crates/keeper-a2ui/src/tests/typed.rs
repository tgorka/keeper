//! Story 1.4 ("Typed text comes back with its panel", D-125, AD-18) against a
//! real `a2ui.db` and real `SyncularBackend` replicas.

use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_a2ui_api::op::{
    KeptListInput, KeptRemoveInput, StateCheckInput, StateExportInput, SurfaceInput,
    SurfaceRestoreInput, SurfaceUpsertInput, TypedGetInput, TypedKeepInput,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    reason, Arrival, OwnerProvider, Receipt, Remote, TypedOwner, CATALOG_ID, LIMITS,
};
use keeper_ports::Replica;
use keeper_testkit::hub::Hub;
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::{object, upsert, ManualClock, T0};
use crate::syncular::SyncPolicy;
use crate::{compose_with_owner, validate, Caller, Code, Store, SyncLink};

/// Test harness with switchable authoritative owner identity.
struct SwitchableOwner {
    current: Arc<Mutex<TypedOwner>>,
}

impl SwitchableOwner {
    fn new(initial: TypedOwner) -> Self {
        Self {
            current: Arc::new(Mutex::new(initial)),
        }
    }

    fn provider(&self) -> OwnerProvider {
        let current = Arc::clone(&self.current);
        Arc::new(move || current.lock().expect("owner lock").clone())
    }

    fn set(&self, next: TypedOwner) {
        *self.current.lock().expect("owner lock") = next;
    }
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

/// Half-typed form -> agent deletes -> restart/reopen -> typed text is in the
/// kept state (`has_typed: true`, `state_check.saved.typed`) -> restore beside
/// and restore here bring typed text back to `typed_get`, and Undo restores the
/// displaced panel's typed text too.
#[test]
fn half_typed_form_survives_agent_delete_restart_and_restore_with_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "alice"));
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
    assert_eq!(initial.turn, 1);

    let kept_res = store
        .typed_keep(TypedKeepInput {
            surface_id: "booking".to_owned(),
            typed: object(json!({
                "/draft/name": "Ana",
                "/draft/note": "Window seat please"
            })),
            turn: Some(initial.turn),
        })
        .expect("typed_keep");
    assert_eq!(kept_res.turn, 1);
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
            "/draft/name": "Ana",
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
            "/draft/name": "Ana",
            "/draft/note": "Window seat please"
        }))
    );

    // Edit typed text on the restored surface, then Restore here from the kept
    // state and verify Undo brings back the edited typed text!
    reopened
        .typed_keep(TypedKeepInput {
            surface_id: beside.surface_id.clone(),
            typed: object(json!({"/draft/name": "Edited before restore-here"})),
            turn: Some(beside_typed.turn),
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
            "/draft/name": "Ana",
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
    let alice = TypedOwner::paired("https://hq.example", "alice");
    let bob = TypedOwner::paired("https://hq.example", "bob");
    let unpaired = TypedOwner::local_unpaired();
    let owner = SwitchableOwner::new(alice.clone());
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("shared_panel"))
        .expect("upsert");
    let token = created.owner_token.expect("token");

    // Alice types under turn 1.
    let alice_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("alice get");
    assert_eq!(alice_get.turn, 1);
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Alice secret note"})),
            turn: Some(alice_get.turn),
        })
        .expect("alice keep");

    // Switch to Bob.
    owner.set(bob.clone());

    // Stale debounce from Alice's window (turn 1) MUST be refused with CONFLICT
    // and write nothing under Bob or Alice!
    let stale_err = store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Stale Alice debounce"})),
            turn: Some(alice_get.turn),
        })
        .expect_err("stale turn refused");
    assert_eq!(stale_err.code(), Code::Conflict);
    assert_eq!(stale_err.reason(), Some(reason::TYPED_OWNER_CHANGED));

    // Bob reads live typed text -> sees none, gets turn 2.
    let bob_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("bob get");
    assert!(bob_get.typed.is_empty());
    assert_eq!(bob_get.turn, 2);

    // Bob writes and then clears his own row: Alice's row MUST remain intact!
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Bob draft"})),
            turn: Some(bob_get.turn),
        })
        .expect("bob keep");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: Map::new(),
            turn: Some(bob_get.turn),
        })
        .expect("bob clear");

    // Signed-out / unpaired sees none and writes its own isolated row.
    owner.set(unpaired.clone());
    let unpaired_get = store
        .typed_get(TypedGetInput {
            surface_id: "shared_panel".to_owned(),
        })
        .expect("unpaired get");
    assert!(unpaired_get.typed.is_empty());
    assert_eq!(unpaired_get.turn, 3);
    store
        .typed_keep(TypedKeepInput {
            surface_id: "shared_panel".to_owned(),
            typed: object(json!({"/draft/name": "Offline guest draft"})),
            turn: Some(unpaired_get.turn),
        })
        .expect("unpaired keep");

    // Agent deletes the panel -> kept state carries Alice's and Unpaired's rows.
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "shared_panel".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("delete");

    // Bob sees has_typed = false and saved.typed = None on the kept state.
    owner.set(bob);
    let bob_list = store
        .kept_list(&KeptListInput::default())
        .expect("bob list");
    assert_eq!(bob_list.kept.len(), 1);
    assert!(!bob_list.kept[0].has_typed);
    let kept_id = bob_list.kept[0].kept_id.clone();
    let bob_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("bob check");
    assert!(bob_check.saved.expect("saved").typed.is_none());

    // Switch back to Alice -> sees ONLY Alice's kept text (not Unpaired's!).
    owner.set(alice);
    let alice_list = store
        .kept_list(&KeptListInput::default())
        .expect("alice list");
    assert!(alice_list.kept[0].has_typed);
    let alice_check = store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.clone()),
        })
        .expect("alice check");
    assert_eq!(
        alice_check.saved.expect("saved").typed,
        Some(object(json!({"/draft/name": "Alice secret note"})))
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
    let (source_a, replica_a) = hub.source("personal", "alice", "dev-a");
    let (source_b, replica_b) = hub.source("personal", "alice", "dev-b");
    let dir_a = tempfile::tempdir().expect("dir_a");
    let dir_b = tempfile::tempdir().expect("dir_b");
    let policy = SyncPolicy {
        sync_actions: true,
        wire_reach: true,
    }
    .fixed();
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "alice"));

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

    composed_a
        .store
        .typed_keep(TypedKeepInput {
            surface_id: "synced_form".to_owned(),
            typed: object(json!({"/draft/name": SENTINEL})),
            turn: None,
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
    let owner = SwitchableOwner::new(TypedOwner::paired("https://hq.example", "alice"));
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    let created = store
        .surface_upsert(Caller::Agent, form_upsert("export_form"))
        .expect("upsert");
    let token = created.owner_token.expect("token");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "export_form".to_owned(),
            typed: object(json!({"/draft/name": TYPED_TEXT})),
            turn: None,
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
        "/draft/auth": {"pin": SECRET_B, "user": "ana"},
        "/draft/pw": SECRET_C,
    }));
    validate::strip_secret_typed(&mut mixed, &secrets);
    assert_eq!(
        mixed,
        object(json!({
            "/draft/public": PUBLIC,
            "/draft/auth": {"user": "ana"},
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

    store
        .typed_keep(TypedKeepInput {
            surface_id: "secret_form".to_owned(),
            typed: object(json!({
                "/draft/public": PUBLIC,
                "/draft/api_key": SECRET_A,
                "/draft/auth/pin": SECRET_B,
                "/draft/pw": SECRET_C,
            })),
            turn: None,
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
            turn: Some(got.turn),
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
    store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: object(json!({"/draft/note": LIVE_SENTINEL})),
            turn: None,
        })
        .expect("keep");
    assert!(raw_disk_contains(dir.path(), LIVE_SENTINEL));

    let cleared = store
        .typed_keep(TypedKeepInput {
            surface_id: "erase_form".to_owned(),
            typed: Map::new(),
            turn: None,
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
            turn: None,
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
            turn: None,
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
            turn: None,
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
    store
        .typed_keep(TypedKeepInput {
            surface_id: "bounds_form".to_owned(),
            typed: exact.clone(),
            turn: None,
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
            turn: None,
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
                turn: None,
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
    let alice = TypedOwner::paired("https://hq.example", "alice");
    let bob = TypedOwner::paired("https://hq.example", "bob");
    let owner = SwitchableOwner::new(alice.clone());
    let store = Store::open_local_with_owner(dir.path(), clock.clone(), owner.provider())
        .expect("open store");

    // 1. One agent-deleted panel WITH Alice's typed text (weight 1, has_typed = true).
    let created = store
        .surface_upsert(Caller::Agent, form_upsert("typed_first"))
        .expect("upsert");
    let token = created.owner_token.expect("token");
    store
        .typed_keep(TypedKeepInput {
            surface_id: "typed_first".to_owned(),
            typed: object(json!({"/draft/name": "Keep me"})),
            turn: None,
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

    // 3. Now fill 20 MORE panels WITH Alice's typed text -> oldest typed panel
    //    ("typed_first") must finally drop and increment `typed_dropped` for Alice ONLY.
    for i in 0..LIMITS.kept_max_panels {
        let id = format!("typed_more_{i}");
        let created = store
            .surface_upsert(Caller::Agent, form_upsert(&id))
            .expect("upsert");
        let tok = created.owner_token.expect("tok");
        store
            .typed_keep(TypedKeepInput {
                surface_id: id.clone(),
                typed: object(json!({"/draft/name": format!("Draft {i}")})),
                turn: None,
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

    let alice_list = store
        .kept_list(&KeptListInput::default())
        .expect("alice list");
    assert_eq!(alice_list.typed_dropped, 1);
    assert!(!alice_list
        .kept
        .iter()
        .any(|k| k.surface_id == "typed_first"));

    // Bob's `typed_dropped` stays 0!
    owner.set(bob);
    let bob_list = store
        .kept_list(&KeptListInput::default())
        .expect("bob list");
    assert_eq!(bob_list.typed_dropped, 0);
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

    store
        .typed_keep(TypedKeepInput {
            surface_id: "dismiss_me".to_owned(),
            typed: object(json!({"/draft/name": "Before dismiss"})),
            turn: None,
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

    upgraded
        .typed_keep(TypedKeepInput {
            surface_id: "legacy_v7".to_owned(),
            typed: object(json!({"/draft/name": "After v8 upgrade"})),
            turn: None,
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
