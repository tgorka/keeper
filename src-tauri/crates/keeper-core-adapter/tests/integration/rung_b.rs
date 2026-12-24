//! Socket rung B over a real `Hq` on real local replicas (link down), behind
//! keeper's wire dispatcher:
//!
//! - reads: `sessions.members`, `sessions.drives`, `sessions.approvals`,
//!   `sessions.mention_preview`, `agents.list`, `agents.grants`, `hq.status`
//!   answer the listed domain alone, and none moves the read point or writes
//!   a commit (123.8's AC10 check, again after 1 s);
//! - writes: `sessions.rename`, `sessions.archive`, `sessions.settings`,
//!   `sessions.new`, `agents.revoke_grant` are refused under `refuse`,
//!   refused `no_proposal_form` under `propose` with nothing written, and
//!   done as the person under `apply`; each reaches only a session (or a
//!   grant) this device holds in the listed domain, `sessions.new` only an
//!   agent of that domain, and `sessions.settings` never switches a tool on.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::support;

use std::sync::Arc;
use std::time::Duration;

use keeper_hq_client::vocabulary::person_agent_key;
use keeper_ports::RowOp;
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError, WriteMode};
use serde_json::{json, Value};
use support::{
    actor, compose, days_ago, message, session, target, ticked, upsert, world, DirVaults, TestHost,
    World, ANA, NEURADRIVE, NIXIE, TGDRIVE,
};

/// An agent only `neuradrive`'s directory names.
const TOLA: &str = "tola";

async fn call(d: &WireDispatcher, id: &str, input: Value) -> Result<Value, OpError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call_id = NEXT
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .to_string();
    d.call(Door::Cli, &call_id, id, input).await
}

async fn setup() -> (World, Arc<TestHost>, WireDispatcher) {
    let world = world().await;
    let host = TestHost::new(&[TGDRIVE]);
    let (_, dispatcher) = compose(
        &world,
        Arc::new(DirVaults { vaults: Vec::new() }),
        Arc::clone(&host),
    );
    (world, host, dispatcher)
}

/// Nixie's profile in `database`: the tools, models, efforts and drives it
/// offers.
fn profile(database: &str) -> RowOp {
    upsert(
        "agent_profiles",
        json!({"id": "nixie.box", "actor_id": NIXIE, "name": "Nixie", "description": "d",
               "avatar_blob": null, "definition_hash": "h", "image_digest": "i",
               "started_at_ms": 1, "dir": database,
               "tools": "[\"web_search\",\"run\"]",
               "models": "[\"m-small\",\"m-large\"]", "default_model": "m-small",
               "efforts": "[\"low\",\"high\"]", "default_effort": "low",
               "drives": "[\"tgdrive\",\"neuradrive\"]",
               "author_actor": NIXIE, "author_client": "nixie.box"}),
    )
}

/// A pending request of `session`'s agent.
fn approval(id: &str, session: &str) -> Vec<RowOp> {
    let at = days_ago(0) - 30_000;
    let page =
        keeper_hq_client::sessions::page_key(session, &keeper_hq_client::sessions::month(at));
    vec![
        upsert(
            "tool_calls",
            json!({"id": format!("call-{id}"), "session_id": session, "page_key": page,
                   "turn_id": "t", "name": "run", "args": "{\"cmd\":\"ls\"}",
                   "status": "parked", "result": null, "result_blob": null,
                   "started_at_ms": at, "ended_at_ms": null, "created_at_ms": at,
                   "author_actor": NIXIE, "author_client": "nixie.box"}),
        ),
        upsert(
            "approvals",
            json!({"id": id, "session_id": session, "page_key": page,
                   "tool_call_id": format!("call-{id}"), "tier": "T2",
                   "binding_digest": format!("digest-{id}"), "summary": "a request",
                   "approvers": serde_json::to_string(&[ANA]).expect("json"),
                   "state": "pending", "decided_by_actor": null, "decided_by_client": null,
                   "consumed_by_client": null, "grant_id": null,
                   "expires_at_ms": at + 3_600_000,
                   "created_at_ms": at, "author_actor": NIXIE, "author_client": "nixie.box"}),
        ),
    ]
}

/// Ana's standing grant `id` to `agent`.
fn grant(id: &str, agent: &str) -> RowOp {
    upsert(
        "standing_grants",
        json!({"id": id, "person_agent_key": person_agent_key(ANA, agent),
               "person_actor": ANA, "agent_actor": agent, "session_id": null,
               "tool": "run", "args_match": "{\"cmd\":\"ls\"}", "max_tier": "T2",
               "expires_at_ms": null, "revoked_at_ms": null, "granted_by_client": "dev1",
               "created_at_ms": days_ago(1), "author_actor": ANA, "author_client": "dev1"}),
    )
}

/// tgdrive: session `s` (an unread answer, tgdrive ticked, an approval),
/// Nixie's profile and Ana's grant `g1`; neuradrive: session `theirs` (an
/// approval), Tola, Nixie's profile and grant `g2`.
fn seed(world: &World) -> i64 {
    let at = days_ago(0) - 100_000;
    let mut ops = session("s", at, Some(at));
    ops.push(message("q", "s", false, at));
    ops.push(message("a", "s", true, at + 10_000));
    ops.push(ticked("s", &[TGDRIVE], at));
    ops.push(profile(TGDRIVE));
    // The server writes a session's settings row with it.
    ops.push(upsert(
        "session_settings",
        json!({"session_id": "s", "model": null, "effort": null, "updated_at_ms": at,
               "author_actor": NIXIE, "author_client": "nixie.box"}),
    ));
    ops.push(grant("g1", NIXIE));
    ops.extend(approval("ap1", "s"));
    world.write(TGDRIVE, ops);
    let mut theirs = session("theirs", at, None);
    theirs.push(actor(TOLA, "agent", "Tola", NEURADRIVE));
    theirs.push(profile(NEURADRIVE));
    theirs.push(grant("g2", NIXIE));
    theirs.extend(approval("ap2", "theirs"));
    world.write(NEURADRIVE, theirs);
    at
}

fn outboxes(world: &World) -> [usize; 2] {
    [TGDRIVE, NEURADRIVE].map(|database| world.marks(database, "s").1)
}

/// [`seed`], then wait until each replica's published state counts its two
/// commits (the directory's and the seed's).
async fn seeded(world: &World) {
    seed(world);
    for database in [TGDRIVE, NEURADRIVE] {
        world.outbox_at(database, 2).await;
    }
}

fn on(session: &str) -> Value {
    json!({"target": target(TGDRIVE), "session": session})
}

fn of(answer: &Value, list: &str, key: &str) -> Vec<String> {
    answer[list]
        .as_array()
        .expect("a list")
        .iter()
        .map(|item| item[key].as_str().expect("a string").to_owned())
        .collect()
}

// ------------------------------------------------------------------- reads

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_rung_b_read_moves_the_read_point_or_writes_a_commit() {
    let (world, _host, d) = setup().await;
    seeded(&world).await;
    let before = (world.marks(TGDRIVE, "s"), outboxes(&world));
    assert!(!before.0 .0.is_null(), "a read point to keep");
    let domain = json!({"target": target(TGDRIVE)});
    let reads = [
        ("sessions.members", on("s")),
        ("sessions.drives", on("s")),
        ("sessions.approvals", domain.clone()),
        (
            "sessions.mention_preview",
            json!({"target": target(TGDRIVE), "session": "s", "before": "@ni"}),
        ),
        ("agents.list", domain.clone()),
        ("agents.grants", domain.clone()),
        ("hq.status", domain),
    ];
    for (id, input) in reads {
        call(&d, id, input).await.expect(id);
        assert_eq!(
            (world.marks(TGDRIVE, "s"), outboxes(&world)),
            before,
            "{id}"
        );
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(
        (world.marks(TGDRIVE, "s"), outboxes(&world)),
        before,
        "after one second"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn members_and_drives_are_a_held_session_s_and_no_other() {
    let (world, _host, d) = setup().await;
    seeded(&world).await;
    let members = call(&d, "sessions.members", on("s"))
        .await
        .expect("members");
    assert_eq!(members["owner"], true);
    assert_eq!(members["members"][0]["actor"], ANA);
    assert_eq!(members["members"][0]["role"], "owner");
    assert_eq!(members["members"][0]["me"], true);

    let drives = call(&d, "sessions.drives", on("s")).await.expect("drives");
    assert_eq!(drives["changeable"], true);
    let ticked: Vec<&str> = drives["drives"]
        .as_array()
        .expect("drives")
        .iter()
        .filter(|d| d["ticked"] == true)
        .map(|d| d["name"].as_str().expect("name"))
        .collect();
    assert_eq!(ticked, vec![TGDRIVE]);

    // Another domain's session, and an unknown one: NOT_FOUND.
    for id in ["sessions.members", "sessions.drives"] {
        for session in ["theirs", "nope"] {
            let error = call(&d, id, on(session)).await.expect_err(session);
            assert_eq!(error.code, ErrorCode::NotFound, "{id} {session}");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drives_without_control_are_the_ticked_ones_own_domain_included() {
    let (world, _host, d) = setup().await;
    let at = days_ago(1);
    // No profile says what Nixie reads: the person has no control.
    let mut ops = session("s", at, None);
    ops.push(ticked("s", &[TGDRIVE, NEURADRIVE], at));
    world.write(TGDRIVE, ops);
    let drives = call(&d, "sessions.drives", on("s")).await.expect("drives");
    assert_eq!(drives["changeable"], false);
    assert_eq!(of(&drives, "drives", "name"), vec![TGDRIVE, NEURADRIVE]);
}

/// Nixie's profile in `tgdrive`, offering `drives` alone.
fn offering(drives: &[&str]) -> RowOp {
    upsert(
        "agent_profiles",
        json!({"id": "nixie.box", "actor_id": NIXIE, "name": "Nixie", "description": "d",
               "avatar_blob": null, "definition_hash": "h", "image_digest": "i",
               "started_at_ms": 1, "dir": TGDRIVE,
               "tools": "[]", "models": "[]", "default_model": null,
               "efforts": "[]", "default_effort": null,
               "drives": serde_json::to_string(drives).expect("json"),
               "author_actor": NIXIE, "author_client": "nixie.box"}),
    )
}

/// Two domains held, `tgdrive` listed: `neuradrive` is named only when
/// `tgdrive`'s own agent offers it, and its directory never says who cannot
/// read it (H1).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn drives_name_no_unlisted_domain_and_judge_by_no_other_directory() {
    let (world, _host, d) = setup().await;
    let at = days_ago(1);
    let mut ops = session("s", at, None);
    ops.push(ticked("s", &[TGDRIVE], at));
    ops.push(offering(&[TGDRIVE]));
    world.write(TGDRIVE, ops);
    let drives = call(&d, "sessions.drives", on("s")).await.expect("drives");
    assert_eq!(drives["changeable"], true);
    assert_eq!(of(&drives, "drives", "name"), vec![TGDRIVE]);
    assert!(
        !drives.to_string().contains(NEURADRIVE),
        "an unticked, unoffered, unlisted domain is not named: {drives}"
    );

    // Offered here, and Ben reads tgdrive and not neuradrive: neuradrive is
    // named, and nothing is judged from neuradrive's directory.
    world.write(
        TGDRIVE,
        vec![
            actor("ben", "person", "Ben", TGDRIVE),
            offering(&[TGDRIVE, NEURADRIVE]),
        ],
    );
    let drives = call(&d, "sessions.drives", on("s")).await.expect("drives");
    let neuradrive = drives["drives"]
        .as_array()
        .expect("drives")
        .iter()
        .find(|d| d["name"] == NEURADRIVE)
        .unwrap_or_else(|| panic!("tgdrive's agent offers it: {drives}"));
    assert_eq!(neuradrive["ticked"], false);
    assert_eq!(neuradrive.get("reason"), None, "{drives}");
    assert!(!drives.to_string().contains("Ben"), "{drives}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approvals_are_the_listed_domain_s_and_a_session_narrows_them() {
    let (world, _host, d) = setup().await;
    seeded(&world).await;
    world.write(TGDRIVE, session("t", days_ago(1), None));
    world.write(TGDRIVE, approval("ap3", "t"));
    let all = call(&d, "sessions.approvals", json!({"target": target(TGDRIVE)}))
        .await
        .expect("approvals");
    let mut ids = of(&all, "approvals", "id");
    ids.sort();
    assert_eq!(ids, vec!["ap1", "ap3"], "never neuradrive's ap2");
    assert_eq!(all["approvals"][0]["state"], "pending");
    let one = call(&d, "sessions.approvals", on("s")).await.expect("one");
    assert_eq!(of(&one, "approvals", "id"), vec!["ap1"]);
    let error = call(&d, "sessions.approvals", on("theirs"))
        .await
        .expect_err("another domain's session");
    assert_eq!(error.code, ErrorCode::NotFound);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mention_preview_offers_the_domain_s_other_agents_of_a_held_session() {
    let (world, _host, d) = setup().await;
    seeded(&world).await;
    world.write(TGDRIVE, vec![actor("tor", "agent", "Tor", TGDRIVE)]);
    let input = |session: &str| json!({"target": target(TGDRIVE), "session": session, "before": "@to", "after": ""});
    let preview = call(&d, "sessions.mention_preview", input("s"))
        .await
        .expect("preview");
    assert_eq!(preview["token"], "@to");
    // tola is neuradrive's: never offered here.
    assert_eq!(of(&preview, "rows", "key"), vec!["tor"]);
    for session in ["theirs", "nope"] {
        let error = call(&d, "sessions.mention_preview", input(session))
            .await
            .expect_err(session);
        assert_eq!(error.code, ErrorCode::NotFound, "{session}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agents_and_grants_are_the_listed_domain_s() {
    let (world, _host, d) = setup().await;
    seeded(&world).await;
    let domain = json!({"target": target(TGDRIVE)});
    let agents = call(&d, "agents.list", domain.clone())
        .await
        .expect("agents");
    assert_eq!(of(&agents, "agents", "agent"), vec![NIXIE], "never tola");
    assert_eq!(agents["agents"][0]["name"], "Nixie");
    let grants = call(&d, "agents.grants", domain).await.expect("grants");
    assert_eq!(of(&grants, "grants", "id"), vec!["g1"], "never g2");
    assert_eq!(grants["grants"][0]["can_revoke"], true);

    // An unlisted domain is NOT_FOUND.
    let neura = json!({"target": target(NEURADRIVE)});
    for id in ["agents.list", "agents.grants", "hq.status"] {
        let error = call(&d, id, neura.clone()).await.expect_err(id);
        assert_eq!(error.code, ErrorCode::NotFound, "{id}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_names_the_listed_domain_s_database_alone() {
    let (_world, _host, d) = setup().await;
    let status = call(&d, "hq.status", json!({"target": target(TGDRIVE)}))
        .await
        .expect("status");
    assert_eq!(status["phase"], "paired");
    assert_eq!(status["database"]["name"], TGDRIVE);
    assert!(
        !status.to_string().contains(NEURADRIVE),
        "another database is not named: {status}"
    );
    let other = json!({"target": {"server": "http://127.0.0.1:10", "domain": TGDRIVE}});
    let error = call(&d, "hq.status", other)
        .await
        .expect_err("other server");
    assert_eq!(error.code, ErrorCode::NotFound);
}

/// With no address set, the server row's line counts the listed domain's
/// waiting changes alone, not another held domain's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn status_counts_the_listed_domain_s_waiting_changes_alone() {
    let (world, _host, d) = setup().await;
    for n in 0..3 {
        let id = format!("p{n}");
        world.write(NEURADRIVE, vec![actor(&id, "person", "P", NEURADRIVE)]);
    }
    world.outbox_at(TGDRIVE, 1).await;
    world.outbox_at(NEURADRIVE, 4).await;
    world.hq.set_server("").await.expect("clears");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let status = world.hq.status().borrow().clone();
        let waiting = |name: &str| {
            status
                .databases
                .iter()
                .find(|db| db.name == name)
                .map(|db| db.waiting)
        };
        if waiting(TGDRIVE) == Some(1) && waiting(NEURADRIVE) == Some(4) {
            assert_eq!(status.waiting_here, 5, "{status:?}");
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "both held: {status:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let status = call(&d, "hq.status", json!({"target": target(TGDRIVE)}))
        .await
        .expect("status");
    assert_eq!(status["phase"], "noServer");
    let sentence = status["sentence"].as_str().expect("a sentence");
    assert!(
        sentence.ends_with(" 1 change waits on this device."),
        "{sentence}"
    );
    assert_eq!(status["database"]["waiting"], 1);
}

// ------------------------------------------------------------------ writes

/// Every rung B write, refused under `refuse` and refused
/// `no_proposal_form` under `propose`, with nothing written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_write_is_refused_until_apply_and_never_a_proposal() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    let writes = [
        (
            "sessions.rename",
            json!({"target": target(TGDRIVE), "session": "s", "title": "new title"}),
        ),
        (
            "sessions.archive",
            json!({"target": target(TGDRIVE), "session": "s", "archived": true}),
        ),
        (
            "sessions.settings",
            json!({"target": target(TGDRIVE), "session": "s",
                   "change": {"kind": "model", "model": "m-large"}}),
        ),
        (
            "sessions.new",
            json!({"target": target(TGDRIVE), "agent": NIXIE, "body": "hello"}),
        ),
        (
            "agents.revoke_grant",
            json!({"target": target(TGDRIVE), "grant": "g1"}),
        ),
    ];
    let before = outboxes(&world);
    for (mode, reason) in [
        (WriteMode::Refuse, "writes_refused"),
        (WriteMode::Propose, "no_proposal_form"),
    ] {
        host.set_writes(mode);
        for (id, input) in &writes {
            let error = call(&d, id, input.clone()).await.expect_err(id);
            assert_eq!(error.code, ErrorCode::Refused, "{id} {mode:?}");
            assert_eq!(error.reason, reason, "{id} {mode:?}");
        }
    }
    assert_eq!(outboxes(&world), before, "nothing written");
}

/// A write on a session this device does not hold in the listed domain —
/// another domain's, or none — is `NOT_FOUND`, and nothing is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn writes_reach_only_a_held_session_of_the_listed_domain() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    host.set_writes(WriteMode::Apply);
    let before = outboxes(&world);
    for session in ["theirs", "nope"] {
        let writes = [
            (
                "sessions.rename",
                json!({"target": target(TGDRIVE), "session": session, "title": "x"}),
            ),
            (
                "sessions.archive",
                json!({"target": target(TGDRIVE), "session": session, "archived": true}),
            ),
            (
                "sessions.settings",
                json!({"target": target(TGDRIVE), "session": session,
                       "change": {"kind": "reset"}}),
            ),
        ];
        for (id, input) in writes {
            let error = call(&d, id, input).await.expect_err(id);
            assert_eq!(error.code, ErrorCode::NotFound, "{id} {session}");
        }
    }
    // A grant of another domain, or none.
    for grant in ["g2", "nope"] {
        let error = call(
            &d,
            "agents.revoke_grant",
            json!({"target": target(TGDRIVE), "grant": grant}),
        )
        .await
        .expect_err(grant);
        assert_eq!(error.code, ErrorCode::NotFound, "{grant}");
    }
    assert_eq!(outboxes(&world), before, "nothing written");
}

fn row(world: &World, database: &str, sql: &str) -> Value {
    world
        .source(database)
        .replica
        .query(sql, &[])
        .expect("read")
        .into_iter()
        .next()
        .map_or(Value::Null, Value::Object)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_and_archive_are_the_person_s_under_apply() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    host.set_writes(WriteMode::Apply);
    let renamed = call(
        &d,
        "sessions.rename",
        json!({"target": target(TGDRIVE), "session": "s", "title": "  the plan  "}),
    )
    .await
    .expect("rename");
    assert_eq!(
        renamed,
        json!({"session": "s", "title": "the plan", "archived": false})
    );
    assert_eq!(
        row(&world, TGDRIVE, "SELECT title FROM sessions WHERE id = 's'"),
        json!({"title": "the plan"})
    );
    for title in ["   ", &"x".repeat(201)] {
        let error = call(
            &d,
            "sessions.rename",
            json!({"target": target(TGDRIVE), "session": "s", "title": title}),
        )
        .await
        .expect_err("not a title");
        assert_eq!(error.code, ErrorCode::InvalidArgument);
    }

    let archived = call(
        &d,
        "sessions.archive",
        json!({"target": target(TGDRIVE), "session": "s", "archived": true}),
    )
    .await
    .expect("archive");
    assert_eq!(archived["archived"], true);
    let flag = row(
        &world,
        TGDRIVE,
        "SELECT archived FROM sessions WHERE id = 's'",
    );
    assert!(
        flag["archived"] == json!(true) || flag["archived"] == json!(1),
        "{flag}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn settings_change_model_effort_and_switch_a_tool_off_never_on() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    world.complete_window(TGDRIVE, "s");
    host.set_writes(WriteMode::Apply);
    let settings =
        |change: Value| json!({"target": target(TGDRIVE), "session": "s", "change": change});
    let model = call(
        &d,
        "sessions.settings",
        settings(json!({"kind": "model", "model": "m-large"})),
    )
    .await
    .expect("model");
    assert_eq!(model["model"], "m-large");
    let effort = call(
        &d,
        "sessions.settings",
        settings(json!({"kind": "effort", "effort": "high"})),
    )
    .await
    .expect("effort");
    assert_eq!(effort["effort"], "high");
    assert_eq!(
        row(
            &world,
            TGDRIVE,
            "SELECT model, effort FROM session_settings WHERE session_id = 's'"
        ),
        json!({"model": "m-large", "effort": "high"})
    );
    let bad = call(
        &d,
        "sessions.settings",
        settings(json!({"kind": "effort", "effort": "huge"})),
    )
    .await
    .expect_err("no such effort");
    assert_eq!(bad.code, ErrorCode::InvalidArgument);

    call(
        &d,
        "sessions.settings",
        settings(json!({"kind": "tool", "name": "web_search", "on": false})),
    )
    .await
    .expect("tool off");
    let off = || {
        row(
            &world,
            TGDRIVE,
            "SELECT tools_off FROM session_tool_switches WHERE session_id = 's'",
        )
    };
    assert_eq!(off(), json!({"tools_off": "[\"web_search\"]"}));

    // Switching it back on widens what the agent may do: refused in every
    // mode, and nothing is written.
    world.outbox_at(TGDRIVE, 5).await;
    let before = outboxes(&world);
    let on = call(
        &d,
        "sessions.settings",
        settings(json!({"kind": "tool", "name": "web_search", "on": true})),
    )
    .await
    .expect_err("tool on");
    assert_eq!(on.code, ErrorCode::Refused);
    assert_eq!(on.reason, "widens_tools");
    assert_eq!(off(), json!({"tools_off": "[\"web_search\"]"}));
    assert_eq!(outboxes(&world), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_opens_a_session_with_an_agent_of_the_domain_alone() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    host.set_writes(WriteMode::Apply);
    let before = outboxes(&world);
    // tola is neuradrive's; nobody is no agent.
    for agent in [TOLA, "nobody", ANA] {
        let error = call(
            &d,
            "sessions.new",
            json!({"target": target(TGDRIVE), "agent": agent, "body": "hi"}),
        )
        .await
        .expect_err(agent);
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{agent}");
    }
    assert_eq!(outboxes(&world), before, "nothing written");

    let made = call(
        &d,
        "sessions.new",
        json!({"target": target(TGDRIVE), "agent": NIXIE, "body": "start the plan",
               "title": "Plan", "model": "m-large"}),
    )
    .await
    .expect("new");
    assert_eq!(made["sent"], true);
    let id = made["session"].as_str().expect("an id").to_owned();
    let sql =
        format!("SELECT title, agent_actor, created_by_actor FROM sessions WHERE id = '{id}'");
    assert_eq!(
        row(&world, TGDRIVE, &sql),
        json!({"title": "Plan", "agent_actor": NIXIE, "created_by_actor": ANA})
    );
    let sql = format!("SELECT body, author_actor FROM messages WHERE session_id = '{id}'");
    assert_eq!(
        row(&world, TGDRIVE, &sql),
        json!({"body": "start the plan", "author_actor": ANA})
    );
    let sql = format!("SELECT model FROM session_settings WHERE session_id = '{id}'");
    assert_eq!(row(&world, TGDRIVE, &sql), json!({"model": "m-large"}));
    assert_eq!(
        row(
            &world,
            NEURADRIVE,
            &format!("SELECT id FROM sessions WHERE id = '{id}'")
        ),
        Value::Null
    );
}

/// A title the replica refuses after the session was opened: the call
/// answers the session, says why the title was not written, and opens no
/// second one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_with_a_refused_title_answers_the_one_session_it_opened() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    host.set_writes(WriteMode::Apply);
    world.refuse_next_superseding();
    let made = call(
        &d,
        "sessions.new",
        json!({"target": target(TGDRIVE), "agent": NIXIE, "body": "start",
               "title": "Plan"}),
    )
    .await
    .expect("the session is opened and answered");
    assert_eq!(made["sent"], true);
    assert!(
        made["title_refused"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{made}"
    );
    let id = made["session"].as_str().expect("an id");
    assert_eq!(
        row(
            &world,
            TGDRIVE,
            &format!("SELECT title FROM sessions WHERE id = '{id}'")
        ),
        // The first message's title, not the one asked for.
        json!({"title": "start"})
    );
    assert_eq!(
        row(
            &world,
            TGDRIVE,
            "SELECT COUNT(*) AS n FROM sessions WHERE id <> 's'"
        ),
        json!({"n": 1})
    );

    // A title that is written is not mentioned.
    let made = call(
        &d,
        "sessions.new",
        json!({"target": target(TGDRIVE), "agent": NIXIE, "body": "again",
               "title": "Plan"}),
    )
    .await
    .expect("new");
    assert_eq!(made.get("title_refused"), None, "{made}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revoke_grant_revokes_the_domain_s_grant_once() {
    let (world, host, d) = setup().await;
    seeded(&world).await;
    host.set_writes(WriteMode::Apply);
    let input = json!({"target": target(TGDRIVE), "grant": "g1"});
    let revoked = call(&d, "agents.revoke_grant", input.clone())
        .await
        .expect("revoke");
    assert_eq!(revoked, json!({"grant": "g1", "revoked": true}));
    let g1 = row(
        &world,
        TGDRIVE,
        "SELECT revoked_at_ms FROM standing_grants WHERE id = 'g1'",
    );
    assert!(g1["revoked_at_ms"].is_i64(), "{g1}");
    let g2 = row(
        &world,
        NEURADRIVE,
        "SELECT revoked_at_ms FROM standing_grants WHERE id = 'g2'",
    );
    assert_eq!(g2, json!({"revoked_at_ms": null}), "neuradrive's untouched");
    let again = call(&d, "agents.revoke_grant", input)
        .await
        .expect_err("revoked already");
    assert_eq!(again.code, ErrorCode::Refused);
    assert_eq!(again.reason, "not_revocable");
}
