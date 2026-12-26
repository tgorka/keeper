//! The last states keeper keeps by itself, and restoring in the place of a panel
//! (D-125), against a real `a2ui.db`: every way a panel goes, what cannot be
//! read, what leaves the disk, `here` and its undo, and the agent that has not
//! heard of it yet. The ways of another device are in `sync/kept.rs`.

use std::path::Path;
use std::sync::Arc;

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptPanel, KeptRemoveInput, SavedPart,
    StateCheckInput, StateCheckOutput, StateGetInput, StatePatch, StatePatchInput, SurfaceInput,
    SurfaceRestoreInput, SurfaceRestoreOutput, SurfaceUpsertInput,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    reason, PeerId, StateCodec, CHROME_SOURCE, DISMISSED_EVENT, LIMITS, RESTORED_EVENT,
};
use rusqlite::Connection;
use serde_json::{json, Map, Value};

use super::{graph_upsert, object, open, upsert, ManualClock, FINDER_SLOT, T0};
use crate::codec::LoroCodec;
use crate::store::KEEPS_WHAT_IS_DISMISSED;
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
        .state_export(Caller::Person, surface(id, None))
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

/// The switch, as it is built and on: off, a dismissal and a delete leave nothing, as ever; on, each
/// leaves the last state, of a panel no agent here has a token of too, and the
/// agent that deleted it learns nothing of that.
#[test]
fn a_dismissed_or_deleted_panel_is_kept_once_that_is_switched_on() {
    for on in [KEEPS_WHAT_IS_DISMISSED, true] {
        let dir = tempfile::tempdir().expect("dir");
        let clock = ManualClock::at(T0);
        let store = open(dir.path(), &clock);
        if on {
            store.keep_what_is_dismissed();
        }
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
        if !on {
            assert!(kept(&store).is_empty());
            assert_eq!(count(dir.path(), "kept"), 0);
            continue;
        }
        use KeptWhy::{Deleted, Dismissed};
        assert_eq!(whys(&store), [Deleted, Dismissed, Dismissed]);
        let titles: Vec<Value> = kept(&store)
            .iter()
            .map(|kept| kept_state(&store, &kept.kept_id)["title"].clone())
            .collect();
        assert_eq!(titles, ["deleted", "the copy", "dismissed"]);
    }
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
/// still pushes out nothing a person's act or a loss left, whether or not what is
/// deleted is kept.
#[test]
fn a_busy_agent_pushes_out_nobody() {
    for on in [KEEPS_WHAT_IS_DISMISSED, true] {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        if on {
            store.keep_what_is_dismissed();
        }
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
        assert!(list.len() > 1, "{on}: the agent's are kept as well");
        assert!(list.iter().any(|kept| kept.kept_id == undo), "{on}");
        restore(&store, &undo, Some("mine")).expect("the undo is there");
    }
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

    // The person's dismissal takes the kept states with it: the next start does
    // not wait for the day.
    if !KEEPS_WHAT_IS_DISMISSED {
        busy(&store);
        dismiss(&store, "orders");
        assert!(owed(dir.path()));
        drop(store);
        store = open(dir.path(), &clock);
        assert!(!owed(dir.path()));
        let again = with_state("orders", None, json!({"n": 0}));
        store
            .surface_upsert(Caller::Person, again)
            .expect("drawn again");
    }
    // Nor does a removal that could not be finished then.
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

/// Off, the person's dismissal takes with it what was kept of the panel before,
/// in the same commit, unless another panel that is shown has the same id; an
/// agent's delete takes nothing. On, the last state joins the earlier ones.
#[test]
fn a_dismissal_takes_the_kept_states_with_it_until_it_is_switched_on() {
    for on in [KEEPS_WHAT_IS_DISMISSED, true] {
        let dir = tempfile::tempdir().expect("dir");
        let store = open(dir.path(), &ManualClock::at(T0));
        if on {
            store.keep_what_is_dismissed();
        }
        let earlier = |id: &str| {
            let token = draw(&store, id, json!({"n": "earlier"}));
            let patch = set(id, Some(&token), "/state", json!({"n": "last"}));
            store.state_patch(Caller::Agent, patch).expect("replaced");
            token
        };
        let of = |id: &str| -> Vec<Value> {
            kept(&store)
                .iter()
                .filter(|kept| kept.surface_id == id)
                .map(|kept| kept_state(&store, &kept.kept_id)["n"].clone())
                .collect()
        };
        earlier("orders");
        earlier("other");
        // The commit that cannot take them takes the panel neither.
        let trigger = |sql: &str| db(dir.path()).execute_batch(sql).expect("a trigger");
        if !on {
            trigger(
                "CREATE TRIGGER fails BEFORE DELETE ON kept \
                 BEGIN SELECT RAISE(ABORT, 'cut off'); END;",
            );
            let failed = store.surface_delete(Caller::Person, surface("orders", None));
            assert_eq!(failed.expect_err("cut off").code(), Code::Internal);
            assert_eq!(state(&store, "orders"), json!({"n": "last"}));
            trigger("DROP TRIGGER fails;");
        }
        dismiss(&store, "orders");
        let last: &[&str] = if on { &["last", "earlier"] } else { &[] };
        assert_eq!(of("orders"), last);
        assert_eq!(of("other"), ["earlier"], "another panel's stay");

        let text = export(&store, "other");
        let copy = restore_text(&store, &text, None)
            .expect("beside")
            .surface_id;
        dismiss(&store, "other");
        assert!(of("other").contains(&json!("earlier")), "the copy is shown");
        dismiss(&store, &copy);
        assert_eq!(of("other").is_empty(), !on, "now no panel of that id is");

        let token = earlier("agents");
        store
            .surface_delete(Caller::Agent, surface("agents", Some(&token)))
            .expect("deleted");
        let last: &[&str] = if on {
            &["last", "earlier"]
        } else {
            &["earlier"]
        };
        assert_eq!(of("agents"), last);
    }
}

/// A dismissed panel is a place for its saved states as long as its row is there,
/// and both answers offer it.
#[test]
fn a_dismissed_row_is_offered_as_a_place() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    store.keep_what_is_dismissed();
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
            .state_export(Caller::Agent, surface("orders", Some(&token)))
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
