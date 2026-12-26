//! Kept states and restoring in place between two devices (D-125): what another
//! device takes away is kept here, nothing of a kept state leaves, and a restore
//! is a new document that no old change enters.

use keeper_a2ui_api::op::{KeptListInput, KeptPanel, KeptRemoveInput, StateCheckInput};
use keeper_a2ui_api::saved::KeptWhy;

use super::*;

const HOUR: u64 = 60 * 60 * 1000;

fn kept(device: &Device) -> Vec<KeptPanel> {
    let list = device.store.kept_list(&KeptListInput::default());
    list.expect("a list").kept
}

/// The whys and the titles under `/state`, newest first.
fn states(device: &Device) -> Vec<(KeptWhy, Value)> {
    kept(device)
        .into_iter()
        .map(|kept| {
            let checked = device.store.state_check(&StateCheckInput {
                text: None,
                kept_id: Some(kept.kept_id),
            });
            let saved = checked.expect("an answer").saved.expect("read");
            (
                kept.why,
                saved.state.get("title").cloned().unwrap_or_default(),
            )
        })
        .collect()
}

fn here(device: &Device, text: Option<String>, kept_id: Option<String>) -> Option<String> {
    let restored = device.store.surface_restore(&SurfaceRestoreInput {
        text,
        kept_id,
        here: Some("orders".to_owned()),
    });
    restored.expect("restored").undo
}

fn export(device: &Device, id: &str) -> String {
    let exported = device.store.state_export(Caller::Person, input(id, None));
    exported.expect("exported").text
}

/// Whether `id` arrived from a replica or was written here, and the agent's mark.
fn wire_authored(device: &Device, id: &str) -> bool {
    Connection::open(device.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .query_row(
            "SELECT wire_authored FROM surface WHERE surface_id = ?1",
            [id],
            |r| r.get(0),
        )
        .expect("a row")
}

/// Another device changes the panel, draws it anew and removes it: here its state
/// is kept before each, the changes within one document at most once an hour, and
/// all of it is there after a restart.
#[test]
fn what_another_device_takes_away_is_kept() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "first"}));
    let change = |title: &str| {
        let patched = patch("orders", None, "/state/title", json!(title));
        a.store.state_patch(Caller::Person, patched).expect("patch");
        settle(&clock, &[&a, &b]);
    };
    // Arriving is no change, though the state comes after the definition: the
    // first real change is kept, right after.
    assert!(states(&b).is_empty());
    change("second");
    change("third");
    let mut expected = vec![(KeptWhy::ChangedElsewhere, json!("first"))];
    assert_eq!(states(&b), expected, "once an hour");

    // A new document, always: twice within the hour.
    for title in ["fourth", "fifth"] {
        let was = b.state("orders")["title"].clone();
        a.store
            .surface_delete(Caller::Person, input("orders", None))
            .expect("dismissed on A");
        let mut anew = upsert("orders");
        anew.state = Some(object(json!({"title": title})));
        a.store.surface_upsert(Caller::Person, anew).expect("anew");
        settle(&clock, &[&a, &b]);
        assert_eq!(b.state("orders")["title"], title);
        expected.insert(0, (KeptWhy::ReplacedElsewhere, was));
        assert_eq!(states(&b), expected);
    }
    a.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismissed on A");
    settle(&clock, &[&a, &b]);
    assert!(b.store.state_get(Caller::Person, get("orders")).is_err());
    // It may be the person's dismissal there, so it is kept here only once such a
    // one is kept at all.
    if crate::store::KEEPS_WHAT_IS_DISMISSED {
        expected.insert(0, (KeptWhy::RemovedElsewhere, json!("fifth")));
    }
    assert_eq!(states(&b), expected);
    b.reopen(&clock);
    assert_eq!(states(&b), expected, "after a restart");

    b.store.keep_what_is_dismissed();
    adopted(&clock, &a, &b, "other", json!({"title": "sixth"}));
    a.store
        .surface_delete(Caller::Person, input("other", None))
        .expect("dismissed on A");
    settle(&clock, &[&a, &b]);
    assert_eq!(states(&b)[0], (KeptWhy::RemovedElsewhere, json!("sixth")));
}

/// Nothing of a kept state is handed to the replica: not from a panel that may
/// not leave this device, and of one that does, no row more than its own.
#[test]
fn nothing_of_a_kept_state_reaches_the_replica() {
    const WORD: &str = "Heuboden";
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, true, false);
    for n in 0..LIMITS.max_surfaces {
        let mut drawn = upsert(&format!("panel{n}"));
        drawn.state = Some(object(json!({"title": format!("{WORD} {n}")})));
        a.store.surface_upsert(Caller::Agent, drawn).expect("drawn");
    }
    settle(&clock, &[&a]);
    clock.advance(HOUR);
    // An eviction, a replacement, a restore here and its undo, a removal, and a
    // panel that cannot be read.
    let next = a.store.surface_upsert(Caller::Agent, upsert("orders"));
    let token = next.expect("drawn").owner_token.expect("a token");
    let whole = patch("orders", Some(&token), "/state", json!({"title": WORD}));
    a.store.state_patch(Caller::Agent, whole).expect("replaced");
    let text = export(&a, "orders");
    let undo = here(&a, Some(text), None);
    here(&a, None, undo);
    let list = kept(&a);
    assert!(list.len() >= 3, "{list:?}");
    a.store
        .kept_remove(&KeptRemoveInput {
            kept_id: Some(list[0].kept_id.clone()),
            ..KeptRemoveInput::default()
        })
        .expect("removed");
    settle(&clock, &[&a]);
    Connection::open(a.dir.path().join("a2ui/a2ui.db"))
        .expect("db")
        .execute(
            "UPDATE surface SET definition = CAST(x'ff' AS TEXT) WHERE surface_id = 'panel5'",
            [],
        )
        .expect("edited");
    a.reopen(&clock);
    assert_eq!(kept(&a)[0].why, KeptWhy::Refused);
    settle(&clock, &[&a]);
    for table in [
        "a2ui_surfaces",
        "a2ui_snapshots",
        "a2ui_deltas",
        "a2ui_actions",
    ] {
        assert!(hub.rows(table).is_empty(), "{table}");
    }
    assert_eq!(a.replica.outbox_len(), 0);

    // The person's own panel is replicated; what is kept of it is not.
    let mut mine = upsert("mine");
    mine.state = Some(object(json!({"title": WORD})));
    a.store.surface_upsert(Caller::Person, mine).expect("drawn");
    let whole = patch("mine", None, "/state", json!({"title": "now"}));
    a.store
        .state_patch(Caller::Person, whole)
        .expect("replaced");
    let one = kept(&a)[0].clone();
    assert_eq!(one.surface_id, "mine");
    settle(&clock, &[&a]);
    for table in [
        "a2ui_surfaces",
        "a2ui_snapshots",
        "a2ui_deltas",
        "a2ui_actions",
    ] {
        let rows = hub.rows(table);
        let own = surface_rows(&hub, table, "mine");
        assert_eq!(rows.len(), own, "{table}: its own rows alone");
        let rows = json!(rows).to_string();
        assert!(!rows.contains(&one.kept_id) && !rows.contains(&one.panel_id));
    }
}

/// The person restores here a panel that came from another device: that device
/// sees the restored state and loses nothing, for the row keeps its own mark and
/// is not withdrawn, though agents' panels may not travel; what stood there is
/// kept there. The undo goes the same way.
#[test]
fn restoring_here_an_adopted_panel_removes_nothing_elsewhere() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "then"}));
    let text = export(&b, "orders");
    a.store
        .state_patch(
            Caller::Person,
            patch("orders", None, "/state/title", json!("now")),
        )
        .expect("patch on A");
    settle(&clock, &[&a, &b]);
    let mut rx = a.watch();
    drain(&mut rx);

    let undo = here(&b, Some(text), None);
    assert!(!wire_authored(&b, "orders"), "its own mark");
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert_eq!(device.state("orders"), json!({"title": "then"}));
    }
    let seen = drain(&mut rx);
    assert!(
        !seen.iter().any(|batch| is_delete(batch, "orders")),
        "{seen:?}"
    );
    assert!(definition_row(&hub, "orders")["definition"].is_string());
    assert_eq!(states(&a)[0], (KeptWhy::ReplacedElsewhere, json!("now")));

    here(&b, None, undo);
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert_eq!(device.state("orders"), json!({"title": "now"}));
    }
    assert_eq!(states(&a)[0], (KeptWhy::ReplacedElsewhere, json!("then")));
}

/// A change another device made of the state before, offline and sent late, enters
/// neither the restored state nor its undo, there or here, nor after a restart.
#[test]
fn no_old_change_enters_a_restored_panel() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    let mut b = device(&hub, "dev-b", &clock, false, false);
    adopted(&clock, &a, &b, "orders", json!({"title": "then"}));
    let text = export(&b, "orders");
    let old = |device: &Device, key: &str| {
        let path = format!("/state/{key}");
        device
            .store
            .state_patch(Caller::Person, patch("orders", None, &path, json!("old")))
            .expect("patched");
    };
    old(&b, "b_before");
    a.replica.set_online(false);
    old(&a, "a_offline");
    let undo = here(&b, Some(text), None);
    settle(&clock, &[&a, &b]);
    a.replica.set_online(true);
    settle(&clock, &[&a, &b]);
    for reopened in [false, true] {
        if reopened {
            a.reopen(&clock);
            b.reopen(&clock);
            settle(&clock, &[&a, &b]);
        }
        for device in [&a, &b] {
            assert_eq!(device.state("orders"), json!({"title": "then"}));
        }
    }
    a.replica.set_online(false);
    old(&a, "a_again");
    here(&b, None, undo);
    a.replica.set_online(true);
    settle(&clock, &[&a, &b]);
    for device in [&a, &b] {
        assert_eq!(
            device.state("orders"),
            json!({"title": "then", "b_before": "old"})
        );
    }
}

/// With a sync target on, a row that cannot be read stops neither the opening nor
/// the replication of the others, and nothing of it is sent.
#[test]
fn an_unreadable_row_stops_no_replication() {
    for edit in [
        "UPDATE surface SET definition = '{'",
        "UPDATE surface SET definition = CAST(x'7bff' AS TEXT)",
        "UPDATE surface SET title = CAST(x'ff' AS TEXT)",
        "UPDATE snapshot SET bytes = x'00'",
        "UPDATE delta SET bytes = x'00'",
        "UPDATE action SET context = '{'",
    ] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let mut a = device(&hub, "dev-a", &clock, false, false);
        for id in ["orders", "beside"] {
            a.store
                .surface_upsert(Caller::Person, upsert(id))
                .expect("drawn");
            a.store
                .state_patch(Caller::Person, patch(id, None, "/state/title", json!("x")))
                .expect("patched");
            a.store
                .action_emit(ActionEmitInput {
                    surface_id: id.to_owned(),
                    action_id: ulid(1),
                    source_component_id: "send".to_owned(),
                    event: "send".to_owned(),
                    context: Map::new(),
                })
                .expect("clicked");
        }
        // Nothing was sent yet: the replica has neither.
        Connection::open(a.dir.path().join("a2ui/a2ui.db"))
            .expect("db")
            .execute(&format!("{edit} WHERE surface_id = 'orders'"), [])
            .expect("edited");
        a.reopen(&clock);
        let stays = edit.contains("action");
        assert_eq!(kept(&a).len(), usize::from(!stays), "{edit}");
        settle(&clock, &[&a]);
        assert_eq!(surface_rows(&hub, "a2ui_surfaces", "beside"), 1, "{edit}");
        for table in ["a2ui_surfaces", "a2ui_snapshots"] {
            let sent = surface_rows(&hub, table, "orders");
            assert_eq!(sent, usize::from(stays), "{edit}: {table}");
        }
        assert_eq!(a.state("beside"), json!({"title": "x"}));
    }
}

/// The agent of a panel is on A, and the person restores an earlier state of it on
/// B: on A the agent finds that in its log and changes nothing before it has read
/// it. Its own redraws, on A, tell it nothing of the kind.
#[test]
fn an_agent_hears_of_a_restore_on_another_device() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, true, true);
    let b = device(&hub, "dev-b", &clock, true, true);
    let mut drawn = upsert("orders");
    drawn.state = Some(object(json!({"title": "then"})));
    let created = a.store.surface_upsert(Caller::Agent, drawn).expect("drawn");
    let token = created.owner_token.expect("a token");
    settle(&clock, &[&a, &b]);
    let text = export(&b, "orders");
    let change = |a: &Device, title: &str| {
        let change = patch("orders", Some(&token), "/state/title", json!(title));
        a.store.state_patch(Caller::Agent, change)
    };
    let events = |a: &Device| -> Vec<String> {
        let page = a.store.action_poll(
            Caller::Agent,
            keeper_a2ui_api::op::ActionPollInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                cursor: None,
                limit: None,
            },
        );
        let actions = page.expect("polled").actions;
        actions.into_iter().map(|action| action.event).collect()
    };
    // A redraw of its own, over a dismissal too, comes back from B and is no news.
    change(&a, "now").expect("patched");
    a.store
        .surface_delete(Caller::Person, input("orders", None))
        .expect("dismissed on A");
    let mut again = redrawn("orders");
    again.owner_token = Some(token.clone());
    again.state = Some(object(json!({"title": "again"})));
    a.store
        .surface_upsert(Caller::Agent, again)
        .expect("redrawn");
    settle(&clock, &[&a, &b]);
    b.store
        .state_patch(
            Caller::Person,
            patch("orders", None, "/state/note", json!("from B")),
        )
        .expect("patched on B");
    // Nor is a change within the document, its components' too.
    let mut titled = redrawn("orders");
    titled.title = Some("Titled on B".to_owned());
    b.store
        .surface_upsert(Caller::Person, titled)
        .expect("drawn otherwise on B");
    settle(&clock, &[&a, &b]);
    change(&a, "still mine").expect("nothing to hear of");
    settle(&clock, &[&a, &b]);

    let restored = SurfaceRestoreInput {
        text: Some(text),
        kept_id: None,
        here: Some("orders".to_owned()),
    };
    // B gave the panel an id of its own when it arrived, and keeps it over the
    // redraw, so the file saved on B still fits there.
    b.store.surface_restore(&restored).expect("here on B");
    settle(&clock, &[&a, &b]);
    assert_eq!(a.state("orders"), json!({"title": "then"}));
    for reopened in [false, true] {
        if reopened {
            a.reopen(&clock);
        }
        let stale = change(&a, "stale").expect_err("not heard yet");
        assert_eq!(stale.reason(), Some(reason::RESTORED_SINCE));
    }
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("orders"), json!({"title": "then"}));
    let log = events(&a);
    assert_eq!(
        log,
        [
            keeper_a2ui_api::DISMISSED_EVENT,
            keeper_a2ui_api::RESTORED_EVENT
        ]
    );
    change(&a, "heard").expect("polled");
    settle(&clock, &[&a, &b]);
    assert_eq!(b.state("orders"), json!({"title": "heard"}));
    assert_eq!(
        states(&a)[0],
        (KeptWhy::ReplacedElsewhere, json!("still mine"))
    );
}

/// A row that is left where it lies is not sent, not written over by what arrives
/// under its id, and stops nobody else.
#[test]
fn a_row_left_behind_is_neither_sent_nor_written_over() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let mut a = device(&hub, "dev-a", &clock, false, false);
    let b = device(&hub, "dev-b", &clock, false, false);
    for id in ["orders", "beside"] {
        a.store
            .surface_upsert(Caller::Person, upsert(id))
            .expect("drawn");
    }
    let conn = Connection::open(a.dir.path().join("a2ui/a2ui.db")).expect("db");
    conn.execute_batch(
        "UPDATE snapshot SET bytes = zeroblob(34000000) WHERE surface_id = 'orders'",
    )
    .expect("edited");
    a.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!(surface_rows(&hub, "a2ui_surfaces", "beside"), 1);
    for table in ["a2ui_surfaces", "a2ui_snapshots", "a2ui_deltas"] {
        assert_eq!(surface_rows(&hub, table, "orders"), 0, "{table}");
    }
    let mut theirs = upsert("orders");
    theirs.state = Some(object(json!({"title": "theirs"})));
    b.store
        .surface_upsert(Caller::Person, theirs)
        .expect("drawn on B");
    settle(&clock, &[&a, &b]);
    assert!(a.store.state_get(Caller::Person, get("orders")).is_err());
    let lies: i64 = conn
        .query_row(
            "SELECT length(bytes) FROM snapshot WHERE surface_id = 'orders'",
            [],
            |r| r.get(0),
        )
        .expect("it lies there");
    assert_eq!(lies, 34_000_000);
    // Once it can be kept it is, and what waited arrives.
    conn.execute_batch("UPDATE snapshot SET bytes = x'00' WHERE surface_id = 'orders'")
        .expect("mended");
    a.reopen(&clock);
    settle(&clock, &[&a, &b]);
    assert_eq!(a.state("orders"), json!({"title": "theirs"}));
}

/// `id` deleted by its agent on `a` and drawn anew: the new token.
fn drawn_anew(a: &Device, id: &str, token: &str, title: &str) -> String {
    a.store
        .surface_delete(Caller::Agent, input(id, Some(token)))
        .expect("deleted");
    let mut anew = upsert(id);
    anew.state = Some(object(json!({ "title": title })));
    let drawn = a.store.surface_upsert(Caller::Agent, anew).expect("anew");
    drawn.owner_token.expect("a token")
}

/// Whether `device` still keeps the state `kept_id`.
fn keeps(device: &Device, kept_id: &str) -> bool {
    kept(device).iter().any(|kept| kept.kept_id == kept_id)
}

/// An agent on A that deletes and draws its panel again and again: on B, where the
/// person restored an earlier state of it, the undo stays.
#[test]
fn redraws_on_another_device_push_out_no_undo() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, true);
    let created = a.store.surface_upsert(Caller::Agent, upsert("orders"));
    let mut token = created.expect("drawn").owner_token.expect("a token");
    settle(&clock, &[&a, &b]);
    let undo = here(&b, Some(export(&b, "orders")), None).expect("kept");
    settle(&clock, &[&a, &b]);
    let heard = keeper_a2ui_api::op::ActionPollInput {
        surface_id: "orders".to_owned(),
        owner_token: Some(token.clone()),
        cursor: None,
        limit: None,
    };
    a.store
        .action_poll(Caller::Agent, heard)
        .expect("the agent hears of it");
    for n in 0..12 {
        token = drawn_anew(&a, "orders", &token, &format!("t{n}"));
        settle(&clock, &[&a, &b]);
        assert_eq!(b.state("orders"), json!({"title": format!("t{n}")}));
        assert!(keeps(&b, &undo), "after {} redraws on A", n + 1);
    }
}

/// The same with the switch on: panels that an agent on A draws and deletes are
/// kept on B as removed elsewhere, and push out nothing the person left there.
#[test]
fn removals_on_another_device_push_out_no_undo() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    let a = device(&hub, "dev-a", &clock, false, true);
    let b = device(&hub, "dev-b", &clock, false, true);
    b.store.keep_what_is_dismissed();
    b.store
        .surface_upsert(Caller::Person, upsert("orders"))
        .expect("drawn");
    let undo = here(&b, Some(export(&b, "orders")), None).expect("kept");
    for n in 0..22 {
        let id = format!("busy{n}");
        let drawn = a.store.surface_upsert(Caller::Agent, upsert(&id));
        let token = drawn.expect("drawn").owner_token;
        settle(&clock, &[&a, &b]);
        a.store
            .surface_delete(Caller::Agent, input(&id, token.as_deref()))
            .expect("deleted");
        settle(&clock, &[&a, &b]);
        assert!(keeps(&b, &undo), "after {} deletes on A", n + 1);
    }
    let whys: Vec<KeptWhy> = kept(&b).iter().map(|kept| kept.why).collect();
    assert!(whys.contains(&KeptWhy::RemovedElsewhere), "{whys:?}");
}

/// No sequence of agents' calls, on this device or another, removes what a
/// person's act left: random draws, replacements, patches and deletes on both
/// devices, hours apart or at once, with the switch off and on.
#[test]
fn no_calls_of_agents_remove_what_a_person_left() {
    for seed in 1..=4_u64 {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, false, true);
        let b = device(&hub, "dev-b", &clock, false, true);
        if seed % 2 == 0 {
            a.store.keep_what_is_dismissed();
            b.store.keep_what_is_dismissed();
        }
        // The person's panel on B, one an agent drew on A, and a replacement.
        let created = a.store.surface_upsert(Caller::Agent, upsert("orders"));
        let mut tokens = std::collections::BTreeMap::from([(
            (0, "orders".to_owned()),
            created.expect("drawn").owner_token.expect("a token"),
        )]);
        settle(&clock, &[&a, &b]);
        let undo = here(&b, Some(export(&b, "orders")), None).expect("kept");
        b.store
            .surface_upsert(Caller::Person, upsert("mine"))
            .expect("drawn");
        b.store
            .surface_upsert(Caller::Person, redrawn("mine"))
            .expect("replaced");
        let list = kept(&b);
        let replaced = list
            .iter()
            .find(|kept| kept.surface_id == "mine")
            .expect("kept");
        let left = [undo, replaced.kept_id.clone()];

        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let mut next = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) % n
        };
        for step in 0..200_u64 {
            let on = usize::try_from(next(2)).expect("n");
            let store = [&a.store, &b.store][on];
            let id = match next(3) {
                0 => "orders".to_owned(),
                _ => format!("busy{}", next(40)),
            };
            let key = (on, id.clone());
            let token = tokens.get(&key).cloned();
            // Whatever is refused changes nothing: a full store, a panel that
            // another one drew, or one whose agent has not heard yet.
            match next(7) {
                0..=3 => {
                    let mut draw = upsert(&id);
                    draw.owner_token.clone_from(&token);
                    draw.state = Some(object(json!({ "title": step })));
                    if let Ok(drawn) = store.surface_upsert(Caller::Agent, draw) {
                        tokens.extend(drawn.owner_token.map(|token| (key, token)));
                    }
                }
                4 => {
                    let whole = json!({ "title": step });
                    let whole = patch(&id, token.as_deref(), "/state", whole);
                    drop(store.state_patch(Caller::Agent, whole));
                }
                5 => {
                    let gone = input(&id, token.as_deref());
                    if store.surface_delete(Caller::Agent, gone).is_ok() {
                        tokens.remove(&key);
                    }
                }
                _ => {
                    let poll = keeper_a2ui_api::op::ActionPollInput {
                        surface_id: id,
                        owner_token: token,
                        cursor: None,
                        limit: None,
                    };
                    drop(store.action_poll(Caller::Agent, poll));
                }
            }
            if next(5) == 0 {
                clock.advance(HOUR);
            }
            if next(8) == 0 {
                settle(&clock, &[&a, &b]);
            }
            for kept_id in &left {
                assert!(keeps(&b, kept_id), "seed {seed}, step {step}");
            }
        }
        assert!(kept(&b).len() > 5, "the agents' are kept as well");
    }
}

/// Dismissed on B, which A hears of, and drawn anew there: the agent on A, whose
/// row waits dismissed, finds that in its log as well before it draws over it.
#[test]
fn an_agent_hears_of_a_panel_that_came_back_elsewhere() {
    for apart in [false, true] {
        let clock = ManualClock::at(T0);
        let hub = Hub::new();
        let a = device(&hub, "dev-a", &clock, false, true);
        let b = device(&hub, "dev-b", &clock, false, true);
        let created = a.store.surface_upsert(Caller::Agent, upsert("orders"));
        let token = created.expect("drawn").owner_token.expect("a token");
        settle(&clock, &[&a, &b]);
        b.store
            .surface_delete(Caller::Person, input("orders", None))
            .expect("dismissed on B");
        if apart {
            settle(&clock, &[&a, &b]);
            assert!(a.store.state_get(Caller::Person, get("orders")).is_err());
        }
        let mut anew = upsert("orders");
        anew.state = Some(object(json!({"title": "the person's"})));
        b.store
            .surface_upsert(Caller::Person, anew)
            .expect("drawn on B");
        settle(&clock, &[&a, &b]);
        let stale = patch("orders", Some(&token), "/state/title", json!("stale"));
        let refused = a.store.state_patch(Caller::Agent, stale);
        let refused = refused.expect_err("not heard yet").reason();
        assert_eq!(refused, Some(reason::RESTORED_SINCE), "apart {apart}");
        settle(&clock, &[&a, &b]);
        assert_eq!(b.state("orders"), json!({"title": "the person's"}));
    }
}
