//! Measure the actual structured MCP envelope, including its escaped text copy.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use keeper_core::notes::{chunk, derivation::V1, evidence::assemble};
use keeper_files_api::evidence::{Omission, Relation, Request};
use rmcp::model::CallToolResult;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const ROOT: &str = "00000000000000000000000001";

fn snapshot() -> Value {
    let entry = "00000000000000000000000002";
    let title = "Sample";
    let body = "test \"λ\" \\ 水\n".repeat(48);
    let content = format!("sha256:{:x}", Sha256::digest(&body));
    let bindings: Vec<_> = chunk::chunk_body(&body)
        .iter()
        .map(|c| {
            json!({
                "ordinal":c.ordinal, "byte_start":c.byte_start,"byte_end":c.byte_end,
                "input_digest":format!("{:x}",Sha256::digest(chunk::embedding_text(title,c))),
                "status":"quarantined","vector_digest":null,"vector":null
            })
        })
        .collect();
    json!({
        "version":1,"domain":"sample","revision":"1".repeat(64),"partition":"sample","profile":V1,
        "query_enabled":false,"max_tokens":6000,
        "graph":{"domain":"sample","revision":"00000000-0000-4000-8000-000000000001","edges":[],"vocabulary":[],
            "nodes":[{"id":ROOT,"kind":"Collection","title":title,"description":null,"tags":[],"revision":"1"}]},
        "files":[{"entry_id":entry,"node_id":ROOT,
            "source":{"excerpt":body,"partition":"sample","profile":V1,"citation":{
                "domain":"sample","entry_id":entry,"revision":"1","content_id":content,"byte_start":0,"byte_end":body.len()}},
            "manifest":{"version":1,"domain":"sample","partition":"sample","entry_id":entry,"revision":"1",
                "content_id":content,"title":title,"profile":V1,"can_publish":false,"bindings":bindings}}]
    })
}

#[test]
fn measure_wire_and_reopen_only_the_original_range() {
    let row = snapshot();
    let mut costs = Vec::new();
    let tokenizer = tiktoken_rs::o200k_base().expect("o200k_base");
    for budget in [128, 1024, 2048, 8192] {
        let request = Request::Assemble {
            query: "test".into(),
            limit: 1,
            budget,
        };
        let Some(packet) = assemble("sample", "run", &request, row.clone()) else {
            assert_eq!(budget, 128);
            continue;
        };
        let wire = CallToolResult::structured(json!(packet));
        let encoded = serde_json::to_string(&wire).expect("encoded response");
        let cost = encoded.len();
        let tokens = tokenizer.encode_ordinary(&encoded).len();
        assert!(tokens <= packet.budget as usize);
        assert_eq!(packet.serialized_cost(), Some(cost));
        assert_eq!(packet.budget, budget.min(6000));
        assert!(cost <= packet.budget as usize);
        assert!(!packet.complete);
        assert!(packet.omissions.contains(&Omission::QueryEncoder));
        assert!(packet.omissions.contains(&Omission::QuarantinedVectors));
        costs.push((packet.budget, cost, tokens));
        if budget == 1024 {
            assert!(packet.items.is_empty());
            assert!(packet.omissions.contains(&Omission::SourceBudget));
            continue;
        }
        let item = &packet.items[0];
        assert_eq!(item.excerpt.is_none(), budget == 2048);
        let expand = Request::Expand {
            handle: item.handle.clone(),
            budget: 6000,
        };
        let reopened = assemble("sample", "run", &expand, row.clone()).expect("current range");
        assert_eq!(reopened.items[0].citation, item.citation);
        assert_eq!(
            json!(reopened.items[0].excerpt),
            row["files"][0]["source"]["excerpt"]
        );
        let mut changed = row.clone();
        changed["revision"] = json!("2".repeat(64));
        assert!(assemble("sample", "run", &expand, changed).is_none());
    }
    assert_eq!(costs.len(), 3);
    use std::io::Write;
    writeln!(
        std::io::stdout().lock(),
        "effective cap, serialized bytes and o200k_base tokens {costs:?}"
    )
    .expect("metrics");
}

#[test]
fn empty_relation_is_exact_even_if_discovery_is_incomplete() {
    let request = Request::Related {
        predicate: Relation {
            root: ROOT.into(),
            relation: "contains".into(),
            direction: "out".into(),
        },
        budget: 2048,
    };
    let packet = assemble("sample", "run", &request, snapshot()).expect("predicate");
    assert!(packet.complete && packet.omissions.is_empty());
    assert_eq!(packet.exact.expect("structural result").edge_count, 0);
}

#[test]
fn counts_survive_omitted_ids_and_a_dangling_edge_is_never_counted() {
    let mut row = snapshot();
    let request = Request::Related {
        predicate: Relation {
            root: ROOT.into(),
            relation: "contains".into(),
            direction: "out".into(),
        },
        budget: 1536,
    };
    for i in 10..30 {
        let id = format!("{i:026}");
        row["graph"]["nodes"].as_array_mut().expect("fixture array").push(json!({
          "id":id,"kind":"Collection","title":"Other","description":null,"revision":"1","tags":[]
        }));
        row["graph"]["edges"].as_array_mut().expect("fixture array").push(json!({
          "id":format!("{:026}", i+100),"type":"contains","from_id":ROOT,"to_id":id,"revision":"1"
        }));
    }
    let packet = assemble("sample", "run", &request, row.clone()).expect("counts");
    assert!(packet.fits() && !packet.complete);
    assert_eq!(packet.omissions, [Omission::GraphIdBudget]);
    let exact = packet.exact.expect("predicate");
    assert_eq!((exact.edge_count, exact.neighbour_count), (20, 20));
    assert!(exact.edge_ids.is_empty() && exact.neighbour_ids.is_empty());
    row["graph"]["nodes"]
        .as_array_mut()
        .expect("fixture array")
        .pop();
    assert!(assemble("sample", "run", &request, row).is_none());
}

fn related(name: &str) -> Request {
    Request::Related {
        predicate: Relation {
            root: ROOT.into(),
            relation: name.into(),
            direction: "out".into(),
        },
        budget: 2048,
    }
}

fn definition(id: u32, name: &str, alias: &str) -> Value {
    json!({"id":format!("{id:026}"),"revision":"1","of":"relation","defines":name,"alias":alias})
}

fn with_edge(relation: &str) -> Value {
    let mut row = snapshot();
    let target = "00000000000000000000000003";
    row["graph"]["nodes"].as_array_mut().expect("nodes").push(json!({
        "id":target,"kind":"Collection","title":"Other","description":null,"revision":"1","tags":[]
    }));
    row["graph"]["edges"] = json!([{
        "id":"00000000000000000000000004","from_id":ROOT,"to_id":target,"revision":"1","type":relation
    }]);
    row
}

#[test]
fn tagged_nodes_do_not_authorize_projected_predicates_or_edges() {
    let mut row = with_edge("contains");
    row["graph"]["nodes"][0]["tags"] = json!(["sample"]);
    let packet = assemble("sample", "run", &related("contains"), row.clone()).expect("stored edge");
    assert_eq!(packet.exact.expect("counts").edge_count, 1);
    assert!(assemble("sample", "run", &related("HAS_TAG"), row.clone()).is_none());
    row["graph"]["vocabulary"] = json!([definition(5, "demo:label", "HAS_TAG")]);
    assert!(assemble("sample", "run", &related("HAS_TAG"), row.clone()).is_none());
    row["graph"]["edges"][0]["type"] = json!("HAS_TAG");
    assert!(assemble("sample", "run", &related("contains"), row).is_none());
}

#[test]
fn snapshot_alias_and_canonical_name_count_the_same_edge_and_echo_the_request() {
    let mut row = with_edge("demo:part");
    assert!(assemble("sample", "run", &related("demo:part"), row.clone()).is_none());
    row["graph"]["vocabulary"] = json!([definition(5, "demo:part", "includes")]);
    for name in ["demo:part", "includes"] {
        let request = related(name);
        let packet = assemble("sample", "run", &request, row.clone()).expect("resolved");
        let exact = packet.exact.expect("counts");
        assert_eq!((exact.edge_count, exact.neighbour_count), (1, 1));
        assert_eq!(exact.edge_ids, ["00000000000000000000000004"]);
        assert_eq!(exact.neighbour_ids, ["00000000000000000000000003"]);
        assert_eq!(
            Request::Related {
                predicate: exact.predicate,
                budget: packet.budget
            },
            request
        );
    }
    row["graph"]["vocabulary"][0]["alias"] = json!("renamed");
    assert!(assemble("sample", "run", &related("includes"), row.clone()).is_none());
    assert!(assemble("sample", "run", &related("renamed"), row.clone()).is_some());
    row["graph"]["edges"][0]["type"] = json!("renamed");
    assert!(assemble("sample", "run", &related("renamed"), row).is_none());
}

#[test]
fn aliases_cannot_shadow_stored_names_or_other_aliases() {
    for name in ["includes", "demo:part", "contains"] {
        let mut row = with_edge("demo:part");
        row["graph"]["vocabulary"] = json!([
            definition(5, "demo:part", "includes"),
            definition(6, "demo:other", name)
        ]);
        assert!(assemble("sample", "run", &related(name), row.clone()).is_none());
        assert!(assemble("sample", "run", &related("demo:other"), row).is_some());
    }
}

/// Time the local Core call only, outside transport, authorization and RPC serialization.
#[test]
#[ignore = "local measurement only, set V3_PROFILE"]
fn measure_local_assembly() {
    use std::{io::Write, time::Instant};
    let profile = std::env::var("V3_PROFILE").expect("V3_PROFILE");
    let mut row = snapshot();
    row["profile"] = json!(profile);
    row["files"][0]["source"]["profile"] = json!(profile);
    row["files"][0]["manifest"]["profile"] = json!(profile);
    let request = Request::Assemble {
        query: "test".into(),
        limit: 1,
        budget: 2048,
    };
    let mut samples = Vec::with_capacity(30);
    for i in 0..=30 {
        let input = row.clone();
        let start = Instant::now();
        let packet = assemble("sample", "run", &request, input).expect("local assembly");
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(packet.items.len(), 1);
        assert!(packet.fits());
        if i != 0 {
            samples.push(elapsed);
        }
    }
    samples.sort_unstable();
    writeln!(
        std::io::stdout().lock(),
        "{}",
        json!({
            "profile":profile,"n":samples.len(),"stage":"local_assembly",
            "p50_ns":samples[14],"p95_ns":samples[28]
        })
    )
    .expect("metrics");
}
