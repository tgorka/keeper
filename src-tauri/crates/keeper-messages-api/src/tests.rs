#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use keeper_runtime_api::{Effect, Kind, ProposalForm, Scope};
use serde_json::json;

use super::*;

/// E05-REQ-08 (Companion E05 S1): the four operations, each with its effect
/// class, form and scope; nothing else is declared.
#[test]
fn the_four_operations_have_their_effects() {
    let expected = [
        (DRAFT, Kind::Command, Effect::Write, ProposalForm::Itself),
        (DRAFTS, Kind::Query, Effect::Secret, ProposalForm::None),
        (NEXT, Kind::Query, Effect::Secret, ProposalForm::None),
        (SETTLE, Kind::Command, Effect::Decide, ProposalForm::None),
    ];
    assert_eq!(OPERATIONS.len(), expected.len());
    for (spec, (id, kind, effect, proposal)) in OPERATIONS.iter().zip(expected) {
        assert_eq!(spec.id, id);
        assert_eq!(spec.kind, kind, "{id}");
        assert_eq!(spec.effect, effect, "{id}");
        assert_eq!(spec.proposal, proposal, "{id}");
        assert_eq!(spec.scope, Scope::App, "{id}");
        assert_eq!(spec.module(), MODULE, "{id}");
        assert!(
            spec.wire_forbid.is_empty() && spec.wire_gate.is_none() && spec.wire_refuse.is_none(),
            "{id}"
        );
    }
}

/// The person's windows reach every operation but the program's own.
#[test]
fn a_program_and_the_person_share_no_operation() {
    for spec in OPERATIONS {
        assert_eq!(PERSONS_WINDOWS.contains(&spec.id), spec.id != DRAFT);
    }
}

/// What a program is told holds the draft's id and one word, and no place for
/// anything more.
#[test]
fn a_program_learns_that_its_draft_waits_and_nothing_else() {
    let answer = MessagesDraftedVm {
        draft: "d1".to_owned(),
        state: MessagesDraftedState::Waiting,
    };
    assert_eq!(
        serde_json::to_value(answer).expect("json"),
        json!({"draft": "d1", "state": "waiting"})
    );
    let schema = schema::<MessagesDraftedVm>().to_value();
    let fields: Vec<&String> = schema["properties"]
        .as_object()
        .expect("properties")
        .keys()
        .collect();
    assert_eq!(fields, ["draft", "state"]);
}

#[test]
fn every_reason_has_one_spelling_and_one_sentence() {
    let mut said = BTreeSet::new();
    for reason in MessagesReason::ALL {
        assert!(said.insert(reason.as_str()), "{reason:?}");
        assert!(said.insert(reason.sentence()), "{reason:?}");
        assert!(reason.sentence().ends_with('.'), "{reason:?}");
        assert_eq!(
            serde_json::to_value(reason).expect("json"),
            json!(reason.as_str())
        );
    }
    let sentence = MessagesReason::DraftsWaiting.sentence();
    assert!(sentence.starts_with(&MAX_WAITING.to_string()), "{sentence}");
    let sentence = MessagesReason::DraftTooLong.sentence();
    let kib = format!("{} KiB", MAX_TEXT_BYTES / 1024);
    assert!(sentence.contains(&kib), "{sentence}");
}

/// Inputs refuse a field they do not take: a program cannot name an account,
/// a thread or a time.
#[test]
fn inputs_refuse_unknown_fields() {
    let draft = json!({"room": "matrix:roomid/a:h", "text": "hi"});
    assert!(serde_json::from_value::<MessagesDraftInput>(draft.clone()).is_ok());
    for field in ["account", "thread", "at", "send"] {
        let mut with = draft.clone();
        with[field] = json!("x");
        assert!(
            serde_json::from_value::<MessagesDraftInput>(with).is_err(),
            "{field}"
        );
    }
    assert!(serde_json::from_value::<MessagesNoInput>(json!({"x": 1})).is_err());
    let step = json!({"draft": "d1", "step": "approved"});
    assert!(serde_json::from_value::<MessagesSettleInput>(step).is_err());
}

/// A row as the page reads it, and the words a debug line never holds.
#[test]
fn a_row_is_the_programs_words_and_prints_none_of_them() {
    let row = MessagesDraftVm {
        id: "d1".to_owned(),
        room: "matrix:roomid/SENTINEL:h".to_owned(),
        text: "SENTINEL".to_owned(),
        session: None,
        from: Some("SENTINEL".to_owned()),
        door: MessagesDoor::Mcp,
        at_ms: 5,
        state: MessagesDraftState::MaybeSent,
    };
    assert_eq!(
        serde_json::to_value(&row).expect("json"),
        json!({
            "id": "d1", "room": "matrix:roomid/SENTINEL:h", "text": "SENTINEL", "session": null,
            "from": "SENTINEL", "door": "mcp", "atMs": 5, "state": "maybe_sent",
        })
    );
    let input = MessagesDraftInput {
        room: row.room.clone(),
        text: row.text.clone(),
        session: None,
        from: row.from.clone(),
    };
    for printed in [format!("{row:?}"), format!("{input:?}")] {
        assert!(!printed.contains("SENTINEL"), "{printed}");
    }
}
