//! The sync module (socket rung D): the sync folders behind the vaults a
//! wire caller reaches, over the [`SyncFolders`] port the shell implements
//! with its sync engine. `sync.status` answers the [`Reach`] alone and never
//! a remote address; `sync.now` syncs one ticked vault's folder, as the
//! person (the dispatcher reached it, `Scope::Vault`, and applied the write
//! mode, MA/OQ-1). Any text the engine says, status or pass, answer or error,
//! passes [`redact_sync_text`].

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

/// What stands in for a remote address in a reply.
const REMOTE: &str = "<remote>";
/// What stands in for a credential in a reply.
const HIDDEN: &str = "<redacted>";
/// Words after which the next word is a credential (`Authorization: Bearer
/// x`, `token x`); a word of this list after one is kept and the hiding
/// carries on to the word after it.
const CREDENTIAL_WORDS: [&str; 12] = [
    "authorization",
    "proxy-authorization",
    "bearer",
    "basic",
    "token",
    "x-access-token",
    "private-token",
    "password",
    "passwd",
    "secret",
    "apikey",
    "api-key",
];
/// A `key=value` whose key holds one of these has its value hidden.
const CREDENTIAL_KEYS: [&str; 7] = [
    "token",
    "secret",
    "password",
    "passwd",
    "auth",
    "key",
    "signature",
];
/// Token shapes hidden wherever they stand.
const TOKEN_PREFIXES: [&str; 12] = [
    "ghp_",
    "gho_",
    "ghu_",
    "ghs_",
    "ghr_",
    "github_pat_",
    "glpat-",
    "sk-",
    "xoxb-",
    "xoxp-",
    "syt_",
    "ops_",
];
const LEADING: &[char] = &['"', '\'', '<', '(', '[', '{', '`'];
const TRAILING: &[char] = &[
    '"', '\'', '>', ')', ']', '}', '`', ',', ';', '.', ':', '!', '?',
];

/// `text`, any text the sync engine says (a status's warning or error, a
/// pass's line, a failed pass's error with its flattened causes), as a reply
/// may carry it: every remote address — a URL with its user, query and
/// fragment, an `scp`-style `user@host:path` or `host:path`, anything with an
/// `@` — becomes `<remote>`, and every credential — the word after
/// `Authorization:`, `Bearer`, `token` and the like, the value of a
/// `token=`/`secret=`/`password=`-like key, a known token shape — becomes
/// `<redacted>`. The sync module's one redactor: nothing the engine says
/// reaches a reply any other way.
#[must_use]
pub fn redact_sync_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut hide_next = false;
    for piece in text.split_inclusive(char::is_whitespace) {
        let word = piece.trim_end_matches(char::is_whitespace);
        let space = &piece[word.len()..];
        if !word.is_empty() {
            let (redacted, hide) = redact_word(word, hide_next);
            out.push_str(&redacted);
            hide_next = hide;
        }
        out.push_str(space);
    }
    out
}

/// One whitespace-free word of [`redact_sync_text`], and whether the word
/// after it is a credential.
fn redact_word(word: &str, hide: bool) -> (String, bool) {
    let core = word.trim_start_matches(LEADING);
    let lead = &word[..word.len() - core.len()];
    let core = core.trim_end_matches(TRAILING);
    let trail = &word[lead.len() + core.len()..];
    if core.is_empty() {
        return (word.to_owned(), hide);
    }
    let lower = core.to_lowercase();
    let wrap = |middle: &str| format!("{lead}{middle}{trail}");
    if CREDENTIAL_WORDS.contains(&lower.as_str()) {
        return (word.to_owned(), true);
    }
    if hide {
        return (wrap(HIDDEN), false);
    }
    if let Some(sep) = core.find("://") {
        let scheme_start = core[..sep]
            .rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')))
            .map_or(0, |at| at + 1);
        return (wrap(&format!("{}{REMOTE}", &core[..scheme_start])), false);
    }
    if core.contains('@') || is_scp_remote(core) {
        return (wrap(REMOTE), false);
    }
    if TOKEN_PREFIXES.iter().any(|prefix| core.starts_with(prefix)) {
        return (wrap(HIDDEN), false);
    }
    if core.contains('=') {
        return (wrap(&redact_pairs(core)), false);
    }
    (word.to_owned(), false)
}

/// `host:path` with a dotted host and a path holding a `/`: git's `scp`
/// spelling of a remote without a user.
fn is_scp_remote(core: &str) -> bool {
    core.split_once(':').is_some_and(|(host, path)| {
        host.contains('.')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
            && path.contains('/')
    })
}

/// `a=1&access_token=x` with each credential-like key's value hidden.
fn redact_pairs(core: &str) -> String {
    core.split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _))
                if CREDENTIAL_KEYS
                    .iter()
                    .any(|marker| key.to_lowercase().contains(marker)) =>
            {
                format!("{key}={HIDDEN}")
            }
            _ => pair.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// `error` with its text through [`redact_sync_text`].
pub(crate) fn redact_error(error: VaultError) -> VaultError {
    match error {
        VaultError::NotFound => VaultError::NotFound,
        VaultError::Unavailable(detail) => VaultError::Unavailable(redact_sync_text(&detail)),
        VaultError::Refused(detail) => VaultError::Refused(redact_sync_text(&detail)),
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
/// holds, warning and error through [`redact_sync_text`]; a folder the port does not hold is
/// left out.
pub(crate) fn status(folders: &dyn SyncFolders, reached: &[String]) -> SyncStatusAnswer {
    let mut out = Vec::with_capacity(reached.len());
    for id in reached {
        if let Ok(mut folder) = folders.status(id) {
            folder.warning = folder.warning.as_deref().map(redact_sync_text);
            folder.error = folder.error.as_deref().map(redact_sync_text);
            out.push(folder);
        }
    }
    SyncStatusAnswer { folders: out }
}

/// `sync.now`'s answer from a pass: its `line` redacted.
pub(crate) fn now_answer(mut answer: SyncNowAnswer) -> SyncNowAnswer {
    answer.line = redact_sync_text(&answer.line);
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
                        .map_err(|error| vault_error(redact_error(error)))?;
                    serde_json::to_value(now_answer(answer)).map_err(|e| unavailable("internal", e))
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{redact_error, redact_sync_text};
    use crate::notes::VaultError;

    /// What no reply may carry, for every case below.
    const FORBIDDEN: [&str; 9] = [
        "synthetic-secret",
        "git.example",
        "private/repo",
        "ana",
        "s3cret",
        "ghp_",
        "user:pw",
        "10.0.0.7",
        "glpat-",
    ];

    fn clean(input: &str) -> String {
        let out = redact_sync_text(input);
        for forbidden in FORBIDDEN {
            assert!(
                !out.contains(forbidden),
                "{input:?} kept {forbidden:?}: {out:?}"
            );
        }
        out
    }

    #[test]
    fn the_review_probe_inputs_keep_nothing_forbidden() {
        assert_eq!(
            clean("fetch https://ana:s3cret@git.example/repo failed"),
            "fetch <remote> failed"
        );
        assert_eq!(
            clean("cause: https://git.example/repo?access_token=synthetic-secret"),
            "cause: <remote>"
        );
        assert_eq!(
            clean("fetch failed: caused by: Authorization: Bearer synthetic-secret"),
            "fetch failed: caused by: Authorization: Bearer <redacted>"
        );
        assert_eq!(
            clean("fetch git@git.example:private/repo failed"),
            "fetch <remote> failed"
        );
    }

    #[test]
    fn remotes_of_every_spelling_become_remote() {
        assert_eq!(clean("ssh://git@10.0.0.7:22/r"), "<remote>");
        assert_eq!(
            clean("push to git.example:private/repo.git"),
            "push to <remote>"
        );
        assert_eq!(
            clean("error: <https://user:pw@git.example/a.git>, retrying"),
            "error: <<remote>>, retrying"
        );
        assert_eq!(clean("(url=https://git.example/x#frag)"), "(url=<remote>)");
        assert_eq!(clean("mailto:ana@git.example"), "<remote>");
    }

    #[test]
    fn bare_and_nested_credentials_become_redacted() {
        assert_eq!(
            clean("http 401: caused by: token synthetic-secret: caused by: denied"),
            "http 401: caused by: token <redacted>: caused by: denied"
        );
        assert_eq!(
            clean("header proxy-authorization: Basic synthetic-secret"),
            "header proxy-authorization: Basic <redacted>"
        );
        assert_eq!(
            clean("cause: ghp_synthetic0123 rejected; glpat-synthetic too"),
            "cause: <redacted> rejected; <redacted> too"
        );
        assert_eq!(
            clean("a=1&access_token=synthetic-secret&password=s3cret"),
            "a=1&access_token=<redacted>&password=<redacted>"
        );
    }

    #[test]
    fn plain_sentences_are_kept() {
        for text in [
            "synced 3 files cleanly",
            "pushed 2 commits, pulled 0",
            "błąd: konflikt w notes/a.md:12 — koniec",
            "",
            "  spaced \n lines ",
        ] {
            assert_eq!(redact_sync_text(text), text);
        }
    }

    #[test]
    fn an_error_s_text_is_redacted_and_its_kind_kept() {
        assert_eq!(
            redact_error(VaultError::Unavailable(
                "fetch https://ana:s3cret@git.example/r: caused by: Bearer synthetic-secret"
                    .to_owned()
            )),
            VaultError::Unavailable("fetch <remote>: caused by: Bearer <redacted>".to_owned())
        );
        assert_eq!(
            redact_error(VaultError::Refused(
                "git@git.example:private/repo".to_owned()
            )),
            VaultError::Refused("<remote>".to_owned())
        );
        assert_eq!(redact_error(VaultError::NotFound), VaultError::NotFound);
    }
}
