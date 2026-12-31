//! `app safe-to-close`: may keeper be closed now, and what stands in the way?
//!
//! One bounded dial and one read. Only a running keeper can tell, so nothing on the disk is
//! asked instead: a stopped keeper, one that hangs, one whose socket is off and one too old to
//! know the question all give the same answer, that it cannot be told.
//!
//! # Exit codes
//!
//! `0` nothing is in the way · `3` it cannot be told · `5` locked and `6` needs recovery, as for
//! every other command: such a keeper has nothing open. Each kind of work has a code of its own,
//! and the first of them that is under way is the answer: `10` a recording · `11` a transfer
//! from a sound device · `12` text that is not safe on this disk · `13` a transcription · `14`
//! an upload · `15` changes that were not sent yet. `13` and `14` say too that none of the first
//! three is there, and `15` that none of the others is.

use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;

use keeper_app_api::{CloseStatus, SafeToCloseVm, WaitingChanges, SAFE_TO_CLOSE};
use keeper_wire_api::client::{CallOptions, Client};
use keeper_wire_api::{Door, STATE_LOCKED, STATE_RECOVERY};

use crate::grammar::Verb;
use crate::modes::Dialled;
use crate::output::Printer;
use crate::{grammar, modes, state, thin, EXIT_LOCKED, EXIT_OK, EXIT_PREREQUISITE, EXIT_RECOVERY};

const EXIT_RECORDING: u8 = 10;
const EXIT_DEVICE_FETCH: u8 = 11;
const EXIT_UNSAVED: u8 = 12;
const EXIT_TRANSCRIPTION: u8 = 13;
const EXIT_UPLOAD: u8 = 14;
const EXIT_UNSENT: u8 = 15;

/// For how long the whole check may take, unless `--deadline` says otherwise.
const WITHIN_MS: u64 = 5_000;

/// The check, where `args` ask for it; `None` where they ask for something else.
pub(crate) async fn run(args: &[OsString], dir: Option<&Path>, printer: &Printer) -> Option<u8> {
    let spec = keeper_app_api::OPERATIONS
        .iter()
        .find(|op| op.id == SAFE_TO_CLOSE)?;
    let verb = Verb::linked(spec);
    let matches = crate::root(std::slice::from_ref(&verb))
        .try_get_matches_from(args)
        .ok()?;
    let command = matches
        .subcommand_matches(&verb.module)?
        .subcommand_matches(&verb.word)?;
    let deadline_ms = match grammar::deadline_ms(command) {
        Ok(ms) => ms.unwrap_or(WITHIN_MS),
        Err(sentence) => return Some(crate::usage_text(printer, &sentence)),
    };
    let dir = dir.map(Path::to_path_buf).or_else(state::app_data_dir);
    let asked = async {
        match modes::dial(&dir?).await {
            Dialled::Connected(client) => ask(&client, deadline_ms).await,
            Dialled::Refused(refusal) => shut(refusal.exit),
            Dialled::Absent => None,
        }
    };
    let answer = tokio::time::timeout(Duration::from_millis(deadline_ms), asked).await;
    let report = answer.ok().flatten();
    let mut document = serde_json::json!(report.clone().unwrap_or_default());
    if matches!(report.as_ref().map(exit), Some(EXIT_LOCKED | EXIT_RECOVERY)) {
        // As every other command's document says it.
        document["reason"] = document["status"].clone();
    }
    printer.answer(&document, |_| human(report.as_ref()));
    Some(report.as_ref().map_or(EXIT_PREREQUISITE, exit))
}

async fn ask(client: &Client, deadline_ms: u64) -> Option<SafeToCloseVm> {
    match client.server_hello().state.as_deref() {
        None => {}
        Some(STATE_LOCKED) => return shut(EXIT_LOCKED),
        Some(STATE_RECOVERY) => return shut(EXIT_RECOVERY),
        // Its background service answers no question now.
        Some(_) => return None,
    }
    let options = CallOptions {
        deadline_ms: Some(deadline_ms),
        door: Some(Door::Cli),
        ..CallOptions::default()
    };
    match client
        .call(SAFE_TO_CLOSE, serde_json::json!({}), options)
        .await
    {
        // The status is this keeper-cli's own reading of the facts. A listener that reads them
        // otherwise, or has others, is not understood.
        Ok(answer) => serde_json::from_value::<SafeToCloseVm>(answer)
            .ok()
            .filter(|told| *told == SafeToCloseVm::new(told.blocks.clone(), told.waits.clone())),
        // It was locked since it said hello.
        Err(error) => shut(thin::exit_for(&error)),
    }
}

/// What a keeper that is shut says of itself, by the code every other command ends with.
fn shut(exit: u8) -> Option<SafeToCloseVm> {
    let status = match exit {
        EXIT_LOCKED => CloseStatus::Locked,
        EXIT_RECOVERY => CloseStatus::Recovery,
        _ => return None,
    };
    Some(SafeToCloseVm {
        status,
        ..SafeToCloseVm::default()
    })
}

fn exit(report: &SafeToCloseVm) -> u8 {
    let blocks = &report.blocks;
    let some = |count: Option<u32>| count.is_some_and(|count| count > 0);
    match report.status {
        CloseStatus::Safe => EXIT_OK,
        CloseStatus::Unknown => EXIT_PREREQUISITE,
        CloseStatus::Locked => EXIT_LOCKED,
        CloseStatus::Recovery => EXIT_RECOVERY,
        CloseStatus::Blocked if blocks.recording == Some(true) => EXIT_RECORDING,
        CloseStatus::Blocked if blocks.device_fetch == Some(true) => EXIT_DEVICE_FETCH,
        CloseStatus::Blocked if some(blocks.unsaved_files) || some(blocks.unsaved_drafts) => {
            EXIT_UNSAVED
        }
        CloseStatus::Blocked if blocks.transcription == Some(true) => EXIT_TRANSCRIPTION,
        CloseStatus::Blocked if some(blocks.uploads) => EXIT_UPLOAD,
        CloseStatus::Blocked => EXIT_UNSENT,
    }
}

/// The answer in words: kinds and counts, and no name of anything.
fn human(report: Option<&SafeToCloseVm>) -> String {
    let Some(report) = report else {
        return "Cannot tell whether keeper may be closed: no keeper answered. It is not running, \
                its local socket is off, or it is too old for this question."
            .to_owned();
    };
    let mut lines = vec![match report.status {
        CloseStatus::Safe => "keeper may be closed now.",
        CloseStatus::Blocked if exit(report) == EXIT_UNSENT => {
            "Nothing is lost if keeper is closed now, but changes wait to be sent. They are on \
             this disk, and go after its next start."
        }
        CloseStatus::Blocked => "Do not close keeper now.",
        CloseStatus::Unknown => "Cannot tell whether keeper may be closed.",
        CloseStatus::Locked => {
            return "keeper is locked. It has nothing open, so closing it interrupts nothing."
                .to_owned()
        }
        CloseStatus::Recovery => {
            return "keeper's data needs recovery. It has nothing open, so closing it interrupts \
                    nothing."
                .to_owned()
        }
    }
    .to_owned()];
    let blocks = &report.blocks;
    let mut unknown = Vec::new();
    let mut runs = |fact: Option<bool>, kind: &'static str, sentence: &str| match fact {
        Some(true) => lines.push(sentence.to_owned()),
        Some(false) => {}
        None => unknown.push(kind),
    };
    runs(
        blocks.recording,
        "recordings",
        "A recording is running or being written.",
    );
    runs(
        blocks.device_fetch,
        "transfers from a sound device",
        "A sound device is being read.",
    );
    runs(
        blocks.transcription,
        "transcriptions",
        "A transcription is running.",
    );
    let mut counts = |sentence: &str, kinds: &[(Option<u32>, &'static str)]| {
        let there: Vec<String> = kinds
            .iter()
            .filter_map(|(count, kind)| {
                count
                    .filter(|count| *count > 0)
                    .map(|count| format!("{kind} {count}"))
            })
            .collect();
        unknown.extend(
            kinds
                .iter()
                .filter(|(count, _)| count.is_none())
                .map(|(_, kind)| *kind),
        );
        if !there.is_empty() {
            lines.push(format!("{sentence}: {}.", there.join(", ")));
        }
    };
    counts(
        "Text that is not safe on this disk",
        &[
            (blocks.unsaved_files, "files"),
            (blocks.unsaved_drafts, "drafts"),
        ],
    );
    counts("Uploads under way", &[(blocks.uploads, "uploads")]);
    let waits = report.waits.as_deref();
    let of = |kind: fn(&WaitingChanges) -> Option<u32>| {
        waits.and_then(|domains| {
            domains
                .iter()
                .map(kind)
                .try_fold(0_u32, |all, count| Some(all.saturating_add(count?)))
        })
    };
    counts(
        "Changes not sent yet (one can be in two counts)",
        &[
            (of(|domain| domain.files), "file changes"),
            (of(|domain| domain.folders), "changes in folders"),
            (of(|domain| domain.graph), "graph changes"),
            (of(|domain| domain.jobs), "jobs"),
            (of(|domain| domain.outbox), "commits"),
            (of(|domain| domain.live_drafts), "live drafts"),
        ],
    );
    if !unknown.is_empty() {
        lines.push(format!("Unknown: {}.", unknown.join(", ")));
    }
    lines.join("\n")
}
