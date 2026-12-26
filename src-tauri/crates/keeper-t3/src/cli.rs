//! T3's own command line (CO/AD-5): keeper's credential and the window's
//! one-time code come from it, run as the person beside the running server.
//!
//! It is `KEEPER_COMPANION_CLI`, else `t3` on the `PATH`, else
//! `<home>/bin/t3`. One another user may write is not run ([`crate::trust`]),
//! and it is told little of keeper's own environment ([`CHILD_ENV`]). Its
//! `PATH` starts with the folder it was found in: a service's own is short, and
//! a script's interpreter (`#!/usr/bin/env node`) stands beside it. A run is
//! killed when its future is dropped, its time is up or it prints too much.
//! Its output holds credentials: it is read, never logged, and a failure
//! carries only the exit status. No credential is ever an argument.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use keeper_ports::companion::CompanionError;
use serde_json::Value;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::credential::Token;
use crate::decode::ms;
use crate::{limits, refused, Environment};

/// The scopes keeper asks for, and must be granted exactly (CO/AD-5).
pub(crate) const SCOPES: [&str; 2] = ["orchestration:read", "orchestration:operate"];
/// keeper's own session's label in T3.
pub(crate) const LABEL: &str = "keeper";
/// What the list of the other machines is read with, and nothing else (AA/AD-11).
pub(crate) const LIST_SCOPE: &str = "orchestration:read";
/// The label of its session in T3.
pub(crate) const LIST_LABEL: &str = "keeper list";
/// The companion window's sessions' label in T3 (CO/AD-8).
pub(crate) const WINDOW_LABEL: &str = "keeper window";

/// What the command line is told of keeper's environment: who and where the
/// person is, their language, where programs and temporary files are, and
/// whether they let T3 report on its use. Nothing that changes what it loads
/// or runs, and no variable of T3's that names another home.
const CHILD_ENV: [&str; 11] = [
    "HOME",
    "USER",
    "LOGNAME",
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "TZ",
    "TMPDIR",
    "DO_NOT_TRACK",
    "T3CODE_TELEMETRY_ENABLED",
];

/// A program keeper may run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Program {
    /// The file itself, by the path that was checked: no link is on it.
    pub file: PathBuf,
    /// The name it was found by, when it is another than the file's: some
    /// programs are several, and look at what they are called.
    pub called: Option<OsString>,
    /// The folder it was found in, resolved, when nobody else may change what
    /// is in it.
    pub beside: Option<PathBuf>,
}

/// The command line, for one home.
pub(crate) struct Cli {
    program: Program,
    home: PathBuf,
    limit: Duration,
}

/// A session T3 issued. Missing or malformed `token`, `scopes` or
/// `expires_at_ms` are carried through with `session_id` so the caller can
/// retire the issued session (or record debt) rather than losing it.
#[derive(Debug)]
pub(crate) struct Issued {
    pub token: Option<Token>,
    pub session_id: String,
    pub scopes: Option<Vec<String>>,
    pub expires_at_ms: Option<u64>,
}

/// A one-time code T3 issued, and the id that takes it back.
#[derive(Debug)]
pub(crate) struct Pairing {
    pub id: String,
    pub code: Token,
    /// What it grants, as T3 says it.
    pub scopes: Vec<String>,
}

/// Whether `path` is a program at all, whoever owns it.
#[cfg(unix)]
fn executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The command line for `home`: the first one there is, when `person` may
/// trust it, else [`CompanionError::NoCli`]. One another user may write is
/// refused, and none is looked for behind it.
#[cfg(unix)]
pub(crate) fn resolve(
    environment: &Environment,
    home: &Path,
    person: Option<u32>,
) -> Result<Program, CompanionError> {
    use crate::trust::{folder, program, program_in_home, Untrusted};

    let on_path = || {
        environment
            .path
            .iter()
            .flat_map(std::env::split_paths)
            // One that depends on where keeper runs names no place.
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join("t3"))
            .find(|candidate| executable(candidate))
    };
    let named = environment.cli.clone().or_else(on_path);
    let file = match &named {
        Some(named) => program(named, person),
        None => program_in_home(home, "bin/t3", person),
    };
    match file {
        Ok(file) => {
            let named = named.unwrap_or_else(|| home.join("bin/t3"));
            let called = named.file_name();
            let called = called.filter(|called| Some(*called) != file.file_name());
            Ok(Program {
                called: called.map(OsString::from),
                beside: named.parent().and_then(|dir| folder(dir, person).ok()),
                file,
            })
        }
        Err(Untrusted::Missing) => Err(CompanionError::NoCli),
        Err(Untrusted::Others) => Err(refused(
            "T3's command line may be changed by another user of this device, so keeper does not run it",
        )),
    }
}

/// Where nobody's ownership can be told, nothing is run.
#[cfg(not(unix))]
pub(crate) fn resolve(
    _environment: &Environment,
    _home: &Path,
    _person: Option<u32>,
) -> Result<Program, CompanionError> {
    Err(CompanionError::NoCli)
}

/// What a command printed, and how it ended.
pub(crate) struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
}

/// Why a command gave no output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unfinished {
    NotStarted,
    Lost,
    /// It ran past its time.
    Late,
    /// It printed more than [`limits::COMMAND_OUTPUT`].
    TooMuch,
}

/// Run `command` with no input, within `limit`, and take what it prints.
/// Whatever stops the wait kills it.
pub(crate) async fn output(mut command: Command, limit: Duration) -> Result<Output, Unfinished> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|_| Unfinished::NotStarted)?;
    let printed = child.stdout.take().ok_or(Unfinished::Lost)?;
    let run = async {
        let mut stdout = Vec::new();
        printed
            .take(limits::COMMAND_OUTPUT as u64 + 1)
            .read_to_end(&mut stdout)
            .await
            .map_err(|_| Unfinished::Lost)?;
        if stdout.len() > limits::COMMAND_OUTPUT {
            return Err(Unfinished::TooMuch);
        }
        let status = child.wait().await.map_err(|_| Unfinished::Lost)?;
        Ok(Output { status, stdout })
    };
    tokio::time::timeout(limit, run)
        .await
        .unwrap_or(Err(Unfinished::Late))
}

fn text(value: &Value, field: &str) -> Result<String, CompanionError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .ok_or(CompanionError::Protocol)
}

fn scopes(value: &Value) -> Result<Vec<String>, CompanionError> {
    let Some(items) = value.get("scopes").and_then(Value::as_array) else {
        return Err(CompanionError::Protocol);
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or(CompanionError::Protocol)
        })
        .collect()
}

fn pairing_of(value: &Value) -> Result<Pairing, CompanionError> {
    Ok(Pairing {
        id: text(value, "id")?,
        code: Token::new(text(value, "credential")?),
        scopes: scopes(value)?,
    })
}

impl Cli {
    pub fn new(program: Program, home: PathBuf, limit: Duration) -> Self {
        Self {
            program,
            home,
            limit,
        }
    }

    /// Run with `args` and `--base-dir <home>`; its output, when it
    /// succeeded.
    async fn run(&self, args: &[&str]) -> Result<Vec<u8>, CompanionError> {
        let mut command = Command::new(&self.program.file);
        #[cfg(unix)]
        if let Some(called) = &self.program.called {
            command.arg0(called);
        }
        let path = std::env::var_os("PATH");
        let given = path.iter().flat_map(std::env::split_paths);
        let path = std::env::join_paths(self.program.beside.iter().cloned().chain(given));
        command
            .args(args)
            .arg("--base-dir")
            .arg(&self.home)
            // Not where keeper runs: some programs read settings from the
            // folder they start in.
            .current_dir(&self.home)
            .env_clear()
            .envs(
                CHILD_ENV
                    .iter()
                    .filter_map(|name| Some((name, std::env::var_os(name)?))),
            )
            // A folder's name with a `:` in it cannot be on a PATH.
            .envs(path.ok().map(|path| ("PATH", path)));
        let output = output(command, self.limit).await.map_err(|why| match why {
            Unfinished::NotStarted => CompanionError::NoCli,
            Unfinished::Lost => CompanionError::Unreachable,
            Unfinished::Late => refused("T3's command line did not answer in time"),
            Unfinished::TooMuch => refused("T3's command line printed more than keeper reads"),
        })?;
        if output.status.success() {
            return Ok(output.stdout);
        }
        let ended = output.status.code().map_or_else(
            || "it was stopped by a signal".to_owned(),
            |code| format!("exit status {code}"),
        );
        tracing::warn!(%ended, "companion: T3's command line failed");
        Err(refused(&format!("T3's command line failed ({ended})")))
    }

    async fn json(&self, args: &[&str]) -> Result<Value, CompanionError> {
        let stdout = self.run(args).await?;
        serde_json::from_slice(&stdout).map_err(|_| CompanionError::Protocol)
    }

    /// `auth session issue`: keeper's session, for 30 days.
    pub async fn issue(&self) -> Result<Issued, CompanionError> {
        let [read, operate] = SCOPES;
        let value = self
            .json(&[
                "auth", "session", "issue", "--scope", read, "--scope", operate, "--ttl", "30d",
                "--label", LABEL, "--json",
            ])
            .await?;
        let session_id = text(&value, "sessionId")?;
        let expires_at_ms = value
            .get("expiresAt")
            .and_then(Value::as_str)
            .and_then(|at| ms(Some(at)))
            .filter(|&at| at > 0);
        Ok(Issued {
            token: text(&value, "token").ok().map(Token::new),
            session_id,
            scopes: scopes(&value).ok(),
            expires_at_ms,
        })
    }

    /// `auth session revoke <id>`.
    pub async fn revoke(&self, session_id: &str) -> Result<(), CompanionError> {
        self.run(&["auth", "session", "revoke", session_id])
            .await
            .map(drop)
    }

    /// Whether session `session_id` is ended: told so now, or in T3's list no
    /// more.
    pub async fn ended(&self, session_id: &str) -> bool {
        self.revoke(session_id).await.is_ok()
            || self
                .sessions()
                .await
                .is_ok_and(|listed| !listed.iter().any(|(id, _)| id == session_id))
    }

    /// `auth session list`: every session's id, and its label.
    async fn sessions(&self) -> Result<Vec<(String, Option<String>)>, CompanionError> {
        let value = self.json(&["auth", "session", "list", "--json"]).await?;
        let sessions = value.as_array().ok_or(CompanionError::Protocol)?;
        sessions
            .iter()
            .map(|session| {
                let label = session
                    .get("client")
                    .and_then(|client| client.get("label"))
                    .or_else(|| session.get("label"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Ok((text(session, "sessionId")?, label))
            })
            .collect()
    }

    /// The ids of the sessions labelled `label`.
    pub async fn labelled(&self, label: &str) -> Result<Vec<String>, CompanionError> {
        Ok(self
            .sessions()
            .await?
            .into_iter()
            .filter(|(_, named)| named.as_deref() == Some(label))
            .map(|(id, _)| id)
            .collect())
    }

    /// End every session labelled `label`: each is tried, whatever became of
    /// the one before.
    pub async fn end_labelled(&self, label: &str) -> Result<(), CompanionError> {
        let mut told = Ok(());
        for session in self.labelled(label).await? {
            if let Err(error) = self.revoke(&session).await {
                told = Err(error);
            }
        }
        told
    }

    /// `auth pairing create`: a one-time code for the window. No `--scope`:
    /// the window is the person's own client and gets T3's full set (CO/AD-8).
    pub async fn pairing(&self) -> Result<Pairing, CompanionError> {
        let value = self
            .json(&[
                "auth",
                "pairing",
                "create",
                "--label",
                WINDOW_LABEL,
                "--json",
            ])
            .await?;
        let parsed = pairing_of(&value);
        if parsed.is_err() {
            if let Ok(id) = text(&value, "id") {
                if self.unpair(&id).await.is_err() {
                    tracing::warn!("companion: a malformed one-time code could not be ended");
                }
            }
        }
        parsed
    }

    /// `auth pairing create`: a one-time code for the list's token, for reading
    /// alone and for five minutes.
    pub async fn list_pairing(&self) -> Result<Pairing, CompanionError> {
        let value = self
            .json(&[
                "auth", "pairing", "create", "--scope", LIST_SCOPE, "--ttl", "5m", "--label",
                LIST_LABEL, "--json",
            ])
            .await?;
        let parsed = pairing_of(&value);
        if parsed.is_err() {
            if let Ok(id) = text(&value, "id") {
                if self.unpair(&id).await.is_err() {
                    tracing::warn!("companion: a malformed one-time code could not be ended");
                }
            }
        }
        parsed
    }

    /// `auth pairing revoke <id>`: a code nobody used is worth nothing.
    pub async fn unpair(&self, id: &str) -> Result<(), CompanionError> {
        self.run(&["auth", "pairing", "revoke", id]).await.map(drop)
    }

    /// `workflow start <workflow> --key <idempotency_key> --input <input_json> --json`:
    /// protocol 2 of T3 v0.1.17 exposes no WebSocket RPC for starting a local workflow,
    /// so starting a local workflow runs T3's trusted command line with an idempotency
    /// key so retries attach to the same run (C5-REQ-12).
    pub async fn start_workflow(
        &self,
        workflow: &str,
        idempotency_key: &str,
        input_json: &str,
    ) -> Result<String, CompanionError> {
        let value = self
            .json(&[
                "workflow",
                "start",
                workflow,
                "--key",
                idempotency_key,
                "--input",
                input_json,
                "--json",
            ])
            .await?;
        value
            .get("run")
            .and_then(|run| run.get("runId"))
            .or_else(|| value.get("runId"))
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
            .map(str::to_owned)
            .ok_or(CompanionError::Protocol)
    }
}
