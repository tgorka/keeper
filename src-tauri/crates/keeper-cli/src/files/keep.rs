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

use std::path::PathBuf;
use std::time::{Duration, Instant};

use keeper_files::{Files, KeepRule, SOURCES_VARIABLE};
use keeper_ports::Unit;
use serde_json::{json, Value};

use super::{failure, files_failure, files_over, open_pull_only, settle_on, token_from_file, Args};
use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_FAILURE, EXIT_OK};
use keeper_files::Layout;

/// How often the wait between passes looks at the replica.
const WAIT_POLL: Duration = Duration::from_millis(250);

/// How long a pass reads texts nobody has read yet before it keeps what it knows.
const READS: Duration = Duration::from_secs(120);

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

/// Run `files keep` and return its exit code: `2` when it cannot start (the
/// token file, the folder, the drive, a state holding unsent commits or
/// held by another `files keep`), else after `--once`'s pass `0`, or `1`
/// when a fetch failed and waits for the next pass.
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
    if let Err(refused) = super::rejoin(args, &token) {
        answer(&refused);
        return super::exit_code(&refused);
    }
    // keep pulls only: its replica is opened to pull only, refused when it
    // holds anything waiting to be sent, and never sends anything.
    let source = match open_pull_only(args, &token, &[Unit::of(SOURCES_VARIABLE, &args.database)]) {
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
        let shared_transfer: std::sync::Arc<
            std::sync::Mutex<
                Option<std::sync::Arc<dyn keeper_ports::transfer::ScopedFileTransfer>>,
            >,
        > = std::sync::Arc::new(std::sync::Mutex::new(None));
        let mut files: Option<Files> = None;
        // What is marked private is not fetched into the kept folder. One that is marked
        // later stays in it for now, and is named no more. Share keep's own layout and transfer so
        // judged bytes stay in `<state>/cache` and no extra units are subscribed.
        let keep_binding = keeper_files::module::FilesBinding {
            server: url.to_owned(),
            domain: args.database.clone(),
            open: {
                let (url, source, shared, layout, state, cache_bytes) = (
                    url.to_owned(),
                    source.clone(),
                    std::sync::Arc::clone(&shared_transfer),
                    Layout::under(&args.state),
                    args.state.clone(),
                    args.opening.cache_bytes,
                );
                std::sync::Arc::new(move || {
                    let held = shared
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .clone();
                    super::opener(
                        url.clone(),
                        source.clone(),
                        held,
                        layout.clone(),
                        state.clone(),
                        cache_bytes,
                    )()
                })
            },
        };
        let door = crate::shut::door(&args.state, vec![keep_binding]);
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
                        *shared_transfer
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner) =
                            Some(std::sync::Arc::clone(&found));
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
                    &args.state,
                    None,
                ) {
                    Ok(files) => files.behind(&door),
                    Err(refused) => {
                        answer(&refused);
                        return super::exit_code(&refused);
                    }
                },
            };
            settle_on(&source, &current, args.opening.wait, &held);
            // A pass goes over the kept drive: its unlabelled texts are read first.
            let output = match door.read_drive(url, &source, &rule.drive, READS) {
                Err(keeper_ports::ReplicaError::Remote { code, message, .. })
                    if code == keeper_private::BEHIND =>
                {
                    failure(&code, &message)
                }
                read_result => {
                    if let Err(error) = read_result {
                        tracing::warn!(%error, "files keep: which files are private is not known");
                    }
                    let pass = match current.keep(&rule) {
                        Ok(report) => {
                            let mut value = json!(report);
                            value["ok"] = json!(true);
                            value
                        }
                        Err(error) => files_failure(&error),
                    };
                    // A file it kept may have become private since the last pass.
                    // When the keep pass already succeeded, seal rather than
                    // falsely refusing a completed pass.
                    let succeeded = pass.get("ok").and_then(Value::as_bool) == Some(true);
                    match door.without(url, &source, pass.clone()) {
                        Ok(told) => told.unwrap_or_else(|| json!({"ok": pass["ok"]})),
                        Err(_) if succeeded => json!({"ok": true}),
                        Err(keeper_ports::ReplicaError::Remote { code, message, .. })
                            if code == keeper_private::BEHIND =>
                        {
                            failure(&code, &message)
                        }
                        Err(error) => failure("replica", &error.to_string()),
                    }
                }
            };
            answer(&output);
            if keep.once {
                return if output["ok"] != true {
                    super::exit_code(&output)
                } else if output["failed"].as_array().is_some_and(|f| !f.is_empty()) {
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
