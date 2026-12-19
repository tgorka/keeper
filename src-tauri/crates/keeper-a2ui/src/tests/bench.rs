//! E01-REQ-39 (OKR-1): validate, apply, persist and emit one 16 KB
//! `state_patch` over a real `a2ui.db` with a live subscriber draining,
//! 200 times; p50 and p95 printed, p95 at most 30 ms (gated off a shared CI
//! runner unless `KEEPER_OKR_GATE=1`).

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use keeper_a2ui_api::op::{StatePatch, StatePatchInput, StateWatchInput};

use super::{open, upsert, ManualClock, T0};
use crate::Caller;

const CYCLES: usize = 200;
const PATCHES: usize = 8;
const STRING_BYTES: usize = 2_000;
const P95_BOUND: Duration = Duration::from_millis(30);

fn percentile(sorted: &[Duration], p: usize) -> Duration {
    let rank = (sorted.len() * p).div_ceil(100).max(1) - 1;
    sorted[rank.min(sorted.len() - 1)]
}

#[test]
fn bench_state_patch_p95_within_okr_1() {
    let dir = tempfile::tempdir().expect("dir");
    let store = Arc::new(open(dir.path(), &ManualClock::at(T0)));
    store
        .surface_upsert(Caller::Person, upsert("bench"))
        .expect("create");
    let mut rx = store
        .watch(Caller::Person, StateWatchInput::default())
        .expect("watch");
    let drainer = thread::spawn(move || {
        let mut received = 0_usize;
        while rx.blocking_recv().is_some() {
            received += 1;
        }
        received
    });

    let mut timings = Vec::with_capacity(CYCLES);
    let mut payload_bytes = 0;
    for cycle in 0..CYCLES {
        let input = StatePatchInput {
            surface_id: "bench".to_owned(),
            owner_token: None,
            patches: (0..PATCHES)
                .map(|k| StatePatch {
                    path: format!("/state/field_{k}"),
                    value: serde_json::Value::String(format!(
                        "{cycle:06}{}",
                        "x".repeat(STRING_BYTES - 6)
                    )),
                })
                .collect(),
        };
        payload_bytes = serde_json::to_vec(&input).expect("json").len();
        let started = Instant::now();
        store.state_patch(Caller::Person, input).expect("patch");
        timings.push(started.elapsed());
    }
    drop(store);
    let received = drainer.join().expect("the drainer");
    assert_eq!(received, CYCLES + 1, "the subscriber saw every batch");

    timings.sort_unstable();
    let p50 = percentile(&timings, 50);
    let p95 = percentile(&timings, 95);
    println!(
        "a2ui state_patch over a2ui.db: {CYCLES} cycles of {payload_bytes} bytes, p50 {:.2} ms, p95 {:.2} ms, max {:.2} ms",
        p50.as_secs_f64() * 1e3,
        p95.as_secs_f64() * 1e3,
        timings[timings.len() - 1].as_secs_f64() * 1e3,
    );
    assert!(payload_bytes > 16_000, "a 16 KB batch");
    if gated() {
        assert!(p95 <= P95_BOUND, "p95 {p95:?} over {P95_BOUND:?}");
    } else if p95 > P95_BOUND {
        println!("note: p95 {p95:?} over {P95_BOUND:?} on a shared CI runner; reported, not gated");
    }
}

/// The OKR-1 bound speaks for a person's machine, not a shared CI runner
/// building debug: it is gated everywhere except under `CI`, where
/// `KEEPER_OKR_GATE=1` turns the gate back on.
fn gated() -> bool {
    std::env::var_os("CI").is_none() || std::env::var("KEEPER_OKR_GATE").is_ok_and(|v| v == "1")
}
