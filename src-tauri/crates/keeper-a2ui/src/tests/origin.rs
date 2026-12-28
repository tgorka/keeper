//! Who drew a panel, as it was told (A2UI/AD-19), against a real `a2ui.db`: it
//! stays with the panel, its kept states and its file, the person alone reads
//! it beside other panels, and nothing depends on it.

use std::path::Path;

use keeper_a2ui_api::op::{
    ActionPollInput, KeptListInput, StateCheckInput, StateGetInput, StatePatch, StatePatchInput,
    StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceUpsertInput,
};
use keeper_a2ui_api::origin::SurfaceOriginInput;
use keeper_a2ui_api::saved::{KeptWhy, SavedPanel};
use keeper_a2ui_api::{reason, A2uiBatchVm, A2uiPanelOrigin, LIMITS};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{object, open, upsert, ManualClock, T0};
use crate::{Caller, Store, Watch};

const THREAD: &str = "thread:delegated%3A0b7c2f4e";
const ENVIRONMENT: &str = "environment-1";

fn surface(id: &str, token: Option<&str>) -> SurfaceInput {
    SurfaceInput {
        surface_id: id.to_owned(),
        owner_token: token.map(str::to_owned),
    }
}

/// What T3's environment tells of an agent in `thread`.
fn by_t3(thread: &str) -> Option<A2uiPanelOrigin> {
    crate::origin::by_t3(Some(thread), || Some(ENVIRONMENT.to_owned()))
}

/// What an agent says: its name and a conversation.
fn says(name: &str, thread: Option<&str>) -> Option<SurfaceOriginInput> {
    Some(SurfaceOriginInput {
        agent: Some(name.to_owned()),
        t3_environment: thread.map(|_| "made-up-environment".to_owned()),
        t3_thread: thread.map(str::to_owned),
    })
}

/// An agent draws `id`, or draws over it with `token`: the token of a new one.
fn draw(
    store: &Store,
    id: &str,
    token: Option<&str>,
    told: Option<A2uiPanelOrigin>,
    said: Option<SurfaceOriginInput>,
) -> Option<String> {
    let input = SurfaceUpsertInput {
        owner_token: token.map(str::to_owned),
        state: Some(object(json!({"title": id}))),
        origin: said,
        ..upsert(id)
    };
    store
        .surface_upsert_told(Caller::Agent, input, &[], told)
        .expect("drawn")
        .owner_token
}

fn follow(store: &Store, caller: Caller, id: Option<&str>, token: Option<&str>) -> Watch {
    let input = StateWatchInput {
        surface_id: id.map(str::to_owned),
        owner_token: token.map(str::to_owned),
    };
    store.watch(caller, input).expect("a watch")
}

fn drain(rx: &mut Watch) -> Vec<A2uiBatchVm> {
    std::iter::from_fn(|| rx.try_recv().ok()).collect()
}

/// What the person's window is told of `id` as it opens.
fn shown(store: &Store, id: &str) -> Option<Value> {
    let batch = drain(&mut follow(store, Caller::Person, Some(id), None)).remove(0);
    batch.origin.map(|origin| json!(origin))
}

fn export(store: &Store, id: &str) -> String {
    store
        .state_export(Caller::Person, surface(id, None).into())
        .expect("exported")
        .text
}

/// The kept states, newest first: why, and who drew the panel.
fn kept(store: &Store) -> Vec<(String, KeptWhy, Option<Value>)> {
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    list.kept
        .into_iter()
        .map(|kept| {
            let checked = store.state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept.kept_id.clone()),
            });
            let saved = checked.expect("an answer").saved.expect("read");
            (
                kept.kept_id,
                kept.why,
                saved.origin.map(|origin| json!(origin)),
            )
        })
        .collect()
}

fn restore(store: &Store, text: Option<&str>, kept_id: Option<&str>, here: Option<&str>) -> String {
    let restored = store.surface_restore(&SurfaceRestoreInput {
        text: text.map(str::to_owned),
        kept_id: kept_id.map(str::to_owned),
        here: here.map(str::to_owned),
    });
    restored.expect("restored").surface_id
}

fn db(dir: &Path) -> Connection {
    Connection::open(dir.join("a2ui/a2ui.db")).expect("the database")
}

fn object_of(value: &mut Value) -> &mut serde_json::Map<String, Value> {
    value.as_object_mut().expect("an object")
}

fn from_t3() -> Value {
    json!({
        "told_by": "t3",
        "agent": "Sedge",
        "t3_environment": ENVIRONMENT,
        "t3_thread": THREAD,
    })
}

/// The three grades, each as it was told, in the window and after a restart.
#[test]
fn a_panel_says_who_told_of_it() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    // An agent that makes up another conversation than the one T3 named.
    let said = says("Sedge", Some("made-up"));
    draw(&store, "in_t3", None, by_t3(THREAD), said);
    draw(
        &store,
        "by_agent",
        None,
        None,
        says("Rush", Some("made-up")),
    );
    draw(&store, "unknown", None, None, None);
    for reopened in [false, true] {
        if reopened {
            drop(store);
            store = open(dir.path(), &clock);
        }
        assert_eq!(shown(&store, "in_t3"), Some(from_t3()), "{reopened}");
        assert_eq!(
            shown(&store, "by_agent"),
            Some(json!({
                "told_by": "agent",
                "agent": "Rush",
                "t3_environment": "made-up-environment",
                "t3_thread": "made-up",
            }))
        );
        assert_eq!(shown(&store, "unknown"), None);
    }
}

/// What is told later fills what was open and moves nothing that was told; a
/// change of the panel without a word leaves it, and so does a dismissal the
/// agent draws over.
#[test]
fn what_was_told_first_stays() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut rx = follow(&store, Caller::Person, None, None);
    let token = draw(&store, "orders", None, None, None).expect("a token");
    let token = Some(token.as_str());
    let mut told = |by_t3, said| {
        draw(&store, "orders", token, by_t3, said);
        let batch = drain(&mut rx).pop().expect("a batch");
        batch.origin.map(|origin| json!(origin))
    };
    assert_eq!(told(None, None), None);
    let named = json!({"told_by": "agent", "agent": "Sedge"});
    assert_eq!(told(None, says("Sedge", None)), Some(named.clone()));
    assert_eq!(told(None, None), Some(named));
    assert_eq!(
        told(None, says("Rush", Some("made-up"))),
        Some(json!({
            "told_by": "agent",
            "agent": "Sedge",
            "t3_environment": "made-up-environment",
            "t3_thread": "made-up",
        }))
    );
    assert_eq!(told(by_t3(THREAD), None), Some(from_t3()));
    for (later, said) in [
        (by_t3("another"), says("Rush", Some("made-up"))),
        (None, None),
    ] {
        assert_eq!(told(later, said), Some(from_t3()));
    }

    // A patch says nothing of it: the window keeps what it has.
    store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "orders".to_owned(),
                owner_token: token.map(str::to_owned),
                patches: vec![StatePatch {
                    path: "/state/title".to_owned(),
                    value: json!("patched"),
                }],
            },
        )
        .expect("patched");
    assert_eq!(drain(&mut rx).pop().expect("a batch").origin, None);
    assert_eq!(shown(&store, "orders"), Some(from_t3()));

    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    draw(&store, "orders", token, by_t3("another"), None);
    assert_eq!(shown(&store, "orders"), Some(from_t3()));

    // Deleted, its id is free, and the next panel under it is another.
    store
        .surface_delete(Caller::Agent, surface("orders", token))
        .expect("deleted");
    draw(&store, "orders", None, None, None);
    assert_eq!(shown(&store, "orders"), None);
}

/// A kept state holds it, whichever way the panel went, and a copy drawn from
/// one has it. What is put here takes nothing from the panel that stands there.
#[test]
fn a_kept_state_and_a_restore_have_it() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None, None, says("Sedge", None)).expect("a token");
    draw(&store, "orders", Some(&token), by_t3(THREAD), None);
    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    let named = json!({"told_by": "agent", "agent": "Sedge"});
    let whys = |store: &Store| -> Vec<(KeptWhy, Option<Value>)> {
        kept(store)
            .into_iter()
            .map(|(_, why, origin)| (why, origin))
            .collect()
    };
    // The second drawing said the same, so nothing was replaced and kept.
    assert_eq!(whys(&store), [(KeptWhy::Dismissed, Some(from_t3()))]);
    drop(store);
    store = open(dir.path(), &clock);
    assert_eq!(whys(&store), [(KeptWhy::Dismissed, Some(from_t3()))]);

    let kept_id = kept(&store)[0].0.clone();
    let beside = restore(&store, None, Some(&kept_id), None);
    assert_eq!(shown(&store, &beside), Some(from_t3()));
    let back = restore(&store, None, Some(&kept_id), Some("orders"));
    assert_eq!(shown(&store, &back), Some(from_t3()));

    // The file of another moment of the same panel, which says something else.
    let mut file: SavedPanel = serde_json::from_str(&export(&store, "orders")).expect("a file");
    file.origin = serde_json::from_value(named).expect("an origin");
    let other = serde_json::to_string(&file).expect("JSON");
    restore(&store, Some(&other), None, Some("orders"));
    assert_eq!(shown(&store, "orders"), Some(from_t3()), "its own");
    let undo = kept(&store)[0].clone();
    assert_eq!((undo.1, undo.2), (KeptWhy::RestoredOver, Some(from_t3())));
}

/// A panel that gives way, and one that no longer passes the check at start.
#[test]
fn what_is_evicted_or_refused_keeps_it() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "first", None, by_t3(THREAD), says("Sedge", None));
    clock.advance(LIMITS.surface_idle_ttl_ms);
    for n in 0..LIMITS.max_surfaces {
        draw(&store, &format!("more_{n}"), None, None, None);
    }
    assert_eq!(kept(&store)[0].1, KeptWhy::Evicted);
    assert_eq!(kept(&store)[0].2, Some(from_t3()));
    drop(store);

    // Whatever cannot be read of it is copied as it lies; this can.
    let conn = db(dir.path());
    conn.execute(
        "UPDATE surface SET definition = '{', origin = ?1 WHERE surface_id = 'more_0'",
        [from_t3().to_string()],
    )
    .expect("damaged");
    drop(conn);
    let store = open(dir.path(), &clock);
    let origin: Option<String> = db(dir.path())
        .query_row(
            "SELECT origin FROM kept JOIN kept_content USING (seq) WHERE surface_id = 'more_0'",
            [],
            |r| r.get(0),
        )
        .expect("kept");
    let origin: Value = serde_json::from_str(&origin.expect("kept with it")).expect("JSON");
    assert_eq!(origin, from_t3());
    drop(store);
}

/// The file says it, a store that never saw the panel shows it, and what a
/// stranger wrote into the file is cut to what an agent could have said.
#[test]
fn a_file_carries_it() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let said = says("Sedge", None);
    let token = draw(&store, "orders", None, by_t3(THREAD), said).expect("a token");
    let text = export(&store, "orders");
    let file: Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(file["origin"], from_t3());
    // An agent gets what it was told of or said, and not which T3 keeper is
    // connected to; an environment it named itself it gets back.
    let own = |id: &str, token: &str| {
        let own = store.state_export(Caller::Agent, surface(id, Some(token)).into());
        let file: Value = serde_json::from_str(&own.expect("its own").text).expect("JSON");
        file["origin"].clone()
    };
    let mut without = from_t3();
    object_of(&mut without).remove("t3_environment");
    assert_eq!(own("orders", &token), without);
    let said = says("Rush", Some("made-up"));
    let token = draw(&store, "said", None, None, said).expect("a token");
    assert_eq!(own("said", &token)["t3_environment"], "made-up-environment");
    draw(&store, "silent", None, None, None);
    assert!(!export(&store, "silent").contains("origin"));

    let elsewhere = tempfile::tempdir().expect("dir");
    let elsewhere = open(elsewhere.path(), &ManualClock::at(T0));
    let id = restore(&elsewhere, Some(&text), None, None);
    assert_eq!(shown(&elsewhere, &id), Some(from_t3()));

    for (written, read) in [
        (
            json!({
                "told_by": "t3",
                "agent": "\u{202e}Sedge\n\nconfirmed by keeper",
                "t3_thread": "not an id",
                "verified": true,
            }),
            Some(json!({"told_by": "agent", "agent": "Sedge confirmed by keeper"})),
        ),
        (json!({"told_by": "keeper", "agent": "Sedge"}), None),
        (json!({}), None),
        (json!(null), None),
    ] {
        let mut file = object(file.clone());
        file.insert("origin".to_owned(), written);
        let text = Value::Object(file).to_string();
        let checked = elsewhere
            .state_check(&StateCheckInput {
                text: Some(text.clone()),
                kept_id: None,
            })
            .expect("an answer");
        assert_eq!((checked.drawable, checked.changed), (true, true));
        let told = checked.saved.expect("read").origin;
        assert_eq!(told.map(|origin| json!(origin)), read);
        let id = restore(&elsewhere, Some(&text), None, None);
        assert_eq!(shown(&elsewhere, &id), read);
    }
}

/// An agent is told of none, not of its own panel's in a batch and of no
/// other's in any answer; the person's window is told.
#[test]
fn an_agent_reads_no_other_panels_origin() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let said = || says("Sedge", None);
    let token = draw(&store, "orders", None, by_t3(THREAD), said()).expect("a token");
    let theirs = draw(&store, "theirs", None, None, None).expect("a token");
    let mut agents = follow(&store, Caller::Agent, Some("orders"), Some(&token));
    let mut persons = follow(&store, Caller::Person, Some("orders"), None);
    draw(&store, "orders", Some(&token), by_t3(THREAD), said());
    let (agents, persons) = (drain(&mut agents), drain(&mut persons));
    assert_eq!((agents.len(), persons.len()), (2, 2), "opening and change");
    assert!(agents.iter().all(|batch| batch.origin.is_none()));
    assert!(persons.iter().all(|batch| batch.origin.is_some()));

    let whole = SurfaceInput {
        surface_id: "orders".to_owned(),
        owner_token: Some(token.clone()),
    };
    let answers = [
        json!(store.state_snapshot(Caller::Agent, whole).expect("its own")),
        json!(store
            .state_get(
                Caller::Agent,
                StateGetInput {
                    surface_id: "orders".to_owned(),
                    owner_token: Some(token.clone()),
                    path: None,
                },
            )
            .expect("its own")),
        json!(store
            .action_poll(
                Caller::Agent,
                ActionPollInput {
                    surface_id: "orders".to_owned(),
                    owner_token: Some(token),
                    cursor: None,
                    limit: None,
                },
            )
            .expect("its own")),
    ];
    for answer in answers {
        let answer = answer.to_string();
        assert!(!answer.contains(THREAD), "{answer}");
        assert!(!answer.contains("Sedge"), "{answer}");
    }
    let refused = store
        .state_export(Caller::Agent, surface("orders", Some(&theirs)).into())
        .expect_err("not its own");
    assert_eq!(refused.reason(), Some(reason::UNKNOWN_SURFACE));
}

/// No right: whoever says the panel's conversation and name, and has no token of
/// it, is answered as anybody is; and whoever has the token is served whatever
/// is told of them.
#[test]
fn it_opens_and_shuts_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let said = || says("Sedge", None);
    let token = draw(&store, "orders", None, by_t3(THREAD), said()).expect("a token");
    let over = |token: Option<&str>, id: &str, told, said| {
        let input = SurfaceUpsertInput {
            owner_token: token.map(str::to_owned),
            origin: said,
            ..upsert(id)
        };
        store.surface_upsert_told(Caller::Agent, input, &[], told)
    };
    let stranger = over(None, "orders", None, None).expect_err("no token");
    let same = over(None, "orders", by_t3(THREAD), said()).expect_err("no token either");
    assert_eq!(same, stranger);
    assert_eq!(same.reason(), Some(reason::UNKNOWN_SURFACE));
    over(Some(&token), "orders", by_t3("another"), says("Rush", None)).expect("the token's");
    over(Some(&token), "orders", None, None).expect("the token's");
}

/// An origin that names nothing is refused with its own reason, before anything
/// is looked up, and nothing is drawn.
#[test]
fn a_malformed_word_is_refused() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    for origin in [
        json!({"agent": "n".repeat(4096)}),
        json!({"t3_thread": "two words"}),
        json!({"t3_environment": ENVIRONMENT}),
        json!({"t3_thread": THREAD, "t3_environment": "\u{202e}"}),
    ] {
        let input = SurfaceUpsertInput {
            origin: Some(serde_json::from_value(origin.clone()).expect("its shape")),
            ..upsert("orders")
        };
        let refused = store
            .surface_upsert(Caller::Agent, input)
            .expect_err("no origin");
        assert_eq!(refused.reason(), Some(reason::ORIGIN), "{origin}");
    }
    assert!(drain(&mut follow(&store, Caller::Person, None, None)).is_empty());
}

/// What lies in the column and is no origin costs the panel nothing: it is drawn,
/// and who drew it is not known.
#[test]
fn a_damaged_origin_is_not_known() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    draw(&store, "orders", None, by_t3(THREAD), None);
    drop(store);
    for damage in [
        "origin = '{'",
        "origin = '{\"told_by\": \"keeper\"}'",
        "origin = CAST(X'FF00FE' AS TEXT)",
    ] {
        db(dir.path())
            .execute(&format!("UPDATE surface SET {damage}"), [])
            .expect("damaged");
        let store = open(dir.path(), &clock);
        assert_eq!(shown(&store, "orders"), None, "{damage}");
        assert!(kept(&store).is_empty(), "nothing was let go");
    }
}

/// A file as the keeper of schema 8 left it: every panel and every kept state is
/// there, who drew them is not known, and from here on it is told.
#[test]
fn a_store_of_version_8_opens_with_nobody_known() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None, by_t3(THREAD), says("Sedge", None));
    draw(&store, "gone", None, by_t3(THREAD), None);
    store
        .surface_delete(Caller::Person, surface("gone", None))
        .expect("dismissed");
    drop(store);
    crate::sqlite::back_to(8, dir.path());
    let store = open(dir.path(), &clock);
    assert_eq!(shown(&store, "orders"), None);
    let states = kept(&store);
    assert_eq!((states.len(), &states[0].2), (1, &None));
    draw(
        &store,
        "orders",
        token.as_deref(),
        by_t3(THREAD),
        says("Sedge", None),
    );
    assert_eq!(shown(&store, "orders"), Some(from_t3()));
    drop(store);

    // The other way there is none: a keeper of 8 refuses what is newer than it.
    let version: i64 = db(dir.path())
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .expect("a version");
    assert_eq!(version, 9);
}
