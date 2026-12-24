//! E02-REQ-11, the `present` trust suite's audit line, in a test binary of
//! its own. It captures logs with a thread-local subscriber; `tracing`
//! caches a callsite's interest process-wide, decided by the subscriber of
//! the thread that first reaches it, so a test reaching the same `wire call`
//! callsites without a subscriber in another thread of the same process
//! (plain `cargo test` runs one file's tests as threads of one process) can
//! leave them disabled for this one.

#[path = "integration/present_common/mod.rs"]
mod present_common;

use std::sync::{Arc, Mutex};

use keeper_runtime_api::{Door, Listener, WriteMode};
use serde_json::json;

use present_common::{fixture, surface, wire, Host};

/// A `tracing` writer into a shared buffer.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("buffer").write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Captured {
    type Writer = Captured;
    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

/// E02-REQ-11: each `a2ui.*` wire line names the answer's surface and
/// revision (empty for none) and never a token or an input value.
#[tokio::test]
async fn the_audit_line_names_surface_and_revision_only() {
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(captured.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    let fixture = fixture();
    let host = Host::new(Listener::App, WriteMode::Refuse, true);
    let wire = wire(&fixture, &host);
    let created = wire
        .call(
            Door::Mcp,
            "c1",
            "a2ui.surface_upsert",
            json!({"surface_id": "orders", "state": {"secret": "PLAINTEXT_STATE"},
                   "owner_token": "PRESENTED_TOKEN"}),
        )
        .await
        .expect("created");
    let token = created["owner_token"].as_str().expect("token").to_owned();
    wire.call(Door::Cli, "g1", "a2ui.state_get", surface("orders"))
        .await
        .expect("read");
    host.set_surfaces(false);
    wire.call(Door::Mcp, "c2", "a2ui.state_patch", surface("refused_one"))
        .await
        .expect_err("refused");
    wire.call(Door::Cli, "w", "notes.put", json!({"text": "NOTE_TEXT"}))
        .await
        .expect_err("refused");
    let text = String::from_utf8(captured.0.lock().expect("buffer").clone()).expect("utf-8");
    let lines: Vec<&str> = text.lines().filter(|l| l.contains("wire call")).collect();
    assert_eq!(lines.len(), 4, "{text}");
    let a2ui: Vec<&&str> = lines.iter().filter(|l| l.contains("a2ui.")).collect();
    assert_eq!(a2ui.len(), 3, "{text}");
    for line in &a2ui {
        assert!(line.contains("surface="), "{line}");
        assert!(line.contains("revision="), "{line}");
    }
    assert!(
        a2ui[0].contains("surface=\"orders\"") && a2ui[0].contains("revision=\"1\""),
        "{}",
        a2ui[0]
    );
    assert!(a2ui[1].contains("revision=\"7\""), "{}", a2ui[1]);
    assert!(
        a2ui[2].contains("surface=\"\"") && a2ui[2].contains("revision=\"\""),
        "{}",
        a2ui[2]
    );
    assert!(
        !a2ui[2].contains("refused_one"),
        "the input is never read: {}",
        a2ui[2]
    );
    let notes = lines
        .iter()
        .find(|l| l.contains("notes.put"))
        .expect("notes");
    assert!(!notes.contains("surface="), "{notes}");
    for secret in [
        token.as_str(),
        "PRESENTED_TOKEN",
        "PLAINTEXT_STATE",
        "NOTE_TEXT",
    ] {
        assert!(!text.contains(secret), "{secret} logged: {text}");
    }
}
