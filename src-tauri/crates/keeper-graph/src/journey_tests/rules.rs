//! Wire door gating, proposal planning and `graph.set_rules` tests.

use std::time::Duration;

use keeper_graph_api::GraphEditAnswerVm;
use keeper_ports::LinkState;
use keeper_runtime_api::{Door, ErrorCode};
use serde_json::{json, Value};

use super::*;

/// E01-REQ-15, E01-REQ-20: the same edit over the MCP door (keeper's own
/// listener, proposals only) reaches `graph.propose` with the change it
/// plans: nothing queued, the replica unchanged, the host's `proposed`
/// called once.
#[tokio::test(flavor = "current_thread")]
async fn a_proposing_doors_edit_is_proposed_as_its_planned_change() {
    a_doors_edit_is_proposed(Door::Mcp).await;
}

/// E04-REQ-08 (story E04 S1): the browser door's edit is the MCP door's —
/// capped at `propose` on keeper's own listener, proposed as its planned
/// change, nothing kept.
#[tokio::test(flavor = "current_thread")]
async fn the_web_doors_edit_is_proposed_as_its_planned_change() {
    a_doors_edit_is_proposed(Door::Web).await;
}

/// J1.2's proposal through `door`, a door capped at `propose`.
async fn a_doors_edit_is_proposed(door: Door) {
    let w = wire();
    let edit = json!({"kind": "set_property", "node_id": id(HARBOR), "key": "okf:status",
                      "value": {"kind": "text", "value": "Reviewed"}});
    let answer = w
        .wire
        .call(
            door,
            "c1",
            "graph.edit",
            json!({"target": target(), "edit": edit}),
        )
        .await
        .expect("proposed");
    assert_eq!(answer["ok"], true, "{answer}");
    let commands = w.recording.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    let (operation, params) = &commands[0];
    assert!(operation.contains("propose"), "{operation}");
    let ops = ops_in(params).expect("the proposed change");
    assert_eq!(ops.len(), 1, "{params}");
    assert_eq!(ops[0]["op"], "update_node");
    assert_eq!(ops[0]["id"], id(HARBOR));
    assert_eq!(ops[0]["expected_revision"], "1", "the replica's revision");
    assert_eq!(ops[0]["set_properties"]["okf:status"], "Reviewed");
    assert_eq!(
        *w.host.proposed.lock().expect("lock"),
        [("graph.edit".to_owned(), "graph.propose".to_owned())]
    );
    let pending = w
        .local
        .call("graph.pending", json!({"target": target()}))
        .await
        .expect("pending");
    assert_eq!(pending["entries"], json!([]), "nothing queued");
    let rows = w
        .replica
        .query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            &[json!(DB), json!(id(HARBOR))],
        )
        .expect("read");
    assert!(
        rows[0]["properties"]
            .as_str()
            .expect("text")
            .contains("\"draft\""),
        "replica unchanged"
    );
    // A plan the replica refuses is the proposal's refusal.
    let refused = w
        .wire
        .call(
            door,
            "c2",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "set_property", "node_id": id(HARBOR),
                   "key": "okf:status", "value": {"kind": "text", "value": "draft"}}}),
        )
        .await
        .expect_err("refused");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert_eq!(refused.detail, "okf:status already holds that value.");
    assert_eq!(w.recording.commands().len(), 1, "nothing more proposed");
    let _ = &w.dir;
}

/// E01-REQ-15: an edit that does not decode, or a member beside it, is
/// refused by `to_proposal`, before anything is proposed.
#[tokio::test(flavor = "current_thread")]
async fn an_undecodable_edit_is_refused_by_to_proposal() {
    let w = wire();
    for (n, input, pointer) in [
        (
            1,
            json!({"target": target(), "edit": {"kind": "set_title", "node_id": id(HARBOR),
                   "title": "x", "bogus": 1}}),
            "/edit",
        ),
        (
            2,
            json!({"target": target(), "edit": {"kind": "no_such_edit"}}),
            "/edit",
        ),
        (
            3,
            json!({"target": target(), "edit": {"kind": "archive_node", "node_id": id(HARBOR)},
                   "extra": 1}),
            "/extra",
        ),
    ] {
        let error = w
            .wire
            .call(Door::Mcp, &format!("u{n}"), "graph.edit", input)
            .await
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{error:?}");
        assert_eq!(error.reason, pointer, "{error:?}");
    }
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
}

/// E01-REQ-14 over the CLI door (writes applied): the edit is kept in the
/// queue as a person's, nothing proposed.
#[tokio::test(flavor = "current_thread")]
async fn the_cli_doors_edit_is_kept() {
    let w = wire();
    // Offline, so it waits here: with the link up it is sent at once.
    *w.recording.link.lock().expect("lock") = LinkState::Offline;
    let answer = w
        .wire
        .call(
            Door::Cli,
            "k1",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "set_priority",
                   "node_id": id(LIGHTS), "priority": "high"}}),
        )
        .await
        .expect("kept");
    assert_eq!(answer["kept"], true, "{answer}");
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
    let pending = w
        .local
        .call("graph.pending", json!({"target": target()}))
        .await
        .expect("pending");
    assert_eq!(pending["entries"].as_array().map(Vec::len), Some(1));
}

/// The proposal form refuses it too, before anything is proposed.
#[tokio::test(flavor = "current_thread")]
async fn an_entry_node_is_not_proposed_by_graph_edit() {
    let w = wire();
    let error = w
        .wire
        .call(
            Door::Mcp,
            "e1",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "create_entry_node",
                   "entry_id": id(5002), "title": "Photos"}}),
        )
        .await
        .expect_err("refused");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(error.reason, "invalid_change");
    assert_eq!(
        error.detail,
        "A file's or folder's node is made from the file itself, not here."
    );
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
}

/// `graph.cypher` knows who asks: a caller on the socket is an agent, and the
/// place it leaves free is the person's at this device.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_query_from_the_socket_leaves_the_person_a_place() {
    use crate::cypher::asked::RUNS;
    let w = wire();
    let input = json!({"target": target(), "query": "RETURN 1 AS x"});
    let mut agents = Vec::new();
    while let Some(place) = RUNS.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    let by_wire = w.wire.call(Door::Cli, "w1", "graph.cypher", input.clone());
    let by_wire = by_wire.await.expect("an answer");
    assert!(by_wire["problem"].is_object(), "{by_wire}");
    let by_person = w.local.call("graph.cypher", input.clone()).await;
    assert_eq!(by_person.expect("an answer")["rows"][0][0]["value"], 1);
    drop(agents);
    let by_wire = w.wire.call(Door::Cli, "w2", "graph.cypher", input);
    assert_eq!(by_wire.await.expect("an answer")["rows"][0][0]["value"], 1);
}

/// A CLI-door edit of a node with the person's edit waiting is refused:
/// the person's entry stays queued, nothing is withdrawn; another node's
/// edit is kept.
#[tokio::test(flavor = "current_thread")]
async fn a_wire_edit_never_joins_the_persons_waiting_edit() {
    let w = wire();
    // Offline, so it waits here: with the link up it is sent at once.
    *w.recording.link.lock().expect("lock") = LinkState::Offline;
    let persons: GraphEditAnswerVm = serde_json::from_value(
        w.local
            .call(
                "graph.edit",
                json!({"target": target(), "edit": {"kind": "set_priority",
                       "node_id": id(HARBOR), "priority": "low"}}),
            )
            .await
            .expect("an answer"),
    )
    .expect("shape");
    assert!(persons.kept, "{persons:?}");
    let person_id = persons.request_id.expect("id");
    let refused: GraphEditAnswerVm = serde_json::from_value(
        w.cli_edit(
            "w1",
            json!({"kind": "add_tag", "node_id": id(HARBOR), "tag": "field"}),
        )
        .await
        .expect("an answer"),
    )
    .expect("shape");
    assert!(!refused.ok && !refused.kept, "{refused:?}");
    assert_eq!(refused.sentence, crate::module::WAITING_HERE);
    assert_eq!(
        w.pending().await,
        [(person_id.clone(), "queued".to_owned())]
    );
    let other: GraphEditAnswerVm = serde_json::from_value(
        w.cli_edit(
            "w2",
            json!({"kind": "set_priority", "node_id": id(LIGHTS), "priority": "high"}),
        )
        .await
        .expect("an answer"),
    )
    .expect("shape");
    assert!(other.kept, "{other:?}");
    let pending = w.pending().await;
    assert_eq!(pending.len(), 2);
    assert!(
        pending.iter().all(|(_, state)| state == "queued"),
        "{pending:?}"
    );
    assert!(w.recording.commands().is_empty());
}

/// Over the CLI door (writes applied), an edit naming a Guidance or a
/// Vocabulary node, or a `guidance_scope` edge, is proposed, never
/// queued; one naming an unknown node reaches `graph.propose` too, whose
/// plan over the replica refuses it.
#[tokio::test(flavor = "current_thread")]
async fn a_gated_edit_over_the_cli_door_is_proposed() {
    let w = wire();
    let cases = [
        json!({"kind": "set_title", "node_id": id(GUIDE), "title": "Guide 2"}),
        json!({"kind": "set_title", "node_id": id(VOCAB), "title": "Vocab 2"}),
        json!({"kind": "archive_connection", "edge_id": id(GUIDE_EDGE)}),
    ];
    for (n, edit) in cases.iter().enumerate() {
        let answer = w
            .cli_edit(&format!("g{n}"), edit.clone())
            .await
            .unwrap_or_else(|e| panic!("{edit}: {e:?}"));
        assert!(answer.get("descriptor").is_some(), "a proposal: {answer}");
        assert_eq!(w.recording.commands().len(), n + 1, "{edit}");
        assert_eq!(w.host.proposed.lock().expect("lock").len(), n + 1);
    }
    let unknown = w
        .cli_edit(
            "g9",
            json!({"kind": "set_title", "node_id": id(9_999), "title": "x"}),
        )
        .await
        .expect_err("refused by the plan");
    assert_eq!(unknown.code, ErrorCode::InvalidArgument);
    assert_eq!(unknown.reason, "invalid_change");
    assert_eq!(unknown.detail, crate::ui::NO_NODE);
    assert_eq!(w.recording.commands().len(), cases.len());
    assert!(w.pending().await.is_empty(), "nothing queued");
}

/// E06-REQ-15: a program's rules are a proposal in every door, also where writes
/// are applied, by either name: new ones, others in their place, and none any
/// more. What is proposed is the change it plans, whole, and nothing is kept.
#[tokio::test(flavor = "current_thread")]
async fn rules_a_program_writes_are_proposed() {
    const RULED: u32 = 30_100;
    let w = wire();
    let mut s = Seed::new();
    s.node(RULED, "Guidance", "Rules of Notes", json!({}));
    s.edge("guidance_scope", RULED, NOTES, json!({}));
    s.ops.push(upsert(
        "kg_contents",
        json!({"graph": DB, "id": id(RULED + 1), "owner_node_id": id(RULED), "revision": "4",
            "body": json!({"inline_text": "Mine."}).to_string(), "generated_by": null,
            "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server"}),
    ));
    w.replica.mutate(s.ops).expect("a place with rules");
    let before = w.replica.query("SELECT * FROM kg_contents", &[]);
    const TEXT: &str = "Cite your sources.";
    let say = |place: u32, rules: &str| json!({"node": id(place), "rules": rules});
    let edit = |place: u32, rules: &str| json!({"edit": {"kind": "set_rules", "node_id": id(place), "rules": rules}});
    let new = ["create_node", "create_content", "create_edge"].as_slice();
    let cases = [
        (Door::Cli, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Mcp, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Web, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Cli, "graph.edit", edit(WORK, TEXT), new),
        (Door::Mcp, "graph.propose", edit(WORK, TEXT), new),
        (
            Door::Cli,
            "graph.set_rules",
            say(NOTES, TEXT),
            &["update_content"],
        ),
        (
            Door::Cli,
            "graph.edit",
            edit(NOTES, TEXT),
            &["update_content"],
        ),
        (
            Door::Cli,
            "graph.set_rules",
            say(NOTES, ""),
            &["archive_node"],
        ),
    ];
    for (n, (door, operation, mut input, planned)) in cases.into_iter().enumerate() {
        input["target"] = target();
        let answer = w.wire.call(door, &format!("r{n}"), operation, input).await;
        let answer = answer.unwrap_or_else(|e| panic!("{door:?} {operation}: {e:?}"));
        assert!(answer.get("descriptor").is_some(), "a proposal: {answer}");
        let commands = w.recording.commands();
        assert_eq!(commands.len(), n + 1, "{door:?} {operation}");
        let (name, sent) = &commands[n];
        assert_eq!(name, "graph.propose");
        let ops = ops_in(sent).expect("the change");
        let names: Vec<_> = ops
            .iter()
            .map(|op| op["op"].as_str().expect("op"))
            .collect();
        assert_eq!(names, planned);
        let texts = ops
            .iter()
            .filter_map(|op| op["body"]["inline_text"].as_str());
        assert!(texts.into_iter().all(|text| text == TEXT));
        assert_eq!(w.host.proposed.lock().expect("lock").len(), n + 1);
    }
    assert!(w.pending().await.is_empty(), "nothing queued");
    let after = w.replica.query("SELECT * FROM kg_contents", &[]);
    assert_eq!(after.expect("read"), before.expect("read"), "as it was");
}

/// `graph.propose`'s edit form: a change and an edit together, neither, and
/// an edit the plan refuses (the drive's path lock).
#[tokio::test(flavor = "current_thread")]
async fn the_propose_edit_form_refuses_what_it_cannot_propose() {
    let w = wire();
    let fixed = |extra: Value| {
        let mut input = json!({"target": target(), "proposal_id": id(77_000),
            "base_revision": null, "reviewers": ["ana"], "expires_at_ms": 4_000_000_000_000_u64});
        if let (Some(input), Value::Object(extra)) = (input.as_object_mut(), extra) {
            input.extend(extra);
        }
        input
    };
    let edit = json!({"kind": "set_title", "node_id": id(HARBOR), "title": "x"});
    let change =
        json!({"ops": [{"op": "archive_node", "id": id(LIGHTS), "expected_revision": "1"}]});
    let both = w
        .local
        .call(
            "graph.propose",
            fixed(json!({"edit": edit, "change": change})),
        )
        .await
        .expect_err("both");
    assert_eq!(both.code, ErrorCode::InvalidArgument);
    assert_eq!(both.reason, "/change");
    let neither = w
        .local
        .call("graph.propose", fixed(json!({})))
        .await
        .expect_err("neither");
    assert_eq!(neither.code, ErrorCode::InvalidArgument, "{neither:?}");
    let locked = w
        .local
        .call(
            "graph.propose",
            fixed(json!({"edit": {"kind": "connect", "node_id": id(WORK),
                "relation": "contains", "outgoing": true,
                "target": {"kind": "existing", "id": id(FILE)}}})),
        )
        .await
        .expect_err("locked");
    assert_eq!(locked.reason, "invalid_change");
    assert!(locked.detail.contains(crate::ui::PARENT_LOCK), "{locked:?}");
    assert!(w.recording.commands().is_empty());
}
