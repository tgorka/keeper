//! The drive-write card (120.2): drawn from the tool call, the file the drive's
//! domain holds and the server's answer for the approval; Allow withheld until
//! the person can see what they allow.

use std::cell::Cell;
use std::path::Path;
use std::sync::Arc;

use keeper_files_api::agent_write::{Authority, ReleaseAnswer};
use keeper_ports::{ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

use super::*;
use crate::hq::approvals::{AgentApprovalStateVm, AgentApprovalVm};
use crate::hq::sessions::object;

const ANA: &str = "ana";
const BASE: &str = "0123456789abcdef0123456789abcdef01234567";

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

/// A session of nixie's in `alpha`, and a parked `drive_write` call with its
/// approval; `extra` sets columns of the approval (`kind`, `outcome`, …).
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

fn edit(drive: &str) -> Value {
    json!({"op": "edit", "drive": drive, "path": "notes/plan.md", "expected": BASE,
           "old_text": "two", "new_text": "TWO"})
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

/// What the drive's domain answers, and what was asked of it.
struct Reads {
    file: Result<Option<DriveFile>, String>,
    authority: Result<Authority, String>,
    asked: Cell<Vec<String>>,
}

impl Reads {
    fn text(text: &str) -> Self {
        Reads {
            file: Ok(Some(DriveFile {
                entry_id: "e1".to_owned(),
                revision: "r1".to_owned(),
                size: text.len() as u64,
                media_type: Some("text/markdown".to_owned()),
                bytes: Some(text.as_bytes().to_vec()),
            })),
            authority: Ok(Authority {
                approvers: vec![ANA.to_owned()],
                mode: None,
                graph_mode: None,
                release: None,
            }),
            asked: Cell::new(Vec::new()),
        }
    }
}

impl CardReads for Reads {
    fn file(&self, domain: &str, drive: &str, path: &str) -> Result<Option<DriveFile>, String> {
        let mut asked = self.asked.take();
        asked.push(format!("file {domain} {drive} {path}"));
        self.asked.set(asked);
        self.file.clone()
    }

    fn authority(&self, domain: &str, approval: &str) -> Result<Authority, String> {
        let mut asked = self.asked.take();
        asked.push(format!("authority {domain} {approval}"));
        self.asked.set(asked);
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

/// Before anything was read the card withholds Allow and asks for a look;
/// the look reads the file from the drive's own domain and asks the server
/// for the approval by its qualified id; then the change shows and Allow is
/// offered.
#[test]
fn a_write_is_shown_from_the_drive_domain_before_allow_is_offered() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, edit("beta"), "trusted", json!({}));
    let cards = Cards::default();

    let (shown, stale) = drawn(&cards, &source);
    let card = shown.write.clone().expect("a card");
    assert_eq!(card.blocked.as_deref(), Some(READING));
    assert!(!offers_allow(&shown));
    assert_eq!(stale, vec![("alpha".to_owned(), "ap1".to_owned())]);

    let reads = Reads::text("one\ntwo\nthree\n");
    cards.look(&reads, &source, "ap1");
    assert_eq!(
        reads.asked.take(),
        vec![
            "file beta beta notes/plan.md".to_owned(),
            "authority beta alpha/ap1".to_owned()
        ]
    );
    let (shown, stale) = drawn(&cards, &source);
    assert!(stale.is_empty(), "a fresh look is not asked for again");
    let card = shown.write.clone().expect("a card");
    assert_eq!(card.blocked, None);
    assert!(card.elsewhere, "beta is not the session's domain");
    assert_eq!(card.base.as_deref(), Some(BASE));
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

/// A file that could not be read, or a change that no longer applies to it,
/// withholds Allow: the person never allows what they were not shown.
#[test]
fn an_unread_or_moved_file_withholds_allow() {
    let dir = tempfile::tempdir().expect("dir");
    let source = open(dir.path());
    seed(&source, edit("alpha"), "trusted", json!({}));
    let cards = Cards::default();

    let mut reads = Reads::text("");
    reads.file = Err("offline".to_owned());
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(
        shown.write.as_ref().expect("card").blocked.as_deref(),
        Some(UNREAD)
    );
    assert!(!offers_allow(&shown));

    // The passage the agent edits is not in the file any more.
    let cards = Cards::default();
    cards.look(&Reads::text("one\nthree\n"), &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert!(shown.write.as_ref().expect("card").blocked.is_some());
    assert!(!offers_allow(&shown));
}

fn release_reads(releasers: &[&str]) -> Reads {
    let mut reads = Reads::text("one\ntwo\n");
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
        edit("tango"),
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
    assert_eq!(
        shown.write.as_ref().expect("card").blocked.as_deref(),
        Some(NOT_YOURS)
    );
    assert!(!offers_allow(&shown));

    let cards = Cards::default();
    let mut unanswered = release_reads(&[ANA]);
    unanswered.authority = Err("forbidden".to_owned());
    cards.look(&unanswered, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    assert_eq!(
        shown.write.as_ref().expect("card").blocked.as_deref(),
        Some(UNANSWERED)
    );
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
        json!({"op": "delete", "drive": "alpha", "path": "media/a.png", "expected": BASE}),
        "trusted",
        json!({}),
    );
    let cards = Cards::default();
    let mut reads = Reads::text("");
    reads.file = Ok(Some(DriveFile {
        entry_id: "e9".to_owned(),
        revision: "r9".to_owned(),
        size: 4,
        media_type: Some("image/png".to_owned()),
        bytes: Some(vec![0x89, 0xff, 0xfe, 0x00]),
    }));
    cards.look(&reads, &source, "ap1");
    let (shown, _) = drawn(&cards, &source);
    let card = shown.write.expect("card");
    assert_eq!(
        card.file,
        Some(AgentWriteFileVm {
            size: 4,
            media_type: Some("image/png".to_owned()),
            url: "keeper-hq-file://file/alpha/e9".to_owned(),
        })
    );
    assert!(!card.elsewhere);
}

/// What the card cannot show in full withholds Allow: a create whose text
/// holds a hidden character, and one past the card's line cap.
#[test]
fn hidden_or_oversized_text_withholds_allow() {
    for (content, said) in [
        ("plain\u{202e}txt\n".to_owned(), HIDDEN),
        ("line\n".repeat(CARD_LINES + 1), TOO_LARGE),
    ] {
        let dir = tempfile::tempdir().expect("dir");
        let source = open(dir.path());
        seed(
            &source,
            json!({"op": "create", "drive": "alpha", "path": "notes/new.md", "content": content}),
            "trusted",
            json!({}),
        );
        let cards = Cards::default();
        cards.look(&Reads::text(""), &source, "ap1");
        let (shown, _) = drawn(&cards, &source);
        assert_eq!(
            shown.write.as_ref().expect("card").blocked.as_deref(),
            Some(said)
        );
        assert!(!offers_allow(&shown), "{said}");
    }
}
