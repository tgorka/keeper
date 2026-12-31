//! `keeper-cli`: keeper without a window (story 113.5, DF/AD-2). One command
//! line, `keeper-cli <module> <verb> [args] [--json]`, for a person or an
//! agent who drives keeper on a server, from a script or from a test. Its
//! first module is `graph` (`keeper-cli graph <verb>`): a person's device's
//! graph against a real keeper-hq. Since story 123.2 the binary composes
//! keeper's runtime with its modules ([`compose`]: `app`, `graph` and, since
//! story 123.7, `accounts`, `jobs` and `files`) and every generated verb
//! reaches its operation through the runtime's dispatcher.
//!
//! # One command line over the list (story 123.5, MA/AD-7)
//!
//! Except for `serve`, `mcp`, `context-review`, `connections`, `workflows`, `transcripts`, `voices`, `debug` and the `files`
//! verbs not on the files catalogue yet ([`files::Command`], parsed under
//! the same `files` word), verbs are generated from the catalogue ([`grammar`]);
//! `describe [words…]` lists the operations. The mode ([`modes`]): connected
//! to the listener of `--state`'s (else the app's) data directory, a thin
//! client of its list ([`thin`]); otherwise in-process, only on a state of
//! keeper-cli's own and under its lock, as `Caller::Local`; never on the
//! app's data.
//!
//! # Output
//!
//! Every verb has a human rendering, a sentence, and, with `--json`, one JSON
//! document on one line. Both come out of `output::Printer`, the only writer
//! of stdout: a command's output *is* stdout. Diagnostics (a usage error, an
//! unsupported platform) go to stderr.
//!
//! # Exit codes
//!
//! keeper-syncd's five, followed without depending on it, plus two closed
//! protection states (D-118, E02-REQ-17, INV-6): `0` success · `1` operational
//! failure · `2` configuration error · `3` a prerequisite is missing · `4` the
//! work did not run, and that is not a failure · `5` keeper's data is locked ·
//! `6` keeper's data needs recovery before opening. `2`, `3` and `6` will
//! never succeed on plain retry, `1` or `5` might (after unlocking for `5`),
//! `4` has nothing to alert about. Each module says which of its answers earns
//! which code; `app safe-to-close` alone has `10` to `15` besides ([`close`]).

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod accounts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod app_start;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod close;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod compose;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod connections;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod context_review;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod debug;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod files;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod grammar;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod graph;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod home;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod jobs;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod mcp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod modes;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod output;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod reach;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod rooms_bridge;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod runner_common;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod search;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod serve;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod shut;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod state;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod thin;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod transcripts;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod voices;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod workflows;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod workflows_proposer;

/// Everything went as asked.
const EXIT_OK: u8 = 0;
/// Something failed that might succeed later: the server, the network, storage.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const EXIT_FAILURE: u8 = 1;
/// The invocation or its inputs are wrong. Retrying changes nothing.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const EXIT_CONFIG: u8 = 2;
/// A hard prerequisite is absent: the platform, or an admitted graph worker.
const EXIT_PREREQUISITE: u8 = 3;
/// The work did not run, and that is not a failure (it waits for an approval).
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const EXIT_DEFERRED: u8 = 4;
/// keeper's data on this device is locked (D-118, E02-REQ-17).
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const EXIT_LOCKED: u8 = 5;
/// keeper's data on this device needs recovery before opening (D-118, INV-6).
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
const EXIT_RECOVERY: u8 = 6;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod cli {
    use clap::Subcommand;

    /// The commands written by hand: they are not operations of the
    /// catalogue. Every other module and verb is generated
    /// ([`super::grammar`]).
    #[derive(Subcommand)]
    pub enum Fixed {
        /// Serve keeper's local socket on this state until Ctrl-C.
        Serve(super::serve::Args),
        /// An MCP server over stdio onto keeper's socket: reads, and
        /// writes as proposals only (MA/AD-8).
        Mcp(super::mcp::Args),
        /// Review context proposals on the paired device. Reads and writes one JSON object.
        #[command(subcommand)]
        ContextReview(super::context_review::Args),
        /// What a runner asks a domain for: its connections, the run that is
        /// due, and how it ended. In-process alone, with a token file.
        Connections(super::connections::Args),
        /// Run allowlisted `workflow.run` jobs against a local T3 server.
        /// In-process alone, reading credentials from a file or environment.
        Workflows(super::workflows::Args),
        /// What the machine that hears a drive's recordings asks of the drive.
        /// In-process alone, with a token file.
        Transcripts(super::transcripts::Args),
        /// Local voices bank status, contact-link proposals/confirmations,
        /// one-command biometric forget, and privacy-safe person profiles on an explicit drive.
        Voices(super::voices::Args),
        /// Test-only verbs; not part of keeper-cli's surface.
        #[command(subcommand, hide = true)]
        Debug(super::debug::Args),
    }

    /// These commands bypass catalogue discovery and mode selection.
    pub const FIXED: &[&str] = &[
        "serve",
        "mcp",
        "context-review",
        "connections",
        "workflows",
        "transcripts",
        "voices",
        "debug",
    ];
}

/// The whole command tree over `verbs`: the hand-written commands,
/// `describe`, and one command per module of `verbs`; the `files` command
/// also holds the files verbs not on the catalogue yet.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn root(verbs: &[grammar::Verb]) -> clap::Command {
    use clap::{Arg, ArgAction, Subcommand as _};
    let cmd = clap::Command::new("keeper-cli")
        .about("keeper without a window: keeper-cli <module> <verb> [args] [--json]")
        .arg(
            Arg::new("json")
                .long("json")
                .global(true)
                .action(ArgAction::SetTrue)
                .help("Print one JSON document instead of a sentence"),
        )
        .subcommand_required(true)
        .arg_required_else_help(true);
    let cmd = cli::Fixed::augment_subcommands(cmd).subcommand(grammar::describe_command());
    let taken: Vec<String> = cmd
        .get_subcommands()
        .map(|c| c.get_name().to_owned())
        .collect();
    grammar::modules(verbs, &taken)
        .into_iter()
        .map(|module| {
            if module.get_name() == keeper_files_api::catalogue::MODULE {
                files::Command::augment_subcommands(module)
            } else {
                module
            }
        })
        .fold(cmd, clap::Command::subcommand)
}

/// A usage error from `clap`: its own text on stderr (help on stdout, exit
/// `0`), and under `--json` the error document on stdout; exit `2`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn usage(printer: &output::Printer, error: &clap::Error) -> u8 {
    use clap::error::ErrorKind;
    let _ = error.print();
    if matches!(
        error.kind(),
        ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
    ) {
        return EXIT_OK;
    }
    if printer.is_json() {
        let text = error.kind().as_str().unwrap_or("usage error").to_owned();
        let detail = error
            .to_string()
            .lines()
            .next()
            .map_or(text, |l| l.trim_start_matches("error: ").to_owned());
        printer.answer(
            &serde_json::json!({"ok": false, "error": "usage", "detail": detail}),
            |_| String::new(),
        );
    }
    EXIT_CONFIG
}

/// A usage error of keeper-cli's own: `sentence` on stderr, and under
/// `--json` the error document on stdout; exit `2`.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn usage_text(printer: &output::Printer, sentence: &str) -> u8 {
    // A diagnostic, on stderr: stdout is the answer alone.
    eprintln!("error: {sentence}");
    if printer.is_json() {
        printer.answer(
            &serde_json::json!({"ok": false, "error": "usage", "detail": sentence}),
            |_| String::new(),
        );
    }
    EXIT_CONFIG
}

/// What the command line says before any tree is built: `--json`, `--state`,
/// a help request, and the first word.
#[cfg(any(target_os = "linux", target_os = "macos"))]
struct Scan {
    json: bool,
    state: Option<std::path::PathBuf>,
    help: bool,
    version: bool,
    first: Option<String>,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Scan {
    fn of(args: &[std::ffi::OsString]) -> Self {
        let mut scan = Self {
            json: false,
            state: None,
            help: false,
            version: false,
            first: None,
        };
        let mut words = args.iter().skip(1);
        while let Some(arg) = words.next() {
            let text = arg.to_string_lossy();
            match text.as_ref() {
                "--json" => scan.json = true,
                // `--data-dir`: 114.5's name for it, on `accounts domains`.
                "--state" | "--data-dir" => {
                    scan.state = words.next().map(std::path::PathBuf::from);
                }
                "-h" | "--help" => scan.help = true,
                "-V" | "--version" => scan.version = true,
                t if t.starts_with("--state=") || t.starts_with("--data-dir=") => {
                    let value = t.split_once('=').map_or("", |(_, v)| v);
                    scan.state = Some(std::path::PathBuf::from(value));
                }
                t if !t.starts_with('-') && scan.first.is_none() => {
                    scan.first = Some(t.to_owned());
                    scan.help |= t == "help";
                }
                _ => {}
            }
        }
        scan.help |= scan.first.is_none();
        scan
    }
}

/// A hand-written command, parsed and run as before story 123.5.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn fixed(args: &[std::ffi::OsString], printer: &output::Printer) -> u8 {
    use clap::FromArgMatches as _;
    let verbs: Vec<grammar::Verb> = compose::linked()
        .into_iter()
        .map(grammar::Verb::linked)
        .collect();
    let parsed = root(&verbs)
        .try_get_matches_from(args)
        .and_then(|m| cli::Fixed::from_arg_matches(&m));
    let command = match parsed {
        Ok(command) => command,
        // A review grant accidentally passed on argv must not be echoed.
        Err(error)
            if error.use_stderr() && Scan::of(args).first.as_deref() == Some("context-review") =>
        {
            return context_review::invalid(printer);
        }
        // A runner reads one JSON line, a usage error's too.
        Err(error)
            if matches!(
                Scan::of(args).first.as_deref(),
                Some("connections" | "workflows" | "transcripts" | "voices")
            ) =>
        {
            return usage(printer, &error);
        }
        // clap's own diagnostics and code (`2`, `0` for `--help`).
        Err(error) => {
            let _ = error.print();
            return u8::try_from(error.exit_code()).unwrap_or(EXIT_CONFIG);
        }
    };
    match command {
        cli::Fixed::Serve(args) => serve::main(args, printer),
        cli::Fixed::Mcp(args) => mcp::main(args),
        cli::Fixed::ContextReview(args) => context_review::main(args, printer),
        cli::Fixed::Connections(args) => connections::main(args, printer),
        cli::Fixed::Workflows(args) => workflows::main(args, printer),
        cli::Fixed::Transcripts(args) => transcripts::main(args, printer),
        cli::Fixed::Voices(args) => voices::main(args, printer),
        cli::Fixed::Debug(args) => debug::main(args, printer),
    }
}

/// Operations whose in-process half reads one file a device keeps and opens
/// nothing else: on a named data directory they run in-process on any
/// device's (the app's too) without claiming it, taking its lock or dialling
/// its listener, as 114.5's `accounts domains --data-dir` read the kept view.
#[cfg(any(target_os = "linux", target_os = "macos"))]
const KEPT_READS: &[&str] = &["accounts.domains"];

/// The linked verb `args` call, if they parse.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn linked_verb(args: &[std::ffi::OsString]) -> Option<grammar::Verb> {
    let verbs: Vec<grammar::Verb> = compose::linked()
        .into_iter()
        .map(grammar::Verb::linked)
        .collect();
    let matches = root(&verbs).try_get_matches_from(args).ok()?;
    let (module, mm) = matches.subcommand()?;
    let (word, _) = mm.subcommand()?;
    verbs
        .into_iter()
        .find(|v| v.module == module && v.word == word)
}

/// A generated verb or `describe`: choose the mode, then build the tree from
/// the listener's list or from the linked one (MA/AD-7). A [`KEPT_READS`]
/// verb on a named data directory reads it in-process, whatever listens.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn generated(args: &[std::ffi::OsString], scan: &Scan, printer: &output::Printer) -> u8 {
    // The close check only asks a running keeper, also with `--state`: it claims no
    // directory, starts nothing and dials once.
    if scan.first.as_deref() == Some(keeper_app_api::MODULE) && !scan.help {
        if let Some(code) = close::run(args, scan.state.as_deref(), printer).await {
            return code;
        }
    }
    if let Some(state) = scan.state.as_deref().filter(|_| !scan.help) {
        if linked_verb(args).is_some_and(|v| KEPT_READS.contains(&v.id.as_str())) {
            // I2 / INV-2: if a daemon socket exists on `state`, query its
            // authoritative `ServerHello.state` (`keeperd` links `keeper-vault`
            // and catches corrupt or rolled-back envelopes). When no socket
            // stands (including paths exceeding `sun_path` or dirs without
            // `wire/`), stay strictly offline and check protection without
            // linking `keeper-vault`.
            let checked_online = if keeper_wire_api::socket_path(state).exists() {
                match modes::dial(state).await {
                    modes::Dialled::Connected(client) => {
                        if let Some(refusal) = modes::Refusal::protection_from_hello(
                            client.server_hello().state.as_deref(),
                        ) {
                            client.close().await;
                            return refusal.print(printer);
                        }
                        client.close().await;
                        true
                    }
                    modes::Dialled::Refused(refusal) if refusal.is_protection() => {
                        return refusal.print(printer);
                    }
                    modes::Dialled::Absent | modes::Dialled::Refused(_) => false,
                }
            } else {
                false
            };
            if !checked_online {
                if let Some(refusal) = modes::Refusal::protection(state::closed(state)) {
                    return refusal.print(printer);
                }
            }
            return local(state, args, printer).await;
        }
    }
    match modes::decide(scan.state.as_deref(), !scan.help).await {
        Ok(modes::Mode::Thin(client)) => thin::run(client, args, printer).await,
        Ok(modes::Mode::Local(state)) => local(&state, args, printer).await,
        // Help is answered from the linked list when nothing answers.
        Err(_) if scan.help => {
            let verbs: Vec<grammar::Verb> = compose::linked()
                .into_iter()
                .map(grammar::Verb::linked)
                .collect();
            match root(&verbs).try_get_matches_from(args) {
                Ok(_) => EXIT_CONFIG,
                Err(error) => usage(printer, &error),
            }
        }
        Err(refusal) => refusal.print(printer),
    }
}

/// How a module whose verbs were hand-written before opens its domains
/// in-process: its own arguments, read before the state is locked.
#[cfg(any(target_os = "linux", target_os = "macos"))]
enum Opened {
    Graph,
    Jobs(jobs::Opening),
    Files(files::Opening),
}

/// In-process on a state of keeper-cli's own: parse against the linked list
/// (nothing is written before the arguments are sound), then claim and lock
/// the state, and dispatch as `Caller::Local`. A [`KEPT_READS`] verb claims
/// and locks nothing: it reads its file on any data directory.
#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn local(
    state: &std::path::Path,
    args: &[std::ffi::OsString],
    printer: &output::Printer,
) -> u8 {
    let verbs: Vec<grammar::Verb> = compose::linked()
        .into_iter()
        .map(grammar::Verb::linked)
        .collect();
    let matches = match root(&verbs).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => return usage(printer, &error),
    };
    let (module, mm) = match matches.subcommand() {
        Some(("describe", m)) => {
            let words = grammar::describe_words(m);
            let operations: Vec<serde_json::Value> = verbs
                .iter()
                .filter(|v| grammar::matches_words(&v.id, &v.summary, &words))
                .map(|v| {
                    serde_json::json!({"id": v.id, "kind": v.kind.as_str(), "effect": v.effect,
                                       "summary": v.summary, "input_schema": v.input})
                })
                .collect();
            let document = serde_json::json!({
                "ok": true,
                "catalogue_digest": compose::snapshot_digest(),
                "operations": operations,
            });
            printer.answer(&document, |d| {
                d["operations"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| {
                        format!(
                            "{}  {}",
                            o["id"].as_str().unwrap_or_default(),
                            o["summary"].as_str().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            return EXIT_OK;
        }
        Some(pair) => pair,
        None => return EXIT_CONFIG,
    };
    let Some((word, vm)) = mm.subcommand() else {
        return EXIT_CONFIG;
    };
    let Some(verb) = verbs.iter().find(|v| v.module == module && v.word == word) else {
        return EXIT_CONFIG;
    };
    let deadline_ms = match grammar::deadline_ms(vm) {
        Ok(deadline) => deadline,
        Err(sentence) => return usage_text(printer, &sentence),
    };
    let parsed = match grammar::input(verb, vm) {
        Ok(parsed) => parsed,
        Err(sentence) => return usage_text(printer, &sentence),
    };
    // A flag the module takes before its verb only (`files --actor`) is the
    // module's, not the verb's.
    let many = |name: &str| -> Vec<String> {
        [vm, mm]
            .into_iter()
            .find_map(|m| m.try_get_many::<String>(name).ok().flatten())
            .map(|v| v.cloned().collect())
            .unwrap_or_default()
    };
    let local = graph::Local {
        state: state.to_path_buf(),
        url: vm.get_one::<String>(grammar::URL).cloned(),
        database: many(grammar::DATABASE),
        actor: many(grammar::ACTOR),
        client: many(grammar::CLIENT),
        worker: vm
            .get_one::<String>(grammar::WORKER)
            .map(std::path::PathBuf::from),
        macos_evidence: vm.get_flag(grammar::MACOS_EVIDENCE),
        kept: KEPT_READS.contains(&verb.id.as_str()),
    };
    if local.kept {
        return graph::run_verb(&local, verb, parsed, deadline_ms, printer).await;
    }
    if verb.domain_required() && !local.addresses_a_domain() {
        return usage_text(
            printer,
            &format!(
                "{module} {word} runs in-process with --url, --database, --actor and --client"
            ),
        );
    }
    if verb.kind == keeper_runtime_api::Kind::Stream {
        return usage_text(
            printer,
            &format!("{} is a stream: it is followed through a listener", verb.id),
        );
    }
    let opened = match verb.module.as_str() {
        keeper_jobs_api::catalogue::MODULE => jobs::Opening::of(vm).map(Opened::Jobs),
        keeper_files_api::catalogue::MODULE => files::Opening::of(vm).map(Opened::Files),
        _ => Ok(Opened::Graph),
    };
    let opened = match opened {
        Ok(opened) => opened,
        Err(sentence) => return usage_text(printer, &sentence),
    };
    let holder = format!("keeper-cli {module} {word}, pid {}", std::process::id());
    match modes::lock_local(state, &holder).await {
        Ok(modes::Local::Locked(lock)) => {
            let code = match opened {
                Opened::Jobs(opening) => {
                    jobs::run_verb(&local, &opening, verb, parsed, deadline_ms, printer).await
                }
                Opened::Files(opening) => {
                    files::run_verb(&local, opening, verb, parsed, deadline_ms, printer).await
                }
                Opened::Graph => graph::run_verb(&local, verb, parsed, deadline_ms, printer).await,
            };
            drop(lock);
            code
        }
        Ok(modes::Local::Thin(client)) => thin::run(client, args, printer).await,
        Err(refusal) => refusal.print(printer),
    }
}

fn print_version() -> std::process::ExitCode {
    use std::io::Write as _;
    let mut out = std::io::stdout().lock();
    let _ = writeln!(
        out,
        "keeper-cli {} ({})",
        env!("CARGO_PKG_VERSION"),
        env!("KEEPER_CLI_BUILD_SHA"),
    )
    .and_then(|()| out.flush());
    std::process::ExitCode::from(EXIT_OK)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn main() -> std::process::ExitCode {
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let scan = Scan::of(&args);
    if scan.version {
        return print_version();
    }
    let printer = output::Printer::new(scan.json);
    if let Err(error) = state::tell(&args) {
        let detail = error.to_string();
        printer.answer(
            &serde_json::json!({"ok": false, "error": "data", "detail": detail}),
            |_| detail.clone(),
        );
        return std::process::ExitCode::from(EXIT_FAILURE);
    }
    let code = if scan
        .first
        .as_deref()
        .is_some_and(|w| cli::FIXED.contains(&w))
    {
        fixed(&args, &printer)
    } else if let Some(code) = scan
        .first
        .as_deref()
        .filter(|w| *w == keeper_files_api::catalogue::MODULE)
        .and_then(|_| files::fixed(&args, &printer))
    {
        code
    } else if let Some(code) = scan
        .first
        .as_deref()
        .filter(|w| *w == keeper_rooms_api::MODULE)
        .and_then(|_| rooms_bridge::fixed(&args, &printer))
    {
        code
    } else {
        match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime.block_on(generated(&args, &scan, &printer)),
            Err(error) => {
                let detail = error.to_string();
                printer.answer(
                    &serde_json::json!({"ok": false, "error": "runtime", "detail": detail}),
                    |_| detail.clone(),
                );
                EXIT_FAILURE
            }
        }
    };
    std::process::ExitCode::from(code)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn main() -> std::process::ExitCode {
    if std::env::args_os()
        .skip(1)
        .any(|a| matches!(a.to_str(), Some("-V" | "--version")))
    {
        return print_version();
    }
    // A diagnostic, on stderr: there is no answer to print and no logging here.
    eprintln!("keeper-cli runs on Linux and macOS only");
    std::process::ExitCode::from(EXIT_PREREQUISITE)
}

/// [`KEPT_READS`] is pinned (story 123.7, review note 1): an entry runs
/// in-process on any device's data directory, the app's too, claiming
/// nothing and taking no lock, so each must be a linked read that opens no
/// replica there. Adding a write, or a read of a module built from replicas,
/// fails here.
#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod kept_reads {
    use super::{compose, KEPT_READS};
    use keeper_graph::module::GraphConfig;
    use keeper_runtime_api::{Effect, Kind, ProposalForm};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    const URL: &str = "https://hq.example.org";

    /// The modules `compose::modules` builds from the data directory and the
    /// server alone (accounts reads `config.state`). graph, jobs and files are
    /// built from the replicas `--database` opens, so none of their
    /// operations is ever a kept read.
    const DIRECTORY_ONLY: &[&str] = &[keeper_accounts_api::catalogue::MODULE];

    /// Every entry under `dir`: its size, modification time and bytes.
    type Tree = BTreeMap<PathBuf, (u64, Option<SystemTime>, Vec<u8>)>;

    fn tree(dir: &Path) -> Tree {
        let mut found = Tree::new();
        let mut stack = vec![dir.to_path_buf()];
        while let Some(at) = stack.pop() {
            for entry in std::fs::read_dir(&at).expect("read_dir") {
                let path = entry.expect("entry").path();
                let meta = std::fs::symlink_metadata(&path).expect("metadata");
                let bytes = if meta.is_dir() {
                    stack.push(path.clone());
                    Vec::new()
                } else {
                    std::fs::read(&path).expect("read")
                };
                found.insert(path, (meta.len(), meta.modified().ok(), bytes));
            }
        }
        found
    }

    /// Each entry is a linked operation, a query, a read with no proposal
    /// form, of a module built from the data directory alone.
    #[test]
    fn every_kept_read_is_a_linked_read_of_a_directory_only_module() {
        let linked = compose::linked();
        assert!(!KEPT_READS.is_empty());
        for id in KEPT_READS {
            let spec = linked
                .iter()
                .find(|s| s.id == *id)
                .unwrap_or_else(|| panic!("{id} is not a linked operation"));
            assert_eq!(spec.kind, Kind::Query, "{id} must be a query");
            assert_eq!(spec.effect, Effect::Read, "{id} must be a read");
            assert_eq!(spec.proposal, ProposalForm::None, "{id} proposes nothing");
            assert!(
                DIRECTORY_ONLY.contains(&spec.module()),
                "{id}: module {} is built from the replicas it opens",
                spec.module()
            );
        }
    }

    /// Composed as a kept read runs (`graph::run`: no replica bound for any
    /// module, the state the device's own directory), each entry answers
    /// from a device directory holding its database and the kept view, and
    /// leaves every entry of it as it was: no replica, journal or lock file
    /// appears, nothing is rewritten.
    #[test]
    fn every_kept_read_answers_from_the_directory_and_leaves_it_as_it_was() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("keeper.db"), b"").expect("keeper.db");
        let server = keeper_ports::server::ServerUrl::parse(URL)
            .expect("parses")
            .expect("an address");
        let view = keeper_accounts::DomainsVm {
            state: keeper_accounts::DomainsState::Current,
            ..keeper_accounts::DomainsVm::default()
        };
        let path = keeper_accounts::kept_view_path(dir.path(), &server);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("hq/servers/…");
        std::fs::write(&path, serde_json::to_vec(&view).expect("json")).expect("kept view");
        let before = tree(dir.path());

        let config = GraphConfig {
            state: dir.path().to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        };
        let (_runtime, dispatcher) =
            compose::build(config, Some(URL), Vec::new(), Vec::new(), Vec::new())
                .expect("composes");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        for id in KEPT_READS {
            let reply = runtime.block_on(dispatcher.call(id, serde_json::json!({})));
            assert!(reply.is_ok(), "{id} did not answer: {reply:?}");
        }
        assert_eq!(
            tree(dir.path()),
            before,
            "a kept read changed the directory"
        );
    }
}
