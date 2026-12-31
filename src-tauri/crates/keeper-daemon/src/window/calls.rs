//! `window.call`'s commands (story E05 S2): a fixed table, by the name of
//! the window's own Tauri command, each one's arguments as that command's
//! Rust parameters name them (`deny_unknown_fields`). The bodies repeat
//! `hq_ipc`'s, `files_*_ipc`'s and `jobs_ipc`'s over keeperd's `Hq` (the
//! window's copies take Tauri types and stay as they are for embedded mode);
//! a blocking one runs off the async workers.
//!
//! The four settings the window changes (`hq_server_set`,
//! `agent_view_prefs_set`, `agents_default_set`,
//! `agents_default_chooser_dismiss`) and `device_renamed` are written to
//! `wire/state.db` and fed to keeper-core live (D-3): keeper-core's own
//! writers (`Hq::set_server`, `Hq::set_view_prefs`, …) each write
//! `keeper.db`, which `keeperd` never does. Pairing a code is not here
//! (D-4): its record is keeper-core's private keychain item, and its writer
//! writes `keeper.db`. `hq_account_changed` is no command of the window's: it
//! says that the person signed in or out there (D-102).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use keeper_core::org_account::layout::DeviceClass;
use keeper_daemon_api::window::{WindowCall, WindowCalled, WindowError};
use keeper_files::after_stop::HeldChoice;
use keeper_files::organise::OrganiseError;
use keeper_files::readonly::{Writes, DEFAULT_READ_ONLY_PAGE_LIMIT};
use keeper_files::recordings::{self, RecordingsInDriveVm, RecordingsOf};
use keeper_files::sync_view::{self, LinkFacts, SyncLink};
use keeper_files::unreadable_drafts;
use keeper_files::{Files, Layout, Target};
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_files_api::roles::{DeviceUse, DriveRoles};
use keeper_graph::proposed_texts::ProposedTexts;
use keeper_graph::wire_host::{GraphWireHost, HeldDomain, WireProposalRecord};
use keeper_hq_client::approvals::ShownApprovalVm;
use keeper_hq_client::default_agent::{self, DefaultAgentVm, SetDefaultError, KEEPER_VERSION};
use keeper_hq_client::grants::AlwaysAllow;
use keeper_hq_client::live::AgentViewPrefsPatch;
use keeper_hq_client::publish::DriveFile;
use keeper_hq_client::sessions::AgentSessionRef;
use keeper_hq_client::settings::{AgentSettingsChange, AgentSettingsPick};
use keeper_hq_client::vm::{HqDatabaseState, HqDatabaseVm};
use keeper_hq_client::{Hq, HqError};
use keeper_ports::server::ServerUrl;
use keeper_runtime_api::{ErrorCode, OpError};
use keeper_settings::connections::ConnectionChange;
use keeper_settings::home::HomeChoice;
use keeper_settings::left_out::SearchLeftOutChange;
use keeper_settings::old_versions::OldVersionsKeepVm;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{arrivals, hq_refusal, refusal, settings_preview, DeviceDirectory, WindowHost};
use crate::drive_readers::{self, DriveAt};
use crate::ports;

/// Where the window writes a pasted attachment for `attach_bytes_file`,
/// under the data directory.
pub const ATTACH_DIR: &str = "shell/attach";

/// From here on a command is slow, and the log names it.
const SLOW: Duration = Duration::from_millis(500);

/// Every command `window.call` runs, by the window's command's name.
pub const COMMANDS: &[&str] = &[
    "hq_server_set",
    "hq_server_offer",
    "hq_server_forget",
    "hq_pair_start",
    "hq_pair_offer_dismiss",
    "hq_device_revoke",
    "hq_enrolments",
    "hq_account_changed",
    "agent_view_prefs_set",
    "agent_session_tool_set",
    "agent_session_drive_set",
    "agent_session_settings_change",
    "agent_session_page_back",
    "agent_send",
    "agent_send_line",
    "agent_mention_preview",
    "agent_command_preview",
    "agent_command",
    "agent_attach_path",
    "attach_bytes_file",
    "agent_attach_commit",
    "agent_attach_release",
    "agent_session_new",
    "agent_session_rename",
    "agent_session_archive",
    "agent_session_unarchive",
    "agents_choices",
    "agent_session_default",
    "agent_note_tick_seen",
    "agent_session_for_note",
    "agent_session_approval_decide",
    "agent_approval_always_allow",
    "agent_grant_revoke",
    "agent_session_member_add",
    "agent_session_member_reader_set",
    "agent_session_member_remove",
    "agent_session_leave",
    "agent_instances_set",
    "agents_default_get",
    "agents_default_set",
    "agents_default_chooser_dismiss",
    "voice_agent_targets",
    "spoken_agents",
    "spoken_heard",
    "device_renamed",
    "device_directory",
    "proposal_statuses",
    "proposed_text_folders",
    "proposed_texts",
    "files_roles",
    "files_set_roles",
    "files_set_folder",
    "files_pin",
    "files_unpin",
    "files_materialize",
    "files_dehydrate",
    "files_held_choose",
    "files_remove_deleted_here",
    "files_release_now",
    "files_set_release_mode",
    "files_sync_overview",
    "files_sync_now",
    "files_unreadable_drafts",
    "files_unreadable_draft_save",
    "files_unreadable_draft_delete",
    "files_path",
    "files_readonly_roots",
    "drive_readers",
    "drive_readers_agree",
    "files_readonly_list",
    "files_node_of_entry",
    "logs_sent",
    "log_fetch",
    "recordings_in_drives",
    "recordings_sorted",
    "arrivals_read",
    "arrivals_say",
    "arrivals_unbound",
    "arrivals_ask",
    "account_settings_bound_device",
    "account_settings_preview",
    "account_settings_preview_opt_in",
    "account_settings_preview_forget",
    "files_readonly_get",
    "files_rename",
    "files_delete_plan",
    "files_delete",
    "files_make_folder",
    "files_upload_plan",
    "files_upload_cancel",
    "files_write_back_card",
    "files_held",
    "files_in_drive",
    "files_fetch",
    "files_fetch_target",
    "files_entry_marks",
    "files_durability",
    "files_inline_names",
    "files_cached_file",
    "settings_publish",
    "settings_publication",
    "home_choose",
    "search_left_out",
    "search_leave_out",
    "search_rules",
    "connection_change",
    "connection_sync_now",
    "connection_keep",
    "connection_origin",
    "device_source",
    "device_source_sync",
    "device_source_automatic",
    "device_source_seen",
    "old_versions_setting",
    "old_versions_keep",
    "hq_blob",
    "hq_blob_thumbnail",
    "jobs_placement",
];

/// A command's answer: its output, or its refusal (in words).
type Answer = Result<Value, WindowError>;

/// `NOT_FOUND` `unknown_operation`, the bytes of an unknown operation.
pub(crate) fn unknown() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "unknown_operation",
        "no such operation, domain or entity",
    )
}

/// `args` read as `T` (`null` reads as `{}`).
pub(crate) fn read_args<T: DeserializeOwned>(args: Value) -> Result<T, OpError> {
    let args = if args.is_null() {
        Value::Object(serde_json::Map::new())
    } else {
        args
    };
    serde_json::from_value(args)
        .map_err(|error| OpError::invalid_argument("args", error.to_string()))
}

fn output<T: Serialize>(value: T) -> Answer {
    serde_json::to_value(value).map_err(|error| refusal("output", error.to_string(), false))
}

/// Run `call` on keeperd's `Hq` off the async workers.
async fn blocking<T, F>(host: &WindowHost, call: F) -> Answer
where
    T: Serialize + Send + 'static,
    F: FnOnce(Arc<Hq>) -> Result<T, HqError> + Send + 'static,
{
    let hq = host.hq()?;
    let ran = tokio::task::spawn_blocking(move || call(hq))
        .await
        .map_err(|join| refusal("join", join.to_string(), true))?;
    ran.map_err(|error| hq_refusal(&error)).and_then(output)
}

/// Run `call` with keeperd's `Hq` handy, off the async workers, its
/// refusal already in words.
async fn blocking_with<T, F>(host: &WindowHost, call: F) -> Answer
where
    T: Serialize + Send + 'static,
    F: FnOnce(Arc<Hq>) -> Result<T, WindowError> + Send + 'static,
{
    let hq = host.hq()?;
    tokio::task::spawn_blocking(move || call(hq))
        .await
        .map_err(|join| refusal("join", join.to_string(), true))?
        .and_then(output)
}

macro_rules! args {
    ($name:ident { $($field:ident : $ty:ty),* $(,)? }) => {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct $name { $($field: $ty),* }
    };
}

args!(NoArgs {});
args!(ArrivalsAskFor {
    drive: String,
    transcribes: bool,
    machine: Option<String>,
});
args!(RecordingsAsked {
    only: Option<RecordingsOf>,
});
args!(ArrivalsSay {
    device: String,
    drive: String,
    transcribes: bool
});
args!(Agree { at: DriveAt, readers_seen: Vec<String> });
args!(Url { url: String });
args!(ClientId { client_id: String });
args!(Patch {
    patch: AgentViewPrefsPatch
});
args!(Session {
    database: String,
    session_id: String,
});
args!(ToolSet {
    database: String,
    session_id: String,
    name: String,
    on: bool,
});
args!(DriveSet {
    database: String,
    session_id: String,
    drive: String,
    tick: bool,
});
args!(SettingsChange {
    database: String,
    session_id: String,
    change: AgentSettingsChange,
});
args!(SendArgs {
    database: String,
    session_id: String,
    body: String,
    declines: Vec<ShownApprovalVm>,
});
args!(SendLine {
    database: String,
    session_id: String,
    line: String,
    declines: Vec<ShownApprovalVm>,
});
args!(Mention {
    database: String,
    session_id: String,
    before: String,
    after: String,
});
args!(Draft {
    database: String,
    session_id: String,
    draft: String,
});
args!(Command {
    database: String,
    session_id: String,
    draft: String,
    pick: Option<AgentSettingsPick>,
    declines: Vec<ShownApprovalVm>,
});
args!(Paths {
    database: String,
    session_id: String,
    paths: Vec<String>,
});
args!(BytesFile {
    database: String,
    session_id: String,
    name: String,
    mime: String,
    file: String,
});
args!(Commit {
    database: String,
    session_id: String,
    handles: Vec<String>,
    caption: Option<String>,
    declines: Vec<ShownApprovalVm>,
});
args!(Release {
    database: String,
    session_id: String,
    handles: Vec<String>,
});
args!(NewSession {
    database: String,
    agent_actor: String,
    body: String,
    pick: Option<AgentSettingsPick>,
});
args!(Rename {
    database: String,
    session_id: String,
    title: String,
});
args!(TickSeen {
    database: String,
    session_id: String,
    drive: String,
    tick: Option<String>,
});
args!(ForNote {
    pick: Option<AgentSettingsPick>
});
args!(Decide {
    database: String,
    session_id: String,
    approval_id: String,
    binding_digest: String,
    approve: bool,
});
args!(AlwaysAllowArgs {
    database: String,
    session_id: String,
    approval_id: String,
    binding_digest: String,
    scope: String,
    session_only: bool,
    expires_in_days: Option<u32>,
});
args!(GrantRevoke {
    database: String,
    grant_id: String,
});
args!(Member {
    database: String,
    session_id: String,
    actor_id: String,
});
args!(MemberReader {
    database: String,
    session_id: String,
    actor_id: String,
    reads: bool,
});
args!(Instances {
    agent_actor: String,
    order: Vec<String>,
});
args!(DefaultSet {
    agent: Option<String>
});
args!(Heard {
    key: AgentSessionRef,
    metadata: Value,
});
args!(Renamed {
    name: Option<String>
});
args!(Proposals {
    records: Vec<WireProposalRecord>
});
args!(TextsOf {
    server: String,
    domain: String,
    folder: String
});
args!(Domain { domain: String });
args!(LogOf {
    domain: String,
    device: String,
});
args!(Drive {
    domain: String,
    drive: String,
});
args!(DrivePath {
    domain: String,
    drive: String,
    path: String,
});
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DriveListArgs {
    domain: String,
    drive: String,
    path: String,
    #[serde(default)]
    after: Option<String>,
    #[serde(default)]
    limit: Option<u32>,
}
args!(MaybePath {
    domain: String,
    drive: String,
    path: Option<String>,
});
args!(Roles {
    domain: String,
    drive: String,
    roles: BTreeMap<String, String>,
});
args!(Folder {
    domain: String,
    drive: String,
    folder: PathBuf,
});
args!(HeldChoiceArgs {
    domain: String,
    drive: String,
    path: Option<String>,
    choice: HeldChoice,
    token: Option<String>,
});
args!(ReleaseModeArgs {
    domain: String,
    drive: String,
    mode: Option<ReleaseMode>,
});
args!(EntryAt {
    domain: String,
    entry_id: String,
});
args!(UnreadableDraftsArgs {
    domain: String,
    entry_id: Option<String>,
});
args!(SaveUnreadableDraftArgs {
    domain: String,
    id: String,
    destination: Option<String>,
});
args!(DeleteUnreadableDraftArgs {
    domain: String,
    id: String,
});
args!(EntryGet {
    domain: String,
    entry_id: String,
    revision: Option<String>,
});
args!(EntryBody {
    domain: String,
    entry_id: String,
    content_id: Option<String>,
});
args!(RenameEntry {
    domain: String,
    drive: String,
    path: String,
    name: String,
});
args!(MakeFolder {
    domain: String,
    drive: String,
    parent: String,
    name: String,
});
args!(UploadPlan {
    domain: String,
    drive: String,
    folder: String,
    sources: Vec<String>,
});
args!(RunId { run_id: String });
args!(DrivePaths {
    domain: String,
    drive: String,
    paths: Vec<String>,
});
args!(EntryMarks {
    domain: String,
    drive: String,
    entries: Vec<(String, bool)>,
});
args!(InlineQuery {
    domain: String,
    drive: String,
    query: String,
});
args!(SettingsFile {
    domain: String,
    file: DriveFile,
    text: String,
});
args!(HomeChooseArgs { choice: HomeChoice });
args!(LeftOut {
    domain: Option<String>,
    node: Option<String>,
});
args!(LeaveOut {
    domain: String,
    change: SearchLeftOutChange,
    node: Option<String>,
});
args!(ChangeConnection {
    domain: String,
    change: ConnectionChange,
});
args!(SyncConnection {
    domain: String,
    name: String,
});
args!(Automatic { on: bool });
args!(Seen {
    kind: crate::device_source::DeviceWarningKind,
    at_ms: i64
});
args!(KeepSide {
    domain: String,
    name: String,
    entry_id: String,
    keep: keeper_settings_api::connections::Keep,
});
args!(OriginOf {
    domain: String,
    entry_id: String,
    text: Option<String>,
});
args!(KeptVersions {
    domain: Option<String>,
});
args!(KeepVersions {
    domain: String,
    was: Option<OldVersionsKeepVm>,
    keep: OldVersionsKeepVm,
});
args!(Blob {
    database: String,
    blob_id: String,
});
args!(Thumbnail { uri: String });

fn key(database: String, session_id: String) -> AgentSessionRef {
    AgentSessionRef {
        database,
        session_id,
    }
}

/// `window.call`: the command `input` names, with its arguments; an unknown
/// command is `NOT_FOUND` (`unknown_operation`), arguments that do not read
/// are `INVALID_ARGUMENT`, and a command's own refusal is the answer's
/// `error`.
pub async fn call(host: &Arc<WindowHost>, input: WindowCall) -> Result<WindowCalled, OpError> {
    let begun = Instant::now();
    let answer = run(host, &input.command, input.args).await?;
    let took = begun.elapsed();
    if took >= SLOW {
        // The command's name is one of the table above. Its arguments are never written.
        tracing::info!(
            target: "keeper::daemon",
            command = %input.command,
            took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
            refused = answer.is_err(),
            "a slow window command"
        );
    }
    Ok(match answer {
        Ok(output) => WindowCalled {
            output,
            error: None,
        },
        Err(error) => WindowCalled {
            output: Value::Null,
            error: Some(error),
        },
    })
}

#[allow(clippy::too_many_lines)]
async fn run(host: &Arc<WindowHost>, command: &str, args: Value) -> Result<Answer, OpError> {
    Ok(match command {
        "hq_server_set" => {
            let Url { url } = read_args(args)?;
            server_set(host, &url).await
        }
        "hq_server_offer" => {
            let Url { url } = read_args(args)?;
            server_offer(host, &url).await
        }
        "hq_server_forget" => {
            read_args::<NoArgs>(args)?;
            let data_dir = host.data_dir.clone();
            let _guard = host.opt_in_gate.lock().await;
            if !crate::state::may_work_now(&data_dir) {
                return Ok(Err(refusal(
                    "locked",
                    crate::state::locked_sentence(),
                    false,
                )));
            }
            if host.hq().is_ok_and(|hq| {
                hq.status().borrow().phase == keeper_hq_client::vm::HqPhase::KeyringClosed
            }) {
                return Ok(Err(refusal(
                    "keyring_closed",
                    "Your desktop keyring is closed, so keeper will not remove this server's \
                     copies until your keyring is unlocked.",
                    true,
                )));
            }
            // Persist the `"unset"` tombstone and clear binding/fingerprint
            // BEFORE forgetting the server, propagating any failure so
            // `hq_server_forget` never reports success while authoritative
            // consent or binding survives. Hold `opt_in_gate` across `forget`
            // so no concurrent opt-in or follower bind can rewrite state.
            if let Err(error) = host.store.clear_account_settings_preview_state() {
                return Ok(Err(refusal(
                    "settings_preview_forget",
                    error.to_string(),
                    false,
                )));
            }
            host.opt_in_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let answer = match host.hq() {
                Ok(hq) => hq
                    .forget()
                    .await
                    .map_err(|error| hq_refusal(&error))
                    .and_then(output),
                Err(error) => Err(error),
            };
            // Only now: a server that could not be forgotten is still theirs, and so is
            // what this device transcribes from it.
            if answer.is_ok() {
                let nothing = crate::arrivals_here::ArrivalsHere::default();
                if let Err(error) = host.store.set_arrivals_here(&nothing) {
                    tracing::warn!(target: "keeper::daemon", %error, "the drives this device transcribed stay on its list, for their own person alone");
                }
            }
            host.opt_in_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            answer
        }
        "hq_pair_start" => {
            read_args::<NoArgs>(args)?;
            match host.hq() {
                Ok(hq) => hq
                    .pair_start()
                    .await
                    .map_err(|error| hq_refusal(&error))
                    .and_then(output),
                Err(error) => Err(error),
            }
        }
        "hq_pair_offer_dismiss" => {
            read_args::<NoArgs>(args)?;
            host.hq().map(|hq| {
                hq.dismiss_offer();
                Value::Null
            })
        }
        "hq_device_revoke" => {
            let ClientId { client_id } = read_args(args)?;
            match host.hq() {
                Ok(hq) => hq
                    .revoke(&client_id)
                    .await
                    .map_err(|error| hq_refusal(&error))
                    .and_then(output),
                Err(error) => Err(error),
            }
        }
        "hq_enrolments" => {
            read_args::<NoArgs>(args)?;
            match host.hq() {
                Ok(hq) => hq
                    .enrolments()
                    .await
                    .map_err(|error| hq_refusal(&error))
                    .and_then(output),
                Err(error) => Err(error),
            }
        }
        // The person signed in or out in the window, or set up another
        // account: what the embedded app's `hq_ipc::reconcile` does (D-102).
        "hq_account_changed" => {
            read_args::<NoArgs>(args)?;
            // Bump the live consent generation so every open replica
            // re-evaluates `DaemonConsentPolicy` (including the consenting
            // OIDC subject hash) before its next sync round.
            crate::state::bump_preview_consent_generation();
            let answer = match host.hq() {
                Ok(hq) => hq
                    .reconcile()
                    .await
                    .map(|()| Value::Null)
                    .map_err(|error| hq_refusal(&error)),
                Err(error) => Err(error),
            };
            // What waited for this sign-in goes on by itself.
            host.store.look_again();
            answer
        }
        "jobs_placement" => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct DomainArg {
                domain: String,
            }
            let DomainArg { domain } = read_args(args)?;
            match host.hq() {
                Ok(hq) => output(hq.jobs_placement(&domain).await),
                Err(error) => Err(error),
            }
        }
        "agent_view_prefs_set" => {
            let Patch { patch } = read_args(args)?;
            view_prefs_set(host, patch).await
        }
        "agent_session_tool_set" => {
            let ToolSet {
                database,
                session_id,
                name,
                on,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.set_session_tool(&key(database, session_id), &name, on)
            })
            .await
        }
        "agent_session_drive_set" => {
            let DriveSet {
                database,
                session_id,
                drive,
                tick,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.set_session_drive(&key(database, session_id), &drive, tick)
            })
            .await
        }
        "agent_session_settings_change" => {
            let SettingsChange {
                database,
                session_id,
                change,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.change_session_settings(&key(database, session_id), change)
            })
            .await
        }
        "agent_session_page_back" => {
            let Session {
                database,
                session_id,
            } = read_args(args)?;
            blocking(host, move |hq| hq.page_back(&key(database, session_id))).await
        }
        // The Notes Assistant's note-to-drive focus is owed in daemon mode
        // (D-5): a message carries none.
        "agent_send" => {
            let SendArgs {
                database,
                session_id,
                body,
                declines,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.send(&key(database, session_id), &body, &declines, None)
            })
            .await
        }
        "agent_send_line" => {
            let SendLine {
                database,
                session_id,
                line,
                declines,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.send_line(&key(database, session_id), &line, &declines, None)
            })
            .await
        }
        "agent_mention_preview" => {
            let Mention {
                database,
                session_id,
                before,
                after,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.mention_preview(&key(database, session_id), &before, &after)
            })
            .await
        }
        "agent_command_preview" => {
            let Draft {
                database,
                session_id,
                draft,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.command_preview(&key(database, session_id), &draft)
            })
            .await
        }
        "agent_command" => {
            let Command {
                database,
                session_id,
                draft,
                pick,
                declines,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.command(&key(database, session_id), &draft, pick.as_ref(), &declines)
            })
            .await
        }
        "agent_attach_path" => {
            let Paths {
                database,
                session_id,
                paths,
            } = read_args(args)?;
            let paths: Vec<PathBuf> = paths.into_iter().map(Into::into).collect();
            blocking(host, move |hq| {
                hq.stage_paths(&key(database, session_id), &paths)
            })
            .await
        }
        "attach_bytes_file" => {
            let file: BytesFile = read_args(args)?;
            attach_bytes_file(host, file).await
        }
        "agent_attach_commit" => {
            let Commit {
                database,
                session_id,
                handles,
                caption,
                declines,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.commit_attachments(
                    &key(database, session_id),
                    &handles,
                    caption.as_deref().unwrap_or(""),
                    &declines,
                    None,
                )
            })
            .await
        }
        "agent_attach_release" => {
            let Release {
                database,
                session_id,
                handles,
            } = read_args(args)?;
            host.hq().map(|hq| {
                hq.release_attachments(&key(database, session_id), &handles);
                Value::Null
            })
        }
        "agent_session_new" => {
            let NewSession {
                database,
                agent_actor,
                body,
                pick,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.new_session(&database, &agent_actor, &body, pick.as_ref(), None)
            })
            .await
        }
        "agent_session_rename" => {
            let Rename {
                database,
                session_id,
                title,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.rename_session(&key(database, session_id), &title)
            })
            .await
        }
        "agent_session_archive" | "agent_session_unarchive" => {
            let archived = command == "agent_session_archive";
            let Session {
                database,
                session_id,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.set_archived(&key(database, session_id), archived)
            })
            .await
        }
        "agents_choices" => {
            read_args::<NoArgs>(args)?;
            blocking(host, |hq| hq.choices()).await
        }
        "agent_session_default" => {
            read_args::<NoArgs>(args)?;
            blocking(host, |hq| hq.default_session()).await
        }
        "agent_note_tick_seen" => {
            let TickSeen {
                database,
                session_id,
                drive,
                tick,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.note_tick_seen(&key(database, session_id), &drive, tick.as_deref())
            })
            .await
        }
        // A note's drive is owed in daemon mode (D-5): the default agent's
        // chat, with no drive ticked.
        "agent_session_for_note" => {
            let ForNote { pick } = read_args(args)?;
            blocking(host, move |hq| hq.session_for_note(None, pick.as_ref())).await
        }
        "agent_session_approval_decide" => {
            let Decide {
                database,
                session_id,
                approval_id,
                binding_digest,
                approve,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.decide(
                    &key(database, session_id),
                    &approval_id,
                    &binding_digest,
                    approve,
                )
            })
            .await
        }
        "agent_approval_always_allow" => {
            let AlwaysAllowArgs {
                database,
                session_id,
                approval_id,
                binding_digest,
                scope,
                session_only,
                expires_in_days,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.always_allow(
                    &database,
                    &AlwaysAllow {
                        session_id,
                        approval_id,
                        binding_digest,
                        scope,
                        session_only,
                        expires_in_days,
                    },
                )
            })
            .await
        }
        "agent_grant_revoke" => {
            let GrantRevoke { database, grant_id } = read_args(args)?;
            blocking(host, move |hq| hq.revoke_grant(&database, &grant_id)).await
        }
        "agent_session_member_add" => {
            let Member {
                database,
                session_id,
                actor_id,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.add_member(&key(database, session_id), &actor_id)
            })
            .await
        }
        "agent_session_member_reader_set" => {
            let MemberReader {
                database,
                session_id,
                actor_id,
                reads,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.set_member_reader(&key(database, session_id), &actor_id, reads)
            })
            .await
        }
        "agent_session_member_remove" => {
            let Member {
                database,
                session_id,
                actor_id,
            } = read_args(args)?;
            blocking(host, move |hq| {
                hq.remove_member(&key(database, session_id), &actor_id)
            })
            .await
        }
        "agent_session_leave" => {
            let Session {
                database,
                session_id,
            } = read_args(args)?;
            blocking(host, move |hq| hq.leave_session(&key(database, session_id))).await
        }
        "agent_instances_set" => {
            let Instances { agent_actor, order } = read_args(args)?;
            blocking(host, move |hq| hq.set_agent_instances(&agent_actor, &order)).await
        }
        "agents_default_get" => {
            read_args::<NoArgs>(args)?;
            let (data_dir, file_set) = (host.data_dir.clone(), host.file_set.clone());
            blocking(host, move |hq| default_agent_now(&hq, &data_dir, &file_set)).await
        }
        "agents_default_set" => {
            let DefaultSet { agent } = read_args(args)?;
            default_set(host, agent.as_deref()).await
        }
        "agents_default_chooser_dismiss" => {
            read_args::<NoArgs>(args)?;
            store_setting(
                host,
                "ui.default_agent_chooser_dismissed",
                Some(KEEPER_VERSION),
            )
            .map(|()| Value::Null)
        }
        "voice_agent_targets" => {
            read_args::<NoArgs>(args)?;
            blocking(host, |hq| hq.voice_agent_targets()).await
        }
        "spoken_agents" => {
            read_args::<NoArgs>(args)?;
            blocking(host, |hq| hq.spoken_agents()).await
        }
        "spoken_heard" => {
            let Heard { key, metadata } = read_args(args)?;
            blocking(host, move |hq| hq.spoken_heard(&key, metadata)).await
        }
        "device_renamed" => {
            let Renamed { name } = read_args(args)?;
            device_renamed(host, name.as_deref()).await
        }
        "device_directory" => {
            read_args::<NoArgs>(args)?;
            host.hq()
                .and_then(|hq| output(DeviceDirectory::from(hq.device_directory())))
        }
        "proposal_statuses" => {
            let Proposals { records } = read_args(args)?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            blocking_with(host, move |hq| {
                Ok(cached_proposal_statuses(&hq, &store, &data_dir, records))
            })
            .await
        }
        "proposed_text_folders" => {
            read_args::<NoArgs>(args)?;
            proposed_texts(host, |texts, wire| Ok(texts.folders(wire))).await
        }
        "proposed_texts" => {
            let TextsOf {
                server,
                domain,
                folder,
            } = read_args(args)?;
            let of = keeper_runtime_api::DomainRef::new(&server, &domain);
            proposed_texts(host, move |texts, wire| texts.texts(wire, &of, &folder)).await
        }
        _ => return files(host, command, args).await,
    })
}

/// What a model's proposed texts are read for (D-85), over keeperd's replicas.
/// Deciding them is no call of this table: the window sends each decision itself.
async fn proposed_texts<T: Serialize + Send + 'static>(
    host: &Arc<WindowHost>,
    read: impl FnOnce(&ProposedTexts, &GraphWireHost) -> Result<T, String> + Send + 'static,
) -> Answer {
    let store = Arc::clone(&host.store);
    let data_dir = host.data_dir.clone();
    blocking_with(host, move |hq| {
        let wire = graph_host(&hq, &store, &data_dir);
        read(ProposedTexts::shared(), &wire).map_err(|why| refusal("texts", why, true))
    })
    .await
}

/// The files family (`files_ipc`, `files_sync_ipc`, `files_readonly_ipc`,
/// `files_organise_ipc`), over keeperd's files opener ([`ports`]).
#[allow(clippy::too_many_lines)]
async fn files(host: &Arc<WindowHost>, command: &str, args: Value) -> Result<Answer, OpError> {
    Ok(match command {
        "files_roles" => {
            let Drive { domain, drive } = read_args(args)?;
            with_files(host, domain, move |files| {
                files.roles(&drive).map(|roles| roles.0)
            })
            .await
        }
        "files_set_roles" => {
            let Roles {
                domain,
                drive,
                roles,
            } = read_args(args)?;
            let done = with_files(host, domain, move |files| {
                let mut set = DriveRoles::default();
                for (role, folder) in &roles {
                    set.set(role, folder).map_err(|refused| {
                        keeper_files::FilesError::PathRefused(refused.to_string())
                    })?;
                }
                files.set_roles_pinned(&drive, &set, this_device_use())
            })
            .await;
            host.held_moved();
            done
        }
        "files_set_folder" => {
            let Folder {
                domain,
                drive,
                folder,
            } = read_args(args)?;
            let done =
                with_files(host, domain, move |files| files.set_folder(&drive, &folder)).await;
            host.held_moved();
            done
        }
        "files_pin" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_files(host, domain, move |files| {
                files.pin(&at(drive, path), &mut |_| {})
            })
            .await
        }
        "files_unpin" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_files(host, domain, move |files| files.unpin(&at(drive, path))).await
        }
        "files_materialize" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_files(host, domain, move |files| {
                files.materialize(&at(drive, path), &mut |_| {})
            })
            .await
        }
        "files_dehydrate" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_files(host, domain, move |files| files.dehydrate(&at(drive, path))).await
        }
        "files_held_choose" => {
            let HeldChoiceArgs {
                domain,
                drive,
                path,
                choice,
                token,
            } = read_args(args)?;
            let asked = domain.clone();
            let done = with_files(host, asked, move |files| {
                files.choose_held(&drive, path.as_deref(), choice, token.as_deref())
            })
            .await;
            if done.is_ok() {
                host.drives.wake(&domain);
            }
            done
        }
        "files_remove_deleted_here" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            let asked = domain.clone();
            let drive_for_card = drive.clone();
            let path_for_card = path.clone();
            let done = with_files(host, asked, move |files| {
                files.remove_deleted_here(&drive, &path)
            })
            .await;
            if done.is_ok() {
                host.drives
                    .clear_open_unknown(&domain, &drive_for_card, &path_for_card);
                host.drives.wake(&domain);
            }
            done
        }
        "files_release_now" => {
            let Domain { domain } = read_args(args)?;
            with_files(host, domain, move |files| files.release(Trigger::Request)).await
        }
        "files_set_release_mode" => {
            let ReleaseModeArgs {
                domain,
                drive,
                mode,
            } = read_args(args)?;
            with_files(host, domain, move |files| {
                files.set_release_mode(&drive, mode.as_ref())
            })
            .await
        }
        "files_sync_overview" => {
            read_args::<NoArgs>(args)?;
            let drives = Arc::clone(&host.drives);
            blocking_with(host, move |hq| Ok(sync_overview(&hq, &drives))).await
        }
        "files_sync_now" => {
            let Domain { domain } = read_args(args)?;
            let asked = domain.clone();
            let done = with_files(host, asked, move |files| files.sync_now(true)).await;
            if done.is_ok() {
                host.drives.wake(&domain);
            }
            done
        }
        "files_unreadable_drafts" => {
            let UnreadableDraftsArgs { domain, entry_id } = read_args(args)?;
            blocking_with(host, move |hq| {
                if !keeper_hq_client::routes::is_database_name(&domain) {
                    return Err(retry("not a valid domain name".to_owned()));
                }
                if let Ok(files) = ports::open_files_here(&hq, &domain) {
                    return match entry_id {
                        Some(entry_id) => files.unreadable_drafts_for_entry(&entry_id),
                        None => files.unreadable_drafts(),
                    }
                    .map_err(|error| retry(error.to_string()));
                }
                let Some((server, state)) = hq.safe_files_state(&domain) else {
                    return Ok(Vec::new());
                };
                let layout = Layout::under(&state);
                match entry_id {
                    Some(entry_id) => unreadable_drafts::inventory_for_entry_in(
                        &layout,
                        &server,
                        &domain,
                        &entry_id,
                        hq.paired_actor().as_deref(),
                    ),
                    None => unreadable_drafts::inventory_in(&layout, &server, &domain),
                }
                .map_err(|error| retry(error.to_string()))
            })
            .await
        }
        "files_unreadable_draft_save" => {
            let SaveUnreadableDraftArgs {
                domain,
                id,
                destination,
            } = read_args(args)?;
            let Some(destination) = destination.map(PathBuf::from) else {
                return Ok(Err(refusal(
                    "invalid_input",
                    "Pick a full folder path so keeper knows where to save the copy.",
                    false,
                )));
            };
            let data_dir = host.data_dir.clone();
            blocking_with(host, move |hq| {
                if !keeper_hq_client::routes::is_database_name(&domain) {
                    return Err(retry("not a valid domain name".to_owned()));
                }
                if let Ok(files) = ports::open_files_here(&hq, &domain) {
                    return files
                        .save_unreadable_draft(&id, &destination, Some(data_dir.as_path()))
                        .map_err(|error| retry(error.to_string()));
                }
                let Some((server, state)) = hq.safe_files_state(&domain) else {
                    return Err(retry(hq.no_copy(&domain)));
                };
                unreadable_drafts::save_unreadable_draft(
                    &Layout::under(&state),
                    &server,
                    &domain,
                    &id,
                    &destination,
                    None,
                    Some(data_dir.as_path()),
                )
                .map_err(|error| retry(error.to_string()))
            })
            .await
        }
        "files_unreadable_draft_delete" => {
            let DeleteUnreadableDraftArgs { domain, id } = read_args(args)?;
            blocking_with(host, move |hq| {
                if !keeper_hq_client::routes::is_database_name(&domain) {
                    return Err(retry("not a valid domain name".to_owned()));
                }
                if let Ok(files) = ports::open_files_here(&hq, &domain) {
                    return files
                        .delete_unreadable_draft(&id)
                        .map_err(|error| retry(error.to_string()));
                }
                let Some((server, state)) = hq.safe_files_state(&domain) else {
                    return Ok(false);
                };
                unreadable_drafts::delete_unreadable_draft(
                    &Layout::under(&state),
                    &server,
                    &domain,
                    &id,
                )
                .map_err(|error| retry(error.to_string()))
            })
            .await
        }
        // A desktop action the window takes (open, reveal): the path here,
        // the act there. With a path, the file brought into its drive's
        // folder first; without, the drive's folder.
        "files_path" => {
            let MaybePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            match path {
                Some(path) => {
                    with_domain(host, domain, move |files, writes| {
                        files.bring_here(writes, &drive, &path)
                    })
                    .await
                }
                None => {
                    blocking_with(host, move |hq| {
                        let files =
                            ports::open_files_with(&hq, &domain, false, false).map_err(retry)?;
                        files
                            .local_store()
                            .drive(&drive)
                            .map_err(|error| retry(error.to_string()))?
                            .and_then(|row| row.folder)
                            .ok_or_else(|| retry(sync_view::NO_FOLDER_SENTENCE.to_owned()))
                    })
                    .await
                }
            }
        }
        "files_readonly_roots" => {
            read_args::<NoArgs>(args)?;
            blocking_with(host, move |hq| Ok(readonly_roots(&hq))).await
        }
        "drive_readers" => {
            let at: DriveAt = read_args(args)?;
            let store = Arc::clone(&host.store);
            blocking_with(host, move |hq| {
                drive_readers::drive_readers(&hq, Some(&store), &at).map_err(retry)
            })
            .await
        }
        "drive_readers_agree" => {
            let Agree { at, readers_seen } = read_args(args)?;
            let store = Arc::clone(&host.store);
            blocking_with(host, move |hq| {
                drive_readers::agree(&hq, Some(&store), &at, &readers_seen).map_err(retry)
            })
            .await
        }
        "files_readonly_list" => {
            let DriveListArgs {
                domain,
                drive,
                path,
                after,
                limit,
            } = read_args(args)?;
            let drives = Arc::clone(&host.drives);
            blocking_with(host, move |hq| {
                let files = ports::open_files_with(&hq, &domain, false, true).map_err(retry)?;
                let limit = limit.map_or(DEFAULT_READ_ONLY_PAGE_LIMIT, |n| {
                    usize::try_from(n).unwrap_or(usize::MAX)
                });
                let mut listing = files
                    .read_only_listing_page(
                        writes(&hq, &domain),
                        &drive,
                        &path,
                        after.as_deref(),
                        limit,
                    )
                    .map_err(|error| retry(error.to_string()))?;
                listing.card.write_back = drives.card(&domain, &listing.card.drive);
                Ok(listing)
            })
            .await
        }
        "files_node_of_entry" => {
            let EntryAt { domain, entry_id } = read_args(args)?;
            blocking_with(host, move |hq| {
                read_here(&hq, &domain)
                    .map_err(retry)?
                    .node_of_entry(&entry_id)
                    .map_err(|error| retry(error.to_string()))
            })
            .await
        }
        // The logs of the person's devices, for keeper's window alone (D-94).
        "logs_sent" => {
            let Domain { domain } = read_args(args)?;
            blocking_with(host, move |hq| {
                hq.sent_logs(&domain, || read_here(&hq, &domain))
                    .map_err(|why| refusal("logs", why, false))
            })
            .await
        }
        "log_fetch" => {
            let LogOf { domain, device } = read_args(args)?;
            blocking_with(host, move |hq| {
                hq.sent_log(&domain, &device, || ports::open_files(&hq, &domain))
                    .map_err(retry)
            })
            .await
        }
        "arrivals_read" => {
            let ask: arrivals::ArrivalsAsk = read_args(args)?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                // Validate principal-scoped effective consent, replica ownership,
                // and bound device ID BEFORE accepting arrivals work so a
                // surviving grant from a previous principal cannot authorize it
                // (P1 #6).
                let current_device = settings_preview::bound_device_id(
                    &hq,
                    &store,
                    &data_dir,
                    subject_reader.as_ref(),
                )
                .map_err(|detail| refusal("arrivals", detail, false))?;
                arrives_here(current_device.as_deref(), &ask.device)?;
                // In daemon mode `settings_preview` (`set_opt_in` / `follow_opt_in`)
                // is the sole owner of `settings_owner` subscriptions, so arrivals
                // calls NEVER subscribe and can never race opt-out.
                let list = settings_preview::arrivals_list(&hq, &store, subject_reader.as_ref())
                    .map_err(|detail| refusal("arrivals", detail, false))?;
                let open = |domain: &str| read_here(&hq, domain);
                arrivals::read_with_subscribe(&hq, open, &ask, &list, false).map_err(retry)
            })
            .await
        }
        "arrivals_say" => {
            let ArrivalsSay {
                device,
                drive,
                transcribes,
            } = read_args(args)?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            // The list is read, changed and written: one at a time, and never beside a
            // sign-out or an account being forgotten.
            let _gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                let current_device = settings_preview::bound_device_id(
                    &hq,
                    &store,
                    &data_dir,
                    subject_reader.as_ref(),
                )
                .map_err(|detail| refusal("arrivals", detail, false))?;
                arrives_here(current_device.as_deref(), &device)?;
                let now = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                let open = |domain: &str| read_here(&hq, domain);
                let reference = arrivals::reference_of(&hq, open, &drive).map_err(retry)?;
                settings_preview::keep_arrivals_word(
                    &hq,
                    &store,
                    subject_reader.as_ref(),
                    &device,
                    &reference,
                    transcribes,
                    || {
                        arrivals::say_with_subscribe(
                            &hq,
                            open,
                            &device,
                            &drive,
                            transcribes,
                            now,
                            false,
                        )
                        .map(drop)
                    },
                )
                .map_err(retry)
            })
            .await
        }
        // The switch on a device without a record among the person's: their account is
        // all it takes, whatever they said of the preview.
        "arrivals_unbound" => {
            read_args::<NoArgs>(args)?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                let reader = subject_reader.as_ref();
                let shown = settings_preview::arrivals_list_to_show(&hq, &store, reader)
                    .map_err(|detail| refusal("arrivals", detail, false))?;
                let Some((list, waits)) = shown else {
                    return Err(retry(arrivals::NOT_KNOWN.to_owned()));
                };
                if waits.is_none() && !settings_preview::arrivals_can_be_asked(&hq, reader) {
                    return Err(retry(arrivals::NOT_KNOWN.to_owned()));
                }
                let open = |domain: &str| read_here(&hq, domain);
                let drives = arrivals::unbound(&hq, open, &list, waits.is_some());
                Ok((waits, drives.map_err(retry)?))
            })
            .await
        }
        "arrivals_ask" => {
            let ArrivalsAskFor {
                drive,
                transcribes,
                machine,
            } = read_args(args)?;
            let machine = settings_preview::validate_machine_fingerprint(machine.as_deref())
                .map_err(|detail| OpError::invalid_argument("machine", detail))?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            let _gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                let reader = subject_reader.as_ref();
                if !settings_preview::arrivals_can_be_asked(&hq, reader) {
                    return Err(retry(arrivals::NOT_KNOWN.to_owned()));
                }
                let open = |domain: &str| read_here(&hq, domain);
                let reference = arrivals::reference_of(&hq, open, &drive).map_err(retry)?;
                let now = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                settings_preview::ask_for_arrivals(
                    &hq,
                    &store,
                    &data_dir,
                    reader,
                    &reference,
                    transcribes,
                    machine,
                    now,
                )
                .map_err(|detail| refusal("arrivals", detail, false))
            })
            .await
        }
        "account_settings_bound_device" => {
            read_args::<NoArgs>(args)?;
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                settings_preview::bound_device_id(&hq, &store, &data_dir, subject_reader.as_ref())
                    .map_err(|detail| refusal("settings_bound_device", detail, false))
            })
            .await
        }
        "account_settings_preview" => {
            let ask: settings_preview::AccountSettingsPreviewAsk = read_args(args)?;
            let epoch_at_entry = host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst);
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            // Serialize live preview against opt-in/forget/server-forget
            // transitions and reject stale results if `opt_in_epoch` moved
            // (Round 9, P0 #2).
            let _gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
            if host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch_at_entry {
                return Ok(Err(refusal(
                    "settings_preview",
                    "account or consent state changed while building settings preview; try again",
                    false,
                )));
            }
            let answer = blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                settings_preview::preview_live(&hq, &store, &data_dir, ask, subject_reader.as_ref())
                    .map_err(|detail| refusal("settings_preview", detail, false))
            })
            .await;
            if host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch_at_entry {
                return Ok(Err(refusal(
                    "settings_preview",
                    "account or consent state changed while building settings preview; try again",
                    false,
                )));
            }
            answer
        }
        "account_settings_preview_opt_in" => {
            let ask: settings_preview::OptInAsk = read_args(args)?;
            settings_preview::validate_machine_fingerprint(ask.machine.as_deref())
                .map_err(|detail| OpError::invalid_argument("machine", detail))?;
            settings_preview::validate_subject_hash(ask.subject.as_deref())
                .map_err(|detail| OpError::invalid_argument("subject", detail))?;
            let epoch_at_entry = host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst);
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            let subject_reader = host.subject_reader.clone();
            let _gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
            if host.opt_in_epoch.load(std::sync::atomic::Ordering::SeqCst) != epoch_at_entry {
                return Ok(Err(refusal(
                    "settings_preview_opt_in",
                    "server or account state changed while updating settings preview; try again",
                    false,
                )));
            }
            // Check protected-store admission AFTER acquiring `_gate` and BEFORE
            // any silent `verify_pairing_subject()` HTTP attestation or keyring
            // persistence (Round 9, P1 #5).
            if !crate::state::may_work_now(&data_dir) {
                return Ok(Err(refusal(
                    "locked",
                    crate::state::locked_sentence(),
                    false,
                )));
            }
            if ask.enabled && ask.subject.is_some() {
                if let Ok(hq) = host.hq() {
                    let _ = hq.verify_pairing_subject().await;
                }
            }
            blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                let now = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
                settings_preview::set_opt_in(
                    &hq,
                    &store,
                    &data_dir,
                    ask,
                    now,
                    subject_reader.as_ref(),
                )
                .map_err(|detail| refusal("settings_preview_opt_in", detail, false))
            })
            .await
        }
        "account_settings_preview_forget" => {
            let ask: settings_preview::ForgetAsk = read_args(args)?;
            settings_preview::validate_subject_hash(ask.unless.as_deref())
                .map_err(|detail| OpError::invalid_argument("unless", detail))?;
            // Somebody signing in forgets no one: the list says itself whose it is.
            let keeps_list = ask.signed_out || ask.unless.is_some();
            let store = Arc::clone(&host.store);
            let data_dir = host.data_dir.clone();
            // Hold `_gate` across BOTH epoch bumps AND the blocking forget so
            // no queued `account_settings_preview_opt_in` can acquire the gate
            // before the final epoch increment completes (P0 #3).
            let _gate = Arc::clone(&host.opt_in_gate).lock_owned().await;
            if let Some(subject) = ask.unless {
                let held = Arc::clone(&host.store);
                let held_dir = host.data_dir.clone();
                let mine = blocking_with(host, move |_| {
                    if !crate::state::may_work_now(&held_dir) {
                        return Err(refusal("locked", crate::state::locked_sentence(), false));
                    }
                    settings_preview::consent_of_another(&held, &subject)
                        .map(|another| !another)
                        .map_err(|detail| refusal("settings_preview_forget", detail, false))
                })
                .await;
                match mine {
                    Ok(Value::Bool(true)) => return Ok(Ok(Value::Null)),
                    Ok(_) => {}
                    Err(refused) => return Ok(Err(refused)),
                }
            }
            host.opt_in_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let answer = blocking_with(host, move |hq| {
                if !crate::state::may_work_now(&data_dir) {
                    return Err(refusal("locked", crate::state::locked_sentence(), false));
                }
                settings_preview::forget_preview_state(&hq, &store, &data_dir, keeps_list)
                    .map_err(|detail| refusal("settings_preview_forget", detail, false))
            })
            .await;
            host.opt_in_epoch
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            answer
        }
        "recordings_in_drives" => {
            let RecordingsAsked { only } = read_args(args)?;
            blocking_with(host, move |hq| Ok(recordings_in_drives(&hq, only))).await
        }
        "recordings_sorted" => {
            let RecordingsAsked { only } = read_args(args)?;
            blocking_with(host, move |hq| {
                let domains = domains_with_drives(&hq);
                let open = |domain: &str| read_here(&hq, domain);
                Ok(recordings::sorted_in_domains(&domains, only, open))
            })
            .await
        }
        "files_readonly_get" => {
            let EntryGet {
                domain,
                entry_id,
                revision,
            } = read_args(args)?;
            blocking_with(host, move |hq| {
                // The windows of the map ask this too: a log is not theirs (D-94).
                let files = ports::open_files(&hq, &domain)
                    .map_err(retry)?
                    .without_logs();
                let (fetched, version) = files
                    .get_at(&Target::Entry(entry_id), revision.as_deref(), &mut |_| {})
                    .map_err(|error| retry(error.to_string()))?;
                let size = match (version, &fetched.unsent) {
                    (Some(version), _) => version.size,
                    (None, Some(unsent)) => Some(unsent.size),
                    (None, None) => fetched.entry.entry.size,
                };
                let drive_id = files
                    .folder_id(&fetched.entry.entry.drive)
                    .map_err(|error| retry(error.to_string()))?;
                Ok(serde_json::json!({
                    "name": fetched.entry.entry.name,
                    "media_type": fetched.entry.entry.media_type,
                    "size_bytes": size,
                    "fetched": fetched.fetched,
                    "drive_id": drive_id,
                    "unsent": fetched.unsent.map(|unsent| unsent.content_id),
                }))
            })
            .await
        }
        "files_rename" => {
            let RenameEntry {
                domain,
                drive,
                path,
                name,
            } = read_args(args)?;
            with_domain(host, domain, move |files, writes| {
                files.rename(writes, &drive, &path, &name)
            })
            .await
        }
        "files_delete_plan" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_domain(host, domain, move |files, writes| {
                files.delete_plan(writes, &drive, &path)
            })
            .await
        }
        "files_delete" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_domain(host, domain, move |files, writes| {
                files.delete_entry(writes, &drive, &path)
            })
            .await
        }
        "files_make_folder" => {
            let MakeFolder {
                domain,
                drive,
                parent,
                name,
            } = read_args(args)?;
            with_domain(host, domain, move |files, writes| {
                files.make_folder(writes, &drive, &parent, &name)
            })
            .await
        }
        "files_upload_plan" => {
            let UploadPlan {
                domain,
                drive,
                folder,
                sources,
            } = read_args(args)?;
            with_domain(host, domain, move |files, writes| {
                files
                    .upload_plan(writes, &drive, &folder, &sources)
                    .map(|plan| plan.vm().clone())
            })
            .await
        }
        "files_upload_cancel" => {
            let RunId { run_id } = read_args(args)?;
            host.uploads.cancel(&run_id);
            Ok(Value::Null)
        }
        "files_write_back_card" => {
            let Drive { domain, drive } = read_args(args)?;
            output(host.drives.card(&domain, &drive))
        }
        "files_held" => {
            read_args::<NoArgs>(args)?;
            blocking_with(host, |hq| Ok(super::drives::held_drives(&hq))).await
        }
        _ => return drive_reads(host, command, args).await,
    })
}

/// The reads keeper's window relays for its path readers (0.14.1 S1): what
/// the embedded window asks of the domain's replica, asked of keeperd's,
/// each opened as the window's own caller opens it.
#[allow(clippy::too_many_lines)]
async fn drive_reads(
    host: &Arc<WindowHost>,
    command: &str,
    args: Value,
) -> Result<Answer, OpError> {
    Ok(match command {
        // `files_drives::in_drive_at`: the replica as it is.
        "files_in_drive" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_cached(host, domain, move |files| files.in_drive(&drive, &path)).await
        }
        // `files_drives::fetch_absolute`, `keeper-file://`, an export, an
        // open: the drive-relative paths fetched first, in order.
        "files_fetch" => {
            let DrivePaths {
                domain,
                drive,
                paths,
            } = read_args(args)?;
            within_batch(paths.len())?;
            // Nothing comes back: the paths alone could outgrow a frame.
            with_files(host, domain, move |files| {
                files.fetch_for_job(&drive, &paths).map(drop)
            })
            .await
        }
        // `files_drives::fetch_target`: a job's file or folder.
        "files_fetch_target" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_files(host, domain, move |files| {
                files.fetch_job_target(&drive, &path)
            })
            .await
        }
        // The Files pane's marks, one per listed entry.
        "files_entry_marks" => {
            let EntryMarks {
                domain,
                drive,
                entries,
            } = read_args(args)?;
            within_batch(entries.len())?;
            with_files(host, domain, move |files| {
                Ok(entries
                    .iter()
                    .map(|(path, is_dir)| files.entry_status(&drive, path, *is_dir))
                    .collect::<Vec<_>>())
            })
            .await
        }
        // A recording segment's durability (`None`: no file there).
        "files_durability" => {
            let DrivePath {
                domain,
                drive,
                path,
            } = read_args(args)?;
            with_cached(host, domain, move |files| {
                files.path_durability(&drive, &path)
            })
            .await
        }
        // The chat's file query over a drive.
        "files_inline_names" => {
            let InlineQuery {
                domain,
                drive,
                query,
            } = read_args(args)?;
            with_cached(host, domain, move |files| {
                super::drives::inline_names(files, &drive, &query)
            })
            .await
        }
        // A settings file the person saved in the window's editor, and how
        // one stands: `keeper_hq_client::publish`'s answer, `null` for any
        // other file.
        "settings_publish" => {
            let SettingsFile { domain, file, text } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.publish_settings(&domain, &file, &text))
            })
            .await
        }
        "settings_publication" => {
            let SettingsFile { domain, file, text } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.settings_publication(&domain, &file, &text))
            })
            .await
        }
        // A person's channel or feature choice from Home (story home-2.1).
        "home_choose" => {
            let HomeChooseArgs { choice } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.home_choose(DeviceClass::Desktop, &choice, |domain| {
                    ports::open_files(&hq, domain)
                        .ok()
                        .or_else(|| ports::open_files_here(&hq, domain).ok())
                }))
            })
            .await
        }
        // What a drive leaves out of the search, and the person's change of it:
        // `keeper_hq_client::left_out`'s answers.
        "search_left_out" => {
            let LeftOut { domain, node } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.search_left_out(domain.as_deref(), node.as_deref()))
            })
            .await
        }
        "search_leave_out" => {
            let LeaveOut {
                domain,
                change,
                node,
            } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.search_leave_out(&domain, &change, node.as_deref()))
            })
            .await
        }
        // A person's change of what a drive follows outside keeper, and a run
        // they ask for: `keeper_hq_client::connections`' answers.
        "connection_change" => {
            let ChangeConnection { domain, change } = read_args(args)?;
            blocking(host, move |hq| Ok(hq.change_connection(&domain, &change))).await
        }
        "connection_sync_now" => {
            let SyncConnection { domain, name } = read_args(args)?;
            blocking(host, move |hq| Ok(hq.sync_connection(&domain, &name))).await
        }
        "connection_keep" => {
            let KeepSide {
                domain,
                name,
                entry_id,
                keep,
            } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.keep_side(&domain, &name, &entry_id, keep))
            })
            .await
        }
        "connection_origin" => {
            let OriginOf {
                domain,
                entry_id,
                text,
            } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.connection_origin(&domain, &entry_id, text.as_deref()))
            })
            .await
        }
        // The recording device another program serves on this computer.
        "device_source" => output(crate::device_source::answer().await),
        "device_source_sync" => output(crate::device_source::sync_now().await),
        "device_source_automatic" => {
            let Automatic { on } = read_args(args)?;
            output(crate::device_source::set_automatic(on).await)
        }
        "device_source_seen" => {
            let Seen { kind, at_ms } = read_args(args)?;
            output(crate::device_source::seen(kind, at_ms).await)
        }
        // How long a drive keeps old versions, and the person's change of it:
        // `keeper_hq_client::old_versions`' answers. The removal itself is an
        // operation of the files module.
        "old_versions_setting" => {
            let KeptVersions { domain } = read_args(args)?;
            blocking(host, move |hq| {
                Ok(hq.old_versions_setting(domain.as_deref()))
            })
            .await
        }
        "old_versions_keep" => {
            let KeepVersions { domain, was, keep } = read_args(args)?;
            blocking(host, move |hq| Ok(hq.old_versions_keep(&domain, was, keep))).await
        }
        // The same, for the window's index of the drive's notes.
        "search_rules" => {
            let Domain { domain } = read_args(args)?;
            blocking(host, move |hq| Ok(hq.search_rules(&domain))).await
        }
        // A read-only root's cached body (`keeper-hq-file://`,
        // `files_readonly_text`): the path keeperd's cache holds it at,
        // after the entry's download grant (`open_served`).
        "files_cached_file" => {
            let EntryBody {
                domain,
                entry_id,
                content_id,
            } = read_args(args)?;
            blocking_with(host, move |hq| {
                let files = ports::open_files_with(&hq, &domain, true, false)
                    .map_err(|error| refusal("unreadable", error, false))?
                    .without_logs();
                files
                    .cached_body(&domain, &entry_id, content_id.as_deref())
                    .map(|cached| keeper_daemon_api::window::VouchedFileVm {
                        file: cached.file,
                        media_type: cached.media_type,
                        unsent: cached.unsent,
                        not_shown: cached.not_shown,
                    })
                    .map_err(|error| {
                        refusal(
                            super::drives::cached_refusal(&error),
                            error.to_string(),
                            false,
                        )
                    })
            })
            .await
        }
        // A session attachment (`keeper-hq-blob://`): authorized and read
        // by keeperd's `Hq`, staged for the window under `shell/blobs/`.
        "hq_blob" => {
            let Blob { database, blob_id } = read_args(args)?;
            let data_dir = host.data_dir.clone();
            blocking_with(host, move |hq| {
                let opened = hq
                    .open_blob(&database, &blob_id)
                    .map_err(|error| hq_refusal(&error))?;
                let name = super::drives::staged_name(&ulid::Ulid::new().to_string());
                super::drives::stage_blob(&data_dir, &name, &opened.bytes)
                    .map_err(|error| refusal("stage", error.to_string(), false))?;
                Ok(keeper_daemon_api::window::VouchedFileVm {
                    file: PathBuf::from(name),
                    media_type: Some(opened.mime.to_owned()),
                    unsent: None,
                    not_shown: None,
                })
            })
            .await
        }
        // An attachment's thumbnail: device-only, never downloaded.
        "hq_blob_thumbnail" => {
            let Thumbnail { uri } = read_args(args)?;
            let data_dir = host.data_dir.clone();
            blocking_with(host, move |hq| {
                let bytes = hq
                    .attachment_thumbnail(&uri)
                    .map_err(|error| hq_refusal(&error))?;
                let name = super::drives::staged_name(&ulid::Ulid::new().to_string());
                super::drives::stage_blob(&data_dir, &name, &bytes)
                    .map_err(|error| refusal("stage", error.to_string(), false))?;
                Ok(keeper_daemon_api::window::VouchedFileVm {
                    file: PathBuf::from(name),
                    media_type: Some("image/png".to_owned()),
                    unsent: None,
                    not_shown: None,
                })
            })
            .await
        }
        _ => return Err(unknown()),
    })
}

/// More than [`super::drives::BATCH_MAX`] paths or entries in one call is
/// `INVALID_ARGUMENT`; nothing is read.
fn within_batch(count: usize) -> Result<(), OpError> {
    if count > super::drives::BATCH_MAX {
        return Err(OpError::invalid_argument(
            "args",
            format!("at most {} paths in one call", super::drives::BATCH_MAX),
        ));
    }
    Ok(())
}

/// Run `call` on `domain` as its replica and cache hold it (no transfer, no
/// subscription: the window's `open_cached`), off the async workers.
async fn with_cached<T, F>(host: &WindowHost, domain: String, call: F) -> Answer
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Files) -> Result<T, keeper_files::FilesError> + Send + 'static,
{
    blocking_with(host, move |hq| {
        let files = ports::open_files_with(&hq, &domain, false, false).map_err(retry)?;
        call(&files).map_err(|error| retry(error.to_string()))
    })
    .await
}

/// Whether `asked` is the device the current account binds here. No binding yet is
/// said as such, and may be asked again; another device's id is refused.
fn arrives_here(bound: Option<&str>, asked: &str) -> Result<(), WindowError> {
    match bound {
        Some(bound) if bound == asked => Ok(()),
        Some(_) => Err(refusal(
            "arrivals",
            "this device is not authorized for arrivals under the current account",
            false,
        )),
        None => Err(retry(arrivals::NOT_KNOWN.to_owned())),
    }
}

/// A files refusal in words, retryable (the Files view asks again).
fn retry(detail: String) -> WindowError {
    refusal("files", detail, true)
}

fn at(drive: String, path: String) -> Target {
    Target::Path { drive, path }
}

/// What this device does with a drive's roles (`files_drives::this_device_use`).
fn this_device_use() -> DeviceUse {
    DeviceUse {
        records: cfg!(target_os = "macos"),
        transcribes: cfg!(target_os = "macos"),
    }
}

/// `domain`'s `files_writes` as discovery last said it.
pub(crate) fn writes(hq: &Hq, domain: &str) -> Option<Writes> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.name == domain)
        .and_then(|entry| entry.files_writes)
        .map(Writes::from)
}

/// Run `call` on `domain` opened with its transfer, off the async workers.
async fn with_files<T, F>(host: &WindowHost, domain: String, call: F) -> Answer
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Files) -> Result<T, keeper_files::FilesError> + Send + 'static,
{
    blocking_with(host, move |hq| {
        let files = ports::open_files(&hq, &domain).map_err(retry)?;
        call(&files).map_err(|error| retry(error.to_string()))
    })
    .await
}

/// Run `call` on `domain` opened with its transfer and its `files_writes`,
/// off the async workers (the organise calls: refused, not retried).
async fn with_domain<T, F>(host: &WindowHost, domain: String, call: F) -> Answer
where
    T: Serialize + Send + 'static,
    F: FnOnce(&Files, Option<Writes>) -> Result<T, OrganiseError> + Send + 'static,
{
    blocking_with(host, move |hq| {
        let writes = writes(&hq, &domain);
        let files = ports::open_files(&hq, &domain).map_err(|e| refusal("files", e, false))?;
        call(&files, writes).map_err(|error| {
            tracing::info!(target: "keeper::daemon", %domain, %error, "files: an organise call was refused");
            refusal("files", error.to_string(), false)
        })
    })
    .await
}

/// A domain's link as the agents server's status says it.
fn link_facts(database: Option<&HqDatabaseVm>) -> LinkFacts {
    let Some(database) = database else {
        return LinkFacts::not_held();
    };
    let link = match database.state {
        HqDatabaseState::Connected => SyncLink::Connected,
        HqDatabaseState::Connecting => SyncLink::Connecting,
        HqDatabaseState::Offline => SyncLink::Offline,
        HqDatabaseState::NotOpen
        | HqDatabaseState::Removed
        | HqDatabaseState::NoServer
        | HqDatabaseState::Unopened => SyncLink::Stopped,
    };
    LinkFacts {
        link,
        sentence: database.sentence.clone(),
        outbox: database.waiting,
    }
}

/// The Sync pane's drives (`files_sync_ipc::files_sync_overview`).
fn sync_overview(hq: &Hq, drives: &crate::drives::Drives) -> sync_view::DrivesSyncVm {
    let status = hq.status().borrow().clone();
    let (held, left_names) = {
        let domains_rx = hq.domains();
        let domains_vm = domains_rx.borrow();
        let held: Vec<(String, String, Option<Writes>)> = domains_vm
            .domains
            .iter()
            .map(|entry| {
                (
                    entry.name.clone(),
                    entry.display_name.clone(),
                    entry.files_writes.map(Writes::from),
                )
            })
            .collect();
        let left_names: HashMap<String, String> = domains_vm
            .left
            .iter()
            .map(|entry| (entry.name.clone(), entry.display_name.clone()))
            .collect();
        (held, left_names)
    };
    let mut seen = HashSet::with_capacity(held.len());
    let mut domains = Vec::with_capacity(held.len());
    for (name, display_name, writes) in held {
        seen.insert(name.clone());
        let link = link_facts(status.databases.iter().find(|db| db.name == name));
        let read = ports::open_files_with(hq, &name, false, false).and_then(|files| {
            files
                .sync_view(&display_name, writes, link.clone(), &|drive| {
                    drives.card(&name, drive)
                })
                .map_err(|error| error.to_string())
        });
        domains.push(match read {
            Ok(domain) => domain,
            Err(error) => {
                // The domain's own line says it already, with what waits: the view shows it once.
                let mut link = link;
                if let Some((why, (_, state))) = hq.unopened(&name).zip(hq.files_state(&name)) {
                    link.sentence = sync_view::unopened_sentence(why, &Layout::under(&state));
                }
                let is_said = hq.removed() || hq.unopened(&name).is_some();
                let error = if is_said { link.sentence.clone() } else { error };
                tracing::info!(target: "keeper::daemon", domain = %name, %error, "files: a domain's sync is not read");
                let mut vm =
                    sync_view::unreadable_domain(&name, &display_name, writes, link, error);
                if let Some((server, state)) = hq.safe_files_state(&name) {
                    match unreadable_drafts::inventory_scan_in(
                        &Layout::under(&state),
                        &server,
                        &name,
                    ) {
                        Ok(scan) => {
                            vm.unreadable_drafts = scan.items;
                            if scan.incomplete {
                                vm.error = unreadable_drafts::append_warning(
                                    vm.error,
                                    unreadable_drafts::UNREADABLE_SCAN_WARNING,
                                );
                            }
                        }
                        Err(scan_error) => {
                            tracing::warn!(
                                target: "keeper::daemon",
                                error = %scan_error,
                                domain = %name,
                                "files: unreadable drafts could not be scanned for unopened domain"
                            );
                            vm.error = unreadable_drafts::append_warning(
                                vm.error,
                                unreadable_drafts::UNREADABLE_SCAN_WARNING,
                            );
                        }
                    }
                }
                vm
            }
        });
    }
    for (server, name, state) in hq.files_states() {
        if seen.contains(&name) {
            continue;
        }
        let layout = Layout::under(&state);
        let (found, scan_incomplete) =
            match unreadable_drafts::inventory_scan_in(&layout, &server, &name) {
                Ok(scan) => (scan.items, scan.incomplete),
                Err(error) => {
                    tracing::warn!(
                        target: "keeper::daemon",
                        %error,
                        domain = %name,
                        "files: unreadable drafts could not be scanned for domain"
                    );
                    (Vec::new(), true)
                }
            };
        if found.is_empty() && !scan_incomplete {
            continue;
        }
        let display_name = left_names
            .get(&name)
            .cloned()
            .unwrap_or_else(|| name.clone());
        let unopened = hq.unopened(&name);
        if unopened.is_some() || hq.replica(&name).is_some() || hq.is_doubted(&name) {
            let mut link = link_facts(status.databases.iter().find(|db| db.name == name));
            if let Some(why) = unopened {
                link.sentence = sync_view::unopened_sentence(why, &layout);
            }
            let error = if scan_incomplete {
                unreadable_drafts::append_warning(
                    Some(link.sentence.clone()),
                    unreadable_drafts::UNREADABLE_SCAN_WARNING,
                )
                .unwrap_or_else(|| unreadable_drafts::UNREADABLE_SCAN_WARNING.to_owned())
            } else {
                link.sentence.clone()
            };
            let mut vm = sync_view::unreadable_domain(&name, &display_name, None, link, error);
            vm.unreadable_drafts = found;
            domains.push(vm);
        } else {
            domains.push(sync_view::left_domain_with_unreadable_scan(
                &name,
                &display_name,
                found,
                scan_incomplete,
            ));
        }
    }
    sync_view::overview(status.server, status.sentence, domains)
}

/// Every held domain's drive roots (`files_readonly_ipc::files_readonly_roots`).
fn readonly_roots(hq: &Hq) -> Vec<keeper_files::readonly::ReadOnlyRootVm> {
    let domains: Vec<(String, Option<Writes>)> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| (entry.name.clone(), entry.files_writes.map(Writes::from)))
        .collect();
    let now = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
    let mut roots = Vec::new();
    for (domain, domain_writes) in domains {
        let answered = ports::open_files_with(hq, &domain, false, true).and_then(|files| {
            files
                .drive_root_vms(domain_writes, now)
                .map_err(|error| error.to_string())
        });
        match answered {
            Ok(found) => roots.extend(found),
            Err(error) => {
                tracing::info!(target: "keeper::daemon", %domain, %error, "files: a drive root is not shown");
            }
        }
    }
    roots
}

/// The recordings of every held drive (`files_readonly_ipc::recordings_in_drives`).
fn recordings_in_drives(hq: &Hq, only: Option<RecordingsOf>) -> Vec<RecordingsInDriveVm> {
    recordings::in_domains(&domains_with_drives(hq), only, |domain| {
        read_here(hq, domain)
    })
}

fn domains_with_drives(hq: &Hq) -> Vec<String> {
    hq.domains()
        .borrow()
        .domains
        .iter()
        .filter(|entry| entry.files_writes.is_some())
        .map(|entry| entry.name.clone())
        .collect()
}

/// `domain` to be read from its rows alone. Before the server was reached they are on
/// this disk all the same.
fn read_here(hq: &Hq, domain: &str) -> Result<Files, String> {
    ports::open_files_with(hq, domain, false, true)
        .or_else(|error| ports::open_files_here(hq, domain).map_err(|_| error))
}

/// Replica identity + row counter for [`ProposalsCache`]. Keeping a [`Weak`]
/// prevents a replaced replica reopened at `rows == 0` from hitting a stale
/// cache entry.
struct ReplicaStamp {
    database: String,
    replica: Weak<dyn keeper_ports::Replica>,
    rows: u64,
}

fn same_replica_stamps(a: &[ReplicaStamp], b: &[ReplicaStamp]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.database == y.database && x.rows == y.rows && x.replica.ptr_eq(&y.replica)
        })
}

/// Cached result of [`cached_proposal_statuses`], scoped to one [`Hq`]
/// allocation so idle proposal polls hit memory instead of re-reading every
/// decided/expired proposal from SQLite.
struct ProposalsCache {
    hq: Weak<Hq>,
    server: String,
    records_json: String,
    replica_rows: Vec<ReplicaStamp>,
    bindings_rev: u64,
    earliest_open_expiry_ms: Option<u64>,
    vm: keeper_graph_api::WireProposalsVm,
}

static PROPOSALS_CACHE: LazyLock<Mutex<Option<ProposalsCache>>> =
    LazyLock::new(|| Mutex::new(None));

fn cached_proposal_statuses(
    hq: &Arc<Hq>,
    store: &Arc<crate::state::StateStore>,
    data_dir: &Path,
    records: Vec<WireProposalRecord>,
) -> keeper_graph_api::WireProposalsVm {
    let now_ms = keeper_runtime::system_now_ms();
    let server = hq.status().borrow().server.clone().unwrap_or_default();
    let mut replica_rows: Vec<ReplicaStamp> = hq
        .sources()
        .into_iter()
        .map(|s| ReplicaStamp {
            database: s.database,
            rows: s.replica.state().rows,
            replica: Arc::downgrade(&s.replica),
        })
        .collect();
    replica_rows.sort_by(|a, b| a.database.cmp(&b.database));
    let bindings_rev = keeper_files::read_only::bindings_revision();
    let records_json = serde_json::to_string(&records).ok();
    let hq_weak = Arc::downgrade(hq);

    if let Some(ref key_json) = records_json {
        let guard = PROPOSALS_CACHE
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(cached) = guard.as_ref() {
            if cached.hq.ptr_eq(&hq_weak)
                && cached.server == server
                && cached.records_json == *key_json
                && same_replica_stamps(&cached.replica_rows, &replica_rows)
                && cached.bindings_rev == bindings_rev
                && cached
                    .earliest_open_expiry_ms
                    .is_none_or(|exp| now_ms < exp)
            {
                return cached.vm.clone();
            }
        }
    }

    let wire = graph_host(hq, store, data_dir);
    let vm = keeper_graph::wire_list::wire_proposals_from(&wire, records, now_ms);

    // Cache only clean reads without open gated proposals (which need live
    // facts evaluation) or `Unknown` entries (transient unread / unsynced).
    let skip_cache = vm.failed.is_some()
        || vm.entries.iter().any(|e| {
            matches!(e.status, keeper_graph_api::WireProposalStatus::Unknown)
                || (e.gated && matches!(e.status, keeper_graph_api::WireProposalStatus::Open))
        });
    let mut guard = PROPOSALS_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if let (Some(key_json), false) = (records_json, skip_cache) {
        let earliest_open_expiry_ms = vm
            .entries
            .iter()
            .filter(|e| matches!(e.status, keeper_graph_api::WireProposalStatus::Open))
            .filter_map(|e| e.expires_at_ms)
            .min();
        *guard = Some(ProposalsCache {
            hq: hq_weak,
            server,
            records_json: key_json,
            replica_rows,
            bindings_rev,
            earliest_open_expiry_ms,
            vm: vm.clone(),
        });
    } else {
        *guard = None;
    }
    vm
}

/// The wire's view of keeperd's held domains, for Settings' proposal
/// statuses (`wire_proposals_from`): their replicas, under keeperd's policy.
fn graph_host(hq: &Hq, store: &Arc<crate::state::StateStore>, data_dir: &Path) -> GraphWireHost {
    let server = hq.status().borrow().server.clone().unwrap_or_default();
    let held = hq
        .sources()
        .into_iter()
        .map(|source| HeldDomain {
            domain: keeper_runtime_api::DomainRef::new(&server, &source.database),
            source,
        })
        .collect();
    let (store, kept) = (Arc::clone(store), data_dir.to_path_buf());
    let kept_groups = kept.clone();
    GraphWireHost::new(
        move || store.policy(),
        held,
        move |d: &keeper_runtime_api::DomainRef| {
            keeper_accounts::listable_now(&kept, &d.server, &d.domain)
        },
        data_dir.to_path_buf(),
        Arc::new(keeper_runtime::system_now_ms),
    )
    .with_groups(move |d: &keeper_runtime_api::DomainRef| {
        keeper_accounts::group_listable_now(&kept_groups, &d.server, &d.domain)
    })
}

/// Store one of the agents server's keys in `wire/state.db` and feed
/// keeper-core again (D-3): never `keeper.db`.
fn store_setting(host: &WindowHost, key: &str, value: Option<&str>) -> Result<(), WindowError> {
    host.store
        .set_agent_setting(key, value)
        .map_err(|error| refusal("state_store", error.to_string(), false))?;
    host.apply_layers();
    Ok(())
}

/// `hq_server_set` (D-3): the address checked by keeper's grammar (a
/// refused one is its sentence, and nothing is stored), stored in
/// `wire/state.db` (blank clears it), and followed by the agents server at
/// once; its status after.
async fn server_set(host: &WindowHost, url: &str) -> Answer {
    let hq = host.hq()?;
    let parsed =
        ServerUrl::parse(url).map_err(|error| hq_refusal(&HqError::Sentence(error.to_string())))?;
    store_setting(
        host,
        crate::state::SERVER_URL,
        parsed.as_ref().map(ServerUrl::as_str),
    )?;
    hq.reconcile().await.map_err(|error| hq_refusal(&error))?;
    let status = hq.status().borrow().clone();
    output(status)
}

/// `hq_server_offer`: the server a setup link named, stored and followed
/// unless this device has one by now, a settings file's too. Whether it was.
async fn server_offer(host: &WindowHost, url: &str) -> Answer {
    let hq = host.hq()?;
    let parsed =
        ServerUrl::parse(url).map_err(|error| hq_refusal(&HqError::Sentence(error.to_string())))?;
    let Some(server) = parsed.filter(ServerUrl::may_come_by_link) else {
        return output(false);
    };
    // A blank one is none: keeperd lays its own unset address over the rest as "".
    if keeper_core::config::setting_override(crate::state::SERVER_URL)
        .is_some_and(|set| !set.value.trim().is_empty())
    {
        return output(false);
    }
    let set = host
        .store
        .offer_server_url(server.as_str())
        .map_err(|error| refusal("state_store", error.to_string(), false))?;
    if set {
        host.apply_layers();
        hq.reconcile().await.map_err(|error| hq_refusal(&error))?;
    }
    output(set)
}

/// `agent_view_prefs_set` (D-3): what the patch holds stored, the agents
/// server follows, and the preferences as they read after (a settings file
/// keeps one it sets).
async fn view_prefs_set(host: &WindowHost, patch: AgentViewPrefsPatch) -> Answer {
    let hq = host.hq()?;
    if let Some(mode) = patch.view_mode {
        store_setting(
            host,
            keeper_core::registry::AGENTS_VIEW_MODE_KEY,
            Some(mode.word()),
        )?;
    }
    hq.reconcile().await.map_err(|error| hq_refusal(&error))?;
    output(hq.view_prefs())
}

/// The default agent as Settings shows it (keeper-core's
/// `Hq::default_agent`), saying a file sets `agents.default` only when one
/// does: keeperd's own stored value is not a file.
pub(crate) fn default_agent_now(
    hq: &Hq,
    data_dir: &Path,
    file_set: &[&str],
) -> Result<DefaultAgentVm, HqError> {
    let chosen = keeper_core::registry::get_agents_default(data_dir)?;
    let choices = hq.choices()?;
    let put_away = keeper_core::registry::get_default_agent_chooser_dismissed(data_dir)?;
    let file = file_set
        .contains(&"agents.default")
        .then(default_agent::file_set_sentence)
        .flatten();
    Ok(default_agent::decide(
        chosen.as_deref(),
        &choices,
        file,
        put_away.as_deref(),
        KEEPER_VERSION,
    ))
}

/// `agents_default_set` (D-3): keeper-core's shape check (its sentence), the
/// value stored in `wire/state.db` (`None` or blank clears it), and the
/// default agent as it reads after.
async fn default_set(host: &WindowHost, agent: Option<&str>) -> Answer {
    let hq = host.hq()?;
    let agent = agent.map(str::trim).filter(|agent| !agent.is_empty());
    if let Some(id) =
        agent.filter(|id| id.contains(|c: char| c.is_whitespace() || c == '@' || c == ':'))
    {
        let refused = SetDefaultError::NotAnAgent(id.to_owned());
        tracing::warn!(target: "keeper::daemon", error = %refused, "agents: the default agent was not saved");
        return Err(refusal("not_an_agent", refused.to_string(), false));
    }
    store_setting(host, "agents.default", agent)?;
    let (data_dir, file_set) = (host.data_dir.clone(), host.file_set.clone());
    tokio::task::spawn_blocking(move || default_agent_now(&hq, &data_dir, &file_set))
        .await
        .map_err(|join| refusal("join", join.to_string(), true))?
        .map_err(|error| {
            refusal(
                "read_back",
                SetDefaultError::ReadBack(error).to_string(),
                false,
            )
        })
        .and_then(output)
}

/// `device_renamed` (D-3): the name the window stored (`None`: the
/// system's) kept in `wire/state.db`, and the agents server told; its status
/// after.
async fn device_renamed(host: &WindowHost, name: Option<&str>) -> Answer {
    let hq = host.hq()?;
    store_setting(host, "device.name", name)?;
    hq.device_renamed()
        .await
        .map_err(|error| hq_refusal(&error))
        .and_then(output)
}

/// `attach_bytes_file`: a pasted attachment the window wrote as `file` (a
/// ULID, no separator) in `<data dir>/shell/attach/`, staged for a message
/// of a session, then removed (the security review). The folder and then
/// the file are opened `O_NOFOLLOW`, the file from the folder's descriptor,
/// and read and measured through its own: a name that is no ULID, a link,
/// or anything but a regular file is refused, read nothing and removed
/// nothing.
async fn attach_bytes_file(host: &WindowHost, file: BytesFile) -> Answer {
    let BytesFile {
        database,
        session_id,
        name,
        mime,
        file,
    } = file;
    let not_ours = || {
        refusal(
            "attachment",
            "the pasted attachment is not one keeper's window wrote",
            false,
        )
    };
    if ulid::Ulid::from_string(&file).is_err() || file.len() != 26 {
        return Err(not_ours());
    }
    let dir = host.data_dir.join(ATTACH_DIR);
    blocking_with(host, move |hq| {
        let (bytes, folder) = read_staged(&dir, &file, &name).map_err(|error| {
            tracing::debug!(target: "keeper::daemon", %error, "a pasted attachment was refused");
            not_ours()
        })?;
        if let Err(error) = rustix::fs::unlinkat(&folder, file.as_str(), rustix::fs::AtFlags::empty()) {
            tracing::debug!(target: "keeper::daemon", %error, "a pasted attachment's file was not removed");
        }
        let bytes = bytes.map_err(|refused| refusal("attachment", refused, false))?;
        hq.stage_bytes(&key(database, session_id), &name, &mime, bytes)
            .map_err(|error| hq_refusal(&error))
    })
    .await
}

/// The staged file `name` in folder `dir`, both opened `O_NOFOLLOW` (the
/// file from the folder's descriptor), measured and read through its own
/// descriptor no further than the bound: its bytes (or why they are over
/// the bound, naming it `shown`), and the folder it is removed from. `Err` (nothing to remove) for a link, a missing file
/// or anything but a regular file.
fn read_staged(
    dir: &Path,
    name: &str,
    shown: &str,
) -> std::io::Result<(Result<Vec<u8>, String>, rustix::fd::OwnedFd)> {
    use std::io::Read as _;

    use rustix::fs::{Mode, OFlags};
    let folder = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let opened = rustix::fs::openat(
        &folder,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?;
    let mut opened = std::fs::File::from(opened);
    let meta = opened.metadata()?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    // The bound's sentence names the file as the person pasted it.
    if let Err(refused) = keeper_hq_client::attachments::within_bound(shown, meta.len()) {
        return Ok((Err(refused.to_string()), folder));
    }
    // Read no further than the bound (and one byte past it): a file grown
    // since it was measured is refused, never read whole.
    let bound = keeper_hq_client::attachments::ATTACHMENT_MAX_BYTES;
    let mut bytes = Vec::new();
    (&mut opened)
        .take(bound.saturating_add(1))
        .read_to_end(&mut bytes)?;
    let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
    if let Err(refused) = keeper_hq_client::attachments::within_bound(shown, read) {
        return Ok((Err(refused.to_string()), folder));
    }
    Ok((Ok(bytes), folder))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        arrivals, arrives_here, read_args, Agree, DriveAt, DriveListArgs, SaveUnreadableDraftArgs,
        COMMANDS,
    };

    /// A device the account does not know yet is told that it will be, and may ask
    /// again; the id of another device is refused for good.
    #[test]
    fn arrivals_are_for_the_device_the_account_binds_here() {
        assert_eq!(arrives_here(Some("01JDESK"), "01JDESK"), Ok(()));
        let unknown = arrives_here(None, "01JDESK").expect_err("no binding yet");
        assert_eq!(unknown.detail, arrivals::NOT_KNOWN);
        assert!(unknown.retryable);
        let other = arrives_here(Some("01JOTHER"), "01JDESK").expect_err("another device");
        assert!(other.detail.contains("not authorized for arrivals"));
        assert!(!other.retryable);
    }

    /// What `drive_readers_ipc` sends over the pair is what is read here.
    #[test]
    fn a_drives_readers_are_asked_for_as_the_window_asks() {
        let at = json!({"server": "https://hq.example", "domain": "work", "drive": "files"});
        let read: DriveAt = read_args(at.clone()).expect("the drive");
        assert_eq!(
            (read.domain.as_str(), read.drive.as_str()),
            ("work", "files")
        );
        let yes: Agree = read_args(json!({"at": at, "readers_seen": ["ana"]})).expect("the yes");
        assert_eq!(yes.at.server, "https://hq.example");
        assert_eq!(yes.readers_seen, ["ana"]);
    }

    #[test]
    fn files_readonly_list_args_accept_optional_page_fields() {
        let bare: DriveListArgs =
            read_args(json!({"domain": "work", "drive": "files", "path": ""})).expect("bare");
        assert_eq!(
            (
                bare.domain.as_str(),
                bare.drive.as_str(),
                bare.path.as_str()
            ),
            ("work", "files", "")
        );
        assert_eq!(bare.after, None);
        assert_eq!(bare.limit, None);

        let paged: DriveListArgs = read_args(json!({
            "domain": "work",
            "drive": "files",
            "path": "Photos",
            "after": "cursor-1",
            "limit": 250,
        }))
        .expect("paged");
        assert_eq!(paged.after.as_deref(), Some("cursor-1"));
        assert_eq!(paged.limit, Some(250));

        assert!(read_args::<DriveListArgs>(json!({
            "domain": "work",
            "drive": "files",
            "path": "",
            "extra": true,
        }))
        .is_err());
    }

    #[test]
    fn save_unreadable_draft_args_accept_optional_destination() {
        let with_dest: SaveUnreadableDraftArgs = read_args(json!({
            "domain": "tgdrive",
            "id": "cut.json",
            "destination": "/tmp/out",
        }))
        .expect("with destination");
        assert_eq!(with_dest.destination.as_deref(), Some("/tmp/out"));

        let without_dest: SaveUnreadableDraftArgs = read_args(json!({
            "domain": "tgdrive",
            "id": "cut.json",
            "destination": null,
        }))
        .expect("null destination");
        assert_eq!(without_dest.destination, None);
    }

    #[test]
    fn every_command_is_listed_once() {
        let mut seen = std::collections::BTreeSet::new();
        for command in COMMANDS {
            assert!(seen.insert(*command), "{command} twice");
        }
    }
}
