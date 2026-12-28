//! Audit C1 of E02 (A2UI/AD-8, AD-9, AD-12), in a test binary of its own:
//! the test installs a process-wide subscriber and counts every line the
//! listener writes, so another test's wire calls in the same process (plain
//! `cargo test` runs one file's tests as threads of one process) would be
//! counted as this one's.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::sync::Arc;

use keeper_wire_api::client::Client;
use keeper_wire_api::{Code, Door};
use serde_json::{json, Value};

mod a2ui_common;
use a2ui_common::{client, create, open_store, private_dir, through, upsert, Listening};

/// A `tracing` writer into a shared buffer.
#[derive(Clone, Default)]
struct Captured(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Self;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// Audit C1: `a2ui.*` calls the store's schema or the handler's decoding
/// refuse leave no component payload and no misplaced token in the log.
/// keeper-wire logs every module error's detail at INFO; the listener,
/// runtime and store are real, and every line any of them writes is
/// captured (a process-wide subscriber: the server's tasks and the store's
/// blocking calls run on other threads).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_a2ui_calls_log_no_payload_and_no_token() {
    const MARK: &str = "LEAKMARK01JFZ000000000000A";
    let captured = Captured::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_writer(captured.clone())
            .with_ansi(false)
            .with_max_level(tracing::Level::TRACE)
            .finish(),
    )
    .expect("the one subscriber of this test");
    let dir = private_dir();
    let store = open_store(dir.path());
    let listening = Listening::start(dir.path(), &store, true);
    // The conversation a client says it was started in is no line of the log,
    // whether it has the shape of one or not (A2UI/AD-19).
    let odd = format!("{MARK} two words");
    for said in [MARK, odd.as_str()] {
        let connected = Client::connect_from(dir.path(), "a2ui test", Some(said)).await;
        let client = connected.expect("connect");
        let mut told = upsert("told");
        told["surface_id"] = Value::from(format!("told_{}", said.len()));
        // The mark without its number: a name that holds the id is refused.
        told["origin"] = json!({"agent": "LEAKMARK by name", "t3_thread": MARK});
        client
            .call("a2ui.surface_upsert", told, through(Door::Mcp, said))
            .await
            .expect("drawn");
        client.close().await;
    }
    let client = client(dir.path()).await;
    let token = create(&client, "orders").await;

    // The schema refuses a component property it does not know, a
    // component name outside the catalog and a component id given twice.
    let mut unknown_property = upsert("drawn");
    unknown_property["components"][1]["colour"] = Value::from(MARK);
    let mut unknown_name = upsert("drawn");
    unknown_name["components"][1]["component"] = Value::from(MARK);
    let mut twice = upsert("drawn");
    twice["components"][0]["id"] = Value::from(MARK);
    twice["components"][1]["id"] = Value::from(MARK);
    // Decoding refuses a token sent where another type belongs.
    let misplaced = [
        (
            "a2ui.state_patch",
            json!({"surface_id": "orders", "owner_token": token, "patches": token}),
        ),
        (
            "a2ui.state_patch",
            json!({"surface_id": "orders", "owner_token": token,
                   "patches": [{"path": "/state/title", "value": 1, "op": token}]}),
        ),
        (
            "a2ui.state_get",
            json!({"surface_id": "orders", "owner_token": [token]}),
        ),
    ];
    // The store refuses an origin that names nothing, and a name that is an id.
    let mut nobody = upsert("drawn");
    nobody["origin"] = json!({"agent": MARK, "t3_thread": odd});
    let mut by_id = upsert("drawn");
    by_id["origin"] = json!({"agent": MARK, "t3_thread": MARK});
    let mut calls: Vec<(&str, Value)> = vec![
        ("a2ui.surface_upsert", nobody),
        ("a2ui.surface_upsert", by_id),
        ("a2ui.surface_upsert", unknown_property),
        ("a2ui.surface_upsert", unknown_name),
        ("a2ui.surface_upsert", twice),
    ];
    calls.extend(misplaced);
    for (n, (operation, input)) in calls.into_iter().enumerate() {
        let refused = client
            .call(operation, input, through(Door::Mcp, &format!("leak-{n}")))
            .await
            .expect_err("refused");
        assert_eq!(refused.code, Code::InvalidArgument, "{operation} #{n}");
    }
    client.close().await;
    listening.stop().await;

    let text = String::from_utf8(captured.0.lock().unwrap().clone()).unwrap();
    let errors = text
        .lines()
        .filter(|l| l.contains("a wire call answered an error"))
        .count();
    assert_eq!(errors, 8, "every refusal was logged: {text}");
    assert!(text.contains("a2ui_not_in_catalog"), "{text}");
    assert!(
        !text.contains("LEAKMARK"),
        "a payload reached the log: {text}"
    );
    assert!(!text.contains(&token), "a token reached the log: {text}");
}
