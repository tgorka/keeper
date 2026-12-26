//! A single bounded dial and query. A stopped or older keeper gives the
//! same unknown answer as a host without any of the requested facts.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use keeper_app_api::{CloseStatus, SafeToCloseVm, SAFE_TO_CLOSE};
use serde_json::Value;

use crate::grammar::Verb;
use crate::output::Printer;
use crate::{grammar, modes, thin, EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE};

pub(crate) async fn run(args: &[OsString], state: Option<&Path>, printer: &Printer) -> Option<u8> {
    let spec = keeper_app_api::OPERATIONS
        .iter()
        .find(|op| op.id == SAFE_TO_CLOSE)?;
    let verb = Verb::linked(spec);
    let matches = crate::root(std::slice::from_ref(&verb))
        .try_get_matches_from(args)
        .ok()?;
    let module = matches.subcommand_matches(&verb.module)?;
    let command = module.subcommand_matches(&verb.word)?;
    let deadline = match grammar::deadline_ms(command) {
        Ok(ms) => Duration::from_millis(ms.unwrap_or(5000)),
        Err(sentence) => return Some(crate::usage_text(printer, &sentence)),
    };
    let check = async {
        match modes::decide(state, false).await {
            Ok(modes::Mode::Thin(client)) => {
                thin::call(client, &verb, module, command, printer).await
            }
            _ => print(printer, None),
        }
    };
    Some(
        tokio::time::timeout(deadline, check)
            .await
            .unwrap_or_else(|_| print(printer, None)),
    )
}

pub(crate) fn print(printer: &Printer, answer: Option<Value>) -> u8 {
    let report = answer
        .and_then(|value| serde_json::from_value::<SafeToCloseVm>(value).ok())
        .and_then(|vm| {
            let checked = SafeToCloseVm::new(vm.blocks, vm.waits, vm.waiting_uploads);
            (checked.status == vm.status).then_some(checked)
        })
        .unwrap_or_default();
    printer.answer(&serde_json::json!(report), |_| human(&report));
    match report.status {
        CloseStatus::Safe => EXIT_OK,
        CloseStatus::Blocked => EXIT_FAILURE,
        CloseStatus::Unknown => EXIT_PREREQUISITE,
    }
}

fn fact<T: ToString>(value: Option<T>) -> String {
    value.map_or_else(|| "unknown".to_owned(), |v| v.to_string())
}

fn human(report: &SafeToCloseVm) -> String {
    let status = match report.status {
        CloseStatus::Safe => "Safe to close.",
        CloseStatus::Blocked => "Closing is blocked.",
        CloseStatus::Unknown => "Unknown whether keeper can close safely.",
    };
    let b = &report.blocks;
    let mut lines = vec![
        status.to_owned(),
        format!(
            "Blocks closing if active — recording {}, device fetch {}, transcription {}, unsaved files {}, unsaved drafts {}.",
            fact(b.recording),
            fact(b.device_fetch),
            fact(b.transcription),
            fact(b.unsaved_files),
            fact(b.unsaved_drafts)
        ),
        format!("Waiting uploads {}. Check unfinished transfers after restarting.", fact(report.waiting_uploads)),
        "Waiting changes survive a restart.".to_owned(),
    ];
    match &report.waits {
        None => lines.push("Domains unknown.".to_owned()),
        Some(domains) if domains.is_empty() => lines.push("No domains.".to_owned()),
        Some(domains) => {
            for (i, d) in domains.iter().enumerate() {
                lines.push(format!(
                    "Domain {} — files {}, graph {}, jobs {}, outbox {}, live drafts {}.",
                    i + 1,
                    fact(d.files),
                    fact(d.graph),
                    fact(d.jobs),
                    fact(d.outbox),
                    fact(d.live_drafts)
                ));
            }
        }
    }
    lines.join("\n")
}
