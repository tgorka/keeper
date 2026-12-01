//! `keeper-cli files`: a domain's drives from a shell.
//! `drives`, `ls`, `get`, `put`, `move`, `delete`, `propose`, `proposals`,
//! `proposal`, `decide`, `unreviewed`, `acknowledge`, `preview-reversal`,
//! `reverse` and `history` act on one `(server, domain)` through
//! `keeper-files`: a listing reads the replica alone, offline as online;
//! `get` fetches into the device's cache only what is not cached already;
//! `put` uploads, then commits, and waits in the queue when the server
//! cannot be reached; `--propose` and the review verbs drive proposals,
//! decisions, acknowledgements, reversals and history. Every verb first
//! commits what waits in the queue; a queued put whose source is gone or
//! changed is dropped and named in `flushed`, and a flush that fails is
//! reported as `flush_error` without failing the verb.
//!
//! Since story 123.7 the verbs on the files module's catalogue (`drives`,
//! `ls`, `get`, `put`) are generated from it ([`crate::grammar`]) with
//! 116.4's names and arguments: `--state --url --database --actor --client
//! [--token-env] [--wait-ms]` before or after the verb. This file is the
//! composition root's part in-process (SR-5): it opens the domain, settles
//! it, hands it to the module and prints its answer as 116.4's verbs did.
//! The verbs not on the catalogue yet ([`Command`]) are parsed under the
//! same `files` word, with the same arguments, and answered here.
//!
//! The replica, the cache (`cache/`), the upload plans (`plans/`) and the
//! queue (`files-queue.json`) live under `--state`; the bearer token is read
//! from the environment variable `--token-env` names and never printed.
//!
//! Exit codes: `0` done · `1` failed, may succeed later (server, store,
//! storage, offline, unanswered) · `2` the invocation is wrong or the server
//! refused the change for good · `4` the put waits in the queue.

mod review;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{ArgMatches, FromArgMatches as _};
use keeper_files::module::{failure_answer as files_failure, put_answer, FilesBinding, Opener};
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::catalogue::MODULE;
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{Link, LinkState, ReplicaError, ReplicaSpec, Source, StoreSlot};
use keeper_replica::transfer::{announced_store, HttpGrants, StoreTransfer, TransferConfig};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Map, Value};

use crate::grammar::{
    Parsed, Verb, ACTOR, CLIENT, DATABASE, PART_BYTES, STATE, THRESHOLD, TOKEN_ENV, URL, WAIT_MS,
};
use crate::graph::Local;
use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `--token-env`'s default.
const TOKEN_ENV_DEFAULT: &str = "KEEPER_FILES_TOKEN";
/// `--wait-ms`' default.
const WAIT_MS_DEFAULT: u64 = 5000;

/// How the domain is opened: 116.4's `--token-env`, `--wait-ms`, and the
/// hidden `--threshold` and `--part-bytes` (tests).
pub(crate) struct Opening {
    token_env: String,
    wait: Duration,
    threshold: Option<u64>,
    part_bytes: Option<u64>,
}

fn whole(matches: &ArgMatches, flag: &str) -> Result<Option<u64>, String> {
    matches
        .get_one::<String>(flag)
        .map(|text| {
            text.parse::<u64>()
                .map_err(|_| format!("--{flag}: `{text}` is not a whole number"))
        })
        .transpose()
}

impl Opening {
    /// Read from the module's arguments; the error is a usage error's sentence.
    pub(crate) fn of(matches: &ArgMatches) -> Result<Self, String> {
        Ok(Self {
            token_env: matches
                .get_one::<String>(TOKEN_ENV)
                .cloned()
                .unwrap_or_else(|| TOKEN_ENV_DEFAULT.to_owned()),
            wait: Duration::from_millis(whole(matches, WAIT_MS)?.unwrap_or(WAIT_MS_DEFAULT)),
            threshold: whole(matches, THRESHOLD)?,
            part_bytes: whole(matches, PART_BYTES)?,
        })
    }
}

/// The domain a run opens, as whom, and how.
pub(crate) struct Args {
    pub(crate) state: PathBuf,
    pub(crate) url: String,
    pub(crate) database: String,
    pub(crate) actor: String,
    pub(crate) client: String,
    pub(crate) opening: Opening,
}

impl Args {
    /// Read from the module's arguments; the error is a usage error's sentence.
    fn of(matches: &ArgMatches) -> Result<Self, String> {
        let first = |name: &str| {
            matches
                .get_many::<String>(name)
                .and_then(|mut values| values.next().cloned())
        };
        let (Some(state), Some(url), Some(database), Some(actor), Some(client)) = (
            matches.get_one::<String>(STATE).cloned(),
            matches.get_one::<String>(URL).cloned(),
            first(DATABASE),
            first(ACTOR),
            first(CLIENT),
        ) else {
            return Err(
                "files runs in-process with --state, --url, --database, --actor and \
                        --client"
                    .to_owned(),
            );
        };
        Ok(Self {
            state: PathBuf::from(state),
            url,
            database,
            actor,
            client,
            opening: Opening::of(matches)?,
        })
    }
}

/// A drive and a path in it, or an entry by id.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct Where {
    /// The drive's name.
    #[arg(long, conflicts_with = "entry")]
    pub(crate) drive: Option<String>,
    /// An entry's id, in place of a drive and path.
    #[arg(long)]
    pub(crate) entry: Option<String>,
    /// The drive-relative path (`""` is the drive's root).
    pub(crate) path: Option<String>,
}

/// Flags shared by verbs that can submit a proposal.
#[derive(clap::Args, Default, Clone, Debug)]
pub(crate) struct ProposeFlags {
    /// Submit the change as a proposal instead of applying it directly.
    #[arg(long)]
    pub(crate) propose: bool,
    /// Actor id allowed to decide the proposal (repeatable).
    #[arg(long, value_name = "ACTOR", conflicts_with = "reviewers_role")]
    pub(crate) reviewer: Vec<String>,
    /// Address the proposal to the domain's reviewer role.
    #[arg(long, conflicts_with = "reviewer")]
    pub(crate) reviewers_role: bool,
    /// Proposal expiry timestamp in milliseconds since Unix epoch.
    #[arg(long, value_name = "MS")]
    pub(crate) expires_at_ms: Option<i64>,
    /// Optional change-set ULID grouping related changes or proposals.
    #[arg(long, value_name = "ULID")]
    pub(crate) change_set: Option<String>,
}

// The `files` verbs not on the module's catalogue yet, written by hand. (A
// plain comment: a doc comment would become the `files` command's about.)
#[derive(clap::Subcommand)]
pub(crate) enum Command {
    /// Move or rename an entry directly, or propose the move.
    Move {
        #[command(flatten)]
        at: Where,
        /// Destination drive name.
        #[arg(long)]
        to_drive: String,
        /// Destination drive-relative path.
        #[arg(long)]
        to: String,
        #[command(flatten)]
        propose: ProposeFlags,
    },
    /// Delete an entry directly, or propose the deletion.
    Delete {
        #[command(flatten)]
        at: Where,
        #[command(flatten)]
        propose: ProposeFlags,
    },
    /// Propose putting a local file (equivalent to `put --propose`).
    Propose {
        /// The local file.
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        at: Where,
        #[command(flatten)]
        propose: ProposeFlags,
    },
    /// List open proposals addressed to this caller (or own revisions with `--mine`).
    Proposals {
        /// Filter to proposals in this change set.
        #[arg(long, value_name = "ID")]
        change_set: Option<String>,
        /// List this actor's own proposal revisions from the replica.
        #[arg(long)]
        mine: bool,
    },
    /// Inspect one proposal's revisions, optionally opening the latest revision's files.
    #[command(name = "proposal")]
    ProposalCmd {
        /// The proposal id.
        id: String,
        /// Fetch/open the latest revision's file contents into the cache.
        #[arg(long)]
        open: bool,
    },
    /// Approve or reject one or more proposals, or every open proposal in a change set.
    #[command(group(
        clap::ArgGroup::new("verdict")
            .required(true)
            .multiple(false)
            .args(["approve", "reject"])
    ))]
    Decide {
        /// Proposal revisions to decide, each `<proposal_id>/<revision>` as
        /// `proposals` prints it; only that revision's digest is sent.
        ids: Vec<String>,
        /// Decide every open proposal in this change set.
        #[arg(long, value_name = "ID")]
        change_set: Option<String>,
        /// Approve the named proposals.
        #[arg(long)]
        approve: bool,
        /// Reject the named proposals.
        #[arg(long)]
        reject: bool,
    },
    /// List unreviewed agent-, tool- and job-origin events.
    Unreviewed {
        /// Return events with sequence above this cursor.
        #[arg(long, default_value = "0")]
        after: String,
        /// Maximum number of events to return.
        #[arg(long, default_value_t = 100)]
        limit: u32,
        /// Filter to events in this change set.
        #[arg(long, value_name = "ID")]
        change_set: Option<String>,
    },
    /// Acknowledge one or more events, or every unreviewed event in a change set.
    Acknowledge {
        /// Event ids to acknowledge.
        ids: Vec<String>,
        /// Acknowledge every unreviewed event in this change set.
        #[arg(long, value_name = "ID")]
        change_set: Option<String>,
    },
    /// Preview the server-planned inverse of an event without applying it.
    PreviewReversal {
        /// The event id to preview reversing.
        event_id: String,
    },
    /// Apply the server-planned inverse of an event.
    Reverse {
        /// The event id to reverse.
        event_id: String,
    },
    /// Read paged event history, optionally filtered by entity, actor, origin or change set.
    History {
        /// Return events with sequence above this cursor.
        #[arg(long, default_value = "0")]
        after: String,
        /// Maximum number of events to return.
        #[arg(long, default_value_t = 100)]
        limit: u32,
        /// Filter to events touching this entity id.
        #[arg(long, value_name = "ID")]
        entity: Option<String>,
        /// Filter to events authored by this actor id.
        #[arg(long, value_name = "ID")]
        actor: Option<String>,
        /// Filter to events with this origin class (`human`, `agent`, `tool`, `import`, `job`).
        #[arg(long, value_name = "CLASS")]
        origin: Option<String>,
        /// Filter to every matching event in this change set.
        #[arg(long, value_name = "ID")]
        change_set: Option<String>,
    },
    /// Choose a folder on this device for a drive (119.1): its pinned and
    /// materialized files live there; nothing else is written in it.
    Folder {
        #[arg(long)]
        drive: String,
        /// An absolute path.
        folder: PathBuf,
    },
    /// Pin a file or folder: kept on this device and fetched as it arrives.
    /// With `--rule`, replace the drive's pin rules instead.
    Pin {
        #[command(flatten)]
        at: Where,
        /// A pin rule (gitignore dialect over drive-relative paths); repeatable.
        #[arg(long)]
        rule: Vec<String>,
    },
    /// Remove a pin.
    Unpin {
        #[command(flatten)]
        at: Where,
    },
    /// Fetch a file into its drive's folder.
    Materialize {
        #[command(flatten)]
        at: Where,
    },
    /// Let one file go from this device now.
    Dehydrate {
        #[command(flatten)]
        at: Where,
    },
    /// A release pass now, as *Release now* runs it (every drive with a
    /// folder, under its mode).
    Release,
    /// Set a drive's release mode (`--drive ""` for every drive of the
    /// domain) and its window.
    ReleaseMode {
        #[arg(long)]
        drive: String,
        /// `none` removes the setting.
        #[arg(long, value_enum)]
        mode: Option<ModeArg>,
        /// The daily slot of `scheduled`, `HH:MM`.
        #[arg(long)]
        slot: Option<String>,
        /// The release window in milliseconds (`0` releases nothing).
        #[arg(long)]
        ttl_ms: Option<u64>,
    },
}

/// A release mode as typed.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub(crate) enum ModeArg {
    None,
    Off,
    Manual,
    Scheduled,
}

impl Where {
    pub(crate) fn target(&self) -> Result<Target, Value> {
        match (&self.entry, &self.drive) {
            (Some(entry), None) if self.path.is_none() => Ok(Target::Entry(entry.clone())),
            (None, Some(drive)) => Ok(Target::Path {
                drive: drive.clone(),
                path: self.path.clone().unwrap_or_default(),
            }),
            _ => Err(failure(
                "usage",
                "name --drive <drive> [path], or --entry <id> alone",
            )),
        }
    }
}

pub(crate) fn failure(code: &str, message: &str) -> Value {
    json!({"ok": false, "code": code, "error": message})
}

/// A test build's facts overlay (122.6-AC13): the data file at the path in
/// `KEEPER_FACTS_OVERLAY` is added to the shipped one, so a listing shows a
/// fixture extractor's facts. Built only with `test-facts-overlay`.
#[cfg(feature = "test-facts-overlay")]
fn with_facts_overlay(files: Files) -> Result<Files, Value> {
    let Some(path) = std::env::var_os("KEEPER_FACTS_OVERLAY") else {
        return Ok(files);
    };
    let text = std::fs::read_to_string(&path)
        .map_err(|error| failure("facts_overlay", &error.to_string()))?;
    let catalogue = keeper_files_api::facts::Catalogue::contract()
        .map_err(|error| failure("facts_overlay", &error.to_string()))?
        .with_overlay(&text)
        .map_err(|error| failure("facts_overlay", &error.to_string()))?;
    Ok(files.with_facts_catalogue(catalogue))
}

fn replica_code(error: &ReplicaError) -> String {
    match error {
        ReplicaError::Remote { code, .. }
        | ReplicaError::Rejected { code, .. }
        | ReplicaError::Unheard { code, .. } => code.clone(),
        ReplicaError::Client(_) => "client.error".to_owned(),
        ReplicaError::NotSyncing => "client.not_syncing".to_owned(),
        ReplicaError::Closed => "client.closed".to_owned(),
    }
}

/// The exit code an answer earns.
pub(crate) fn exit_code(answer: &Value) -> u8 {
    if answer["ok"] == true {
        return match answer["outcome"].as_str() {
            Some("queued" | "sent") => EXIT_DEFERRED,
            Some("dropped") => EXIT_FAILURE,
            _ => EXIT_OK,
        };
    }
    match answer["code"].as_str().unwrap_or_default() {
        "unanswered" => EXIT_FAILURE,
        "usage"
        | "config"
        | "path_refused"
        | "name_refused"
        | "not_found"
        | "not_a_folder"
        | "not_a_file"
        | "sync.credential_refused" => EXIT_CONFIG,
        code if keeper_files_api::refusal::Code::ALL.iter().any(|known| {
            serde_json::to_value(known)
                .ok()
                .and_then(|v| v.as_str().map(str::to_owned))
                == Some(code.to_owned())
        }) =>
        {
            EXIT_CONFIG
        }
        _ => EXIT_FAILURE,
    }
}

/// The bearer token, from the environment variable `--token-env` names.
fn token(args: &Args) -> Result<String, Value> {
    match std::env::var(&args.opening.token_env) {
        Ok(token) if !token.is_empty() => Ok(token),
        _ => Err(failure(
            "config",
            &format!(
                "environment variable {} is not set or empty",
                args.opening.token_env
            ),
        )),
    }
}

/// The replica, linked to the server: reads answer from its file whether
/// or not the server answers.
fn open(args: &Args, token: &str) -> Result<Source, Value> {
    std::fs::create_dir_all(&args.state).map_err(|e| failure("storage", &e.to_string()))?;
    let url = args.url.trim_end_matches('/');
    let replica = SyncularReplica::open(ReplicaSpec {
        database: args.database.clone(),
        path: args.state.join(format!("{}.sqlite", args.database)),
        client_id: Some(args.client.clone()),
        link: Some(Link {
            base_url: format!("{url}/{}", args.database),
            token: token.to_owned(),
            store: StoreSlot::default(),
        }),
        units: keeper_files::units(&args.database, &args.actor, &args.client),
        watch_presence: None,
    })
    .map_err(|e| failure("storage", &e.to_string()))?;
    Ok(Source {
        database: args.database.clone(),
        replica: Arc::new(replica),
        actor: args.actor.clone(),
        client: args.client.clone(),
    })
}

/// `database`'s transfer on `url` (trimmed), its plans under `plans`, once
/// the server has announced its store; `None` when it cannot be reached
/// (offline: reads and the cache still answer).
fn transfer(
    url: &str,
    database: &str,
    token: &str,
    plans: PathBuf,
    opening: Option<&Opening>,
) -> Result<Option<Arc<dyn ScopedFileTransfer>>, Value> {
    let store = match announced_store(url, database, token, REQUEST_TIMEOUT) {
        Ok(store) => store,
        Err(ReplicaError::Unheard { .. } | ReplicaError::NotSyncing) => return Ok(None),
        Err(error) => return Err(failure(&replica_code(&error), &error.to_string())),
    };
    let slot = StoreSlot::default();
    slot.set(store);
    let base = format!("{url}/{database}");
    let grants = Arc::new(
        HttpGrants::new(&base, token, REQUEST_TIMEOUT)
            .map_err(|e| failure(&replica_code(&e), &e.to_string()))?,
    );
    let mut config = TransferConfig::contract(plans);
    if let Some(threshold) = opening.and_then(|o| o.threshold) {
        config.threshold = threshold;
    }
    if let Some(part_bytes) = opening
        .and_then(|o| o.part_bytes)
        .filter(|bytes| *bytes > 0)
    {
        config.part_bytes = part_bytes;
    }
    let transfer = StoreTransfer::new(grants, &base, slot, config)
        .map_err(|e| failure(&replica_code(&e), &e.to_string()))?;
    Ok(Some(Arc::new(transfer)))
}

/// The domain's [`Files`] over `source` (`url` trimmed), with a test
/// build's facts overlay.
fn files_over(
    url: &str,
    source: &Source,
    transfer: Option<&Arc<dyn ScopedFileTransfer>>,
    layout: &Layout,
) -> Result<Files, Value> {
    let files = Files::new(url, source.clone(), transfer.cloned(), layout)
        .map_err(|e| files_failure(&e))?;
    #[cfg(feature = "test-facts-overlay")]
    let files = with_facts_overlay(files)?;
    Ok(files)
}

/// The module's opener of the domain over `source`: a [`Files`] per call,
/// its drives subscribed, as the app opens one.
fn opener(
    url: String,
    source: Source,
    transfer: Option<Arc<dyn ScopedFileTransfer>>,
    layout: Layout,
) -> Opener {
    Arc::new(move || {
        let files = files_over(&url, &source, transfer.as_ref(), &layout)
            .map_err(|answer| answer["error"].as_str().unwrap_or_default().to_owned())?;
        if let Err(error) = files.subscribe_drives() {
            tracing::info!(domain = %source.database, %error, "files: the drives are not subscribed");
        }
        Ok(files)
    })
}

/// How often `settle` looks at the replica while it waits.
const SETTLE_POLL: Duration = Duration::from_millis(20);

/// Wait at most `limit` for the replica's first round, then for every drive
/// the head names: each subscribed, then waited for until its rows have
/// arrived or the server revoked it ([`Files::drives_pending`]) — not for
/// the next round alone, which may pull one drive while another waits (the
/// reserved `.keeper-logs` sorts, and is pulled, before `main`).
fn settle(source: &Source, files: &Files, limit: Duration) {
    let started = Instant::now();
    // Until `done`, the link ends, or `limit` passes.
    let wait = |done: &dyn Fn(u64) -> bool| {
        source.replica.sync_now();
        loop {
            let state = source.replica.state();
            if matches!(
                state.link,
                LinkState::Refused | LinkState::Closed | LinkState::Offline
            ) || (matches!(state.link, LinkState::Connected) && done(state.rows))
            {
                return;
            }
            let Some(left) = limit.checked_sub(started.elapsed()) else {
                return;
            };
            std::thread::sleep(left.min(SETTLE_POLL));
        }
    };
    let before = source.replica.state().rows;
    wait(&|rows| rows != before);
    if !matches!(source.replica.state().link, LinkState::Connected) {
        return;
    }
    let Ok(drives) = files.subscribe_drives() else {
        return;
    };
    // A drive list that cannot be read is not waited for.
    wait(&|_| {
        files
            .drives_pending(&drives)
            .map_or(true, |pending| pending.is_empty())
    });
}

/// Run one verb against an already-opened [`Files`] handle.
pub(crate) fn answer(files: &Files, command: &Command) -> Result<Value, Value> {
    match command {
        Command::Move {
            at,
            to_drive,
            to,
            propose,
        } => review::move_entry(
            files,
            &at.target()?,
            &Target::Path {
                drive: to_drive.clone(),
                path: to.clone(),
            },
            propose,
        ),
        Command::Delete { at, propose } => review::delete_entry(files, &at.target()?, propose),
        Command::Propose { file, at, propose } => {
            review::propose_put(files, file, &at.target()?, propose)
        }
        Command::Proposals { change_set, mine } => {
            review::proposals(files, change_set.as_deref(), *mine)
        }
        Command::ProposalCmd { id, open } => review::proposal(files, id, *open),
        Command::Decide {
            ids,
            change_set,
            approve,
            reject,
        } => review::decide(files, ids, change_set.as_deref(), *approve, *reject),
        Command::Unreviewed {
            after,
            limit,
            change_set,
        } => review::unreviewed(files, after, *limit, change_set.as_deref()),
        Command::Acknowledge { ids, change_set } => {
            review::acknowledge(files, ids, change_set.as_deref())
        }
        Command::PreviewReversal { event_id } => review::preview_reversal(files, event_id),
        Command::Reverse { event_id } => review::reverse(files, event_id),
        Command::History {
            after,
            limit,
            entity,
            actor,
            origin,
            change_set,
        } => review::history(
            files,
            after,
            *limit,
            entity.as_deref(),
            actor.as_deref(),
            origin.as_deref(),
            change_set.as_deref(),
        ),
        Command::Folder { drive, folder } => {
            files
                .set_folder(drive, folder)
                .map_err(|e| files_failure(&e))?;
            Ok(json!({ "drive": drive, "folder": folder }))
        }
        Command::Pin { at, rule } if !rule.is_empty() => {
            let drive = at
                .drive
                .clone()
                .ok_or_else(|| failure("usage", "--rule needs --drive"))?;
            files
                .set_pin_rules(&drive, rule)
                .map_err(|e| files_failure(&e))?;
            Ok(json!({ "drive": drive, "rules": rule }))
        }
        Command::Pin { at, .. } => {
            let pinned = files
                .pin(&at.target()?, &mut |_| {})
                .map_err(|e| files_failure(&e))?;
            Ok(json!({ "pinned": pinned }))
        }
        Command::Unpin { at } => {
            let was = files.unpin(&at.target()?).map_err(|e| files_failure(&e))?;
            Ok(json!({ "unpinned": was }))
        }
        Command::Materialize { at } => {
            let done = files
                .materialize(&at.target()?, &mut |_| {})
                .map_err(|e| files_failure(&e))?;
            Ok(json!({ "materialized": done }))
        }
        Command::Dehydrate { at } => match files.dehydrate(&at.target()?) {
            Ok(entry) => Ok(json!({ "released": true, "entry": entry })),
            // Already not here: nothing to do, and done (keeper-syncd's
            // `AlreadyPointer`).
            Err(FilesError::Local(refusal)) if refusal.is_noop() => Ok(json!({
                "released": false,
                "refusal": refusal,
                "sentence": refusal.sentence(),
            })),
            Err(e) => Err(files_failure(&e)),
        },
        Command::Release => {
            let passes = files
                .release(Trigger::Request)
                .map_err(|e| files_failure(&e))?;
            Ok(json!({ "release": passes }))
        }
        Command::ReleaseMode {
            drive,
            mode,
            slot,
            ttl_ms,
        } => {
            if let Some(mode) = mode {
                let mode = match (mode, slot) {
                    (ModeArg::None, _) => None,
                    (ModeArg::Off, _) => Some(ReleaseMode::Off),
                    (ModeArg::Manual, _) => Some(ReleaseMode::Manual),
                    (ModeArg::Scheduled, Some(slot)) => {
                        Some(ReleaseMode::Scheduled { slot: slot.clone() })
                    }
                    (ModeArg::Scheduled, None) => {
                        return Err(failure("usage", "scheduled needs --slot HH:MM"))
                    }
                };
                files
                    .set_release_mode(drive, mode.as_ref())
                    .map_err(|e| files_failure(&e))?;
            }
            if let Some(ttl_ms) = ttl_ms {
                files
                    .set_release_ttl(drive, *ttl_ms)
                    .map_err(|e| files_failure(&e))?;
            }
            Ok(
                json!({ "drive": drive, "card": files.drive_card(drive).map_err(|e| files_failure(&e))? }),
            )
        }
    }
}

/// A verb not on the catalogue yet, on its own opened domain, as 116.4's
/// and 119.1's verbs ran it.
fn run(args: &Args, command: &Command) -> Value {
    let token = match token(args) {
        Ok(token) => token,
        Err(answer) => return answer,
    };
    let source = match open(args, &token) {
        Ok(source) => source,
        Err(answer) => return answer,
    };
    let answer = (|| {
        let url = args.url.trim_end_matches('/');
        let transfer = transfer(
            url,
            &args.database,
            &token,
            args.state.join("plans"),
            Some(&args.opening),
        )?;
        let files = files_over(url, &source, transfer.as_ref(), &Layout::under(&args.state))?;
        settle(&source, &files, args.opening.wait);
        let (flushed, flush_error) = match files.flush() {
            Ok(reports) => (reports.iter().map(put_answer).collect::<Vec<_>>(), None),
            Err(e) => (Vec::new(), Some(files_failure(&e))),
        };
        let at = json!(files.at());
        // The success edge (119.1): the round `settle` waited for completed.
        // Pinned files arrive, and what is due is released under each
        // drive's mode; never on the verbs that set what governs it.
        let round = match command {
            Command::Folder { .. } | Command::ReleaseMode { .. } | Command::Release => None,
            _ => Some(files.on_round().map_err(|e| files_failure(&e))),
        };
        let mut answer = answer(&files, command)?;
        answer["ok"] = json!(true);
        answer["at"] = at;
        answer["flushed"] = json!(flushed);
        if let Some(flush_error) = flush_error {
            answer["flush_error"] = flush_error;
        }
        match round {
            Some(Ok(round)) => answer["round"] = json!(round),
            Some(Err(round_error)) => answer["round_error"] = round_error,
            None => {}
        }
        Ok::<Value, Value>(answer)
    })()
    .unwrap_or_else(|answer| answer);
    source.replica.close();
    source.replica.join();
    answer
}

pub(crate) fn sentence(answer: &Value) -> String {
    if answer["ok"] != true {
        return format!(
            "{}: {}",
            answer["code"].as_str().unwrap_or("error"),
            answer["error"].as_str().unwrap_or_default()
        );
    }
    if let Some(drives) = answer["drives"].as_array() {
        return drives
            .iter()
            .map(|d| {
                format!(
                    "{}\t{}",
                    d["name"].as_str().unwrap_or_default(),
                    d["root_id"].as_str().unwrap_or_default()
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(entries) = answer["entries"].as_array() {
        return entries
            .iter()
            .map(|e| {
                format!(
                    "{}\t{}\t{}\t{}\t{}",
                    e["id"].as_str().unwrap_or_default(),
                    e["kind"].as_str().unwrap_or_default(),
                    e["size"]
                        .as_u64()
                        .map_or_else(|| "-".to_owned(), |s| s.to_string()),
                    e["revision"].as_str().unwrap_or_default(),
                    e["name"].as_str().unwrap_or_default(),
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(proposals) = answer["proposals"].as_array() {
        return proposals
            .iter()
            .map(proposal_line)
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(revisions) = answer["revisions"].as_array() {
        if revisions.is_empty() {
            return format!(
                "{}: no revisions",
                answer["proposal_id"].as_str().unwrap_or_default()
            );
        }
        return revisions
            .iter()
            .map(proposal_line)
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(events) = answer["events"].as_array() {
        return events.iter().map(event_line).collect::<Vec<_>>().join("\n");
    }
    if let (Some(target), Some(status)) = (
        answer["target_event_id"].as_str(),
        answer["status"].as_str(),
    ) {
        let ops = answer["plan"].as_array().map_or(0, Vec::len);
        return format!("{target} ({status}, {ops} ops)");
    }
    if let Some(outcome) = answer["outcome"].as_str() {
        if let Some(proposal_id) = answer["proposal_id"].as_str() {
            return format!(
                "{outcome} {proposal_id}/{}",
                answer["proposal_revision"].as_str().unwrap_or_default()
            );
        }
        if let Some(items) = answer["items"].as_array() {
            return format!("{outcome}: {} items", items.len());
        }
        if let Some(targets) = answer["targets"].as_array() {
            return format!(
                "{outcome}: {} targets ({})",
                targets.len(),
                answer["event_id"].as_str().unwrap_or_default()
            );
        }
        if let Some(entry_id) = answer["entry_id"].as_str() {
            return format!("{outcome}: {entry_id} ({} bytes)", answer["size"]);
        }
        return format!(
            "{outcome}: {} (seq {})",
            answer["event_id"].as_str().unwrap_or_default(),
            answer["seq"].as_str().unwrap_or("-")
        );
    }
    format!(
        "{} ({})",
        answer["file"].as_str().unwrap_or_default(),
        if answer["fetched"] == true {
            "fetched"
        } else {
            "cached"
        }
    )
}

fn proposal_line(proposal: &Value) -> String {
    format!(
        "{}/{}\t{}\t{}",
        proposal["proposal_id"].as_str().unwrap_or_default(),
        proposal["revision"].as_str().unwrap_or_default(),
        proposal["status"].as_str().unwrap_or_default(),
        proposal["proposer_actor"].as_str().unwrap_or_default(),
    )
}

fn event_line(item: &Value) -> String {
    let event = &item["event"];
    format!(
        "{}\t{}\t{}\t{}\t{}",
        event["seq"].as_str().unwrap_or_default(),
        event["id"].as_str().unwrap_or_default(),
        event["descriptor"].as_str().unwrap_or_default(),
        event["actor_id"].as_str().unwrap_or_default(),
        event["origin_class"].as_str().unwrap_or_default(),
    )
}

/// A `files` verb not on the module's catalogue yet: parsed under the same
/// `files` word as the generated verbs (over the linked list), run here,
/// printed, and its exit code. `None` when `args` are not one: the
/// generated path parses them and answers.
pub(crate) fn fixed(args: &[OsString], printer: &Printer) -> Option<u8> {
    let verbs: Vec<Verb> = crate::compose::linked()
        .into_iter()
        .map(Verb::linked)
        .collect();
    let matches = crate::root(&verbs).try_get_matches_from(args).ok()?;
    let Some((MODULE, module)) = matches.subcommand() else {
        return None;
    };
    let (word, _) = module.subcommand()?;
    if verbs.iter().any(|v| v.module == MODULE && v.word == word) {
        return None;
    }
    let command = Command::from_arg_matches(module).ok()?;
    let args = match Args::of(module) {
        Ok(args) => args,
        Err(sentence) => return Some(crate::usage_text(printer, &sentence)),
    };
    let answer = run(&args, &command);
    printer.answer(&answer, sentence);
    Some(exit_code(&answer))
}

/// The module's answer as 116.4's verbs printed it: `ok`, and an error as
/// its code and sentence beside its structured fields (`detail`, …), as the
/// hand-written verbs printed them.
pub(crate) fn shaped(reply: Result<Value, OpError>) -> Value {
    match reply {
        Ok(Value::Object(mut map)) => {
            map.insert("ok".to_owned(), Value::Bool(true));
            Value::Object(map)
        }
        Ok(other) => json!({"ok": true, "answer": other}),
        Err(error) => {
            let mut answer = failure(&error.reason, &error.detail);
            if let (Some(Value::Object(data)), Some(map)) = (error.data, answer.as_object_mut()) {
                for (key, value) in data {
                    map.entry(key).or_insert(value);
                }
            }
            answer
        }
    }
}

/// Run one generated `files` verb in-process on `local`'s state (claimed and
/// locked by the caller), print its answer and return its exit code.
pub(crate) async fn run_verb(
    local: &Local,
    opening: Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
    printer: &Printer,
) -> u8 {
    let answer = generated(local, opening, verb, parsed, deadline_ms).await;
    printer.answer(&answer, sentence);
    exit_code(&answer)
}

async fn generated(
    local: &Local,
    opening: Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> Value {
    let (Some(url), Some(database), Some(actor), Some(client)) = (
        local.url.as_ref(),
        local.database.first(),
        local.actor.first(),
        local.client.first(),
    ) else {
        return failure(
            "usage",
            &format!(
                "files {} runs in-process with --url, --database, --actor and --client",
                verb.word
            ),
        );
    };
    let args = Args {
        state: local.state.clone(),
        url: url.clone(),
        database: database.clone(),
        actor: actor.clone(),
        client: client.clone(),
        opening,
    };
    let token = match token(&args) {
        Ok(token) => token,
        Err(answer) => return answer,
    };
    let source = match open(&args, &token) {
        Ok(source) => source,
        Err(answer) => return answer,
    };
    let answer = dispatch(&args, &token, &source, verb, parsed, deadline_ms)
        .await
        .unwrap_or_else(|answer| answer);
    source.replica.close();
    source.replica.join();
    answer
}

/// Settle the opened domain, hand it to the module, and call the verb's
/// operation through the dispatcher as `Caller::Local`.
async fn dispatch(
    args: &Args,
    token: &str,
    source: &Source,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> Result<Value, Value> {
    let url = args.url.trim_end_matches('/');
    let transfer = transfer(
        url,
        &args.database,
        token,
        args.state.join("plans"),
        Some(&args.opening),
    )?;
    let layout = Layout::under(&args.state);
    let first = files_over(url, source, transfer.as_ref(), &layout)?;
    settle(source, &first, args.opening.wait);
    drop(first);
    let binding = FilesBinding {
        server: args.url.clone(),
        domain: args.database.clone(),
        open: opener(url.to_owned(), source.clone(), transfer, layout),
    };
    let mut input: Map<String, Value> = parsed.input;
    if let Some(pointer) = &verb.domain {
        input.insert(
            pointer.trim_start_matches('/').to_owned(),
            json!({"server": args.url, "domain": args.database}),
        );
    }
    let config = crate::graph::serve_config(&args.state);
    let (_, dispatcher) = crate::compose::build(
        config,
        Some(&args.url),
        Vec::new(),
        Vec::new(),
        vec![binding],
    )
    .map_err(|error| failure("start_refused", &error.to_string()))?;
    let call = dispatcher.call(&verb.id, Value::Object(input));
    let reply = match deadline_ms {
        Some(ms) => tokio::time::timeout(Duration::from_millis(ms), call)
            .await
            .unwrap_or_else(|_| {
                Err(OpError::new(
                    ErrorCode::DeadlineExceeded,
                    "deadline_exceeded",
                    "the deadline passed",
                ))
            }),
        None => call.await,
    };
    Ok(shaped(reply))
}

/// The files module of every domain the person serves over `sources` (the
/// replicas `serve` keeps linked): each subscribed to the files' units, its
/// cache, plans and queue beside the state (`<state>/<domain>.files`), and
/// its transfer once the server announces its store under `token`.
pub(crate) fn bindings_over(
    state: &Path,
    url: &str,
    sources: &[Source],
    token: Option<&str>,
) -> Vec<FilesBinding> {
    let base = url.trim_end_matches('/');
    sources
        .iter()
        .map(|source| {
            for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
                if let Err(error) = source.replica.subscribe(unit) {
                    tracing::info!(domain = %source.database, %error, "files: a domain's files are not subscribed");
                }
            }
            let dir = state.join(format!("{}.files", source.database));
            let transfer = token.and_then(|token| {
                transfer(base, &source.database, token, dir.join("plans"), None)
                    .ok()
                    .flatten()
            });
            FilesBinding {
                server: url.to_owned(),
                domain: source.database.clone(),
                open: opener(base.to_owned(), source.clone(), transfer, Layout::under(&dir)),
            }
        })
        .collect()
}
