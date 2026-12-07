//! The sync module (socket rung D): the sync folders behind the vaults a
//! wire caller reaches, over the [`SyncFolders`] port the shell implements
//! with its sync engine. `sync.status` answers the [`Reach`] alone; `sync.now`
//! syncs one ticked vault's folder, as the person (the dispatcher reached it,
//! `Scope::Vault`, and applied the write mode, MA/OQ-1).
//!
//! No text the engine says reaches a reply (fix round 2, R2): a status's
//! warning and error, and a failed pass's error, are each one code of
//! [`SYNC_PROBLEM_CODES`] chosen from that text ([`problem_code`]); a pass's
//! line is built from its counts alone ([`now_line`]). The engine's own text
//! stays in this device's log.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keeper_notes_api::catalogue::SYNC_OPERATIONS;
use keeper_notes_api::{
    FolderStatus, NothingInput, SyncNowAnswer, SyncNowInput, SyncStatusAnswer, SYNC_MODULE,
};
use keeper_runtime_api::{Bindings, CallContext, Contributions, Manifest, Module, Read, Write};

use crate::notes::{vault_error, Reach, VaultError};
use crate::unavailable;

/// A pass of the engine, as the port runs it.
pub type SyncPass = Pin<Box<dyn Future<Output = Result<SyncNowAnswer, VaultError>> + Send>>;

/// The sync folders this device holds, as the shell's engine sees them (the
/// port). A vault's id is its sync folder's id (AD-54).
pub trait SyncFolders: Send + Sync {
    /// The folder `vault`'s status as the Sync view shows it (its `vault`
    /// and `name` filled), with no remote address; `NotFound` for a folder
    /// this device does not hold. Reads only.
    fn status(&self, vault: &str) -> Result<FolderStatus, VaultError>;
    /// One pass of folder `vault` now, as the Sync view's "Sync now".
    fn sync_now(&self, vault: &str) -> SyncPass;
}

/// The credentials were refused.
pub const AUTH_FAILED: &str = "auth_failed";
/// The remote could not be reached.
pub const REMOTE_UNREACHABLE: &str = "remote_unreachable";
/// The remote and this folder disagree.
pub const CONFLICT: &str = "conflict";
/// The sync engine is not running on this device.
pub const NOT_RUNNING: &str = "not_running";
/// An error of no kind above.
pub const UNKNOWN_ERROR: &str = "unknown_error";
/// A warning of no kind above.
pub const UNKNOWN_WARNING: &str = "unknown_warning";

/// Everything a reply may say about a sync problem.
pub const SYNC_PROBLEM_CODES: [&str; 6] = [
    AUTH_FAILED,
    REMOTE_UNREACHABLE,
    CONFLICT,
    NOT_RUNNING,
    UNKNOWN_ERROR,
    UNKNOWN_WARNING,
];

/// Words of the engine's text, lowercased, that say which kind a problem is,
/// in the order they are tried.
const KINDS: [(&str, &[&str]); 4] = [
    (NOT_RUNNING, &["not running"]),
    (
        AUTH_FAILED,
        &[
            "401",
            "403",
            "auth",
            "credential",
            "permission denied",
            "access denied",
            "forbidden",
            "token",
            "password",
        ],
    ),
    (
        REMOTE_UNREACHABLE,
        &[
            "resolve",
            "connect",
            "timed out",
            "timeout",
            "unreachable",
            "network",
            "dns",
            "offline",
            "no route",
        ],
    ),
    (
        CONFLICT,
        &["conflict", "diverged", "non-fast-forward", "rejected"],
    ),
];

/// The code a reply says for the engine's `text`: the first kind of
/// [`KINDS`] one of whose words `text` holds, else `fallback`. Only the
/// code leaves; `text` never does.
#[must_use]
pub fn problem_code(text: &str, fallback: &'static str) -> &'static str {
    let lower = text.to_lowercase();
    KINDS
        .iter()
        .find(|(_, words)| words.iter().any(|word| lower.contains(word)))
        .map_or(fallback, |(code, _)| code)
}

/// `sync.now`'s line, built from the pass's counts alone.
#[must_use]
pub fn now_line(answer: &SyncNowAnswer) -> String {
    let mut clauses = Vec::new();
    if answer.files_changed > 0 {
        let s = if answer.files_changed == 1 { "" } else { "s" };
        clauses.push(format!("{} file{s} changed", answer.files_changed));
    }
    for (done, word) in [
        (answer.committed, "committed"),
        (answer.pushed, "pushed"),
        (answer.pulled, "pulled"),
    ] {
        if done {
            clauses.push(word.to_owned());
        }
    }
    if answer.conflicts > 0 {
        let s = if answer.conflicts == 1 { "" } else { "s" };
        clauses.push(format!("{} conflict{s} kept both sides", answer.conflicts));
    }
    if clauses.is_empty() {
        "synced: nothing to do".to_owned()
    } else {
        format!("synced: {}", clauses.join(", "))
    }
}

/// A failed pass's `error` as a reply may carry it: its kind kept, its text
/// one code of [`SYNC_PROBLEM_CODES`]; the text itself goes to this
/// device's log.
pub(crate) fn sync_error(vault: &str, error: VaultError) -> VaultError {
    let coded = |text: &str| {
        let code = problem_code(text, UNKNOWN_ERROR);
        tracing::warn!(vault, code, error = text, "sync.now failed");
        code.to_owned()
    };
    match error {
        VaultError::NotFound => VaultError::NotFound,
        VaultError::Unavailable(text) => VaultError::Unavailable(coded(&text)),
        VaultError::Refused(text) => VaultError::Refused(coded(&text)),
    }
}

/// The sync module over the shell's folders, reaching what `reach` names.
pub struct SyncModule {
    folders: Arc<dyn SyncFolders>,
    reach: Reach,
}

impl SyncModule {
    /// Build the sync module over `folders`, reaching what `reach` names.
    #[must_use]
    pub fn new(folders: Arc<dyn SyncFolders>, reach: Reach) -> Self {
        Self { folders, reach }
    }
}

/// `sync.status`: each id of `reached`, in its order, whose folder the port
/// holds, its warning and error each a code ([`problem_code`]); a folder the
/// port does not hold is left out.
pub(crate) fn status(folders: &dyn SyncFolders, reached: &[String]) -> SyncStatusAnswer {
    let mut out = Vec::with_capacity(reached.len());
    for id in reached {
        if let Ok(mut folder) = folders.status(id) {
            folder.warning = folder
                .warning
                .as_deref()
                .map(|text| problem_code(text, UNKNOWN_WARNING).to_owned());
            folder.error = folder
                .error
                .as_deref()
                .map(|text| problem_code(text, UNKNOWN_ERROR).to_owned());
            out.push(folder);
        }
    }
    SyncStatusAnswer { folders: out }
}

/// `sync.now`'s answer from a pass: its line built by [`now_line`].
pub(crate) fn now_answer(mut answer: SyncNowAnswer) -> SyncNowAnswer {
    answer.line = now_line(&answer);
    answer
}

impl Module for SyncModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: SYNC_MODULE,
            requires: &[],
            operations: SYNC_OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let folders = Arc::clone(&self.folders);
        let reach = Arc::clone(&self.reach);
        bindings.read(
            "sync.status",
            move |_: CallContext<Read>, _: NothingInput| {
                let folders = Arc::clone(&folders);
                let reach = Arc::clone(&reach);
                async move {
                    let answer = tokio::task::spawn_blocking(move || {
                        let reached = reach();
                        status(folders.as_ref(), &reached)
                    })
                    .await
                    .map_err(|e| unavailable("internal", e))?;
                    serde_json::to_value(answer).map_err(|e| unavailable("internal", e))
                }
            },
        );

        let folders = Arc::clone(&self.folders);
        bindings.write(
            "sync.now",
            move |_: CallContext<Write>, input: SyncNowInput| {
                let folders = Arc::clone(&folders);
                async move {
                    let answer = folders
                        .sync_now(&input.vault)
                        .await
                        .map_err(|error| vault_error(sync_error(&input.vault, error)))?;
                    serde_json::to_value(now_answer(answer)).map_err(|e| unavailable("internal", e))
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_named_by_its_words() {
        for (text, code) in [
            (
                "http 401: caused by: ghp_synthetic0123 rejected",
                AUTH_FAILED,
            ),
            ("Authorization:Bearer synthetic-secret", AUTH_FAILED),
            ("Could not resolve host: git.example", REMOTE_UNREACHABLE),
            ("connect [2001:db8::7]:443 failed", REMOTE_UNREACHABLE),
            ("! [rejected] main -> main (non-fast-forward)", CONFLICT),
            ("sync is not running", NOT_RUNNING),
            ("fetch gitbox:private/repo.git failed", UNKNOWN_ERROR),
        ] {
            assert_eq!(problem_code(text, UNKNOWN_ERROR), code, "{text:?}");
        }
        assert_eq!(problem_code("large file", UNKNOWN_WARNING), UNKNOWN_WARNING);
    }

    #[test]
    fn a_failed_pass_keeps_its_kind_and_only_a_code() {
        assert_eq!(
            sync_error(
                "v",
                VaultError::Unavailable("fetch https://ana:s3cret@git.example/r".to_owned())
            ),
            VaultError::Unavailable(UNKNOWN_ERROR.to_owned())
        );
        assert_eq!(
            sync_error("v", VaultError::Refused("token x denied".to_owned())),
            VaultError::Refused(AUTH_FAILED.to_owned())
        );
        assert_eq!(sync_error("v", VaultError::NotFound), VaultError::NotFound);
    }

    #[test]
    fn the_line_is_the_counts() {
        let mut answer = SyncNowAnswer {
            vault: "v".to_owned(),
            committed: true,
            pushed: true,
            pulled: false,
            files_changed: 3,
            conflicts: 1,
            line: "pushed to https://ana:s3cret@git.example/v.git".to_owned(),
        };
        assert_eq!(
            now_answer(answer.clone()).line,
            "synced: 3 files changed, committed, pushed, 1 conflict kept both sides"
        );
        answer.committed = false;
        answer.pushed = false;
        answer.files_changed = 0;
        answer.conflicts = 0;
        assert_eq!(now_answer(answer).line, "synced: nothing to do");
    }
}
