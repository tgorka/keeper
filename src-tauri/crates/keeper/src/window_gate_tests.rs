use super::*;

/// Every command registered on this target, from the modular domain dispatchers.
fn registered() -> Vec<String> {
    crate::commands::all_commands()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

/// The sensitive families the security review named, each as it is
/// registered: every one is refused to every window but `main`.
#[test]
fn every_sensitive_command_is_main_only() {
    let all = registered();
    assert!(all.len() > 300, "the command list was read: {}", all.len());
    let sensitive: Vec<&String> = all
        .iter()
        .filter(|name| {
            name.starts_with("wire_")
                || name.contains("approval")
                || name.ends_with("_decide")
                || name.starts_with("backup_")
                || name.contains("recovery")
                || name.starts_with("account_")
                || name.as_str() == "sign_out"
                || name.starts_with("provider_")
                || name.starts_with("files_delete")
                || name.starts_with("sync_write")
                || name.as_str() == "send_text"
                || (name.ends_with("_set") && !name.starts_with("notes_capture_"))
        })
        .collect();
    assert!(sensitive.len() > 40, "{sensitive:?}");
    for name in [
        "wire_settings_set",
        "agent_session_approval_decide",
        "backup_save_recovery_key",
        "account_sign_out",
        "sign_out",
        "provider_save",
        "files_delete",
        "sync_write_entry",
        "send_text",
        "telemetry_consent_set",
    ] {
        assert!(
            sensitive.iter().any(|s| s.as_str() == name),
            "{name} is registered"
        );
    }
    for name in sensitive {
        assert!(main_only(name), "{name}");
        assert!(admits("main", name), "{name}");
        for label in [
            "voice",
            "print-a1",
            "quick-capture",
            "quick-capture-7",
            "journey-0123456789abcdef",
        ] {
            assert!(!admits(label, name), "{label} {name}");
        }
        // D-53: the messages window is keeper's messenger, so it sends text;
        // that one command is the whole of the exception.
        assert_eq!(admits("messages", name), name == "send_text", "{name}");
    }
}

/// The capture window keeps what it uses: saving a note, its own lock and
/// placement.
#[test]
fn the_capture_window_keeps_its_own_commands() {
    for name in [
        "notes_capture_set_locked",
        "notes_capture_set_always_on_top",
        "notes_capture_close",
        "notes_save",
        "notes_set_fields",
        "notes_open",
        "notes_close",
        "notes_capture_draft",
        "notes_attach_pick",
    ] {
        assert!(!main_only(name), "{name}");
        assert!(admits("quick-capture", name), "{name}");
        assert!(admits("quick-capture-2", name), "{name}");
    }
    // What the note editor reaches beyond the capture flow fails closed there.
    for name in [
        // A host path the page names, copied into a vault it can read back.
        "notes_attach_sources",
        "notes_attachment_paste",
        "reveal_path",
        "notes_export",
        "sync_export_entry",
        "sync_open_entry",
        "recording_open_path",
        "recording_start",
        "recording_stop",
        "recording_remove",
        "transcription_models_fetch",
        "voices_person_delete",
        "voices_person_set_self",
        "sessions_file_rename",
        "notes_delete",
        "notes_vault_set_active",
        "notes_set_flag",
        "notes_reveal",
        "notes_rename",
    ] {
        assert!(!admits("quick-capture", name), "{name}");
    }
}

/// A journey window invokes exactly its allowlist, each registered; a
/// read the capture window may still invoke is refused to it.
#[test]
fn a_journey_window_invokes_only_its_allowlist() {
    let all = registered();
    let journey = crate::journey_window::journey_label("keeper://d/tgdrive/node/n");
    for name in JOURNEY_COMMANDS {
        assert!(all.iter().any(|n| n == name), "{name} is registered");
        assert!(admits(&journey, name), "{name}");
        assert!(!main_only(name), "{name}");
    }
    for name in all
        .iter()
        .filter(|n| !JOURNEY_COMMANDS.contains(&n.as_str()))
    {
        assert!(!admits(&journey, name), "{name}");
    }
    assert!(!admits(&journey, "notes_save"));
    assert!(!admits(&journey, "files_readonly_list"));
}

/// Every window that draws the map shows and changes the same flags (JP/AD-2);
/// what the device uses and which windows are open is keeper's app window's
/// alone (JP/AD-7).
#[test]
fn a_journey_window_has_the_flags_and_not_the_device() {
    let journey = crate::journey_window::journey_label("keeper://d/tgdrive/node/n");
    for name in [
        "journey_places_get",
        "journey_places_change",
        "journey_places_watch",
        "journey_history_get",
        "journey_history_change",
        "journey_history_watch",
    ] {
        assert!(admits("main", name), "{name}");
        assert!(admits(&journey, name), "{name}");
        assert!(!admits("quick-capture", name), "{name}");
    }
    let all = registered();
    for name in [
        "device_facts",
        "device_source",
        "device_source_sync",
        "device_source_automatic",
        "device_source_seen",
        "keeper_windows",
        "keeper_window_show",
    ] {
        assert!(all.iter().any(|n| n == name), "{name} is registered");
        assert!(admits("main", name), "{name}");
        for label in [&journey, "quick-capture", "voice", "print-a1"] {
            assert!(!admits(label, name), "{label} {name}");
        }
    }
}

/// What a node names outside keeper is opened from the windows that draw the map,
/// and from no other (D-89).
#[test]
fn only_the_windows_of_the_map_open_what_is_outside_keeper() {
    let journey = crate::journey_window::journey_label("keeper://d/tgdrive/node/n");
    for name in ["source_open", "source_ask_again"] {
        assert!(admits("main", name) && admits(&journey, name), "{name}");
        for label in ["messages", "quick-capture", "voice", "print-a1", "nobody"] {
            assert!(!admits(label, name), "{label} {name}");
        }
    }
}

/// The window of a file says where that is from and takes a person's choice
/// between its two texts, which writes neither (D-95). What the drives follow, and
/// a change of it, stay in keeper's app window.
#[test]
fn a_files_own_window_reads_its_origin_and_sends_a_choice() {
    let journey = crate::journey_window::journey_label("keeper://d/tgdrive/node/n");
    for name in ["connection_origin", "connection_keep"] {
        assert!(admits("main", name) && admits(&journey, name), "{name}");
        for label in ["messages", "quick-capture", "voice", "print-a1", "nobody"] {
            assert!(!admits(label, name), "{label} {name}");
        }
    }
    for name in [
        "connections_subscribe",
        "connection_change",
        "connection_sync_now",
    ] {
        assert!(!admits(&journey, name), "{name}");
    }
}

/// The gate is the handler: `lib.rs` wraps the one registration with it.
#[test]
fn the_one_registration_passes_the_gate() {
    let src = include_str!("lib.rs");
    assert_eq!(src.matches(".invoke_handler(").count(), 1);
    assert!(src.contains(".invoke_handler(window_gate::gated(commands::dispatch))"));
    let refused = serde_json::to_value(REFUSED).expect("json");
    assert_eq!(refused["code"], "REFUSED");
    assert_eq!(refused["reason"], "window_refused");
}

/// Security review H2: a journey window dispatches the `read` operations
/// of `app`, `link` and `graph`, the reads of `files` that say where a file is
/// and what the server says of a drive, and among the writes `graph.edit` and
/// what a person does with the drive's own files there — never a `decide`,
/// `secret` or `present`, and no other write; `main` dispatches all of them;
/// print, voice and quick capture none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_journey_window_dispatches_only_reads_and_a_persons_edits() {
    use keeper_runtime_api::Effect;

    let journey = crate::journey_window::journey_label(&keeper_link_api::node_link("tgdrive", "n"));
    let specs = keeper_app_api::OPERATIONS
        .iter()
        .chain(keeper_link_api::OPERATIONS)
        .chain(keeper_graph_api::OPERATIONS)
        .chain(keeper_accounts_api::catalogue::OPERATIONS)
        .chain(keeper_files_api::catalogue::OPERATIONS)
        .chain(keeper_a2ui_api::catalogue::OPERATIONS)
        .chain(keeper_companion_api::OPERATIONS)
        .chain(keeper_messages_api::OPERATIONS);
    let mut refused_effects = Vec::new();
    for spec in specs {
        // CO/AD-4, D-53: the companion window's two and a program's draft are no
        // webview's, `main` included.
        assert_eq!(
            admit_effect("main", spec.id, Some(spec.effect)).is_ok(),
            !keeper_companion_api::NATIVE_ONLY.contains(&spec.id)
                && spec.id != keeper_messages_api::DRAFT,
            "{}",
            spec.id
        );
        for other in ["voice", "print-a1", "quick-capture-2"] {
            assert!(
                admit_effect(other, spec.id, Some(spec.effect)).is_err(),
                "{other} {}",
                spec.id
            );
        }
        let module = spec.id.split_once('.').map_or(spec.id, |(m, _)| m);
        let expected = match spec.effect {
            // CV/AD-12, KB/AD-1: the live editing of the file it shows, by name.
            _ if spec.id.starts_with("files.live_") => true,
            // CO/AD-4: the detached Atlas reaches the companion by name.
            _ if module == keeper_companion_api::MODULE => {
                keeper_companion_api::DETACHED_ATLAS.contains(&spec.id)
            }
            Effect::Read => {
                DETACHED_READ_MODULES.contains(&module)
                    || [
                        "accounts.domains",
                        "files.compare",
                        "files.drives",
                        "files.get",
                        "files.ls",
                        "files.versions",
                    ]
                    .contains(&spec.id)
            }
            Effect::Write => [
                "files.copy",
                "files.delete",
                "files.mkdir",
                "files.move",
                "files.put",
                "files.restore",
                "graph.edit",
                "graph.edit_version",
            ]
            .contains(&spec.id),
            _ => false,
        };
        match admit_effect(&journey, spec.id, Some(spec.effect)) {
            Ok(()) => assert!(expected, "{} admitted", spec.id),
            Err(refused) => {
                assert!(!expected, "{} refused", spec.id);
                assert_eq!(refused.code, "REFUSED");
                assert_eq!(refused.reason, "core_window_refused");
                refused_effects.push(spec.effect);
            }
        }
    }
    for id in DETACHED_READS
        .iter()
        .chain(DETACHED_WRITES)
        .chain(DETACHED_LIVE)
    {
        assert!(
            keeper_graph_api::OPERATIONS
                .iter()
                .chain(keeper_files_api::catalogue::OPERATIONS)
                .chain(keeper_accounts_api::catalogue::OPERATIONS)
                .any(|spec| spec.id == *id),
            "{id} is an operation"
        );
    }
    // The catalogue holds each kind a journey window must not reach.
    for effect in [Effect::Write, Effect::Decide, Effect::Present] {
        assert!(refused_effects.contains(&effect), "{effect:?}");
    }
    // The removal of old versions, which nothing undoes, is keeper's app window's
    // alone: no other window starts it (D-97).
    let start = keeper_files_api::catalogue::OPERATIONS
        .iter()
        .find(|spec| spec.id == "files.start_removal")
        .expect("files.start_removal");
    assert!(admit_effect("main", start.id, Some(start.effect)).is_ok());
    for label in [
        journey.as_str(),
        crate::messages_window::LABEL,
        "voice",
        "print-a1",
        "quick-capture",
        "companion",
    ] {
        assert!(
            admit_effect(label, start.id, Some(start.effect)).is_err(),
            "{label}"
        );
    }
    let edit = keeper_graph_api::OPERATIONS
        .iter()
        .find(|spec| spec.id == "graph.edit")
        .expect("graph.edit");
    assert!(admit_effect(&journey, edit.id, Some(edit.effect)).is_ok());
}

/// E01-REQ-02 (story companion E01 S1, CO/AD-4): what the companion window's
/// native opener asks is refused to `main`, a journey window and an unknown
/// label alike, before `main`'s exemption, and answers no command; the way
/// past that leads to nothing else; the detached Atlas dispatches exactly
/// status, threads, next, organize and save, whatever effect a catalogue lists
/// for them (or none), and every other companion operation is refused to it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_companion_window_is_no_webviews_and_the_atlas_is_admitted_by_name() {
    use keeper_runtime_api::Effect;

    let journey = "journey-0123456789abcdef";
    for id in keeper_companion_api::NATIVE_ONLY {
        for label in ["main", journey, "voice", "print-a1", "companion", "nobody"] {
            for effect in [
                Some(Effect::Secret),
                Some(Effect::Read),
                Some(Effect::Decide),
                None,
            ] {
                let refused = admit_effect(label, id, effect).expect_err(id);
                assert_eq!(refused.code, "REFUSED", "{label}");
                assert_eq!(refused.reason, "core_window_refused", "{label}");
            }
        }
        assert!(admit_person_call(id).is_err(), "{id}");
        assert!(admit_native_call(id).is_ok(), "{id}");
    }
    for spec in keeper_companion_api::OPERATIONS {
        let native = keeper_companion_api::NATIVE_ONLY.contains(&spec.id);
        assert_eq!(admit_native_call(spec.id).is_ok(), native, "{}", spec.id);
    }
    assert!(admit_native_call("wire.settings_set").is_err());
    let admitted: Vec<&str> = keeper_companion_api::OPERATIONS
        .iter()
        .filter(|spec| admit_effect(journey, spec.id, Some(spec.effect)).is_ok())
        .map(|spec| spec.id)
        .collect();
    assert_eq!(
        admitted,
        [
            "companion.status",
            "companion.threads",
            "companion.next",
            "companion.organize",
            "companion.save",
            "companion.transcript",
            "companion.send",
            "companion.stop",
            "companion.speech_status",
            "companion.transcribe",
            "companion.workflows",
            "companion.workflow_answer",
            "companion.workflow_cancel",
            "companion.workflow_start",
        ]
    );
    for id in keeper_companion_api::DETACHED_ATLAS {
        assert!(admit_effect(journey, id, None).is_ok(), "{id}");
    }
    for id in [
        "companion.connect",
        "companion.keep",
        "companion.settings",
        "companion.other_machines",
        "companion.neighbours",
        "companion.about_node",
        "companion.nope",
    ] {
        assert!(
            admit_effect(journey, id, Some(Effect::Read)).is_err(),
            "{id}"
        );
        assert!(
            admit_effect("main", id, Some(Effect::Decide)).is_ok(),
            "{id}"
        );
    }
    // Story 3.3 & 3.4: `companion.neighbours` and `companion.about_node` are
    // `Effect::Secret`, main-window-only, and refused to detached Atlas and
    // every non-main window class.
    for id in [
        keeper_companion_api::NEIGHBOURS,
        keeper_companion_api::ABOUT_NODE,
    ] {
        assert!(
            admit_effect("main", id, Some(Effect::Secret)).is_ok(),
            "{id}"
        );
        assert!(admit_person_call(id).is_ok(), "{id}");
        assert!(admit_native_call(id).is_err(), "{id}");
        for label in [
            journey,
            "messages",
            "quick-capture",
            "voice",
            "print-a1",
            "companion",
            "nobody",
        ] {
            assert!(
                admit_effect(label, id, Some(Effect::Secret)).is_err(),
                "{label} {id}"
            );
        }
    }
}

/// E05-REQ-08 (Companion E05 S1, D-53): each messages operation, and the four
/// reads, from each window. A program's draft is no window's, whatever effect a
/// catalogue lists for it; the person's three are the main window's, and the
/// messages window has the two that read; the detached Atlas, quick capture and a label keeper does not build
/// reach none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_messages_operations_are_the_persons_two_windows() {
    use keeper_messages_api::{DRAFT, DRAFTS, NEXT, SETTLE};
    use keeper_runtime_api::Effect;

    const LABELS: [&str; 7] = [
        "main",
        "messages",
        "journey-0123456789abcdef",
        "quick-capture",
        "voice",
        "print-a1",
        "nobody",
    ];
    let effects = [
        Some(Effect::Read),
        Some(Effect::Write),
        Some(Effect::Decide),
        Some(Effect::Secret),
        None,
    ];
    for label in LABELS {
        for effect in effects {
            for id in [DRAFTS, NEXT, SETTLE] {
                // Sent and discarded in Approvals alone, which the main window has.
                let its = label == "main" || (label == "messages" && id != SETTLE);
                assert_eq!(admit_effect(label, id, effect).is_ok(), its, "{label} {id}");
            }
            for id in [DRAFT, "messages.nope", "messages"] {
                let refused = admit_effect(label, id, effect).expect_err(id);
                assert_eq!(refused.reason, "core_window_refused", "{label} {id}");
            }
        }
    }
    // Of every other module the messages window dispatches four reads.
    let specs = keeper_app_api::OPERATIONS
        .iter()
        .chain(keeper_link_api::OPERATIONS)
        .chain(keeper_graph_api::OPERATIONS)
        .chain(keeper_files_api::catalogue::OPERATIONS)
        .chain(keeper_a2ui_api::catalogue::OPERATIONS)
        .chain(keeper_companion_api::OPERATIONS)
        .chain(keeper_messages_api::OPERATIONS);
    let mut admitted: Vec<&str> = specs
        .filter(|spec| admit_effect("messages", spec.id, Some(spec.effect)).is_ok())
        .map(|spec| spec.id)
        .collect();
    admitted.sort_unstable();
    assert_eq!(
        admitted,
        [
            "app.domains",
            "files.ls",
            "graph.cypher",
            "graph.view_node",
            DRAFTS,
            NEXT,
        ]
    );
    // A read that became anything else is refused, and so is one no catalogue lists.
    for id in MESSAGES_OPERATIONS {
        assert!(
            admit_effect("messages", id, Some(Effect::Write)).is_err(),
            "{id}"
        );
        assert!(admit_effect("messages", id, None).is_err(), "{id}");
    }
}

/// E05-REQ-08: the messenger's commands beside the companion, from each window:
/// opening the messages window, making a group room, a person's rooms, a
/// session's links and who reads their drive are the main window's; a room, its drafts, its thread and its
/// people both windows'; the detached Atlas has none.
#[test]
fn the_messengers_commands_are_the_windows_the_contract_names() {
    let all = registered();
    let both = [
        "rooms_at",
        "room_uris",
        "conversation_room",
        "room_drafts_subscribe",
        "attachment_pick",
        "thread_subscribe",
        "room_people",
        "room_person_remove",
        "room_rename",
    ];
    let mains = [
        "messages_open",
        "room_create",
        "people_rooms",
        "session_links_edit",
        "drive_readers",
        "drive_readers_agree",
    ];
    for name in both.iter().chain(&mains) {
        assert!(all.iter().any(|n| n == name), "{name} is registered");
        assert!(admits("main", name), "{name}");
        assert_eq!(admits("messages", name), both.contains(name), "{name}");
        for label in [
            "journey-0123456789abcdef",
            "quick-capture",
            "voice",
            "nobody",
        ] {
            assert!(!admits(label, name), "{label} {name}");
        }
    }
    // The messages window's own, by which it hears keeper and closes itself.
    for name in [
        "messages_ready",
        "messages_close_heard",
        "messages_leaving",
        "messages_close",
    ] {
        assert!(all.iter().any(|n| n == name), "{name} is registered");
        assert!(admits("messages", name), "{name}");
        assert!(!admits("journey-0123456789abcdef", name), "{name}");
    }
    // What the main window keeps one of, and what is not a chat's. Every account's
    // unsent text is among them: a room's own window hears that room's alone.
    for name in [
        "inbox_subscribe",
        "bridge_subscribe_health",
        "draft_mirror_subscribe",
        "draft_mirror_unsubscribe",
        "sign_out",
        "approve_draft",
        "list_pending_drafts",
        "files_readonly_get",
        "notes_open",
    ] {
        assert!(all.iter().any(|n| n == name), "{name} is registered");
        assert!(!admits("messages", name), "{name}");
    }
}

/// A journey window sends the bytes it holds, never a path of this device for
/// keeper to read; keeper's own window may name one.
#[test]
fn a_journey_window_names_no_file_of_this_device() {
    let journey = "journey-0123456789abcdef";
    let inline = serde_json::json!({"entry": "e", "content": "aGk="});
    let named = serde_json::json!({"entry": "e", "file": "/etc/passwd"});
    assert!(admit_input(journey, "files.put", &inline).is_ok());
    assert!(admit_input(journey, "files.put", &named).is_err());
    assert!(admit_input("main", "files.put", &named).is_ok());
    let read = serde_json::json!({"entry": "e", "out": null});
    let copied = serde_json::json!({"entry": "e", "out": "/home/someone/.profile"});
    assert!(admit_input(journey, "files.get", &read).is_ok());
    assert!(admit_input(journey, "files.get", &copied).is_err());
    assert!(admit_input("main", "files.get", &copied).is_ok());
}

/// An operation no catalogue lists, or one whose effect this build does not
/// know, is refused to every window but `main`: fail closed (D2.3 merge).
#[test]
fn an_unlisted_operation_is_refused_to_every_window_but_main() {
    let journey = "journey-0123456789abcdef";
    assert!(admit_effect(journey, "graph.no_such_operation", None).is_err());
    assert!(admit_effect(journey, "graph.river", effect_named("frobnicate")).is_err());
    assert!(admit_effect("main", "graph.no_such_operation", None).is_ok());
    for (name, effect) in [
        ("read", Effect::Read),
        ("present", Effect::Present),
        ("write", Effect::Write),
        ("decide", Effect::Decide),
        ("secret", Effect::Secret),
    ] {
        assert_eq!(effect_named(name), Some(effect));
    }
    assert_eq!(effect_named("Read"), None);
}

/// Security re-check M2: every window but `main` invokes its own allowlist
/// only — each listed command registered, none of a main-only family, the
/// lists sorted and without repeats — and a label keeper does not build
/// invokes nothing.
#[test]
fn every_window_but_main_invokes_only_its_allowlist() {
    let all = registered();
    let lists: [(&str, &[&str]); 5] = [
        ("journey-0123456789abcdef", JOURNEY_COMMANDS),
        ("messages", MESSAGES_COMMANDS),
        ("print-a1b2", PRINT_COMMANDS),
        ("voice", VOICE_COMMANDS),
        ("quick-capture", CAPTURE_COMMANDS),
    ];
    for (label, list) in lists {
        assert_eq!(allowlist(label), list, "{label}");
        let mut sorted = list.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        if label != "journey-0123456789abcdef" {
            assert_eq!(sorted, list, "{label} is sorted and unique");
        }
        for name in list {
            assert!(
                all.iter().any(|n| n == name),
                "{label}: {name} is registered"
            );
            let excepted = label == "messages" && *name == MESSAGES_SENDS;
            assert_eq!(main_only(name), excepted, "{label}: {name}");
            assert!(admits(label, name), "{label}: {name}");
        }
        for name in all.iter().filter(|n| !list.contains(&n.as_str())) {
            assert!(!admits(label, name), "{label}: {name}");
        }
    }
    assert!(VOICE_COMMANDS.is_empty());
    assert_eq!(PRINT_COMMANDS, ["frontend_error_report", "sync_read_text"]);
    assert_eq!(allowlist("quick-capture-3"), CAPTURE_COMMANDS);
    for label in [
        "",
        "mainx",
        "Main",
        "settings",
        "journey-xyz",
        "voice-2",
        "printer",
        "messages-2",
        "Messages",
        "messages ",
    ] {
        assert!(allowlist(label).is_empty(), "{label}");
        for name in &all {
            assert!(!admits(label, name), "{label}: {name}");
        }
    }
}

/// The companion window (CO/AD-8, E01-REQ-13) shows the companion server's
/// own page: every command `lib.rs` registers is refused to its label, and no
/// window class's list is its.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_companion_window_invokes_no_command() {
    let label = crate::companion_window::LABEL;
    assert!(allowlist(label).is_empty());
    assert!(!crate::core_ipc::is_core_window(label));
    let all = registered();
    assert!(all.len() > 100, "the registration was read: {}", all.len());
    for name in &all {
        assert!(!admits(label, name), "{name}");
    }
    for id in keeper_companion_api::OPERATIONS.iter().map(|spec| spec.id) {
        assert!(admit_effect(label, id, None).is_err(), "{id}");
    }
}

/// Whether `pattern` (a capability's window or webview glob: `*` any run, `?`
/// one character) matches `label`.
fn glob(pattern: &str, label: &str) -> bool {
    fn at(p: &[u8], l: &[u8]) -> bool {
        match (p.first(), l.first()) {
            (None, None) => true,
            (Some(b'*'), _) => at(&p[1..], l) || (!l.is_empty() && at(p, &l[1..])),
            (Some(b'?'), Some(_)) => at(&p[1..], &l[1..]),
            (Some(a), Some(b)) if a == b => at(&p[1..], &l[1..]),
            _ => false,
        }
    }
    at(pattern.as_bytes(), label.as_bytes())
}

/// No capability file names the companion window, by name or by glob, and
/// none opens keeper to a remote page (`remote`): Tauri's own permissions
/// give its page nothing either.
#[test]
fn no_capability_reaches_the_companion_window() {
    assert!(glob("journey-*", "journey-0123"));
    assert!(glob("*", "companion") && glob("c?mpanion", "companion"));
    assert!(!glob("journey-*", "companion") && !glob("companion-*", "companion"));

    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("capabilities");
    let mut files = 0;
    for entry in std::fs::read_dir(&dir).expect("capabilities") {
        let path = entry.expect("an entry").path();
        let text = std::fs::read_to_string(&path).expect("read");
        let capability: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        files += 1;
        assert!(capability.get("remote").is_none(), "{path:?} has remote");
        for key in ["windows", "webviews"] {
            for pattern in capability[key].as_array().into_iter().flatten() {
                let pattern = pattern.as_str().expect("a label");
                assert!(!glob(pattern, "companion"), "{path:?}: {pattern}");
            }
        }
        assert!(
            capability["windows"].is_array(),
            "{path:?} is window-scoped"
        );
    }
    assert!(files >= 6, "{files}");
}

/// E02-REQ-26: when the window lock gate is closed, ONLY `LOCKED_COMMANDS`
/// (`lock_state_get`, `lock_window_unlock`) are admitted on `main`, and EVERY
/// other registered command on `main` and EVERY command on every non-main
/// window is refused with `WINDOW_LOCKED`.
#[test]
fn locked_window_refuses_every_command_except_lock_gate_on_main() {
    let all = registered();
    for &cmd in LOCKED_COMMANDS {
        assert!(all.iter().any(|n| n == cmd), "{cmd} is registered");
        assert!(admits_when_locked("main", cmd), "main {cmd}");
        for label in [
            "journey-0123456789abcdef",
            "messages",
            "quick-capture",
            "voice",
            "print-a1",
            "unlock",
            "companion",
        ] {
            assert!(!admits_when_locked(label, cmd), "{label} {cmd}");
        }
    }
    for name in all
        .iter()
        .filter(|n| !LOCKED_COMMANDS.contains(&n.as_str()))
    {
        assert!(
            !admits_when_locked("main", name),
            "main {name} refused while locked"
        );
        assert!(
            !admits_when_locked("journey-0123456789abcdef", name),
            "journey {name} refused while locked"
        );
    }
    let refused = serde_json::to_value(WINDOW_LOCKED).expect("json");
    assert_eq!(refused["code"], "REFUSED");
    assert_eq!(refused["reason"], "window_locked");

    // Exercise the live `check_gate` lock check (`window_lock::is_locked()` -> M5).
    struct ResetLock;
    impl Drop for ResetLock {
        fn drop(&mut self) {
            crate::window_lock::set_locked(false, None);
        }
    }
    let _reset = ResetLock;
    crate::window_lock::set_locked(
        true,
        Some(crate::window_lock::WindowLockReason::StartedLocked),
    );
    assert!(check_gate("main", "lock_state_get").is_ok());
    assert!(check_gate("main", "lock_window_unlock").is_ok());
    let err = check_gate("main", "app_ping").expect_err("app_ping must be refused while locked");
    assert_eq!(err.reason, "window_locked");
    let err = check_gate("journey-0123456789abcdef", "lock_state_get")
        .expect_err("non-main window must be refused while locked");
    assert_eq!(err.reason, "window_locked");
}
