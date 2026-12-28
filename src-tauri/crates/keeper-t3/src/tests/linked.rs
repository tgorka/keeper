//! The list of the other machines (AA/AD-11): the second credential, taken only
//! when asked for and held to what the first is held to, and what T3's `/mcp`
//! answers of machines linked in it. The answers are recorded ones of two servers
//! linked to each other (`probe/linked.ts`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use keeper_ports::companion::{
    CompanionError, CompanionServer, GrantState, LinkState, ListAccess, Pending, SecretError,
    Secrets,
};
use serde_json::{json, Value};

use super::fake::{self, at, body, fixture, lock, Req, Resp, Scene, ENVIRONMENT, SESSION, TOKEN};
use super::{connected, provider_timed, revoke_argv};
use crate::mcp::Tool;
use crate::T3Server;

/// The session of the list's token, and another's.
const LIST_SESSION: &str = "list-session-1";
const BIRCH: &str = "30000000-0000-4000-8000-00000000000b";
const MCP_SESSION: &str = "fake-mcp-session";

/// A token as T3 makes one: its claims, then its signature.
fn token_of(session: &str) -> String {
    let claims = json!({ "v": 1, "sid": session, "sub": "mcp-client" }).to_string();
    format!("{}.SENTINELsignature", URL_SAFE_NO_PAD.encode(claims))
}

/// What the scripted T3 answers at its OAuth and at `/mcp`.
#[derive(Clone)]
struct Said {
    session: String,
    token: Option<String>,
    scope: String,
    expires_in: u64,
    omit_expires_in: bool,
    state: Option<String>,
}

impl Default for Said {
    fn default() -> Self {
        Self {
            session: LIST_SESSION.to_owned(),
            token: None,
            scope: "orchestration:read".to_owned(),
            expires_in: 30 * 24 * 60 * 60,
            omit_expires_in: false,
            state: None,
        }
    }
}

fn sent(req: &Req) -> Value {
    serde_json::from_slice(&req.body).unwrap_or(Value::Null)
}

fn form(req: &Req, name: &str) -> Option<String> {
    url::form_urlencoded::parse(&req.body)
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

/// The tool a request calls, and its arguments.
fn called(req: &Req) -> Option<(String, Value)> {
    let body = sent(req);
    (body["method"] == "tools/call").then(|| {
        let name = body["params"]["name"].as_str().unwrap_or_default();
        (name.to_owned(), body["params"]["arguments"].clone())
    })
}

/// A tool's recorded answer, or one made of `value`.
fn tells(value: &Value) -> Resp {
    Resp::json(
        200,
        &json!({ "jsonrpc": "2.0", "id": 1, "result": { "structuredContent": value,
                 "content": [], "isError": false } }),
    )
}

fn refuses() -> Resp {
    Resp::json(200, &body("mcp-thread-list-refused"))
}

fn in_session(mut resp: Resp) -> Resp {
    let id = ("mcp-session-id".to_owned(), MCP_SESSION.to_owned());
    resp.headers.push(id);
    resp
}

/// Echo the JSON-RPC `id` from `req` into a 200 JSON or SSE response so each
/// call verifies its own allocated request id (Core-S8).
fn echo_id(mut resp: Resp, id: &Value) -> Resp {
    if resp.status != 200 || id.is_null() {
        return resp;
    }
    let is_sse = resp
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("content-type") && v.contains("text/event-stream"));
    if is_sse {
        if let Ok(text) = std::str::from_utf8(&resp.body) {
            let patched: Vec<String> = text
                .lines()
                .map(|line| {
                    if let Some(rest) = line.strip_prefix("data:") {
                        if let Ok(mut value) = serde_json::from_str::<Value>(rest.trim()) {
                            if value.get("id") == Some(&json!(1)) {
                                value["id"] = id.clone();
                                return format!("data: {value}");
                            }
                        }
                    }
                    line.to_owned()
                })
                .collect();
            resp.body = format!("{}\n", patched.join("\n")).into_bytes();
        }
        return resp;
    }
    if let Ok(mut value) = serde_json::from_slice::<Value>(&resp.body) {
        if value.get("jsonrpc").is_some() && value.get("id") == Some(&json!(1)) {
            value["id"] = id.clone();
            resp.body = value.to_string().into_bytes();
        }
    }
    resp
}

/// The recorded answers, `tool` before them where it says one.
fn script(
    scene: &Scene,
    said: &Arc<Mutex<Said>>,
    tool: impl Fn(&str, &Value) -> Option<Resp> + Send + Sync + 'static,
) {
    let said = Arc::clone(said);
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        let said = lock(&said).clone();
        match req.path() {
            "/oauth/mcp/register" => Resp::json(201, &body("mcp-oauth-register")),
            "/oauth/mcp/decision" => {
                let state = sent(req)["authorization"]["state"].clone();
                let state = said
                    .state
                    .unwrap_or(state.as_str().unwrap_or_default().to_owned());
                let back = format!("http://127.0.0.1/cb?code=SENTINELcode&state={state}");
                Resp::json(200, &json!({ "redirectTo": back }))
            }
            "/oauth/mcp/token" => {
                let mut payload = json!({
                    "access_token": said.token.unwrap_or(token_of(&said.session)),
                    "token_type": "Bearer",
                    "scope": said.scope,
                });
                if !said.omit_expires_in {
                    payload["expires_in"] = json!(said.expires_in);
                }
                Resp::json(200, &payload)
            }
            "/oauth/mcp/revoke" => Resp::empty(200),
            "/mcp" => {
                let req_id = sent(req)["id"].clone();
                if sent(req)["method"] == "initialize" {
                    return in_session(echo_id(Resp::json(200, &body("mcp-initialize")), &req_id));
                }
                let Some((name, arguments)) = called(req) else {
                    return Resp::empty(202);
                };
                if req.header("mcp-session-id") != Some(MCP_SESSION) {
                    return Resp::recorded("mcp-404-session-gone");
                }
                let resp = tool(&name, &arguments).unwrap_or_else(|| match name.as_str() {
                    "t3_environment_links" => Resp::recorded("mcp-links"),
                    "t3_project_list" => Resp::recorded("mcp-project-list"),
                    _ if arguments.get("statuses").is_some() => {
                        Resp::recorded("mcp-thread-list-live")
                    }
                    _ => Resp::recorded("mcp-thread-list"),
                });
                echo_id(resp, &req_id)
            }
            _ => others(req),
        }
    });
}

/// keeper connected, T3's command line making a code for the list, and the
/// recorded answers.
async fn linked() -> (Scene, T3Server, Arc<Mutex<Said>>) {
    let (scene, provider) = connected().await;
    let code = fixture("mcp-cli-pairing-create")["stdout"].to_string();
    scene.cli_says("pairing", &code, 0);
    let said = Arc::new(Mutex::new(Said::default()));
    script(&scene, &said, |_, _| None);
    (scene, provider, said)
}

/// [`linked`], the list switched on.
async fn listing() -> (Scene, T3Server, Arc<Mutex<Said>>) {
    let all = linked().await;
    all.1.issue_list().await.expect("the list's credential");
    all
}

/// The record of the list's credential.
fn kept(scene: &Scene) -> Option<Value> {
    scene
        .secrets
        .get(&format!("companion/{ENVIRONMENT}/list"))
        .expect("the store")
        .map(|text| serde_json::from_str(&text).expect("a record"))
}

fn asked(scene: &Scene, path: &str) -> Vec<Req> {
    let requests = scene.server.requests().into_iter();
    requests.filter(|req| req.path() == path).collect()
}

fn pairing_argv(scene: &Scene) -> Vec<String> {
    let home = scene.home.to_string_lossy().into_owned();
    [
        "auth",
        "pairing",
        "create",
        "--scope",
        "orchestration:read",
        "--ttl",
        "5m",
        "--label",
        "keeper list",
        "--json",
        "--base-dir",
        &home,
    ]
    .map(str::to_owned)
    .to_vec()
}

// ---- The credential ---------------------------------------------------------

/// Connecting takes none. Asked for, it is one code of T3's command line for
/// reading alone, and its exchange; it is kept beside the first, which stays as
/// it is.
#[tokio::test]
async fn the_list_is_read_with_a_credential_of_its_own() {
    let (scene, provider, _) = linked().await;
    assert_eq!(provider.list_access().await, Ok(ListAccess::None));
    assert_eq!(provider.links().await, Err(CompanionError::NotConnected));
    assert!(!scene.argv().contains(&pairing_argv(&scene)));
    assert!(asked(&scene, "/oauth/mcp/register").is_empty());
    assert!(asked(&scene, "/mcp").is_empty());
    let first = scene.record();

    provider.issue_list().await.expect("issued");
    assert_eq!(scene.argv().last(), Some(&pairing_argv(&scene)));
    let register = sent(&asked(&scene, "/oauth/mcp/register")[0]);
    assert_eq!(register, fixture("mcp-oauth-register")["request"]["body"]);
    let decision = sent(&asked(&scene, "/oauth/mcp/decision")[0]);
    let recorded = &fixture("mcp-oauth-decision")["request"]["body"];
    let fields = |value: &Value| -> Vec<String> {
        let object = value.as_object().expect("an object");
        object.keys().cloned().collect()
    };
    for part in ["authorization", "decision"] {
        assert_eq!(fields(&decision[part]), fields(&recorded[part]), "{part}");
    }
    assert_eq!(decision["decision"], recorded["decision"]);
    let token = &asked(&scene, "/oauth/mcp/token")[0];
    assert_eq!(form(token, "code").as_deref(), Some("SENTINELcode"));
    let verifier = form(token, "code_verifier").expect("a verifier");
    assert!((43..=128).contains(&verifier.len()));
    for step in ["register", "decision", "token"] {
        let request = &asked(&scene, &format!("/oauth/mcp/{step}"))[0];
        assert_eq!(request.header("authorization"), None, "{step}");
    }

    let record = kept(&scene).expect("a record of its own");
    assert_eq!(record["token"], json!(token_of(LIST_SESSION)));
    assert_eq!(record["sessionId"], json!(LIST_SESSION));
    assert_eq!(record["scopes"], json!(["orchestration:read"]));
    assert_eq!(scene.record(), first, "the first is as it was");
    let expires_at_ms = at(fake::NOW) + 30 * 24 * 60 * 60 * 1000;
    let holds = ListAccess::Holds { expires_at_ms };
    assert_eq!(provider.list_access().await, Ok(holds));
    assert!(matches!(
        provider.check().await,
        Ok(GrantState::Valid { .. })
    ));
}

/// It stands on the first: while keeper is not connected none is taken, and
/// nothing is asked.
#[tokio::test]
async fn without_the_first_there_is_no_second() {
    let scene = Scene::new();
    let provider = scene.provider();
    assert_eq!(
        provider.issue_list().await,
        Err(CompanionError::NotConnected)
    );
    assert!(scene.argv().is_empty());
    assert!(asked(&scene, "/oauth/mcp/register").is_empty());

    // Given back alone, the first takes the use of the second along.
    let (_scene, provider, _) = listing().await;
    provider.revoke().await.expect("given back");
    assert_eq!(provider.links().await, Err(CompanionError::NotConnected));

    // Core-S2 ordering: when only the primary has been ended (or expired) while
    // the list record remains in its renewal window, `list_access` refuses before
    // any MCP standing probe or OAuth/CLI call.
    // Case 1: primary dropped before reopen (uncached).
    let (scene, _provider, _) = listing().await;
    let day = 24 * 60 * 60 * 1000;
    scene
        .secrets
        .delete(&format!("companion/{ENVIRONMENT}"))
        .expect("drop primary only");
    let reopened = scene.provider();
    scene.clock.advance(28 * day);
    let mcp_before = asked(&scene, "/mcp").len();
    let oauth_before = asked(&scene, "/oauth/mcp/register").len();
    let argv_before = scene.argv().len();
    assert_eq!(
        reopened.list_access().await,
        Err(CompanionError::NotConnected)
    );
    assert_eq!(asked(&scene, "/mcp").len(), mcp_before, "zero MCP probes");
    assert_eq!(
        asked(&scene, "/oauth/mcp/register").len(),
        oauth_before,
        "zero OAuth calls"
    );
    assert_eq!(scene.argv().len(), argv_before, "zero CLI calls");

    // Case 2: primary expired in cache while list (35d) enters its 3-day renewal window.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 35 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued 35d list");
    scene.clock.advance(33 * day);
    let mcp_before = asked(&scene, "/mcp").len();
    let oauth_before = asked(&scene, "/oauth/mcp/register").len();
    let argv_before = scene.argv().len();
    assert!(provider.list_access().await.is_err());
    assert_eq!(
        asked(&scene, "/mcp").len(),
        mcp_before,
        "zero MCP probes with expired primary"
    );
    assert_eq!(
        asked(&scene, "/oauth/mcp/register").len(),
        oauth_before,
        "zero OAuth calls with expired primary"
    );
    assert_eq!(
        scene.argv().len(),
        argv_before,
        "zero CLI calls with expired primary"
    );
}

/// Another scope than reading alone, more of them or fewer, is given back and
/// refused, and nothing is kept.
#[tokio::test]
async fn a_token_granted_other_than_asked_is_given_back() {
    for scope in [
        "orchestration:read orchestration:operate",
        "access:read",
        "",
    ] {
        let (scene, provider, said) = linked().await;
        lock(&said).scope = scope.to_owned();
        let refused = provider.issue_list().await;
        assert!(
            matches!(&refused, Err(CompanionError::Refused(why))
                if why.sentence().contains("other permissions")),
            "{scope}: {refused:?}"
        );
        assert_eq!(
            scene.argv().last(),
            Some(&revoke_argv(&scene, LIST_SESSION)),
            "{scope}"
        );
        assert_eq!(kept(&scene), None, "{scope}");
        assert_eq!(provider.list_access().await, Ok(ListAccess::None));
        assert!(asked(&scene, "/mcp").is_empty(), "it is never used");
    }
}

/// A code with other permissions is not used but ended; one whose answer is of
/// another request is not exchanged.
#[tokio::test]
async fn a_code_that_is_not_what_was_asked_comes_to_nothing() {
    let (scene, provider, _) = linked().await;
    let mut code = fixture("mcp-cli-pairing-create")["stdout"].clone();
    code["scopes"] = json!(["orchestration:read", "access:write"]);
    scene.cli_says("pairing", &code.to_string(), 0);
    assert!(provider.issue_list().await.is_err());
    assert!(asked(&scene, "/oauth/mcp/register").is_empty());
    let last = scene.argv().pop().expect("a command");
    assert_eq!(last[..3], ["auth", "pairing", "revoke"]);
    assert_eq!(kept(&scene), None);

    let (scene, provider, said) = linked().await;
    lock(&said).state = Some("another".to_owned());
    assert_eq!(provider.issue_list().await, Err(CompanionError::Protocol));
    assert!(asked(&scene, "/oauth/mcp/token").is_empty());
    let last = scene.argv().pop().expect("a command");
    assert_eq!(last[..3], ["auth", "pairing", "revoke"]);
}

/// A token that does not say whose session it is could not be ended later: it is
/// given back at once, by itself.
#[tokio::test]
async fn a_token_without_a_session_is_given_back_at_once() {
    let (scene, provider, said) = linked().await;
    lock(&said).token = Some("no-claims-in-it".to_owned());
    assert_eq!(provider.issue_list().await, Err(CompanionError::Protocol));
    let ended = asked(&scene, "/oauth/mcp/revoke");
    assert_eq!(form(&ended[0], "token").as_deref(), Some("no-claims-in-it"));
    assert_eq!(kept(&scene), None);
}

/// A store that keeps the first and not the second: the second is ended.
struct NoList(Arc<keeper_testkit::companion::MemorySecrets>);

impl Secrets for NoList {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        self.0.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        if key.ends_with("/list") {
            return Err(SecretError("locked".to_owned()));
        }
        self.0.set(key, value)
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.delete(key)
    }
}

#[tokio::test]
async fn a_token_the_store_does_not_keep_is_given_back() {
    let (scene, first, _) = linked().await;
    let provider = T3Server::with(
        crate::Config {
            secrets: Arc::new(NoList(Arc::clone(&scene.secrets))),
            ..first.inner().config.clone()
        },
        first.inner().timing,
        first.inner().uid,
        Arc::clone(&first.inner().sockets),
    );
    let refused = provider.issue_list().await;
    assert!(
        matches!(&refused, Err(CompanionError::Refused(why))
            if why.sentence().contains("did not keep")),
        "{refused:?}"
    );
    assert_eq!(
        scene.argv().last(),
        Some(&revoke_argv(&scene, LIST_SESSION))
    );
    assert_eq!(kept(&scene), None);
}

/// The person took it back in T3: `/mcp` answers 401, its token is dropped and
/// sent no more, none is taken anew, and the first is as it was.
#[tokio::test]
async fn one_taken_back_in_t3_is_dropped_and_not_taken_again() {
    let (scene, provider, said) = listing().await;
    script(&scene, &said, |_, _| {
        Some(Resp::recorded("mcp-401-revoked"))
    });
    assert_eq!(provider.links().await, Err(CompanionError::Revoked));
    assert_eq!(provider.list_access().await, Ok(ListAccess::Revoked));
    let record = kept(&scene).expect("the tombstone");
    assert_eq!(
        (&record["token"], &record["revoked"]),
        (&json!(null), &json!(true))
    );
    let before = asked(&scene, "/mcp").len();
    assert_eq!(provider.links().await, Err(CompanionError::Revoked));
    assert_eq!(asked(&scene, "/mcp").len(), before);
    let codes = |scene: &Scene| {
        let argv = scene.argv().into_iter();
        argv.filter(|one| *one == pairing_argv(scene)).count()
    };
    assert_eq!(codes(&scene), 1);
    assert!(provider.snapshot().await.is_ok(), "the first still holds");

    // Switched on again it is another one.
    script(&scene, &said, |_, _| None);
    lock(&said).session = "list-session-2".to_owned();
    provider.issue_list().await.expect("issued");
    assert_eq!(codes(&scene), 2);
    assert!(provider.links().await.is_ok());
}

/// Within three days of its end another is taken in its place, and the former
/// ended; before that nothing is.
#[tokio::test]
async fn it_is_taken_anew_in_its_last_days() {
    let (scene, provider, said) = listing().await;
    lock(&said).session = "list-session-2".to_owned();
    scene.clock.advance(26 * 24 * 60 * 60 * 1000);
    let argv = scene.argv().len();
    provider.list_access().await.expect("holds");
    assert_eq!(scene.argv().len(), argv);
    scene.clock.advance(24 * 60 * 60 * 1000 + 1);
    let held = provider.list_access().await;
    let expires_at_ms = at(fake::NOW) + (27 + 30) * 24 * 60 * 60 * 1000 + 1;
    assert_eq!(held, Ok(ListAccess::Holds { expires_at_ms }));
    assert_eq!(kept(&scene).expect("kept")["sessionId"], "list-session-2");
    let ran = &scene.argv()[argv..];
    assert_eq!(ran[0], pairing_argv(&scene));
    assert_eq!(ran[1], revoke_argv(&scene, LIST_SESSION));
}

/// The renewal fails: the one that is held holds for as long as T3 said, and the
/// next try, which runs T3's command line, is ten minutes later.
#[tokio::test]
async fn a_renewal_that_fails_leaves_what_still_holds() {
    let (scene, provider, said) = listing().await;
    let day = 24 * 60 * 60 * 1000;
    let expires_at_ms = at(fake::NOW) + 30 * day;
    scene.cli_says("pairing", "", 1);
    scene.clock.advance(28 * day);
    let argv = scene.argv().len();
    let held = Ok(ListAccess::Holds { expires_at_ms });
    assert_eq!(provider.list_access().await, held);
    let tried = scene.argv().len();
    assert!(tried > argv);
    assert_eq!(provider.list_access().await, held);
    assert_eq!(scene.argv().len(), tried, "not again at once");
    provider.links().await.expect("it works");

    // The command line answers again.
    let code = fixture("mcp-cli-pairing-create")["stdout"].to_string();
    scene.cli_says("pairing", &code, 0);
    lock(&said).session = "list-session-2".to_owned();
    scene.clock.advance(11 * 60 * 1000);
    provider.list_access().await.expect("renewed");
    assert_eq!(kept(&scene).expect("kept")["sessionId"], "list-session-2");

    // Ran out with none in its place, it is not known to be off.
    let (scene, provider, _) = listing().await;
    scene.cli_says("pairing", "", 1);
    scene.clock.advance(31 * day);
    for _ in 0..2 {
        assert!(provider.list_access().await.is_err());
    }
    assert!(kept(&scene).is_some());
}

/// A renewal cut short goes on by itself: what is owed is not settled beside it,
/// with the record from before, but at the next look.
#[tokio::test]
async fn what_is_owed_waits_for_a_renewal_that_was_begun() {
    let (scene, provider, said) = linked().await;
    let day = 24 * 60 * 60 * 1000;
    // Short 5-day list lifetimes keep the 30-day primary valid across both renewals.
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued");
    // The first renewal leaves the session before it owed its end.
    let list = json!([{ "sessionId": LIST_SESSION }]).to_string();
    scene.cli_says("list", &list, 0);
    scene.cli_says("revoke", "", 1);
    lock(&said).session = "list-session-2".to_owned();
    scene.clock.advance(3 * day);
    provider.list_access().await.expect("renewed");
    let owed = || kept(&scene).expect("kept")["owed"][0]["sessionId"].clone();
    assert_eq!(owed(), LIST_SESSION);

    scene.cli_says("revoke", "", 0);
    scene.cli_says("pairing", "", 1);
    scene.clock.advance(3 * day);
    let argv = scene.argv().len();
    let _ = provider.list_access().await;
    let ended = revoke_argv(&scene, LIST_SESSION);
    assert!(!scene.argv()[argv..].contains(&ended), "beside the renewal");
    assert_eq!(owed(), LIST_SESSION);
    let _ = provider.list_access().await;
    assert!(scene.argv()[argv..].contains(&ended), "and then it is");
}

/// A slow list renewal that outlasts `list_access`'s wait finishes by itself:
/// the timed-out call does not settle what is owed beside it, so the old record
/// never overwrites the new one, and both old sessions are revoked when done.
#[tokio::test]
async fn a_slow_list_renewal_outlasting_check_keeps_new_record_and_settles_owed() {
    let (scene, provider, said) = linked().await;
    let day = 24 * 60 * 60 * 1000;
    // Short list lifetimes (5 days each) keep the first credential valid across both renewals.
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("the list's credential");

    // First renewal leaves `LIST_SESSION` owed and stores `list-session-2`.
    let list = json!([{ "sessionId": LIST_SESSION }]).to_string();
    scene.cli_says("list", &list, 0);
    scene.cli_says("revoke", "", 1);
    lock(&said).session = "list-session-2".to_owned();
    scene.clock.advance(3 * day);
    let renewed = provider.list_access().await.expect("renewed");
    let ListAccess::Holds { expires_at_ms } = renewed else {
        panic!("expected held list access, got {renewed:?}");
    };
    assert_eq!(kept(&scene).expect("kept")["sessionId"], "list-session-2");
    assert_eq!(
        kept(&scene).expect("kept")["owed"][0]["sessionId"],
        LIST_SESSION
    );

    // The next renewal stands still until it is let go, and `list_access` waits
    // 2 s for it (half of `check`, less than the command line's own 5 s). Before
    // that keeper looks whether the session stands, within a quarter of `check`;
    // on macOS each connection runs `lsof`. If that look is cut off, no renewal
    // is begun, and what is owed is rightly settled at once.
    let list =
        json!([{ "sessionId": LIST_SESSION }, { "sessionId": "list-session-2" }]).to_string();
    scene.cli_says("list", &list, 0);
    scene.cli_says("revoke", "", 0);
    lock(&said).session = "list-session-3".to_owned();
    let hold = scene.bin.join("pairing.hold");
    std::fs::write(&hold, "").expect("a hold");
    scene.clock.advance(3 * day);
    let timed = provider_timed(&scene, |timing| timing.check = Duration::from_secs(4));
    let before = scene.argv().len();
    assert_eq!(
        timed.list_access().await,
        Ok(ListAccess::Holds { expires_at_ms }),
        "the still-valid session holds while the slow renewal runs on"
    );
    let begun = |line: &Vec<String>| line.get(1).is_some_and(|word| word == "pairing");
    assert!(
        scene.argv()[before..].iter().any(begun),
        "the renewal was begun: {:?}",
        &scene.argv()[before..]
    );
    assert_eq!(
        kept(&scene).expect("kept")["sessionId"],
        "list-session-2",
        "the slow renewal is still in flight when list_access returns"
    );
    assert!(
        !scene.argv()[before..].contains(&revoke_argv(&scene, LIST_SESSION)),
        "settle_again did not run beside the in-flight renewal"
    );

    std::fs::remove_file(&hold).expect("let go");
    // Wait for the spawned renewal to store the new session and revoke both old ones:
    // it ends as soon as it is done, and a busy machine is slow to start programs.
    let mut done = false;
    for _ in 0..1200 {
        let record = kept(&scene).expect("kept");
        let argv = scene.argv();
        let owed_empty = record["owed"].as_array().is_some_and(Vec::is_empty);
        if record["sessionId"] == "list-session-3"
            && owed_empty
            && argv[before..].contains(&revoke_argv(&scene, LIST_SESSION))
            && argv[before..].contains(&revoke_argv(&scene, "list-session-2"))
        {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        done,
        "slow renewal did not finish cleanly: record={:?}, argv={:?}",
        kept(&scene),
        scene.argv()
    );
}

/// Disconnected, nobody asks for the list any more: what it owes T3 is tried again
/// with what keeper's first owes.
#[tokio::test]
async fn what_disconnecting_owes_is_tried_again() {
    let (scene, provider, _) = listing().await;
    scene.cli_says("revoke", "", 1);
    let list = json!([{ "sessionId": LIST_SESSION }, { "sessionId": SESSION }]).to_string();
    scene.cli_says("list", &list, 0);
    assert!(provider.revoke_list().await.is_err());
    assert!(provider.revoke().await.is_err());
    assert!(kept(&scene).is_some());
    scene.cli_says("revoke", "", 0);
    for _ in 0..3 {
        scene.clock.advance(11 * 60 * 1000);
        let _ = provider.check().await;
    }
    assert_eq!(
        kept(&scene),
        None,
        "the list's session is still owed its end"
    );
}

/// The switch off ends its session in T3 and forgets the token; the first stays.
/// Where none is held nothing is asked, and it is no failure.
#[tokio::test]
async fn it_is_given_back() {
    let (scene, provider, _) = listing().await;
    provider.revoke_list().await.expect("given back");
    assert_eq!(
        scene.argv().last(),
        Some(&revoke_argv(&scene, LIST_SESSION))
    );
    assert_eq!(kept(&scene), None);
    assert_eq!(provider.list_access().await, Ok(ListAccess::None));
    assert_eq!(scene.record().expect("the first")["sessionId"], SESSION);
    let argv = scene.argv().len();
    provider.revoke_list().await.expect("nothing to give back");
    assert_eq!(scene.argv().len(), argv);

    // T3 could not be told: the session is owed its end, and is tried again.
    let (scene, provider, _) = listing().await;
    scene.cli_says("revoke", "", 1);
    let list = json!([{ "sessionId": LIST_SESSION }]).to_string();
    scene.cli_says("list", &list, 0);
    assert!(provider.revoke_list().await.is_err());
    let record = kept(&scene).expect("what is owed");
    assert_eq!(record["token"], json!(null));
    assert_eq!(record["owed"][0]["sessionId"], LIST_SESSION);
    assert_eq!(provider.list_access().await, Ok(ListAccess::None));
    scene.cli_says("revoke", "", 0);
    scene.clock.advance(11 * 60 * 1000);
    assert_eq!(provider.list_access().await, Ok(ListAccess::None));
    assert_eq!(kept(&scene), None);
}

// ---- What `/mcp` answers ----------------------------------------------------

/// The recorded links: what each is called and how it stands, and none of its
/// addresses. A status keeper does not know is left to the machine's list.
#[tokio::test]
async fn the_recorded_links_are_told_apart() {
    let (scene, provider, said) = listing().await;
    for (name, state) in [
        ("mcp-links", LinkState::Answers),
        ("mcp-links-unreachable", LinkState::Silent),
        ("mcp-links-expired", LinkState::Expired),
    ] {
        script(&scene, &said, move |_, _| Some(Resp::recorded(name)));
        let links = provider.links().await.expect(name);
        assert_eq!(links.len(), 1, "{name}");
        assert_eq!(links[0].environment_id, BIRCH);
        assert_eq!(links[0].label, "birch");
        assert_eq!(links[0].state, state, "{name}");
        assert!(links[0].expires_at_ms.is_some());
        assert!(!format!("{links:?}").contains("127.0.0.1"), "{links:?}");
    }
    script(&scene, &said, |_, _| {
        Some(tells(&json!({ "links": [
            { "environmentId": "a", "label": "x".repeat(5_000), "status": "napping" },
            { "environmentId": "../b", "label": "no id" },
            { "environmentId": ENVIRONMENT, "label": "this device" },
        ] })))
    });
    let links = provider.links().await.expect("links");
    assert_eq!(links.len(), 1, "{links:?}");
    assert_eq!(links[0].state, LinkState::Answers);
    assert_eq!(links[0].label.len(), 300);
    // No list, and an answer that is none.
    script(&scene, &said, |_, _| Some(tells(&json!({ "peers": [] }))));
    assert_eq!(provider.links().await, Err(CompanionError::Protocol));
    script(&scene, &said, |_, _| Some(refuses()));
    assert_eq!(provider.links().await, Err(CompanionError::Protocol));
}

/// The recorded list of a machine: who waits, who works, its projects by title
/// and by their folder's last name.
#[tokio::test]
async fn the_recorded_list_of_a_machine_is_read() {
    let (scene, provider, _) = listing().await;
    let list = provider.linked_threads(BIRCH, false).await.expect("rows");
    assert!(list.complete);
    let row = |title: &str| {
        let row = list.threads.iter().find(|row| row.title == title);
        row.expect(title).clone()
    };
    for title in ["Asks a question", "Asks for approval"] {
        assert_eq!(row(title).pending, Some(Pending::Unsaid), "{title}");
        assert_eq!(row(title).request_id, None);
    }
    assert!(row("Works on").active && row("Works on").pending.is_none());
    assert!(!row("Is quiet").active);
    assert!(list.threads.iter().all(|row| row.updated_at_ms > 0));
    assert!(list.threads.iter().all(|row| row.last_error.is_none()));
    assert_eq!(list.projects[0].title, "Garden");
    assert_eq!(list.projects[0].workspace_root.as_deref(), Some("garden"));

    let live = provider.linked_threads(BIRCH, true).await.expect("live");
    assert_eq!(live.threads.len(), 3);
    assert!(live.projects.is_empty());
    let requests = asked(&scene, "/mcp");
    let arguments: Vec<Value> = requests
        .iter()
        .filter_map(|req| called(req).filter(|(name, _)| name == "t3_thread_list"))
        .map(|(_, arguments)| arguments)
        .collect();
    let recorded = |name: &str| fixture(name)["request"]["body"]["params"]["arguments"].clone();
    assert_eq!(arguments[0], recorded("mcp-thread-list"));
    assert_eq!(arguments[1], recorded("mcp-thread-list-live"));
}

/// Of a row only what is shown is taken: a subagent's by the one it works for,
/// a status keeper does not know as one at rest, a text cut short, a folder of
/// another system by its last name.
#[tokio::test]
async fn a_row_of_another_machine_is_read_with_care() {
    let (scene, provider, said) = listing().await;
    script(&scene, &said, |name, _| {
        Some(tells(&if name == "t3_project_list" {
            json!({ "projects": [{ "id": "p", "title": "P", "workspaceRoot": "C:\\work\\meadow\\" }],
                    "nextCursor": null })
        } else {
            json!({ "threads": [
                { "threadId": "t1", "title": "y".repeat(5_000), "status": "dreaming",
                  "updatedAt": "2026-12-22T10:00:00.000Z", "pinned": true, "settled": true,
                  "settledAt": "2026-12-22T10:00:00.000Z", "group": { "id": "g", "name": "G" },
                  "lastError": "SENTINEL", "link": "[y](t3-thread://v2/a/b)" },
                { "threadId": "t2", "status": "running", "relationshipToParent": "subagent",
                  "parentThreadId": "t1", "waitingForInput": true },
                { "threadId": "t3", "relationshipToParent": "fork", "parentThreadId": "t1" },
                { "title": "no id" }, { "threadId": ".." }, 7,
            ], "nextCursor": null, "total": 6 })
        }))
    });
    let list = provider.linked_threads(BIRCH, false).await.expect("rows");
    let ids: Vec<&str> = list.threads.iter().map(|row| row.id.as_str()).collect();
    assert_eq!(ids, ["t1", "t2", "t3"]);
    let [first, second, third] = &list.threads[..] else {
        panic!("three rows");
    };
    assert_eq!(first.title.len(), 300);
    assert!(!first.active && first.settled && first.pinned_at_ms.is_some());
    assert_eq!(first.group.as_ref().expect("a group").name, "G");
    assert_eq!(first.last_error, None);
    assert_eq!(second.subagent_of.as_deref(), Some("t1"));
    assert_eq!(second.pending, Some(Pending::Unsaid));
    assert_eq!(
        third.subagent_of, None,
        "a fork is a conversation of its own"
    );
    assert_eq!(list.projects[0].workspace_root.as_deref(), Some("meadow"));
}

/// An id or a status without an end is not kept: each is copied with every page.
#[tokio::test]
async fn no_id_of_another_machine_is_longer_than_an_id() {
    let (scene, provider, said) = listing().await;
    let long = "x".repeat(100_000);
    let ids = long.clone();
    script(&scene, &said, move |name, _| {
        Some(tells(&if name == "t3_project_list" {
            json!({ "projects": [{ "id": ids, "title": "P" }, { "id": "p", "title": "P" }],
                    "nextCursor": null })
        } else {
            json!({ "threads": [
                { "threadId": "t1", "projectId": ids, "status": ids,
                  "group": { "id": ids, "name": "G" } },
                { "threadId": "t2", "relationshipToParent": "subagent", "parentThreadId": ids },
            ], "nextCursor": null })
        }))
    });
    let list = provider.linked_threads(BIRCH, false).await.expect("rows");
    let kept = format!("{list:?}");
    assert!(!kept.contains(&long[..100]), "{} bytes", kept.len());
    assert_eq!(list.projects.len(), 1);
    assert_eq!(list.threads[0].group, None);
}

/// Pages are followed to the last; a list without an end is cut, and says so.
#[tokio::test]
async fn a_long_list_is_read_in_pages_and_cut_at_a_limit() {
    // T3 ends a page long before the rows asked for.
    let cut = fixture("mcp-thread-list-cut");
    assert!(cut["rows"].as_u64() < Some(100) && cut["nextCursor"].is_u64());

    let (scene, provider, said) = listing().await;
    let pages = Arc::new(AtomicUsize::new(0));
    let page = |arguments: &Value, rows: usize| {
        let from = arguments["cursor"].as_u64().unwrap_or(0);
        let threads: Vec<Value> = (0..rows)
            .map(|n| json!({ "threadId": format!("t{from}-{n}"), "status": "idle" }))
            .collect();
        (from, threads)
    };
    let counted = Arc::clone(&pages);
    script(&scene, &said, move |name, arguments| {
        (name == "t3_thread_list").then(|| {
            counted.fetch_add(1, Ordering::SeqCst);
            let (from, threads) = page(arguments, 36);
            let next = if from < 72 {
                json!(from + 36)
            } else {
                json!(null)
            };
            tells(&json!({ "threads": threads, "nextCursor": next }))
        })
    });
    let list = provider.linked_threads(BIRCH, false).await.expect("rows");
    assert_eq!((list.threads.len(), list.complete), (108, true));
    assert_eq!(pages.swap(0, Ordering::SeqCst), 3);

    for (rows, most) in [(36, 12), (3, 12), (90, 5)] {
        let counted = Arc::clone(&pages);
        script(&scene, &said, move |name, arguments| {
            let (from, threads) = page(arguments, rows);
            (name == "t3_thread_list").then(|| {
                counted.fetch_add(1, Ordering::SeqCst);
                tells(&json!({ "threads": threads, "nextCursor": from + 1 }))
            })
        });
        let list = provider.linked_threads(BIRCH, true).await.expect("rows");
        assert!(!list.complete);
        assert!(list.threads.len() <= 400, "{}", list.threads.len());
        assert_eq!(pages.swap(0, Ordering::SeqCst), most, "{rows} rows a page");
    }
}

/// A refused list is asked of nobody's sentence: the socket's own word says why.
#[tokio::test]
async fn why_a_machine_gives_no_list_is_the_sockets_word() {
    let (scene, provider, said) = listing().await;
    script(&scene, &said, |_, _| Some(refuses()));
    for (name, error) in [
        (
            "ws-linked-thread-unreachable",
            CompanionError::PeerUnreachable,
        ),
        ("ws-linked-thread-expired", CompanionError::LinkExpired),
        ("ws-linked-thread-rejected", CompanionError::LinkRefused),
        // It answers over its link, and gives no list all the same.
        ("ws-linked-thread-not-found", CompanionError::LinkTooOld),
    ] {
        let exit = fixture(name)[1]["frame"]["exit"].clone();
        scene.server.on_ws(move |ws| {
            while let Some(frame) = ws.request() {
                assert_eq!(frame["tag"], "peerLinks.subscribeThread");
                ws.send(&json!({ "_tag": "Exit", "requestId": frame["id"], "exit": exit }));
            }
        });
        let answer = provider.linked_threads(BIRCH, true).await;
        assert_eq!(answer, Err(error), "{name}");
    }
    scene.server.on_ws(|ws| {
        while let Some(frame) = ws.request() {
            let error = json!({ "reason": "incompatible", "message": "Update it." });
            let exit = json!({ "_tag": "Failure", "cause": [{ "_tag": "Fail", "error": error }] });
            ws.send(&json!({ "_tag": "Exit", "requestId": frame["id"], "exit": exit }));
        }
    });
    let answer = provider.linked_threads(BIRCH, true).await;
    assert_eq!(answer, Err(CompanionError::LinkTooOld));
    // Another's id is no segment of an address, and nothing is asked with it.
    let before = asked(&scene, "/mcp").len();
    let answer = provider.linked_threads("../x", true).await;
    assert_eq!(answer, Err(CompanionError::LinkNotPaired));
    assert_eq!(asked(&scene, "/mcp").len(), before);
}

/// T3 forgets its sessions of `/mcp` when it starts anew: another is opened, once,
/// and used for what follows.
#[tokio::test]
async fn a_session_that_is_gone_is_opened_again_once() {
    let (scene, provider, said) = listing().await;
    provider.links().await.expect("links");
    provider.links().await.expect("links");
    let opened = |scene: &Scene| {
        let requests = asked(scene, "/mcp");
        let hello = requests
            .iter()
            .filter(|r| sent(r)["method"] == "initialize");
        hello.count()
    };
    assert_eq!(opened(&scene), 1, "one session for both");
    let hello = &asked(&scene, "/mcp")[0];
    assert_eq!(sent(hello)["params"]["protocolVersion"], "2025-06-18");
    assert_eq!(hello.header("mcp-session-id"), None);

    let gone = Arc::new(AtomicUsize::new(1));
    let left = Arc::clone(&gone);
    script(&scene, &said, move |_, _| {
        let now = left.load(Ordering::SeqCst);
        left.store(now.saturating_sub(1), Ordering::SeqCst);
        (now > 0).then(|| Resp::recorded("mcp-404-session-gone"))
    });
    provider.links().await.expect("links after a restart");
    assert_eq!(opened(&scene), 2);
    // One that is always gone ends the call.
    gone.store(usize::MAX, Ordering::SeqCst);
    let before = asked(&scene, "/mcp").len();
    assert_eq!(provider.links().await, Err(CompanionError::Protocol));
    assert_eq!(asked(&scene, "/mcp").len() - before, 4);
}

/// The answer may come as text, or as an event of a stream among others.
#[tokio::test]
async fn an_answer_is_read_in_each_of_its_forms() {
    let (scene, provider, said) = listing().await;
    let links = fixture("mcp-links")["response"]["body"]["result"]["structuredContent"].clone();
    let text = json!({ "jsonrpc": "2.0", "id": 1, "result": {
        "content": [{ "type": "text", "text": links.to_string() }] } });
    let said_as_text = text.clone();
    script(&scene, &said, move |_, _| {
        Some(Resp::json(200, &said_as_text))
    });
    assert_eq!(provider.links().await.expect("text").len(), 1);

    let stream = |answer: &Value| {
        let log = json!({ "jsonrpc": "2.0", "method": "notifications/message", "params": {} });
        Resp {
            status: 200,
            headers: vec![("content-type".to_owned(), "text/event-stream".to_owned())],
            body: format!("event: message\ndata: {log}\n\nevent: message\ndata: {answer}\n\n")
                .into_bytes(),
        }
    };
    let event = stream(&text);
    script(&scene, &said, move |_, _| Some(event.clone()));
    assert_eq!(provider.links().await.expect("a stream").len(), 1);

    // The answer to another request is none.
    let mut other = text;
    other["id"] = json!(999);
    for resp in [
        Resp::json(200, &other),
        stream(&other),
        Resp::json(
            200,
            &json!({ "jsonrpc": "2.0", "id": 1, "error": { "code": -1 } }),
        ),
        Resp::json(200, &json!([])),
    ] {
        script(&scene, &said, move |_, _| Some(resp.clone()));
        assert_eq!(provider.links().await, Err(CompanionError::Protocol));
    }
    script(&scene, &said, |_, _| {
        Some(Resp::redirect("http://127.0.0.1:1/"))
    });
    assert_eq!(provider.links().await, Err(CompanionError::NotYours));
}

/// How many machines are left out keeper's first credential may count; the
/// second is not needed, nor asked for.
#[tokio::test]
async fn the_machines_left_out_are_counted_with_the_first() {
    let (scene, provider, _) = linked().await;
    let exit = fixture("ws-peer-links-names")[1]["frame"]["exit"].clone();
    scene.server.on_ws(move |ws| {
        while let Some(frame) = ws.request() {
            assert_eq!(frame["tag"], "peerLinks.names");
            ws.send(&json!({ "_tag": "Exit", "requestId": frame["id"], "exit": exit }));
        }
    });
    assert_eq!(provider.other_machines().await, Ok(1));
    assert_eq!(kept(&scene), None);
}

// ---- What it may reach ------------------------------------------------------

/// The list of tools is closed: three, none of which answers a text. Whatever
/// keeper asks of the machines, it calls no other, and never asks which there are.
#[tokio::test]
async fn keeper_calls_three_tools_and_no_other() {
    assert_eq!(
        Tool::ALL.map(Tool::name),
        ["t3_environment_links", "t3_thread_list", "t3_project_list"]
    );
    let (scene, provider, _) = listing().await;
    provider.links().await.expect("links");
    provider.linked_threads(BIRCH, true).await.expect("live");
    provider.linked_threads(BIRCH, false).await.expect("whole");
    let bearer = format!("Bearer {}", token_of(LIST_SESSION));
    for req in scene.server.requests() {
        let carries = req.header("authorization") == Some(bearer.as_str());
        assert_eq!(carries, req.path() == "/mcp", "{}", req.path());
        // The first is not sent there, nor to T3's sign-in.
        if req.path() == "/mcp" || req.path().starts_with("/oauth") {
            let first = format!("Bearer {TOKEN}");
            assert_ne!(req.header("authorization"), Some(first.as_str()));
        }
        if req.path() != "/mcp" {
            continue;
        }
        match sent(&req)["method"].as_str() {
            Some("initialize" | "notifications/initialized") => {}
            Some("tools/call") => {
                let (name, _) = called(&req).expect("a call");
                assert!(Tool::ALL.iter().any(|tool| tool.name() == name), "{name}");
            }
            other => panic!("{other:?}"),
        }
    }
}

/// INV-4 for the second credential: its token, the code it came of and what
/// proves who asked are in no log at any level, no `Debug` and no argv; and the
/// titles of another machine's conversations are in no log either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_lists_token_appears_nowhere_but_the_wire() {
    use std::io::Write;

    #[derive(Clone, Default)]
    struct Sink(Arc<Mutex<Vec<u8>>>);
    impl Write for Sink {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            lock(&self.0).extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let sink = Sink::default();
    let writer = sink.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .try_init()
        .expect("the only subscriber in this process");
    tracing::trace!("the log is listened to");

    let (scene, provider, said) = linked().await;
    let mut code = fixture("mcp-cli-pairing-create")["stdout"].clone();
    code["credential"] = json!("SENTINELpairing");
    scene.cli_says("pairing", &code.to_string(), 0);
    script(&scene, &said, |name, _| {
        (name == "t3_thread_list")
            .then(|| tells(&json!({ "threads": [{ "threadId": "t1", "title": "SENTINELtitle" }] })))
    });
    let mut printed = vec![
        format!("{:?}", provider.issue_list().await),
        format!("{:?}", provider.list_access().await),
        format!("{:?}", provider.links().await),
    ];
    let list = provider.linked_threads(BIRCH, false).await.expect("rows");
    assert_eq!(list.threads[0].title, "SENTINELtitle");
    script(&scene, &said, |_, _| Some(refuses()));
    printed.push(format!("{:?}", provider.linked_threads(BIRCH, true).await));
    script(&scene, &said, |_, _| {
        Some(Resp::recorded("mcp-401-revoked"))
    });
    printed.push(format!("{:?}", provider.links().await));
    printed.push(format!("{:?}", provider.revoke_list().await));

    let secret = |text: &str| text.contains("SENTINEL") || text.contains(&token_of(LIST_SESSION));
    for text in &printed {
        assert!(!secret(text), "{text}");
    }
    for argv in scene.argv() {
        assert!(!argv.iter().any(|arg| secret(arg)), "{argv:?}");
    }
    let log = String::from_utf8_lossy(&lock(&sink.0)).into_owned();
    assert!(log.contains("the log is listened to"));
    let leaks: Vec<&str> = log.lines().filter(|line| secret(line)).collect();
    assert!(leaks.is_empty(), "{leaks:#?}");
    let bearer = format!("Bearer {}", token_of(LIST_SESSION));
    let mut carried = asked(&scene, "/mcp").into_iter();
    assert!(carried.any(|req| req.header("authorization") == Some(bearer.as_str())));
}

/// What was probed held: each claim keeper stands on, by the recording.
#[test]
fn every_claim_of_the_recording_held() {
    let claims = fixture("claims-linked");
    let claims = claims.as_array().expect("claims");
    assert!(claims.len() >= 26);
    assert!(claims.iter().all(|claim| claim["held"] == true));
}

/// Core-S1: cancelling a revocation mid-write must not leave the old active
/// credential cached once the blocking store write finishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_revocation_write_does_not_leave_stale_cache() {
    use std::sync::Barrier;

    struct PausedSecrets {
        inner: Arc<keeper_testkit::companion::MemorySecrets>,
        pause_delete: AtomicUsize,
        entered: Arc<Barrier>,
        release: Arc<Barrier>,
    }
    impl Secrets for PausedSecrets {
        fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
            self.inner.get(key)
        }
        fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
            if self.pause_delete.load(Ordering::SeqCst) > 0 && key.ends_with("/list") {
                self.pause_delete.fetch_sub(1, Ordering::SeqCst);
                self.entered.wait();
                self.release.wait();
            }
            self.inner.set(key, value)
        }
        fn delete(&self, key: &str) -> Result<(), SecretError> {
            if self.pause_delete.load(Ordering::SeqCst) > 0 && key.ends_with("/list") {
                self.pause_delete.fetch_sub(1, Ordering::SeqCst);
                self.entered.wait();
                self.release.wait();
            }
            self.inner.delete(key)
        }
    }

    let scene = Scene::new();
    let code = fixture("mcp-cli-pairing-create")["stdout"].to_string();
    scene.cli_says("pairing", &code, 0);
    let said = Arc::new(Mutex::new(Said::default()));
    script(&scene, &said, |_, _| None);

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let paused = Arc::new(PausedSecrets {
        inner: Arc::clone(&scene.secrets),
        pause_delete: AtomicUsize::new(0),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
    });
    let mut cfg = scene.config(scene.environment());
    cfg.secrets = Arc::clone(&paused) as Arc<dyn Secrets>;
    let provider = T3Server::with(
        cfg,
        fake::timing(),
        Some(fake::me()),
        Arc::new(crate::peer::System),
    );
    provider.issue().await.expect("first");
    provider.issue_list().await.expect("list");
    assert!(matches!(
        provider.list_access().await,
        Ok(ListAccess::Holds { .. })
    ));

    // Pause the first write inside `revoke_list`, then drop the caller future mid-write.
    scene.cli_says("revoke", "", 1);
    let list = json!([{ "sessionId": LIST_SESSION }]).to_string();
    scene.cli_says("list", &list, 0);
    paused.pause_delete.store(1, Ordering::SeqCst);

    let revoking = tokio::spawn({
        let provider = provider.clone();
        async move { provider.revoke_list().await }
    });
    tokio::task::spawn_blocking(move || entered.wait())
        .await
        .expect("entered");
    revoking.abort();
    let _ = revoking.await;
    tokio::task::spawn_blocking(move || release.wait())
        .await
        .expect("released");

    // Once the owned write completes and releases the lock, reading on the same
    // provider sees `None` (owed-only record) and never the dropped active token.
    assert_eq!(provider.list_access().await, Ok(ListAccess::None));
    let record = kept(&scene).expect("owed record stored");
    assert_eq!(record["token"], Value::Null);
    assert_eq!(record["owed"][0]["sessionId"], LIST_SESSION);
}

/// Core-S2: an unobserved revocation in T3 during the renewal window is recorded
/// as `Revoked` instead of being replaced; an inconclusive check defers renewal.
#[tokio::test]
async fn unobserved_revocation_in_t3_is_recorded_and_not_replaced_by_renewal() {
    let (scene, provider, said) = listing().await;
    let day = 24 * 60 * 60 * 1000;
    let expires_at_ms = at(fake::NOW) + 30 * day;

    // First, an inconclusive 503 during the renewal window defers without renewing.
    let status = Arc::new(AtomicUsize::new(503));
    let status_cb = Arc::clone(&status);
    let others = fake::replay_http_of(None);
    let said_cb = Arc::clone(&said);
    scene.server.on_http(move |req| {
        if req.path() == "/mcp" && sent(req)["method"] == "initialize" {
            let code = status_cb.load(Ordering::SeqCst);
            return if code == 401 {
                Resp::recorded("mcp-401-revoked")
            } else {
                Resp::empty(u16::try_from(code).expect("u16"))
            };
        }
        if req.path() == "/oauth/mcp/token" {
            let s = lock(&said_cb).clone();
            return Resp::json(
                200,
                &json!({ "access_token": token_of(&s.session), "token_type": "Bearer",
                         "expires_in": s.expires_in, "scope": s.scope }),
            );
        }
        others(req)
    });
    scene.clock.advance(28 * day);
    let before = scene.argv().len();
    assert_eq!(
        provider.list_access().await,
        Ok(ListAccess::Holds { expires_at_ms })
    );
    assert_eq!(
        scene.argv().len(),
        before,
        "no pairing CLI on inconclusive check"
    );

    // Next try after backoff: T3 answers 401 -> tombstone recorded, no replacement.
    status.store(401, Ordering::SeqCst);
    scene.clock.advance(11 * 60 * 1000);
    assert_eq!(provider.list_access().await, Ok(ListAccess::Revoked));
    assert_eq!(scene.argv().len(), before, "revoked session never renewed");
    let record = kept(&scene).expect("tombstone");
    assert_eq!(record["revoked"], json!(true));
    assert_eq!(record["token"], Value::Null);
}

/// Core-S2 post-expiry consent: when the stored list credential has already
/// expired while the primary is still valid, keeper cannot distinguish natural
/// expiry from an unobserved revocation in T3 and must require fresh consent
/// rather than silently replacing it.
#[tokio::test]
async fn expired_list_after_unobserved_revocation_requires_fresh_consent() {
    let (scene, provider, said) = linked().await;
    let day = 24 * 60 * 60 * 1000;
    // Short 5-day list token under a 30-day primary.
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued");
    // Advance past list expiry while primary still has 24 days left.
    scene.clock.advance(6 * day);
    let mcp_before = asked(&scene, "/mcp").len();
    let oauth_before = asked(&scene, "/oauth/mcp/register").len();
    let argv_before = scene.argv().len();
    assert!(
        matches!(
            provider.list_access().await,
            Err(CompanionError::Refused(_))
        ),
        "expired list requires fresh consent instead of silent renewal"
    );
    assert_eq!(asked(&scene, "/mcp").len(), mcp_before, "zero MCP probes");
    assert_eq!(
        asked(&scene, "/oauth/mcp/register").len(),
        oauth_before,
        "zero OAuth calls"
    );
    assert_eq!(scene.argv().len(), argv_before, "zero CLI calls");
    assert_eq!(kept(&scene).expect("kept")["sessionId"], LIST_SESSION);

    // Explicit fresh consent via `issue_list` replaces it.
    lock(&said).session = "list-session-fresh".to_owned();
    provider.issue_list().await.expect("fresh consent");
    assert_eq!(
        kept(&scene).expect("kept")["sessionId"],
        "list-session-fresh"
    );

    // Expired list with pre-existing owed debt: no new grant is issued, while
    // `settle_again` still retires the pre-existing owed session.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued");
    let list_key = format!("companion/{ENVIRONMENT}/list");
    let mut rec = kept(&scene).expect("kept");
    rec["owed"] =
        json!([{ "sessionId": "owed-old-list", "expiresAtMs": at(fake::NOW) + 20 * day }]);
    scene
        .secrets
        .set(&list_key, &rec.to_string())
        .expect("store owed");
    let reopened = scene.provider();
    scene.clock.advance(6 * day);
    let argv_before = scene.argv().len();
    assert!(matches!(
        reopened.list_access().await,
        Err(CompanionError::Refused(_))
    ));
    let ran = &scene.argv()[argv_before..];
    assert!(
        !ran.contains(&pairing_argv(&scene)),
        "no new list grant may be issued for expired list: {ran:?}"
    );
    assert!(
        ran.contains(&revoke_argv(&scene, "owed-old-list")),
        "pre-existing owed session is still retired: {ran:?}"
    );
}

/// Secrets wrapper that advances the fake clock on the first read or write of a target key.
struct AdvancingSecrets {
    inner: Arc<keeper_testkit::companion::MemorySecrets>,
    clock: keeper_testkit::companion::FakeClock,
    key: String,
    advance_ms: u64,
    on_write: bool,
    fired: Arc<AtomicUsize>,
}

impl Secrets for AdvancingSecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        let value = self.inner.get(key)?;
        if !self.on_write && key == self.key && self.fired.fetch_add(1, Ordering::SeqCst) == 0 {
            self.clock.advance(self.advance_ms);
        }
        Ok(value)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        let res = self.inner.set(key, value);
        if self.on_write && key == self.key && self.fired.fetch_add(1, Ordering::SeqCst) == 0 {
            self.clock.advance(self.advance_ms);
        }
        res
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.inner.delete(key)
    }
}

/// Core-S2: crossing primary expiry during a slow primary read or during the
/// MCP standing probe blocks renewal, and crossing list expiry during an
/// inconclusive probe or debt cleanup never returns a stale `ListAccess::Holds`.
#[tokio::test]
async fn expiry_during_primary_read_or_probe_blocks_renewal_and_stale_fallback() {
    let day = 24 * 60 * 60 * 1000;

    // 1. Primary expires during a cold primary secret read while list is in renewal window.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 32 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued 32d list");
    // Set clock precisely 1 second before the stored primary's actual expiry.
    let primary_exp = scene.record().expect("primary")["expiresAtMs"]
        .as_u64()
        .expect("primary expiresAtMs");
    scene.clock.set(primary_exp - 1_000);
    let fired = Arc::new(AtomicUsize::new(0));
    let advancing = Arc::new(AdvancingSecrets {
        inner: Arc::clone(&scene.secrets),
        clock: scene.clock.clone(),
        key: format!("companion/{ENVIRONMENT}"),
        advance_ms: 5_000,
        on_write: false,
        fired: Arc::clone(&fired),
    });
    let slow_provider = T3Server::with(
        crate::Config {
            secrets: advancing,
            ..provider.inner().config.clone()
        },
        provider.inner().timing,
        provider.inner().uid,
        Arc::clone(&provider.inner().sockets),
    );
    let mcp_before = asked(&scene, "/mcp").len();
    let oauth_before = asked(&scene, "/oauth/mcp/register").len();
    let argv_before = scene.argv().len();
    assert_eq!(
        slow_provider.list_access().await,
        Err(CompanionError::NotConnected)
    );
    assert_eq!(
        fired.load(Ordering::SeqCst),
        1,
        "cold primary read hook must have fired and crossed expiry"
    );
    assert_eq!(asked(&scene, "/mcp").len(), mcp_before, "zero MCP probes");
    assert_eq!(
        asked(&scene, "/oauth/mcp/register").len(),
        oauth_before,
        "zero OAuth calls"
    );
    assert_eq!(scene.argv().len(), argv_before, "zero CLI calls");

    // 2. Primary expires during a succeeding MCP standing probe (both initialize
    //    and notifications/initialized complete): renewal must not start.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 32 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued 32d list");
    let primary_exp = scene.record().expect("primary")["expiresAtMs"]
        .as_u64()
        .expect("primary expiresAtMs");
    scene.clock.set(primary_exp - 1_000);
    let clock = scene.clock.clone();
    let seen_methods: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen_cb = Arc::clone(&seen_methods);
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        if req.path() == "/mcp" {
            let method = sent(req)["method"].as_str().unwrap_or_default().to_owned();
            lock(&seen_cb).push(method.clone());
            if method == "initialize" {
                return in_session(echo_id(
                    Resp::json(200, &body("mcp-initialize")),
                    &sent(req)["id"],
                ));
            }
            if method == "notifications/initialized" {
                clock.advance(5_000);
                return Resp::empty(202);
            }
        }
        others(req)
    });
    let oauth_before = asked(&scene, "/oauth/mcp/register").len();
    let argv_before = scene.argv().len();
    assert_eq!(
        provider.list_access().await,
        Err(CompanionError::NotConnected)
    );
    assert_eq!(
        *lock(&seen_methods),
        vec!["initialize", "notifications/initialized"],
        "standing probe must complete both initialize and notifications/initialized"
    );
    assert_eq!(
        asked(&scene, "/oauth/mcp/register").len(),
        oauth_before,
        "zero OAuth calls after primary expired during probe"
    );
    assert_eq!(
        scene.argv().len(),
        argv_before,
        "zero CLI calls after primary expired during probe"
    );

    // 3. List expires during a failing (inconclusive) MCP standing probe: never returns Holds.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued 5d list");
    scene.clock.advance(5 * day - 1_000);
    let clock = scene.clock.clone();
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        if req.path() == "/mcp" && sent(req)["method"] == "initialize" {
            clock.advance(5_000);
            return Resp::empty(500);
        }
        others(req)
    });
    assert!(
        matches!(
            provider.list_access().await,
            Err(CompanionError::Refused(_))
        ),
        "expired list during inconclusive probe must never return ListAccess::Holds"
    );

    // 4. List expires while `settle_again` cleans up an owed session after an
    //    inconclusive probe: revocation runs, pairing does not, and the caller
    //    reports expiry rather than returning a stale provisional `Holds`.
    let (scene, provider, said) = linked().await;
    lock(&said).expires_in = 5 * 24 * 60 * 60;
    provider.issue_list().await.expect("issued 5d list");
    let list_key = format!("companion/{ENVIRONMENT}/list");
    let mut rec = kept(&scene).expect("kept");
    rec["owed"] =
        json!([{ "sessionId": "owed-during-cleanup", "expiresAtMs": at(fake::NOW) + 20 * day }]);
    scene
        .secrets
        .set(&list_key, &rec.to_string())
        .expect("store owed");
    scene.clock.advance(5 * day - 500);
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        if req.path() == "/mcp" && sent(req)["method"] == "initialize" {
            return Resp::empty(503);
        }
        others(req)
    });
    let write_fired = Arc::new(AtomicUsize::new(0));
    let advancing_write = Arc::new(AdvancingSecrets {
        inner: Arc::clone(&scene.secrets),
        clock: scene.clock.clone(),
        key: list_key,
        advance_ms: 2_000,
        on_write: true,
        fired: Arc::clone(&write_fired),
    });
    let reopened = T3Server::with(
        crate::Config {
            secrets: advancing_write,
            ..provider.inner().config.clone()
        },
        provider.inner().timing,
        provider.inner().uid,
        Arc::clone(&provider.inner().sockets),
    );
    let argv_before = scene.argv().len();
    assert!(
        matches!(
            reopened.list_access().await,
            Err(CompanionError::Refused(_))
        ),
        "list expiring during debt cleanup must report expiry, never stale Holds"
    );
    assert_eq!(
        write_fired.load(Ordering::SeqCst),
        1,
        "cleanup write hook must have fired and crossed list expiry"
    );
    let ran = &scene.argv()[argv_before..];
    assert!(
        ran.contains(&revoke_argv(&scene, "owed-during-cleanup")),
        "owed session revoked during cleanup: {ran:?}"
    );
    assert!(
        !ran.contains(&pairing_argv(&scene)),
        "no pairing issued during cleanup fallback: {ran:?}"
    );
}

/// Core-S7: malformed scopes arrays, missing pairing credentials, and zero or
/// missing token lifetimes are rejected and cleaned up without replacing a live grant.
#[tokio::test]
async fn malformed_issuance_replies_are_rejected_and_cleaned_up() {
    // 1. `scopes` containing a non-string (`null`) alongside `orchestration:read`.
    let (scene, provider, _) = linked().await;
    let bad_scopes = json!({
        "id": "pair-bad-scope",
        "credential": "BADSCOPESCODE",
        "scopes": ["orchestration:read", null],
    });
    scene.cli_says("pairing", &bad_scopes.to_string(), 0);
    assert_eq!(provider.issue_list().await, Err(CompanionError::Protocol));
    assert!(
        scene.argv().iter().any(|a| a.starts_with(&[
            "auth".into(),
            "pairing".into(),
            "revoke".into(),
            "pair-bad-scope".into()
        ])),
        "malformed scopes pairing must be unpaired: {:?}",
        scene.argv()
    );
    assert_eq!(kept(&scene), None);

    // 2. Valid pairing `id` with missing `credential` -> still unpaired.
    let (scene, provider, _) = linked().await;
    let missing_cred = json!({
        "id": "pair-no-cred",
        "scopes": ["orchestration:read"],
    });
    scene.cli_says("pairing", &missing_cred.to_string(), 0);
    assert_eq!(provider.issue_list().await, Err(CompanionError::Protocol));
    assert!(
        scene.argv().iter().any(|a| a.starts_with(&[
            "auth".into(),
            "pairing".into(),
            "revoke".into(),
            "pair-no-cred".into()
        ])),
        "missing credential pairing must be unpaired: {:?}",
        scene.argv()
    );

    // 3. Zero `expires_in` during renewal: rejected, session revoked by id,
    //    and the existing working list grant stays intact.
    let (scene, provider, said) = listing().await;
    let day = 24 * 60 * 60 * 1000;
    let expires_at_ms = at(fake::NOW) + 30 * day;
    lock(&said).session = "list-session-zero".to_owned();
    lock(&said).expires_in = 0;
    scene.clock.advance(28 * day);
    assert_eq!(
        provider.list_access().await,
        Ok(ListAccess::Holds { expires_at_ms }),
        "working grant holds when zero-lifetime renewal is rejected"
    );
    assert!(
        scene
            .argv()
            .contains(&revoke_argv(&scene, "list-session-zero")),
        "zero-lifetime session must be revoked by session id: {:?}",
        scene.argv()
    );
    assert_eq!(
        kept(&scene).expect("kept")["sessionId"],
        LIST_SESSION,
        "previous session must not be replaced by an immediately expired token"
    );

    // 4. Missing `expires_in` with failed CLI revoke: previous grant survives,
    //    unusable session is recorded as owed with a conservative bound, and
    //    is retried and settled once revoke recovers.
    let (scene, provider, said) = listing().await;
    let expires_at_ms = at(fake::NOW) + 30 * day;
    let active = json!([{ "sessionId": "list-session-missing" }]).to_string();
    scene.cli_says("list", &active, 0);
    scene.cli_says("revoke", "", 1);
    lock(&said).session = "list-session-missing".to_owned();
    lock(&said).omit_expires_in = true;
    scene.clock.advance(28 * day);
    assert_eq!(
        provider.list_access().await,
        Ok(ListAccess::Holds { expires_at_ms }),
        "working grant holds when missing-lifetime renewal is rejected"
    );
    let stored = kept(&scene).expect("kept");
    assert_eq!(stored["sessionId"], LIST_SESSION);
    let owed = stored["owed"].as_array().expect("owed");
    assert_eq!(owed.len(), 1);
    assert_eq!(owed[0]["sessionId"], "list-session-missing");
    assert!(
        owed[0]["expiresAtMs"].as_u64().unwrap_or(0) > at(fake::NOW) + 28 * day,
        "owed entry carries a conservative future lifetime bound"
    );
    // Once revoke recovers, a later check (outside the 10-min renewal backoff)
    // settles the owed session cleanly.
    scene.cli_says("revoke", "", 0);
    scene.clock.advance(60 * 1000);
    assert_eq!(
        provider.list_access().await,
        Ok(ListAccess::Holds { expires_at_ms })
    );
    assert!(
        kept(&scene).expect("kept")["owed"]
            .as_array()
            .expect("owed")
            .is_empty(),
        "owed unusable session settled on retry"
    );
}

/// Core-S8: MCP calls allocate unique JSON-RPC request IDs across overlapping
/// calls and reject mismatched response IDs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_request_ids_are_unique_and_verified() {
    let (scene, provider, _said) = listing().await;
    let seen_ids: Arc<Mutex<Vec<u64>>> = Arc::default();
    let seen_cb = Arc::clone(&seen_ids);
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        if req.path() != "/mcp" {
            return others(req);
        }
        let body_json = sent(req);
        let id = body_json["id"].clone();
        if let Some(n) = id.as_u64() {
            lock(&seen_cb).push(n);
        }
        if body_json["method"] == "initialize" {
            return in_session(echo_id(Resp::json(200, &body("mcp-initialize")), &id));
        }
        let Some((name, arguments)) = called(req) else {
            return Resp::empty(202);
        };
        let resp = match name.as_str() {
            "t3_environment_links" => Resp::recorded("mcp-links"),
            "t3_project_list" => Resp::recorded("mcp-project-list"),
            _ if arguments.get("statuses").is_some() => Resp::recorded("mcp-thread-list-live"),
            _ => Resp::recorded("mcp-thread-list"),
        };
        echo_id(resp, &id)
    });

    // Establish session, then run overlapping MCP calls.
    provider.links().await.expect("init + links");
    let (r1, r2, r3) = tokio::join!(
        provider.links(),
        provider.linked_threads(BIRCH, true),
        provider.linked_threads(BIRCH, false),
    );
    r1.expect("links");
    r2.expect("live");
    r3.expect("whole");

    let ids = lock(&seen_ids).clone();
    let unique: std::collections::BTreeSet<u64> = ids.iter().copied().collect();
    assert!(
        ids.len() >= 5,
        "expected initialize + multiple tool calls: {ids:?}"
    );
    assert_eq!(
        ids.len(),
        unique.len(),
        "every MCP request ID must be unique: {ids:?}"
    );

    // Mismatched response ID is rejected as a protocol error.
    let others = fake::replay_http_of(None);
    scene.server.on_http(move |req| {
        if req.path() != "/mcp" {
            return others(req);
        }
        if called(req).is_some() {
            let mut wrong = body("mcp-links");
            wrong["id"] = json!(999_999);
            return Resp::json(200, &wrong);
        }
        Resp::empty(202)
    });
    assert_eq!(provider.links().await, Err(CompanionError::Protocol));
}
