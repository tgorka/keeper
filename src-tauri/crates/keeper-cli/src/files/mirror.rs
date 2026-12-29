//! `keeper-cli files mirror` (graph-modules E11 S1): a runner that read
//! something outside makes one folder of a drive follow it, thin over
//! [`Files::mirror`].
//!
//! It runs in-process alone, on a state of its own that it holds while it
//! runs: it is on no catalogue, so no listener, MCP door or agent reaches it.
//! The token is read only from the `0600` file `--token-file` names. The list
//! is read before anything is opened, and nothing is written before every row
//! of the drive is here: a folder half seen would be filled twice.
//!
//! A runner calls no model, and the server confines it to the folder it fills: it
//! takes away what it brought and is told of every file there, a private one too.
//! With anybody else's token the verb is a program's like the others, and refuses a
//! folder that has something private in it, or something nobody has read.

use std::path::{Path, PathBuf};
use std::time::Duration;

use keeper_files::mirror::ChangeList;
use keeper_files::Layout;
use serde_json::{json, Value};

use super::{
    admit, arrived, failure, files_failure, files_over, open, replica_code, token_from_file,
    transfer_from, Args,
};
use crate::output::Printer;
use crate::shut;

/// How long the drive's rows are waited for when `--wait-ms` does not say:
/// the first call of a runner pulls a whole drive.
const WAIT: Duration = Duration::from_secs(600);
/// How long a change's receipt is waited for: the server reads every upload
/// of a batch back first.
const RECEIPT_WAIT: Duration = Duration::from_secs(20);

/// How the client id of a connection's runner begins, and no other.
const RUNNER: &str = "connection-";
/// How long the drive's unread texts are read for a caller that is no runner.
const READS: Duration = Duration::from_secs(60);

/// `files mirror`'s own arguments.
#[derive(clap::Args, Clone, Debug)]
pub(crate) struct MirrorArgs {
    /// The drive the folder is in.
    #[arg(long)]
    drive: String,
    /// The folder's entry id.
    #[arg(long)]
    to: String,
    /// The change list, a JSON file; its staged files lie beside it.
    #[arg(long)]
    changes: PathBuf,
}

fn sentence(answer: &Value) -> String {
    if answer["ok"] != true {
        return super::sentence(answer);
    }
    let list = |field: &str| answer[field].as_array().map_or(0, Vec::len);
    format!(
        "{} added, {} changed, {} removed, {} unchanged, {} conflicts, {} skipped",
        answer["added"],
        answer["changed"],
        answer["removed"],
        answer["unchanged"],
        list("conflicts"),
        list("skipped"),
    )
}

pub(crate) fn run(args: &Args, mirror: &MirrorArgs, printer: &Printer) -> u8 {
    let answer = bring(args, mirror).unwrap_or_else(|refused| refused);
    printer.answer(&answer, sentence);
    super::exit_code(&answer)
}

/// The change list, and the folder its staged files are relative to.
fn read_list(file: &Path) -> Result<(ChangeList, PathBuf), Value> {
    let refused = |why: String| failure("usage", &format!("--changes: {why}"));
    let file = std::path::absolute(file).map_err(|e| refused(e.to_string()))?;
    let bytes = std::fs::read(&file).map_err(|e| refused(e.to_string()))?;
    let list = ChangeList::parse(&bytes).map_err(refused)?;
    let beside = file.parent().unwrap_or(&file).to_path_buf();
    Ok((list, beside))
}

fn bring(args: &Args, mirror: &MirrorArgs) -> Result<Value, Value> {
    let Some(token_file) = &args.opening.token_file else {
        return Err(failure(
            "config",
            "files mirror reads its token only from --token-file (a 0600 file)",
        ));
    };
    let (list, beside) = read_list(&mirror.changes)?;
    let token = token_from_file(token_file)?;
    let holder = format!("keeper-cli files mirror, pid {}", std::process::id());
    let _lock = crate::modes::hold(&args.state, &holder).map_err(|refusal| busy(&refusal))?;
    let announced = admit(args, &token)?;
    if let Err(error) = &announced {
        return Err(failure(&replica_code(error), &error.to_string()));
    }
    let source = open(args, &token, &[])?;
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
        let layout = Layout::under(&args.state);
        let files = files_over(url, &source, transfer.as_ref(), &layout, &args.state, None)?
            .with_receipt_wait(RECEIPT_WAIT);
        let wait = if args.opening.wait_given {
            args.opening.wait
        } else {
            WAIT
        };
        arrived(&source, &files, &mirror.drive, wait)?;
        // The server took this client id for the token's. Whoever pairs a device gets one that
        // begins with their own name, and a runner's name alone begins so.
        let (files, gated) = if !args.client.starts_with(RUNNER) {
            let door = shut::door_over(
                &args.state,
                &args.url,
                std::slice::from_ref(&source),
                Some(&token),
            );
            let unknown = |e: keeper_ports::ReplicaError| match &e {
                keeper_ports::ReplicaError::Remote { code, message, .. }
                    if code == keeper_private::BEHIND =>
                {
                    failure(code, message)
                }
                _ => failure("replica", &e.to_string()),
            };
            let was = shut::whole(&door, &args.url, &source, None)
                .map_err(|e| failure(&e.reason, &e.detail))?;
            door.read_drive(&args.url, &source, &mirror.drive, READS)
                .map_err(unknown)?;
            let behind = files.behind(&door);
            // By its path: under its id a file that was deleted there would count as well.
            let (drive, path) = behind
                .resolve(&keeper_files::Target::Entry(mirror.to.clone()))
                .and_then(|folder| behind.path_of(&folder))
                .map_err(|e| files_failure(&e))?;
            let folder = json!({"drive": drive, "path": path});
            if door
                .names(&args.url, &source, &folder, true)
                .map_err(unknown)?
            {
                let refused = shut::refused();
                return Err(failure(&refused.reason, &refused.detail));
            }
            (behind, Some((door, was)))
        } else {
            (files, None)
        };
        let report = files
            .mirror(&mirror.drive, &mirror.to, &list, &beside)
            .map_err(|e| files_failure(&e))?;
        let mut answer = json!(report);
        answer["ok"] = json!(true);
        if let Some((door, was)) = gated {
            // Mirror already committed: return the filtered report when
            // settled, or seal it rather than falsely refusing a completed write.
            let settled = door
                .left_out(&args.url, &source, std::time::Duration::ZERO)
                .ok()
                .flatten()
                .filter(|now| was.covers(now) && was.is_unbroken(now));
            answer = if settled.is_some() {
                door.without(&args.url, &source, answer)
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| json!({"ok": true}))
            } else {
                json!({"ok": true})
            };
        }
        Ok(answer)
    })();
    source.replica.close();
    source.replica.join();
    answer
}

/// Why a state cannot be held, as an answer: another command on it ends, but
/// one a listener serves, or that is somebody else's, never becomes this one's.
/// Protection refusals keep their exact wire document (`reason: "locked" | "recovery"`).
pub(crate) fn busy(refusal: &crate::modes::Refusal) -> Value {
    if refusal.is_protection() {
        return refusal.document();
    }
    let code = match refusal.error.as_str() {
        "state_not_ours" | "served_here" => "config",
        _ => "busy",
    };
    failure(code, &refusal.detail)
}
