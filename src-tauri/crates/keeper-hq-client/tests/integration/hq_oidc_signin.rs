//! End-to-end OIDC sign-in + agents server enrolment/attestation tests
//! (109.6, R1096-05/-06), moved alongside `keeper-hq-client`.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use base64::Engine as _;
use chrono::Utc;
use keeper_core::error::CoreError;
use keeper_core::oauth::OAuthFlowRegistry;
use keeper_core::org_account::descriptor::{self, AccountDescriptor};
use keeper_core::org_account::oidc;
use keeper_core::platform::Platform;
use keeper_core::vm::NotifyTarget;
use keeper_hq_client::routes::HttpRoutes;
use keeper_hq_client::signin::{AccountState, OrgAccount, SignIn};
use keeper_hq_client::{DeviceHosts, Hq};
use openidconnect::core::{CoreIdTokenClaims, CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey};
use openidconnect::{
    Audience, EmptyAdditionalClaims, EndUserUsername, JsonWebKeyId, Nonce, PrivateSigningKey,
    StandardClaims, SubjectIdentifier,
};

const CLIENT_ID: &str = "keeper";

static TEST_KEY: LazyLock<String> = LazyLock::new(|| {
    use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
    let key = rsa::RsaPrivateKey::new(&mut rand::thread_rng(), 2048).expect("generate");
    key.to_pkcs1_pem(LineEnding::LF)
        .expect("encode")
        .to_string()
});

fn signing_key(kid: &str) -> CoreRsaPrivateSigningKey {
    CoreRsaPrivateSigningKey::from_pem(&TEST_KEY, Some(JsonWebKeyId::new(kid.to_owned())))
        .expect("the generated test key parses")
}

fn now_ms() -> i64 {
    Utc::now().timestamp_millis()
}

fn base_claims(issuer: &str) -> serde_json::Value {
    let now = Utc::now().timestamp();
    serde_json::json!({
        "iss": issuer,
        "aud": [CLIENT_ID],
        "sub": "sub-1",
        "iat": now,
        "exp": now + 3600,
        "auth_time": 1_000,
        "preferred_username": "tgorka",
    })
}

fn jwt(kid: &str, claims: &serde_json::Value) -> String {
    let b64 = |bytes: &[u8]| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    let header = serde_json::json!({ "alg": "RS256", "typ": "JWT", "kid": kid });
    let input = format!(
        "{}.{}",
        b64(header.to_string().as_bytes()),
        b64(claims.to_string().as_bytes())
    );
    let signature = signing_key(kid)
        .sign(
            &CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            input.as_bytes(),
        )
        .expect("sign");
    format!("{input}.{}", b64(&signature))
}

fn id_token(issuer: &str, nonce: &str) -> String {
    let now = Utc::now();
    let claims = CoreIdTokenClaims::new(
        openidconnect::IssuerUrl::new(issuer.to_owned()).expect("issuer"),
        vec![Audience::new(CLIENT_ID.to_owned())],
        now + chrono::Duration::hours(1),
        now,
        StandardClaims::new(SubjectIdentifier::new("sub-1".to_owned()))
            .set_preferred_username(Some(EndUserUsername::new("tgorka".to_owned()))),
        EmptyAdditionalClaims {},
    )
    .set_nonce(Some(Nonce::new(nonce.to_owned())))
    .set_auth_time(Some(chrono::DateTime::from_timestamp(1_000, 0).expect("t")));
    let raw = serde_json::to_value(claims).expect("claims");
    jwt("k1", &raw)
}

#[derive(Default)]
struct OidcSeen {
    token_requests: Vec<HashMap<String, String>>,
    nonce: Option<String>,
}

struct FakeOidc {
    issuer: String,
    seen: Arc<Mutex<OidcSeen>>,
}

impl FakeOidc {
    fn refreshes(&self) -> usize {
        self.seen
            .lock()
            .expect("seen")
            .token_requests
            .iter()
            .filter(|params| params.get("grant_type").map(String::as_str) == Some("refresh_token"))
            .count()
    }
}

fn start_fake_oidc(drop_refresh_auth_time: bool) -> FakeOidc {
    LazyLock::force(&TEST_KEY);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake oidc");
    let issuer = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(OidcSeen::default()));
    let fake = FakeOidc {
        issuer: issuer.clone(),
        seen: Arc::clone(&seen),
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (issuer, seen) = (issuer.clone(), Arc::clone(&seen));
            std::thread::spawn(move || {
                let Some((method, target, body)) = read_http(&mut stream) else {
                    return;
                };
                match (method.as_str(), target.as_str()) {
                    ("GET", "/.well-known/openid-configuration") => {
                        let doc = serde_json::json!({
                            "issuer": issuer,
                            "authorization_endpoint": format!("{issuer}/authorize"),
                            "token_endpoint": format!("{issuer}/token"),
                            "jwks_uri": format!("{issuer}/jwks"),
                            "response_types_supported": ["code"],
                            "subject_types_supported": ["public"],
                            "id_token_signing_alg_values_supported": ["RS256"],
                        });
                        write_http(&mut stream, "200 OK", &doc.to_string());
                    }
                    ("GET", "/jwks") => {
                        let jwk = serde_json::to_value(signing_key("k1").as_verification_key())
                            .expect("jwk");
                        write_http(
                            &mut stream,
                            "200 OK",
                            &serde_json::json!({ "keys": [jwk] }).to_string(),
                        );
                    }
                    ("POST", "/token") => {
                        let params: HashMap<String, String> =
                            url::form_urlencoded::parse(body.as_bytes())
                                .into_owned()
                                .collect();
                        let grant = params.get("grant_type").cloned().unwrap_or_default();
                        let nonce = {
                            let mut s = seen.lock().expect("seen");
                            s.token_requests.push(params);
                            s.nonce.clone().unwrap_or_default()
                        };
                        let resp = if grant == "authorization_code" {
                            serde_json::json!({
                                "access_token": "access-1",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "refresh-1",
                                "id_token": id_token(&issuer, &nonce),
                            })
                        } else {
                            let mut resp = serde_json::json!({
                                "access_token": "access-2",
                                "token_type": "Bearer",
                                "expires_in": 3600,
                                "refresh_token": "refresh-2",
                            });
                            if drop_refresh_auth_time {
                                let mut claims = base_claims(&issuer);
                                if let Some(map) = claims.as_object_mut() {
                                    map.remove("auth_time");
                                }
                                resp["id_token"] = jwt("k1", &claims).into();
                            }
                            resp
                        };
                        write_http(&mut stream, "200 OK", &resp.to_string());
                    }
                    _ => write_http(&mut stream, "404 Not Found", "{}"),
                }
            });
        }
    });
    fake
}

fn read_http(stream: &mut TcpStream) -> Option<(String, String, String)> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .find_map(|l| {
            let (name, value) = l.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let mut first = head.lines().next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let body = String::from_utf8_lossy(&buf[head_end..]).into_owned();
    Some((method, target, body))
}

fn write_http(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

struct FakePlatform {
    data_dir: tempfile::TempDir,
    keychain: Mutex<HashMap<String, String>>,
    flows: OAuthFlowRegistry,
    oidc_seen: Arc<Mutex<OidcSeen>>,
}

impl FakePlatform {
    fn new(fake: &FakeOidc) -> Self {
        Self {
            data_dir: tempfile::tempdir().expect("tempdir"),
            keychain: Mutex::new(HashMap::new()),
            flows: OAuthFlowRegistry::default(),
            oidc_seen: Arc::clone(&fake.seen),
        }
    }
}

impl Platform for FakePlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data_dir.path().to_path_buf())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.keychain
            .lock()
            .expect("keychain")
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        Ok(self.keychain.lock().expect("keychain").get(key).cloned())
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.keychain.lock().expect("keychain").remove(key);
        Ok(())
    }
    fn open_url(&self, raw: &str) -> Result<(), CoreError> {
        let parsed = url::Url::parse(raw).expect("authorize url");
        let params: HashMap<String, String> = parsed.query_pairs().into_owned().collect();
        if let Some(nonce) = params.get("nonce") {
            self.oidc_seen.lock().expect("seen").nonce = Some(nonce.clone());
        }
        let redirect = params.get("redirect_uri").expect("redirect_uri").clone();
        let state = params.get("state").expect("state").clone();
        let mut callback = url::Url::parse(&redirect).expect("redirect");
        callback
            .query_pairs_mut()
            .append_pair("code", "code-1")
            .append_pair("state", &state);
        if callback.scheme() == "http" {
            let host = callback.host_str().unwrap_or("127.0.0.1").to_owned();
            let port = callback.port().unwrap_or(80);
            let mut path_and_query = callback.path().to_owned();
            if let Some(q) = callback.query() {
                path_and_query.push('?');
                path_and_query.push_str(q);
            }
            std::thread::spawn(move || {
                if let Ok(mut s) = TcpStream::connect((host.as_str(), port)) {
                    let req = format!(
                        "GET {path_and_query} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
                    );
                    let _ = s.write_all(req.as_bytes());
                    let _ = s.read_to_end(&mut Vec::new());
                }
            });
        } else {
            let _ = self.flows.resolve(callback.as_str());
        }
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: &NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no sidecars".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

fn account(fake: &FakeOidc, id: &str) -> AccountDescriptor {
    descriptor::parse_json(&format!(
        r#"{{ "version": 1, "id": "{id}", "name": "Acme",
             "auth": {{ "issuer": "{}", "client_id": "{CLIENT_ID}" }},
             "config": {{ "url": "https://git.acme.dev/people/keeper-config.git" }} }}"#,
        fake.issuer
    ))
    .expect("descriptor")
}

fn seed_session(p: &FakePlatform, d: &AccountDescriptor, expires_ms: i64) {
    let mut original = base_claims(&d.auth.issuer);
    original["nonce"] = "n0".into();
    let session = serde_json::json!({
        "binding": {
            "issuer": d.auth.issuer,
            "client_id": d.auth.client_id,
            "token_endpoint": d.auth.endpoints.token,
            "repo_url": null,
        },
        "iss": d.auth.issuer,
        "sub": "sub-1",
        "refresh_token": "refresh-1",
        "access_token": "access-1",
        "access_expires_ms": expires_ms,
        "id_token": jwt("k1", &original),
        "login": "tgorka",
        "display_name": "tgorka",
        "email": null,
        "roles": [],
        "sign_in": "seeded",
    });
    p.keychain_set(&format!("account/{}/session", d.id), &session.to_string())
        .expect("seed session");
}

struct AgentsServer {
    base: String,
    seen: Arc<Mutex<Vec<(String, String)>>>,
}

fn agents_server(d: &AccountDescriptor) -> AgentsServer {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind agents server");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&seen);
    let config = serde_json::json!({
        "issuer": d.auth.issuer,
        "clientId": d.auth.client_id,
        "scopes": ["openid"],
    })
    .to_string();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (kept, config) = (Arc::clone(&kept), config.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let head_end = loop {
                    let Ok(n) = stream.read(&mut chunk) else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let mut lines = head.lines();
                let Some(first) = lines.next() else { return };
                let path = first.split(' ').nth(1).unwrap_or_default().to_owned();
                let auth = lines
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("authorization")
                            .then(|| val.trim().to_owned())
                    })
                    .unwrap_or_default();
                kept.lock().expect("seen").push((path.clone(), auth));
                let (status, body) = match path.as_str() {
                    "/auth/config" => ("200 OK", config.as_str()),
                    "/devices/enroll" => (
                        "200 OK",
                        r#"{"token":"device-token-1","clientId":"ana.1","actorId":"ana","databases":[{"name":"alpha"}],"adopted":false}"#,
                    ),
                    "/databases" => (
                        "200 OK",
                        r#"{"actorId":"ana","clientId":"ana.1","databases":[{"name":"alpha"}]}"#,
                    ),
                    "/clients/self/attest" => (
                        "200 OK",
                        r#"{"clientId":"ana.1","attestedAtMs":1,"lapsesAtMs":604800001}"#,
                    ),
                    _ => ("404 Not Found", "{}"),
                };
                write_http(&mut stream, status, body);
            });
        }
    });
    AgentsServer { base, seen }
}

fn asked(server: &AgentsServer, path: &str) -> Vec<String> {
    server
        .seen
        .lock()
        .expect("seen")
        .iter()
        .filter(|(p, _)| p == path)
        .map(|(_, auth)| auth.clone())
        .collect()
}

fn org(p: &Arc<FakePlatform>, d: &AccountDescriptor) -> OrgAccount {
    let d = d.clone();
    OrgAccount::new(
        Arc::clone(p) as Arc<dyn Platform>,
        move || Some(d.clone()),
        || Ok(http()),
    )
}

fn sign_in_mark(org: &OrgAccount) -> Option<String> {
    match org.account() {
        AccountState::SignedIn(account) => account.sign_in,
        other => panic!("not signed in: {other:?}"),
    }
}

fn agents_hq(p: &Arc<FakePlatform>, d: &AccountDescriptor) -> Arc<Hq> {
    Hq::new(
        Arc::clone(p) as Arc<dyn Platform>,
        Arc::new(keeper_testkit::FakeOpener::default()),
        Arc::new(HttpRoutes::new()),
        Arc::new(org(p, d)),
        "keeper".to_owned(),
        || DeviceHosts::same("workstation"),
    )
}

#[tokio::test]
async fn a_second_sign_in_is_a_new_agents_sign_in_though_auth_time_is_the_same() {
    // The fake provider states `auth_time` 1000 at every sign-in, as an
    // identity provider completing it from its own live session may.
    let fake = start_fake_oidc(false);
    let p = Arc::new(FakePlatform::new(&fake));
    let d = account(&fake, "again");
    let org = org(&p, &d);

    oidc::sign_in(p.as_ref(), &p.flows, &http(), &d)
        .await
        .expect("signs in");
    let first = sign_in_mark(&org);
    oidc::sign_in(p.as_ref(), &p.flows, &http(), &d)
        .await
        .expect("signs in again");
    let second = sign_in_mark(&org);

    assert!(first.is_some());
    assert_ne!(first, second, "a new interactive sign-in");
}

#[tokio::test]
async fn a_refresh_without_auth_time_neither_moves_the_agents_sign_in_nor_spins_enrolment() {
    let fake = start_fake_oidc(true);
    let p = Arc::new(FakePlatform::new(&fake));
    let d = account(&fake, "no-auth-time");
    seed_session(&p, &d, now_ms() + 3_600_000);
    let before = sign_in_mark(&org(&p, &d));
    let agents = agents_server(&d);
    let hq = agents_hq(&p, &d);
    hq.start().await.expect("starts");
    hq.set_server(&agents.base).await.expect("sets");
    for _ in 0..100 {
        if !asked(&agents, "/devices/enroll").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;

    assert_eq!(asked(&agents, "/devices/enroll"), ["Bearer access-2"]);
    assert_eq!(fake.refreshes(), 1, "one mint, no loop");
    assert_eq!(asked(&agents, "/auth/config").len(), 1);
    assert_eq!(
        sign_in_mark(&org(&p, &d)),
        before,
        "a refresh is the same sign-in"
    );
    hq.shutdown().await;
}

#[tokio::test]
async fn a_refresh_without_auth_time_still_lets_the_attestation_go() {
    let fake = start_fake_oidc(true);
    let p = Arc::new(FakePlatform::new(&fake));
    let d = account(&fake, "attest-no-auth-time");
    seed_session(&p, &d, now_ms() + 3_600_000);
    let agents = agents_server(&d);
    let server = keeper_ports::server::ServerUrl::parse(&agents.base)
        .expect("parses")
        .expect("an address");
    keeper_core::registry::set_agents_server_url(&p.data_dir().expect("dir"), Some(&server))
        .expect("stores");
    let day = 24 * 60 * 60 * 1000;
    // Signed in six and a half days ago: the attestation is due.
    p.keychain_set(
        &format!("agents-server/{}", server.as_str()),
        &serde_json::json!({
            "token": "device-token-a",
            "actorId": "ana",
            "clientId": "ana.1",
            "name": "keeper",
            "bound": { "attestedAtMs": now_ms() - 13 * day / 2, "windowMs": 7 * day },
        })
        .to_string(),
    )
    .expect("keychain");
    let hq = agents_hq(&p, &d);
    hq.start().await.expect("starts");
    for _ in 0..100 {
        if !asked(&agents, "/clients/self/attest").is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    assert_eq!(asked(&agents, "/clients/self/attest"), ["Bearer access-2"]);
    assert_eq!(fake.refreshes(), 1);
    hq.shutdown().await;
}
