//! Read-only dry-run CLI for previewing what account settings sync would change
//! on a data directory (`Stage 0`).
//!
//! Usage:
//!   cargo run -p keeper-settings --example settings_preview -- \
//!     --data-dir <PATH> --replica <PATH> --actor <ACTOR> \
//!     [--account <ID>] [--client-id <ID>] \
//!     [--policy account-wins|local-pending-wins|account-wins-all] \
//!     [--show-addresses] [--include-unchanged] [--json]
//!
//! Strictly read-only: stages database copies inside `<data-dir>/.settings-preview-staging/`
//! (never `/tmp`), serialized via an exclusive lock, before opening them
//! read-only so live WAL files are never touched on disk. Exits non-zero (`3`)
//! whenever account state is unknown/unpulled so an unpulled daemon replica
//! can never be mistaken for a clean rollout diff.

#![allow(clippy::print_stdout, clippy::print_stderr)]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::ExitCode;

use keeper_settings::preview::{
    diff_snapshot, inspect_local_readonly, inspect_replica_readonly, AccountState, FirstSyncPolicy,
    RedactionMode, ReplicaSnapshot,
};

struct Args {
    data_dir: PathBuf,
    replica: Option<PathBuf>,
    actor: Option<String>,
    account: Option<String>,
    client_id: Option<String>,
    policy: FirstSyncPolicy,
    redaction: RedactionMode,
    include_unchanged: bool,
    json: bool,
}

fn usage() {
    eprintln!(
        "Usage: settings_preview --data-dir <PATH> --replica <PATH> --actor <ACTOR> \
         [--account <ID>] [--client-id <ID>] \
         [--policy account-wins|local-pending-wins|account-wins-all] \
         [--show-addresses] [--include-unchanged] [--json]"
    );
}

fn parse_args() -> Result<Args, String> {
    let mut iter = std::env::args().skip(1);
    let mut data_dir: Option<PathBuf> = None;
    let mut replica: Option<PathBuf> = None;
    let mut actor: Option<String> = None;
    let mut account: Option<String> = None;
    let mut client_id: Option<String> = None;
    let mut policy = FirstSyncPolicy::AccountWinsDefault;
    let mut redaction = RedactionMode::Strict;
    let mut include_unchanged = false;
    let mut json = false;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--data-dir" => {
                let v = iter.next().ok_or("--data-dir requires a path")?;
                data_dir = Some(PathBuf::from(v));
            }
            "--replica" => {
                let v = iter.next().ok_or("--replica requires a path")?;
                replica = Some(PathBuf::from(v));
            }
            "--actor" => {
                let v = iter.next().ok_or("--actor requires an actor id")?;
                actor = Some(v);
            }
            "--account" => {
                let v = iter.next().ok_or("--account requires an account id")?;
                account = Some(v);
            }
            "--client-id" => {
                let v = iter.next().ok_or("--client-id requires a client id")?;
                client_id = Some(v);
            }
            "--policy" => {
                let v = iter.next().ok_or("--policy requires a value")?;
                policy = match v.as_str() {
                    "account-wins" | "default" => FirstSyncPolicy::AccountWinsDefault,
                    "local-pending-wins" => FirstSyncPolicy::LocalPendingWins,
                    "account-wins-all" => FirstSyncPolicy::AccountWinsAll,
                    other => return Err(format!("unknown policy: {other}")),
                };
            }
            "--show-addresses" => {
                redaction = RedactionMode::OwnerScreen;
            }
            "--include-unchanged" => {
                include_unchanged = true;
            }
            "--json" => {
                json = true;
            }
            "-h" | "--help" => {
                usage();
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }

    let data_dir = data_dir.ok_or("--data-dir is required")?;
    if replica.is_some() && actor.is_none() {
        return Err("--actor is required whenever --replica is given".to_owned());
    }

    Ok(Args {
        data_dir,
        replica,
        actor,
        account,
        client_id,
        policy,
        redaction,
        include_unchanged,
        json,
    })
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!("error: {err}");
            usage();
            return ExitCode::from(2);
        }
    };

    let mut local = match inspect_local_readonly(&args.data_dir, args.account.as_deref()) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            eprintln!("error reading local stores: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(cid) = args.client_id {
        local.client_id = Some(cid);
    }

    let replica = match (&args.replica, &args.actor) {
        (Some(path), Some(actor)) => match inspect_replica_readonly(path, &args.data_dir, actor) {
            Ok(snap) => snap,
            Err(err) => {
                eprintln!("error reading replica: {err}");
                return ExitCode::FAILURE;
            }
        },
        _ => ReplicaSnapshot {
            account_state: AccountState::UnknownNotSynced(
                "No --replica was provided; account state is unknown (cannot approve rollout)."
                    .to_owned(),
            ),
            records: Vec::new(),
            bound_devices: BTreeMap::new(),
        },
    };

    let unknown = !matches!(replica.account_state, AccountState::Synced);
    let report = diff_snapshot(&local, &replica, args.policy, args.redaction);
    if args.json {
        match serde_json::to_string_pretty(&report) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!("error serializing json: {err}");
                return ExitCode::FAILURE;
            }
        }
    } else {
        print!("{}", report.render_table(args.include_unchanged));
    }
    if unknown {
        ExitCode::from(3)
    } else {
        ExitCode::SUCCESS
    }
}
