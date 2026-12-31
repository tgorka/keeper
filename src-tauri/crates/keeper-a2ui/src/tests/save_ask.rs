//! Story 3.1 (`a2ui.save_ask` and `a2ui.save_ask_clear`, A2UI/AD-17, AD-20):
//! an agent with a panel's owner token asks the person to save it, with an
//! optional proposed name. Everything lives in memory alone, reaches only the
//! person's `state_watch`, writes nothing to `a2ui.db`, the replica, or the
//! action log, and always answers `asked` once validated.

use std::sync::Arc;

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, SaveAskClearInput, SaveAskInput, SaveAskStatus,
    StateExportInput, StateGetInput, StateKeepInput, StatePatch, StatePatchInput,
    StateSnapshotOutput, StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceUpsertInput,
};
use keeper_a2ui_api::{
    reason, A2uiBatchVm, Arrival, Receipt, Remote, LIMITS, SAVE_ASK_NAME_MAX_BYTES,
    SAVE_ASK_NAME_MAX_CHARS,
};
use keeper_ports::{Replica, Source};
use keeper_testkit::hub::Hub;
use serde_json::{json, Map, Value};

use super::{object, open, upsert, ManualClock, T0};
use crate::store::save_ask::SAVE_ASK_NOT_NOW_CAP;
use crate::{Caller, Clock, Store, SyncLink, SyncPolicy, Watch};

fn drain(rx: &mut Watch) -> Vec<A2uiBatchVm> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

fn draw(store: &Store, id: &str, token: Option<&str>) -> Option<String> {
    let input = SurfaceUpsertInput {
        owner_token: token.map(str::to_owned),
        state: Some(object(json!({"title": id}))),
        ..upsert(id)
    };
    store
        .surface_upsert(Caller::Agent, input)
        .expect("drawn")
        .owner_token
}

fn ask(store: &Store, id: &str, token: Option<&str>, name: Option<&str>) -> SaveAskInput {
    let _ = store;
    SaveAskInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
        name: name.map(str::to_owned),
    }
}

fn clear(surface_id: &str, not_now: bool) -> SaveAskClearInput {
    SaveAskClearInput {
        surface_id: surface_id.to_owned(),
        not_now,
    }
}

/// An agent asks with or without a proposed name; the person's watch hears it
/// at the unchanged revision with empty messages, an agent's watch hears
/// nothing, the action log stays empty, a new ask replaces the old, and
/// nothing touches `a2ui.db` (reopening forgets it).
#[test]
fn save_ask_lives_in_memory_reaches_person_only_and_replaces_earlier_ask() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");

    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("person watch");
    let opening = drain(&mut person_watch);
    assert_eq!(opening.len(), 1);
    assert_eq!(opening[0].save_ask, None);
    let rev_before = opening[0].revision;

    let mut agent_watch = store
        .watch(
            Caller::Agent,
            StateWatchInput {
                surface_id: Some("orders".to_owned()),
                owner_token: Some(token.clone()),
            },
        )
        .expect("agent watch");
    let agent_open = drain(&mut agent_watch);
    assert_eq!(agent_open.len(), 1);
    assert_eq!(agent_open[0].save_ask, None);

    // First ask without a proposed name.
    let first = store
        .save_ask(Caller::Agent, ask(&store, "orders", Some(&token), None))
        .expect("asked");
    assert_eq!(first.surface_id, "orders");
    assert_eq!(first.status, SaveAskStatus::Asked);

    let batches = drain(&mut person_watch);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].surface_id, "orders");
    assert_eq!(batches[0].revision, rev_before);
    assert!(batches[0].messages.is_empty());
    let first_ask = batches[0].save_ask.clone().expect("save_ask");
    assert_eq!(first_ask.name, None);
    assert!(first_ask.seq >= 1);

    // Agent watch gets nothing, action log stays empty, revision stays unchanged.
    assert!(drain(&mut agent_watch).is_empty());
    let polled = store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                cursor: None,
                limit: None,
            },
        )
        .expect("poll");
    assert!(polled.actions.is_empty());
    let got = store
        .state_get(
            Caller::Agent,
            StateGetInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                path: None,
            },
        )
        .expect("get");
    assert_eq!(got.revision, rev_before);

    // Second ask replaces the first, cleaning hidden/bidi/newlines into one plain line.
    let second = store
        .save_ask(
            Caller::Agent,
            ask(
                &store,
                "orders",
                Some(&token),
                Some("  \u{202e}Before\n\tthe\u{200b} review\u{202c}  "),
            ),
        )
        .expect("asked again");
    assert_eq!(second.status, SaveAskStatus::Asked);
    let batches = drain(&mut person_watch);
    assert_eq!(batches.len(), 1);
    let second_ask = batches[0].save_ask.clone().expect("replaced save_ask");
    assert!(second_ask.seq > first_ask.seq);
    assert_eq!(second_ask.name.as_deref(), Some("Before the review"));

    // A newly opened person watch sees the standing ask in its opening batch;
    // a newly opened agent watch sees none.
    let mut person_watch_2 = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("person watch 2");
    assert_eq!(drain(&mut person_watch_2)[0].save_ask, Some(second_ask));
    let mut agent_watch_2 = store
        .watch(
            Caller::Agent,
            StateWatchInput {
                surface_id: Some("orders".to_owned()),
                owner_token: Some(token.clone()),
            },
        )
        .expect("agent watch 2");
    assert_eq!(drain(&mut agent_watch_2)[0].save_ask, None);

    // After a restart, the ask is gone (nothing persisted in a2ui.db).
    drop(person_watch);
    drop(person_watch_2);
    drop(agent_watch);
    drop(agent_watch_2);
    drop(store);
    let reopened = open(dir.path(), &clock);
    let mut after_restart = reopened
        .watch(Caller::Person, StateWatchInput::default())
        .expect("after restart");
    let open_after = drain(&mut after_restart);
    assert_eq!(open_after.len(), 1);
    assert_eq!(open_after[0].save_ask, None);
    assert_eq!(open_after[0].revision, rev_before);
}

/// Invalid names are refused with `a2ui_save_ask_name`; valid names at the
/// exact bounds (60 chars / 224 bytes) are accepted and cleaned.
#[test]
fn proposed_name_bounds_and_cleaning() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");

    let max_ascii = "a".repeat(SAVE_ASK_NAME_MAX_CHARS);
    let max_emoji = "\u{1f426}".repeat(SAVE_ASK_NAME_MAX_BYTES / 4);
    assert_eq!(max_emoji.len(), SAVE_ASK_NAME_MAX_BYTES);
    for valid in [
        "Before the review",
        "Saved at 04:15",
        "v2.1",
        "\u{141}\u{105}ka o \u{15b}wicie",
        "\u{1f426}",
        &max_ascii,
        &max_emoji,
    ] {
        let out = store
            .save_ask(
                Caller::Agent,
                ask(&store, "orders", Some(&token), Some(valid)),
            )
            .unwrap_or_else(|e| panic!("expected valid {valid:?}: {e}"));
        assert_eq!(out.status, SaveAskStatus::Asked);
    }

    let too_many_chars = "a".repeat(SAVE_ASK_NAME_MAX_CHARS + 1);
    let too_many_with_hidden = format!("{max_ascii}\u{200b}");
    let too_many_bytes = "\u{1f426}".repeat(SAVE_ASK_NAME_MAX_BYTES / 4 + 1);
    for invalid in [
        "",
        "   ",
        "\n\t\r",
        "\u{200b}\u{202e}\u{feff}",
        "../..",
        "---",
        "///",
        "...",
        "'''",
        "\u{201c}\u{201d}",
        "\u{275b}\u{275c}",
        "\u{275d}\u{275e}\u{275f}\u{2760}",
        "\u{1f676}\u{1f677}\u{1f678}",
        "\u{fe41}\u{fe42}\u{fe43}\u{fe44}",
        "\u{301d}\u{301e}\u{301f}",
        "\u{2e42}",
        "\u{02b9}\u{02ba}\u{055a}\u{05f3}\u{a78b}\u{ff02}\u{ff62}\u{ff9e}",
        "!?:",
        &too_many_chars,
        &too_many_with_hidden,
        &too_many_bytes,
    ] {
        let err = store
            .save_ask(
                Caller::Agent,
                ask(&store, "orders", Some(&token), Some(invalid)),
            )
            .expect_err(&format!("expected invalid {invalid:?}"));
        assert_eq!(err.reason(), Some(reason::SAVE_ASK_NAME), "{invalid:?}");
    }
}

/// Missing/wrong token, unknown surface, dismissed surface, restored surface,
/// and synced/adopted surface all answer the exact same `a2ui_unknown_surface`.
#[test]
fn unauthorized_or_unowned_surfaces_refuse_identically() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");

    let unknown = store
        .save_ask(Caller::Agent, ask(&store, "nobody", Some(&token), None))
        .expect_err("unknown");
    assert_eq!(unknown.reason(), Some(reason::UNKNOWN_SURFACE));

    // Missing or wrong token on a live panel.
    for bad in [None, Some("0".repeat(64))] {
        let err = store
            .save_ask(Caller::Agent, ask(&store, "orders", bad.as_deref(), None))
            .expect_err("unauthorized");
        assert_eq!(err, unknown);
    }

    // Restored panel has no token: agent cannot ask even with another panel's token.
    let exported = store
        .state_export(
            Caller::Person,
            StateExportInput {
                surface_id: "orders".to_owned(),
                ..StateExportInput::default()
            },
        )
        .expect("export");
    let restored = store
        .surface_restore(&SurfaceRestoreInput {
            text: Some(exported.text),
            kept_id: None,
            here: None,
        })
        .expect("restored beside");
    let err = store
        .save_ask(
            Caller::Agent,
            ask(&store, &restored.surface_id, Some(&token), None),
        )
        .expect_err("restored panel");
    assert_eq!(err, unknown);

    // Synced/adopted panel from another device has no token here.
    let definition = json!({
        "catalog_id": keeper_a2ui_api::CATALOG_ID,
        "components": [{"id": "root", "component": "Text", "text": "synced"}],
    })
    .to_string();
    assert_eq!(
        store.arrive(Arrival {
            surface_id: "remote_panel".to_owned(),
            remote: Remote::Surface {
                epoch: 1 << 20,
                definition_rev: 1,
                title: Some("Remote".to_owned()),
                definition: Some(definition),
            },
        }),
        Receipt::Applied
    );
    let err = store
        .save_ask(
            Caller::Agent,
            ask(&store, "remote_panel", Some(&token), None),
        )
        .expect_err("remote panel");
    assert_eq!(err, unknown);

    // Dismissed panel: agent cannot ask on it even with its token.
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "orders".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismissed");
    let err = store
        .save_ask(Caller::Agent, ask(&store, "orders", Some(&token), None))
        .expect_err("dismissed panel");
    assert_eq!(err, unknown);
}

/// `Not now` silences the panel's `surface_id` for as long as keeper runs —
/// across patches, redraws, and delete+recreate (which mints a new `panel_id`)
/// — while the agent still hears `asked` and sees no difference.
#[test]
fn not_now_holds_across_patch_redraw_and_delete_recreate() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");
    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let _ = drain(&mut person_watch);

    let first_ask_out = store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("First")),
        )
        .expect("asked");
    let first_ask_bytes = serde_json::to_vec(&first_ask_out).expect("json");
    assert_eq!(drain(&mut person_watch).len(), 1);

    // Person clicks `Not now`.
    store
        .save_ask_clear(clear("orders", true))
        .expect("not now");
    let cleared = drain(&mut person_watch);
    assert_eq!(cleared.len(), 1);
    assert_eq!(cleared[0].save_ask, None);
    assert!(cleared[0].messages.is_empty());

    // Asking again immediately: still answers `asked` to the byte, emits nothing to person.
    let again = store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Second")),
        )
        .expect("asked again");
    assert_eq!(again.status, SaveAskStatus::Asked);
    assert_eq!(serde_json::to_vec(&again).expect("json"), first_ask_bytes);
    assert!(drain(&mut person_watch).is_empty());

    // Patching the panel does not lift `Not now`.
    store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                patches: vec![StatePatch {
                    path: "/state/title".to_owned(),
                    value: json!("Changed number"),
                }],
            },
        )
        .expect("patched");
    let _ = drain(&mut person_watch);
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("After patch")),
        )
        .expect("asked");
    assert!(drain(&mut person_watch).is_empty());

    // Drawing the panel anew (`surface_upsert`) does not lift `Not now`.
    draw(&store, "orders", Some(&token));
    let _ = drain(&mut person_watch);
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("After redraw")),
        )
        .expect("asked");
    assert!(drain(&mut person_watch).is_empty());

    // Deleting and recreating under the same `surface_id` (new `panel_id`, new
    // token) STILL does not lift `Not now`, and the answer is identical to the byte.
    store
        .surface_delete(
            Caller::Agent,
            SurfaceInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("deleted");
    let token2 = draw(&store, "orders", None).expect("recreated token");
    let _ = drain(&mut person_watch);
    let after_recreate = store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token2), Some("After recreate")),
        )
        .expect("asked");
    assert_eq!(after_recreate.status, SaveAskStatus::Asked);
    assert_eq!(
        serde_json::to_vec(&after_recreate).expect("json"),
        first_ask_bytes
    );
    assert!(drain(&mut person_watch).is_empty());

    // Another surface id is unaffected.
    let other_token = draw(&store, "other_panel", None).expect("other token");
    let _ = drain(&mut person_watch);
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "other_panel", Some(&other_token), Some("Other")),
        )
        .expect("asked");
    let other_batches = drain(&mut person_watch);
    assert_eq!(other_batches.len(), 1);
    assert_eq!(
        other_batches[0]
            .save_ask
            .as_ref()
            .and_then(|a| a.name.as_deref()),
        Some("Other")
    );

    // After a restart, `Not now` is gone too (memory-only).
    drop(person_watch);
    drop(store);
    let reopened = open(dir.path(), &clock);
    let mut watch_after = reopened
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch after restart");
    let _ = drain(&mut watch_after);
    reopened
        .save_ask(
            Caller::Agent,
            ask(&reopened, "orders", Some(&token2), Some("Fresh run")),
        )
        .expect("asked");
    let fresh = drain(&mut watch_after);
    assert_eq!(fresh.len(), 1);
    assert_eq!(
        fresh[0].save_ask.as_ref().and_then(|a| a.name.as_deref()),
        Some("Fresh run")
    );
}

/// Saving the panel (via `state_keep` or `save_ask_clear { not_now: false }`)
/// ends the active ask and allows a later ask on the same panel to appear again.
#[test]
fn person_save_ends_the_ask_and_allows_a_later_one() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");
    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let _ = drain(&mut person_watch);

    // Ask 1 -> person saves on this device (`state_keep`) -> cleared.
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("One")),
        )
        .expect("ask 1");
    let first = drain(&mut person_watch)
        .remove(0)
        .save_ask
        .expect("ask 1 batch");
    store
        .state_keep(&StateKeepInput {
            surface_id: "orders".to_owned(),
        })
        .expect("state_keep");
    let cleared = drain(&mut person_watch);
    assert_eq!(cleared.len(), 1);
    assert_eq!(cleared[0].save_ask, None);

    // Ask 2 -> appears again! Then person saves on a drive (`save_ask_clear { not_now: false }`).
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Two")),
        )
        .expect("ask 2");
    let second = drain(&mut person_watch)
        .remove(0)
        .save_ask
        .expect("ask 2 batch");
    assert!(second.seq > first.seq);
    assert_eq!(second.name.as_deref(), Some("Two"));

    store
        .save_ask_clear(clear("orders", false))
        .expect("saved on drive");
    let cleared2 = drain(&mut person_watch);
    assert_eq!(cleared2.len(), 1);
    assert_eq!(cleared2[0].save_ask, None);

    // Ask 3 -> appears again!
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Three")),
        )
        .expect("ask 3");
    let third = drain(&mut person_watch)
        .remove(0)
        .save_ask
        .expect("ask 3 batch");
    assert!(third.seq > second.seq);
    assert_eq!(third.name.as_deref(), Some("Three"));
}

/// The `Not now` set is bounded in memory (`SAVE_ASK_NOT_NOW_CAP`), evicting
/// the oldest entry once full, and re-muting an existing id does not duplicate.
#[test]
fn not_now_set_is_bounded() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);

    for i in 0..SAVE_ASK_NOT_NOW_CAP {
        store
            .save_ask_clear(clear(&format!("s_{i:04}"), true))
            .expect("mute");
    }
    assert_eq!(store.save_ask_not_now_len(), SAVE_ASK_NOT_NOW_CAP);

    // Re-muting an existing id does not grow past the cap.
    store.save_ask_clear(clear("s_0000", true)).expect("remute");
    assert_eq!(store.save_ask_not_now_len(), SAVE_ASK_NOT_NOW_CAP);

    // Adding one more past the cap evicts the oldest (`s_0001`, since `s_0000`
    // was refreshed to the back).
    store
        .save_ask_clear(clear("s_extra", true))
        .expect("mute extra");
    assert_eq!(store.save_ask_not_now_len(), SAVE_ASK_NOT_NOW_CAP);

    let token_kept = draw(&store, "s_0000", None).expect("token");
    let token_evicted = draw(&store, "s_0001", None).expect("token");
    let mut watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let _ = drain(&mut watch);

    store
        .save_ask(
            Caller::Agent,
            ask(&store, "s_0000", Some(&token_kept), None),
        )
        .expect("asked");
    assert!(drain(&mut watch).is_empty(), "s_0000 is still muted");

    store
        .save_ask(
            Caller::Agent,
            ask(&store, "s_0001", Some(&token_evicted), None),
        )
        .expect("asked");
    assert_eq!(
        drain(&mut watch).len(),
        1,
        "oldest entry s_0001 was evicted"
    );
}

/// Restoring `here` clears any standing ask, and the agent is refused
/// `a2ui_restored_since` until it polls `surface_restored`.
#[test]
fn restore_here_clears_ask_and_requires_poll_before_next_ask() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");
    let kept = store
        .state_keep(&StateKeepInput {
            surface_id: "orders".to_owned(),
        })
        .expect("keep");
    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let _ = drain(&mut person_watch);

    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Old")),
        )
        .expect("ask");
    assert!(drain(&mut person_watch)[0].save_ask.is_some());

    // Restore here clears the standing ask.
    store
        .surface_restore(&SurfaceRestoreInput {
            text: None,
            kept_id: Some(kept.kept_id),
            here: Some("orders".to_owned()),
        })
        .expect("restore here");
    let restored_batches = drain(&mut person_watch);
    assert_eq!(restored_batches.len(), 1);
    assert_eq!(restored_batches[0].save_ask, None);

    // Agent has not read `surface_restored` yet -> refused `a2ui_restored_since`.
    let refused = store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Stale")),
        )
        .expect_err("must poll first");
    assert_eq!(refused.reason(), Some(reason::RESTORED_SINCE));

    // After polling `surface_restored`, `save_ask` works again.
    let polled = store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                cursor: None,
                limit: None,
            },
        )
        .expect("poll");
    assert!(polled
        .actions
        .iter()
        .any(|a| a.event == keeper_a2ui_api::RESTORED_EVENT));

    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Fresh")),
        )
        .expect("asked after poll");
    let fresh = drain(&mut person_watch);
    assert_eq!(fresh.len(), 1);
    assert_eq!(
        fresh[0].save_ask.as_ref().and_then(|a| a.name.as_deref()),
        Some("Fresh")
    );
}

/// Nothing of `save_ask` or `save_ask_clear` ever reaches a Syncular replica
/// or another device. First proves the harness sees an ordinary create and
/// patch arrive on the second device's replica, then checks that `save_ask`
/// and `Not now` flush zero changes and leave every synced table untouched.
#[test]
fn save_ask_replicates_nothing_to_syncular() {
    let dir_a = tempfile::tempdir().expect("dir_a");
    let dir_b = tempfile::tempdir().expect("dir_b");
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let policy = SyncPolicy {
        sync_actions: true,
        wire_reach: true,
    }
    .fixed();

    let replica_a = hub.replica("dev-a");
    let replica_b = hub.replica("dev-b");
    let clock_a: Arc<dyn Clock> = clock.clone();
    let clock_b: Arc<dyn Clock> = clock.clone();
    let composed_a = crate::compose(
        dir_a.path(),
        clock_a,
        Some(SyncLink {
            source: Source {
                database: "personal".to_owned(),
                replica: replica_a.clone(),
                actor: "ana".to_owned(),
                client: "dev-a".to_owned(),
            },
            policy: Arc::clone(&policy),
        }),
    )
    .expect("compose a");
    let composed_b = crate::compose(
        dir_b.path(),
        clock_b,
        Some(SyncLink {
            source: Source {
                database: "personal".to_owned(),
                replica: replica_b.clone(),
                actor: "ana".to_owned(),
                client: "dev-b".to_owned(),
            },
            policy,
        }),
    )
    .expect("compose b");
    let sync_a = composed_a.sync.expect("sync a");
    let sync_b = composed_b.sync.expect("sync b");

    let settle = || {
        let mut flushed = 0;
        for _ in 0..4 {
            clock.advance(LIMITS.coalesce_window_ms);
            flushed += sync_a.flush(clock.now_ms()).expect("flush a");
            flushed += sync_b.flush(clock.now_ms()).expect("flush b");
            replica_a.sync_now();
            replica_b.sync_now();
            sync_a.pull().expect("pull a");
            sync_b.pull().expect("pull b");
        }
        flushed
    };
    let table_names = crate::syncular::table_names();
    let all_tables = |replica: &Arc<keeper_testkit::hub::HubReplica>| -> Vec<(&'static str, Vec<Map<String, Value>>)> {
        table_names
            .into_iter()
            .map(|table| {
                (
                    table,
                    replica
                        .query(&format!("SELECT * FROM {table}"), &[])
                        .expect("query"),
                )
            })
            .collect()
    };

    // Prove our detector sees an ordinary create, patch, and action across all
    // four Syncular tables (`a2ui_surfaces`, `a2ui_snapshots`, `a2ui_deltas`,
    // `a2ui_actions`) before we assert `save_ask` writes nothing to any of them.
    let mut create_input = upsert("orders");
    create_input.components = vec![
        object(json!({"id": "root", "component": "Column", "children": ["t", "b"]})),
        object(json!({"id": "t", "component": "Text", "text": {"@path": "/state/title"}})),
        object(
            json!({"id": "b", "component": "Button", "label": "Go", "action": {"event": {"name": "go"}}}),
        ),
    ];
    create_input.state = Some(object(json!({"title": "orders"})));
    let token = composed_a
        .store
        .surface_upsert(Caller::Agent, create_input)
        .expect("drawn")
        .owner_token
        .expect("token");
    assert!(settle() > 0, "ordinary create must flush to replica");
    let tables_b_after_create = all_tables(&replica_b);
    composed_a
        .store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                patches: vec![StatePatch {
                    path: "/state/title".to_owned(),
                    value: json!("Arrived"),
                }],
            },
        )
        .expect("patch");
    composed_a
        .store
        .action_emit(ActionEmitInput {
            surface_id: "orders".to_owned(),
            action_id: "01J00000000000000000000001".to_owned(),
            source_component_id: "b".to_owned(),
            event: "go".to_owned(),
            context: Map::new(),
            turn: None,
        })
        .expect("action");
    assert!(
        settle() > 0,
        "ordinary patch + action must flush to replica"
    );
    let arrived = composed_b
        .store
        .state_get(
            Caller::Person,
            StateGetInput {
                surface_id: "orders".to_owned(),
                owner_token: None,
                path: Some("/state/title".to_owned()),
            },
        )
        .expect("dev-b sees orders");
    assert_eq!(arrived.value, json!("Arrived"));

    let mut watch_b = composed_b
        .store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch b");
    let _ = drain(&mut watch_b);
    let tables_a_before = all_tables(&replica_a);
    let tables_b_before = all_tables(&replica_b);
    assert_ne!(
        tables_b_before, tables_b_after_create,
        "ordinary patch + action must change dev-b replica rows"
    );
    for (table, rows) in &tables_b_before {
        assert!(
            !rows.is_empty(),
            "control: dev-b replica must hold at least one row in {table}"
        );
    }

    // Now ask to save and press `Not now`: zero changes flush, zero rows change,
    // dev-b hears nothing, and nothing of the proposed name reaches disk or replica.
    composed_a
        .store
        .save_ask(
            Caller::Agent,
            ask(
                &composed_a.store,
                "orders",
                Some(&token),
                Some("SecretName"),
            ),
        )
        .expect("asked");
    assert_eq!(settle(), 0, "save_ask must flush zero replica changes");
    assert!(drain(&mut watch_b).is_empty());

    composed_a
        .store
        .save_ask_clear(clear("orders", true))
        .expect("not now");
    assert_eq!(
        settle(),
        0,
        "save_ask_clear must flush zero replica changes"
    );
    assert!(drain(&mut watch_b).is_empty());

    let tables_a_after = all_tables(&replica_a);
    let tables_b_after = all_tables(&replica_b);
    assert_eq!(tables_a_after, tables_a_before);
    assert_eq!(tables_b_after, tables_b_before);
    let serialized = json!([tables_a_after, tables_b_after]).to_string();
    assert!(!serialized.contains("SecretName"));
    assert!(!serialized.contains("save_ask"));

    for file in ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"] {
        let bytes = std::fs::read(dir_a.path().join("a2ui").join(file)).unwrap_or_default();
        assert!(
            !bytes
                .windows(b"SecretName".len())
                .any(|w| w == b"SecretName"),
            "{file} must hold nothing of save_ask"
        );
    }

    // State snapshot is also untouched by save_ask.
    let snap: StateSnapshotOutput = composed_a
        .store
        .state_snapshot(
            Caller::Agent,
            SurfaceInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token),
            },
        )
        .expect("snapshot");
    assert!(!serde_json::to_string(&snap)
        .expect("json")
        .contains("SecretName"));
}

/// `save_ask` stays intact across `state_patch` and live `surface_upsert`, and
/// goes with the panel on `surface_delete` (person dismiss or agent delete).
#[test]
fn save_ask_survives_patch_and_live_upsert_and_goes_with_panel() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");
    let mut watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let _ = drain(&mut watch);

    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Keep me")),
        )
        .expect("ask");
    let ask_val = drain(&mut watch).remove(0).save_ask.expect("ask");

    // Patch: state-only batch omits save_ask (mirror keeps it), and a new watch
    // still sees the standing ask.
    store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                patches: vec![StatePatch {
                    path: "/state/title".to_owned(),
                    value: json!("Patched"),
                }],
            },
        )
        .expect("patch");
    let patch_batch = drain(&mut watch).remove(0);
    assert_eq!(patch_batch.save_ask, None);
    let mut reopened_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch 2");
    assert_eq!(
        drain(&mut reopened_watch)[0].save_ask,
        Some(ask_val.clone())
    );

    // Live upsert (!redraw): definition batch carries the standing ask.
    draw(&store, "orders", Some(&token));
    let upsert_batch = drain(&mut watch).remove(0);
    assert_eq!(upsert_batch.save_ask, Some(ask_val));

    // Dismissing clears the ask (and redrawing the dismissed panel starts with no ask).
    store
        .surface_delete(
            Caller::Person,
            SurfaceInput {
                surface_id: "orders".to_owned(),
                owner_token: None,
            },
        )
        .expect("dismiss");
    let _ = drain(&mut watch);
    draw(&store, "orders", Some(&token));
    let redrawn = drain(&mut watch).remove(0);
    assert_eq!(redrawn.save_ask, None);
}

/// Repeating `a2ui.save_ask` with the exact same name (or both `None`) tells
/// nobody anew, and an open `agent_watch` sees nothing across `save_ask`,
/// `state_keep`, and `save_ask_clear` (`not_now: false` and `true`).
#[test]
fn same_ask_is_silent_and_agent_watch_stays_silent_across_keep_and_clear() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None).expect("token");

    let mut person_watch = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("person watch");
    let mut agent_watch = store
        .watch(
            Caller::Agent,
            StateWatchInput {
                surface_id: Some("orders".to_owned()),
                owner_token: Some(token.clone()),
            },
        )
        .expect("agent watch");
    let _ = drain(&mut person_watch);
    let _ = drain(&mut agent_watch);

    let patch_control = |label: &str| {
        store
            .state_patch(
                Caller::Agent,
                StatePatchInput {
                    surface_id: "orders".to_owned(),
                    owner_token: Some(token.clone()),
                    patches: vec![StatePatch {
                        path: "/state/title".to_owned(),
                        value: json!(label),
                    }],
                },
            )
            .expect("control patch");
    };

    // 1. Ask with `None`, then repeat `None`: second call emits nothing even to person.
    let a1 = store
        .save_ask(Caller::Agent, ask(&store, "orders", Some(&token), None))
        .expect("first none");
    let first_batches = drain(&mut person_watch);
    assert_eq!(first_batches.len(), 1);
    let first_seq = first_batches[0].save_ask.as_ref().expect("ask").seq;
    let a2 = store
        .save_ask(Caller::Agent, ask(&store, "orders", Some(&token), None))
        .expect("repeat none");
    assert_eq!(a2, a1);
    assert!(drain(&mut person_watch).is_empty());
    assert!(drain(&mut agent_watch).is_empty());

    // 2. Ask with a name, then repeat with an equivalent raw string that cleans to the same name.
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Dawn count")),
        )
        .expect("named ask");
    let named_batches = drain(&mut person_watch);
    assert_eq!(named_batches.len(), 1);
    let named_seq = named_batches[0].save_ask.as_ref().expect("named").seq;
    assert_eq!(named_seq, first_seq + 1);
    let a3 = store
        .save_ask(
            Caller::Agent,
            ask(
                &store,
                "orders",
                Some(&token),
                Some("  \u{200b}Dawn\tcount  "),
            ),
        )
        .expect("repeat same cleaned name");
    assert_eq!(a3, a1);
    assert!(drain(&mut person_watch).is_empty());
    assert!(drain(&mut agent_watch).is_empty());

    // Positive control: a different name DOES notify person (and still not agent).
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Evening count")),
        )
        .expect("new name");
    let changed_batches = drain(&mut person_watch);
    assert_eq!(changed_batches.len(), 1);
    assert_eq!(
        changed_batches[0]
            .save_ask
            .as_ref()
            .and_then(|a| a.name.as_deref()),
        Some("Evening count")
    );
    assert!(drain(&mut agent_watch).is_empty());

    // 3. `state_keep`: person sees clear batch, open `agent_watch` sees nothing until control patch.
    store
        .state_keep(&StateKeepInput {
            surface_id: "orders".to_owned(),
        })
        .expect("state_keep");
    let kept_person = drain(&mut person_watch);
    assert_eq!(kept_person.len(), 1);
    assert!(kept_person[0].messages.is_empty());
    assert_eq!(kept_person[0].save_ask, None);
    assert!(drain(&mut agent_watch).is_empty());
    patch_control("after-keep");
    let _ = drain(&mut person_watch);
    let agent_after_keep = drain(&mut agent_watch);
    assert_eq!(agent_after_keep.len(), 1);
    assert!(!agent_after_keep[0].messages.is_empty());
    assert_eq!(agent_after_keep[0].save_ask, None);

    // 4. `save_ask_clear { not_now: false }`: person sees clear batch, open `agent_watch` sees nothing.
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Before drive save")),
        )
        .expect("ask before clear false");
    let _ = drain(&mut person_watch);
    store
        .save_ask_clear(clear("orders", false))
        .expect("clear false");
    let clear_false_person = drain(&mut person_watch);
    assert_eq!(clear_false_person.len(), 1);
    assert!(clear_false_person[0].messages.is_empty());
    assert_eq!(clear_false_person[0].save_ask, None);
    assert!(drain(&mut agent_watch).is_empty());
    patch_control("after-clear-false");
    let _ = drain(&mut person_watch);
    let agent_after_false = drain(&mut agent_watch);
    assert_eq!(agent_after_false.len(), 1);
    assert!(!agent_after_false[0].messages.is_empty());

    // 5. `save_ask_clear { not_now: true }`: person sees clear batch, open `agent_watch` sees nothing.
    store
        .save_ask(
            Caller::Agent,
            ask(&store, "orders", Some(&token), Some("Before not now")),
        )
        .expect("ask before clear true");
    let _ = drain(&mut person_watch);
    store
        .save_ask_clear(clear("orders", true))
        .expect("clear true");
    let clear_true_person = drain(&mut person_watch);
    assert_eq!(clear_true_person.len(), 1);
    assert!(clear_true_person[0].messages.is_empty());
    assert_eq!(clear_true_person[0].save_ask, None);
    assert!(drain(&mut agent_watch).is_empty());
    patch_control("after-clear-true");
    let _ = drain(&mut person_watch);
    let agent_after_true = drain(&mut agent_watch);
    assert_eq!(agent_after_true.len(), 1);
    assert!(!agent_after_true[0].messages.is_empty());
}
