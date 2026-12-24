//! `sessions.usage` over a real `Hq` on real local replicas, behind keeper's wire dispatcher, and what
//! `graph.level` tells of the same reading (graph-modules E05 S4, D-87). What is summed, and what is
//! left out of it, is tested where it is decided (`keeper_hq_client::usage`).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use super::support;

use std::sync::Arc;

use keeper_core_adapter::tokens;
use keeper_hq_client::sessions::now_ms;
use keeper_ports::RowOp;
use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, ErrorCode, OpError};
use serde_json::{json, Value};
use support::{
    compose, days_ago, message, session_since, target, world, DirVaults, TestHost, World,
    NEURADRIVE, SERVER, TGDRIVE,
};

async fn setup(listed: &[&str]) -> (World, WireDispatcher) {
    let world = world().await;
    let vaults = Arc::new(DirVaults { vaults: Vec::new() });
    let (_, dispatcher) = compose(&world, vaults, TestHost::new(listed));
    (world, dispatcher)
}

async fn usage(d: &WireDispatcher, domain: &str, days: u32) -> Result<Value, OpError> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let call = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let input = json!({"target": target(domain), "days": days});
    d.call(Door::Cli, &call.to_string(), "sessions.usage", input)
        .await
}

/// The agent's answer `id` in `talk`, which recorded what it used of `model`.
fn answered(id: &str, talk: &str, at: i64, model: &str, (prompt, completion): (u64, u64)) -> RowOp {
    let mut row = message(id, talk, true, at);
    let metadata = json!({"model": model, "finish": "stop",
        "usage": {"prompt_tokens": prompt, "completion_tokens": completion}});
    if let RowOp::Upsert { values, .. } = &mut row {
        values.insert("metadata".to_owned(), json!(metadata.to_string()));
    }
    row
}

/// INV-1 and INV-5: the sums are the domain's alone, and asking for them writes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_sums_are_one_domain_s_and_reading_them_writes_nothing() {
    let (world, d) = setup(&[TGDRIVE]).await;
    let mut ops = session_since("s", days_ago(5), now_ms(), None);
    ops.push(answered("a1", "s", now_ms(), "opus", (12_000, 3_000)));
    ops.push(answered("a2", "s", days_ago(3), "opus", (100_000, 20_000)));
    ops.push(message("a3", "s", true, days_ago(3)));
    world.write(TGDRIVE, ops);
    let mut others = session_since("t", days_ago(5), now_ms(), None);
    others.push(answered("b1", "t", now_ms(), "glm", (7_000_000, 7_000_000)));
    world.write(NEURADRIVE, others);
    for (domain, talk) in [(TGDRIVE, "s"), (NEURADRIVE, "t")] {
        world.conversations_pulled(domain, &[talk]).await;
        world.outbox_at(domain, 2).await;
    }
    let before = world.marks(TGDRIVE, "s");

    let answer = usage(&d, TGDRIVE, 7).await.expect("summed");
    let tokens = |prompt: u64, completion: u64, said: &str, total: &str| {
        json!({"prompt_tokens": prompt, "completion_tokens": completion, "said": said,
               "total": total})
    };
    assert_eq!(
        answer["sums"],
        json!([{"agent": "nixie", "agent_name": "Nixie", "model": "opus",
                "today": tokens(12_000, 3_000, "12k in, 3k out", "15k"),
                "days": tokens(112_000, 23_000, "112k in, 23k out", "135k")}])
    );
    assert_eq!(answer["brief"], "15k tokens today");
    assert_eq!(answer["days"]["unrecorded"], 1);
    assert_eq!(answer["connected"], false, "nobody answers at the server");
    assert!(!answer.to_string().contains("glm"), "{answer}");
    assert_eq!(world.marks(TGDRIVE, "s"), before);

    let unlisted = usage(&d, NEURADRIVE, 7).await.expect_err("unlisted");
    assert_eq!(unlisted.code, ErrorCode::NotFound);
}

/// D-87: a level tells the sums `sessions.usage` answers, and of no domain that is not known to be the
/// person's own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_level_tells_the_same_reading() {
    let (world, d) = setup(&[TGDRIVE]).await;
    let mut ops = session_since("s", days_ago(5), now_ms(), None);
    ops.push(answered("a1", "s", now_ms(), "opus", (12_000, 3_000)));
    ops.push(message("a2", "s", true, now_ms()));
    world.write(TGDRIVE, ops);
    world.conversations_pulled(TGDRIVE, &["s"]).await;

    let part = tokens::part(Arc::clone(&world.hq), SERVER.to_owned(), || true);
    assert_eq!(part.module, "tokens");
    let told = part.reads.now(SERVER, TGDRIVE).expect("told");
    let answer = usage(&d, TGDRIVE, 7).await.expect("summed");
    let text = |value: &Value| value.as_str().expect("a text").to_owned();
    assert_eq!(told.brief, text(&answer["brief"]));
    for span in ["today", "days"] {
        assert!(
            told.sentence
                .contains(&text(&answer[span]["tokens"]["said"])),
            "{told:?}"
        );
        assert!(
            told.lines[0].contains(&text(&answer["sums"][0][span]["said"])),
            "{told:?}"
        );
    }
    assert!(told.lines[0].starts_with("Nixie, opus: "), "{told:?}");
    assert!(told
        .lines
        .contains(&"1 answer recorded no tokens".to_owned()));
    assert!(told
        .lines
        .contains(&"T3 Code's tokens are not read".to_owned()));
    // This world keeps no list of whose its domains are.
    assert!(!part.reads.stands_in(SERVER, TGDRIVE));
}

/// A question that is none is refused, and what is not here yet is no sum of nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sum_is_of_1_to_31_days_and_only_of_what_is_here() {
    let (world, d) = setup(&[TGDRIVE]).await;
    for days in [0, 32] {
        let refused = usage(&d, TGDRIVE, days).await.expect_err("refused");
        assert_eq!(refused.code, ErrorCode::InvalidArgument, "{days}");
    }
    let early = usage(&d, TGDRIVE, 7).await.expect_err("not here");
    assert_eq!(
        (early.code, early.reason.as_str()),
        (ErrorCode::Unavailable, "not_here")
    );
    let part = tokens::part(Arc::clone(&world.hq), SERVER.to_owned(), || false);
    let why = part.reads.now(SERVER, TGDRIVE).expect_err("not here");
    assert_eq!(
        why,
        "the conversations with agents are not on this device yet"
    );

    world.conversations_pulled(TGDRIVE, &[]).await;
    for days in [1, 31] {
        let answer = usage(&d, TGDRIVE, days).await.expect("summed");
        assert_eq!(answer["sums"], json!([]));
        assert_eq!(
            answer["brief"], "not known today",
            "with no server in reach"
        );
    }
}
