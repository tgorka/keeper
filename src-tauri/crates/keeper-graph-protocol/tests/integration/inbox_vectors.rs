//! `syncular/knowledge-graph.vectors.json`'s `proposal_inbox` (schema 16,
//! RG C-03) holds for this implementation: the inbox rows each transition
//! leaves, the `graph.proposals` list read with its refusals, and the
//! client's decoding of its answer. keeper-hq's server copies the same
//! entries.

use keeper_graph_protocol::inbox::{self, Caller, InboxPush, ReviewerRow, Revision};
use keeper_graph_protocol::wire::{self, ProposalsPage};
use keeper_graph_protocol::Refusal;
use serde_json::{Map, Value};

const CORPUS: &str = include_str!("../../../../../syncular/knowledge-graph.vectors.json");

fn block() -> Value {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vector JSON");
    corpus["proposal_inbox"].clone()
}

fn entries(block: &Value, key: &str) -> Vec<Value> {
    let entries = block[key].as_array().expect(key).clone();
    assert!(!entries.is_empty(), "{key}");
    entries
}

fn id(entry: &Value) -> &str {
    entry["id"].as_str().expect("id")
}

fn revisions(value: &Value) -> Vec<Revision> {
    serde_json::from_value(value.clone()).expect("revisions")
}

fn after(params: &Value) -> Option<&str> {
    params.get("after").and_then(Value::as_str)
}

fn limit(params: &Value) -> u32 {
    params["limit"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .expect("limit")
}

fn rows(value: &Value) -> Vec<Map<String, Value>> {
    value
        .as_array()
        .expect("rows")
        .iter()
        .map(|row| row.as_object().expect("row").clone())
        .collect()
}

#[test]
fn list_vectors_hold() {
    let block = block();
    let graph = block["graph"].as_str().expect("graph");
    let now = block["now_ms"].as_u64().expect("now_ms");
    let stored = revisions(&block["revisions"]);
    let mut listed = 0;
    let mut refused = 0;
    for entry in entries(&block, "lists") {
        let caller: Caller = serde_json::from_value(entry["caller"].clone()).expect("caller");
        let got = inbox::list(graph, &stored, &caller, &entry["params"], now);
        let name = id(&entry);
        let expect = &entry["expect"];
        match expect.get("refusal") {
            Some(code) => {
                refused += 1;
                let refusal = got.expect_err(name);
                assert_eq!(refusal.code(), code, "{name}");
            }
            None => {
                listed += 1;
                let want: ProposalsPage =
                    serde_json::from_value(expect.clone()).expect("expected page");
                assert_eq!(got.expect(name), want, "{name}");
            }
        }
    }
    assert!(listed > 0 && refused > 0);
}

/// Every page the rule lists is a page the client's decoder reads back for
/// the same `(after, limit)`: the server and the client agree on order,
/// bounds and `next`.
#[test]
fn every_listed_page_decodes() {
    let block = block();
    for entry in entries(&block, "lists") {
        let expect = &entry["expect"];
        if expect.get("refusal").is_some() {
            continue;
        }
        let params = &entry["params"];
        let page = wire::decode_proposals_page(
            after(params),
            limit(params),
            vec![expect.as_object().expect("page").clone()],
        )
        .unwrap_or_else(|e| panic!("{}: {e}", id(&entry)));
        assert_eq!(
            serde_json::to_value(page).expect("page"),
            *expect,
            "{}",
            id(&entry)
        );
    }
}

#[test]
fn inbox_vectors_hold() {
    let block = block();
    for entry in entries(&block, "inboxes") {
        let got: Vec<ReviewerRow> = revisions(&entry["revisions"])
            .iter()
            .flat_map(inbox::reviewer_rows)
            .collect();
        let want: Vec<ReviewerRow> =
            serde_json::from_value(entry["rows"].clone()).expect("expected rows");
        assert_eq!(got, want, "{}", id(&entry));
        for row in &got {
            assert_eq!(
                row.id,
                inbox::reviewer_row_id(&row.proposal_id, &row.revision, &row.reviewer_actor),
                "{}",
                id(&entry)
            );
        }
    }
}

/// A command's own push writes `kg_proposal_reviewers` rows under exactly
/// the reviewers of the revisions it moves — whoever pushes — and no other
/// `kg_reviewer` value: a propose the new revision's and the superseded
/// one's, a decide the decided revision's.
#[test]
fn push_vectors_hold() {
    let block = block();
    for entry in entries(&block, "pushes") {
        let revision: Revision =
            serde_json::from_value(entry["revision"].clone()).expect("revision");
        let superseded: Option<Revision> =
            serde_json::from_value(entry["superseded"].clone()).expect("superseded");
        let push = match entry["command"].as_str().expect("command") {
            "propose" => InboxPush::Propose {
                revision: &revision,
                superseded: superseded.as_ref(),
            },
            "decide" => {
                assert!(entry.get("superseded").is_none(), "{}", id(&entry));
                InboxPush::Decide {
                    revision: &revision,
                }
            }
            other => panic!("{}: command {other}", id(&entry)),
        };
        let writes: Vec<String> = serde_json::from_value(entry["writes"].clone()).expect("writes");
        let ok = entry["ok"].as_bool().expect("ok");
        assert_eq!(inbox::push_allows(&push, &writes), ok, "{}", id(&entry));
        if ok {
            // An allowed push writes exactly the rows of the revisions it moves.
            let mut want: Vec<&str> = writes.iter().map(String::as_str).collect();
            want.sort_unstable();
            want.dedup();
            let got: Vec<&str> = inbox::push_reviewer_values(&push).into_iter().collect();
            assert_eq!(got, want, "{}", id(&entry));
        }
    }
}

#[test]
fn answer_vectors_decode_or_refuse() {
    let block = block();
    for entry in entries(&block, "answers") {
        let after = entry["after"].as_str();
        let limit = limit(&entry);
        let got = wire::decode_proposals_page(after, limit, rows(&entry["rows"]));
        if entry["ok"].as_bool().expect("ok") {
            got.unwrap_or_else(|e| panic!("{}: {e}", id(&entry)));
        } else {
            assert_eq!(got, Err(Refusal::UnsupportedVersion), "{}", id(&entry));
        }
    }
}

/// The client's params builder sends only what the rule admits, and
/// refuses locally what the rule would refuse `invalid_request`.
#[test]
fn params_builder_agrees_with_the_rule() {
    let block = block();
    let graph = block["graph"].as_str().expect("graph");
    let stored = revisions(&block["revisions"]);
    let caller: Caller = serde_json::from_value(serde_json::json!({
        "actor_id": "person-a", "kind": "person", "reads_graph": true, "reviewer": true,
        "labels": [],
    }))
    .expect("caller");
    let first = stored[0].id.as_str();
    for (after, limit) in [(None, 1), (None, 100), (Some(first), 7)] {
        let params = wire::proposals_params(None, after, limit).expect("valid params");
        inbox::list(graph, &stored, &caller, &params, 0).expect("the rule admits them");
    }
    for (after, limit) in [
        (None, 0),
        (None, 101),
        (Some(""), 1),
        (Some("01JP0000000000000000000001/0"), 1),
        (Some("01JP0000000000000000000001"), 1),
    ] {
        assert_eq!(
            wire::proposals_params(None, after, limit),
            Err(Refusal::InvalidChange),
            "{after:?} {limit}"
        );
    }
}
