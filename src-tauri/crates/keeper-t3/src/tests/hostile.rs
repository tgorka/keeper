//! What another user of the device, or a broken program on T3's port, could
//! try: a home others may write, a late answer about a session that is gone,
//! answers that never end, output without bound, and an end T3 did not take.

use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_ports::companion::{
    CompanionError, CompanionServer, GrantState, Organize, SecretError, Secrets, WatchEvent,
};
use keeper_testkit::companion::MemorySecrets;
use serde_json::json;

use super::fake::{self, at, body, fixture, lock, me, mode, Resp, Scene, SESSION, TOKEN};
use super::{connected, issue_argv, next, provider_timed, revoke_argv, SCOPES};

const THREAD: &str = "00000000-0000-4000-8000-000000000011";

// ---- The home and the command line -------------------------------------------

/// A home, or a folder of it on the way to the runtime file, that others may
/// write is not trusted: they could have put the file there.
#[tokio::test]
async fn a_home_others_may_write_is_not_trusted() {
    for folder in ["", "userdata"] {
        let scene = Scene::new();
        let provider = scene.provider();
        let folder = scene.home.join(folder);
        mode(&folder, 0o777);
        assert_eq!(
            provider.probe().await,
            Err(CompanionError::NotYours),
            "{folder:?}"
        );
        assert_eq!(provider.issue().await, Err(CompanionError::NotYours));
        assert!(scene.server.requests().is_empty());
        assert!(scene.argv().is_empty());
        mode(&folder, 0o755);
        provider.probe().await.expect("found");
    }
    let scene = Scene::new();
    mode(&scene.home.join(crate::discover::RUNTIME_FILE), 0o666);
    assert_eq!(
        scene.provider().probe().await,
        Err(CompanionError::NotYours)
    );
}

/// A runtime file that is a link out of the home is refused; one that stays
/// in it is T3's own arrangement.
#[tokio::test]
async fn a_runtime_file_linked_out_of_the_home_is_refused() {
    let scene = Scene::new();
    let file = scene.home.join(crate::discover::RUNTIME_FILE);
    let elsewhere = scene.dir.path().join("elsewhere.json");
    std::fs::rename(&file, &elsewhere).expect("moved");
    std::os::unix::fs::symlink(&elsewhere, &file).expect("linked");
    assert_eq!(
        scene.provider().probe().await,
        Err(CompanionError::NotYours)
    );
    assert!(scene.server.requests().is_empty());

    let inside = scene.home.join("userdata/runtime-1.json");
    std::fs::remove_file(&file).expect("unlinked");
    std::fs::rename(&elsewhere, &inside).expect("moved in");
    std::os::unix::fs::symlink(&inside, &file).expect("linked");
    scene.provider().probe().await.expect("found");
}

/// A command line others may write is not run, named or found in the home;
/// nor is one in a folder of the home they may write.
#[tokio::test]
async fn a_command_line_others_may_write_is_not_run() {
    let scene = Scene::new();
    mode(&scene.bin.join("t3"), 0o777);
    let refused = scene.provider().issue().await.expect_err("refused");
    assert!(refused.to_string().contains("another user"), "{refused}");
    assert!(scene.argv().is_empty());

    let scene = Scene::new();
    let bin = scene.home.join("bin");
    std::fs::create_dir(&bin).expect("a bin");
    std::fs::copy(scene.bin.join("t3"), bin.join("t3")).expect("the home's command line");
    let environment = crate::Environment {
        cli: None,
        ..scene.environment()
    };
    let provider = crate::T3Server::with(
        scene.config(environment),
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    mode(&bin, 0o777);
    let refused = provider.issue().await.expect_err("refused");
    assert!(refused.to_string().contains("another user"), "{refused}");
    assert!(!bin.join("argv.log").exists());
    // Nor when it is only a link there: they could turn it elsewhere.
    std::fs::rename(bin.join("t3"), scene.dir.path().join("t3")).expect("moved");
    std::os::unix::fs::symlink(scene.bin.join("t3"), bin.join("t3")).expect("linked");
    provider.issue().await.expect_err("refused");
    assert!(scene.argv().is_empty());
    std::fs::remove_file(bin.join("t3")).expect("unlinked");
    std::fs::rename(scene.dir.path().join("t3"), bin.join("t3")).expect("moved back");
    mode(&bin, 0o755);
    let _ = provider.issue().await;
    assert!(
        bin.join("argv.log").exists(),
        "the positive control: it ran"
    );
}

/// Nor is a home, or a command line, below a folder others may write: they
/// could put another in its place after it was looked at. A sticky one, as
/// `/tmp`, is one of those.
#[tokio::test]
async fn nothing_below_a_folder_others_may_write_is_trusted() {
    for open in [0o777, 0o1777] {
        let scene = Scene::new();
        let provider = scene.provider();
        mode(scene.dir.path(), open);
        assert_eq!(
            provider.probe().await,
            Err(CompanionError::NotYours),
            "{open:o}"
        );
        assert!(scene.server.requests().is_empty());
        mode(scene.dir.path(), 0o755);
        provider.probe().await.expect("found");

        let shared = scene.dir.path().join("shared");
        let own = shared.join("own");
        std::fs::create_dir_all(&own).expect("folders");
        mode(&own, 0o755);
        std::fs::copy(scene.bin.join("t3"), own.join("t3")).expect("a command line");
        mode(&shared, open);
        let environment = crate::Environment {
            cli: Some(own.join("t3")),
            ..scene.environment()
        };
        let provider = crate::T3Server::with(
            scene.config(environment),
            fake::timing(),
            Some(me()),
            Arc::new(crate::peer::System),
        );
        let refused = provider.issue().await.expect_err("refused");
        assert!(refused.to_string().contains("another user"), "{refused}");
        assert!(!own.join("argv.log").exists());
        mode(&shared, 0o755);
        let _ = provider.issue().await;
        assert!(own.join("argv.log").exists(), "the positive control");
    }
}

/// A folder swapped for a link to a safe one while it is looked at: what is
/// answered is what was looked at, or nothing.
#[test]
fn a_folder_swapped_meanwhile_is_not_taken_for_another() {
    let scene = Scene::new();
    let shared = scene.dir.path().join("shared");
    let own = shared.join("own");
    std::fs::create_dir_all(&own).expect("folders");
    mode(&own, 0o755);
    std::fs::copy(scene.bin.join("t3"), own.join("t3")).expect("a command line");
    std::os::unix::fs::symlink(&scene.bin, shared.join("link")).expect("linked");
    mode(&shared, 0o777);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let turn = |from: &str, to: &str| {
                std::fs::rename(shared.join(from), shared.join(to)).expect("swapped");
            };
            while !done.load(Ordering::SeqCst) {
                turn("own", "aside");
                turn("link", "own");
                turn("own", "link");
                turn("aside", "own");
            }
        });
        let started = Instant::now();
        let mut wrong = None;
        while wrong.is_none() && started.elapsed() < Duration::from_secs(2) {
            // Through the link it is the safe one, by its own path.
            wrong = crate::trust::program(&own.join("t3"), Some(me()))
                .ok()
                .filter(|taken| *taken != scene.bin.join("t3"));
        }
        done.store(true, Ordering::SeqCst);
        assert_eq!(wrong, None, "a path others may change was taken");
    });
}

/// What was looked at is what runs, and where: a link is resolved once, and
/// neither it nor the home's own is followed again.
#[tokio::test]
async fn the_command_line_runs_by_the_paths_that_were_checked() {
    let scene = Scene::new();
    let links = scene.dir.path().join("links");
    std::fs::create_dir(&links).expect("a folder");
    std::os::unix::fs::symlink(&scene.home, links.join("home")).expect("linked");
    std::os::unix::fs::symlink(scene.bin.join("t3"), links.join("t3")).expect("linked");
    let environment = crate::Environment {
        cli: Some(links.join("t3")),
        home: Some(links.join("home")),
        ..scene.environment()
    };
    let provider = crate::T3Server::with(
        scene.config(environment),
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    provider.issue().await.expect("issued");
    assert_eq!(scene.argv(), vec![issue_argv(&scene)]);
    let said = |name: &str| {
        let text = std::fs::read_to_string(scene.bin.join(name)).expect("it ran");
        std::path::PathBuf::from(text.trim_end())
    };
    assert_eq!(said("self.log"), scene.bin.join("t3"));
    assert_eq!(said("cwd.log"), scene.home);
    // A program that is several is still told which it was called.
    let several = scene.bin.join("several");
    std::fs::rename(scene.bin.join("t3"), &several).expect("renamed");
    std::fs::remove_file(links.join("t3")).expect("unlinked");
    std::os::unix::fs::symlink(&several, links.join("t3")).expect("linked");
    let environment = crate::Environment {
        cli: Some(links.join("t3")),
        ..scene.environment()
    };
    assert_eq!(
        crate::cli::resolve(&environment, &scene.home, Some(me())),
        Ok(crate::cli::Program {
            file: several,
            called: Some("t3".into()),
            beside: Some(links),
        })
    );
}

/// A command line that is a script finds the interpreter it names beside the
/// link it was named by, which is no folder of a service's `PATH`; not in a
/// folder anyone may write.
#[tokio::test]
async fn a_script_finds_its_interpreter_beside_it() {
    let scene = Scene::new();
    let links = scene.dir.path().join("installed");
    let package = links.join("package");
    std::fs::create_dir_all(&package).expect("a folder");
    let interpreter = links.join("keeper-t3-interpreter");
    let run = format!(
        "#!/bin/sh\nshift\nexec '{}' \"$@\"\n",
        scene.bin.join("t3").display()
    );
    std::fs::write(&interpreter, run).expect("an interpreter");
    let script = package.join("t3.mjs");
    std::fs::write(&script, "#!/usr/bin/env keeper-t3-interpreter\n").expect("a script");
    for path in [&links, &package, &interpreter, &script] {
        fake::mode(path, 0o755);
    }
    std::os::unix::fs::symlink("package/t3.mjs", links.join("t3")).expect("linked");
    let provider = || {
        crate::T3Server::with(
            scene.config(crate::Environment {
                cli: Some(links.join("t3")),
                ..scene.environment()
            }),
            fake::timing(),
            Some(me()),
            Arc::new(crate::peer::System),
        )
    };
    provider().issue().await.expect("issued");
    assert_eq!(scene.argv(), vec![issue_argv(&scene)]);
    fake::mode(&links, 0o777);
    let refused = provider().issue().await;
    assert!(
        matches!(refused, Err(CompanionError::Refused(_))),
        "{refused:?}"
    );
    assert_eq!(scene.argv().len(), 1, "nothing beside it ran");
}

/// The command line is told where it is and little else of keeper's
/// environment.
#[tokio::test]
async fn the_command_line_gets_a_small_environment() {
    for name in ["KEEPER_T3_SENTINEL", "NODE_OPTIONS", "T3CODE_HOME"] {
        std::env::set_var(name, "--sentinel");
    }
    std::env::set_var("HOME", "/home/user");
    let (scene, _) = connected().await;
    let env = std::fs::read_to_string(scene.bin.join("env.log")).expect("it ran");
    assert!(!env.contains("sentinel"), "{env}");
    assert!(env.lines().any(|line| line == "HOME=/home/user"), "{env}");
    assert!(env.lines().any(|line| line.starts_with("PATH=")), "{env}");
}

// ---- A late answer -------------------------------------------------------------

/// "Revoked" said of a session keeper replaced meanwhile says nothing of the
/// new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_revoked_answer_leaves_the_new_session() {
    let (scene, provider) = connected().await;
    let asked = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let (seen, go) = (Arc::clone(&asked), Arc::clone(&release));
    scene.server.on_http(move |req| {
        if req.path() != "/api/orchestration/shell" {
            return Resp::recorded("environment");
        }
        seen.store(true, Ordering::SeqCst);
        while !go.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(5));
        }
        Resp::recorded("http-401-revoked-token")
    });
    let reader = provider.clone();
    let late = tokio::spawn(async move { reader.snapshot().await });
    while !asked.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    scene.issues("fake-token-second", "session-two", &SCOPES);
    provider.issue().await.expect("issued again");
    release.store(true, Ordering::SeqCst);
    // It is no end of keeper's connection either: the next call has the new one.
    assert_eq!(
        late.await.expect("answered"),
        Err(CompanionError::Unreachable)
    );
    let record = scene.record().expect("kept");
    assert_eq!(record["token"], "fake-token-second");
    assert_eq!(record["revoked"], false);
}

/// A store that holds back what one read found until something is written,
/// or a while has passed.
#[derive(Default)]
struct SlowRead {
    inner: MemorySecrets,
    armed: AtomicBool,
    reading: AtomicBool,
    writes: AtomicUsize,
}

impl Secrets for SlowRead {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        let held = self.inner.get(key);
        if self.armed.swap(false, Ordering::SeqCst) {
            let writes = self.writes.load(Ordering::SeqCst);
            self.reading.store(true, Ordering::SeqCst);
            let started = Instant::now();
            while self.writes.load(Ordering::SeqCst) == writes
                && started.elapsed() < Duration::from_secs(2)
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        held
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.inner.set(key, value)?;
        self.writes.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// Dropping a revoked session and taking a new one are done one after the
/// other: the drop never lands on what was kept meanwhile.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_revoked_session_is_dropped_before_or_after_a_new_one_never_over_it() {
    let scene = Scene::new();
    let store = Arc::new(SlowRead::default());
    let mut config = scene.config(scene.environment());
    config.secrets = Arc::clone(&store) as Arc<_>;
    let provider = crate::T3Server::with(
        config,
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    provider.issue().await.expect("issued");
    let slow = Arc::clone(&store);
    scene.server.on_http(move |req| {
        if req.path() != "/api/orchestration/shell" {
            return Resp::recorded("environment");
        }
        // The read that follows this answer is the drop's.
        slow.armed.store(true, Ordering::SeqCst);
        Resp::recorded("http-401-revoked-token")
    });
    // The former session is not ended, so what is kept is written once.
    scene.cli_says("revoke", "", 1);
    lists(&scene, &[SESSION]);
    scene.issues("fake-token-second", "session-two", &SCOPES);
    let reader = provider.clone();
    let dropping = tokio::spawn(async move { reader.snapshot().await });
    while !store.reading.load(Ordering::SeqCst) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    provider.issue().await.expect("issued again");
    let _ = dropping.await.expect("answered");
    let kept = store
        .inner
        .get(&format!("companion/{}", fake::ENVIRONMENT))
        .expect("the store")
        .expect("a record");
    assert!(kept.contains("fake-token-second"), "{kept}");
}

// ---- Issuing, renewing and ending ----------------------------------------------

/// A store that does not say what it holds is no empty store: nothing is
/// issued beside a session it may hold.
#[tokio::test]
async fn an_unreadable_store_issues_nothing() {
    let (scene, provider) = connected().await;
    scene.secrets.refuse(true);
    let refused = provider.issue().await.expect_err("refused");
    assert!(refused.to_string().contains("secret store"), "{refused}");
    assert_eq!(scene.argv().len(), 1, "nothing more ran");
    scene.secrets.refuse(false);
    assert_eq!(scene.record().expect("kept")["token"], TOKEN);
}

/// A credential T3 turns away without saying it expired is not replaced by
/// keeper itself: the person connects again.
#[tokio::test]
async fn an_unclear_refusal_renews_nothing() {
    for answer in ["http-401-invalid-token", "auth-session-no-token"] {
        let (scene, provider) = connected().await;
        scene.server.on_http(move |req| match req.path() {
            "/api/auth/session" => Resp::recorded(answer),
            _ => Resp::recorded("environment"),
        });
        assert_eq!(provider.check().await, Ok(GrantState::None), "{answer}");
        assert_eq!(scene.argv().len(), 1, "{answer}: nothing more ran");
    }
}

/// The sessions T3 lists, `ids` labelled as keeper's own.
fn lists(scene: &Scene, ids: &[&str]) {
    let mut sessions = fixture("cli-session-list")["stdout"].clone();
    for id in ids {
        sessions
            .as_array_mut()
            .expect("a list")
            .push(json!({ "sessionId": id, "client": { "label": "keeper" } }));
    }
    scene.cli_says("list", &sessions.to_string(), 0);
}

/// The previous session T3 did not end is remembered, and ended later.
#[tokio::test]
async fn a_session_that_could_not_be_ended_is_ended_later() {
    let (scene, provider) = connected().await;
    scene.server.on_http(fake::replay_http_of(Some(
        "2027-01-21T10:56:33.602Z".to_owned(),
    )));
    scene.cli_says("revoke", "", 1);
    lists(&scene, &[SESSION, "session-two"]);
    scene.issues("fake-token-second", "session-two", &SCOPES);
    provider.issue().await.expect("the new one holds");
    assert_eq!(
        scene.record().expect("kept")["owed"][0]["sessionId"],
        SESSION
    );

    // Not at every question: only after a while.
    let runs = scene.argv().len();
    provider.check().await.expect("holds");
    assert_eq!(scene.argv().len(), runs);
    scene.clock.set(at(fake::NOW) + 60 * 60 * 1000);
    scene.cli_says("revoke", "", 0);
    provider.check().await.expect("holds");
    assert_eq!(scene.argv()[runs..], [revoke_argv(&scene, SESSION)]);
    let record = scene.record().expect("kept");
    assert_eq!(record["owed"], json!([]));
    assert_eq!(record["token"], "fake-token-second");
}

/// A session T3 no longer lists is ended, whatever its command said.
#[tokio::test]
async fn a_session_t3_no_longer_lists_is_not_owed() {
    let (scene, provider) = connected().await;
    scene.cli_says("revoke", "", 1);
    lists(&scene, &["session-two"]);
    scene.issues("fake-token-second", "session-two", &SCOPES);
    provider.issue().await.expect("issued again");
    assert_eq!(scene.record().expect("kept")["owed"], json!([]));
}

/// keeper disconnected while T3 could not be told: no credential is left,
/// only the debt, and it is paid when T3 answers again.
#[tokio::test]
async fn a_disconnect_t3_did_not_hear_is_told_later() {
    let (scene, provider) = connected().await;
    scene.cli_says("revoke", "", 1);
    lists(&scene, &[SESSION]);
    provider.revoke().await.expect_err("not told");
    let record = scene.record().expect("the debt");
    assert!(!record.to_string().contains(TOKEN), "{record}");
    assert_eq!(record["owed"][0]["sessionId"], SESSION);
    assert_eq!(provider.snapshot().await, Err(CompanionError::NotConnected));
    scene.cli_says("revoke", "", 0);
    scene.clock.set(at(fake::NOW) + 60 * 60 * 1000);
    assert_eq!(provider.check().await, Ok(GrantState::None));
    assert_eq!(
        scene.argv().last(),
        Some(&revoke_argv(&scene, SESSION)),
        "told"
    );
    assert!(scene.secrets.keys().is_empty(), "nothing is left");
}

/// A session given back that T3 did not take back: not called given back.
#[tokio::test]
async fn a_give_back_that_failed_is_not_called_done() {
    let scene = Scene::new();
    scene.issues(TOKEN, SESSION, &["orchestration:read"]);
    scene.cli_says("revoke", "", 1);
    lists(&scene, &[SESSION]);
    let refused = scene.provider().issue().await.expect_err("refused");
    assert!(
        refused.to_string().contains("could not be told"),
        "{refused}"
    );
    let record = scene.record().expect("the debt");
    assert_eq!(record["owed"][0]["sessionId"], SESSION);
    assert!(!record.to_string().contains(TOKEN), "{record}");
    assert_eq!(scene.argv()[0], issue_argv(&scene));
}

/// A store that reads, and keeps or forgets only when told to.
#[derive(Default)]
struct Stubborn {
    inner: MemorySecrets,
    refuses_writes: AtomicBool,
    refuses_reads: AtomicBool,
}

impl Stubborn {
    fn writing(&self) -> Result<&MemorySecrets, SecretError> {
        if self.refuses_writes.load(Ordering::SeqCst) {
            return Err(SecretError("a test's store keeps nothing".to_owned()));
        }
        Ok(&self.inner)
    }

    fn held(&self) -> Option<String> {
        let key = format!("companion/{}", fake::ENVIRONMENT);
        self.inner.get(&key).expect("the store")
    }
}

impl Secrets for Stubborn {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        if self.refuses_reads.load(Ordering::SeqCst) {
            return Err(SecretError("a test's store reads nothing".to_owned()));
        }
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.writing()?.set(key, value)
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.writing()?.delete(key)
    }
}

/// A provider of `scene` over a store of its own.
fn stubborn(scene: &Scene) -> (Arc<Stubborn>, crate::T3Server) {
    let store = Arc::new(Stubborn::default());
    let mut config = scene.config(scene.environment());
    config.secrets = Arc::clone(&store) as Arc<_>;
    let provider = crate::T3Server::with(
        config,
        fake::timing(),
        Some(me()),
        Arc::new(crate::peer::System),
    );
    (store, provider)
}

/// keeper disconnected while its store keeps nothing: T3 is told to end the
/// session all the same, and each failure is said.
#[tokio::test]
async fn a_disconnect_is_told_to_t3_whatever_the_store_does() {
    for heard in [true, false] {
        let scene = Scene::new();
        let (store, provider) = stubborn(&scene);
        provider.issue().await.expect("issued");
        store.refuses_writes.store(true, Ordering::SeqCst);
        lists(&scene, &[SESSION]);
        scene.cli_says("revoke", "", i32::from(!heard));
        let said = provider.revoke().await.expect_err("not whole").to_string();
        assert!(
            scene.argv().contains(&revoke_argv(&scene, SESSION)),
            "heard {heard}: {:?}",
            scene.argv()
        );
        assert!(said.contains("did not forget"), "{said}");
        assert_eq!(said.contains("could not be told"), !heard, "{said}");
    }
}

/// A store that does not say which session is keeper's: a label proves
/// nothing, so none is ended for its label, and the person is told what to do.
#[tokio::test]
async fn a_disconnect_ends_no_session_keeper_does_not_know() {
    for forgets in [true, false] {
        let scene = Scene::new();
        let (store, provider) = stubborn(&scene);
        provider.issue().await.expect("issued");
        lists(&scene, &[SESSION, "another-keepers"]);
        store.refuses_reads.store(true, Ordering::SeqCst);
        store.refuses_writes.store(!forgets, Ordering::SeqCst);
        let said = provider.revoke().await.expect_err("not whole").to_string();
        assert!(said.contains("T3's settings"), "{said}");
        assert!(said.ends_with('.'), "whole: {said}");
        assert_eq!(said.contains("still holds"), !forgets, "{said}");
        assert_eq!(store.held().is_none(), forgets);
        assert_eq!(scene.argv().len(), 1, "nothing was ended or listed");
    }
}

/// A record that is not one is an error: nothing is issued beside the
/// session it was of, until the person disconnects.
#[tokio::test]
async fn a_malformed_record_is_no_empty_store() {
    for record in ["not json", "[]", "{}", r#"{"token":"t"}"#] {
        let (scene, provider) = connected().await;
        let key = format!("companion/{}", fake::ENVIRONMENT);
        scene.secrets.set(&key, record).expect("kept");
        for refused in [
            provider.issue().await.map(drop).expect_err(record),
            provider.check().await.map(drop).expect_err(record),
            provider.snapshot().await.map(drop).expect_err(record),
        ] {
            assert!(refused.to_string().contains("unreadable"), "{refused}");
        }
        lists(&scene, &[SESSION]);
        let said = provider.revoke().await.expect_err(record).to_string();
        assert!(said.contains("T3's settings"), "{said}");
        assert_eq!(scene.argv().len(), 1, "{record}: nothing more ran");
        assert!(scene.secrets.keys().is_empty(), "{record}");
        provider.issue().await.expect("and connected again");
    }
}

/// A disconnect ends what a failed connect left in T3, though the store
/// holds nothing: with it unread too, that session is one keeper knows.
#[tokio::test]
async fn a_disconnect_ends_what_a_failed_connect_left() {
    for reads in [true, false] {
        let scene = Scene::new();
        let (store, provider) = stubborn(&scene);
        store.refuses_writes.store(true, Ordering::SeqCst);
        scene.cli_says("revoke", "", 1);
        lists(&scene, &[SESSION, "another-keepers"]);
        provider.issue().await.expect_err("neither kept nor ended");
        // Still not told: that is no success.
        let runs = scene.argv().len();
        let said = provider.revoke().await.expect_err("not told").to_string();
        assert!(said.contains("could not be told"), "{said}");
        assert!(scene.argv()[runs..].contains(&revoke_argv(&scene, SESSION)));

        store.refuses_writes.store(false, Ordering::SeqCst);
        store.refuses_reads.store(!reads, Ordering::SeqCst);
        scene.cli_says("revoke", "", 0);
        let runs = scene.argv().len();
        assert_eq!(provider.revoke().await.is_ok(), reads);
        assert_eq!(scene.argv()[runs..], [revoke_argv(&scene, SESSION)]);
        assert_eq!(store.held(), None);
    }
}

/// A new session neither the store kept nor T3 ended is not forgotten.
#[tokio::test]
async fn a_new_session_neither_kept_nor_ended_is_ended_later() {
    let scene = Scene::new();
    let (store, provider) = stubborn(&scene);
    store.refuses_writes.store(true, Ordering::SeqCst);
    scene.cli_says("revoke", "", 1);
    lists(&scene, &[SESSION]);
    let refused = provider.issue().await.expect_err("refused");
    assert!(
        refused.to_string().contains("could not be told"),
        "{refused}"
    );
    store.refuses_writes.store(false, Ordering::SeqCst);
    scene.cli_says("revoke", "", 0);
    scene.clock.set(at(fake::NOW) + 60 * 60 * 1000);
    let runs = scene.argv().len();
    assert_eq!(provider.check().await, Ok(GrantState::None));
    assert_eq!(scene.argv()[runs..], [revoke_argv(&scene, SESSION)]);
    assert_eq!(store.held(), None);
    // Once ended, it is not tried for ever.
    scene.clock.set(at(fake::NOW) + 3 * 60 * 60 * 1000);
    assert_eq!(provider.check().await, Ok(GrantState::None));
    assert_eq!(scene.argv().len(), runs + 1);
}

// ---- What never ends, and what is too much ---------------------------------------

/// Answer `bytes` one at a time, `pause` apart, until the other end goes.
fn trickle(stream: &mut std::net::TcpStream, bytes: &[u8], pause: Duration) {
    for byte in bytes {
        if stream.write_all(&[*byte]).is_err() {
            return;
        }
        std::thread::sleep(pause);
    }
}

/// An upgrade answered a byte at a time ends at the handshake's bound.
#[tokio::test]
async fn a_handshake_that_trickles_is_bounded() {
    let (scene, _) = connected().await;
    scene.server.on_raw_upgrade(|stream, _| {
        let head = format!("HTTP/1.1 101 Switching\r\nx: {}\r\n", "y".repeat(400));
        trickle(stream, head.as_bytes(), Duration::from_millis(20));
    });
    let provider = provider_timed(&scene, |timing| timing.connect = Duration::from_millis(400));
    let started = Instant::now();
    assert_eq!(provider.archived().await, Err(CompanionError::Unreachable));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// Frames of no interest do not keep a call waiting.
#[tokio::test]
async fn a_call_is_bounded_whatever_else_is_said() {
    let (scene, _) = connected().await;
    scene.server.on_ws(|ws| {
        if ws.request().is_none() {
            return;
        }
        for _ in 0..200 {
            if !ws.send(&json!({ "_tag": "Pong" })) {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let provider = provider_timed(&scene, |timing| timing.request = Duration::from_millis(500));
    let started = Instant::now();
    assert_eq!(provider.archived().await, Err(CompanionError::Unreachable));
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// A subscription that is never caught up is lost at the same bound.
#[tokio::test]
async fn a_subscription_never_caught_up_is_lost() {
    let (scene, _) = connected().await;
    scene.server.on_ws(|ws| {
        while ws.send(&json!({ "_tag": "Pong" })) {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let provider = provider_timed(&scene, |timing| timing.request = Duration::from_millis(500));
    let mut watch = provider.watch(1);
    let started = Instant::now();
    assert_eq!(
        next(&mut watch).await,
        Some(WatchEvent::Lost(CompanionError::Unreachable))
    );
    let took = started.elapsed();
    assert!(took < Duration::from_secs(3), "{took:?}");
}

/// A frame that comes a byte at a time does not hold the connection's
/// thread: dropped, the connection closes.
#[tokio::test]
async fn a_frame_that_trickles_does_not_hold_the_connection() {
    let (scene, _) = connected().await;
    // Longer than the pauses between bytes, so no read of the socket times out.
    let provider = provider_timed(&scene, |timing| timing.tick = Duration::from_millis(300));
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    scene.server.on_raw_upgrade(move |stream, req| {
        let key = req.header("sec-websocket-key").unwrap_or_default();
        let accept = tungstenite::handshake::derive_accept_key(key.as_bytes());
        let head = format!(
            "HTTP/1.1 101 Switching\r\nupgrade: websocket\r\nconnection: upgrade\r\n\
             sec-websocket-accept: {accept}\r\n\r\n"
        );
        let _ = stream.write_all(head.as_bytes());
        // A text frame of 65535 bytes, never finished.
        let _ = stream.write_all(&[0x81, 126, 0xff, 0xff]);
        trickle(stream, &[b' '; 1000], Duration::from_millis(5));
        flag.store(true, Ordering::SeqCst);
    });
    let mut watch = provider.watch(1);
    let waited = tokio::time::timeout(
        Duration::from_millis(500),
        std::future::poll_fn(|cx| watch.as_mut().poll_next(cx)),
    );
    assert!(waited.await.is_err(), "nothing to say yet");
    drop(watch);
    let started = Instant::now();
    while !closed.load(Ordering::SeqCst) {
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the connection is still held"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// An archive of 20 MB is read; a frame above the cap closes the connection.
#[tokio::test]
async fn frames_are_read_up_to_the_cap() {
    let (scene, provider) = connected().await;
    let size = Arc::new(AtomicUsize::new(20 * 1024 * 1024));
    let asked = Arc::clone(&size);
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            let padding = " ".repeat(asked.load(Ordering::SeqCst));
            let value = json!({ "snapshotSequence": 1, "threads": [], "x": padding });
            ws.exit(&frame["id"], &value);
        }
    });
    provider.archived().await.expect("a large archive is read");
    size.store(65 * 1024 * 1024, Ordering::SeqCst);
    assert_eq!(provider.archived().await, Err(CompanionError::Unreachable));
}

/// A server that sends more than is taken from the connection: keeper
/// closes it rather than hold it all.
#[tokio::test]
async fn a_flood_nobody_reads_closes_the_connection() {
    let (scene, provider) = connected().await;
    let sent = Arc::new(Mutex::new(None));
    let count = Arc::clone(&sent);
    scene.server.on_ws(move |ws| {
        let mut n = 0u32;
        while n < 100_000 && ws.send(&json!({ "_tag": "Pong", "n": n })) {
            n += 1;
        }
        *lock(&count) = Some(n);
    });
    let mut socket = provider.open().await.expect("open");
    let started = Instant::now();
    let sent = loop {
        if let Some(sent) = *lock(&sent) {
            break sent;
        }
        assert!(started.elapsed() < Duration::from_secs(8), "still taken");
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert!(sent < 100_000, "all of it was taken");
    // What was taken before is still read, and then the end.
    let mut read = 0;
    while socket.next().await.is_some() {
        read += 1;
    }
    assert!((1..=2_000).contains(&read), "{read}");
}

/// The command line's output and a small answer are read up to their caps;
/// a transcript above 50 MiB still is.
#[tokio::test]
async fn output_and_bodies_are_read_up_to_their_caps() {
    let scene = Scene::new();
    let issued = std::fs::read_to_string(scene.bin.join("issue.out")).expect("what it prints");
    let padded = format!("{issued}{}", " ".repeat(5 * 1024 * 1024));
    scene.cli_says("issue", &padded, 0);
    let refused = scene.provider().issue().await.expect_err("refused");
    assert!(refused.to_string().contains("more than"), "{refused}");
    assert!(scene.secrets.keys().is_empty());

    let (scene, provider) = connected().await;
    let pad = |value: serde_json::Value, more: usize| Resp {
        body: format!("{value}{}", " ".repeat(more)).into_bytes(),
        ..Resp::json(200, &value)
    };
    scene.server.on_http(move |req| match req.path() {
        "/.well-known/t3/environment" => Resp::recorded("environment"),
        "/api/orchestration/shell" => pad(body("http-shell"), 65 * 1024 * 1024),
        _ => pad(body("http-transcript"), 51 * 1024 * 1024),
    });
    let provider = {
        drop(provider);
        provider_timed(&scene, |timing| timing.request = Duration::from_secs(30))
    };
    provider
        .transcript(THREAD, None)
        .await
        .expect("a long conversation is read");
    assert_eq!(provider.snapshot().await, Err(CompanionError::Protocol));
    scene
        .server
        .on_http(move |_| pad(body("environment"), 2 * 1024 * 1024));
    assert_eq!(provider.probe().await, Err(CompanionError::Protocol));
}

/// keeper never asks twice what it could not send: a command after a flood
/// is still one command.
#[tokio::test]
async fn a_command_survives_a_connection_closed_for_too_much() {
    let (scene, provider) = connected().await;
    let flooded = Arc::new(AtomicBool::new(false));
    let first = Arc::clone(&flooded);
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            if !first.swap(true, Ordering::SeqCst) {
                let padding = " ".repeat(65 * 1024 * 1024);
                ws.exit(&frame["id"], &json!(padding));
                return;
            }
            ws.exit(&frame["id"], &json!({ "sequence": 1 }));
        }
    });
    provider
        .organize(THREAD, Organize::Pin)
        .await
        .expect("pinned");
    let sent = scene.server.requested("orchestration.dispatchCommand");
    assert_eq!(sent.len(), 2);
    assert_eq!(
        sent[0]["payload"]["commandId"],
        sent[1]["payload"]["commandId"]
    );
}
