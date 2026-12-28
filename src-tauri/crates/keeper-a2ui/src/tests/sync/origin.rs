//! Who drew a panel stays on the device it was told on (A2UI/AD-19): not a word
//! of it is in the replica, and a panel that comes from another device is of
//! nobody known.

use keeper_a2ui_api::op::ActionPollInput;
use keeper_a2ui_api::A2uiPanelOrigin;

use super::*;

const THREAD: &str = "thread-of-the-harbour";
const NAME: &str = "Sedgewick";

fn shown(device: &Device, id: &str) -> Option<A2uiPanelOrigin> {
    let batch = drain(&mut device.watch())
        .into_iter()
        .find(|batch| batch.surface_id == id);
    batch.expect("shown").origin
}

fn told_draw(device: &Device, id: &str, token: Option<&str>, title: &str) -> Option<String> {
    let said = keeper_a2ui_api::origin::SurfaceOriginInput {
        agent: Some(NAME.to_owned()),
        ..Default::default()
    };
    let input = SurfaceUpsertInput {
        owner_token: token.map(str::to_owned),
        title: Some(title.to_owned()),
        origin: Some(said),
        ..upsert(id)
    };
    let by_t3 = crate::origin::by_t3(Some(THREAD), || None);
    let drawn = device
        .store
        .surface_upsert_told(Caller::Agent, input, &[], by_t3);
    drawn.expect("drawn").owner_token
}

/// Every row the replica holds or is about to send, as text.
fn replicated(device: &Device) -> String {
    let tables = [
        "a2ui_surfaces",
        "a2ui_snapshots",
        "a2ui_deltas",
        "a2ui_actions",
    ];
    tables
        .map(|table| format!("{:?}", device.rows(table)))
        .concat()
}

#[test]
fn nothing_of_it_is_replicated_and_a_panel_from_elsewhere_is_of_nobody_known() {
    let clock = ManualClock::at(T0);
    let hub = Hub::new();
    // The wire's reach lets an agent's panel go to the other device.
    let a = device(&hub, "dev-a", &clock, true, true);
    let b = device(&hub, "dev-b", &clock, true, true);
    let token = told_draw(&a, "orders", None, "Harbour orders").expect("a token");
    settle(&clock, &[&a, &b]);
    assert!(shown(&a, "orders").is_some());
    assert_eq!(shown(&b, "orders"), None, "nobody told it there");
    let rows = replicated(&a);
    assert!(rows.contains("Harbour orders"), "the panel went: {rows}");
    for word in [THREAD, NAME, "origin"] {
        assert!(!rows.contains(word), "{word} in {rows}");
        assert!(!replicated(&b).contains(word));
    }

    // A change made over there of the same document leaves what is known here.
    let titled = SurfaceUpsertInput {
        title: Some("Changed over there".to_owned()),
        ..upsert("orders")
    };
    b.store
        .surface_upsert(Caller::Person, titled)
        .expect("changed");
    settle(&clock, &[&a, &b]);
    let origin = shown(&a, "orders").expect("still told");
    assert_eq!(origin.t3_thread.as_deref(), Some(THREAD));

    // Another document put there is not what was drawn here.
    let text = b
        .store
        .state_export(Caller::Person, input("orders", None).into())
        .expect("a file")
        .text;
    b.store
        .surface_restore(&SurfaceRestoreInput {
            text: Some(text),
            here: Some("orders".to_owned()),
            ..SurfaceRestoreInput::default()
        })
        .expect("restored there");
    settle(&clock, &[&a, &b]);
    assert_eq!(shown(&a, "orders"), None);

    // Its agent reads what happened, draws again and is told of again.
    a.store
        .action_poll(
            Caller::Agent,
            ActionPollInput {
                surface_id: "orders".to_owned(),
                owner_token: Some(token.clone()),
                cursor: None,
                limit: None,
            },
        )
        .expect("read");
    told_draw(&a, "orders", Some(&token), "Drawn again");
    assert!(shown(&a, "orders").is_some());
}
