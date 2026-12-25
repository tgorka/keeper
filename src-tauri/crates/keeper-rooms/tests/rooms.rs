//! Multi-replica, offline/reconnect, scope-revocation, refusal, pagination,
//! domain-isolation, and real-SQLite integration tests for `keeper-rooms`
//! (epic-rooms story 6.3, CV/AD-10).
//!
//! Neutral names only: domains `alpha` and `beta`; people `ana`, `ben`, `clara`;
//! agents `helper`, `planner`.

use std::sync::Arc;
use std::time::Duration;

use keeper_ports::{LinkState, Rejection, Replica, ReplicaSpec, RowOp, Source, Unit};
use keeper_replica::journal::journal_refused;
use keeper_replica::SyncularReplica;
use keeper_rooms::module::{RoomsBinding, RoomsModule};
use keeper_rooms::{Rooms, RoomsError};
use keeper_rooms_api::refusal::refusal_sentence;
use keeper_rooms_api::{
    ActorKind, DomainTarget, RoomCreateInput, RoomDelivery, RoomRole, RoomSendInput,
    AGENT_SILENCE_NOTICE, NOT_E2EE_NOTICE,
};
use keeper_runtime::{AppInfo, Runtime};
use keeper_runtime_api::ErrorCode;
use keeper_testkit::rooms::RoomsServer;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

const SERVER_URL: &str = "https://hq.example";
// 2026-10-20T00:00:00Z
const T0: i64 = 1_792_454_400_000;

fn target(domain: &str) -> DomainTarget {
    DomainTarget {
        server: SERVER_URL.to_owned(),
        domain: domain.to_owned(),
    }
}

fn json_obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        other => panic!("expected object, got {other}"),
    }
}

fn app_info() -> AppInfo {
    AppInfo {
        version: "0.0.0-test".to_owned(),
        build: "test".to_owned(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn seed_alpha() -> RoomsServer {
    let server = RoomsServer::new("alpha", T0);
    server.add_person("ana", "Ana", true);
    server.add_person("ben", "Ben", true);
    server.add_person("clara", "Clara", true);
    server.add_agent("helper", "Helper");
    server.add_agent("planner", "Planner");
    server.add_file("01J0000000000000000000F001", "alpha/notes", "plan.md");
    server
}

#[test]
fn two_replicas_create_invite_chat_rename_archive_presence_and_read_marks() {
    let server = seed_alpha();
    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (ben_src, ben_rep) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    // Ana creates a room attached to a file, inviting Ben and Helper, with an opening message.
    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Alpha planning".to_owned(),
                entry_id: Some("01J0000000000000000000F001".to_owned()),
                invite: vec!["ben".to_owned(), "helper".to_owned()],
                opening_message: Some("Welcome to Alpha planning.".to_owned()),
                opening_mentions: vec!["helper".to_owned()],
            },
            T0,
        )
        .expect("create room");
    assert_eq!(created.room_id, "dev-ana.1");
    assert_eq!(created.to_actors, vec!["helper".to_owned()]);
    assert_eq!(created.delivery, RoomDelivery::Confirmed);

    // Ben discovers the room, aligns windows, and reads it.
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben sync windows");
    server.sync_all_online();

    let ben_list = ben.list(None, true, T0).expect("ben list");
    assert_eq!(ben_list.rooms.len(), 1);
    assert_eq!(ben_list.rooms[0].id, "dev-ana.1");
    assert_eq!(ben_list.rooms[0].title, "Alpha planning");
    assert_eq!(ben_list.rooms[0].my_role, RoomRole::Person);
    assert_eq!(ben_list.rooms[0].member_count, 3);
    assert_eq!(ben_list.rooms[0].agent_count, 1);

    let ben_view = ben.read("dev-ana.1", None, T0).expect("ben read");
    assert_eq!(ben_view.encryption_notice, NOT_E2EE_NOTICE);
    assert!(ben_view.readers_summary.contains("Ana"));
    assert!(ben_view.readers_summary.contains("Ben"));
    assert!(ben_view.readers_summary.contains("Helper"));
    assert_eq!(
        ben_view.agent_silence_notice.as_deref(),
        Some(AGENT_SILENCE_NOTICE)
    );
    let file_link = ben_view.file_link.as_ref().expect("file link");
    assert_eq!(file_link.entry_id, "01J0000000000000000000F001");
    assert_eq!(file_link.name.as_deref(), Some("plan.md"));
    assert_eq!(
        file_link.link.as_deref(),
        Some("keeper://d/alpha/path/notes/plan.md")
    );
    assert_eq!(ben_view.messages.len(), 1);
    assert_eq!(ben_view.messages[0].author_name, "Ana");
    assert_eq!(ben_view.messages[0].to_names, vec!["Helper".to_owned()]);
    // With 2 people and 1 agent, Ben's default addressee is Ana (never silently waking the agent).
    assert_eq!(ben_view.default_to_actors, vec!["ana".to_owned()]);

    // Presence: both Ana and Ben enter the room.
    ana.set_presence("dev-ana.1", true).expect("ana presence");
    ben.set_presence("dev-ana.1", true).expect("ben presence");
    let ana_view = ana.read("dev-ana.1", None, T0).expect("ana read");
    assert!(ana_view.presence_live);
    assert!(
        ana_view
            .members
            .iter()
            .find(|m| m.actor_id == "ben")
            .expect("ben member")
            .present
    );

    // Ben replies to Ana, then marks read.
    let t1 = T0 + 5_000;
    server.set_now(t1);
    let sent = ben
        .send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: "dev-ana.1".to_owned(),
                body: "Sounds good, Ana!".to_owned(),
                mentions: vec![],
                reply_to_id: Some(ben_view.messages[0].id.clone()),
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            t1,
        )
        .expect("ben send");
    assert_eq!(sent.to_actors, vec!["ana".to_owned()]);
    ben.mark_read("dev-ana.1", t1).expect("mark read");
    server.sync_all_online();

    let ben_list_after = ben.list(None, true, t1).expect("ben list after read");
    assert!(!ben_list_after.rooms[0].unread);
    assert_eq!(ben_list_after.rooms[0].read_until, Some(t1));

    // Ana renames and archives; Ben sees the rename and cannot post while archived.
    ana.rename("dev-ana.1", "Alpha launch", None)
        .expect("rename");
    ana.archive("dev-ana.1", true, None, t1 + 1_000)
        .expect("archive");
    server.sync_all_online();

    let ben_archived = ben
        .read("dev-ana.1", None, t1 + 1_000)
        .expect("read archived");
    assert_eq!(ben_archived.title, "Alpha launch");
    assert!(ben_archived.archived);
    assert!(!ben_archived.can_post);

    let err = ben
        .send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: "dev-ana.1".to_owned(),
                body: "Trying while archived".to_owned(),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            t1 + 2_000,
        )
        .expect_err("archived room refuses send");
    assert!(matches!(err, RoomsError::Refused { ref code, .. } if code == "rooms.archived"));

    // Ana unarchives and Ben posts again.
    ana.archive("dev-ana.1", false, None, t1 + 3_000)
        .expect("unarchive");
    server.sync_all_online();
    ben.sync_windows(t1 + 3_000).expect("windows");
    ben.send(
        &RoomSendInput {
            target: target("alpha"),
            room_id: "dev-ana.1".to_owned(),
            body: "Back in business.".to_owned(),
            mentions: vec![],
            reply_to_id: None,
            speech_to_agent: false,
            metadata: None,
            supersede_commit_id: None,
            expected_to_actors: None,
        },
        t1 + 4_000,
    )
    .expect("send after unarchive");
    server.sync_all_online();
    let final_ana = ana.read("dev-ana.1", None, t1 + 5_000).expect("ana final");
    assert_eq!(final_ana.messages.len(), 3);
    assert_eq!(final_ana.messages[2].body, "Back in business.");

    let _ = (ana_rep, ben_rep);
}

#[test]
fn offline_create_with_opening_message_shows_waiting_and_syncs_on_reconnect() {
    let server = seed_alpha();
    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (ben_src, _ben_rep) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    // Ana goes offline after receiving pre-granted room ids.
    ana_rep.set_online(false);
    assert_eq!(ana_rep.state().link, LinkState::Offline);

    let r1 = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Offline notes".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned(), "helper".to_owned()],
                opening_message: Some("Written on the train.".to_owned()),
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("offline create 1");
    assert_eq!(r1.room_id, "dev-ana.1");
    assert_eq!(r1.delivery, RoomDelivery::Waiting);

    // Second offline room uses next pre-granted id cleanly.
    let r2 = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Second offline room".to_owned(),
                entry_id: None,
                invite: vec!["helper".to_owned()],
                opening_message: Some("Asking Helper offline.".to_owned()),
                opening_mentions: vec![],
            },
            T0 + 1_000,
        )
        .expect("offline create 2");
    assert_eq!(r2.room_id, "dev-ana.2");
    assert_eq!(r2.to_actors, vec!["helper".to_owned()]);
    assert_eq!(r2.delivery, RoomDelivery::Waiting);

    // While offline, waiting status is surfaced on both list and room view.
    let list_offline = ana.list(None, true, T0 + 1_000).expect("list offline");
    assert_eq!(list_offline.rooms.len(), 2);
    assert!(list_offline.rooms.iter().all(|r| r.waiting));

    let view_offline = ana
        .read("dev-ana.1", None, T0 + 1_000)
        .expect("read offline");
    assert!(view_offline.pending_room_write);
    assert_eq!(view_offline.messages.len(), 1);
    assert_eq!(view_offline.messages[0].delivery, RoomDelivery::Waiting);
    assert_eq!(view_offline.messages[0].body, "Written on the train.");

    // Reconnect: commits flush, waiting clears, Ben receives dev-ana.1.
    ana_rep.set_online(true);
    server.sync_all_online();
    ben.sync_windows(T0 + 2_000).expect("ben windows");
    server.sync_all_online();

    let view_online = ana
        .read("dev-ana.1", None, T0 + 2_000)
        .expect("read online");
    assert!(!view_online.pending_room_write);
    assert_eq!(view_online.messages[0].delivery, RoomDelivery::Confirmed);

    let ben_view = ben
        .read("dev-ana.1", None, T0 + 2_000)
        .expect("ben sees room");
    assert_eq!(ben_view.messages.len(), 1);
    assert_eq!(ben_view.messages[0].body, "Written on the train.");
}

#[tokio::test]
async fn removal_while_connected_evicts_room_and_blocks_new_messages() {
    let server = seed_alpha();
    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (ben_src, _ben_rep) = server.device("ben", "dev-ben");

    let ana = Arc::new(Rooms::new(ana_src));
    let ben = Arc::new(Rooms::new(ben_src));
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Team room".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned(), "helper".to_owned()],
                opening_message: Some("Hello Ben.".to_owned()),
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben windows");
    server.sync_all_online();
    assert!(ben.is_member(&created.room_id).expect("member"));

    // Ben starts following the room over the runtime module stream.
    let (_runtime, local) = Runtime::build(
        app_info(),
        vec![Arc::new(RoomsModule::new(vec![RoomsBinding {
            server: SERVER_URL.to_owned(),
            rooms: Arc::clone(&ben),
        }]))],
    )
    .expect("runtime");
    let mut stream = local.watch(
        "rooms.follow",
        json!({ "target": target("alpha"), "room_id": created.room_id }),
    );

    use futures_core::Stream;
    let first = std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx))
        .await
        .expect("first event")
        .expect("ok");
    assert_eq!(first["removed"], false);

    // Simulate a dropped reply on first remove_member call -> idempotent retry succeeds!
    ana_rep.drop_next_command_reply();
    let err = ana
        .remove_member(&created.room_id, "ben", T0 + 1_000)
        .expect_err("first reply dropped");
    assert!(matches!(err, RoomsError::Offline));
    // Retry with same request id replays cached success!
    let retry = ana
        .remove_member(&created.room_id, "ben", T0 + 1_000)
        .expect("idempotent retry succeeds");
    assert_eq!(retry.delivery, RoomDelivery::Confirmed);

    // Owner can also remove an agent member.
    ana.remove_member(&created.room_id, "helper", T0 + 1_500)
        .expect("remove agent");

    // Ben's live follow stream receives `removed: true` while connected!
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        std::future::poll_fn(|cx| std::pin::Pin::new(&mut stream).poll_next(cx)),
    )
    .await
    .expect("stream notifies promptly")
    .expect("removed event")
    .expect("ok");
    assert_eq!(next["kind"], "removed");
    assert_eq!(next["removed"], true);

    // Ana sends a secret follow-up message after removing Ben.
    ana.send(
        &RoomSendInput {
            target: target("alpha"),
            room_id: created.room_id.clone(),
            body: "After Ben left — must never reach Ben.".to_owned(),
            mentions: vec![],
            reply_to_id: None,
            speech_to_agent: false,
            metadata: None,
            supersede_commit_id: None,
            expected_to_actors: None,
        },
        T0 + 2_000,
    )
    .expect("ana sends after removal");
    server.sync_all_online();

    // Ben sees the room gone from list, read, and roomPage, and holds nothing new.
    let ben_list = ben.list(None, true, T0 + 2_000).expect("ben list");
    assert!(ben_list.rooms.is_empty());
    assert!(matches!(
        ben.read(&created.room_id, None, T0 + 2_000),
        Err(RoomsError::NotFound)
    ));
    assert!(matches!(
        ben.page(&created.room_id, None, None, None, None, T0 + 2_000),
        Err(RoomsError::NotFound)
    ));
}

#[test]
fn non_owner_leaves_room_and_owner_cannot_leave() {
    let server = seed_alpha();
    let (ana_src, _) = server.device("ana", "dev-ana");
    let (ben_src, _) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Leave test".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben windows");
    server.sync_all_online();

    // Owner cannot leave.
    let err = ana
        .leave(&created.room_id, T0 + 1_000)
        .expect_err("owner cannot leave");
    assert!(
        matches!(err, RoomsError::Refused { ref code, .. } if code == "rooms.owner_cannot_leave")
    );

    // Ben leaves cleanly.
    ben.leave(&created.room_id, T0 + 1_000).expect("ben leaves");
    server.sync_all_online();

    assert!(ben
        .list(None, true, T0 + 1_000)
        .expect("ben list")
        .rooms
        .is_empty());
    let ana_view = ana
        .read(&created.room_id, None, T0 + 1_000)
        .expect("ana read");
    assert_eq!(ana_view.members.len(), 1);
    assert_eq!(ana_view.members[0].actor_id, "ana");
}

#[test]
fn older_pages_through_room_page_across_months() {
    // August 10, 2026 -> October 20, 2026.
    let aug = 1_786_320_000_000_i64; // 2026-08-10T00:00:00Z
    let sep = 1_789_000_000_000_i64; // 2026-09-10T00:26:40Z
    let oct = T0; // 2026-10-20T00:00:00Z

    let server = RoomsServer::new("alpha", aug);
    server.add_person("ana", "Ana", true);
    server.add_person("ben", "Ben", true);

    let (ana_src, _) = server.device("ana", "dev-ana");
    let ana = Rooms::new(ana_src);
    ana.subscribe(aug).expect("subscribe");
    server.sync_all_online();

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Multi-month history".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            aug,
        )
        .expect("create");
    let room_id = created.room_id;

    // Seed older messages in August and September, and one in October.
    for (id, pk, ms, body) in [
        (
            "01J00000000000000000000001",
            format!("{room_id}/2026-08"),
            aug + 1_000,
            "August 1",
        ),
        (
            "01J00000000000000000000002",
            format!("{room_id}/2026-08"),
            aug + 2_000,
            "August 2",
        ),
        (
            "01J00000000000000000000003",
            format!("{room_id}/2026-09"),
            sep + 1_000,
            "September 1",
        ),
        (
            "01J00000000000000000000004",
            format!("{room_id}/2026-10"),
            oct - 1_000,
            "October 1",
        ),
    ] {
        server.seed_message(json_obj(json!({
            "id": id,
            "room_id": room_id,
            "page_key": pk,
            "author_kind": "person",
            "to_actors": "[\"ben\"]",
            "reply_to_id": null,
            "body": body,
            "metadata": null,
            "created_at_ms": ms,
            "author_actor": "ana",
            "author_client": "dev-ana",
        })));
    }
    server.set_now(oct);
    server.sync_all_online();

    // First page of 2 from October walks back into September.
    let page1 = ana
        .page(&room_id, None, None, None, Some(2), oct)
        .expect("page 1");
    let bodies1: Vec<&str> = page1.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies1, vec!["September 1", "October 1"]);
    assert!(page1.has_more);

    // Second page walks back into August.
    let page2 = ana
        .page(
            &room_id,
            page1.next_page_key.as_deref(),
            page1.next_before_ms,
            page1.next_before_id.as_deref(),
            Some(2),
            oct,
        )
        .expect("page 2");
    let bodies2: Vec<&str> = page2.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies2, vec!["August 1", "August 2"]);
}

#[test]
fn server_refusal_keeps_draft_text_in_human_words_and_retry_supersedes_it() {
    let server = seed_alpha();
    let (ana_src, _) = server.device("ana", "dev-ana");
    let (ben_src, ben_rep) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Refusal flow".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned(), "clara".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben windows");
    server.sync_all_online();

    // Ben goes offline and writes a message addressing Clara.
    ben_rep.set_online(false);
    let queued = ben
        .send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "Important draft for Clara.".to_owned(),
                mentions: vec!["clara".to_owned()],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            T0 + 1_000,
        )
        .expect("queued offline");
    assert_eq!(queued.delivery, RoomDelivery::Waiting);

    // Meanwhile Ana removes Clara from the room.
    ana.remove_member(&created.room_id, "clara", T0 + 1_500)
        .expect("remove clara");

    // Ben reconnects: the server refuses Ben's commit with `rooms.addressee_not_member`.
    ben_rep.set_online(true);
    let ben_view = ben
        .read(&created.room_id, None, T0 + 2_000)
        .expect("ben read");
    let refused_msg = ben_view
        .messages
        .iter()
        .find(|m| m.delivery == RoomDelivery::Refused)
        .expect("refused message surfaced with kept text");
    assert_eq!(refused_msg.body, "Important draft for Clara.");
    assert_eq!(
        refused_msg.refusal_code.as_deref(),
        Some("rooms.addressee_not_member")
    );
    assert_eq!(
        refused_msg.refusal_sentence.as_deref(),
        Some(refusal_sentence("rooms.addressee_not_member", None).as_str())
    );
    let refused_commit = refused_msg.commit_id.clone().expect("commit id");

    // Ben retries addressing Ana instead, superseding the refused commit.
    ben.send(
        &RoomSendInput {
            target: target("alpha"),
            room_id: created.room_id.clone(),
            body: "Important draft for Ana instead.".to_owned(),
            mentions: vec!["ana".to_owned()],
            reply_to_id: None,
            speech_to_agent: false,
            metadata: None,
            supersede_commit_id: Some(refused_commit),
            expected_to_actors: None,
        },
        T0 + 3_000,
    )
    .expect("retry succeeds");
    server.sync_all_online();

    let after_retry = ben
        .read(&created.room_id, None, T0 + 3_000)
        .expect("after retry");
    assert!(
        after_retry
            .messages
            .iter()
            .all(|m| m.delivery != RoomDelivery::Refused),
        "superseded refusal cleared"
    );
    assert!(after_retry
        .messages
        .iter()
        .any(|m| m.body == "Important draft for Ana instead."
            && m.delivery == RoomDelivery::Confirmed));
}

#[test]
fn all_refusal_codes_a_client_can_meet() {
    let server = seed_alpha();
    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (ben_src, _ben_rep) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    // Client-side validation refusals: invalid title, invalid entry, unknown actor, invalid invite.
    assert!(matches!(
        ana.create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "   ".to_owned(),
                entry_id: None,
                invite: vec![],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.invalid_title"
    ));
    assert!(matches!(
        ana.create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Bad file".to_owned(),
                entry_id: Some("not-a-ulid".to_owned()),
                invite: vec![],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.invalid_entry"
    ));
    assert!(matches!(
        ana.create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Foreign actor".to_owned(),
                entry_id: None,
                invite: vec!["stranger".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.unknown_actor"
    ));
    assert!(matches!(
        ana.create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Self invite".to_owned(),
                entry_id: None,
                invite: vec!["ana".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.invalid_invite"
    ));

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Checks".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben windows");
    server.sync_all_online();

    // Non-owner rename/archive/invite/remove_member refusals.
    assert!(matches!(
        ben.rename(&created.room_id, "Hijack", None),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.owner_only"
    ));
    assert!(matches!(
        ben.archive(&created.room_id, true, None, T0),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.owner_only"
    ));
    assert!(matches!(
        ben.invite(&created.room_id, &["clara".to_owned()], None),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.owner_only"
    ));
    assert!(matches!(
        ben.remove_member(&created.room_id, "ana", T0),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.remove_member.not_owner"
    ));

    // Owner remove_member self / not_member refusals.
    assert!(matches!(
        ana.remove_member(&created.room_id, "ana", T0),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.remove_member.self"
    ));
    assert!(matches!(
        ana.remove_member(&created.room_id, "clara", T0),
        Err(RoomsError::Refused { ref code, .. }) if code == "rooms.remove_member.not_member"
    ));

    // Message empty / too large / bad reply target / bad metadata refusals.
    assert!(matches!(
        ana.send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "   ".to_owned(),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.message_empty"
    ));
    assert!(matches!(
        ana.send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "a".repeat(keeper_rooms_api::LIMITS.message_max_bytes + 1),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.message_too_large"
    ));
    assert!(matches!(
        ana.send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "hello".to_owned(),
                mentions: vec![],
                reply_to_id: Some("not-a-ulid".to_owned()),
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.invalid_reply_target"
    ));
    assert!(matches!(
        ana.send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "hello".to_owned(),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: Some(json!([1, 2, 3])),
                supersede_commit_id: None,
                expected_to_actors: None,
            },
            T0,
        ),
        Err(RoomsError::Invalid { ref code, .. }) if code == "rooms.metadata_invalid"
    ));

    // Server-side `rooms.member_changed`: Ben is removed and re-invited at a higher added_at_ms
    // while another client holds the stale expectedAddedAtMs.
    let stale_ben_added = ana
        .read(&created.room_id, None, T0)
        .expect("read")
        .members
        .into_iter()
        .find(|m| m.actor_id == "ben")
        .expect("ben")
        .added_at_ms;
    ana.remove_member(&created.room_id, "ben", T0 + 1_000)
        .expect("remove ben");
    server.set_now(T0 + 2_000);
    ana.invite(&created.room_id, &["ben".to_owned()], None)
        .expect("re-invite ben");
    server.sync_all_online();
    let stale_cmd = ana_rep.remote_command(
        "rooms.remove_member",
        "req-stale",
        json!({
            "roomId": created.room_id,
            "actorId": "ben",
            "expectedAddedAtMs": stale_ben_added,
        }),
    );
    assert!(matches!(
        stale_cmd,
        Err(keeper_ports::ReplicaError::Remote { ref message, .. }) if message == "rooms.member_changed"
    ));

    // Server-side `sync.commit_expired` surfaces human sentence + keeps draft text.
    server.refuse_matching(
        "room_messages",
        "expired-draft",
        Rejection::new("sync.commit_expired", "sync.commit_expired"),
    );
    ana.send(
        &RoomSendInput {
            target: target("alpha"),
            room_id: created.room_id.clone(),
            body: "expired-draft body".to_owned(),
            mentions: vec![],
            reply_to_id: None,
            speech_to_agent: false,
            metadata: None,
            supersede_commit_id: None,
            expected_to_actors: None,
        },
        T0 + 2_500,
    )
    .expect("commit written");
    let view = ana.read(&created.room_id, None, T0 + 2_500).expect("read");
    let expired = view
        .messages
        .iter()
        .find(|m| m.body == "expired-draft body")
        .expect("kept expired draft");
    assert_eq!(expired.delivery, RoomDelivery::Refused);
    assert_eq!(
        expired.refusal_sentence.as_deref(),
        Some(refusal_sentence("sync.commit_expired", None).as_str())
    );
    server.clear_refusals();
}

#[tokio::test]
async fn domain_isolation_alpha_and_beta_never_mix_and_names_come_from_directory() {
    let now = Rooms::now_ms();
    let alpha_srv = RoomsServer::new("alpha", now);
    alpha_srv.add_person("ana", "Ana", true);
    alpha_srv.add_person("ben", "Ben", true);
    alpha_srv.add_agent("helper", "Helper");
    let beta_srv = RoomsServer::new("beta", now);
    beta_srv.add_person("ana", "Ana (Beta)", true);
    beta_srv.add_person("diana", "Diana", true);

    let (alpha_src, _) = alpha_srv.device("ana", "dev-ana");
    let (beta_src, _) = beta_srv.device("ana", "dev-ana");
    let alpha = Arc::new(Rooms::new(alpha_src));
    let beta = Arc::new(Rooms::new(beta_src));
    alpha.subscribe(now).expect("alpha sub");
    beta.subscribe(now).expect("beta sub");
    alpha_srv.sync_all_online();
    beta_srv.sync_all_online();

    let (_runtime, local) = Runtime::build(
        app_info(),
        vec![Arc::new(RoomsModule::new(vec![
            RoomsBinding {
                server: SERVER_URL.to_owned(),
                rooms: Arc::clone(&alpha),
            },
            RoomsBinding {
                server: SERVER_URL.to_owned(),
                rooms: Arc::clone(&beta),
            },
        ]))],
    )
    .expect("runtime");

    // Create a room in alpha.
    let created = local
        .call(
            "rooms.create",
            json!({
                "target": target("alpha"),
                "title": "Alpha only",
                "invite": ["ben", "helper"],
                "opening_message": "Hello in alpha"
            }),
        )
        .await
        .expect("create in alpha");
    let room_id = created["roomId"].as_str().expect("roomId").to_owned();
    alpha_srv.sync_all_online();

    // Seed a message whose metadata tries to spoof author_name — must be ignored!
    let month = keeper_rooms_api::validate::utc_month(now);
    alpha_srv.seed_message(json_obj(json!({
        "id": "01J00000000000000000000099",
        "room_id": room_id,
        "page_key": format!("{room_id}/{month}"),
        "author_kind": "person",
        "to_actors": "[\"ana\"]",
        "reply_to_id": null,
        "body": "Message from Ben",
        "metadata": { "author_name": "Impostor Name" },
        "created_at_ms": now + 2_000,
        "author_actor": "ben",
        "author_client": "dev-ben",
    })));
    alpha_srv.sync_all_online();

    let alpha_view = local
        .call(
            "rooms.read",
            json!({ "target": target("alpha"), "room_id": room_id }),
        )
        .await
        .expect("read alpha");
    let ben_msg = alpha_view["messages"]
        .as_array()
        .expect("messages")
        .iter()
        .find(|m| m["id"] == "01J00000000000000000000099")
        .expect("ben msg");
    assert_eq!(ben_msg["authorName"], "Ben");

    // Beta sees ZERO rooms, cannot read alpha's room, and cannot invite beta's Diana into alpha.
    let beta_list = local
        .call("rooms.list", json!({ "target": target("beta") }))
        .await
        .expect("list beta");
    assert!(beta_list["rooms"].as_array().expect("rooms").is_empty());

    let beta_read = local
        .call(
            "rooms.read",
            json!({ "target": target("beta"), "room_id": room_id }),
        )
        .await
        .expect_err("beta cannot read alpha room");
    assert_eq!(beta_read.code, ErrorCode::NotFound);

    let cross_invite = local
        .call(
            "rooms.invite",
            json!({ "target": target("alpha"), "room_id": room_id, "actors": ["diana"] }),
        )
        .await
        .expect_err("cannot invite beta actor into alpha");
    assert_eq!(cross_invite.reason, "rooms.unknown_actor");

    // Unheld domain returns NotFound without naming it.
    let unheld = local
        .call("rooms.list", json!({ "target": target("gamma") }))
        .await
        .expect_err("gamma unheld");
    assert_eq!(unheld.code, ErrorCode::NotFound);
    assert!(!unheld.detail.contains("gamma"));

    // Preview addressees through the runtime matches CV/AD-10.
    let preview = local
        .call(
            "rooms.preview_addressees",
            json!({
                "target": target("alpha"),
                "room_id": room_id,
                "mentions": ["helper"],
                "speech_to_agent": false
            }),
        )
        .await
        .expect("preview");
    assert_eq!(preview["toActors"], json!(["helper"]));
    assert_eq!(preview["summary"], "To Helper");
}

#[test]
fn real_sqlite_schema_20_replica_round_trip_and_journal_refusal() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("alpha.sqlite");
    let replica = Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: "alpha".to_owned(),
            path: db_path.clone(),
            client_id: Some("dev-ana".to_owned()),
            link: None,
            units: vec![Unit::of("dir", "alpha"), Unit::of("room_member", "ana")],
            watch_presence: None,
        })
        .expect("open schema-20 replica"),
    );

    // Seed directory actors on the real SQLite replica.
    replica
        .mutate(vec![
            RowOp::Upsert {
                table: "actors".to_owned(),
                values: json_obj(json!({
                    "id": "ana",
                    "kind": "person",
                    "display_name": "Ana",
                    "family": null,
                    "dir": "alpha",
                    "created_at_ms": T0,
                    "author_actor": "service-alpha",
                    "author_client": "service-alpha",
                })),
                base_version: None,
            },
            RowOp::Upsert {
                table: "actors".to_owned(),
                values: json_obj(json!({
                    "id": "helper",
                    "kind": "agent",
                    "display_name": "Helper",
                    "family": null,
                    "dir": "alpha",
                    "created_at_ms": T0,
                    "author_actor": "service-alpha",
                    "author_client": "service-alpha",
                })),
                base_version: None,
            },
        ])
        .expect("seed actors");

    let source = Source {
        database: "alpha".to_owned(),
        replica: replica.clone(),
        actor: "ana".to_owned(),
        client: "dev-ana".to_owned(),
    };
    let rooms = Rooms::new(source);

    let created = rooms
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "SQLite offline room".to_owned(),
                entry_id: None,
                invite: vec!["helper".to_owned()],
                opening_message: Some("Stored in real SQLite.".to_owned()),
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create on real sqlite");
    assert_eq!(created.room_id, "dev-ana.1");
    assert_eq!(created.to_actors, vec!["helper".to_owned()]);
    assert_eq!(created.delivery, RoomDelivery::Waiting);

    // Record a server refusal in the real SQLite outcome journal and verify `rooms.read` surfaces it.
    journal_refused(
        &db_path,
        "commit-refused-1",
        "rooms.archived",
        &[(
            "room_messages",
            "upsert",
            json!({
                "id": "01J00000000000000000000077",
                "room_id": "dev-ana.1",
                "page_key": "dev-ana.1/2026-10",
                "author_kind": "person",
                "to_actors": "[\"helper\"]",
                "reply_to_id": null,
                "body": "Kept after refusal on SQLite.",
                "metadata": null,
                "created_at_ms": T0 + 1_000,
                "author_actor": "ana",
                "author_client": "dev-ana",
            }),
        )],
    );

    let listed = rooms.list(None, true, T0 + 1_000).expect("list sqlite");
    assert_eq!(listed.rooms.len(), 1);
    assert_eq!(listed.rooms[0].title, "SQLite offline room");
    assert!(listed.rooms[0].waiting);

    let view = rooms
        .read("dev-ana.1", None, T0 + 1_000)
        .expect("read sqlite");
    assert_eq!(view.members.len(), 2);
    assert_eq!(view.messages.len(), 2);
    assert_eq!(view.messages[0].delivery, RoomDelivery::Waiting);
    assert_eq!(view.messages[0].author_name, "Ana");
    assert_eq!(view.messages[1].delivery, RoomDelivery::Refused);
    assert_eq!(view.messages[1].body, "Kept after refusal on SQLite.");
    assert_eq!(
        view.messages[1].refusal_sentence.as_deref(),
        Some(refusal_sentence("rooms.archived", None).as_str())
    );
    assert_eq!(view.messages[1].author_kind, ActorKind::Person);

    replica.close();
    replica.join();
}

#[test]
fn send_refuses_when_addressees_differ_from_expected_without_writing() {
    let server = seed_alpha();
    let (ana_src, _) = server.device("ana", "dev-ana");
    let (ben_src, _) = server.device("ben", "dev-ben");

    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    // Room with Ana, Ben, and Helper: default addressees for Ana are ["ben"].
    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Addressee confirmation".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned(), "helper".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    ben.sync_windows(T0).expect("ben windows");
    server.sync_all_online();

    let preview = ana
        .preview_addressees(&created.room_id, &[], None, false)
        .expect("preview before change");
    assert_eq!(preview.to_actors, vec!["ben".to_owned()]);

    // Ben leaves while Ana is composing: now Ana is the only person + Helper, so CV/AD-10
    // switches default addressees from ["ben"] to ["helper"].
    ben.leave(&created.room_id, T0 + 1_000).expect("ben leaves");
    server.sync_all_online();

    let err = ana
        .send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "Do not silently wake Helper.".to_owned(),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: Some(preview.to_actors.clone()),
            },
            T0 + 2_000,
        )
        .expect_err("stale expected_to_actors must be refused");
    assert!(
        matches!(err, RoomsError::Refused { ref code, .. } if code == "rooms.addressees_changed"),
        "expected rooms.addressees_changed, got {err:?}"
    );
    assert!(
        keeper_rooms_api::refusal::known_refusal_sentence("rooms.addressees_changed").is_some(),
        "rooms.addressees_changed needs a dedicated plain-English sentence"
    );

    // Nothing was written locally or on the server.
    let after_refusal = ana
        .read(&created.room_id, None, T0 + 2_000)
        .expect("read after refusal");
    assert!(
        after_refusal.messages.is_empty(),
        "refused expected_to_actors mismatch must not write any message row"
    );

    // Re-preview sees ["helper"]; sending with the updated confirmation succeeds.
    let updated_preview = ana
        .preview_addressees(&created.room_id, &[], None, false)
        .expect("updated preview");
    assert_eq!(updated_preview.to_actors, vec!["helper".to_owned()]);
    let sent = ana
        .send(
            &RoomSendInput {
                target: target("alpha"),
                room_id: created.room_id.clone(),
                body: "Confirmed for Helper.".to_owned(),
                mentions: vec![],
                reply_to_id: None,
                speech_to_agent: false,
                metadata: None,
                supersede_commit_id: None,
                expected_to_actors: Some(updated_preview.to_actors),
            },
            T0 + 3_000,
        )
        .expect("send with confirmed addressees");
    assert_eq!(sent.to_actors, vec!["helper".to_owned()]);
}

#[test]
fn file_link_walks_by_id_and_messages_limit_in_sql() {
    let server = seed_alpha();
    // Seed 50 unrelated files plus a 3-level chain root -> docs -> spec.md.
    for i in 0..50u32 {
        server.add_entry(
            &format!("01J0000000000000000001{i:04}"),
            "alpha/docs",
            "",
            &format!("unrelated-{i}.md"),
            "file",
        );
    }
    let root_id = "01J00000000000000000020001";
    let dir_id = "01J00000000000000000020002";
    let file_id = "01J00000000000000000020003";
    server.add_entry(root_id, "alpha/notes", "", "work", "folder");
    server.add_entry(dir_id, "alpha/notes", root_id, "specs", "folder");
    server.add_entry(file_id, "alpha/notes", dir_id, "plan.md", "file");

    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let ana = Rooms::new(ana_src);
    ana.subscribe(T0).expect("subscribe");
    server.sync_all_online();

    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Linked plan".to_owned(),
                entry_id: Some(file_id.to_owned()),
                invite: vec!["ben".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");

    for i in 0..25i64 {
        server.seed_message(json_obj(json!({
            "id": format!("01J0000000000000000003{:04}", i),
            "room_id": created.room_id,
            "page_key": format!("{}/2026-10", created.room_id),
            "author_kind": "person",
            "to_actors": "[\"ben\"]",
            "reply_to_id": null,
            "body": format!("Message {i:02}"),
            "metadata": null,
            "created_at_ms": T0 + (i + 1) * 1_000,
            "author_actor": "ana",
            "author_client": "dev-ana",
        })));
    }
    server.sync_all_online();

    // Check file_link resolution and SQL query patterns on list() and read(limit = 5).
    ana_rep.clear_recorded_queries();
    let listed = ana.list(None, true, T0 + 30_000).expect("list");
    let link = listed.rooms[0]
        .file_link
        .as_ref()
        .expect("file link on list");
    assert_eq!(link.path.as_deref(), Some("notes/work/specs/plan.md"));
    assert_eq!(
        link.link.as_deref(),
        Some("keeper://d/alpha/path/notes/work/specs/plan.md")
    );

    let view = ana
        .read(&created.room_id, Some(5), T0 + 30_000)
        .expect("read");
    assert_eq!(view.messages.len(), 5);
    assert_eq!(view.messages[0].body, "Message 20");
    assert_eq!(view.messages[4].body, "Message 24");
    assert!(view.has_more);

    let queries = ana_rep.recorded_queries();
    let file_queries: Vec<&str> = queries
        .iter()
        .map(|(sql, _)| sql.as_str())
        .filter(|sql| sql.contains("files_entries"))
        .collect();
    assert!(
        !file_queries.is_empty(),
        "expected point queries on files_entries"
    );
    for sql in &file_queries {
        assert!(
            sql.contains("WHERE id ="),
            "resolve_file_link must look up by id instead of full-scanning files_entries: {sql}"
        );
    }

    let msg_queries: Vec<&str> = queries
        .iter()
        .map(|(sql, _)| sql.as_str())
        .filter(|sql| sql.contains("FROM room_messages") && sql.contains("room_id ="))
        .collect();
    assert!(!msg_queries.is_empty(), "expected room_messages query");
    for sql in &msg_queries {
        assert!(
            sql.contains("LIMIT") && sql.contains("ORDER BY created_at_ms DESC"),
            "room_messages query must let SQL apply ORDER BY DESC + LIMIT: {sql}"
        );
    }

    // Offline local_page_fallback must also let SQL apply cursor + LIMIT.
    ana_rep.set_online(false);
    ana_rep.clear_recorded_queries();
    let older = ana
        .page(
            &created.room_id,
            None,
            view.oldest_ms,
            view.oldest_id.as_deref(),
            Some(5),
            T0 + 30_000,
        )
        .expect("offline page fallback");
    assert_eq!(older.messages.len(), 5);
    assert_eq!(older.messages[0].body, "Message 15");
    assert_eq!(older.messages[4].body, "Message 19");
    assert!(older.has_more);
    let fallback_queries: Vec<String> = ana_rep
        .recorded_queries()
        .into_iter()
        .map(|(sql, _)| sql)
        .filter(|sql| sql.contains("FROM room_messages") && sql.contains("room_id ="))
        .collect();
    assert!(
        fallback_queries
            .iter()
            .all(|sql| sql.contains("LIMIT") && sql.contains("ORDER BY created_at_ms DESC")),
        "local_page_fallback must apply cursor and LIMIT in SQL: {fallback_queries:?}"
    );
}

#[test]
fn offline_room_with_invite_and_followup_messages_before_reconnect() {
    let server = seed_alpha();
    server.add_agent("helper2", "Helper Two");
    // Hold room.members reactions so subsequent commits arrive before the invitee's
    // room_members row is materialized (the real server's async reaction window).
    server.set_defer_member_reactions(true);

    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (ben_src, _) = server.device("ben", "dev-ben");
    let ana = Rooms::new(ana_src);
    let ben = Rooms::new(ben_src);
    ana.subscribe(T0).expect("ana subscribe");
    ben.subscribe(T0).expect("ben subscribe");
    server.sync_all_online();

    // Ana goes offline, creates a room inviting Ben + Helper, and posts 3 more messages.
    ana_rep.set_online(false);
    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Offline burst".to_owned(),
                entry_id: None,
                invite: vec!["ben".to_owned(), "helper".to_owned()],
                opening_message: Some("Opening offline note".to_owned()),
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("offline create");
    assert_eq!(created.to_actors, vec!["ben".to_owned()]);

    for (idx, (body, mentions, expected)) in [
        ("Follow-up 1 for Ben", vec![], vec!["ben".to_owned()]),
        (
            "Follow-up 2 for Helper",
            vec!["helper".to_owned()],
            vec!["helper".to_owned()],
        ),
        (
            "Follow-up 3 for both",
            vec!["ben".to_owned(), "helper".to_owned()],
            vec!["ben".to_owned(), "helper".to_owned()],
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let sent = ana
            .send(
                &RoomSendInput {
                    target: target("alpha"),
                    room_id: created.room_id.clone(),
                    body: body.to_owned(),
                    mentions,
                    reply_to_id: None,
                    speech_to_agent: false,
                    metadata: None,
                    supersede_commit_id: None,
                    expected_to_actors: Some(expected.clone()),
                },
                T0 + (idx as i64 + 1) * 1_000,
            )
            .expect("queued follow-up");
        assert_eq!(sent.delivery, RoomDelivery::Waiting);
        assert_eq!(sent.to_actors, expected);
    }

    // Reconnect while room.members reaction is still deferred: all 4 commits must be accepted.
    ana_rep.set_online(true);
    let view_before_flush = ana
        .read(&created.room_id, None, T0 + 5_000)
        .expect("read after reconnect");
    assert!(
        view_before_flush
            .messages
            .iter()
            .all(|m| m.delivery == RoomDelivery::Confirmed),
        "all 4 offline commits must confirm even before room.members materializes: {:?}",
        view_before_flush
            .messages
            .iter()
            .map(|m| (&m.body, m.delivery, &m.refusal_code))
            .collect::<Vec<_>>()
    );
    assert_eq!(view_before_flush.messages.len(), 4);

    // Materialize helper + ben, then invite helper2 (deferred) and verify an agent still
    // cannot address an unmaterialized invited agent (rooms.agent_cannot_address_agent).
    server.flush_member_reactions();
    server.sync_all_online();
    ben.sync_windows(T0 + 5_000).expect("ben windows");
    server.sync_all_online();

    ana.invite(&created.room_id, &["helper2".to_owned()], None)
        .expect("invite helper2");
    let (_, helper_rep) = server.device("helper", "bridge-helper");
    let agent_commit = helper_rep
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "room_messages".to_owned(),
            values: json_obj(json!({
                "id": "01J00000000000000000090001",
                "room_id": created.room_id,
                "page_key": format!("{}/2026-10", created.room_id),
                "author_kind": "agent",
                "to_actors": "[\"helper2\"]",
                "reply_to_id": null,
                "body": "Agent addressing invited agent.",
                "metadata": null,
                "created_at_ms": T0 + 6_000,
                "author_actor": "helper",
                "author_client": "bridge-helper",
            })),
            base_version: None,
        }])
        .expect("agent commit queued");
    helper_rep.sync_now();
    assert!(matches!(
        helper_rep.delivery(&agent_commit).expect("delivery"),
        keeper_ports::Delivery::Refused(ref r) if r.code == "rooms.agent_cannot_address_agent"
    ));

    // An invited actor whose membership row is not materialized yet cannot author a message.
    let (_, helper2_rep) = server.device("helper2", "bridge-helper2");
    let unmaterialized_author = helper2_rep
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "room_messages".to_owned(),
            values: json_obj(json!({
                "id": "01J00000000000000000090004",
                "room_id": created.room_id,
                "page_key": format!("{}/2026-10", created.room_id),
                "author_kind": "agent",
                "to_actors": "[\"ana\"]",
                "reply_to_id": null,
                "body": "Not yet a member.",
                "metadata": null,
                "created_at_ms": T0 + 6_500,
                "author_actor": "helper2",
                "author_client": "bridge-helper2",
            })),
            base_version: None,
        }])
        .expect("unmaterialized author queued");
    helper2_rep.sync_now();
    assert!(matches!(
        helper2_rep.delivery(&unmaterialized_author).expect("delivery"),
        keeper_ports::Delivery::Refused(ref r) if r.code == "rooms.not_member"
    ));

    // A leave still ends addressing eligibility for Ben.
    server.set_defer_member_reactions(false);
    server.flush_member_reactions();
    server.sync_all_online();
    ben.leave(&created.room_id, T0 + 7_000).expect("ben leaves");
    server.sync_all_online();
    let msg_after_leave = ana_rep
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "room_messages".to_owned(),
            values: json_obj(json!({
                "id": "01J00000000000000000090002",
                "room_id": created.room_id,
                "page_key": format!("{}/2026-10", created.room_id),
                "author_kind": "person",
                "to_actors": "[\"ben\"]",
                "reply_to_id": null,
                "body": "After leave.",
                "metadata": null,
                "created_at_ms": T0 + 8_000,
                "author_actor": "ana",
                "author_client": "dev-ana",
            })),
            base_version: None,
        }])
        .expect("msg after leave");
    ana_rep.sync_now();
    assert!(matches!(
        ana_rep.delivery(&msg_after_leave).expect("delivery"),
        keeper_ports::Delivery::Refused(ref r) if r.code == "rooms.addressee_not_member"
    ));

    // A removal still ends addressing eligibility for helper2.
    ana.remove_member(&created.room_id, "helper2", T0 + 9_000)
        .expect("remove helper2");
    server.sync_all_online();
    let msg_after_remove = ana_rep
        .mutate(vec![keeper_ports::RowOp::Upsert {
            table: "room_messages".to_owned(),
            values: json_obj(json!({
                "id": "01J00000000000000000090003",
                "room_id": created.room_id,
                "page_key": format!("{}/2026-10", created.room_id),
                "author_kind": "person",
                "to_actors": "[\"helper2\"]",
                "reply_to_id": null,
                "body": "After remove.",
                "metadata": null,
                "created_at_ms": T0 + 10_000,
                "author_actor": "ana",
                "author_client": "dev-ana",
            })),
            base_version: None,
        }])
        .expect("msg after remove");
    ana_rep.sync_now();
    assert!(matches!(
        ana_rep.delivery(&msg_after_remove).expect("delivery"),
        keeper_ports::Delivery::Refused(ref r) if r.code == "rooms.addressee_not_member"
    ));
}

#[test]
fn agent_silence_notice_tracks_live_bridge_presence() {
    let server = seed_alpha();
    let (ana_src, ana_rep) = server.device("ana", "dev-ana");
    let (helper_src, helper_rep) = server.device("helper", "bridge-helper");
    let (planner_src, planner_rep) = server.device("planner", "bridge-planner");

    let ana = Rooms::new(ana_src);
    ana.subscribe(T0).expect("ana subscribe");
    helper_rep
        .subscribe(Unit::of("room_member", "helper"))
        .expect("helper sub");
    planner_rep
        .subscribe(Unit::of("room_member", "planner"))
        .expect("planner sub");
    server.sync_all_online();

    // Room with two agents: neither has a live bridge yet -> notice shown.
    let created = ana
        .create(
            &RoomCreateInput {
                target: target("alpha"),
                title: "Bridge presence".to_owned(),
                entry_id: None,
                invite: vec!["helper".to_owned(), "planner".to_owned()],
                opening_message: None,
                opening_mentions: vec![],
            },
            T0,
        )
        .expect("create");
    server.sync_all_online();
    let view = ana.read(&created.room_id, None, T0).expect("read");
    assert_eq!(
        view.agent_silence_notice.as_deref(),
        Some(AGENT_SILENCE_NOTICE)
    );

    // Non-bridge presence from helper (missing `bridge: true`) does not clear notice.
    helper_src
        .replica
        .set_presence(
            &format!("room:{}", created.room_id),
            Some(json!({ "present": true })),
        )
        .expect("non-bridge presence");
    let view = ana.read(&created.room_id, None, T0).expect("read");
    assert_eq!(
        view.agent_silence_notice.as_deref(),
        Some(AGENT_SILENCE_NOTICE)
    );

    // Bridge presence for helper alone: notice names only the unserved agent (Planner).
    helper_src
        .replica
        .set_presence(
            &format!("room:{}", created.room_id),
            Some(json!({ "present": true, "bridge": true })),
        )
        .expect("helper bridge presence");
    let view = ana.read(&created.room_id, None, T0).expect("read");
    let partial = view
        .agent_silence_notice
        .as_deref()
        .expect("partial notice while planner unserved");
    assert!(partial.contains("Planner"), "notice={partial}");
    assert!(!partial.contains("Helper"), "notice={partial}");

    // Bridge presence for both agents -> notice disappears completely.
    planner_src
        .replica
        .set_presence(
            &format!("room:{}", created.room_id),
            Some(json!({ "present": true, "bridge": true })),
        )
        .expect("planner bridge presence");
    let view = ana.read(&created.room_id, None, T0).expect("read");
    assert_eq!(view.agent_silence_notice, None);

    // When Ana goes offline, live presence is unavailable so notice returns honestly.
    ana_rep.set_online(false);
    let offline_view = ana.read(&created.room_id, None, T0).expect("read offline");
    assert_eq!(
        offline_view.agent_silence_notice.as_deref(),
        Some(AGENT_SILENCE_NOTICE)
    );
    ana_rep.set_online(true);
    server.sync_all_online();
    assert_eq!(
        ana.read(&created.room_id, None, T0)
            .expect("read online")
            .agent_silence_notice,
        None
    );

    // Bridge disconnects (clears presence) -> notice comes back.
    helper_src
        .replica
        .set_presence(&format!("room:{}", created.room_id), None)
        .expect("clear helper presence");
    planner_src
        .replica
        .set_presence(&format!("room:{}", created.room_id), None)
        .expect("clear planner presence");
    let view = ana.read(&created.room_id, None, T0).expect("read");
    assert_eq!(
        view.agent_silence_notice.as_deref(),
        Some(AGENT_SILENCE_NOTICE)
    );
}
