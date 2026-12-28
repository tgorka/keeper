#![allow(clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_companion_api::{
    CompanionNeedsVm, CompanionReason, NeedsInput, NextInput, OrganizeChange, OrganizeInput, Shelf,
    ThreadGroupVm, ThreadNeeds, ThreadRowVm, ThreadState, ThreadsInput, ThreadsPageVm,
};
use keeper_ports::companion::{
    Change, Clock, CompanionError, Cursor, FinishedRun, GrantState, Organize, Pending,
    ProjectRecord, Refusal, Snapshot, ThreadGroup, ThreadRecord, ThreadSnapshot, WatchEvent,
};
use keeper_testkit::companion::{
    Command, FakeCompanionServer, FakeSwitch, FixedDrives, MemoryHistory, Script, ENVIRONMENT,
};

use super::state::{shelf_of, state};
use super::{More, Slot};
use crate::bench::{at_rest, settle, soon, Bench, Marking};
use crate::{index, organize, Companion, Connection, Fault, Lent, Listing, Notice, Running};

mod linked;

fn row(id: &str, updated_at_ms: u64) -> ThreadRecord {
    ThreadRecord {
        id: id.to_owned(),
        project_id: "p1".to_owned(),
        title: format!("title {id}"),
        status: "idle".to_owned(),
        updated_at_ms,
        ..ThreadRecord::default()
    }
}

fn settled(id: &str, settled_at_ms: u64) -> ThreadRecord {
    ThreadRecord {
        settled: true,
        settled_at_ms: Some(settled_at_ms),
        ..row(id, settled_at_ms)
    }
}

fn project() -> ProjectRecord {
    ProjectRecord {
        id: "p1".to_owned(),
        title: "Demo".to_owned(),
        workspace_root: Some("/work/demo".to_owned()),
        pinned_at_ms: None,
        archived: false,
    }
}

fn script(threads: Vec<ThreadRecord>) -> Script {
    Script {
        projects: vec![project()],
        threads,
        ..Script::connected()
    }
}

fn shelf(shelf: Shelf) -> ThreadsInput {
    ThreadsInput {
        machines: None,
        shelf,
        cursor: None,
        limit: None,
    }
}

async fn page(companion: &Companion, shelf: Shelf, cursor: Option<&str>) -> ThreadsPageVm {
    part(companion, shelf, cursor, 50).await
}

async fn part(
    companion: &Companion,
    shelf: Shelf,
    cursor: Option<&str>,
    limit: u32,
) -> ThreadsPageVm {
    index::threads(
        companion,
        ThreadsInput {
            machines: None,
            shelf,
            cursor: cursor.map(str::to_owned),
            limit: Some(limit),
        },
    )
    .await
    .expect("a page")
}

fn ids(page: &ThreadsPageVm) -> Vec<&str> {
    page.rows.iter().map(|row| row.id.as_str()).collect()
}

/// Wait until `what` holds of the module.
async fn until(companion: &Companion, what: impl Fn(&Companion) -> bool) {
    soon(async {
        while !what(companion) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
}

/// What the server was asked, but for its `probe`: history looks for the
/// server's home by itself once the list is there.
fn called(bench: &Bench) -> Vec<&'static str> {
    let mut calls = bench.fake.calls();
    calls.retain(|call| *call != "probe");
    calls
}

/// The run started, and following the server live.
async fn following(bench: &Bench) -> Running {
    let running = bench.companion.start();
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    running
}

/// E01-REQ-09: the first state that holds wins, for every state and every
/// pair of them; a snooze that passed is no snooze.
#[test]
fn the_first_state_that_holds_is_shown() {
    const NOW: u64 = 1_000;
    let order = [
        ThreadState::Archived,
        ThreadState::NeedsYou,
        ThreadState::Working,
        ThreadState::Snoozed,
        ThreadState::Settled,
        ThreadState::Failed,
    ];
    let with = |row: &mut ThreadRecord, state: ThreadState| match state {
        ThreadState::Archived => row.archived_at_ms = Some(1),
        ThreadState::NeedsYou => row.pending = Some(Pending::Question),
        ThreadState::Working => row.active = true,
        ThreadState::Snoozed => row.snoozed_until_ms = Some(NOW + 1),
        ThreadState::Settled => row.settled = true,
        ThreadState::Failed => row.status = "failed".to_owned(),
        ThreadState::Idle => {}
    };
    assert_eq!(state(&row("t", 1), NOW, false), ThreadState::Idle);
    assert_eq!(state(&row("t", 1), NOW, true), ThreadState::Archived);
    for (at, first) in order.iter().enumerate() {
        let mut alone = row("t", 1);
        with(&mut alone, *first);
        assert_eq!(state(&alone, NOW, false), *first);
        for second in &order[at + 1..] {
            let mut both = alone.clone();
            with(&mut both, *second);
            assert_eq!(state(&both, NOW, false), *first, "{first:?} + {second:?}");
        }
    }
    let past = ThreadRecord {
        snoozed_until_ms: Some(NOW),
        ..row("t", 1)
    };
    assert_eq!(state(&past, NOW, false), ThreadState::Idle);
    let past_settled = ThreadRecord {
        snoozed_until_ms: Some(NOW - 1),
        ..settled("t", 1)
    };
    assert_eq!(state(&past_settled, NOW, false), ThreadState::Settled);
    assert_eq!(shelf_of(ThreadState::Archived), Shelf::Archived);
    assert_eq!(shelf_of(ThreadState::Settled), Shelf::Settled);
    for active in [
        ThreadState::NeedsYou,
        ThreadState::Working,
        ThreadState::Snoozed,
        ThreadState::Failed,
        ThreadState::Idle,
    ] {
        assert_eq!(shelf_of(active), Shelf::Active);
    }
}

/// CO/AD-7 & C2-REQ-04: pinned first (in T3's pinOrderKey order, then
/// newest first), then needs you, then working, then the rest, each newest
/// first, then by id; every text passed the redactor.
#[tokio::test]
async fn the_active_shelf_is_in_its_order() {
    let rows = vec![
        row("idle-old", 10),
        row("idle-new", 50),
        row("idle-tie-b", 30),
        row("idle-tie-a", 30),
        ThreadRecord {
            active: true,
            ..row("working", 90)
        },
        ThreadRecord {
            pinned_at_ms: Some(1),
            ..row("pinned", 5)
        },
        ThreadRecord {
            pending: Some(Pending::Approval),
            ..row("needs-old", 1)
        },
        ThreadRecord {
            pending: Some(Pending::Question),
            pinned_at_ms: Some(1),
            ..row("needs-new", 2)
        },
        ThreadRecord {
            status: "failed".to_owned(),
            last_error: Some("boom".to_owned()),
            model: Some("model-x".to_owned()),
            ..row("failed", 20)
        },
        settled("settled", 100),
    ];
    let bench = Bench::new(script(rows));
    let running = following(&bench).await;
    let shown = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(
        ids(&shown),
        [
            "pinned",
            "needs-new",
            "needs-old",
            "working",
            "idle-new",
            "idle-tie-a",
            "idle-tie-b",
            "failed",
            "idle-old"
        ]
    );
    assert_eq!((shown.counts.active, shown.counts.settled), (9, 1));
    assert!(shown.live && shown.next_cursor.is_none());
    let first = &shown.rows[0];
    assert_eq!(first.title, "[title pinned]");
    assert_eq!(first.project.title, "[Demo]");
    assert_eq!(first.project.folder.as_deref(), Some("[demo]"));
    assert!(first.pinned && first.error.is_none());
    let needs_pinned = &shown.rows[1];
    assert_eq!(needs_pinned.title, "[title needs-new]");
    assert_eq!(needs_pinned.needs, Some(ThreadNeeds::Question));
    assert!(needs_pinned.pinned && needs_pinned.error.is_none());
    let failed = shown
        .rows
        .iter()
        .find(|r| r.id == "failed")
        .expect("listed");
    assert_eq!(failed.state, ThreadState::Failed);
    assert_eq!(failed.error.as_deref(), Some("[boom]"));
    assert_eq!(failed.model.as_deref(), Some("[model-x]"));
    assert!(failed.needs.is_none() && failed.saved.is_none());
    bench.companion.stop(running).await;
}

/// C2-REQ-03 / C2-REQ-04 / C2-REQ-05: pinned rows lead in T3's `pinOrderKey`
/// order ahead of keyless pins and unpinned `needs_you` rows, paging across
/// keyed pins neither skips nor repeats a row, and `group`/`tags`/`pinnedAt`
/// flow through the redactor.
#[tokio::test]
async fn pinned_rows_follow_pin_order_key_and_redact_group_and_tags() {
    let mut script = Script {
        projects: vec![ProjectRecord {
            id: "p1".to_owned(),
            title: "Alpha".to_owned(),
            workspace_root: Some("/work/alpha".to_owned()),
            pinned_at_ms: Some(42),
            archived: false,
        }],
        threads: vec![
            ThreadRecord {
                pinned_at_ms: Some(1),
                pin_order_key: Some("t".to_owned()),
                group: Some(ThreadGroup {
                    id: "g1".to_owned(),
                    name: "Release".to_owned(),
                }),
                tags: vec!["urgent".to_owned(), "v1".to_owned()],
                ..row("pin-second", 900)
            },
            ThreadRecord {
                pinned_at_ms: Some(1),
                pin_order_key: Some("g.1".to_owned()),
                ..row("pin-first", 10)
            },
            ThreadRecord {
                pinned_at_ms: Some(1),
                ..row("pin-keyless-new", 500)
            },
            ThreadRecord {
                pinned_at_ms: Some(1),
                ..row("pin-keyless-old", 100)
            },
            ThreadRecord {
                pending: Some(Pending::Approval),
                pin_order_key: Some("a".to_owned()),
                ..row("unpinned-needs-you", 999)
            },
        ],
        ..Script::connected()
    };
    script.threads[4].pinned_at_ms = None;
    let bench = Bench::new(script);
    let running = following(&bench).await;

    let first = part(&bench.companion, Shelf::Active, None, 2).await;
    assert_eq!(ids(&first), ["pin-first", "pin-second"]);
    assert_eq!(first.rows[0].pin_order_key.as_deref(), Some("g.1"));
    assert_eq!(first.rows[0].project.pinned_at_ms, Some(42));
    assert_eq!(
        first.rows[1].group,
        Some(ThreadGroupVm {
            id: "g1".to_owned(),
            name: "[Release]".to_owned(),
        })
    );
    assert_eq!(first.rows[1].tags, ["[urgent]", "[v1]"]);

    let second = part(
        &bench.companion,
        Shelf::Active,
        first.next_cursor.as_deref(),
        2,
    )
    .await;
    assert_eq!(ids(&second), ["pin-keyless-new", "pin-keyless-old"]);
    assert_eq!(second.rows[0].pin_order_key, None);

    let third = part(
        &bench.companion,
        Shelf::Active,
        second.next_cursor.as_deref(),
        2,
    )
    .await;
    assert_eq!(ids(&third), ["unpinned-needs-you"]);
    // An unpinned row exposes no pin_order_key even if the wire carried a stale one.
    assert_eq!(third.rows[0].pin_order_key, None);
    assert_eq!(third.next_cursor, None);
    bench.companion.stop(running).await;
}

/// E01-REQ-09: a subagent has no row and counts on no shelf; its root's
/// row carries how many it has.
#[tokio::test]
async fn subagents_are_counted_on_their_root() {
    let sub = |id: &str| ThreadRecord {
        subagent_of: Some("root".to_owned()),
        ..row(id, 99)
    };
    let bench = Bench::new(script(vec![
        row("root", 1),
        sub("s1"),
        ThreadRecord {
            settled: true,
            ..sub("s2")
        },
    ]));
    let running = following(&bench).await;
    let shown = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(ids(&shown), ["root"]);
    assert_eq!(shown.rows[0].subagents, 2);
    assert_eq!((shown.counts.active, shown.counts.settled), (1, 0));
    bench.companion.stop(running).await;
}

/// E01-REQ-09: the snapshot's settled rows ask the server nothing; a page past
/// them reads older ones; the archive is read only when its shelf is asked.
#[tokio::test]
async fn long_shelves_read_the_server_only_when_asked() {
    let listed = (0..25)
        .map(|n| settled(&format!("s{n:02}"), 10_000 - n))
        .collect();
    let older = (0..60)
        .map(|n| settled(&format!("o{n:02}"), 5_000 - n))
        .collect();
    let mut script = script(listed);
    script.older_settled = older;
    script.archived = vec![
        ThreadRecord {
            archived_at_ms: Some(7),
            ..row("a-old", 1)
        },
        ThreadRecord {
            archived_at_ms: Some(9),
            project_id: "p-gone".to_owned(),
            ..row("a-new", 1)
        },
    ];
    script.archived_projects = vec![ProjectRecord {
        id: "p-gone".to_owned(),
        title: "Gone".to_owned(),
        workspace_root: None,
        pinned_at_ms: None,
        archived: true,
    }];
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let asked = |what: &str| called(&bench).iter().filter(|c| **c == what).count();

    let first = page(&bench.companion, Shelf::Settled, None).await;
    assert_eq!(first.rows.len(), 25);
    assert_eq!(first.rows[0].id, "s00");
    assert_eq!(first.counts.settled, 85);
    assert_eq!(first.counts.archived, 0, "the archive is not read yet");
    let after_first = first.next_cursor.as_deref();
    assert!(after_first.is_some());
    assert_eq!((asked("older_settled"), asked("archived")), (0, 0));

    let second = page(&bench.companion, Shelf::Settled, after_first).await;
    assert_eq!(second.rows.len(), 50);
    assert_eq!(
        (second.rows[0].id.as_str(), second.rows[49].id.as_str()),
        ("o00", "o49")
    );
    let after_second = second.next_cursor.as_deref();
    assert!(after_second.is_some());
    assert_eq!(asked("older_settled"), 1);
    let third = page(&bench.companion, Shelf::Settled, after_second).await;
    assert_eq!(ids(&third).len(), 10);
    assert_eq!(third.next_cursor, None);
    assert_eq!(asked("older_settled"), 2);
    assert_eq!(third.counts.settled, 85);
    let again = page(&bench.companion, Shelf::Settled, after_first).await;
    assert_eq!(again.rows, second.rows);
    assert_eq!(asked("older_settled"), 2, "what was read is kept");
    assert_eq!(asked("archived"), 0);

    // A row read past the snapshot that the server archives leaves its shelf.
    let gone = ThreadRecord {
        archived_at_ms: Some(1),
        ..settled("o00", 5_000)
    };
    bench.fake.script(|script| script.archived.push(gone));
    bench.fake.send(Change::RowGone("o00".to_owned()));
    until(&bench.companion, |c| c.index().archived("o00").is_some()).await;
    let left = page(&bench.companion, Shelf::Settled, after_first).await;
    assert_eq!(left.rows[0].id, "o01");
    assert_eq!(left.counts.settled, 84);

    let archived = page(&bench.companion, Shelf::Archived, None).await;
    assert_eq!(ids(&archived), ["a-new", "a-old", "o00"]);
    assert!(archived
        .rows
        .iter()
        .all(|r| r.state == ThreadState::Archived));
    assert_eq!(archived.rows[0].project.title, "[Gone]");
    assert_eq!(archived.counts.archived, 3);
    assert_eq!(asked("archived"), 2);
    let active = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(active.counts.archived, 3);
    assert_eq!(asked("archived"), 2);

    for (cursor, limit, field) in [
        (Some("x"), None, "cursor"),
        (Some("-1"), None, "cursor"),
        (Some(""), None, "cursor"),
        (Some("999999"), None, "cursor"),
        (Some("s.1.5..."), Some(0), "limit"),
        (Some("s.1.+5.o00"), None, "cursor"),
        (Some("s.900.5.o00"), None, "cursor"),
        (Some("s.1.5."), None, "cursor"),
        (Some("a.1.5.o00"), None, "cursor"),
        (Some("s.1.+5...o00"), None, "cursor"),
        (Some("s.900.5...o00"), None, "cursor"),
        (Some("s.1.5..."), None, "cursor"),
        (Some("s.1.5.zz..o00"), None, "cursor"),
        (Some("s.1.5..zz.o00"), None, "cursor"),
        (Some("a.1.5...o00"), None, "cursor"),
        (None, Some(0), "limit"),
        (None, Some(201), "limit"),
    ] {
        let input = ThreadsInput {
            machines: None,
            shelf: Shelf::Settled,
            cursor: cursor.map(str::to_owned),
            limit,
        };
        match index::threads(&bench.companion, input).await {
            Err(Fault::Invalid { field: named, .. }) => assert_eq!(named, field),
            other => panic!("{cursor:?} {limit:?}: {other:?}"),
        }
    }
    let one = index::threads(
        &bench.companion,
        ThreadsInput {
            machines: None,
            shelf: Shelf::Settled,
            cursor: None,
            limit: Some(1),
        },
    )
    .await
    .expect("a page");
    assert_eq!((ids(&one), one.next_cursor.is_some()), (vec!["s00"], true));
    bench.companion.stop(running).await;
}

fn archived(id: &str, archived_at_ms: u64) -> ThreadRecord {
    ThreadRecord {
        archived_at_ms: Some(archived_at_ms),
        ..row(id, 1)
    }
}

/// E01-REQ-09: a shelf's next page goes on after the last row shown, whatever
/// came or left above it meanwhile; no row is skipped or repeated, and the
/// shelf's own cursor is never refused.
#[tokio::test]
async fn a_page_goes_on_after_the_last_row_shown() {
    let mut script = script(
        (0..6)
            .map(|n| row(&format!("t{n}"), 100 - n))
            .chain((0..4).map(|n| settled(&format!("s{n}"), 1_000 - n)))
            .collect(),
    );
    script.older_settled = (0..8).map(|n| settled(&format!("o{n}"), 500 - n)).collect();
    script.archived = (0..6).map(|n| archived(&format!("a{n}"), 90 - n)).collect();
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let companion = &bench.companion;
    let sent = |change: Change| {
        let sequence = bench.fake.send(change);
        until(companion, move |c| c.listing(|l| l.sequence()) >= sequence)
    };

    let first = part(companion, Shelf::Active, None, 2).await;
    assert_eq!(ids(&first), ["t0", "t1"]);
    sent(Change::Row(Box::new(row("new", 200)))).await;
    let second = part(companion, Shelf::Active, first.next_cursor.as_deref(), 2).await;
    assert_eq!(ids(&second), ["t2", "t3"], "one came above");
    sent(Change::RowGone("t0".to_owned())).await;
    sent(Change::RowGone("t3".to_owned())).await;
    let third = part(companion, Shelf::Active, second.next_cursor.as_deref(), 2).await;
    assert_eq!(ids(&third), ["t4", "t5"], "two left above");
    assert_eq!(third.next_cursor, None);

    let first = part(companion, Shelf::Settled, None, 4).await;
    assert_eq!(ids(&first), ["s0", "s1", "s2", "s3"]);
    sent(Change::Row(Box::new(row("s1", 1)))).await;
    let second = part(companion, Shelf::Settled, first.next_cursor.as_deref(), 3).await;
    assert_eq!(ids(&second), ["o0", "o1", "o2"], "one left above");
    sent(Change::Row(Box::new(settled("s9", 2_000)))).await;
    sent(Change::Row(Box::new(row("o1", 1)))).await;
    let third = part(companion, Shelf::Settled, second.next_cursor.as_deref(), 9).await;
    assert_eq!(ids(&third), ["o3", "o4", "o5", "o6", "o7"]);
    assert_eq!(third.next_cursor, None);

    let first = part(companion, Shelf::Archived, None, 2).await;
    assert_eq!(ids(&first), ["a0", "a1"]);
    bench
        .fake
        .script(|script| script.archived.retain(|row| row.id != "a0"));
    sent(Change::Row(Box::new(row("a0", 1)))).await;
    let second = part(companion, Shelf::Archived, first.next_cursor.as_deref(), 9).await;
    assert_eq!(ids(&second), ["a2", "a3", "a4", "a5"]);
    bench.companion.stop(running).await;
}

/// E01-REQ-09: a page past the snapshot's rows is filled from both sides of
/// its end.
#[tokio::test]
async fn a_settled_page_is_whole_across_the_snapshots_end() {
    let mut script = script(
        (0..5)
            .map(|n| settled(&format!("s{n}"), 1_000 - n))
            .collect(),
    );
    script.older_settled = (0..8).map(|n| settled(&format!("o{n}"), 500 - n)).collect();
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let first = part(&bench.companion, Shelf::Settled, None, 3).await;
    let second = part(
        &bench.companion,
        Shelf::Settled,
        first.next_cursor.as_deref(),
        4,
    )
    .await;
    assert_eq!(ids(&second), ["s3", "s4", "o0", "o1"]);
    bench.companion.stop(running).await;
}

/// E01-REQ-07, E01-REQ-09: after a gap no conversation stands on two shelves:
/// what was read of the archive and of the older settled ones before it is
/// read again.
#[tokio::test]
async fn a_new_list_shows_no_row_twice() {
    let mut script = script(vec![row("t1", 1), settled("s1", 1_000)]);
    script.older_settled = vec![settled("o1", 500), settled("o2", 400)];
    script.archived = vec![archived("a1", 9), archived("a2", 8), archived("a3", 7)];
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let companion = &bench.companion;
    let first = part(companion, Shelf::Archived, None, 1).await;
    assert_eq!((ids(&first), first.counts.archived), (vec!["a1"], 3));
    let settled_first = page(companion, Shelf::Settled, None).await;
    let after = settled_first.next_cursor.as_deref();
    assert_eq!(
        ids(&page(companion, Shelf::Settled, after).await),
        ["o1", "o2"]
    );

    // Meanwhile a2 was unarchived, a3 deleted, and o1 opened again.
    bench.fake.script(|script| {
        script.archived.truncate(1);
        script.older_settled.remove(0);
        script.threads.push(row("a2", 5));
        script.threads.push(row("o1", 6));
    });
    bench.fake.end_watches(WatchEvent::Resync);
    soon(bench.fake.called("watch", 2)).await;
    until(companion, |c| c.listing(|l| l.live())).await;
    let active = page(companion, Shelf::Active, None).await;
    assert_eq!(ids(&active), ["o1", "a2", "t1"]);
    assert_eq!(
        active.counts.archived, 2,
        "a2 is listed; a3 is not known of"
    );
    let next = part(companion, Shelf::Archived, first.next_cursor.as_deref(), 9).await;
    assert_eq!((ids(&next), next.counts.archived), (vec![], 1));
    assert_eq!(ids(&page(companion, Shelf::Settled, after).await), ["o2"]);

    // Read before the gap, it is not the archive of a list that is live.
    bench.fake.end_watches(WatchEvent::Resync);
    soon(bench.fake.called("watch", 3)).await;
    until(companion, |c| c.listing(|l| l.live())).await;
    bench
        .fake
        .fail_next("archived", CompanionError::Unreachable);
    assert_eq!(
        index::threads(companion, shelf(Shelf::Archived)).await,
        Err(Fault::Unavailable(CompanionReason::NotRunning))
    );
    bench.companion.stop(running).await;
}

/// E05-REQ-06: two homes may each have a project of one id, so a row names its
/// project with the home its list came from, as a session's `t3_projects` does:
/// on every shelf, one no list named too, and never with the home before.
#[tokio::test]
async fn a_row_names_its_project_with_the_home_it_is_of() {
    let mut script = script(vec![
        row("t1", 2),
        ThreadRecord {
            project_id: "p9".to_owned(),
            ..row("t2", 1)
        },
    ]);
    script.archived = vec![archived("a1", 9)];
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let companion = &bench.companion;
    let keys = async |shelf| {
        let shown = page(companion, shelf, None).await;
        let rows = shown.rows.into_iter();
        rows.map(|row| row.project.key).collect::<Vec<_>>()
    };
    let bound = |home: &str, project: &str| format!("{home}/{project}");
    assert_eq!(
        keys(Shelf::Active).await,
        [bound(ENVIRONMENT, "p1"), bound(ENVIRONMENT, "p9")]
    );
    assert_eq!(keys(Shelf::Archived).await, [bound(ENVIRONMENT, "p1")]);

    // Another home answers now, with the same ids.
    bench.fake.script(|script| {
        let facts = script.facts.as_mut().expect("facts");
        facts.environment_id = "another-home".to_owned();
    });
    bench.fake.end_watches(WatchEvent::Resync);
    soon(bench.fake.called("watch", 2)).await;
    until(companion, |c| c.listing(|l| l.live())).await;
    assert_eq!(
        keys(Shelf::Active).await,
        [bound("another-home", "p1"), bound("another-home", "p9")]
    );
    assert_eq!(keys(Shelf::Archived).await, [bound("another-home", "p1")]);
    bench.companion.stop(running).await;
}

/// What was asked before a new list is not kept beside it, a page two asked
/// for is kept once, and a cursor the server repeats ends its list.
#[test]
fn what_was_asked_before_a_new_list_is_not_kept() {
    let slot = Slot::default();
    let cursor = |at: &str| Some(Cursor::new(at));
    let (from, other) = (More::From(Cursor::new("c1")), More::From(Cursor::new("c2")));
    let before = slot.epoch();
    slot.renew();
    let now = slot.epoch();
    let stale = vec![settled("o1", 5)];
    assert!(!slot.add_older(before, &More::Unasked, stale.clone(), cursor("c1")));
    assert!(!slot.set_archive(before, 9, vec![archived("a1", 1)]));
    assert!(slot.cached().older.is_empty() && !slot.archive_read().0);

    assert!(slot.add_older(now, &More::Unasked, stale.clone(), cursor("c1")));
    assert!(!slot.add_older(now, &More::Unasked, stale, cursor("c1")));
    assert_eq!(slot.cached().more, from);
    // One that left while the page was on its way is not brought back.
    slot.gone("o2", 1);
    let rows = vec![settled("o1", 5), settled("o2", 4), settled("o3", 3)];
    assert!(slot.add_older(now, &from, rows, cursor("c2")));
    let held: Vec<String> = slot.cached().older.iter().map(|r| r.id.clone()).collect();
    assert_eq!(held, ["o1", "o3"]);
    assert!(slot.add_older(now, &other, vec![settled("o3", 3)], cursor("c1")));
    assert_eq!(slot.cached().more, More::End);

    // An archive read earlier and answered later is not kept over a later one.
    assert!(slot.set_archive(now, 7, vec![archived("a2", 2)]));
    assert!(slot.set_archive(now, 6, vec![archived("a1", 1)]));
    assert!(slot.archived("a2").is_some() && slot.archived("a1").is_none());
}

/// E01-REQ-09, E01-REQ-10: a row gone is looked for in the archive, known here
/// or not: archived is said, deleted is not, and one deleted from the archive
/// leaves it. No page is asked for, which would read the archive anyway.
#[tokio::test]
async fn a_row_gone_is_archived_or_deleted_as_the_archive_says() {
    let mut script = script(vec![
        row("t1", 1),
        row("t2", 2),
        ThreadRecord {
            subagent_of: Some("t1".to_owned()),
            ..row("sub", 3)
        },
    ]);
    script.older_settled = vec![settled("o1", 500)];
    let bench = Bench::new(script);
    let running = following(&bench).await;
    let companion = &bench.companion;
    let mut heard = companion.notices().subscribe();
    let asked = || {
        let calls = called(&bench);
        calls.iter().filter(|call| **call == "archived").count()
    };
    let gone = |id: &str, kept: Option<ThreadRecord>| {
        bench.fake.script(|script| {
            script.older_settled.retain(|row| row.id != id);
            script.archived.retain(|row| row.id != id);
            script.archived.extend(kept);
        });
        let revision = companion.notices().revision();
        bench.fake.send(Change::RowGone(id.to_owned()));
        until(companion, move |c| c.notices().revision() > revision)
    };

    // Deleted: nothing is said of it, so the next said is the one after.
    gone("t1", None).await;
    gone("t2", Some(archived("t2", 5))).await;
    assert_eq!(
        soon(heard.next()).await,
        Notice::Archived(Box::new(archived("t2", 5)))
    );
    // A subagent has no row anywhere: nothing is asked for it.
    let before = asked();
    gone("sub", None).await;
    assert_eq!(asked(), before);
    // Settled long ago, and no page read it.
    gone("o1", Some(archived("o1", 6))).await;
    assert_eq!(
        soon(heard.next()).await,
        Notice::Archived(Box::new(archived("o1", 6)))
    );
    let counts = |shown: ThreadsPageVm| (shown.counts.active, shown.counts.archived);
    let active = page(companion, Shelf::Active, None).await;
    assert_eq!(counts(active), (0, 2));
    // Deleted from the archive.
    gone("t2", None).await;
    let active = page(companion, Shelf::Active, None).await;
    assert_eq!(counts(active), (0, 1));
    assert!(companion.index().archived("t2").is_none());

    // The archive could not be read: nothing is said of what is not known, and
    // the next page reads it first, whichever it is.
    let first = part(companion, Shelf::Archived, None, 1).await;
    assert_eq!(ids(&first), ["o1"]);
    bench
        .fake
        .fail_next("archived", CompanionError::Unreachable);
    gone("o1", None).await;
    let before = asked();
    let after = part(companion, Shelf::Archived, Some("r.0.99...x"), 9).await;
    assert_eq!((ids(&after), asked()), (vec![], before + 1));
    let notice = tokio::time::timeout(Duration::from_millis(50), heard.next()).await;
    assert!(notice.is_err(), "{notice:?}");
    bench.companion.stop(running).await;
}

/// E01-REQ-07: a change the server sends reaches `next` within 2 seconds,
/// with a higher revision and the server's last state; history hears a run
/// that ended and a conversation settled.
#[tokio::test]
async fn a_change_reaches_next_within_two_seconds() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let mut heard = bench.companion.notices().subscribe();
    let before = page(&bench.companion, Shelf::Active, None).await;
    let companion = Arc::clone(&bench.companion);
    let waiting = tokio::spawn(async move {
        let input = NextInput {
            machines: None,
            revision: before.revision,
            shelf: Shelf::Active,
            limit: None,
        };
        index::next(&companion, input).await
    });
    settle().await;
    bench.fake.send(Change::Row(Box::new(ThreadRecord {
        pending: Some(Pending::Question),
        ..row("t1", 2)
    })));
    let after = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .expect("within 2 seconds")
        .expect("joined")
        .expect("a page");
    assert!(after.revision > before.revision);
    assert_eq!(after.rows[0].state, ThreadState::NeedsYou);

    let run = FinishedRun {
        id: "r1".to_owned(),
        ended_at_ms: 3,
    };
    let ended = ThreadRecord {
        finished: Some(run.clone()),
        ..row("t1", 3)
    };
    bench.fake.send(Change::Row(Box::new(ended.clone())));
    assert_eq!(
        soon(heard.next()).await,
        Notice::RunEnded {
            thread: Box::new(ended.clone()),
            run
        }
    );
    let done = ThreadRecord {
        settled: true,
        settled_at_ms: Some(4),
        ..ended
    };
    bench.fake.send(Change::Row(Box::new(done.clone())));
    assert_eq!(soon(heard.next()).await, Notice::Settled(Box::new(done)));
    bench.companion.stop(running).await;
}

/// E01-REQ-07: while the connection is down the last rows are answered, not
/// live, as of when it stopped; after it comes back no row is lost or
/// doubled and a change the replay repeats raises the revision once.
#[tokio::test]
async fn a_dropped_connection_shows_the_last_rows_and_resumes() {
    let bench = Bench::new(script(vec![row("t1", 1), row("t2", 2)]));
    let running = following(&bench).await;
    bench.clock.set(5_000);
    bench
        .fake
        .event(WatchEvent::Lost(CompanionError::Unreachable));
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    bench.clock.set(9_000);
    let down = page(&bench.companion, Shelf::Active, None).await;
    assert!(!down.live);
    assert_eq!(down.as_of_ms, 5_000);
    assert_eq!(ids(&down), ["t2", "t1"]);

    bench.fake.event(WatchEvent::Live { sequence: 1 });
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    let revision = bench.companion.notices().revision();
    let renamed = ThreadRecord {
        title: "renamed".to_owned(),
        ..row("t1", 3)
    };
    let sequence = bench.fake.send(Change::Row(Box::new(renamed.clone())));
    bench.fake.event(WatchEvent::Changed {
        sequence,
        change: Change::Row(Box::new(renamed)),
    });
    bench.fake.event(WatchEvent::Changed {
        sequence: sequence - 1,
        change: Change::RowGone("t2".to_owned()),
    });
    bench.fake.send(Change::Row(Box::new(row("t3", 4))));
    until(&bench.companion, |c| {
        c.listing(|l| l.thread("t3").is_some())
    })
    .await;
    assert_eq!(bench.companion.notices().revision(), revision + 2);
    let up = page(&bench.companion, Shelf::Active, None).await;
    assert!(up.live);
    assert_eq!(ids(&up), ["t3", "t1", "t2"]);
    assert_eq!(up.rows[1].title, "[renamed]");
    assert_eq!(
        bench
            .fake
            .calls()
            .iter()
            .filter(|c| **c == "snapshot")
            .count(),
        1
    );
    bench.companion.stop(running).await;
}

/// E01-REQ-07: while the connection is down the settled and archived shelves
/// answer what was read of them before, not live, instead of failing.
#[tokio::test]
async fn shelves_read_before_answer_while_down() {
    let mut script = script(vec![settled("s0", 9_000)]);
    script.older_settled = (0..60)
        .map(|n| settled(&format!("o{n:02}"), 5_000 - n))
        .collect();
    script.archived = vec![ThreadRecord {
        archived_at_ms: Some(7),
        ..row("a1", 1)
    }];
    let bench = Bench::new(script);
    let running = following(&bench).await;
    page(&bench.companion, Shelf::Archived, None).await;
    let first = page(&bench.companion, Shelf::Settled, None).await;
    let first = first.next_cursor.as_deref();
    let second = part(&bench.companion, Shelf::Settled, first, 50).await;
    assert_eq!(second.rows.len(), 50);
    let half = part(&bench.companion, Shelf::Settled, first, 25).await;
    let half = half.next_cursor.as_deref();

    bench
        .fake
        .event(WatchEvent::Lost(CompanionError::Unreachable));
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    bench
        .fake
        .fail_next("archived", CompanionError::Unreachable);
    bench
        .fake
        .fail_next("older_settled", CompanionError::Unreachable);
    let archived = page(&bench.companion, Shelf::Archived, None).await;
    assert!(!archived.live);
    assert_eq!(ids(&archived), ["a1"]);
    let older = page(&bench.companion, Shelf::Settled, half).await;
    assert!(!older.live);
    assert_eq!(older.rows.len(), 25);
    assert_eq!(older.rows[0].id, "o25");

    // Past what was read, the server's answer is the page's.
    bench
        .fake
        .fail_next("older_settled", CompanionError::Unreachable);
    let past = index::threads(
        &bench.companion,
        ThreadsInput {
            machines: None,
            shelf: Shelf::Settled,
            cursor: second.next_cursor.clone(),
            limit: None,
        },
    )
    .await;
    assert!(matches!(past, Err(Fault::Unavailable(_))), "{past:?}");
    bench.companion.stop(running).await;
}

/// E01-REQ-07: after a server restart that cannot replay, a new snapshot
/// replaces the list and history is told so.
#[tokio::test]
async fn a_restart_lists_everything_again() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let mut heard = bench.companion.notices().subscribe();
    bench
        .fake
        .script(|script| script.threads = vec![row("t9", 9)]);
    bench
        .fake
        .fail_next("snapshot", CompanionError::Unreachable);
    bench.fake.end_watches(WatchEvent::Resync);
    soon(bench.fake.called("snapshot", 2)).await;
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    let between = page(&bench.companion, Shelf::Active, None).await;
    assert!(!between.live, "nothing is followed while it lists again");
    assert_eq!(ids(&between), ["t1"]);
    assert_eq!(soon(heard.next()).await, Notice::Listed);
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    let shown = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(ids(&shown), ["t9"]);
    assert_eq!(
        bench
            .fake
            .calls()
            .iter()
            .filter(|c| **c == "snapshot")
            .count(),
        3
    );
    bench.companion.stop(running).await;
}

/// E01-REQ-07: nobody said whether keeper is connected, so the server is
/// asked; without a credential the run waits until the person connects, and a
/// page before any list says why.
#[tokio::test]
async fn not_connected_waits_for_the_connection() {
    for (grant, reason) in [
        (GrantState::None, CompanionReason::NotConnected),
        (GrantState::Revoked, CompanionReason::Revoked),
    ] {
        let bench = Bench::new(Script {
            grant,
            ..script(vec![row("t1", 1)])
        });
        let running = bench.companion.start();
        soon(bench.fake.called("check", 1)).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(called(&bench), ["check"], "parked, not retrying");
        assert_eq!(
            index::threads(&bench.companion, shelf(Shelf::Active)).await,
            Err(Fault::Unavailable(reason))
        );

        let notices = bench.companion.notices();
        notices.connection_is(Connection::Connected);
        until(&bench.companion, |c| c.listing(|l| l.live())).await;
        assert_eq!(called(&bench), ["check", "snapshot", "watch"]);
        // Said again it is news again: the credential is another one.
        notices.connection_is(Connection::Connected);
        soon(bench.fake.called("watch", 2)).await;
        until(&bench.companion, |c| c.listing(|l| l.live())).await;
        assert_eq!(bench.fake.watching(), 1);

        notices.connection_is(Connection::Disconnected);
        until(&bench.companion, |c| !c.listing(|l| l.live())).await;
        assert_eq!(bench.fake.watching(), 0, "the stream was dropped");
        let last = page(&bench.companion, Shelf::Active, None).await;
        assert_eq!(ids(&last), ["t1"]);
        assert!(!last.live);
        bench.companion.stop(running).await;
    }
}

/// E01-REQ-07: a run that starts after the person disconnected (the switch
/// went off and on since) asks the server nothing.
#[tokio::test]
async fn a_run_after_a_disconnect_asks_nothing() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let notices = bench.companion.notices();
    notices.connection_is(Connection::Disconnected);
    let running = bench.companion.start();
    settle().await;
    assert!(bench.fake.calls().is_empty(), "{:?}", bench.fake.calls());
    assert_eq!(
        index::threads(&bench.companion, shelf(Shelf::Active)).await,
        Err(Fault::Unavailable(CompanionReason::NotConnected))
    );
    notices.connection_is(Connection::Connected);
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    bench.companion.stop(running).await;
}

/// E01-REQ-07: a disconnect is heard however many notices came with it: the
/// stream is dropped, and nothing more is asked or applied. A connect among
/// as many is heard too.
#[tokio::test]
async fn a_disconnect_is_heard_while_the_notices_overflow() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let notices = bench.companion.notices();
    // More than a listener may be behind, before and after, the run not once
    // awake between them.
    let flood = || {
        for n in 0..1_000 {
            notices.say(Notice::Saved {
                thread_id: n.to_string(),
            });
        }
    };
    let calls = called(&bench);
    let revision = notices.revision();
    flood();
    notices.connection_is(Connection::Disconnected);
    flood();
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    assert_eq!(bench.fake.watching(), 0, "the stream was dropped");
    assert!(
        notices.revision() > revision,
        "each row's link is read anew"
    );
    bench.fake.send(Change::Row(Box::new(row("t2", 2))));
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(called(&bench), calls, "nothing asked since");
    let last = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(ids(&last), ["t1"]);

    flood();
    notices.connection_is(Connection::Connected);
    flood();
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    let shown = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(ids(&shown), ["t2", "t1"]);
    bench.companion.stop(running).await;
}

/// E01-REQ-07: a disconnect while the list is being read drops the question,
/// and its answer is not listed.
#[tokio::test]
async fn a_disconnect_drops_a_list_being_read() {
    for held in ["check", "snapshot"] {
        let bench = Bench::new(script(vec![row("t1", 1)]));
        let hold = bench.fake.hold(held);
        let running = bench.companion.start();
        soon(bench.fake.called(held, 1)).await;
        let calls = called(&bench);
        bench
            .companion
            .notices()
            .connection_is(Connection::Disconnected);
        settle().await;
        hold.release();
        settle().await;
        assert_eq!(called(&bench), calls, "{held}");
        assert_eq!(bench.companion.listing(|l| l.as_of_ms()), None, "{held}");
        bench.companion.stop(running).await;
    }
}

/// CO/AD-5: a credential the server no longer takes is asked about, which
/// renews one that ended, and the list is followed again; the person said
/// nothing meanwhile.
#[tokio::test]
async fn a_credential_that_ended_is_renewed_and_followed_again() {
    for failing in ["snapshot", "watch"] {
        let bench = Bench::new(script(vec![row("t1", 1)]));
        bench
            .companion
            .notices()
            .connection_is(Connection::Connected);
        bench.fake.fail_next(failing, CompanionError::NotConnected);
        let running = following(&bench).await;
        let calls = called(&bench);
        assert_eq!(calls.iter().filter(|c| **c == "check").count(), 1);
        assert_eq!(calls[calls.len() - 3..], ["check", "snapshot", "watch"]);

        // The server says it is gone: only the person can connect again.
        bench.fake.script(|script| script.grant = GrantState::None);
        bench
            .fake
            .end_watches(WatchEvent::Lost(CompanionError::NotConnected));
        soon(bench.fake.called("check", 2)).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(called(&bench).len(), calls.len() + 1, "parked");
        assert!(!bench.companion.listing(|l| l.live()));
        bench.companion.stop(running).await;
    }
}

/// E01-REQ-08: a server only the person can put right is not asked again and
/// again, and is looked at once a minute: nobody tells keeper that it was. The
/// same whether its list or its changes said so.
#[tokio::test(start_paused = true)]
async fn what_the_person_puts_right_is_found_within_a_minute() {
    let errors = [
        CompanionError::NoCli,
        CompanionError::NotYours,
        CompanionError::WrongVersion("0.9".to_owned()),
    ];
    for error in errors {
        for from_the_watch in [false, true] {
            let bench = Bench::new(script(vec![row("t1", 1)]));
            let running = if from_the_watch {
                let running = following(&bench).await;
                bench.fake.end_watches(WatchEvent::Lost(error.clone()));
                until(&bench.companion, |c| !c.listing(|l| l.live())).await;
                running
            } else {
                bench.fake.fail_next("snapshot", error.clone());
                let running = bench.companion.start();
                soon(bench.fake.called("snapshot", 1)).await;
                running
            };
            settle().await;
            let calls = called(&bench);
            let from = tokio::time::Instant::now();
            tokio::time::sleep(Duration::from_secs(55)).await;
            assert_eq!(called(&bench), calls, "{error}: not asked meanwhile");
            tokio::time::sleep(Duration::from_secs(4)).await;
            until(&bench.companion, |c| c.listing(|l| l.live())).await;
            assert!(from.elapsed() <= Duration::from_secs(61), "{error}");
            bench.companion.stop(running).await;
        }
    }
}

/// E01-REQ-08: a status that finds the companion well ends any wait for the
/// person, and the wait between two tries of a stream that was lost; one that
/// does not, ends none. A credential given back is not asked for.
#[tokio::test(start_paused = true)]
async fn a_status_that_finds_it_well_lists_at_once() {
    let refused = CompanionError::Refused(Refusal::new("the secret store is locked"));
    for (method, error) in [
        ("check", refused),
        ("snapshot", CompanionError::NotYours),
        ("snapshot", CompanionError::Revoked),
    ] {
        let bench = Bench::new(script(vec![row("t1", 1)]));
        bench.fake.fail_next(method, error.clone());
        let running = bench.companion.start();
        soon(bench.fake.called(method, 1)).await;
        // It waits now, or what is found next falls before that wait.
        at_rest().await;
        bench.fake.fail_next("probe", CompanionError::NotYours);
        let calls = called(&bench).len();
        let read = || crate::status::status(&bench.companion);
        assert!(!read().await.connected);
        settle().await;
        assert_eq!(called(&bench).len(), calls, "{error}: not asked again");
        let from = tokio::time::Instant::now();
        assert!(read().await.connected);
        until(&bench.companion, |c| c.listing(|l| l.live())).await;
        assert!(from.elapsed() < Duration::from_secs(1), "{error}");
        bench.companion.stop(running).await;
    }

    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let lists = |bench: &Bench| called(bench).iter().filter(|c| **c == "snapshot").count();
    // Found well while it is followed: nothing to do.
    assert!(crate::status::status(&bench.companion).await.connected);
    bench
        .fake
        .event(WatchEvent::Lost(CompanionError::NotRunning));
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    settle().await;
    assert_eq!(lists(&bench), 1, "the stream reconnects by itself");
    assert!(crate::status::status(&bench.companion).await.connected);
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    assert_eq!(lists(&bench), 2);

    bench
        .companion
        .notices()
        .connection_is(Connection::Disconnected);
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    let asked = lists(&bench);
    assert!(crate::status::status(&bench.companion).await.connected);
    settle().await;
    assert_eq!(lists(&bench), asked, "given back: the person says when");
    bench.companion.stop(running).await;
}

/// E01-REQ-07: the revision rises when a snooze ends, with no event; the row
/// is no longer snoozed.
#[tokio::test]
async fn a_snooze_that_ends_raises_the_revision() {
    let bench = Bench::new(script(vec![ThreadRecord {
        snoozed_until_ms: Some(2_000),
        ..row("t1", 1)
    }]));
    let running = following(&bench).await;
    let before = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(before.rows[0].state, ThreadState::Snoozed);
    assert_eq!(before.rows[0].snoozed_until_ms, Some(2_000));
    bench.clock.set(2_000);
    let input = NextInput {
        machines: None,
        revision: before.revision,
        shelf: Shelf::Active,
        limit: None,
    };
    let after = tokio::time::timeout(Duration::from_secs(3), index::next(&bench.companion, input))
        .await
        .expect("woken by the snooze's end")
        .expect("a page");
    assert!(after.revision > before.revision);
    assert_eq!(after.rows[0].state, ThreadState::Idle);
    assert_eq!(after.rows[0].snoozed_until_ms, None);
    bench.companion.stop(running).await;
}

/// E01-REQ-07: a snooze ends by the clock, not by how long the run slept (a
/// sleep stands still while the device does), and a notice that comes just
/// then does not hide it. One of a conversation that does not show it raises
/// nothing.
#[tokio::test(start_paused = true)]
async fn a_snooze_ends_by_the_clock() {
    const HOUR: u64 = 3_600_000;
    let snoozed = |id: &str, until_ms| ThreadRecord {
        snoozed_until_ms: Some(until_ms),
        ..row(id, 1)
    };
    let bench = Bench::new(script(vec![
        snoozed("t1", HOUR),
        snoozed("t2", 2 * HOUR),
        ThreadRecord {
            subagent_of: Some("t1".to_owned()),
            ..snoozed("sub", 3 * HOUR)
        },
        ThreadRecord {
            pending: Some(Pending::Question),
            ..snoozed("asks", 3 * HOUR)
        },
    ]));
    let running = following(&bench).await;
    let notices = bench.companion.notices();
    let ended = |revision| tokio::time::timeout(Duration::from_secs(31), notices.passes(revision));

    let revision = notices.revision();
    bench.clock.set(HOUR);
    let revision = ended(revision).await.expect("after a device's sleep");
    bench.clock.set(2 * HOUR);
    notices.say(Notice::HistoryChanged);
    let revision = ended(revision).await.expect("with a notice in between");
    bench.clock.set(3 * HOUR);
    notices.say(Notice::HistoryChanged);
    tokio::time::sleep(Duration::from_secs(4 * 3_600)).await;
    assert_eq!(notices.revision(), revision);
    bench.companion.stop(running).await;
}

/// A clock that turns the switch off when it is first read after a snapshot:
/// between the snapshot and the watch.
struct TurnsOff(FakeCompanionServer, FakeSwitch);

impl Clock for TurnsOff {
    fn now_ms(&self) -> u64 {
        if self.0.calls().contains(&"snapshot") {
            self.1.turn(false);
        }
        1_000
    }
}

/// INV-1: the switch going off between the snapshot and the watch asks for no
/// watch.
#[tokio::test]
async fn the_switch_off_after_the_snapshot_asks_for_no_watch() {
    let (fake, switch) = (
        FakeCompanionServer::new(script(vec![])),
        FakeSwitch::new(true),
    );
    let companion = Companion::new(Lent {
        server: Some(Arc::new(fake.clone())),
        switch: Arc::new(switch.clone()),
        redactor: Arc::new(Marking),
        clock: Arc::new(TurnsOff(fake.clone(), switch)),
        history: Arc::new(MemoryHistory::default()),
        drives: Arc::new(FixedDrives::default()),
    });
    let running = companion.start();
    soon(fake.called("snapshot", 1)).await;
    settle().await;
    assert_eq!(fake.calls(), ["check", "snapshot"]);
    companion.stop(running).await;
}

/// What is logged, one line an event.
#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<String>>>);

impl tracing::Subscriber for Logged {
    fn enabled(&self, _: &tracing::Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }
    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
    fn event(&self, event: &tracing::Event<'_>) {
        struct Line(String);
        impl tracing::field::Visit for Line {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                self.0.push_str(&format!("{field}={value:?} "));
            }
        }
        let mut line = Line(String::new());
        event.record(&mut line);
        self.0.lock().expect("lines").push(line.0);
    }
    fn enter(&self, _: &tracing::span::Id) {}
    fn exit(&self, _: &tracing::span::Id) {}
}

/// What the server wrote in a refusal is in no log line of the run: only the
/// reason is.
#[tokio::test]
async fn a_refusals_words_are_not_logged() {
    let logged = Logged::default();
    let _guard = tracing::subscriber::set_default(logged.clone());
    let refused = || CompanionError::Refused(Refusal::new("SENTINEL of the server"));
    let bench = Bench::new(script(vec![row("t1", 1)]));
    for method in ["check", "snapshot", "archived"] {
        bench.fake.fail_next(method, refused());
    }
    let running = bench.companion.start();
    soon(bench.fake.called("check", 1)).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(called(&bench), ["check"], "no credential is asked again");
    let notices = bench.companion.notices();
    notices.connection_is(Connection::Connected);
    until(&bench.companion, |c| c.listing(|l| l.live())).await;
    bench.fake.send(Change::RowGone("t1".to_owned()));
    soon(bench.fake.called("archived", 1)).await;
    bench.fake.event(WatchEvent::Lost(refused()));
    until(&bench.companion, |c| !c.listing(|l| l.live())).await;
    bench.companion.stop(running).await;
    let lines = logged.0.lock().expect("lines").clone();
    for said in ["credential", "list", "archive", "changes"] {
        assert!(lines.iter().any(|line| line.contains(said)), "{said}");
    }
    assert!(
        !lines.iter().any(|line| line.contains("SENTINEL")),
        "{lines:?}"
    );
}

/// A change, its time, the shelf it lands on and what its row shows there.
type Step = (OrganizeChange, Option<u64>, Shelf, fn(&ThreadRowVm) -> bool);

fn input(change: OrganizeChange, snoozed_until_ms: Option<u64>) -> OrganizeInput {
    OrganizeInput {
        environment_id: None,
        thread_id: "t1".to_owned(),
        change,
        snoozed_until_ms,
    }
}

/// E01-REQ-10: each change is one command, and the revision answered shows
/// the row on its new shelf.
#[tokio::test]
async fn each_change_is_one_command_and_shows() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let steps: [Step; 8] = [
        (OrganizeChange::Pin, None, Shelf::Active, |r| r.pinned),
        (OrganizeChange::Unpin, None, Shelf::Active, |r| !r.pinned),
        (OrganizeChange::Snooze, Some(50_000), Shelf::Active, |r| {
            r.state == ThreadState::Snoozed
        }),
        (OrganizeChange::Unsnooze, None, Shelf::Active, |r| {
            r.state == ThreadState::Idle
        }),
        (OrganizeChange::Settle, None, Shelf::Settled, |r| {
            r.state == ThreadState::Settled
        }),
        (OrganizeChange::Unsettle, None, Shelf::Active, |r| {
            r.state == ThreadState::Idle
        }),
        (OrganizeChange::Archive, None, Shelf::Archived, |r| {
            r.state == ThreadState::Archived
        }),
        (OrganizeChange::Unarchive, None, Shelf::Active, |r| {
            r.state == ThreadState::Idle
        }),
    ];
    for (at, (change, until, target, holds)) in steps.into_iter().enumerate() {
        let done = soon(organize::organize(&bench.companion, input(change, until)))
            .await
            .unwrap_or_else(|fault| panic!("{change:?}: {fault:?}"));
        assert_eq!(bench.fake.commands().len(), at + 1, "{change:?}");
        let shown = page(&bench.companion, target, None).await;
        assert!(shown.revision >= done.revision, "{change:?}");
        let row = shown
            .rows
            .iter()
            .find(|r| r.id == "t1")
            .unwrap_or_else(|| panic!("{change:?}: not on {target:?}"));
        assert!(holds(row), "{change:?}: {row:?}");
    }
    let sent = bench.fake.commands();
    assert_eq!(
        sent[2],
        Command::Organize {
            thread_id: "t1".to_owned(),
            change: Organize::Snooze { until_ms: 50_000 }
        }
    );

    for (change, until) in [
        (OrganizeChange::Snooze, None),
        (OrganizeChange::Snooze, Some(1_000)),
        (OrganizeChange::Pin, Some(50_000)),
    ] {
        match organize::organize(&bench.companion, input(change, until)).await {
            Err(Fault::Invalid { field, .. }) => assert_eq!(field, "snoozedUntilMs"),
            other => panic!("{change:?} {until:?}: {other:?}"),
        }
    }
    assert_eq!(bench.fake.commands().len(), 8, "nothing sent for them");
    bench.companion.stop(running).await;
}

/// E01-REQ-10: the row moves when the server confirms it and not before; an
/// archive is answered once the archive shows it; a switch turned off while
/// the server is asked ends the wait and moves nothing.
#[tokio::test]
async fn a_row_moves_once_the_server_confirms() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let ask = |change| {
        let companion = Arc::clone(&bench.companion);
        tokio::spawn(async move { organize::organize(&companion, input(change, None)).await })
    };
    let settled = || {
        let row = |l: &mut Listing| l.thread("t1").map(|row| row.settled);
        bench.companion.listing(row)
    };

    let hold = bench.fake.hold("organize");
    let asked = ask(OrganizeChange::Settle);
    soon(bench.fake.called("organize", 1)).await;
    settle().await;
    assert!(!asked.is_finished());
    assert_eq!(settled(), Some(false));
    hold.release();
    soon(asked).await.expect("joined").expect("settled");
    assert_eq!(settled(), Some(true));

    let hold = bench.fake.hold("archived");
    let asked = ask(OrganizeChange::Archive);
    soon(bench.fake.called("archived", 1)).await;
    settle().await;
    assert!(!asked.is_finished(), "the archive does not show it yet");
    hold.release();
    soon(asked).await.expect("joined").expect("archived");
    assert!(bench.companion.index().archived("t1").is_some());

    let hold = bench.fake.hold("organize");
    let asked = ask(OrganizeChange::Unarchive);
    soon(bench.fake.called("organize", 3)).await;
    bench.switch.turn(false);
    assert_eq!(
        soon(asked).await.expect("joined"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    hold.release();
    settle().await;
    assert_eq!(settled(), None);
    bench.companion.stop(running).await;
}

/// E01-REQ-10: a refusal is the server's sentence through the redactor and
/// moves nothing; a conversation the server lacks is unknown.
#[tokio::test]
async fn a_refusal_moves_nothing() {
    let bench = Bench::new(script(vec![ThreadRecord {
        active: true,
        ..row("t1", 1)
    }]));
    let running = following(&bench).await;
    let revision = bench.companion.notices().revision();
    assert_eq!(
        organize::organize(&bench.companion, input(OrganizeChange::Settle, None)).await,
        Err(Fault::Refused("[Thread t1 is running.]".to_owned()))
    );
    settle().await;
    assert_eq!(bench.companion.notices().revision(), revision);
    let shown = page(&bench.companion, Shelf::Active, None).await;
    assert_eq!(shown.rows[0].state, ThreadState::Working);

    soon(organize::organize(
        &bench.companion,
        input(OrganizeChange::Archive, None),
    ))
    .await
    .expect("archived");
    let revision = bench.companion.notices().revision();
    assert_eq!(
        organize::organize(&bench.companion, input(OrganizeChange::Archive, None)).await,
        Err(Fault::Refused(
            "[Thread t1 is already archived.]".to_owned()
        ))
    );
    settle().await;
    assert_eq!(bench.companion.notices().revision(), revision);

    let unknown = OrganizeInput {
        environment_id: None,
        thread_id: "nope".to_owned(),
        ..input(OrganizeChange::Pin, None)
    };
    assert_eq!(
        organize::organize(&bench.companion, unknown).await,
        Err(Fault::UnknownThread)
    );
    bench.companion.stop(running).await;
}

/// INV-1: the switch going off while `next` waits answers `off` at once, and
/// the server is asked nothing more.
#[tokio::test]
async fn the_switch_off_ends_a_waiting_next() {
    let bench = Bench::new(script(vec![row("t1", 1)]));
    let running = following(&bench).await;
    let before = page(&bench.companion, Shelf::Active, None).await;
    let companion = Arc::clone(&bench.companion);
    let waiting = tokio::spawn(async move {
        let input = NextInput {
            machines: None,
            revision: before.revision,
            shelf: Shelf::Active,
            limit: None,
        };
        index::next(&companion, input).await
    });
    settle().await;
    let calls = called(&bench);
    bench.switch.turn(false);
    assert_eq!(
        soon(waiting).await.expect("joined"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    // The run reads the switch by itself before it lets go.
    until(&bench.companion, |_| bench.fake.watching() == 0).await;
    settle().await;
    assert_eq!(called(&bench), calls);
    assert_eq!(bench.fake.watching(), 0, "the watch was dropped");
    bench.companion.stop(running).await;
}

/// E01-REQ-09: a page of 1,000 listed rows answers in under 20 ms.
#[tokio::test]
async fn a_thousand_rows_answer_in_time() {
    let bench = Bench::new(Script::connected());
    let rows = (0..1_000_u64)
        .map(|n| {
            let mut row = row(&format!("t{n:04}"), n);
            match n % 6 {
                0 => row.pending = Some(Pending::Approval),
                1 => row.active = true,
                2 => row.pinned_at_ms = Some(n),
                3 => {
                    row.settled = true;
                    row.settled_at_ms = Some(n);
                }
                4 => row.subagent_of = Some(format!("t{:04}", n - 4)),
                _ => {}
            }
            row
        })
        .collect();
    bench.companion.listing(|listing| {
        listing.replace(
            Snapshot {
                sequence: 1,
                projects: vec![project()],
                threads: rows,
                ..Snapshot::default()
            },
            1_000,
        );
    });
    let mut took = Vec::new();
    for _ in 0..7 {
        let from = Instant::now();
        let shown = page(&bench.companion, Shelf::Active, None).await;
        took.push(from.elapsed());
        assert_eq!(shown.rows.len(), 50);
    }
    took.sort();
    assert!(took[3] < Duration::from_millis(20), "{took:?}");
}

fn asking(id: &str, request: &str, pending: Pending) -> ThreadRecord {
    ThreadRecord {
        pending: Some(pending),
        request_id: Some(request.to_owned()),
        active: true,
        ..row(id, 1)
    }
}

async fn needs_after(companion: &Companion, seen: Option<&str>) -> CompanionNeedsVm {
    let input = NeedsInput {
        seen: seen.map(str::to_owned),
    };
    soon(index::needs(companion, input)).await.expect("needs")
}

/// A4-REQ-01: who waits for the person, by request: a second one in the same
/// conversation is another, one answered is gone, and a restart of keeper gives
/// the same request the same key. A subagent has its conversation speak for it.
#[tokio::test]
async fn each_request_is_told_apart_and_goes_once_it_is_answered() {
    let subagent = ThreadRecord {
        subagent_of: Some("t1".to_owned()),
        ..asking("t9", "r9", Pending::Approval)
    };
    let nameless = ThreadRecord {
        request_id: None,
        ..asking("t8", "", Pending::Approval)
    };
    let bench = Bench::new(script(vec![
        asking("t1", "r1", Pending::Approval),
        row("t2", 1),
        subagent,
        nameless,
    ]));
    let running = following(&bench).await;
    let first = needs_after(&bench.companion, None).await;
    assert!(first.live);
    assert_eq!(first.needs.len(), 1, "{first:?}");
    let need = &first.needs[0];
    assert_eq!(need.environment_id, ENVIRONMENT);
    assert_eq!(need.thread_id, "t1");
    assert_eq!(need.title, "[title t1]", "through the redactor");
    assert_eq!(need.needs, ThreadNeeds::Approval);
    assert!(!need.key.contains("r1") && !need.key.contains("t1"));

    // What changes nothing here is waited past.
    let companion = Arc::clone(&bench.companion);
    let seen = first.seen.clone();
    let waits = tokio::spawn(async move { needs_after(&companion, Some(&seen)).await });
    settle().await;
    bench.fake.send(Change::Row(Box::new(row("t2", 2))));
    until(&bench.companion, |c| {
        c.listing(|l| l.thread("t2").is_some_and(|row| row.updated_at_ms == 2))
    })
    .await;
    settle().await;
    assert!(!waits.is_finished());

    // The first is answered: the server's own snapshot names the second alone.
    let snapshot = ThreadSnapshot {
        waiting: vec!["r2".to_owned()],
        ..ThreadSnapshot::default()
    };
    bench.fake.script(|script| {
        script.thread_snapshots.insert("t1".to_owned(), snapshot);
    });
    bench
        .fake
        .send(Change::Row(Box::new(asking("t1", "r2", Pending::Question))));
    let second = soon(waits).await.expect("joined");
    assert_eq!(second.needs.len(), 1);
    assert_ne!(second.needs[0].key, need.key);
    assert_eq!(second.needs[0].needs, ThreadNeeds::Question);

    bench.fake.send(Change::Row(Box::new(row("t1", 3))));
    let third = needs_after(&bench.companion, Some(&second.seen)).await;
    assert_eq!(third.needs, []);
    bench.companion.stop(running).await;

    bench
        .fake
        .script(|script| script.threads = vec![asking("t1", "r1", Pending::Approval)]);
    let restarted = bench.restarted();
    let before = needs_after(&restarted, None).await;
    assert_eq!(
        (before.live, before.needs.len()),
        (false, 0),
        "not heard yet"
    );
    let running = restarted.start();
    let mut now = before;
    while !now.live || now.needs.is_empty() {
        now = needs_after(&restarted, Some(&now.seen)).await;
    }
    assert_eq!(now.needs[0].key, need.key);
    restarted.stop(running).await;
    assert_eq!(
        bench.fake.commands(),
        [],
        "A4-REQ-02: asking who waits answers no request"
    );
}

/// A lost server is said, with who waited last; a credential given back leaves
/// nobody; and the switch off ends the wait.
#[tokio::test]
async fn a_lost_server_is_no_answer_and_a_closed_door_is() {
    let bench = Bench::new(script(vec![asking("t1", "r1", Pending::Question)]));
    let running = following(&bench).await;
    let live = needs_after(&bench.companion, None).await;
    bench
        .fake
        .event(WatchEvent::Lost(CompanionError::Unreachable));
    let lost = needs_after(&bench.companion, Some(&live.seen)).await;
    assert!(!lost.live);
    assert_eq!(lost.needs, live.needs);

    bench
        .companion
        .notices()
        .connection_is(Connection::Disconnected);
    let given_back = needs_after(&bench.companion, Some(&lost.seen)).await;
    assert_eq!((given_back.live, given_back.needs.len()), (true, 0));

    let companion = Arc::clone(&bench.companion);
    let seen = Some(given_back.seen);
    let waits = tokio::spawn(async move { index::needs(&companion, NeedsInput { seen }).await });
    settle().await;
    bench.switch.turn(false);
    assert_eq!(
        soon(waits).await.expect("joined"),
        Err(Fault::Unavailable(CompanionReason::Off))
    );
    bench.companion.stop(running).await;
}

/// The threads that wait, and each request's kind.
fn asked(needs: &CompanionNeedsVm) -> Vec<ThreadNeeds> {
    needs.needs.iter().map(|need| need.needs).collect()
}

/// A4-REQ-01: a row names one request, approvals before questions. The question
/// a parallel approval hides waits still, and goes when it does; and the server
/// is asked about one conversation only when its row names another request.
#[tokio::test]
async fn an_older_request_stays_while_it_waits() {
    let bench = Bench::new(script(vec![asking("t1", "q", Pending::Question)]));
    let waits = |ids: &[&str]| {
        let snapshot = ThreadSnapshot {
            thread_id: "t1".to_owned(),
            waiting: ids.iter().map(|id| (*id).to_owned()).collect(),
            ..ThreadSnapshot::default()
        };
        bench.fake.script(|script| {
            script.thread_snapshots.insert("t1".to_owned(), snapshot);
        });
    };
    let reads = || {
        let calls = bench.fake.calls();
        calls.iter().filter(|call| **call == "watch_thread").count()
    };
    let running = following(&bench).await;
    let question = needs_after(&bench.companion, None).await;
    assert_eq!(asked(&question), [ThreadNeeds::Question]);
    assert_eq!(reads(), 0);

    waits(&["a", "q"]);
    let names = |id: &str, pending| Change::Row(Box::new(asking("t1", id, pending)));
    bench.fake.send(names("a", Pending::Approval));
    let both = needs_after(&bench.companion, Some(&question.seen)).await;
    assert_eq!(asked(&both), [ThreadNeeds::Question, ThreadNeeds::Approval]);
    assert_eq!(both.needs[0].key, question.needs[0].key);
    assert_eq!(reads(), 1);

    // The approval ends without the person: the question is what it was.
    waits(&["q"]);
    bench.fake.send(names("q", Pending::Question));
    let left = needs_after(&bench.companion, Some(&both.seen)).await;
    assert_eq!(left.needs, question.needs);

    // Answered, and another asked at once: the first is over.
    waits(&["q2"]);
    bench.fake.send(names("q2", Pending::Question));
    let next = needs_after(&bench.companion, Some(&left.seen)).await;
    assert_eq!(asked(&next), [ThreadNeeds::Question]);
    assert_ne!(next.needs[0].key, question.needs[0].key);

    // The server does not say: nothing is taken for answered until the row is.
    bench
        .fake
        .fail_next("watch_thread", CompanionError::Unreachable);
    bench.fake.send(names("a2", Pending::Approval));
    let unsaid = needs_after(&bench.companion, Some(&next.seen)).await;
    assert_eq!(unsaid.needs.len(), 2);
    bench.fake.send(Change::Row(Box::new(row("t1", 9))));
    let none = needs_after(&bench.companion, Some(&unsaid.seen)).await;
    assert_eq!(none.needs, []);
    bench.companion.stop(running).await;
}
