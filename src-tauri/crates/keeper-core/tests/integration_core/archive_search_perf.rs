//! Performance gates for Story 5.3 (NFR-2): offline full-text search must return
//! first results in under 200 ms p95 over a standard query set at 100k+ events.
//!
//! Two tests share one measurement (owner decision 2026-12-07, "a"):
//!
//! - `search_p95_under_200ms_at_120k_events` is NFR-2 itself: the p95 against
//!   200 ms scaled by machine speed. It is `#[ignore]`d because a shared runner's
//!   stalls make a strict tail assertion flaky; it runs on the quiet reference
//!   machine (an M1, hesperia) when asked — see `docs/performance.md`.
//! - `search_p95_coarse_guard_at_120k_events` runs in every default test run (CI
//!   included) and holds the same p95 to TWICE that budget: it fails a gross
//!   regression without failing a clean commit on a stalled runner.
//!
//! Each builds a 120k-event corpus by bulk-inserting directly in one transaction
//! (we are measuring *query* latency, not build throughput), then times a
//! standard set of queries against a fresh read-only connection.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keeper_core::archive::db::{open_archive_db, open_readonly_archive_db};
use keeper_core::archive::{search, SearchFilter};
use rusqlite::Connection;

/// Corpus size — comfortably over the epic's 100k-event threshold.
const CORPUS: i64 = 120_000;

/// The p95 latency budget (NFR-2).
const BUDGET: Duration = Duration::from_millis(200);

fn temp_dir(tag: &str) -> PathBuf {
    let mut dir = std::env::temp_dir();
    dir.push(format!(
        "keeper-archive-perf-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    dir
}

/// A deterministic, varied body for row `i` so queries hit a realistic spread of
/// rows (not every row, not none). A handful of "needle" words are sprinkled at a
/// low frequency so the standard queries return bounded, index-served result sets.
fn body_for(i: i64) -> String {
    // A rotating vocabulary keeps trigrams varied; the needles appear ~1/1000.
    let base = match i % 7 {
        0 => "morning standup notes about the release schedule",
        1 => "please review the attached diagram before friday",
        2 => "the quick brown fox jumps over the lazy dog again",
        3 => "let us grab coffee and discuss the roadmap items",
        4 => "deployment finished without any reported errors today",
        5 => "こんにちは チーム 今日 の 進捗 を 共有 します",
        _ => "reminder the meeting moved to the larger room upstairs",
    };
    if i % 1000 == 0 {
        format!("{base} pineapple")
    } else if i % 997 == 0 {
        format!("{base} 日本語")
    } else {
        base.to_owned()
    }
}

/// Bulk-build the corpus in one transaction (fast), then rebuild the FTS index once
/// (external content `'rebuild'` is far faster than 120k incremental inserts and
/// yields the identical index). Returns after a WAL checkpoint so the reader sees
/// everything.
fn build_corpus(dir: &Path) {
    let conn = open_archive_db(dir).expect("open");
    conn.execute_batch("BEGIN").expect("begin");
    {
        let mut stmt = conn
            .prepare(
                "INSERT INTO events(account_id, event_id, room_id, sender, origin_ts, \
                 event_type, content_json, media_json, inserted_ts, relates_to_event_id, \
                 rel_type, body) VALUES (?1, ?2, ?3, ?4, ?5, 'm.room.message', ?6, NULL, 0, \
                 NULL, NULL, ?7)",
            )
            .expect("prepare bulk insert");
        for i in 0..CORPUS {
            let account_id = if i % 3 == 0 { "acctA" } else { "acctB" };
            let room_id = format!("!room{}:example.org", i % 50);
            let sender = format!("@user{}:example.org", i % 200);
            let event_id = format!("$e{i}");
            let body = body_for(i);
            let content_json = format!(r#"{{"msgtype":"m.text","body":"{body}"}}"#);
            stmt.execute(rusqlite::params![
                account_id,
                event_id,
                room_id,
                sender,
                i, // origin_ts
                content_json,
                body,
            ])
            .expect("bulk insert row");
        }
    }
    conn.execute_batch("COMMIT").expect("commit");
    // Populate the FTS index from the bulk-inserted bodies in one pass.
    conn.execute("INSERT INTO events_fts(events_fts) VALUES('rebuild')", [])
        .expect("rebuild fts");
    // Checkpoint the WAL so the fresh read-only connection sees all rows.
    conn.pragma_update(None, "wal_checkpoint", "TRUNCATE")
        .expect("checkpoint");
    drop(conn);
}

/// Time one search, returning its wall-clock latency.
fn time_search(conn: &Connection, filter: &SearchFilter, honor: bool) -> Duration {
    let start = Instant::now();
    let hits = search(conn, filter, honor).expect("search");
    let elapsed = start.elapsed();
    // Touch the result so the query is not optimized away.
    std::hint::black_box(hits.len());
    elapsed
}
/// Time the yardstick: one full scan of the corpus, aggregating a value the
/// planner cannot serve from an index.
///
/// This touches the same subsystem as the queries under test — the same pages,
/// the same SQLite, the same disk — but none of the code the gate is guarding,
/// so it measures the MACHINE and nothing else.
fn time_scan(conn: &Connection) -> Duration {
    let start = Instant::now();
    let (rows, bytes): (i64, i64) = conn
        .query_row("SELECT COUNT(*), SUM(LENGTH(body)) FROM events", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .expect("scan");
    let elapsed = start.elapsed();
    std::hint::black_box((rows, bytes));
    elapsed
}

/// The yardstick's median on reference hardware.
///
/// The budget below is a promise about what a person experiences, so it cannot
/// simply be raised until CI stops complaining — that would trade a real
/// guarantee for a quiet pipeline. But an absolute wall-clock assertion on a
/// shared runner is not measuring keeper at all: the same commit passed at
/// 150 ms and failed at 266 ms on consecutive runs of identical code, because
/// GitHub's macOS runners are shared and several times slower than the machine
/// the number was set on. Scaling the budget by how much slower THIS box is
/// keeps the gate honest in both directions: a regression still fails
/// everywhere, and a slow neighbour no longer fails a clean commit.
///
/// Measured on the machine the 200 ms budget was set on and is checked against
/// by hand — an M1 MacBook Pro (macOS 26.5, `cargo nextest`, dev profile, the
/// same unoptimised build CI runs). Four runs of five scans each gave medians
/// of 31.7, 31.7, 32.7 and 34.0 ms, with search p95 landing at 123–126 ms:
/// a machine matching the reference gets the unscaled 200 ms and passes with
/// room to spare, which is what makes the gate worth having.
///
/// Re-measure it the same way if the reference machine changes — do not nudge
/// it to make a red run go green, because lowering it hands slack to every
/// machine including this one.
const REFERENCE_SCAN: Duration = Duration::from_millis(32);

/// Which rule a run of the measurement is held to.
#[derive(Clone, Copy)]
enum Gate {
    /// NFR-2: search p95 under `BUDGET` scaled by machine speed.
    Reference,
    /// The default run's guard: search p95 under `COARSE_FACTOR` times that.
    Coarse,
}

/// How far over NFR-2's machine-scaled budget the default run's guard allows.
/// Wide enough that runner stalls do not fail a clean commit, so it catches
/// only gross regressions: at reference speed a p95 under 400 ms passes it,
/// and anything between 200 and 400 ms is left to the reference run.
const COARSE_FACTOR: f64 = 2.0;

impl Gate {
    fn name(self) -> &'static str {
        match self {
            Gate::Reference => "reference",
            Gate::Coarse => "coarse",
        }
    }

    fn factor(self) -> f64 {
        match self {
            Gate::Reference => 1.0,
            Gate::Coarse => COARSE_FACTOR,
        }
    }
}

/// NFR-2 as written. Run it on the quiet reference machine, alone:
/// `cargo nextest run -p keeper-core --test integration_core archive_search_perf --run-ignored
/// ignored-only --no-capture`.
#[test]
#[ignore = "reference: NFR-2's strict p95, run on the quiet M1 reference (docs/performance.md) with --run-ignored ignored-only --no-capture"]
fn search_p95_under_200ms_at_120k_events() {
    run_gate(Gate::Reference);
}

/// The default run's guard against a gross search regression.
#[test]
fn search_p95_coarse_guard_at_120k_events() {
    run_gate(Gate::Coarse);
}

fn run_gate(gate: Gate) {
    let dir = temp_dir(gate.name());
    build_corpus(&dir);
    let conn = open_readonly_archive_db(&dir).expect("readonly");

    // Sanity: the corpus really is over the threshold and searchable.
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
        .expect("count");
    assert!(
        total >= 100_000,
        "corpus must exceed 100k events (got {total})"
    );

    // A standard, varied query set: common trigram words, a rare needle, a CJK
    // query, a filtered query, and a short LIKE-fallback query.
    let queries: Vec<SearchFilter> = vec![
        filter("release"),
        filter("coffee"),
        filter("diagram"),
        filter("pineapple"), // rare needle
        filter("日本語"),    // CJK trigram
        filter("meeting"),
        SearchFilter {
            query: "roadmap".to_owned(),
            account_ids: vec!["acctA".to_owned()],
            ..Default::default()
        },
        SearchFilter {
            query: "errors".to_owned(),
            room_ids: vec!["!room3:example.org".to_owned()],
            ..Default::default()
        },
        filter("of"), // 2-char → LIKE fallback path
    ];

    // Warm up (open pages/caches) so we measure steady-state latency. Each query
    // is measured on both the honor-OFF and honor-ON paths: honoring adds a
    // per-row root-redaction NOT EXISTS subquery — the most expensive query
    // shape and the one a privacy-conscious user (honor-deletions enabled)
    // actually runs — so the gate must hold for it too.
    for filter in &queries {
        let _ = time_search(&conn, filter, false);
        let _ = time_search(&conn, filter, true);
    }

    // The measurement is NFR-2's: the p95 over every invocation of the
    // standard query set (each shape SWEEPS times), against 200 ms scaled only
    // by how much slower this machine is than the reference, times the gate's
    // factor (1 for the reference run, COARSE_FACTOR for the default run).
    // Nothing is dropped from the p95 and nothing is added to the budget.
    //
    // 1. A yardstick window (SCAN_WINDOW scans back to back, ~55 ms) runs after
    //    every query's pair of shapes, interleaved with the searches. The
    //    windows' MEDIAN against the reference's median scales the budget,
    //    floored at 1: a slower box earns proportional slack, a box at or
    //    above reference speed is held to the flat budget. A median ignores
    //    bursts, so bursts earn no slack. The windows' p95 is printed as a
    //    diagnostic of how noisy the round was; it never enters the budget.
    // 2. A whole round is repeated, up to ROUNDS times, and the gate passes on
    //    the first round whose p95 is under its own budget. This is bounded
    //    tolerance of runner noise, not a way to tell runner noise from a
    //    product tail: an intermittent regression can still pass a round, and
    //    a runner that stalls in every round still fails the gate.
    const ROUNDS: usize = 3;
    const SWEEPS: usize = 10;
    const SCAN_WINDOW: u32 = 2;
    let mut verdicts = Vec::with_capacity(ROUNDS);
    for round in 1..=ROUNDS {
        let mut samples: Vec<(Duration, usize)> = Vec::with_capacity(SWEEPS * queries.len() * 2);
        let mut windows: Vec<Duration> = Vec::with_capacity(SWEEPS * queries.len());
        for _ in 0..SWEEPS {
            for (i, filter) in queries.iter().enumerate() {
                samples.push((time_search(&conn, filter, false), 2 * i));
                samples.push((time_search(&conn, filter, true), 2 * i + 1));
                windows.push((0..SCAN_WINDOW).map(|_| time_scan(&conn)).sum());
            }
        }
        samples.sort();
        windows.sort();
        let (p95, p95_at) = samples[p95_index(samples.len())];
        let max = samples.last().expect("samples non-empty").0;
        let window_median = windows[windows.len() / 2];
        let window_p95 = windows[p95_index(windows.len())];
        let scan = window_median / SCAN_WINDOW;
        // Floored at 1: hardware faster than the reference earns no slack, it
        // just meets the budget the number was written for.
        let speed = (scan.as_secs_f64() / REFERENCE_SCAN.as_secs_f64()).max(1.0);
        let allowed = BUDGET.mul_f64(speed * gate.factor());
        let pass = p95 < allowed;
        // One machine-readable line per round: `key=value` pairs, durations in
        // milliseconds. A gate whose verdict depends on the machine has to say
        // which machine it measured. The panic below repeats every line,
        // because nextest swallows a passing test's stdout — this line is for
        // the human running it with `--no-capture`; the failure message is for
        // CI.
        let verdict = format!(
            "nfr2-search gate={} round={round} pass={pass} p95_ms={:.3} speed={speed:.3} \
             allowed_ms={:.3} budget_ms={} factor={} shape={:?} honor={} max_ms={:.3} n={} \
             scan_median_ms={:.3} reference_scan_ms={} window_p95_ms={:.3}",
            gate.name(),
            ms(p95),
            ms(allowed),
            BUDGET.as_millis(),
            gate.factor(),
            queries[p95_at / 2].query,
            p95_at % 2 == 1,
            ms(max),
            samples.len(),
            ms(scan),
            REFERENCE_SCAN.as_millis(),
            ms(window_p95),
        );
        println!("{verdict}");
        verdicts.push(verdict);
        if pass {
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    panic!(
        "search p95 exceeded this machine's {} budget in all {ROUNDS} rounds:\n{}",
        gate.name(),
        verdicts.join("\n")
    );
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The nearest-rank index of the 95th percentile in `len` sorted samples.
fn p95_index(len: usize) -> usize {
    ((len as f64 * 0.95).ceil() as usize).clamp(1, len) - 1
}

fn filter(query: &str) -> SearchFilter {
    SearchFilter {
        query: query.to_owned(),
        ..Default::default()
    }
}
