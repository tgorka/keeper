//! Unit tests for `AppState`, platform ports, slots, headers, manifest/version
//! checks, and the `CoreError -> IpcError` mapping.

#[cfg(desktop)]
use std::path::Path;
use std::sync::{Arc, Mutex};

use keeper_core::egress::EGRESS_UPDATE_ENDPOINT;
use keeper_core::error::{
    AccountError, AuthError, BackupError, CoreError, PlatformError, SendError, SignalError,
    TimelineError, VerificationError,
};
#[cfg(desktop)]
use keeper_core::platform::Platform;
use keeper_core::vm::{IpcErrorCode, NavState};

use super::super::settings_platform::build_commit;
use super::super::state::{
    decode_header, now_ms, required_header, slot_get, slot_set, slot_take, to_ipc_error,
};
#[cfg(desktop)]
use super::super::state::{held_here, DesktopPlatform};

#[test]
fn now_ms_is_positive() {
    assert!(now_ms() > 0);
}

#[test]
fn build_commit_names_the_build() {
    assert!(!build_commit().is_empty());
}

/// desktop port is an honest no-op that returns `Ok(())` for any path (even one
/// that does not exist) and never fails a store-creation site.
#[cfg(desktop)]
#[test]
fn desktop_exclude_from_backup_is_a_noop_ok() {
    let platform = DesktopPlatform;
    assert!(platform
        .exclude_from_backup(Path::new("/nonexistent/keeper-test-path"))
        .is_ok());
    assert!(platform.exclude_from_backup(&std::env::temp_dir()).is_ok());
}

/// Story 14.4: the `nav_state` slot round-trips through the same helpers the
/// `nav_state_set`/`nav_state_get`/`nav_state_clear` commands delegate to —
/// set stores, get reads WITHOUT consuming, clear (take) empties.
#[test]
fn nav_state_slot_set_get_clear_round_trip() {
    let slot: Mutex<Option<NavState>> = Mutex::new(None);
    assert_eq!(slot_get(&slot), None, "cold launch: no stored nav");

    let nav = NavState {
        account_id: "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
        room_id: "!room:example.org".to_owned(),
        detail_open: true,
    };
    slot_set(&slot, nav.clone());
    assert_eq!(slot_get(&slot), Some(nav.clone()));
    // `get` is a read, not a take — a second read still sees the value
    // (StrictMode-safe: a re-run can never consume it out from under a sibling).
    assert_eq!(slot_get(&slot), Some(nav.clone()));

    // A re-set overwrites (the reporter pushes the latest level).
    let updated = NavState {
        detail_open: false,
        ..nav
    };
    slot_set(&slot, updated.clone());
    assert_eq!(slot_get(&slot), Some(updated.clone()));

    // Clear (take) consumes; clearing again is an idempotent no-op.
    assert_eq!(slot_take(&slot), Some(updated));
    assert_eq!(slot_get(&slot), None);
    assert_eq!(slot_take(&slot), None);
}

/// Story 14.4: the slot helpers recover a poisoned lock instead of panicking —
/// a resume/nav concern must never take the app down.
#[test]
fn nav_state_slot_recovers_a_poisoned_lock() {
    let slot: Arc<Mutex<Option<NavState>>> = Arc::new(Mutex::new(Some(NavState {
        account_id: "acct".to_owned(),
        room_id: "!r:example.org".to_owned(),
        detail_open: false,
    })));
    // Poison the lock by panicking while holding it on another thread.
    let poisoner = slot.clone();
    let _ = std::thread::spawn(move || {
        let _guard = poisoner.lock();
        panic!("poison the slot lock");
    })
    .join();
    assert!(slot.is_poisoned(), "the lock should be poisoned");
    assert_eq!(
        slot_get(&slot).map(|nav| nav.room_id),
        Some("!r:example.org".to_owned()),
        "a poisoned slot still reads its stored value"
    );
    assert!(slot_take(&slot).is_some());
    assert_eq!(slot_get(&slot), None);
}

/// Egress honesty guard (Story 11.2, NFR-11): the About surface shows
/// `EGRESS_UPDATE_ENDPOINT`, but the updater actually checks the URL in
/// `tauri.conf.json` `plugins.updater.endpoints`. If these two literals drift, the
/// egress list would disclose a destination the app no longer contacts — the exact
/// dishonesty this story prevents. Fail the build the moment they diverge.
/// A phone discloses its release check instead; that it reads the same
/// repository the updater publishes to is guarded in keeper-core
/// (`egress::tests::the_release_check_reads_the_repository_the_updater_publishes_to`),
/// where it runs on every host.
#[test]
fn egress_update_endpoint_matches_tauri_conf() {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../../../tauri.conf.json"))
        .expect("tauri.conf.json parses as JSON");
    let endpoints = conf["plugins"]["updater"]["endpoints"]
        .as_array()
        .expect("plugins.updater.endpoints is an array");
    assert!(
        endpoints
            .iter()
            .any(|e| e.as_str() == Some(EGRESS_UPDATE_ENDPOINT)),
        "EGRESS_UPDATE_ENDPOINT ({EGRESS_UPDATE_ENDPOINT}) must appear in \
             tauri.conf.json plugins.updater.endpoints ({endpoints:?}) — keep the egress \
             list and the updater config in sync"
    );
}

/// Tauri's `invoke_handler` ASSIGNS the handler it is given
/// (`self.invoke_handler = Box::new(handler)`) — it does not accumulate. A
/// second registration therefore silently discards every command the first
/// one carried, and nothing warns: the build is clean, the app launches, and
/// each discarded command answers "Command <name> not found" at runtime.
///
/// v0.4.0-v0.4.2 shipped exactly that. Folder sync's desktop-only commands
/// were registered in a second pass (because `generate_handler!` takes a flat
/// literal that cannot hold a `#[cfg]` entry), leaving the desktop build with
/// nine reachable commands and no account restore, no capability probe, no
/// recording and no bridges. Platform-conditional command sets must be spliced
/// into the single list — see `keeper_with_commands!` in `lib.rs`.
#[test]
fn exactly_one_invoke_handler_is_registered() {
    let src = include_str!("../../lib.rs");
    let registrations = src.matches(".invoke_handler(").count();
    assert_eq!(
        registrations, 1,
        "lib.rs registers the IPC handler {registrations} times; every call after \
             the first discards the commands registered before it, so all but the last \
             list becomes unreachable at runtime"
    );
}

/// The shipped app's version is whatever `tauri.conf.json` says — the bundle's
/// `CFBundleShortVersionString` and the updater's version comparison both come
/// from it, NOT from Cargo or npm metadata. So a release that bumps the crate
/// and `package.json` but forgets this file publishes artifacts named for the
/// new version containing an app that still reports the old one, and the
/// updater then offers that "new" version to a machine that just installed it,
/// forever. Exactly that shipped as v0.4.0. Pin the three together here.
#[test]
fn app_version_matches_crate_and_package_manifests() {
    let conf: serde_json::Value = serde_json::from_str(include_str!("../../../tauri.conf.json"))
        .expect("tauri.conf.json parses as JSON");
    let app = conf["version"].as_str().expect("tauri.conf.json version");
    assert_eq!(
        app,
        env!("CARGO_PKG_VERSION"),
        "tauri.conf.json version must match the crate version — the bundle and the \
             updater read the former, release asset names the latter"
    );

    let pkg: serde_json::Value =
        serde_json::from_str(include_str!("../../../../../../package.json"))
            .expect("package.json parses as JSON");
    let pkg = pkg["version"].as_str().expect("package.json version");
    assert_eq!(
        app, pkg,
        "package.json version must match the shipped app version"
    );
}

#[test]
fn unsupported_core_error_maps_to_unsupported_code() {
    let ipc = to_ipc_error(CoreError::Unsupported("nope".to_owned()));
    assert_eq!(ipc.code, IpcErrorCode::Unsupported);
    assert!(!ipc.retriable);
    assert_eq!(ipc.account_id, None);
}

#[test]
fn dir_unavailable_maps_to_internal_code() {
    let ipc = to_ipc_error(CoreError::Platform(PlatformError::DirUnavailable(
        "x".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::Internal);
}

#[cfg(desktop)]
#[test]
fn desktop_platform_data_dir_is_wired() {
    let p = DesktopPlatform;
    let dir = p
        .data_dir()
        .expect("data_dir should resolve on the test host");
    assert!(dir.ends_with("dev.tgorka.keeper"));
}

/// D-102: beside keeper's background service, which refreshes the
/// account's session too, the window never answers it from memory;
/// alone, and for every other secret, the OS is asked once.
#[cfg(desktop)]
#[test]
fn the_accounts_session_is_not_held_beside_the_service() {
    assert!(!held_here("account/acme/session", true));
    assert!(!held_here("account/acme/forge", true));
    assert!(held_here("account/acme/session", false));
    assert!(held_here("session/01H", true));
}

/// The same through the platform itself, over the debug build's file of
/// secrets (nextest runs each test in a process of its own): what the
/// service stored is what the window's next read answers.
#[cfg(all(debug_assertions, any(target_os = "linux", target_os = "macos")))]
#[test]
fn the_window_reads_the_session_the_service_has_just_stored() {
    if !cfg!(target_os = "linux") {
        // Elsewhere the window has no such store.
        return;
    }
    let dir = tempfile::tempdir().expect("dir");
    let file = dir.path().join("secrets.json");
    let stored = |session: &str| {
        let secrets = serde_json::json!({"account/acme/session": session, "other": session});
        std::fs::write(&file, secrets.to_string()).expect("write");
    };
    stored("first");
    std::env::set_var(keeper_daemon::secrets::TEST_SECRETS_VAR, &file);
    crate::shell_mode::act_as_shell_for_test();
    let read = |key: &str| DesktopPlatform.keychain_get(key).expect("read");
    assert_eq!(read("account/acme/session").as_deref(), Some("first"));
    assert_eq!(read("other").as_deref(), Some("first"));
    stored("second");
    assert_eq!(read("account/acme/session").as_deref(), Some("second"));
    assert_eq!(read("other").as_deref(), Some("first"), "held, as ever");
}

#[test]
fn keychain_error_maps_to_internal_code() {
    let ipc = to_ipc_error(CoreError::Platform(PlatformError::Keychain(
        "boom".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::Internal);
    assert!(!ipc.retriable);
}

#[test]
fn auth_server_unreachable_maps_to_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::ServerUnreachable(
        "x".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::ServerUnreachable);
    assert!(ipc.retriable, "unreachable server should be retriable");
}

/// A homeserver that did not answer is its own code, retriable, and its
/// message is the sentence naming the server — rendered as written.
#[test]
fn auth_no_answer_maps_to_retriable_code_with_the_sentence() {
    let sentence = keeper_oidc::oauth::no_answer("matrix.acme.dev:8448");
    let ipc = to_ipc_error(CoreError::Auth(AuthError::NoAnswer(sentence.clone())));
    assert_eq!(ipc.code, IpcErrorCode::NoAnswer);
    assert!(ipc.retriable);
    assert_eq!(ipc.message, sentence);
}

#[test]
fn auth_invalid_credentials_maps_to_non_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::InvalidCredentials));
    assert_eq!(ipc.code, IpcErrorCode::InvalidCredentials);
    assert!(!ipc.retriable);
}

#[test]
fn auth_unsupported_login_type_maps_to_non_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::UnsupportedLoginType(
        "x".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::UnsupportedLoginType);
    assert!(!ipc.retriable);
}

#[test]
fn auth_sliding_sync_unsupported_maps_to_non_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::SlidingSyncUnsupported));
    assert_eq!(ipc.code, IpcErrorCode::SlidingSyncUnsupported);
    assert!(!ipc.retriable);
}

#[test]
fn auth_oauth_unsupported_maps_to_non_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::OAuthUnsupported));
    assert_eq!(ipc.code, IpcErrorCode::OauthUnsupported);
    assert!(!ipc.retriable, "an unsupported server is not retriable");
}

#[test]
fn auth_oauth_timed_out_maps_to_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::OAuthTimedOut));
    assert_eq!(ipc.code, IpcErrorCode::OauthTimedOut);
    assert!(ipc.retriable, "a timed-out sign-in may be retried");
}

#[test]
fn auth_oauth_cancelled_maps_to_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::OAuthCancelled));
    assert_eq!(ipc.code, IpcErrorCode::OauthCancelled);
    assert!(ipc.retriable, "a cancelled sign-in may be retried");
}

#[test]
fn auth_oauth_failed_maps_to_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::OAuthFailed(
        "access_denied".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::OauthFailed);
    assert!(ipc.retriable, "a failed sign-in may be retried");
}

#[test]
fn auth_beeper_unavailable_maps_to_retriable_code() {
    let ipc = to_ipc_error(CoreError::Auth(AuthError::BeeperUnavailable(
        "the Beeper login service returned an error".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::BeeperUnavailable);
    assert!(ipc.retriable, "a Beeper failure may be retried");
}

#[test]
fn account_session_missing_maps_to_retriable_sync_unavailable() {
    let ipc = to_ipc_error(CoreError::Account(AccountError::SessionMissing));
    assert_eq!(ipc.code, IpcErrorCode::SyncUnavailable);
    assert!(ipc.retriable, "sync unavailable should be retriable");
}

#[test]
fn account_restore_failed_maps_to_retriable_sync_unavailable() {
    let ipc = to_ipc_error(CoreError::Account(AccountError::RestoreFailed(
        "boom".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::SyncUnavailable);
    assert!(ipc.retriable);
}

#[test]
fn account_sync_start_maps_to_retriable_sync_unavailable() {
    let ipc = to_ipc_error(CoreError::Account(AccountError::SyncStart(
        "boom".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::SyncUnavailable);
    assert!(ipc.retriable);
}

#[test]
fn timeline_room_not_found_maps_to_retriable_timeline_unavailable() {
    let ipc = to_ipc_error(CoreError::Timeline(TimelineError::RoomNotFound));
    assert_eq!(ipc.code, IpcErrorCode::TimelineUnavailable);
    assert!(ipc.retriable, "timeline unavailable should be retriable");
}

#[test]
fn timeline_build_maps_to_retriable_timeline_unavailable() {
    let ipc = to_ipc_error(CoreError::Timeline(TimelineError::Build("boom".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::TimelineUnavailable);
    assert!(ipc.retriable);
}

#[test]
fn send_room_not_found_maps_to_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::RoomNotFound));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(ipc.retriable, "send failure should be retriable");
}

#[test]
fn send_no_open_timeline_maps_to_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::NoOpenTimeline));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(ipc.retriable);
}

#[test]
fn send_echo_not_found_maps_to_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::EchoNotFound));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(ipc.retriable);
}

#[test]
fn send_dispatch_maps_to_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::Dispatch("boom".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(ipc.retriable);
}

#[test]
fn send_upload_maps_to_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::Upload("boom".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(ipc.retriable, "an enqueue-time upload failure is retriable");
}

#[test]
fn required_header_reads_an_ascii_value() {
    let mut headers = tauri::http::HeaderMap::new();
    headers.insert("x-room-id", "!room:example.org".parse().expect("valid"));
    assert_eq!(
        required_header(&headers, "x-room-id").expect("present"),
        "!room:example.org"
    );
}

#[test]
fn required_header_missing_maps_to_send_failed() {
    let headers = tauri::http::HeaderMap::new();
    let err = required_header(&headers, "x-account-id").expect_err("missing header");
    assert_eq!(err.code, IpcErrorCode::SendFailed);
    assert!(err.retriable);
}

#[test]
fn decode_header_percent_decodes_non_ascii() {
    let mut headers = tauri::http::HeaderMap::new();
    // "café.png" percent-encoded (the caller encodes non-ASCII filenames).
    headers.insert("x-filename", "caf%C3%A9.png".parse().expect("valid"));
    assert_eq!(
        decode_header(&headers, "x-filename"),
        Some("café.png".to_owned())
    );
}

#[test]
fn decode_header_absent_and_empty_are_none() {
    let mut headers = tauri::http::HeaderMap::new();
    assert_eq!(decode_header(&headers, "x-caption"), None);
    headers.insert("x-caption", "".parse().expect("valid"));
    assert_eq!(decode_header(&headers, "x-caption"), None);
}

#[test]
fn send_target_not_found_maps_to_non_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::TargetNotFound));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(
        !ipc.retriable,
        "a missing reply/edit target is not retriable"
    );
}

#[test]
fn send_not_editable_maps_to_non_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::NotEditable));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(!ipc.retriable, "a non-editable message is not retriable");
}

#[test]
fn send_empty_body_maps_to_non_retriable_send_failed() {
    let ipc = to_ipc_error(CoreError::Send(SendError::EmptyBody));
    assert_eq!(ipc.code, IpcErrorCode::SendFailed);
    assert!(
        !ipc.retriable,
        "an empty-draft approve is not retriable (re-issuing empty won't help)"
    );
}

#[test]
fn verification_unavailable_maps_to_retriable_verification_failed() {
    let ipc = to_ipc_error(CoreError::Verification(VerificationError::Unavailable(
        "no identity".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::VerificationFailed);
    assert!(ipc.retriable, "verification failure should be retriable");
}

#[test]
fn verification_flow_not_found_maps_to_retriable_verification_failed() {
    let ipc = to_ipc_error(CoreError::Verification(VerificationError::FlowNotFound));
    assert_eq!(ipc.code, IpcErrorCode::VerificationFailed);
    assert!(ipc.retriable);
}

#[test]
fn verification_action_maps_to_retriable_verification_failed() {
    let ipc = to_ipc_error(CoreError::Verification(VerificationError::Action(
        "boom".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::VerificationFailed);
    assert!(ipc.retriable);
}

#[test]
fn backup_malformed_key_maps_to_named_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::MalformedRecoveryKey));
    assert_eq!(ipc.code, IpcErrorCode::BackupMalformedKey);
    assert!(ipc.retriable);
}

#[test]
fn backup_incorrect_key_maps_to_named_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::IncorrectRecoveryKey));
    assert_eq!(ipc.code, IpcErrorCode::BackupIncorrectKey);
    assert!(ipc.retriable);
}

#[test]
fn backup_already_exists_maps_to_backup_exists_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::AlreadyExistsOnServer));
    assert_eq!(ipc.code, IpcErrorCode::BackupExists);
    assert!(ipc.retriable);
}

#[test]
fn backup_unavailable_maps_to_backup_failed_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::Unavailable("x".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::BackupFailed);
    assert!(ipc.retriable);
}

#[test]
fn backup_restore_failed_maps_to_backup_failed_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::RestoreFailed(
        "boom".to_owned(),
    )));
    assert_eq!(ipc.code, IpcErrorCode::BackupFailed);
    assert!(ipc.retriable);
}

#[test]
fn backup_action_maps_to_backup_failed_code() {
    let ipc = to_ipc_error(CoreError::Backup(BackupError::Action("boom".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::BackupFailed);
    assert!(ipc.retriable);
}

#[test]
fn signal_dispatch_maps_to_non_retriable_signal_code() {
    // A best-effort receipt/typing dispatch failure (Story 3.9, AD-14) maps to
    // the named, non-retriable signal code (in practice it is swallowed in the
    // core, so this only keeps the funnel exhaustive).
    let ipc = to_ipc_error(CoreError::Signal(SignalError::Dispatch("boom".to_owned())));
    assert_eq!(ipc.code, IpcErrorCode::SignalDispatchFailed);
    assert!(
        !ipc.retriable,
        "a best-effort signal failure is not retriable"
    );
}
