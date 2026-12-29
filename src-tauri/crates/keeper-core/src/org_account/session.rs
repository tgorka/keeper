//! The stored account session: its keychain shape, the identity read back from
//! it without the network, the lock every refresh, sign-in and sign-out holds
//! ([`hold`]: one writer at a time, in this process and beside it), and the
//! neutral git credential the shell hands to `keeper-sync` (AD-310, AD-312).
//!
//! Tokens live in exactly two keychain items per account —
//! `account/<id>/session` and `account/<id>/forge` — and nowhere else: not on
//! disk, not over IPC, not in a log line. The stored shapes therefore have no
//! `Debug` implementation.

use std::collections::HashMap;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;

use super::descriptor::{AccountDescriptor, ForgeOauth, GitScheme, RepoAuthConfig};
use super::AccountError;
use crate::platform::Platform;

/// Who is signed in, as keeper keys the account: the (`iss`, `sub`) pair plus
/// what the UI shows. Read from the verified ID token (or sub-checked
/// UserInfo), never from the access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub iss: String,
    pub sub: String,
    pub login: String,
    pub display_name: String,
    pub email: Option<String>,
    pub roles: Vec<String>,
}

/// What a keychain item was issued for. An item is only ever used with the
/// descriptor it was minted under: a setup link or a hand edit that keeps the
/// account `id` but names another issuer, client, token endpoint or
/// repository must not receive the old tokens.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Binding {
    issuer: Option<String>,
    client_id: String,
    token_endpoint: Option<String>,
    /// The forge item only: the repository its token is sent to.
    repo_url: Option<String>,
}

impl Binding {
    pub fn session(d: &AccountDescriptor) -> Self {
        Binding {
            issuer: Some(d.auth.issuer.clone()),
            client_id: d.auth.client_id.clone(),
            token_endpoint: d.auth.endpoints.token.clone(),
            repo_url: None,
        }
    }

    pub fn forge(d: &AccountDescriptor, forge: &ForgeOauth) -> Self {
        Binding {
            issuer: forge.issuer.clone(),
            client_id: forge.client_id.clone(),
            token_endpoint: forge.token_url.clone(),
            repo_url: Some(d.config.url.clone()),
        }
    }
}

/// Inputs to construct a [`StoredSession`] bound to an [`AccountDescriptor`].
/// Keeping [`StoredSession`]'s binding private guarantees external crates
/// cannot construct an unbound session or mutate its binding after load.
pub struct SessionDraft {
    pub iss: String,
    pub sub: String,
    pub refresh_token: Option<String>,
    pub access_token: String,
    pub access_expires_ms: Option<i64>,
    pub id_token: String,
    pub login: String,
    pub display_name: String,
    pub email: Option<String>,
    pub roles: Vec<String>,
    pub sign_in: Option<String>,
}

/// The `account/<id>/session` keychain item.
#[derive(Clone, Serialize, Deserialize)]
pub struct StoredSession {
    binding: Binding,
    pub iss: String,
    pub sub: String,
    pub refresh_token: Option<String>,
    pub access_token: String,
    /// When `access_token` stops being accepted, ms since the Unix epoch.
    pub access_expires_ms: Option<i64>,
    pub id_token: String,
    pub login: String,
    pub display_name: String,
    pub email: Option<String>,
    pub roles: Vec<String>,
    /// keeper's own mark of the interactive sign-in this session came from:
    /// minted by every sign-in, never by a refresh, which keeps it. What
    /// "the person signed in again" means to the agents server's enrolment
    /// (109.6, R1096-05/-06), whatever the provider's `auth_time` does.
    /// Absent in a session stored before it existed: one sign-in like any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<String>,
}

impl StoredSession {
    /// Construct a session bound to `d`'s sign-in setup.
    pub fn new(d: &AccountDescriptor, draft: SessionDraft) -> Self {
        Self {
            binding: Binding::session(d),
            iss: draft.iss,
            sub: draft.sub,
            refresh_token: draft.refresh_token,
            access_token: draft.access_token,
            access_expires_ms: draft.access_expires_ms,
            id_token: draft.id_token,
            login: draft.login,
            display_name: draft.display_name,
            email: draft.email,
            roles: draft.roles,
            sign_in: draft.sign_in,
        }
    }

    /// Whether this session was issued under `expected`.
    pub fn matches_binding(&self, expected: &Binding) -> bool {
        &self.binding == expected
    }

    pub fn identity(&self) -> Identity {
        Identity {
            iss: self.iss.clone(),
            sub: self.sub.clone(),
            login: self.login.clone(),
            display_name: self.display_name.clone(),
            email: self.email.clone(),
            roles: self.roles.clone(),
        }
    }

    /// The descriptor's current `required_role` against the stored roles.
    pub fn check_roles(&self, d: &AccountDescriptor) -> Result<(), AccountError> {
        require_role(&self.roles, d.auth.required_role.as_deref(), &d.name)
    }
}

/// The descriptor's `required_role` gate, as a sentence the person can act on.
pub fn require_role(
    roles: &[String],
    required: Option<&str>,
    account_name: &str,
) -> Result<(), AccountError> {
    match required {
        Some(role) if !roles.iter().any(|held| held == role) => {
            Err(AccountError::Refused(format!(
                "Your {account_name} account does not have the {role} role. Ask your administrator."
            )))
        }
        _ => Ok(()),
    }
}

/// Minimal reader for `account/<id>/forge` so [`forge_connected`] can check
/// binding validity without exposing forge token fields outside `keeper-oidc`.
#[derive(Deserialize)]
struct ForgeBindingOnly {
    binding: Binding,
}

/// Non-secret 64-hex SHA-256 hash identifying an OIDC principal `(iss, sub)`.
/// Shared across `keeper-hq-client`, `keeper-daemon`, and `keeper` so consent,
/// pairing ownership, and cross-mode verification agree byte-for-byte.
#[must_use]
pub fn preview_subject_hash(iss: &str, sub: &str) -> String {
    use sha2::{Digest as _, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"keeper-settings-preview-subject-v1\0");
    hasher.update(iss.as_bytes());
    hasher.update(b"\0");
    hasher.update(sub.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Non-secret 64-hex SHA-256 hash binding accountless Story S2 preview consent
/// to one specific manually paired `(server, actor_id)` so replacing the
/// server or actor via QR pairing immediately disqualifies old consent while
/// staying cryptographically domain-separated from OIDC `(iss, sub)` hashes.
#[must_use]
pub fn preview_manual_subject_hash(server: &str, actor_id: &str) -> String {
    use sha2::{Digest as _, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"keeper-settings-preview-manual-v1\0");
    hasher.update(server.as_bytes());
    hasher.update(b"\0");
    hasher.update(actor_id.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// What every keychain item of an account begins with.
const ITEMS: &str = "account/";

/// Whether `key` names an account's keychain item ([`session_key`],
/// [`forge_key`]). keeper's window and its background service both write
/// these, so a copy one of them remembers may be spent: whoever runs beside
/// another keeper reads them from the store every time (D-102).
pub fn is_item(key: &str) -> bool {
    key.starts_with(ITEMS)
}

pub fn session_key(account_id: &str) -> String {
    format!("{ITEMS}{account_id}/session")
}

pub(crate) fn forge_key(account_id: &str) -> String {
    format!("{ITEMS}{account_id}/forge")
}

fn keychain_error(error: crate::error::CoreError) -> AccountError {
    AccountError::Internal(crate::error::secret_store_sentence(&error))
}

fn read_item<T: for<'de> Deserialize<'de>>(
    platform: &dyn Platform,
    key: &str,
) -> Result<Option<T>, AccountError> {
    let Some(raw) = platform.keychain_get(key).map_err(keychain_error)? else {
        return Ok(None);
    };
    serde_json::from_str(&raw).map(Some).map_err(|_| {
        // The item is ours and unreadable: a sign-in writes a fresh one.
        AccountError::NeedsSignIn("Sign in again to keep your settings in sync.".to_owned())
    })
}

fn read_item_readonly<T: for<'de> Deserialize<'de>>(
    platform: &dyn Platform,
    key: &str,
) -> Result<Option<T>, AccountError> {
    let Some(raw) = platform
        .keychain_get_readonly(key)
        .map_err(keychain_error)?
    else {
        return Ok(None);
    };
    serde_json::from_str(&raw).map(Some).map_err(|_| {
        AccountError::NeedsSignIn("Sign in again to keep your settings in sync.".to_owned())
    })
}

pub fn load_session(
    platform: &dyn Platform,
    account_id: &str,
) -> Result<Option<StoredSession>, AccountError> {
    read_item(platform, &session_key(account_id))
}

/// Strictly non-mutating equivalent of [`load_session`] for read-only previews
/// and consent policies (Story S2): routes through
/// [`Platform::keychain_get_readonly`] so Linux Secret Service migration never
/// writes primary entries or deletes legacy copies during a read-only check.
pub fn load_session_readonly(
    platform: &dyn Platform,
    account_id: &str,
) -> Result<Option<StoredSession>, AccountError> {
    read_item_readonly(platform, &session_key(account_id))
}

/// Whether a stored item may be used with `expected`; a mismatched item is
/// deleted, and the person signs in again.
///
/// Deleted only while nobody else refreshes or replaces it ([`try_hold`]), and
/// read once more first: what another keeper stored meanwhile is a sign-in.
/// While somebody does, it stays for the next read; it is used either way
/// under no setup but its own.
pub fn bound<T: for<'de> Deserialize<'de>>(
    platform: &dyn Platform,
    key: &str,
    item: Option<T>,
    binding: impl Fn(&T) -> &Binding,
    expected: &Binding,
    sentence: &str,
) -> Result<Option<T>, AccountError> {
    let foreign = |item: &Option<T>| item.as_ref().is_some_and(|item| binding(item) != expected);
    if !foreign(&item) {
        return Ok(item);
    }
    if let Some(held) = try_hold(platform, key) {
        let now = read_item(platform, key)?;
        if !foreign(&now) {
            return Ok(now);
        }
        tracing::warn!(item = %key, "keychain item belongs to another sign-in setup; deleted");
        held.delete(platform)?;
    }
    Err(AccountError::NeedsSignIn(sentence.to_owned()))
}

/// The session item, when it was issued under `d`'s sign-in setup.
pub fn load_bound_session(
    platform: &dyn Platform,
    d: &AccountDescriptor,
) -> Result<Option<StoredSession>, AccountError> {
    bound(
        platform,
        &session_key(&d.id),
        load_session(platform, &d.id)?,
        |s| &s.binding,
        &Binding::session(d),
        "Sign in again to keep your settings in sync.",
    )
}

/// Whether the forge leg (`oauth` mode) holds a token issued for `d`'s forge
/// and repository, without the network. Anything else reads as not
/// connected (a mismatched item is deleted).
pub fn forge_connected(platform: &dyn Platform, d: &AccountDescriptor) -> bool {
    let RepoAuthConfig::Oauth(forge) = &d.config.auth else {
        return false;
    };
    let checked = read_item::<ForgeBindingOnly>(platform, &forge_key(&d.id)).and_then(|item| {
        bound(
            platform,
            &forge_key(&d.id),
            item,
            |f| &f.binding,
            &Binding::forge(d, forge),
            "Reconnect the repository.",
        )
    });
    matches!(checked, Ok(Some(_)))
}

/// The signed-in identity from the stored session, without the network.
/// `Ok(None)` when nobody is signed in.
///
/// A session issued under another sign-in setup is deleted and needs a sign-in;
/// stored roles that no longer satisfy `d`'s `required_role` are `Refused`, so
/// a restore never installs the account's layers for someone the descriptor
/// now shuts out.
pub fn identity(
    platform: &dyn Platform,
    d: &AccountDescriptor,
) -> Result<Option<Identity>, AccountError> {
    let Some(session) = load_bound_session(platform, d)? else {
        return Ok(None);
    };
    session.check_roles(d)?;
    Ok(Some(session.identity()))
}

/// The neutral git credential for the config repository, shaped by the
/// descriptor's `config.auth`. `token` is the sign-in access token in `same`
/// mode and the forge token in `oauth` mode.
#[derive(Clone, PartialEq, Eq)]
pub enum GitAuth {
    None,
    Basic { username: String, password: String },
    Bearer(String),
}

impl std::fmt::Debug for GitAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitAuth::None => f.write_str("None"),
            GitAuth::Basic { username, .. } => f
                .debug_struct("Basic")
                .field("username", username)
                .field("password", &"<redacted>")
                .finish(),
            GitAuth::Bearer(_) => f.write_str("Bearer(<redacted>)"),
        }
    }
}

/// Map `config.auth` onto a [`GitAuth`].
///
/// `oauth` mode is Basic with the forge token as the password: Gitea and
/// Forgejo take a token in the password slot whatever the username says, and
/// `oauth2` is the spelling GitLab requires.
pub fn git_credential(d: &AccountDescriptor, token: &str) -> GitAuth {
    match &d.config.auth {
        RepoAuthConfig::None => GitAuth::None,
        RepoAuthConfig::Same {
            scheme: GitScheme::Basic,
            username,
        } => GitAuth::Basic {
            username: username.clone(),
            password: token.to_owned(),
        },
        RepoAuthConfig::Same {
            scheme: GitScheme::Bearer,
            ..
        } => GitAuth::Bearer(token.to_owned()),
        RepoAuthConfig::Oauth(_) => GitAuth::Basic {
            username: "oauth2".to_owned(),
            password: token.to_owned(),
        },
    }
}

/// How often a keeper waiting for the other one's lock asks again.
const HOLD_POLL: Duration = Duration::from_millis(50);

/// How long it waits at most: a refresh is a handful of requests of a minute
/// each at the longest. Whoever holds the lock longer waits for a keychain's
/// question, or is stuck.
const HOLD_AT_MOST: Duration = Duration::from_secs(6 * 60);

/// The waits before a renewed session is stored again ([`Held::keep`]).
const KEEP_AGAIN: [Duration; 3] = [
    Duration::from_millis(200),
    Duration::from_millis(800),
    Duration::from_secs(2),
];

/// Whether keeper may run as two processes here: its window, and its
/// background service. Elsewhere no file is locked: iOS ends an app that it
/// suspends while a file in its shared container is.
const BESIDE: bool = cfg!(any(target_os = "macos", target_os = "linux"));

/// Monotonic counter bumped whenever this process writes or deletes an
/// account keychain item through [`Held::store`] or [`Held::delete`].
static SESSION_CHANGE_GEN: AtomicU64 = AtomicU64::new(0);

/// The current in-process account-session change generation.
#[must_use]
pub fn change_generation() -> u64 {
    SESSION_CHANGE_GEN.load(Ordering::Acquire)
}

/// Record that an account keychain item changed (written, rotated, or deleted)
/// so in-memory caches refresh on the next read.
pub fn note_changed() {
    SESSION_CHANGE_GEN.fetch_add(1, Ordering::AcqRel);
}

/// Last modification time of the cross-process lock file for `item_key`
/// (`<data_dir>/account/<leg>.lock`), or `None` when absent or unreadable.
/// Used by in-memory account caches to detect writes by another keeper process
/// without polling the OS keyring.
#[must_use]
pub fn lock_mtime(data_dir: &Path, item_key: &str) -> Option<SystemTime> {
    std::fs::metadata(lock_path(data_dir, item_key))
        .ok()
        .and_then(|meta| meta.modified().ok())
}

/// What a process has under way with the account's items: how many
/// refreshes, sign-ins and sign-outs, and whether it is about to end.
struct Work {
    count: watch::Sender<usize>,
    ending: AtomicBool,
}

/// This process's.
static WORK: LazyLock<Work> = LazyLock::new(Work::new);

impl Work {
    fn new() -> Self {
        Self {
            count: watch::Sender::new(0),
            ending: AtomicBool::new(false),
        }
    }

    fn begin(&'static self) -> UnderWay {
        self.count.send_modify(|count| *count += 1);
        UnderWay(self)
    }

    async fn settle(&self) {
        // First, so whoever is not counted yet finds it.
        self.ending.store(true, Ordering::SeqCst);
        let mut count = self.count.subscribe();
        let _ = count.wait_for(|count| *count == 0).await;
    }
}

/// One refresh, sign-in or sign-out, until it drops.
pub struct UnderWay(&'static Work);

impl UnderWay {
    /// Count one from here on: before the task that does it runs, so a
    /// process that ends in between waits for it ([`settle`]).
    #[must_use = "it is under way only while this lives"]
    pub fn begin() -> Self {
        WORK.begin()
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        self.0
            .count
            .send_modify(|count| *count = count.saturating_sub(1));
    }
}

/// For a process about to end: begin no refresh any more ([`Held::alone`]),
/// and wait until those under way are stored. One the provider answered and
/// nobody stored has spent the person's sign-in, for every keeper on this
/// computer. The caller bounds the wait.
pub async fn settle() {
    WORK.settle().await;
}

/// One keychain item, held: nobody else refreshes, replaces or deletes it
/// until this drops, in this process or in another keeper beside it. An item
/// is written and deleted by its hold alone ([`Held::store`],
/// [`Held::delete`]): there is no other way to do either.
pub struct Held {
    key: String,
    // Dropped in this order: the other process may go on before the next
    // caller here does, never the other way round.
    beside: Beside,
    _here: tokio::sync::OwnedMutexGuard<()>,
    _under_way: UnderWay,
}

/// The other process's half of a hold.
enum Beside {
    /// Kept apart from it, until the file is closed.
    Locked(File),
    /// There is no other process, or no lock to be had here.
    Unlocked,
    /// It held the lock for as long as this one waited.
    Taken,
}

impl Held {
    /// Touch the cross-process lock file's modification time so another keeper
    /// process sharing the same data directory notices a session write or
    /// delete without polling the OS keyring.
    fn touch_lock(&self) {
        if let Beside::Locked(file) = &self.beside {
            let _ = file.set_modified(SystemTime::now());
        }
    }

    /// This hold, for spending a refresh token: refused while the other
    /// keeper may still be spending the same one, and once this process is
    /// about to end ([`settle`]) and might not store what it gets for it. A
    /// sign-in and a sign-out go on, for they replace what is stored whatever
    /// it is.
    pub fn alone(self) -> Result<Self, AccountError> {
        if self._under_way.0.ending.load(Ordering::SeqCst) {
            return Err(AccountError::Unreachable(
                "keeper is closing; it renews your sign-in when it next runs.".to_owned(),
            ));
        }
        match self.beside {
            Beside::Taken => Err(AccountError::Unreachable(
                "Another keeper on this computer is still renewing your sign-in. Try again later."
                    .to_owned(),
            )),
            Beside::Locked(_) | Beside::Unlocked => Ok(self),
        }
    }

    /// Replace the item with `item`.
    pub fn store<T: Serialize>(
        &self,
        platform: &dyn Platform,
        item: &T,
    ) -> Result<(), AccountError> {
        let raw = serde_json::to_string(item)
            .map_err(|e| AccountError::Internal(format!("could not encode the session: {e}")))?;
        note_changed();
        let stored = platform
            .keychain_set(&self.key, &raw)
            .map_err(keychain_error);
        note_changed();
        self.touch_lock();
        stored
    }

    /// [`Self::store`] for what a provider has just given for a token it
    /// retired: there is no other copy, so a keychain that refuses it is asked
    /// again for a few seconds.
    pub async fn keep<T: Serialize + Sync>(
        &self,
        platform: &dyn Platform,
        item: &T,
    ) -> Result<(), AccountError> {
        for wait in KEEP_AGAIN {
            match self.store(platform, item) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    tracing::warn!(%error, "account: a renewed sign-in could not be stored; trying again");
                }
            }
            tokio::time::sleep(wait).await;
        }
        self.store(platform, item)
    }

    /// Delete the item. Without the forge's the next interactive sign-in
    /// connects the forge again.
    pub fn delete(&self, platform: &dyn Platform) -> Result<(), AccountError> {
        note_changed();
        let deleted = platform.keychain_delete(&self.key).map_err(keychain_error);
        note_changed();
        self.touch_lock();
        deleted
    }
}

/// Hold `item_key` for a refresh, a sign-in's store or a sign-out.
///
/// Refresh tokens rotate on every provider keeper targets, and a rotated
/// token replayed is a dead grant (authentik logs it as suspicious). Two
/// concurrent refreshes of one item would therefore sign the person out, so
/// every refresh of one item runs under this and re-reads the keychain once
/// it holds it: the second caller finds the first caller's token.
///
/// Two locks, for keeper is two processes while it runs as a background
/// service, and both have the one session (D-102): first this process's own,
/// then a lock of the operating system's on a file of the data directory
/// ([`lock_path`]), which ends with the process that has it, however that
/// ends. Waiting for it can be given up at any time and takes nothing.
///
/// Where keeper is one process ([`BESIDE`]), or on a file system without
/// locks, this process's own lock is what there is.
pub async fn hold(platform: &dyn Platform, item_key: &str) -> Held {
    let under_way = UnderWay::begin();
    let here = lock_here(item_key).lock_owned().await;
    let beside = match platform.data_dir() {
        Ok(data_dir) if BESIDE => lock_beside(&lock_path(&data_dir, item_key), HOLD_AT_MOST).await,
        Ok(_) => Beside::Unlocked,
        Err(error) => {
            no_lock(&error);
            Beside::Unlocked
        }
    };
    Held {
        key: item_key.to_owned(),
        beside,
        _here: here,
        _under_way: under_way,
    }
}

/// [`hold`], only where nobody has it now.
pub fn try_hold(platform: &dyn Platform, item_key: &str) -> Option<Held> {
    let under_way = UnderWay::begin();
    let here = lock_here(item_key).try_lock_owned().ok()?;
    let beside = match platform.data_dir() {
        Ok(data_dir) if BESIDE => match open_lock(&lock_path(&data_dir, item_key)) {
            Some(file) => try_beside(file).unwrap_or(Beside::Taken),
            None => Beside::Unlocked,
        },
        _ => Beside::Unlocked,
    };
    (!matches!(beside, Beside::Taken)).then_some(Held {
        key: item_key.to_owned(),
        beside,
        _here: here,
        _under_way: under_way,
    })
}

fn lock_here(item_key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(locks.entry(item_key.to_owned()).or_default())
}

/// `<data dir>/account/session.lock`, and `forge.lock` beside it: empty
/// files, never deleted, for a lock on a deleted file holds nobody back. No
/// account's own directory there has a dot in its name.
fn lock_path(data_dir: &Path, item_key: &str) -> PathBuf {
    let leg = item_key.rsplit('/').next().unwrap_or(item_key);
    data_dir.join("account").join(format!("{leg}.lock"))
}

/// The lock file at `path`, made when it is not there; `None`, said, where it
/// cannot be.
fn open_lock(path: &Path) -> Option<File> {
    path.parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| {
            File::options()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)
        })
        .inspect_err(no_lock)
        .ok()
}

fn no_lock(error: &impl std::fmt::Display) {
    tracing::warn!(%error, "account: the session's lock could not be taken; only this process is kept apart");
}

/// The operating system's lock on `file` now; `file` again while another
/// process has it.
fn try_beside(file: File) -> Result<Beside, File> {
    match file.try_lock() {
        Ok(()) => Ok(Beside::Locked(file)),
        Err(TryLockError::WouldBlock) => Err(file),
        Err(TryLockError::Error(error)) => {
            no_lock(&error);
            Ok(Beside::Unlocked)
        }
    }
}

/// [`try_beside`] on `path`, asked again for up to `at_most`.
async fn lock_beside(path: &Path, at_most: Duration) -> Beside {
    let Some(mut file) = open_lock(path) else {
        return Beside::Unlocked;
    };
    let since = Instant::now();
    loop {
        file = match try_beside(file) {
            Ok(beside) => return beside,
            Err(file) => file,
        };
        if since.elapsed() >= at_most {
            tracing::warn!(
                waited_s = at_most.as_secs(),
                "account: another keeper still holds the session's lock"
            );
            return Beside::Taken;
        }
        tokio::time::sleep(HOLD_POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::org_account::descriptor;

    fn descriptor_with(auth: &str) -> AccountDescriptor {
        descriptor::parse_json(&format!(
            r#"{{"version":1,"id":"acme","name":"Acme",
                "auth":{{"issuer":"https://id.acme.dev","client_id":"keeper"}},
                "config":{{"url":"https://git.acme.dev/c.git","api_base":"https://git.acme.dev/api/v1",
                           "auth":{auth}}}}}"#
        ))
        .expect("a valid descriptor")
    }

    #[test]
    fn git_credential_follows_the_repo_auth_mode() {
        assert_eq!(
            git_credential(&descriptor_with(r#"{"mode":"same"}"#), "t"),
            GitAuth::Basic {
                username: "oauth2".to_owned(),
                password: "t".to_owned()
            }
        );
        assert_eq!(
            git_credential(
                &descriptor_with(r#"{"mode":"same","scheme":"bearer"}"#),
                "t"
            ),
            GitAuth::Bearer("t".to_owned())
        );
        assert_eq!(
            git_credential(&descriptor_with(r#"{"mode":"none"}"#), "t"),
            GitAuth::None
        );
    }

    /// Another process's hold, as the operating system sees one: the same
    /// file, opened and locked apart from this process's own lock.
    #[tokio::test]
    async fn a_hold_waits_for_another_keeper_and_ends_with_its_file() {
        let dir = tempfile::tempdir().expect("dir");
        let path = lock_path(dir.path(), "account/acme/session");
        assert_eq!(path, dir.path().join("account/session.lock"));
        let theirs = lock_beside(&path, HOLD_AT_MOST).await;
        assert!(matches!(theirs, Beside::Locked(_)), "free");

        let short = Duration::from_millis(120);
        let since = Instant::now();
        assert!(
            matches!(lock_beside(&path, short).await, Beside::Taken),
            "held: waited for, and given up at the bound"
        );
        assert!(since.elapsed() >= short);
        // The forge's item is another lock: a sign-out holds both.
        let forge = lock_path(dir.path(), "account/acme/forge");
        assert!(matches!(
            lock_beside(&forge, short).await,
            Beside::Locked(_)
        ));

        let waiting = {
            let path = path.clone();
            tokio::spawn(async move { lock_beside(&path, HOLD_AT_MOST).await })
        };
        tokio::time::sleep(short).await;
        assert!(!waiting.is_finished(), "still held");
        drop(theirs);
        let ours = waiting.await.expect("waited");
        assert!(matches!(ours, Beside::Locked(_)), "let go, it is taken");
    }

    fn held(work: &'static Work, here: tokio::sync::OwnedMutexGuard<()>, beside: Beside) -> Held {
        Held {
            key: "account/refused/session".to_owned(),
            beside,
            _here: here,
            _under_way: work.begin(),
        }
    }

    /// Whoever could not get the lock spends no refresh token, nor does a
    /// process that is about to end; it waits for the one under way.
    #[tokio::test]
    async fn a_refresh_needs_both_locks_and_a_process_that_goes_on() {
        let work: &'static Work = Box::leak(Box::new(Work::new()));
        let here = || lock_here("account/refused/session").lock_owned();
        assert!(matches!(
            held(work, here().await, Beside::Taken).alone(),
            Err(AccountError::Unreachable(_))
        ));
        let one = held(work, here().await, Beside::Unlocked)
            .alone()
            .expect("alone");

        let settled = tokio::spawn(work.settle());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!settled.is_finished(), "one is under way");
        drop(one);
        tokio::time::timeout(Duration::from_secs(5), settled)
            .await
            .expect("at once")
            .expect("settled");
        assert!(matches!(
            held(work, here().await, Beside::Unlocked).alone(),
            Err(AccountError::Unreachable(_))
        ));
    }

    /// A keychain that refuses a renewed session at first gets it all the
    /// same.
    #[tokio::test]
    async fn a_renewed_session_is_stored_when_the_keychain_answers_again() {
        /// Refuses its first two writes.
        struct Balking(crate::forges::testing::FakePlatform, Mutex<u8>);
        impl Platform for Balking {
            fn data_dir(&self) -> Result<PathBuf, crate::error::CoreError> {
                self.0.data_dir()
            }
            fn keychain_set(&self, key: &str, value: &str) -> Result<(), crate::error::CoreError> {
                let mut writes = self.1.lock().expect("writes");
                *writes += 1;
                if *writes < 3 {
                    return Err(crate::error::CoreError::Internal("not now".to_owned()));
                }
                self.0.keychain_set(key, value)
            }
            fn keychain_get(&self, key: &str) -> Result<Option<String>, crate::error::CoreError> {
                self.0.keychain_get(key)
            }
            fn keychain_delete(&self, key: &str) -> Result<(), crate::error::CoreError> {
                self.0.keychain_delete(key)
            }
            fn open_url(&self, _: &str) -> Result<(), crate::error::CoreError> {
                Ok(())
            }
            fn notify(
                &self,
                _: &str,
                _: &str,
                _: &crate::vm::NotifyTarget,
            ) -> Result<(), crate::error::CoreError> {
                Ok(())
            }
            fn sidecar_path(&self, _: &str) -> Result<PathBuf, crate::error::CoreError> {
                Err(crate::error::CoreError::Unsupported("none".to_owned()))
            }
            fn exclude_from_backup(&self, _: &Path) -> Result<(), crate::error::CoreError> {
                Ok(())
            }
            fn set_badge_count(&self, _: Option<u32>) -> Result<(), crate::error::CoreError> {
                Ok(())
            }
        }
        let p = Balking(
            crate::forges::testing::FakePlatform::default(),
            Mutex::default(),
        );
        hold(&p, "account/acme/session")
            .await
            .keep(&p, &"renewed")
            .await
            .expect("stored");
        assert_eq!(
            p.keychain_get("account/acme/session").expect("read"),
            Some("\"renewed\"".to_owned())
        );
    }

    /// An item of another setup is deleted, but never under the hands of
    /// whoever refreshes or replaces it now.
    #[tokio::test]
    async fn a_foreign_item_stays_while_another_keeper_has_it() {
        let p = crate::forges::testing::FakePlatform::default();
        let d = crate::forges::testing::signed_in_account(&p, "");
        let mut other = d.clone();
        other.auth.client_id = "another".to_owned();
        let stored = |p: &dyn Platform| p.keychain_get(&session_key(&d.id)).expect("read");

        let path = lock_path(&p.data_dir().expect("dir"), &session_key(&d.id));
        let theirs = lock_beside(&path, HOLD_AT_MOST).await;
        assert!(load_bound_session(&p, &other).is_err(), "never used");
        assert!(stored(&p).is_some(), "theirs to write now");
        drop(theirs);
        assert!(load_bound_session(&p, &other).is_err());
        assert!(stored(&p).is_none(), "deleted");
    }

    /// A data directory that takes no lock file signs nobody out: this
    /// process's own lock is what there is.
    #[tokio::test]
    async fn a_place_that_cannot_be_locked_still_answers() {
        let dir = tempfile::tempdir().expect("dir");
        std::fs::write(dir.path().join("account"), "a file").expect("in the way");
        let path = lock_path(dir.path(), "account/acme/session");
        assert!(matches!(
            lock_beside(&path, HOLD_AT_MOST).await,
            Beside::Unlocked
        ));
    }

    #[test]
    fn an_accounts_items_are_told_from_other_secrets() {
        assert!(is_item(&session_key("acme")) && is_item(&forge_key("acme")));
        for other in [
            "agents-server/https://a.example",
            "session/01H",
            "forge/x/y/session",
        ] {
            assert!(!is_item(other), "{other}");
        }
    }

    #[test]
    fn git_auth_debug_never_prints_the_token() {
        let shown = format!(
            "{:?} {:?}",
            GitAuth::Basic {
                username: "u".to_owned(),
                password: "secret-token".to_owned()
            },
            GitAuth::Bearer("secret-token".to_owned())
        );
        assert!(!shown.contains("secret-token"), "{shown}");
    }
}
