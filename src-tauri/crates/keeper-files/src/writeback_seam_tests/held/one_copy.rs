//! One file makes at most one conflict copy (E00-REQ-15): a `Create` whose
//! conflicting live holder has not arrived in this replica waits quietly with
//! zero conflict copies, resolves once the holder arrives (zero copies for
//! identical bytes, one copy for different bytes), refuses a second copy of
//! the same bytes from the same place (in `files_entries`, in the queue, or in
//! `files.sqlite`'s `meta` guard across a hole), and uses truthful wording on
//! `HeldWhy::Loose`.

use std::sync::{Mutex, PoisonError};

use keeper_files_api::rows::{Entry, Kind};

use super::*;
use crate::put::{ALREADY_COPIED, FOLDER_AT_NAME};
use crate::queue::{Pending, PendingBody, PendingOp, Queue, UnseenHolder};
use crate::readonly::Writes;
use crate::sync_view::{LinkFacts, SyncLink};
use crate::writeback::{
    ALREADY_COPIED_SENTENCE, NAME_SENTENCE, NAME_TAKEN_UNSEEN_SENTENCE, WAITING_SENTENCE,
};
use crate::{Dropped, PutOutcome};

struct WarnCapture(Arc<Mutex<Vec<String>>>);

struct MessageVisitor(String);

impl tracing::field::Visit for MessageVisitor {
    fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
        self.0.push_str(&format!(" {}={value:?}", field.name()));
    }

    fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
        self.0.push_str(&format!(" {}={value}", field.name()));
    }
}

impl tracing::Subscriber for WarnCapture {
    fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
        true
    }

    fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        if *event.metadata().level() == tracing::Level::WARN {
            let mut visitor = MessageVisitor(String::new());
            event.record(&mut visitor);
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(visitor.0);
        }
    }

    fn enter(&self, _span: &tracing::span::Id) {}

    fn exit(&self, _span: &tracing::span::Id) {}
}

fn live_conflict_copies(world: &World) -> Vec<Entry> {
    world
        .server
        .entries()
        .into_iter()
        .filter(|entry| {
            entry.lifecycle == Lifecycle::Live
                && !keeper_paths::conflict::originals_of(&entry.name).is_empty()
        })
        .collect()
}

fn count_puts(here: &Here) -> Arc<std::sync::atomic::AtomicUsize> {
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let noted = Arc::clone(&calls);
    here.dev._replica.at_the_door(move |operation, _| {
        if operation == "files.put" {
            noted.fetch_add(1, Ordering::SeqCst);
        }
        None
    });
    calls
}

/// 1. In a replica hole (`child_by_fold == None` while the server holds a live
/// file at the name), 5 write-back + flush cycles mint 0 conflict copies, keep
/// 1 pending `Create` with `unseen_holder`, send 0 extra `files.put` requests
/// after the first conflict, surface the dedicated unseen-holder sentence on
/// the drive card and Sync queue without duplicating `WAITING_SENTENCE`, and
/// log the warning exactly once.
#[test]
fn hole_conflict_waits_with_zero_copies_and_logs_once() {
    let mut here = Here::pinned(false);
    here.passes(1);
    here.dev._replica.entries_come_late(true);
    let holder_id = here.world.file("a.md", b"from another device");
    fs::write(here.path("a.md"), b"my local version").unwrap();

    let put_calls = count_puts(&here);
    let warns = Arc::new(Mutex::new(Vec::<String>::new()));
    let subscriber = WarnCapture(Arc::clone(&warns));

    tracing::subscriber::with_default(subscriber, || {
        // Two passes let `StabilityGate` settle the newly written file and send
        // the single initial `Create` that discovers the unseen holder.
        here.passes(2);
        assert!(live_conflict_copies(&here.world).is_empty());
        assert_eq!(put_calls.load(Ordering::SeqCst), 1);

        let queue = here.dev.files.pending().unwrap();
        assert_eq!(queue.len(), 1);
        assert!(matches!(queue[0].op, PendingOp::Create { .. }));
        assert_eq!(
            queue[0]
                .unseen_holder
                .as_ref()
                .and_then(|u| u.holder_id.as_deref()),
            Some(holder_id.as_str())
        );

        let card = here.wb.card(DRIVE).expect("card");
        assert_eq!(card.problems.len(), 1, "{:?}", card.problems);
        assert_eq!(card.problems[0].path, "a.md");
        assert_eq!(
            card.problems[0].problem,
            WriteBackProblem::WaitingForNetwork
        );
        assert_eq!(card.problems[0].sentence, NAME_TAKEN_UNSEEN_SENTENCE);
        assert_ne!(card.problems[0].sentence, WAITING_SENTENCE);

        let sync = here
            .dev
            .files
            .sync_view(
                "Alpha",
                Some(Writes::Open),
                LinkFacts {
                    link: SyncLink::Connected,
                    sentence: "Connected.".to_owned(),
                    outbox: 0,
                },
                &|drive| here.wb.card(drive),
            )
            .expect("sync_view");
        assert_eq!(sync.queue.items.len(), 1);
        assert!(!sync.queue.items[0].refused);
        assert_eq!(sync.queue.items[0].sentence, NAME_TAKEN_UNSEEN_SENTENCE);
        let sync_card = sync.drives[0]
            .card
            .write_back
            .as_ref()
            .expect("sync_view write_back");
        assert_eq!(sync_card.problems.len(), 1);
        assert_eq!(sync_card.problems[0].sentence, NAME_TAKEN_UNSEEN_SENTENCE);

        for _ in 0..5 {
            here.pass();
            let flushed = here.dev.files.flush().unwrap();
            assert_eq!(flushed.len(), 1);
            assert_eq!(flushed[0].outcome, PutOutcome::Queued);
            assert!(flushed[0].held);
        }
    });

    assert!(
        live_conflict_copies(&here.world).is_empty(),
        "must mint zero conflict copies while holder is unseen"
    );
    assert_eq!(
        put_calls.load(Ordering::SeqCst),
        1,
        "must send zero additional puts while waiting on unseen holder"
    );
    let queue = here.dev.files.pending().unwrap();
    assert_eq!(queue.len(), 1);
    assert!(queue[0].unseen_holder.is_some());
    let card = here.wb.card(DRIVE).expect("card");
    assert_eq!(card.problems.len(), 1, "{:?}", card.problems);
    assert_eq!(card.problems[0].sentence, NAME_TAKEN_UNSEEN_SENTENCE);
    let captured = warns.lock().unwrap_or_else(PoisonError::into_inner);
    assert_eq!(
        captured.len(),
        1,
        "warning must be logged exactly once: {:?}",
        *captured
    );
}

/// 2. Continuing from the unseen-holder wait, once the peer's row arrives with
/// different bytes, the next pass mints exactly one conflict copy targeting
/// `existing.id`, `place_after_conflict` moves the local file to the copy name
/// and records `seen`, the original path receives the drive's version, and
/// subsequent passes are a zero-command no-op.
#[test]
fn race_resolves_to_one_copy_when_different_bytes_arrive() {
    let mut here = Here::pinned(false);
    here.passes(1);
    here.dev._replica.entries_come_late(true);
    let holder_id = here.world.file("a.md", b"from another device");
    fs::write(here.path("a.md"), b"my local version").unwrap();
    here.passes(2);
    assert!(live_conflict_copies(&here.world).is_empty());
    let waiting = here.dev.files.pending().unwrap();
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].unseen_holder.is_some());

    here.dev._replica.entries_come_late(false);
    here.pass();

    let copies = live_conflict_copies(&here.world);
    assert_eq!(
        copies.len(),
        1,
        "expected exactly 1 conflict copy: {copies:?}"
    );
    let copy = &copies[0];
    assert_eq!(
        copy.content_id.as_deref(),
        Some(cid(b"my local version").as_str())
    );
    assert_eq!(
        here.on_the_drive(&holder_id),
        Some(cid(b"from another device"))
    );
    assert!(here.dev.files.pending().unwrap().is_empty());
    assert_eq!(
        here.read("a.md").as_deref(),
        Some(&b"from another device"[..])
    );
    assert_eq!(
        here.read(&copy.name).as_deref(),
        Some(&b"my local version"[..])
    );
    assert!(here.dev.files.local.seen(&copy.id).unwrap().is_some());
    assert!(here.dev.files.local.seen(&holder_id).unwrap().is_some());

    let commands_after = here.world.server.commands();
    here.passes(2);
    assert_eq!(
        here.world.server.commands(),
        commands_after,
        "subsequent passes must be a no-op"
    );
    assert_eq!(live_conflict_copies(&here.world).len(), 1);
}

/// 3. When the unseen holder arrives with identical bytes, the waiting put
/// settles with zero conflict copies, records `seen` and `materialized`
/// against the holder, empties the queue, and subsequent passes are a no-op.
#[test]
fn race_resolves_to_zero_copies_when_identical_bytes_arrive() {
    let mut here = Here::pinned(false);
    here.passes(1);
    here.dev._replica.entries_come_late(true);
    let bytes = b"identical bytes from both devices";
    let holder_id = here.world.file("a.md", bytes);
    fs::write(here.path("a.md"), bytes).unwrap();
    here.passes(2);
    assert!(live_conflict_copies(&here.world).is_empty());
    assert_eq!(here.dev.files.pending().unwrap().len(), 1);

    here.dev._replica.entries_come_late(false);
    let commands_before = here.world.server.commands();
    here.pass();

    assert!(live_conflict_copies(&here.world).is_empty());
    assert!(here.dev.files.pending().unwrap().is_empty());
    assert_eq!(
        here.world.server.commands(),
        commands_before,
        "settling identical bytes sends zero server commands"
    );
    assert_eq!(here.on_the_drive(&holder_id), Some(cid(bytes)));
    assert!(here.dev.files.local.seen(&holder_id).unwrap().is_some());
    assert!(here.dev.files.local.row(&holder_id).unwrap().is_some());
    assert_eq!(here.read("a.md").as_deref(), Some(&bytes[..]));

    here.passes(2);
    assert_eq!(here.world.server.commands(), commands_before);
    assert!(live_conflict_copies(&here.world).is_empty());
}

/// 4. Defense-in-depth bound: never mint a second conflict copy of the same
/// bytes from the same place — both when the first copy is live in
/// `files_entries` AND when the first copy is hidden by a replica hole and
/// known only to `files.sqlite`'s `meta` guard — plus `place_after_conflict`'s
/// parent-and-`originals_of` fallback when both `seen(of)` and `entry(of)` are
/// absent.
#[test]
fn second_copy_same_bytes_same_place_refused() {
    // Part A: live conflict copy already exists in `files_entries`.
    {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", b"base");
        here.passes(2);
        here.offline(true);
        fs::write(here.path("a.md"), b"mine").unwrap();
        here.passes(2);
        assert_eq!(here.dev.files.pending().unwrap().len(), 1);

        replace_on_server(&here.world, &id, b"theirs");
        let existing_name = "a.sync-conflict-20261228-120000-ana.1.md";
        let existing_copy = here.world.file(existing_name, b"mine");
        here.offline(false);
        here.dev._replica.pull();

        let reports = here.dev.files.flush().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].outcome,
            PutOutcome::ConflictCopy {
                of: id.clone(),
                entry_id: existing_copy.clone(),
                name: existing_name.to_owned(),
            }
        );
        let copies = live_conflict_copies(&here.world);
        assert_eq!(copies.len(), 1, "must not mint a second live copy");
        assert_eq!(copies[0].id, existing_copy);
        assert!(here.dev.files.pending().unwrap().is_empty());
        assert_eq!(here.read("a.md").as_deref(), Some(&b"theirs"[..]));
        assert_eq!(here.read(existing_name).as_deref(), Some(&b"mine"[..]));
    }

    // Part B: device-local `meta` guard blocks a second copy when the first
    // copy's row is hidden by a replica hole, surfacing a clear card problem.
    {
        let mut here = Here::pinned(false);
        let id = here.file("a.md", b"base");
        here.passes(2);
        here.dev
            .files
            .local
            .record_conflict_copy(
                DRIVE,
                &here.world.root,
                "a.md",
                &cid(b"mine"),
                "01J0000000000000000000C001",
            )
            .unwrap();
        here.offline(true);
        fs::write(here.path("a.md"), b"mine").unwrap();
        here.passes(2);
        assert_eq!(here.dev.files.pending().unwrap().len(), 1);

        replace_on_server(&here.world, &id, b"theirs");
        here.offline(false);
        let put_calls = count_puts(&here);
        here.passes(3);

        assert!(
            live_conflict_copies(&here.world).is_empty(),
            "meta guard must refuse minting a second copy across a hole"
        );
        assert_eq!(
            put_calls.load(Ordering::SeqCst),
            1,
            "must not resend while blocked by meta guard"
        );
        let queue = here.dev.files.pending().unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].refused.as_deref(), Some(ALREADY_COPIED));
        let card = here.wb.card(DRIVE).expect("card");
        assert!(
            card.problems.iter().any(|line| {
                line.path == "a.md"
                    && line.problem == WriteBackProblem::Failed
                    && line.sentence == ALREADY_COPIED_SENTENCE
            }),
            "card must surface already-copied sentence: {:?}",
            card.problems
        );
    }

    // Part C: `place_after_conflict` fallback resolves parent + `originals_of`
    // when neither `local.seen(of)` nor `entry(of)` exists in this replica.
    {
        let mut here = Here::pinned(false);
        here.passes(1);
        fs::write(here.path("b.md"), b"orphan bytes").unwrap();
        let copy_name = "b.sync-conflict-20261228-120000-ana.1.md";
        let missing_of = "01J00000000000000000000099";
        let copy_id = "01J00000000000000000000098";
        let copy = Pending {
            request_id: "01J00000000000000000000097".to_owned(),
            drive: DRIVE.to_owned(),
            op: PendingOp::Create {
                entry_id: copy_id.to_owned(),
                parent_id: here.world.root.clone(),
                name: copy_name.to_owned(),
            },
            content_id: cid(b"orphan bytes"),
            size: 12,
            mtime_ms: None,
            body: None,
            conflict_of: Some(missing_of.to_owned()),
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: Some(DOMAIN.to_owned()),
            membership: Some(0),
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        here.dev
            .files
            .place_after_conflict(missing_of, &copy)
            .unwrap();
        assert_eq!(here.read("b.md"), None);
        assert_eq!(here.read(copy_name).as_deref(), Some(&b"orphan bytes"[..]));
        let seen = here
            .dev
            .files
            .local
            .seen(copy_id)
            .unwrap()
            .expect("seen recorded for copy");
        assert_eq!(seen.path, copy_name);
    }
}

/// 5. Reproduces the `hole-cut` trial: after an unclean stop over a replica
/// with a hole, `HeldWhy::Loose` uses truthful wording (never claiming "the
/// drive has no version"), clicking `HeldChoice::Mine` and running 3 passes
/// produces zero conflict copies, and once the hole heals the file settles
/// cleanly.
#[test]
fn hole_cut_send_mine_makes_zero_copies_and_honest_sentence() {
    let mut here = Here::pinned(false);
    let hole = another_replica(&here.world);
    let holder_id = here.file("a.md", WHOLE);
    here.passes(2);

    hole.entries_come_late(true);
    hole.pull();
    here.dev._replica = hole;
    here.stop();
    here.passes(3);

    let lines = here.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(lines[0].path, "a.md");
    assert_eq!(lines[0].why, HeldWhy::Loose);
    assert_eq!(
        lines[0].sentence,
        "Not as keeper left it, and this device does not have the drive's version at this place."
    );
    assert!(!lines[0].sentence.contains("the drive has no version"));
    assert!(live_conflict_copies(&here.world).is_empty());

    assert_eq!(here.choose(Some("a.md"), HeldChoice::Mine), 1);
    here.passes(4);

    assert!(
        live_conflict_copies(&here.world).is_empty(),
        "Send mine on hole-cut Loose file must make zero conflict copies"
    );
    let queue = here.dev.files.pending().unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue[0]
            .unseen_holder
            .as_ref()
            .and_then(|u| u.holder_id.as_deref()),
        Some(holder_id.as_str())
    );
    let card = here.wb.card(DRIVE).expect("card");
    assert_eq!(card.problems.len(), 1, "{:?}", card.problems);
    assert_eq!(card.problems[0].sentence, NAME_TAKEN_UNSEEN_SENTENCE);

    // Once the hole heals, identical bytes settle with 0 copies.
    here.dev._replica.entries_come_late(false);
    here.passes(2);
    assert!(live_conflict_copies(&here.world).is_empty());
    assert!(here.dev.files.pending().unwrap().is_empty());
    assert!(here.dev.files.local.seen(&holder_id).unwrap().is_some());
}

/// 6. Additional unseen-holder edge cases:
/// - Holder arriving as a `Kind::Dir` refuses with `NameRefused` and 0 copies.
/// - Holder arriving already deleted clears `unseen_holder` and lets `Create` proceed.
/// - Queued `unseen_holder` with `PendingBody::Source` drops cleanly if the local
///   file changes while waiting.
#[test]
fn unseen_holder_handles_dir_deleted_holder_and_changed_source() {
    // (a) Unseen holder turns out to be a folder: no copy of a folder, refused cleanly.
    {
        let mut here = Here::pinned(false);
        here.passes(1);
        here.dev._replica.entries_come_late(true);
        let dir_id = here.world.server.mkdir("owner", &here.world.root, "box");
        fs::write(here.path("box"), b"a file colliding with a folder").unwrap();
        here.passes(2);
        assert!(live_conflict_copies(&here.world).is_empty());
        assert_eq!(
            here.dev.files.pending().unwrap()[0]
                .unseen_holder
                .as_ref()
                .and_then(|u| u.holder_id.as_deref()),
            Some(dir_id.as_str())
        );

        here.dev._replica.entries_come_late(false);
        let put_calls = count_puts(&here);
        here.passes(2);
        assert!(live_conflict_copies(&here.world).is_empty());
        assert_eq!(put_calls.load(Ordering::SeqCst), 0);
        let queue = here.dev.files.pending().unwrap();
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].refused.as_deref(), Some(FOLDER_AT_NAME));
        assert!(queue[0].unseen_holder.is_none());
        let card = here.wb.card(DRIVE).expect("card");
        assert!(
            card.problems.iter().any(|line| {
                line.path == "box"
                    && line.problem == WriteBackProblem::NameRefused
                    && line.sentence == NAME_SENTENCE
            }),
            "{:?}",
            card.problems
        );
        assert_eq!(here.world.server.entry(&dir_id).unwrap().kind, Kind::Dir);
    }

    // (b) Unseen holder is deleted on the server before arriving: `Create` proceeds with 0 copies.
    {
        let mut here = Here::pinned(false);
        here.passes(1);
        here.dev._replica.entries_come_late(true);
        let holder_id = here.world.file("temp.md", b"temporary peer file");
        fs::write(here.path("temp.md"), b"my surviving file").unwrap();
        here.passes(2);
        assert_eq!(here.dev.files.pending().unwrap().len(), 1);
        assert!(live_conflict_copies(&here.world).is_empty());

        delete_on_server(&here.world, &holder_id);
        here.dev._replica.entries_come_late(false);
        here.passes(2);
        assert!(live_conflict_copies(&here.world).is_empty());
        assert!(here.dev.files.pending().unwrap().is_empty());
        assert_eq!(live_with(&here.world, b"my surviving file"), 1);
    }

    // (c) Waiting `unseen_holder` with `PendingBody::Source` drops cleanly if
    // the local file changed on disk while waiting.
    {
        let mut here = Here::pinned(false);
        here.passes(1);
        let local_path = here.path("edited.md");
        fs::write(&local_path, b"first version").unwrap();
        let queued = Pending {
            request_id: ulid::Ulid::new().to_string(),
            drive: DRIVE.to_owned(),
            op: PendingOp::Create {
                entry_id: ulid::Ulid::new().to_string(),
                parent_id: here.world.root.clone(),
                name: "edited.md".to_owned(),
            },
            content_id: cid(b"first version"),
            size: 13,
            mtime_ms: None,
            body: Some(PendingBody::Source(local_path.clone())),
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: Some(DOMAIN.to_owned()),
            membership: Some(0),
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: Some(UnseenHolder {
                holder_id: Some("01J0000000000000000000H001".to_owned()),
                since_ms: T0,
            }),
        };
        Queue::new(here.dev._state.path().join("files-queue.json"))
            .save([&queued])
            .unwrap();
        fs::write(&local_path, b"second version edited locally").unwrap();

        let reports = here.dev.files.flush().unwrap();
        assert_eq!(reports.len(), 1);
        assert_eq!(
            reports[0].outcome,
            PutOutcome::Dropped(Dropped::SourceChanged)
        );
        assert!(here.dev.files.pending().unwrap().is_empty());
    }
}
