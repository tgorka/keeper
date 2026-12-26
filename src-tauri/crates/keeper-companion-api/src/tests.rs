#![allow(clippy::expect_used, clippy::panic)]

use std::collections::BTreeSet;

use keeper_runtime_api::{Effect, Kind};
use serde_json::json;

use super::*;

/// E01-REQ-01: every operation of CO/AD-4 is declared once, with its effect.
#[test]
fn every_operation_has_its_effect() {
    let expected = [
        (STATUS, Effect::Read),
        (THREADS, Effect::Secret),
        (NEXT, Effect::Secret),
        (ORGANIZE, Effect::Decide),
        (CONNECT, Effect::Decide),
        (DISCONNECT, Effect::Decide),
        (KEEP, Effect::Decide),
        (SAVE, Effect::Decide),
        (TRANSCRIPT, Effect::Secret),
        (SEND, Effect::Decide),
        (STOP, Effect::Decide),
        (SPEECH_STATUS, Effect::Secret),
        (TRANSCRIBE, Effect::Decide),
        (WORKFLOWS, Effect::Secret),
        (WORKFLOW_ANSWER, Effect::Decide),
        (WORKFLOW_CANCEL, Effect::Decide),
        (WORKFLOW_START, Effect::Decide),
        (SETTINGS, Effect::Secret),
        (WINDOW, Effect::Secret),
        (WINDOW_SIGN_IN, Effect::Secret),
        (NEEDS, Effect::Secret),
    ];
    assert_eq!(OPERATIONS.len(), expected.len());
    for (id, effect) in expected {
        let spec = OPERATIONS
            .iter()
            .find(|spec| spec.id == id)
            .unwrap_or_else(|| panic!("{id} is declared"));
        assert_eq!(spec.effect, effect, "{id}");
        assert_eq!(spec.module(), MODULE, "{id}");
        assert_eq!(spec.cli.words.first(), Some(&MODULE), "{id}");
        assert!(
            spec.wire_forbid.is_empty() && spec.wire_gate.is_none(),
            "{id}"
        );
        assert_ne!(spec.kind, Kind::Stream, "{id}");
    }
    let ids: BTreeSet<&str> = OPERATIONS.iter().map(|spec| spec.id).collect();
    assert_eq!(ids.len(), OPERATIONS.len(), "no id twice");
}

/// E01-REQ-02, C2-REQ-09: the detached Atlas reaches the per-conversation
/// operations CO/AD-4 and CV/AD-3 allow, never the window's address or the
/// credential and consent operations.
#[test]
fn the_atlas_list_is_the_five_marked_operations() {
    assert_eq!(
        DETACHED_ATLAS,
        &[
            STATUS,
            THREADS,
            NEXT,
            ORGANIZE,
            SAVE,
            TRANSCRIPT,
            SEND,
            STOP,
            SPEECH_STATUS,
            TRANSCRIBE,
            WORKFLOWS,
            WORKFLOW_ANSWER,
            WORKFLOW_CANCEL,
            WORKFLOW_START,
        ]
    );
    for id in [
        WINDOW,
        WINDOW_SIGN_IN,
        NEEDS,
        SETTINGS,
        CONNECT,
        DISCONNECT,
        KEEP,
    ] {
        assert!(!DETACHED_ATLAS.contains(&id), "{id}");
    }
    for id in DETACHED_ATLAS.iter().chain(NATIVE_ONLY) {
        assert!(OPERATIONS.iter().any(|spec| spec.id == *id), "{id}");
    }
}

/// E05-REQ-06: which project a conversation is of, its home's id with it, is told
/// to the person's windows alone: no operation a door reaches answers a project.
#[test]
fn a_projects_key_leaves_through_no_door() {
    let mut told = Vec::new();
    for spec in OPERATIONS {
        let answer = (spec.output)().to_value().to_string();
        if answer.contains("ThreadProjectVm") {
            assert_eq!(spec.effect, Effect::Secret, "{}", spec.id);
            told.push(spec.id);
        }
    }
    assert_eq!(told, [THREADS, NEXT, SETTINGS]);
}

/// Every reason has its own wire spelling and one sentence, and serializes
/// as that spelling.
#[test]
fn every_reason_has_one_spelling_and_one_sentence() {
    let mut spellings = BTreeSet::new();
    let mut sentences = BTreeSet::new();
    for reason in CompanionReason::ALL {
        assert!(spellings.insert(reason.as_str()), "{reason:?}");
        assert!(sentences.insert(reason.sentence()), "{reason:?}");
        assert!(reason.sentence().ends_with('.'), "{reason:?}");
        assert_eq!(
            serde_json::to_value(reason).expect("json"),
            json!(reason.as_str())
        );
    }
    assert_eq!(spellings.len(), 12);
}

/// The browser rig, which keeper's window is worked on and tested in without
/// its core, says each sentence word for word.
#[test]
fn the_browser_rig_says_every_sentence() {
    let rig = include_str!("../../../../dev/companion-fixture.ts");
    for reason in CompanionReason::ALL {
        let said = format!("\"{}\"", reason.sentence());
        assert!(rig.contains(&said), "dev/companion-fixture.ts: {reason:?}");
    }
}

/// The status of a build without a provider says so, in its sentence.
#[test]
fn a_status_without_a_provider_says_unavailable() {
    let status = CompanionStatusVm::not_available(CompanionReason::Unavailable, true);
    let value = serde_json::to_value(&status).expect("json");
    assert_eq!(value["available"], json!(false));
    assert_eq!(value["reason"], json!("unavailable"));
    assert_eq!(
        value["sentence"],
        json!(CompanionReason::Unavailable.sentence())
    );
    assert_eq!(value["history"], json!("not_chosen"));
}

/// Inputs refuse a field they do not take.
#[test]
fn inputs_refuse_unknown_fields() {
    assert!(serde_json::from_value::<CompanionNoInput>(json!({"x": 1})).is_err());
    assert!(serde_json::from_value::<WindowInput>(json!({"url": "x"})).is_err());
    let organize: OrganizeInput =
        serde_json::from_value(json!({"threadId": "t", "change": "snooze", "snoozedUntilMs": 5}))
            .expect("organize");
    assert_eq!(organize.change, OrganizeChange::Snooze);
    assert_eq!(organize.snoozed_until_ms, Some(5));
}

/// Every operation whose answer carries the window's address is native-only:
/// a new one cannot be declared without joining the list.
#[test]
fn every_window_operation_is_native_only() {
    let addressed: Vec<&str> = OPERATIONS
        .iter()
        .filter(|spec| {
            let answer = (spec.output)().to_value();
            answer["properties"].get("url").is_some()
        })
        .map(|spec| spec.id)
        .collect();
    assert_eq!(addressed, [WINDOW, WINDOW_SIGN_IN]);
    assert!(addressed.iter().all(|id| NATIVE_ONLY.contains(id)));
}

/// A4-REQ-02: what keeper's notices are made of says who waits, not what is
/// asked, and holds nothing an answer could be sent with; and it prints no title.
#[test]
fn a_need_says_that_something_is_asked_and_not_what() {
    let need = CompanionNeedVm {
        key: "k".to_owned(),
        environment_id: "e".to_owned(),
        thread_id: "t".to_owned(),
        title: "SENTINEL".to_owned(),
        needs: ThreadNeeds::Approval,
    };
    assert!(!format!("{need:?}").contains("SENTINEL"));
    let value = serde_json::to_value(&need).expect("json");
    let fields: BTreeSet<&str> = value
        .as_object()
        .expect("an object")
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(
        fields,
        BTreeSet::from(["environmentId", "key", "needs", "threadId", "title"])
    );
}

/// The window's answers print no code and nothing the person wrote.
#[test]
fn a_windows_answers_print_nothing() {
    let url = "http://127.0.0.1:1/x#SENTINEL".to_owned();
    let origin = "http://127.0.0.1:1".to_owned();
    let place = WindowPlaceVm {
        url: url.clone(),
        origin: origin.clone(),
        fresh: true,
    };
    let sign_in = WindowSignInVm { url, origin };
    for printed in [format!("{place:?}"), format!("{sign_in:?}")] {
        assert!(!printed.contains("SENTINEL"), "{printed}");
    }
    let send = SendInput {
        thread_id: "t1".to_owned(),
        text: "SENTINEL-MESSAGE-BODY".to_owned(),
        command_id: "cmd-1".to_owned(),
        message_id: None,
    };
    let send_printed = format!("{send:?}");
    assert!(
        !send_printed.contains("SENTINEL-MESSAGE-BODY"),
        "{send_printed}"
    );
    assert!(send_printed.contains("cmd-1"), "{send_printed}");
    let transcribe = TranscribeInput {
        audio_pcm16_b64: "SENTINEL-AUDIO-B64".to_owned(),
        language: Some("pl".to_owned()),
    };
    let transcribe_printed = format!("{transcribe:?}");
    assert!(
        !transcribe_printed.contains("SENTINEL-AUDIO-B64"),
        "{transcribe_printed}"
    );
    let transcript = TranscriptTextVm {
        text: "SENTINEL-DICTATED-TEXT".to_owned(),
    };
    let transcript_printed = format!("{transcript:?}");
    assert!(
        !transcript_printed.contains("SENTINEL-DICTATED-TEXT"),
        "{transcript_printed}"
    );
}
