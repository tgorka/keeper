//! Server-side key backup — enable + restore (Story 3.3, FR-14, AD-1, NFR-9).
//!
//! This module owns **every** recovery/backup SDK call, the `RecoveryState`, and
//! all secret-storage / backup key material for an account. It goes through
//! matrix-sdk's high-level [`Recovery`] API exclusively
//! (`client.encryption().recovery()`) — never the low-level `backups()` /
//! `secret_storage()` layers, which the SDK docs forbid mixing.
//!
//! The webview receives only a typed [`BackupStatus`] (streamed from the recovery
//! state) and *named* error codes. The ONE sanctioned key-material exception is
//! the base58 **recovery key** string returned by [`enable`]: it crosses IPC
//! because it is meant for the human to save (shown once). It is never written to
//! `tracing`, never held in a persistent JS store, and only re-crosses IPC for an
//! explicit Keychain save or a restore prefill.
//!
//! Three operations:
//! * [`run_status_producer`] — maps `recovery().state_stream()` to a stream of
//!   [`BackupStatus`] snapshots (current first, then changes), self-terminating
//!   when the sink closes.
//! * [`enable`] — `recovery().enable().await`, returning the base58 recovery key
//!   once. Catches `BackupExistsOnServer` and maps it to a *named* error.
//! * [`restore`] — `recovery().recover(key).await`; the key of each message nobody
//!   here can read is then downloaded as it is met ([`settings`]), so 3.1's streams
//!   re-render UTD rows for free.

use std::time::Duration;

use futures_util::StreamExt;
use matrix_sdk::encryption::recovery::{RecoveryError, RecoveryState};
use matrix_sdk::encryption::secret_storage::{DecryptionError, SecretStorageError};
use matrix_sdk::encryption::{BackupDownloadStrategy, EncryptionSettings};
use matrix_sdk::Client;

use keeper_core::error::{BackupError, CoreError};
use keeper_core::vm::BackupStatus;

/// Sink that receives each produced [`BackupStatus`]. The shell wraps a Tauri
/// `Channel::send`; tests capture into a vector. Returns `true` if the snapshot
/// was delivered, `false` if the channel is closed (the producer then stops).
pub type BackupSink = Box<dyn Fn(BackupStatus) -> bool + Send + Sync>;

/// Pure mapping of the SDK [`RecoveryState`] to a [`BackupStatus`]: `Unknown` →
/// `Unknown` (crypto not synced — "Checking…"), `Enabled` → `Enabled`
/// ("Backup on"), `Disabled` → `Disabled` ("Set up backup"), `Incomplete` →
/// `Incomplete` (the fresh-login "Needs your recovery key" restore case). The
/// Settings backup row derives from this one signal.
pub fn map_recovery_state(state: &RecoveryState) -> BackupStatus {
    match state {
        RecoveryState::Unknown => BackupStatus::Unknown,
        RecoveryState::Enabled => BackupStatus::Enabled,
        RecoveryState::Disabled => BackupStatus::Disabled,
        RecoveryState::Incomplete => BackupStatus::Incomplete,
    }
}

/// Pure mapping of a [`RecoveryError`] to a *named* [`BackupError`] (FR-14).
///
/// * `SecretStorage(SecretStorageError::SecretStorageKey(_))` → a malformed /
///   undecodable recovery key ([`BackupError::MalformedRecoveryKey`]).
/// * `SecretStorage(SecretStorageError::Decryption(DecryptionError::Mac(_)))` → a
///   well-formed-but-wrong key that failed the MAC check
///   ([`BackupError::IncorrectRecoveryKey`]).
/// * `BackupExistsOnServer` → [`BackupError::AlreadyExistsOnServer`].
/// * everything else → [`BackupError::RestoreFailed`] with a non-secret reason.
///
/// The two `SecretStorageError` arms are matched explicitly with a `_` catch-all
/// because `SecretStorageError` is effectively open (many variants); this is what
/// makes an invalid key a *named* error rather than a generic failure.
pub fn map_recover_error(err: &RecoveryError) -> BackupError {
    match err {
        RecoveryError::BackupExistsOnServer => BackupError::AlreadyExistsOnServer,
        RecoveryError::SecretStorage(secret) => match secret {
            SecretStorageError::SecretStorageKey(_) => BackupError::MalformedRecoveryKey,
            SecretStorageError::Decryption(DecryptionError::Mac(_)) => {
                BackupError::IncorrectRecoveryKey
            }
            // `SecretStorageError` is open-ended (`#[non_exhaustive]`-like): any
            // other secret-storage failure (a UTF-8 decode of the decrypted
            // secret, a store error, a missing key info) is an honest generic
            // restore failure, not a malformed/wrong-key claim.
            other => BackupError::RestoreFailed(other.to_string()),
        },
        // A typical SDK error (network / server) during restore.
        other => BackupError::RestoreFailed(other.to_string()),
    }
}

/// Per-account backup-status producer (Story 3.3). Emits the current mapped
/// [`BackupStatus`] as an initial snapshot, then a batch on every
/// `recovery().state_stream()` change, deduping consecutive-equal statuses (the
/// snapshot-then-diff contract, AD-8). Stops when the sink reports the channel is
/// closed or the state stream ends.
///
/// Reads only the SDK recovery state — no recovery key, secret-storage key, or
/// backup material is ever touched here (NFR-9, AD-1).
pub async fn run_status_producer(client: Client, sink: BackupSink, account_id: &str) {
    let recovery = client.encryption().recovery();
    let mut states = recovery.state_stream();

    // `state_stream()` emits the current state first, so the initial snapshot
    // arrives as the first item of the loop — no separate seed read is needed.
    let mut last: Option<BackupStatus> = None;
    while let Some(state) = states.next().await {
        let status = map_recovery_state(&state);
        if Some(status) == last {
            continue;
        }
        last = Some(status);
        if !(sink)(status) {
            tracing::info!(account_id = %account_id, "backup status channel closed, stopping producer");
            return;
        }
    }
    tracing::info!(account_id = %account_id, "backup status stream ended");
}

/// How an account's client treats its key backup: a message nobody here can read has
/// its key fetched from there, one by one as they are met. The SDK by itself fetches
/// none, and all of them at once is more than a server answers for an old account.
pub(crate) fn settings() -> EncryptionSettings {
    EncryptionSettings {
        backup_download_strategy: BackupDownloadStrategy::AfterDecryptionFailure,
        ..EncryptionSettings::default()
    }
}

/// The longest a sign-out waits for [`last_keys`].
const LAST_KEYS: Duration = Duration::from_secs(5);

/// Give the backup the keys it does not have yet, before a sign-out deletes them
/// here. The SDK sends them on when a sync brings something for the encryption, so the
/// key of what the person said last may be on this device alone. Best effort and
/// bounded: signing out works without a server too.
pub(crate) async fn last_keys(client: &Client, account_id: &str) {
    let backups = client.encryption().backups();
    if !backups.are_enabled().await {
        return;
    }
    let sent = tokio::time::timeout(LAST_KEYS, backups.wait_for_steady_state()).await;
    if !matches!(sent, Ok(Ok(()))) {
        tracing::warn!(account_id = %account_id, "the last keys did not reach the backup before the sign-out");
    }
}

/// Enable server-side key backup + secret storage, returning the base58 recovery
/// key *once* (Story 3.3, FR-14). This is the deliberate boundary exception: the
/// returned key is meant for the human to save and is shown once in `mono`.
///
/// Does NOT chain `.wait_for_backups_to_upload()` — the key is returned promptly
/// and the status stream reflects the upload progress. A race with an existing
/// server backup surfaces as a *named* [`BackupError::AlreadyExistsOnServer`]
/// (the modal then offers restore); any other failure is
/// [`BackupError::Action`]. The recovery key is NEVER logged.
///
/// An account nobody signed in to elsewhere has no signing identity yet, and
/// without one its backup would stay `Incomplete`, asking for a recovery key that
/// does not help. So it gets one first; an account that has one keeps it.
pub async fn enable(client: &Client) -> Result<String, CoreError> {
    let encryption = client.encryption();
    if let Err(error) = encryption.bootstrap_cross_signing_if_needed(None).await {
        // A server may want the password again for it: the backup is made as before.
        tracing::warn!(%error, "the account has no signing identity, and none could be made");
    }
    match encryption.recovery().enable().await {
        Ok(recovery_key) => {
            tracing::info!("key backup enabled; recovery key returned to be shown once");
            Ok(recovery_key)
        }
        // Map the existing-backup race to a named state before any generic
        // mapping so the modal can offer restore instead of a generic failure.
        Err(RecoveryError::BackupExistsOnServer) => Err(BackupError::AlreadyExistsOnServer.into()),
        Err(other) => Err(BackupError::Action(other.to_string()).into()),
    }
}

/// Restore from server-side key backup with a base58 recovery key (Story 3.3,
/// FR-14). `recovery().recover(key)` opens the secret store, imports secrets, and
/// the SDK downloads room keys afterward, as [`settings`] has it — so 3.1's
/// encryption-status + timeline streams re-render previously-undecryptable rows
/// with no extra code here (do NOT call `download_room_keys`).
///
/// Invalid keys are mapped to *named* errors via [`map_recover_error`]: a
/// malformed key and a well-formed-but-wrong key are distinct. The recovery key
/// is NEVER logged.
///
/// The account's own identity is verified by this only where its private key came with
/// the secrets, which the server keeps and may leave out: one of the server's own making
/// would else be taken for the person's (RUSTSEC-2026-0702). The SDK sees to it since
/// 0.20.1. keeper cannot take such a mark back, so it looks, and does not call that
/// restored.
pub async fn restore(client: &Client, recovery_key: &str) -> Result<(), CoreError> {
    let before = is_own_identity_verified(client).await;
    let restored = client.encryption().recovery().recover(recovery_key).await;
    if !before && is_own_identity_verified(client).await {
        let held = client.encryption().cross_signing_status().await;
        if !held.is_some_and(|held| held.has_master) {
            tracing::error!("an identity was verified whose private key did not come");
            let why = "the server did not give the key that proves the account's identity is yours";
            return Err(BackupError::RestoreFailed(why.to_owned()).into());
        }
    }
    match restored {
        Ok(()) => {
            tracing::info!("restored secrets from key backup; room keys downloading");
            Ok(())
        }
        Err(err) => Err(map_recover_error(&err).into()),
    }
}

async fn is_own_identity_verified(client: &Client) -> bool {
    let Some(me) = client.user_id() else {
        return false;
    };
    let identity = client.encryption().get_user_identity(me).await;
    matches!(identity, Ok(Some(identity)) if identity.is_verified())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use serde_json::{json, Value};

    use matrix_sdk::config::SyncSettings;
    use matrix_sdk::ruma::events::room::message::RoomMessageEventContent;

    use super::*;
    use crate::account::tests::homeserver::{
        message, restore as sign_in, room_state, state, sync, BEN, ME,
    };
    use crate::testing::{self, Reply};

    /// A message of a room, sealed with a key that this device does not have.
    fn sealed() -> Value {
        let cipher = "AwgAEpAB1Rfp2Pi5Ph5C0TcRqL15PLXUDVBBh5EPB+KwjALg8EzkL+7yNTrIhTGIhrEp3aiQ7FU/vuwPTjhbzqTuBlWOPYSVlLheuNW/4nxPCa6u/HdczcuO4MIhVNO9Az0ne2XJkqI20nFeHmdE+ZR/pg6NiazgRzwJ79hCH1AkiU+X+oN8sYeNgQOlRByMMHtBrsd0UCVZIrxvvXzoJarQFe+LPKSAmna1AIa9uxaOWzfpDeUDi7TiDsYqR4Yfkm2xDtCL6z5mdDf9sbCoVbrcUS+U7rrwwjjaPxoI";
        let content = json!({
            "algorithm": "m.megolm.v1.aes-sha2", "ciphertext": cipher,
            "session_id": "5CYslBEOY/YNiAoiWFvwlmw8AooGo/YlXC9x6KU6yuk",
        });
        let mut event = message(BEN, content, 10);
        event["type"] = json!("m.room.encrypted");
        event
    }

    /// A server that keeps an account's data and one identity for it, `held` from
    /// the start when given, and no backup yet. Its one room is encrypted and holds
    /// [`sealed`].
    fn server(held: Option<Value>) -> testing::Fake {
        server_with(held, HashMap::new())
    }

    /// [`server`], which holds the account data `data` from the start.
    fn server_with(held: Option<Value>, data: HashMap<String, String>) -> testing::Fake {
        let data = Mutex::new(data);
        let identity = Mutex::new(held);
        let backup: Mutex<Option<Value>> = Mutex::default();
        let ok = |body: Value| Reply::json(200, &body.to_string());
        testing::serve(move |seen| {
            let path = seen.path.as_str();
            let kind = path.split_once("/account_data/").map(|(_, kind)| kind);
            match (seen.method.as_str(), kind) {
                ("PUT", Some(kind)) => {
                    let mut data = data.lock().expect("data");
                    data.insert(kind.to_owned(), seen.body.clone());
                    return ok(json!({}));
                }
                ("GET", Some(kind)) => {
                    if let Some(said) = data.lock().expect("data").get(kind) {
                        return Reply::json(200, said);
                    }
                }
                ("GET", None) if path.ends_with("/versions") => {
                    return ok(json!({ "versions": ["v1.11"] }));
                }
                ("POST", None) if path.ends_with("/room_keys/version") => {
                    *backup.lock().expect("backup") = Some(seen.json());
                    return ok(json!({ "version": "1" }));
                }
                ("GET", None) if path.ends_with("/room_keys/version") => {
                    if let Some(held) = &*backup.lock().expect("backup") {
                        let mut said = held.clone();
                        said["version"] = json!("1");
                        said["count"] = json!(0);
                        said["etag"] = json!("0");
                        return ok(said);
                    }
                }
                ("GET", None) if path.ends_with("/sync") => {
                    let mut held = room_state(BEN);
                    let sealing = json!({ "algorithm": "m.megolm.v1.aes-sha2" });
                    held.push(state("m.room.encryption", "", BEN, sealing, 5));
                    return ok(sync(1, "!r:h", held, vec![sealed()], false));
                }
                ("GET", None) if path.ends_with("/members") => {
                    let people = room_state(BEN).split_off(1);
                    return ok(json!({ "chunk": people }));
                }
                ("PUT", None) if path.contains("/send/") => {
                    return ok(json!({ "event_id": "$sent:h" }));
                }
                ("PUT", None) if path.ends_with("/room_keys/keys") => {
                    return ok(json!({ "count": 1, "etag": "1" }));
                }
                ("POST", None) if path.ends_with("/keys/upload") => {
                    return ok(json!({ "one_time_key_counts": { "signed_curve25519": 50 } }));
                }
                ("POST", None) if path.ends_with("/keys/device_signing/upload") => {
                    *identity.lock().expect("identity") = Some(seen.json());
                    return ok(json!({}));
                }
                ("POST", None) if path.ends_with("/keys/signatures/upload") => {
                    return ok(json!({ "failures": {} }));
                }
                ("POST", None) if path.ends_with("/keys/query") => {
                    let mut said = json!({ "device_keys": {}, "failures": {} });
                    if let Some(held) = &*identity.lock().expect("identity") {
                        for one in ["master_key", "self_signing_key", "user_signing_key"] {
                            said[format!("{one}s")] = json!({ ME: held[one] });
                        }
                    }
                    return ok(said);
                }
                _ => {}
            }
            Reply::json(404, r#"{"errcode":"M_NOT_FOUND","error":"no"}"#)
        })
    }

    async fn signed_in(server: &testing::Fake) -> Client {
        let client = Client::builder()
            .homeserver_url(&server.base)
            .with_encryption_settings(settings())
            .build()
            .await
            .expect("client");
        sign_in(&client).await;
        client
    }

    fn uploaded(server: &testing::Fake) -> Vec<testing::Seen> {
        let mut seen = server.requests();
        seen.retain(|seen| seen.path.ends_with("/keys/device_signing/upload"));
        seen
    }

    /// A new account gets the identity its backup needs, so the backup is whole and
    /// nobody asks for the recovery key that was given a moment before.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_accounts_backup_is_whole_at_once() {
        let server = server(None);
        let client = signed_in(&server).await;
        enable(&client).await.expect("enabled");
        assert_eq!(uploaded(&server).len(), 1);
        let state = client.encryption().recovery().state();
        assert_eq!(map_recovery_state(&state), BackupStatus::Enabled);
    }

    /// The recovery key opens what was said before: the key of a message this device
    /// cannot read is asked of the backup, though it came before the backup was open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_restored_backup_is_asked_for_the_keys_of_old_messages() {
        let server = server(None);
        let key = enable(&signed_in(&server).await).await.expect("enabled");

        let client = signed_in(&server).await;
        let settings = SyncSettings::default().timeout(Duration::ZERO);
        client.sync_once(settings).await.expect("sync");
        let room = client.joined_rooms().remove(0);
        let (_cache, _handles) = crate::timeline::room_cache(&room)
            .await
            .expect("the room's");
        let asked = || {
            let seen = server.requests();
            seen.iter()
                .any(|seen| seen.path.contains("/room_keys/keys/"))
        };
        assert!(!asked(), "no backup is open yet");

        restore(&client, &key).await.expect("restored");
        let deadline = std::time::Instant::now() + Duration::from_secs(15);
        while !asked() {
            assert!(std::time::Instant::now() < deadline, "no key was asked for");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// What the person said last is sealed with a key only this device has; it is in
    /// the backup before the account is signed out.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_key_of_the_last_message_reaches_the_backup() {
        let server = server(None);
        let client = signed_in(&server).await;
        last_keys(&client, "acct").await;
        enable(&client).await.expect("enabled");
        let settings = SyncSettings::default().timeout(Duration::ZERO);
        client.sync_once(settings).await.expect("sync");
        let room = client.joined_rooms().remove(0);
        let last = RoomMessageEventContent::text_plain("goodbye");
        room.send(last).await.expect("sent");
        let kept = || {
            let mut seen = server.requests();
            seen.retain(|seen| seen.method == "PUT" && seen.path.ends_with("/room_keys/keys"));
            seen.iter()
                .any(|seen| seen.json()["rooms"]["!r:h"].is_object())
        };
        assert!(!kept(), "nothing had it sent on yet");
        last_keys(&client, "acct").await;
        assert!(kept());
    }

    /// An account that has an identity, made by another device of the person's,
    /// is not given a second one: that would undo the first everywhere.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_account_with_an_identity_keeps_it() {
        let first = server(None);
        let elsewhere = signed_in(&first).await;
        enable(&elsewhere).await.expect("enabled");
        let identity = uploaded(&first)[0].json();

        let server = server(Some(identity));
        let client = signed_in(&server).await;
        enable(&client).await.expect("enabled");
        assert_eq!(uploaded(&server).len(), 0);
        let state = client.encryption().recovery().state();
        assert_eq!(map_recovery_state(&state), BackupStatus::Incomplete);
    }

    /// The account data a server was given: the secrets, sealed with the recovery key.
    fn given(server: &testing::Fake) -> HashMap<String, String> {
        let seen = server.requests();
        let put = seen.iter().filter(|seen| seen.method == "PUT");
        put.filter_map(|seen| {
            let (_, kind) = seen.path.split_once("/account_data/")?;
            Some((kind.to_owned(), seen.body.clone()))
        })
        .collect()
    }

    /// A server that wants its own identity taken for the person's as they enter their
    /// recovery key (RUSTSEC-2026-0699, 0702): it leaves out of what it holds the
    /// private keys it cannot forge, or shows another identity beside them. None of it
    /// is verified; the person's own, whose private key came, is.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_recovery_key_verifies_no_identity_but_the_persons_own() {
        let first = server(None);
        let key = enable(&signed_in(&first).await).await.expect("enabled");
        let (own, secrets) = (uploaded(&first)[0].json(), given(&first));
        assert!(
            secrets.contains_key("m.cross_signing.master"),
            "{secrets:?}"
        );
        let another = server(None);
        enable(&signed_in(&another).await).await.expect("enabled");
        let forged = uploaded(&another)[0].json();

        let master = ["m.cross_signing.master"].as_slice();
        let all = &[
            "m.cross_signing.master",
            "m.cross_signing.self_signing",
            "m.cross_signing.user_signing",
        ][..];
        let none = [].as_slice();
        for (what, shown, left_out, verified) in [
            ("an honest one", &own, none, true),
            ("no master key", &own, master, false),
            ("no private key", &own, all, false),
            ("its own identity", &forged, none, false),
            (
                "its own identity, and no master key",
                &forged,
                master,
                false,
            ),
            ("its own identity, and no private key", &forged, all, false),
        ] {
            let mut data = secrets.clone();
            data.retain(|kind, _| !left_out.contains(&kind.as_str()));
            let server = server_with(Some(shown.clone()), data);
            let client = signed_in(&server).await;
            let restored = restore(&client, &key).await;
            assert_eq!(is_own_identity_verified(&client).await, verified, "{what}");
            // Nor is this device, which would be signed by such an identity.
            let state = client.encryption().verification_state().get();
            let all = matrix_sdk::encryption::VerificationState::Verified;
            assert!(verified || state != all, "{what}: {restored:?}");
        }
    }

    #[test]
    fn map_recovery_state_covers_all_variants() {
        assert_eq!(
            map_recovery_state(&RecoveryState::Unknown),
            BackupStatus::Unknown
        );
        assert_eq!(
            map_recovery_state(&RecoveryState::Enabled),
            BackupStatus::Enabled
        );
        assert_eq!(
            map_recovery_state(&RecoveryState::Disabled),
            BackupStatus::Disabled
        );
        assert_eq!(
            map_recovery_state(&RecoveryState::Incomplete),
            BackupStatus::Incomplete
        );
    }

    #[test]
    fn map_recover_error_maps_backup_exists_to_named() {
        // The only `RecoveryError` variant unit-constructible without SDK-private
        // payloads is the fieldless `BackupExistsOnServer`; it must map to the
        // named `AlreadyExistsOnServer`, never a generic failure.
        assert!(matches!(
            map_recover_error(&RecoveryError::BackupExistsOnServer),
            BackupError::AlreadyExistsOnServer
        ));
    }

    // The malformed-vs-wrong-key split (`SecretStorageError::SecretStorageKey`
    // → `MalformedRecoveryKey` and `Decryption(Mac)` → `IncorrectRecoveryKey`)
    // cannot be exercised in a unit test here: `DecodeError` and `MacError` are
    // re-exported from `matrix_sdk_base::crypto::secret_storage` with no public
    // constructor (like Story 3.2's `CancelInfo`). Those two arms are covered by
    // the spec's manual second-session restore check (paste a malformed key and a
    // well-formed-but-wrong key and confirm each shows its own named inline error);
    // the mapping code above wires each variant to its distinct `BackupError`.
}
