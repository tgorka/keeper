//! The sync module (socket rung D): the sync folders behind the vaults a
//! wire caller reaches, over the [`SyncFolders`] port the shell implements
//! with its sync engine. `sync.status` answers the [`Reach`] alone and never
//! a remote address; `sync.now` syncs one ticked vault's folder, as the
//! person (the dispatcher reached it, `Scope::Vault`, and applied the write
//! mode, MA/OQ-1). Any text the engine says passes [`redact_credentials`].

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

/// `text` with the credentials of every address in it removed: whatever
/// sits between a `scheme://` and the next `@` before the address's host
/// (`https://ana:token@host/x` → `https://host/x`). Anything else is kept.
#[must_use]
pub fn redact_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(sep) = rest.find("://") {
        let after_sep = sep + 3;
        out.push_str(&rest[..after_sep]);
        let tail = &rest[after_sep..];
        let auth_end = tail
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | '<' | '>') || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        let authority = &tail[..auth_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &tail[auth_end..];
    }
    out.push_str(rest);
    out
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
/// holds, warning and error redacted; a folder the port does not hold is
/// left out.
pub(crate) fn status(folders: &dyn SyncFolders, reached: &[String]) -> SyncStatusAnswer {
    let mut out = Vec::with_capacity(reached.len());
    for id in reached {
        if let Ok(mut folder) = folders.status(id) {
            folder.warning = folder.warning.as_deref().map(redact_credentials);
            folder.error = folder.error.as_deref().map(redact_credentials);
            out.push(folder);
        }
    }
    SyncStatusAnswer { folders: out }
}

/// `sync.now`'s answer from a pass: its `line` redacted.
pub(crate) fn now_answer(mut answer: SyncNowAnswer) -> SyncNowAnswer {
    answer.line = redact_credentials(&answer.line);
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
                    let answer = folders.sync_now(&input.vault).await.map_err(vault_error)?;
                    serde_json::to_value(now_answer(answer)).map_err(|e| unavailable("internal", e))
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::redact_credentials;

    #[test]
    fn redacts_user_and_token_in_https_url() {
        assert_eq!(
            redact_credentials("https://ana:tok@host/x"),
            "https://host/x"
        );
    }

    #[test]
    fn redacts_token_inside_sentence() {
        assert_eq!(
            redact_credentials("push to https://tok@github.com/a.git failed"),
            "push to https://github.com/a.git failed"
        );
    }

    #[test]
    fn redacts_multiple_urls_in_one_text() {
        assert_eq!(
            redact_credentials("fetch https://u:p@a.example/x then push https://t@b.example/y"),
            "fetch https://a.example/x then push https://b.example/y"
        );
    }

    #[test]
    fn redacts_ssh_url_user() {
        assert_eq!(redact_credentials("ssh://git@host:22/r"), "ssh://host:22/r");
    }

    #[test]
    fn drops_through_last_at_in_authority() {
        assert_eq!(
            redact_credentials("https://ana:p@ss@host/x"),
            "https://host/x"
        );
    }

    #[test]
    fn leaves_scp_style_and_mailto_and_plain_text_unchanged() {
        assert_eq!(
            redact_credentials("git@github.com:a/b.git"),
            "git@github.com:a/b.git"
        );
        assert_eq!(redact_credentials("mailto:a@b"), "mailto:a@b");
        assert_eq!(
            redact_credentials("synced 3 files cleanly"),
            "synced 3 files cleanly"
        );
    }

    #[test]
    fn leaves_at_after_path_or_query_unchanged() {
        assert_eq!(redact_credentials("https://host/a@b"), "https://host/a@b");
        assert_eq!(
            redact_credentials("https://u:p@host?user=a@b#c@d"),
            "https://host?user=a@b#c@d"
        );
    }

    #[test]
    fn keeps_non_ascii_text_around_url_intact() {
        assert_eq!(
            redact_credentials("błąd: <https://ana:żółć@host/śląsk> — koniec"),
            "błąd: <https://host/śląsk> — koniec"
        );
    }
}
