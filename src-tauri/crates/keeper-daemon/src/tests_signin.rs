//! D-102: keeper's background service signs this device in to the agents
//! server from the account's own session. A real [`DaemonHq`] (over a real
//! [`Headless`] where the window or `keeper.db` matters) against one loopback
//! listener that is both the account's sign-in server and the agents server:
//! the first retires a refresh token the moment it is spent and ends the
//! sign-in over one sent twice, the second stops taking a lapsed device. The
//! device renews its sign-in in time, a lapsed one is adopted under its client
//! id at the start and at the window's word, signed out nothing is sent and
//! the log says why once, and two keepers beside each other spend no token
//! twice.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use keeper_core::org_account::descriptor::{self, AccountDescriptor};
use keeper_core::org_account::oidc;
use keeper_hq_client::vm::{HqPhase, HqSignInState, HqStatusVm};
use keeper_wire_api::DataLock;
use serde_json::{json, Value};

use crate::daemon_hq::{DaemonHq, DaemonPlatform};
use crate::headless::Headless;
use crate::secrets::{SecretError, Secrets};
use crate::state::StateStore;
use crate::tests_replicas::private_dir;
use crate::tests_window::{attach, call, report};

const DAY_MS: i64 = 24 * 60 * 60 * 1000;
const SESSION: &str = "account/acme/session";
/// The credential the device held when its sign-in lapsed.
const OLD: &str = "device-token-old";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    i64::try_from(keeper_runtime::system_now_ms()).unwrap()
}

/// A secret store in memory, which two platforms may share.
#[derive(Default)]
struct Kept(Mutex<BTreeMap<String, String>>);

impl Secrets for Kept {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        Ok(lock(&self.0).get(key).cloned())
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        lock(&self.0).insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        lock(&self.0).remove(key);
        Ok(())
    }
}

/// Both servers' state.
#[derive(Default)]
struct Servers {
    /// How many refresh tokens were given: the last one alone is good.
    refreshes: usize,
    /// A spent refresh token came again: the sign-in is over.
    ended: bool,
    /// How long a refresh takes, and an enrolment.
    slow: Duration,
    slow_enrolment: Duration,
    /// The device's credential, whether it still works, and how many it had.
    device: String,
    lapsed: bool,
    adoptions: usize,
    /// Every request: its path and body.
    seen: Vec<(String, String)>,
}

struct World {
    base: String,
    servers: Arc<Mutex<Servers>>,
}

impl World {
    fn start(lapsed: bool) -> World {
        let servers = Arc::new(Mutex::new(Servers {
            device: OLD.to_owned(),
            lapsed,
            ..Servers::default()
        }));
        let state = Arc::clone(&servers);
        let base = keeper_testkit::serve(move |asked| answer(&state, asked));
        World { base, servers }
    }

    fn servers(&self) -> MutexGuard<'_, Servers> {
        lock(&self.servers)
    }

    /// The bodies `path` was sent.
    fn asked(&self, path: &str) -> Vec<String> {
        self.servers()
            .seen
            .iter()
            .filter(|(p, _)| p == path)
            .map(|(_, body)| body.clone())
            .collect()
    }

    fn account(&self) -> AccountDescriptor {
        descriptor::parse_json(
            &json!({
                "version": 1, "id": "acme", "name": "Acme",
                "auth": {"issuer": self.base, "client_id": "keeper"},
                "config": {"url": "https://git.example.org/people/config.git"},
            })
            .to_string(),
        )
        .unwrap()
    }

    /// The session a sign-in in keeper's window leaves in the secret store.
    fn sign_in(&self, secrets: &dyn Secrets) {
        let last = self.servers().refreshes;
        let session = json!({
            "binding": {"issuer": self.base, "client_id": "keeper",
                        "token_endpoint": null, "repo_url": null},
            "iss": self.base, "sub": "sub-1",
            "refresh_token": format!("refresh-token-{last}"),
            "access_token": "access-token-0", "access_expires_ms": 1,
            "id_token": "id-token-0", "login": "ana", "display_name": "Ana",
            "email": null, "roles": [], "sign_in": "first",
        });
        secrets.set(SESSION, &session.to_string()).unwrap();
    }

    /// The device's credential, from a sign-in attested `days` ago.
    fn hold(&self, secrets: &dyn Secrets, days: f64) {
        #[allow(clippy::cast_possible_truncation)]
        let ago = (days * DAY_MS as f64) as i64;
        let item = json!({
            "token": OLD, "actorId": "ana", "clientId": "dev1", "name": "keeper",
            "bound": {"attestedAtMs": now_ms() - ago, "windowMs": 7 * DAY_MS},
            "host": "laptop", "enrolledHost": "laptop",
        });
        secrets.set(&self.item(), &item.to_string()).unwrap();
    }

    fn item(&self) -> String {
        format!("agents-server/{}", self.base)
    }

    fn held(&self, secrets: &dyn Secrets) -> Value {
        serde_json::from_str(&secrets.get(&self.item()).unwrap().unwrap()).unwrap()
    }

    /// `wire/state.db` as keeperd finds it, and its service over it with the
    /// account's descriptor beside the data (`account`: whether there is one).
    fn keeperd(
        &self,
        dir: &Path,
        secrets: &Arc<Kept>,
        account: bool,
    ) -> (Headless, Arc<keeper_hq_client::Hq>) {
        let account_toml = dir.join("account.toml");
        if account {
            descriptor::store(&account_toml, &self.account()).unwrap();
        }
        let data = Arc::new(DataLock::acquire(dir, "sign-in test").unwrap());
        let store = StateStore::open(&data).unwrap();
        store
            .set_many(&[
                ("daemon.mode", "daemon".to_owned()),
                ("agents.server_url", self.base.clone()),
                ("device.name", "laptop".to_owned()),
            ])
            .unwrap();
        drop(store);
        let service =
            DaemonHq::open_with(dir, Arc::clone(secrets) as Arc<dyn Secrets>, account_toml);
        let hq = service.hq();
        let headless =
            Headless::start_holding(data, keeper_wire::Limits::default(), service).unwrap();
        (headless, hq)
    }
}

fn answer(servers: &Mutex<Servers>, asked: &keeper_testkit::Asked) -> (u16, String) {
    let keeper_testkit::Asked {
        base,
        path,
        bearer,
        body,
    } = asked;
    lock(servers).seen.push((path.clone(), body.clone()));
    let refused = |status: u16, code: &str| (status, json!({"error": code}).to_string());
    let databases = json!([{"name": "alpha", "mount": "/alpha"}]);
    match path.as_str() {
        "/.well-known/openid-configuration" => (
            200,
            json!({
                "issuer": base,
                "authorization_endpoint": format!("{base}/authorize"),
                "token_endpoint": format!("{base}/token"),
                "jwks_uri": format!("{base}/jwks"),
                "response_types_supported": ["code"],
                "subject_types_supported": ["public"],
                "id_token_signing_alg_values_supported": ["RS256"],
            })
            .to_string(),
        ),
        "/jwks" => (
            200,
            json!({"keys": [{"kty": "RSA", "use": "sig", "alg": "RS256", "kid": "k1",
                             "n": "u1SU1LfVLPHCozMxH2Mo4lgOEePzNm0tRgeLezV6ffAt0gun", "e": "AQAB"}]})
            .to_string(),
        ),
        "/token" => {
            let mut state = lock(servers);
            let spent = format!("refresh-token-{}", state.refreshes);
            if state.ended || !body.contains(&format!("refresh_token={spent}")) {
                state.ended = true;
                return refused(400, "invalid_grant");
            }
            // Retired as it is asked, answered later: what makes a second
            // asker with the same token, or an asker who leaves, dangerous.
            state.refreshes += 1;
            let (now, slow) = (state.refreshes, state.slow);
            drop(state);
            std::thread::sleep(slow);
            (
                200,
                json!({"access_token": format!("access-token-{now}"), "token_type": "Bearer",
                       "expires_in": 3600, "refresh_token": format!("refresh-token-{now}")})
                .to_string(),
            )
        }
        "/auth/config" => (
            200,
            json!({"issuer": base, "clientId": "keeper", "scopes": ["openid"]}).to_string(),
        ),
        "/databases" => {
            let state = lock(servers);
            if state.lapsed || *bearer != state.device {
                return refused(401, "sync.auth_required");
            }
            (
                200,
                json!({"actorId": "ana", "clientId": "dev1", "databases": databases}).to_string(),
            )
        }
        "/devices/enroll" => {
            let mut state = lock(servers);
            let asked: Value = serde_json::from_str(body).unwrap();
            if !bearer.starts_with("access-token-") || asked["deviceToken"] != state.device.as_str()
            {
                return refused(401, "hq.device_unknown");
            }
            state.adoptions += 1;
            state.device = format!("device-token-{}", state.adoptions);
            state.lapsed = false;
            // Rotated as it is asked, answered later.
            let (token, slow) = (state.device.clone(), state.slow_enrolment);
            drop(state);
            std::thread::sleep(slow);
            (
                200,
                json!({"token": token, "clientId": "dev1", "actorId": "ana",
                       "databases": databases, "adopted": true})
                .to_string(),
            )
        }
        "/clients/self/attest" => {
            let state = lock(servers);
            if state.lapsed || !body.contains(&state.device) {
                return refused(401, "hq.device_unknown");
            }
            (
                200,
                json!({"clientId": "dev1", "attestedAtMs": 1000,
                       "lapsesAtMs": 1000 + 7 * DAY_MS})
                .to_string(),
            )
        }
        _ => refused(404, "not found"),
    }
}

async fn eventually(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(tokio::time::Instant::now() < deadline, "{what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn status_until(
    hq: &keeper_hq_client::Hq,
    what: &str,
    ok: impl Fn(&HqStatusVm) -> bool,
) -> HqStatusVm {
    let mut watch = hq.status();
    let reached = tokio::time::timeout(Duration::from_secs(15), watch.wait_for(|s| ok(s)))
        .await
        .is_ok();
    let status = hq.status().borrow().clone();
    assert!(reached, "{what}: {status:#?}");
    status
}

fn signed_in(status: &HqStatusVm) -> bool {
    status.phase == HqPhase::Paired && status.sign_in.state == HqSignInState::Enrolled
}

/// The process's whole log, captured at its loudest (nextest runs each test
/// in a process of its own, so the global subscriber is this test's).
fn capture() -> impl Fn() -> String {
    #[derive(Clone, Default)]
    struct Captured(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Captured {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let captured = Captured::default();
    let writer = captured.clone();
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .try_init();
    move || String::from_utf8_lossy(&lock(&captured.0)).into_owned()
}

/// What no line of a log may hold.
fn assert_no_token(log: &str) {
    for token in [
        "refresh-token-",
        "access-token-",
        "device-token-",
        "id-token-",
    ] {
        let line = log.lines().find(|line| line.contains(token));
        assert_eq!(line, None, "{token} is in the log");
    }
}

/// The fault of 2026-12-24: nobody renewed a service's sign-in, so it lapsed
/// after seven days to the second. Six and a half days in, it is renewed with
/// a token minted for that alone, and the renewal is kept in the credential's
/// own item.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_service_renews_its_sign_in_before_it_lapses() {
    let world = World::start(false);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.sign_in(secrets.as_ref());
    world.hold(secrets.as_ref(), 6.5);
    let before = world.held(secrets.as_ref());
    let (headless, hq) = world.keeperd(dir.path(), &secrets, true);

    status_until(&hq, "signed in", signed_in).await;
    eventually("the renewal was kept", || {
        world.held(secrets.as_ref())["bound"] != before["bound"]
    })
    .await;
    let asked = world.asked("/clients/self/attest");
    assert_eq!(asked.len(), 1, "{asked:?}");
    let after = world.held(secrets.as_ref());
    assert!(after["bound"]["attestedAtMs"].as_i64().unwrap() > now_ms() - DAY_MS);
    assert_eq!(
        (&after["token"], &after["clientId"]),
        (&json!(OLD), &json!("dev1"))
    );
    assert!(
        world.asked("/devices/enroll").is_empty(),
        "nothing to adopt"
    );
    // The refresh token the provider gave in return is what the window reads.
    let session = secrets.get(SESSION).unwrap().unwrap();
    assert!(
        session.contains("refresh-token-1"),
        "the rotated one is kept"
    );
    drop(headless.stop().await);
}

/// A lapsed device: the service's start alone brings it back under its client
/// id, and nothing of it is written to `keeper.db`, which keeperd never does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lapsed_device_is_adopted_at_the_services_start() {
    let log = capture();
    let world = World::start(true);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.sign_in(secrets.as_ref());
    world.hold(secrets.as_ref(), 8.0);
    let (headless, hq) = world.keeperd(dir.path(), &secrets, true);

    let status = status_until(&hq, "adopted", |status| {
        signed_in(status) && world.servers().adoptions == 1
    })
    .await;
    assert_eq!(status.device.unwrap().client_id, "dev1", "the same client");
    let asked = world.asked("/devices/enroll");
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains(OLD), "with the credential that lapsed");
    let held = world.held(secrets.as_ref());
    assert_eq!(
        (&held["token"], &held["clientId"]),
        (&json!("device-token-1"), &json!("dev1"))
    );
    assert!(!dir.path().join("keeper.db").exists(), "no keeper.db");
    drop(headless.stop().await);
    assert_no_token(&log());
}

/// Signed out, the service sends nothing and says so once, however often it is
/// asked; the window's word that somebody signed in brings the lapsed device
/// back at once, with no restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sign_in_in_the_window_is_heard_at_once() {
    let log = capture();
    let world = World::start(true);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.hold(secrets.as_ref(), 8.0);
    let (headless, hq) = world.keeperd(dir.path(), &secrets, true);
    let window = attach(&headless, report()).await;

    let status = status_until(&hq, "signed out", |status| {
        status.sign_in.state == HqSignInState::SignedOut
    })
    .await;
    assert!(
        status.sign_in.sentence.unwrap().contains("no code"),
        "the window says how the device stands, not that signing in is unavailable"
    );
    for _ in 0..3 {
        call(&window, "hq_account_changed", json!({}))
            .await
            .unwrap();
    }
    let said = |log: &str| {
        log.matches("this device does not sign in to its agents server until")
            .count()
    };
    eventually("said", || said(&log()) > 0).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(said(&log()), 1, "once");
    assert!(world.asked("/token").is_empty() && world.asked("/devices/enroll").is_empty());

    world.sign_in(secrets.as_ref());
    call(&window, "hq_account_changed", json!({}))
        .await
        .unwrap();
    let status = status_until(&hq, "adopted", signed_in).await;
    assert_eq!(status.device.unwrap().client_id, "dev1");
    assert_eq!(world.servers().adoptions, 1);

    drop(window);
    drop(headless.stop().await);
    assert_no_token(&log());
}

/// No account at all: the same, and the log names it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn without_an_account_the_service_says_so_once_and_sends_nothing() {
    let log = capture();
    let world = World::start(true);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.hold(secrets.as_ref(), 8.0);
    let (headless, hq) = world.keeperd(dir.path(), &secrets, false);
    let said = |log: &str| log.matches("no account is set up here").count();
    eventually("said", || said(&log()) > 0).await;
    hq.reconcile().await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(said(&log()), 1, "once");
    assert!(world.asked("/auth/config").is_empty());
    drop(headless.stop().await);
}

/// A stop in the middle of a refresh: the provider has retired the old token,
/// so the new one is stored before the service is gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_keeps_the_refresh_under_way() {
    let world = World::start(true);
    world.servers().slow = Duration::from_millis(600);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.sign_in(secrets.as_ref());
    world.hold(secrets.as_ref(), 8.0);
    let (headless, _hq) = world.keeperd(dir.path(), &secrets, true);
    eventually("the refresh was sent", || world.servers().refreshes > 0).await;
    drop(headless.stop().await);
    let servers = world.servers();
    let session = secrets.get(SESSION).unwrap().unwrap();
    let last = format!("refresh-token-{}", servers.refreshes);
    assert!(session.contains(&last), "the last one given is stored");
    assert!(!servers.ended);
}

/// A stop in the middle of an adoption: the server has already rotated the
/// device's credential, so the new one is kept, for the next start to go on
/// with, and nothing opens again after the stop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_keeps_the_adoption_under_way() {
    let world = World::start(true);
    // Longer than the rest of the stop takes.
    world.servers().slow_enrolment = Duration::from_secs(3);
    let (dir, secrets) = (private_dir(), Arc::new(Kept::default()));
    world.sign_in(secrets.as_ref());
    world.hold(secrets.as_ref(), 8.0);
    let (headless, hq) = world.keeperd(dir.path(), &secrets, true);
    eventually("the adoption was sent", || world.servers().adoptions > 0).await;
    drop(headless.stop().await);
    let held = world.held(secrets.as_ref());
    assert_eq!(
        (&held["token"], &held["clientId"]),
        (&json!("device-token-1"), &json!("dev1"))
    );
    assert!(hq.local().is_none(), "nothing opened after the stop");
    assert!(hq.sources().is_empty());
}

/// What the two processes of the next test are told.
const BESIDE_DIR: &str = "KEEPER_TEST_BESIDE_DIR";
const BESIDE_MINTS: usize = 6;

/// One of the two keepers of [`two_keepers_refreshing_at_once_keep_one_session`]
/// (nothing by itself): it refreshes the session it shares through a file.
#[tokio::test]
async fn a_keeper_beside_another() {
    let Some(dir) = std::env::var_os(BESIDE_DIR).map(PathBuf::from) else {
        return;
    };
    let account = descriptor::load(&dir.join("account.toml"))
        .unwrap()
        .unwrap();
    let platform = DaemonPlatform::new(dir, crate::secrets::this_install());
    let http = keeper_core::org_account::http_client().unwrap();
    for turn in 0..BESIDE_MINTS {
        oidc::minted_access_token(&platform, &http, &account)
            .await
            .unwrap_or_else(|error| panic!("turn {turn}: {error}"));
    }
}

/// keeper's window and its background service, two processes, both refresh the
/// account's one session. No refresh token is spent twice, which would end the
/// sign-in, and what is stored after is the last one given.
#[cfg(debug_assertions)]
#[test]
fn two_keepers_refreshing_at_once_keep_one_session() {
    let world = World::start(false);
    // Long enough that the two are always in each other's way.
    world.servers().slow = Duration::from_millis(60);
    let dir = private_dir();
    let kept = Kept::default();
    world.sign_in(&kept);
    let file = dir.path().join("secrets.json");
    std::fs::write(&file, serde_json::to_vec(&*lock(&kept.0)).unwrap()).unwrap();
    descriptor::store(&dir.path().join("account.toml"), &world.account()).unwrap();

    let keepers: Vec<_> = (0..2)
        .map(|_| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["tests_signin::a_keeper_beside_another", "--exact"])
                .env(BESIDE_DIR, dir.path())
                .env(crate::secrets::TEST_SECRETS_VAR, &file)
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for keeper in keepers {
        let ended = keeper.wait_with_output().unwrap();
        let said = String::from_utf8_lossy(&ended.stdout).into_owned();
        assert!(ended.status.success(), "{said}");
        assert!(said.contains("1 passed"), "the keeper ran: {said}");
    }

    let servers = world.servers();
    assert!(!servers.ended, "a spent refresh token was sent again");
    assert_eq!(servers.refreshes, 2 * BESIDE_MINTS);
    let stored: BTreeMap<String, String> =
        serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let last = format!("refresh-token-{}", 2 * BESIDE_MINTS);
    assert!(
        stored[SESSION].contains(&last),
        "the last one given is kept"
    );
}
