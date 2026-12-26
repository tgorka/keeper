//! OKR-1: the provider against a throwaway T3 Code 0.1.17 with the stub
//! agent, run by `probe/live.sh` inside its sandbox. Ignored by default, and
//! it refuses to run anywhere near the person's own server: it needs
//! `KEEPER_T3_LIVE=1`, a `KEEPER_COMPANION_HOME` that is not `$HOME/.t3`, and
//! a server that is not on the person's own port ([`LIVE_PORT`]).
//!
//! keeper has no operation that starts a conversation or sends a message
//! (CO/AD-4); only this test's private helpers do, over [`crate::socket`].
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use keeper_ports::companion::{
    Change, Clock, CompanionServer, GrantState, Organize, SecretError, Secrets, WatchEvent,
};
use serde_json::{json, Value};

use crate::{Config, Environment, T3Server};

/// The port the person's own server listens on: never touched here.
const LIVE_PORT: u64 = 3773;

#[derive(Default)]
pub(crate) struct Store(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

impl Secrets for Store {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(self.0.lock().expect("store").get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.0
            .lock()
            .expect("store")
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.lock().expect("store").remove(key);
        Ok(())
    }
}

pub(crate) struct Now;

impl Clock for Now {
    fn now_ms(&self) -> u64 {
        u64::try_from(chrono::Utc::now().timestamp_millis()).unwrap_or_default()
    }
}

/// The throwaway server's home and command line, or why this must not run.
fn sandboxed() -> Result<(PathBuf, Option<PathBuf>), String> {
    if std::env::var("KEEPER_T3_LIVE").as_deref() != Ok("1") {
        return Err("KEEPER_T3_LIVE=1 is not set".to_owned());
    }
    let home = std::env::var_os(crate::HOME_VAR)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .ok_or("KEEPER_COMPANION_HOME is not set")?;
    if let Some(user) = std::env::var_os("HOME") {
        let own = PathBuf::from(user).join(".t3");
        let same = match (own.canonicalize(), home.canonicalize()) {
            (Ok(own), Ok(home)) => own == home,
            _ => own == home,
        };
        if same {
            return Err("KEEPER_COMPANION_HOME is the person's own ~/.t3".to_owned());
        }
    }
    let runtime = std::fs::read_to_string(home.join(crate::discover::RUNTIME_FILE))
        .map_err(|_| "no throwaway server runs in KEEPER_COMPANION_HOME")?;
    let runtime: Value =
        serde_json::from_str(&runtime).map_err(|_| "an unreadable runtime file")?;
    if runtime["port"].as_u64() == Some(LIVE_PORT)
        || runtime["origin"]
            .as_str()
            .is_some_and(|origin| origin.ends_with(&format!(":{LIVE_PORT}")))
    {
        return Err(format!("port {LIVE_PORT} is the person's own server"));
    }
    let cli = std::env::var_os(crate::CLI_VAR)
        .filter(|cli| !cli.is_empty())
        .map(PathBuf::from);
    Ok((home, cli))
}

/// Private to the live tests: launch a conversation with a first message.
pub(crate) async fn launch(server: &T3Server, project_id: &str, title: &str, text: &str) -> String {
    let provider = server
        .call("server.getConfig", json!({}))
        .await
        .expect("the server's providers");
    let enabled = provider["providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|provider| provider["enabled"] == true)
        .expect("an enabled provider");
    let model = enabled["models"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|model| model["isDefault"] == true)
        .or_else(|| enabled["models"].get(0))
        .expect("a model");
    let thread_id = uuid::Uuid::new_v4().to_string();
    let launched = server
        .call(
            "orchestration.launchThread",
            json!({
                "commandId": uuid::Uuid::new_v4().to_string(),
                "threadId": thread_id,
                "projectId": project_id,
                "title": title,
                "modelSelection": { "instanceId": enabled["instanceId"], "model": model["slug"] },
                "runtimeMode": "approval-required",
                "interactionMode": "default",
                "workspaceStrategy": { "type": "root" },
                "initialMessage": { "text": text, "attachments": [] },
            }),
        )
        .await
        .expect("launched");
    assert_eq!(launched["threadId"], thread_id);
    thread_id
}

/// Private to this test: send a message to a conversation.
async fn message(server: &T3Server, thread_id: &str, text: &str) {
    server
        .call(
            "orchestration.dispatchCommand",
            json!({
                "type": "message.dispatch",
                "commandId": uuid::Uuid::new_v4().to_string(),
                "threadId": thread_id,
                "messageId": uuid::Uuid::new_v4().to_string(),
                "text": text,
                "attachments": [],
                "createdBy": "user",
                "creationSource": "web",
                "dispatchMode": { "type": "start_immediately" },
            }),
        )
        .await
        .expect("sent");
}

/// A project to launch in: the first listed, else one made in a scratch
/// folder.
pub(crate) async fn project(server: &T3Server, scratch: &std::path::Path) -> String {
    let snapshot = server.snapshot().await.expect("a snapshot");
    if let Some(project) = snapshot.projects.first() {
        return project.id.clone();
    }
    let project_id = uuid::Uuid::new_v4().to_string();
    server
        .call(
            "projects.mutate",
            json!({
                "type": "project.create",
                "commandId": uuid::Uuid::new_v4().to_string(),
                "projectId": project_id,
                "title": "keeper live",
                "workspaceRoot": scratch.to_string_lossy(),
                "createWorkspaceRootIfMissing": true,
            }),
        )
        .await
        .expect("a project");
    project_id
}

/// Watch from `from` until a run of `thread_id` other than `before` has
/// ended: the cursor then, and that run.
async fn until_finished(
    server: &T3Server,
    from: u64,
    thread_id: &str,
    before: Option<&str>,
) -> (u64, String) {
    let mut watch = server.watch(from);
    let mut cursor = from;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(90);
    loop {
        let event = tokio::time::timeout_at(
            deadline,
            std::future::poll_fn(|cx| watch.as_mut().poll_next(cx)),
        )
        .await
        .expect("the run ends in time")
        .expect("the watch goes on");
        match event {
            WatchEvent::Changed { sequence, change } => {
                cursor = cursor.max(sequence);
                if let Change::Row(row) = change {
                    let ended = row.finished.as_ref().map(|run| run.id.clone());
                    if row.id == thread_id && !row.active && ended.as_deref() != before {
                        if let Some(run) = ended {
                            return (cursor, run);
                        }
                    }
                }
            }
            WatchEvent::Live { sequence } => cursor = cursor.max(sequence),
            WatchEvent::Resync => panic!("the watch could not resume"),
            WatchEvent::Lost(error) => assert!(!error.ends_watch(), "{error}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "runs only inside probe/live.sh, against a throwaway T3"]
async fn live_session() {
    let (home, cli) = match sandboxed() {
        Ok(found) => found,
        Err(why) => panic!("refusing to run: {why}"),
    };
    let server = T3Server::new(Config {
        environment: Environment {
            cli,
            home: Some(home.clone()),
            t3_home: None,
            user_home: None,
            path: std::env::var_os("PATH"),
        },
        secrets: Arc::new(Store::default()),
        clock: Arc::new(Now),
    });

    // Connect, find, list.
    let grant = server.issue().await.expect("issued");
    let facts = server.probe().await.expect("found");
    assert_eq!(facts.protocol, crate::PROTOCOL);
    assert!(matches!(server.check().await, Ok(GrantState::Valid { .. })));
    let snapshot = server.snapshot().await.expect("a snapshot");

    // Launch, message, and follow until each run ends.
    let scratch = home.join("keeper-live-project");
    let project_id = project(&server, &scratch).await;
    let thread_id = launch(&server, &project_id, "keeper live", "Say hello").await;
    let (cursor, first) = until_finished(&server, snapshot.sequence, &thread_id, None).await;
    message(&server, &thread_id, "Say hello again").await;
    until_finished(&server, cursor, &thread_id, Some(&first)).await;
    let transcript = server
        .transcript(&thread_id, None)
        .await
        .expect("a transcript");
    assert!(
        transcript.messages.len() >= 4,
        "{:?}",
        transcript.messages.len()
    );

    // Settle, archive, and find it in the archive.
    server
        .organize(&thread_id, Organize::Settle)
        .await
        .expect("settled");
    server
        .organize(&thread_id, Organize::Archive)
        .await
        .expect("archived");
    let archived = server.archived().await.expect("the archive");
    assert!(archived.threads.iter().any(|row| row.id == thread_id));

    // Give the credential back. The session is in T3's list before, so its
    // absence after says something.
    let found = server.found().await.expect("found");
    let program = crate::cli::resolve(
        &server.inner().config.environment,
        &found.home,
        server.inner().uid,
    )
    .expect("a cli");
    let cli = crate::cli::Cli::new(program, found.home, Duration::from_secs(10));
    let listed = cli.labelled(crate::cli::LABEL).await.expect("the sessions");
    assert!(listed.contains(&grant.session_id), "{listed:?}");
    server.revoke().await.expect("revoked");
    assert_eq!(server.check().await, Ok(GrantState::None));
    let listed = cli.labelled(crate::cli::LABEL).await.expect("the sessions");
    assert!(!listed.contains(&grant.session_id), "{listed:?}");
}
