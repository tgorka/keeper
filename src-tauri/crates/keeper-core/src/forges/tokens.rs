//! Stored forge session connections in the keychain.

use serde::{Deserialize, Serialize};

use super::source::{sources, ForgeSource, TokenVia, GITHUB_ID};
use crate::org_account::descriptor::AccountDescriptor;
use crate::org_account::session;
use crate::platform::Platform;

/// Why no token (or no listing): each a finished, secret-free sentence.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ForgeError {
    /// A device-flow source with no (or a dead) connection.
    #[error("Connect to see your repositories.")]
    NeedsConnect,
    /// The account's sign-in (or its forge leg) needs repeating.
    #[error("{0}")]
    NeedsSignIn(String),
    #[error("{0}")]
    Unreachable(String),
    /// The broker gives this person no GitHub access at all: an
    /// administrator's decision, not an outage, so no old list is shown.
    #[error("{0}")]
    NoAccess(String),
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Internal(String),
}

/// The `forge/<id>/<client id>/session` keychain item.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredForgeToken {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    /// When `access_token` stops working, ms since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_ms: Option<i64>,
    /// Empty until GitHub has said who is connected; the next listing asks.
    pub login: String,
    /// The OAuth client it was issued to; an item for another client is
    /// never used.
    pub client_id: String,
}

impl std::fmt::Debug for StoredForgeToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoredForgeToken")
            .field("login", &self.login)
            .field("expires_ms", &self.expires_ms)
            .finish_non_exhaustive()
    }
}

/// One item per source and OAuth client: keeper's own GitHub connection and
/// a descriptor's `github` entry with its own client never share one.
pub fn session_key(source_id: &str, client_id: &str) -> String {
    format!("forge/{source_id}/{client_id}/session")
}

/// Where a connection lived before items were kept per client. Never read;
/// Disconnect removes it.
fn legacy_session_key(source_id: &str) -> String {
    format!("forge/{source_id}/session")
}

fn keychain_error(error: crate::error::CoreError) -> ForgeError {
    ForgeError::Internal(crate::error::secret_store_sentence(&error))
}

/// The device-flow connection for `source` and its client. Reading never
/// deletes: an item keeper cannot use reads as none and stays until
/// Disconnect.
pub fn load_session(
    platform: &dyn Platform,
    source: &ForgeSource,
) -> Result<Option<StoredForgeToken>, ForgeError> {
    let Some(client_id) = source.client_id.as_deref() else {
        return Ok(None);
    };
    let key = session_key(&source.id, client_id);
    let Some(raw) = platform.keychain_get(&key).map_err(keychain_error)? else {
        return Ok(None);
    };
    match serde_json::from_str::<StoredForgeToken>(&raw) {
        Ok(stored) if stored.client_id == client_id => Ok(Some(stored)),
        _ => {
            tracing::warn!(item = %key, "forge connection keeper cannot use; ignored");
            Ok(None)
        }
    }
}

/// Keep a connection under the client that issued it.
pub fn store_session(
    platform: &dyn Platform,
    source: &ForgeSource,
    token: &StoredForgeToken,
) -> Result<(), ForgeError> {
    let raw = serde_json::to_string(token)
        .map_err(|e| ForgeError::Internal(format!("could not encode the connection: {e}")))?;
    platform
        .keychain_set(&session_key(&source.id, &token.client_id), &raw)
        .map_err(keychain_error)?;
    Ok(())
}

/// Whether this device holds a connection `source` can use, without the
/// network.
pub fn has_connection(platform: &dyn Platform, source: &ForgeSource) -> bool {
    matches!(load_session(platform, source), Ok(Some(_)))
}

/// Disconnect: delete the keychain item. GitHub has no revocation keeper can
/// call without a client secret; the sheet links to its settings instead.
pub fn forge_disconnect(platform: &dyn Platform, source: &ForgeSource) -> Result<(), ForgeError> {
    let legacy = platform.keychain_delete(&legacy_session_key(&source.id));
    if let Some(client_id) = source.client_id.as_deref() {
        platform
            .keychain_delete(&session_key(&source.id, client_id))
            .map_err(keychain_error)?;
    }
    legacy.map_err(keychain_error)
}

/// Forget account: the connections of every source the descriptor names.
/// keeper's own GitHub connection stays until Disconnect.
pub fn forget_descriptor_sessions(platform: &dyn Platform, descriptor: &AccountDescriptor) {
    let builtin = super::BUILTIN_GITHUB_CLIENT_ID;
    for source in sources(Some(descriptor), builtin) {
        let keepers_own = source.id == GITHUB_ID && source.client_id.as_deref() == builtin;
        if source.via == TokenVia::AccountForge || keepers_own {
            continue;
        }
        if let Err(error) = forge_disconnect(platform, &source) {
            tracing::warn!(%error, source = %source.id, "could not delete a forge connection");
        }
    }
}

fn signed_in(platform: &dyn Platform, d: &AccountDescriptor) -> bool {
    matches!(session::identity(platform, d), Ok(Some(_)))
}

/// Whether this device can get a token from `source` without asking the
/// person anything: a device-flow connection exists, or the account (the
/// broker's or the forge's) is signed in.
pub fn can_get_token(
    platform: &dyn Platform,
    source: &ForgeSource,
    account: Option<&AccountDescriptor>,
) -> bool {
    match source.via {
        TokenVia::DeviceFlow => has_connection(platform, source),
        TokenVia::Broker => {
            account.is_some_and(|d| signed_in(platform, d))
                || (source.own_via() == Some(TokenVia::DeviceFlow)
                    && has_connection(platform, source))
        }
        TokenVia::AccountForge => {
            account.is_some_and(|d| signed_in(platform, d) && session::forge_connected(platform, d))
        }
    }
}

/// Read-only equivalent of [`load_session`] using
/// [`Platform::keychain_get_readonly`] so Linux never migrates or deletes
/// legacy keyutils items during read-only preview.
fn load_session_readonly(
    platform: &dyn Platform,
    source: &ForgeSource,
) -> Result<Option<StoredForgeToken>, ForgeError> {
    let Some(client_id) = source.client_id.as_deref() else {
        return Ok(None);
    };
    let key = session_key(&source.id, client_id);
    let Some(raw) = platform
        .keychain_get_readonly(&key)
        .map_err(keychain_error)?
    else {
        return Ok(None);
    };
    match serde_json::from_str::<StoredForgeToken>(&raw) {
        Ok(stored) if stored.client_id == client_id => Ok(Some(stored)),
        _ => Ok(None),
    }
}

fn has_connection_readonly(platform: &dyn Platform, source: &ForgeSource) -> bool {
    matches!(load_session_readonly(platform, source), Ok(Some(_)))
}

/// Read-only equivalent of [`can_get_token`]: never validates or mutates the
/// account session keychain item (uses caller-supplied in-memory
/// `account_signed_in` instead of calling `session::identity` / `session::bound`,
/// which can delete a mismatched keychain item) and uses
/// [`Platform::keychain_get_readonly`] (zero Linux Secret Service migration).
fn can_get_token_readonly(
    platform: &dyn Platform,
    source: &ForgeSource,
    account_signed_in: bool,
) -> bool {
    match source.via {
        TokenVia::DeviceFlow => has_connection_readonly(platform, source),
        TokenVia::Broker => {
            account_signed_in
                || (source.own_via() == Some(TokenVia::DeviceFlow)
                    && has_connection_readonly(platform, source))
        }
        TokenVia::AccountForge => false,
    }
}

/// Strictly read-only equivalent of [`token_origins`] for live settings preview
/// (Story S2): uses the caller's in-memory `account_signed_in` state and never
/// invokes `session::identity` or deletes any keychain item.
pub fn token_origins_readonly(
    platform: &dyn Platform,
    descriptor: Option<&AccountDescriptor>,
    account_signed_in: bool,
    builtin_github_client_id: Option<&str>,
) -> Vec<(String, String)> {
    sources(descriptor, builtin_github_client_id)
        .into_iter()
        .filter(|source| {
            source.via != TokenVia::AccountForge
                && can_get_token_readonly(platform, source, account_signed_in)
        })
        .filter_map(|source| {
            let origin = source.origin()?;
            Some((source.id, origin))
        })
        .collect()
}

/// `(source id, web_base origin)` of every source a pulled `forge:<id>` may
/// bind a drive to here (`settings_sync::Catalog::forge_origins`): one this
/// device can get a token from. A value naming any other stays unapplied,
/// so it never replaces a drive's working credential with one that fails.
pub fn token_origins(
    platform: &dyn Platform,
    descriptor: Option<&AccountDescriptor>,
    builtin_github_client_id: Option<&str>,
) -> Vec<(String, String)> {
    sources(descriptor, builtin_github_client_id)
        .into_iter()
        .filter(|source| {
            source.via != TokenVia::AccountForge && can_get_token(platform, source, descriptor)
        })
        .filter_map(|source| {
            let origin = source.origin()?;
            Some((source.id, origin))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::forges::testing;

    fn stored(expires_ms: Option<i64>, refresh: Option<&str>) -> StoredForgeToken {
        StoredForgeToken {
            access_token: "old".to_owned(),
            refresh_token: refresh.map(str::to_owned),
            expires_ms,
            login: "tg".to_owned(),
            client_id: "Iv1.c".to_owned(),
        }
    }

    #[test]
    fn only_sources_this_device_can_get_a_token_from_may_bind_a_pulled_drive() {
        let extra = r#", "github_broker": { "url": "https://b.acme.dev" },
            "forges": [ { "kind": "github", "id": "ghe", "web_base": "https://ghe.acme.dev",
                          "api_base": "https://ghe.acme.dev/api/v3", "client_id": "Iv1.ghe" } ]"#;
        let signed_in = testing::FakePlatform::default();
        let d = testing::signed_in_account(&signed_in, extra);
        let fresh = testing::FakePlatform::default();
        assert!(token_origins(&fresh, Some(&d), None).is_empty());
        let ghe = crate::forges::find(&sources(Some(&d), None), "ghe")
            .cloned()
            .expect("ghe");
        let token = StoredForgeToken {
            client_id: "Iv1.ghe".to_owned(),
            ..stored(None, None)
        };
        store_session(&fresh, &ghe, &token).expect("seed");
        assert_eq!(
            token_origins(&fresh, Some(&d), None),
            [("ghe".to_owned(), "https://ghe.acme.dev".to_owned())]
        );
        assert_eq!(
            token_origins(&signed_in, Some(&d), None),
            [("github".to_owned(), "https://github.com".to_owned())]
        );
    }

    #[test]
    fn token_origins_readonly_never_deletes_mismatched_keychain_session() {
        let extra = r#", "github_broker": { "url": "https://b.acme.dev" }"#;
        let platform = testing::FakePlatform::default();
        let d = testing::signed_in_account(&platform, extra);
        // Replace the stored session with a mismatched account_id/issuer that
        // `session::identity` -> `session::bound` would delete.
        let session_key = crate::org_account::session::session_key(&d.id);
        let mismatched = r#"{"account_id":"other-account","issuer":"https://other.example","sub":"u1","access_token":"tok"}"#;
        platform
            .keychain_set(&session_key, mismatched)
            .expect("seed mismatched");

        assert!(token_origins_readonly(&platform, Some(&d), false, None).is_empty());
        assert_eq!(
            token_origins_readonly(&platform, Some(&d), true, None),
            [("github".to_owned(), "https://github.com".to_owned())]
        );
        assert_eq!(
            platform
                .keychain_get(&session_key)
                .expect("read keychain")
                .as_deref(),
            Some(mismatched),
            "token_origins_readonly must never delete or mutate keychain sessions"
        );
    }

    #[test]
    fn token_origins_readonly_uses_only_keychain_get_readonly() {
        use std::path::{Path, PathBuf};

        struct StrictlyReadOnlyPlatform {
            inner: testing::FakePlatform,
        }

        impl Platform for StrictlyReadOnlyPlatform {
            fn data_dir(&self) -> Result<PathBuf, crate::error::CoreError> {
                self.inner.data_dir()
            }
            fn keychain_set(&self, _: &str, _: &str) -> Result<(), crate::error::CoreError> {
                panic!("keychain_set must never be called by token_origins_readonly");
            }
            fn keychain_get(&self, _: &str) -> Result<Option<String>, crate::error::CoreError> {
                panic!("mutating keychain_get must never be called by token_origins_readonly");
            }
            fn keychain_get_readonly(
                &self,
                key: &str,
            ) -> Result<Option<String>, crate::error::CoreError> {
                self.inner.keychain_get(key)
            }
            fn keychain_delete(&self, _: &str) -> Result<(), crate::error::CoreError> {
                panic!("keychain_delete must never be called by token_origins_readonly");
            }
            fn open_url(&self, url: &str) -> Result<(), crate::error::CoreError> {
                self.inner.open_url(url)
            }
            fn notify(
                &self,
                title: &str,
                body: &str,
                target: &crate::vm::NotifyTarget,
            ) -> Result<(), crate::error::CoreError> {
                self.inner.notify(title, body, target)
            }
            fn sidecar_path(&self, name: &str) -> Result<PathBuf, crate::error::CoreError> {
                self.inner.sidecar_path(name)
            }
            fn exclude_from_backup(&self, path: &Path) -> Result<(), crate::error::CoreError> {
                self.inner.exclude_from_backup(path)
            }
            fn set_badge_count(&self, count: Option<u32>) -> Result<(), crate::error::CoreError> {
                self.inner.set_badge_count(count)
            }
        }

        let extra = r#", "forges": [ { "kind": "github", "id": "ghe",
            "web_base": "https://ghe.acme.dev",
            "api_base": "https://ghe.acme.dev/api/v3",
            "client_id": "Iv1.ghe" } ]"#;
        let inner = testing::FakePlatform::default();
        let d = testing::signed_in_account(&inner, extra);
        let ghe = crate::forges::find(&sources(Some(&d), None), "ghe")
            .cloned()
            .expect("ghe");
        let token = StoredForgeToken {
            client_id: "Iv1.ghe".to_owned(),
            ..stored(None, None)
        };
        store_session(&inner, &ghe, &token).expect("seed ghe token");

        let strict = StrictlyReadOnlyPlatform { inner };
        assert_eq!(
            token_origins_readonly(&strict, Some(&d), false, None),
            [("ghe".to_owned(), "https://ghe.acme.dev".to_owned())]
        );
    }
}
