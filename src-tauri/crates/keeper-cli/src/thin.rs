//! The thin client (story 123.5; SR-3, XR-4, MA/AD-7 mode 3): connected to
//! a listener, the verbs are the listener's `describe`, beside the linked
//! verbs it does not list. A differing catalogue digest is said once on
//! stderr and changes nothing else; an input the listener refuses is its
//! `INVALID_ARGUMENT`, naming the field. One call per run, `door: cli`; it
//! carries no token: the socket is the authority.

use std::ffi::OsString;

use clap::parser::ValueSource;
use clap::ArgMatches;
use keeper_runtime_api::Kind;
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Code, Describe, DescribeOutput, Detail, Door, WireError};
use serde_json::{json, Map, Value};

use crate::grammar::{self, Verb};
use crate::output::Printer;
use crate::{
    EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_LOCKED, EXIT_OK, EXIT_PREREQUISITE,
    EXIT_RECOVERY,
};

/// `graph decide`'s sentence as a thin client (XR-4).
pub const DECIDE_ELSEWHERE: &str = "a proposal is decided in keeper's Settings, or, with keeper quit, by a `keeper-cli` state of your own — never over the socket";

/// The client's sentence for a linked verb the listener does not list, by
/// the operation's class (XR-4).
#[must_use]
pub fn unlisted_sentence(id: &str, effect: &str) -> &'static str {
    match effect {
        // The one decision no command line takes, with keeper quit or not (D-97).
        "decide" if id == "files.start_removal" => keeper_files::module::NOT_BY_A_COMMAND,
        "decide" => DECIDE_ELSEWHERE,
        "secret" => "a secret is handled in keeper itself — never over the socket",
        _ => "the keeper listening here does not offer this operation",
    }
}

/// The exit code a wire error earns (MA/AD-7 *exit codes*, D-118 E02-REQ-17):
/// decided on the code and keeper's `reason`, never on the sentence.
#[must_use]
pub fn exit_for(error: &WireError) -> u8 {
    match error.code {
        Code::NotFound | Code::InvalidArgument => EXIT_CONFIG,
        Code::Refused => EXIT_PREREQUISITE,
        Code::Cancelled if error.reason.as_deref() == Some("not_started") => EXIT_DEFERRED,
        Code::Unavailable if error.reason.as_deref() == Some(keeper_wire_api::STATE_LOCKED) => {
            EXIT_LOCKED
        }
        Code::Unavailable if error.reason.as_deref() == Some(keeper_wire_api::STATE_RECOVERY) => {
            EXIT_RECOVERY
        }
        Code::Unavailable
        | Code::Conflict
        | Code::DeadlineExceeded
        | Code::ResourceExhausted
        | Code::Internal
        | Code::Cancelled => EXIT_FAILURE,
    }
}

/// The `--json` error document of a wire error, `detail` its sentence.
///
/// To preserve `INV-2` JSON parity when protection is off, `"reason"` is
/// emitted only for protection reasons (`"locked"`, `"recovery"`).
#[must_use]
pub fn error_document(error: &WireError, detail: &str) -> Value {
    let mut document = json!({
        "ok": false,
        "error": error.code.as_str(),
        "detail": detail,
        "retryable": error.retryable,
    });
    if let Some(reason) = error.reason.as_deref().filter(|reason| {
        matches!(
            *reason,
            keeper_wire_api::STATE_LOCKED | keeper_wire_api::STATE_RECOVERY
        )
    }) {
        document["reason"] = json!(reason);
    }
    if let Some(field) = &error.field {
        document["field"] = json!(field);
    }
    if let Some(request_id) = &error.request_id {
        document["request_id"] = json!(request_id);
    }
    document
}

fn fail(printer: &Printer, error: &WireError, detail: &str) -> u8 {
    let code = error.code.as_str();
    printer.answer(&error_document(error, detail), |_| {
        format!("Failed: {code} ({detail}).")
    });
    exit_for(error)
}

fn cli() -> CallOptions {
    CallOptions {
        door: Some(Door::Cli),
        ..CallOptions::default()
    }
}

fn asks_for_help(args: &[OsString]) -> bool {
    let mut first = None;
    for arg in args.iter().skip(1) {
        let text = arg.to_string_lossy();
        if matches!(text.as_ref(), "-h" | "--help") {
            return true;
        }
        if !text.starts_with('-') && first.is_none() {
            first = Some(text == "help");
        }
    }
    first.unwrap_or(true)
}

/// Serve one invocation through `client`.
pub async fn run(client: Box<Client>, args: &[OsString], printer: &Printer) -> u8 {
    if matches!(
        client.server_hello().state.as_deref(),
        Some(keeper_wire_api::STATE_LOCKED | keeper_wire_api::STATE_RECOVERY)
    ) && asks_for_help(args)
    {
        let verbs: Vec<Verb> = crate::compose::linked()
            .into_iter()
            .map(Verb::linked)
            .collect();
        return match crate::root(&verbs).try_get_matches_from(args) {
            Ok(_) => EXIT_CONFIG,
            Err(error) => crate::usage(printer, &error),
        };
    }
    let request = Describe {
        detail: Some(Detail::Full),
        door: Some(Door::Cli),
        ..Describe::default()
    };
    let described = match client.describe(request).await {
        Ok(described) => described,
        Err(error) => return fail(printer, &error, &error.message.clone()),
    };
    let ours = crate::compose::snapshot_digest();
    if described.catalogue_digest != ours {
        // A diagnostic, once, on stderr (SR-3): never an exit code.
        eprintln!(
            "warning: keeper here lists catalogue {} and this keeper-cli was built with {}; \
             the verbs are the listener's",
            described.catalogue_digest, ours
        );
    }
    let verbs = verbs(&described);
    let matches = match crate::root(&verbs).try_get_matches_from(args) {
        Ok(matches) => matches,
        Err(error) => return crate::usage(printer, &error),
    };
    match matches.subcommand() {
        Some(("describe", m)) => {
            let words = grammar::describe_words(m);
            let operations: Vec<&keeper_wire_api::OperationEntry> = described
                .operations
                .iter()
                .filter(|e| grammar::matches_words(&e.id, &e.summary, &words))
                .collect();
            let document = json!({
                "ok": true,
                "envelope": described.envelope,
                "app_version": described.app_version,
                "catalogue_digest": described.catalogue_digest,
                "operations": operations,
            });
            printer.answer(&document, |_| {
                operations
                    .iter()
                    .map(|e| format!("{}  {}", e.id, e.summary))
                    .collect::<Vec<_>>()
                    .join("\n")
            });
            EXIT_OK
        }
        Some((module, mm)) => {
            let Some((word, vm)) = mm.subcommand() else {
                return EXIT_CONFIG;
            };
            let Some(verb) = verbs.iter().find(|v| v.module == module && v.word == word) else {
                return EXIT_CONFIG;
            };
            call(client, verb, mm, vm, printer).await
        }
        None => EXIT_CONFIG,
    }
}

/// The listener's verbs, then the linked ones it does not list (XR-4).
fn verbs(described: &DescribeOutput) -> Vec<Verb> {
    let linked = crate::compose::linked();
    let mut verbs: Vec<Verb> = described
        .operations
        .iter()
        .map(|entry| {
            let spec = linked.iter().find(|s| s.id == entry.id).copied();
            Verb::described(entry, spec)
        })
        .collect();
    for spec in linked {
        if !described.operations.iter().any(|e| e.id == spec.id) {
            let mut verb = Verb::linked(spec);
            verb.unlisted = true;
            verbs.push(verb);
        }
    }
    verbs
}

/// The `(server, domain)` pair for `--database`: the listener's visible
/// domain of that name, or its one visible domain when none is named. A name
/// the listener does not show is sent as it is, so the listener answers.
async fn target(client: &Client, database: Option<&String>) -> Option<Value> {
    let visible = client
        .call("app.domains", json!({}), cli())
        .await
        .ok()
        .and_then(|answer| answer["domains"].as_array().cloned())
        .unwrap_or_default();
    let found = match database {
        Some(name) => visible.iter().find(|d| d["domain"] == name.as_str()),
        None if visible.len() == 1 => visible.first(),
        None => None,
    };
    match (found, database) {
        (Some(d), _) => Some(json!({"server": d["server"], "domain": d["domain"]})),
        (None, Some(name)) => Some(json!({"server": "", "domain": name})),
        (None, None) => None,
    }
}

async fn call(
    client: Box<Client>,
    verb: &Verb,
    mm: &ArgMatches,
    vm: &ArgMatches,
    printer: &Printer,
) -> u8 {
    for flag in grammar::IN_PROCESS_ONLY {
        // A module's own flags (`jobs`' `--token-env`) exist on its verbs only;
        // one it takes before its verb alone (`files`' `--actor`) on the module.
        let given = |m: &ArgMatches| {
            m.try_contains_id(flag).unwrap_or(false)
                && m.value_source(flag) == Some(ValueSource::CommandLine)
        };
        let given = given(vm) || given(mm);
        if given {
            let document = json!({
                "ok": false,
                "error": "flag_refused",
                "detail": format!(
                    "--{flag} is refused here: keeper is listening, and its server, actor and client are its own"
                ),
            });
            let detail = document["detail"].as_str().unwrap_or_default().to_owned();
            printer.answer(&document, |_| detail);
            return EXIT_CONFIG;
        }
    }
    let deadline_ms = match grammar::deadline_ms(vm) {
        Ok(deadline) => deadline,
        Err(sentence) => return crate::usage_text(printer, &sentence),
    };
    let parsed = match grammar::input(verb, vm) {
        Ok(parsed) => parsed,
        Err(sentence) => return crate::usage_text(printer, &sentence),
    };
    let mut input = Map::new();
    if let Some(path) = &parsed.payload {
        let read = std::fs::read(path)
            .map_err(|e| format!("{}: {e}", path.display()))
            .and_then(|bytes| {
                serde_json::from_slice::<Value>(&bytes)
                    .map_err(|e| format!("{}: {e}", path.display()))
            });
        match read {
            Ok(Value::Object(payload)) => input = payload,
            Ok(_) => {
                return crate::usage_text(
                    printer,
                    &format!("{}: the input is one JSON object", path.display()),
                )
            }
            Err(sentence) => return crate::usage_text(printer, &sentence),
        }
    }
    input.extend(parsed.input);
    if let Some(key) = verb
        .domain
        .as_deref()
        .map(|p| p.trim_start_matches('/').to_owned())
    {
        if !input.contains_key(&key) {
            let database = vm
                .get_many::<String>(grammar::DATABASE)
                .and_then(|mut names| names.next());
            if let Some(pair) = target(&client, database).await {
                input.insert(key, pair);
            }
        }
    }
    if verb.kind == Kind::Stream {
        if !parsed.follow {
            return crate::usage_text(
                printer,
                &format!("{} is a stream: follow it with --follow", verb.id),
            );
        }
        return follow(client, verb, Value::Object(input), printer).await;
    }
    let options = CallOptions {
        deadline_ms,
        ..cli()
    };
    match client.call(&verb.id, Value::Object(input), options).await {
        Ok(answer) => {
            printer.answer(&answer, |answer| human(verb, answer));
            EXIT_OK
        }
        Err(error) => {
            let detail = if verb.unlisted && error.code == Code::NotFound {
                unlisted_sentence(&verb.id, &verb.effect).to_owned()
            } else {
                error.message.clone()
            };
            fail(printer, &error, &detail)
        }
    }
}

fn human(verb: &Verb, answer: &Value) -> String {
    if crate::files::is_context_query(&verb.id) {
        return crate::files::sentence(&crate::files::shaped(Ok(answer.clone())));
    }
    crate::graph::answer_sentence(verb, answer)
}

/// `--follow`: one line per event as it comes. Ctrl-C ends the stream: the
/// client sends `cancel` for it and ends the connection, and the run exits
/// `0` (the person stopped following; nothing failed).
async fn follow(client: Box<Client>, verb: &Verb, input: Value, printer: &Printer) -> u8 {
    use tokio::signal::unix::{signal, SignalKind};
    let mut interrupt = signal(SignalKind::interrupt()).ok();
    let mut watching = client.watch(&verb.id, input, cli()).await;
    loop {
        let next = match interrupt.as_mut() {
            Some(interrupt) => tokio::select! {
                next = watching.next() => Some(next),
                _ = interrupt.recv() => None,
            },
            None => Some(watching.next().await),
        };
        match next {
            None => {
                drop(watching);
                (*client).close().await;
                return EXIT_OK;
            }
            Some(None) => return EXIT_OK,
            Some(Some(Ok(event))) => printer.line(&event),
            Some(Some(Err(error))) => {
                let detail = error.message.clone();
                return fail(printer, &error, &detail);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn context_verbs_use_the_files_renderer_over_the_wire() {
        for (id, answer) in [
            ("files.context_read", json!({"excerpt":"line\nbreak"})),
            ("files.context_check", json!({"allowed":true})),
            ("files.context_release", json!({"allowed":true})),
            (
                "files.context_evidence",
                json!({"complete":false,"items":[{"title":"secret\n"}]}),
            ),
            (
                "files.context_evidence",
                json!({"complete":true,"items":[],"exact":{"edge_count":2,"neighbour_count":1}}),
            ),
        ] {
            let spec = crate::compose::linked()
                .into_iter()
                .chain(keeper_files_api::catalogue::EVIDENCE_OPERATIONS)
                .find(|op| op.id == id)
                .expect("context verb");
            let line = human(&Verb::linked(spec), &answer);
            assert_eq!(
                line,
                crate::files::sentence(&crate::files::shaped(Ok(answer)))
            );
            assert!(!line.is_empty() && !line.contains('\n'));
        }
    }

    /// Exit 4 follows keeper's `reason`, not its sentence: a reworded
    /// sentence keeps 4, and a call cancelled once started stays 1 even if
    /// its message read like "nothing was done".
    #[test]
    fn deferred_is_decided_on_the_reason_not_the_sentence() {
        let mut reworded = WireError::fixed(Code::Cancelled, "not_started");
        reworded.message = "stopped before it ran".to_owned();
        assert_eq!(exit_for(&reworded), EXIT_DEFERRED);

        let mut started = WireError::fixed(Code::Cancelled, "started");
        started.message = keeper_wire_api::sentence(Code::Cancelled, "not_started").to_owned();
        assert_eq!(exit_for(&started), EXIT_FAILURE);

        let unnamed = WireError::fixed(Code::Cancelled, "a module's own words");
        assert_eq!(unnamed.reason, None);
        assert_eq!(exit_for(&unnamed), EXIT_FAILURE);
    }

    #[test]
    fn locked_and_recovery_have_their_own_exit_codes_and_json_reason() {
        let locked = WireError::fixed(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
        assert_eq!(exit_for(&locked), EXIT_LOCKED);
        let doc = error_document(&locked, &locked.message);
        assert_eq!(doc["reason"], "locked");
        assert_eq!(doc["retryable"], true);

        let recovery =
            WireError::fixed(Code::Unavailable, keeper_wire_api::STATE_RECOVERY).retryable(false);
        assert_eq!(exit_for(&recovery), EXIT_RECOVERY);
        let doc = error_document(&recovery, &recovery.message);
        assert_eq!(doc["reason"], "recovery");
        assert_eq!(doc["retryable"], false);

        // INV-2 parity (M1): non-protection errors must not gain a `reason` field.
        let wire_off = WireError::fixed(Code::Refused, "wire_off");
        assert_eq!(exit_for(&wire_off), EXIT_PREREQUISITE);
        let doc = error_document(&wire_off, &wire_off.message);
        assert!(doc.get("reason").is_none(), "{doc}");
    }
}
