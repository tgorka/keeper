//! K1-REQ-27: shared withdrawal doubt on `GET /databases` (Story 1.7).
//!
//! All tests in this module exercise the REAL production thresholds
//! (`OmissionSaid::TIMES == 5`, `OmissionSaid::OVER_MS == 10 min`,
//! `OmissionSaid::PAUSE_MS == 5 min`) with a deterministic pinned wall clock.

use super::*;
use keeper_accounts_api::DomainKind::{General, Group};
use keeper_files::queue::{Pending, PendingOp, Queue};

const MINUTE: i64 = 60_000;

fn stage_waiting_put(
    hq: &Hq,
    database: &str,
    hex_char: &str,
    body: &[u8],
) -> (String, keeper_files::Layout, std::path::PathBuf, Pending) {
    let (server_name, state_dir) = hq.files_state(database).expect("files state");
    let layout = keeper_files::Layout::under(&state_dir);
    let _store = keeper_files::local::LocalStore::open(&layout.local_db, &server_name, database)
        .expect("local store");
    drop(_store);

    let waiting_hex = hex_char.repeat(64);
    std::fs::create_dir_all(layout.cache_dir.join("sha256")).expect("cache dir");
    let waiting_cache = layout.cache_dir.join("sha256").join(&waiting_hex);
    std::fs::write(&waiting_cache, body).expect("write waiting body");
    let pending = Pending {
        request_id: format!("01DOUBT{database}00000000000000000")
            .chars()
            .take(26)
            .collect(),
        drive: "notes".to_owned(),
        op: PendingOp::Create {
            entry_id: format!("01ENTRY{database}00000000000000000")
                .chars()
                .take(26)
                .collect(),
            parent_id: "root".to_owned(),
            name: format!("{database}.md"),
        },
        content_id: format!("sha256:{waiting_hex}"),
        size: body.len() as u64,
        mtime_ms: None,
        body: None,
        conflict_of: None,
        recreates: false,
        refused: None,
        written: true,
        landed: false,
        domain: Some(database.to_owned()),
        membership: Some(0),
        ambiguous_owner: false,
        again: None,
        typed: false,
        unseen_holder: None,
    };
    Queue::new(layout.queue_file.clone())
        .save(std::slice::from_ref(&pending))
        .expect("save queue");
    (server_name, layout, waiting_cache, pending)
}

async fn apply_at(hq: &Hq, now_ms: i64, answer: Result<Discovery, RouteError>) {
    hq.set_wall_ms(now_ms);
    hq.apply_discovery(generation(hq), answer)
        .await
        .expect("applies");
}

fn persisted_doubt(
    world: &World,
    server: &ServerUrl,
    database: &str,
) -> Option<databases::OmissionSaid> {
    databases::load_kept_domains_strict(&world.data_dir(), server)
        .expect("loads domains.json")
        .withdrawal_doubt
        .into_iter()
        .find(|entry| entry.database == database && entry.actor_id == "ana")
        .map(|entry| entry.said)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_single_omission_is_doubted_not_departed() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both));

    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.set_wall_ms(10 * MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    let crew_before = hq.replica("crew").expect("crew held");
    let (server_name, layout, waiting_cache, _) =
        stage_waiting_put(&hq, "crew", "d", b"unsent bytes during doubt");

    // One single GET /databases answer omitting `crew` MUST be doubted, not believed.
    apply_at(&hq, 11 * MINUTE, Ok(only_maki)).await;

    assert!(
        hq.domains().borrow().left.is_empty(),
        "a single omission must not mark crew as left: {:?}",
        hq.domains().borrow().left
    );
    assert!(
        hq.domains()
            .borrow()
            .domains
            .iter()
            .any(|d| d.name == "crew"),
        "doubted domain must stay in domains.domains without flickering"
    );
    let crew_after = hq.replica("crew").expect("crew replica must remain held");
    assert!(
        Arc::ptr_eq(&crew_before, &crew_after),
        "doubted domain replica must not be retired or reopened"
    );
    assert!(
        !keeper_files::local::has_left(&layout, &server_name, "crew"),
        "doubted omission must not run keeper_files::local::leave"
    );
    assert!(
        layout.queue_file.is_file() && waiting_cache.is_file(),
        "waiting put and cached body must stay intact while omission is doubted"
    );
    assert!(
        databases::replica(&world.data_dir(), &server, "crew", "ana").is_file(),
        "replica file must not be deleted while omission is doubted"
    );
    assert!(
        !databases::WaitingStale::load(&world.data_dir(), &server)
            .expect("loads waiting-stale")
            .is_stale("crew", "ana"),
        "doubted omission must not mark WaitingStale"
    );
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 1,
            over_ms: 0,
            last_ms: 11 * MINUTE,
        })
    );

    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_four_answers_and_fast_five_answers_stay_doubted_until_five_over_ten_minutes() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    let waiting_bytes = b"survives doubt then laid by on belief";
    let (server_name, layout, waiting_cache, pending) =
        stage_waiting_put(&hq, "crew", "a", waiting_bytes);

    // 20 omitting answers all within 1 minute -> still doubted (< 10 min elapsed).
    for second in 0..20 {
        apply_at(&hq, MINUTE + second * 1_000, Ok(only_maki())).await;
        assert!(hq.domains().borrow().left.is_empty());
        assert!(hq.replica("crew").is_some());
        assert!(!keeper_files::local::has_left(
            &layout,
            &server_name,
            "crew"
        ));
    }

    // Intervening answer containing `crew` resets the doubt completely.
    apply_at(&hq, 2 * MINUTE, Ok(both())).await;
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);

    // 4 omitting answers spanning 12 minutes -> still doubted (< 5 answers).
    for minute in [10, 14, 18, 22] {
        apply_at(&hq, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq.domains().borrow().left.is_empty(), "minute {minute}");
        assert!(hq.replica("crew").is_some(), "minute {minute}");
        assert!(!keeper_files::local::has_left(
            &layout,
            &server_name,
            "crew"
        ));
    }
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 4,
            over_ms: 12 * MINUTE,
            last_ms: 22 * MINUTE,
        })
    );

    // 5th omitting answer at minute 23 -> BELIEVED; triggers #1064 departure + laid-by flow!
    apply_at(&hq, 23 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_none(), "crew stopped after belief");
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);
    let left_entry = hq
        .domains()
        .borrow()
        .left
        .iter()
        .find(|left| left.name == "crew")
        .cloned()
        .expect("crew moved to domains.left");
    assert!(!left_entry.kept);
    assert_eq!(left_entry.unsent_files, 1);
    assert!(keeper_files::local::has_left(&layout, &server_name, "crew"));
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    assert!(!layout.queue_file.exists());
    assert!(!databases::replica(&world.data_dir(), &server, "crew", "ana").exists());

    // When `crew` returns later, the laid-by file is cleanly returned to the queue.
    apply_at(&hq, 24 * MINUTE, Ok(both())).await;
    assert!(linked(&hq, "crew"));
    assert!(hq.domains().borrow().left.is_empty());
    assert!(!keeper_files::local::has_left(
        &layout,
        &server_name,
        "crew"
    ));
    let returned = Queue::new(layout.queue_file.clone())
        .load()
        .expect("returned queue");
    assert_eq!(returned.len(), 1);
    assert_eq!(returned[0].request_id, pending.request_id);
    assert_eq!(
        std::fs::read(&waiting_cache).expect("returned body"),
        waiting_bytes
    );

    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_intervening_answer_with_domain_resets_doubt_count() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // 4 omitting answers spanning 9 minutes.
    for minute in [1, 4, 7, 10] {
        apply_at(&hq, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq.replica("crew").is_some());
    }
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((4, 9 * MINUTE))
    );

    // Intervening answer containing `crew` resets the count.
    apply_at(&hq, 11 * MINUTE, Ok(both())).await;
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);

    // Next omission starts fresh at times=1, over_ms=0.
    apply_at(&hq, 12 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 1,
            over_ms: 0,
            last_ms: 12 * MINUTE,
        })
    );

    // Requires a full 4 more answers spanning 10 min from minute 12.
    for minute in [15, 18, 21] {
        apply_at(&hq, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq.replica("crew").is_some());
    }
    apply_at(&hq, 22 * MINUTE, Ok(only_maki())).await;
    assert!(left_shown(&hq, "crew"));
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_intervening_non_200_errors_preserve_doubt_like_said() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // 2 omitting answers at minutes 1 and 4.
    apply_at(&hq, MINUTE, Ok(only_maki())).await;
    apply_at(&hq, 4 * MINUTE, Ok(only_maki())).await;
    let before_errors = persisted_doubt(&world, &server, "crew");
    assert_eq!(
        before_errors,
        Some(databases::OmissionSaid {
            times: 2,
            over_ms: 3 * MINUTE,
            last_ms: 4 * MINUTE,
        })
    );

    // Intervening 503, 403, and 401 neither increment nor reset doubt (matching SyncClient on TransportError).
    apply_at(
        &hq,
        5 * MINUTE,
        Err(RouteError::Refused {
            status: 503,
            code: "hq.map_closed".to_owned(),
        }),
    )
    .await;
    apply_at(
        &hq,
        5 * MINUTE + 30_000,
        Err(RouteError::Forbidden("hq.devices_only".to_owned())),
    )
    .await;
    apply_at(&hq, 6 * MINUTE, Err(RouteError::Unauthorized)).await;
    assert_eq!(persisted_doubt(&world, &server, "crew"), before_errors);
    assert!(hq.replica("crew").is_some());

    // Subsequent omitting 200 answers continue from times=2, over=3m, last=4m.
    apply_at(&hq, 7 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 3,
            over_ms: 6 * MINUTE,
            last_ms: 7 * MINUTE,
        })
    );
    apply_at(&hq, 10 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());
    apply_at(&hq, 11 * MINUTE, Ok(only_maki())).await;
    assert!(left_shown(&hq, "crew"));
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_clock_set_back_resets_doubt_count() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(100 * MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // 4 omitting answers spanning 9 minutes: one minute shy of belief.
    for minute in [100, 103, 106, 109] {
        apply_at(&hq, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq.replica("crew").is_some());
    }
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((4, 9 * MINUTE))
    );

    // Clock set back to minute 20 -> RESETS count to times=1, over_ms=0!
    apply_at(&hq, 20 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 1,
            over_ms: 0,
            last_ms: 20 * MINUTE,
        })
    );

    // One minute later (minute 21) MUST still be doubted (would have reached 10m if not reset).
    apply_at(&hq, 21 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((2, MINUTE))
    );

    // Needs 3 more answers reaching 10 min elapsed since minute 20.
    apply_at(&hq, 24 * MINUTE, Ok(only_maki())).await;
    apply_at(&hq, 27 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());
    apply_at(&hq, 30 * MINUTE, Ok(only_maki())).await;
    assert!(left_shown(&hq, "crew"));
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_closed_lid_pause_preserves_count_and_short_sessions_add_up() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(0);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // Session 1: 4 minutes active (times=2, over=4m).
    apply_at(&hq, 0, Ok(only_maki())).await;
    apply_at(&hq, 4 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((2, 4 * MINUTE))
    );

    // Closed lid for 2 hours (> 5 min): gap adds 0 time, count is NOT reset.
    apply_at(&hq, 124 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((3, 4 * MINUTE))
    );
    apply_at(&hq, 128 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((4, 8 * MINUTE))
    );
    assert!(hq.replica("crew").is_some());

    // Closed lid for 5 hours: 5th answer has times=5 but over=8m (< 10m) -> still doubted!
    apply_at(&hq, 428 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((5, 8 * MINUTE))
    );
    assert!(hq.replica("crew").is_some());

    // 1 more minute -> over=9m, still doubted.
    apply_at(&hq, 429 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_some());

    // 1 more minute -> over=10m, times=7 -> BELIEVED!
    apply_at(&hq, 430 * MINUTE, Ok(only_maki())).await;
    assert!(left_shown(&hq, "crew"));
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_doubt_persists_across_full_hq_restart() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let opener = Arc::new(Unlinked::default());
    let hq1 = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq1.set_wall_ms(0);
    hq1.start().await.expect("starts");
    until("both linked", || {
        linked(&hq1, "makidrive") && linked(&hq1, "crew")
    })
    .await;

    let (server_name, layout, waiting_cache, _) =
        stage_waiting_put(&hq1, "crew", "e", b"persists across restart");

    // 3 omitting answers over 6 minutes on Hq #1.
    for minute in [0, 3, 6] {
        apply_at(&hq1, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq1.replica("crew").is_some());
    }
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 3,
            over_ms: 6 * MINUTE,
            last_ms: 6 * MINUTE,
        })
    );
    hq1.shutdown().await;

    // Restart Hq #2 with server silent first: `crew` opens locally, waiting file intact.
    *lock(&world.routes.discovery) = None;
    let hq2 = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq2.set_wall_ms(9 * MINUTE);
    hq2.start().await.expect("restarts #2");
    assert!(hq2.replica("crew").is_some(), "crew reopens while doubted");
    assert!(hq2.domains().borrow().left.is_empty());
    assert!(layout.queue_file.is_file() && waiting_cache.is_file());

    // 4th omitting answer after restart -> times=4, over=9m -> still doubted (and stays unlinked).
    apply_at(&hq2, 9 * MINUTE, Ok(only_maki())).await;
    assert!(hq2.replica("crew").is_some());
    assert!(
        !linked(&hq2, "crew"),
        "omitted domain stays unlinked after restart while doubted"
    );
    assert!(linked(&hq2, "makidrive"));
    assert!(hq2.domains().borrow().left.is_empty());
    assert!(!keeper_files::local::has_left(
        &layout,
        &server_name,
        "crew"
    ));
    assert_eq!(
        persisted_doubt(&world, &server, "crew"),
        Some(databases::OmissionSaid {
            times: 4,
            over_ms: 9 * MINUTE,
            last_ms: 9 * MINUTE,
        })
    );
    hq2.shutdown().await;

    // Restart Hq #3: 5th omitting answer at minute 10 -> BELIEVED; departs and lays by!
    let hq3 = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq3.set_wall_ms(10 * MINUTE);
    hq3.start().await.expect("restarts #3");
    apply_at(&hq3, 10 * MINUTE, Ok(only_maki())).await;
    assert!(left_shown(&hq3, "crew"));
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);
    assert!(keeper_files::local::has_left(&layout, &server_name, "crew"));
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    hq3.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_self_leave_counts_at_once_without_doubt_and_survives_restart() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    // Part A: Explicit self-leave while running believes the very first omission immediately.
    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;
    let (server_name, layout, _, _) = stage_waiting_put(&hq, "crew", "f", b"self-leave waiting");

    // Pause background discovery by switching discovery to None before calling note_self_leave.
    *lock(&world.routes.discovery) = None;
    hq.note_self_leave("crew").expect("note self leave");
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .iter()
            .any(|e| e.database == "crew" && e.actor_id == "ana"),
        "selfLeft persisted in domains.json"
    );

    // An in-flight discovery started BEFORE note_self_leave (seq 0) that still lists crew
    // must NOT clear self_left.
    hq.apply_discovery_at(generation(&hq), 0, Ok(both()))
        .await
        .expect("stale in-flight discovery");
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .iter()
            .any(|e| e.database == "crew" && e.actor_id == "ana"),
        "stale in-flight discovery must not clear selfLeft"
    );

    // First omitting answer departs immediately without waiting 5x / 10 min!
    apply_at(&hq, MINUTE + 1_000, Ok(only_maki())).await;
    assert!(left_shown(&hq, "crew"));
    assert!(keeper_files::local::has_left(&layout, &server_name, "crew"));
    assert_eq!(
        keeper_files::local::waiting_of_left(&layout, &server_name, "crew"),
        1
    );
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .is_empty(),
        "selfLeft cleared after departure"
    );

    // Part B: Rejoin `crew`, note self-leave, shut down BEFORE discovery answers, restart ->
    // persisted `selfLeft` still believes the first omitting answer immediately!
    apply_at(&hq, 2 * MINUTE, Ok(both())).await;
    assert!(linked(&hq, "crew"));
    hq.note_self_leave("crew").expect("note self leave again");
    hq.shutdown().await;

    *lock(&world.routes.discovery) = Some(Ok(only_maki()));
    let hq2 = real_hq(&world, Arc::new(Unlinked::default()));
    hq2.set_wall_ms(2 * MINUTE + 5_000);
    hq2.start().await.expect("restarts");
    until("crew departed at once after restart", || {
        left_shown(&hq2, "crew")
    })
    .await;
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .is_empty()
    );

    // Part C: Rejoin `crew`, note self-leave, then a newer discovery STILL lists `crew` ->
    // `selfLeft` clears so a subsequent unexpected omission IS doubted normally!
    *lock(&world.routes.discovery) = None;
    apply_at(&hq2, 3 * MINUTE, Ok(both())).await;
    assert!(linked(&hq2, "crew"));
    hq2.note_self_leave("crew").expect("note self leave");
    apply_at(&hq2, 3 * MINUTE + 1_000, Ok(both())).await;
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .is_empty(),
        "newer discovery listing crew must clear selfLeft"
    );
    apply_at(&hq2, 3 * MINUTE + 2_000, Ok(only_maki())).await;
    assert!(
        hq2.replica("crew").is_some() && hq2.domains().borrow().left.is_empty(),
        "subsequent unexpected omission after rejoin must be doubted"
    );
    hq2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_multi_domain_partial_omission_tracks_each_domain_independently() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(
        &world,
        &server,
        &[("makidrive", &[]), ("crew", &[]), ("alpha", &[])],
    );
    let all_three = || {
        described(&[
            entry("makidrive", General),
            entry("crew", Group),
            entry("alpha", Group),
        ])
    };
    let without_crew = || described(&[entry("makidrive", General), entry("alpha", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(all_three()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(0);
    hq.start().await.expect("starts");
    until("all three linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew") && linked(&hq, "alpha")
    })
    .await;

    // t=0m, 3m: only `crew` is omitted (`alpha` is present).
    apply_at(&hq, 0, Ok(without_crew())).await;
    apply_at(&hq, 3 * MINUTE, Ok(without_crew())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((2, 3 * MINUTE))
    );
    assert_eq!(persisted_doubt(&world, &server, "alpha"), None);

    // t=6m, 9m: BOTH `crew` and `alpha` are omitted.
    apply_at(&hq, 6 * MINUTE, Ok(only_maki())).await;
    apply_at(&hq, 9 * MINUTE, Ok(only_maki())).await;
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| (s.times, s.over_ms)),
        Some((4, 9 * MINUTE))
    );
    assert_eq!(
        persisted_doubt(&world, &server, "alpha").map(|s| (s.times, s.over_ms)),
        Some((2, 3 * MINUTE))
    );
    assert!(hq.replica("crew").is_some() && hq.replica("alpha").is_some());

    // t=10m: `crew` reaches 5 answers / 10 min and DEPARTS, while `alpha` (3 answers / 4 min)
    // STAYS held and doubted!
    apply_at(&hq, 10 * MINUTE, Ok(only_maki())).await;
    assert!(
        left_shown(&hq, "crew"),
        "crew reached threshold and departed"
    );
    assert!(
        hq.replica("alpha").is_some() && !left_shown(&hq, "alpha"),
        "alpha only had 3 omissions / 4 min and must stay doubted"
    );
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);
    assert_eq!(
        persisted_doubt(&world, &server, "alpha").map(|s| (s.times, s.over_ms)),
        Some((3, 4 * MINUTE))
    );

    // t=13m: `alpha` reappears -> its doubt resets cleanly while `crew` stays left.
    apply_at(&hq, 13 * MINUTE, Ok(without_crew())).await;
    assert_eq!(persisted_doubt(&world, &server, "alpha"), None);
    assert!(linked(&hq, "alpha"));
    assert!(left_shown(&hq, "crew"));
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_all_domains_omitted_keeps_rediscovery_running() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("crew", &[])]);
    let none = || described(&[]);
    *lock(&world.routes.discovery) = Some(Ok(none()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.rediscovery_ms.store(50, Ordering::Relaxed);
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");

    // Even when the only held domain is omitted (and unlinked on restart),
    // rediscovery MUST keep polling so the omission can resolve or reach threshold.
    until("discovery polls repeatedly while doubted", || {
        world.routes.discovered.load(Ordering::SeqCst) >= 3
            && persisted_doubt(&world, &server, "crew").is_some_and(|s| s.times >= 3)
    })
    .await;
    assert!(hq.replica("crew").is_some());
    assert!(hq.domains().borrow().left.is_empty());
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_note_self_leave_fails_closed_when_locked_unreadable_or_unwritable() {
    use std::sync::atomic::AtomicBool;

    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let allowed = Arc::new(AtomicBool::new(true));
    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    {
        let allowed = Arc::clone(&allowed);
        hq.set_may_work_now(Arc::new(move || allowed.load(Ordering::SeqCst)));
    }
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // Pause background discovery and record 1 doubted omission so we can verify
    // failed `note_self_leave` never mutates `self_left` OR clears `withdrawal_doubt`.
    *lock(&world.routes.discovery) = None;
    apply_at(&hq, 2 * MINUTE, Ok(only_maki())).await;
    let doubt_before = persisted_doubt(&world, &server, "crew");
    assert_eq!(doubt_before.map(|s| s.times), Some(1));

    // (a) Protected store locked (`!may_work_now()`) -> fails closed, zero mutation.
    allowed.store(false, Ordering::SeqCst);
    assert!(
        hq.note_self_leave("crew").is_err(),
        "note_self_leave must fail closed while protected store is locked"
    );
    assert!(lock(&hq.inner).self_left.is_empty());
    assert_eq!(persisted_doubt(&world, &server, "crew"), doubt_before);
    allowed.store(true, Ordering::SeqCst);

    // (b) `actor_switch_fenced` -> fails closed, zero mutation.
    lock(&hq.inner).actor_switch_fenced = true;
    assert!(
        hq.note_self_leave("crew").is_err(),
        "note_self_leave must fail closed while actor switch is fenced"
    );
    assert!(lock(&hq.inner).self_left.is_empty());
    lock(&hq.inner).actor_switch_fenced = false;

    // (c) `domains.json` unwritable (`domains.json.new` blocked by a directory) ->
    // fails closed without mutating in-memory `self_left` or `withdrawal_doubt`,
    // and the next omitting discovery STILL doubts `crew`!
    let staged = databases::domains_file(&world.data_dir(), &server).with_extension("json.new");
    std::fs::create_dir(&staged).expect("block domains.json.new");
    assert!(
        hq.note_self_leave("crew").is_err(),
        "note_self_leave must fail closed when domains.json cannot be saved"
    );
    assert!(lock(&hq.inner).self_left.is_empty());
    assert_eq!(
        lock(&hq.inner)
            .withdrawal_doubt
            .get(&databases::StaleWaiting {
                database: "crew".to_owned(),
                actor_id: "ana".to_owned(),
            })
            .copied(),
        doubt_before
    );
    std::fs::remove_dir(&staged).expect("unblock domains.json.new");
    apply_at(&hq, 3 * MINUTE, Ok(only_maki())).await;
    assert!(
        hq.replica("crew").is_some() && hq.domains().borrow().left.is_empty(),
        "crew must still be doubted after failed note_self_leave"
    );
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| s.times),
        Some(2)
    );
    hq.shutdown().await;

    // (d) Corrupt/unreadable `domains.json` at startup -> `note_self_leave` fails
    // closed without overwriting the corrupt file or mutating `inner.self_left`.
    let domains_path = databases::domains_file(&world.data_dir(), &server);
    std::fs::write(&domains_path, b"{corrupt").expect("corrupt domains.json");
    let hq2 = real_hq(&world, Arc::new(Unlinked::default()));
    hq2.start().await.expect("restarts fail-closed");
    assert!(
        hq2.note_self_leave("crew").is_err(),
        "note_self_leave must fail closed when domains.json is unreadable"
    );
    assert!(lock(&hq2.inner).self_left.is_empty());
    assert_eq!(
        std::fs::read(&domains_path).expect("reads corrupt"),
        b"{corrupt"
    );
    hq2.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_stale_self_left_for_unheld_domain_is_pruned_on_discovery() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    *lock(&world.routes.discovery) = None;
    hq.note_self_leave("neverheld").expect("note self leave");
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .iter()
            .any(|e| e.database == "neverheld" && e.actor_id == "ana"),
        "selfLeft persisted for neverheld"
    );

    // An older in-flight discovery (started_seq == 0) must NOT prune it yet.
    hq.apply_discovery_at(generation(&hq), 0, Ok(both()))
        .await
        .expect("stale discovery");
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .iter()
            .any(|e| e.database == "neverheld" && e.actor_id == "ana"),
        "stale discovery must preserve selfLeft"
    );

    // A fresh discovery (started_seq >= recorded_seq) where `neverheld` is neither
    // listed nor omitted from held domains MUST prune it from memory and `domains.json`.
    apply_at(&hq, 2 * MINUTE, Ok(both())).await;
    assert!(lock(&hq.inner).self_left.is_empty());
    assert!(
        databases::load_kept_domains_strict(&world.data_dir(), &server)
            .expect("loads")
            .self_left
            .is_empty(),
        "stale selfLeft for never-held domain must be pruned from domains.json"
    );
    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_actor_switch_rollback_resumes_rediscovery_when_only_doubted_unlinked_domains_exist(
) {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("crew", &[])]);
    let none = || described(&[]);
    *lock(&world.routes.discovery) = None;

    let hq = real_hq(&world, Arc::new(Unlinked::default()));
    hq.set_wall_ms(MINUTE);
    hq.start().await.expect("starts");
    // Omission of the only held (and unlinked) domain records withdrawal_doubt.
    apply_at(&hq, MINUTE, Ok(none())).await;
    assert!(hq.replica("crew").is_some());
    assert!(!linked(&hq, "crew"));
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|s| s.times),
        Some(1)
    );

    // Clear the scheduled discovery wait, then fail an actor switch on `keychain_set`
    // so `ActorSwitchReset::rollback` runs while only a doubted unlinked domain exists.
    {
        let mut inner = lock(&hq.inner);
        if let Some((_, abort)) = inner.discovery_wait.take() {
            abort.abort();
        }
        inner.discovering = false;
        assert!(inner.dbs.iter().all(|db| !db.linked));
        assert!(inner.unopened.is_empty());
        assert!(!inner.withdrawal_doubt.is_empty());
    }
    *lock(&world.routes.redeem_discovery) = Some(routes::Discovery {
        actor_id: "bob".to_owned(),
        client_id: "bob.1".to_owned(),
        ..described(&[entry("crew", Group)])
    });
    world
        .platform
        .fail_keychain_set
        .store(true, Ordering::SeqCst);
    assert!(
        hq.pair_redeem("0123456789ABCDEFGHJKMNPQ").await.is_err(),
        "actor switch fails on keychain_set and rolls back"
    );
    world
        .platform
        .fail_keychain_set
        .store(false, Ordering::SeqCst);
    {
        let inner = lock(&hq.inner);
        assert!(
            inner.discovery_wait.is_some() && inner.discovering,
            "ActorSwitchReset::rollback must resume rediscovery when only doubted unlinked domains exist"
        );
    }

    // Also verify `ActorSwitchReset::rollback_memory_only` resumes rediscovery.
    let (prev_gen, prev_disk_domains) = {
        let mut inner = lock(&hq.inner);
        if let Some((_, abort)) = inner.discovery_wait.take() {
            abort.abort();
        }
        inner.discovering = false;
        let prev_gen = inner.generation;
        inner.generation += 1;
        inner.actor_switch_fenced = true;
        (prev_gen, inner.kept_domains_snapshot())
    };
    ActorSwitchReset {
        prev_disk_domains,
        prev_gen: Some(prev_gen),
        same_server: true,
    }
    .rollback_memory_only(&hq, &server);
    {
        let inner = lock(&hq.inner);
        assert!(
            inner.discovery_wait.is_some() && inner.discovering,
            "ActorSwitchReset::rollback_memory_only must resume rediscovery when only doubted unlinked domains exist"
        );
    }

    hq.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn k1_req_27_doubted_domain_keeps_unknown_slot_in_domain_queues_until_doubt_clears() {
    let world = World::new();
    let server = world.paired("https://hq.example.org", &[]);
    seeded(&world, &server, &[("makidrive", &[]), ("crew", &[])]);
    let both = || described(&[entry("makidrive", General), entry("crew", Group)]);
    let only_maki = || described(&[entry("makidrive", General)]);
    *lock(&world.routes.discovery) = Some(Ok(both()));

    let opener = Arc::new(Unlinked::default());
    let hq = real_hq(&world, Arc::clone(&opener) as Arc<dyn Opener>);
    hq.set_wall_ms(10 * MINUTE);
    hq.start().await.expect("starts");
    until("both linked", || {
        linked(&hq, "makidrive") && linked(&hq, "crew")
    })
    .await;

    // Pause background discovery so `apply_at` drives doubt deterministically.
    *lock(&world.routes.discovery) = None;

    let queue_slots = |hq: &Hq| {
        hq.domain_queues()
            .expect("domain_queues list is known")
            .into_iter()
            .map(|slot| slot.map(|queues| queues.name))
            .collect::<Vec<_>>()
    };

    assert_eq!(
        queue_slots(&hq),
        vec![
            Some(Some("crew".to_owned())),
            Some(Some("makidrive".to_owned())),
        ],
        "both domains report live queue handles before any omission"
    );

    // One omission puts `crew` under withdrawal doubt while retaining its live replica.
    apply_at(&hq, 11 * MINUTE, Ok(only_maki())).await;
    assert!(
        hq.replica("crew").is_some(),
        "crew replica stays retained while doubted"
    );
    assert_eq!(
        persisted_doubt(&world, &server, "crew").map(|said| said.times),
        Some(1)
    );
    assert_eq!(
        queue_slots(&hq),
        vec![None, Some(Some("makidrive".to_owned()))],
        "doubted domain must keep an unknown (`None`) slot and never be overwritten with live replica counts"
    );

    // Once the server lists `crew` again, doubt clears and its live queue slot returns.
    apply_at(&hq, 12 * MINUTE, Ok(both())).await;
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);
    assert_eq!(
        queue_slots(&hq),
        vec![
            Some(Some("crew".to_owned())),
            Some(Some("makidrive".to_owned())),
        ],
        "cleared doubt restores the live queue handle"
    );

    // Doubt stays fail-closed across repeated omissions until confirmed departure clears it.
    for minute in [20, 24, 28, 32] {
        apply_at(&hq, minute * MINUTE, Ok(only_maki())).await;
        assert!(hq.replica("crew").is_some(), "minute {minute}");
        assert_eq!(
            queue_slots(&hq),
            vec![None, Some(Some("makidrive".to_owned()))],
            "minute {minute}: still doubted, must stay unknown"
        );
    }
    apply_at(&hq, 33 * MINUTE, Ok(only_maki())).await;
    assert!(hq.replica("crew").is_none(), "crew departed after belief");
    assert_eq!(persisted_doubt(&world, &server, "crew"), None);
    assert_eq!(
        queue_slots(&hq),
        vec![Some(Some("makidrive".to_owned()))],
        "departed domain leaves only the remaining active domain slot"
    );

    hq.shutdown().await;
}
