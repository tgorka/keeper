//! The drive-write card (120.2): drawn from the `files.*` command the call
//! records, the entries the drive's domain holds, the body the approval's
//! download grant fetches and the server's answer for the approval; Allow
//! withheld until the person can see what they allow, and never offered on a
//! call an older keeper-hq parked in the model's own arguments.

use std::cell::Cell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use keeper_files_api::agent_write::{Authority, ReleaseAnswer};
use keeper_ports::{ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

use super::*;
use crate::hq::approvals::{AgentApprovalStateVm, AgentApprovalVm, Decisions};
use crate::hq::sessions::object;

const ANA: &str = "ana";
/// The revision of the file the agent read.
const REV: &str = "7";
const ROOT: &str = "01J00000000000000000000000";
const NOTES: &str = "01J00000000000000000000001";
const PLAN: &str = "01J00000000000000000000002";
const MADE: &str = "01J00000000000000000000003";
const NEW: &str = "01J00000000000000000000004";
const NEW_BODY: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";

fn open(dir: &Path) -> Source {
    let spec = ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.join("alpha.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    };
    Source {
        database: "alpha".to_owned(),
        replica: Arc::new(SyncularReplica::open(spec).expect("opens")),
        actor: ANA.to_owned(),
        client: "dev1".to_owned(),
    }
}

fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: object(values),
        base_version: None,
    }
}

/// A session of nixie's in `alpha` that ana reads, and a parked
/// `drive_write` call with its approval; `extra` sets columns of the
/// approval (`kind`, `outcome`, …).
fn seed(source: &Source, args: Value, trust: &str, extra: Value) {
    let mut approval = json!({
        "id": "ap1", "session_id": "s1", "tool_call_id": "c1", "tier": "T3",
        "binding_digest": "d1", "summary": "Edit notes/plan.md",
        "approvers": json!([ANA]).to_string(), "state": "pending",
        "expires_at_ms": 9_999_999_999_999_i64, "created_at_ms": 1,
        "author_actor": ANA, "author_client": "dev1", "page_key": page(),
    });
    fn page() -> String {
        crate::hq::sessions::page_key("s1", &crate::hq::sessions::month(1))
    }
    if let (Some(approval), Some(extra)) = (approval.as_object_mut(), extra.as_object()) {
        approval.extend(extra.clone());
    }
    source
        .replica
        .mutate(vec![
            upsert(
                "sessions",
                json!({"id": "s1", "title": "files", "status": "open", "agent_actor": "nixie",
                       "created_by_actor": ANA, "created_by_client": "dev1", "trust": trust,
                       "preferred_client": null, "parent_session": null, "invite": "[]",
                       "archived": false, "heard_until": null, "created_at_ms": 1,
                       "last_activity_ms": 1, "author_actor": ANA, "author_client": "dev1"}),
            ),
            upsert(
                "session_members",
                json!({"id": format!("s1/{ANA}"), "session_id": "s1", "actor_id": ANA,
                       "role": "owner", "reads_trace": true, "added_by_actor": ANA,
                       "added_at_ms": 1, "read_until": null,
                       "author_actor": ANA, "author_client": "dev1"}),
            ),
            upsert(
                "tool_calls",
                json!({"id": "c1", "session_id": "s1", "turn_id": "t1", "name": "drive_write",
                       "args": args.to_string(), "status": "running", "result": null,
                       "result_blob": null, "started_at_ms": 1, "ended_at_ms": null,
                       "created_at_ms": 1, "page_key": page(), "author_actor": ANA,
                       "author_client": "dev1"}),
            ),
            upsert("approvals", approval),
        ])
        .expect("seeds");
}

/// The contract's shape: `{drive, files: {descriptor, payload}}`.
fn files(drive: &str, descriptor: &str, payload: Value) -> Value {
    json!({"drive": drive, "files": {"descriptor": descriptor, "payload": payload}})
}

/// `notes/plan.md` of `drive` replaced by a body of `size` bytes.
fn replace(drive: &str, size: usize) -> Value {
    files(
        drive,
        "files.put",
        json!({"operation": {"op": "replace", "id": PLAN, "expected_revision": REV,
                              "content_id": NEW_BODY, "size": size}}),
    )
}

/// A new folder `notes/new` and in it `x.md`, a body of `size` bytes.
fn create(drive: &str, size: usize) -> Value {
    files(
        drive,
        "files.change",
        json!({"operations": [
            {"op": "create", "id": MADE, "kind": "dir", "parent_id": NOTES, "name": "new"},
            {"op": "create", "id": NEW, "kind": "file", "parent_id": MADE, "name": "x.md",
             "content_id": NEW_BODY, "size": size},
        ]}),
    )
}

fn approval() -> AgentApprovalVm {
    AgentApprovalVm {
        id: "ap1".to_owned(),
        database: "alpha".to_owned(),
        session_id: "s1".to_owned(),
        tool_name: "drive_write".to_owned(),
        tier: "T3".to_owned(),
        summary: "Edit notes/plan.md".to_owned(),
        binding_digest: "d1".to_owned(),
        action: Some("{}".to_owned()),
        expires_at_ms: 9_999_999_999_999,
        created_at_ms: 1,
        state: AgentApprovalStateVm::Pending,
        decided_by: None,
        can_decide: true,
        refused: None,
        sentence: "Waiting for you.".to_owned(),
        actions: vec![
            AgentApprovalActionVm::AllowOnce,
            AgentApprovalActionVm::Deny,
        ],
        grant: None,
        declined_by_send: false,
        undecidable: None,
        turn_id: None,
        waiting_for: None,
        write: None,
    }
}

fn folder(id: &str, path: &str) -> DriveFile {
    DriveFile {
        entry_id: id.to_owned(),
        path: path.to_owned(),
        dir: true,
        revision: "1".to_owned(),
        size: 0,
        media_type: None,
        bytes: None,
        executable: false,
    }
}

fn text_file(id: &str, path: &str, text: &str) -> DriveFile {
    DriveFile {
        entry_id: id.to_owned(),
        path: path.to_owned(),
        dir: false,
        revision: REV.to_owned(),
        size: text.len() as u64,
        media_type: Some("text/markdown".to_owned()),
        bytes: Some(text.as_bytes().to_vec()),
        executable: false,
    }
}

/// What the drive's domain answers, and what was asked of it.
struct Reads {
    entries: Result<HashMap<String, DriveFile>, String>,
    body: Result<Vec<u8>, String>,
    authority: Result<Authority, String>,
    asked: Cell<Vec<String>>,
}

impl Reads {
    /// The drive holds `notes/` and `notes/plan.md` (`old`); the agent's new
    /// body is `new`.
    fn new(old: &str, new: &str) -> Self {
        let entries = [
            (ROOT.to_owned(), folder(ROOT, "")),
            (NOTES.to_owned(), folder(NOTES, "notes")),
            (PLAN.to_owned(), text_file(PLAN, "notes/plan.md", old)),
        ];
        Reads {
            entries: Ok(entries.into_iter().collect()),
            body: Ok(new.as_bytes().to_vec()),
            authority: Ok(Authority {
                approvers: vec![ANA.to_owned()],
                mode: None,
                graph_mode: None,
                release: None,
            }),
            asked: Cell::new(Vec::new()),
        }
    }

    fn ask(&self, what: String) {
        let mut asked = self.asked.take();
        asked.push(what);
        self.asked.set(asked);
    }
}

impl CardReads for Reads {
    fn entry(&self, domain: &str, id: &str) -> Result<Option<DriveFile>, String> {
        self.ask(format!("entry {domain} {id}"));
        self.entries
            .as_ref()
            .map(|entries| entries.get(id).cloned())
            .map_err(Clone::clone)
    }

    fn body(
        &self,
        domain: &str,
        approval: &str,
        content_id: &str,
        size: u64,
    ) -> Result<Vec<u8>, String> {
        self.ask(format!("body {domain} {approval} {content_id} {size}"));
        self.body.clone()
    }

    fn authority(&self, domain: &str, approval: &str) -> Result<Authority, String> {
        self.ask(format!("authority {domain} {approval}"));
        self.authority.clone()
    }

    fn names(&self, _domain: &str, actors: &[String]) -> Vec<String> {
        actors.iter().map(|id| format!("Name of {id}")).collect()
    }
}

fn drawn(cards: &Cards, source: &Source) -> (AgentApprovalVm, Vec<Key>) {
    let mut shown = approval();
    let stale = cards.draw(source, &mut [&mut shown]);
    (shown, stale)
}

fn offers_allow(shown: &AgentApprovalVm) -> bool {
    shown.actions.contains(&AgentApprovalActionVm::AllowOnce)
}

fn blocked(shown: &AgentApprovalVm) -> Option<String> {
    shown.write.as_ref().expect("a card").blocked.clone()
}

/// Before anything was read the card withholds Allow and asks for a look;
/// the look reads the file the command names from the drive's own domain,
/// fetches the agent's new body by its content id under the approval's
/// grant and asks the server for the approval by its qualified id; then the
/// change shows, with the payload's content id, and Allow is offered.
#[test]
fn a_write_is_shown_from_the_drive_domain_before_allow_is_offered() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    let new = "one\nTWO\nthree\n";
    seed(&source, replace("beta", new.len()), "trusted", json!({}));
    let cards = Cards::default();

    let (shown, stale) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(READING));
    assert!(!offers_allow(&shown));
    assert_eq!(stale, vec![("alpha".to_owned(), "ap1".to_owned())]);

    let reads = Reads::new("one\ntwo\nthree\n", new);
    cards.look(&reads, &source, "ap1");
    assert_eq!(
        reads.asked.take(),
        vec![
            format!("entry beta {PLAN}"),
            format!("body beta alpha/ap1 {NEW_BODY} {}", new.len()),
            "authority beta alpha/ap1".to_owned(),
        ]
    );
    let (shown, stale) = drawn(&cards, &source);
    assert!(stale.is_empty(), "a fresh look is not asked for again");
    let card = shown.write.clone().expect("a card");
    assert_eq!(card.blocked, None);
    assert_eq!(card.op, AgentDriveWriteOpVm::Replace);
    assert_eq!(card.path, "notes/plan.md");
    assert!(card.elsewhere, "beta is not the session's domain");
    assert_eq!(card.base.as_deref(), Some(REV));
    assert_eq!(card.content_ids, Some(vec![NEW_BODY.to_owned()]));
    assert_eq!(card.touched, Some(vec!["notes/plan.md".to_owned()]));
    assert_eq!(card.older, None);
    let lines: Vec<(AgentWriteLineKindVm, String)> = card
        .preview
        .hunks
        .iter()
        .flat_map(|hunk| hunk.lines.iter().map(|l| (l.kind, l.text.clone())))
        .collect();
    assert!(lines.contains(&(AgentWriteLineKindVm::Remove, "two".to_owned())));
    assert!(lines.contains(&(AgentWriteLineKindVm::Add, "TWO".to_owned())));
    assert!(offers_allow(&shown));
}

/// A create shows every path it touches — the folder it makes, then the
/// file — and the new text; a command that is not one file's change is not
/// shown and withholds Allow.
#[test]
fn a_create_names_the_folders_it_makes_and_two_files_are_not_shown() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, create("alpha", 6), "trusted", json!({}));
    let cards = Cards::default();
    cards.look(&Reads::new("", "hello\n"), &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    let card = shown.write.clone().expect("a card");
    assert_eq!(card.blocked, None);
    assert_eq!(card.op, AgentDriveWriteOpVm::Create);
    assert_eq!(card.path, "notes/new/x.md");
    assert_eq!(
        card.touched,
        Some(vec!["notes/new".to_owned(), "notes/new/x.md".to_owned()])
    );
    assert_eq!(card.preview.hunks[0].lines[0].text, "hello");
    assert!(offers_allow(&shown));

    let two = files(
        "alpha",
        "files.change",
        json!({"operations": [
            {"op": "delete", "id": PLAN, "expected_revision": REV},
            {"op": "delete", "id": NEW, "expected_revision": REV},
        ]}),
    );
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, two, "trusted", json!({}));
    let cards = Cards::default();
    cards.look(&Reads::new("", ""), &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(UNSHOWN));
    assert!(!offers_allow(&shown));
}

/// A file that could not be read, one that changed since the agent read it,
/// one gone, or a body that could not be fetched withholds Allow: the person
/// never allows what they were not shown.
#[test]
fn an_unread_or_moved_file_withholds_allow() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, replace("alpha", 4), "trusted", json!({}));

    let mut reads = Reads::new("one\n", "two\n");
    reads.entries = Err("offline".to_owned());
    let cards = Cards::default();
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(UNREAD));
    assert!(!offers_allow(&shown));

    let mut reads = Reads::new("one\n", "two\n");
    reads.body = Err("not found".to_owned());
    let cards = Cards::default();
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(UNREAD));
    assert!(!offers_allow(&shown));

    // The file moved on past the revision the agent read.
    let mut reads = Reads::new("one\n", "two\n");
    if let Ok(entries) = reads.entries.as_mut() {
        if let Some(plan) = entries.get_mut(PLAN) {
            plan.revision = "8".to_owned();
        }
    }
    let cards = Cards::default();
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(MOVED_ON));
    assert!(!offers_allow(&shown));

    // The file is not in the drive any more.
    let mut reads = Reads::new("one\n", "two\n");
    if let Ok(entries) = reads.entries.as_mut() {
        entries.remove(PLAN);
    }
    let cards = Cards::default();
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(MOVED_ON));
    assert!(!offers_allow(&shown));
}

/// A call parked in the model's own arguments, as a keeper-hq older than
/// 120.2 parked it, is shown read-only with the line saying so; nothing is
/// read for it, Allow is never offered, and keeper refuses to allow it
/// whatever asks — while it may still be denied.
#[test]
fn a_call_an_older_runtime_parked_is_shown_but_never_allowed() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    let older = json!({"op": "edit", "drive": "alpha", "path": "notes/plan.md",
                       "expected": "0123456789abcdef0123456789abcdef01234567",
                       "old_text": "two", "new_text": "TWO"});
    seed(&source, older, "trusted", json!({}));
    let cards = Cards::default();

    let (shown, stale) = drawn(&cards, &source);
    assert!(stale.is_empty(), "an older call is never looked at");
    let card = shown.write.clone().expect("a card");
    assert_eq!(card.older, Some(true));
    assert_eq!(card.blocked.as_deref(), Some(OLDER));
    assert_eq!(card.op, AgentDriveWriteOpVm::Edit);
    assert_eq!(card.path, "notes/plan.md");
    assert!(!offers_allow(&shown));
    assert!(shown.actions.contains(&AgentApprovalActionVm::Deny));

    let reads = Reads::new("one\ntwo\n", "");
    cards.look(&reads, &source, "ap1");
    assert!(reads.asked.take().is_empty(), "nothing is read for it");

    let decisions = Decisions::load(dir.path().join("decisions.json"));
    let refused = crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", true, 2)
        .expect_err("never allowed");
    assert_eq!(refused.0, OLDER);
    crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", false, 2)
        .expect("it may be denied");
}

/// A call in the contract's shape may be allowed by keeper's own check.
#[test]
fn a_call_in_the_contracts_shape_may_be_allowed() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, replace("alpha", 4), "trusted", json!({}));
    let decisions = Decisions::load(dir.path().join("decisions.json"));
    crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", true, 2)
        .expect("allowed");
}

/// `notes/plan.md` of `alpha` replaced by `size` bytes, its mode set to
/// `mode`.
fn replace_with_mode(size: usize, mode: &str) -> Value {
    files(
        "alpha",
        "files.put",
        json!({"operation": {"op": "replace", "id": PLAN, "expected_revision": REV,
                              "content_id": NEW_BODY, "size": size, "mode": mode}}),
    )
}

/// A change that makes a file executable — a replace or a create — is shown
/// with the line saying so, and Allow is withheld on the card and refused by
/// keeper's own check, while it may still be denied.
#[test]
fn a_change_that_makes_a_file_executable_is_shown_and_never_allowed() {
    let new = "one\nTWO\n";
    let made = files(
        "alpha",
        "files.change",
        json!({"operations": [
            {"op": "create", "id": NEW, "kind": "file", "parent_id": NOTES, "name": "x.sh",
             "content_id": NEW_BODY, "size": new.len(), "mode": "executable"},
        ]}),
    );
    for args in [replace_with_mode(new.len(), "executable"), made] {
        let dir = tempfile::tempdir().expect("dir");
        let source = open(dir.path());
        seed(&source, args, "trusted", json!({}));
        let cards = Cards::default();

        let (shown, _) = drawn(&cards, &source);
        assert_eq!(
            blocked(&shown).as_deref(),
            Some(EXECUTABLE),
            "before a look"
        );
        assert!(!offers_allow(&shown));

        cards.look(&Reads::new("one\ntwo\n", new), &source, "ap1");
        let (shown, _) = drawn(&cards, &source);
        let card = shown.write.clone().expect("a card");
        assert_eq!(card.executable, Some(true));
        assert_eq!(card.blocked.as_deref(), Some(EXECUTABLE));
        assert!(!card.preview.hunks.is_empty(), "the change is still shown");
        assert!(!offers_allow(&shown));
        assert!(shown.actions.contains(&AgentApprovalActionVm::Deny));

        let decisions = Decisions::load(dir.path().join("decisions.json"));
        let refused =
            crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", true, 2)
                .expect_err("never allowed");
        assert_eq!(refused.0, EXECUTABLE);
        crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", false, 2)
            .expect("it may be denied");
    }
}

/// A replace that sets `normal` on an executable file says it stops being
/// executable and may be allowed; one that names no mode, or sets `normal`
/// on a file that is not executable, says nothing of the mode.
#[test]
fn a_change_that_stops_a_file_being_executable_says_so() {
    let new = "one\nTWO\n";
    for (args, was_executable, said) in [
        (replace_with_mode(new.len(), "normal"), true, Some(false)),
        (replace("alpha", new.len()), true, None),
        (replace_with_mode(new.len(), "normal"), false, None),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let source = open(dir.path());
        seed(&source, args, "trusted", json!({}));
        let cards = Cards::default();
        let mut reads = Reads::new("one\ntwo\n", new);
        if let Ok(entries) = reads.entries.as_mut() {
            if let Some(plan) = entries.get_mut(PLAN) {
                plan.executable = was_executable;
            }
        }
        cards.look(&reads, &source, "ap1");
        let (shown, _) = drawn(&cards, &source);
        let card = shown.write.clone().expect("a card");
        assert_eq!(card.executable, said, "was executable: {was_executable}");
        assert_eq!(card.blocked, None);
        assert!(offers_allow(&shown));
        let decisions = Decisions::load(dir.path().join("decisions.json"));
        crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", true, 2)
            .expect("allowed");
    }
}

/// Arguments in neither the contract's shape nor the older one are never
/// allowed — not offered on the card and refused by keeper's own check —
/// while the request may still be denied.
#[test]
fn a_call_whose_change_does_not_read_is_never_allowed() {
    for args in [
        files("alpha", "files.restore", json!({"operation": {}})),
        files("alpha", "files.put", json!({"nothing": true})),
        json!({"drive": "alpha"}),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let source = open(dir.path());
        seed(&source, args.clone(), "trusted", json!({}));
        let cards = Cards::default();
        let (shown, _) = drawn(&cards, &source);
        assert!(!offers_allow(&shown), "{args}");

        let decisions = Decisions::load(dir.path().join("decisions.json"));
        let refused =
            crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", true, 2)
                .expect_err("never allowed");
        assert_eq!(
            refused.0, "This request's change does not read, so it cannot be approved.",
            "{args}"
        );
        crate::hq::approvals::decidable(&source, &decisions, "s1", "ap1", "d1", false, 2)
            .expect("it may be denied");
    }
}

fn release_reads(releasers: &[&str]) -> Reads {
    let mut reads = Reads::new("", "hello\n");
    reads.authority = Ok(Authority {
        approvers: vec![ANA.to_owned()],
        mode: None,
        graph_mode: None,
        release: Some(ReleaseAnswer {
            sources: vec!["alpha".to_owned()],
            audience: vec!["rita".to_owned(), "will".to_owned()],
            releasers: releasers.iter().map(|r| (*r).to_owned()).collect(),
        }),
    });
    reads
}

/// A release names what leaves and whom it reaches, from the server's answer,
/// and says it releases one file; only someone the server names may give it.
#[test]
fn a_release_card_names_what_leaves_and_who_may_give_it() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(
        &source,
        create("tango", 6),
        "untrusted",
        json!({"kind": "release", "release_sources": "[\"alpha\"]"}),
    );

    let cards = Cards::default();
    cards.look(&release_reads(&[ANA]), &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    let card = shown.write.clone().expect("card");
    let release = card.release.expect("a release");
    assert_eq!(release.sources, vec!["alpha".to_owned()]);
    assert_eq!(
        release.audience,
        vec!["Name of rita".to_owned(), "Name of will".to_owned()]
    );
    assert!(
        release.sentence.starts_with("You release one file"),
        "{}",
        release.sentence
    );
    assert!(card.untrusted, "the session read outside content");
    assert!(offers_allow(&shown));

    let cards = Cards::default();
    cards.look(&release_reads(&["pat"]), &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(NOT_YOURS));
    assert!(!offers_allow(&shown));

    let cards = Cards::default();
    let mut unanswered = release_reads(&[ANA]);
    unanswered.authority = Err("forbidden".to_owned());
    cards.look(&unanswered, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(blocked(&shown).as_deref(), Some(UNANSWERED));
    assert!(!offers_allow(&shown));
}

/// What became of the change is the server's word on the approval.
#[test]
fn the_outcome_is_the_servers_word() {
    assert_eq!(
        outcome_line(
            &json!({"outcome": "accepted", "domain": "beta", "event_id": "ev"}),
            false
        )
        .as_deref(),
        Some("The agent wrote it to beta.")
    );
    assert_eq!(
        outcome_line(&json!({"outcome": "accepted", "domain": "tango"}), true).as_deref(),
        Some("Released to tango.")
    );
    assert_eq!(
        outcome_line(
            &json!({"outcome": "refused", "domain": "beta", "reason": "base_moved"}),
            false
        )
        .as_deref(),
        Some("Not written: beta refused it (base_moved).")
    );
    assert_eq!(outcome_line(&Value::Null, false), None);
}

/// A file the card cannot show as text is named by its size and media type,
/// with the cached body to open.
#[test]
fn a_file_that_is_not_text_is_shown_by_size_and_type() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(
        &source,
        files(
            "alpha",
            "files.delete",
            json!({"operation": {"op": "delete", "id": PLAN, "expected_revision": REV}}),
        ),
        "trusted",
        json!({}),
    );
    let cards = Cards::default();
    let mut reads = Reads::new("", "");
    if let Ok(entries) = reads.entries.as_mut() {
        entries.insert(
            PLAN.to_owned(),
            DriveFile {
                entry_id: PLAN.to_owned(),
                path: "media/a.png".to_owned(),
                dir: false,
                revision: REV.to_owned(),
                size: 4,
                media_type: Some("image/png".to_owned()),
                bytes: Some(vec![0x89, 0xff, 0xfe, 0x00]),
                executable: false,
            },
        );
    }
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    let card = shown.write.expect("card");
    assert_eq!(card.op, AgentDriveWriteOpVm::Delete);
    assert_eq!(card.path, "media/a.png");
    assert_eq!(
        card.file,
        Some(AgentWriteFileVm {
            size: 4,
            media_type: Some("image/png".to_owned()),
            url: format!("keeper-hq-file://file/alpha/{PLAN}"),
        })
    );
    assert!(!card.elsewhere);
}

/// What the card cannot show in full withholds Allow: new text holding a
/// hidden character, text past the card's line cap, and a body that is not
/// text.
#[test]
fn hidden_or_oversized_text_withholds_allow() {
    for (content, said) in [
        ("plain\u{202e}txt\n".as_bytes().to_vec(), HIDDEN),
        ("line\n".repeat(CARD_LINES + 1).into_bytes(), TOO_LARGE),
        (vec![0xff, 0xfe, 0x00], NOT_TEXT),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let source = open(dir.path());
        seed(
            &source,
            create("alpha", content.len()),
            "trusted",
            json!({}),
        );
        let cards = Cards::default();
        let mut reads = Reads::new("", "");
        reads.body = Ok(content);
        cards.look(&reads, &source, "ap1");
        let (shown, _) = drawn(&cards, &source);
        assert_eq!(blocked(&shown).as_deref(), Some(said));
        assert!(!offers_allow(&shown), "{said}");
    }
}
