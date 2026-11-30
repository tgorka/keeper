//! `files.unreviewed` shares `files.history`'s page predicate (story 121.2, ruling C-121.2-1):
//! an event on a reserved-drive page is absent to a caller who does not read those pages.
//! No command writes an agent event there (the reserved drive is outside every ceiling),
//! so the manifest holds one directly.

use keeper_accounts_api::Role;
use keeper_files_api::caller::Caller;
use keeper_files_api::rows::Event;
use keeper_files_api::rules::{self, Manifest};
use serde_json::json;

fn agent_event(id: &str, seq: &str, page_key: &str) -> Event {
    let zero_digest = "0".repeat(64);
    serde_json::from_value(json!({
        "id": id,
        "domain": "tg",
        "seq": seq,
        "page_key": page_key,
        "descriptor": "files.put",
        "request_id": format!("req-{seq}"),
        "request_digest": zero_digest,
        "actor_id": "agent-1",
        "client_id": "c1",
        "origin_class": "agent",
        "origin_actor": "p-rev",
        "origin_chain": null,
        "context_id": "01K0000000000000000000C001",
        "approval_id": null,
        "approval_basis": {"basis": "direct"},
        "proposal_id": null,
        "change_set_id": null,
        "job_id": null,
        "job_ordinal": null,
        "job_attempt_id": null,
        "reverses_event_id": null,
        "event_time_ms": null,
        "recorded_at_ms": 1_795_478_400_000_i64,
        "op_count": 0,
        "delta_digest": zero_digest,
    }))
    .expect("valid agent event")
}

fn manifest() -> Manifest {
    let mut m = Manifest::default();
    m.roles.insert("p-rev".to_owned(), Role::Reviewer);
    m.roles.insert("p-me".to_owned(), Role::Owner);
    m.domain = "tg".to_owned();
    for (id, seq, page_key) in [
        ("01K0000000000000000000L001", "1", "tg/2026-11"),
        ("01K0000000000000000000L002", "2", "tg/logs/2026-11"),
    ] {
        let event = agent_event(id, seq, page_key);
        m.events.insert(event.id.clone(), (event, Vec::new()));
    }
    m
}

#[test]
fn unreviewed_hides_a_logs_page_event_from_a_member() {
    let m = manifest();
    let params = json!({
        "version": 1,
        "after": "0",
        "limit": 100,
    });

    let member = Caller::Person {
        actor_id: "p-rev".to_owned(),
        role: Role::Reviewer,
        domain_person: false,
    };
    let member_page = rules::unreviewed(&m, &member, &params).expect("reviewer unreviewed");
    let member_ids: Vec<&str> = member_page
        .events
        .iter()
        .map(|item| item.event.id.as_str())
        .collect();
    assert_eq!(member_ids, ["01K0000000000000000000L001"]);

    let owner = Caller::Person {
        actor_id: "p-me".to_owned(),
        role: Role::Owner,
        domain_person: true,
    };
    let owner_page = rules::unreviewed(&m, &owner, &params).expect("owner unreviewed");
    let owner_ids: Vec<&str> = owner_page
        .events
        .iter()
        .map(|item| item.event.id.as_str())
        .collect();
    assert_eq!(
        owner_ids,
        ["01K0000000000000000000L001", "01K0000000000000000000L002",]
    );
}
