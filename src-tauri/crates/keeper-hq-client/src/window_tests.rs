//! The Agents window over real on-disk replicas, seeded through `mutate`
//! with no server: the list of two databases, the attention fold, a
//! message's turn state, the windows an archive shrinks (an outbox-pinned
//! row surviving it), new sessions and their database, and decisions.

use std::collections::HashMap;
use std::sync::Arc;

use serde_json::{json, Value};

use crate::approvals::{self, AgentApprovalStateVm, AgentDecisionStateVm};
use crate::sessions::AgentAttentionVm;
use crate::sessions::{self, object};
use crate::timeline::{self, AgentMessageStateVm, Opened};
use keeper_ports::Source;
use keeper_ports::{ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;

const ANA: &str = "ana";
const BEN: &str = "ben";
const NIXIE: &str = "nixie";
const STEWARD: &str = "steward";

struct World {
    _dir: tempfile::TempDir,
    alpha: Source,
    beta: Source,
}

fn open(dir: &std::path::Path, database: &str) -> Source {
    let replica = SyncularReplica::open(ReplicaSpec {
        database: database.to_owned(),
        path: dir.join(format!("{database}.sqlite")),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens");
    Source {
        database: database.to_owned(),
        replica: Arc::new(replica),
        actor: ANA.to_owned(),
        client: "dev1".to_owned(),
    }
}

fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: object(values),
        base_version: None,
    }
}

fn actor(id: &str, kind: &str, name: &str, dir: &str) -> RowOp {
    upsert(
        "actors",
        json!({"id": id, "kind": kind, "display_name": name, "family": null, "dir": dir,
               "created_at_ms": 1, "author_actor": "server", "author_client": "server"}),
    )
}

/// A session of `agent` with ana as its owner, active at `at`.
fn session(id: &str, agent: &str, at: i64, archived: bool, read_until: Option<i64>) -> Vec<RowOp> {
    vec![
        upsert(
            "sessions",
            json!({"id": id, "title": format!("about {id}"), "status": "open",
                   "agent_actor": agent, "created_by_actor": ANA, "created_by_client": "dev1",
                   "preferred_client": null, "parent_session": null, "invite": "[]",
                   "archived": archived, "heard_until": null, "created_at_ms": at,
                   "last_activity_ms": at, "author_actor": ANA, "author_client": "dev1"}),
        ),
        upsert(
            "session_members",
            json!({"id": format!("{id}/{ANA}"), "session_id": id, "actor_id": ANA,
                   "role": "owner", "reads_trace": true, "added_by_actor": ANA,
                   "added_at_ms": at, "read_until": read_until,
                   "author_actor": ANA, "author_client": "dev1"}),
        ),
    ]
}

fn message(
    id: &str,
    session: &str,
    role: &str,
    at: i64,
    turn: Option<&str>,
    metadata: Value,
) -> RowOp {
    let author = if role == "agent" { NIXIE } else { ANA };
    let client = if role == "agent" { "nixie.box" } else { "dev1" };
    upsert(
        "messages",
        json!({"id": id, "session_id": session,
               "page_key": sessions::page_key(session, &sessions::month(at)),
               "turn_id": turn, "role": role, "body": format!("body of {id}"),
               "body_blob": null,
               "metadata": if metadata.is_null() { Value::Null } else { Value::from(metadata.to_string()) },
               "created_at_ms": at, "author_actor": author, "author_client": client}),
    )
}

fn approval(id: &str, session: &str, at: i64, approvers: &[&str], with_call: bool) -> Vec<RowOp> {
    let page = sessions::page_key(session, &sessions::month(at));
    let mut ops = Vec::new();
    if with_call {
        ops.push(upsert(
            "tool_calls",
            json!({"id": format!("call-{id}"), "session_id": session, "page_key": page,
                   "turn_id": "t", "name": "run", "args": "{\"argv\":[\"ls\"]}",
                   "status": "parked", "result": null, "result_blob": null,
                   "started_at_ms": at, "ended_at_ms": null, "created_at_ms": at,
                   "author_actor": NIXIE, "author_client": "nixie.box"}),
        ));
    }
    ops.push(upsert(
        "approvals",
        json!({"id": id, "session_id": session, "page_key": page,
               "tool_call_id": format!("call-{id}"), "tier": "T2",
               "binding_digest": format!("digest-{id}"), "summary": "list files",
               "approvers": serde_json::to_string(approvers).expect("json"),
               "state": "pending", "decided_by_actor": null, "decided_by_client": null,
               "consumed_by_client": null, "expires_at_ms": at + 3_600_000,
               "created_at_ms": at, "author_actor": NIXIE, "author_client": "nixie.box"}),
    ));
    ops
}

fn world() -> World {
    let dir = tempfile::tempdir().expect("tempdir");
    let alpha = open(dir.path(), "alpha");
    let beta = open(dir.path(), "beta");
    alpha
        .replica
        .mutate(vec![
            actor(NIXIE, "agent", "Nixie", "alpha"),
            actor(STEWARD, "agent", "Steward", "alpha"),
            actor(ANA, "person", "Ana", "alpha"),
        ])
        .expect("alpha directory");
    beta.replica
        .mutate(vec![
            actor(NIXIE, "agent", "Nixie", "beta"),
            actor(ANA, "person", "Ana", "beta"),
        ])
        .expect("beta directory");
    World {
        _dir: dir,
        alpha,
        beta,
    }
}

fn now() -> i64 {
    sessions::now_ms()
}

/// Settle queued commits as a round would, at the replica file rather than
/// through a live server: each keeps its real commit id. A refused commit
/// leaves the outbox with its refusal and operations journalled; an accepted
/// one is journalled without its operations, as syncular journals one, and
/// lands in the server's copy (`_syncular_base_<table>`), so the row
/// outlives a restart. `title` picks the commits writing that title; `None`
/// settles every queued commit.
fn journal_session_writes(path: &std::path::Path, title: Option<&str>, refused: bool) {
    use syncular_client::api::{CommitOperation, CommitOperationOutcome, RejectionRecord};
    let mut conn = rusqlite::Connection::open(path).expect("opens outcome fixture");
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .expect("timeout");
    let queued: Vec<(String, String)> = conn
        .prepare(
            "SELECT commit_id, ops_json FROM _syncular_outbox WHERE ?1 IS NULL OR EXISTS \
             (SELECT 1 FROM json_each(ops_json) op WHERE json_extract(op.value, '$.table') = \
             'sessions' AND json_extract(op.value, '$.values.title') = ?1) ORDER BY seq",
        )
        .expect("outbox")
        .query_map([title], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("queued writes")
        .collect::<Result<_, _>>()
        .expect("rows");
    assert!(
        !queued.is_empty(),
        "the fixture must settle a real local commit"
    );
    let tx = conn.transaction().expect("transaction");
    for (commit, operations) in queued {
        let ops: Vec<CommitOperation> = serde_json::from_str(&operations).expect("wire operations");
        let results: Vec<_> = (0..ops.len())
            .map(|index| {
                let op_index = i32::try_from(index).expect("small fixture");
                if refused {
                    CommitOperationOutcome::Error {
                        rejection: RejectionRecord {
                            client_commit_id: commit.clone(),
                            op_index,
                            code: "hq.v3.not_member".to_owned(),
                            message: "You are no longer a member of this chat.".to_owned(),
                            retryable: false,
                            details: None,
                            operation: None,
                        },
                    }
                } else {
                    CommitOperationOutcome::Applied { op_index }
                }
            })
            .collect();
        tx.execute(
            "INSERT INTO _syncular_commit_outcomes(client_commit_id, status, recorded_at_ms, \
             results_json, operations_json) VALUES (?1, ?2, 1, ?3, ?4)",
            rusqlite::params![
                commit,
                if refused { "rejected" } else { "applied" },
                serde_json::to_string(&results).expect("results"),
                refused.then(|| serde_json::to_string(&ops).expect("operations"))
            ],
        )
        .expect("records server outcome");
        if !refused {
            for op in &ops {
                let (base, visible) = (format!("_syncular_base_{}", op.table), &op.table);
                tx.execute(
                    &format!(
                        "INSERT INTO {base} SELECT * FROM {visible} WHERE id = ?1 \
                         AND NOT EXISTS (SELECT 1 FROM {base} WHERE id = ?1)"
                    ),
                    [&op.row_id],
                )
                .expect("server copy of a created row");
                for column in op.values.iter().flat_map(|values| values.keys()) {
                    tx.execute(
                        &format!(
                            "UPDATE {base} SET \"{column}\" = (SELECT \"{column}\" FROM {visible} \
                             WHERE id = ?1) WHERE id = ?1"
                        ),
                        [&op.row_id],
                    )
                    .expect("server copy of a written column");
                }
            }
        }
        tx.execute(
            "DELETE FROM _syncular_outbox WHERE commit_id = ?1",
            [&commit],
        )
        .expect("settles outbox");
    }
    tx.commit().expect("durable outcome");
}

#[test]
fn a_later_refused_rename_survives_restart_and_an_accepted_retry_clears_it() {
    use sessions::AgentSessionTitleWriteVm as Write;
    let w = world();
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, 1, false, None))
        .expect("session");
    w.alpha
        .replica
        .mutate(session("dev1.2", NIXIE, 2, false, None))
        .expect("other session");
    let path = w._dir.path().join("alpha.sqlite");
    let vm = || {
        sessions::rows(&w.alpha, now())
            .into_iter()
            .find(|row| row.session_id == "dev1.1")
            .expect("row")
    };
    assert_eq!(
        vm().title_write,
        Write::Confirmed,
        "a chat whose creation waits has no rename waiting"
    );
    journal_session_writes(&path, None, false);
    assert_eq!(vm().title_write, Write::Confirmed);
    sessions::rename(&w.alpha, "dev1.1", "proposed after local success").expect("queued offline");
    assert_eq!(
        vm().title_write,
        Write::Pending,
        "local success is not server acceptance"
    );
    sessions::set_archived(&w.alpha, "dev1.1", true).expect("unrelated pending write");
    journal_session_writes(&path, Some("proposed after local success"), true);
    let expected = Write::Refused {
        title: "proposed after local success".to_owned(),
        sentence: "The server refused this rename: you are no longer a member of this chat."
            .to_owned(),
    };
    assert_eq!(
        vm().title_write,
        expected,
        "a later server refusal must reach the row VM: {:?}; {:?}",
        w.alpha
            .replica
            .row_writes("sessions", "dev1.1", Some("title")),
        w.alpha.replica.refused_commits("sessions")
    );
    assert_eq!(
        sessions::rows(&w.alpha, now())
            .into_iter()
            .find(|row| row.session_id == "dev1.2")
            .expect("other row")
            .title_write,
        Write::Confirmed,
        "another chat is unaffected"
    );
    w.alpha.replica.close();
    w.alpha.replica.join();
    let source = open(w._dir.path(), "alpha");
    let after_restart = || {
        sessions::rows(&source, now())
            .into_iter()
            .find(|row| row.session_id == "dev1.1")
            .expect("reopened row")
    };
    assert_eq!(
        after_restart().title_write,
        expected,
        "the file, not editor memory, retains the proposal"
    );
    sessions::rename(&source, "dev1.1", "proposed after local success").expect("retry queued");
    assert_eq!(
        after_restart().title_write,
        Write::Pending,
        "retry supersedes the standing refusal"
    );
    journal_session_writes(&path, Some("proposed after local success"), false);
    assert_eq!(
        after_restart().title_write,
        Write::Confirmed,
        "accepted retry clears refusal even while the archive write still waits"
    );
    assert!(
        !source
            .replica
            .row_writes("sessions", "dev1.1", None)
            .expect("all writes")
            .pending
            .is_empty(),
        "archive pending must not be reported as a pending rename"
    );
    source.replica.close();
    source.replica.join();
    let source = open(w._dir.path(), "alpha");
    assert_eq!(
        sessions::rows(&source, now())
            .into_iter()
            .find(|row| row.session_id == "dev1.1")
            .expect("row after acceptance")
            .title_write,
        Write::Confirmed,
        "the supersession and confirmation survive another restart"
    );
}

#[test]
fn the_newest_title_write_decides_and_an_older_refusal_never_outranks_it() {
    use sessions::AgentSessionTitleWriteVm as Write;
    let w = world();
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, 1, false, None))
        .expect("session");
    let path = w._dir.path().join("alpha.sqlite");
    journal_session_writes(&path, None, false);
    let row = |source: &Source| {
        sessions::rows(source, now())
            .into_iter()
            .find(|row| row.session_id == "dev1.1")
            .expect("row")
    };
    let refused = |title: &str| Write::Refused {
        title: title.to_owned(),
        sentence: "The server refused this rename: you are no longer a member of this chat."
            .to_owned(),
    };
    // Two renames inside one round trip: AAA still waits when BBB is written.
    sessions::rename(&w.alpha, "dev1.1", "AAA").expect("first rename queued");
    sessions::rename(&w.alpha, "dev1.1", "BBB").expect("second rename queued");
    assert_eq!(row(&w.alpha).title_write, Write::Pending);
    journal_session_writes(&path, Some("AAA"), true);
    let vm = row(&w.alpha);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Pending),
        "the older refusal must not hide the newer rename that still waits"
    );
    journal_session_writes(&path, Some("BBB"), false);
    let vm = row(&w.alpha);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Confirmed),
        "the newer rename was accepted: the older refusal is moot"
    );
    w.alpha.replica.close();
    w.alpha.replica.join();
    let source = open(w._dir.path(), "alpha");
    let vm = row(&source);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Confirmed),
        "set aside across a restart, not only in this process"
    );
    assert!(
        source
            .replica
            .row_writes("sessions", "dev1.1", Some("title"))
            .expect("title writes")
            .refused
            .is_empty(),
        "the refusal is resolved in the outcome journal itself"
    );
    // Both refused: the newest decides, and Retry offers only its title.
    sessions::rename(&source, "dev1.1", "CCC").expect("third rename queued");
    sessions::rename(&source, "dev1.1", "DDD").expect("fourth rename queued");
    journal_session_writes(&path, Some("CCC"), true);
    journal_session_writes(&path, Some("DDD"), true);
    assert_eq!(row(&source).title_write, refused("DDD"));
    source.replica.close();
    source.replica.join();
    let source = open(w._dir.path(), "alpha");
    assert_eq!(
        row(&source).title_write,
        refused("DDD"),
        "the older refusal stays set aside after a restart"
    );
    // Retrying the newest sets it aside too; nothing older resurfaces.
    sessions::rename(&source, "dev1.1", "DDD").expect("retry queued");
    assert_eq!(row(&source).title_write, Write::Pending);
    journal_session_writes(&path, Some("DDD"), false);
    assert_eq!(row(&source).title_write, Write::Confirmed);
    // `/rename` is a rename like the menu's: it sets the older one aside too.
    sessions::rename(&source, "dev1.1", "AAA").expect("menu rename queued");
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    crate::commands::run(&source, &[], &decisions, "dev1.1", "/rename BBB", None, &[])
        .expect("/rename queued");
    journal_session_writes(&path, Some("AAA"), true);
    let vm = row(&source);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Pending),
        "an older menu rename's refusal must not outrank a newer /rename"
    );
    journal_session_writes(&path, Some("BBB"), false);
    let vm = row(&source);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Confirmed)
    );
    source.replica.close();
    source.replica.join();
    let source = open(w._dir.path(), "alpha");
    let vm = row(&source);
    assert_eq!(
        (vm.title.as_str(), &vm.title_write),
        ("BBB", &Write::Confirmed),
        "the /rename's set-aside survives a restart"
    );
}

#[test]
fn colliding_handles_append_session_numbers_without_changing_ids() {
    let w = world();
    for id in ["dev1.242", "dev1.752"] {
        w.alpha
            .replica
            .mutate(session(id, NIXIE, now(), false, None))
            .expect("session");
    }
    let rows = sessions::rows(&w.alpha, now());
    for (id, expected) in [
        ("dev1.242", "mighty-toucan-242"),
        ("dev1.752", "mighty-toucan-752"),
    ] {
        let row = rows
            .iter()
            .find(|row| row.session_id == id)
            .expect("same id");
        assert_eq!(row.handle, expected);
    }
}

#[test]
fn names_use_published_handles_and_rename_preserves_identity() {
    let w = world();
    for example in crate::vocabulary::handle_examples() {
        w.alpha
            .replica
            .mutate(session(&example.session_id, NIXIE, now(), false, None))
            .expect("session");
        sessions::rename(&w.alpha, &example.session_id, "hej").expect("rename");
        let rows = sessions::rows(&w.alpha, now());
        let row = rows
            .iter()
            .find(|row| row.session_id == example.session_id)
            .expect("same id");
        assert_eq!(row.title, "hej");
        assert_eq!(row.display_name, "nixie · hej");
        assert_eq!(row.handle, example.handle);
        assert!(!row.archived);
        for blank in ["", " \t "] {
            sessions::rename(&w.alpha, &example.session_id, blank).expect("blank title");
            let view = timeline::view(
                &w.alpha,
                &example.session_id,
                &Opened::default(),
                &HashMap::new(),
                now(),
            )
            .expect("view")
            .0;
            assert_eq!(view.display_name, format!("nixie · {}", example.handle));
            assert_eq!(view.handle, example.handle);
            assert_eq!(view.session_id, example.session_id);
        }
    }
}

#[test]
fn names_include_only_agent_members_primary_first() {
    let w = world();
    w.alpha
        .replica
        .mutate(session("dev1.1", STEWARD, now(), false, None))
        .expect("session");
    w.alpha
        .replica
        .mutate(vec![
            actor("zed", "agent", "Zed", "/zed"),
            actor("aaa", "agent", "Aaa", "/aaa"),
        ])
        .expect("agents");
    for member in ["zed", STEWARD, NIXIE, "aaa"] {
        w.alpha
            .replica
            .mutate(vec![upsert(
                "session_members",
                json!({
                    "id": format!("dev1.1/{member}"), "session_id": "dev1.1", "actor_id": member,
                    "role": "member", "reads_trace": true, "added_by_actor": ANA,
                    "added_at_ms": 1, "read_until": null, "author_actor": ANA, "author_client": "dev1"
                }),
            )])
            .expect("member");
    }
    assert_eq!(
        sessions::rows(&w.alpha, now())[0].display_name,
        "steward,aaa,nixie,zed · about dev1.1"
    );
}

/// A slash command as the composer runs it, from under an empty banner.
fn command(
    w: &World,
    session: &str,
    draft: &str,
) -> Result<crate::commands::AgentCommandResultVm, String> {
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    crate::commands::run(&w.alpha, &[], &decisions, session, draft, None, &[])
}

#[test]
fn both_databases_list_together_each_row_labelled_and_attention_is_rusts() {
    let w = world();
    let t = now() - 60_000;
    let mut alpha = Vec::new();
    // dev1.1: an approval naming ana waits.
    alpha.extend(session("dev1.1", NIXIE, t, false, None));
    alpha.extend(approval("ap1", "dev1.1", t, &[ANA], true));
    // dev1.2: a turn is open.
    alpha.extend(session("dev1.2", STEWARD, t + 1, false, None));
    alpha.push(upsert(
        "turn_chunks",
        json!({"id": "k1", "session_id": "dev1.2", "turn_id": "m1", "seq": 0, "text": "",
               "created_at_ms": t, "author_actor": STEWARD, "author_client": "s.box"}),
    ));
    // dev1.3: answered after ana last read it.
    alpha.extend(session("dev1.3", NIXIE, t + 2, false, Some(t)));
    alpha.push(message(
        "m3",
        "dev1.3",
        "agent",
        t + 2,
        Some("x"),
        Value::Null,
    ));
    // dev1.4: the agent asks; dev1.5: ana answered its ask.
    alpha.extend(session("dev1.4", NIXIE, t + 3, false, Some(t + 10)));
    alpha.push(message(
        "m4",
        "dev1.4",
        "agent",
        t + 3,
        None,
        json!({"kind": "ask", "options": ["yes", "no"]}),
    ));
    alpha.extend(session("dev1.5", NIXIE, t + 4, false, Some(t + 10)));
    alpha.push(message(
        "m5a",
        "dev1.5",
        "agent",
        t + 4,
        None,
        json!({"kind": "ask"}),
    ));
    alpha.push(message("m5b", "dev1.5", "person", t + 5, None, Value::Null));
    w.alpha.replica.mutate(alpha).expect("alpha sessions");
    // The same id in beta is another session.
    w.beta
        .replica
        .mutate(session("dev1.1", NIXIE, t + 6, false, None))
        .expect("beta session");

    let list = sessions::list(&[w.alpha.clone(), w.beta.clone()], now());
    let keys: Vec<(&str, &str)> = list
        .iter()
        .map(|r| (r.database.as_str(), r.session_id.as_str()))
        .collect();
    assert_eq!(
        keys,
        vec![
            ("beta", "dev1.1"),
            ("alpha", "dev1.5"),
            ("alpha", "dev1.4"),
            ("alpha", "dev1.3"),
            ("alpha", "dev1.2"),
            ("alpha", "dev1.1"),
        ]
    );
    let attention: HashMap<(&str, &str), Option<AgentAttentionVm>> = list
        .iter()
        .map(|r| ((r.database.as_str(), r.session_id.as_str()), r.attention))
        .collect();
    assert_eq!(
        attention[&("alpha", "dev1.1")],
        Some(AgentAttentionVm::NeedsYou)
    );
    assert_eq!(
        attention[&("alpha", "dev1.2")],
        Some(AgentAttentionVm::Working)
    );
    assert_eq!(
        attention[&("alpha", "dev1.3")],
        Some(AgentAttentionVm::DoneUnread)
    );
    assert_eq!(
        attention[&("alpha", "dev1.4")],
        Some(AgentAttentionVm::NeedsYou)
    );
    assert_eq!(attention[&("alpha", "dev1.5")], None);
    assert_eq!(attention[&("beta", "dev1.1")], None);
    let steward = list.iter().find(|r| r.session_id == "dev1.2").expect("row");
    assert_eq!(
        (steward.agent_name.as_str(), steward.agent_mark.as_str()),
        ("Steward", "S")
    );
}

#[test]
fn a_message_is_waiting_until_the_server_has_it_and_an_ask_closes_on_an_answer() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.push(message(
        "m1",
        "dev1.1",
        "agent",
        t,
        None,
        json!({"kind": "ask", "options": ["go", "stop"]}),
    ));
    w.alpha.replica.mutate(ops).expect("seed");
    let (view, _) = timeline::view(
        &w.alpha,
        "dev1.1",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view");
    let ask = view.messages[0].ask.clone().expect("an ask");
    assert_eq!(
        (ask.options, ask.open),
        (vec!["go".to_owned(), "stop".to_owned()], true)
    );

    crate::send::send(
        &w.alpha,
        &approvals::Decisions::load(w._dir.path().join("decisions.json")),
        "dev1.1",
        "go",
        &[],
        None,
    )
    .expect("sent");
    let (view, newest) = timeline::view(
        &w.alpha,
        "dev1.1",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view");
    let mine = view.messages.last().expect("the person's message");
    assert_eq!(
        (mine.body.as_str(), mine.state),
        ("go", Some(AgentMessageStateVm::Waiting))
    );
    assert_eq!(view.messages[0].ask.as_ref().map(|a| a.open), Some(false));
    assert_eq!(
        view.messages[0].state, None,
        "an agent's message has no turn state"
    );
    assert_eq!(newest, Some(mine.created_at_ms));
    assert!(!view.read_only && !view.has_earlier);
}

/// R-HQ-86: the person's own messages are theirs from any of their devices;
/// another person's message in the same session and the agent's answer are
/// not, so only the first two are drawn as the person's bubbles.
#[test]
fn mine_is_the_sources_person_from_any_device_and_no_one_else() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.push(actor(BEN, "person", "Ben", "alpha"));
    ops.push(message("here", "dev1.1", "person", t, None, Value::Null));
    let mut elsewhere = message("phone", "dev1.1", "person", t + 1, None, Value::Null);
    let mut ben = message("ben", "dev1.1", "person", t + 2, None, Value::Null);
    if let (RowOp::Upsert { values: phone, .. }, RowOp::Upsert { values: other, .. }) =
        (&mut elsewhere, &mut ben)
    {
        phone.insert("author_client".to_owned(), json!("dev2"));
        other.insert("author_actor".to_owned(), json!(BEN));
        other.insert("author_client".to_owned(), json!("ben.dev"));
    }
    ops.extend([elsewhere, ben]);
    ops.push(message(
        "answer",
        "dev1.1",
        "agent",
        t + 3,
        Some("here"),
        Value::Null,
    ));
    w.alpha.replica.mutate(ops).expect("seed");
    let (view, _) = timeline::view(
        &w.alpha,
        "dev1.1",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view");
    let drawn: Vec<(&str, bool)> = view
        .messages
        .iter()
        .map(|m| (m.id.as_str(), m.mine))
        .collect();
    assert_eq!(
        drawn,
        vec![
            ("here", true),
            ("phone", true),
            ("ben", false),
            ("answer", false)
        ]
    );
}

#[test]
fn an_archived_session_takes_no_message_and_is_read_through_the_server() {
    let w = world();
    let t = now() - 60_000;
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, t, true, None))
        .expect("seed");
    assert_eq!(
        crate::send::send(
            &w.alpha,
            &approvals::Decisions::load(w._dir.path().join("decisions.json")),
            "dev1.1",
            "hi",
            &[],
            None,
        )
        .map_err(|e| e.to_string()),
        Err("This conversation is archived; unarchive it to write in it.".to_owned())
    );
    // No server: the remote read is refused with the database's sentence.
    let row = timeline::session_row(&w.alpha, "dev1.1").expect("row");
    let error =
        timeline::fetch_page(&w.alpha, "dev1.1", &row, &Default::default()).expect_err("no server");
    assert_eq!(
        timeline::fetch_sentence("alpha", &error),
        "This conversation is archived on the server; keeper will fetch it when alpha is reachable."
    );
}

#[test]
fn archiving_shrinks_the_windows_and_an_outbox_pinned_row_survives() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.extend(session("dev1.2", NIXIE, t, false, None));
    ops.push(message("m1", "dev1.1", "person", t, None, Value::Null));
    w.alpha.replica.mutate(ops).expect("seed");
    let apply = |source: &Source| {
        let plan = sessions::plan(&sessions::held(source), &HashMap::new(), false, now());
        for (base, units) in sessions::windows(plan) {
            source.replica.set_window(&base, &units).expect("window");
        }
    };
    apply(&w.alpha);
    let month = sessions::month(t);
    let messages = sessions::window("messages");
    let held = w
        .alpha
        .replica
        .window_state(&messages)
        .expect("state")
        .units;
    assert!(
        held.contains(&sessions::page_key("dev1.1", &month)),
        "{held:?}"
    );

    sessions::set_archived(&w.alpha, "dev1.1", true).expect("archived");
    apply(&w.alpha);
    let held = w
        .alpha
        .replica
        .window_state(&messages)
        .expect("state")
        .units;
    assert!(!held.iter().any(|u| u.starts_with("dev1.1/")), "{held:?}");
    assert!(
        held.contains(&sessions::page_key("dev1.2", &month)),
        "{held:?}"
    );
    let sessions_held = w
        .alpha
        .replica
        .window_state(&sessions::window("sessions"))
        .expect("state")
        .units;
    assert_eq!(
        sessions_held,
        vec!["dev1.1", "dev1.2"],
        "the list stays local"
    );
    // m1 was never sent: the outbox pins it through the eviction.
    let count = w
        .alpha
        .replica
        .query(
            "SELECT count(*) AS n FROM messages WHERE session_id = 'dev1.1'",
            &[],
        )
        .expect("count");
    assert_eq!(count[0]["n"], json!(1));
    let row = sessions::list(std::slice::from_ref(&w.alpha), now())
        .into_iter()
        .find(|r| r.session_id == "dev1.1")
        .expect("still listed");
    assert!(row.archived);
}

#[test]
fn a_new_session_takes_the_next_id_and_its_database_is_the_only_one_or_the_last_chosen() {
    let w = world();
    let sources = [w.alpha.clone(), w.beta.clone()];
    let first =
        sessions::create(&w.alpha, NIXIE, "plan the week\nthen more", None, None).expect("first");
    let second = sessions::create(&w.alpha, NIXIE, "again", None, None).expect("second");
    assert_eq!((first.as_str(), second.as_str()), ("dev1.1", "dev1.2"));
    let row = timeline::session_row(&w.alpha, &first).expect("row");
    assert_eq!(
        (row.title.as_str(), row.agent_actor.as_str()),
        ("plan the week", NIXIE)
    );
    let (view, _) =
        timeline::view(&w.alpha, &first, &Opened::default(), &HashMap::new(), now()).expect("view");
    assert_eq!(view.messages.len(), 1);

    let choices = sessions::choices(&sources, &HashMap::new());
    let nixie = choices
        .iter()
        .find(|c| c.agent_actor == NIXIE)
        .expect("nixie");
    assert_eq!(nixie.databases, vec!["alpha", "beta"]);
    assert!(nixie.ask);
    assert_eq!(nixie.database, None);
    let steward = choices
        .iter()
        .find(|c| c.agent_actor == STEWARD)
        .expect("steward");
    assert_eq!(
        (steward.ask, steward.database.as_deref()),
        (false, Some("alpha"))
    );
    let last = HashMap::from([(NIXIE.to_owned(), "beta".to_owned())]);
    let chosen = sessions::choices(&sources, &last);
    let nixie = chosen
        .iter()
        .find(|c| c.agent_actor == NIXIE)
        .expect("nixie");
    assert_eq!(nixie.database.as_deref(), Some("beta"));

    // The default agent opens its newest active session.
    let default = sessions::default_session(&sources, Some("@nixie:example.org"), &last, now())
        .expect("a default");
    assert_eq!(
        (default.database.as_deref(), default.session_id.as_deref()),
        (Some("alpha"), Some("dev1.2"))
    );
    let fresh = sessions::default_session(&sources, Some("@steward:example.org"), &last, now())
        .expect("a default");
    assert_eq!(
        (fresh.database.as_deref(), fresh.session_id),
        (Some("alpha"), None)
    );
    assert_eq!(
        sessions::default_session(&sources, Some("@nobody:x"), &last, now()),
        None
    );
}

#[test]
fn a_decision_is_bound_to_the_digest_shown_and_to_the_approvers() {
    let w = world();
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.extend(approval("ap1", "dev1.1", t, &[ANA], true));
    ops.extend(approval("ap2", "dev1.1", t + 1, &[BEN], true));
    ops.extend(approval("ap3", "dev1.1", t + 2, &[ANA], false));
    w.alpha.replica.mutate(ops).expect("seed");

    let waiting = approvals::waiting(std::slice::from_ref(&w.alpha), &HashMap::new(), now());
    assert_eq!(
        waiting.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        vec!["ap1"]
    );
    assert!(waiting[0]
        .action
        .as_deref()
        .is_some_and(|a| a.contains("\"ls\"")));
    let all = approvals::of_session(
        &w.alpha,
        "dev1.1",
        &sessions::directory(&w.alpha),
        &HashMap::new(),
        now(),
    );
    assert_eq!(
        all[2].sentence,
        "keeper does not hold this request's action yet, so it cannot be approved here."
    );
    assert!(!all[1].can_decide && all[1].sentence.starts_with("Waiting for"));

    let refused = |id: &str, digest: &str| {
        approvals::decide(&w.alpha, &decisions, "dev1.1", id, digest, true, now())
            .expect_err("refused")
            .to_string()
    };
    assert_eq!(
        refused("ap1", "stale"),
        "This request changed since it was shown; look at it again before deciding."
    );
    assert_eq!(
        refused("ap2", "digest-ap2"),
        "This request is not yours to decide."
    );
    assert!(refused("ap3", "digest-ap3").contains("cannot be approved here"));

    let outcome = approvals::decide(
        &w.alpha,
        &decisions,
        "dev1.1",
        "ap1",
        "digest-ap1",
        true,
        now(),
    )
    .expect("decided");
    assert_eq!(
        outcome.state,
        AgentDecisionStateVm::Waiting,
        "no server: it waits here"
    );
    let decided = approvals::of_session(
        &w.alpha,
        "dev1.1",
        &sessions::directory(&w.alpha),
        &HashMap::new(),
        now(),
    );
    assert_eq!(decided[0].state, AgentApprovalStateVm::Approved);
    assert_eq!(decided[0].sentence, "Approved by Ana.");
    assert_eq!(
        refused("ap1", "digest-ap1"),
        "This request was already decided."
    );
}

/// A replica that answers as the real one does, except that its writes can
/// be held (as behind a stalled round), its commits can be refused (as the
/// server would), the version it reports for every row can be set, and its
/// server commands can be answered by a stand-in server. The People sheet's
/// tests refuse a leave and lose a command's answer through it too.
pub(super) struct Staged {
    inner: Arc<dyn keeper_ports::Replica>,
    held: std::sync::Mutex<bool>,
    released: std::sync::Condvar,
    pub(super) refused: std::sync::Mutex<HashMap<String, keeper_ports::Rejection>>,
    version: std::sync::Mutex<Option<i64>>,
    written: std::sync::Mutex<Vec<Vec<RowOp>>>,
    /// Every commit written through it, in order.
    pub(super) commits: std::sync::Mutex<Vec<String>>,
    /// Answers `remote_command` (operation, request id, params) in place
    /// of a server.
    pub(super) server: std::sync::Mutex<Option<ServerCommand>>,
    /// A local write whose first row is of this table fails, as a full
    /// disk would fail it.
    pub(super) failing: std::sync::Mutex<Option<String>>,
}

/// A stand-in server's answer to one command.
pub(super) type ServerCommand =
    Box<dyn FnMut(&str, &str, &Value) -> Result<(), keeper_ports::ReplicaError> + Send>;

impl Staged {
    pub(super) fn over(source: &Source, version: Option<i64>) -> (Arc<Staged>, Source) {
        let staged = Arc::new(Staged {
            inner: Arc::clone(&source.replica),
            held: std::sync::Mutex::new(false),
            released: std::sync::Condvar::new(),
            refused: std::sync::Mutex::new(HashMap::new()),
            version: std::sync::Mutex::new(version),
            written: std::sync::Mutex::new(Vec::new()),
            commits: std::sync::Mutex::new(Vec::new()),
            server: std::sync::Mutex::new(None),
            failing: std::sync::Mutex::new(None),
        });
        let wrapped = Source {
            replica: Arc::clone(&staged) as Arc<dyn keeper_ports::Replica>,
            ..source.clone()
        };
        (staged, wrapped)
    }
    /// Report `version` for every row from now on, as a pull that wrote
    /// the rows again would.
    pub(super) fn set_version(&self, version: Option<i64>) {
        *self.version.lock().expect("version") = version;
    }
    fn hold(&self, held: bool) {
        *self.held.lock().expect("held") = held;
        self.released.notify_all();
    }
}

impl keeper_ports::Replica for Staged {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, keeper_ports::ReplicaError> {
        self.mutate_superseding(ops, Vec::new())
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        let mut held = self.held.lock().expect("held");
        while *held {
            held = self.released.wait(held).expect("held");
        }
        drop(held);
        let first = ops.first().map(|op| match op {
            RowOp::Upsert { table, .. }
            | RowOp::Patch { table, .. }
            | RowOp::Delete { table, .. } => table.clone(),
        });
        if first.is_some() && *self.failing.lock().expect("failing") == first {
            return Err(keeper_ports::ReplicaError::Client(
                "database or disk is full".to_owned(),
            ));
        }
        self.written.lock().expect("written").push(ops.clone());
        let commit = self.inner.mutate_superseding(ops, earlier)?;
        self.commits.lock().expect("commits").push(commit.clone());
        Ok(commit)
    }
    fn query(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError> {
        let mut rows = self.inner.query(sql, params)?;
        if let Some(version) = *self.version.lock().expect("version") {
            for row in &mut rows {
                if row.contains_key("version") {
                    row.insert("version".to_owned(), json!(version));
                }
            }
        }
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, s: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.subscribe(s)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(
        &self,
        key: &str,
        doc: Option<Value>,
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
        self.inner.presence(key)
    }
    fn commit_with_blobs(
        &self,
        b: Vec<keeper_ports::BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.commit_with_blobs(b, ops)
    }
    fn fetch_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.fetch_blob(b)
    }
    fn cached_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.cached_blob(b)
    }
    fn delivery(&self, commit: &str) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
        if let Some(rejection) = self.refused.lock().expect("refused").get(commit) {
            return Ok(keeper_ports::Delivery::Refused(rejection.clone()));
        }
        self.inner.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn revoked_units(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn granted(
        &self,
        table: &str,
        variable: &str,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn remote_query(
        &self,
        id: &str,
        params: Value,
    ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError> {
        self.inner.remote_query(id, params)
    }
    fn remote_command(
        &self,
        id: &str,
        request: &str,
        params: Value,
    ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
        if let Some(server) = self.server.lock().expect("server").as_mut() {
            return server(id, request, &params).map(|()| keeper_ports::CommandResult {
                request_id: request.to_owned(),
                commit_seq: None,
                cached: false,
            });
        }
        self.inner.remote_command(id, request, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn state(&self) -> keeper_ports::ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

#[test]
fn sessions_created_at_once_never_share_an_id() {
    let w = world();
    let created: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|n| {
                let alpha = w.alpha.clone();
                scope.spawn(move || {
                    sessions::create(&alpha, NIXIE, &format!("hello {n}"), None, None)
                        .expect("created")
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|w| w.join().expect("joins"))
            .collect()
    });
    let distinct: std::collections::HashSet<&String> = created.iter().collect();
    assert_eq!(distinct.len(), 8, "{created:?}");
    let firsts = w
        .alpha
        .replica
        .query(
            "SELECT count(*) AS n FROM messages WHERE role = 'person'",
            &[],
        )
        .expect("count");
    assert_eq!(firsts[0]["n"], json!(8), "every first message kept");
}

#[test]
fn a_stale_archive_page_is_dropped_and_a_page_never_lands_twice() {
    let page = |ids: &[&str]| timeline::Fetched {
        rows: ids.iter().map(|id| object(json!({"id": id}))).collect(),
        month: Some("2026-09".to_owned()),
        cursor: Some((1, ids[ids.len() - 1].to_owned())),
        exhausted: false,
    };
    let mut pages = timeline::RemotePages::default();
    pages.begin(1);
    // The view reopened: a new fetch waits.
    pages.begin(2);
    assert!(
        !pages.land(1, Ok(page(&["a", "b"]))),
        "the first fetch's answer is stale"
    );
    assert!(pages.rows.is_empty() && pages.loading);
    assert!(pages.land(2, Ok(page(&["a", "b"]))));
    pages.begin(3);
    assert!(pages.land(3, Ok(page(&["b", "c"]))));
    let ids: Vec<&str> = pages.rows.iter().map(|r| sessions::text(r, "id")).collect();
    assert_eq!(ids, vec!["a", "b", "c"]);
    assert_eq!(pages.cursor, Some((1, "c".to_owned())));
    assert!(!pages.land(3, Ok(page(&["z"]))), "an answer lands once");
}

#[test]
fn an_open_session_shows_at_once_while_its_read_point_waits_behind_the_owner() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.push(message("m1", "dev1.1", "agent", t, Some("x"), Value::Null));
    w.alpha.replica.mutate(ops).expect("seed");
    let (staged, source) = Staged::over(&w.alpha, None);
    staged.hold(true);
    let began = std::time::Instant::now();
    let view = crate::window::view_now(
        &source,
        "dev1.1",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view");
    assert!(
        began.elapsed() < std::time::Duration::from_secs(1),
        "{:?}",
        began.elapsed()
    );
    assert_eq!(view.messages.len(), 1);
    let read_until = || {
        w.alpha
            .replica
            .query(
                "SELECT read_until FROM session_members WHERE id = 'dev1.1/ana'",
                &[],
            )
            .expect("read")[0]["read_until"]
            .clone()
    };
    assert_eq!(read_until(), Value::Null, "the write is still held");
    staged.hold(false);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while read_until() != json!(t) {
        assert!(
            std::time::Instant::now() < deadline,
            "the read point never landed"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[test]
fn a_refusal_after_the_wait_reaches_the_request_and_survives_a_relaunch() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.extend(approval("ap1", "dev1.1", t, &[ANA], true));
    w.alpha.replica.mutate(ops).expect("seed");
    let (staged, source) = Staged::over(&w.alpha, None);
    let path = w._dir.path().join("decisions.json");
    let decisions = approvals::Decisions::load(path.clone());
    let outcome = approvals::decide(
        &source,
        &decisions,
        "dev1.1",
        "ap1",
        "digest-ap1",
        true,
        now(),
    )
    .expect("written");
    assert_eq!(outcome.state, AgentDecisionStateVm::Waiting);
    // The server refuses the commit after the wait, and the device restarts.
    let written = staged.written.lock().expect("written").len();
    assert_eq!(written, 1);
    let pending_commit = {
        let raw = std::fs::read_to_string(&path).expect("kept on disk");
        let owed: HashMap<String, Value> = serde_json::from_str(&raw).expect("json");
        owed.keys().next().expect("one owed").clone()
    };
    staged.refused.lock().expect("refused").insert(
        pending_commit,
        keeper_ports::Rejection::new(
            "hq.v8.tier4_host",
            "a tier-4 decision must come from another host",
        ),
    );
    let relaunched = approvals::Decisions::load(path);
    let refusals = relaunched.refusals(std::slice::from_ref(&source));
    assert_eq!(
        refusals
            .get(&("alpha".to_owned(), "ap1".to_owned()))
            .map(String::as_str),
        Some("a tier-4 decision must come from another host")
    );
    let shown = approvals::of_session(&source, "dev1.1", &HashMap::new(), &refusals, now());
    assert_eq!(shown[0].state, AgentApprovalStateVm::Pending);
    assert!(shown[0].can_decide, "the request can be decided again");
    assert_eq!(
        shown[0].refused.as_deref(),
        Some("a tier-4 decision must come from another host")
    );
    assert_eq!(shown[0].decided_by, None);
    let again = approvals::decide(
        &source,
        &relaunched,
        "dev1.1",
        "ap1",
        "digest-ap1",
        false,
        now(),
    );
    assert!(
        again.is_ok(),
        "a refused decision may be made again: {again:?}"
    );
}

#[test]
fn an_ask_followed_by_more_agent_words_still_needs_you_and_a_failed_turn_is_failed() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, Some(t + 100));
    ops.push(message(
        "m1",
        "dev1.1",
        "agent",
        t + 1,
        None,
        json!({"kind": "ask"}),
    ));
    ops.push(message("m2", "dev1.1", "agent", t + 2, None, Value::Null));
    ops.extend(session("dev1.2", NIXIE, t, false, None));
    ops.push(message("m3", "dev1.2", "person", t + 1, None, Value::Null));
    ops.push(message(
        "m4",
        "dev1.2",
        "agent",
        t + 2,
        Some("m3"),
        json!({"finish": "cut", "error": "the model refused"}),
    ));
    ops.extend(session("dev1.3", NIXIE, t, false, None));
    ops.push(message(
        "m5",
        "dev1.3",
        "agent",
        t + 2,
        None,
        json!({"error": "boom"}),
    ));
    ops.push(upsert(
        "turn_chunks",
        json!({"id": "k5", "session_id": "dev1.3", "turn_id": "m6", "seq": 0, "text": "",
               "created_at_ms": t + 3, "author_actor": NIXIE, "author_client": "nixie.box"}),
    ));
    w.alpha.replica.mutate(ops).expect("seed");
    let attention: HashMap<String, Option<AgentAttentionVm>> =
        sessions::list(std::slice::from_ref(&w.alpha), now())
            .into_iter()
            .map(|r| (r.session_id, r.attention))
            .collect();
    assert_eq!(attention["dev1.1"], Some(AgentAttentionVm::NeedsYou));
    assert_eq!(attention["dev1.2"], Some(AgentAttentionVm::Failed));
    assert_eq!(
        attention["dev1.3"],
        Some(AgentAttentionVm::Working),
        "a new turn supersedes a failed one"
    );
}

/// R-HQ-68: the person's heard row is a mark for the claim holder, not a
/// message — the session draws none, and it answers no ask.
#[test]
fn a_heard_row_is_not_drawn_and_answers_no_ask() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, Some(t + 100));
    ops.push(message("q1", "dev1.1", "person", t + 1, None, Value::Null));
    ops.push(message(
        "a1",
        "dev1.1",
        "agent",
        t + 2,
        Some("q1"),
        json!({"kind": "ask", "options": ["yes", "no"]}),
    ));
    ops.push(message(
        "h1",
        "dev1.1",
        "person",
        t + 3,
        None,
        json!({"kind": "heard", "message": "q1", "heard_until": 12,
               "sentence": 1, "reason": "stop"}),
    ));
    w.alpha.replica.mutate(ops).expect("seed");
    let (view, _) = timeline::view(
        &w.alpha,
        "dev1.1",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view");
    let ids: Vec<&str> = view.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(ids, ["body of q1", "body of a1"]);
    assert_eq!(view.messages[1].ask.as_ref().map(|a| a.open), Some(true));
    let row = sessions::list(std::slice::from_ref(&w.alpha), now())
        .into_iter()
        .find(|r| r.session_id == "dev1.1")
        .expect("listed");
    assert_eq!(row.attention, Some(AgentAttentionVm::NeedsYou));
}

#[test]
fn the_next_expiry_is_the_soonest_pending_one_still_ahead() {
    let w = world();
    let t = now();
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    // Expiring at t + 1 h, an hour ago, and in half an hour.
    ops.extend(approval("ap1", "dev1.1", t, &[ANA], true));
    ops.extend(approval("ap2", "dev1.1", t - 7_200_000, &[ANA], true));
    ops.extend(approval("ap3", "dev1.1", t - 1_800_000, &[ANA], true));
    w.alpha.replica.mutate(ops).expect("seed");
    let sources = [w.alpha.clone()];
    assert_eq!(approvals::next_expiry(&sources, t), Some(t + 1_800_000));
    assert_eq!(
        approvals::next_expiry(&sources, t + 1_800_000),
        Some(t + 3_600_000)
    );
    assert_eq!(approvals::next_expiry(&sources, t + 3_600_000), None);
    // At the expiry the request stops being actionable, with no row changed.
    let list = |at| sessions::list(&sources, at)[0].attention;
    let before = approvals::of_session(
        &w.alpha,
        "dev1.1",
        &HashMap::new(),
        &HashMap::new(),
        t + 3_599_999,
    );
    let after = approvals::of_session(
        &w.alpha,
        "dev1.1",
        &HashMap::new(),
        &HashMap::new(),
        t + 3_600_000,
    );
    assert!(before[2].can_decide && !after[2].can_decide);
    assert_eq!(after[2].state, AgentApprovalStateVm::Expired);
    assert_eq!(list(t + 3_599_999), Some(AgentAttentionVm::NeedsYou));
    assert_ne!(list(t + 3_600_000), Some(AgentAttentionVm::NeedsYou));
}

#[test]
fn a_decision_names_this_person_and_device_on_the_version_it_read() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.extend(approval("ap1", "dev1.1", t, &[ANA], true));
    w.alpha.replica.mutate(ops).expect("seed");
    // As if the server had sent the approval at version 7.
    let (staged, source) = Staged::over(&w.alpha, Some(7));
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    approvals::decide(
        &source,
        &decisions,
        "dev1.1",
        "ap1",
        "digest-ap1",
        false,
        now(),
    )
    .expect("written");
    let written = staged.written.lock().expect("written").clone();
    let [ops] = &written[..] else {
        panic!("one commit: {written:?}")
    };
    let [RowOp::Patch {
        table,
        values,
        base_version,
    }] = &ops[..]
    else {
        panic!("one patch: {ops:?}")
    };
    assert_eq!(table, "approvals");
    assert_eq!(
        *base_version,
        Some(7),
        "the version read, so a racing decision conflicts"
    );
    for (column, want) in [
        ("id", "ap1"),
        ("state", "denied"),
        ("decided_by_actor", ANA),
        ("decided_by_client", "dev1"),
        ("author_actor", ANA),
        ("author_client", "dev1"),
    ] {
        assert_eq!(values.get(column), Some(&json!(want)), "{column}");
    }
    assert_eq!(
        approvals::decision_op(&w.alpha, "ap1", true, Some(-1)),
        RowOp::Patch {
            table: "approvals".to_owned(),
            values: object(
                json!({"id": "ap1", "state": "approved", "decided_by_actor": ANA,
                                  "decided_by_client": "dev1", "author_actor": ANA, "author_client": "dev1"})
            ),
            base_version: None,
        },
        "an optimistic row has no server version to send"
    );
}

fn pushed_decision(id: &str, approve: bool) -> crate::push::HqActionDecision {
    crate::push::HqActionDecision {
        session: sessions::AgentSessionRef {
            database: "alpha".to_owned(),
            session_id: "dev1.1".to_owned(),
        },
        approval_id: id.to_owned(),
        binding_digest: format!("digest-{id}"),
        approve,
    }
}

/// 106.6: *Approve once* from the lock screen writes the decision row
/// through the session's replica — waiting while a background launch's
/// replica fills — bound to the digest the notification showed, as this
/// person and this device.
#[test]
fn a_lock_screen_decision_waits_for_the_request_then_writes_the_row() {
    let w = world();
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    let t = now() - 60_000;
    let alpha = w.alpha.clone();
    // The request arrives while the action waits, as a first sync would.
    let arriving = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let mut ops = session("dev1.1", NIXIE, t, false, None);
        ops.extend(approval("ap1", "dev1.1", t, &[ANA], true));
        alpha.replica.mutate(ops).expect("seed");
    });
    let refusal = approvals::decide_pushed(
        || Some(w.alpha.clone()),
        &decisions,
        &pushed_decision("ap1", true),
        std::time::Instant::now() + std::time::Duration::from_secs(5),
    )
    .expect_err("no server: not sent within the action");
    arriving.join().expect("seeded");
    assert_eq!(
        refusal.to_string(),
        "Decided here; it reaches alpha when this device does."
    );
    let decided = approvals::of_session(
        &w.alpha,
        "dev1.1",
        &sessions::directory(&w.alpha),
        &HashMap::new(),
        now(),
    );
    assert_eq!(decided[0].state, AgentApprovalStateVm::Approved);
    let row = &w
        .alpha
        .replica
        .query(
            "SELECT decided_by_actor, decided_by_client FROM approvals WHERE id = 'ap1'",
            &[],
        )
        .expect("reads")[0];
    assert_eq!(row["decided_by_actor"], ANA);
    assert_eq!(row["decided_by_client"], "dev1");
}

/// The replica's own tier decides: *Approve once* on a T4 request is
/// refused whatever the notification carried, *Deny* is written; a request
/// that never arrives is refused at the deadline with why; a digest that
/// changed is refused.
#[test]
fn a_lock_screen_decision_never_approves_t4_and_says_why_it_was_not_sent() {
    let w = world();
    let decisions = approvals::Decisions::load(w._dir.path().join("decisions.json"));
    let t = now() - 60_000;
    let mut ops = session("dev1.1", NIXIE, t, false, None);
    ops.extend(approval("ap4", "dev1.1", t, &[ANA], true));
    ops.push(upsert(
        "approvals",
        serde_json::json!({"id": "ap4", "session_id": "dev1.1",
            "page_key": sessions::page_key("dev1.1", &sessions::month(t)),
            "tool_call_id": "call-ap4", "tier": "T4", "binding_digest": "digest-ap4",
            "summary": "delete the backups", "approvers": "[\"ana\"]", "state": "pending",
            "decided_by_actor": null, "decided_by_client": null, "consumed_by_client": null,
            "expires_at_ms": t + 3_600_000, "created_at_ms": t,
            "author_actor": NIXIE, "author_client": "nixie.box"}),
    ));
    w.alpha.replica.mutate(ops).expect("seed");
    let soon = || std::time::Instant::now() + std::time::Duration::from_millis(200);
    let decide = |decision| {
        approvals::decide_pushed(|| Some(w.alpha.clone()), &decisions, &decision, soon())
            .map_err(|refusal| refusal.to_string())
    };
    assert_eq!(
        decide(pushed_decision("ap4", true)),
        Err(approvals::NOT_FROM_A_NOTIFICATION.to_owned())
    );
    assert_eq!(
        decide(pushed_decision("ap4", false)),
        Err("Decided here; it reaches alpha when this device does.".to_owned()),
        "Deny is written"
    );
    assert_eq!(
        decide(pushed_decision("gone", true)),
        Err("This request is not on this device any more.".to_owned())
    );
    let stale = crate::push::HqActionDecision {
        binding_digest: "other".to_owned(),
        ..pushed_decision("ap4", false)
    };
    assert!(decide(stale).is_err());
    assert_eq!(
        approvals::decide_pushed(|| None, &decisions, &pushed_decision("ap4", false), soon())
            .map_err(|r| r.to_string()),
        Err("This device does not hold alpha yet.".to_owned())
    );
}

#[test]
fn agent_commands_keep_history_and_create_no_phantom_prompt() {
    use crate::commands::AgentCommandSurface;
    let w = world();
    w.alpha
        .replica
        .mutate(session("old", NIXIE, now(), false, None))
        .expect("session");
    w.alpha
        .replica
        .mutate(vec![message(
            "m1",
            "old",
            "person",
            now(),
            None,
            Value::Null,
        )])
        .expect("history");
    for draft in ["/clean", "/new", "/new A fresh title"] {
        let next = command(&w, "old", draft)
            .expect("fresh session")
            .session
            .expect("navigation");
        assert_eq!(next.database, "alpha");
        assert_ne!(next.session_id, "old");
        let row = timeline::session_row(&w.alpha, &next.session_id).expect("new row");
        assert_eq!(row.agent_actor, NIXIE);
        if draft.contains("A fresh") {
            assert_eq!(row.title, "A fresh title");
        }
        assert!(
            sessions::read(
                &w.alpha,
                "SELECT id FROM messages WHERE session_id = ?1",
                &[next.session_id.into()]
            )
            .is_empty(),
            "fresh context must not dispatch a fake message"
        );
        assert!(
            !timeline::session_row(&w.alpha, "old")
                .expect("old preserved")
                .archived
        );
        assert_eq!(
            sessions::read(&w.alpha, "SELECT body FROM messages WHERE id = 'm1'", &[])[0]["body"],
            "body of m1"
        );
    }
    assert!(command(&w, "old", "/rename").is_err());
    command(&w, "old", "/rename New title").expect("rename");
    assert_eq!(
        timeline::session_row(&w.alpha, "old").expect("row").title,
        "New title"
    );
    for (draft, surface) in [
        ("/people", AgentCommandSurface::People),
        ("/context", AgentCommandSurface::Context),
        ("/help", AgentCommandSurface::Help),
    ] {
        assert_eq!(
            command(&w, "old", draft).expect("open").surface,
            Some(surface)
        );
    }
    assert!(
        command(&w, "old", "/stop").is_err(),
        "no turn means no control row"
    );
    command(&w, "old", "/archive").expect("archive");
    assert!(
        timeline::session_row(&w.alpha, "old")
            .expect("preserved")
            .archived
    );
    assert!(command(&w, "old", "/rename archived").is_err());
}

#[test]
fn agent_commands_filter_capabilities_and_never_send_unknown_commands_as_prose() {
    use crate::commands::{preview, Offers};
    use keeper_agents::bots::chat::Effort;
    use keeper_core::vm::ChatCommandVerdictVm;
    let none = Offers::default();
    let names = |offers: Offers| {
        preview("/", &offers)
            .rows
            .into_iter()
            .map(|r| r.name)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        names(none.clone()),
        ["clean", "new", "rename", "stop", "context", "people", "archive", "help"]
    );
    assert!(names(Offers {
        tools: true,
        ..none.clone()
    })
    .contains(&"tools".to_owned()));
    // A choice exists only where the agent offers it (109.18): Nixi offers
    // models but no effort, so `/effort` is absent, not refused later.
    let models_only = names(Offers {
        models: true,
        ..none.clone()
    });
    assert!(models_only.contains(&"model".to_owned()));
    assert!(!models_only.contains(&"effort".to_owned()));
    // `/effort` names only the levels offered, in the menu's words.
    let effort = preview(
        "/eff",
        &Offers {
            efforts: vec![Effort::Medium, Effort::Xhigh],
            ..none.clone()
        },
    )
    .rows
    .into_iter()
    .find(|r| r.name == "effort")
    .expect("/effort offered");
    assert_eq!(effort.arg_hint.as_deref(), Some("medium or extra high"));
    // `/drives` only for whoever has the drive control (109.23).
    assert!(names(Offers {
        drives: true,
        ..none.clone()
    })
    .contains(&"drives".to_owned()));
    let none = &none;
    for draft in [
        "/unknown",
        "/model some-model",
        "/effort high",
        "/drives",
        "/tools",
    ] {
        assert!(
            matches!(
                preview(draft, none).verdict,
                ChatCommandVerdictVm::Refusal { .. }
            ),
            "{draft}"
        );
    }
    // These verdicts also govern attachment captions: only an explicit escape
    // turns a command-looking caption into text, including unknown commands.
    for caption in ["/stop", "/unknown", "/model unavailable"] {
        let escaped = format!("/{caption}");
        assert!(
            matches!(preview(&escaped, none).verdict, ChatCommandVerdictVm::Text { text } if text == caption),
            "escaped caption {escaped} must retain exactly one leading slash"
        );
    }
    assert_eq!(preview("/ren", none).rows[0].name, "rename");
    assert!(matches!(
        preview(
            "/drives",
            &Offers {
                drives: true,
                ..none.clone()
            }
        )
        .verdict,
        ChatCommandVerdictVm::Command { name, args: None } if name == "drives"
    ));
    assert!(
        matches!(preview("/stop", none).verdict, ChatCommandVerdictVm::Command { name, args: None } if name == "stop")
    );
}

#[test]
fn stop_control_names_only_unfinished_turns_and_tools_open_the_existing_surface() {
    use crate::commands::AgentCommandSurface;
    let w = world();
    let t = now();
    w.alpha
        .replica
        .mutate(session("s", NIXIE, t, false, None))
        .expect("session");
    let chunk = |id: &str| {
        upsert(
            "turn_chunks",
            json!({"id":format!("chunk-{id}"), "session_id":"s", "turn_id":id, "seq":0, "text":"", "created_at_ms":t, "author_actor":NIXIE,"author_client":"nixie.box"}),
        )
    };
    w.alpha
        .replica
        .mutate(vec![
            chunk("live"),
            chunk("done"),
            message("answer", "s", "agent", t, Some("done"), Value::Null),
        ])
        .expect("turns");
    command(&w, "s", "/stop").expect("stop");
    let controls = sessions::read(
        &w.alpha,
        "SELECT metadata, role FROM messages WHERE session_id = 's' AND role = 'person'",
        &[],
    );
    assert_eq!(controls.len(), 1);
    let metadata: Value =
        serde_json::from_str(controls[0]["metadata"].as_str().expect("json string")).expect("json");
    assert_eq!(metadata, json!({"kind":"stop","turn":"live"}));
    w.alpha.replica.mutate(vec![upsert("agent_profiles", json!({"id":"nixie.box", "actor_id":NIXIE, "name":"Nixie", "description":"", "avatar_blob":null, "definition_hash":"h", "image_digest":"d", "started_at_ms":t, "dir":"alpha", "tools":"[\"read\"]", "author_actor":NIXIE, "author_client":"nixie.box"}))]).expect("tools");
    assert_eq!(
        command(&w, "s", "/tools").expect("tools").surface,
        Some(AgentCommandSurface::Tools)
    );
}

/// Owner report 2026-10-27, shaped like `tgorka.2f30698f.6`: an untrusted session (it read the
/// web, D-34) whose T3 `run` is parked on a pending approval naming this person. The list marks
/// the session *Needs you*, and the open session holds the request in the banner above the
/// composer, saying why its commands ask.
#[test]
fn a_pending_t3_run_in_an_untrusted_session_is_marked_in_the_list_and_bannered() {
    let w = world();
    let t = now() - 60_000;
    let mut ops = session("dev1.6", NIXIE, t, false, Some(t + 10));
    if let Some(RowOp::Upsert { values, .. }) = ops.first_mut() {
        values.insert("trust".into(), json!("untrusted"));
    }
    ops.push(message("m1", "dev1.6", "person", t + 1, None, Value::Null));
    let mut asked = approval("ap6", "dev1.6", t + 2, &[ANA], true);
    if let Some(RowOp::Upsert { values, .. }) = asked.last_mut() {
        values.insert("tier".into(), json!("T3"));
    }
    ops.extend(asked);
    w.alpha.replica.mutate(ops).expect("seed");
    let row = sessions::list(std::slice::from_ref(&w.alpha), now())
        .into_iter()
        .find(|r| r.session_id == "dev1.6")
        .expect("listed");
    assert_eq!(row.attention, Some(AgentAttentionVm::NeedsYou));
    let view = timeline::view(
        &w.alpha,
        "dev1.6",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("view")
    .0;
    let banner = view.banner.expect("the banner shows");
    assert_eq!(
        banner
            .approvals
            .iter()
            .map(|a| a.id.as_str())
            .collect::<Vec<_>>(),
        ["ap6"]
    );
    assert!(banner.approvals[0].can_decide);
    assert!(view.approvals.is_empty(), "not also in the reading column");
    assert_eq!(
        view.untrusted
            .map(|untrusted| untrusted.sentence)
            .as_deref(),
        Some(timeline::UNTRUSTED)
    );
}

/// Record a refused commit directly in the replica's outcome journal.
fn journal_refused_commit(
    path: &std::path::Path,
    commit: &str,
    code: &str,
    message: &str,
    resolution: &str,
    ops: &[(&str, Value)],
) {
    use syncular_client::api::{CommitOperation, CommitOperationOutcome, RejectionRecord};
    let operations: Vec<CommitOperation> = ops
        .iter()
        .map(|(table, values)| CommitOperation {
            table: (*table).to_owned(),
            row_id: values["id"].as_str().expect("id").to_owned(),
            op: "upsert".to_owned(),
            base_version: None,
            values: values.as_object().cloned(),
            insert: false,
        })
        .collect();
    let results = vec![CommitOperationOutcome::Error {
        rejection: RejectionRecord {
            client_commit_id: commit.to_owned(),
            op_index: 0,
            code: code.to_owned(),
            message: message.to_owned(),
            retryable: false,
            details: None,
            operation: None,
        },
    }];
    let conn = rusqlite::Connection::open(path).expect("opens");
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .expect("timeout");
    conn.execute(
        "INSERT INTO _syncular_commit_outcomes(client_commit_id, status, resolution, \
         recorded_at_ms, results_json, operations_json) \
         VALUES (?1, 'rejected', ?2, 1, ?3, ?4)",
        rusqlite::params![
            commit,
            resolution,
            serde_json::to_string(&results).expect("results"),
            serde_json::to_string(&operations).expect("operations")
        ],
    )
    .expect("records");
}

#[test]
fn a_refused_new_conversation_stays_in_the_list_and_opens_to_its_message() {
    let w = world();
    let t = now() - 60_000;
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, t - 10_000, false, None))
        .expect("earlier");
    w.alpha
        .replica
        .mutate(session("dev1.3", NIXIE, t + 10_000, false, None))
        .expect("later");
    let path = w._dir.path().join("alpha.sqlite");

    let refused_at = t;
    let scope_sentence = "Not sent. The agents server could not tell at that moment whether \
        you may write here. Copy the text to send it again.";
    // A refused new conversation with its title and first message in one commit.
    journal_refused_commit(
        &path,
        "c-new-1",
        "sync.forbidden",
        "scope resolution failed (§3.4 step 4)",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.2", "title": "plan the weekly review", "status": "open",
                       "agent_actor": NIXIE, "created_by_actor": ANA, "created_by_client": "dev1",
                       "parent_session": null, "invite": "[]", "archived": false,
                       "created_at_ms": refused_at, "last_activity_ms": refused_at,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-new-1", "session_id": "dev1.2",
                       "page_key": sessions::page_key("dev1.2", &sessions::month(refused_at)),
                       "role": "person", "body": "plan the weekly review\nwith details",
                       "created_at_ms": refused_at, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );
    // One with an empty title: takes the first words of its message.
    journal_refused_commit(
        &path,
        "c-new-2",
        "hq.v3.not_allowed",
        "denied",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.4", "title": "", "status": "open",
                       "agent_actor": STEWARD, "created_by_actor": ANA, "created_by_client": "dev1",
                       "parent_session": null, "invite": "[]", "archived": false,
                       "created_at_ms": t + 5_000, "last_activity_ms": t + 5_000,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-new-2", "session_id": "dev1.4",
                       "page_key": sessions::page_key("dev1.4", &sessions::month(t + 5_000)),
                       "role": "person", "body": "first words become the title\nmore lines",
                       "created_at_ms": t + 5_000, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );

    let listed = sessions::list(std::slice::from_ref(&w.alpha), now());
    let ids: Vec<&str> = listed.iter().map(|r| r.session_id.as_str()).collect();
    assert_eq!(
        ids,
        ["dev1.3", "dev1.4", "dev1.2", "dev1.1"],
        "refused new conversations sit at the time they were begun"
    );
    let first = &listed[2];
    assert_eq!(first.title, "plan the weekly review");
    assert_eq!(first.created_at_ms, refused_at);
    assert_eq!(first.last_activity_ms, refused_at);
    assert!(!first.archived);
    assert_eq!(first.not_sent.as_deref(), Some(scope_sentence));
    let second = &listed[1];
    assert_eq!(second.title, "first words become the title");
    assert_eq!(second.agent_actor, STEWARD);
    assert_eq!(
        second.not_sent.as_deref(),
        Some("Not sent. The agents server refused it: hq.v3.not_allowed: denied.")
    );
    assert_eq!(listed[0].not_sent, None);
    assert_eq!(listed[3].not_sent, None);

    // Neither default_session nor note_session picks a refused conversation when it is newest.
    let newest_refused_at = t + 20_000;
    journal_refused_commit(
        &path,
        "c-new-newest",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.5", "title": "newest refused", "status": "open",
                   "agent_actor": NIXIE, "created_by_actor": ANA, "created_by_client": "dev1",
                   "parent_session": null, "invite": "[]", "archived": false,
                   "created_at_ms": newest_refused_at, "last_activity_ms": newest_refused_at,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    let default = sessions::default_session(
        std::slice::from_ref(&w.alpha),
        Some(NIXIE),
        &HashMap::new(),
        now(),
    )
    .expect("default");
    assert_eq!(
        default.session_id.as_deref(),
        Some("dev1.3"),
        "default_session skips refused conversations"
    );
    let (note_target, note_reason) = sessions::note_session(
        std::slice::from_ref(&w.alpha),
        Some(NIXIE),
        &HashMap::new(),
        "alpha",
        now(),
    )
    .expect("note_session");
    assert_eq!(note_reason, None);
    assert_eq!(
        note_target.session_id.as_deref(),
        Some("dev1.3"),
        "note_session skips refused conversations"
    );
    #[cfg(feature = "spoken")]
    assert_eq!(
        crate::spoken::main_session(
            std::slice::from_ref(&w.alpha),
            NIXIE,
            &HashMap::new(),
            now(),
        ),
        Some(crate::spoken::MainSession::Existing(
            sessions::AgentSessionRef {
                database: "alpha".to_owned(),
                session_id: "dev1.3".to_owned(),
            }
        )),
        "spoken::main_session skips refused conversations"
    );

    // Opening dev1.2 shows its message with its text and refusal sentence, read-only.
    let (view, newest) = timeline::view(
        &w.alpha,
        "dev1.2",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("refused conversation opens");
    assert!(view.read_only && !view.archived && view.complete);
    assert_eq!(view.not_sent.as_deref(), Some(scope_sentence));
    assert_eq!(view.note, None);
    assert_eq!(
        newest, None,
        "opening a refused conversation marks no read point"
    );
    assert_eq!(view.messages.len(), 1);
    assert_eq!(
        view.messages[0].body,
        "plan the weekly review\nwith details"
    );
    assert_eq!(view.messages[0].state, Some(AgentMessageStateVm::Refused));
    assert_eq!(view.messages[0].note.as_deref(), Some(scope_sentence));
    assert_eq!(
        view.items,
        vec![timeline::AgentTimelineItemVm::Message {
            message_id: "m-new-1".to_owned()
        }]
    );

    // Opening dev1.5 (no first message, like /new) still shows the refusal sentence in view.note.
    let (empty_view, _) = timeline::view(
        &w.alpha,
        "dev1.5",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("message-less refused conversation opens");
    assert!(empty_view.messages.is_empty());
    assert_eq!(empty_view.not_sent.as_deref(), Some(scope_sentence));
    assert_eq!(empty_view.note.as_deref(), Some(scope_sentence));

    // A refused conversation whose creation and first message were separate commits (model pick).
    journal_refused_commit(
        &path,
        "c-split-session",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.6", "title": "", "status": "open",
                   "agent_actor": NIXIE, "created_by_actor": ANA, "created_by_client": "dev1",
                   "parent_session": null, "invite": "[]", "archived": false,
                   "created_at_ms": t + 2_000, "last_activity_ms": t + 2_000,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    journal_refused_commit(
        &path,
        "c-split-message",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "messages",
            json!({"id": "m-split", "session_id": "dev1.6",
                   "page_key": sessions::page_key("dev1.6", &sessions::month(t + 2_000)),
                   "role": "person", "body": "separate commit message",
                   "created_at_ms": t + 2_000, "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    let split_row = sessions::rows(&w.alpha, now())
        .into_iter()
        .find(|r| r.session_id == "dev1.6")
        .expect("split refused row");
    assert_eq!(split_row.title, "separate commit message");
    let (split_view, _) = timeline::view(
        &w.alpha,
        "dev1.6",
        &Opened::default(),
        &HashMap::new(),
        now(),
    )
    .expect("split refused view");
    assert_eq!(split_view.messages.len(), 1);
    assert_eq!(split_view.messages[0].body, "separate commit message");
    assert_eq!(split_view.messages[0].note.as_deref(), Some(scope_sentence));

    // A database with zero accepted sessions still shows its refused first conversation.
    let beta_path = w._dir.path().join("beta.sqlite");
    journal_refused_commit(
        &beta_path,
        "c-beta-first",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.1", "title": "first in empty db", "status": "open",
                       "agent_actor": NIXIE, "created_by_actor": ANA, "created_by_client": "dev1",
                       "parent_session": null, "invite": "[]", "archived": false,
                       "created_at_ms": t, "last_activity_ms": t,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-beta-1", "session_id": "dev1.1",
                       "page_key": sessions::page_key("dev1.1", &sessions::month(t)),
                       "role": "person", "body": "first in empty db",
                       "created_at_ms": t, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );
    let beta_rows = sessions::rows(&w.beta, now());
    assert_eq!(beta_rows.len(), 1);
    assert_eq!(beta_rows[0].session_id, "dev1.1");
    assert_eq!(beta_rows[0].not_sent.as_deref(), Some(scope_sentence));
}

#[test]
fn a_refused_rename_is_no_new_conversation_and_an_old_refused_conversation_is_not_shown() {
    let w = world();
    let day = 86_400_000_i64;
    let current = now();
    let old = current - 31 * day;
    let recent = current - day;
    let path = w._dir.path().join("alpha.sqlite");

    // Held session that also has a refused creation commit under the same id: not shown twice.
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, recent, false, None))
        .expect("held");
    journal_refused_commit(
        &path,
        "c-held-same-id",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.1", "title": "duplicate", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": recent, "last_activity_ms": recent,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    // A refused rename of an absent session (no agent_actor): must NOT appear as a new conversation.
    journal_refused_commit(
        &path,
        "c-rename",
        "hq.v3.not_member",
        "not member",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.9", "title": "renamed gone",
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    // An old refused new conversation (1 ms past 30 days): must NOT appear.
    let just_past = current - 30 * day - 1;
    journal_refused_commit(
        &path,
        "c-old-new",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.10", "title": "too old", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": old, "last_activity_ms": old,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    journal_refused_commit(
        &path,
        "c-just-past-new",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.13", "title": "1 ms past 30d", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": just_past, "last_activity_ms": just_past,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    // Another actor's refused new conversation: must NOT appear.
    journal_refused_commit(
        &path,
        "c-other-actor-new",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.14", "title": "other actor", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": recent, "last_activity_ms": recent,
                   "author_actor": BEN, "author_client": "dev2"}),
        )],
    );
    // A superseded refused new conversation: must NOT appear.
    journal_refused_commit(
        &path,
        "c-superseded-new",
        "sync.scope_revoked",
        "revoked",
        "superseded",
        &[(
            "sessions",
            json!({"id": "dev1.11", "title": "superseded", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": recent, "last_activity_ms": recent,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    // One valid recent active refused new conversation: MUST appear.
    journal_refused_commit(
        &path,
        "c-recent-new",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "sessions",
            json!({"id": "dev1.12", "title": "recent refused", "status": "open",
                   "agent_actor": NIXIE, "created_at_ms": recent, "last_activity_ms": recent,
                   "author_actor": ANA, "author_client": "dev1"}),
        )],
    );

    let rows = sessions::rows(&w.alpha, current);
    let mut ids: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(ids, ["dev1.1", "dev1.12"]);
    assert!(
        timeline::view(
            &w.alpha,
            "dev1.10",
            &Opened::default(),
            &HashMap::new(),
            current
        )
        .is_err(),
        "an old refused conversation does not open"
    );
    assert!(
        timeline::view(
            &w.alpha,
            "dev1.9",
            &Opened::default(),
            &HashMap::new(),
            current
        )
        .is_err(),
        "a refused rename does not open as a conversation"
    );
}

#[test]
fn refused_mention_and_reused_session_id_stay_isolated() {
    let w = world();
    let current = now();
    let parent_at = current - 120_000;
    let refused_at = current - 60_000;
    let reused_at = current - 10_000;
    w.alpha
        .replica
        .mutate(session("dev1.1", NIXIE, parent_at, false, None))
        .expect("parent");
    let path = w._dir.path().join("alpha.sqlite");

    // A refused @mention child session belongs to `mention::refused`, never
    // to the top-level conversation list.
    journal_refused_commit(
        &path,
        "c-refused-mention",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.2", "title": "", "status": "open",
                       "agent_actor": STEWARD, "parent_session": "dev1.1",
                       "created_at_ms": refused_at, "last_activity_ms": refused_at,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-refused-mention", "session_id": "dev1.2",
                       "page_key": sessions::page_key("dev1.2", &sessions::month(refused_at)),
                       "role": "person", "body": "@steward check this",
                       "created_at_ms": refused_at, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );
    let listed = sessions::rows(&w.alpha, current);
    assert_eq!(
        listed
            .iter()
            .map(|r| r.session_id.as_str())
            .collect::<Vec<_>>(),
        ["dev1.1"],
        "a refused @mention must not appear as a top-level refused conversation"
    );
    assert!(
        timeline::view(
            &w.alpha,
            "dev1.2",
            &Opened::default(),
            &HashMap::new(),
            current
        )
        .is_err(),
        "a refused @mention does not open as a standalone refused conversation"
    );

    // An earlier refused top-level creation (1-commit) and a separate earlier
    // refused message (as in a 3-commit pick creation) for `dev1.3`.
    journal_refused_commit(
        &path,
        "c-old-new-1",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.3", "title": "old draft", "status": "open",
                       "agent_actor": NIXIE, "parent_session": null,
                       "created_at_ms": refused_at, "last_activity_ms": refused_at,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-old-new-1", "session_id": "dev1.3",
                       "page_key": sessions::page_key("dev1.3", &sessions::month(refused_at)),
                       "role": "person", "body": "old draft body",
                       "created_at_ms": refused_at, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );
    journal_refused_commit(
        &path,
        "c-old-new-pick-msg",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "messages",
            json!({"id": "m-old-pick", "session_id": "dev1.3",
                   "page_key": sessions::page_key("dev1.3", &sessions::month(refused_at + 1)),
                   "role": "person", "body": "old pick body",
                   "created_at_ms": refused_at + 1, "author_actor": ANA, "author_client": "dev1"}),
        )],
    );

    // Later, the person starts a new conversation that reuses `dev1.3` and
    // succeeds, then sends one plain message into it that is refused.
    w.alpha
        .replica
        .mutate(session("dev1.3", STEWARD, reused_at, false, None))
        .expect("reused session");
    journal_refused_commit(
        &path,
        "c-reused-follow-up",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "messages",
            json!({"id": "m-reused-follow-up", "session_id": "dev1.3",
                   "page_key": sessions::page_key("dev1.3", &sessions::month(reused_at + 5)),
                   "role": "person", "body": "follow up in reused session",
                   "created_at_ms": reused_at + 5, "author_actor": ANA, "author_client": "dev1"}),
        )],
    );

    let (view, _) = timeline::view(
        &w.alpha,
        "dev1.3",
        &Opened::default(),
        &HashMap::new(),
        current,
    )
    .expect("reused session opens");
    let bodies: Vec<&str> = view.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(
        bodies,
        ["follow up in reused session"],
        "earlier refused creations under a reused id must not leak into the new session"
    );
    assert!(view.not_sent.is_none());
}

#[test]
fn sequential_refused_creations_and_split_pick_creation_stay_accurate() {
    let w = world();
    let current = now();
    let at = current - 30_000;
    let path = w._dir.path().join("alpha.sqlite");

    // Two sequential refused top-level creations sharing the same session id at
    // the exact same millisecond (first is older by journal seq, second is newer).
    journal_refused_commit(
        &path,
        "c-seq-older",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.5", "title": "first attempt", "status": "open",
                       "agent_actor": NIXIE, "parent_session": null,
                       "created_at_ms": at, "last_activity_ms": at,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-seq-older", "session_id": "dev1.5",
                       "page_key": sessions::page_key("dev1.5", &sessions::month(at)),
                       "role": "person", "body": "first attempt body",
                       "created_at_ms": at, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );
    journal_refused_commit(
        &path,
        "c-seq-newer",
        "hq.v3.not_allowed",
        "denied",
        "active",
        &[
            (
                "sessions",
                json!({"id": "dev1.5", "title": "", "status": "open",
                       "agent_actor": STEWARD, "parent_session": null,
                       "created_at_ms": at, "last_activity_ms": at,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            (
                "messages",
                json!({"id": "m-seq-newer", "session_id": "dev1.5",
                       "page_key": sessions::page_key("dev1.5", &sessions::month(at)),
                       "role": "person", "body": "second attempt body",
                       "created_at_ms": at, "author_actor": ANA, "author_client": "dev1"}),
            ),
        ],
    );

    let (view, _) = timeline::view(
        &w.alpha,
        "dev1.5",
        &Opened::default(),
        &HashMap::new(),
        current,
    )
    .expect("newer refused creation opens");
    let bodies: Vec<&str> = view.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(
        bodies,
        ["second attempt body"],
        "an older refused creation at the same ms must not leak into the newer refused view"
    );
    assert_eq!(view.agent_actor, STEWARD);

    // A 3-commit pick creation where the `sessions` commit succeeded (held in
    // replica) and the separate `messages` commit was refused at the same ms.
    w.alpha
        .replica
        .mutate(session("dev1.6", NIXIE, at, false, None))
        .expect("pick creation session succeeded");
    journal_refused_commit(
        &path,
        "c-pick-msg-refused",
        "sync.scope_revoked",
        "revoked",
        "active",
        &[(
            "messages",
            json!({"id": "m-pick-refused", "session_id": "dev1.6",
                   "page_key": sessions::page_key("dev1.6", &sessions::month(at)),
                   "role": "person", "body": "first message of split pick",
                   "created_at_ms": at, "author_actor": ANA, "author_client": "dev1"}),
        )],
    );
    let (pick_view, newest) = timeline::view(
        &w.alpha,
        "dev1.6",
        &Opened::default(),
        &HashMap::new(),
        current,
    )
    .expect("held split-pick session opens");
    assert_eq!(newest, None);
    assert_eq!(
        pick_view
            .messages
            .iter()
            .map(|m| m.body.as_str())
            .collect::<Vec<_>>(),
        ["first message of split pick"]
    );
}
