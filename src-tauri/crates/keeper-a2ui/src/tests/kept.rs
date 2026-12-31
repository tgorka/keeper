//! The last states keeper keeps by itself, and restoring in the place of a panel
//! (D-125), against a real `a2ui.db`: every way a panel goes, what cannot be
//! read, what leaves the disk, `here` and its undo, and the agent that has not
//! heard of it yet. The ways of another device are in `sync/kept.rs`.

use std::path::Path;
use std::sync::Arc;

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptPanel, KeptRemoveInput, SavedPart,
    StateCheckInput, StateCheckOutput, StateGetInput, StateKeepInput, StateKeepOutput, StatePatch,
    StatePatchInput, StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceRestoreOutput,
    SurfaceUpsertInput,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    reason, Arrival, PeerId, Receipt, Remote, StateCodec, CHROME_SOURCE, DISMISSED_EVENT, LIMITS,
    RESTORED_EVENT,
};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::{graph_upsert, object, open, upsert, ManualClock, FINDER_SLOT, T0};
use crate::codec::LoroCodec;
use crate::{A2uiError, Caller, Clock, Code, Store};

const HOUR: u64 = 60 * 60 * 1000;
const DAY: u64 = 24 * HOUR;

fn surface(id: &str, token: Option<&str>) -> SurfaceInput {
    SurfaceInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
    }
}

fn with_state(id: &str, token: Option<&str>, state: Value) -> SurfaceUpsertInput {
    SurfaceUpsertInput {
        owner_token: token.map(str::to_owned),
        state: Some(object(state)),
        ..upsert(id)
    }
}

/// An agent's panel `id` with `state`: its token.
fn draw(store: &Store, id: &str, state: Value) -> String {
    store
        .surface_upsert(Caller::Agent, with_state(id, None, state))
        .expect("drawn")
        .owner_token
        .expect("a token")
}

fn set(id: &str, token: Option<&str>, path: &str, value: Value) -> StatePatchInput {
    StatePatchInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
        patches: vec![StatePatch {
            path: path.to_owned(),
            value,
        }],
    }
}

fn state(store: &Store, id: &str) -> Value {
    let input = StateGetInput {
        surface_id: id.to_owned(),
        owner_token: None,
        path: None,
    };
    store.state_get(Caller::Person, input).expect("live").value
}

fn kept(store: &Store) -> Vec<KeptPanel> {
    store
        .kept_list(&KeptListInput::default())
        .expect("a list")
        .kept
}

/// What is kept of the panel `id` shows or showed, and which panel that is.
fn kept_of(store: &Store, id: &str) -> (Option<String>, Vec<KeptWhy>) {
    let input = KeptListInput {
        panel_id: None,
        surface_id: Some(id.to_owned()),
    };
    let list = store.kept_list(&input).expect("a list");
    let whys = list.kept.iter().map(|kept| kept.why).collect();
    (list.panel_id, whys)
}

/// The person keeps the present state of `id`.
fn keep(store: &Store, id: &str) -> Result<StateKeepOutput, A2uiError> {
    store.state_keep(&StateKeepInput {
        surface_id: id.to_owned(),
    })
}

/// Why each state was kept, newest first.
fn whys(store: &Store) -> Vec<KeptWhy> {
    kept(store).into_iter().map(|kept| kept.why).collect()
}

fn check(store: &Store, kept_id: &str) -> StateCheckOutput {
    store
        .state_check(&StateCheckInput {
            text: None,
            kept_id: Some(kept_id.to_owned()),
        })
        .expect("an answer")
}

/// What the kept state holds under `/state`.
fn kept_state(store: &Store, kept_id: &str) -> Value {
    let checked = check(store, kept_id);
    assert_eq!((checked.drawable, checked.reason), (true, None));
    Value::Object(checked.saved.expect("read").state)
}

fn restore(
    store: &Store,
    kept_id: &str,
    here: Option<&str>,
) -> Result<SurfaceRestoreOutput, A2uiError> {
    store.surface_restore(&SurfaceRestoreInput {
        text: None,
        kept_id: Some(kept_id.to_owned()),
        here: here.map(str::to_owned),
    })
}

fn export(store: &Store, id: &str) -> String {
    store
        .state_export(Caller::Person, surface(id, None).into())
        .expect("exported")
        .text
}

fn restore_text(
    store: &Store,
    text: &str,
    here: Option<&str>,
) -> Result<SurfaceRestoreOutput, A2uiError> {
    store.surface_restore(&SurfaceRestoreInput {
        text: Some(text.to_owned()),
        kept_id: None,
        here: here.map(str::to_owned),
    })
}

fn why_not<T: std::fmt::Debug>(answer: Result<T, A2uiError>) -> Option<&'static str> {
    answer.expect_err("refused").reason()
}

fn db(dir: &Path) -> Connection {
    Connection::open(dir.join("a2ui/a2ui.db")).expect("the database")
}

fn count(dir: &Path, table: &str) -> i64 {
    db(dir)
        .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
        .expect("a count")
}

fn dismiss(store: &Store, id: &str) {
    store
        .surface_delete(Caller::Person, surface(id, None))
        .expect("dismissed");
}

fn poll(
    store: &Store,
    id: &str,
    token: &str,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> (Vec<String>, Option<String>) {
    let page = store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: id.to_owned(),
                owner_token: Some(token.to_owned()),
                cursor: cursor.map(str::to_owned),
                limit,
            },
        )
        .expect("polled");
    let events = page.actions.into_iter().map(|action| action.event);
    (events.collect(), page.next)
}

fn click(store: &Store, id: &str, n: u32) {
    store
        .action_emit(ActionEmitInput {
            surface_id: id.to_owned(),
            action_id: format!("01J{n:023}"),
            source_component_id: "send".to_owned(),
            event: "send".to_owned(),
            context: Map::new(),
            turn: None,
        })
        .expect("clicked");
}

/// Sixteen panels: the next one needs a place.
fn fill(store: &Store) {
    for n in 0..LIMITS.max_surfaces {
        draw(store, &format!("panel{n}"), json!({"n": n}));
    }
}

/// An eviction leaves the panel's last state behind, whoever drew the panel that
/// needed the place, the person too; it is there after a restart, and is drawn
/// again with equal values.
#[test]
fn an_evicted_panel_is_kept() {
    for caller in [Caller::Agent, Caller::Person] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        fill(&store);
        let was = json!({"title": "żółw", "deep": [1, {"a": 0.1 + 0.2}]});
        store
            .state_patch(
                Caller::Person,
                set("panel0", None, "/state/more", was.clone()),
            )
            .expect("patched");
        clock.advance(HOUR);
        for n in 1..LIMITS.max_surfaces {
            let touched = set(&format!("panel{n}"), None, "/state/n", json!(n + 1));
            store.state_patch(Caller::Person, touched).expect("busy");
        }
        store.surface_upsert(caller, upsert("next")).expect("fits");
        drop(store);
        let store = open(dir.path(), &clock);
        let list = kept(&store);
        assert_eq!(list.len(), 1);
        let one = &list[0];
        assert_eq!((one.why, one.raw), (KeptWhy::Evicted, false));
        assert_eq!((one.surface_id.as_str(), one.here.len()), ("panel0", 0));
        assert_eq!(one.title.as_deref(), Some("Orders"));
        assert_eq!(one.kept_at_ms, T0 + HOUR);
        assert_eq!(
            kept_state(&store, &one.kept_id),
            json!({"n": 0, "more": was})
        );
        clock.advance(HOUR);
        assert_eq!(
            why_not(restore(&store, &one.kept_id, Some("panel0"))),
            Some(reason::UNKNOWN_SURFACE),
            "its row is gone, so only beside"
        );
        dismiss(&store, "next");
        let back = restore(&store, &one.kept_id, None).expect("beside");
        assert_eq!(
            state(&store, &back.surface_id),
            json!({"n": 0, "more": was})
        );
        assert_eq!(back.undo, None);
    }
}

/// What the person dismisses and what an agent deletes leaves the last state, of a
/// panel no agent here has a token of too, and it is there after a restart. The
/// agent that deleted it learns nothing of that, and one that was dismissed has
/// nothing left to keep when its agent deletes it.
#[test]
fn a_dismissed_or_deleted_panel_is_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"title": "dismissed"}));
    let text = export(&store, "orders");
    dismiss(&store, "orders");
    let copy = restore_text(&store, &text, None).expect("beside");
    store
        .state_patch(
            Caller::Person,
            set(&copy.surface_id, None, "/state/title", json!("the copy")),
        )
        .expect("patched");
    dismiss(&store, &copy.surface_id);
    let gone = draw(&store, "gone", json!({"title": "deleted"}));
    let deleted = store
        .surface_delete(Caller::Agent, surface("gone", Some(&gone)))
        .expect("deleted");
    assert_eq!(
        serde_json::to_value(deleted).expect("JSON"),
        json!({"surface_id": "gone"})
    );
    assert_eq!(
        poll(&store, "orders", &token, None, None).0,
        [DISMISSED_EVENT]
    );
    // A dismissed one that its agent deletes has nothing left to keep.
    store
        .surface_delete(Caller::Agent, surface("orders", Some(&token)))
        .expect("deleted");
    assert_eq!(count(dir.path(), "surface"), 0);
    drop(store);
    let store = open(dir.path(), &clock);
    use KeptWhy::{Deleted, Dismissed};
    assert_eq!(whys(&store), [Deleted, Dismissed, Dismissed]);
    let titles: Vec<Value> = kept(&store)
        .iter()
        .map(|kept| kept_state(&store, &kept.kept_id)["title"].clone())
        .collect();
    assert_eq!(titles, ["deleted", "the copy", "dismissed"]);
}

/// What an agent replaces whole, its components or all of `/state`, is kept at
/// most once an hour for each panel, a restart in between or not. One value is
/// no replacing. A clock set back keeps one more and never one fewer.
#[test]
fn what_is_replaced_is_kept_once_an_hour() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    let other = draw(&store, "other", json!({"n": 100}));
    let again = |store: &Store, n: i64| {
        store
            .surface_upsert(
                Caller::Agent,
                with_state("orders", Some(&token), json!({"n": n})),
            )
            .expect("replaced");
    };
    let same = SurfaceUpsertInput {
        owner_token: Some(token.clone()),
        ..upsert("orders")
    };
    store.surface_upsert(Caller::Agent, same).expect("the same");
    store
        .state_patch(
            Caller::Agent,
            set("orders", Some(&token), "/state/m", json!(1)),
        )
        .expect("one value");
    assert!(kept(&store).is_empty(), "nothing was replaced");

    again(&store, 1);
    again(&store, 2);
    store
        .state_patch(
            Caller::Agent,
            set("other", Some(&other), "/state", json!({"n": 101})),
        )
        .expect("the whole state");
    let states = |store: &Store| -> Vec<Value> {
        kept(store)
            .iter()
            .map(|kept| kept_state(store, &kept.kept_id)["n"].clone())
            .collect()
    };
    assert_eq!(states(&store), [100, 0], "each panel's first, and once");
    assert_eq!(whys(&store), [KeptWhy::Replaced; 2]);

    clock.advance(HOUR - 1);
    drop(store);
    store = open(dir.path(), &clock);
    again(&store, 3);
    assert_eq!(states(&store).len(), 2, "the hour counts over a restart");
    clock.advance(1);
    let titled = SurfaceUpsertInput {
        owner_token: Some(token.clone()),
        title: Some("Another".to_owned()),
        ..upsert("orders")
    };
    store
        .surface_upsert(Caller::Agent, titled)
        .expect("a title");
    assert_eq!(states(&store), [3, 100, 0]);
    clock.set(T0 - DAY);
    again(&store, 4);
    assert_eq!(states(&store), [3, 3, 100, 0]);
}

/// What the person replaces is kept each time, within the hour too, and takes no
/// hour from the agent. The same again replaces nothing.
#[test]
fn what_the_person_replaces_is_always_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = draw(&store, "orders", json!({"n": 0}));
    for n in [1, 2] {
        store
            .surface_upsert(Caller::Person, with_state("orders", None, json!({"n": n})))
            .expect("replaced");
    }
    let whole = |caller, token: Option<&str>, n: i64| {
        let patch = set("orders", token, "/state", json!({"n": n}));
        store.state_patch(caller, patch).expect("replaced");
    };
    whole(Caller::Person, None, 3);
    whole(Caller::Agent, Some(&token), 4);
    // Right after the agent, in the hour that began with it.
    whole(Caller::Person, None, 5);
    let same = with_state("orders", None, json!({"n": 5}));
    store
        .surface_upsert(Caller::Person, same)
        .expect("the same");
    let seen: Vec<(KeptWhy, Value)> = kept(&store)
        .iter()
        .map(|kept| (kept.why, kept_state(&store, &kept.kept_id)["n"].clone()))
        .collect();
    use KeptWhy::{Replaced, ReplacedByPerson};
    assert_eq!(
        seen,
        [
            (ReplacedByPerson, json!(4)),
            (Replaced, json!(3)),
            (ReplacedByPerson, json!(2)),
            (ReplacedByPerson, json!(1)),
            (ReplacedByPerson, json!(0)),
        ]
    );
}

/// One agent that draws, replaces and deletes twenty times while the clock stands
/// still pushes out nothing a person's act left, though each deleted panel is kept.
#[test]
fn a_busy_agent_pushes_out_nobody() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    draw(&store, "mine", json!({"n": "of the person"}));
    let text = export(&store, "mine");
    let undo = restore_text(&store, &text, Some("mine"))
        .expect("here")
        .undo
        .expect("kept");
    for n in 0..20 {
        let token = draw(&store, "busy", json!({"n": n}));
        let again = with_state("busy", Some(&token), json!({"n": -1}));
        store.surface_upsert(Caller::Agent, again).expect("again");
        store
            .surface_delete(Caller::Agent, surface("busy", Some(&token)))
            .expect("deleted");
    }
    let list = kept(&store);
    assert!(list.len() > 1, "the agent's are kept as well");
    assert!(list.iter().any(|kept| kept.kept_id == undo));
    restore(&store, &undo, Some("mine")).expect("the undo is there");
}

/// The columns of the surface `id` that `sql` answers, as bytes.
fn blob(dir: &Path, sql: &str, id: &str) -> Option<Vec<u8>> {
    db(dir)
        .query_row(sql, [id], |r| r.get(0))
        .expect("one value")
}

/// A snapshot of `state`, however large.
fn snapshot_of(state: Value) -> Vec<u8> {
    let mut doc = LoroCodec.empty(PeerId(9)).expect("a document");
    LoroCodec.set(&mut doc, "/state", &state).expect("set");
    LoroCodec.snapshot(&doc).expect("a snapshot")
}

/// No row keeps the store from opening: a definition, a title, a snapshot or a
/// delta that cannot be read takes its panel out, and what lay there is kept
/// byte by byte and says that it is raw; the panels beside it stay. A state past
/// its bounds is taken out as well, and can still be looked at.
#[test]
fn what_cannot_be_read_is_kept_raw_and_stops_nothing() {
    let not_text = "CAST(x'7b22ff22' AS TEXT)";
    let long: String = "y".repeat(8_000);
    let too_much: Vec<Value> = (0..140).map(|_| json!(long)).collect();
    let too_much = snapshot_of(json!({"list": too_much}));
    for (what, edit, raw, refused) in [
        (
            "corrupt",
            "UPDATE surface SET definition = '{\"cat'".to_owned(),
            true,
            reason::SAVED_DAMAGED,
        ),
        (
            "not text",
            format!("UPDATE surface SET definition = {not_text}"),
            true,
            reason::SAVED_DAMAGED,
        ),
        (
            "a title",
            format!("UPDATE surface SET title = {not_text}"),
            true,
            "",
        ),
        (
            "snapshot",
            "UPDATE snapshot SET bytes = x'0102'".to_owned(),
            true,
            reason::SAVED_DAMAGED,
        ),
        (
            "delta",
            "UPDATE delta SET bytes = x'0102'".to_owned(),
            true,
            reason::SAVED_DAMAGED,
        ),
        (
            "too large",
            format!("UPDATE snapshot SET bytes = x'{}'", hex::encode(&too_much)),
            false,
            reason::STATE_BYTES,
        ),
        (
            "not in the catalog",
            format!(
                "UPDATE surface SET definition = '{}'",
                json!({
            "catalog_id": keeper_a2ui_api::CATALOG_ID,
            "components": [{"id": "root", "component": "Image", "url": "x"}]})
            ),
            false,
            reason::NOT_IN_CATALOG,
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "beside", json!({"title": "stays"}));
        draw(&store, "orders", json!({"title": "of the past"}));
        store
            .state_patch(Caller::Person, set("orders", None, "/state/n", json!(1)))
            .expect("a delta");
        drop(store);
        if what == "too large" {
            db(dir.path())
                .execute("DELETE FROM delta WHERE surface_id = 'orders'", [])
                .expect("one snapshot");
        }
        let edited = format!("{edit} WHERE surface_id = 'orders'");
        db(dir.path()).execute(&edited, []).expect("edited");
        let texts = "SELECT CAST(definition || title AS BLOB) FROM";
        let lay = blob(
            dir.path(),
            &format!("{texts} surface WHERE surface_id = ?1"),
            "orders",
        );
        let blobs = |from: &str| {
            let sql = format!("SELECT hex(group_concat(hex(bytes), '/')) FROM {from}");
            db(dir.path()).query_row(&sql, [], |r| r.get::<_, String>(0))
        };
        let lay_blobs = blobs(
            "(SELECT bytes FROM snapshot WHERE surface_id = 'orders' UNION ALL \
             SELECT bytes FROM delta WHERE surface_id = 'orders')",
        );

        let store = open(dir.path(), &clock);
        assert_eq!(state(&store, "beside")["title"], "stays", "{what}");
        let gone = store.state_snapshot(Caller::Person, surface("orders", None));
        assert_eq!(why_not(gone), Some(reason::UNKNOWN_SURFACE), "{what}");
        let list = kept(&store);
        assert_eq!(list.len(), 1, "{what}");
        assert_eq!(
            (list[0].why, list[0].raw),
            (KeptWhy::Refused, raw),
            "{what}"
        );
        let sql = format!("{texts} kept JOIN kept_content USING (seq) WHERE surface_id = ?1");
        assert_eq!(blob(dir.path(), &sql, "orders"), lay, "{what}");
        if raw {
            let kept = blobs("(SELECT bytes FROM kept_blob ORDER BY seq)");
            assert_eq!(kept.expect("kept"), lay_blobs.expect("lay"), "{what}");
        }
        let checked = check(&store, &list[0].kept_id);
        if refused.is_empty() {
            // Only its title is lost.
            let saved = checked.saved.expect("read");
            assert_eq!((checked.drawable, saved.title), (true, None), "{what}");
            assert_eq!(saved.state["title"], "of the past");
            let parts = checked.parts.expect("something is lost");
            assert_eq!(parts.lost, [SavedPart::Title]);
            continue;
        }
        assert!(!checked.drawable, "{what}");
        assert_eq!(checked.reason.as_deref(), Some(refused), "{what}");
        assert_eq!(checked.saved.is_none(), raw, "{what}");
        // What can be read of it is answered, with the word what cannot.
        let parts = checked.parts;
        assert_eq!(parts.is_some(), raw, "{what}");
        if let Some(parts) = parts {
            let (lost, state) = (parts.lost, parts.state);
            let expected = match what {
                "snapshot" => (vec![SavedPart::State], None),
                "delta" => (vec![SavedPart::LastChanges], Some("of the past")),
                _ => (vec![SavedPart::Definition], Some("of the past")),
            };
            let title = state.as_ref().and_then(|state| state["title"].as_str());
            assert_eq!((lost, title), expected, "{what}");
            let drawn = matches!(what, "snapshot" | "delta");
            assert_eq!(parts.components.is_some(), drawn, "{what}");
            assert_eq!(parts.title.as_deref(), Some("Orders"), "{what}");
        }
        assert_eq!(
            why_not(restore(&store, &list[0].kept_id, None)),
            Some(refused),
            "{what}"
        );
        drop(store);
        assert_eq!(kept(&open(dir.path(), &clock)).len(), 1, "{what}: once");
    }
}

/// An action that cannot be read takes nothing with it: the panel is live, its
/// agent reads the others, and the row stays where it is until the log's bound
/// takes it.
#[test]
fn an_action_that_cannot_be_read_is_passed_over() {
    for edit in [
        "context = '{'",
        "event = CAST(x'ff' AS TEXT)",
        "action_id = CAST(x'ff' AS TEXT)",
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        let token = draw(&store, "orders", json!({"title": "here"}));
        for n in 1..=3 {
            click(&store, "orders", n);
        }
        drop(store);
        let sql = format!("UPDATE action SET {edit} WHERE seq = 2");
        assert_eq!(db(dir.path()).execute(&sql, []).expect("edited"), 1);
        let store = open(dir.path(), &clock);
        assert_eq!(state(&store, "orders"), json!({"title": "here"}));
        assert_eq!(
            poll(&store, "orders", &token, None, None).0.len(),
            2,
            "{edit}"
        );
        click(&store, "orders", 4);
        assert_eq!(poll(&store, "orders", &token, None, None).0.len(), 3);
        assert_eq!(count(dir.path(), "action"), 4, "nothing was thrown away");
        assert!(kept(&store).is_empty());
    }
}

/// A state and the removal it stands before are one transaction: where either
/// fails, neither is there, and the panel is as it was.
#[test]
fn a_panel_is_never_gone_and_not_kept() {
    for (on, table) in [("INSERT", "kept"), ("DELETE", "surface")] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        fill(&store);
        clock.advance(HOUR);
        let trigger = |sql: String| db(dir.path()).execute_batch(&sql).expect("a trigger");
        trigger(format!(
            "CREATE TRIGGER fails AFTER {on} ON {table} \
             BEGIN SELECT RAISE(ABORT, 'cut off'); END;"
        ));
        let refused = store.surface_upsert(Caller::Agent, upsert("next"));
        assert_eq!(refused.expect_err("cut off").code(), Code::Internal);
        assert_eq!(state(&store, "panel0"), json!({"n": 0}), "{on} {table}");
        assert_eq!(count(dir.path(), "kept"), 0, "{on} {table}");
        assert_eq!(count(dir.path(), "surface"), 16, "{on} {table}");
        trigger("DROP TRIGGER fails;".to_owned());
        store
            .surface_upsert(Caller::Agent, upsert("next"))
            .expect("drawn");
        assert_eq!(whys(&store), [KeptWhy::Evicted]);
    }
}

/// A full table of kept states holds no removal up: the oldest makes room.
#[test]
fn a_full_table_lets_a_removal_through() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    fill(&store);
    // Every bound at once: 20 panels of 10 states, 32 MB together.
    let each = LIMITS.kept_max_bytes / (LIMITS.kept_max_panels * LIMITS.kept_max_states);
    db(dir.path())
        .execute(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 199) \
             INSERT INTO kept (kept_id, panel_id, surface_id, why, weight, kept_at_ms, \
             counted_from_ms, wire_authored, bytes, raw) \
             SELECT 'k' || i, 'p' || (i % 20), 'old', 'evicted', 2, ?1, 0, 1, ?2, 0 FROM n",
            [
                i64::try_from(T0).expect("n"),
                i64::try_from(each).expect("n"),
            ],
        )
        .expect("full");
    clock.advance(HOUR);
    store
        .surface_upsert(Caller::Agent, upsert("next"))
        .expect("a full table is no reason to refuse");
    let list = kept(&store);
    assert_eq!(
        (list[0].why, list[0].surface_id.as_str()),
        (KeptWhy::Evicted, "panel0")
    );
    let panels: std::collections::BTreeSet<&str> =
        list.iter().map(|kept| kept.panel_id.as_str()).collect();
    assert_eq!(panels.len(), 20);
    assert!(!panels.contains("p0"), "the panel at rest the longest went");
    assert!(list.iter().map(|kept| kept.bytes).sum::<u64>() <= LIMITS.kept_max_bytes);
}

/// Whether `word` stands anywhere in the database or its log.
fn on_disk(dir: &Path, word: &str) -> [bool; 2] {
    ["a2ui.db", "a2ui.db-wal"].map(|file| {
        let bytes = std::fs::read(dir.join("a2ui").join(file)).unwrap_or_default();
        bytes
            .windows(word.len())
            .any(|window| window == word.as_bytes())
    })
}

/// What is removed leaves the disk: neither the database nor its log has a word
/// of it, whether it was JSON or raw. Where somebody reads the log right then, and
/// after a crash in between, it is done as the store opens.
#[test]
fn a_removed_state_is_nowhere_on_the_disk() {
    const WORD: &str = "Zwischenablage-7431";
    for how in ["removed", "raw", "a crash"] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let mut store = open(dir.path(), &clock);
        fill(&store);
        // Many values over many pages, each with the word.
        let many: Vec<String> = (0..400).map(|n| format!("{WORD} {n}")).collect();
        store
            .state_patch(
                Caller::Person,
                set("panel0", None, "/state/many", json!(many)),
            )
            .expect("patched");
        clock.advance(HOUR);
        if how == "raw" {
            drop(store);
            db(dir.path())
                .execute(
                    "UPDATE surface SET definition = '{', title = ?1 WHERE surface_id = 'panel0'",
                    [WORD],
                )
                .expect("edited");
            store = open(dir.path(), &clock);
        } else {
            store
                .surface_upsert(Caller::Agent, upsert("next"))
                .expect("panel0 gives way");
        }
        let list = kept(&store);
        assert_eq!((list.len(), list[0].raw), (1, how == "raw"));
        assert_ne!(on_disk(dir.path(), WORD), [false; 2], "{how}: it is kept");
        let remove = || {
            let input = KeptRemoveInput {
                kept_id: Some(list[0].kept_id.clone()),
                ..KeptRemoveInput::default()
            };
            store.kept_remove(&input).expect("removed");
        };
        if how == "a crash" {
            let reader = db(dir.path());
            reader
                .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
                .expect("reads");
            remove();
            // Here it ends: the two files as they lie are what the next start
            // finds.
            let after = tempfile::tempdir().expect("dir");
            std::fs::create_dir(after.path().join("a2ui")).expect("dir");
            for file in ["a2ui/a2ui.db", "a2ui/a2ui.db-wal"] {
                std::fs::copy(dir.path().join(file), after.path().join(file)).expect("copied");
            }
            assert_ne!(on_disk(after.path(), WORD), [false; 2], "not cut yet");
            let next = open(after.path(), &clock);
            assert_eq!(on_disk(after.path(), WORD), [false; 2], "done at opening");
            assert!(kept(&next).is_empty());
            continue;
        }
        remove();
        assert_eq!(on_disk(dir.path(), WORD), [false; 2], "{how}");
        assert!(kept(&store).is_empty());
        let gone = store.state_check(&StateCheckInput {
            text: None,
            kept_id: Some(list[0].kept_id.clone()),
        });
        assert_eq!(why_not(gone), Some(reason::UNKNOWN_KEPT));
    }
}

/// The file is rewritten for the person or as the store opens, never on an
/// agent's call: what a bound lets go by one leaves the sign that it is owed.
#[test]
fn no_agents_call_rewrites_the_file() {
    let owed = |dir: &Path| {
        let sql = "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')";
        let owed: bool = db(dir).query_row(sql, [], |r| r.get(0)).expect("meta");
        owed
    };
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    assert!(!owed(dir.path()), "done as it opened");
    let token = draw(&store, "orders", json!({"n": 0}));
    for n in 0..=LIMITS.kept_max_states {
        clock.advance(HOUR);
        let patch = set("orders", Some(&token), "/state", json!({"n": n + 1}));
        store.state_patch(Caller::Agent, patch).expect("replaced");
    }
    assert!(owed(dir.path()));
    drop(store);
    clock.advance(DAY);
    let store = open(dir.path(), &clock);
    assert!(!owed(dir.path()));
    let kept_id = kept(&store)[0].kept_id.clone();
    store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_id),
            ..KeptRemoveInput::default()
        })
        .expect("removed");
    assert!(!owed(dir.path()));
}

/// What older keepers removed leaves the file with the step to this schema.
#[test]
fn what_was_removed_before_the_step_leaves_the_disk() {
    const WORD: &str = "Kellerfenster";
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    drop(open(dir.path(), &clock));
    crate::sqlite::back_to(6, dir.path());
    let conn = db(dir.path());
    conn.execute_batch("PRAGMA secure_delete = OFF;")
        .expect("as before");
    let text = format!("{WORD} ").repeat(9_000);
    conn.execute(
        "INSERT INTO surface (surface_id, definition_rev, definition, revision, last_active_ms, \
         action_seq) VALUES ('gone', 1, ?1, 1, 1, 0)",
        [text],
    )
    .expect("a panel");
    conn.execute("DELETE FROM surface", []).expect("removed");
    drop(conn);
    assert!(on_disk(dir.path(), WORD)[0], "it is still in the file");
    let store = open(dir.path(), &clock);
    assert_eq!(on_disk(dir.path(), WORD), [false; 2]);
    drop(store);
}

/// A state is out of reach on its thirtieth day, whether or not it has been
/// removed yet.
#[test]
fn a_state_too_old_is_not_drawn() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    store
        .state_patch(
            Caller::Agent,
            set("orders", Some(&token), "/state", json!({"n": 1})),
        )
        .expect("replaced");
    let kept_id = kept(&store)[0].kept_id.clone();
    clock.advance(30 * DAY - 1);
    assert_eq!(kept_state(&store, &kept_id), json!({"n": 0}));
    clock.advance(1);
    for here in [None, Some("orders")] {
        let refused = restore(&store, &kept_id, here);
        assert_eq!(why_not(refused), Some(reason::UNKNOWN_KEPT));
    }
    assert!(kept(&store).is_empty());
    clock.advance(DAY);
    drop(store);
    drop(open(dir.path(), &clock));
    assert_eq!(count(dir.path(), "kept"), 0, "and removed");
    assert_eq!(count(dir.path(), "kept_content"), 0);
}

/// One keep while the clock is a year ahead takes none of the others, and is
/// itself gone when its thirty days are over.
#[test]
fn a_clock_ahead_once_costs_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    let replace = |store: &Store, n: i64| {
        let patch = set("orders", Some(&token), "/state", json!({"n": n}));
        store.state_patch(Caller::Agent, patch).expect("replaced");
    };
    replace(&store, 1);
    clock.set(T0 + 365 * DAY);
    replace(&store, 2);
    assert_eq!(kept(&store).len(), 1, "the one kept now is answered");
    clock.set(T0 + HOUR);
    let list = kept(&store);
    assert_eq!(list.len(), 2, "and the other was not removed");
    assert!(
        list.iter().all(|kept| kept.kept_at_ms <= T0 + HOUR),
        "{list:?}"
    );
    drop(store);
    clock.set(T0 + 200 * DAY);
    store = open(dir.path(), &clock);
    assert!(kept(&store).is_empty());
}

/// No damage to the tables of kept states keeps the panels from opening.
#[test]
fn damaged_kept_states_stop_nothing() {
    for damage in [
        "UPDATE kept SET surface_id = CAST(x'ff' AS TEXT)",
        "DROP TABLE kept_blob",
        "DROP TABLE kept_content",
        "DROP TABLE kept_blob; DROP TABLE kept_content; DROP TABLE kept",
        "DELETE FROM kept_content",
        "UPDATE surface SET definition = '{'; DROP TABLE kept_blob",
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        let token = draw(&store, "orders", json!({"n": 0}));
        let patch = set("orders", Some(&token), "/state", json!({"n": 1}));
        store.state_patch(Caller::Agent, patch).expect("replaced");
        drop(store);
        let conn = db(dir.path());
        conn.execute_batch(&format!("PRAGMA foreign_keys = OFF; {damage}"))
            .expect("damaged");
        drop(conn);
        let dynamic: Arc<dyn Clock> = clock.clone();
        let store = Store::open_local(dir.path(), dynamic).expect(damage);
        if damage.contains("surface SET") {
            // It could not be kept either, so it lies where it lay.
            assert_eq!(count(dir.path(), "surface"), 1);
            continue;
        }
        assert_eq!(state(&store, "orders"), json!({"n": 1}), "{damage}");
    }
}

/// Values of which nothing can be made smaller.
fn noise(length: usize, seed: u64) -> String {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut text = String::with_capacity(length);
    while text.len() < length {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        text.push_str(&format!("{x:016x}"));
    }
    text
}

/// A state too deep to be written as JSON is kept without its history, which may
/// be many times as large.
#[test]
fn a_long_history_is_not_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    draw(&store, "orders", json!({"n": "then"}));
    let text = export(&store, "orders");
    let nested = |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
    let patch = |path: &str, value: Value| {
        store
            .state_patch(Caller::Person, set("orders", None, path, value))
            .expect("patched");
    };
    patch("/state/deep", nested(60, json!("the bottom")));
    let path = format!("/state/deep{}", "/0".repeat(60));
    patch(&path, nested(80, json!("deeper yet")));
    for n in 0..40_u64 {
        let many: Vec<String> = (0..7).map(|k| noise(8_000, n * 7 + k + 1)).collect();
        patch("/state/noise", json!(many));
    }
    patch("/state/noise", json!("quiet"));
    let was = state(&store, "orders");
    let undo = restore_text(&store, &text, Some("orders"))
        .expect("here")
        .undo
        .expect("kept");
    let one = kept(&store)[0].clone();
    assert!(one.raw && one.bytes < 20_000, "{} bytes", one.bytes);
    restore(&store, &undo, Some("orders")).expect("undone");
    assert_eq!(state(&store, "orders"), was);
}

/// Where the present state cannot be kept, nothing takes its place: no undo is
/// answered that is not there.
#[test]
fn here_is_refused_where_there_would_be_no_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    draw(&store, "orders", json!({"n": 1}));
    let text = export(&store, "orders");
    store
        .state_patch(Caller::Person, set("orders", None, "/state/n", json!(2)))
        .expect("patched");
    store.keep_at_most(10);
    let refused = restore_text(&store, &text, Some("orders")).expect_err("no undo");
    assert_eq!(refused.reason(), Some(reason::KEPT_BYTES));
    assert_eq!(refused.code(), Code::ResourceExhausted);
    assert_eq!(state(&store, "orders"), json!({"n": 2}));
    assert_eq!(
        held(dir.path(), "orders").5,
        0,
        "and its agent is told nothing"
    );
    assert!(kept(&store).is_empty());
    restore_text(&store, &text, None).expect("beside takes nobody's place");
}

/// The person keeps a state of a panel that stays: the panel, its revision, its
/// watchers and its agent know nothing of it. It is there after a restart, is
/// drawn beside and here, and stays in the list either way, for the person put it
/// there; only what keeper kept for the way back goes with the undo.
#[test]
fn what_the_person_keeps_stays_in_the_list() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 1}));
    let before = held(dir.path(), "orders");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    rx.try_recv().expect("the opening");
    let saved = keep(&store, "orders").expect("kept");
    assert_eq!(
        (saved.surface_id.as_str(), saved.kept_at_ms),
        ("orders", T0)
    );
    assert!(rx.try_recv().is_err(), "nothing is drawn anew");
    assert_eq!(held(dir.path(), "orders"), before);
    let polled = store.action_poll(
        Caller::Agent,
        ActionPollInput {
            surface_id: "orders".to_owned(),
            owner_token: Some(token.clone()),
            cursor: None,
            limit: None,
        },
    );
    assert!(polled.expect("a page").actions.is_empty());

    let patch = set("orders", Some(&token), "/state/n", json!(2));
    store.state_patch(Caller::Agent, patch).expect("patched");
    drop(rx);
    drop(store);
    store = open(dir.path(), &clock);
    let of_it = (Some(saved.panel_id.clone()), vec![KeptWhy::Saved]);
    assert_eq!(kept_of(&store, "orders"), of_it);
    assert_eq!(kept(&store)[0].kept_id, saved.kept_id);
    assert_eq!(kept(&store)[0].here, ["orders"]);
    assert_eq!(kept_state(&store, &saved.kept_id), json!({"n": 1}));

    let beside = restore(&store, &saved.kept_id, None).expect("beside");
    assert_eq!(state(&store, &beside.surface_id), json!({"n": 1}));
    assert_eq!(kept_of(&store, &beside.surface_id), of_it, "of one panel");
    let here = restore(&store, &saved.kept_id, Some("orders")).expect("here");
    assert_eq!(state(&store, "orders"), json!({"n": 1}));
    assert_eq!(whys(&store), [KeptWhy::RestoredOver, KeptWhy::Saved]);
    let undo = here.undo.expect("the way back");
    restore(&store, &undo, Some("orders")).expect("undone");
    assert_eq!(state(&store, "orders"), json!({"n": 2}));
    assert_eq!(whys(&store), [KeptWhy::RestoredOver, KeptWhy::Saved]);
    assert_eq!(kept_state(&store, &saved.kept_id), json!({"n": 1}));
}

/// What cannot be kept is refused and not said to be there: a panel that is
/// unknown or dismissed, one too large, and one whose place among the kept states
/// goes to others at once.
#[test]
fn a_state_that_is_not_kept_is_not_said_to_be() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let unknown = keep(&store, "orders").expect_err("nobody drew it");
    assert_eq!(unknown.reason(), Some(reason::UNKNOWN_SURFACE));
    draw(&store, "orders", json!({"n": 1}));
    store.keep_at_most(10);
    let large = keep(&store, "orders").expect_err("too large");
    assert_eq!(large.reason(), Some(reason::KEPT_BYTES));
    store.keep_at_most(LIMITS.kept_max_bytes);
    Connection::open(dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .execute_batch(
            "CREATE TRIGGER gone AFTER INSERT ON kept_content \
             BEGIN DELETE FROM kept WHERE seq = NEW.seq; END;",
        )
        .expect("a trigger");
    keep(&store, "orders").expect_err("it did not stay");
    assert!(kept(&store).is_empty());
    assert_eq!(state(&store, "orders"), json!({"n": 1}));
}

/// The list of one surface is that of its panel, whichever surface the state was
/// of: one drawn anew under an id that was used before has nothing of the first,
/// one that went answers by what was last kept of it, and one nobody knows has
/// none. A panel and a surface at once are refused.
#[test]
fn the_list_of_a_surface_is_its_panels() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 1}));
    draw(&store, "other", json!({}));
    keep(&store, "other").expect("kept");
    let first = keep(&store, "orders").expect("kept").panel_id;
    let copy = restore(&store, &kept(&store)[0].kept_id, None).expect("beside");
    store
        .surface_delete(Caller::Agent, surface("orders", Some(&token)))
        .expect("deleted");
    let both = vec![KeptWhy::Deleted, KeptWhy::Saved];
    assert_eq!(
        kept_of(&store, "orders"),
        (Some(first.clone()), both.clone())
    );
    assert_eq!(
        kept_of(&store, &copy.surface_id),
        (Some(first.clone()), both)
    );

    draw(&store, "orders", json!({"n": 9}));
    let (second, none) = kept_of(&store, "orders");
    assert!(second.is_some_and(|id| id != first) && none.is_empty());
    assert_eq!(kept_of(&store, "nobody"), (None, Vec::new()));
    let asked = KeptListInput {
        panel_id: Some(first),
        surface_id: Some("orders".to_owned()),
    };
    let refused = store.kept_list(&asked).expect_err("which of the two");
    assert_eq!(refused.reason(), Some(reason::SAVED_SOURCE));
}

/// Undo pressed to and fro keeps two states and pushes out no older one, for a
/// kept state that is drawn is kept no more.
#[test]
fn undo_to_and_fro_pushes_out_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    for n in 1..=i64::try_from(LIMITS.kept_max_states).expect("n") {
        clock.advance(HOUR);
        let patch = set("orders", Some(&token), "/state", json!({"n": n}));
        store.state_patch(Caller::Agent, patch).expect("replaced");
    }
    let older = |store: &Store| -> Vec<Value> {
        let mut seen: Vec<Value> = kept(store)
            .iter()
            .map(|kept| kept_state(store, &kept.kept_id)["n"].clone())
            .collect();
        seen.sort_by_key(Value::as_i64);
        seen
    };
    let before = older(&store);
    assert_eq!(before.len(), 10);
    let mut id = kept(&store)[0].kept_id.clone();
    for _ in 0..10 {
        let undo = restore(&store, &id, Some("orders")).expect("here").undo;
        let gone = restore(&store, &id, None);
        assert_eq!(why_not(gone), Some(reason::UNKNOWN_KEPT), "it is live now");
        id = undo.expect("kept");
    }
    assert_eq!(older(&store), before, "ten presses changed nothing");
}

/// To look at a kept state beside the panel costs it nothing: it stays in the list
/// while the copy is shown, and once the copy is closed.
#[test]
fn a_look_beside_leaves_the_state_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = draw(&store, "orders", json!({"n": "monday"}));
    let whole = set("orders", Some(&token), "/state", json!({"n": "tuesday"}));
    store.state_patch(Caller::Agent, whole).expect("replaced");
    let one = kept(&store)[0].kept_id.clone();
    for _ in 0..2 {
        let copy = restore(&store, &one, None).expect("beside").surface_id;
        assert_eq!(state(&store, &copy), json!({"n": "monday"}));
        assert_eq!(kept_state(&store, &one), json!({"n": "monday"}));
        dismiss(&store, &copy);
        assert_eq!(kept_state(&store, &one), json!({"n": "monday"}));
    }
}

/// An agent that only draws evicts its own idle panels, and these push out nothing
/// that a person's act left.
#[test]
fn an_agent_that_only_draws_pushes_out_no_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "mine", json!({"n": "of the person"}));
    let text = export(&store, "mine");
    let here = restore_text(&store, &text, Some("mine")).expect("here");
    let undo = here.undo.expect("kept");
    for hour in 0..4 {
        for n in 0..15 {
            draw(&store, &format!("a{hour}x{n}"), json!({"n": n}));
        }
        // The person works on theirs all the time, so it is never idle.
        clock.advance(HOUR);
        let own = set("mine", None, "/state/n", json!(hour));
        store.state_patch(Caller::Person, own).expect("patched");
    }
    let list = kept(&store);
    assert!(list.iter().any(|kept| kept.why == KeptWhy::Evicted));
    assert!(list.iter().any(|kept| kept.kept_id == undo), "{list:?}");
}

/// The list is answered though nothing can be written: on a full disk a person
/// can still look at what there is.
#[test]
fn the_list_is_answered_on_a_full_disk() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    let whole = set("orders", Some(&token), "/state", json!({"n": 1}));
    store.state_patch(Caller::Agent, whole).expect("replaced");
    for on in ["INSERT", "UPDATE"] {
        let sql = format!(
            "CREATE TRIGGER full_{on} BEFORE {on} ON meta \
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;"
        );
        db(dir.path()).execute_batch(&sql).expect("full");
    }
    clock.advance(HOUR);
    let list = store.kept_list(&KeptListInput::default());
    assert_eq!(list.expect("answered").kept.len(), 1);
}

/// `a2ui.kept_list` and `a2ui.kept_remove` as a window calls them.
fn listed(store: &Store) -> Value {
    let list = store.kept_list(&KeptListInput::default());
    serde_json::to_value(list.expect("a list")).expect("JSON")
}

fn remove(store: &Store, input: Value) -> Result<Value, Option<&'static str>> {
    let input: KeptRemoveInput = serde_json::from_value(input).expect("an input it takes");
    let removed = store.kept_remove(&input).map_err(|error| error.reason());
    removed.map(|out| serde_json::to_value(out).expect("JSON"))
}

/// A row that cannot be read, or that a later keeper wrote, grows old like any
/// other, also where it is the only one: at the starts and at the lists.
#[test]
fn a_hidden_row_grows_old_too() {
    for (edit, starts) in [
        ("why = 'tidied'", true),
        ("why = CAST(x'ff' AS TEXT)", false),
        ("panel_id = CAST(x'ff' AS TEXT)", true),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let mut store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"n": 0}));
        let whole = set("orders", None, "/state", json!({"n": 1}));
        store.state_patch(Caller::Person, whole).expect("replaced");
        db(dir.path())
            .execute(&format!("UPDATE kept SET {edit}"), [])
            .expect("edited");
        for day in 1..=30 {
            assert_eq!(count(dir.path(), "kept"), 1, "{edit}: day {day}");
            clock.advance(DAY);
            if starts {
                drop(store);
                store = open(dir.path(), &clock);
            }
            assert!(kept(&store).is_empty());
        }
        assert_eq!(count(dir.path(), "kept"), 0, "{edit}");
    }
}

/// Every kept state of a panel goes in one act, and no other panel's.
#[test]
fn all_states_of_a_panel_go_in_one_act() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    for id in ["orders", "other"] {
        draw(&store, id, json!({"n": 0}));
        for n in 1..=3 {
            let whole = set(id, None, "/state", json!({"n": n}));
            store.state_patch(Caller::Person, whole).expect("replaced");
        }
    }
    let panel_id = kept(&store)[5].panel_id.clone();
    let trigger = |sql: &str| db(dir.path()).execute_batch(sql).expect("a trigger");
    trigger(
        "CREATE TRIGGER fails BEFORE DELETE ON kept WHEN old.seq = 3 \
         BEGIN SELECT RAISE(ABORT, 'cut off'); END;",
    );
    assert_eq!(remove(&store, json!({"panel_id": panel_id})), Err(None));
    assert_eq!(kept(&store).len(), 6, "all or none");
    trigger("DROP TRIGGER fails;");
    let removed = remove(&store, json!({"panel_id": panel_id})).expect("removed");
    assert_eq!(removed, json!({"removed": 3}));
    let left = kept(&store);
    assert_eq!(left.len(), 3);
    assert!(left.iter().all(|kept| kept.surface_id == "other"));
    let again = remove(&store, json!({"panel_id": panel_id}));
    assert_eq!(again, Err(Some(reason::UNKNOWN_KEPT)));
    let one = left[0].kept_id.as_str();
    for input in [json!({}), json!({"kept_id": one, "panel_id": panel_id})] {
        assert_eq!(remove(&store, input), Err(Some(reason::SAVED_SOURCE)));
    }
    let removed = remove(&store, json!({"kept_id": one})).expect("removed");
    assert_eq!(removed, json!({"removed": 1}));
}

/// A row too large to be kept is named with its id, its size and why it lies
/// there, and goes at the person's word, from the disk too; then its id is free.
#[test]
fn a_row_left_behind_is_named_and_can_be_removed() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "orders", json!({"n": 1}));
    draw(&store, "small", json!({"n": 1}));
    assert_eq!(listed(&store), json!({"kept": [], "left": []}));
    drop(store);
    db(dir.path())
        .execute_batch(
            "UPDATE snapshot SET bytes = CAST(replace(hex(zeroblob(2100000)), '00', \
             'Dachboden 5532, ') AS BLOB) WHERE surface_id = 'orders'; \
             UPDATE surface SET definition = '{' WHERE surface_id = 'small'; \
             CREATE TRIGGER full BEFORE INSERT ON kept \
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .expect("edited");
    let mut store = open(dir.path(), &clock);
    let left = listed(&store)["left"].clone();
    assert_eq!(left[0]["surface_id"], "orders");
    assert_eq!(left[0]["title"], "Orders");
    assert_eq!(left[0]["why"], "too_large");
    assert!(left[0]["bytes"].as_u64().expect("bytes") > 33_600_000);
    assert_eq!(
        (&left[1]["surface_id"], &left[1]["why"]),
        (&json!("small"), &json!("not_written"))
    );
    assert_eq!(left[2], Value::Null);

    let unknown = remove(&store, json!({"surface_id": "nobody"}));
    assert_eq!(unknown, Err(Some(reason::UNKNOWN_KEPT)));
    let removed = remove(&store, json!({"surface_id": "orders"})).expect("removed");
    assert_eq!(removed, json!({"removed": 1}));
    assert_eq!(on_disk(dir.path(), "Dachboden 5532"), [false; 2]);
    assert_eq!(listed(&store)["left"][0]["surface_id"], "small");
    let drawn = store.surface_upsert(Caller::Person, upsert("orders"));
    assert!(drawn.expect("the id is free").created);
    // A panel that is shown is none of these.
    let shown = remove(&store, json!({"surface_id": "orders"}));
    assert_eq!(shown, Err(Some(reason::UNKNOWN_KEPT)));
    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(state(&store, "orders"), json!({}));
}

/// What a bound lets go leaves a rewrite owed at nearly every start of a busy
/// store, so it is done at most once a day. What the person removed is not
/// put off.
#[test]
fn the_file_is_rewritten_once_a_day_unless_the_person_removed_something() {
    let owed = |dir: &Path| -> bool {
        let sql = "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')";
        db(dir).query_row(sql, [], |r| r.get(0)).expect("meta")
    };
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    assert!(!owed(dir.path()), "once with the step");
    draw(&store, "orders", json!({"n": 0}));
    let mut n = 0;
    let mut busy = |store: &Store| {
        for _ in 0..=LIMITS.kept_max_states {
            n += 1;
            let whole = set("orders", None, "/state", json!({"n": n}));
            store.state_patch(Caller::Person, whole).expect("replaced");
        }
    };
    for hour in 1..24 {
        busy(&store);
        clock.advance(HOUR);
        drop(store);
        store = open(dir.path(), &clock);
        assert!(owed(dir.path()), "hour {hour}: it was done today");
    }
    clock.advance(HOUR);
    drop(store);
    store = open(dir.path(), &clock);
    assert!(!owed(dir.path()), "a day later");

    // A removal by the person that could not be finished then does not wait.
    busy(&store);
    let reader = db(dir.path());
    reader
        .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
        .expect("reads");
    let one = kept(&store)[0].kept_id.clone();
    remove(&store, json!({"kept_id": one})).expect("removed");
    drop(reader);
    assert!(owed(dir.path()), "somebody was reading");
    drop(store);
    drop(open(dir.path(), &clock));
    assert!(!owed(dir.path()));
}

/// What can be neither read nor kept stays where it lies: one larger than all
/// kept states may be, or any while the disk takes nothing more. It is not drawn,
/// nobody writes over it, the log says so, the others are there, and once it can
/// be kept it is.
#[test]
fn what_cannot_be_kept_stays_where_it_lies() {
    let too_large = "UPDATE snapshot SET bytes = zeroblob(34000000) WHERE surface_id = 'orders'";
    let refused = "UPDATE surface SET definition = '{' WHERE surface_id = 'orders'";
    let full = "CREATE TRIGGER full BEFORE INSERT ON kept \
                BEGIN SELECT RAISE(ABORT, 'disk full'); END;";
    for (edit, disk) in [(too_large, ""), (refused, full)] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "beside", json!({"n": 1}));
        draw(&store, "small", json!({"n": 1}));
        let token = draw(&store, "orders", json!({"n": 1}));
        drop(store);
        let small = "UPDATE surface SET definition = '{' WHERE surface_id = 'small'";
        db(dir.path())
            .execute_batch(&format!("{edit}; {small}; {disk}"))
            .expect("edited");
        let logged = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let store = logging(&logged, || open(dir.path(), &clock));
        let said = String::from_utf8(logged.lock().expect("lock").clone()).expect("text");
        assert!(said.contains("could not be kept and stay"), "{said}");
        assert_eq!(state(&store, "beside"), json!({"n": 1}));
        // Another damaged one, which can be kept, is not held up by it.
        let small = usize::from(disk.is_empty());
        assert_eq!(kept(&store).len(), small);
        let left = 3 - i64::try_from(small).expect("n");
        assert_eq!(count(dir.path(), "surface"), left);
        for (caller, token) in [
            (Caller::Person, None),
            (Caller::Agent, Some(token.as_str())),
        ] {
            let drawn = store.surface_upsert(caller, with_state("orders", token, json!({})));
            assert_eq!(why_not(drawn), Some(reason::RESERVED));
            let gone = store.surface_delete(caller, surface("orders", token));
            assert_eq!(why_not(gone), Some(reason::UNKNOWN_SURFACE));
        }
        assert_eq!(count(dir.path(), "surface"), left);
        drop(store);
        let mended = if disk.is_empty() {
            "UPDATE snapshot SET bytes = x'00' WHERE surface_id = 'orders'"
        } else {
            "DROP TRIGGER full"
        };
        db(dir.path()).execute_batch(mended).expect("mended");
        let store = open(dir.path(), &clock);
        assert_eq!(whys(&store), [KeptWhy::Refused; 2]);
        assert_eq!(count(dir.path(), "surface"), 1);
        draw(&store, "orders", json!({"n": 2}));
    }
}

/// A dismissal and a delete add the last state to those that were kept before, and
/// take none of them; where it cannot be kept, the panel stays as well.
#[test]
fn a_dismissal_adds_to_what_was_kept_before() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let of = |id: &str| -> Vec<(KeptWhy, Value)> {
        kept(&store)
            .iter()
            .filter(|kept| kept.surface_id == id)
            .map(|kept| (kept.why, kept_state(&store, &kept.kept_id)["n"].clone()))
            .collect()
    };
    let trigger = |sql: &str| db(dir.path()).execute_batch(sql).expect("a trigger");
    for (id, caller, why) in [
        ("orders", Caller::Person, KeptWhy::Dismissed),
        ("agents", Caller::Agent, KeptWhy::Deleted),
    ] {
        let token = draw(&store, id, json!({"n": "earlier"}));
        let patch = set(id, Some(&token), "/state", json!({"n": "last"}));
        store.state_patch(Caller::Agent, patch).expect("replaced");
        trigger(
            "CREATE TRIGGER fails BEFORE INSERT ON kept \
             BEGIN SELECT RAISE(ABORT, 'cut off'); END;",
        );
        let named = surface(id, (caller == Caller::Agent).then_some(token.as_str()));
        let failed = store.surface_delete(caller, named.clone());
        assert_eq!(failed.expect_err("cut off").code(), Code::Internal);
        assert_eq!(state(&store, id), json!({"n": "last"}));
        trigger("DROP TRIGGER fails;");
        store.surface_delete(caller, named).expect("gone");
        let earlier = (KeptWhy::Replaced, json!("earlier"));
        let mut both = of(id);
        both.sort_by_key(|one| one.0 == KeptWhy::Replaced);
        assert_eq!(both, [(why, json!("last")), earlier], "{id}");
    }
}

/// A dismissed panel is a place for its saved states as long as its row is there,
/// and both answers offer it.
#[test]
fn a_dismissed_row_is_offered_as_a_place() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = draw(&store, "orders", json!({"n": 1}));
    let text = Some(export(&store, "orders"));
    dismiss(&store, "orders");
    let one = kept(&store)[0].clone();
    assert_eq!(one.here, ["orders"]);
    for (text, kept_id) in [(text, None), (None, Some(one.kept_id))] {
        let checked = store.state_check(&StateCheckInput { text, kept_id });
        let checked = checked.expect("an answer");
        assert_eq!((checked.now.len(), checked.here), (0, one.here.clone()));
    }
    store
        .surface_delete(Caller::Agent, surface("orders", Some(&token)))
        .expect("deleted");
    assert!(kept(&store)[0].here.is_empty(), "its row is gone");
}

/// What `a2ui.db` holds of `id` beside its state: epoch, `definition_rev`, the
/// token's hash, the agent's mark, the restored mark and the unread event.
type Held = (i64, i64, Option<String>, bool, bool, i64);

fn held(dir: &Path, id: &str) -> Held {
    db(dir)
        .query_row(
            "SELECT epoch, definition_rev, owner_token_sha256, wire_authored, restored, \
             unread_restore FROM surface WHERE surface_id = ?1",
            [id],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .expect("a row")
}

/// Restoring here and undoing it give equal values, from a file and from a kept
/// state, over a restart, for a state too deep for JSON too. Each is a new
/// document, and the row's token, marks and slot stay as they are.
#[test]
fn here_and_undo_give_equal_values() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let input = SurfaceUpsertInput {
        state: Some(object(json!({"title": "then", "odd": 2.0 / 13.0}))),
        ..graph_upsert("orders", Some(FINDER_SLOT))
    };
    store
        .surface_upsert_declared(Caller::Agent, input, &[FINDER_SLOT])
        .expect("drawn in its slot");
    let then = state(&store, "orders");
    let text = export(&store, "orders");
    let mut deep = json!("the bottom");
    for _ in 0..60 {
        deep = json!([deep]);
    }
    store
        .state_patch(Caller::Person, set("orders", None, "/state/deep", deep))
        .expect("patched");
    let mut deeper = json!("deeper yet");
    for _ in 0..80 {
        deeper = json!([deeper]);
    }
    let path = format!("/state/deep{}", "/0".repeat(60));
    store
        .state_patch(Caller::Person, set("orders", None, &path, deeper))
        .expect("patched");
    let now = state(&store, "orders");
    let before = held(dir.path(), "orders");

    let mut rx = store
        .watch(
            Caller::Person,
            keeper_a2ui_api::op::StateWatchInput::default(),
        )
        .expect("watch");
    rx.try_recv().expect("the opening");
    let here = restore_text(&store, &text, Some("orders")).expect("here");
    assert_eq!((here.surface_id.as_str(), here.changed), ("orders", false));
    assert_eq!(state(&store, "orders"), then);
    let batch = rx.try_recv().expect("drawn");
    assert_eq!(batch.revision, here.revision);
    assert_eq!(batch.slot.as_deref(), Some(FINDER_SLOT), "where it stood");
    assert_eq!((batch.restored, batch.messages.len()), (None, 3), "whole");
    assert!(rx.try_recv().is_err(), "one batch");
    let after = held(dir.path(), "orders");
    assert!(after.0 > before.0, "a new document");
    assert_eq!(after.1, before.1 + 1);
    assert_eq!((&after.2, after.3, after.4), (&before.2, true, false));
    let undo = here.undo.expect("the way back");
    assert_eq!(whys(&store), [KeptWhy::RestoredOver]);
    assert!(kept(&store)[0].raw, "too deep for JSON");

    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(state(&store, "orders"), then);
    let undone = restore(&store, &undo, Some("orders")).expect("undone");
    assert_eq!(state(&store, "orders"), now);
    let again = undone.undo.expect("kept too");
    restore(&store, &again, Some("orders")).expect("and back once more");
    assert_eq!(state(&store, "orders"), then);
    assert_eq!(whys(&store), [KeptWhy::RestoredOver], "one way back");
    let snapshot = store
        .state_snapshot(Caller::Person, surface("orders", None))
        .expect("live");
    assert_eq!(snapshot.components, graph_upsert("orders", None).components);
}

/// Here is the place of its own panel only, whatever the file says otherwise, and
/// what cannot be put there says why and changes nothing.
#[test]
fn a_state_takes_the_place_of_its_own_panel_only() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "orders", json!({"title": "one"}));
    draw(&store, "other", json!({"title": "another"}));
    let text = export(&store, "orders");
    for (here, why) in [
        ("other", reason::OTHER_PANEL),
        ("nobody", reason::UNKNOWN_SURFACE),
        ("No Id", reason::SURFACE_ID),
    ] {
        assert_eq!(why_not(restore_text(&store, &text, Some(here))), Some(why));
    }
    let both = SurfaceRestoreInput {
        text: Some(text.clone()),
        kept_id: Some("0".repeat(32)),
        here: None,
    };
    for input in [both, SurfaceRestoreInput::default()] {
        let refused = store.surface_restore(&input);
        assert_eq!(why_not(refused), Some(reason::SAVED_SOURCE));
    }
    assert_eq!(state(&store, "other"), json!({"title": "another"}));
    assert_eq!(count(dir.path(), "kept"), 0);

    // A copy beside is of the same panel: both are places for it.
    let copy = restore_text(&store, &text, None).expect("beside");
    let checked = store
        .state_check(&StateCheckInput {
            text: Some(text.clone()),
            kept_id: None,
        })
        .expect("an answer");
    assert_eq!(checked.here, ["orders".to_owned(), copy.surface_id.clone()]);
    restore_text(&store, &text, Some(&copy.surface_id)).expect("over the copy");
    let there = held(dir.path(), &copy.surface_id);
    assert_eq!((there.2, there.3, there.4, there.5), (None, true, true, 0));

    // The present one is from a newer keeper: nothing here could undo it.
    drop(store);
    db(dir.path())
        .execute(
            "UPDATE surface SET definition = \
             replace(definition, 'keeper:a2ui/v1', 'keeper:a2ui/v2') WHERE surface_id = 'orders'",
            [],
        )
        .expect("edited");
    let store = open(dir.path(), &clock);
    let refused = restore_text(&store, &text, Some("orders"));
    assert_eq!(why_not(refused), Some(reason::SAVED_NEWER));
    let kept = kept(&store);
    assert_eq!(kept[0].here, [copy.surface_id], "and it is not offered");
}

/// A dismissed panel comes back under its id while its row is there, in the slot
/// the state had if somebody declares it; there is nothing to undo. One that had
/// no token is gone at once, so it comes back only beside.
#[test]
fn a_dismissed_panel_comes_back_in_its_place() {
    for declared in [&[FINDER_SLOT][..], &[]] {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        let input = graph_upsert("orders", Some(FINDER_SLOT));
        let token = store
            .surface_upsert_declared(Caller::Agent, input, &[FINDER_SLOT])
            .expect("drawn")
            .owner_token
            .expect("a token");
        let text = export(&store, "orders");
        let copy = restore_text(&store, &text, None)
            .expect("beside")
            .surface_id;
        dismiss(&store, "orders");
        dismiss(&store, &copy);
        let refused = restore_text(&store, &text, Some(&copy));
        assert_eq!(why_not(refused), Some(reason::UNKNOWN_SURFACE));
        let input = SurfaceRestoreInput {
            text: Some(text),
            kept_id: None,
            here: Some("orders".to_owned()),
        };
        let back = store
            .surface_restore_declared(&input, declared)
            .expect("back");
        assert_eq!((back.surface_id.as_str(), back.undo), ("orders", None));
        let slot = store
            .state_export(Caller::Agent, surface("orders", Some(&token)).into())
            .map(|out| out.text.contains(FINDER_SLOT));
        assert_eq!(slot, Ok(!declared.is_empty()), "with its agent's token");
        assert!(!whys(&store).contains(&KeptWhy::RestoredOver));
        assert_eq!(
            poll(&store, "orders", &token, None, None).0,
            [DISMISSED_EVENT, RESTORED_EVENT]
        );
    }
}

/// Every change an agent can make of its panel.
fn changes(store: &Store, token: &str) -> [Option<&'static str>; 3] {
    let upsert = SurfaceUpsertInput {
        owner_token: Some(token.to_owned()),
        ..upsert("orders")
    };
    let patch = set("orders", Some(token), "/state/n", json!(9));
    [
        store.state_patch(Caller::Agent, patch).err(),
        store.surface_upsert(Caller::Agent, upsert).err(),
        store
            .surface_delete(Caller::Agent, surface("orders", Some(token)))
            .err(),
    ]
    .map(|error| {
        error.and_then(|error| {
            assert_eq!(error.code(), Code::Conflict, "{error}");
            error.reason()
        })
    })
}

const REFUSED: [Option<&str>; 3] = [Some(reason::RESTORED_SINCE); 3];

/// The agent of a restored panel changes nothing until its poll has shown it
/// `surface_restored`. Looking at the panel tells it nothing, nor does a page
/// that ends before the event, nor what the person reads. The mark outlives a
/// restart; the person is never refused; a poll writes nothing.
#[test]
fn a_stale_agent_is_refused_until_it_has_heard() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let token = draw(&store, "orders", json!({"n": 0}));
    let text = export(&store, "orders");
    for n in 1..=3 {
        click(&store, "orders", n);
    }
    restore_text(&store, &text, Some("orders")).expect("here");
    let mark = held(dir.path(), "orders").5;
    assert_eq!(mark, 4, "the event's place in the log");
    assert_eq!(changes(&store, &token), REFUSED);
    // A wrong token hears of nothing but the unknown surface.
    let stranger = store.state_patch(
        Caller::Agent,
        set("orders", Some("no"), "/state/n", json!(1)),
    );
    assert_eq!(why_not(stranger), Some(reason::UNKNOWN_SURFACE));

    let (_, next) = poll(&store, "orders", &token, None, Some(2));
    store
        .state_snapshot(Caller::Agent, surface("orders", Some(&token)))
        .expect("it may look");
    let person = ActionPollInput {
        surface_id: "orders".to_owned(),
        owner_token: None,
        cursor: None,
        limit: None,
    };
    store
        .action_poll(Caller::Person, person)
        .expect("the person reads");
    assert_eq!(changes(&store, &token), REFUSED);
    store
        .state_patch(Caller::Person, set("orders", None, "/state/n", json!(5)))
        .expect("the person is never refused");
    assert_eq!(changes(&store, &token), REFUSED, "and clears nothing");
    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(changes(&store, &token), REFUSED, "after a restart too");

    let row = held(dir.path(), "orders");
    let (events, _) = poll(&store, "orders", &token, next.as_deref(), None);
    assert_eq!(events, ["send", RESTORED_EVENT]);
    assert_eq!(held(dir.path(), "orders"), row, "a poll writes nothing");
    let source: String = db(dir.path())
        .query_row(
            "SELECT source_component_id FROM action WHERE seq = 4",
            [],
            |r| r.get(0),
        )
        .expect("the event");
    assert_eq!(source, CHROME_SOURCE);
    // It heard and the store closed before it changed anything: the same poll,
    // or one from past the event, tells it once more.
    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(changes(&store, &token), REFUSED);
    poll(&store, "orders", &token, Some("4"), None);
    let patch = set("orders", Some(&token), "/state/n", json!(6));
    store.state_patch(Caller::Agent, patch).expect("heard");
    assert_eq!(held(dir.path(), "orders").5, 0, "its change takes the mark");
    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(changes(&store, &token), [None; 3]);
}

/// The event may have been trimmed when the agent comes: the end of the log
/// tells it, however late that is, and a page before the end does not.
#[test]
fn an_agent_that_comes_late_is_not_locked_out() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = draw(&store, "orders", json!({"n": 0}));
    let text = export(&store, "orders");
    restore_text(&store, &text, Some("orders")).expect("here");
    let max = u32::try_from(LIMITS.max_retained_actions).expect("n");
    for n in 0..=max {
        click(&store, "orders", n);
    }
    let (events, next) = poll(&store, "orders", &token, None, Some(max - 1));
    assert!(!events.contains(&RESTORED_EVENT.to_owned()), "trimmed");
    assert!(next.is_some());
    assert_eq!(changes(&store, &token), REFUSED);
    let (_, next) = poll(&store, "orders", &token, next.as_deref(), Some(max));
    assert_eq!(next, None, "the end of the log");
    assert_eq!(changes(&store, &token), [None; 3]);
}

/// A second restore is news again, to an agent that heard of the first.
#[test]
fn every_restore_is_told() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let token = draw(&store, "orders", json!({"n": 0}));
    let text = export(&store, "orders");
    let here = restore_text(&store, &text, Some("orders")).expect("here");
    poll(&store, "orders", &token, None, None);
    restore(&store, &here.undo.expect("kept"), Some("orders")).expect("undone");
    assert_eq!(changes(&store, &token), REFUSED);
    poll(&store, "orders", &token, None, None);
    assert_eq!(changes(&store, &token), [None; 3]);
}

/// A panel's last words go to no log line.
#[test]
fn a_kept_state_is_in_no_log() {
    let logged = Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    logging(&logged, || {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let dynamic: Arc<dyn Clock> = clock.clone();
        let store = Store::open_local(dir.path(), dynamic).expect("open");
        draw(&store, "orders", json!({"secret": "Pferdestall"}));
        let text = export(&store, "orders");
        let here = restore_text(&store, &text, Some("orders")).expect("here");
        restore(&store, &here.undo.expect("kept"), None).expect("beside");
        drop(store);
        db(dir.path())
            .execute("UPDATE surface SET definition = '{\"Pferdestall'", [])
            .expect("edited");
        let store = open(dir.path(), &clock);
        for kept in kept(&store) {
            store
                .kept_remove(&KeptRemoveInput {
                    kept_id: Some(kept.kept_id),
                    ..KeptRemoveInput::default()
                })
                .expect("removed");
        }
    });
    let logged = String::from_utf8(logged.lock().expect("lock").clone()).expect("text");
    assert!(logged.contains("cannot be read"), "{logged}");
    assert!(!logged.contains("Pferdestall"), "{logged}");
}

/// Run `call` with everything that is logged written to `logged`.
fn logging<T>(logged: &Arc<std::sync::Mutex<Vec<u8>>>, call: impl FnOnce() -> T) -> T {
    let logged = Arc::clone(logged);
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
        .with_writer(move || Sink(Arc::clone(&logged)))
        .finish();
    tracing::subscriber::with_default(subscriber, call)
}

struct Sink(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Sink {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("lock").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// HIGH 1: invalid UTF-8, malformed JSON, wrong SQLite type, or SQL NULL in a
/// JSON-kept state's `state` column is never treated as `{}` and never allows
/// `surface_restore` (`here` or beside) to consume the damaged kept copy.
#[test]
fn unreadable_kept_state_json_is_refused_and_preserved() {
    for (label, drop_strict, sql) in [
        (
            "invalid UTF-8",
            false,
            "UPDATE kept_content SET state = CAST(x'7b22ff227d' AS TEXT)",
        ),
        (
            "malformed JSON",
            false,
            "UPDATE kept_content SET state = '{\"broken'",
        ),
        (
            "SQL NULL when raw = 0",
            false,
            "UPDATE kept_content SET state = NULL",
        ),
        (
            "wrong SQLite type (BLOB)",
            true,
            "UPDATE kept_content SET state = x'7b7d'",
        ),
        (
            "wrong SQLite type (INTEGER)",
            true,
            "UPDATE kept_content SET state = 42",
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        let _token = draw(&store, "orders", json!({"title": "precious"}));
        dismiss(&store, "orders");
        let list = kept(&store);
        assert_eq!(list.len(), 1, "{label}");
        let kept_id = list[0].kept_id.clone();
        drop(store);

        let conn = db(dir.path());
        if drop_strict {
            conn.execute_batch(
                "PRAGMA writable_schema = ON; \
                 UPDATE sqlite_master SET sql = replace(sql, ') STRICT', ')') \
                 WHERE name = 'kept_content'; \
                 PRAGMA writable_schema = RESET;",
            )
            .expect("drop strict");
        }
        conn.execute(sql, []).expect("corrupted kept_content.state");
        drop(conn);

        let store = open(dir.path(), &clock);
        let checked = check(&store, &kept_id);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "{label}: state_check must reject"
        );
        assert!(checked.saved.is_none(), "{label}: must not synthesize {{}}");
        let parts = checked.parts.expect("damaged parts reported");
        assert!(parts.state.is_none(), "{label}: parts.state must be None");
        assert!(
            parts.lost.contains(&SavedPart::State),
            "{label}: parts.lost must name State: {:?}",
            parts.lost
        );

        // Neither restore beside nor restore here may succeed or consume the kept row.
        assert_eq!(
            why_not(restore(&store, &kept_id, None)),
            Some(reason::SAVED_DAMAGED),
            "{label}: restore beside"
        );
        assert_eq!(
            why_not(restore(&store, &kept_id, Some("orders"))),
            Some(reason::SAVED_DAMAGED),
            "{label}: restore here"
        );
        assert_eq!(
            count(dir.path(), "kept"),
            1,
            "{label}: damaged kept copy must not be consumed"
        );
        assert_eq!(kept(&store).len(), 1, "{label}: kept row stays listed");
    }
}

/// Whether `word` stands anywhere in `a2ui.db`, `a2ui.db-wal`, or `a2ui.db-shm`.
fn on_disk_all(dir: &Path, word: &str) -> [bool; 3] {
    ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"].map(|file| {
        let bytes = std::fs::read(dir.join("a2ui").join(file)).unwrap_or_default();
        bytes
            .windows(word.len())
            .any(|window| window == word.as_bytes())
    })
}

/// HIGH 2: when a concurrent SQLite reader blocks `VACUUM` + WAL truncation,
/// `kept_remove` explicitly reports `erasure_pending: true` while leaving the
/// durable wipe marker pending; once the reader closes and the next store call
/// or reopen runs, physical erasure finishes, the marker clears, and zero
/// occurrences of the removed plaintext remain in `a2ui.db`, `-wal`, or `-shm`.
#[test]
fn kept_remove_reports_erasure_pending_until_readers_close_and_completes_erasure() {
    const MARKER: &str = "ASTRA-PLAINTEXT-ERASE-9981";
    let owed = |dir: &Path| -> bool {
        db(dir)
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')",
                [],
                |r| r.get(0),
            )
            .expect("meta")
    };

    for retry_via in ["kept_list", "state_patch", "reopen"] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        let token = draw(&store, "orders", json!({"title": "live"}));
        let many: Vec<String> = (0..300).map(|n| format!("{MARKER}-{n}")).collect();
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/many", json!(many)),
            )
            .expect("patched");
        dismiss(&store, "orders");
        // Clear the panel row so only the kept state holds the plaintext.
        store
            .surface_delete(Caller::Agent, surface("orders", Some(&token)))
            .expect("deleted");
        let list = kept(&store);
        assert_eq!(list.len(), 1, "{retry_via}");
        let kept_id = list[0].kept_id.clone();
        assert_ne!(
            on_disk_all(dir.path(), MARKER),
            [false; 3],
            "{retry_via}: marker is on disk while kept"
        );

        // Hold a real concurrent SQLite reader open across `kept_remove`.
        let reader = db(dir.path());
        reader
            .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
            .expect("reader holds snapshot");

        let out = store
            .kept_remove(&KeptRemoveInput {
                kept_id: Some(kept_id),
                ..KeptRemoveInput::default()
            })
            .expect("removed");
        assert_eq!(out.removed, 1, "{retry_via}");
        assert!(
            out.erasure_pending,
            "{retry_via}: must report erasure_pending while reader holds DB"
        );
        assert_eq!(
            serde_json::to_value(&out).expect("JSON"),
            json!({"removed": 1, "erasure_pending": true}),
            "{retry_via}"
        );
        assert!(owed(dir.path()), "{retry_via}: durable wipe marker stays");
        assert_eq!(count(dir.path(), "kept"), 0, "{retry_via}: row is gone");

        // Release the reader and trigger completion via the next store call or reopen.
        drop(reader);
        match retry_via {
            "kept_list" => {
                assert!(kept(&store).is_empty());
            }
            "state_patch" => {
                let other = draw(&store, "other", json!({"n": 1}));
                store
                    .state_patch(
                        Caller::Agent,
                        set("other", Some(&other), "/state/n", json!(2)),
                    )
                    .expect("patched");
            }
            "reopen" => {
                drop(store);
                let _reopened = open(dir.path(), &clock);
            }
            _ => unreachable!(),
        }

        assert!(
            !owed(dir.path()),
            "{retry_via}: durable wipe marker must clear after VACUUM + checkpoint"
        );
        assert_eq!(
            on_disk_all(dir.path(), MARKER),
            [false; 3],
            "{retry_via}: zero occurrences in a2ui.db, -wal, and -shm"
        );
    }

    // Without a concurrent reader, erasure completes immediately and omits `erasure_pending`.
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    draw(&store, "clean", json!({"secret": MARKER}));
    dismiss(&store, "clean");
    let kept_id = kept(&store)[0].kept_id.clone();
    let out = store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_id),
            ..KeptRemoveInput::default()
        })
        .expect("removed");
    assert_eq!(out.removed, 1);
    assert!(!out.erasure_pending);
    assert_eq!(
        serde_json::to_value(&out).expect("JSON"),
        json!({"removed": 1})
    );
    assert!(!owed(dir.path()));
    assert_eq!(on_disk_all(dir.path(), MARKER), [false; 3]);
}

/// HIGH 3: two simultaneous `surface_restore` (`here = true`) calls naming the
/// same `kept_id` result in exactly 1 success and 1 `a2ui_unknown_kept`
/// (`NOT_FOUND`) refusal, with only 1 `restored_over` backup and 1 revision bump.
/// Same atomicity holds for concurrent `kept_remove` of the same `kept_id`.
#[test]
fn concurrent_restore_here_consumes_kept_state_only_once() {
    use std::sync::Barrier;

    for round in 0..8 {
        let dir = tempfile::tempdir().expect("dir");
        let store = Arc::new(open(dir.path(), &ManualClock::at(T0)));
        draw(&store, "orders", json!({"n": 1}));
        let exported = export(&store, "orders");
        store
            .state_patch(Caller::Person, set("orders", None, "/state/n", json!(2)))
            .expect("patched");
        let first = restore_text(&store, &exported, Some("orders")).expect("first restore");
        let undo_id = first.undo.expect("undo kept_id");
        let rev_before = first.revision;

        let workers = 4;
        let barrier = Arc::new(Barrier::new(workers));
        let mut handles = Vec::new();
        for _ in 0..workers {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            let kept_id = undo_id.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store.surface_restore(&SurfaceRestoreInput {
                    text: None,
                    kept_id: Some(kept_id),
                    here: Some("orders".to_owned()),
                })
            }));
        }
        let mut ok_count = 0usize;
        let mut not_found_count = 0usize;
        for handle in handles {
            match handle.join().expect("thread") {
                Ok(out) => {
                    assert_eq!(out.revision, rev_before + 1, "round {round}");
                    ok_count += 1;
                }
                Err(error) => {
                    assert_eq!(error.code(), Code::NotFound, "round {round}: {error}");
                    assert_eq!(
                        error.reason(),
                        Some(reason::UNKNOWN_KEPT),
                        "round {round}: {error}"
                    );
                    not_found_count += 1;
                }
            }
        }
        assert_eq!(ok_count, 1, "round {round}: exactly one restore succeeds");
        assert_eq!(
            not_found_count,
            workers - 1,
            "round {round}: every racer gets a2ui_unknown_kept"
        );
        let backups: Vec<KeptPanel> = kept(&store)
            .into_iter()
            .filter(|k| k.why == KeptWhy::RestoredOver)
            .collect();
        assert_eq!(
            backups.len(),
            1,
            "round {round}: exactly one restored_over backup"
        );
        let live_rev = store
            .state_snapshot(Caller::Person, surface("orders", None))
            .expect("live")
            .revision;
        assert_eq!(
            live_rev,
            rev_before + 1,
            "round {round}: only one revision committed"
        );
    }

    // Concurrent `kept_remove` of the same `kept_id` also succeeds exactly once.
    for round in 0..4 {
        let dir = tempfile::tempdir().expect("dir");
        let store = Arc::new(open(dir.path(), &ManualClock::at(T0)));
        draw(&store, "orders", json!({"n": 1}));
        dismiss(&store, "orders");
        let kept_id = kept(&store)[0].kept_id.clone();
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            let kept_id = kept_id.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                store.kept_remove(&KeptRemoveInput {
                    kept_id: Some(kept_id),
                    ..KeptRemoveInput::default()
                })
            }));
        }
        let mut ok = 0;
        let mut unknown = 0;
        for handle in handles {
            match handle.join().expect("thread") {
                Ok(out) => {
                    assert_eq!(out.removed, 1, "round {round}");
                    ok += 1;
                }
                Err(error) => {
                    assert_eq!(error.code(), Code::NotFound, "round {round}: {error}");
                    assert_eq!(error.reason(), Some(reason::UNKNOWN_KEPT), "round {round}");
                    unknown += 1;
                }
            }
        }
        assert_eq!((ok, unknown), (1, 1), "round {round}");
    }
}

/// MEDIUM 5: a pre-existing `keeper:graph/v1` definition sitting right at
/// `a2uiBatchMaxBytes` without a recorded `catalog_digest` opens cleanly, but
/// reconstructing it for undo would add `catalog_digest` and exceed the bound.
/// `surface_restore(here = true)` must refuse instead of returning an unusable
/// `undo` kept_id.
#[test]
fn restore_here_refuses_when_present_panel_cannot_produce_restorable_undo() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "edge", json!({"title": "original"}));
    let small_saved = export(&store, "edge");
    drop(store);

    // Build a valid `keeper:graph/v1` definition WITHOUT `catalog_digest` whose
    // serialized length is exactly `a2uiBatchMaxBytes`.
    let bound = usize::try_from(LIMITS.batch_max_bytes).expect("bound");
    let graph_id = keeper_a2ui_api::GRAPH_CATALOG_ID;
    let text_comp = |n: usize, length: usize| {
        object(json!({"id": format!("t{n}"), "component": "Text", "text": "y".repeat(length)}))
    };
    let mut components = vec![object(
        json!({"id": "root", "component": "Column", "children": []}),
    )];
    components.extend((0..7).map(|n| text_comp(n, 8_000)));
    components.push(text_comp(7, 0));
    let stored_len = |comps: &[Map<String, Value>]| {
        json!({"catalog_id": graph_id, "components": comps})
            .to_string()
            .len()
    };
    let left = bound - stored_len(&components);
    components.pop();
    components.push(text_comp(7, left.min(8_000)));
    if left > 8_000 {
        components.push(text_comp(8, 0));
        let left = bound - stored_len(&components);
        components.pop();
        components.push(text_comp(8, left));
    }
    let at_limit_def = json!({"catalog_id": graph_id, "components": components}).to_string();
    assert_eq!(
        at_limit_def.len(),
        bound,
        "exact batch_max_bytes without digest"
    );

    db(dir.path())
        .execute(
            "UPDATE surface SET definition = ?1 WHERE surface_id = 'edge'",
            [&at_limit_def],
        )
        .expect("updated to synthetic at-limit definition without digest");

    // Reopen: the pre-existing surface opens cleanly and stays live.
    let store = open(dir.path(), &clock);
    let before = store
        .state_snapshot(Caller::Person, surface("edge", None))
        .expect("pre-existing at-limit panel opens");
    assert_eq!(before.catalog_id, graph_id);
    assert_eq!(before.state, object(json!({"title": "original"})));

    // Restore `here` must refuse with `a2ui_batch_bytes` rather than return an
    // unusable undo id, leaving the panel and kept table untouched.
    let refused = restore_text(&store, &small_saved, Some("edge"))
        .expect_err("must not replace live panel with unusable undo");
    assert_eq!(refused.reason(), Some(reason::BATCH_BYTES));
    assert_eq!(
        store
            .state_snapshot(Caller::Person, surface("edge", None))
            .expect("still live")
            .revision,
        before.revision
    );
    assert!(kept(&store).is_empty(), "no unusable undo was kept");

    // Restoring beside does not replace the live panel, so it still works.
    let beside = restore_text(&store, &small_saved, None).expect("beside succeeds");
    assert_ne!(beside.surface_id, "edge");
}

/// MEDIUM 6 (store-level): 20 dismissed panels reaching day 30 together are
/// expired before capacity trimming, so a newly deleted panel survives.
#[test]
fn expired_dismissed_panels_do_not_displace_a_newly_deleted_panel() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    for n in 0..LIMITS.kept_max_panels {
        let id = format!("old{n}");
        let token = draw(&store, &id, json!({"n": n}));
        dismiss(&store, &id);
        store
            .surface_delete(Caller::Agent, surface(&id, Some(&token)))
            .expect("cleared dismissed row");
    }
    assert_eq!(kept(&store).len(), 20);
    // Advance day by day so the clock is believed up to day 29.
    for _ in 1..30 {
        clock.advance(DAY);
        assert_eq!(kept(&store).len(), 20);
    }
    let fresh_token = draw(&store, "fresh", json!({"title": "brand new"}));
    clock.advance(DAY);
    store
        .surface_delete(Caller::Agent, surface("fresh", Some(&fresh_token)))
        .expect("deleted");
    let remaining = kept(&store);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].surface_id, "fresh");
    assert_eq!(remaining[0].why, KeptWhy::Deleted);
    assert_eq!(
        kept_state(&store, &remaining[0].kept_id),
        json!({"title": "brand new"})
    );
}

/// LOW 9: `kept_changed` prunes timestamps for deleted/evicted panels and
/// elapsed rate-limit windows so memory stays bounded.
#[test]
fn kept_changed_timestamps_are_pruned_for_gone_and_expired_panels() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);

    // Create, replace (inserting into `kept_changed`), and delete 50 panels.
    for n in 0..50 {
        let id = format!("tmp{n}");
        let token = draw(&store, &id, json!({"n": 0}));
        store
            .state_patch(
                Caller::Agent,
                set(&id, Some(&token), "/state", json!({"n": 1})),
            )
            .expect("replaced");
        assert!(store.kept_changed_len() <= 1, "step {n}");
        store
            .surface_delete(Caller::Agent, surface(&id, Some(&token)))
            .expect("deleted");
        assert_eq!(store.kept_changed_len(), 0, "pruned on delete at {n}");
    }

    // Expired rate-limit entries for still-live panels are pruned on the next keep.
    let t1 = draw(&store, "panel1", json!({"n": 0}));
    let t2 = draw(&store, "panel2", json!({"n": 0}));
    store
        .state_patch(
            Caller::Agent,
            set("panel1", Some(&t1), "/state", json!({"n": 1})),
        )
        .expect("replaced panel1");
    assert_eq!(store.kept_changed_len(), 1);
    clock.advance(LIMITS.kept_replaced_every_ms + 1);
    store
        .state_patch(
            Caller::Agent,
            set("panel2", Some(&t2), "/state", json!({"n": 1})),
        )
        .expect("replaced panel2");
    assert_eq!(
        store.kept_changed_len(),
        1,
        "expired panel1 timestamp was pruned when panel2 recorded its own"
    );
}

/// H1: for raw-stored kept states (`raw = 1`), deleting the snapshot row,
/// deleting the final delta, swapping/corrupting a blob, or clearing
/// `raw_digest` flags `state_lost = true` so `state_check` returns
/// `drawable: false` and `surface_restore` refuses without modifying the live
/// panel or consuming the kept ID.
#[test]
fn raw_kept_missing_snapshot_missing_delta_and_tampered_blob_are_refused_without_loss() {
    // (a) Deeply nested raw Undo backup with its snapshot row deleted from `kept_blob`.
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "baseline"}));
        let earlier = export(&store, "orders");
        let nested =
            |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/deep", nested(60, json!("mid"))),
            )
            .expect("patch 1");
        let deep_path = format!("/state/deep{}", "/0".repeat(60));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, &deep_path, nested(80, json!("bottom"))),
            )
            .expect("patch 2");
        let undo_id = restore_text(&store, &earlier, Some("orders"))
            .expect("restore here")
            .undo
            .expect("undo id");
        assert!(kept(&store)[0].raw, "deeply nested undo is stored raw");
        let live_before = store
            .state_snapshot(Caller::Person, surface("orders", None))
            .expect("live");

        // Delete the snapshot blob from `kept_blob`.
        db(dir.path())
            .execute("DELETE FROM kept_blob", [])
            .expect("delete snapshot blob");

        let checked = check(&store, &undo_id);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "missing raw snapshot must fail state_check"
        );
        assert!(checked.saved.is_none());
        assert!(checked
            .parts
            .expect("parts")
            .lost
            .contains(&SavedPart::State));

        assert_eq!(
            why_not(restore(&store, &undo_id, Some("orders"))),
            Some(reason::SAVED_DAMAGED)
        );
        assert_eq!(
            why_not(restore(&store, &undo_id, None)),
            Some(reason::SAVED_DAMAGED)
        );
        let live_after = store
            .state_snapshot(Caller::Person, surface("orders", None))
            .expect("still live");
        assert_eq!(live_after.state, live_before.state);
        assert_eq!(live_after.revision, live_before.revision);
        assert_eq!(count(dir.path(), "kept"), 1, "undo id must not be consumed");
    }

    // (b) Raw kept state (`KeptContent::Held`) with its final delta deleted from `kept_blob`.
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "v1"}));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("v2")),
            )
            .expect("delta 1");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("v3")),
            )
            .expect("delta 2");
        drop(store);

        // Make only the title non-UTF-8 so `Store::open` keeps it raw (`Held`)
        // with snapshot + 2 deltas; before tampering it checks drawable with "v3".
        db(dir.path())
            .execute(
                "UPDATE surface SET title = CAST(x'ff' AS TEXT) WHERE surface_id = 'orders'",
                [],
            )
            .expect("corrupt title");
        let store = open(dir.path(), &clock);
        let list = kept(&store);
        assert_eq!(list.len(), 1);
        assert!(list[0].raw);
        let kept_id = list[0].kept_id.clone();
        assert_eq!(kept_state(&store, &kept_id)["title"], "v3");
        assert_eq!(count(dir.path(), "kept_blob"), 3, "snapshot + 2 deltas");

        // Delete the final delta (`seq = 2`).
        db(dir.path())
            .execute("DELETE FROM kept_blob WHERE seq = 2", [])
            .expect("delete final delta");

        let checked = check(&store, &kept_id);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "missing final delta must be flagged state_lost"
        );
        assert!(checked.saved.is_none());
        assert!(checked
            .parts
            .expect("parts")
            .lost
            .contains(&SavedPart::State));
        assert_eq!(
            why_not(restore(&store, &kept_id, None)),
            Some(reason::SAVED_DAMAGED)
        );
        assert_eq!(count(dir.path(), "kept"), 1, "kept_id must not be consumed");
    }

    // (c) Raw kept state with a corrupted/swapped blob or missing `raw_digest`.
    for (label, sql) in [
        (
            "swapped with another valid Loro snapshot",
            format!(
                "UPDATE kept_blob SET bytes = x'{}' WHERE seq = 0",
                hex::encode(snapshot_of(json!({"title": "attacker"})))
            ),
        ),
        (
            "truncated blob bytes",
            "UPDATE kept_blob SET bytes = substr(bytes, 1, 8) WHERE seq = 0".to_owned(),
        ),
        (
            "missing raw_digest",
            "UPDATE kept_content SET raw_digest = NULL".to_owned(),
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "baseline"}));
        let earlier = export(&store, "orders");
        let nested =
            |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/deep", nested(60, json!("mid"))),
            )
            .expect("patch 1");
        let deep_path = format!("/state/deep{}", "/0".repeat(60));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, &deep_path, nested(80, json!("bottom"))),
            )
            .expect("patch 2");
        let undo_id = restore_text(&store, &earlier, Some("orders"))
            .expect("restore here")
            .undo
            .expect("undo id");
        let live_before = store
            .state_snapshot(Caller::Person, surface("orders", None))
            .expect("live");

        db(dir.path()).execute(&sql, []).expect(label);

        let checked = check(&store, &undo_id);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "{label}: state_check must reject"
        );
        assert!(checked.saved.is_none(), "{label}");
        assert_eq!(
            why_not(restore(&store, &undo_id, Some("orders"))),
            Some(reason::SAVED_DAMAGED),
            "{label}: restore here must refuse"
        );
        let live_after = store
            .state_snapshot(Caller::Person, surface("orders", None))
            .expect("live");
        assert_eq!(live_after.state, live_before.state, "{label}");
        assert_eq!(live_after.revision, live_before.revision, "{label}");
        assert_eq!(count(dir.path(), "kept"), 1, "{label}: kept_id preserved");
    }
}

/// H2 (kept path): out-of-range raw integer literals (`-9223372036854775809`,
/// `18446744073709551617`) inside `kept_content.state` are rejected by both
/// `state_check` and `surface_restore` before `serde_json` rounds them.
#[test]
fn kept_json_state_with_integers_outside_i64_is_refused() {
    for raw_state in [
        r#"{"big":-9223372036854775809}"#,
        r#"{"big":18446744073709551617}"#,
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "ok"}));
        dismiss(&store, "orders");
        let kept_id = kept(&store)[0].kept_id.clone();

        db(dir.path())
            .execute("UPDATE kept_content SET state = ?1", [raw_state])
            .expect("inject out-of-range integer");

        let checked = check(&store, &kept_id);
        assert_eq!(
            (checked.drawable, checked.reason.as_deref()),
            (false, Some(reason::SAVED_DAMAGED)),
            "{raw_state}"
        );
        assert_eq!(
            why_not(restore(&store, &kept_id, None)),
            Some(reason::SAVED_DAMAGED),
            "{raw_state}"
        );
        assert_eq!(count(dir.path(), "kept"), 1, "{raw_state}");
    }
}

/// M1: after a concurrent SQLite reader closes, follow-up `state_get`,
/// `state_export`, and a repeat `kept_remove` of the already-removed ID all
/// retry deferred erasure, clear `kept_wipe_owed`, and remove all plaintext
/// bytes from `a2ui.db`, `-wal`, and `-shm`.
#[test]
fn deferred_erasure_completes_on_state_get_state_export_and_repeat_kept_remove() {
    const MARKER: &str = "ASTRA-M1-DEFERRED-ERASE-4421";
    let owed = |dir: &Path| -> bool {
        db(dir)
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')",
                [],
                |r| r.get(0),
            )
            .expect("meta")
    };

    for follow_up in ["state_get", "state_export", "repeat_kept_remove"] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "live_other", json!({"title": "unrelated"}));
        let token = draw(&store, "orders", json!({"title": "secret"}));
        let many: Vec<String> = (0..300).map(|n| format!("{MARKER}-{n}")).collect();
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/many", json!(many)),
            )
            .expect("patched");
        dismiss(&store, "orders");
        store
            .surface_delete(Caller::Agent, surface("orders", Some(&token)))
            .expect("deleted");
        let kept_id = kept(&store)[0].kept_id.clone();
        assert_ne!(on_disk_all(dir.path(), MARKER), [false; 3], "{follow_up}");

        let reader = db(dir.path());
        reader
            .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
            .expect("reader snapshot");

        let out = store
            .kept_remove(&KeptRemoveInput {
                kept_id: Some(kept_id.clone()),
                ..KeptRemoveInput::default()
            })
            .expect("removed");
        assert!(out.erasure_pending, "{follow_up}");
        assert!(owed(dir.path()), "{follow_up}");

        drop(reader);

        match follow_up {
            "state_get" => {
                let got = store
                    .state_get(
                        Caller::Person,
                        StateGetInput {
                            surface_id: "live_other".to_owned(),
                            owner_token: None,
                            path: None,
                        },
                    )
                    .expect("state_get");
                assert_eq!(got.value, json!({"title": "unrelated"}));
            }
            "state_export" => {
                let exported = store
                    .state_export(Caller::Person, surface("live_other", None).into())
                    .expect("state_export");
                assert!(exported.text.contains("unrelated"));
            }
            "repeat_kept_remove" => {
                let err = store
                    .kept_remove(&KeptRemoveInput {
                        kept_id: Some(kept_id),
                        ..KeptRemoveInput::default()
                    })
                    .expect_err("already removed");
                assert_eq!(err.reason(), Some(reason::UNKNOWN_KEPT));
            }
            _ => unreachable!(),
        }

        assert!(
            !owed(dir.path()),
            "{follow_up}: durable wipe marker must clear"
        );
        assert_eq!(
            on_disk_all(dir.path(), MARKER),
            [false; 3],
            "{follow_up}: zero plaintext bytes on disk"
        );
    }
}

/// M2 (store-level): a dismissed kept row with missing `kept_content` claiming
/// 32 MiB never evicts a freshly deleted valid agent panel.
#[test]
fn missing_content_dismissed_row_does_not_evict_fresh_agent_deletion() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "ghost", json!({"title": "gone"}));
    dismiss(&store, "ghost");
    let ghost_id = kept(&store)[0].kept_id.clone();

    // Remove the `kept_content` row and inflate claimed `bytes` to 32 MiB.
    db(dir.path())
        .execute_batch(&format!(
            "DELETE FROM kept_content; \
             UPDATE kept SET bytes = {} WHERE kept_id = '{ghost_id}';",
            LIMITS.kept_max_bytes
        ))
        .expect("corrupt dismissed row");

    let token = draw(&store, "fresh", json!({"title": "must survive"}));
    store
        .surface_delete(Caller::Agent, surface("fresh", Some(&token)))
        .expect("deleted");

    let list = kept(&store);
    let fresh = list
        .iter()
        .find(|row| row.surface_id == "fresh")
        .expect("fresh agent deletion must survive");
    assert_eq!(fresh.why, KeptWhy::Deleted);
    assert_eq!(
        kept_state(&store, &fresh.kept_id),
        json!({"title": "must survive"})
    );
}

/// M3 (store-level): orphaned `kept_content` and `kept_blob` rows at `seq = 1`
/// and `seq = 10` do not block the next unrelated dismissal.
#[test]
fn orphaned_kept_sequences_do_not_block_unrelated_dismissal() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "orders", json!({"title": "keep me"}));

    db(dir.path())
        .execute_batch(
            "PRAGMA foreign_keys = OFF; \
             INSERT INTO kept_content (seq, definition, state) VALUES (1, '{}', '{}'); \
             INSERT INTO kept_content (seq, definition, state) VALUES (10, '{}', '{}'); \
             INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (1, 0, x'0102'); \
             INSERT INTO kept_blob (kept_seq, seq, bytes) VALUES (10, 0, x'0304');",
        )
        .expect("insert orphans");

    dismiss(&store, "orders");
    let list = kept(&store);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].surface_id, "orders");
    assert_eq!(
        kept_state(&store, &list[0].kept_id),
        json!({"title": "keep me"})
    );
}

/// M4: damaged metadata rows (such as negative `bytes`) stay removable by
/// `kept_id` and by `panel_id`, and group removal reports the exact number of
/// rows actually deleted by SQLite.
#[test]
fn damaged_metadata_rows_remain_removable_with_accurate_counts() {
    const SECRET: &str = "ASTRA-M4-NEGATIVE-BYTES-7731";

    // (a) Removing a single negative-`bytes` row by `kept_id`.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        draw(&store, "orders", json!({"secret": SECRET}));
        dismiss(&store, "orders");
        let kept_id = kept(&store)[0].kept_id.clone();

        db(dir.path())
            .execute("UPDATE kept SET bytes = -5 WHERE kept_id = ?1", [&kept_id])
            .expect("negative bytes");
        assert!(
            kept(&store).is_empty(),
            "damaged metadata hides row from list"
        );

        let out = store
            .kept_remove(&KeptRemoveInput {
                kept_id: Some(kept_id),
                ..KeptRemoveInput::default()
            })
            .expect("removable by kept_id");
        assert_eq!(out.removed, 1);
        assert_eq!(count(dir.path(), "kept"), 0);
        assert_eq!(on_disk_all(dir.path(), SECRET), [false; 3]);
    }

    // (b) Removing a single negative-`bytes` row by `panel_id`.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        draw(&store, "orders", json!({"secret": SECRET}));
        dismiss(&store, "orders");
        let panel_id = kept(&store)[0].panel_id.clone();

        db(dir.path())
            .execute(
                "UPDATE kept SET bytes = -1 WHERE panel_id = ?1",
                [&panel_id],
            )
            .expect("negative bytes");

        let out = store
            .kept_remove(&KeptRemoveInput {
                panel_id: Some(panel_id),
                ..KeptRemoveInput::default()
            })
            .expect("removable by panel_id");
        assert_eq!(out.removed, 1);
        assert_eq!(count(dir.path(), "kept"), 0);
        assert_eq!(on_disk_all(dir.path(), SECRET), [false; 3]);
    }

    // (c) Removing a panel with 1 healthy row + 1 negative-`bytes` row deletes
    //     both and reports `removed: 2`.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        draw(&store, "orders", json!({"n": 1}));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state", json!({"n": 2})),
            )
            .expect("replace 1");
        dismiss(&store, "orders");
        let list = kept(&store);
        assert_eq!(list.len(), 2);
        let panel_id = list[0].panel_id.clone();
        let damaged_id = list[1].kept_id.clone();

        db(dir.path())
            .execute(
                "UPDATE kept SET bytes = -99 WHERE kept_id = ?1",
                [&damaged_id],
            )
            .expect("negative bytes on one row");
        assert_eq!(kept(&store).len(), 1, "only healthy row is listed");

        let out = store
            .kept_remove(&KeptRemoveInput {
                panel_id: Some(panel_id),
                ..KeptRemoveInput::default()
            })
            .expect("group removal deletes both");
        assert_eq!(out.removed, 2, "must report exact transactional row count");
        assert_eq!(count(dir.path(), "kept"), 0);
    }
}

/// Build `keeper:graph/v1` components whose stored definition (with recorded
/// `catalog_digest` and without `slot`) is exactly `bytes` long.
fn graph_components_filling(bytes: usize) -> Vec<Map<String, Value>> {
    let graph_id = keeper_a2ui_api::GRAPH_CATALOG_ID;
    let digest = keeper_a2ui_api::Catalog::graph_v1()
        .expect("graph catalog")
        .digest;
    let stored_len = |comps: &[Map<String, Value>]| {
        json!({
            "catalog_id": graph_id,
            "components": comps,
            "catalog_digest": digest,
        })
        .to_string()
        .len()
    };
    let text = |n: usize, length: usize| {
        object(json!({"id": format!("t{n}"), "component": "Text", "text": "y".repeat(length)}))
    };
    let mut components = vec![object(
        json!({"id": "root", "component": "Column", "children": []}),
    )];
    components.extend((0..7).map(|n| text(n, 8_000)));
    components.push(text(7, 0));
    let left = bytes - stored_len(&components);
    components.pop();
    components.push(text(7, left.min(8_000)));
    if left > 8_000 {
        components.push(text(8, 0));
        let left = bytes - stored_len(&components);
        components.pop();
        components.push(text(8, left));
    }
    assert_eq!(stored_len(&components), bytes);
    components
}

/// M5: an exactly 65,536-byte `keeper:graph/v1` definition checks as
/// `drawable: true` (for `Restore beside`) while omitting the slotted `finder`
/// live panel from `here`, because reinstating `slot` would push its stored
/// definition past `a2uiBatchMaxBytes`.
#[test]
fn state_check_omits_slotted_here_destination_when_reinstating_slot_exceeds_batch_bytes() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store
        .surface_upsert_declared(
            Caller::Agent,
            graph_upsert("finder", Some(FINDER_SLOT)),
            &[FINDER_SLOT],
        )
        .expect("drawn slotted finder");

    let bound = usize::try_from(LIMITS.batch_max_bytes).expect("bound");
    let exact_components = graph_components_filling(bound);
    let mut file = object(serde_json::from_str(&export(&store, "finder")).expect("export JSON"));
    file.insert("components".to_owned(), json!(exact_components));
    file.remove("slot");
    file.remove("digest");
    let text = Value::Object(file).to_string();

    let checked = store
        .state_check_declared(
            &StateCheckInput {
                text: Some(text.clone()),
                kept_id: None,
            },
            &[FINDER_SLOT],
        )
        .expect("state_check");
    assert!(checked.drawable, "file itself is drawable beside");
    assert!(
        checked.here.is_empty(),
        "slotted finder must be excluded from here: {:?}",
        checked.here
    );

    let refused = store
        .surface_restore_declared(
            &SurfaceRestoreInput {
                text: Some(text.clone()),
                kept_id: None,
                here: Some("finder".to_owned()),
            },
            &[FINDER_SLOT],
        )
        .expect_err("restore here into slotted finder must refuse");
    assert_eq!(refused.reason(), Some(reason::BATCH_BYTES));

    // `Restore beside` drops the slot and succeeds; the resulting unslotted
    // copy IS eligible for `here`.
    let beside = store
        .surface_restore_declared(
            &SurfaceRestoreInput {
                text: Some(text.clone()),
                kept_id: None,
                here: None,
            },
            &[FINDER_SLOT],
        )
        .expect("restore beside succeeds");
    let checked_after = store
        .state_check_declared(
            &StateCheckInput {
                text: Some(text.clone()),
                kept_id: None,
            },
            &[FINDER_SLOT],
        )
        .expect("state_check");
    assert_eq!(
        checked_after.here,
        vec![beside.surface_id.clone()],
        "unslotted copy is eligible while slotted finder stays excluded"
    );
    store
        .surface_restore_declared(
            &SurfaceRestoreInput {
                text: Some(text),
                kept_id: None,
                here: Some(beside.surface_id),
            },
            &[FINDER_SLOT],
        )
        .expect("restore here onto unslotted copy succeeds");
}

/// LOW 1: `restore_here` and `state_check` verify 2-step counter headroom
/// (restore + immediate Undo) for both `definition_rev` and `epoch` within
/// `MAX_SAFE`. At 1 step left (`definition_rev = 9007199254740990` or
/// `epoch = 9007199252643840`), `state_check` omits the destination from `here`
/// and `restore_here` refuses without modifying the panel or returning a broken
/// Undo ID; at 2 steps left, `restore_here` succeeds and its immediate Undo
/// succeeds cleanly.
#[test]
fn restore_here_checks_counter_headroom_for_restore_and_immediate_undo() {
    const DEF_REV_ONE_LEFT: i64 = 9_007_199_254_740_990;
    const DEF_REV_TWO_LEFT: i64 = 9_007_199_254_740_989;
    const EPOCH_ONE_LEFT: i64 = 9_007_199_252_643_840;
    const EPOCH_TWO_LEFT: i64 = 9_007_199_251_595_264;

    // 1 step left: neither counter can support restore + immediate Undo.
    for (label, sql) in [
        (
            "definition_rev near MAX_SAFE",
            format!("UPDATE surface SET definition_rev = {DEF_REV_ONE_LEFT} WHERE surface_id = 'orders'"),
        ),
        (
            "epoch near MAX_SAFE",
            format!("UPDATE surface SET epoch = {EPOCH_ONE_LEFT} WHERE surface_id = 'orders'"),
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("live_now")),
            )
            .expect("patched");
        drop(store);

        db(dir.path()).execute(&sql, []).expect(label);
        let store = open(dir.path(), &clock);

        let checked = store
            .state_check(&StateCheckInput {
                text: Some(saved_text.clone()),
                kept_id: None,
            })
            .expect("state_check");
        assert!(checked.drawable, "{label}: still drawable beside");
        assert!(
            checked.here.is_empty(),
            "{label}: must omit exhausted destination from here"
        );

        let refused = restore_text(&store, &saved_text, Some("orders"))
            .expect_err("must refuse when no headroom for immediate undo");
        assert_eq!(refused.code(), Code::Internal, "{label}");
        assert_eq!(state(&store, "orders"), json!({"title": "live_now"}), "{label}");
        assert!(kept(&store).is_empty(), "{label}: no broken undo stored");

        // Restore beside still works cleanly.
        let beside = restore_text(&store, &saved_text, None).expect("beside works");
        assert_eq!(state(&store, &beside.surface_id), json!({"title": "saved"}));
    }

    // 2 steps left: restore_here succeeds AND immediate Undo succeeds cleanly!
    for (label, sql) in [
        (
            "definition_rev two steps left",
            format!("UPDATE surface SET definition_rev = {DEF_REV_TWO_LEFT} WHERE surface_id = 'orders'"),
        ),
        (
            "epoch two steps left",
            format!("UPDATE surface SET epoch = {EPOCH_TWO_LEFT} WHERE surface_id = 'orders'"),
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("live_now")),
            )
            .expect("patched");
        drop(store);

        db(dir.path()).execute(&sql, []).expect(label);
        let store = open(dir.path(), &clock);

        let checked = store
            .state_check(&StateCheckInput {
                text: Some(saved_text.clone()),
                kept_id: None,
            })
            .expect("state_check");
        assert_eq!(checked.here, vec!["orders".to_owned()], "{label}");

        let restored = restore_text(&store, &saved_text, Some("orders")).expect("restore succeeds");
        assert_eq!(state(&store, "orders"), json!({"title": "saved"}), "{label}");
        let undo_id = restored.undo.expect("undo id returned");

        // Immediate Undo must be offered in `here` and succeed cleanly.
        let undo_checked = check(&store, &undo_id);
        assert!(undo_checked.drawable, "{label}");
        assert_eq!(undo_checked.here, vec!["orders".to_owned()], "{label}");
        let undone = restore(&store, &undo_id, Some("orders")).expect("immediate undo succeeds");
        assert_eq!(state(&store, "orders"), json!({"title": "live_now"}), "{label}");
        assert_eq!(undone.undo, None, "{label}: at ceiling, no broken redo offered");
    }
}

/// MEDIUM 1 (R3): in `trim`, a damaged retained state (missing/NULL/empty/corrupt
/// `definition`, or invalid `raw_digest` on a raw Undo) ranks lowest (`-1`) and
/// is evicted before valid history when a panel exceeds `a2uiKeptMaxStates`.
#[test]
fn damaged_newest_kept_state_is_evicted_before_valid_history() {
    // (a) Missing/NULL/empty/corrupt `definition` on newest of 10 retained states.
    for (label, sql) in [
        (
            "NULL definition",
            "UPDATE kept_content SET definition = NULL WHERE seq = (SELECT MAX(seq) FROM kept)",
        ),
        (
            "empty definition",
            "UPDATE kept_content SET definition = '' WHERE seq = (SELECT MAX(seq) FROM kept)",
        ),
        (
            "corrupt JSON definition",
            "UPDATE kept_content SET definition = '{\"broken' WHERE seq = (SELECT MAX(seq) FROM kept)",
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"n": 0}));
        for n in 1..=10_i64 {
            store
                .state_patch(
                    Caller::Person,
                    set("orders", None, "/state", json!({"n": n})),
                )
                .expect("replace");
        }
        let before = kept(&store);
        assert_eq!(before.len(), 10, "{label}");
        let damaged_id = before[0].kept_id.clone();
        let oldest_valid_id = before[9].kept_id.clone();

        db(dir.path()).execute(sql, []).expect(label);

        // Keep an 11th valid state (whole-state replacement).
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state", json!({"n": 11})),
            )
            .expect("11th state");

        let after = kept(&store);
        let after_ids: Vec<&str> = after.iter().map(|k| k.kept_id.as_str()).collect();
        assert_eq!(after.len(), 10, "{label}");
        assert!(
            !after_ids.contains(&damaged_id.as_str()),
            "{label}: damaged newest entry must be evicted instead of valid history"
        );
        assert!(
            after_ids.contains(&oldest_valid_id.as_str()),
            "{label}: oldest valid state must be preserved"
        );
        for item in &after {
            let checked = check(&store, &item.kept_id);
            assert!(checked.drawable, "{label}: every surviving state is valid");
        }
    }

    // (b) Invalid `raw_digest` on newest raw Undo of 10 retained states.
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"n": 0}));
        let baseline_export = export(&store, "orders");
        for n in 1..=9_i64 {
            store
                .state_patch(
                    Caller::Person,
                    set("orders", None, "/state", json!({"n": n})),
                )
                .expect("replace");
        }
        // Make current live state deeply nested (> 120 depth) so restoring
        // `baseline_export` produces a raw (`raw = 1`) RestoredOver Undo as #10.
        let nested =
            |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/deep", nested(60, json!("mid"))),
            )
            .expect("deep 1");
        let deep_path = format!("/state/deep{}", "/0".repeat(60));
        store
            .state_patch(
                Caller::Person,
                set("orders", None, &deep_path, nested(80, json!("bottom"))),
            )
            .expect("deep 2");
        let undo_id = restore_text(&store, &baseline_export, Some("orders"))
            .expect("restore here")
            .undo
            .expect("raw undo id");

        let before = kept(&store);
        assert_eq!(before.len(), 10);
        assert_eq!(before[0].kept_id, undo_id);
        assert!(before[0].raw, "newest state must be raw Undo");
        let oldest_valid_id = before[9].kept_id.clone();

        // Tamper with `raw_digest` on the newest raw Undo entry.
        db(dir.path())
            .execute(
                "UPDATE kept_content SET raw_digest = zeroblob(32) \
                 WHERE seq = (SELECT MAX(seq) FROM kept)",
                [],
            )
            .expect("corrupt raw_digest");

        // Dismiss `orders` to keep an 11th valid state.
        dismiss(&store, "orders");

        let after = kept(&store);
        let after_ids: Vec<&str> = after.iter().map(|k| k.kept_id.as_str()).collect();
        assert_eq!(after.len(), 10);
        assert!(
            !after_ids.contains(&undo_id.as_str()),
            "raw Undo with invalid raw_digest must be evicted instead of oldest valid state"
        );
        assert!(
            after_ids.contains(&oldest_valid_id.as_str()),
            "oldest valid state must be preserved"
        );
        for item in &after {
            let checked = check(&store, &item.kept_id);
            assert!(checked.drawable, "every surviving state must be drawable");
        }
    }
}

/// MEDIUM 2 (R3): terminal counter-slot Undo eligibility is bound strictly to
/// the originating `surface_id` with unchanged post-restore state, and even on
/// the final counter transition the displaced live state is ALWAYS preserved
/// transactionally in `kept` (only omitting `undo: None` in the response).
#[test]
fn terminal_counter_slot_preserves_live_state_and_refuses_mutated_or_other_copy_undo() {
    const DEF_REV_ONE_LEFT: i64 = 9_007_199_254_740_990;
    const DEF_REV_TWO_LEFT: i64 = 9_007_199_254_740_989;
    const EPOCH_TWO_LEFT: i64 = 9_007_199_251_595_264;

    // Scenario 1: Restore with 2 epoch transitions left, make a new field edit,
    // then attempt to use the earlier Undo -> MUST be excluded from `here` and
    // refused without losing the new field edit!
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("before_restore")),
            )
            .expect("patch");
        drop(store);

        db(dir.path())
            .execute(
                &format!("UPDATE surface SET epoch = {EPOCH_TWO_LEFT} WHERE surface_id = 'orders'"),
                [],
            )
            .expect("set epoch");
        let store = open(dir.path(), &clock);

        let restored = restore_text(&store, &saved_text, Some("orders")).expect("restore 1");
        let undo_id = restored.undo.expect("undo id");

        // User makes a new field edit after restore (now only 1 epoch transition remains).
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("new_field_edit")),
            )
            .expect("field edit");

        let checked = check(&store, &undo_id);
        assert!(checked.drawable, "undo backup stays drawable beside");
        assert!(
            checked.here.is_empty(),
            "mutated terminal surface must be excluded from state_check.here: {:?}",
            checked.here
        );
        let listed_undo = kept(&store)
            .into_iter()
            .find(|k| k.kept_id == undo_id)
            .expect("undo listed");
        assert!(
            listed_undo.here.is_empty(),
            "mutated terminal surface must be excluded from kept_list.here: {:?}",
            listed_undo.here
        );

        let refused = restore(&store, &undo_id, Some("orders"))
            .expect_err("must refuse terminal Undo after intervening field edit");
        assert_eq!(refused.code(), Code::Internal);
        assert_eq!(
            state(&store, "orders"),
            json!({"title": "new_field_edit"}),
            "new field edit must not disappear"
        );
        assert_eq!(
            kept(&store).len(),
            1,
            "undo backup must stay preserved when refused"
        );
    }

    // Scenario 2: Restore an Undo backup (created from `orders`) onto a
    // DIFFERENT live copy sharing the same `panel_id` with 1 `definition_rev`
    // left -> MUST be excluded from `here` and refused without losing the
    // other copy's unique state!
    {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        let copy_id = restore_text(&store, &saved_text, None)
            .expect("beside copy")
            .surface_id;
        store
            .state_patch(
                Caller::Person,
                set(&copy_id, None, "/state/title", json!("copy_unique_state")),
            )
            .expect("edit copy");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("orders_live")),
            )
            .expect("edit orders");
        drop(store);

        db(dir.path())
            .execute(
                "UPDATE surface SET definition_rev = ?1 WHERE surface_id = ?2",
                rusqlite::params![DEF_REV_ONE_LEFT, &copy_id],
            )
            .expect("set copy definition_rev");
        let store = open(dir.path(), &clock);

        let undo_id = restore_text(&store, &saved_text, Some("orders"))
            .expect("restore on orders")
            .undo
            .expect("undo id");

        let checked = check(&store, &undo_id);
        assert_eq!(
            checked.here,
            vec!["orders".to_owned()],
            "different copy at 1 definition_rev left must be excluded from state_check.here"
        );
        let listed_undo = kept(&store)
            .into_iter()
            .find(|k| k.kept_id == undo_id)
            .expect("undo listed");
        assert_eq!(
            listed_undo.here,
            vec!["orders".to_owned()],
            "different copy at 1 definition_rev left must be excluded from kept_list.here"
        );

        let refused = restore(&store, &undo_id, Some(&copy_id))
            .expect_err("must refuse restoring orders' Undo onto different terminal copy");
        assert_eq!(refused.code(), Code::Internal);
        assert_eq!(
            state(&store, &copy_id),
            json!({"title": "copy_unique_state"}),
            "other copy's unique state must stay intact"
        );
    }

    // Scenario 3: Immediate unmodified terminal Undo on the originating surface
    // STILL succeeds (including after a restart), omits `undo: None`, AND
    // transactionally preserves the displaced live state in `kept` (refusing if
    // preservation cannot be guaranteed).
    for (label, sql, restart_before_undo) in [
        (
            "definition_rev two left (in-memory)",
            format!("UPDATE surface SET definition_rev = {DEF_REV_TWO_LEFT} WHERE surface_id = 'orders'"),
            false,
        ),
        (
            "epoch two left (across restart)",
            format!("UPDATE surface SET epoch = {EPOCH_TWO_LEFT} WHERE surface_id = 'orders'"),
            true,
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("live_now")),
            )
            .expect("patch");
        drop(store);

        db(dir.path()).execute(&sql, []).expect(label);
        let mut store = open(dir.path(), &clock);

        let undo_id = restore_text(&store, &saved_text, Some("orders"))
            .expect("restore 1")
            .undo
            .expect("undo id");
        if restart_before_undo {
            drop(store);
            store = open(dir.path(), &clock);
        }

        // If preservation cannot be guaranteed, even immediate terminal Undo refuses.
        store.keep_at_most(10);
        let blocked = restore(&store, &undo_id, Some("orders"))
            .expect_err("must refuse when displaced state cannot be preserved");
        assert_eq!(blocked.reason(), Some(reason::KEPT_BYTES), "{label}");
        assert_eq!(state(&store, "orders"), json!({"title": "saved"}), "{label}");
        store.keep_at_most(LIMITS.kept_max_bytes);

        let checked = check(&store, &undo_id);
        assert_eq!(checked.here, vec!["orders".to_owned()], "{label}");
        assert_eq!(
            kept(&store)[0].here,
            vec!["orders".to_owned()],
            "{label}: kept_list agrees with state_check"
        );

        let undone = restore(&store, &undo_id, Some("orders")).expect("immediate undo succeeds");
        assert_eq!(
            state(&store, "orders"),
            json!({"title": "live_now"}),
            "{label}"
        );
        assert_eq!(
            undone.undo, None,
            "{label}: at ceiling, response omits undo"
        );

        // Displaced live state ("saved") MUST be preserved in `kept`!
        let preserved = kept(&store);
        assert_eq!(
            preserved.len(),
            1,
            "{label}: displaced live state must be preserved transactionally in kept"
        );
        assert_eq!(preserved[0].why, KeptWhy::RestoredOver, "{label}");
        assert!(
            preserved[0].here.is_empty(),
            "{label}: at counter ceiling, preserved backup cannot overwrite here"
        );
        assert_eq!(
            kept_state(&store, &preserved[0].kept_id),
            json!({"title": "saved"}),
            "{label}: displaced state content is intact"
        );
        let beside = restore(&store, &preserved[0].kept_id, None).expect("restorable beside");
        assert_eq!(
            state(&store, &beside.surface_id),
            json!({"title": "saved"}),
            "{label}"
        );
    }
}

/// LOW 3 (R3): after a concurrent SQLite reader blocks `kept_remove` and closes,
/// both opening `state_watch` and applying a replica tombstone arrival complete
/// deferred erasure, clear `kept_wipe_owed`, and remove all plaintext from disk.
#[test]
fn deferred_erasure_completes_on_state_watch_and_replica_tombstone() {
    const MARKER: &str = "ASTRA-L3-WATCH-REPLICA-ERASE-8831";
    let owed = |dir: &Path| -> bool {
        db(dir)
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')",
                [],
                |r| r.get(0),
            )
            .expect("meta")
    };

    for follow_up in ["state_watch", "replica_tombstone"] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "live_other", json!({"title": "unrelated"}));
        let token = draw(&store, "orders", json!({"title": "secret"}));
        let many: Vec<String> = (0..300).map(|n| format!("{MARKER}-{n}")).collect();
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/many", json!(many)),
            )
            .expect("patched");
        dismiss(&store, "orders");
        store
            .surface_delete(Caller::Agent, surface("orders", Some(&token)))
            .expect("deleted");
        let kept_id = kept(&store)[0].kept_id.clone();
        assert_ne!(on_disk_all(dir.path(), MARKER), [false; 3], "{follow_up}");

        let reader = db(dir.path());
        reader
            .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
            .expect("reader snapshot");

        let out = store
            .kept_remove(&KeptRemoveInput {
                kept_id: Some(kept_id),
                ..KeptRemoveInput::default()
            })
            .expect("removed");
        assert!(out.erasure_pending, "{follow_up}");
        assert!(owed(dir.path()), "{follow_up}");

        drop(reader);

        match follow_up {
            "state_watch" => {
                let mut rx = store
                    .watch(Caller::Person, StateWatchInput::default())
                    .expect("watch");
                let opening = rx.try_recv().expect("opening batch");
                assert_eq!(opening.surface_id, "live_other");
            }
            "replica_tombstone" => {
                let (epoch, def_rev, _, _, _, _) = held(dir.path(), "live_other");
                let receipt = store.arrive(Arrival {
                    surface_id: "live_other".to_owned(),
                    remote: Remote::Surface {
                        epoch: u64::try_from(epoch).expect("u64") + (1 << 20),
                        definition_rev: u64::try_from(def_rev).expect("u64") + 1,
                        title: None,
                        definition: None,
                    },
                });
                assert_eq!(receipt, Receipt::Applied);
            }
            _ => unreachable!(),
        }

        assert!(
            !owed(dir.path()),
            "{follow_up}: durable wipe marker must clear"
        );
        assert_eq!(
            on_disk_all(dir.path(), MARKER),
            [false; 3],
            "{follow_up}: zero plaintext bytes on disk"
        );
    }
}

/// LOW 4 (R3): a retained parent row at `seq = i64::MAX` does not exhaust the
/// sequence counter or block an unrelated dismissal; sequences compact
/// transactionally (`1..=n`) in ascending order while keeping all `kept_content`
/// and `kept_blob` children intact and foreign-key valid.
#[test]
fn kept_sequence_at_i64_max_compacts_and_allows_unrelated_dismissal() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);

    // 1. JSON kept state (older).
    draw(&store, "first", json!({"title": "first_json"}));
    dismiss(&store, "first");

    // 2. Raw kept state with `kept_blob` (newer).
    draw(&store, "second", json!({"title": "second_base"}));
    let second_export = export(&store, "second");
    let nested = |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
    store
        .state_patch(
            Caller::Person,
            set("second", None, "/state/deep", nested(60, json!("mid"))),
        )
        .expect("deep 1");
    let deep_path = format!("/state/deep{}", "/0".repeat(60));
    store
        .state_patch(
            Caller::Person,
            set("second", None, &deep_path, nested(80, json!("bottom"))),
        )
        .expect("deep 2");
    let raw_undo_id = restore_text(&store, &second_export, Some("second"))
        .expect("restore here")
        .undo
        .expect("raw undo");
    let expected_raw_state = kept_state(&store, &raw_undo_id);

    // Move the newest retained row (with `kept_content` and `kept_blob`) to `seq = i64::MAX`.
    let conn = db(dir.path());
    let old_max: i64 = conn
        .query_row("SELECT MAX(seq) FROM kept", [], |r| r.get(0))
        .expect("max seq");
    conn.execute_batch("PRAGMA foreign_keys = OFF;")
        .expect("fk off");
    conn.execute(
        "UPDATE kept SET seq = ?1 WHERE seq = ?2",
        rusqlite::params![i64::MAX, old_max],
    )
    .expect("bump kept seq");
    conn.execute(
        "UPDATE kept_content SET seq = ?1 WHERE seq = ?2",
        rusqlite::params![i64::MAX, old_max],
    )
    .expect("bump kept_content seq");
    conn.execute(
        "UPDATE kept_blob SET kept_seq = ?1 WHERE kept_seq = ?2",
        rusqlite::params![i64::MAX, old_max],
    )
    .expect("bump kept_blob kept_seq");
    drop(conn);

    // Now dismiss an unrelated panel — must succeed instead of failing with INTERNAL.
    draw(&store, "third", json!({"title": "unrelated_third"}));
    dismiss(&store, "third");

    let list = kept(&store);
    assert_eq!(list.len(), 3);
    // Newest first: third, second (raw undo), first (json).
    let order: Vec<&str> = list.iter().map(|k| k.surface_id.as_str()).collect();
    assert_eq!(order, ["third", "second", "first"]);
    assert_eq!(
        kept_state(&store, &list[0].kept_id),
        json!({"title": "unrelated_third"})
    );
    assert_eq!(kept_state(&store, &list[1].kept_id), expected_raw_state);
    assert_eq!(
        kept_state(&store, &list[2].kept_id),
        json!({"title": "first_json"})
    );

    // Foreign keys and compacted sequences are completely clean.
    let conn = db(dir.path());
    let fk_errors: i64 = conn
        .query_row("SELECT COUNT(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .expect("fk check");
    assert_eq!(fk_errors, 0, "no foreign key violations after compaction");
    let seqs: Vec<i64> = conn
        .prepare("SELECT seq FROM kept ORDER BY seq ASC")
        .expect("prep")
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("seqs");
    assert_eq!(seqs, [1, 2, 3]);
}

/// LOW 5 (R3): `kept_list.here` uses the same `plan_restore_here` eligibility
/// check as `state_check.here`, so it excludes a slotted live panel for an
/// at-limit 65,536-byte retained definition and excludes any destination when
/// the retained definition is missing or damaged.
#[test]
fn kept_list_here_matches_state_check_for_slotted_limit_and_damaged_definition() {
    // (a) 65,536-byte retained `keeper:graph/v1` definition with a slotted live panel.
    {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        store
            .surface_upsert_declared(
                Caller::Agent,
                graph_upsert("finder", Some(FINDER_SLOT)),
                &[FINDER_SLOT],
            )
            .expect("drawn slotted finder");

        let bound = usize::try_from(LIMITS.batch_max_bytes).expect("bound");
        let exact_components = graph_components_filling(bound);
        let mut file =
            object(serde_json::from_str(&export(&store, "finder")).expect("export JSON"));
        file.insert("components".to_owned(), json!(exact_components));
        file.remove("slot");
        file.remove("digest");
        let text = Value::Object(file).to_string();

        // Restore beside (unslotted) and dismiss it so the 65,536-byte definition
        // becomes a valid retained kept entry sharing `finder`'s `panel_id`.
        let temp_copy = store
            .surface_restore_declared(
                &SurfaceRestoreInput {
                    text: Some(text.clone()),
                    kept_id: None,
                    here: None,
                },
                &[FINDER_SLOT],
            )
            .expect("restore beside")
            .surface_id;
        dismiss(&store, &temp_copy);

        let list = store
            .kept_list(&KeptListInput::default())
            .expect("kept_list")
            .kept;
        assert_eq!(list.len(), 1);
        let kept_id = list[0].kept_id.clone();

        let checked = store
            .state_check_declared(
                &StateCheckInput {
                    text: None,
                    kept_id: Some(kept_id.clone()),
                },
                &[FINDER_SLOT],
            )
            .expect("state_check");
        assert!(checked.drawable, "retained state is drawable beside");
        assert!(
            checked.here.is_empty(),
            "state_check excludes slotted finder: {:?}",
            checked.here
        );
        assert_eq!(
            list[0].here, checked.here,
            "kept_list.here must agree with state_check.here and exclude slotted finder"
        );

        // Restoring an unslotted copy beside makes ONLY that copy eligible in both.
        let unslotted_copy = store
            .surface_restore_declared(
                &SurfaceRestoreInput {
                    text: None,
                    kept_id: Some(kept_id.clone()),
                    here: None,
                },
                &[FINDER_SLOT],
            )
            .expect("restore beside")
            .surface_id;
        let list_after = store
            .kept_list(&KeptListInput::default())
            .expect("kept_list")
            .kept;
        let checked_after = store
            .state_check_declared(
                &StateCheckInput {
                    text: None,
                    kept_id: Some(kept_id),
                },
                &[FINDER_SLOT],
            )
            .expect("state_check");
        assert_eq!(checked_after.here, vec![unslotted_copy.clone()]);
        assert_eq!(list_after[0].here, vec![unslotted_copy]);
    }

    // (b) Missing or corrupt retained `definition`: `kept_list.here` must be empty.
    for (label, sql) in [
        (
            "NULL definition",
            "UPDATE kept_content SET definition = NULL",
        ),
        (
            "corrupt definition",
            "UPDATE kept_content SET definition = '{\"broken'",
        ),
        ("deleted kept_content", "DELETE FROM kept_content"),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        draw(&store, "orders", json!({"title": "live"}));
        dismiss(&store, "orders");
        let before = kept(&store);
        assert_eq!(before.len(), 1, "{label}");
        assert_eq!(
            before[0].here,
            vec!["orders".to_owned()],
            "{label}: eligible before corruption"
        );

        db(dir.path()).execute(sql, []).expect(label);

        let after = kept(&store);
        assert_eq!(after.len(), 1, "{label}");
        let checked = check(&store, &after[0].kept_id);
        assert!(!checked.drawable, "{label}");
        assert!(checked.here.is_empty(), "{label}");
        assert!(
            after[0].here.is_empty(),
            "{label}: kept_list.here must not advertise destination for damaged definition: {:?}",
            after[0].here
        );
    }
}

/// LOW 6 (R3): an older dev v7 database whose `kept_content` lacks
/// `raw_has_snapshot`, `raw_delta_count`, and `raw_digest` opens cleanly,
/// adds the missing columns, reads pre-existing valid JSON kept states, and
/// safely refuses integrity-less raw states as `a2ui_saved_damaged`.
#[test]
fn older_v7_db_without_raw_integrity_columns_upgrades_and_reads_safely() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "json_panel", json!({"title": "kept_json"}));
    dismiss(&store, "json_panel");
    let json_kept_id = kept(&store)[0].kept_id.clone();

    draw(&store, "raw_panel", json!({"title": "kept_raw_base"}));
    let raw_export = export(&store, "raw_panel");
    let nested = |depth: usize, inside: Value| (0..depth).fold(inside, |inside, _| json!([inside]));
    store
        .state_patch(
            Caller::Person,
            set("raw_panel", None, "/state/deep", nested(60, json!("mid"))),
        )
        .expect("deep 1");
    let deep_path = format!("/state/deep{}", "/0".repeat(60));
    store
        .state_patch(
            Caller::Person,
            set("raw_panel", None, &deep_path, nested(80, json!("bottom"))),
        )
        .expect("deep 2");
    let raw_kept_id = restore_text(&store, &raw_export, Some("raw_panel"))
        .expect("restore here")
        .undo
        .expect("raw undo");
    drop(store);

    // Rebuild `kept_content` in the older dev v7 shape (only `seq`, `definition`, `state`).
    crate::sqlite::back_to(7, dir.path());
    let conn = db(dir.path());
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF; \
         CREATE TABLE kept_content_old ( \
             seq INTEGER PRIMARY KEY REFERENCES kept ON DELETE CASCADE, \
             definition TEXT, \
             state TEXT \
         ) STRICT; \
         INSERT INTO kept_content_old (seq, definition, state) \
             SELECT seq, definition, state FROM kept_content; \
         DROP TABLE kept_content; \
         ALTER TABLE kept_content_old RENAME TO kept_content;",
    )
    .expect("downgrade kept_content to earlier dev v7");
    drop(conn);

    // Reopening must upgrade `kept_content` cleanly without error.
    let store = open(dir.path(), &clock);

    // Pre-existing valid JSON kept state stays readable and restorable.
    let json_checked = check(&store, &json_kept_id);
    assert_eq!((json_checked.drawable, json_checked.reason), (true, None));
    assert_eq!(
        json_checked.saved.expect("saved").state,
        object(json!({"title": "kept_json"}))
    );
    let restored_json = restore(&store, &json_kept_id, None).expect("restore JSON beside");
    assert_eq!(
        state(&store, &restored_json.surface_id),
        json!({"title": "kept_json"})
    );

    // Pre-existing raw kept state without integrity metadata is safely refused
    // as `a2ui_saved_damaged` (no SQLite `no such column` failure).
    let raw_checked = check(&store, &raw_kept_id);
    assert_eq!(
        (raw_checked.drawable, raw_checked.reason.as_deref()),
        (false, Some(reason::SAVED_DAMAGED))
    );
    assert!(raw_checked.saved.is_none());
    assert!(raw_checked
        .parts
        .expect("parts")
        .lost
        .contains(&SavedPart::State));
    assert_eq!(
        why_not(restore(&store, &raw_kept_id, None)),
        Some(reason::SAVED_DAMAGED)
    );
}

/// MEDIUM 1 (R4): `trim` uses the real `Definition` deserializer and shared
/// lossless `/state` validator, so all 5 damaged-JSON shapes refused by
/// `state_check` (unpaired Unicode surrogate, excessive JSON nesting,
/// non-object component, numeric `slot`, and `null` object member in `/state`)
/// are demoted and evicted before valid history.
#[test]
fn damaged_json_all_five_cases_evicted_before_valid_history() {
    let deep_def = format!(
        r#"{{"catalog_id":"keeper:a2ui/v1","components":[{{"id":"root","component":"Text","text":{0}"x"{1}}}]}}"#,
        "[".repeat(140),
        "]".repeat(140)
    );
    let deep_state = format!(r#"{{"n":{0}1{1}}}"#, "[".repeat(140), "]".repeat(140));
    let cases: [(&str, &str, String); 8] = [
        (
            "unpaired surrogate in definition",
            "definition",
            r#"{"catalog_id":"keeper:a2ui/v1","components":[{"id":"root","component":"Text","text":"\uD800"}]}"#
                .to_owned(),
        ),
        (
            "unpaired surrogate in state",
            "state",
            r#"{"n":"\uD800"}"#.to_owned(),
        ),
        ("excessive JSON nesting in definition", "definition", deep_def),
        ("excessive JSON nesting in state", "state", deep_state),
        (
            "non-object component in definition.components",
            "definition",
            r#"{"catalog_id":"keeper:a2ui/v1","components":[123]}"#.to_owned(),
        ),
        (
            "numeric slot in definition",
            "definition",
            r#"{"catalog_id":"keeper:a2ui/v1","components":[{"id":"root","component":"Text","text":"ok"}],"slot":42}"#
                .to_owned(),
        ),
        (
            "top-level null object member in state",
            "state",
            r#"{"n":10,"broken":null}"#.to_owned(),
        ),
        (
            "nested null object member in state",
            "state",
            r#"{"n":10,"nested":{"broken":null}}"#.to_owned(),
        ),
    ];

    for (label, column, payload) in cases {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"n": 0}));
        for n in 1..=10_i64 {
            store
                .state_patch(
                    Caller::Person,
                    set("orders", None, "/state", json!({"n": n})),
                )
                .expect("replace");
        }
        let before = kept(&store);
        assert_eq!(before.len(), 10, "{label}");
        let damaged_id = before[0].kept_id.clone();
        let valid_ids: Vec<String> = before[1..].iter().map(|k| k.kept_id.clone()).collect();
        assert_eq!(valid_ids.len(), 9, "{label}");

        // Corrupt the 10th (newest) retained state.
        let sql = format!(
            "UPDATE kept_content SET {column} = ?1 WHERE seq = (SELECT MAX(seq) FROM kept)"
        );
        db(dir.path())
            .execute(&sql, rusqlite::params![payload])
            .expect(label);

        // Confirm `state_check` refuses the damaged entry before the 11th keep.
        let damaged_check = check(&store, &damaged_id);
        assert!(
            !damaged_check.drawable,
            "{label}: damaged 10th entry must be refused by state_check"
        );
        assert_eq!(
            damaged_check.reason.as_deref(),
            Some(reason::SAVED_DAMAGED),
            "{label}"
        );

        // Keep an 11th valid state -> the damaged 10th entry must be evicted first,
        // leaving all 9 earlier valid states + the new 11th valid state intact.
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state", json!({"n": 11})),
            )
            .expect("11th valid state");

        let after = kept(&store);
        let after_ids: Vec<&str> = after.iter().map(|k| k.kept_id.as_str()).collect();
        assert_eq!(after.len(), 10, "{label}");
        assert!(
            !after_ids.contains(&damaged_id.as_str()),
            "{label}: damaged entry must be evicted before valid history"
        );
        for valid_id in &valid_ids {
            assert!(
                after_ids.contains(&valid_id.as_str()),
                "{label}: valid state {valid_id} must survive"
            );
        }
        for item in &after {
            let checked = check(&store, &item.kept_id);
            assert!(
                checked.drawable,
                "{label}: every surviving retained state must be drawable"
            );
        }
    }
}

/// MEDIUM 2 (R4): deterministic multi-threaded reproduction of the exact 5-step
/// ABA sequence on `erasure_pending`:
/// 1. Failure 1 marks gen 1.
/// 2. Retry A observes gen 1, finishes SQLite wipe, and pauses before clearing.
/// 3. Retry B completes and clears gen 1.
/// 4. New failure marks gen 2 (leaving secret B plaintext on disk).
/// 5. Retry A wakes up and attempts to clear gen 1 -> `erasure_pending` MUST
///    remain `true`, and a subsequent retry completes the physical wipe.
#[test]
fn erasure_pending_aba_race_never_clears_newer_failure_and_completes_wipe() {
    use std::collections::VecDeque;
    use std::sync::{Condvar, Mutex};

    use keeper_a2ui_api::{
        Change, Floors, KeptRow, KeptWhole, PortError, RemoteCallback, StateBackend, StoredSurface,
        TypedOwner,
    };

    const MARKER_A: &str = "ASTRA-R4-ABA-SECRET-A-9101";
    const MARKER_B: &str = "ASTRA-R4-ABA-SECRET-B-9202";

    #[derive(Clone, Copy)]
    enum WipeStep {
        PassThrough,
        Fail,
        WipeThenWaitForRelease,
    }

    struct WipeControl {
        state: Mutex<WipeControlState>,
        cvar: Condvar,
    }

    struct WipeControlState {
        steps: VecDeque<WipeStep>,
        retry_a_wiped: bool,
        release_retry_a: bool,
    }

    struct ScriptedWipeBackend {
        inner: crate::LocalSqliteBackend,
        control: Arc<WipeControl>,
    }

    impl StateBackend for ScriptedWipeBackend {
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
        fn surface_typed_raw(&self, surface_id: &str) -> Result<Vec<Option<String>>, PortError> {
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
            self.inner.remove_kept_of_guarded(panel_id, owner, guard)
        }
        fn wipe(&self, now_ms: u64) -> Result<(), PortError> {
            let step = {
                let mut guard = self.control.state.lock().expect("lock");
                guard.steps.pop_front().unwrap_or(WipeStep::PassThrough)
            };
            match step {
                WipeStep::PassThrough => self.inner.wipe(now_ms),
                WipeStep::Fail => Err(PortError::Storage("simulated busy reader".to_owned())),
                WipeStep::WipeThenWaitForRelease => {
                    self.inner.wipe(now_ms)?;
                    let mut guard = self.control.state.lock().expect("lock");
                    guard.retry_a_wiped = true;
                    self.control.cvar.notify_all();
                    while !guard.release_retry_a {
                        guard = self.control.cvar.wait(guard).expect("wait");
                    }
                    Ok(())
                }
            }
        }
        fn set_aside(&self, surface_ids: &[String]) {
            self.inner.set_aside(surface_ids);
        }
        fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
            self.inner.commit(changes)
        }
        fn commit_guarded(
            &self,
            changes: &[Change],
            guard: &dyn Fn() -> Result<(), PortError>,
        ) -> Result<(), PortError> {
            self.inner.commit_guarded(changes, guard)
        }
        fn commit_arrival(&self, changes: &[Change]) -> Result<(), PortError> {
            self.inner.commit_arrival(changes)
        }
        fn on_remote(&self, callback: RemoteCallback) {
            self.inner.on_remote(callback);
        }
    }

    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let control = Arc::new(WipeControl {
        state: Mutex::new(WipeControlState {
            // Opening wipe passes through cleanly.
            steps: VecDeque::from([WipeStep::PassThrough]),
            retry_a_wiped: false,
            release_retry_a: false,
        }),
        cvar: Condvar::new(),
    });
    let inner = crate::LocalSqliteBackend::open(dir.path()).expect("sqlite");
    let backend = Box::new(ScriptedWipeBackend {
        inner,
        control: Arc::clone(&control),
    });
    let store = Arc::new(Store::open(backend, clock).expect("open"));
    assert!(!store.has_erasure_pending());

    // Create two kept states carrying distinct on-disk markers.
    for (id, marker) in [("secret_a", MARKER_A), ("secret_b", MARKER_B)] {
        let token = draw(&store, id, json!({"title": "init"}));
        let many: Vec<String> = (0..200).map(|n| format!("{marker}-{n}")).collect();
        store
            .state_patch(Caller::Person, set(id, None, "/state/many", json!(many)))
            .expect("patch");
        dismiss(&store, id);
        store
            .surface_delete(Caller::Agent, surface(id, Some(&token)))
            .expect("delete");
    }
    let list = kept(&store);
    let kept_a = list
        .iter()
        .find(|k| k.surface_id == "secret_a")
        .expect("secret_a")
        .kept_id
        .clone();
    let kept_b = list
        .iter()
        .find(|k| k.surface_id == "secret_b")
        .expect("secret_b")
        .kept_id
        .clone();
    assert_ne!(on_disk_all(dir.path(), MARKER_B), [false; 3]);

    // Step 1: Failure 1 marks gen 1 via `kept_remove(kept_a)`.
    {
        let mut guard = control.state.lock().expect("lock");
        guard.steps.push_back(WipeStep::Fail);
    }
    let removed_a = store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_a),
            ..KeptRemoveInput::default()
        })
        .expect("remove a");
    assert!(removed_a.erasure_pending);
    assert!(store.has_erasure_pending());

    // Step 2: Retry A observes gen 1, finishes SQLite wipe, and pauses before
    // returning `Ok(())` to `clear_erasure_pending`.
    {
        let mut guard = control.state.lock().expect("lock");
        guard.steps.push_back(WipeStep::WipeThenWaitForRelease);
    }
    let store_a = Arc::clone(&store);
    let retry_a = std::thread::spawn(move || store_a.retry_erasure());
    {
        let mut guard = control.state.lock().expect("lock");
        while !guard.retry_a_wiped {
            guard = control.cvar.wait(guard).expect("wait retry A");
        }
    }

    // Step 3: Retry B completes and clears gen 1.
    {
        let mut guard = control.state.lock().expect("lock");
        guard.steps.push_back(WipeStep::PassThrough);
    }
    store.retry_erasure();
    assert!(!store.has_erasure_pending(), "Retry B cleared gen 1");

    // Step 4: New failure marks gen 2 while removing `kept_b` (leaving MARKER_B
    // on disk and `kept_wipe_owed` set in SQLite).
    {
        let mut guard = control.state.lock().expect("lock");
        guard.steps.push_back(WipeStep::Fail);
    }
    let removed_b = store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(kept_b),
            ..KeptRemoveInput::default()
        })
        .expect("remove b");
    assert!(removed_b.erasure_pending);
    assert!(store.has_erasure_pending(), "gen 2 failure marked pending");

    // Step 5: Release Retry A so it attempts `clear_erasure_pending(gen 1)`.
    {
        let mut guard = control.state.lock().expect("lock");
        guard.release_retry_a = true;
        control.cvar.notify_all();
    }
    retry_a.join().expect("retry A thread");

    assert!(
        store.has_erasure_pending(),
        "ABA race: stale Retry A from gen 1 must NOT clear gen 2 failure"
    );

    // Subsequent retry completes the physical wipe and removes MARKER_B from disk.
    {
        let mut guard = control.state.lock().expect("lock");
        guard.steps.push_back(WipeStep::PassThrough);
    }
    store.retry_erasure();
    assert!(!store.has_erasure_pending());
    let owed: bool = db(dir.path())
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM meta WHERE key = 'kept_wipe_owed')",
            [],
            |r| r.get(0),
        )
        .expect("meta");
    assert!(!owed, "durable wipe marker cleared after gen 2 retry");
    assert_eq!(
        on_disk_all(dir.path(), MARKER_B),
        [false; 3],
        "zero plaintext bytes of secret B left on disk"
    );
}

/// LOW 3 (R4): starting a live panel at `revision = i64::MAX as u64` with 2
/// counter transitions left, restoring in place persists `i64::MIN` in both
/// `surface.revision` and `kept_content.undo_revision`; after reopening `Store`,
/// `undo_revision` decodes bit-preservingly via `from_sql`, both
/// `state_check.here` and `kept_list.here` still include the surface, and
/// immediate terminal Undo succeeds.
#[test]
fn terminal_undo_persists_across_reopen_at_i64_max_revision_boundary() {
    const DEF_REV_TWO_LEFT: i64 = 9_007_199_254_740_989;
    const EPOCH_TWO_LEFT: i64 = 9_007_199_251_595_264;
    let boundary_rev = u64::try_from(i64::MAX).expect("i64::MAX fits u64");

    for (label, sql) in [
        (
            "definition_rev two left at revision i64::MAX",
            format!(
                "UPDATE surface SET definition_rev = {DEF_REV_TWO_LEFT}, revision = {} \
                 WHERE surface_id = 'orders'",
                i64::MAX
            ),
        ),
        (
            "epoch two left at revision i64::MAX",
            format!(
                "UPDATE surface SET epoch = {EPOCH_TWO_LEFT}, revision = {} \
                 WHERE surface_id = 'orders'",
                i64::MAX
            ),
        ),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        draw(&store, "orders", json!({"title": "saved"}));
        let saved_text = export(&store, "orders");
        store
            .state_patch(
                Caller::Person,
                set("orders", None, "/state/title", json!("live_now")),
            )
            .expect("patch");
        drop(store);

        db(dir.path()).execute(&sql, []).expect(label);
        let store = open(dir.path(), &clock);

        let restored = restore_text(&store, &saved_text, Some("orders")).expect("restore in place");
        assert_eq!(restored.revision, boundary_rev + 1, "{label}");
        let undo_id = restored.undo.expect("undo id");

        // Confirm both `surface.revision` and `kept_content.undo_revision` sit at
        // SQLite `i64::MIN` (the bit-preserving representation of `i64::MAX + 1`).
        let conn = db(dir.path());
        let stored_surface_rev: i64 = conn
            .query_row(
                "SELECT revision FROM surface WHERE surface_id = 'orders'",
                [],
                |r| r.get(0),
            )
            .expect("surface revision");
        let stored_undo_rev: i64 = conn
            .query_row(
                "SELECT c.undo_revision FROM kept k \
                 JOIN kept_content c ON c.seq = k.seq WHERE k.kept_id = ?1",
                [&undo_id],
                |r| r.get(0),
            )
            .expect("undo revision");
        assert_eq!(stored_surface_rev, i64::MIN, "{label}");
        assert_eq!(stored_undo_rev, i64::MIN, "{label}");
        drop(conn);

        // Reopen `Store` from disk: persisted `undo_revision = i64::MIN` must
        // decode back to `i64::MAX as u64 + 1` matching `SurfaceRow.revision`.
        drop(store);
        let store = open(dir.path(), &clock);

        let checked = check(&store, &undo_id);
        assert!(checked.drawable, "{label}");
        assert_eq!(
            checked.here,
            vec!["orders".to_owned()],
            "{label}: state_check.here must still include orders after reopen"
        );
        let listed = kept(&store);
        assert_eq!(listed.len(), 1, "{label}");
        assert_eq!(listed[0].kept_id, undo_id, "{label}");
        assert_eq!(
            listed[0].here,
            vec!["orders".to_owned()],
            "{label}: kept_list.here must still include orders after reopen"
        );

        let undone = restore(&store, &undo_id, Some("orders"))
            .expect("immediate terminal undo must succeed after reopen");
        assert_eq!(undone.revision, boundary_rev + 2, "{label}");
        assert_eq!(
            undone.undo, None,
            "{label}: at counter ceiling, undo omitted"
        );
        assert_eq!(
            state(&store, "orders"),
            json!({"title": "live_now"}),
            "{label}"
        );
        // Displaced live state ("saved") is preserved transactionally in `kept`.
        let preserved = kept(&store);
        assert_eq!(preserved.len(), 1, "{label}");
        assert_eq!(
            kept_state(&store, &preserved[0].kept_id),
            json!({"title": "saved"}),
            "{label}"
        );
    }
}

/// Story 3.3 walk (steps 2 & 3): compare two kept states against live Rust `state_check`
/// (exact parity with JS `state-marks.ts`), then dismiss, restart (`Store::open_local_with_owner`),
/// and restore both beside and in place with typed text returning for the signed-in account.
#[test]
fn story_33_walk_compare_kept_states_and_restore_across_reopen() {
    use keeper_a2ui_api::op::{TypedGetInput, TypedKeepInput};
    use keeper_a2ui_api::{OwnerProvider, OwnerSnapshot, TypedOwner};

    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let owner: OwnerProvider =
        Arc::new(|| OwnerSnapshot::new(TypedOwner::paired("https://hq.example", "reader_a"), 1));
    let reopen = |clock: &Arc<ManualClock>, owner: &OwnerProvider| -> Store {
        let clock: Arc<dyn Clock> = clock.clone();
        Store::open_local_with_owner(dir.path(), clock, owner.clone()).expect("open store")
    };

    let store = reopen(&clock, &owner);
    let mut drawn = upsert("orders");
    drawn.components = vec![
        object(
            json!({"id": "root", "component": "Column", "children": ["heading", "note", "send"]}),
        ),
        object(json!({"id": "heading", "component": "Text", "text": {"@path": "/state/title"}})),
        object(json!({
            "id": "note",
            "component": "TextField",
            "label": "Field note",
            "value": {"@path": "/draft/note"}
        })),
        object(json!({
            "id": "send",
            "component": "Button",
            "label": "Send",
            "action": {"event": {"name": "send"}}
        })),
    ];
    drawn.state = Some(object(json!({
        "title": "Ferry",
        "seats": {"a/b": 2, "free": [1, 2, 3]},
        "gone": {"x": 1, "y": {}},
    })));
    let token = store
        .surface_upsert(Caller::Agent, drawn.clone())
        .expect("drawn")
        .owner_token
        .expect("token");

    // Person types text and keeps state k1.
    let turn = store
        .typed_get(TypedGetInput {
            surface_id: "orders".to_owned(),
        })
        .expect("turn")
        .turn;
    let typed = object(json!({"/draft/note": "Bring binoculars"}));
    store
        .typed_keep(TypedKeepInput {
            surface_id: "orders".to_owned(),
            typed: typed.clone(),
            turn,
        })
        .expect("typed kept");
    let k1 = keep(&store, "orders").expect("k1").kept_id;

    // Identical live state + typed text -> 0 values differ, drawing_differs = false.
    let same = check(&store, &k1);
    let same_now = same
        .now
        .iter()
        .find(|one| one.surface_id == "orders")
        .expect("orders now");
    assert_eq!(same_now.values_differ, 0);
    assert!(!same_now.drawing_differs);
    assert!(!same_now.title_differs);

    // Agent redraws title, components, and the exact Step 2 comparison state (6 differing values).
    clock.advance(1_000);
    drawn.owner_token = Some(token);
    drawn.title = Some("Orders later".to_owned());
    drawn.components[0] =
        object(json!({"id": "root", "component": "Column", "children": ["heading", "note"]}));
    drawn.components.pop();
    drawn.state = Some(object(json!({
        "title": "Ferry",
        "seats": {"a/b": "two", "free": [1, 2]},
        "come": [true, {}],
    })));
    store.surface_upsert(Caller::Agent, drawn).expect("redrawn");

    let diff = check(&store, &k1);
    let diff_now = diff
        .now
        .iter()
        .find(|one| one.surface_id == "orders")
        .expect("orders diff");
    assert_eq!(diff_now.values_differ, 6);
    assert!(diff_now.drawing_differs);
    assert!(diff_now.title_differs);

    // Dismiss the panel, then simulate a full restart.
    clock.advance(1_000);
    dismiss(&store, "orders");
    drop(store);

    let store = reopen(&clock, &owner);
    let list = kept(&store);
    let dismissed = list
        .iter()
        .find(|one| one.why == KeptWhy::Dismissed)
        .expect("dismissed copy survives restart");
    assert!(dismissed.has_typed);
    assert!(list.iter().any(|one| one.kept_id == k1 && one.has_typed));

    // Step 3a: restore k1 beside after restart -> restored copy refuses actions + typed text intact.
    let beside = restore(&store, &k1, None).expect("restore beside");
    assert_ne!(beside.surface_id, "orders");
    let refused = store.action_emit(ActionEmitInput {
        surface_id: beside.surface_id.clone(),
        action_id: "01J00000000000000000000991".to_owned(),
        source_component_id: "send".to_owned(),
        event: "send".to_owned(),
        context: Map::new(),
        turn: None,
    });
    assert_eq!(why_not(refused), Some(reason::RESTORED));
    assert_eq!(
        state(&store, &beside.surface_id),
        json!({
            "title": "Ferry",
            "seats": {"a/b": 2, "free": [1, 2, 3]},
            "gone": {"x": 1, "y": {}},
        })
    );
    let beside_typed = store
        .typed_get(TypedGetInput {
            surface_id: beside.surface_id.clone(),
        })
        .expect("beside typed");
    assert_eq!(beside_typed.typed, typed);

    // Step 3b: restore the dismissed panel in its place after restart -> brings `orders` back with typed text.
    let in_place = restore(&store, &dismissed.kept_id, Some("orders")).expect("restore here");
    assert_eq!(in_place.surface_id, "orders");
    assert_eq!(
        state(&store, "orders"),
        json!({
            "title": "Ferry",
            "seats": {"a/b": "two", "free": [1, 2]},
            "come": [true, {}],
        })
    );
    let live_typed = store
        .typed_get(TypedGetInput {
            surface_id: "orders".to_owned(),
        })
        .expect("orders typed");
    assert_eq!(live_typed.typed, typed);
}
