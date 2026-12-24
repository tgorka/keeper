//! The graph's catalogue against the contract (123.2 AC5, AC12): the
//! hand-written schemas against `syncular/knowledge-graph.vectors.json`,
//! and the two pure functions over their committed vectors files.

use std::path::{Path, PathBuf};

use keeper_graph_api::{
    edit_gate, edit_to_proposal, propose_gate, rules_gate, rules_to_proposal, to_proposal,
    version_gate, wire_gate, EditVersion, OPERATIONS,
};
use keeper_graph_protocol::tag::normalise;
use keeper_graph_protocol::{change, proposal, value};
use keeper_runtime_api::{
    has_pointer, EdgeFacts, Effect, Facts, Gate, Kind, OperationSpec, ProposalForm,
};
use serde_json::{json, Map, Value};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read_json(path: &str) -> Value {
    let text = std::fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn contract() -> Value {
    read_json("syncular/knowledge-graph.vectors.json")
}

fn op(id: &str) -> &'static OperationSpec {
    OPERATIONS
        .iter()
        .find(|spec| spec.id == id)
        .unwrap_or_else(|| panic!("{id}"))
}

fn validator(id: &str) -> jsonschema::Validator {
    jsonschema::draft202012::new((op(id).input)().as_value()).expect("a valid 2020-12 schema")
}

fn target() -> Value {
    json!({"server": "https://hq.example", "domain": "work"})
}

fn targeted(payload: &Value) -> Value {
    let mut input = payload.as_object().cloned().unwrap_or_default();
    input.insert("target".into(), target());
    Value::Object(input)
}

fn change_accepted(payload: &Value) -> bool {
    change::parse(payload, normalise).is_ok()
}

/// AC5: every change vector the rules accept validates against
/// `graph.apply`'s input schema (and `graph.enqueue`'s, the same one).
#[test]
fn accepted_changes_validate_against_the_apply_schema() {
    let apply = validator("graph.apply");
    let enqueue = validator("graph.enqueue");
    let mut accepted = 0;
    for entry in contract()["changes"].as_array().expect("changes") {
        let text = entry["json"].as_str().expect("json text");
        let Ok(payload) = value::parse(text.as_bytes()) else {
            continue;
        };
        if !change_accepted(&payload) {
            continue;
        }
        accepted += 1;
        let input = targeted(&payload);
        for (name, schema) in [("apply", &apply), ("enqueue", &enqueue)] {
            let errors: Vec<String> = schema.iter_errors(&input).map(|e| e.to_string()).collect();
            assert!(errors.is_empty(), "{name} {}: {errors:?}", entry["id"]);
        }
    }
    assert!(accepted >= 20, "only {accepted} accepted change vectors");
}

/// AC5: an extra or a missing top-level key is refused by the schema and
/// by `change::parse` alike.
#[test]
fn an_extra_or_missing_top_level_key_is_refused_by_both() {
    let apply = validator("graph.apply");
    let good = json!({"ops": [{"op": "create_node", "id": "01JF0000000000000000000005",
        "kind": "Concept", "title": "T", "description": null, "properties": {}}]});
    assert!(change_accepted(&good));
    assert!(apply.is_valid(&targeted(&good)));
    let mut extra = good.clone();
    extra["surprise"] = json!(1);
    let missing = json!({"approval_id": "a"});
    for (label, payload) in [("extra", extra), ("missing ops", missing)] {
        assert!(!change_accepted(&payload), "{label}: parse");
        assert!(!apply.is_valid(&targeted(&payload)), "{label}: schema");
    }
    // The target itself is required.
    assert!(!apply.is_valid(&good));
}

/// AC5: a node created in the change is tagged with `expected_revision:
/// null` (the parser requires it), so the schema of every op that carries a
/// change accepts that payload; a tag of a known node keeps its string
/// revision, and a non-string non-null one is refused by both.
#[test]
fn a_tag_on_a_node_created_in_the_same_change_validates() {
    let node = "01JF0000000000000000000005";
    let create = json!({"op": "create_node", "id": node, "kind": "Concept", "title": "T",
        "description": null, "properties": {}});
    let tag = |op: &str, revision: Value| json!({"op": op, "node_id": node, "tag": "t", "expected_revision": revision});
    let propose = validator("graph.propose");
    let proposed = |change: &Value| {
        json!({"target": target(), "proposal_id": "01JF0000000000000000000099",
            "base_revision": null, "change": change, "reviewers": ["ana"],
            "expires_at_ms": null})
    };
    for op in ["add_tag", "remove_tag"] {
        let fresh = json!({"ops": [create.clone(), tag(op, Value::Null)]});
        let known = json!({"ops": [tag(op, json!("1"))]});
        let wrong = json!({"ops": [tag(op, json!(1))]});
        assert!(change_accepted(&fresh), "{op}: parse fresh");
        assert!(change_accepted(&known), "{op}: parse known");
        assert!(!change_accepted(&wrong), "{op}: parse wrong");
        for id in ["graph.apply", "graph.enqueue"] {
            let schema = validator(id);
            assert!(schema.is_valid(&targeted(&fresh)), "{id} {op}: fresh");
            assert!(schema.is_valid(&targeted(&known)), "{id} {op}: known");
            assert!(!schema.is_valid(&targeted(&wrong)), "{id} {op}: wrong");
        }
        assert!(propose.is_valid(&proposed(&fresh)), "propose {op}: fresh");
        assert!(propose.is_valid(&proposed(&known)), "propose {op}: known");
        assert!(!propose.is_valid(&proposed(&wrong)), "propose {op}: wrong");
    }
}

/// AC5: on the propose vectors, `graph.propose`'s schema accepts what
/// `proposal::parse` accepts.
#[test]
fn the_propose_schema_accepts_what_the_parser_accepts() {
    let propose = validator("graph.propose");
    let decide = validator("graph.decide");
    let (mut proposals, mut decisions) = (0, 0);
    for entry in contract()["proposals"].as_array().expect("proposals") {
        if let Some(payload) = entry.get("payload") {
            if proposal::parse(payload, normalise).is_ok() {
                proposals += 1;
                let errors: Vec<String> = propose
                    .iter_errors(&targeted(payload))
                    .map(|e| e.to_string())
                    .collect();
                assert!(errors.is_empty(), "{}: {errors:?}", entry["id"]);
            }
        }
        if let Some(payload) = entry.get("decide") {
            let parsed = proposal::parse_decide(payload).is_ok();
            decisions += 1;
            assert_eq!(
                decide.is_valid(&targeted(payload)),
                parsed,
                "decide {}",
                entry["id"]
            );
        }
    }
    assert!(proposals >= 4, "{proposals}");
    assert!(decisions >= 4, "{decisions}");
}

/// Every entry: a graph id, its wire pointers in its input schema, and the
/// five decide operations of class decide.
#[test]
fn every_operation_is_well_formed() {
    assert_eq!(OPERATIONS.len(), 38);
    for spec in OPERATIONS {
        assert!(spec.id.starts_with("graph."), "{}", spec.id);
        let input = (spec.input)();
        assert!(has_pointer(&input, "/target"), "{}", spec.id);
        for pointer in spec
            .wire_forbid
            .iter()
            .chain(spec.wire_fix.iter().map(|(p, _)| p))
        {
            assert!(has_pointer(&input, pointer), "{} {pointer}", spec.id);
        }
        for path in spec.vectors {
            assert!(root().join(path).is_file(), "{} {path}", spec.id);
        }
    }
    let mut decide: Vec<&str> = OPERATIONS
        .iter()
        .filter(|s| s.effect == Effect::Decide)
        .map(|s| s.id)
        .collect();
    decide.sort_unstable();
    assert_eq!(
        decide,
        [
            "graph.acknowledge",
            "graph.decide",
            "graph.discard",
            "graph.export",
            "graph.reverse"
        ]
    );
}

#[test]
fn context_operations_are_reads_and_keep_execution_ids_out_of_responses() {
    for id in [
        "graph.context_map",
        "graph.context_query",
        "graph.context_check",
    ] {
        let spec = op(id);
        assert_eq!((spec.kind, spec.effect), (Kind::Query, Effect::Read));
        assert_eq!(spec.proposal, ProposalForm::None);
        assert!(has_pointer(&(spec.input)(), "/execution_id"));
        let output = (spec.output)();
        assert!(!has_pointer(&output, "/execution_id"));
        for pointer in spec.concise {
            assert!(has_pointer(&output, pointer), "{id} {pointer}");
        }
        if id == "graph.context_check" {
            assert!(spec.page.is_none());
        } else {
            let page = spec.page.expect("context page");
            assert_eq!(
                (page.cursor, page.limit, page.next),
                ("/continuation", "/limit", "/continuation")
            );
        }
    }
}

/// INV-3, E01-REQ-12: the river journey's two reads are queries of effect
/// `read` (never `decide` or `secret`), addressed at `/target`, and need
/// no proposal and no wire rule.
#[test]
fn the_river_reads_are_plain_reads() {
    for id in [
        "graph.river",
        "graph.view_node",
        "graph.cypher",
        "graph.vocabulary",
    ] {
        let spec = OPERATIONS
            .iter()
            .find(|s| s.id == id)
            .unwrap_or_else(|| panic!("{id} listed"));
        assert_eq!(spec.kind, Kind::Query, "{id}");
        assert_eq!(spec.effect, Effect::Read, "{id}");
        assert_eq!(spec.proposal, ProposalForm::None, "{id}");
        assert!(
            spec.wire_forbid.is_empty() && spec.wire_fix.is_empty(),
            "{id}"
        );
        assert!(
            spec.wire_gate.is_none() && spec.to_proposal.is_none(),
            "{id}"
        );
        assert!(spec.page.is_none(), "{id}");
    }
}

/// INV-3, E01-REQ-20: the journey's search and freshness are reads (a
/// query and a stream, never `decide` or `secret`); its edit is a write
/// whose proposal form is `graph.propose`, through `edit_to_proposal`, gated
/// by `edit_gate`.
#[test]
fn the_journey_operations_are_classed() {
    let find = op("graph.find");
    assert_eq!((find.kind, find.effect), (Kind::Query, Effect::Read));
    assert_eq!(find.proposal, ProposalForm::None);
    let page = find.page.expect("graph.find pages");
    assert_eq!(
        (page.cursor, page.limit, page.next),
        ("/after", "/limit", "/next")
    );
    let search = op("graph.search");
    assert_eq!((search.kind, search.effect), (Kind::Query, Effect::Read));
    assert_eq!(search.proposal, ProposalForm::None);
    assert_eq!(search.page.map(|p| p.next), Some("/next"));
    let level = op("graph.level");
    assert_eq!((level.kind, level.effect), (Kind::Query, Effect::Read));
    assert_eq!(level.proposal, ProposalForm::None);
    let page = level.page.expect("graph.level pages");
    assert_eq!(
        (page.cursor, page.limit, page.next),
        ("/after", "/limit", "/next")
    );
    let watch = op("graph.watch");
    assert_eq!((watch.kind, watch.effect), (Kind::Stream, Effect::Read));
    assert_eq!(watch.proposal, ProposalForm::None);
    for spec in [find, search, level, watch] {
        assert!(
            spec.wire_gate.is_none() && spec.to_proposal.is_none(),
            "{}",
            spec.id
        );
        assert!(
            spec.wire_forbid.is_empty() && spec.wire_fix.is_empty(),
            "{}",
            spec.id
        );
    }
    let edit = op("graph.edit");
    assert_eq!((edit.kind, edit.effect), (Kind::Command, Effect::Write));
    assert_eq!(edit.proposal, ProposalForm::Via("graph.propose"));
    let to = edit_to_proposal as fn(&Value) -> Result<Value, keeper_runtime_api::OpError>;
    assert_eq!(edit.to_proposal.map(|f| f as usize), Some(to as usize));
    let gate = edit_gate as fn(&Value, &dyn Facts) -> Gate;
    assert_eq!(edit.wire_gate.map(|g| g as usize), Some(gate as usize));
    // The enqueue stays the raw queue path, with no proposal form.
    assert_eq!(op("graph.enqueue").proposal, ProposalForm::None);
    let privileged: Vec<&str> = OPERATIONS
        .iter()
        .filter(|s| matches!(s.effect, Effect::Decide | Effect::Secret))
        .map(|s| s.id)
        .filter(|id| ["graph.find", "graph.watch", "graph.edit"].contains(id))
        .collect();
    assert!(privileged.is_empty());
}

/// E01-REQ-15: `edit_to_proposal` over its vectors: the edit forwarded as
/// it is beside the target, every case's refusal at its member; each
/// accepted output is `graph.propose`'s input once the dispatcher's fixed
/// fields are set.
#[test]
fn an_edit_s_to_proposal_over_its_vectors() {
    type To = fn(&Value) -> Result<Value, keeper_runtime_api::OpError>;
    let propose = validator("graph.propose");
    for (id, to, most) in [
        ("graph.edit", edit_to_proposal as To, 8),
        ("graph.set_rules", rules_to_proposal, 6),
    ] {
        let spec = op(id);
        assert_eq!(spec.proposal, ProposalForm::Via("graph.propose"));
        assert_eq!(spec.to_proposal.map(|f| f as usize), Some(to as usize));
        let cases = cases(spec.vectors[0]);
        assert!(cases.len() >= most);
        for case in cases {
            match to(&case["input"]) {
                Ok(output) => {
                    assert_eq!(output, case["expect"], "{}", case["id"]);
                    let mut input = output.as_object().cloned().expect("object");
                    input.insert("proposal_id".into(), json!("01JF0000000000000000000099"));
                    input.insert("base_revision".into(), Value::Null);
                    input.insert("reviewers".into(), json!(["ana"]));
                    input.insert("expires_at_ms".into(), json!(1_700_000_000_000_u64));
                    let errors: Vec<String> = propose
                        .iter_errors(&Value::Object(input))
                        .map(|e| e.to_string())
                        .collect();
                    assert!(errors.is_empty(), "{}: {errors:?}", case["id"]);
                }
                Err(error) => {
                    assert_eq!(error.code, keeper_runtime_api::ErrorCode::InvalidArgument);
                    assert_eq!(
                        json!({"invalid_argument": error.reason}),
                        case["expect"],
                        "{}",
                        case["id"]
                    );
                }
            }
        }
    }
}

/// E01-REQ-20, CR-4: `edit_gate` over its vectors: wire_gate's parity over
/// what an edit names, never a refusal. `rules_gate` over its own: a proposal,
/// whatever the rules are written on (D-92).
#[test]
fn the_edit_gates_over_their_vectors() {
    for (id, gate, most) in [
        (
            "graph.edit",
            edit_gate as fn(&Value, &dyn Facts) -> Gate,
            20,
        ),
        ("graph.set_rules", rules_gate, 5),
    ] {
        let spec = op(id);
        assert_eq!(spec.wire_gate.map(|g| g as usize), Some(gate as usize));
        let file = spec
            .vectors
            .iter()
            .find(|p| p.ends_with(".wire_gate.json"))
            .expect("a wire_gate vectors file");
        let cases = cases(file);
        assert!(cases.len() >= most);
        for case in cases {
            let answer = gate(&case["input"], &CaseFacts(case["facts"].clone()));
            assert!(!matches!(answer, Gate::Refuse(_)), "{}", case["id"]);
            assert_eq!(expected(&answer), case["expect"], "{file} {}", case["id"]);
        }
    }
}

/// Rules are no edit that `graph.edit` describes, for want of room there, and
/// yet one that it and `graph.propose` read; the gate is the same by any name.
#[test]
fn rules_are_an_edit_with_a_name_of_its_own() {
    let schema = json!((op("graph.edit").input)()).to_string();
    assert!(!schema.contains("set_rules"));
    let edit = json!({"kind": "set_rules", "node_id": "01JF0000000000000000000002", "rules": "x"});
    let read = keeper_graph_api::GraphEditVm::strict(&edit).expect("an edit");
    assert!(matches!(
        read,
        keeper_graph_api::GraphEditVm::SetRules { .. }
    ));
    let facts =
        CaseFacts(json!({"nodes": {"01JF0000000000000000000002": "Collection"}, "edges": {}}));
    for gate in [edit_gate as fn(&Value, &dyn Facts) -> Gate, propose_gate] {
        let answer = gate(&json!({"edit": edit}), &facts);
        assert_eq!(
            expected(&answer),
            json!({"propose_only": "gated_kind:Guidance"})
        );
    }
}

/// D-90: `version_gate` over its vectors: a program gives a version a name and takes
/// none away, and never says what a file was made from. The operation has no proposal
/// form, and its schema admits what the handler reads.
#[test]
fn the_version_gate_over_its_vectors() {
    let spec = op("graph.edit_version");
    assert_eq!((spec.kind, spec.effect), (Kind::Command, Effect::Write));
    assert_eq!(spec.proposal, ProposalForm::None);
    assert!(spec.to_proposal.is_none());
    let schema = validator(spec.id);
    let cases = cases(spec.vectors[0]);
    assert!(cases.len() >= 6);
    for case in cases {
        let answer = version_gate(&case["input"], &CaseFacts(case["facts"].clone()));
        assert_eq!(expected(&answer), case["expect"], "{}", case["id"]);
        let read = serde_json::from_value::<EditVersion>(case["input"].clone()).is_ok();
        // Of a member no kind has the schema of a tagged enum says nothing.
        if read {
            assert!(schema.is_valid(&case["input"]), "{}", case["id"]);
        } else {
            assert!(
                case["input"]["edit"].get("names").is_some(),
                "{}",
                case["id"]
            );
        }
    }
}

/// The replica's facts as a vectors case gives them.
struct CaseFacts(Value);

impl Facts for CaseFacts {
    fn node_kind(&self, id: &str) -> Option<String> {
        self.0["nodes"][id].as_str().map(str::to_owned)
    }
    fn edge(&self, id: &str) -> Option<EdgeFacts> {
        let edge = self.0["edges"].get(id)?;
        Some(EdgeFacts {
            edge_type: edge["type"].as_str()?.to_owned(),
            from_kind: edge["from_kind"].as_str().map(str::to_owned),
            to_kind: edge["to_kind"].as_str().map(str::to_owned),
        })
    }
}

/// What every kind of edit has in common is said once in the schema (B3), and it
/// admits the same as before: an edit of a kind it has, never a word, a list or
/// nothing in its place.
#[test]
fn the_edit_schema_says_once_that_an_edit_is_an_object() {
    let input = (op("graph.edit").input)();
    let edit = &input.as_value()["$defs"]["GraphEditVm"];
    let kinds = edit["oneOf"].as_array().expect("the kinds");
    assert_eq!(edit["type"], "object");
    assert!(kinds.len() > 20 && kinds.iter().all(|kind| kind.get("type").is_none()));
    let edit = validator("graph.edit");
    let asked = |edit: Value| json!({"target": target(), "edit": edit});
    let entry = "01JENTRY000000000000000001";
    for taken in [
        json!({"kind": "file_entry", "entry_id": entry}),
        json!({"kind": "unfile_entry", "entry_id": entry, "folder": entry, "filed": {}}),
        json!({"kind": "move_topic", "node_id": entry, "from": "a", "to": "b"}),
        json!({"kind": "set_property", "node_id": entry, "key": "k",
               "value": {"kind": "text", "value": "v"}}),
    ] {
        assert!(edit.is_valid(&asked(taken.clone())), "{taken}");
    }
    for refused in [
        json!("file_entry"),
        json!(null),
        json!([]),
        json!(1),
        json!({}),
        json!({"kind": "file_entry"}),
        json!({"kind": "set_property", "node_id": entry, "key": "k", "value": "v"}),
    ] {
        assert!(!edit.is_valid(&asked(refused.clone())), "{refused}");
    }
}

fn expected(gate: &Gate) -> Value {
    match gate {
        Gate::Pass => json!("pass"),
        Gate::Refuse(reason) => json!({"refuse": reason}),
        Gate::ProposeOnly(reason) => json!({"propose_only": reason}),
    }
}

fn cases(path: &str) -> Vec<Value> {
    read_json(path)["cases"].as_array().cloned().expect("cases")
}

/// AC12: `to_proposal` of every change vector is the committed output,
/// and once the dispatcher's fixed fields are set, a payload
/// `proposal::parse` accepts.
#[test]
fn to_proposal_over_its_vectors() {
    let file = op("graph.apply").vectors[0];
    let cases = cases(file);
    assert!(!cases.is_empty());
    for case in cases {
        let input = &case["input"];
        let mut change = input.as_object().cloned().expect("object");
        change.remove("target");
        assert!(change_accepted(&Value::Object(change)), "{}", case["id"]);
        let output = to_proposal(input).expect("to_proposal");
        assert_eq!(output, case["expect"], "{}", case["id"]);
        let mut payload: Map<String, Value> = output.as_object().cloned().expect("object");
        payload.remove("target");
        payload.insert("proposal_id".into(), json!("01JF0000000000000000000099"));
        payload.insert("base_revision".into(), Value::Null);
        payload.insert("reviewers".into(), json!(["ana"]));
        payload.insert("expires_at_ms".into(), json!(1_700_000_000_000_u64));
        let parsed = proposal::parse(&Value::Object(payload), normalise);
        assert!(parsed.is_ok(), "{}: {parsed:?}", case["id"]);
    }
}

/// AC12: the gates over their vectors files: refuse `verify_assertion`,
/// `ProposeOnly` the four gated cases, pass an ordinary `create_node`.
#[test]
fn the_gates_over_their_vectors() {
    let required = [
        "create-node-passes",
        "verify-assertion-refused",
        "guidance-create-propose-only",
        "guidance-scope-update-edge-by-id",
        "guidance-scope-archive-edge-by-id",
        "unknown-node-propose-only",
        "verify-assertion-after-another-op-refused",
        "create-edge-guidance-scope-propose-only",
        "create-edge-to-guidance-node-propose-only",
        "create-edge-between-concepts-passes",
        "update-edge-ending-at-guidance-propose-only",
        "archive-edge-from-vocabulary-propose-only",
        "unarchive-edge-with-unknown-end-propose-only",
        "update-plain-edge-passes",
        "merge-into-guidance-propose-only",
        "merge-absorbing-vocabulary-propose-only",
        "merge-absorbing-unknown-node-propose-only",
        "merge-rewriting-guidance-scope-edge-propose-only",
        "merge-concepts-passes",
        "add-tag-on-guidance-propose-only",
        "remove-tag-on-unknown-node-propose-only",
        "create-node-then-tag-passes",
        "remove-tag-on-concept-passes",
        "create-content-on-vocabulary-propose-only",
        "update-content-on-unknown-node-propose-only",
        "create-content-on-concept-passes",
    ];
    for (id, gate) in [
        ("graph.apply", wire_gate as fn(&Value, &dyn Facts) -> Gate),
        ("graph.enqueue", wire_gate),
        ("graph.propose", propose_gate),
    ] {
        let spec = op(id);
        assert_eq!(
            spec.wire_gate.map(|g| g as usize),
            Some(gate as usize),
            "{id}"
        );
        let file = spec
            .vectors
            .iter()
            .find(|p| p.ends_with(".wire_gate.json"))
            .unwrap_or_else(|| panic!("{id}: a wire_gate vectors file"));
        let cases = cases(file);
        for name in required {
            assert!(cases.iter().any(|c| c["id"] == name), "{file}: {name}");
        }
        for case in cases {
            let answer = gate(&case["input"], &CaseFacts(case["facts"].clone()));
            assert_eq!(expected(&answer), case["expect"], "{file} {}", case["id"]);
        }
    }
}
