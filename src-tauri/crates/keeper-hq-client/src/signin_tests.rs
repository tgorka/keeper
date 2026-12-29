//! Sign-in enrolment against a loopback server shaped like keeper-hq's 109.5
//! routes: what keeper sends, to whom, when, and what it keeps — including
//! while the account, the sign-in or the server changes under an attempt.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;

use super::*;
use crate::signin::{AccountSignIn, AccountState, Bound, SignIn, TokenAnswer, TokenError};
use crate::testing::{serve, Fake, FakePlatform, Reply, Seen};
use crate::vm::HqSignInState;
use keeper_testkit::FakeOpener;

const ISSUER: &str = "https://id.example.org";
const OTHER_ISSUER: &str = "https://id.elsewhere.org";
const CLIENT: &str = "keeper-app";
const SCOPES: [&str; 2] = ["openid", "urn:zitadel:iam:org:project:id:42:aud"];
const PAIRED_TOKEN: &str = "0123456789abcdef";

/// The account as the fake sign-in has it now.
#[derive(Clone)]
struct Account {
    id: &'static str,
    issuer: &'static str,
    signed_in: bool,
    /// keeper's sign-in marker: a new interactive sign-in moves it.
    sign_in: u32,
    /// Whose sign-in it is, where the account can say it.
    subject: Option<&'static str>,
}

/// The account: which one, signed in or not, and every token it minted. A
/// token is minted only for the account asked for, as `OrgAccount` does.
struct FakeSignIn {
    now: Mutex<Account>,
    account_reads: AtomicUsize,
    minted: AtomicUsize,
    /// The next mint answers that the sign-in is no longer good.
    refuse_next: AtomicBool,
    /// Every mint moves the account's sign-in marker: an account state that
    /// never holds still (R1096-05's provider, whatever the cause).
    moves_on_mint: AtomicBool,
    /// The next mint waits, after its account check, until notified.
    hold: Mutex<Option<Arc<tokio::sync::Notify>>>,
    /// A held mint was dropped before it finished: its attempt was cancelled.
    dropped: Arc<AtomicBool>,
    /// The secret store does not answer (a locked keyring).
    locked: AtomicBool,
    /// No account is set up any more (*Forget this account*).
    gone: AtomicBool,
    /// Optional blocking delay inside `account()` (simulates synchronous OS
    /// keyring I/O in `OrgAccount::account()`).
    account_delay: Mutex<Option<Duration>>,
}

impl FakeSignIn {
    fn new(signed_in: bool) -> Arc<FakeSignIn> {
        Arc::new(FakeSignIn {
            now: Mutex::new(Account {
                id: "acme",
                issuer: ISSUER,
                signed_in,
                sign_in: 1,
                subject: None,
            }),
            account_reads: AtomicUsize::new(0),
            minted: AtomicUsize::new(0),
            refuse_next: AtomicBool::new(false),
            moves_on_mint: AtomicBool::new(false),
            hold: Mutex::new(None),
            dropped: Arc::new(AtomicBool::new(false)),
            locked: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            account_delay: Mutex::new(None),
        })
    }

    fn set(&self, change: impl FnOnce(&mut Account)) {
        change(&mut lock(&self.now));
    }

    /// Whether the held mint is dropped within a second: an aborted task's
    /// future is dropped when the runtime next schedules it.
    async fn cancelled(&self) -> bool {
        for _ in 0..50 {
            if self.dropped.load(Ordering::SeqCst) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    /// Hold the next mint; notify the returned handle to let it finish.
    fn hold_next(&self) -> Arc<tokio::sync::Notify> {
        let notify = Arc::new(tokio::sync::Notify::new());
        *lock(&self.hold) = Some(Arc::clone(&notify));
        notify
    }
}

fn snapshot(account: &Account) -> AccountSignIn {
    AccountSignIn {
        account: account.id.to_owned(),
        issuer: account.issuer.to_owned(),
        client_id: CLIENT.to_owned(),
        scopes: SCOPES.iter().map(|s| (*s).to_owned()).collect(),
        sign_in: account.signed_in.then(|| account.sign_in.to_string()),
        subject_hash: account.subject.map(str::to_owned),
    }
}

/// Sets its flag when dropped unless disarmed: a future cancelled mid-way.
struct DropGuard(Arc<AtomicBool>, bool);

impl Drop for DropGuard {
    fn drop(&mut self) {
        if self.1 {
            self.0.store(true, Ordering::SeqCst);
        }
    }
}

impl SignIn for FakeSignIn {
    fn account(&self) -> AccountState {
        if let Some(delay) = *lock(&self.account_delay) {
            std::thread::sleep(delay);
        }
        self.account_reads.fetch_add(1, Ordering::SeqCst);
        let now = lock(&self.now).clone();
        if self.gone.load(Ordering::SeqCst) {
            AccountState::NoAccount
        } else if self.locked.load(Ordering::SeqCst) {
            AccountState::Unread(snapshot(&now))
        } else if now.signed_in {
            AccountState::SignedIn(snapshot(&now))
        } else {
            AccountState::SignedOut(snapshot(&now))
        }
    }
    fn fresh_token<'a>(&'a self, asked: &'a AccountSignIn) -> TokenAnswer<'a> {
        let now = lock(&self.now).clone();
        let hold = lock(&self.hold).take();
        Box::pin(async move {
            if snapshot(&now).account != asked.account || now.issuer != asked.issuer {
                return Err(TokenError::Changed);
            }
            if let Some(hold) = hold {
                let mut guard = DropGuard(Arc::clone(&self.dropped), true);
                hold.notified().await;
                guard.1 = false;
            }
            if !now.signed_in || self.refuse_next.swap(false, Ordering::SeqCst) {
                return Err(TokenError::NeedsSignIn("sign in again".to_owned()));
            }
            let n = self.minted.fetch_add(1, Ordering::SeqCst) + 1;
            if self.moves_on_mint.load(Ordering::SeqCst) {
                lock(&self.now).sign_in += 1;
            }
            Ok(format!("signin-token-{n}"))
        })
    }
}

#[derive(Debug, Clone)]
struct Device {
    token: String,
    client: String,
    bound: bool,
    lapsed: bool,
    /// The host the last enrolment named, as keeper-hq's `host`.
    host: String,
    /// The host the credential was created with, frozen as keeper-hq #69's
    /// `t4_host`: what T4's other-host rule compares.
    t4_host: String,
}

/// keeper-hq as 109.5 serves it, for one person `ana` in database `alpha`.
#[derive(Default)]
struct Server {
    issuer: String,
    devices: Vec<Device>,
    spent: Vec<String>,
    minted: usize,
    /// What `/clients/self/attest` answers first, in order: the status and
    /// the body as sent, or a 200 for the ordinary answer.
    attest_refusals: Vec<(u16, String)>,
    /// What `/devices/enroll` answers first, in order, before anything else.
    enroll_refusals: Vec<(u16, String)>,
    /// The attestation window the server states; a week unless set.
    attest_window_ms: Option<i64>,
    /// Every revocation: the client revoked and the bearer that asked.
    revoked: Vec<(String, String)>,
    /// Held requests: `"before <path>"` waits before answering anything,
    /// `"after <path>"` after the server acted on it. A held request goes
    /// on when its sender sends or is dropped.
    holds: HashMap<String, mpsc::Receiver<()>>,
}

fn discovery(client: &str) -> String {
    format!(r#"{{"actorId":"ana","clientId":"{client}","databases":[{{"name":"alpha"}}]}}"#)
}

fn bearer(seen: &Seen) -> String {
    seen.header("authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .unwrap_or_default()
        .to_owned()
}

fn hq_server(state: Arc<Mutex<Server>>) -> Fake {
    serve(move |seen| {
        let held = |when: &str| lock(&state).holds.remove(&format!("{when} {}", seen.path));
        if let Some(hold) = held("before") {
            let _ = hold.recv();
        }
        let reply = answer(&mut lock(&state), seen);
        if let Some(hold) = held("after") {
            let _ = hold.recv();
        }
        reply
    })
}

fn answer(server: &mut Server, seen: &Seen) -> Reply {
    match (seen.method.as_str(), seen.path.as_str()) {
        ("GET", "/auth/config") => Reply::json(
            200,
            &serde_json::json!({
                "issuer": server.issuer,
                "clientId": CLIENT,
                "projectId": "42",
                "role": "user",
                "scopes": SCOPES,
            })
            .to_string(),
        ),
        ("POST", "/devices/enroll") => {
            if !server.enroll_refusals.is_empty() {
                let (status, body) = server.enroll_refusals.remove(0);
                return Reply::json(status, &body);
            }
            let sign_in = bearer(seen);
            if server.spent.contains(&sign_in) {
                return Reply::json(401, r#"{"error":"hq.signin.replayed"}"#);
            }
            server.spent.push(sign_in);
            server.minted += 1;
            let token = format!("device-token-{}", server.minted);
            let body = seen.json();
            if body["host"].as_str().unwrap_or("").is_empty() {
                return Reply::json(400, r#"{"error":"hq.device_host"}"#);
            }
            let (client, adopted) = match body["deviceToken"].as_str() {
                Some(old) => {
                    let Some(device) = server.devices.iter_mut().find(|d| d.token == old) else {
                        return Reply::json(401, r#"{"error":"hq.device_unknown"}"#);
                    };
                    device.token = token.clone();
                    device.bound = true;
                    device.lapsed = false;
                    device.host = body["host"].as_str().unwrap_or("").to_owned();
                    (device.client.clone(), true)
                }
                None => {
                    let client = format!("ana.new{}", server.minted);
                    let host = body["host"].as_str().unwrap_or("").to_owned();
                    server.devices.push(Device {
                        token: token.clone(),
                        client: client.clone(),
                        bound: true,
                        lapsed: false,
                        t4_host: host.clone(),
                        host,
                    });
                    (client, false)
                }
            };
            Reply::json(
                200,
                &serde_json::json!({
                    "token": token,
                    "clientId": client,
                    "actorId": "ana",
                    "databases": [{ "name": "alpha", "mount": "/alpha" }],
                    "adopted": adopted,
                })
                .to_string(),
            )
        }
        ("POST", "/clients/self/attest") => {
            if !server.attest_refusals.is_empty() {
                let (status, body) = server.attest_refusals.remove(0);
                if status != 200 {
                    return Reply::json(status, &body);
                }
            }
            let token = seen.json()["deviceToken"].as_str().unwrap_or("").to_owned();
            let window = server.attest_window_ms.unwrap_or(604_800_000);
            match server.devices.iter().find(|d| d.token == token) {
                Some(d) if d.bound => Reply::json(
                    200,
                    &format!(
                        r#"{{"clientId":"x","attestedAtMs":1000,"lapsesAtMs":{}}}"#,
                        1000 + window
                    ),
                ),
                Some(_) => Reply::json(409, r#"{"error":"hq.attest.not_enrolled"}"#),
                None => Reply::json(401, r#"{"error":"hq.device_unknown"}"#),
            }
        }
        ("GET", "/databases") => {
            let token = bearer(seen);
            match server.devices.iter().find(|d| d.token == token) {
                Some(d) if !d.lapsed => Reply::json(200, &discovery(&d.client)),
                _ => Reply::json(401, r#"{"error":"sync.auth_required"}"#),
            }
        }
        ("GET", "/clients/self/enrolments") => Reply::json(
            200,
            r#"{"enrolments":[
                {"clientId":"ana.k","name":"keeper","host":"kalypso","kind":"enrolled","atMs":2,"self":false},
                {"clientId":"ana.1","name":"keeper","host":"hesperia","kind":"adopted","atMs":1,"self":true}]}"#,
        ),
        ("POST", path) if path.starts_with("/clients/") && path.ends_with("/revoke") => {
            let client = path
                .trim_start_matches("/clients/")
                .trim_end_matches("/revoke")
                .to_owned();
            let token = bearer(seen);
            if !server.devices.iter().any(|d| d.token == token) {
                return Reply::json(401, r#"{"error":"sync.auth_required"}"#);
            }
            server.revoked.push((client.clone(), token));
            server.devices.retain(|d| d.client != client);
            Reply::json(200, &format!(r#"{{"clientId":"{client}"}}"#))
        }
        _ => Reply::json(404, r#"{"error":"not found"}"#),
    }
}

/// keeper-hq's refusal body for `code`.
fn refusal(status: u16, code: &str) -> (u16, String) {
    (status, format!(r#"{{"error":"{code}"}}"#))
}

struct World {
    platform: Arc<FakePlatform>,
    state: Arc<Mutex<Server>>,
    fake: Fake,
    sign_in: Arc<FakeSignIn>,
    /// The name this device goes by now ([`DeviceHosts::name`]).
    host: Arc<Mutex<String>>,
    /// What the system calls it ([`DeviceHosts::system`]).
    system: Arc<Mutex<String>>,
}

impl World {
    fn new(signed_in: bool) -> World {
        let state = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        World {
            platform: Arc::new(FakePlatform::default()),
            fake: hq_server(Arc::clone(&state)),
            state,
            sign_in: FakeSignIn::new(signed_in),
            host: Arc::new(Mutex::new("hesperia".to_owned())),
            system: Arc::new(Mutex::new("hesperia".to_owned())),
        }
    }

    fn hq(&self) -> Arc<Hq> {
        let (host, system) = (Arc::clone(&self.host), Arc::clone(&self.system));
        Hq::new(
            Arc::clone(&self.platform) as Arc<dyn Platform>,
            Arc::new(FakeOpener::default()),
            Arc::new(routes::HttpRoutes::new()),
            Arc::clone(&self.sign_in) as Arc<dyn SignIn>,
            "keeper".to_owned(),
            move || DeviceHosts {
                system: lock(&system).clone(),
                name: lock(&host).clone(),
            },
        )
    }

    fn server(&self) -> ServerUrl {
        ServerUrl::parse(&self.fake.base)
            .expect("parses")
            .expect("an address")
    }

    /// Hold the server's answer to `path`: `when` is `"before"` or `"after"`.
    fn hold(&self, when: &str, path: &str) -> mpsc::Sender<()> {
        let (release, held) = mpsc::channel();
        lock(&self.state)
            .holds
            .insert(format!("{when} {path}"), held);
        release
    }

    /// This device holds `token` for `client`: a pairing (`bound` none) or a
    /// sign-in's, and the server knows it so.
    fn holds(&self, token: &str, client: &str, bound: Option<Bound>, lapsed: bool) {
        let server = self.server();
        keeper_core::registry::set_agents_server_url(
            &self.platform.data_dir().expect("dir"),
            Some(&server),
        )
        .expect("stores");
        let host = lock(&self.system).clone();
        let pairing = Pairing {
            token: token.to_owned(),
            actor_id: "ana".to_owned(),
            client_id: client.to_owned(),
            name: "keeper".to_owned(),
            bound,
            host: Some(host.clone()),
            enrolled_host: Some(host.clone()),
            subject_hash: None,
        };
        self.platform
            .keychain_set(
                &keychain_key(&server),
                &serde_json::to_string(&pairing).expect("json"),
            )
            .expect("keychain");
        lock(&self.state).devices.push(Device {
            token: token.to_owned(),
            client: client.to_owned(),
            bound: bound.is_some(),
            lapsed,
            host: host.clone(),
            t4_host: host,
        });
    }

    fn kept(&self) -> Option<Pairing> {
        self.platform
            .keychain_get(&keychain_key(&self.server()))
            .expect("keychain")
            .map(|raw| serde_json::from_str(&raw).expect("a pairing"))
    }

    fn asked(&self, path: &str) -> Vec<Seen> {
        self.fake
            .requests()
            .into_iter()
            .filter(|seen| seen.path == path)
            .collect()
    }

    /// Wait (in real time) until the server has seen `count` requests to `path`.
    async fn until_asked(&self, path: &str, count: usize) {
        for _ in 0..100 {
            if self.asked(path).len() >= count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("{path} asked {} times, not {count}", self.asked(path).len());
    }
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// A sign-in's credential attested six and a half days ago: due.
fn due() -> Bound {
    Bound {
        attested_at_ms: sessions::now_ms() - 13 * DAY_MS / 2,
        window_ms: 7 * DAY_MS,
    }
}

async fn status_until(hq: &Hq, what: &str, ok: impl Fn(&HqStatusVm) -> bool) -> HqStatusVm {
    let mut watch = hq.status();
    // Clone and release `watch::Ref` immediately: holding a `RwLockReadGuard`
    // while borrowing `hq.status()` a second time deadlocks under Linux's
    // writer-preferring `std::sync::RwLock` whenever a background `publish()`
    // / `say_figures()` waits for the write lock in between.
    let reached = tokio::time::timeout(Duration::from_secs(5), watch.wait_for(|s| ok(s)))
        .await
        .ok()
        .and_then(|res| res.ok().map(|status| status.clone()));
    match reached {
        Some(status) => status,
        None => {
            let status = hq.status().borrow().clone();
            panic!("{what}: {status:#?}");
        }
    }
}

fn enrolled(status: &HqStatusVm) -> bool {
    status.phase == HqPhase::Paired && status.sign_in.state == HqSignInState::Enrolled
}

#[tokio::test]
async fn a_signed_in_device_enrols_with_the_host_of_the_moment_and_keeps_the_token_in_the_keychain()
{
    let world = World::new(true);
    let hq = world.hq();
    // The OS host is known only after construction (109.1): enrolment reads it then.
    *lock(&world.host) = "kalypso".to_owned();
    *lock(&world.system) = "kalypso".to_owned();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let status = status_until(&hq, "enrolled", enrolled).await;

    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol.len(), 1);
    assert_eq!(bearer(&enrol[0]), "signin-token-1");
    assert_eq!(enrol[0].json()["host"], "kalypso");
    assert_eq!(enrol[0].json()["name"], "keeper");
    assert!(enrol[0].json().get("deviceToken").is_none(), "a new device");
    let kept = world.kept().expect("kept");
    assert_eq!(kept.token, "device-token-1");
    assert_eq!(kept.client_id, "ana.new1");
    assert!(kept.bound.is_some());
    assert_eq!(
        status.device.as_ref().expect("device").client_id,
        "ana.new1"
    );
    // Signed in just now: nothing to attest yet, and nothing in the view of a token.
    assert!(world.asked("/clients/self/attest").is_empty());
    let shown = serde_json::to_string(&status).expect("json");
    assert!(!shown.contains("device-token") && !shown.contains("signin-token"));
}

#[tokio::test]
async fn no_token_leaves_for_a_server_that_trusts_another_sign_in_and_a_code_stays_the_way_in() {
    let world = World::new(true);
    lock(&world.state).issuer = "https://id.example.org/".to_owned();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let status = status_until(&hq, "refused", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    assert_eq!(status.phase, HqPhase::NotPaired);
    assert!(
        status.sentence.contains("Type the code"),
        "{}",
        status.sentence
    );
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "no token minted"
    );
    assert!(world.asked("/devices/enroll").is_empty());
    // Reconciling again tries nothing new against the same account.
    hq.reconcile().await.expect("reconciles");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.asked("/auth/config").len(), 1);
}

#[tokio::test]
async fn signed_out_nothing_is_minted_and_signing_in_connects_without_a_code() {
    let world = World::new(false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let status = status_until(&hq, "signed out", |s| {
        s.sign_in.state == HqSignInState::SignedOut
    })
    .await;
    assert!(
        status.sentence.contains("not connected") && !status.sentence.contains("code"),
        "{}",
        status.sentence
    );
    assert!(world.asked("/devices/enroll").is_empty());
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "signed out, no token is asked for"
    );
    world.sign_in.set(|account| account.signed_in = true);
    hq.reconcile().await.expect("reconciles");
    status_until(&hq, "enrolled", enrolled).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1);
}

#[tokio::test]
async fn a_paired_device_is_adopted_under_its_client_id_with_its_token_in_the_body() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let status = status_until(&hq, "adopted", enrolled).await;

    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol.len(), 1);
    assert_eq!(enrol[0].json()["deviceToken"], PAIRED_TOKEN);
    assert!(enrol[0].query.is_empty(), "never a token in the URL");
    assert_eq!(bearer(&enrol[0]), "signin-token-1");
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1", "the client id stays");
    assert_eq!(kept.token, "device-token-1", "the token is rotated");
    assert_eq!(status.device.expect("device").client_id, "ana.1");
}

/// The credential a sign-in brings is put in before the restart, which so finds
/// nobody new. Whoever keeps text by person ([`Hq::paired_owner_snapshot`]) has
/// to see a change all the same: this may have been another person in between.
#[tokio::test]
async fn a_sign_in_advances_the_owner_epoch_though_the_person_is_the_same() {
    let world = World::new(false);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let (before, first) = hq.paired_owner_snapshot();
    assert!(matches!(&before, crate::PairedOwner::Person { .. }));

    world.sign_in.set(|account| account.signed_in = true);
    hq.reconcile().await.expect("told of the sign-in");
    status_until(&hq, "adopted", enrolled).await;
    let (after, second) = hq.paired_owner_snapshot();
    assert_eq!(after, before);
    assert!(second > first, "{first} then {second}");
    hq.shutdown().await;
}

/// An older keeper kept a credential and not whose sign-in it came from. The server says
/// it with an attestation, which is made as soon as somebody is signed in and not when it
/// is due, days later; whoever follows the service hears of it. Once said it is kept: the
/// next start is no attestation.
#[tokio::test]
async fn whose_an_older_credential_is_is_asked_at_once_and_once() {
    let day = 24 * 60 * 60 * 1000;
    let world = World::new(false);
    let recent = Bound {
        attested_at_ms: sessions::now_ms() - day,
        window_ms: 7 * day,
    };
    world.holds("device-token-a", "ana.1", Some(recent), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        hq.pairing_ownership(),
        crate::PairingOwnership::UnverifiedOidc
    );
    assert!(world.asked("/clients/self/attest").is_empty());

    let mut changes = hq.changes();
    changes.borrow_and_update();
    world.sign_in.set(|account| {
        account.signed_in = true;
        account.subject = Some("ana's");
    });
    hq.reconcile().await.expect("told of the sign-in");
    let said = crate::PairingOwnership::VerifiedOidc {
        subject_hash: "ana's".to_owned(),
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        while hq.pairing_ownership() != said {
            changes.changed().await.expect("a change");
        }
    })
    .await
    .expect("whoever follows is woken");
    assert_eq!(world.asked("/clients/self/attest").len(), 1);
    assert_eq!(
        world.kept().expect("kept").subject_hash.as_deref(),
        Some("ana's")
    );
    hq.shutdown().await;

    let hq = world.hq();
    hq.start().await.expect("starts");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(hq.pairing_ownership(), said);
    assert_eq!(world.asked("/clients/self/attest").len(), 1);
    hq.shutdown().await;
}

#[tokio::test]
async fn an_attestation_is_made_once_due_and_not_before() {
    let day = 24 * 60 * 60 * 1000;
    // Attested five days ago: not due.
    let world = World::new(true);
    let recent = Bound {
        attested_at_ms: sessions::now_ms() - 5 * day,
        window_ms: 7 * day,
    };
    world.holds("device-token-a", "ana.1", Some(recent), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "enrolled", enrolled).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(world.asked("/clients/self/attest").is_empty());
    assert!(world.asked("/devices/enroll").is_empty());
    hq.shutdown().await;

    // Attested six and a half days ago: due, with a token minted for it.
    let world = World::new(true);
    let due = Bound {
        attested_at_ms: sessions::now_ms() - 13 * day / 2,
        window_ms: 7 * day,
    };
    world.holds("device-token-b", "ana.1", Some(due), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    for _ in 0..50 {
        if world
            .kept()
            .and_then(|kept| kept.bound)
            .is_some_and(|bound| bound.attested_at_ms > due.attested_at_ms)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let attest = world.asked("/clients/self/attest");
    assert_eq!(attest.len(), 1);
    assert_eq!(bearer(&attest[0]), "signin-token-1");
    assert_eq!(attest[0].json()["deviceToken"], "device-token-b");
    let kept = world.kept().expect("kept").bound.expect("bound");
    assert!(
        kept.attested_at_ms > due.attested_at_ms,
        "the new attestation is kept"
    );
    assert_eq!(kept.window_ms, 604_800_000, "the server's window");
}

#[tokio::test]
async fn a_lapsed_sign_in_signs_in_again_silently_keeping_its_client_id() {
    let world = World::new(true);
    let old = Bound {
        attested_at_ms: sessions::now_ms(),
        window_ms: 7 * 24 * 60 * 60 * 1000,
    };
    // The server suspended it (S-ID-9): the token no longer opens anything.
    world.holds("device-token-old", "ana.1", Some(old), true);
    let hq = world.hq();
    hq.start().await.expect("starts");
    let status = status_until(&hq, "signed in again", |s| {
        enrolled(s) && world.asked("/devices/enroll").len() == 1
    })
    .await;
    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol[0].json()["deviceToken"], "device-token-old");
    assert_eq!(world.kept().expect("kept").client_id, "ana.1");
    assert_eq!(status.device.expect("device").client_id, "ana.1");
    assert_ne!(world.kept().expect("kept").token, "device-token-old");
}

#[tokio::test]
async fn neither_token_is_ever_logged() {
    use tracing_subscriber::fmt::MakeWriter;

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
    impl<'a> MakeWriter<'a> for Captured {
        type Writer = Captured;
        fn make_writer(&'a self) -> Captured {
            self.clone()
        }
    }
    let captured = Captured::default();
    let subscriber = tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::TRACE)
        .with_writer(captured.clone())
        .finish();
    let _logging = tracing::subscriber::set_default(subscriber);

    // An adoption (both tokens in play) and a lapse refused once on the way.
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "adopted", enrolled).await;
    let notices = hq.enrolments().await.expect("notices");
    assert_eq!(notices.len(), 1, "this device's own notice is not shown");
    hq.shutdown().await;

    let logged = String::from_utf8(lock(&captured.0).clone()).expect("utf-8");
    assert!(
        logged.contains("signed in to its agents server"),
        "{logged}"
    );
    for secret in [PAIRED_TOKEN, "signin-token", "device-token"] {
        assert!(!logged.contains(secret), "{secret} logged:\n{logged}");
    }
}

// ---- R1096-01: the account checked is the account whose token is sent ----

#[tokio::test]
async fn an_account_switched_while_its_server_is_asked_gets_nothing_sent() {
    let world = World::new(true);
    let release = world.hold("before", "/auth/config");
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/auth/config", 1).await;
    // Another account, with another issuer, is signed in meanwhile.
    world.sign_in.set(|account| {
        account.id = "other";
        account.issuer = OTHER_ISSUER;
    });
    hq.reconcile().await.expect("reconciles");
    drop(release);
    status_until(&hq, "the other account is refused", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.asked("/devices/enroll").is_empty(), "nothing sent");
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "nothing minted"
    );
}

#[tokio::test]
async fn a_token_minted_while_the_account_changes_is_not_sent() {
    let world = World::new(true);
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/auth/config", 1).await;
    // No reconcile: nothing tells the service the account moved on.
    world.sign_in.set(|account| {
        account.id = "other";
        account.issuer = OTHER_ISSUER;
    });
    mint.notify_one();
    status_until(&hq, "the other account is refused", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    assert!(world.asked("/devices/enroll").is_empty(), "nothing sent");
}

#[tokio::test]
async fn an_attestation_whose_account_changes_while_minting_is_not_sent() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/auth/config", 1).await;
    world.sign_in.set(|account| account.id = "other");
    mint.notify_one();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        world.asked("/clients/self/attest").is_empty(),
        "nothing sent"
    );
}

#[tokio::test]
async fn an_account_change_cancels_the_attempt_of_the_old_one() {
    let world = World::new(true);
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/auth/config", 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    world.sign_in.set(|account| {
        account.id = "other";
        account.issuer = OTHER_ISSUER;
    });
    hq.reconcile().await.expect("reconciles");
    assert!(
        world.sign_in.cancelled().await,
        "the old account's attempt was cancelled, not left to finish"
    );
    mint.notify_one();
    status_until(&hq, "the other account is refused", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    assert!(world.asked("/devices/enroll").is_empty());
}

// ---- R1096-02: a superseded configuration's attempt sends nothing --------

#[tokio::test]
async fn clearing_the_server_cancels_an_unsent_sign_in_and_issues_no_device() {
    let world = World::new(true);
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/auth/config", 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    hq.set_server("").await.expect("clears");
    assert_eq!(hq.status().borrow().phase, HqPhase::NoServer);
    assert!(
        world.sign_in.cancelled().await,
        "the attempt was cancelled, not left to finish"
    );
    mint.notify_one();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.asked("/devices/enroll").is_empty());
    assert!(lock(&world.state).devices.is_empty(), "no orphan device");
}

#[tokio::test]
async fn switching_the_server_sends_the_sign_in_to_the_new_one_only() {
    let world = World::new(true);
    let other = hq_server(Arc::new(Mutex::new(Server {
        issuer: ISSUER.to_owned(),
        ..Server::default()
    })));
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/auth/config", 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    hq.set_server(&other.base).await.expect("switches");
    mint.notify_one();
    status_until(&hq, "enrolled on the new server", enrolled).await;
    assert!(world.asked("/devices/enroll").is_empty(), "the old server");
    assert_eq!(
        other
            .requests()
            .iter()
            .filter(|seen| seen.path == "/devices/enroll")
            .count(),
        1
    );
}

#[tokio::test]
async fn an_adoption_already_sent_keeps_the_rotated_token_when_the_server_is_cleared() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    // The server rotates the old token, then its answer is held.
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    hq.set_server("").await.expect("clears");
    drop(release);
    let mut kept = world.kept();
    for _ in 0..100 {
        if kept.as_ref().is_some_and(|k| k.token != PAIRED_TOKEN) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        kept = world.kept();
    }
    let kept = kept.expect("kept");
    assert_eq!(
        kept.token, "device-token-1",
        "the token the server now knows"
    );
    assert_eq!(kept.client_id, "ana.1");
    assert!(kept.bound.is_some());
    assert_eq!(
        hq.status().borrow().phase,
        HqPhase::NoServer,
        "not restarted onto it"
    );
}

// ---- R1096-03: a new sign-in of the same account tries again --------------

#[tokio::test]
async fn a_new_sign_in_after_a_refused_refresh_enrols() {
    let world = World::new(true);
    world.sign_in.refuse_next.store(true, Ordering::SeqCst);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    status_until(&hq, "asked to sign in", |s| {
        s.sign_in.state == HqSignInState::SignedOut
    })
    .await;
    // The same sign-in again: nothing new to try.
    hq.reconcile().await.expect("reconciles");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.asked("/auth/config").len(), 1);
    // The person signs in again: same account, a new sign-in.
    world.sign_in.set(|account| account.sign_in = 2);
    hq.reconcile().await.expect("reconciles");
    status_until(&hq, "enrolled", enrolled).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1);
}

// ---- D-102: a sign-in that decided nothing, and one that waits ----------

/// A service that starts before the network, or before the keyring is
/// unlocked, has nobody to ask it again: it tries again by itself, on a
/// growing wait. A keyring that does not answer is never "signed out", and
/// nobody is asked for a code meanwhile.
#[tokio::test]
async fn a_sign_in_that_decided_nothing_is_tried_again_by_itself() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), true);
    world.sign_in.locked.store(true, Ordering::SeqCst);
    lock(&world.state).enroll_refusals = vec![refusal(503, "hq.busy")];
    let hq = world.hq();
    hq.start().await.expect("starts");
    let said = |s: &HqStatusVm, word: &str| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|sentence| sentence.contains(word))
    };
    let status = status_until(&hq, "not read", |s| said(s, "keyring")).await;
    assert_eq!(status.sign_in.state, HqSignInState::Enrolling, "no code");
    assert_eq!(world.asked("/auth/config").len(), 1);

    // Unlocked: the first wait is half a minute, and the server is busy.
    world.sign_in.locked.store(false, Ordering::SeqCst);
    let half = Duration::from_secs(31);
    pass(&hq, half, half).await;
    world.until_asked("/devices/enroll", 1).await;
    status_until(&hq, "busy", |s| said(s, "hq.busy")).await;
    // Another account state began the waits anew: half a minute again, then
    // it is adopted under its client id.
    pass(&hq, half, half).await;
    let status = status_until(&hq, "adopted", enrolled).await;
    assert_eq!(status.device.expect("device").client_id, "ana.1");
    assert_eq!(world.asked("/devices/enroll").len(), 2);
}

/// Whatever asks in between neither waits longer nor makes the next wait
/// longer: only a wait that passed does.
#[tokio::test]
async fn asking_in_between_does_not_stretch_the_wait() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    lock(&world.state).enroll_refusals = vec![refusal(503, "hq.busy"); 6];
    let hq = world.hq();
    hq.start().await.expect("starts");
    for asked in 1..=5 {
        world.until_asked("/devices/enroll", asked).await;
        status_until(&hq, "busy", |s| s.sign_in.state == HqSignInState::Refused).await;
        if asked < 5 {
            hq.reconcile().await.expect("reconciles");
        }
    }
    let half = Duration::from_secs(31);
    pass(&hq, half, half).await;
    world.until_asked("/devices/enroll", 6).await;
}

/// A new device whose answer never came may be one the server already has:
/// it is not asked for again by itself, as a known device is.
#[tokio::test]
async fn a_new_device_that_got_no_answer_is_not_asked_for_again_by_itself() {
    let world = World::new(true);
    lock(&world.state).enroll_refusals = vec![(200, "not an answer".to_owned())];
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    // Nobody refused it, so nobody is asked for a code.
    let unsure = |s: &HqStatusVm| {
        s.sign_in.state == HqSignInState::Enrolling
            && s.sign_in.sentence.as_deref().is_some_and(|sentence| {
                sentence.contains(". Whether ") && sentence.ends_with("restart keeper.")
            })
    };
    status_until(&hq, "unsure", unsure).await;
    let hour = Duration::from_secs(3600);
    pass(&hq, hour, hour).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    // The person, or a setting, asks.
    hq.reconcile().await.expect("reconciles");
    status_until(&hq, "enrolled", enrolled).await;
}

/// The person signs in and changes their mind while the server is slow: what
/// was shown of the attempt goes with it, signed out or with no account.
#[tokio::test]
async fn a_cancelled_attempt_leaves_nothing_on_screen() {
    let world = World::new(false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let state = |state| move |s: &HqStatusVm| s.sign_in.state == state;
    status_until(&hq, "signed out", state(HqSignInState::SignedOut)).await;
    for gone in [false, true] {
        let release = world.hold("before", "/auth/config");
        world.sign_in.set(|account| account.signed_in = true);
        hq.reconcile().await.expect("reconciles");
        status_until(&hq, "signing in", state(HqSignInState::Enrolling)).await;
        world.sign_in.set(|account| account.signed_in = false);
        world.sign_in.gone.store(gone, Ordering::SeqCst);
        hq.reconcile().await.expect("reconciles");
        let left = if gone {
            HqSignInState::Unavailable
        } else {
            HqSignInState::SignedOut
        };
        status_until(&hq, "it went", state(left)).await;
        drop(release);
    }
    assert!(world.asked("/devices/enroll").is_empty());
}

/// Somebody else signs in while the first one's enrolment is on its way: when
/// that one is refused, the new one is tried, with nobody asking again.
#[tokio::test]
async fn who_signed_in_meanwhile_is_tried_when_the_first_is_refused() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    lock(&world.state).enroll_refusals = vec![refusal(403, "hq.adopt.other_person")];
    let release = world.hold("before", "/devices/enroll");
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    world.sign_in.set(|account| account.sign_in = 2);
    hq.reconcile().await.expect("reconciles");
    drop(release);
    let status = status_until(&hq, "the second", enrolled).await;
    assert_eq!(status.device.expect("device").client_id, "ana.1");
    assert_eq!(world.asked("/devices/enroll").len(), 2);
}

/// A process that ends while an attempt still waits for its token: the token
/// may come, but nothing is sent with it, for nobody would keep the answer.
/// And the end waits for no lock of the service's, which a keychain's question
/// may hold.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ending_process_sends_no_enrolment() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let mint = world.sign_in.hold_next();
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/auth/config", 1).await;

    let (taken, is_taken) = mpsc::channel();
    let (free, freed) = mpsc::channel::<()>();
    let asked = {
        let hq = Arc::clone(&hq);
        std::thread::spawn(move || {
            let _inner = lock(&hq.inner);
            taken.send(()).expect("told");
            let _ = freed.recv();
        })
    };
    is_taken.recv().expect("taken");
    tokio::time::timeout(Duration::from_secs(2), hq.settle())
        .await
        .expect("the end waits for no lock");
    free.send(()).expect("free");
    asked.join().expect("ends");

    mint.notify_one();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.sign_in.minted.load(Ordering::SeqCst), 1, "it came");
    assert!(world.asked("/devices/enroll").is_empty());
}

/// Nobody was signed in when the renewal came due: it waits, and somebody
/// signing in ends the wait at once instead of after up to six hours.
#[tokio::test]
async fn somebody_signing_in_renews_a_waiting_sign_in_at_once() {
    let world = World::new(false);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "linked", |s| !s.databases.is_empty()).await;
    // Nothing changed: asked again, it goes on waiting.
    hq.reconcile().await.expect("reconciles");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.asked("/clients/self/attest").is_empty());

    world.sign_in.set(|account| account.signed_in = true);
    hq.reconcile().await.expect("reconciles");
    world.until_asked("/clients/self/attest", 1).await;
    assert!(world.asked("/devices/enroll").is_empty(), "never lapsed");
}

// ---- R1096-04: a refused sign-in proof is retried; a gone device is not ---

/// `wall` passes on the wall clock and `awake` on tokio's — less when the
/// computer slept — then the test goes on in real time.
async fn pass(hq: &Hq, wall: Duration, awake: Duration) {
    hq.advance_wall(wall);
    tokio::time::pause();
    tokio::time::advance(awake).await;
    tokio::time::resume();
}

/// Let the ten-minute retry pass, awake.
async fn past_the_retry(hq: &Hq) {
    let ten = Duration::from_secs(601);
    pass(hq, ten, ten).await;
}

/// Start `world`'s service with the first attestation's answer held until
/// the start-up discovery has been applied, so the rediscovery a refusal
/// asks for is never folded into the start-up one (R1096-10).
async fn start_after_discovery(world: &World) -> Arc<Hq> {
    let release = world.hold("before", "/clients/self/attest");
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "the start-up discovery applied", |s| {
        !s.databases.is_empty()
    })
    .await;
    drop(release);
    hq
}

#[tokio::test]
async fn an_attestation_refused_for_its_sign_in_token_is_tried_again() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    lock(&world.state).attest_refusals = vec![refusal(401, "hq.signin.stale")];
    let hq = start_after_discovery(&world).await;
    world.until_asked("/clients/self/attest", 1).await;
    // The device itself is asked about again, and is still known.
    world.until_asked("/databases", 2).await;
    past_the_retry(&hq).await;
    world.until_asked("/clients/self/attest", 2).await;
    for _ in 0..100 {
        if world
            .kept()
            .and_then(|kept| kept.bound)
            .is_some_and(|bound| {
                bound.window_ms == 604_800_000 && bound.attested_at_ms > due().attested_at_ms
            })
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let bound = world.kept().and_then(|kept| kept.bound).expect("bound");
    assert!(
        bound.attested_at_ms > due().attested_at_ms,
        "the second one was kept"
    );
    assert_eq!(hq.status().borrow().phase, HqPhase::Paired);
}

/// Another server at this address said it of the device while its own still knows it: discovery
/// is asked at once, and the credential is attested later all the same, or it would lapse.
#[tokio::test]
async fn an_attestation_answered_device_unknown_is_made_later() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    lock(&world.state).attest_refusals = vec![refusal(401, "hq.device_unknown")];
    let hq = start_after_discovery(&world).await;
    world.until_asked("/clients/self/attest", 1).await;
    world.until_asked("/databases", 2).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.asked("/clients/self/attest").len(), 1, "not at once");
    past_the_retry(&hq).await;
    world.until_asked("/clients/self/attest", 2).await;
    assert_eq!(hq.status().borrow().phase, HqPhase::Paired);
}

/// Waits as long as the growing pauses between two questions take on a busy machine.
async fn until_true(what: &str, mut ok: impl FnMut() -> bool) {
    let begun = Instant::now();
    while !ok() {
        assert!(begun.elapsed() < Duration::from_secs(60), "never: {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The server knew the device neither at its attestation nor at discovery, and would not have it
/// sign in again. It is asked no attestation meanwhile, and one as soon as it knows the device.
#[tokio::test]
async fn a_device_known_again_is_attested_again() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    {
        let mut server = lock(&world.state);
        server.attest_refusals = vec![refusal(401, "hq.device_unknown")];
        server.enroll_refusals = vec![refusal(403, "hq.adopt.other_person"); 9];
    }
    let release = world.hold("before", "/clients/self/attest");
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "the start-up discovery applied", |s| {
        !s.databases.is_empty()
    })
    .await;
    lock(&world.state).devices[0].lapsed = true;
    drop(release);
    until_true("stopped", || hq.removed()).await;
    until_true("not signed in either", || hq.removed_for_good()).await;
    assert_eq!(world.asked("/clients/self/attest").len(), 1);

    lock(&world.state).devices[0].lapsed = false;
    until_true("known again", || !hq.removed()).await;
    until_true("attested", || {
        world.asked("/clients/self/attest").len() == 2
    })
    .await;
    until_true("kept", || {
        let bound = world.kept().and_then(|kept| kept.bound);
        bound.is_some_and(|bound| bound.attested_at_ms > due().attested_at_ms)
    })
    .await;
    let status = hq.status().borrow().clone();
    assert_eq!(status.sign_in.state, HqSignInState::Enrolled, "{status:#?}");
}

/// The sign-in lapsed while another server stood at the address, which trusts another account.
/// That is no last word on the device: back at its own server it signs in again by itself.
#[tokio::test]
async fn a_lapsed_device_signs_in_again_after_another_server_answered() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), true);
    let own = std::mem::replace(
        &mut lock(&world.state).issuer,
        "https://id.other.example".to_owned(),
    );
    let hq = world.hq();
    hq.start().await.expect("starts");
    until_true("another server's sign-in is refused", || {
        hq.status().borrow().sign_in.state == HqSignInState::Refused
    })
    .await;
    assert!(hq.removed() && !hq.removed_for_good());
    assert!(world.asked("/devices/enroll").is_empty());

    lock(&world.state).issuer = own;
    until_true("signed in again", || !hq.removed()).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    let kept = world.kept().expect("a credential");
    assert_eq!(kept.client_id, "ana.1", "the same device");
    assert_ne!(kept.token, "device-token-a");
}

/// Somebody removed the device on the server. Signed in to the account or not, it does not come
/// back by itself: the server refuses it once for good, and after that it only asks whether it
/// is known.
#[tokio::test]
async fn a_device_the_server_removed_does_not_sign_itself_back_in() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    lock(&world.state).devices.clear();
    let hq = world.hq();
    hq.start().await.expect("starts");
    until_true("refused for good", || hq.removed_for_good()).await;
    let asked = world.asked("/databases").len();
    until_true("it goes on asking", || {
        world.asked("/databases").len() >= asked + 2
    })
    .await;
    assert!(hq.removed() && hq.removed_for_good());
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    // One may have left with the first question, before its answer.
    assert!(world.asked("/clients/self/attest").len() <= 1);
    let kept = world.kept().expect("its old credential");
    assert_eq!(kept.token, "device-token-a", "no new one");
}

// ---- R1096-05: an account state that keeps moving is no hot loop ----------

#[tokio::test]
async fn an_account_state_that_moves_with_every_mint_is_tried_a_bounded_number_of_times() {
    let world = World::new(true);
    world.sign_in.moves_on_mint.store(true, Ordering::SeqCst);
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let status = status_until(&hq, "it stops trying", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(
        status
            .sign_in
            .sentence
            .as_deref()
            .is_some_and(|s| s.contains("kept changing")),
        "{status:#?}"
    );
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        3,
        "three attempts, then a wait"
    );
    assert_eq!(world.asked("/auth/config").len(), 3);
    assert!(world.asked("/devices/enroll").is_empty());
}

// ---- R1096-07: a late answer never undoes what came after it --------------

#[tokio::test]
async fn an_adoption_answered_after_forget_is_discarded_and_its_device_revoked() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    // Forget: the pairing goes, and the device signs in afresh.
    hq.forget().await.expect("forgets");
    let status = status_until(&hq, "a new device", enrolled).await;
    let fresh = status.device.expect("device").client_id;
    assert_eq!(fresh, "ana.new2");
    // The adoption's answer arrives late.
    drop(release);
    let mut revoked = Vec::new();
    for _ in 0..100 {
        revoked = lock(&world.state).revoked.clone();
        if !revoked.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        revoked,
        [("ana.1".to_owned(), "device-token-1".to_owned())],
        "the orphan revoked with its own token"
    );
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.new2", "what came after stays");
    assert_eq!(kept.token, "device-token-2");
    assert_eq!(
        hq.status()
            .borrow()
            .device
            .as_ref()
            .expect("device")
            .client_id,
        "ana.new2"
    );
}

#[tokio::test]
async fn an_enrolment_answered_after_a_newer_one_kept_its_own_is_discarded() {
    let world = World::new(true);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/devices/enroll", 1).await;
    // The same server set again: a newer attempt enrols and keeps its own.
    hq.set_server("").await.expect("clears");
    hq.set_server(&world.fake.base).await.expect("sets again");
    status_until(&hq, "the newer device", enrolled).await;
    drop(release);
    let mut revoked = Vec::new();
    for _ in 0..100 {
        revoked = lock(&world.state).revoked.clone();
        if !revoked.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        revoked,
        [("ana.new1".to_owned(), "device-token-1".to_owned())]
    );
    assert_eq!(world.kept().expect("kept").client_id, "ana.new2");
}

// ---- R1096-08: only the device's own refusal stops attesting --------------

fn sentence(hq: &Hq) -> String {
    hq.status()
        .borrow()
        .sign_in
        .sentence
        .clone()
        .unwrap_or_default()
}

#[tokio::test]
async fn a_403_that_is_not_about_the_device_is_retried_on_a_growing_wait_and_said() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    lock(&world.state).attest_refusals = vec![
        // A reverse proxy's page, not keeper-hq's answer.
        (403, "<html>Forbidden</html>".to_owned()),
        // A role an administrator can restore.
        refusal(403, "hq.signin.role"),
    ];
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "the proxy's refusal said", |s| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|s| s.contains("(http-403)"))
    })
    .await;
    assert_eq!(hq.status().borrow().sign_in.state, HqSignInState::Enrolled);
    // Ten minutes on: asked again.
    past_the_retry(&hq).await;
    status_until(&hq, "the role refusal said", |s| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|s| s.contains("hq.signin.role"))
    })
    .await;
    assert_eq!(world.asked("/clients/self/attest").len(), 2);
    // Twenty minutes now: ten more is not enough.
    past_the_retry(&hq).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        world.asked("/clients/self/attest").len(),
        2,
        "the wait grew"
    );
    past_the_retry(&hq).await;
    status_until(&hq, "renewed", |s| {
        !s.sign_in
            .sentence
            .as_deref()
            .unwrap_or("")
            .contains("refused")
    })
    .await;
    assert_eq!(world.asked("/clients/self/attest").len(), 3);
    assert_eq!(
        sentence(&hq),
        format!(
            "Signed in: {} knows this device by your account.",
            world.server().host()
        )
    );
}

#[tokio::test]
async fn a_403_naming_another_persons_device_stops_attesting_and_is_said() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    lock(&world.state).attest_refusals = vec![refusal(403, "hq.attest.other_person")];
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "said", |s| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|s| s.contains("signed in by someone else"))
    })
    .await;
    past_the_retry(&hq).await;
    past_the_retry(&hq).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.asked("/clients/self/attest").len(), 1);
}

// ---- R1096-09: the backoff is a schedule on the wall clock ----------------

/// Wait for the `n`th attestation, refused with `code`, to be said.
async fn refused_attestation(world: &World, hq: &Hq, n: usize, code: &str) {
    world.until_asked("/clients/self/attest", n).await;
    status_until(hq, code, |s| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|s| s.contains(code))
    })
    .await;
}

#[tokio::test]
async fn a_long_retry_is_not_slept_through_while_the_computer_sleeps() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    // Consecutive codes differ, so each refusal is seen on its own.
    lock(&world.state).attest_refusals = [
        "hq.signin.role",
        "hq.signin.client",
        "hq.not_a_person",
        "hq.signin.role",
    ]
    .into_iter()
    .map(|code| refusal(403, code))
    .collect();
    let hq = world.hq();
    hq.start().await.expect("starts");
    refused_attestation(&world, &hq, 1, "hq.signin.role").await;
    let minutes = |m: u64| Duration::from_secs(m * 60 + 1);
    pass(&hq, minutes(10), minutes(10)).await;
    refused_attestation(&world, &hq, 2, "hq.signin.client").await;
    pass(&hq, minutes(20), minutes(20)).await;
    refused_attestation(&world, &hq, 3, "hq.not_a_person").await;
    pass(&hq, minutes(40), minutes(40)).await;
    refused_attestation(&world, &hq, 4, "hq.signin.role").await;
    // The next wait is 80 minutes. The computer sleeps through them, awake
    // for only one hour of it: the attestation still goes at the next wake.
    pass(&hq, minutes(80), minutes(60)).await;
    world.until_asked("/clients/self/attest", 5).await;
}

#[tokio::test]
async fn a_success_starts_the_retry_schedule_over() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(due()), false);
    {
        let mut server = lock(&world.state);
        // Refused, renewed, refused again.
        server.attest_refusals = vec![
            refusal(403, "hq.signin.role"),
            (200, String::new()),
            refusal(403, "hq.signin.client"),
        ];
        // A window of 0.7 s: the renewal falls due again at once.
        server.attest_window_ms = Some(700);
    }
    let hq = world.hq();
    hq.start().await.expect("starts");
    refused_attestation(&world, &hq, 1, "hq.signin.role").await;
    past_the_retry(&hq).await;
    world.until_asked("/clients/self/attest", 2).await;
    refused_attestation(&world, &hq, 3, "hq.signin.client").await;
    // Ten minutes again, not the twenty that came after the first refusal.
    past_the_retry(&hq).await;
    world.until_asked("/clients/self/attest", 4).await;
}

/// A credential attested a day ago: nothing is due.
fn fresh() -> Bound {
    Bound {
        attested_at_ms: sessions::now_ms() - DAY_MS,
        window_ms: 7 * DAY_MS,
    }
}

/// Two attestations of one credential at once, as when a person turns something on while
/// the first is under way: the one whose answer comes second finds the other kept, and
/// the schedule goes on from it instead of ending.
#[tokio::test]
async fn two_attestations_at_once_leave_the_schedule_running() {
    let world = World::new(true);
    world.sign_in.set(|account| account.subject = Some("ana's"));
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let release = world.hold("before", "/clients/self/attest");
    let hq = world.hq();
    hq.start().await.expect("starts");
    world.until_asked("/clients/self/attest", 1).await;
    let verified = hq.verify_pairing_subject().await;
    assert_eq!(
        verified.as_deref(),
        Some("ana's"),
        "the second is kept first"
    );
    drop(release);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(world.asked("/clients/self/attest").len(), 2);

    let week = Duration::from_secs(7 * 24 * 60 * 60);
    pass(&hq, week, Duration::from_secs(60 * 60 + 1)).await;
    world.until_asked("/clients/self/attest", 3).await;
    hq.shutdown().await;
}

/// R-HQ-94: `/clients/self/attest` takes no host, so a device renamed after
/// it signed in is signed in again — adopted under its own client id, with
/// its token in the body — and the server is sent the new name. A rename to
/// the name it already has, or a restart after, sends nothing.
#[tokio::test]
async fn a_renamed_device_is_signed_in_again_under_its_new_name_keeping_its_client_id() {
    let world = World::new(true);
    *lock(&world.host) = "iPhone".to_owned();
    *lock(&world.system) = "iPhone".to_owned();
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "enrolled", enrolled).await;
    hq.device_renamed().await.expect("same name");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(world.asked("/devices/enroll").is_empty(), "nothing changed");

    *lock(&world.host) = "kalypso".to_owned();
    hq.device_renamed().await.expect("renamed");
    world.until_asked("/devices/enroll", 1).await;
    status_until(&hq, "enrolled under the new name", enrolled).await;

    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol[0].json()["host"], "kalypso");
    assert_eq!(enrol[0].json()["deviceToken"], "device-token-a");
    assert_eq!(bearer(&enrol[0]), "signin-token-1");
    assert!(world.asked("/clients/self/attest").is_empty());
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1", "the same device on the server");
    assert_eq!(kept.token, "device-token-1", "the token is rotated");
    assert_eq!(kept.host.as_deref(), Some("kalypso"));

    hq.reconcile().await.expect("reconciles");
    hq.shutdown().await;
    let again = world.hq();
    again.start().await.expect("starts again");
    status_until(&again, "enrolled", enrolled).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1, "sent once");
}

/// Signed out, a renamed device says so — "Sign in again to use the new
/// name on <server>" — sends nothing, and keeps the host the server has;
/// the sign-in that follows sends the new name.
#[tokio::test]
async fn signed_out_a_renamed_device_asks_for_a_sign_in_and_the_sign_in_sends_the_new_name() {
    let world = World::new(false);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "enrolled", enrolled).await;

    *lock(&world.host) = "studio".to_owned();
    hq.device_renamed().await.expect("renamed");
    let status = status_until(&hq, "asks for a sign-in", |s| {
        s.sign_in.state == HqSignInState::Renamed
    })
    .await;
    assert_eq!(
        status.sign_in.sentence.as_deref(),
        Some(
            format!(
                "Sign in again to use the new name on {}.",
                world.server().host()
            )
            .as_str()
        )
    );
    assert!(world.asked("/devices/enroll").is_empty());
    assert_eq!(world.sign_in.minted.load(Ordering::SeqCst), 0);
    assert_eq!(
        world.kept().expect("kept").host.as_deref(),
        Some("hesperia"),
        "the host the server has: the system's, every credential's before #607"
    );

    world.sign_in.set(|account| account.signed_in = true);
    hq.reconcile().await.expect("reconciles");
    world.until_asked("/devices/enroll", 1).await;
    status_until(&hq, "enrolled under the new name", enrolled).await;
    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol[0].json()["host"], "studio");
    assert_eq!(
        enrol[0].json()["deviceToken"],
        "device-token-a",
        "the sign-in adopts this device, never a new one"
    );
    assert_eq!(world.kept().expect("kept").client_id, "ana.1");
    assert_eq!(world.kept().expect("kept").host.as_deref(), Some("studio"));
}

/// keeper-hq R69-02: a fresh sign-in or a new pairing is a new client id
/// with whatever host it names, so a rename never falls back to one. An
/// adoption the server refuses (401, 409) leaves the device's credential and
/// client id as they were, is not followed by an enrolment without the
/// device's token, and says so without pointing at a new pairing; signing in
/// again adopts the same device.
#[tokio::test]
async fn a_rename_never_mints_a_new_client_id() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "enrolled", enrolled).await;
    lock(&world.state).enroll_refusals = vec![
        refusal(401, "hq.device_unknown"),
        refusal(409, "hq.adopt.raced"),
    ];

    *lock(&world.host) = "studio".to_owned();
    hq.device_renamed().await.expect("renamed");
    let status = status_until(&hq, "refused", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    let host = world.server().host().to_owned();
    assert_eq!(
        status.sign_in.sentence.as_deref(),
        Some(
            format!(
                "{host} would not move this device to its new name, so it still knows it by its \
                 old one. Reset the name here to match it; keeper never makes this a new device \
                 for a name."
            )
            .as_str()
        )
    );
    // The same account again decides nothing new.
    hq.reconcile().await.expect("reconciles");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.asked("/devices/enroll").len(), 1);

    // A new sign-in tries again — an adoption, refused as raced, then kept.
    world.sign_in.set(|account| account.sign_in += 1);
    hq.reconcile().await.expect("reconciles");
    world.until_asked("/devices/enroll", 2).await;
    let raced = status_until(&hq, "raced", |s| {
        s.sign_in
            .sentence
            .as_deref()
            .is_some_and(|line| line.ends_with("keeper tries again."))
    })
    .await;
    assert!(
        raced
            .sign_in
            .sentence
            .as_deref()
            .is_some_and(|line| line.contains("hq.adopt.raced")),
        "{raced:?}"
    );
    world.sign_in.set(|account| account.sign_in += 1);
    hq.reconcile().await.expect("reconciles");
    world.until_asked("/devices/enroll", 3).await;
    status_until(&hq, "enrolled under the new name", enrolled).await;

    for (n, enrol) in world.asked("/devices/enroll").iter().enumerate() {
        assert_eq!(
            enrol.json()["deviceToken"],
            "device-token-a",
            "enrolment {n} adopts this device"
        );
        assert_eq!(enrol.json()["host"], "studio");
    }
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1");
    assert_eq!(kept.host.as_deref(), Some("studio"));
    let clients: Vec<String> = lock(&world.state)
        .devices
        .iter()
        .map(|device| device.client.clone())
        .collect();
    assert_eq!(clients, ["ana.1"], "no new client id was minted");
}

/// The server's record of `client`: its last host and its frozen T4 host.
fn server_hosts(world: &World, client: &str) -> (String, String) {
    let state = lock(&world.state);
    let device = state
        .devices
        .iter()
        .find(|device| device.client == client)
        .expect("the server knows the device");
    (device.host.clone(), device.t4_host.clone())
}

/// Probe B (Rev607r2, R607-03; R-HQ-94 amendment 2 (4)): Forget, then a
/// name set here, then a sign-in. The new credential is created under the
/// system's name — the one keeper-hq freezes as `t4_host` — never the name
/// typed in Settings, which follows by an adoption under the same client id.
#[tokio::test]
async fn a_new_credential_is_created_under_the_systems_name_and_then_takes_the_one_set_here() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "enrolled", enrolled).await;
    world.sign_in.set(|account| account.signed_in = false);
    hq.forget().await.expect("forgets");
    assert_eq!(
        hq.device_directory(),
        Ok(keeper_core::device_name::Directory::default()),
        "no credential: nothing on the server to protect"
    );

    *lock(&world.host) = "studio".to_owned();
    hq.device_renamed().await.expect("renamed");
    keeper_core::registry::set_agents_server_url(
        &world.platform.data_dir().expect("dir"),
        Some(&world.server()),
    )
    .expect("stores");
    world.sign_in.set(|account| account.signed_in = true);
    hq.reconcile().await.expect("reconciles");
    world.until_asked("/devices/enroll", 2).await;
    status_until(&hq, "enrolled under the name set here", enrolled).await;

    let enrol = world.asked("/devices/enroll");
    assert_eq!(
        enrol[0].json()["host"],
        "hesperia",
        "created under the system's name"
    );
    assert!(enrol[0].json().get("deviceToken").is_none(), "a new device");
    assert_eq!(enrol[1].json()["host"], "studio");
    assert_eq!(
        enrol[1].json()["deviceToken"],
        "device-token-1",
        "the name follows by adopting the new credential"
    );
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.new1");
    assert_eq!(kept.host.as_deref(), Some("studio"));
    assert_eq!(kept.enrolled_host.as_deref(), Some("hesperia"));
    assert_eq!(
        server_hosts(&world, "ana.new1"),
        ("studio".to_owned(), "hesperia".to_owned()),
        "T4 compares the system's name, which Settings cannot set"
    );
}

/// Probe C (R607-06): a credential with a known host, and a name saved
/// before keeper quit, is adopted at the next start under the same id.
#[tokio::test]
async fn a_rename_the_server_has_not_heard_is_sent_at_the_next_start() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    *lock(&world.host) = "studio".to_owned();
    let release = world.hold("before", "/devices/enroll");
    let hq = world.hq();
    hq.start().await.expect("starts");
    let host = world.server().host().to_owned();
    let waiting = status_until(&hq, "updating", |s| {
        s.sign_in.state == HqSignInState::Enrolling
    })
    .await;
    assert!(waiting.sign_in.name_pending);
    assert_eq!(
        waiting.sign_in.sentence.as_deref(),
        Some(format!("Updating the name on {host}…").as_str())
    );
    release.send(()).expect("released");
    status_until(&hq, "enrolled under the saved name", enrolled).await;
    let enrol = world.asked("/devices/enroll");
    assert_eq!(enrol.len(), 1);
    assert_eq!(enrol[0].json()["host"], "studio");
    assert_eq!(enrol[0].json()["deviceToken"], "device-token-a");
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1");
    assert_eq!(kept.host.as_deref(), Some("studio"));
    assert_eq!(kept.enrolled_host.as_deref(), Some("hesperia"));
    assert_eq!(
        server_hosts(&world, "ana.1"),
        ("studio".to_owned(), "hesperia".to_owned())
    );
}

/// R607-05: a host-less legacy record must not guess the old OS name,
/// mutate the credential, or authorize a rename after an OS-name change.
#[tokio::test]
async fn a_hostless_legacy_credential_refuses_an_uncertain_rename_and_stays_kept() {
    use keeper_core::device_name::{check, NameRefusal};
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let mut legacy = world.kept().expect("kept");
    legacy.host = None;
    legacy.enrolled_host = None;
    let stored = serde_json::to_string(&legacy).expect("json");
    world
        .platform
        .keychain_set(&keychain_key(&world.server()), &stored)
        .expect("legacy");
    *lock(&world.system) = "macbook".to_owned();
    *lock(&world.host) = "macbook".to_owned();
    let hq = world.hq();
    hq.start().await.expect("starts");
    status_until(&hq, "existing credential", enrolled).await;
    assert_eq!(
        check("studio", "macbook", "macbook", &hq.device_directory()),
        Err(NameRefusal::UnknownHost {
            current: "macbook".to_owned()
        })
    );
    assert_eq!(
        world
            .platform
            .keychain_get(&keychain_key(&world.server()))
            .expect("reads"),
        Some(stored)
    );
    assert_eq!(
        server_hosts(&world, "ana.1"),
        ("hesperia".to_owned(), "hesperia".to_owned())
    );
    assert!(
        world.asked("/devices/enroll").is_empty(),
        "no replacement credential"
    );
    hq.shutdown().await;
}

/// The pending bit belongs to credential/name truth, not a UI mount or a
/// sign-in state. Every pending refusal/availability state carries it.
#[tokio::test]
async fn pending_name_truth_survives_sign_out_refusal_unavailability_and_acknowledgement() {
    let world = World::new(false);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    *lock(&world.host) = "studio".to_owned();
    let hq = world.hq();
    hq.start().await.expect("starts");
    let pending = status_until(&hq, "pending sign-in", |s| {
        s.sign_in.state == HqSignInState::Renamed
    })
    .await;
    assert!(pending.sign_in.name_pending);
    {
        let mut inner = lock(&hq.inner);
        for outcome in [
            Some(signin::Outcome::Failed("offline".to_owned())),
            Some(signin::Outcome::Refused("refused".to_owned())),
            Some(signin::Outcome::NotOffered),
        ] {
            inner.sign_in.outcome = outcome;
            let vm = Hq::sign_in_vm(&inner);
            assert_eq!(vm.state, HqSignInState::Refused);
            assert!(vm.name_pending);
        }
        inner.pairing.as_mut().expect("pairing").bound = None;
        inner.sign_in.outcome = None;
        let vm = Hq::sign_in_vm(&inner);
        assert_eq!(vm.state, HqSignInState::Unavailable);
        assert!(vm.name_pending);
        inner.pairing.as_mut().expect("pairing").host = Some("studio".to_owned());
        assert!(!Hq::sign_in_vm(&inner).name_pending, "acknowledged");
        inner.pairing = None;
        assert!(!Hq::sign_in_vm(&inner).name_pending, "no credential");
    }
    hq.shutdown().await;
}

/// A recorded last host remains usable even when the OS changed; adoption
/// failure/restart keeps that host and retries the same credential.
#[tokio::test]
async fn a_known_host_backfill_and_failed_rename_survive_restart() {
    let world = World::new(true);
    world.holds("device-token-a", "ana.1", Some(fresh()), false);
    let mut old = world.kept().expect("kept");
    old.host = Some("studio".to_owned());
    old.enrolled_host = None;
    world
        .platform
        .keychain_set(
            &keychain_key(&world.server()),
            &serde_json::to_string(&old).expect("json"),
        )
        .expect("old credential");
    *lock(&world.host) = "den".to_owned();
    lock(&world.state).enroll_refusals = vec![refusal(502, "offline")];
    let hq = world.hq();
    hq.start().await.expect("starts");
    let failed = status_until(&hq, "failed adoption", |s| {
        s.sign_in.state == HqSignInState::Refused
    })
    .await;
    assert!(failed.sign_in.name_pending);
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1");
    assert_eq!(kept.enrolled_host.as_deref(), Some("studio"));
    hq.shutdown().await;
    let again = world.hq();
    again.start().await.expect("restarts");
    world.until_asked("/devices/enroll", 2).await;
    let acknowledged = status_until(&again, "adoption confirmed", enrolled).await;
    assert!(!acknowledged.sign_in.name_pending);
    let kept = world.kept().expect("kept");
    assert_eq!(kept.client_id, "ana.1");
    assert_eq!(kept.host.as_deref(), Some("den"));
    assert_eq!(kept.enrolled_host.as_deref(), Some("studio"));
    for request in world.asked("/devices/enroll") {
        assert_eq!(request.json()["host"], "den");
        assert_eq!(request.json()["deviceToken"], "device-token-a");
    }
    again.shutdown().await;
}

/// Round-25 Finding #2: sign-in enrollment (`signin::keep_enrolled`) must not
/// persist a listed domain into `authorization.open` when its database
/// directory (or files state) is a symbolic link, even with no prior stale
/// marker on disk.
#[cfg(unix)]
#[tokio::test]
async fn enrollment_excludes_symlinked_listed_domain_from_authorization() {
    use std::os::unix::fs::symlink;

    let world = World::new(true);
    let data_dir = world.platform.data_dir().expect("data dir");
    let server = world.server();
    let sdir = databases::server_dir(&data_dir, &server);
    std::fs::create_dir_all(&sdir).expect("mkdir server dir");
    let outside = tempfile::tempdir().expect("outside target");
    symlink(outside.path(), sdir.join("alpha")).expect("symlink alpha");

    let hq = world.hq();
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    let _ = status_until(&hq, "enrolled", enrolled).await;
    assert!(
        !databases::Authorization::load(&data_dir, &server)
            .open
            .contains(&"alpha".to_owned()),
        "enrollment must NOT persist symlinked alpha in authorization.open"
    );
    assert!(
        !hq.status()
            .borrow()
            .databases
            .iter()
            .any(|db| db.name == "alpha"),
        "enrollment must NOT open symlinked alpha into inner.dbs"
    );
    hq.shutdown().await;
}

/// Round 10 (P1 #3): scheduled renewal and in-flight attestation MUST respect
/// protected-store admission (`may_work_now`):
/// 1. When locked before a due renewal, `schedule_attest` returns
///    `Attest::Later` on its non-zero backoff schedule with zero `/auth/config`,
///    token mint, `/clients/self/attest`, or keychain writes.
/// 2. When the store locks mid-flight during `/clients/self/attest`,
///    `keep_attested` refuses persistence (`Attest::Later`) with zero keychain
///    writes.
#[tokio::test]
async fn locked_protected_store_blocks_scheduled_and_in_flight_attestation() {
    let day = 24 * 60 * 60 * 1000;
    let due = Bound {
        attested_at_ms: sessions::now_ms() - 13 * day / 2,
        window_ms: 7 * day,
    };

    // Part 1: Already locked when due -> 0 auth_config, 0 token mints, 0 attest
    // calls, 0 keychain writes.
    let world = World::new(true);
    world.holds("device-token-locked", "ana.1", Some(due), false);
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(false));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        world.asked("/auth/config").is_empty(),
        "locked scheduled renewal must not fetch /auth/config"
    );
    assert!(
        world.asked("/clients/self/attest").is_empty(),
        "locked scheduled renewal must not send /clients/self/attest"
    );
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "locked scheduled renewal must not mint OIDC tokens"
    );
    assert_eq!(
        world.kept().and_then(|k| k.bound).map(|b| b.attested_at_ms),
        Some(due.attested_at_ms),
        "locked scheduled renewal must not overwrite pairing in keychain"
    );
    hq.shutdown().await;

    // Part 2: Unlocks to start an attestation, then locks mid-flight while
    // `/clients/self/attest` is held on the server -> `keep_attested` MUST
    // refuse keychain persistence and return `Attest::Later`.
    let world = World::new(true);
    world.holds("device-token-midflight", "ana.1", Some(due), false);
    let (release_tx, release_rx) = mpsc::channel::<()>();
    lock(&world.state)
        .holds
        .insert("after /clients/self/attest".to_owned(), release_rx);
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while world.asked("/clients/self/attest").is_empty() {
        assert!(
            tokio::time::Instant::now() < deadline,
            "scheduled due attestation did not reach /clients/self/attest"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Lock BEFORE the server reply returns to `keep_attested`, then release!
    unlocked.store(false, Ordering::SeqCst);
    drop(release_tx);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.kept().and_then(|k| k.bound).map(|b| b.attested_at_ms),
        Some(due.attested_at_ms),
        "mid-flight lock before keep_attested MUST NOT persist updated pairing to keychain"
    );
    hq.shutdown().await;
}

/// Round 11 (Finding #2): locking the protected store while `/auth/config` is
/// in flight MUST prevent `fresh_token()` in BOTH enrollment and attestation,
/// and the enrollment completion path MUST NOT call `sign_in.account()` while
/// locked.
#[tokio::test]
async fn locked_mid_auth_config_blocks_fresh_token_and_completion_account_read() {
    // Part 1: Enrollment locks during `/auth/config`.
    let world = World::new(true);
    keeper_core::registry::set_agents_server_url(
        &world.platform.data_dir().expect("dir"),
        Some(&world.server()),
    )
    .expect("sets server");
    let release = world.hold("after", "/auth/config");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/auth/config", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    let reads_at_lock = world.sign_in.account_reads.load(Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "locking during /auth/config must prevent fresh_token() in enrollment"
    );
    assert!(
        world.asked("/devices/enroll").is_empty(),
        "locking during /auth/config must not send /devices/enroll"
    );
    assert_eq!(
        world.sign_in.account_reads.load(Ordering::SeqCst),
        reads_at_lock,
        "locked enrollment completion must not read sign_in.account()"
    );
    hq.shutdown().await;

    // Part 2: Attestation locks during `/auth/config`.
    let world = World::new(true);
    world.holds("device-token-authcfg", "ana.1", Some(due()), false);
    let release = world.hold("after", "/auth/config");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/auth/config", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    let reads_at_lock = world.sign_in.account_reads.load(Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.sign_in.minted.load(Ordering::SeqCst),
        0,
        "locking during /auth/config must prevent fresh_token() in attestation"
    );
    assert!(
        world.asked("/clients/self/attest").is_empty(),
        "locking during /auth/config must not send /clients/self/attest"
    );
    assert_eq!(
        world.sign_in.account_reads.load(Ordering::SeqCst),
        reads_at_lock,
        "locked attestation abort must not read sign_in.account()"
    );
    hq.shutdown().await;
}

/// Round 11 (Findings #3 & #5):
/// 1. Enrollment started while locked retries across multiple locked backoff
///    intervals without stalling permanently, and automatically enrolls once
///    unlocked without needing an external account event (Finding #5).
/// 2. Mid-flight lock during adoption (`/devices/enroll` rotates the server
///    credential) preserves the issued credential in memory without touching
///    the keychain while locked, survives locked retry ticks, and reconciles
///    the rotated credential on unlock with ZERO duplicate `/devices/enroll`
///    calls (Finding #3).
#[tokio::test]
async fn locked_enrollment_retries_across_ticks_and_preserves_mid_flight_credential() {
    // Part 1 (Finding #5): Locked retry survives multiple ticks and enrolls on unlock.
    let world = World::new(true);
    keeper_core::registry::set_agents_server_url(
        &world.platform.data_dir().expect("dir"),
        Some(&world.server()),
    )
    .expect("sets server");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(false));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(world.asked("/auth/config").is_empty());
    // Advance across TWO locked backoff intervals (30s, then 60s).
    pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        world.asked("/auth/config").is_empty() && world.asked("/devices/enroll").is_empty(),
        "locked retry ticks must perform zero network requests"
    );
    assert_eq!(world.sign_in.minted.load(Ordering::SeqCst), 0);

    // Unlock without sending any external `account_changed`: the next backoff
    // tick (120s) MUST wake enrollment automatically.
    unlocked.store(true, Ordering::SeqCst);
    pass(&hq, Duration::from_secs(121), Duration::from_secs(121)).await;
    world.until_asked("/devices/enroll", 1).await;
    for _ in 0..100 {
        if world.kept().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        world.kept().is_some(),
        "enrollment retry must resume automatically after unlock across multiple locked ticks"
    );
    hq.shutdown().await;

    // Part 2 (Finding #3): Mid-flight lock during adoption preserves rotated credential.
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    // Server already rotated PAIRED_TOKEN -> new token; now lock BEFORE the
    // response reaches `keep_enrolled`.
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.kept().map(|k| k.token),
        Some(PAIRED_TOKEN.to_owned()),
        "locked keep_enrolled must NOT overwrite keychain while locked"
    );
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    // Survive a locked retry tick without touching keychain or re-enrolling.
    pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        world.kept().map(|k| k.token),
        Some(PAIRED_TOKEN.to_owned()),
        "keychain must stay untouched across locked retry ticks"
    );
    assert_eq!(world.asked("/devices/enroll").len(), 1);

    // Unlock and let the next backoff tick (60s) flush `pending_enrolled`.
    unlocked.store(true, Ordering::SeqCst);
    pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
    for _ in 0..100 {
        if world
            .kept()
            .is_some_and(|k| k.token != PAIRED_TOKEN && k.bound.is_some())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let final_kept = world.kept().expect("reconciled credential");
    assert_ne!(
        final_kept.token, PAIRED_TOKEN,
        "deferred rotated adoption credential MUST be reconciled into keychain upon unlock"
    );
    assert!(
        final_kept.bound.is_some(),
        "reconciled adoption credential must be bound"
    );
    assert_eq!(
        world.asked("/devices/enroll").len(),
        1,
        "reconciliation must reuse the preserved credential without re-enrolling"
    );
    hq.shutdown().await;
}

/// Round 12 (#1, #2, #3, #4, #5, #6):
/// 1. Overlapping committed enrollments arriving while locked are queued in
///    FIFO order so unlocking persists one and revokes the other (zero lost
///    server devices).
/// 2. `settle()` reconciles deferred rotated credentials inline when unlocked,
///    and finishes cleanly without touching the keychain when still locked.
/// 3. Uncertain new-device enrollment (`Outcome::Unsure`) is never
///    automatically retried even when the store locks concurrently.
/// 4. Transient persistence failure during deferred reconciliation retains the
///    issued credential and retries reconciliation without re-enrolling.
/// 5. Locked enrollment completion performs memory-only status updates (zero
///    `domains.json` writes).
/// 6. `hq.attest.not_enrolled` locking before `forget_bound` returns
///    `Attest::Later`, not `Attest::Stop`, so unlocking retries and adopts.
#[tokio::test]
async fn round12_deferred_queue_settle_unsure_retry_publish_and_forget_bound() {
    // 1. Overlapping committed enrollments arriving while locked (#1).
    let world = World::new(true);
    let release1 = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/devices/enroll", 1).await;
    // Install a second hold before triggering a second committed enrollment.
    let release2 = world.hold("after", "/devices/enroll");
    hq.set_server("").await.expect("clears");
    hq.set_server(&world.fake.base).await.expect("sets again");
    world.until_asked("/devices/enroll", 2).await;
    // Lock BEFORE either response reaches `keep_enrolled`, then release BOTH.
    unlocked.store(false, Ordering::SeqCst);
    drop(release1);
    drop(release2);
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert!(
        world.kept().is_none(),
        "neither overlapping deferred credential may write keychain while locked"
    );
    assert!(
        lock(&world.state).revoked.is_empty(),
        "no revocation occurs while locked"
    );
    // Unlock and advance one backoff tick -> one kept, the other revoked!
    unlocked.store(true, Ordering::SeqCst);
    pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
    for _ in 0..100 {
        if world.kept().is_some() && !lock(&world.state).revoked.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let kept = world.kept().expect("one overlapping credential kept");
    let revoked = lock(&world.state).revoked.clone();
    assert_eq!(
        revoked.len(),
        1,
        "second overlapping deferred credential must be revoked rather than overwritten: {revoked:?}"
    );
    assert_ne!(
        kept.client_id, revoked[0].0,
        "kept and revoked devices must be distinct"
    );
    hq.shutdown().await;

    // 2a. `settle()` reconciles deferred rotated credential inline when unlocked (#2).
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(world.kept().map(|k| k.token), Some(PAIRED_TOKEN.to_owned()));
    // Unlock and immediately quit via `settle()` BEFORE any retry timer fires.
    unlocked.store(true, Ordering::SeqCst);
    hq.settle().await;
    let settled = world.kept().expect("kept after settle");
    assert_ne!(
        settled.token, PAIRED_TOKEN,
        "settle() must reconcile deferred rotated credential when unlocked"
    );
    assert!(settled.bound.is_some());
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    hq.shutdown().await;

    // 2b. `settle()` while still locked completes promptly with zero keychain writes (#2).
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    hq.settle().await;
    assert_eq!(
        world.kept().map(|k| k.token),
        Some(PAIRED_TOKEN.to_owned()),
        "locked settle() must not write the keychain"
    );
    hq.shutdown().await;

    // 3. Uncertain new-device enrollment (`Outcome::Unsure`) is never auto-retried
    //    even if the store locks while its response is lost (#3).
    let world = World::new(true);
    lock(&world.state).enroll_refusals = vec![(200, "not an answer".to_owned())];
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    hq.set_server(&world.fake.base).await.expect("sets");
    world.until_asked("/devices/enroll", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    // Locked completion updates in-memory sign_in view without writing domains.json (#5).
    assert!(
        sentence(&hq).contains(". Whether "),
        "locked Outcome::Unsure must be reflected in memory, got: {}",
        sentence(&hq)
    );
    let hour = Duration::from_secs(3600);
    pass(&hq, hour, hour).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    unlocked.store(true, Ordering::SeqCst);
    pass(&hq, hour, hour).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        world.asked("/devices/enroll").len(),
        1,
        "Outcome::Unsure must NEVER be automatically retried across lock/unlock"
    );
    hq.reconcile().await.expect("explicit reconcile");
    status_until(&hq, "enrolled after explicit reconcile", enrolled).await;
    hq.shutdown().await;

    // 4. Transient persistence failure during deferred reconciliation retains
    //    the credential and retries reconciliation without re-enrolling (#4),
    //    and locked completion performs zero `domains.json` writes (#5).
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    let domains_file =
        databases::domains_file(&world.platform.data_dir().expect("dir"), &world.server());
    let _ = std::fs::remove_file(&domains_file);
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !domains_file.exists(),
        "locked enrollment completion must not write domains.json via publish() (#5)"
    );
    // Unlock with simulated keychain write failure -> reconciliation fails
    // transiently, MUST retain the deferred credential without re-enrolling!
    world
        .platform
        .fail_keychain_set
        .store(true, Ordering::SeqCst);
    unlocked.store(true, Ordering::SeqCst);
    pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        world.kept().map(|k| k.token),
        Some(PAIRED_TOKEN.to_owned()),
        "failed keychain write must leave old token until retry succeeds"
    );
    assert_eq!(world.asked("/devices/enroll").len(), 1);
    // Clear the transient keychain failure -> next backoff tick persists the
    // retained credential with ZERO second `/devices/enroll`!
    world
        .platform
        .fail_keychain_set
        .store(false, Ordering::SeqCst);
    pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
    for _ in 0..100 {
        if world
            .kept()
            .is_some_and(|k| k.token != PAIRED_TOKEN && k.bound.is_some())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_ne!(
        world
            .kept()
            .expect("reconciled after transient error")
            .token,
        PAIRED_TOKEN,
        "retained deferred credential must persist once transient keychain error clears"
    );
    assert_eq!(
        world.asked("/devices/enroll").len(),
        1,
        "transient persistence retry must reconcile the retained credential without re-enrolling"
    );
    hq.shutdown().await;

    // 6. `hq.attest.not_enrolled` locking before `forget_bound` returns
    //    `Attest::Later` (not `Attest::Stop`) so unlock retries and adopts (#6).
    let world = World::new(true);
    world.holds("device-token-not-enrolled", "ana.1", Some(due()), false);
    // Server says this credential was never enrolled (`bound = false` -> 409 hq.attest.not_enrolled).
    lock(&world.state).devices[0].bound = false;
    let release = world.hold("after", "/clients/self/attest");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/clients/self/attest", 1).await;
    // Hold `lifecycle` while unlocked so `attest()` passes its outer check and
    // enters `forget_bound()` where it awaits `lifecycle`; THEN lock before
    // releasing `lifecycle` so `forget_bound()` hits its inner lock guard and
    // returns `ForgetBound::DeferredLocked` -> `Attest::Later` (#6)!
    let hold_lifecycle = hq.lifecycle.lock().await;
    drop(release);
    tokio::time::sleep(Duration::from_millis(80)).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(hold_lifecycle);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        world.kept().and_then(|k| k.bound).is_some(),
        "locked forget_bound must not modify keychain"
    );
    assert!(world.asked("/devices/enroll").is_empty());
    // Unlock and advance past attestation retry -> attestation MUST run again,
    // clear `bound`, and adopt the credential!
    unlocked.store(true, Ordering::SeqCst);
    past_the_retry(&hq).await;
    world.until_asked("/clients/self/attest", 2).await;
    world.until_asked("/devices/enroll", 1).await;
    for _ in 0..100 {
        if world
            .kept()
            .is_some_and(|k| k.token != "device-token-not-enrolled" && k.bound.is_some())
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let adopted = world.kept().expect("adopted after retry");
    assert_ne!(adopted.token, "device-token-not-enrolled");
    assert!(adopted.bound.is_some());
    hq.shutdown().await;
}

/// Round 13 & Round 14 (P1 #1, #2):
/// 1. Brief lock contention on `Hq::inner` during `settle()` MUST wait off the
///    Tokio worker and durably persist the rotated credential (Round 14, P1 #2).
/// 2. A slow blocking keychain call during `settle()` MUST NOT stall the Tokio
///    worker so caller shutdown timeouts fire promptly (Round 14, P1 #1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn round13_settle_with_queued_credential_does_not_block_on_inner() {
    // 1. Brief lock contention on `Hq::inner`: `settle()` waits inside
    //    `spawn_blocking` and DURABLY PERSISTS the rotated credential (P1 #2).
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(hq.has_pending_enrolled());

    unlocked.store(true, Ordering::SeqCst);
    let (taken, is_taken) = mpsc::channel();
    let holder = {
        let hq = Arc::clone(&hq);
        std::thread::spawn(move || {
            let _inner = lock(&hq.inner);
            taken.send(()).expect("told");
            std::thread::sleep(Duration::from_millis(150));
        })
    };
    is_taken.recv().expect("taken");
    tokio::time::timeout(Duration::from_secs(3), hq.settle())
        .await
        .expect("settle() must complete promptly once brief contention ends");
    holder.join().expect("ends");
    let persisted = world
        .kept()
        .expect("brief lock contention during settle() must NOT drop rotated credential");
    assert_ne!(
        persisted.token, PAIRED_TOKEN,
        "rotated credential must be persisted to keychain despite brief inner contention"
    );
    assert!(persisted.bound.is_some());
    assert!(!hq.has_pending_enrolled());
    hq.shutdown().await;
}

/// Round 14 (P1 #1): Even on a single-threaded Tokio runtime, a slow blocking
/// keychain call (simulating Linux Secret Service D-Bus stalling up to 60s)
/// runs inside `spawn_blocking`, so `tokio::time::timeout(250ms, hq.settle())`
/// fires promptly without waiting for the blocking call to return.
#[tokio::test]
async fn round14_settle_honors_timeout_when_keychain_blocks() {
    let world = World::new(true);
    world.holds(PAIRED_TOKEN, "ana.1", None, false);
    let release = world.hold("after", "/devices/enroll");
    let hq = world.hq();
    let unlocked = Arc::new(AtomicBool::new(true));
    hq.set_may_work_now({
        let unlocked = Arc::clone(&unlocked);
        Arc::new(move || unlocked.load(Ordering::SeqCst))
    });
    hq.start().await.expect("starts");
    world.until_asked("/devices/enroll", 1).await;
    unlocked.store(false, Ordering::SeqCst);
    drop(release);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(hq.has_pending_enrolled());

    // Simulate a blocking OS secret-service call (2s) and enforce a 250ms
    // shutdown timeout on this single-threaded Tokio runtime.
    *lock(&world.platform.keychain_get_delay) = Some(Duration::from_secs(2));
    unlocked.store(true, Ordering::SeqCst);
    let started = std::time::Instant::now();
    let res = tokio::time::timeout(Duration::from_millis(250), hq.settle()).await;
    let elapsed = started.elapsed();
    assert!(
        res.is_err(),
        "settle() must time out promptly when keychain blocks beyond caller timeout"
    );
    assert!(
        elapsed < Duration::from_secs(1),
        "single-threaded Tokio runtime must not be stalled by blocking keychain I/O (elapsed: {elapsed:?})"
    );
    // Clear the delay for subsequent reads so shutdown finishes cleanly once
    // the background blocking call finishes its sleep.
    *lock(&world.platform.keychain_get_delay) = None;
    hq.shutdown().await;
}

#[tokio::test]
async fn round13_settle_race_unsure_server_isolation_and_restart_failure() {
    // 2. `settle()` waits for / excludes a spawned `reconcile_pending_enrolled` (#2).
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hq.has_pending_enrolled());

        // Hold `lifecycle` so the spawned reconciler pops the queue and pauses
        // inside `keep_enrolled`; release `lifecycle` shortly after `settle()`
        // begins and prove the credential IS persisted before `settle()` returns.
        unlocked.store(true, Ordering::SeqCst);
        let hold_lifecycle = hq.lifecycle.lock().await;
        hq.consider_sign_in();
        tokio::time::sleep(Duration::from_millis(60)).await;
        tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(120)).await;
                drop(hold_lifecycle);
            },
            hq.settle(),
        );
        let kept = world
            .kept()
            .expect("settle() must wait until reconciler persists rotated credential");
        assert_ne!(kept.token, PAIRED_TOKEN);
        assert!(kept.bound.is_some());
        hq.shutdown().await;
    }

    // 3. Server A's deferred credential draining must NOT auto-enroll Server B's
    //    `Outcome::Unsure` (#3).
    {
        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            enroll_refusals: vec![(200, "not an answer".to_owned())],
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        let release_a = world_a.hold("after", "/devices/enroll");
        let hq = world_a.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        hq.set_server(&world_a.fake.base).await.expect("set A");
        world_a.until_asked("/devices/enroll", 1).await;
        // Switch to Server B while A's committed enrollment is held in flight.
        hq.set_server(&fake_b.base).await.expect("set B");
        status_until(&hq, "B unsure", |s| {
            s.sign_in
                .sentence
                .as_deref()
                .is_some_and(|m| m.contains(". Whether "))
        })
        .await;
        let b_asks = || {
            fake_b
                .requests()
                .into_iter()
                .filter(|r| r.path == "/devices/enroll")
                .count()
        };
        assert_eq!(b_asks(), 1);
        // Lock before releasing A so A queues in `pending_enrolled`.
        unlocked.store(false, Ordering::SeqCst);
        drop(release_a);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(world_a.kept().is_none());
        // Unlock and let A's deferred credential drain.
        unlocked.store(true, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        for _ in 0..100 {
            if world_a.kept().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(world_a.kept().is_some(), "Server A credential drained");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            b_asks(),
            1,
            "draining Server A's deferred credential MUST NOT auto-enroll Server B's Outcome::Unsure"
        );
        // Explicit `reconcile()` clears `Outcome::Unsure` and enrolls Server B.
        hq.reconcile().await.expect("explicit reconcile on B");
        status_until(&hq, "B enrolled after reconcile", enrolled).await;
        assert_eq!(b_asks(), 2);
        assert!(world_a
            .platform
            .keychain_get(&keychain_key(&server_b))
            .expect("keychain")
            .is_some());
        hq.shutdown().await;
    }

    // 4. Permanent corrupt `domains.json` on former Server A must NOT block
    //    Server B from enrolling or settling (#4).
    {
        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        // Corrupt Server A's `domains.json` so A's persistence fails permanently.
        let a_domains = databases::domains_file(
            &world_a.platform.data_dir().expect("dir"),
            &world_a.server(),
        );
        std::fs::create_dir_all(a_domains.parent().expect("parent")).expect("mkdir");
        std::fs::write(&a_domains, "{corrupt json").expect("corrupt A domains");

        let release_a = world_a.hold("after", "/devices/enroll");
        let (release_b, held_b) = mpsc::channel();
        lock(&state_b)
            .holds
            .insert("after /devices/enroll".to_owned(), held_b);
        let hq = world_a.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        hq.set_server(&world_a.fake.base).await.expect("set A");
        world_a.until_asked("/devices/enroll", 1).await;
        hq.set_server(&fake_b.base).await.expect("set B");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !fake_b
            .requests()
            .iter()
            .any(|r| r.path == "/devices/enroll")
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Lock, release A first (head of queue) then B (behind A).
        unlocked.store(false, Ordering::SeqCst);
        drop(release_a);
        tokio::time::sleep(Duration::from_millis(120)).await;
        drop(release_b);
        tokio::time::sleep(Duration::from_millis(200)).await;
        // Unlock and settle: A's permanent corrupt-domains error must NOT block B!
        unlocked.store(true, Ordering::SeqCst);
        hq.settle().await;
        assert!(
            world_a.kept().is_none(),
            "corrupt Server A fails closed without persisting"
        );
        assert!(
            world_a
                .platform
                .keychain_get(&keychain_key(&server_b))
                .expect("keychain")
                .is_some(),
            "broken Server A MUST NOT block Server B from persisting during settlement"
        );
        hq.shutdown().await;
    }

    // 5. Post-persist `restart()` failure mirrors the bound credential into
    //    `inner.pairing` and never triggers duplicate enrollment (#5).
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hq.has_pending_enrolled());

        // Inject a keychain read failure immediately AFTER `keychain_set`
        // succeeds so `commit_pairing_and_auth` succeeds and `restart()` fails!
        world
            .platform
            .fail_keychain_get_after_set
            .store(true, Ordering::SeqCst);
        unlocked.store(true, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        // Wait until the post-set hook flipped `fail_keychain_get` to `true`,
        // proving persistence succeeded and `restart()` ran and failed.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !world.platform.fail_keychain_get.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected keep_enrolled persistence + restart failure"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        world
            .platform
            .fail_keychain_get
            .store(false, Ordering::SeqCst);
        let persisted = world.kept().expect("persisted rotated token");
        assert_ne!(persisted.token, PAIRED_TOKEN);
        assert!(persisted.bound.is_some());
        assert_eq!(
            world.asked("/devices/enroll").len(),
            1,
            "before reconcile: failed restart must not trigger duplicate enrollment (reqs: {:?})",
            world
                .fake
                .requests()
                .iter()
                .map(|r| &r.path)
                .collect::<Vec<_>>()
        );
        // Even an explicit `reconcile()` MUST restore live replication,
        // discovery, and attestation (Round 14, P1 #6) with ZERO duplicate
        // `/devices/enroll`!
        assert!(
            hq.status().borrow().databases.is_empty(),
            "old replicas were retired before failed restart"
        );
        hq.reconcile().await.expect("reconcile");
        let restored = status_until(&hq, "live replication restored via reconcile", |s| {
            s.phase == HqPhase::Paired && !s.databases.is_empty() && enrolled(s)
        })
        .await;
        assert!(
            restored.databases.iter().any(|db| db.name == "alpha"),
            "alpha replica must reopen and link after reconcile(): {:?}",
            restored.databases
        );
        assert_eq!(
            world.asked("/devices/enroll").len(),
            1,
            "post-persist restart failure must not leave stale pairing or trigger duplicate enrollment (reqs: {:?})",
            world.fake.requests().iter().map(|r| &r.path).collect::<Vec<_>>()
        );
        hq.shutdown().await;
    }
}

/// Round 14 (P1 #3, #4, #5, #6):
/// 3. Switching to Server B (and succeeding on B, wiping `SignInMemo`) MUST NOT
///    strand Server A's `awaiting_retry` deferred credential: the independent
///    `Hq::pending_retry` timer still reconciles and persists Server A.
/// 4. A transient filesystem error (`PermissionDenied`, NOT `InvalidData`) on
///    Server A's `domains.json` retains Server A's credential for retry without
///    blocking Server B, and persists Server A once readability returns.
/// 5. Failed `authorization.save` + failed keychain rollback leaves the newly
///    persisted token in the keychain; retry recognizes its own token, finishes
///    `authorization.save`, and NEVER revokes it as an orphan.
/// 6. Post-persistence `restart()` failure ALSO recovers live replication
///    automatically via the independent retry timer without requiring a manual
///    `reconcile()`.
#[tokio::test]
async fn round14_independent_retry_transient_io_failed_rollback_and_auto_restart_recovery() {
    // P1 #3: Switching to Server B and enrolling on B MUST NOT strand Server A's
    // `awaiting_retry` deferred credential.
    {
        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        let release_a = world_a.hold("after", "/devices/enroll");
        let hq = world_a.hq();
        hq.start().await.expect("starts");
        hq.set_server(&world_a.fake.base).await.expect("set A");
        world_a.until_asked("/devices/enroll", 1).await;

        // Fail A's keychain write transiently so A queues as `awaiting_retry`.
        world_a
            .platform
            .fail_keychain_set
            .store(true, Ordering::SeqCst);
        drop(release_a);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !hq.has_pending_enrolled() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected Server A credential to enter pending_enrolled"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(world_a.kept().is_none());

        // Clear the transient failure, switch to Server B, and let B enroll and
        // succeed (which resets `SignInMemo` twice and leaves zero `SignInMemo`
        // retry timers running).
        world_a
            .platform
            .fail_keychain_set
            .store(false, Ordering::SeqCst);
        hq.set_server(&fake_b.base).await.expect("set B");
        status_until(&hq, "B enrolled", enrolled).await;
        assert!(
            world_a
                .platform
                .keychain_get(&keychain_key(&server_b))
                .expect("keychain")
                .is_some(),
            "Server B must be enrolled and persisted"
        );
        // Server A is still awaiting its independent backoff tick.
        assert!(world_a.kept().is_none());
        assert!(hq.has_pending_enrolled());

        // Advance past the independent `pending_retry` interval (30s): Server A
        // MUST still wake up and persist without touching Server B!
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        for _ in 0..100 {
            if world_a.kept().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            world_a.kept().is_some(),
            "Server A's awaiting_retry credential MUST NOT be stranded after switching to and enrolling Server B"
        );
        assert_eq!(world_a.asked("/devices/enroll").len(), 1);
        assert!(!hq.has_pending_enrolled());
        hq.shutdown().await;
    }

    // P1 #4: Transient `PermissionDenied` on Server A's `domains.json` retains
    // Server A's credential for retry without blocking Server B, then persists
    // Server A once permissions are restored.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        let a_data_dir = world_a.platform.data_dir().expect("dir");
        let a_server = world_a.server();
        let a_domains = databases::domains_file(&a_data_dir, &a_server);
        databases::save_kept_domains(&a_data_dir, &a_server, &databases::KeptDomains::default())
            .expect("write valid empty domains");
        std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        // Only assert PermissionDenied behavior when running non-root (root
        // bypasses 000 file mode bits).
        let denied = std::fs::read(&a_domains)
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
        if denied {
            let release_a = world_a.hold("after", "/devices/enroll");
            let (release_b, held_b) = mpsc::channel();
            lock(&state_b)
                .holds
                .insert("after /devices/enroll".to_owned(), held_b);
            let hq = world_a.hq();
            let unlocked = Arc::new(AtomicBool::new(true));
            hq.set_may_work_now({
                let unlocked = Arc::clone(&unlocked);
                Arc::new(move || unlocked.load(Ordering::SeqCst))
            });
            hq.start().await.expect("starts");
            hq.set_server(&world_a.fake.base).await.expect("set A");
            world_a.until_asked("/devices/enroll", 1).await;
            hq.set_server(&fake_b.base).await.expect("set B");
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !fake_b
                .requests()
                .iter()
                .any(|r| r.path == "/devices/enroll")
            {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            unlocked.store(false, Ordering::SeqCst);
            drop(release_a);
            tokio::time::sleep(Duration::from_millis(120)).await;
            drop(release_b);
            tokio::time::sleep(Duration::from_millis(200)).await;

            // Unlock and trigger the first tick: A fails with transient
            // PermissionDenied (RETAINED!), while B succeeds immediately.
            unlocked.store(true, Ordering::SeqCst);
            pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
            for _ in 0..100 {
                if !hq.is_flushing_pending_enrolled()
                    && world_a
                        .platform
                        .keychain_get(&keychain_key(&server_b))
                        .expect("keychain")
                        .is_some()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                world_a
                    .platform
                    .keychain_get(&keychain_key(&server_b))
                    .expect("keychain")
                    .is_some(),
                "transient I/O error on A must not block B"
            );
            assert!(
                world_a.kept().is_none(),
                "A cannot persist while unreadable"
            );
            assert!(
                hq.has_pending_enrolled(),
                "transient PermissionDenied MUST retain Server A's issued credential instead of discarding it"
            );

            // Restore permissions and advance next backoff tick (60s): A MUST
            // persist without re-enrolling!
            std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");
            pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
            for _ in 0..100 {
                if world_a.kept().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                world_a.kept().is_some(),
                "Server A's retained credential must persist once transient PermissionDenied clears"
            );
            assert_eq!(world_a.asked("/devices/enroll").len(), 1);
            hq.shutdown().await;
        } else {
            let _ = std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o600));
        }
    }

    // P1 #5: Failed `authorization.save` + failed keychain rollback leaves the
    // newly persisted token in the keychain; retry MUST recognize its own
    // token, finish `authorization.save`, and NEVER revoke it as an orphan.
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let data_dir = world.platform.data_dir().expect("dir");
        let server = world.server();
        // Start from a distinct pre-commit `authorization.json` (`removed: true`,
        // `open: []`) so start-up does not run discovery before adoption and
        // rollback cleanly restores a state measurably different from the
        // adopted discovery list (`["alpha"]`).
        databases::Authorization {
            removed: true,
            ..Default::default()
        }
        .save(&data_dir, &server)
        .expect("save pre-commit auth");
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;

        // Inject BOTH post-write `authorization.save` failure AND post-write
        // `keychain_set` failure so `keychain_set(new_token)` succeeds,
        // `authorization.save` fails, and rollback `keychain_set(old_token)`
        // ALSO fails!
        hq.fail_auth_save_after_write.store(true, Ordering::SeqCst);
        world
            .platform
            .fail_keychain_set_after_write
            .store(true, Ordering::SeqCst);
        drop(release);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !hq.has_pending_enrolled() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected failed commit to queue credential for retry"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        // Keychain now holds the NEW token (rollback failed), while
        // `authorization.json` was restored without `alpha`.
        let stuck = world
            .kept()
            .expect("new token remained in keychain after failed rollback");
        assert_ne!(stuck.token, PAIRED_TOKEN);
        assert!(
            !databases::Authorization::load(&data_dir, &server)
                .open
                .contains(&"alpha".to_owned()),
            "authorization.json must still reflect pre-commit state before retry"
        );

        // Clear both faults and advance `pending_retry`: retry MUST recognize
        // its own token, finish `authorization.save`, and issue ZERO revokes!
        hq.fail_auth_save_after_write.store(false, Ordering::SeqCst);
        world
            .platform
            .fail_keychain_set
            .store(false, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        let recovered = status_until(&hq, "recovered after failed rollback", |s| {
            s.phase == HqPhase::Paired && !s.databases.is_empty() && enrolled(s)
        })
        .await;
        assert!(recovered.databases.iter().any(|db| db.name == "alpha"));
        assert!(
            lock(&world.state).revoked.is_empty(),
            "retry after failed rollback MUST NOT revoke its own newly persisted token: {:?}",
            lock(&world.state).revoked
        );
        assert_eq!(
            world.kept().expect("kept").token,
            stuck.token,
            "the same newly persisted token must remain active"
        );
        assert!(
            databases::Authorization::load(&data_dir, &server)
                .open
                .contains(&"alpha".to_owned()),
            "retry must complete authorization.save"
        );
        assert_eq!(world.asked("/devices/enroll").len(), 1);
        hq.shutdown().await;
    }

    // P1 #6 (automatic timer path): Post-persistence `restart()` failure
    // automatically restores live replication on the independent retry timer
    // without requiring a manual `reconcile()`.
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;

        world
            .platform
            .fail_keychain_get_after_set
            .store(true, Ordering::SeqCst);
        drop(release);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !world.platform.fail_keychain_get.load(Ordering::SeqCst) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "expected persistence followed by restart() failure"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(
            hq.status().borrow().databases.is_empty(),
            "replicas were retired when restart() failed"
        );

        // Clear the transient keychain read error and advance wall clock (NO
        // manual `reconcile()`): `pending_retry` MUST restart and restore live
        // replication with zero duplicate `/devices/enroll`!
        world
            .platform
            .fail_keychain_get
            .store(false, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        let restored = status_until(&hq, "live replication restored via pending_retry", |s| {
            s.phase == HqPhase::Paired && !s.databases.is_empty() && enrolled(s)
        })
        .await;
        assert!(restored.databases.iter().any(|db| db.name == "alpha"));
        assert_eq!(world.asked("/devices/enroll").len(), 1);
        hq.shutdown().await;
    }
}

/// Round 15 (P1 #1, #2, #3, #4, #5, #6):
/// 1. Automatic restart recovery (`inner.restart_needed`) for Server B MUST
///    NOT starve behind Server A's continually failing transient queue item.
/// 2. `Hq::forget` bumps a monotonic per-server `forget_epoch` so neither an
///    already-popped nor an in-flight `Ask::New` credential can resurrect a
///    forgotten server.
/// 3. A running reconciler holding `sending` MUST drop `sending` and skip
///    synchronous `sign_in.account()` once `stopped` is set so `settle()` never
///    stalls a single-threaded Tokio worker.
/// 4. Cancelling `settle()` on timeout preserves untried, retained, and
///    in-flight queued credentials so a subsequent `settle()` recovers all of
///    them.
/// 5. Protected-store admission expiring DURING a blocking `keychain_get`
///    aborts persistence with zero filesystem or keychain writes and retries
///    cleanly upon unlock.
/// 6. Actor-switch rollback where keychain restoration fails NEVER restores the
///    previous actor's `authorization.json` alongside the new actor's pairing.
#[tokio::test]
async fn round15_starvation_forget_race_settle_cancel_admission_and_actor_rollback() {
    // P1 #1: Server B's `restart_needed` recovers automatically even while
    // Server A keeps failing transiently in `pending_enrolled`.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;

        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        let a_data_dir = world_a.platform.data_dir().expect("dir");
        let a_server = world_a.server();
        let a_domains = databases::domains_file(&a_data_dir, &a_server);
        databases::save_kept_domains(&a_data_dir, &a_server, &databases::KeptDomains::default())
            .expect("write empty domains");
        std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o000))
            .expect("chmod 000");

        let denied = std::fs::read(&a_domains)
            .err()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied);
        if denied {
            let release_a = world_a.hold("after", "/devices/enroll");
            let (release_b, held_b) = mpsc::channel();
            lock(&state_b)
                .holds
                .insert("after /devices/enroll".to_owned(), held_b);
            let hq = world_a.hq();
            let unlocked = Arc::new(AtomicBool::new(true));
            hq.set_may_work_now({
                let unlocked = Arc::clone(&unlocked);
                Arc::new(move || unlocked.load(Ordering::SeqCst))
            });
            hq.start().await.expect("starts");
            hq.set_server(&world_a.fake.base).await.expect("set A");
            world_a.until_asked("/devices/enroll", 1).await;
            hq.set_server(&fake_b.base).await.expect("set B");
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !fake_b
                .requests()
                .iter()
                .any(|r| r.path == "/devices/enroll")
            {
                assert!(tokio::time::Instant::now() < deadline);
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            unlocked.store(false, Ordering::SeqCst);
            drop(release_a);
            tokio::time::sleep(Duration::from_millis(120)).await;
            drop(release_b);
            tokio::time::sleep(Duration::from_millis(200)).await;

            // Tick 1: A hits transient PermissionDenied (stays queued!), while
            // B persists its credential and fails `restart()` (`restart_needed = true`).
            world_a
                .platform
                .fail_keychain_get_after_set
                .store(true, Ordering::SeqCst);
            unlocked.store(true, Ordering::SeqCst);
            pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while !world_a.platform.fail_keychain_get.load(Ordering::SeqCst)
                || hq.is_flushing_pending_enrolled()
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "expected B persistence + restart failure while A stays queued"
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                hq.status().borrow().databases.is_empty(),
                "B's replicas were retired when restart() failed"
            );
            assert!(hq.has_pending_enrolled(), "A remains in pending_enrolled");

            // Clear B's transient keychain read error while KEEPING A's
            // `domains.json` unreadable (000): Tick 2 MUST restore B's live
            // replication without starving behind A!
            world_a
                .platform
                .fail_keychain_get
                .store(false, Ordering::SeqCst);
            pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
            let restored = status_until(&hq, "B restored despite A failing", |s| {
                s.phase == HqPhase::Paired && !s.databases.is_empty() && enrolled(s)
            })
            .await;
            assert!(restored.databases.iter().any(|db| db.name == "alpha"));
            assert!(world_a
                .platform
                .keychain_get(&keychain_key(&server_b))
                .expect("keychain")
                .is_some());
            assert!(
                hq.has_pending_enrolled(),
                "A is still queued while B recovered"
            );

            // Restore A's permissions -> next tick (120s) persists A too.
            std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o600))
                .expect("chmod 600");
            pass(&hq, Duration::from_secs(121), Duration::from_secs(121)).await;
            for _ in 0..100 {
                if world_a.kept().is_some() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(world_a.kept().is_some(), "A also persists once readable");
            hq.shutdown().await;
        } else {
            let _ = std::fs::set_permissions(&a_domains, std::fs::Permissions::from_mode(0o600));
        }
    }

    // P1 #2a: Already-popped `Ask::New` credential MUST NOT resurrect after
    // `Hq::forget()` runs before `keep_enrolled` acquires `lifecycle`.
    {
        let world = World::new(true);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        hq.set_server(&world.fake.base).await.expect("sets");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let popped = hq
            .pop_front_pending_enrolled()
            .expect("queued Ask::New credential");
        assert!(!hq.has_pending_enrolled());

        // `forget()` finds an empty queue, clears the server, and bumps epoch.
        hq.forget().await.expect("forget");
        unlocked.store(true, Ordering::SeqCst);
        // The already-popped `Ask::New` now reaches `keep_enrolled`: MUST see
        // the forget epoch mismatch, refuse persistence, and revoke the device!
        let outcome = hq.keep_enrolled(popped.pending, false).await;
        assert!(
            matches!(outcome, signin::KeepOutcome::RevokedOrphan),
            "already-popped Ask::New after forget() must be revoked as orphan"
        );
        assert!(
            world.kept().is_none(),
            "already-popped Ask::New must NEVER resurrect a forgotten server"
        );
        assert_eq!(
            lock(&world.state).revoked.len(),
            1,
            "forgotten Ask::New device must be revoked on the server"
        );
        hq.shutdown().await;
    }

    // P1 #2b: In-flight `Ask::New` returning after `Hq::forget()` is revoked
    // instead of resurrecting the forgotten server.
    {
        let world = World::new(true);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        hq.start().await.expect("starts");
        hq.set_server(&world.fake.base).await.expect("sets");
        world.until_asked("/devices/enroll", 1).await;
        // Sign out before `forget()` so `forget()`'s `restart()` does not
        // immediately begin a second fresh post-forget enrollment.
        world.sign_in.set(|a| a.signed_in = false);
        hq.forget().await.expect("forget while Ask::New in flight");
        drop(release);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while lock(&world.state).revoked.is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "in-flight Ask::New after forget() must be revoked"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            world.kept().is_none(),
            "in-flight Ask::New must not resurrect forgotten server"
        );
        hq.shutdown().await;
    }

    // P1 #3: Running reconciler holding `sending` MUST NOT call `sign_in.account()`
    // synchronously after `stopped` is set (never stalling a single-threaded
    // Tokio runtime during `settle()`).
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hq.has_pending_enrolled());

        unlocked.store(true, Ordering::SeqCst);
        let hold_lifecycle = hq.lifecycle.lock().await;
        hq.consider_sign_in();
        tokio::time::sleep(Duration::from_millis(60)).await;
        // Inject a 2-second synchronous sleep into `sign_in.account()` on this
        // single-threaded Tokio runtime: if the reconciler called it after
        // `stopped` became true, `settle()` would exceed the 500ms timeout!
        *lock(&world.sign_in.account_delay) = Some(Duration::from_secs(2));
        let reads_before = world.sign_in.account_reads.load(Ordering::SeqCst);
        let started = std::time::Instant::now();
        let ((), settled) = tokio::join!(
            async {
                tokio::time::sleep(Duration::from_millis(80)).await;
                drop(hold_lifecycle);
            },
            tokio::time::timeout(Duration::from_millis(500), hq.settle()),
        );
        let elapsed = started.elapsed();
        assert!(
            settled.is_ok(),
            "settle() must complete promptly without stalling on reconciler sign_in.account() (elapsed: {elapsed:?})"
        );
        assert_eq!(
            world.sign_in.account_reads.load(Ordering::SeqCst),
            reads_before,
            "reconciler must not call sign_in.account() after stopped is set"
        );
        let kept = world.kept().expect("persisted rotated credential");
        assert_ne!(kept.token, PAIRED_TOKEN);
        *lock(&world.sign_in.account_delay) = None;
        hq.shutdown().await;
    }

    // P1 #4: Cancelling `settle()` on timeout preserves untried AND in-flight
    // queued credentials so a subsequent `settle()` recovers BOTH servers.
    {
        let world_a = World::new(true);
        let state_b = Arc::new(Mutex::new(Server {
            issuer: ISSUER.to_owned(),
            ..Server::default()
        }));
        let fake_b = hq_server(Arc::clone(&state_b));
        let server_b = ServerUrl::parse(&fake_b.base).expect("parse").expect("url");
        let release_a = world_a.hold("after", "/devices/enroll");
        let (release_b, held_b) = mpsc::channel();
        lock(&state_b)
            .holds
            .insert("after /devices/enroll".to_owned(), held_b);
        let hq = world_a.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        hq.set_server(&world_a.fake.base).await.expect("set A");
        world_a.until_asked("/devices/enroll", 1).await;
        hq.set_server(&fake_b.base).await.expect("set B");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !fake_b
            .requests()
            .iter()
            .any(|r| r.path == "/devices/enroll")
        {
            assert!(tokio::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        unlocked.store(false, Ordering::SeqCst);
        drop(release_a);
        tokio::time::sleep(Duration::from_millis(120)).await;
        drop(release_b);
        tokio::time::sleep(Duration::from_millis(200)).await;

        // First settle() blocks 1s in Server A's `keychain_get` AND fails it
        // transiently while timing out at 250ms: Server B stays in the queue,
        // and Server A is re-queued by `spawn_blocking` before releasing
        // `lifecycle`.
        *lock(&world_a.platform.keychain_get_delay) = Some(Duration::from_secs(1));
        world_a
            .platform
            .fail_keychain_get
            .store(true, Ordering::SeqCst);
        unlocked.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        let first = tokio::time::timeout(Duration::from_millis(250), hq.settle()).await;
        assert!(first.is_err(), "first settle() must time out promptly");
        assert!(started.elapsed() < Duration::from_millis(800));

        // Clear faults and run a second settle(): BOTH Server A (re-queued from
        // the cancelled blocking task) AND Server B (never dropped from queue)
        // MUST persist!
        *lock(&world_a.platform.keychain_get_delay) = None;
        world_a
            .platform
            .fail_keychain_get
            .store(false, Ordering::SeqCst);
        hq.settle().await;
        assert!(
            world_a.kept().is_some(),
            "in-flight Server A credential must survive cancelled settle() and persist on retry"
        );
        assert!(
            world_a
                .platform
                .keychain_get(&keychain_key(&server_b))
                .expect("keychain")
                .is_some(),
            "untried Server B credential must survive cancelled settle() and persist on retry"
        );
        assert!(!hq.has_pending_enrolled());
        hq.shutdown().await;
    }

    // P1 #5: Protected-store admission expiring DURING a blocking
    // `keychain_get` aborts persistence with ZERO keychain/filesystem writes
    // and recovers cleanly upon unlock.
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let data_dir = world.platform.data_dir().expect("dir");
        let server = world.server();
        databases::Authorization {
            removed: true,
            ..Default::default()
        }
        .save(&data_dir, &server)
        .expect("save pre-commit auth");
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hq.has_pending_enrolled());

        // Lock the store INSIDE `keychain_get` during reconciliation: persistence
        // MUST abort immediately with ZERO keychain or authorization writes!
        *lock(&world.platform.on_keychain_get) = Some(Box::new({
            let unlocked = Arc::clone(&unlocked);
            move || unlocked.store(false, Ordering::SeqCst)
        }));
        unlocked.store(true, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(31), Duration::from_secs(31)).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(
            world.kept().map(|k| k.token),
            Some(PAIRED_TOKEN.to_owned()),
            "locking during keychain_get must prevent keychain_set"
        );
        assert!(
            databases::Authorization::load(&data_dir, &server).removed,
            "locking during keychain_get must prevent authorization.save"
        );
        assert!(
            hq.has_pending_enrolled(),
            "credential must remain queued after admission expires mid-read"
        );

        // Unlock and advance next backoff tick (60s): rotated credential persists!
        unlocked.store(true, Ordering::SeqCst);
        pass(&hq, Duration::from_secs(61), Duration::from_secs(61)).await;
        let restored = status_until(&hq, "persisted after unlock", |s| {
            s.phase == HqPhase::Paired && !s.databases.is_empty() && enrolled(s)
        })
        .await;
        assert!(restored.databases.iter().any(|db| db.name == "alpha"));
        assert_ne!(world.kept().expect("kept").token, PAIRED_TOKEN);
        assert_eq!(world.asked("/devices/enroll").len(), 1);
        hq.shutdown().await;
    }

    // P1 #6: Actor-switch rollback where keychain restoration fails MUST NOT
    // restore the previous actor's `authorization.json` alongside the new
    // actor's pairing.
    {
        let world = World::new(true);
        let data_dir = world.platform.data_dir().expect("dir");
        let server = world.server();
        let ana = Pairing {
            token: "ana-token".to_owned(),
            actor_id: "ana".to_owned(),
            client_id: "ana.1".to_owned(),
            name: "keeper".to_owned(),
            bound: None,
            host: Some("studio".to_owned()),
            enrolled_host: Some("studio".to_owned()),
            subject_hash: None,
        };
        world
            .platform
            .keychain_set(
                &keychain_key(&server),
                &serde_json::to_string(&ana).expect("json"),
            )
            .expect("set ana");
        databases::Authorization {
            removed: false,
            open: vec!["ana_drive".to_owned()],
            ..Default::default()
        }
        .save(&data_dir, &server)
        .expect("save ana auth");
        let mut ana_domains = databases::KeptDomains::default();
        ana_domains.view.left.push(keeper_accounts::LeftDomainVm {
            name: "ana_drive".to_owned(),
            display_name: "Ana".to_owned(),
            kind: keeper_accounts_api::DomainKind::Personal,
            unsent: 0,
            graph_intents: 0,
            unsent_files: 0,
            kept: true,
            unopened: false,
            left_at_ms: 1,
        });
        databases::save_kept_domains(&data_dir, &server, &ana_domains).expect("save ana domains");
        keeper_core::registry::set_agents_server_url(&data_dir, Some(&server)).expect("set server");

        let hq = world.hq();
        hq.fail_auth_save_after_write.store(true, Ordering::SeqCst);
        world
            .platform
            .fail_keychain_set_after_write
            .store(true, Ordering::SeqCst);
        let bob = Pairing {
            token: "bob-token".to_owned(),
            actor_id: "bob".to_owned(),
            client_id: "bob.1".to_owned(),
            name: "keeper".to_owned(),
            bound: None,
            host: Some("studio".to_owned()),
            enrolled_host: Some("studio".to_owned()),
            subject_hash: None,
        };
        let mut bob_auth = databases::Authorization {
            removed: false,
            open: vec!["bob_drive".to_owned()],
            ..Default::default()
        };
        let err = hq.commit_pairing_and_auth(&data_dir, &server, &bob, &mut bob_auth, false);
        assert!(
            err.is_err(),
            "injected authorization.save failure must fail"
        );

        // Keychain holds Bob (rollback failed!), `domains.json` stays reset,
        // Ana's kept marker was migrated to `waiting-stale.json`, and
        // `authorization.json` was forgotten (fails closed: open = []) so
        // Ana's `ana_drive` is NEVER mixed with Bob's pairing!
        assert_eq!(
            world.kept().map(|k| k.actor_id),
            Some("bob".to_owned()),
            "Bob's credential remained in keychain when rollback failed"
        );
        assert!(
            databases::Authorization::load(&data_dir, &server)
                .open
                .is_empty(),
            "failed rollback MUST NOT restore Ana's authorization.json alongside Bob's pairing"
        );
        assert!(
            databases::load_domains(&data_dir, &server).left.is_empty(),
            "failed rollback must keep domains.json reset for Bob"
        );
        assert!(
            databases::WaitingStale::load(&data_dir, &server)
                .expect("stale")
                .is_stale("ana_drive", "ana"),
            "Ana's kept marker must remain migrated in waiting-stale.json"
        );

        // Even an offline restart with a replica on disk for `ana_drive` must
        // refuse offline `domain_here("ana_drive")` under Bob's pairing!
        world
            .platform
            .fail_keychain_set
            .store(false, Ordering::SeqCst);
        let rep = databases::replica(&data_dir, &server, "ana_drive", "bob");
        std::fs::create_dir_all(rep.parent().expect("parent")).expect("mkdir");
        std::fs::write(&rep, b"").expect("touch replica");
        let _hold_discovery = world.hold("before", "/databases");
        let offline_hq = world.hq();
        offline_hq.start().await.expect("offline starts");
        assert!(
            offline_hq.domain_here("ana_drive").is_none(),
            "offline restart after failed rollback MUST NOT authorize Ana's drive under Bob"
        );
        offline_hq.shutdown().await;
        hq.shutdown().await;
    }
}

/// Round 16 (P1-1 & P1-2):
/// 1. Single-server (last-item) `settle()` timeout while `spawn_blocking` holds
///    `lifecycle` and `pending_enrolled_count == 0`: a subsequent `settle()`
///    MUST wait for `in_flight_keep` via `lifecycle` and recover/persist the
///    credential instead of returning early on `pending == 0`.
/// 2. Dropping a `tokio::sync::oneshot::Receiver<SyncKeepDelivery>` after
///    `tx.send` returned `Ok(())` MUST re-queue the buffered `PendingEnrolled`
///    and decrement `in_flight_keep` BEFORE releasing `lifecycle`.
#[tokio::test]
async fn round16_single_server_settle_cancel_and_oneshot_drop_recovery() {
    // P1-1: Single-server cancelled `settle()` followed immediately by a second
    // `settle()` recovers and persists Server A even though
    // `pending_enrolled_count` dropped to 0 while `spawn_blocking` ran.
    {
        let world = World::new(true);
        world.holds(PAIRED_TOKEN, "ana.1", None, false);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(hq.has_pending_enrolled());

        // Single server A: first settle() pops A (`pending_enrolled_count == 0`),
        // blocks 1s in `keychain_get` with a transient read failure, and times
        // out at 250ms.
        *lock(&world.platform.keychain_get_delay) = Some(Duration::from_secs(1));
        world
            .platform
            .fail_keychain_get
            .store(true, Ordering::SeqCst);
        unlocked.store(true, Ordering::SeqCst);
        let started = std::time::Instant::now();
        let first = tokio::time::timeout(Duration::from_millis(250), hq.settle()).await;
        assert!(first.is_err(), "first settle() must time out promptly");
        assert!(started.elapsed() < Duration::from_millis(800));
        assert!(
            !hq.has_pending_enrolled(),
            "queue is empty while single server A is in-flight inside spawn_blocking"
        );
        assert_eq!(hq.in_flight_keep.load(Ordering::SeqCst), 1);

        // Immediately call second settle() while A's `spawn_blocking` is STILL
        // running: MUST wait on `lifecycle` via `in_flight_keep`, see A
        // re-queued, and persist A!
        *lock(&world.platform.keychain_get_delay) = None;
        world
            .platform
            .fail_keychain_get
            .store(false, Ordering::SeqCst);
        hq.settle().await;
        let persisted = world
            .kept()
            .expect("second settle() must wait for single in-flight server and persist it");
        assert_ne!(persisted.token, PAIRED_TOKEN);
        assert!(persisted.bound.is_some());
        assert!(!hq.has_pending_enrolled());
        assert_eq!(hq.in_flight_keep.load(Ordering::SeqCst), 0);
        hq.shutdown().await;
    }

    // P1-2: `tx.send(delivery)` returns `Ok(())`, THEN `rx` is dropped before
    // `rx.await` polls it: `SyncKeepDelivery::drop` MUST re-queue the buffered
    // `PendingEnrolled` and decrement `in_flight_keep` BEFORE releasing
    // `lifecycle`.
    {
        let world = World::new(true);
        let release = world.hold("after", "/devices/enroll");
        let hq = world.hq();
        let unlocked = Arc::new(AtomicBool::new(true));
        hq.set_may_work_now({
            let unlocked = Arc::clone(&unlocked);
            Arc::new(move || unlocked.load(Ordering::SeqCst))
        });
        hq.start().await.expect("starts");
        hq.set_server(&world.fake.base).await.expect("sets");
        world.until_asked("/devices/enroll", 1).await;
        unlocked.store(false, Ordering::SeqCst);
        drop(release);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let popped = hq
            .pop_front_pending_enrolled()
            .expect("queued Ask::New credential");
        assert!(!hq.has_pending_enrolled());

        let lifecycle = Arc::clone(&hq.lifecycle).lock_owned().await;
        let (tx, rx) = tokio::sync::oneshot::channel::<signin::SyncKeepDelivery>();
        let delivery = signin::SyncKeepDelivery::for_test(
            Arc::clone(&hq),
            lifecycle,
            signin::SyncKeep::RetryableError {
                pending: Box::new(popped.pending),
                error: HqError::Sentence("transient".to_owned()),
            },
        );
        assert_eq!(hq.in_flight_keep.load(Ordering::SeqCst), 1);
        assert!(
            tx.send(delivery).is_ok(),
            "tx.send succeeds while rx is still alive"
        );
        // Simulate cancellation dropping `rx` after `tx.send` returned `Ok(())`.
        drop(rx);
        assert_eq!(
            hq.in_flight_keep.load(Ordering::SeqCst),
            0,
            "dropping rx with buffered SyncKeepDelivery must decrement in_flight_keep"
        );
        assert!(
            hq.has_pending_enrolled(),
            "dropping rx with buffered SyncKeepDelivery must re-queue PendingEnrolled"
        );
        // `lifecycle` is released and unlocked settle() persists the recovered credential!
        unlocked.store(true, Ordering::SeqCst);
        hq.settle().await;
        assert!(
            world.kept().is_some(),
            "credential recovered from dropped oneshot receiver must persist on settle()"
        );
        assert!(!hq.has_pending_enrolled());
        hq.shutdown().await;
    }
}
