//! E01-REQ-17, E01-REQ-40: two stores (two `a2ui.db`) edit one surface
//! concurrently; each local change's delta reaches the other in shuffled
//! order, after which their `/state` deep values are equal; then the stores
//! exchange everything, and their deep values are still equal, for at least
//! 1,000 seeded interleavings. Merge equality compares deep values, never
//! bytes (A2UI/AD-4).

use keeper_a2ui_api::op::{StateGetInput, StatePatch, StatePatchInput, SurfaceInput};
use keeper_a2ui_api::{CODEC_HEADER, LIMITS};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{open, upsert, ManualClock, T0};
use crate::store::Imported;
use crate::{Caller, Store};

const INTERLEAVINGS: u64 = 1_000;

/// splitmix64: seeded, with no dependency.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(n).unwrap_or(1)).unwrap_or(0)
    }
}

const PATHS: &[&str] = &[
    "/state/a",
    "/state/b",
    "/state/n/x",
    "/state/n/y",
    "/state/l",
    "/state/l/0",
    "/state/l/-",
    "/state/n",
];

fn value(rng: &mut Rng) -> Value {
    match rng.below(7) {
        0 => Value::Null,
        1 => json!(rng.below(100)),
        2 => json!(format!("s{}", rng.below(50))),
        3 => json!({"x": rng.below(10), "z": [rng.below(3)]}),
        4 => json!([rng.below(5), rng.below(5)]),
        5 => json!(rng.below(2) == 0),
        _ => json!({}),
    }
}

/// One side of the exchange.
struct Side {
    store: Store,
    token: String,
    dir: tempfile::TempDir,
    /// Blobs it deferred (a dependency had not arrived): retried until a
    /// pass applies none.
    waiting: Vec<Vec<u8>>,
}

fn side() -> Side {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    Side {
        store,
        token: String::new(),
        dir,
        waiting: Vec::new(),
    }
}

fn whole(side: &Side, id: &str) -> Value {
    side.store
        .state_get(
            Caller::Agent,
            StateGetInput {
                surface_id: id.to_owned(),
                owner_token: Some(side.token.clone()),
                path: None,
            },
        )
        .expect("state_get")
        .value
}

/// Import `blob` into `to`: whether it applied (a deferred one waits).
fn import(to: &mut Side, id: &str, blob: Vec<u8>, seed: u64) -> bool {
    match to
        .store
        .import_state(id, &blob)
        .unwrap_or_else(|e| panic!("seed {seed:#x}: an import failed: {e:?}"))
    {
        Imported::Deferred => {
            to.waiting.push(blob);
            false
        }
        Imported::Applied(_) | Imported::Unchanged => true,
    }
}

/// Deliver one queued blob, picked at random, to `to`; while that or a
/// retry applies, retry the blobs `to` deferred.
fn deliver(rng: &mut Rng, queue: &mut Vec<Vec<u8>>, to: &mut Side, id: &str, seed: u64) {
    if queue.is_empty() {
        return;
    }
    let blob = queue.swap_remove(rng.below(queue.len()));
    take(to, id, blob, seed);
}

/// Import `blob` into `to`; while that or a retry applies, retry the blobs
/// `to` deferred.
fn take(to: &mut Side, id: &str, blob: Vec<u8>, seed: u64) {
    let mut progress = import(to, id, blob, seed);
    while progress && !to.waiting.is_empty() {
        progress = false;
        for blob in std::mem::take(&mut to.waiting) {
            progress |= import(to, id, blob, seed);
        }
    }
}

fn all_blobs_headed(store: &Side) -> bool {
    let conn = Connection::open(store.dir.path().join("a2ui/a2ui.db")).expect("db");
    let mut stmt = conn
        .prepare("SELECT bytes FROM snapshot UNION ALL SELECT bytes FROM delta")
        .expect("select");
    let blobs: Vec<Vec<u8>> = stmt
        .query_map([], |r| r.get(0))
        .expect("query")
        .collect::<Result<_, _>>()
        .expect("rows");
    blobs.iter().all(|blob| blob.starts_with(CODEC_HEADER))
}

#[test]
fn concurrent_edits_converge_on_both_stores() {
    let base_seed = std::env::var("A2UI_FUZZ_SEED")
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0xA2_0E01_5702);
    let mut a = side();
    let mut b = side();
    let mut checked_headers = false;
    for round in 0..INTERLEAVINGS {
        let seed = base_seed.wrapping_add(round);
        let mut rng = Rng(seed);
        let id = format!("fz{round}");
        for side in [&mut a, &mut b] {
            side.token = side
                .store
                .surface_upsert(Caller::Agent, upsert(&id))
                .unwrap_or_else(|e| panic!("seed {seed:#x}: create: {e:?}"))
                .owner_token
                .expect("a token");
        }
        let mut to_a: Vec<Vec<u8>> = Vec::new();
        let mut to_b: Vec<Vec<u8>> = Vec::new();
        for _ in 0..2 + rng.below(6) {
            let on_a = rng.below(2) == 0;
            let (from, queue) = if on_a {
                (&mut a, &mut to_b)
            } else {
                (&mut b, &mut to_a)
            };
            let before = from.store.state_version(&id).expect("version");
            let patches = (0..1 + rng.below(3))
                .map(|_| StatePatch {
                    path: PATHS[rng.below(PATHS.len())].to_owned(),
                    value: value(&mut rng),
                })
                .collect();
            let applied = from.store.state_patch(
                Caller::Agent,
                StatePatchInput {
                    surface_id: id.clone(),
                    owner_token: Some(from.token.clone()),
                    patches,
                },
            );
            if applied.is_ok() {
                let delta = from.store.export_state(&id, Some(&before)).expect("export");
                assert!(delta.blob.starts_with(CODEC_HEADER));
                queue.push(delta.blob);
            }
            if rng.below(3) == 0 {
                deliver(&mut rng, &mut to_a, &mut a, &id, seed);
            }
            if rng.below(3) == 0 {
                deliver(&mut rng, &mut to_b, &mut b, &id, seed);
            }
        }
        while !to_a.is_empty() || !to_b.is_empty() {
            deliver(&mut rng, &mut to_a, &mut a, &id, seed);
            deliver(&mut rng, &mut to_b, &mut b, &id, seed);
        }
        assert!(
            a.waiting.is_empty() && b.waiting.is_empty(),
            "seed {seed:#x}: a delta still waits after every one arrived"
        );
        // The deltas alone converge: no snapshot repairs a broken delta path.
        assert_eq!(
            whole(&a, &id),
            whole(&b, &id),
            "seed {seed:#x} (A2UI_FUZZ_SEED={base_seed:x}, round {round}): the deltas diverge"
        );
        let from_a = a.store.export_state(&id, None).expect("snapshot");
        let from_b = b.store.export_state(&id, None).expect("snapshot");
        b.store
            .import_state(&id, &from_a.blob)
            .expect("full exchange");
        a.store
            .import_state(&id, &from_b.blob)
            .expect("full exchange");
        let (left, right) = (whole(&a, &id), whole(&b, &id));
        assert_eq!(
            left, right,
            "seed {seed:#x} (A2UI_FUZZ_SEED={base_seed:x}, round {round}): the stores diverge"
        );
        if round == INTERLEAVINGS / 2 {
            assert!(all_blobs_headed(&a) && all_blobs_headed(&b));
            checked_headers = true;
        }
        for side in [&a, &b] {
            side.store
                .surface_delete(
                    Caller::Agent,
                    SurfaceInput {
                        surface_id: id.clone(),
                        owner_token: Some(side.token.clone()),
                    },
                )
                .expect("delete");
        }
    }
    assert!(checked_headers);
}

/// Review 2, finding 7: compaction (`a2uiCompactAfterDeltas`) crossed with
/// deltas that arrive out of order and more than once, and with reopens of
/// the receiving store mid-stream: after everything is delivered the two
/// stores hold one deep value, before and after a final reopen, and each
/// holds no more deltas than the bound past its snapshot.
#[test]
fn compaction_holds_under_shuffled_duplicate_deltas_and_reopens() {
    const ROUNDS: u64 = 4;
    let base_seed = std::env::var("A2UI_FUZZ_SEED")
        .ok()
        .and_then(|s| u64::from_str_radix(s.trim_start_matches("0x"), 16).ok())
        .unwrap_or(0xC0_4BAC_7E01);
    let edits = usize::try_from(LIMITS.compact_after_deltas).expect("n") * 2 + 8;
    let clock = ManualClock::at(T0);
    let reopen = |side: &mut Side| {
        let fresh = open(side.dir.path(), &clock);
        drop(std::mem::replace(&mut side.store, fresh));
    };
    for round in 0..ROUNDS {
        let seed = base_seed.wrapping_add(round);
        let mut rng = Rng(seed);
        let id = format!("cz{round}");
        let mut a = side();
        let mut b = side();
        for side in [&mut a, &mut b] {
            side.token = side
                .store
                .surface_upsert(Caller::Agent, upsert(&id))
                .unwrap_or_else(|e| panic!("seed {seed:#x}: create: {e:?}"))
                .owner_token
                .expect("a token");
        }
        let mut to_a: Vec<Vec<u8>> = Vec::new();
        let mut to_b: Vec<Vec<u8>> = Vec::new();
        for _ in 0..edits {
            // Mostly a's edits, so b compacts on imports as well as on its
            // own patches.
            let on_a = rng.below(4) != 0;
            let (from, queue) = if on_a {
                (&a, &mut to_b)
            } else {
                (&b, &mut to_a)
            };
            let before = from.store.state_version(&id).expect("version");
            let key = rng.below(12);
            let applied = from.store.state_patch(
                Caller::Agent,
                StatePatchInput {
                    surface_id: id.clone(),
                    owner_token: Some(from.token.clone()),
                    patches: vec![StatePatch {
                        path: format!("/state/k{key}"),
                        value: value(&mut rng),
                    }],
                },
            );
            if applied.is_ok() {
                queue.push(
                    from.store
                        .export_state(&id, Some(&before))
                        .expect("export")
                        .blob,
                );
            }
            for (queue, to) in [(&mut to_a, &mut a), (&mut to_b, &mut b)] {
                if !queue.is_empty() && rng.below(3) == 0 {
                    let at = rng.below(queue.len());
                    // A quarter of the deliveries repeat a blob that stays
                    // queued, to arrive again later.
                    let blob = if rng.below(4) == 0 {
                        queue[at].clone()
                    } else {
                        queue.swap_remove(at)
                    };
                    take(to, &id, blob, seed);
                }
            }
            if rng.below(40) == 0 {
                reopen(&mut b);
            }
        }
        reopen(&mut b);
        while !to_a.is_empty() || !to_b.is_empty() {
            deliver(&mut rng, &mut to_a, &mut a, &id, seed);
            deliver(&mut rng, &mut to_b, &mut b, &id, seed);
        }
        assert!(
            a.waiting.is_empty() && b.waiting.is_empty(),
            "seed {seed:#x}: a delta still waits after every one arrived"
        );
        assert_eq!(
            whole(&a, &id),
            whole(&b, &id),
            "seed {seed:#x} (A2UI_FUZZ_SEED={base_seed:x}, round {round}): the deltas diverge"
        );
        let expected = whole(&a, &id);
        reopen(&mut a);
        reopen(&mut b);
        assert_eq!(whole(&a, &id), expected, "seed {seed:#x}: a after a reopen");
        assert_eq!(whole(&b, &id), expected, "seed {seed:#x}: b after a reopen");
        for side in [&a, &b] {
            let conn = Connection::open(side.dir.path().join("a2ui/a2ui.db")).expect("db");
            let held: i64 = conn
                .query_row("SELECT COUNT(*) FROM delta", [], |r| r.get(0))
                .expect("count");
            let snapshots: i64 = conn
                .query_row("SELECT COUNT(*) FROM snapshot", [], |r| r.get(0))
                .expect("count");
            assert!(
                u64::try_from(held).expect("n") <= LIMITS.compact_after_deltas + 1,
                "seed {seed:#x}: {held} deltas held"
            );
            assert_eq!(snapshots, 1, "seed {seed:#x}: one snapshot");
            assert!(all_blobs_headed(side));
        }
    }
}
