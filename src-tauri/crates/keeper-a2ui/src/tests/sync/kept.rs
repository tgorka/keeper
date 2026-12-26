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
    expected.insert(0, (KeptWhy::RemovedElsewhere, json!("fifth")));
    assert_eq!(states(&b), expected);
    b.reopen(&clock);
    assert_eq!(states(&b), expected, "after a restart");
    // On A the person removed it, which leaves something only once that is on.
    let dismissed = states(&a).iter().any(|(why, _)| *why == KeptWhy::Dismissed);
    assert_eq!(dismissed, crate::store::KEEPS_WHAT_IS_DISMISSED);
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
    assert!(list.len() >= 4, "{list:?}");
    a.store
        .kept_remove(&KeptRemoveInput {
            kept_id: list[0].kept_id.clone(),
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
