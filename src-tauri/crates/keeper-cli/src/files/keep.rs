//! `keeper-cli files keep` (story 119.6): a server keeps one drive's pins as
//! real files under a folder, read-only, pass after pass, thin over
//! [`Files::keep`] as keeper-syncd is over keeper-sync.
//!
//! It holds one drive (never the device log), the domain's entry sources
//! (so a labelled entry is never pinned or fetched) and nothing else; it
//! never flushes, puts or commits. The token is read only from the `0600`
//! file `--token-file` names — never argv, the environment or a URL — and
//! never printed. Each pass prints one answer (one JSON line under
//! `--json`); a local edit and a left-out entry are also named in an
//! `anomaly:` line on stderr. `--once` runs one pass and exits; otherwise it
//! runs until it is stopped, a pass when the replica's rows change or
//! `--interval-ms` passes. Killed at any point, the next start continues: a
//! file whose fetch was cut resumes from its bytes on disk, and a completed
//! one is not fetched again.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keeper_files::{Files, KeepRule, SOURCES_VARIABLE};
use keeper_ports::Unit;
use serde_json::{json, Value};

use super::{failure, files_failure, files_over, open, settle_on, token_from_file, Args};
use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_FAILURE, EXIT_OK};
use keeper_files::Layout;

/// How often the wait between passes looks at the replica.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// `files keep`'s own arguments.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct KeepArgs {
    /// The drive to keep (never the device log).
    #[arg(long)]
    pub(crate) drive: String,
    /// The folder, an absolute path outside --state.
    #[arg(long)]
    pub(crate) folder: PathBuf,
    /// Pin every file smaller than this many bytes.
    #[arg(long)]
    pub(crate) below: Option<u64>,
    /// A pin rule (gitignore dialect over drive-relative paths): a file whose
    /// path matches is pinned at any size; repeatable.
    #[arg(long)]
    pub(crate) pin: Vec<String>,
    /// One pass, then exit.
    #[arg(long)]
    pub(crate) once: bool,
    /// The most milliseconds between two passes when nothing arrives.
    #[arg(long, default_value_t = 60_000)]
    pub(crate) interval_ms: u64,
}

impl KeepArgs {
    pub(crate) fn rule(&self) -> KeepRule {
        KeepRule {
            drive: self.drive.clone(),
            folder: self.folder.clone(),
            below: self.below,
            pins: self.pin.clone(),
        }
    }
}

/// One pass's answer as the verb prints it.
fn sentence(answer: &Value) -> String {
    if answer["ok"] != true {
        return super::sentence(answer);
    }
    let count = |field: &str| answer[field].as_array().map_or(0, Vec::len);
    format!(
        "kept {} at {}: {} arrived, {} left out, {} local edits, {} failed",
        answer["drive"].as_str().unwrap_or_default(),
        answer["folder"].as_str().unwrap_or_default(),
        count("arrived"),
        count("left_out"),
        count("local_edits"),
        count("failed"),
    )
}

/// The commits waiting to be sent in the replica at `path` (none when there
/// is no replica yet), read before any network is opened.
fn unsent_commits(path: &Path) -> Result<u64, String> {
    if !path.exists() {
        return Ok(0);
    }
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| e.to_string())?;
    let table: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM sqlite_master WHERE type = 'table' \
             AND name = '_syncular_outbox')",
            [],
            |row| row.get(0),
        )
        .map_err(|e| e.to_string())?;
    if !table {
        return Ok(0);
    }
    conn.query_row("SELECT COUNT(*) FROM _syncular_outbox", [], |row| {
        row.get::<_, i64>(0)
    })
    .map(|count| u64::try_from(count).unwrap_or_default())
    .map_err(|e| e.to_string())
}

/// Run `files keep` and return its exit code: `2` when it cannot start (the
/// token file, the folder, the drive, a state holding unsent commits), else
/// after `--once`'s pass `0`, or `1` when a fetch failed and waits for the
/// next pass.
pub(crate) fn run(args: &Args, keep: &KeepArgs, printer: &Printer) -> u8 {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::WARN)
        .try_init();
    let answer = |value: &Value| printer.answer(value, sentence);
    let Some(token_file) = &args.opening.token_file else {
        answer(&failure(
            "config",
            "files keep reads its token only from --token-file (a 0600 file)",
        ));
        return EXIT_CONFIG;
    };
    let token = match token_from_file(token_file) {
        Ok(token) => token,
        Err(refused) => {
            answer(&refused);
            return EXIT_CONFIG;
        }
    };
    // A replica's round sends what its outbox holds: keep pulls only, so a
    // state with anything waiting to be sent is refused before any link.
    let replica = args.state.join(format!("{}.sqlite", args.database));
    match unsent_commits(&replica) {
        Ok(0) => {}
        Ok(count) => {
            answer(&failure(
                "config",
                &format!(
                    "{} holds {count} unsent commits; files keep never sends anything: \
                     give it a --state of its own",
                    args.state.display()
                ),
            ));
            return EXIT_CONFIG;
        }
        Err(error) => {
            answer(&failure("storage", &error));
            return EXIT_CONFIG;
        }
    }
    let source = match open(args, &token, &[Unit::of(SOURCES_VARIABLE, &args.database)]) {
        Ok(source) => source,
        Err(refused) => {
            answer(&refused);
            return super::exit_code(&refused);
        }
    };
    let code = (|| {
        let url = args.url.trim_end_matches('/');
        let rule = keep.rule();
        let held = |files: &Files| {
            files.hold_drive(&rule.drive)?;
            Ok(files
                .drives()?
                .into_iter()
                .filter(|drive| drive.name == rule.drive)
                .collect())
        };
        // The transfer is asked for again on every pass until the server
        // answers: a start while it cannot be reached is not for good.
        let mut transfer = None;
        let mut files: Option<Files> = None;
        loop {
            if transfer.is_none() {
                match super::transfer(
                    url,
                    &args.database,
                    &token,
                    args.state.join("plans"),
                    Some(&args.opening),
                ) {
                    Ok(Some(found)) => {
                        transfer = Some(found);
                        files = None;
                    }
                    Ok(None) => {}
                    Err(refused) if super::exit_code(&refused) == EXIT_CONFIG => {
                        answer(&refused);
                        return EXIT_CONFIG;
                    }
                    Err(refused) => {
                        tracing::warn!(answer = %refused, "files keep: the store is not reached; this pass fetches nothing");
                    }
                }
            }
            let current = match files.take() {
                Some(files) => files,
                None => match files_over(
                    url,
                    &source,
                    transfer.as_ref(),
                    &Layout::under(&args.state),
                    None,
                ) {
                    Ok(files) => files,
                    Err(refused) => {
                        answer(&refused);
                        return super::exit_code(&refused);
                    }
                },
            };
            settle_on(&source, &current, args.opening.wait, &held);
            let pass = match current.keep(&rule) {
                Ok(report) => {
                    let mut value = json!(report);
                    value["ok"] = json!(true);
                    value
                }
                Err(error) => files_failure(&error),
            };
            answer(&pass);
            if keep.once {
                return if pass["ok"] != true {
                    super::exit_code(&pass)
                } else if pass["failed"].as_array().is_some_and(|f| !f.is_empty()) {
                    EXIT_FAILURE
                } else {
                    EXIT_OK
                };
            }
            wait_for_rows(&source, Duration::from_millis(keep.interval_ms));
            files = Some(current);
        }
    })();
    source.replica.close();
    source.replica.join();
    code
}

/// Wait until the replica's rows change or `interval` passes.
fn wait_for_rows(source: &keeper_ports::Source, interval: Duration) {
    let started = Instant::now();
    let rows = source.replica.state().rows;
    source.replica.sync_now();
    while started.elapsed() < interval {
        std::thread::sleep(WAIT_POLL.min(interval));
        if source.replica.state().rows != rows {
            return;
        }
    }
}
