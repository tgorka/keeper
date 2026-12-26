//! The last states keeper keeps by itself, and restoring in the place of a panel
//! (D-125), against a real `a2ui.db`: every way a panel goes, what cannot be
//! read, what leaves the disk, `here` and its undo, and the agent that has not
//! heard of it yet. The ways of another device are in `sync/kept.rs`.

use std::path::Path;
use std::sync::Arc;

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptPanel, KeptRemoveInput, StateCheckInput,
    StateCheckOutput, StateGetInput, StatePatch, StatePatchInput, SurfaceInput,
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
        let mut store = open(dir.path(), &clock);
        if on {
            store = store.keeping_what_is_dismissed();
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
        let sql = format!("{texts} kept WHERE surface_id = ?1");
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
            continue;
        }
        assert!(!checked.drawable, "{what}");
        assert_eq!(checked.reason.as_deref(), Some(refused), "{what}");
        assert_eq!(checked.saved.is_none(), raw, "{what}");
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
             INSERT INTO kept (kept_id, panel_id, surface_id, why, kept_at_ms, counted_from_ms, \
             wire_authored, state, bytes) \
             SELECT 'k' || i, 'p' || (i % 20), 'old', 'evicted', ?1, ?1, 1, \
             CAST(zeroblob(?2) AS TEXT), ?2 FROM n",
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
/// of it, whether the person removed it, it grew too old or it was raw. Where
/// somebody reads the log right then it is cut at the next change, and after a
/// crash in between as the store opens.
#[test]
fn a_removed_state_is_nowhere_on_the_disk() {
    const WORD: &str = "Zwischenablage-7431";
    for how in ["removed", "raw", "too old", "a crash"] {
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
                    "UPDATE surface SET definition = '{' WHERE surface_id = 'panel0'",
                    [],
                )
                .expect("edited");
            // Raw blobs are the codec's, so the word is looked for in the title.
            db(dir.path())
                .execute(
                    "UPDATE surface SET title = ?1 WHERE surface_id = 'panel0'",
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
        let remove = |store: &Store| {
            let input = KeptRemoveInput {
                kept_id: list[0].kept_id.clone(),
            };
            store.kept_remove(&input).expect("removed");
        };
        match how {
            "too old" => {
                clock.advance(30 * DAY);
                assert!(kept(&store).is_empty());
            }
            "a crash" => {
                // Somebody reads, so the log is not cut, and there it ends: the
                // two files as they lie are what the next start finds.
                let reader = db(dir.path());
                reader
                    .execute_batch("BEGIN; SELECT COUNT(*) FROM surface;")
                    .expect("reads");
                remove(&store);
                let after = tempfile::tempdir().expect("dir");
                std::fs::create_dir(after.path().join("a2ui")).expect("dir");
                for file in ["a2ui/a2ui.db", "a2ui/a2ui.db-wal"] {
                    std::fs::copy(dir.path().join(file), after.path().join(file)).expect("copied");
                }
                assert_ne!(on_disk(after.path(), WORD), [false; 2], "not cut yet");
                let next = open(after.path(), &clock);
                assert_eq!(on_disk(after.path(), WORD), [false; 2], "cut at opening");
                assert!(kept(&next).is_empty());
                // Here nobody crashed: the next change cuts it.
                drop(reader);
                store
                    .state_patch(Caller::Person, set("panel1", None, "/state/n", json!(2)))
                    .expect("any change");
            }
            _ => remove(&store),
        }
        assert_eq!(on_disk(dir.path(), WORD), [false; 2], "{how}");
        assert!(kept(&store).is_empty());
        let gone = store.state_check(&StateCheckInput {
            text: None,
            kept_id: Some(list[0].kept_id.clone()),
        });
        assert_eq!(why_not(gone), Some(reason::UNKNOWN_KEPT));
    }
}

/// A state is out of reach on its thirtieth day whether or not anybody has
/// swept it away yet, and the store sweeps as it opens.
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
    assert_eq!(count(dir.path(), "kept"), 1);
    drop(store);
    drop(open(dir.path(), &clock));
    assert_eq!(count(dir.path(), "kept"), 0);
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
    assert_eq!(whys(&store), [KeptWhy::RestoredOver; 3]);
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
    let writer = {
        let logged = Arc::clone(&logged);
        move || Sink(Arc::clone(&logged))
    };
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_span_events(tracing_subscriber::fmt::format::FmtSpan::FULL)
        .with_writer(writer)
        .finish();
    tracing::subscriber::with_default(subscriber, || {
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
                    kept_id: kept.kept_id,
                })
                .expect("removed");
        }
    });
    let logged = String::from_utf8(logged.lock().expect("lock").clone()).expect("text");
    assert!(logged.contains("kept raw"), "{logged}");
    assert!(!logged.contains("Pferdestall"), "{logged}");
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
