//! `keeper-cli files`: a domain's drives from a shell.
//! `drives`, `ls`, `get`, `put`, `mkdir`, `move`, `delete`, `propose`, `proposals`,
//! `proposal`, `decide`, `unreviewed`, `acknowledge`, `preview-reversal`,
//! `reverse` and `history` act on one `(server, domain)` through
//! `keeper-files`: a listing reads the replica alone, offline as online;
//! `get` fetches into the device's cache only what is not cached already;
//! `put` uploads, then commits, and waits in the queue when the server
//! cannot be reached; `mkdir` makes one empty folder (a folder already
//! there is the answer, `already_exists`, exit 0); `--propose` and the
//! review verbs drive proposals,
//! decisions, acknowledgements, reversals and history. Every verb first
//! commits what waits in the queue; a queued put whose source is gone or
//! changed is dropped and named in `flushed`, and a flush that fails is
//! reported as `flush_error` without failing the verb.
//!
//! Since story 123.7 the verbs on the files module's catalogue (`drives`,
//! `ls`, `get`, `put`, `mkdir`, `move`, `delete`, `propose`, `history`, `proposals`,
//! `proposal`, `unreviewed`, `preview-reversal`, `decide`, `acknowledge`,
//! `reverse`) are generated from it ([`crate::grammar`]) with 116.4's and
//! 116.6's names and arguments: `--state --url --database --actor --client
//! [--token-env] [--wait-ms]` before or after the verb (`--actor` before
//! it: `history`'s author filter is `--author`, and `--actor` after the verb
//! as 116.6 spelt it). This file is the composition root's part in-process
//! (SR-5): it opens the domain, settles it, hands it to the module and
//! prints its answer as the hand-written verbs did. The verbs not on the
//! catalogue yet ([`Command`]: 119.1's folder verbs) are parsed under the
//! same `files` word, with the same arguments, and answered here.
//!
//! The replica, the cache (`cache/`), the upload plans (`plans/`) and the
//! queue (`files-queue.json`) live under `--state`; the bearer token is read
//! from the environment variable `--token-env` names and never printed.
//! When a successful discovery answer no longer lists a held domain, its files
//! state is left locally and every verb refuses with `left`.
//!
//! Exit codes: `0` done · `1` failed, may succeed later (server, store,
//! storage, offline, unanswered) · `2` the invocation is wrong or the server
//! refused the change for good · `4` the put waits in the queue. `undo-burst`
//! has its own reading of them ([`undo_burst`]).

mod keep;
mod mirror;
#[cfg(test)]
mod tests;
mod undo_burst;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use clap::{ArgMatches, FromArgMatches as _};
use keeper_files::after_stop::HeldChoice;
use keeper_files::module::{
    failure_answer as files_failure, put_answer, read_what_waits, restricted_command_failure,
    restricted_maintenance_failure, FilesBinding, Opener,
};
use keeper_files::{Files, FilesError, Layout, PutReport, Target};
use keeper_files_api::catalogue::MODULE;
use keeper_files_api::local::{ReleaseMode, Trigger};
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::{
    Link, LinkState, Replica as _, ReplicaError, ReplicaSpec, Source, StoreOrigin, StoreSlot,
    WindowBase,
};
use keeper_replica::transfer::{
    announced_store, discovery_body, HttpGrants, StoreTransfer, TransferConfig,
};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Map, Value};

use crate::grammar::{
    Parsed, Verb, ACTOR, CACHE_BYTES, CLIENT, DATABASE, PART_BYTES, STATE, THRESHOLD, TOKEN_ENV,
    TOKEN_FILE, URL, WAIT_MS,
};
use crate::graph::Local;
use crate::output::Printer;
use crate::shut::{self, Shut};
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

pub(crate) use mirror::busy;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// `--token-env`'s default.
const TOKEN_ENV_DEFAULT: &str = "KEEPER_FILES_TOKEN";
/// `--wait-ms`' default.
const WAIT_MS_DEFAULT: u64 = 5000;

/// How the domain is opened: 116.4's `--token-env`, `--wait-ms`, and the
/// hidden `--threshold` and `--part-bytes` (tests); 119.6's `--token-file`
/// and `--cache-bytes`.
pub(crate) struct Opening {
    token_env: String,
    /// A `0600` file holding the token, read in place of `token_env`.
    token_file: Option<PathBuf>,
    wait: Duration,
    /// Whether `wait` was asked for, or is the default.
    wait_given: bool,
    threshold: Option<u64>,
    part_bytes: Option<u64>,
    /// The cache's ceiling in bytes: past it the least recently used bodies go.
    cache_bytes: Option<u64>,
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
        let wait_ms = whole(matches, WAIT_MS)?;
        Ok(Self {
            token_env: matches
                .get_one::<String>(TOKEN_ENV)
                .cloned()
                .unwrap_or_else(|| TOKEN_ENV_DEFAULT.to_owned()),
            token_file: matches.get_one::<String>(TOKEN_FILE).map(PathBuf::from),
            wait: Duration::from_millis(wait_ms.unwrap_or(WAIT_MS_DEFAULT)),
            wait_given: wait_ms.is_some(),
            threshold: whole(matches, THRESHOLD)?,
            part_bytes: whole(matches, PART_BYTES)?,
            cache_bytes: whole(matches, CACHE_BYTES)?,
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

impl Opening {
    /// The token's file `token_file` and `wait`, everything else as it is by
    /// default: how `connections` opens its domain.
    pub(crate) fn with_file(token_file: PathBuf, wait: Duration) -> Self {
        Self {
            token_env: String::new(),
            token_file: Some(token_file),
            wait,
            wait_given: true,
            threshold: None,
            part_bytes: None,
            cache_bytes: None,
        }
    }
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

// The `files` verbs not on the module's catalogue yet, written by hand. (A
// plain comment: a doc comment would become the `files` command's about.)
#[derive(clap::Subcommand)]
pub(crate) enum Command {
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
    /// What a drive's folder has to check since the computer stopped without warning:
    /// nothing of it is sent before you choose, for one file (`--path`) or for all.
    Check {
        #[arg(long)]
        drive: String,
        #[arg(long)]
        path: Option<String>,
        /// `theirs`: use the drive's version; yours is kept beside it as a copy, unless the
        /// drive has it already. `mine`: send mine. `read`: what was fetched again is read.
        #[arg(long, value_enum)]
        choose: Option<CheckArg>,
    },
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
    /// One page of the domain's releases (120.2): files a person released
    /// into it from other domains, by sequence. Where you cannot open every
    /// source, a release says only who released it.
    Releases {
        /// The sequence to page after (`0`: from the first).
        #[arg(long, default_value = "0")]
        after: String,
        /// The most releases on the page, 1 to 100.
        #[arg(long, default_value_t = 100)]
        limit: u32,
    },
    /// Keep one drive's pinned files as real files under a folder, read-only
    /// (119.6): pass after pass, it fetches what the rules select, never
    /// uploads, and names a local edit. The token comes from --token-file.
    Keep(keep::KeepArgs),
    /// Make one folder of a drive follow something outside: bring what a
    /// change list says, whose staged files lie beside it. Only files this
    /// identity wrote last are replaced or removed. The same list again
    /// continues a run that was cut.
    Mirror(mirror::MirrorArgs),
    /// Take back what one device did to one drive in one span of time:
    /// deletions, files it emptied, files it set back to an earlier version.
    /// It shows what would come back and asks; without a terminal it only
    /// shows. What anybody changed afterwards stays as it is.
    #[command(after_help = undo_burst::EXITS)]
    UndoBurst(undo_burst::UndoArgs),
}

/// What to do with what is to check, as typed.
#[derive(clap::ValueEnum, Clone, Copy, Debug)]
pub(crate) enum CheckArg {
    Theirs,
    Mine,
    Read,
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

pub(crate) fn replica_code(error: &ReplicaError) -> String {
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
    match answer["reason"].as_str() {
        Some(keeper_wire_api::STATE_LOCKED) => return crate::EXIT_LOCKED,
        Some(keeper_wire_api::STATE_RECOVERY) => return crate::EXIT_RECOVERY,
        _ => {}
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
        | "left"
        | "left_out"
        | "no_file_list"
        | "unknown_operation"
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

/// The bearer token: from `--token-file` when it is given, else from the
/// environment variable `--token-env` names.
fn token(args: &Args) -> Result<String, Value> {
    if let Some(path) = &args.opening.token_file {
        return token_from_file(path);
    }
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

/// The bearer token in the file at `path` (119.6): refused when its group
/// or anyone else may read it, as keeper-syncd refuses a credential file.
/// The file is opened once, never through a symlink (and never waiting on
/// a pipe), and its type and mode are read from that open file, the one
/// whose bytes are read: a path swapped between a check and a read cannot
/// hand over another file. The token is never printed; a refusal names the
/// file and its mode.
pub(crate) fn token_from_file(path: &Path) -> Result<String, Value> {
    use std::io::Read as _;

    let refused = |why: String| failure("config", &format!("token file {}: {why}", path.display()));
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let flags = i32::try_from(flags.bits()).map_err(|e| refused(e.to_string()))?;
        options.custom_flags(flags);
    }
    let mut file = options.open(path).map_err(|e| refused(e.to_string()))?;
    let meta = file.metadata().map_err(|e| refused(e.to_string()))?;
    if !meta.is_file() {
        return Err(refused("not a file".to_owned()));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(refused(format!(
                "mode {mode:04o} lets its group or others read it; it must be 0600"
            )));
        }
    }
    let mut text = String::new();
    file.read_to_string(&mut text)
        .map_err(|e| refused(e.to_string()))?;
    let token = text.trim();
    if token.is_empty() {
        return Err(refused("empty".to_owned()));
    }
    Ok(token.to_owned())
}

enum Membership {
    Listed(Option<StoreOrigin>),
    NotListed,
    Unknown(ReplicaError),
}

fn membership(url: &str, database: &str, token: &str) -> Membership {
    let body = match discovery_body(url.trim_end_matches('/'), token, REQUEST_TIMEOUT) {
        Ok(body) => body,
        Err(error) => return Membership::Unknown(error),
    };
    let Some(databases) = body.get("databases").and_then(Value::as_array) else {
        return Membership::Unknown(ReplicaError::Client(
            "databases response missing databases array".to_owned(),
        ));
    };
    if let Some(entry) = databases
        .iter()
        .find(|entry| entry.get("name").and_then(Value::as_str) == Some(database))
    {
        let store = entry
            .get("store")
            .and_then(Value::as_str)
            .and_then(StoreOrigin::parse);
        Membership::Listed(store)
    } else {
        Membership::NotListed
    }
}

fn has_other_replica(state: &Path, database: &str) -> bool {
    let own = format!("{database}.sqlite");
    let Ok(entries) = std::fs::read_dir(state) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return false;
        };
        name.ends_with(".sqlite")
            && name != "files.sqlite"
            && name != own
            && !name.ends_with(".blob-access.sqlite")
            && entry.path().is_file()
    })
}

fn replica_path(args: &Args) -> PathBuf {
    args.state.join(format!("{}.sqlite", args.database))
}

fn left_answer() -> Value {
    failure("left", keeper_files_api::local::LEFT_SENTENCE)
}

/// `source`'s files under `state`, with their transfer, for what `serve` has
/// fetched by itself; `None` when the server cannot be reached now. It
/// subscribes nothing. Blocking.
pub(crate) fn to_fetch(
    state: &Path,
    server: &str,
    source: &Source,
    token: &str,
) -> Result<Option<Files>, String> {
    let dir = state.join(format!("{}.files", source.database));
    let said = |answer: Value| answer["error"].as_str().unwrap_or_default().to_owned();
    let plans = dir.join("plans");
    let Some(transfer) = transfer(server, &source.database, token, plans, None).map_err(said)?
    else {
        return Ok(None);
    };
    files_over(
        server,
        source,
        Some(&transfer),
        &Layout::under(&dir),
        state,
        None,
    )
    .map(Some)
    .map_err(said)
}

/// Delete the SQLite database at `path`, of a domain that was left or a device
/// that was removed: its log first, which left alone would be played back into
/// the next one.
pub(crate) fn remove_database(path: &Path) {
    for suffix in ["-wal", "-shm", ""] {
        let mut file = path.as_os_str().to_os_string();
        file.push(suffix);
        if let Err(error) = std::fs::remove_file(&file) {
            if error.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(
                    path = %Path::new(&file).display(),
                    %error,
                    "a file that may not stay could not be deleted"
                );
            }
        }
    }
}

fn leave_domain(args: &Args) -> Result<(), Value> {
    let server = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    let leave_result = if has_other_replica(&args.state, &args.database) {
        keeper_files::local::fence_left(&layout, server, &args.database)
    } else {
        keeper_files::local::leave(&layout, server, &args.database)
    };
    // The text of the domain's files is in its search index too, so that goes
    // with their cache, whether the replica does or not (JS/AD-2).
    remove_database(&crate::search::file(&args.state, &args.database));
    leave_result.map_err(|e| failure("storage", &e.to_string()))?;
    let path = replica_path(args);
    if path.exists() {
        match SyncularReplica::open(ReplicaSpec {
            database: args.database.clone(),
            path: path.clone(),
            client_id: Some(args.client.clone()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        }) {
            Ok(replica) => {
                let outbox = replica.state().outbox;
                replica.close();
                replica.join();
                if outbox == 0 {
                    remove_database(&path);
                } else {
                    tracing::info!(
                        database = %args.database,
                        outbox,
                        "keeping left domain replica because it holds unsent writes"
                    );
                }
            }
            Err(error) => {
                tracing::warn!(
                    database = %args.database,
                    %error,
                    "keeping left domain replica because it could not be opened"
                );
            }
        }
    }
    Ok(())
}

/// Take the mark of a departure off if the server lists the domain to this credential again, for a
/// verb that goes on without the server otherwise: it is asked only where there is a mark.
pub(crate) fn rejoin(args: &Args, token: &str) -> Result<(), Value> {
    let server = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    if (keeper_files::local::has_left(&layout, server, &args.database)
        || keeper_files::local::waiting_of_left(&layout, server, &args.database) > 0)
        && matches!(
            membership(server, &args.database, token),
            Membership::Listed(_)
        )
    {
        keeper_files::local::clear_left(&layout, server, &args.database)
            .map_err(|e| failure("storage", &e.to_string()))?;
    }
    Ok(())
}

pub(crate) fn admit(
    args: &Args,
    token: &str,
) -> Result<Result<Option<StoreOrigin>, ReplicaError>, Value> {
    let server = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    let replica_file = replica_path(args);
    match membership(server, &args.database, token) {
        Membership::Listed(store) => {
            if keeper_files::local::has_left(&layout, server, &args.database)
                || keeper_files::local::waiting_of_left(&layout, server, &args.database) > 0
            {
                keeper_files::local::clear_left(&layout, server, &args.database)
                    .map_err(|e| failure("storage", &e.to_string()))?;
            }
            Ok(Ok(store))
        }
        Membership::NotListed => {
            let held = replica_file.exists()
                || keeper_files::local::has_left(&layout, server, &args.database);
            if held {
                leave_domain(args)?;
                Err(left_answer())
            } else {
                Err(failure(
                    "not_found",
                    &format!(
                        "the server does not open domain {} to this credential",
                        args.database
                    ),
                ))
            }
        }
        Membership::Unknown(error) => {
            if keeper_files::local::has_left(&layout, server, &args.database) {
                Err(left_answer())
            } else {
                Ok(Err(error))
            }
        }
    }
}

/// The replica, linked to the server: reads answer from its file whether
/// or not the server answers.
pub(crate) fn open(
    args: &Args,
    token: &str,
    extra: &[keeper_ports::Unit],
) -> Result<Source, Value> {
    open_as(args, token, extra, SyncularReplica::open)
}

/// The replica opened to pull only (`files keep`): refused, with the
/// `config` code, when it holds a commit to send or another `files keep`
/// holds it; it never sends anything.
pub(crate) fn open_pull_only(
    args: &Args,
    token: &str,
    extra: &[keeper_ports::Unit],
) -> Result<Source, Value> {
    open_as(args, token, extra, SyncularReplica::open_pull_only).map_err(|refused| {
        let said = refused["error"].as_str().unwrap_or_default();
        if said.starts_with(keeper_replica::PULL_ONLY) {
            failure("config", said)
        } else {
            refused
        }
    })
}

fn open_as(
    args: &Args,
    token: &str,
    extra: &[keeper_ports::Unit],
    opener: fn(ReplicaSpec) -> Result<SyncularReplica, ReplicaError>,
) -> Result<Source, Value> {
    if let Some(refusal) = crate::modes::Refusal::protection(crate::state::closed(&args.state)) {
        return Err(refusal.document());
    }
    std::fs::create_dir_all(&args.state).map_err(|e| failure("storage", &e.to_string()))?;
    let url = args.url.trim_end_matches('/');
    let replica = opener(ReplicaSpec {
        database: args.database.clone(),
        path: args.state.join(format!("{}.sqlite", args.database)),
        client_id: Some(args.client.clone()),
        link: Some(Link {
            base_url: format!("{url}/{}", args.database),
            token: token.to_owned(),
            store: StoreSlot::default(),
        }),
        units: keeper_files::units(&args.database, &args.actor, &args.client)
            .into_iter()
            .chain(extra.iter().cloned())
            .collect(),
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
    let announced = announced_store(url, database, token, REQUEST_TIMEOUT);
    transfer_from(url, database, token, plans, opening, announced)
}

pub(crate) fn transfer_from(
    url: &str,
    database: &str,
    token: &str,
    plans: PathBuf,
    opening: Option<&Opening>,
    announced: Result<Option<StoreOrigin>, ReplicaError>,
) -> Result<Option<Arc<dyn ScopedFileTransfer>>, Value> {
    let store = match announced {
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
/// build's facts overlay. `graph` is where the domain's graph queue is kept:
/// a note its person wrote in keeper loses that mark before other bytes go
/// into it (D-59). No verb reads the logs of the person's devices (D-94).
pub(crate) fn files_over(
    url: &str,
    source: &Source,
    transfer: Option<&Arc<dyn ScopedFileTransfer>>,
    layout: &Layout,
    graph: &Path,
    cache_bytes: Option<u64>,
) -> Result<Files, Value> {
    let marks = keeper_graph::written::NodeMarks::new(graph.to_path_buf(), url, source.clone());
    let files = Files::new(url, source.clone(), transfer.cloned(), layout)
        .map_err(|e| files_failure(&e))?
        .with_marks(Arc::new(marks))
        .without_passes()
        .without_logs();
    let files = match cache_bytes {
        Some(bytes) => files.with_cache_ceiling(bytes),
        None => files,
    };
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
    graph: PathBuf,
    cache_bytes: Option<u64>,
) -> Opener {
    Arc::new(move || {
        let transfer = transfer.as_ref();
        let files = files_over(&url, &source, transfer, &layout, &graph, cache_bytes)
            .map_err(|answer| answer["error"].as_str().unwrap_or_default().to_owned())?;
        if let Err(error) = files.subscribe_drives() {
            tracing::info!(domain = %source.database, %error, "files: the drives are not subscribed");
        }
        Ok(files)
    })
}

/// How long a listing by an entry's id waits for a drive's first rows when
/// `--wait-ms` does not say.
const ENTRY_WAIT: Duration = Duration::from_secs(150);
/// How often `settle` looks at the replica while it waits.
const SETTLE_POLL: Duration = Duration::from_millis(20);

/// Wait at most `limit` for the replica's first round, then for every drive
/// the head names: each subscribed, then waited for until its rows have
/// arrived or the server revoked it ([`Files::drives_pending`]) — not for
/// the next round alone, which may pull one drive while another waits (the
/// reserved `.keeper-logs` sorts, and is pulled, before `main`).
fn settle(source: &Source, files: &Files, limit: Duration) {
    settle_on(source, files, limit, &Files::subscribe_drives);
}

/// [`settle`], waiting for the drives `held` subscribes and answers.
pub(crate) fn settle_on(
    source: &Source,
    files: &Files,
    limit: Duration,
    held: &dyn Fn(&Files) -> Result<Vec<keeper_files_api::view::DriveVm>, FilesError>,
) {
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
    let Ok(drives) = held(files) else {
        return;
    };
    // A drive list that cannot be read is not waited for.
    wait(&|_| {
        files
            .drives_pending(&drives)
            .map_or(true, |pending| pending.is_empty())
    });
}

/// Rows this device has not been given yet: asking again goes on from here.
fn not_here_yet() -> Value {
    failure(
        "not_here_yet",
        "the drive's rows are still arriving; the next call goes on from here",
    )
}

/// Whether every row of every drive the domain names is on this device, waited
/// for at most `limit` while the server may still send them. A program that
/// lists a folder by its entry's id takes a name that is missing for a file
/// that is gone, so a drive that is half here answers nothing to it.
fn all_here(source: &Source, files: &Files, limit: Duration) -> Result<bool, FilesError> {
    let started = Instant::now();
    let mut drives = None;
    loop {
        let heads = source
            .replica
            .granted("files_head", keeper_files::DOMAIN_VARIABLE)?;
        if drives.is_none() && heads.contains(&source.database) {
            drives = Some(files.subscribe_drives()?);
        }
        if let Some(drives) = &drives {
            if files.drives_pending(drives)?.is_empty() {
                return Ok(true);
            }
        }
        let online = matches!(
            source.replica.state().link,
            LinkState::Connected | LinkState::Connecting
        );
        if !online || started.elapsed() >= limit {
            return Ok(false);
        }
        std::thread::sleep(SETTLE_POLL);
    }
}

/// Wait, for at most `limit`, until the server was heard in this process and
/// every row of `drive` is here. A command that writes what a drive should
/// hold goes on only then; the refusal says whether to come back.
pub(crate) fn arrived(
    source: &Source,
    files: &Files,
    drive: &str,
    limit: Duration,
) -> Result<(), Value> {
    let started = Instant::now();
    let failed = |e: ReplicaError| failure(&replica_code(&e), &e.to_string());
    let mut held = false;
    source.replica.sync_now();
    loop {
        match source.replica.state().link {
            LinkState::Connected => {
                let named: Vec<_> = files
                    .drives()
                    .map_err(|e| files_failure(&e))?
                    .into_iter()
                    .filter(|named| named.name == drive)
                    .collect();
                if named.is_empty() {
                    let heads = source
                        .replica
                        .granted("files_head", keeper_files::DOMAIN_VARIABLE)
                        .map_err(failed)?;
                    if heads.contains(&source.database) {
                        return Err(failure("not_found", &format!("drive {drive}")));
                    }
                } else if !held {
                    files.hold_drive(drive).map_err(|e| files_failure(&e))?;
                    held = true;
                } else if files
                    .drives_pending(&named)
                    .map_err(|e| files_failure(&e))?
                    .is_empty()
                {
                    // A drive the server refuses is not pending either.
                    let key = keeper_files_api::ids::drive_key(&source.database, drive);
                    let window = WindowBase::along(keeper_files::DRIVE_VARIABLE);
                    let refused = source.replica.revoked_units(&window).map_err(failed)?;
                    if refused.contains(&key) {
                        return Err(failure(
                            "forbidden",
                            "the server gives this credential no rows of the drive",
                        ));
                    }
                    return Ok(());
                }
            }
            LinkState::Connecting => {}
            LinkState::Refused => {
                return Err(failure(
                    "sync.credential_refused",
                    "the server refused this credential",
                ));
            }
            LinkState::Offline | LinkState::Closed | LinkState::Local => {
                return Err(failure("offline", "the server is not reached"));
            }
        }
        if started.elapsed() >= limit {
            return Err(not_here_yet());
        }
        std::thread::sleep(SETTLE_POLL);
    }
}

/// Run one verb against an already-opened [`Files`] handle.
#[cfg(test)]
pub(crate) fn answer(files: &Files, command: &Command) -> Result<Value, Value> {
    answer_with(files, files, command, files_failure, files_failure)
}

/// Run one verb using `files` for full-store maintenance and `view` for
/// caller-scoped reads and held-file choices.
fn answer_with(
    files: &Files,
    view: &Files,
    command: &Command,
    on_command_error: fn(&FilesError) -> Value,
    on_maintenance_error: fn(&FilesError) -> Value,
) -> Result<Value, Value> {
    let cmd_err = |e: FilesError| on_command_error(&e);
    let maint_err = |e: FilesError| on_maintenance_error(&e);
    match command {
        Command::Folder { drive, folder } => {
            files.set_folder(drive, folder).map_err(cmd_err)?;
            Ok(json!({ "drive": drive, "folder": folder }))
        }
        Command::Pin { at, rule } if !rule.is_empty() => {
            let drive = at
                .drive
                .clone()
                .ok_or_else(|| failure("usage", "--rule needs --drive"))?;
            files.set_pin_rules(&drive, rule).map_err(cmd_err)?;
            Ok(json!({ "drive": drive, "rules": rule }))
        }
        Command::Pin { at, .. } => {
            let pinned = files.pin(&at.target()?, &mut |_| {}).map_err(cmd_err)?;
            let pinned = view
                .filter_pinned(pinned)
                .map_err(cmd_err)?
                .ok_or_else(|| files_failure(&FilesError::Private))?;
            Ok(json!({ "pinned": pinned }))
        }
        Command::Unpin { at } => {
            let was = files.unpin(&at.target()?).map_err(cmd_err)?;
            Ok(json!({ "unpinned": was }))
        }
        Command::Materialize { at } => {
            let done = files
                .materialize(&at.target()?, &mut |_| {})
                .map_err(cmd_err)?;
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
            Err(e) => Err(cmd_err(e)),
        },
        Command::Release => {
            let passes = files.release(Trigger::Request).map_err(maint_err)?;
            let mut filtered = Vec::with_capacity(passes.len());
            for pass in passes {
                filtered.push(view.filter_drive_release(pass).map_err(cmd_err)?);
            }
            Ok(json!({ "release": filtered }))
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
                    .map_err(cmd_err)?;
            }
            if let Some(ttl_ms) = ttl_ms {
                files.set_release_ttl(drive, *ttl_ms).map_err(cmd_err)?;
            }
            let mut card = json!(view.drive_card(drive).map_err(cmd_err)?);
            // How much of the drive is here counts files that a program is told nothing of.
            if let Some(card) = card.as_object_mut() {
                for counted in ["materialized", "materializedBytes", "pinned"] {
                    card.remove(counted);
                }
            }
            Ok(json!({ "drive": drive, "card": card }))
        }
        Command::Check {
            drive,
            path,
            choose,
        } => {
            let choice = choose.map(|choose| match choose {
                CheckArg::Theirs => HeldChoice::Theirs,
                CheckArg::Mine => HeldChoice::Mine,
                CheckArg::Read => HeldChoice::Read,
            });
            let mut chosen = 0;
            if let Some(choice) = choice {
                chosen = view
                    .choose_held(drive, path.as_deref(), choice, None)
                    .map_err(cmd_err)?;
                files.on_round().map_err(maint_err)?;
            } else if let Some(path) = path.as_deref() {
                view.check_held_path_visible(drive, path).map_err(cmd_err)?;
            }
            let held = view.held_files(drive).map_err(cmd_err)?;
            Ok(json!({ "drive": drive, "chosen": chosen, "held": held }))
        }
        Command::Releases { after, limit } => {
            let page = files.releases(after, *limit).map_err(cmd_err)?;
            Ok(releases_answer(&page, &|actor| files.actor_name(actor)))
        }
        Command::Keep(keep) => {
            let report = files.keep(&keep.rule()).map_err(cmd_err)?;
            Ok(json!({ "keep": report }))
        }
        // It holds its state's lock and reads its list first ([`mirror::run`]).
        Command::Mirror(_) => Err(failure("usage", "files mirror runs on a state of its own")),
        // It shows and asks before anything is sent ([`undo_burst::run`]).
        Command::UndoBurst(_) => Err(failure("usage", "files undo-burst runs by itself")),
    }
}

/// A page of `files.releases` as the verb prints it: each release with the
/// sentence a caller outside its sources reads in place of its origin.
fn releases_answer(
    page: &keeper_files_api::agent_write::ReleasesPage,
    name: &dyn Fn(&str) -> String,
) -> Value {
    let releases: Vec<Value> = page
        .releases
        .iter()
        .map(|release| {
            let mut shown = json!(release);
            if release.origin.is_none() {
                shown["sentence"] = json!(format!(
                    "released by {} from a domain you cannot open",
                    name(&release.released_by_actor)
                ));
            }
            shown
        })
        .collect();
    json!({ "releases": releases, "scanned_through": page.scanned_through })
}

/// The door over `args`' domain for a verb not on the catalogue yet, with the files as this verb
/// holds them: what it just put is read where it lies.
fn open_door(
    args: &Args,
    url: &str,
    source: &Source,
    transfer: Option<Arc<dyn ScopedFileTransfer>>,
) -> keeper_private::Door {
    let binding = FilesBinding {
        server: url.to_owned(),
        domain: args.database.clone(),
        open: opener(
            url.to_owned(),
            source.clone(),
            transfer,
            Layout::under(&args.state),
            args.state.clone(),
            args.opening.cache_bytes,
        ),
    };
    shut::door(&args.state, vec![binding])
}

/// What place `command` asks about, and whether it changes it.
fn command_place(command: &Command) -> (Value, bool) {
    match command {
        Command::Pin { at, .. }
        | Command::Unpin { at }
        | Command::Materialize { at }
        | Command::Dehydrate { at } => (
            json!({"drive": at.drive, "entry": at.entry, "path": at.path}),
            false,
        ),
        Command::Check {
            drive,
            path: Some(path),
            choose,
        } => (json!({"drive": drive, "path": path}), choose.is_some()),
        _ => (Value::Null, false),
    }
}

/// `answer` of a verb not on the catalogue yet, as a caller on the socket would
/// have it: refused where `command` is about something marked private, and without
/// what says something of that.
fn through(
    args: &Args,
    source: &Source,
    door: &keeper_private::Door,
    command: &Command,
    answer: impl FnOnce() -> Result<Value, Value>,
) -> Result<Value, Value> {
    let url = args.url.trim_end_matches('/');
    let refused = |error: OpError| failure(&error.reason, &error.detail);
    let unknown = |error: ReplicaError| match &error {
        ReplicaError::Remote { code, message, .. } if code == keeper_private::BEHIND => {
            failure(code, message)
        }
        _ => failure("replica", &error.to_string()),
    };
    let whole = |was| shut::whole(door, url, source, was).map_err(refused);
    let was = whole(None)?;
    let (place, changes) = command_place(command);
    if door.names(url, source, &place, changes).map_err(unknown)? {
        return Err(refused(shut::refused()));
    }
    let reads = matches!(
        command,
        Command::Releases { .. }
            | Command::ReleaseMode {
                mode: None,
                ttl_ms: None,
                ..
            }
            | Command::Check { choose: None, .. }
    );
    // Why it did not go may name a file as well as an answer does.
    let (answer, is_done) = match answer() {
        Ok(answer) => (answer, true),
        Err(why) => (why, false),
    };
    if !reads && is_done {
        // A mutation already committed: return the filtered answer when
        // settled, or seal it rather than falsely refusing a completed write.
        let settled = door
            .left_out(url, source, Duration::ZERO)
            .ok()
            .flatten()
            .filter(|now| was.covers(now) && was.is_unbroken(now));
        if settled.is_some() {
            if let Ok(Some(told)) = door.without(url, source, answer) {
                return Ok(told);
            }
        }
        return Ok(json!({"ok": true}));
    }
    let now = whole(Some(&was))?;
    if !was.is_unbroken(&now) {
        return Err(failure(
            keeper_private::BEHIND,
            keeper_private::BEHIND_SENTENCE,
        ));
    }
    let told = door.without(url, source, answer).map_err(unknown)?;
    let told = told.ok_or_else(|| refused(shut::refused()))?;
    if is_done {
        Ok(told)
    } else {
        Err(told)
    }
}

/// Execute one hand-written `files` verb through the door over an already-opened
/// domain handle, sanitizing maintenance and command errors so restricted views
/// never observe raw storage/row messages or hidden identifiers.
pub(crate) fn run_opened(
    args: &Args,
    url: &str,
    source: &Source,
    transfer: Option<Arc<dyn ScopedFileTransfer>>,
    files: &Files,
    command: &Command,
) -> Result<Value, Value> {
    let door = open_door(args, url, source, transfer);
    let unknown = |error: ReplicaError| match &error {
        ReplicaError::Remote { code, message, .. } if code == keeper_private::BEHIND => {
            failure(code, message)
        }
        _ => failure("replica", &error.to_string()),
    };
    shut::whole(&door, url, source, None).map_err(|error| failure(&error.reason, &error.detail))?;
    let view = files.view_behind(&door);
    read_what_waits(files, &view);
    let visible_put_ids: std::collections::HashSet<String> = view
        .pending()
        .unwrap_or_default()
        .into_iter()
        .map(|put| put.request_id)
        .collect();
    let mut saves = serde_json::Map::new();
    let mut flushed = Vec::new();
    match files.flush() {
        Ok(reports) => {
            let seen = |report: &&PutReport| visible_put_ids.contains(&report.waited_as);
            let told: Vec<Value> = reports.iter().filter(seen).map(put_answer).collect();
            // Nobody has read yet what was just sent, a conflict copy above all.
            let sent = json!({ "flushed": told });
            door.read_sent(url, source, &sent).map_err(unknown)?;
            for answer in told {
                flushed.extend(door.without(url, source, answer).map_err(unknown)?);
            }
        }
        Err(e) => {
            saves.insert("flush_error".to_owned(), restricted_maintenance_failure(&e));
        }
    }
    saves.insert("flushed".to_owned(), json!(flushed));
    let at = json!(files.at());
    // The success edge (119.1): the round `settle` waited for completed.
    // Pinned files arrive, and what is due is released under each
    // drive's mode; never on the verbs that set what governs it.
    let round = match command {
        Command::Folder { .. }
        | Command::ReleaseMode { .. }
        | Command::Release
        | Command::Releases { .. } => None,
        _ => files.on_round().err(),
    };
    // What the round did is about files nobody asked for here, and a number tells of them, too.
    if let Some(e) = round {
        saves.insert("round_error".to_owned(), restricted_maintenance_failure(&e));
    }
    // What became of the saves that waited is said once, so with a refusal as well.
    let said = |mut answer: Value| {
        if let Some(answer) = answer.as_object_mut() {
            answer.extend(saves);
        }
        answer
    };
    let answered = through(args, source, &door, command, || {
        answer_with(
            files,
            &view,
            command,
            restricted_command_failure,
            restricted_maintenance_failure,
        )
    });
    let mut answer = match answered {
        Ok(answer) => said(answer),
        Err(why) => return Err(said(why)),
    };
    answer["ok"] = json!(true);
    answer["at"] = at;
    Ok(answer)
}

/// A verb not on the catalogue yet, on its own opened domain, as 116.4's
/// and 119.1's verbs ran it.
fn run(args: &Args, command: &Command) -> Value {
    let token = match token(args) {
        Ok(token) => token,
        Err(answer) => return answer,
    };
    let announced = match admit(args, &token) {
        Ok(announced) => announced,
        Err(answer) => return answer,
    };
    let source = match open(args, &token, &[]) {
        Ok(source) => source,
        Err(answer) => return answer,
    };
    let answer = (|| {
        let url = args.url.trim_end_matches('/');
        let transfer = transfer_from(
            url,
            &args.database,
            &token,
            args.state.join("plans"),
            Some(&args.opening),
            announced,
        )?;
        let files = files_over(
            url,
            &source,
            transfer.as_ref(),
            &Layout::under(&args.state),
            &args.state,
            args.opening.cache_bytes,
        )?;
        settle(&source, &files, args.opening.wait);
        run_opened(args, url, &source, transfer, &files, command)
    })()
    .unwrap_or_else(|answer| answer);
    source.replica.close();
    source.replica.join();
    answer
}

pub(crate) fn sentence(answer: &Value) -> String {
    sentence_with_actors(answer, &std::collections::BTreeMap::new())
}

fn sentence_with_actors(
    answer: &Value,
    actors: &std::collections::BTreeMap<String, String>,
) -> String {
    if answer["ok"] != true {
        if matches!(
            answer["reason"].as_str(),
            Some(keeper_wire_api::STATE_LOCKED | keeper_wire_api::STATE_RECOVERY)
        ) {
            return format!(
                "Failed: {} ({}).",
                answer["error"].as_str().unwrap_or("UNAVAILABLE"),
                answer["detail"].as_str().unwrap_or_default()
            );
        }
        return format!(
            "{}: {}",
            answer["code"].as_str().unwrap_or("error"),
            answer["error"].as_str().unwrap_or_default()
        );
    }
    if let Some(id) = answer["id"].as_str().filter(|id| {
        answer.as_object().is_some_and(|o| o.len() == 2)
            && keeper_files_api::evidence::is_memory_id(id)
    }) {
        return format!("Memory request {id} acknowledged.");
    }
    if let Some(candidate) = answer["candidate"].as_object() {
        let origin = &answer["origin"];
        let citation = &candidate["citation"];
        return format!(
            "Untrusted {} / {} ({}), state {}\nProposed {}\nCurrent {}\nSource {} at {} bytes {}..{}\nFrom {actor:?} on {client:?} ({model:?} / {prompt:?}), audience {audience:?}\nReview revision {}. Use --json for full history.",
            candidate["kind"], candidate["topic"], candidate["id"], answer["state"],
            candidate["statement"], answer["current"]["statement"], citation["entry_id"],
            citation["revision"], citation["byte_start"], citation["byte_end"], answer["revision"],
            actor=origin["actor"].as_str().unwrap_or_default(),
            client=origin["client"].as_str().unwrap_or_default(),
            model=origin["model"].as_str().unwrap_or_default(),
            prompt=origin["prompt"].as_str().unwrap_or_default(),
            audience=origin["audience"].as_str().unwrap_or_default()
        );
    }
    if let Some(excerpt) = answer["excerpt"].as_str() {
        // Quote and escape terminal controls, including embedded line breaks.
        return format!("Untrusted excerpt: {excerpt:?}");
    }
    if answer["allowed"] == true {
        return "Context access allowed.".to_owned();
    }
    if let (Some(complete), Some(items)) =
        (answer["complete"].as_bool(), answer["items"].as_array())
    {
        let coverage = if complete { "complete" } else { "incomplete" };
        let exact = &answer["exact"];
        if let (Some(edges), Some(neighbours)) = (
            exact["edge_count"].as_u64(),
            exact["neighbour_count"].as_u64(),
        ) {
            return format!("Evidence ({coverage}), {edges} edges and {neighbours} neighbours.");
        }
        return format!(
            "Evidence ({coverage}), {} sources. Use --json for citations.",
            items.len()
        );
    }
    if answer["outside_content"].is_boolean() {
        return text_lines(answer);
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
            .map(|p| proposal_line(p, actors))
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
            .map(|r| proposal_line(r, actors))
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
    if answer.get("chosen").is_some() {
        return held_lines(answer);
    }
    // `get`: the cached file's path alone, so a shell reads it as `lfs-object`
    // printed the store's (119.6); `fetched` says whether it travelled.
    answer["file"].as_str().unwrap_or_default().to_owned()
}

/// Said with every answer, whatever there is: this command is not told whether something is
/// left out of it.
const HELD_ELSEWHERE: &str = "Private files, and files whose version on the drive this computer has not read, are named on the drive's card in keeper's window alone.";

/// What a drive's folder has to check, for a person: how many, then each with its sentence.
fn held_lines(answer: &Value) -> String {
    let (held, count) = (&answer["held"], |key: &str| answer["held"][key].as_u64());
    let mut lines = vec![match held.is_null() {
        true => "Nothing to check that this command may show.".to_owned(),
        false => format!(
            "{} to check, {} on the way, {} missing, {} fetched again, {} that cannot be read",
            count("toCheck").unwrap_or_default(),
            count("coming").unwrap_or_default(),
            count("missing").unwrap_or_default(),
            count("back").unwrap_or_default(),
            count("unread").unwrap_or_default()
        ),
    }];
    lines.extend(held["looking"].as_str().map(str::to_owned));
    for line in held["lines"].as_array().into_iter().flatten() {
        // A name may hold what a terminal takes for a command.
        let path = line["path"].as_str().unwrap_or_default();
        lines.push(format!(
            "{path:?}: {}",
            line["sentence"].as_str().unwrap_or_default()
        ));
    }
    lines.push(HELD_ELSEWHERE.to_owned());
    lines.join("\n")
}

/// A page of `files.text` for a person: how to take it, then the text or why there
/// is none, then where it goes on. A terminal takes some signs in a text as
/// commands, so they are written out.
fn text_lines(answer: &Value) -> String {
    let said = |key: &str| answer[key].as_str().map(str::to_owned);
    let text = said("text").map(|text| {
        let mut shown = String::with_capacity(text.len());
        for c in text.replace("\r\n", "\n").chars() {
            match c.is_control() && !matches!(c, '\n' | '\t') {
                true => shown.extend(c.escape_default()),
                false => shown.push(c),
            }
        }
        shown
    });
    let more = said("next").map(|next| format!("There is more: --after {next}"));
    let lines = [said("read_as"), said("note"), text, more];
    lines.into_iter().flatten().collect::<Vec<_>>().join("\n")
}

fn proposal_line(proposal: &Value, actors: &std::collections::BTreeMap<String, String>) -> String {
    let actor = proposal["proposer_actor"].as_str().unwrap_or_default();
    let shown_actor = actors
        .get(actor)
        .filter(|name| !name.is_empty())
        .map_or(actor, String::as_str);
    format!(
        "{}/{}\t{}\t{}",
        proposal["proposal_id"].as_str().unwrap_or_default(),
        proposal["revision"].as_str().unwrap_or_default(),
        proposal["status"].as_str().unwrap_or_default(),
        crate::runner_common::sanitize_single_line(shown_actor, 128, actor),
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
    if let Some(refusal) = crate::modes::Refusal::protection(crate::state::closed(&args.state)) {
        return Some(refusal.print(printer));
    }
    match &command {
        Command::Keep(keep) => return Some(keep::run(&args, keep, printer)),
        Command::Mirror(mirror) => return Some(mirror::run(&args, mirror, printer)),
        Command::UndoBurst(undo) => return Some(undo_burst::run(&args, undo, printer)),
        _ => {}
    }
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
    let (answer, actors) = generated_with_actors(local, opening, verb, parsed, deadline_ms).await;
    printer.answer(&answer, |value| sentence_with_actors(value, &actors));
    exit_code(&answer)
}

pub(crate) fn is_context_query(id: &str) -> bool {
    matches!(
        id,
        "files.context_read"
            | "files.context_check"
            | "files.context_evidence"
            | "files.context_release"
            | "files.memory_inspect"
    )
}

fn open_generated(
    args: &mut Args,
    token: &str,
    id: &str,
) -> Result<(Source, Option<tempfile::TempDir>), Value> {
    if is_context_query(id) {
        return open_pull_only(args, token, &[]).map(|source| (source, None));
    }
    // A decision needs a remote command. Pull-only refuses commands, while
    // opening the normal replica could immediately push unrelated edits.
    // Start with a private empty state and keep it until the owner has joined.
    let scratch = if id == "files.memory_review" {
        let dir = tempfile::Builder::new()
            .prefix("review-")
            .tempdir_in(&args.state)
            .map_err(|e| failure("storage", &e.to_string()))?;
        args.state = dir.path().to_owned();
        Some(dir)
    } else {
        None
    };
    open(args, token, &[]).map(|source| (source, scratch))
}

#[cfg_attr(not(test), allow(dead_code))]
async fn generated(
    local: &Local,
    opening: Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> Value {
    generated_with_actors(local, opening, verb, parsed, deadline_ms)
        .await
        .0
}

async fn generated_with_actors(
    local: &Local,
    opening: Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> (Value, std::collections::BTreeMap<String, String>) {
    let empty = std::collections::BTreeMap::new();
    let (Some(url), Some(database), Some(actor), Some(client)) = (
        local.url.as_ref(),
        local.database.first(),
        local.actor.first(),
        local.client.first(),
    ) else {
        return (
            failure(
                "usage",
                &format!(
                    "files {} runs in-process with --url, --database, --actor and --client",
                    verb.word
                ),
            ),
            empty,
        );
    };
    let mut args = Args {
        state: local.state.clone(),
        url: url.clone(),
        database: database.clone(),
        actor: actor.clone(),
        client: client.clone(),
        opening,
    };
    let token = match token(&args) {
        Ok(token) => token,
        Err(answer) => return (answer, empty),
    };
    let announced = match admit(&args, &token) {
        Ok(announced) => announced,
        Err(answer) => return (answer, empty),
    };
    let (source, _scratch) = match open_generated(&mut args, &token, &verb.id) {
        Ok(source) => source,
        Err(answer) => return (answer, empty),
    };
    if verb.id == "files.text" {
        learn_whose(&args, &token, &source).await;
    } else if matches!(verb.id.as_str(), "files.proposals" | "files.proposal") {
        let domain = keeper_runtime_api::DomainRef::new(&args.url, &args.database);
        let held = keeper_graph::wire_host::HeldDomain {
            domain: domain.clone(),
            source: source.clone(),
        };
        crate::reach::follow_directory(&[held], &[domain], crate::reach::DIRECTORY_WAIT).await;
    }
    let answer = dispatch(&args, &token, &source, verb, parsed, deadline_ms, announced)
        .await
        .unwrap_or_else(|answer| answer);
    let actors = if matches!(verb.id.as_str(), "files.proposals" | "files.proposal") {
        resolve_proposal_actors(&source, &answer)
    } else {
        empty
    };
    source.replica.close();
    source.replica.join();
    (answer, actors)
}

fn resolve_proposal_actors(
    source: &Source,
    answer: &Value,
) -> std::collections::BTreeMap<String, String> {
    let mut actors = std::collections::BTreeMap::new();
    let list = answer["proposals"]
        .as_array()
        .or_else(|| answer["revisions"].as_array());
    let Some(items) = list else {
        return actors;
    };
    for item in items {
        let Some(actor_id) = item["proposer_actor"].as_str() else {
            continue;
        };
        if actor_id.is_empty() || actors.contains_key(actor_id) {
            continue;
        }
        let name = source
            .replica
            .query(
                "SELECT display_name FROM actors WHERE id = ?1",
                &[Value::String(actor_id.to_owned())],
            )
            .ok()
            .and_then(|rows| rows.into_iter().next())
            .and_then(|row| {
                row.get("display_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .filter(|name| !name.is_empty());
        if let Some(name) = name {
            actors.insert(actor_id.to_owned(), name);
        }
    }
    actors
}

/// Have what says whose drive this is, and whose text a file holds (D-98): the
/// domain's kind, kept beside this state, its directory, which the units of the
/// files do not bring, and its map. Where neither the server nor this device says
/// whose the drive is, the verb is refused; without the map a text is outside content.
async fn learn_whose(args: &Args, token: &str, source: &Source) {
    let (state, url, token) = (args.state.clone(), args.url.clone(), token.to_owned());
    let kept = tokio::task::spawn_blocking(move || {
        crate::reach::keep_discovered(&state, &url, &token).map_err(|why| why.sentence)
    });
    if let Ok(Err(why)) = kept.await {
        tracing::info!(%why, "files: the domain's kind is as it was kept");
    }
    let domain = keeper_runtime_api::DomainRef::new(&args.url, &args.database);
    let held = keeper_graph::wire_host::HeldDomain {
        domain: domain.clone(),
        source: source.clone(),
    };
    crate::reach::follow_directory(&[held], &[domain], crate::reach::DIRECTORY_WAIT).await;
    let started = Instant::now();
    loop {
        let here = source
            .replica
            .granted("kg_nodes", keeper_files::graph::GRAPH_VARIABLE);
        let here = here.is_ok_and(|graphs| graphs.contains(&source.database));
        let online = matches!(
            source.replica.state().link,
            LinkState::Connected | LinkState::Connecting
        );
        if here || !online || started.elapsed() >= args.opening.wait {
            return;
        }
        tokio::time::sleep(SETTLE_POLL).await;
    }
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
    announced: Result<Option<StoreOrigin>, ReplicaError>,
) -> Result<Value, Value> {
    let url = args.url.trim_end_matches('/');
    let layout = Layout::under(&args.state);
    // Whether a listing by an entry's id speaks of a drive that is all here.
    let mut half = false;
    let transfer = if is_context_query(&verb.id) || verb.id == "files.memory_review" {
        None
    } else {
        let transfer = transfer_from(
            url,
            &args.database,
            token,
            args.state.join("plans"),
            Some(&args.opening),
            announced,
        )?;
        let first = files_over(
            url,
            source,
            transfer.as_ref(),
            &layout,
            &args.state,
            args.opening.cache_bytes,
        )?;
        settle(source, &first, args.opening.wait);
        if verb.id == "files.ls" && parsed.input.contains_key("entry") {
            let limit = if args.opening.wait_given {
                args.opening.wait
            } else {
                ENTRY_WAIT
            };
            half = !all_here(source, &first, limit).map_err(|e| files_failure(&e))?;
        }
        transfer
    };
    let binding = FilesBinding {
        server: args.url.clone(),
        domain: args.database.clone(),
        open: opener(
            url.to_owned(),
            source.clone(),
            transfer,
            layout,
            args.state.clone(),
            args.opening.cache_bytes,
        ),
    };
    let mut input: Map<String, Value> = parsed.input;
    if let Some(pointer) = &verb.domain {
        input.insert(
            pointer.trim_start_matches('/').to_owned(),
            json!({"server": args.url, "domain": args.database}),
        );
    }
    let config = crate::graph::serve_config(&args.state);
    let judged = FilesBinding {
        server: binding.server.clone(),
        domain: binding.domain.clone(),
        open: Arc::clone(&binding.open),
    };
    let door = shut::door(&args.state, vec![judged]);
    let (_, dispatcher) = crate::compose::build_files_cli(
        config,
        Some(&args.url),
        Vec::new(),
        Vec::new(),
        vec![binding],
        &door,
    )
    .map_err(|error| failure("start_refused", &error.to_string()))?;
    if let Some(ms) = deadline_ms {
        door.ends_at(Instant::now() + Duration::from_millis(ms));
    }
    let shut = Arc::new(Shut {
        door,
        server: args.url.clone(),
        sources: vec![source.clone()],
    });
    let call = shut.call(&dispatcher, &verb.id, Value::Object(input));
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
    let answer = shaped(reply);
    // Offline, what this device holds is the answer; what it does not hold is
    // not missing from the drive.
    let online = matches!(
        source.replica.state().link,
        LinkState::Connected | LinkState::Connecting
    );
    let code = answer.get("code").and_then(Value::as_str);
    let is_behind_answer = matches!(code, Some(keeper_private::BEHIND | "marks_moved"));
    if half && !is_behind_answer && (online || code == Some("not_found")) {
        return Err(not_here_yet());
    }
    Ok(answer)
}

/// The files module of every domain the person serves over `sources` (the
/// replicas `serve` keeps linked): each subscribed to the files' units, its
/// cache, plans and queue beside the state (`<state>/<domain>.files`), and
/// its transfer once the server announces its store under `token`.
///
/// The transfer is asked for at each open until the server has announced
/// it (M-714-4): a server that cannot be reached leaves the cache to answer
/// (`docs/sync.md` §23), and asks again at the next open, so a revocation
/// made while it was down is heard; a credential the server refuses fails
/// the open, and no cached body is handed out under it. Once announced, the
/// transfer asks the server for every hand-out itself.
pub(crate) fn bindings_over(
    state: &Path,
    url: &str,
    sources: &[Source],
    token: Option<&str>,
) -> Vec<FilesBinding> {
    bindings_with(state, url, sources, token, true)
}

/// Like [`bindings_over`], without subscribing units on `sources`: for a
/// read-only [`keeper_private::Door`] that reads already-subscribed files and
/// never alters replica subscriptions on unlisted or pull-only domains.
pub(crate) fn door_bindings(
    state: &Path,
    url: &str,
    sources: &[Source],
    token: Option<&str>,
) -> Vec<FilesBinding> {
    bindings_with(state, url, sources, token, false)
}

fn bindings_with(
    state: &Path,
    url: &str,
    sources: &[Source],
    token: Option<&str>,
    subscribe: bool,
) -> Vec<FilesBinding> {
    let base = url.trim_end_matches('/');
    sources
        .iter()
        .map(|source| {
            if subscribe {
                for unit in keeper_files::units(&source.database, &source.actor, &source.client) {
                    if let Err(error) = source.replica.subscribe(unit) {
                        tracing::info!(domain = %source.database, %error, "files: a domain's files are not subscribed");
                    }
                }
            }
            let dir = state.join(format!("{}.files", source.database));
            let found: std::sync::Mutex<Option<Arc<dyn ScopedFileTransfer>>> =
                std::sync::Mutex::new(None);
            let (url, base) = (url.to_owned(), base.to_owned());
            let (token, source, plans) = (token.map(str::to_owned), source.clone(), dir.join("plans"));
            let (layout, graph) = (Layout::under(&dir), state.to_path_buf());
            let domain = source.database.clone();
            let open: Opener = Arc::new(move || {
                let held = {
                    let mut found = found
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if found.is_none() {
                        if let Some(token) = token.as_deref() {
                            *found = transfer(&base, &source.database, token, plans.clone(), None)
                                .map_err(|answer| {
                                    answer["error"].as_str().unwrap_or_default().to_owned()
                                })?;
                        }
                    }
                    found.clone()
                };
                opener(
                    base.clone(),
                    source.clone(),
                    held,
                    layout.clone(),
                    graph.clone(),
                    None,
                )()
            });
            FilesBinding {
                server: url,
                domain,
                open,
            }
        })
        .collect()
}

/// The domains of `sources` as this device holds them, for a reading that asks no
/// server (D-78): no transfer and no subscription.
pub(crate) fn bindings_here(state: &Path, url: &str, sources: &[Source]) -> Vec<FilesBinding> {
    let base = url.trim_end_matches('/');
    let binding = |source: &Source| {
        let layout = Layout::under(&state.join(format!("{}.files", source.database)));
        let (base, held) = (base.to_owned(), source.clone());
        FilesBinding {
            server: url.to_owned(),
            domain: source.database.clone(),
            open: Arc::new(move || {
                Files::new(&base, held.clone(), None, &layout).map_err(|error| error.to_string())
            }),
        }
    };
    sources.iter().map(binding).collect()
}
