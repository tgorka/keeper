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
        (OTHER_MACHINES, Effect::Decide),
        (SETTINGS, Effect::Secret),
        (WINDOW, Effect::Secret),
        (WINDOW_SIGN_IN, Effect::Secret),
        (NEEDS, Effect::Secret),
        (NEIGHBOURS, Effect::Secret),
        (ABOUT_NODE, Effect::Secret),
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
        NEIGHBOURS,
        ABOUT_NODE,
        SETTINGS,
        OTHER_MACHINES,
        CONNECT,
        DISCONNECT,
        KEEP,
    ] {
        assert!(!DETACHED_ATLAS.contains(&id), "{id}");
    }
    assert!(!NATIVE_ONLY.contains(&NEIGHBOURS));
    assert!(!NATIVE_ONLY.contains(&ABOUT_NODE));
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

/// AA/AD-11: what the person's other machines are called is told to their windows
/// alone: no operation a door reaches answers it.
#[test]
fn a_machines_name_leaves_through_no_door() {
    let mut told = Vec::new();
    for spec in OPERATIONS {
        let answer = (spec.output)().to_value().to_string();
        if answer.contains("LinkedMachineVm") || answer.contains("ThreadMachineVm") {
            assert_eq!(spec.effect, Effect::Secret, "{}", spec.id);
            told.push(spec.id);
        }
    }
    assert_eq!(told, [THREADS, NEXT]);
}

/// Each way a machine gives no list has a sentence of its own that names it and
/// guesses nothing.
#[test]
fn a_machine_that_gives_no_list_says_why() {
    assert_eq!(machine_sentence(MachineState::Answers, "birch"), None);
    let mut said = BTreeSet::new();
    for state in [
        MachineState::Silent,
        MachineState::Expired,
        MachineState::Refused,
        MachineState::TooOld,
    ] {
        let sentence = machine_sentence(state, "birch").expect("a sentence");
        assert!(sentence.contains("birch"), "{sentence}");
        assert!(sentence.ends_with('.'), "{sentence}");
        // The server cannot tell it from switched off, or moved.
        assert!(!sentence.contains("asleep"), "{sentence}");
        let nameless = machine_sentence(state, " ").expect("a sentence");
        assert!(nameless.contains("inked machine"), "{nameless}");
        assert!(said.insert(sentence));
    }
}

/// That machines are left out is said where there are any, whatever the reason.
#[test]
fn a_list_without_the_other_machines_says_so() {
    use OtherMachinesAccess::{Off, On, TakenBack, Unknown};
    assert_eq!(others_sentence(Off, false, 0), None);
    assert_eq!(others_sentence(On, false, 0), None);
    let one = others_sentence(Off, false, 1).expect("one");
    assert!(one.contains("1 other machine are"), "{one}");
    let two = others_sentence(Off, false, 2).expect("two");
    assert!(two.contains("2 other machines"), "{two}");
    assert!(others_sentence(TakenBack, false, 0).is_some());
    assert!(others_sentence(On, true, 0).is_some());
    // Not "off": it may hold, and can be given back.
    let unsure = others_sentence(Unknown, false, 0).expect("a sentence");
    assert!(unsure.contains("could not check"), "{unsure}");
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
    assert!(serde_json::from_value::<NeighboursInput>(
        json!({"environmentId": "e", "threadId": "t", "root": "/tmp"})
    )
    .is_err());
    assert!(serde_json::from_value::<AboutNodeInput>(json!({
        "server": "https://sync.example",
        "domain": "work",
        "nodeId": "01JNODE0000000000000000001",
        "limit": 10
    }))
    .is_err());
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
        environment_id: None,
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
    let node = NeighbourNodeVm {
        server: "https://sync.example".to_owned(),
        domain: "work".to_owned(),
        node_id: "n1".to_owned(),
        title: "SENTINEL-TITLE".to_owned(),
        kind: NeighbourNodeKind::Changed,
    };
    let neighbours = CompanionNeighboursVm {
        nodes: vec![node.clone()],
        pulls: vec![NeighbourPullVm {
            repository: "owner/repo".to_owned(),
            number: 42,
        }],
        partial: false,
    };
    for printed in [format!("{node:?}"), format!("{neighbours:?}")] {
        assert!(!printed.contains("SENTINEL-TITLE"), "{printed}");
    }
    let about_input = AboutNodeInput {
        server: "https://SENTINEL-SERVER.example".to_owned(),
        domain: "SENTINEL-DOMAIN".to_owned(),
        node_id: "SENTINEL-NODE".to_owned(),
    };
    let input_debug = format!("{about_input:?}");
    for canary in ["SENTINEL-SERVER", "SENTINEL-DOMAIN", "SENTINEL-NODE"] {
        assert!(!input_debug.contains(canary), "{input_debug}");
    }
    let about_row = AboutRowVm {
        environment_id: "SENTINEL-ENV".to_owned(),
        project_id: "SENTINEL-PROJECT".to_owned(),
        thread_id: "SENTINEL-THREAD".to_owned(),
        title: "SENTINEL-ABOUT-TITLE".to_owned(),
        relation: AboutRelation::About,
        saved_node_id: Some("SENTINEL-SAVED-NODE".to_owned()),
        live: Some(AboutLiveVm {
            state: ThreadState::NeedsYou,
            needs: Some(ThreadNeeds::Approval),
            updated_at_ms: 1_766_400_100_000,
        }),
    };
    let about_vm = AboutNodeVm {
        rows: vec![about_row.clone()],
        partial: true,
        revision: 7,
        drives_revision: 3,
    };
    for printed in [format!("{about_row:?}"), format!("{about_vm:?}")] {
        for canary in [
            "SENTINEL-ENV",
            "SENTINEL-PROJECT",
            "SENTINEL-THREAD",
            "SENTINEL-ABOUT-TITLE",
            "SENTINEL-SAVED-NODE",
        ] {
            assert!(!printed.contains(canary), "{printed}");
        }
    }
}

/// Story 3.4: `companion.about_node` serializes with exact camelCase/snake_case
/// wire shapes, declares `Kind::Query` / `Effect::Secret`, and exports stable
/// reason constants.
#[test]
fn about_node_wire_contract_and_schema() {
    assert_eq!(ABOUT_NODE, "companion.about_node");
    assert_eq!(ABOUT_NODE_UNAVAILABLE, "about_node_unavailable");
    assert_eq!(ABOUT_TIMEOUT, "about_timeout");

    let spec = OPERATIONS
        .iter()
        .find(|spec| spec.id == ABOUT_NODE)
        .expect("companion.about_node declared");
    assert_eq!(spec.kind, Kind::Query);
    assert_eq!(spec.effect, Effect::Secret);

    let input: AboutNodeInput = serde_json::from_value(json!({
        "server": "https://sync.example",
        "domain": "harbor",
        "nodeId": "01JNODE0000000000000000001"
    }))
    .expect("valid input");
    assert_eq!(
        serde_json::to_value(&input).expect("json"),
        json!({
            "server": "https://sync.example",
            "domain": "harbor",
            "nodeId": "01JNODE0000000000000000001"
        })
    );

    assert_eq!(
        serde_json::to_value(AboutRelation::About).expect("json"),
        json!("about")
    );
    assert_eq!(
        serde_json::to_value(AboutRelation::LinksHere).expect("json"),
        json!("links_here")
    );

    let vm = AboutNodeVm {
        rows: vec![
            AboutRowVm {
                environment_id: "env-1".to_owned(),
                project_id: "proj-1".to_owned(),
                thread_id: "thread-1".to_owned(),
                title: "Tide tables".to_owned(),
                relation: AboutRelation::About,
                saved_node_id: None,
                live: Some(AboutLiveVm {
                    state: ThreadState::Working,
                    needs: None,
                    updated_at_ms: 42,
                }),
            },
            AboutRowVm {
                environment_id: "env-2".to_owned(),
                project_id: "proj-2".to_owned(),
                thread_id: "thread-2".to_owned(),
                title: "Saved log".to_owned(),
                relation: AboutRelation::LinksHere,
                saved_node_id: Some("01JSAVED000000000000000002".to_owned()),
                live: None,
            },
        ],
        partial: false,
        revision: 12,
        drives_revision: 5,
    };
    let encoded = serde_json::to_value(&vm).expect("json");
    assert_eq!(
        encoded,
        json!({
            "rows": [
                {
                    "environmentId": "env-1",
                    "projectId": "proj-1",
                    "threadId": "thread-1",
                    "title": "Tide tables",
                    "relation": "about",
                    "savedNodeId": null,
                    "live": {
                        "state": "working",
                        "needs": null,
                        "updatedAtMs": 42
                    }
                },
                {
                    "environmentId": "env-2",
                    "projectId": "proj-2",
                    "threadId": "thread-2",
                    "title": "Saved log",
                    "relation": "links_here",
                    "savedNodeId": "01JSAVED000000000000000002",
                    "live": null
                }
            ],
            "partial": false,
            "revision": 12,
            "drivesRevision": 5
        })
    );
    let roundtrip: AboutNodeVm = serde_json::from_value(encoded).expect("roundtrip");
    assert_eq!(roundtrip, vm);
}
