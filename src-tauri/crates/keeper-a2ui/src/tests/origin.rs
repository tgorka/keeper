//! Who drew a panel, as it was told (A2UI/AD-19), against a real `a2ui.db`: it
//! stays with the panel, its kept states and its file, the person alone reads
//! it beside other panels, and nothing depends on it.

use std::path::Path;

use keeper_a2ui_api::op::{
    ActionPollInput, KeptListInput, StateCheckInput, StateGetInput, StateKeepInput, StatePatch,
    StatePatchInput, StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceUpsertInput,
};
use keeper_a2ui_api::origin::SurfaceOriginInput;
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{reason, A2uiBatchVm, A2uiPanelOrigin, Arrival, Receipt, Remote, LIMITS};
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

/// What the person's window is told of `id` as it opens, by T3 or its agent.
fn shown(store: &Store, id: &str) -> Option<Value> {
    let batch = drain(&mut follow(store, Caller::Person, Some(id), None)).remove(0);
    assert_eq!(batch.from_saved, None, "{id}: {:?}", batch.origin);
    batch.origin.map(|origin| json!(origin))
}

/// The same of a panel whose content came from a saved state: what that says.
fn saved_says(store: &Store, id: &str) -> Option<Value> {
    let batch = drain(&mut follow(store, Caller::Person, Some(id), None)).remove(0);
    assert_eq!(batch.from_saved, Some(true), "{id}: {:?}", batch.origin);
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

/// The agent reads its log to the end, as it has to once the person restored an
/// earlier state of its panel.
fn reads_its_log(store: &Store, id: &str, token: &str) {
    let poll = ActionPollInput {
        surface_id: id.to_owned(),
        owner_token: Some(token.to_owned()),
        cursor: None,
        limit: None,
    };
    store.action_poll(Caller::Agent, poll).expect("read");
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

/// A kept state holds it, whichever way the panel went. The store wrote that
/// itself, so a panel put back in its own place is what it was; a copy beside is of
/// nobody but the saved state's word.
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
    assert_eq!(saved_says(&store, &beside), Some(from_t3()));
    let back = restore(&store, None, Some(&kept_id), Some("orders"));
    assert_eq!(shown(&store, &back), Some(from_t3()));

    // Put into the copy, it is a copy still: that one has no agent.
    reads_its_log(&store, "orders", &token);
    draw(&store, "orders", Some(&token), None, says("Rush", None));
    let text = export(&store, "orders");
    restore(&store, Some(&text), None, Some("orders"));
    let own = kept(&store)[0].0.clone();
    restore(&store, None, Some(&own), Some(&beside));
    assert_eq!(saved_says(&store, &beside), Some(from_t3()));
}

/// What the person kept with `Save state` on this device alone is no file either, though
/// they put it there: in its own place the panel is what it was, beside it is a copy, and
/// it stays in the list with what it says.
#[test]
fn what_the_person_kept_on_this_device_is_what_it_was() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    draw(&store, "orders", None, by_t3(THREAD), says("Sedge", None));
    let told = shown(&store, "orders");
    assert!(told.is_some());
    let input = StateKeepInput {
        surface_id: "orders".to_owned(),
    };
    let own = store.state_keep(&input).expect("kept").kept_id;
    let text = export(&store, "orders");
    for reopened in [false, true] {
        if reopened {
            drop(store);
            store = open(dir.path(), &clock);
        }
        restore(&store, Some(&text), None, Some("orders"));
        assert_eq!(saved_says(&store, "orders"), told, "a file's word");
        restore(&store, None, Some(&own), Some("orders"));
        assert_eq!(shown(&store, "orders"), told, "its own again");
        let beside = restore(&store, None, Some(&own), None);
        assert_eq!(saved_says(&store, &beside), told);
        let listed = kept(&store).into_iter().find(|(id, ..)| *id == own);
        assert_eq!(listed, Some((own.clone(), KeptWhy::Saved, told.clone())));
    }
}

/// Any member of a drive may write a file with the ids of another's conversation
/// and its digest. Restored, beside or here, it is what the file says and not what
/// T3 says, after a restart too. The panel's own comes back when its agent draws it
/// anew, and with the undo.
#[test]
fn what_a_file_says_is_never_what_t3_says() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let mut store = open(dir.path(), &clock);
    let said = says("Sedge", None);
    let token = draw(&store, "orders", None, by_t3(THREAD), said).expect("a token");
    let forged = json!({
        "told_by": "t3",
        "agent": "Rush",
        "t3_environment": ENVIRONMENT,
        "t3_thread": "thread-of-another",
    });
    let write = |origin: Option<&Value>| {
        let text = export(&store, "orders");
        let mut file = object(serde_json::from_str(&text).expect("a file"));
        file.remove("origin");
        file.extend(origin.map(|origin| ("origin".to_owned(), origin.clone())));
        super::saved::sealed_as_keeper_does(file)
    };
    let (with, without) = (write(Some(&forged)), write(None));

    let checked = store.state_check(&StateCheckInput {
        text: Some(with.clone()),
        kept_id: None,
    });
    assert!(!checked.expect("an answer").changed, "a digest is no key");
    let beside = restore(&store, Some(&with), None, None);
    let silent = restore(&store, Some(&without), None, None);
    restore(&store, Some(&with), None, Some("orders"));
    let undo = kept(&store)[0].clone();
    assert_eq!((undo.1, undo.2), (KeptWhy::RestoredOver, Some(from_t3())));
    for reopened in [false, true] {
        if reopened {
            drop(store);
            store = open(dir.path(), &clock);
        }
        assert_eq!(saved_says(&store, &beside), Some(forged.clone()));
        assert_eq!(saved_says(&store, "orders"), Some(forged.clone()));
        assert_eq!(saved_says(&store, &silent), None, "nor is that T3's");
    }

    // Its agent reads what happened. The file's word is none of its own, so its
    // export has none; a patch draws nothing anew.
    reads_its_log(&store, "orders", &token);
    let own = || {
        let own = store.state_export(Caller::Agent, surface("orders", Some(&token)).into());
        own.expect("its own").text
    };
    assert!(!own().contains("origin"), "{}", own());
    store
        .state_patch(
            Caller::Agent,
            StatePatchInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                patches: vec![StatePatch {
                    path: "/state/title".to_owned(),
                    value: json!("patched"),
                }],
            },
        )
        .expect("patched");
    assert_eq!(saved_says(&store, "orders"), Some(forged.clone()));
    // Nor does a drawing that brings no state: the file's values stand there still.
    let drawing = SurfaceUpsertInput {
        owner_token: Some(token.clone()),
        title: Some("Drawn over it".to_owned()),
        ..upsert("orders")
    };
    store
        .surface_upsert_told(Caller::Agent, drawing, &[], by_t3(THREAD))
        .expect("drawn");
    assert_eq!(saved_says(&store, "orders"), Some(forged.clone()));

    draw(&store, "orders", Some(&token), None, None);
    assert_eq!(shown(&store, "orders"), Some(from_t3()), "its own again");
    assert!(own().contains(THREAD));

    // And back to before: the store's own memory of the panel, not a file.
    restore(&store, Some(&with), None, Some("orders"));
    let undo = kept(&store)[0].0.clone();
    restore(&store, None, Some(&undo), Some("orders"));
    assert_eq!(shown(&store, "orders"), Some(from_t3()));
    // To and fro: the state that stood here from the file is the file's still.
    let again = kept(&store)[0].0.clone();
    restore(&store, None, Some(&again), Some("orders"));
    assert_eq!(saved_says(&store, "orders"), Some(forged));
}

/// A panel put back as it stood is told of as it was then, whatever was told of the
/// one that stands there now. Another device puts its own document in the place of
/// ours, of which nobody told here; our agent draws again, and the person puts back
/// first theirs and then ours.
#[test]
fn a_state_put_back_says_what_it_said() {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let said = || says("Sedge", None);
    let token = draw(&store, "orders", None, by_t3(THREAD), said()).expect("a token");
    let (epoch, definition): (i64, String) = db(dir.path())
        .query_row("SELECT epoch, definition FROM surface", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("a row");
    let receipt = store.arrive(Arrival {
        surface_id: "orders".to_owned(),
        remote: Remote::Surface {
            epoch: u64::try_from(epoch).expect("n") + (1 << 20),
            definition_rev: 1,
            title: Some("Elsewhere".to_owned()),
            definition: Some(definition),
        },
    });
    assert_eq!(receipt, Receipt::Applied);
    assert_eq!(shown(&store, "orders"), None);
    reads_its_log(&store, "orders", &token);
    draw(&store, "orders", Some(&token), by_t3("another"), said());
    let states = kept(&store);
    let of = |why: KeptWhy| {
        let found = states.iter().find(|one| one.1 == why);
        found.expect("kept").0.clone()
    };
    let (theirs, ours) = (of(KeptWhy::Replaced), of(KeptWhy::ReplacedElsewhere));

    restore(&store, None, Some(&theirs), Some("orders"));
    assert_eq!(saved_says(&store, "orders"), None, "nobody told of it");
    let undo = kept(&store)[0].0.clone();
    restore(&store, None, Some(&ours), Some("orders"));
    assert_eq!(shown(&store, "orders"), Some(from_t3()), "as told then");
    // The undo of the first: what the agent drew last, in its other conversation.
    restore(&store, None, Some(&undo), Some("orders"));
    let mut another = from_t3();
    another["t3_thread"] = json!("another");
    assert_eq!(shown(&store, "orders"), Some(another));
}

/// A state a keeper of version 8 kept has no word of who drew it. Put back, it is
/// not known, though the panel in whose place it goes was told of since; and the
/// panel's own comes back with the next drawing.
#[test]
fn a_state_kept_by_version_8_is_of_nobody_known() {
    let dir = tempfile::tempdir().expect("dir");
    let clock = ManualClock::at(T0);
    let store = open(dir.path(), &clock);
    let token = draw(&store, "orders", None, by_t3(THREAD), None).expect("a token");
    store
        .surface_delete(Caller::Person, surface("orders", None))
        .expect("dismissed");
    drop(store);
    crate::sqlite::back_to(8, dir.path());

    let store = open(dir.path(), &clock);
    let old = kept(&store)[0].0.clone();
    let again = || {
        draw(
            &store,
            "orders",
            Some(&token),
            by_t3(THREAD),
            says("Sedge", None),
        )
    };
    again();
    assert_eq!(shown(&store, "orders"), Some(from_t3()));
    restore(&store, None, Some(&old), Some("orders"));
    assert_eq!(saved_says(&store, "orders"), None);
    reads_its_log(&store, "orders", &token);
    again();
    assert_eq!(shown(&store, "orders"), Some(from_t3()));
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
    assert_eq!(saved_says(&elsewhere, &id), Some(from_t3()));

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
        assert_eq!(saved_says(&elsewhere, &id), read);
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
    assert!(agents
        .iter()
        .all(|batch| batch.origin.is_none() && batch.from_saved.is_none()));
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
    // What came from a saved state is from one, also where its word is lost.
    for damage in ["saved_origin = '{'", "saved_origin = CAST(X'FF' AS TEXT)"] {
        db(dir.path())
            .execute(&format!("UPDATE surface SET {damage}"), [])
            .expect("damaged");
        let store = open(dir.path(), &clock);
        assert_eq!(saved_says(&store, "orders"), None, "{damage}");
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
