//! The provider against a scripted T3 on loopback: one test per row of the
//! story's matrix, and one replay per recorded exchange the provider uses.
#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use std::future::poll_fn;
use std::sync::Arc;
use std::time::Duration;

use keeper_ports::companion::{
    BoxStream, CompanionError, CompanionServer, Cursor, GrantState, Organize, Pending, Role,
    SecretError, WatchEvent, WindowSession, WindowTarget,
};
use serde_json::{json, Value};

mod chat;
mod fake;
mod far_end;
mod hostile;
mod inv;
mod linked;
mod neighbours;
mod rooms;
mod speech;
mod watching;
mod workflows;

use fake::{at, body, fixture, me, Owners, Resp, Scene, ENVIRONMENT, SESSION, TOKEN};

const SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];

/// What the stream sends next, within a few seconds.
pub(crate) async fn next(stream: &mut BoxStream<'static, WatchEvent>) -> Option<WatchEvent> {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("the stream answers")
}

/// The argv keeper's session is issued with.
pub(crate) fn issue_argv(scene: &Scene) -> Vec<String> {
    let home = scene.home.to_string_lossy().into_owned();
    [
        "auth",
        "session",
        "issue",
        "--scope",
        "orchestration:read",
        "--scope",
        "orchestration:operate",
        "--ttl",
        "30d",
        "--label",
        "keeper",
        "--json",
        "--base-dir",
        &home,
    ]
    .map(str::to_owned)
    .to_vec()
}

pub(crate) fn revoke_argv(scene: &Scene, session: &str) -> Vec<String> {
    let home = scene.home.to_string_lossy().into_owned();
    ["auth", "session", "revoke", session, "--base-dir", &home]
        .map(str::to_owned)
        .to_vec()
}

/// Whether any request carried a credential.
fn credential_sent(scene: &Scene) -> bool {
    scene
        .server
        .requests()
        .iter()
        .any(|req| req.header("authorization").is_some())
}

/// A scene with keeper connected.
pub(crate) async fn connected() -> (Scene, crate::T3Server) {
    let scene = Scene::new();
    let provider = scene.provider();
    provider.issue().await.expect("issued");
    (scene, provider)
}

// ---- E01-REQ-04: finding the server ----------------------------------------

/// Found: the facts the environment document gives, fetched with no
/// credential, the protocol header and identity encoding.
#[tokio::test]
async fn a_running_server_of_the_persons_is_found() {
    let scene = Scene::new();
    let facts = scene.provider().probe().await.expect("found");
    assert_eq!(facts.environment_id, ENVIRONMENT);
    assert_eq!(facts.version, "0.1.17");
    assert_eq!(facts.protocol, 2);
    assert_eq!(
        facts.origin,
        format!("http://127.0.0.1:{}", scene.server.port)
    );
    for flag in [
        "threadSettlement",
        "threadSnooze",
        "threadPinning",
        "shellOlderSettled",
    ] {
        assert!(facts.capabilities.iter().any(|c| c == flag), "{flag}");
    }
    // `false`, an object and a number are not capabilities.
    for not in ["agentActivityPublishing", "fileAttachments", "wsAckWindow"] {
        assert!(!facts.capabilities.iter().any(|c| c == not), "{not}");
    }
    let requests = scene.server.requests();
    assert_eq!(requests.len(), 1);
    let asked = &requests[0];
    assert_eq!(asked.target, "/.well-known/t3/environment");
    assert_eq!(asked.header("authorization"), None);
    assert_eq!(asked.header("x-t3-orchestration-protocol"), Some("2"));
    assert_eq!(asked.header("accept-encoding"), Some("identity"));
}

/// No file, a dead pid, or nothing listening on its port: not running, and
/// nothing asked.
#[tokio::test]
async fn a_missing_or_stale_runtime_file_is_not_running() {
    let scene = Scene::new();
    let provider = scene.provider();
    let file = scene.home.join(crate::discover::RUNTIME_FILE);
    std::fs::remove_file(&file).expect("removed");
    assert_eq!(provider.probe().await, Err(CompanionError::NotRunning));

    let mut dead = scene.runtime_of(scene.server.port);
    dead["pid"] = json!(i32::MAX);
    scene.write_runtime(&dead);
    assert_eq!(provider.probe().await, Err(CompanionError::NotRunning));
    dead["pid"] = json!(0);
    scene.write_runtime(&dead);
    assert_eq!(provider.probe().await, Err(CompanionError::NotRunning));

    let free = std::net::TcpListener::bind("127.0.0.1:0").expect("a port");
    let port = free.local_addr().expect("an address").port();
    drop(free);
    scene.write_runtime(&scene.runtime_of(port));
    assert_eq!(provider.probe().await, Err(CompanionError::NotRunning));

    // Not even an environment document was asked for.
    assert!(scene.server.requests().is_empty());
    // And a home that is not named at all is no server either.
    let nowhere = crate::T3Server::with(
        scene.config(crate::Environment::default()),
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    assert_eq!(nowhere.probe().await, Err(CompanionError::NotRunning));
}

/// A runtime file of another owner, a port another user listens on, or an
/// owner that cannot be told: not the person's, and nothing asked.
#[tokio::test]
async fn a_server_not_the_persons_is_refused_before_any_request() {
    let scene = Scene::new();
    let other = me() + 1;
    for provider in [
        scene.provider_with(Some(other), Arc::new(crate::peer::System)),
        scene.provider_with(None, Arc::new(crate::peer::System)),
        scene.provider_with(Some(me()), Arc::new(Owners::listening(Ok(vec![other])))),
        scene.provider_with(
            Some(me()),
            Arc::new(Owners::listening(Ok(vec![me(), other]))),
        ),
        scene.provider_with(Some(me()), Arc::new(Owners::listening(Err(())))),
    ] {
        assert_eq!(provider.probe().await, Err(CompanionError::NotYours));
        assert_eq!(provider.issue().await, Err(CompanionError::NotYours));
    }
    // A runtime file that is not a regular file is not T3's either.
    let file = scene.home.join(crate::discover::RUNTIME_FILE);
    std::fs::remove_file(&file).expect("removed");
    std::fs::create_dir(&file).expect("a directory in its place");
    assert_eq!(
        scene.provider().probe().await,
        Err(CompanionError::NotYours)
    );
    assert!(scene.server.requests().is_empty());
    assert!(scene.argv().is_empty());
}

/// A host or origin that is not loopback over http is never connected to.
#[tokio::test]
async fn only_loopback_over_http_is_reached() {
    let scene = Scene::new();
    let provider = scene.provider();
    let port = scene.server.port;
    for (host, origin) in [
        ("192.168.1.5", format!("http://192.168.1.5:{port}")),
        ("example.org", format!("http://example.org:{port}")),
        ("127.0.0.1", format!("https://127.0.0.1:{port}")),
        ("192.168.1.5", format!("http://127.0.0.1:{port}")),
        ("127.0.0.1", format!("http://user@127.0.0.1:{port}")),
        ("127.0.0.1", format!("http://127.0.0.2:{port}")),
    ] {
        let mut runtime = scene.runtime_of(port);
        runtime["host"] = json!(host);
        runtime["origin"] = json!(origin);
        scene.write_runtime(&runtime);
        assert_eq!(
            provider.probe().await,
            Err(CompanionError::NotYours),
            "{origin}"
        );
    }
    // A port the file names apart from its origin's is not trusted either.
    let mut runtime = scene.runtime_of(port);
    runtime["port"] = json!(port.wrapping_add(1));
    scene.write_runtime(&runtime);
    assert_eq!(provider.probe().await, Err(CompanionError::NotYours));
    assert!(scene.server.requests().is_empty());

    // `localhost` is reached at 127.0.0.1.
    let mut runtime = scene.runtime_of(port);
    runtime["host"] = json!("localhost");
    runtime["origin"] = json!(format!("http://localhost:{port}"));
    scene.write_runtime(&runtime);
    let facts = provider.probe().await.expect("found");
    assert_eq!(facts.origin, format!("http://127.0.0.1:{port}"));
}

/// A server that calls itself `localhost` and listens on IPv6 alone is
/// reached there.
#[tokio::test]
async fn an_ipv6_only_localhost_is_reached() {
    let loopback = std::net::Ipv6Addr::LOCALHOST;
    if std::net::TcpListener::bind((loopback, 0)).is_err() {
        return; // no IPv6 here
    }
    let mut scene = Scene::new();
    scene.server = fake::FakeT3::start_on(loopback.into());
    let port = scene.server.port;
    let mut runtime = scene.runtime_of(port);
    runtime["host"] = json!("localhost");
    runtime["origin"] = json!(format!("http://localhost:{port}"));
    scene.write_runtime(&runtime);
    let provider = scene.provider();
    let facts = provider.probe().await.expect("found");
    assert_eq!(facts.origin, format!("http://[::1]:{port}"));
    provider.issue().await.expect("issued");
    provider.snapshot().await.expect("read");
    provider.archived().await.expect("over the socket");
}

/// A redirect is not followed, and a proxy in the environment is not used.
#[tokio::test]
async fn no_redirect_is_followed_and_no_proxy_is_used() {
    let scene = Scene::new();
    let elsewhere = fake::FakeT3::start();
    let target = format!(
        "http://127.0.0.1:{}/.well-known/t3/environment",
        elsewhere.port
    );
    scene.server.on_http(move |_| Resp::redirect(&target));
    assert_eq!(
        scene.provider().probe().await,
        Err(CompanionError::NotYours)
    );
    assert!(elsewhere.requests().is_empty());

    let proxy = fake::FakeT3::start();
    let address = format!("http://127.0.0.1:{}", proxy.port);
    for name in ["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        std::env::set_var(name, &address);
    }
    let scene = Scene::new();
    let provider = scene.provider();
    provider.probe().await.expect("found directly");
    provider.issue().await.expect("issued");
    provider.snapshot().await.expect("read directly");
    assert!(proxy.requests().is_empty());
}

/// Another protocol: `probe` says which, and nothing else runs the command
/// line or sends the credential.
#[tokio::test]
async fn another_protocol_version_is_named_and_nothing_more_is_asked() {
    for protocol in [Some(3), None] {
        let scene = Scene::new();
        let provider = scene.provider();
        provider.issue().await.expect("issued under protocol 2");
        let issued_runs = scene.argv().len();
        scene.server.on_http(move |req| {
            let mut environment = body("environment");
            match protocol {
                Some(protocol) => environment["orchestrationProtocolVersion"] = json!(protocol),
                None => {
                    environment
                        .as_object_mut()
                        .expect("an object")
                        .remove("orchestrationProtocolVersion");
                }
            }
            if req.path() == "/.well-known/t3/environment" {
                Resp::json(200, &environment)
            } else {
                Resp::empty(500)
            }
        });
        let before = scene.server.requests().len();
        let facts = provider.probe().await.expect("facts");
        assert_eq!(facts.protocol, protocol.unwrap_or(1));
        assert_eq!(facts.version, "0.1.17");
        let wrong = Err(CompanionError::WrongVersion("0.1.17".to_owned()));
        assert_eq!(provider.check().await, wrong);
        assert_eq!(provider.issue().await.map(drop), wrong.clone().map(drop));
        assert_eq!(provider.revoke().await, wrong.clone().map(drop));
        assert_eq!(provider.snapshot().await.map(drop), wrong.clone().map(drop));
        assert_eq!(provider.archived().await.map(drop), wrong.clone().map(drop));
        assert_eq!(
            provider.organize("t", Organize::Pin).await,
            wrong.clone().map(drop)
        );
        assert_eq!(
            provider.window_code().await.map(drop),
            wrong.clone().map(drop)
        );
        assert_eq!(provider.window_revoke().await, wrong.clone().map(drop));
        assert_eq!(
            provider.window_session().await.map(drop),
            wrong.clone().map(drop)
        );
        assert_eq!(
            provider.window_place(WindowTarget::Home).await.map(drop),
            wrong.clone().map(drop)
        );
        let mut watch = provider.watch(0);
        assert_eq!(
            next(&mut watch).await,
            Some(WatchEvent::Lost(CompanionError::WrongVersion(
                "0.1.17".to_owned()
            )))
        );
        assert_eq!(next(&mut watch).await, None);
        assert_eq!(scene.argv().len(), issued_runs);
        let after = &scene.server.requests()[before..];
        assert!(after
            .iter()
            .all(|req| req.header("authorization").is_none()));
        assert!(after
            .iter()
            .all(|req| req.path() == "/.well-known/t3/environment"));
    }
}

/// No command line: nothing runs.
#[tokio::test]
async fn without_a_command_line_issue_runs_nothing() {
    let scene = Scene::new();
    let empty = scene.dir.path().join("empty-path");
    std::fs::create_dir(&empty).expect("a directory");
    let environment = crate::Environment {
        cli: None,
        path: Some(empty.clone().into_os_string()),
        ..scene.environment()
    };
    let provider = crate::T3Server::with(
        scene.config(environment.clone()),
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    assert_eq!(provider.issue().await, Err(CompanionError::NoCli));
    assert!(scene.argv().is_empty());

    // `t3` on the PATH is found, then `<home>/bin/t3`.
    let forward = format!(
        "#!/bin/sh\nexec '{}' \"$@\"\n",
        scene.bin.join("t3").display()
    );
    let install = |at: &std::path::Path| {
        std::fs::write(at, &forward).expect("a forwarding script");
        fake::mode(at, 0o755);
    };
    let found =
        || crate::cli::resolve(&environment, &scene.home, Some(me())).map(|program| program.file);
    install(&empty.join("t3"));
    assert_eq!(found(), Ok(empty.join("t3")));
    std::fs::remove_file(empty.join("t3")).expect("removed");
    let bin = scene.home.join("bin");
    std::fs::create_dir(&bin).expect("a bin");
    fake::mode(&bin, 0o755);
    install(&bin.join("t3"));
    assert_eq!(found(), Ok(bin.join("t3")));
    provider
        .issue()
        .await
        .expect("issued by the home's command line");
}

// ---- E01-REQ-05: keeper's credential -----------------------------------------

/// Issued: the exact argv, the record in the store, no token in the grant,
/// the window's session forgotten and the previous session ended.
#[tokio::test]
async fn issue_takes_and_keeps_keepers_session() {
    let (scene, provider) = connected().await;
    assert_eq!(scene.argv(), vec![issue_argv(&scene)]);
    let record = scene.record().expect("kept");
    assert_eq!(record["token"], TOKEN);
    assert_eq!(record["sessionId"], SESSION);
    assert_eq!(record["scopes"], json!(SCOPES));
    assert_eq!(record["expiresAtMs"], at("2027-01-21T10:56:33.602Z"));
    assert_eq!(record["window"], Value::Null);
    assert_eq!(record["revoked"], false);
    assert_eq!(scene.secrets.keys(), [format!("companion/{ENVIRONMENT}")]);

    scene.cli_says(
        "pairing",
        &fixture("cli-pairing-create")["stdout"].to_string(),
        0,
    );
    provider.window_code().await.expect("a code");
    assert!(matches!(
        provider.window_session().await,
        Ok(WindowSession::Holds { .. })
    ));
    scene.issues("fake-token-second", "session-two", &SCOPES);
    let grant = provider.issue().await.expect("issued again");
    assert_eq!(grant.session_id, "session-two");
    assert!(!format!("{grant:?}").contains("fake-token"));
    assert_eq!(provider.window_session().await, Ok(WindowSession::Never));
    let argv = scene.argv();
    assert_eq!(argv.last(), Some(&revoke_argv(&scene, SESSION)));
    assert_eq!(scene.record().expect("kept")["token"], "fake-token-second");
}

/// Granted other than asked: given back, nothing kept.
#[tokio::test]
async fn a_session_granted_other_than_asked_is_given_back() {
    for scopes in [
        vec!["orchestration:read"],
        vec![
            "orchestration:read",
            "orchestration:operate",
            "access:write",
        ],
    ] {
        let scene = Scene::new();
        scene.issues(TOKEN, SESSION, &scopes);
        let refused = scene.provider().issue().await.expect_err("refused");
        assert!(matches!(refused, CompanionError::Refused(_)), "{refused:?}");
        assert!(
            refused.to_string().contains("other permissions"),
            "{refused}"
        );
        assert_eq!(
            scene.argv(),
            vec![issue_argv(&scene), revoke_argv(&scene, SESSION)]
        );
        assert!(scene.secrets.keys().is_empty());
    }
}

/// Core-S7: missing or mixed-type scopes on primary issuance are rejected and
/// routed through the session cleanup / owed-debt path rather than losing the id.
#[tokio::test]
async fn malformed_primary_scopes_are_rejected_and_ended_or_owed() {
    let expires_at = fixture("cli-session-issue")["stdout"]["expiresAt"].clone();
    let payloads = [
        json!({
            "token": TOKEN,
            "sessionId": SESSION,
            "expiresAt": expires_at,
        }),
        json!({
            "token": TOKEN,
            "sessionId": SESSION,
            "scopes": ["orchestration:read", "orchestration:operate", null],
            "expiresAt": expires_at,
        }),
    ];
    for payload in &payloads {
        // Revocation succeeds: session is ended immediately and nothing stored.
        let scene = Scene::new();
        scene.cli_says("issue", &payload.to_string(), 0);
        let refused = scene.provider().issue().await.expect_err("refused");
        assert!(matches!(refused, CompanionError::Refused(_)), "{refused:?}");
        assert!(
            scene.argv().contains(&revoke_argv(&scene, SESSION)),
            "issued session must be revoked: {:?}",
            scene.argv()
        );
        assert!(scene.secrets.keys().is_empty());

        // Revocation fails: session is recorded as owed (never lost) and no active token stored.
        let scene = Scene::new();
        scene.cli_says("issue", &payload.to_string(), 0);
        scene.cli_says("revoke", "", 1);
        scene.cli_says("list", &json!([{ "sessionId": SESSION }]).to_string(), 0);
        let refused = scene.provider().issue().await.expect_err("refused");
        assert!(matches!(refused, CompanionError::Refused(_)), "{refused:?}");
        let stored = scene.record().expect("owed record stored");
        assert_eq!(stored["token"], Value::Null);
        assert_eq!(stored["owed"][0]["sessionId"], SESSION);
    }
}

/// Core-S7: a primary renewal whose `expiresAt` is already at or before the
/// current clock is rejected, revoked (or owed with a conservative future
/// lifetime), and leaves the previous working grant untouched.
#[tokio::test]
async fn primary_renewal_with_already_past_expiry_is_rejected_and_cleaned_up() {
    let past_payload = json!({
        "token": "fake-token-past",
        "sessionId": "session-past",
        "scopes": SCOPES,
        "expiresAt": fake::NOW,
    });

    // 1. Revocation succeeds: previous grant survives and `session-past` is revoked.
    let (scene, provider) = connected().await;
    let before = scene.record().expect("previous grant");
    scene.cli_says("issue", &past_payload.to_string(), 0);
    assert_eq!(provider.issue().await, Err(CompanionError::Protocol));
    assert!(
        scene.argv().contains(&revoke_argv(&scene, "session-past")),
        "past-expiry session must be revoked: {:?}",
        scene.argv()
    );
    assert_eq!(scene.record().expect("still kept"), before);

    // 2. Revocation fails: previous grant survives and `session-past` is owed
    //    with a conservative future lifetime so it is not discarded on retry.
    let (scene, provider) = connected().await;
    scene.cli_says("issue", &past_payload.to_string(), 0);
    scene.cli_says("revoke", "", 1);
    scene.cli_says(
        "list",
        &json!([{ "sessionId": "session-past" }]).to_string(),
        0,
    );
    assert_eq!(provider.issue().await, Err(CompanionError::Protocol));
    let stored = scene.record().expect("kept");
    assert_eq!(stored["sessionId"], SESSION);
    assert_eq!(stored["owed"][0]["sessionId"], "session-past");
    assert!(
        stored["owed"][0]["expiresAtMs"].as_u64().unwrap_or(0) > at(fake::NOW),
        "owed past-expiry session gets conservative future lifetime bound"
    );
}

/// A store that reads and keeps nothing.
struct ReadOnly;

impl keeper_ports::companion::Secrets for ReadOnly {
    fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Err(SecretError("read-only".to_owned()))
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Err(SecretError("read-only".to_owned()))
    }
}

/// A store that does not keep it: the new session is given back.
#[tokio::test]
async fn a_session_the_store_does_not_keep_is_given_back() {
    let scene = Scene::new();
    let mut config = scene.config(scene.environment());
    config.secrets = Arc::new(ReadOnly);
    let provider = crate::T3Server::with(
        config,
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    let refused = provider.issue().await.expect_err("refused");
    assert!(refused.to_string().contains("did not keep"), "{refused}");
    assert_eq!(
        scene.argv(),
        vec![issue_argv(&scene), revoke_argv(&scene, SESSION)]
    );
}

/// The command line failing says only its exit status, and stays quiet
/// about what it printed.
#[tokio::test]
async fn a_failing_command_line_says_only_its_status() {
    let scene = Scene::new();
    scene.cli_says("issue", "secret-looking output", 3);
    let refused = scene.provider().issue().await.expect_err("refused");
    assert_eq!(
        refused.to_string(),
        "T3's command line failed (exit status 3)."
    );
    scene.cli_says("issue", "not json", 0);
    assert_eq!(
        scene.provider().issue().await,
        Err(CompanionError::Protocol)
    );
}

/// A command line that hangs is stopped at its bound, and killed.
#[tokio::test]
async fn a_hanging_command_line_is_bounded() {
    let scene = Scene::new();
    std::fs::write(scene.bin.join("issue.sleep"), "30").expect("a pause");
    let mut timing = fake::timing();
    timing.cli = Duration::from_millis(300);
    let provider = crate::T3Server::with(
        scene.config(scene.environment()),
        timing,
        Some(me()),
        Arc::new(crate::peer::System),
    );
    let started = std::time::Instant::now();
    let refused = provider.issue().await.expect_err("refused");
    assert!(
        refused.to_string().contains("did not answer in time"),
        "{refused}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

// ---- E01-REQ-06: keeping it ------------------------------------------------

/// It holds: `check` asks T3 and answers its end.
#[tokio::test]
async fn check_answers_a_session_that_holds() {
    let (scene, provider) = connected().await;
    assert_eq!(
        provider.check().await,
        Ok(GrantState::Valid {
            expires_at_ms: at("2027-01-21T10:55:18.356Z")
        })
    );
    let asked = scene
        .server
        .requests()
        .into_iter()
        .find(|req| req.path() == "/api/auth/session")
        .expect("asked");
    assert_eq!(
        asked.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
    assert_eq!(scene.argv().len(), 1, "nothing renewed");
}

/// Under 3 days left and still holding: a new one is issued, the old ended.
#[tokio::test]
async fn a_session_near_its_end_is_renewed() {
    let (scene, provider) = connected().await;
    scene.clock.set(at("2027-01-19T12:00:00.000Z"));
    scene.issues_until(
        "fake-token-renewed",
        "session-renewed",
        &SCOPES,
        "2027-02-18T12:00:00.000Z",
    );
    assert_eq!(
        provider.check().await,
        Ok(GrantState::Valid {
            expires_at_ms: at("2027-02-18T12:00:00.000Z")
        })
    );
    assert!(scene
        .server
        .requests()
        .iter()
        .any(|req| req.path() == "/api/auth/session"));
    let argv = scene.argv();
    assert_eq!(
        argv[1..],
        [issue_argv(&scene), revoke_argv(&scene, SESSION)]
    );
    assert_eq!(
        scene.record().expect("kept")["sessionId"],
        "session-renewed"
    );
}

/// Ended by its time, or said to be by T3: another is issued.
#[tokio::test]
async fn an_expired_session_is_issued_again() {
    let (scene, provider) = connected().await;
    scene.clock.set(at("2027-01-22T00:00:00.000Z"));
    scene.issues_until(
        "fake-token-new",
        "session-new",
        &SCOPES,
        "2027-02-21T00:00:00.000Z",
    );
    let before = scene.server.requests().len();
    assert!(matches!(
        provider.check().await,
        Ok(GrantState::Valid { .. })
    ));
    // An ended credential is not even sent.
    assert!(scene.server.requests()[before..]
        .iter()
        .all(|req| req.header("authorization").is_none()));
    assert_eq!(scene.argv()[2], revoke_argv(&scene, SESSION));

    let (scene, provider) = connected().await;
    scene.server.on_http(|req| match req.path() {
        "/api/auth/session" => Resp::recorded("http-401-expired-token"),
        _ => Resp::recorded("environment"),
    });
    scene.issues("fake-token-new", "session-new", &SCOPES);
    assert!(matches!(
        provider.check().await,
        Ok(GrantState::Valid { .. })
    ));
    assert_eq!(scene.argv()[2], revoke_argv(&scene, SESSION));
    assert_eq!(scene.record().expect("kept")["token"], "fake-token-new");
}

/// Revoked by the person in T3: dropped, a tombstone kept until the next
/// `issue`, and no new session issued on its own.
#[tokio::test]
async fn a_revoked_session_is_dropped_and_not_renewed() {
    let (scene, provider) = connected().await;
    scene.server.on_http(|req| match req.path() {
        "/api/auth/session" | "/api/orchestration/shell" => {
            Resp::recorded("http-401-revoked-token")
        }
        _ => Resp::recorded("environment"),
    });
    assert_eq!(provider.check().await, Ok(GrantState::Revoked));
    let record = scene.record().expect("a tombstone");
    assert_eq!(record["revoked"], true);
    assert_eq!(record["token"], Value::Null);
    let before = scene.server.requests().len();
    assert_eq!(provider.check().await, Ok(GrantState::Revoked));
    assert_eq!(provider.snapshot().await, Err(CompanionError::Revoked));
    assert!(scene.server.requests()[before..]
        .iter()
        .all(|req| req.header("authorization").is_none()));
    assert_eq!(scene.argv().len(), 1, "nothing issued on its own");

    // A read that meets the revocation drops it as well.
    let (scene, provider) = connected().await;
    scene.server.on_http(|req| match req.path() {
        "/api/orchestration/shell" => Resp::recorded("http-401-revoked-token"),
        _ => Resp::recorded("environment"),
    });
    assert_eq!(provider.snapshot().await, Err(CompanionError::Revoked));
    assert_eq!(scene.record().expect("a tombstone")["revoked"], true);
    // Connecting again issues a new one.
    scene.issues("fake-token-again", "session-again", &SCOPES);
    provider.issue().await.expect("issued");
    assert_eq!(scene.record().expect("kept")["revoked"], false);
}

/// `revoke` forgets the credential even when T3 cannot be told, and says so.
#[tokio::test]
async fn revoke_forgets_even_when_t3_is_not_told() {
    let (scene, provider) = connected().await;
    provider.revoke().await.expect("revoked");
    assert_eq!(scene.argv()[1], revoke_argv(&scene, SESSION));
    assert!(scene.secrets.keys().is_empty());
    assert_eq!(provider.check().await, Ok(GrantState::None));
    assert_eq!(
        provider.revoke().await,
        Ok(()),
        "nothing held, nothing to do"
    );

    let (scene, provider) = connected().await;
    scene.cli_says("revoke", "", 1);
    let refused = provider.revoke().await.expect_err("not told");
    assert!(matches!(refused, CompanionError::Refused(_)));
    assert!(
        refused.to_string().contains("could not be told"),
        "{refused}"
    );
    assert_eq!(scene.record().expect("the debt")["token"], Value::Null);
}

/// `check` is bounded whatever the server does.
#[tokio::test]
async fn check_is_bounded() {
    let (scene, provider) = connected().await;
    scene.server.on_http(|req| {
        if req.path() == "/api/auth/session" {
            std::thread::sleep(Duration::from_secs(20));
        }
        Resp::recorded("environment")
    });
    let mut timing = fake::timing();
    timing.check = Duration::from_millis(500);
    let bounded = crate::T3Server::with(
        scene.config(scene.environment()),
        timing,
        Some(me()),
        Arc::new(crate::peer::System),
    );
    let started = std::time::Instant::now();
    assert_eq!(bounded.check().await, Err(CompanionError::Unreachable));
    assert!(started.elapsed() < Duration::from_secs(3));
    drop(provider);
}

// ---- The window --------------------------------------------------------------

/// The window's places, its sign-in code and its end.
#[tokio::test]
async fn the_window_is_placed_signed_in_and_ended() {
    let (scene, provider) = connected().await;
    let origin = format!("http://127.0.0.1:{}", scene.server.port);
    let place = provider
        .window_place(WindowTarget::Home)
        .await
        .expect("home");
    assert_eq!(
        (place.url.as_str(), place.origin.as_str()),
        (format!("{origin}/").as_str(), origin.as_str())
    );
    let place = provider
        .window_place(WindowTarget::Thread {
            id: "t-1".to_owned(),
            prompt: None,
        })
        .await
        .expect("a thread");
    assert_eq!(place.url, format!("{origin}/{ENVIRONMENT}/t-1"));
    let place = provider
        .window_place(WindowTarget::Thread {
            id: "t-1".to_owned(),
            prompt: Some("   ".to_owned()),
        })
        .await
        .expect("a thread with blank prompt");
    assert_eq!(place.url, format!("{origin}/{ENVIRONMENT}/t-1"));
    let place = provider
        .window_place(WindowTarget::Thread {
            id: "t-1".to_owned(),
            prompt: Some("draft & check=1 #now\nŻółw".to_owned()),
        })
        .await
        .expect("a thread with prompt");
    let parsed = url::Url::parse(&place.url).expect("a valid thread prompt url");
    let segments: Vec<&str> = parsed.path_segments().expect("segments").collect();
    assert_eq!(segments, [ENVIRONMENT, "t-1"]);
    let query_pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        query_pairs,
        [("prompt".to_owned(), "draft & check=1 #now\nŻółw".to_owned())]
    );
    let place = provider
        .window_place(WindowTarget::New {
            project_id: None,
            prompt: Some("fix the build & ship".to_owned()),
        })
        .await
        .expect("new");
    assert_eq!(
        place.url,
        format!("{origin}/new?prompt=fix+the+build+%26+ship")
    );
    for blank in [None, Some(String::new()), Some("  \n\t ".to_owned())] {
        let place = provider
            .window_place(WindowTarget::New {
                project_id: None,
                prompt: blank.clone(),
            })
            .await
            .expect("empty new conversation");
        assert_eq!(
            place.url,
            format!("{origin}/?new=1"),
            "T3 v0.1.17 rejects /new without a prompt ({blank:?})"
        );
    }
    assert_eq!(scene.argv().len(), 1, "placing issues nothing");
}

/// C2-REQ-01 / C2-REQ-02: every URL `window_place` produces satisfies T3 v0.1.17's
/// own link parser rules (`packages/shared/src/promptLinks.ts`):
/// - `/new` is only emitted when `prompt` is non-empty after trim and <= 8,000 UTF-16 units;
/// - an empty or blank new-conversation target opens `/?new=1` (`_chat.index.tsx` draft landing);
/// - a thread target uses `/<env>/<encoded-thread-id>` with `?prompt=<draft>` only when non-blank.
#[tokio::test]
async fn window_places_follow_t3_v0_1_17_link_parser_rules() {
    let (_scene, provider) = connected().await;
    let t3_prompt_ok = |url: &url::Url| -> Result<Option<String>, &'static str> {
        let prompt = url
            .query_pairs()
            .find(|(key, _)| key == "prompt")
            .map(|(_, value)| value.into_owned());
        let Some(raw) = prompt else {
            return Ok(None);
        };
        if raw.encode_utf16().count() > 8_000 {
            return Err("prompt-too-long");
        }
        let trimmed = raw.trim();
        Ok((!trimmed.is_empty()).then(|| trimmed.to_owned()))
    };

    // Empty / blank new conversation must NOT hit `/new` (T3 returns missing-prompt).
    for target in [
        WindowTarget::Home,
        WindowTarget::New {
            project_id: None,
            prompt: None,
        },
        WindowTarget::New {
            project_id: None,
            prompt: Some(String::new()),
        },
        WindowTarget::New {
            project_id: None,
            prompt: Some(" \r\n\t ".to_owned()),
        },
    ] {
        // What is new is told from what is only shown again.
        let query = matches!(target, WindowTarget::New { .. }).then_some("new=1");
        let place = provider.window_place(target).await.expect("place");
        let parsed = url::Url::parse(&place.url).expect("url");
        assert_eq!(parsed.path(), "/", "must open index draft landing");
        assert_eq!(parsed.query(), query);
        assert_eq!(parsed.fragment(), None);
    }

    // New conversation with text hits `/new?prompt=...` and passes `parseNewThreadLink`.
    let place = provider
        .window_place(WindowTarget::New {
            project_id: None,
            prompt: Some("hello & world = 100%".to_owned()),
        })
        .await
        .expect("new with prompt");
    let parsed = url::Url::parse(&place.url).expect("url");
    assert_eq!(parsed.path(), "/new");
    assert_eq!(
        t3_prompt_ok(&parsed),
        Ok(Some("hello & world = 100%".to_owned()))
    );

    // Thread with and without text matches `isThreadRoutePathname` and `parseThreadLinkPrompt`.
    for (id, prompt, expected_prompt) in [
        ("t-plain", None, None),
        ("t-plain", Some(""), None),
        ("t-plain", Some("   "), None),
        ("t-plain", Some("draft text"), Some("draft text")),
        (
            "mcp:launch:abc%2F1",
            Some("line 1\nline 2 & more"),
            Some("line 1\nline 2 & more"),
        ),
    ] {
        let place = provider
            .window_place(WindowTarget::Thread {
                id: id.to_owned(),
                prompt: prompt.map(str::to_owned),
            })
            .await
            .expect("thread place");
        let parsed = url::Url::parse(&place.url).expect("url");
        let segments: Vec<&str> = parsed.path_segments().expect("segments").collect();
        assert_eq!(segments.len(), 2, "{}", place.url);
        assert_eq!(segments[0], ENVIRONMENT);
        assert_eq!(read_back(segments[1]), id);
        assert_eq!(
            t3_prompt_ok(&parsed),
            Ok(expected_prompt.map(str::to_owned))
        );
        if expected_prompt.is_none() {
            assert_eq!(parsed.query(), None);
        }
    }
}

/// C2-REQ-06 / C2-REQ-08 / CV/AD-5 / CO/AD-2: a pinned thread on a linked
/// environment opens at `/linked/<via>/<environment>/<thread>?connect=true` on
/// the same loopback origin, verifies pairing via `peerLinks.names` and
/// reachability via `peerLinks.subscribeThread`, and refuses clearly when the
/// link is not paired or the other machine is asleep.
#[tokio::test]
async fn linked_window_place_builds_loopback_url_and_reports_unpaired_or_asleep() {
    let (scene, provider) = connected().await;
    let origin = format!("http://127.0.0.1:{}", scene.server.port);

    // Same environment as local T3: opens as a direct local thread without peer checks.
    let local = provider
        .window_place(WindowTarget::LinkedThread {
            environment_id: ENVIRONMENT.to_owned(),
            id: "t-local".to_owned(),
            prompt: Some("draft".to_owned()),
        })
        .await
        .expect("local env thread");
    assert_eq!(
        local.url,
        format!("{origin}/{ENVIRONMENT}/t-local?prompt=draft")
    );
    assert_eq!(local.origin, origin);

    // Paired & awake linked environment: returns `/linked/<via>/<env>/<thread>?connect=true`
    // (with `&prompt=` when given) on the SAME loopback origin.
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.recv() {
            if frame["_tag"] != "Request" {
                continue;
            }
            let id = frame["id"].as_str().unwrap_or("");
            match frame["tag"].as_str() {
                Some("peerLinks.names") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Success",
                            "value": { "links": [{ "environmentId": "env-peer-1", "label": "Peer" }] }
                        }
                    }));
                }
                Some("peerLinks.subscribeThread") => {
                    ws.send(&json!({
                        "_tag": "Chunk",
                        "requestId": id,
                        "values": [{ "kind": "snapshot" }]
                    }));
                }
                _ => {}
            }
        }
    });
    let linked = provider
        .window_place(WindowTarget::LinkedThread {
            environment_id: "env-peer-1".to_owned(),
            id: "t-remote-1".to_owned(),
            prompt: None,
        })
        .await
        .expect("linked place");
    assert_eq!(linked.origin, origin);
    assert_eq!(
        linked.url,
        format!("{origin}/linked/{ENVIRONMENT}/env-peer-1/t-remote-1?connect=true")
    );

    let linked_draft = provider
        .window_place(WindowTarget::LinkedThread {
            environment_id: "env-peer-1".to_owned(),
            id: "t-remote-1".to_owned(),
            prompt: Some("check & report".to_owned()),
        })
        .await
        .expect("linked place with draft");
    let parsed = url::Url::parse(&linked_draft.url).expect("valid url");
    let segments: Vec<&str> = parsed.path_segments().expect("segments").collect();
    assert_eq!(
        segments,
        ["linked", ENVIRONMENT, "env-peer-1", "t-remote-1"]
    );
    let pairs: Vec<(String, String)> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        pairs,
        [
            ("connect".to_owned(), "true".to_owned()),
            ("prompt".to_owned(), "check & report".to_owned()),
        ]
    );

    // Unpaired link: `peerLinks.names` does not list `env-unpaired`.
    assert_eq!(
        provider
            .window_place(WindowTarget::LinkedThread {
                environment_id: "env-unpaired".to_owned(),
                id: "t-remote-1".to_owned(),
                prompt: None,
            })
            .await,
        Err(CompanionError::LinkNotPaired)
    );

    // Paired link, but peer machine is asleep / unreachable.
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.recv() {
            if frame["_tag"] != "Request" {
                continue;
            }
            let id = frame["id"].as_str().unwrap_or("");
            match frame["tag"].as_str() {
                Some("peerLinks.names") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Success",
                            "value": { "links": [{ "environmentId": "env-peer-1", "label": "Peer" }] }
                        }
                    }));
                }
                Some("peerLinks.subscribeThread") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Failure",
                            "cause": {
                                "_tag": "Fail",
                                "error": {
                                    "_tag": "PeerLinkThreadReadError",
                                    "reason": "unreachable",
                                    "label": "Peer",
                                    "message": "Peer did not answer."
                                }
                            }
                        }
                    }));
                }
                _ => {}
            }
        }
    });
    assert_eq!(
        provider
            .window_place(WindowTarget::LinkedThread {
                environment_id: "env-peer-1".to_owned(),
                id: "t-remote-1".to_owned(),
                prompt: None,
            })
            .await,
        Err(CompanionError::PeerUnreachable)
    );

    // Paired link whose remote token was rejected there: its own word, not "never paired".
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.recv() {
            if frame["_tag"] != "Request" {
                continue;
            }
            let id = frame["id"].as_str().unwrap_or("");
            match frame["tag"].as_str() {
                Some("peerLinks.names") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Success",
                            "value": { "links": [{ "environmentId": "env-peer-1", "label": "Peer" }] }
                        }
                    }));
                }
                Some("peerLinks.subscribeThread") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Failure",
                            "cause": {
                                "_tag": "Fail",
                                "error": {
                                    "_tag": "PeerLinkThreadReadError",
                                    "reason": "rejected",
                                    "label": "Peer",
                                    "message": "Peer refused the read."
                                }
                            }
                        }
                    }));
                }
                _ => {}
            }
        }
    });
    assert_eq!(
        provider
            .window_place(WindowTarget::LinkedThread {
                environment_id: "env-peer-1".to_owned(),
                id: "t-remote-1".to_owned(),
                prompt: None,
            })
            .await,
        Err(CompanionError::LinkRefused)
    );
}

#[tokio::test]
async fn the_window_sign_in_and_end_work() {
    let (scene, provider) = connected().await;
    let origin = format!("http://127.0.0.1:{}", scene.server.port);
    let _ = provider
        .window_place(WindowTarget::Home)
        .await
        .expect("home");

    assert_eq!(provider.window_session().await, Ok(WindowSession::Never));
    scene.cli_says(
        "pairing",
        &fixture("cli-pairing-create")["stdout"].to_string(),
        0,
    );
    let code = provider.window_code().await.expect("a code");
    assert_eq!(code.url, format!("{origin}/pair#token=FAKEPAIRCODE"));
    assert!(!format!("{code:?}").contains("FAKEPAIRCODE"));
    let home = scene.home.to_string_lossy().into_owned();
    assert_eq!(
        scene.argv()[1],
        [
            "auth",
            "pairing",
            "create",
            "--label",
            "keeper window",
            "--json",
            "--base-dir",
            &home
        ]
    );
    let ends = at(fake::NOW) + 30 * 24 * 60 * 60 * 1000;
    assert_eq!(
        provider.window_session().await,
        Ok(WindowSession::Holds {
            expires_at_ms: ends
        })
    );
    scene.clock.set(ends);
    assert_eq!(provider.window_session().await, Ok(WindowSession::Expired));

    let mut sessions = fixture("cli-session-list")["stdout"].clone();
    sessions.as_array_mut().expect("a list").push(json!({
        "sessionId": "window-1", "client": { "label": "keeper window" }
    }));
    scene.cli_says("list", &sessions.to_string(), 0);
    provider.window_revoke().await.expect("ended");
    let argv = scene.argv();
    assert_eq!(
        argv[argv.len() - 2],
        ["auth", "session", "list", "--json", "--base-dir", &home]
    );
    assert_eq!(argv[argv.len() - 1], revoke_argv(&scene, "window-1"));
    assert_eq!(provider.window_session().await, Ok(WindowSession::Never));

    // Told or not, the window's session is forgotten.
    scene.cli_says(
        "pairing",
        &fixture("cli-pairing-create")["stdout"].to_string(),
        0,
    );
    provider.window_code().await.expect("a code");
    scene.cli_says("list", "", 2);
    assert!(provider.window_revoke().await.is_err());
    assert_eq!(provider.window_session().await, Ok(WindowSession::Never));
}

// ---- Replays: what the provider reads --------------------------------------

/// The shell, decoded: rows, states, and the older settled count.
#[tokio::test]
async fn the_recorded_shell_is_read() {
    let (scene, provider) = connected().await;
    let snapshot = provider.snapshot().await.expect("a snapshot");
    let shell = body("http-shell");
    assert_eq!(
        snapshot.sequence,
        shell["snapshotSequence"].as_u64().expect("a sequence")
    );
    assert_eq!(snapshot.environment_id, ENVIRONMENT, "whose list it is");
    assert_eq!(
        snapshot.threads.len(),
        shell["threads"].as_array().expect("rows").len()
    );
    assert_eq!(
        snapshot.projects.len(),
        shell["projects"].as_array().expect("rows").len()
    );
    let idle = snapshot
        .threads
        .iter()
        .find(|row| row.title == "Idle thread")
        .expect("idle");
    assert_eq!(
        (idle.active, idle.finished.clone(), idle.pending),
        (false, None, None)
    );
    assert_eq!(idle.model.as_deref(), Some("stub-model"));
    assert_eq!(idle.updated_at_ms, at("2026-12-22T10:55:31.835Z"));
    let asked = scene
        .server
        .requests()
        .into_iter()
        .find(|req| req.path() == "/api/orchestration/shell")
        .expect("asked");
    assert_eq!(
        asked.target,
        "/api/orchestration/shell?omitIdleSubagents=1&omitOlderSettled=1"
    );
    assert_eq!(asked.header("x-t3-orchestration-protocol"), Some("2"));
}

/// Every state of the recorded rows maps as the protocol note says.
#[test]
fn the_recorded_states_decode() {
    let states = fixture("thread-states");
    let mut rows = Vec::new();
    fn collect(value: &Value, rows: &mut Vec<Value>) {
        match value {
            Value::Object(map) => {
                if map.contains_key("id")
                    && map.contains_key("status")
                    && map.contains_key("projectId")
                {
                    rows.push(value.clone());
                }
                map.values().for_each(|inner| collect(inner, rows));
            }
            Value::Array(items) => items.iter().for_each(|inner| collect(inner, rows)),
            _ => {}
        }
    }
    collect(&states, &mut rows);
    assert!(!rows.is_empty());
    for raw in rows {
        let row = crate::decode::thread(&raw).expect("a row");
        let status = raw["status"].as_str().unwrap_or_default();
        let runs = raw["activeRunId"].is_string()
            || raw["activityRunStatus"].is_string()
            || ["preparing", "queued", "starting", "running", "waiting"].contains(&status);
        assert_eq!(row.active, runs, "{status}");
        match raw["pendingRuntimeRequest"]["kind"].as_str() {
            Some("user_input") => assert_eq!(row.pending, Some(Pending::Question)),
            Some(_) => assert_eq!(row.pending, Some(Pending::Approval)),
            None => assert_eq!(row.pending, None),
        }
        assert_eq!(
            row.request_id.as_deref(),
            raw["pendingRuntimeRequest"]["id"].as_str()
        );
        assert_eq!(row.settled, raw["settledOverride"] == "settled");
        if row.active || raw["latestRunCompletedAt"].is_null() {
            assert_eq!(row.finished, None);
        } else {
            assert_eq!(
                row.finished.expect("ended").id,
                raw["latestRunId"].as_str().expect("an id")
            );
        }
    }
    // A subagent row names its parent; a fork does not.
    let mut subagent = body("http-shell")["threads"][0].clone();
    subagent["lineage"] = json!({ "parentThreadId": "p", "relationshipToParent": "subagent" });
    assert_eq!(
        crate::decode::thread(&subagent)
            .expect("a row")
            .subagent_of
            .as_deref(),
        Some("p")
    );
    subagent["lineage"]["relationshipToParent"] = json!("fork");
    assert_eq!(
        crate::decode::thread(&subagent).expect("a row").subagent_of,
        None
    );
    // Missing, null and the wrong type are alike; no id is no row.
    assert_eq!(
        crate::decode::thread(&json!({ "id": "x", "title": 7 }))
            .expect("a row")
            .title,
        ""
    );
    assert!(crate::decode::thread(&json!({ "title": "no id" })).is_none());
}

/// C2-REQ-03 / C2-REQ-04 / C2-REQ-05: decoder fixtures for `group`, `tags`,
/// `pinOrderKey` and project `pinnedAt`; missing, null or mistyped fields
/// decode to empty/`None` so older servers leave the list unchanged.
#[test]
fn thread_and_project_organisation_fields_decode() {
    let mut project_raw = body("http-shell")["projects"][0].clone();
    let legacy_project = crate::decode::project(&project_raw).expect("legacy project");
    assert_eq!(legacy_project.pinned_at_ms, None);

    project_raw["pinnedAt"] = json!("2026-12-22T10:55:31.815Z");
    let pinned_project = crate::decode::project(&project_raw).expect("pinned project");
    assert_eq!(
        pinned_project.pinned_at_ms,
        Some(at("2026-12-22T10:55:31.815Z"))
    );

    project_raw["pinnedAt"] = json!("not-a-date");
    assert_eq!(
        crate::decode::project(&project_raw)
            .expect("bad date")
            .pinned_at_ms,
        None
    );

    let mut thread_raw = body("http-shell")["threads"][0].clone();
    let legacy_thread = crate::decode::thread(&thread_raw).expect("legacy thread");
    assert_eq!(legacy_thread.pin_order_key, None);
    assert_eq!(legacy_thread.group, None);
    assert!(legacy_thread.tags.is_empty());

    thread_raw["pinnedAt"] = json!("2026-12-22T10:55:31.815Z");
    thread_raw["pinOrderKey"] = json!("  a0  ");
    thread_raw["group"] = json!({
        "id": "grp-release",
        "name": "  Release train  ",
        "icon": { "kind": "emoji", "emoji": "🚢" }
    });
    thread_raw["tags"] = json!(["urgent", "  v1  ", "", "   ", 42, "urgent", "alpha"]);
    let rich = crate::decode::thread(&thread_raw).expect("rich thread");
    assert_eq!(rich.pin_order_key.as_deref(), Some("a0"));
    assert_eq!(
        rich.group,
        Some(keeper_ports::companion::ThreadGroup {
            id: "grp-release".to_owned(),
            name: "Release train".to_owned(),
        })
    );
    assert_eq!(rich.tags, ["urgent", "v1", "alpha"]);

    // Missing, null, empty or mistyped values collapse to None / empty.
    for bad_group in [
        json!(null),
        json!("not-an-object"),
        json!({ "id": "  ", "name": "Ok" }),
        json!({ "id": "g1", "name": "   " }),
        json!({ "id": "g1" }),
    ] {
        let mut raw = body("http-shell")["threads"][0].clone();
        raw["group"] = bad_group;
        raw["pinOrderKey"] = json!("   ");
        raw["tags"] = json!("not-an-array");
        let decoded = crate::decode::thread(&raw).expect("decoded");
        assert_eq!(decoded.group, None);
        assert_eq!(decoded.pin_order_key, None);
        assert!(decoded.tags.is_empty());
    }
}

/// A transcript: the two kinds of message in order, the agent's tool calls
/// counted and T3's own preparation of its folder not.
#[tokio::test]
async fn the_recorded_transcript_is_read() {
    let (_scene, provider) = connected().await;
    let recorded = body("http-transcript");
    let id = recorded["threadId"].as_str().expect("an id");
    let transcript = provider.transcript(id, None).await.expect("a transcript");
    assert_eq!(transcript.thread_id, id);
    assert_eq!(transcript.title, "First thread");
    assert_eq!(transcript.next, None);
    let said: Vec<(Role, &str, u32)> = transcript
        .messages
        .iter()
        .map(|m| (m.role, m.text.as_str(), m.tool_calls))
        .collect();
    assert_eq!(
        said,
        [
            (Role::Person, "Say hello", 0),
            (Role::Model, "Hello from the stub agent.", 0),
            (Role::Person, "Say hello again", 0),
            (Role::Model, "Hello from the stub agent.", 0),
        ]
    );
    assert!(transcript
        .messages
        .iter()
        .all(|m| !m.inherited && m.at_ms > 0));
    let mut called = recorded.clone();
    let prepared = &mut called["items"][1]["item"];
    assert_eq!(prepared["type"], "command_execution");
    prepared["id"] = json!("turn-item:provider:stub:native-item:tool-1");
    let counted = crate::decode::transcript(&called).expect("a transcript");
    assert_eq!(counted.messages[1].tool_calls, 1);
    let items = recorded["items"].as_array().expect("items");
    assert_eq!(
        transcript.last_id.as_deref(),
        items.last().and_then(|item| item["item"]["id"].as_str())
    );
    assert_eq!(
        provider
            .transcript("00000000-0000-4000-8000-000000000404", None)
            .await,
        Err(CompanionError::ThreadNotFound)
    );
}

/// Inherited items, attachments, and what is too large to send.
#[tokio::test]
async fn a_transcript_names_what_is_inherited_and_refuses_what_is_too_large() {
    let mut recorded = body("http-transcript");
    recorded["items"][0]["sourceThreadId"] = json!("another-thread");
    recorded["items"][0]["item"]["attachments"] = json!([{ "name": "plan.md" }, "notes.txt"]);
    let transcript = crate::decode::transcript(&recorded).expect("decoded");
    assert!(transcript.messages[0].inherited);
    assert_eq!(transcript.messages[0].attachments, ["plan.md", "notes.txt"]);

    let (scene, provider) = connected().await;
    scene.server.on_http(|req| {
        if req.path().ends_with("/transcript") {
            Resp::json(
                400,
                &json!({ "code": "bad_request", "reason": "thread_transcript_too_large" }),
            )
        } else {
            Resp::recorded("environment")
        }
    });
    let refused = provider.transcript("t1", None).await.expect_err("refused");
    assert!(matches!(refused, CompanionError::Refused(_)));
}

/// Every recorded HTTP refusal maps to its error.
#[tokio::test]
async fn the_recorded_http_refusals_are_told_apart() {
    for (fixture_name, error) in [
        ("http-401-missing-token", CompanionError::NotConnected),
        ("http-401-invalid-token", CompanionError::NotConnected),
        ("http-401-expired-token", CompanionError::NotConnected),
        ("http-401-revoked-token", CompanionError::Revoked),
        ("http-transcript-404", CompanionError::ThreadNotFound),
        ("http-transcript-deleted", CompanionError::ThreadNotFound),
        ("http-wrong-protocol-header", CompanionError::Protocol),
    ] {
        let (scene, provider) = connected().await;
        scene.server.on_http(move |req| match req.path() {
            "/.well-known/t3/environment" => Resp::recorded("environment"),
            _ => Resp::recorded(fixture_name),
        });
        assert_eq!(provider.snapshot().await, Err(error), "{fixture_name}");
    }
    let (scene, provider) = connected().await;
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        _ => Resp::recorded("http-403-insufficient-scope"),
    });
    assert!(matches!(
        provider.snapshot().await,
        Err(CompanionError::Refused(_))
    ));
    // A redirect on a read is not followed either.
    scene.server.on_http(|req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        _ => Resp::redirect("http://127.0.0.1:1/"),
    });
    assert_eq!(provider.snapshot().await, Err(CompanionError::NotYours));
}

/// The archived list, over the socket.
#[tokio::test]
async fn the_recorded_archive_is_read() {
    let (scene, provider) = connected().await;
    let archived = provider.archived().await.expect("the archive");
    let recorded = fixture("ws-archived-shell");
    let sent = &recorded[0]["frame"];
    let answer = &recorded[1]["frame"]["exit"]["value"];
    assert_eq!(
        archived.sequence,
        answer["snapshotSequence"].as_u64().expect("a sequence")
    );
    assert_eq!(
        archived.threads.len(),
        answer["threads"].as_array().expect("rows").len()
    );
    assert_eq!(archived.projects.len(), 2);
    let asked = scene
        .server
        .requested("orchestration.getArchivedShellSnapshot");
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0]["payload"], sent["payload"]);
    assert_eq!(asked[0]["headers"], json!([]));
    let upgrade = scene
        .server
        .requests()
        .into_iter()
        .find(|req| req.path() == "/ws")
        .expect("upgraded");
    assert_eq!(upgrade.target, "/ws?orchestrationProtocol=2");
    assert_eq!(
        upgrade.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str())
    );
}

/// Older settled rows: the first page from the shell's `before`, the next
/// from the last row, at most 50 a page.
#[tokio::test]
async fn the_recorded_older_settled_pages_are_read() {
    let (scene, provider) = connected().await;
    let first = provider.older_settled(None, 2).await.expect("a page");
    assert_eq!(first.threads.len(), 2);
    let cursor = first.next.clone().expect("more");
    let second = provider
        .older_settled(Some(cursor), 2)
        .await
        .expect("a page");
    assert_eq!(second.threads.len(), 1);
    assert_eq!(second.next, None);
    let recorded = fixture("ws-older-settled");
    let asked = scene
        .server
        .requested("orchestration.getOlderSettledThreads");
    // The first page's `before` is the HTTP shell's.
    let before = body("http-shell")["olderSettled"]["before"].clone();
    assert_eq!(
        asked[0]["payload"],
        json!({ "before": { "settledAt": before }, "limit": 2 })
    );
    assert_eq!(
        asked[1]["payload"],
        recorded["nextPage"][0]["frame"]["payload"]
    );
    provider.older_settled(None, 500).await.expect("a page");
    let asked = scene
        .server
        .requested("orchestration.getOlderSettledThreads");
    assert_eq!(asked[2]["payload"]["limit"], 50);
    assert!(matches!(
        provider
            .older_settled(Some(Cursor::new("not json")), 2)
            .await,
        Err(CompanionError::Protocol)
    ));
}

/// Every recorded `thread.*` command: the payload's shape as recorded, and
/// the answer taken.
#[tokio::test]
async fn every_recorded_organize_command_is_sent_as_recorded() {
    let (scene, provider) = connected().await;
    let until = at("2026-12-22T11:55:41.928Z");
    for (name, change) in [
        ("ws-thread-settle", Organize::Settle),
        ("ws-thread-unsettle", Organize::Unsettle),
        ("ws-thread-archive", Organize::Archive),
        ("ws-thread-unarchive", Organize::Unarchive),
        ("ws-thread-pin", Organize::Pin),
        ("ws-thread-unpin", Organize::Unpin),
        ("ws-thread-snooze", Organize::Snooze { until_ms: until }),
        ("ws-thread-unsnooze", Organize::Unsnooze),
    ] {
        let recorded = fixture(name);
        let call = recorded.get("call").unwrap_or(&recorded);
        let sent = call[0]["frame"]["payload"].clone();
        let thread = sent["threadId"].as_str().expect("a thread").to_owned();
        provider.organize(&thread, change).await.expect(name);
        let asked = scene.server.requested("orchestration.dispatchCommand");
        let ours = &asked.last().expect("sent")["payload"];
        let mut keys: Vec<&String> = ours.as_object().expect("an object").keys().collect();
        let mut recorded_keys: Vec<&String> = sent.as_object().expect("an object").keys().collect();
        keys.sort();
        recorded_keys.sort();
        assert_eq!(keys, recorded_keys, "{name}");
        for key in ["type", "threadId", "reason", "snoozedUntil"] {
            assert_eq!(ours.get(key), sent.get(key), "{name}: {key}");
        }
        assert!(uuid::Uuid::parse_str(ours["commandId"].as_str().expect("an id")).is_ok());
    }
}

/// T3's refusals reach keeper as its one sentence; a defect as unreadable.
#[tokio::test]
async fn the_recorded_command_refusals_are_its_sentence() {
    let (scene, provider) = connected().await;
    let refusals = fixture("ws-archived-refusals");
    let scope = fixture("ws-insufficient-scope-dispatch");
    let unknown = fixture("ws-unknown-method");
    let answers: Vec<Value> = [
        &refusals["archiveAgain"][1],
        &refusals["settle"][1],
        &scope[1],
        &unknown[1],
    ]
    .into_iter()
    .map(|entry| entry["frame"]["exit"].clone())
    .collect();
    let answers = Arc::new(std::sync::Mutex::new(answers));
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            let exit = fake::lock(&answers).remove(0);
            ws.send(&json!({ "_tag": "Exit", "requestId": frame["id"], "exit": exit }));
        }
    });
    let thread = "00000000-0000-4000-8000-000000000011";
    let said = |result: Result<(), CompanionError>| result.expect_err("refused").to_string();
    assert_eq!(
        said(provider.organize(thread, Organize::Archive).await),
        format!("Thread {thread} is already archived.")
    );
    assert_eq!(
        said(provider.organize(thread, Organize::Settle).await),
        format!("Thread {thread} is archived.")
    );
    assert_eq!(
        said(provider.organize(thread, Organize::Archive).await),
        "The authenticated token is missing required scope: orchestration:operate."
    );
    assert_eq!(
        provider.organize(thread, Organize::Pin).await,
        Err(CompanionError::Protocol)
    );
}

/// A command retried after a lost socket is the same command.
#[tokio::test]
async fn a_command_retried_after_a_lost_socket_keeps_its_id() {
    let (scene, provider) = connected().await;
    let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let first = Arc::clone(&dropped);
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            if !first.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return; // lost before the answer
            }
            ws.exit(&frame["id"], &json!({ "sequence": 283 }));
        }
    });
    provider
        .organize("00000000-0000-4000-8000-000000000011", Organize::Pin)
        .await
        .expect("pinned");
    let sent = scene.server.requested("orchestration.dispatchCommand");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0]["payload"]["commandId"],
        sent[1]["payload"]["commandId"]
    );
    // As T3 answers a repeated id: the first result.
    let recorded = fixture("ws-dispatch-retry");
    assert_eq!(
        recorded["first"][0]["frame"]["payload"]["commandId"],
        recorded["second"][0]["frame"]["payload"]["commandId"]
    );
    // A second call is a second command.
    provider
        .organize("00000000-0000-4000-8000-000000000011", Organize::Pin)
        .await
        .expect("pinned");
    let sent = scene.server.requested("orchestration.dispatchCommand");
    assert_ne!(
        sent[1]["payload"]["commandId"],
        sent[2]["payload"]["commandId"]
    );
}

/// The upgrade's refusals: 401 as a read's, 426 the protocol.
#[tokio::test]
async fn the_recorded_upgrade_refusals_are_told_apart() {
    for (name, error) in [
        ("ws-401-missing-token", CompanionError::NotConnected),
        ("http-401-revoked-token", CompanionError::Revoked),
        (
            "ws-426-missing-protocol",
            CompanionError::WrongVersion("0.1.17".to_owned()),
        ),
    ] {
        let (scene, provider) = connected().await;
        scene.server.on_upgrade(move |_| Some(Resp::recorded(name)));
        assert_eq!(provider.archived().await.map(drop), Err(error), "{name}");
    }
}

/// The provider is composed by every composition root, having read nothing.
#[test]
fn the_provider_is_composed() {
    let scene = Scene::new();
    assert!(crate::server(scene.config(scene.environment())).is_some());
}

/// CO/AD-5: keeper's own variable names T3's home before T3's own does,
/// and the person's `.t3` is only what is left.
#[test]
fn the_home_is_the_first_one_named() {
    let mut environment = crate::Environment {
        home: Some("/k".into()),
        t3_home: Some("/t".into()),
        user_home: Some("/home/me".into()),
        ..crate::Environment::default()
    };
    assert_eq!(environment.t3(), Some("/k".into()));
    environment.home = None;
    assert_eq!(environment.t3(), Some("/t".into()));
    environment.t3_home = None;
    assert_eq!(environment.t3(), Some("/home/me/.t3".into()));
    environment.user_home = None;
    assert_eq!(environment.t3(), None);
}

/// What the probe asked of T3's home: only its runtime file, never a
/// credential to a server that did not pass.
#[tokio::test]
async fn nothing_carries_the_credential_to_an_unchecked_server() {
    let (scene, provider) = connected().await;
    provider.snapshot().await.expect("read");
    let mut runtime = scene.runtime_of(scene.server.port);
    runtime["origin"] = json!("http://192.168.1.5:1");
    scene.write_runtime(&runtime);
    let before = scene.server.requests().len();
    assert_eq!(provider.snapshot().await, Err(CompanionError::NotYours));
    assert_eq!(provider.check().await, Err(CompanionError::NotYours));
    assert_eq!(scene.server.requests().len(), before);
    assert!(
        credential_sent(&scene),
        "the positive control: it was sent before"
    );
}

// ---- Review follow-ups -------------------------------------------------------

/// A provider over `scene` with `change` made to the test timing.
pub(crate) fn provider_timed(
    scene: &Scene,
    change: impl FnOnce(&mut crate::Timing),
) -> crate::T3Server {
    let mut timing = fake::timing();
    change(&mut timing);
    crate::T3Server::with(
        scene.config(scene.environment()),
        timing,
        Some(me()),
        Arc::new(crate::peer::System),
    )
}

/// The production timing, pinned.
#[test]
fn the_default_timing_is_the_protocol_notes() {
    let timing = crate::Timing::default();
    assert_eq!(timing.probe, Duration::from_secs(3));
    assert_eq!(timing.check, Duration::from_secs(10));
    assert_eq!(timing.connect, Duration::from_secs(5));
    assert_eq!(timing.request, Duration::from_secs(30));
    assert_eq!(timing.liveness, Duration::from_secs(45));
    assert_eq!(timing.backoff_first, Duration::from_secs(1));
    assert_eq!(timing.backoff_max, Duration::from_secs(30));
    assert_eq!(timing.renew_within_ms, 3 * 24 * 60 * 60 * 1000);
    assert_eq!(timing.window_ms, 30 * 24 * 60 * 60 * 1000);
}

/// A server that takes a command and never answers: the call is lost
/// within the liveness bound, not waited on for ever.
#[tokio::test]
async fn a_call_that_is_never_answered_is_bounded() {
    let (scene, _) = connected().await;
    scene.server.on_ws(|ws| ws.hold());
    let provider = provider_timed(&scene, |timing| {
        timing.liveness = Duration::from_millis(300)
    });
    let started = std::time::Instant::now();
    assert_eq!(
        provider
            .organize("00000000-0000-4000-8000-000000000011", Organize::Pin)
            .await,
        Err(CompanionError::Unreachable)
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(
        scene
            .server
            .requested("orchestration.dispatchCommand")
            .len(),
        3
    );
}

/// `segment` as T3 reads one of its addresses: percent-decoded, once.
fn read_back(segment: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = segment.as_bytes();
    while let Some((byte, tail)) = rest.split_first() {
        rest = tail;
        if *byte == b'%' {
            let (hex, tail) = rest.split_at(2);
            let hex = std::str::from_utf8(hex).expect("two digits");
            bytes.push(u8::from_str_radix(hex, 16).expect("two digits"));
            rest = tail;
        } else {
            bytes.push(*byte);
        }
    }
    String::from_utf8(bytes).expect("UTF-8")
}

/// T3's ids are any trimmed text: what an agent began is `mcp:launch:<hash>`,
/// what it delegated holds a `%`. Each is one segment of an address, which
/// T3's client and its server read back as the same id.
#[tokio::test]
async fn any_id_of_t3s_is_one_segment_of_its_address() {
    let (scene, provider) = connected().await;
    scene.server.on_http(
        |req| match req.path().split('/').rev().collect::<Vec<_>>()[..] {
            ["transcript", asked, ..] => {
                let mut said = body("http-transcript");
                said["threadId"] = json!(read_back(asked));
                Resp::json(200, &said)
            }
            _ => Resp::recorded("environment"),
        },
    );
    let longest = "é".repeat(512);
    for id in [
        "00000000-0000-4000-8000-000000000011",
        "mcp:launch:9f2c1e0a9f2c1e0a9f2c1e0a9f2c1e0a9f2c1e0a9f2c1e0a9f2c1e0a9f2c1e0a",
        "mcp:20000000-0000-4000-8000-000000000002",
        "thread:delegated-task:command%3Amcp%3Adelegate%3A20000000-0000-4000-8000-000000000002",
        "a/b/../c",
        "a\\b",
        "why? #1 & 100% + 1",
        "%2e%2e",
        "%2F",
        "...",
        "Żółw 日本 🚢",
        longest.as_str(),
    ] {
        let place = provider
            .window_place(WindowTarget::Thread {
                id: id.to_owned(),
                prompt: None,
            })
            .await
            .unwrap_or_else(|error| panic!("{id}: {error}"));
        let url = url::Url::parse(&place.url).expect("an address");
        assert_eq!((url.query(), url.fragment()), (None, None), "{id}");
        let segments: Vec<&str> = url.path_segments().expect("a path").collect();
        let [environment, thread] = segments[..] else {
            panic!("{id}: {}", place.url);
        };
        assert_eq!((environment, read_back(thread)), (ENVIRONMENT, id.into()));

        let said = provider.transcript(id, None).await.expect("a transcript");
        assert_eq!(said.thread_id, id);
        let requests = scene.server.requests();
        let asked = requests.last().expect("a request").target.clone();
        let segments: Vec<&str> = asked.split('/').collect();
        let ["", "api", "orchestration", "threads", thread, "transcript"] = segments[..] else {
            panic!("{id}: {asked}");
        };
        assert!(!thread.contains(['?', '#']), "{asked}");
        assert_eq!(read_back(thread), id);
    }
}

/// What a URL would read as another path, and what no id of T3's is, is
/// refused before any request.
#[tokio::test]
async fn a_thread_id_that_is_a_path_is_refused() {
    let (scene, provider) = connected().await;
    let before = scene.server.requests().len();
    let long = "x".repeat(513);
    for id in ["..", ".", "", "a\nb", "a\u{7f}", "a\u{85}b", long.as_str()] {
        assert_eq!(
            provider.transcript(id, None).await,
            Err(CompanionError::ThreadNotFound),
            "{id:?}"
        );
        assert_eq!(
            provider
                .window_place(WindowTarget::Thread {
                    id: id.to_owned(),
                    prompt: None,
                })
                .await,
            Err(CompanionError::ThreadNotFound),
            "{id:?}"
        );
        assert_eq!(
            provider
                .window_place(WindowTarget::Thread {
                    id: id.to_owned(),
                    prompt: Some("draft".to_owned()),
                })
                .await,
            Err(CompanionError::ThreadNotFound),
            "{id:?}"
        );
    }
    assert_eq!(scene.server.requests().len(), before);
}

/// The environment's id names keeper's secret: its rule stays the strict one.
#[test]
fn an_environment_id_that_is_not_plain_is_no_servers() {
    let base = crate::discover::Base {
        ip: std::net::Ipv4Addr::LOCALHOST.into(),
        port: 1,
    };
    let of = |id: &str| {
        let body = json!({ "environmentId": id, "orchestrationProtocolVersion": 2 });
        crate::discover::facts(body.to_string().as_bytes(), &base)
    };
    assert!(of(ENVIRONMENT).is_ok());
    // `.` and `..` no URL holds as a segment: the address would be another one.
    for id in ["mcp:launch:1", "a%2Fb", "a/b", "a b", "", ".", ".."] {
        assert_eq!(of(id), Err(CompanionError::Protocol), "{id:?}");
    }
}

/// The 3-day line: a minute before it nothing runs; a minute after it the
/// session is renewed and the old one ended.
#[tokio::test]
async fn the_renewal_line_is_three_days_before_the_end() {
    let ends = at("2027-01-21T10:55:18.356Z");
    let three_days = 3 * 24 * 60 * 60 * 1000;
    let minute = 60 * 1000;
    let (scene, provider) = connected().await;
    scene.clock.set(ends - three_days - minute);
    assert_eq!(
        provider.check().await,
        Ok(GrantState::Valid {
            expires_at_ms: ends
        })
    );
    assert_eq!(scene.argv().len(), 1, "nothing ran");
    scene.clock.set(ends - three_days + minute);
    scene.issues_until(
        "fake-token-renewed",
        "session-renewed",
        &SCOPES,
        "2027-02-20T00:00:00.000Z",
    );
    assert_eq!(
        provider.check().await,
        Ok(GrantState::Valid {
            expires_at_ms: at("2027-02-20T00:00:00.000Z")
        })
    );
    assert_eq!(
        scene.argv()[1..],
        [issue_argv(&scene), revoke_argv(&scene, SESSION)]
    );
}

/// A renewal whose command line outlasts `check`'s bound is still finished:
/// the new session is kept and the old one ended, none left in T3.
#[tokio::test]
async fn a_renewal_outlasting_check_is_finished() {
    let (scene, _) = connected().await;
    scene.clock.set(at("2027-01-22T00:00:00.000Z"));
    scene.issues_until(
        "fake-token-slow",
        "session-slow",
        &SCOPES,
        "2027-02-21T00:00:00.000Z",
    );
    // It stands still until it is let go. Before it is begun keeper finds the
    // server, which `check`'s 2 s are for too.
    let hold = scene.bin.join("issue.hold");
    std::fs::write(&hold, "").expect("a hold");
    let provider = provider_timed(&scene, |timing| timing.check = Duration::from_secs(2));
    assert_eq!(provider.check().await, Err(CompanionError::Unreachable));
    assert_eq!(scene.argv().last(), Some(&issue_argv(&scene)), "begun");
    std::fs::remove_file(&hold).expect("let go");
    // Generous: it ends as soon as it is done, and a busy machine is slow to start programs.
    for _ in 0..1200 {
        let stored = scene.record().expect("kept")["sessionId"] == "session-slow";
        if stored && scene.argv().last() == Some(&revoke_argv(&scene, SESSION)) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the renewal was left unfinished: {:?}", scene.argv());
}

/// Two checks at once near the end issue one session between them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_checks_issue_once() {
    let (scene, provider) = connected().await;
    let ends = "2027-02-21T00:00:00.000Z";
    scene.clock.set(at("2027-01-22T00:00:00.000Z"));
    scene.issues_until("fake-token-new", "session-new", &SCOPES, ends);
    scene
        .server
        .on_http(fake::replay_http_of(Some(ends.to_owned())));
    let (first, second) = tokio::join!(provider.check(), provider.check());
    let valid = Ok(GrantState::Valid {
        expires_at_ms: at(ends),
    });
    assert_eq!((first, second), (valid.clone(), valid));
    let issued = scene
        .argv()
        .iter()
        .filter(|argv| argv[..3] == ["auth", "session", "issue"])
        .count();
    assert_eq!(issued, 2, "one at connect, one renewal");
}

/// T3 stopped after keeper connected: `revoke` cannot tell it, says so,
/// and forgets the credential anyway.
#[tokio::test]
async fn revoke_forgets_when_t3_is_down() {
    let (mut scene, provider) = connected().await;
    assert!(!scene.secrets.keys().is_empty());
    scene.server.kill();
    assert_eq!(provider.revoke().await, Err(CompanionError::NotRunning));
    let record = scene.record().expect("the debt");
    assert_eq!(record["token"], Value::Null);
    assert_eq!(record["owed"][0]["sessionId"], SESSION);
}

/// E02-REQ-01, E02-REQ-02, INV-2 (CO/AD-2):
/// - First `window_open` probes `/.well-known/t3/environment` exactly once.
/// - Repeated local `window_open` / `window_place` / `window_session` within
///   3 s make 0 HTTP probes and 0 socket walks.
/// - PID change, origin change, untrusted `server-runtime.json`, or > 3 s
///   elapsed invalidates the memo immediately.
/// - Cross-environment `LinkedThread` / `LinkedWorkflow` and every credentialed
///   call (`snapshot`, `window_code`, `check`, etc.) NEVER read the memo and
///   always run full `discover::discover` + `peer::connect` verification.
#[tokio::test]
async fn window_open_discovers_once_memoizes_and_enforces_co_ad_2() {
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use keeper_ports::companion::Clock as _;

    use crate::peer::{FarEnd, Sockets};

    struct CountingSockets {
        inner: Arc<dyn Sockets>,
        listeners: AtomicUsize,
        far_ends: AtomicUsize,
        far_end_override: Mutex<Option<Result<FarEnd, ()>>>,
    }

    impl CountingSockets {
        fn new(inner: Arc<dyn Sockets>) -> Self {
            Self {
                inner,
                listeners: AtomicUsize::new(0),
                far_ends: AtomicUsize::new(0),
                far_end_override: Mutex::new(None),
            }
        }

        fn counts(&self) -> (usize, usize) {
            (
                self.listeners.load(Ordering::SeqCst),
                self.far_ends.load(Ordering::SeqCst),
            )
        }

        fn set_far_end(&self, value: Option<Result<FarEnd, ()>>) {
            *fake::lock(&self.far_end_override) = value;
        }
    }

    impl Sockets for CountingSockets {
        fn listeners(
            &self,
            to: SocketAddr,
        ) -> keeper_ports::companion::BoxFuture<'_, Result<Vec<u32>, ()>> {
            self.listeners.fetch_add(1, Ordering::SeqCst);
            self.inner.listeners(to)
        }

        fn far_end(
            &self,
            ours: SocketAddr,
            theirs: SocketAddr,
        ) -> keeper_ports::companion::BoxFuture<'_, Result<FarEnd, ()>> {
            self.far_ends.fetch_add(1, Ordering::SeqCst);
            if let Some(forced) = *fake::lock(&self.far_end_override) {
                return Box::pin(async move { forced });
            }
            self.inner.far_end(ours, theirs)
        }
    }

    let env_probes = |scene: &Scene| -> usize {
        scene
            .server
            .requests()
            .iter()
            .filter(|req| req.path() == "/.well-known/t3/environment")
            .count()
    };

    let (mut scene, _) = connected().await;
    scene.cli_says(
        "pairing",
        &fixture("cli-pairing-create")["stdout"].to_string(),
        0,
    );
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.recv() {
            if frame["_tag"] != "Request" {
                continue;
            }
            let id = frame["id"].as_str().unwrap_or("");
            match frame["tag"].as_str() {
                Some("peerLinks.names") => {
                    ws.send(&json!({
                        "_tag": "Exit",
                        "requestId": id,
                        "exit": {
                            "_tag": "Success",
                            "value": { "links": [{ "environmentId": "env-peer-1", "label": "Peer" }] }
                        }
                    }));
                }
                Some("peerLinks.subscribeThread") => {
                    ws.send(&json!({
                        "_tag": "Chunk",
                        "requestId": id,
                        "values": [{ "kind": "snapshot" }]
                    }));
                }
                _ => {}
            }
        }
    });

    let sockets = Arc::new(CountingSockets::new(Arc::new(crate::peer::System)));
    let provider = scene.provider_with(Some(me()), Arc::clone(&sockets) as Arc<dyn Sockets>);

    // 1. E02-REQ-01: first `window_open` discovers once (exactly 1 HTTP probe, down from 2).
    let probes_0 = env_probes(&scene);
    let (listeners_0, far_ends_0) = sockets.counts();
    let (place, session) = provider
        .window_open(WindowTarget::Thread {
            id: "t-1".to_owned(),
            prompt: None,
        })
        .await
        .expect("first window_open");
    assert_eq!(
        place.url,
        format!("http://127.0.0.1:{}/{ENVIRONMENT}/t-1", scene.server.port)
    );
    assert_eq!(session, WindowSession::Never);
    assert_eq!(
        env_probes(&scene) - probes_0,
        1,
        "first window_open must probe /.well-known/t3/environment exactly once"
    );
    let (listeners_1, far_ends_1) = sockets.counts();
    assert_eq!(listeners_1 - listeners_0, 1);
    assert!(far_ends_1 > far_ends_0);

    // 2. E02-REQ-02: second `window_open` (plus `window_place` and `window_session`)
    // within 3 s makes 0 HTTP probes and 0 socket walks.
    let now = at(fake::NOW);
    scene.clock.set(now + crate::PLACE_MEMO_MS - 1);
    let probes_before_hit = env_probes(&scene);
    let counts_before_hit = sockets.counts();
    let (place2, session2) = provider
        .window_open(WindowTarget::Thread {
            id: "t-2".to_owned(),
            prompt: Some("hi".to_owned()),
        })
        .await
        .expect("memo hit window_open");
    assert!(place2.url.ends_with("/t-2?prompt=hi"), "{}", place2.url);
    assert_eq!(session2, WindowSession::Never);
    let _ = provider
        .window_place(WindowTarget::Home)
        .await
        .expect("memo hit window_place");
    assert_eq!(provider.window_session().await, Ok(WindowSession::Never));
    assert_eq!(
        env_probes(&scene) - probes_before_hit,
        0,
        "memo hit within 3 s must make 0 HTTP probes"
    );
    assert_eq!(
        sockets.counts(),
        counts_before_hit,
        "memo hit within 3 s must skip socket-table walks"
    );

    // 3. PID change in `server-runtime.json` invalidates immediately (1 HTTP probe).
    let mut sleeper = std::process::Command::new("sh")
        .args(["-c", "sleep 30"])
        .spawn()
        .expect("spawn dummy live process");
    let other_pid = i64::from(sleeper.id());
    let mut runtime = scene.runtime_of(scene.server.port);
    runtime["pid"] = json!(other_pid);
    scene.write_runtime(&runtime);
    let probes_before_pid = env_probes(&scene);
    let (listeners_before_pid, _) = sockets.counts();
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("re-probed after pid change");
    let _ = sleeper.kill();
    let _ = sleeper.wait();
    assert_eq!(
        env_probes(&scene) - probes_before_pid,
        1,
        "PID change must immediately invalidate memo and re-probe once"
    );
    assert_eq!(sockets.counts().0 - listeners_before_pid, 1);

    // Dead PID is rejected immediately with 0 HTTP probes and clears memo.
    let probes_before_dead = env_probes(&scene);
    assert_eq!(
        provider.window_open(WindowTarget::Home).await,
        Err(CompanionError::NotRunning)
    );
    assert_eq!(env_probes(&scene) - probes_before_dead, 0);

    // Restore valid runtime -> fresh memo fill (1 probe).
    scene.write_runtime(&scene.runtime_of(scene.server.port));
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("refilled after valid runtime");

    // 4. Origin change in `server-runtime.json` (server restarted on new port)
    // invalidates immediately (1 HTTP probe).
    scene.server.restart();
    scene.write_runtime(&scene.runtime_of(scene.server.port));
    let probes_before_origin = env_probes(&scene);
    let (restarted_place, _) = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("re-probed after origin change");
    assert_eq!(
        restarted_place.origin,
        format!("http://127.0.0.1:{}", scene.server.port)
    );
    assert_eq!(
        env_probes(&scene) - probes_before_origin,
        1,
        "origin change must immediately invalidate memo and re-probe once"
    );

    // 5. Untrusted `server-runtime.json` (world-writable) fails immediately with
    // 0 probes and clears memo.
    let runtime_file = scene.home.join(crate::discover::RUNTIME_FILE);
    fake::mode(&runtime_file, 0o666);
    let probes_before_untrusted = env_probes(&scene);
    assert_eq!(
        provider.window_open(WindowTarget::Home).await,
        Err(CompanionError::NotYours)
    );
    assert_eq!(env_probes(&scene) - probes_before_untrusted, 0);
    fake::mode(&runtime_file, 0o644);
    let probes_after_restore = env_probes(&scene);
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("re-probed after trust restored");
    assert_eq!(env_probes(&scene) - probes_after_restore, 1);

    // 6. Elapsed >= 3 s expires memo (1 HTTP probe).
    let now2 = scene.clock.now_ms();
    scene.clock.set(now2 + crate::PLACE_MEMO_MS);
    let probes_before_ttl = env_probes(&scene);
    let (listeners_before_ttl, _) = sockets.counts();
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("re-probed after TTL");
    assert_eq!(
        env_probes(&scene) - probes_before_ttl,
        1,
        "TTL expiry (>= 3 s) must re-probe once"
    );
    assert_eq!(sockets.counts().0 - listeners_before_ttl, 1);

    // 6b. Backward clock skew (`now_ms < entry.at_ms`) bypasses memo (1 HTTP probe).
    let now3 = scene.clock.now_ms();
    scene.clock.set(now3.saturating_sub(1));
    let probes_before_skew = env_probes(&scene);
    let (listeners_before_skew, _) = sockets.counts();
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("re-probed on backward clock skew");
    assert_eq!(
        env_probes(&scene) - probes_before_skew,
        1,
        "backward clock skew must bypass memo and re-probe once"
    );
    assert_eq!(sockets.counts().0 - listeners_before_skew, 1);
    scene.clock.set(now3);

    // 6c. CO/AD-2 (INV-2): a foreign-owned PID (`pid_owned == false`, e.g.
    // `kill(pid, 0)` returning `EPERM`) MUST NEVER hit `place_memo`.
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("fill memo for pid_owned check");
    let checked_owned = crate::discover::check_runtime(provider.inner()).expect("runtime check");
    assert!(checked_owned.pid_owned);
    assert!(
        provider
            .cached_place(&checked_owned, scene.clock.now_ms())
            .is_some(),
        "owned PID hits hot memo"
    );
    let mut checked_foreign = checked_owned.clone();
    checked_foreign.pid_owned = false;
    assert!(
        provider
            .cached_place(&checked_foreign, scene.clock.now_ms())
            .is_none(),
        "foreign-owned PID (EPERM) must never hit memo"
    );
    // When running non-root and PID 1 triggers EPERM, also prove end-to-end
    // that two back-to-back calls with PID 1 bypass and never populate memo.
    if matches!(
        rustix::process::Pid::from_raw(1).map(rustix::process::test_kill_process),
        Some(Err(rustix::io::Errno::PERM))
    ) {
        let mut foreign_rt = scene.runtime_of(scene.server.port);
        foreign_rt["pid"] = json!(1);
        scene.write_runtime(&foreign_rt);
        let probes_before_p1 = env_probes(&scene);
        let _ = provider
            .window_open(WindowTarget::Home)
            .await
            .expect("first foreign-pid probe runs full discovery");
        let _ = provider
            .window_open(WindowTarget::Home)
            .await
            .expect("second foreign-pid probe also runs full discovery");
        assert_eq!(
            env_probes(&scene) - probes_before_p1,
            2,
            "EPERM foreign PID must bypass and never populate place_memo"
        );
        scene.write_runtime(&scene.runtime_of(scene.server.port));
        let _ = provider
            .window_open(WindowTarget::Home)
            .await
            .expect("refill memo with own pid");
    }

    // 6d. Full `found()` clears stale `place_memo` when server identity changes
    // on the same `(pid, origin)`.
    let alt_env = "20000000-0000-4000-8000-000000000099";
    scene.server.on_http(move |req| {
        if req.path() == "/.well-known/t3/environment" {
            let mut env = body("environment");
            env["environmentId"] = json!(alt_env);
            return Resp::json(200, &env);
        }
        fake::replay_http_of(None)(req)
    });
    let probed = provider.probe().await.expect("probe sees new env id");
    assert_eq!(probed.environment_id, alt_env);
    let probes_after_env_change = env_probes(&scene);
    let (updated_place, _) = provider
        .window_open(WindowTarget::Thread {
            id: "t-new-env".to_owned(),
            prompt: None,
        })
        .await
        .expect("re-probed after found() cleared stale memo");
    assert_eq!(
        env_probes(&scene) - probes_after_env_change,
        1,
        "found() identity mismatch must clear stale place_memo"
    );
    assert!(updated_place.url.contains(alt_env), "{}", updated_place.url);
    // Restore default fixture server HTTP handler and refresh memo.
    scene.server.on_http(fake::replay_http_of(None));
    let _ = provider.probe().await.expect("probe restored env");
    let _ = provider
        .window_open(WindowTarget::Home)
        .await
        .expect("memo refilled with fixture env");

    // 7. STRICT CO/AD-2 INVARIANT (INV-2): right after the memo was just filled
    // (0 ms elapsed), cross-environment `LinkedThread`, `LinkedWorkflow`, and
    // every credentialed call MUST run full `discover::discover` + `peer::connect`
    // and NEVER read the memo.
    let probes_before_linked = env_probes(&scene);
    let (listeners_before_linked, far_ends_before_linked) = sockets.counts();
    let (linked_place, _) = provider
        .window_open(WindowTarget::LinkedThread {
            environment_id: "env-peer-1".to_owned(),
            id: "t-remote-1".to_owned(),
            prompt: None,
        })
        .await
        .expect("linked thread verified");
    assert!(
        linked_place.url.ends_with(&format!(
            "/linked/{ENVIRONMENT}/env-peer-1/t-remote-1?connect=true"
        )),
        "{}",
        linked_place.url
    );
    assert!(
        env_probes(&scene) - probes_before_linked >= 1,
        "LinkedThread must never use memo"
    );
    assert!(sockets.counts().0 - listeners_before_linked >= 1);
    assert!(sockets.counts().1 - far_ends_before_linked >= 2);

    // Same-environment `LinkedThread` also bypasses memo.
    let probes_before_same_linked = env_probes(&scene);
    let _ = provider
        .window_open(WindowTarget::LinkedThread {
            environment_id: ENVIRONMENT.to_owned(),
            id: "t-local".to_owned(),
            prompt: None,
        })
        .await
        .expect("same-env linked thread");
    assert_eq!(env_probes(&scene) - probes_before_same_linked, 1);

    // Cross-environment `LinkedWorkflow` bypasses memo and verifies peer socket.
    let probes_before_linked_wf = env_probes(&scene);
    let (listeners_before_linked_wf, far_ends_before_linked_wf) = sockets.counts();
    let (linked_wf_place, _) = provider
        .window_open(WindowTarget::LinkedWorkflow {
            environment_id: "env-peer-1".to_owned(),
            run_id: "wf-remote-1".to_owned(),
            question_id: Some("q-1".to_owned()),
        })
        .await
        .expect("linked workflow verified");
    assert!(
        linked_wf_place
            .url
            .ends_with("/workflows?env=env-peer-1&run=wf-remote-1&view=queue"),
        "{}",
        linked_wf_place.url
    );
    assert!(
        env_probes(&scene) - probes_before_linked_wf >= 1,
        "LinkedWorkflow must never use memo"
    );
    assert!(sockets.counts().0 - listeners_before_linked_wf >= 1);
    assert!(sockets.counts().1 - far_ends_before_linked_wf >= 2);

    // Same-environment `LinkedWorkflow` also bypasses memo.
    let probes_before_same_wf = env_probes(&scene);
    let _ = provider
        .window_open(WindowTarget::LinkedWorkflow {
            environment_id: ENVIRONMENT.to_owned(),
            run_id: "wf-local-1".to_owned(),
            question_id: None,
        })
        .await
        .expect("same-env linked workflow");
    assert_eq!(env_probes(&scene) - probes_before_same_wf, 1);

    // `snapshot()` bypasses memo and verifies peer socket owner.
    let probes_before_snap = env_probes(&scene);
    let (listeners_before_snap, far_ends_before_snap) = sockets.counts();
    let _ = provider.snapshot().await.expect("snapshot");
    assert_eq!(env_probes(&scene) - probes_before_snap, 1);
    assert_eq!(sockets.counts().0 - listeners_before_snap, 1);
    assert!(sockets.counts().1 - far_ends_before_snap >= 2);

    // `check()` bypasses memo and verifies peer socket owner.
    let probes_before_check = env_probes(&scene);
    let (listeners_before_check, far_ends_before_check) = sockets.counts();
    let _ = provider.check().await.expect("check");
    assert_eq!(env_probes(&scene) - probes_before_check, 1);
    assert_eq!(sockets.counts().0 - listeners_before_check, 1);
    assert!(sockets.counts().1 - far_ends_before_check >= 2);

    // `window_code()` bypasses memo (full discovery before & after CLI pairing).
    let probes_before_code = env_probes(&scene);
    let (listeners_before_code, far_ends_before_code) = sockets.counts();
    let _ = provider.window_code().await.expect("window_code");
    assert_eq!(env_probes(&scene) - probes_before_code, 2);
    assert_eq!(sockets.counts().0 - listeners_before_code, 2);
    assert!(sockets.counts().1 - far_ends_before_code >= 2);

    // Adversarial CO/AD-2 proof: re-fill a hot memo before EACH check, then
    // simulate another user taking over the port immediately (0 ms elapsed,
    // same runtime file). Every credentialed call and cross-environment call
    // must reject with `NotYours` and send ZERO bearer tokens or pairing CLI
    // commands.
    for case in [
        "snapshot",
        "check",
        "window_code",
        "linked_thread",
        "linked_workflow",
    ] {
        sockets.set_far_end(None);
        let _ = provider
            .window_open(WindowTarget::Home)
            .await
            .expect("fill hot memo before hijack check");
        let reqs_before_hijack = scene.server.requests().len();
        let argv_before_hijack = scene.argv().len();
        sockets.set_far_end(Some(Ok(FarEnd::Held(me() + 1))));

        let result = match case {
            "snapshot" => provider.snapshot().await.map(drop),
            "check" => provider.check().await.map(drop),
            "window_code" => provider.window_code().await.map(drop),
            "linked_thread" => provider
                .window_open(WindowTarget::LinkedThread {
                    environment_id: "env-peer-1".to_owned(),
                    id: "t-remote-1".to_owned(),
                    prompt: None,
                })
                .await
                .map(drop),
            "linked_workflow" => provider
                .window_open(WindowTarget::LinkedWorkflow {
                    environment_id: "env-peer-1".to_owned(),
                    run_id: "wf-remote-1".to_owned(),
                    question_id: None,
                })
                .await
                .map(drop),
            _ => unreachable!(),
        };
        assert_eq!(
            result,
            Err(CompanionError::NotYours),
            "{case} must reject hijacked port even when place_memo is hot"
        );
        assert_eq!(
            scene.server.requests().len(),
            reqs_before_hijack,
            "{case}: no HTTP byte (and no bearer token) may reach another user's process"
        );
        assert_eq!(
            scene.argv().len(),
            argv_before_hijack,
            "{case}: no pairing code may be issued when peer ownership check fails"
        );
    }
    sockets.set_far_end(None);
}
