//! Forge keychain items and per-item refresh locking used exclusively by
//! `keeper-oidc` (AD-310, AD-312).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use keeper_core::org_account::descriptor::{AccountDescriptor, ForgeOauth, RepoAuthConfig};
use keeper_core::org_account::session::Binding;
use keeper_core::org_account::AccountError;
use keeper_core::platform::Platform;
use serde::{Deserialize, Serialize};

/// The `account/<id>/forge` keychain item (`oauth` mode only).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct StoredForge {
    pub binding: Binding,
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_ms: Option<i64>,
    pub login: String,
    /// The OAuth application this device registered on the forge for itself,
    /// whose client the tokens above were issued to and are refreshed with.
    /// `None`: the descriptor's shared client — an item from before
    /// per-device applications, or a forge that would not register one.
    #[serde(default)]
    pub device_app: Option<DeviceApp>,
}

impl StoredForge {
    /// The client these tokens belong to: a refresh under any other client
    /// is refused by the forge.
    pub(crate) fn client_id<'a>(&'a self, forge: &'a ForgeOauth) -> &'a str {
        self.device_app
            .as_ref()
            .map_or(forge.client_id.as_str(), |app| app.client_id.as_str())
    }
}

/// A forge OAuth application one device registered for itself (Forgejo and
/// Gitea keep one grant per person *and application*, so each device needs
/// its own application to hold a refresh token another device's sign-in does
/// not kill). A public client: it has no secret keeper keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeviceApp {
    /// The forge's id, for deleting it at sign-out.
    pub id: i64,
    pub client_id: String,
    /// What the person sees in the forge's list of applications.
    pub name: String,
}

pub(crate) fn forge_key(account_id: &str) -> String {
    format!("account/{account_id}/forge")
}

fn keychain_error(error: keeper_core::error::CoreError) -> AccountError {
    AccountError::Internal(format!("The keychain could not be used: {error}"))
}

pub(crate) fn load_forge(
    platform: &dyn Platform,
    account_id: &str,
) -> Result<Option<StoredForge>, AccountError> {
    let Some(raw) = platform
        .keychain_get(&forge_key(account_id))
        .map_err(keychain_error)?
    else {
        return Ok(None);
    };
    serde_json::from_str(&raw).map(Some).map_err(|_| {
        AccountError::NeedsSignIn("Sign in again to keep your settings in sync.".to_owned())
    })
}

pub(crate) fn store_forge(
    platform: &dyn Platform,
    account_id: &str,
    forge: &StoredForge,
) -> Result<(), AccountError> {
    let raw = serde_json::to_string(forge)
        .map_err(|e| AccountError::Internal(format!("could not encode the session: {e}")))?;
    platform
        .keychain_set(&forge_key(account_id), &raw)
        .map_err(keychain_error)
}

/// The forge item, when it was issued under `d`'s forge and repository.
pub(crate) fn load_bound_forge(
    platform: &dyn Platform,
    d: &AccountDescriptor,
) -> Result<Option<StoredForge>, AccountError> {
    let RepoAuthConfig::Oauth(forge) = &d.config.auth else {
        return Ok(None);
    };
    let key = forge_key(&d.id);
    let expected = Binding::forge(d, forge);
    match load_forge(platform, &d.id)? {
        Some(item) if item.binding != expected => {
            tracing::warn!(item = %key, "keychain item belongs to another sign-in setup; deleted");
            platform.keychain_delete(&key).map_err(keychain_error)?;
            Err(AccountError::NeedsSignIn(
                "Reconnect the repository.".to_owned(),
            ))
        }
        other => Ok(other),
    }
}

/// The per-keychain-item refresh lock.
///
/// Refresh tokens rotate on every provider keeper targets, and a rotated
/// token replayed is a dead grant (authentik logs it as suspicious). Two
/// concurrent refreshes of one item would therefore sign the person out, so
/// every refresh of one item runs under this lock and re-reads the keychain
/// once it holds it — the second caller finds the first caller's token.
pub(crate) fn refresh_lock(item_key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: LazyLock<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> =
        LazyLock::new(Default::default);
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    Arc::clone(locks.entry(item_key.to_owned()).or_default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_core::org_account::descriptor;

    /// A forge item written before per-device applications reads on, and
    /// is refreshed under the descriptor's shared client.
    #[test]
    fn a_forge_item_from_before_device_apps_uses_the_shared_client() {
        let d = descriptor::parse_json(
            r#"{"version":1,"id":"acme","name":"Acme",
                "auth":{"issuer":"https://id.acme.dev","client_id":"keeper"},
                "config":{"url":"https://git.acme.dev/c.git","api_base":"https://git.acme.dev/api/v1",
                           "auth":{"mode":"oauth","client_id":"shared","scope":"openid profile",
                                   "authorize_url":"https://git.acme.dev/login/oauth/authorize",
                                   "token_url":"https://git.acme.dev/login/oauth/access_token"}}}"#,
        )
        .expect("a valid oauth descriptor");
        let RepoAuthConfig::Oauth(forge) = &d.config.auth else {
            panic!("an oauth descriptor");
        };
        let old = serde_json::json!({
            "binding": Binding::forge(&d, forge),
            "access_token": "a",
            "refresh_token": "r",
            "expires_ms": null,
            "login": "alice",
        });
        let item: StoredForge = serde_json::from_value(old).expect("an old item reads");
        assert!(item.device_app.is_none());
        assert_eq!(item.client_id(forge), "shared");

        let mut mine = item.clone();
        mine.device_app = Some(DeviceApp {
            id: 7,
            client_id: "device-7".to_owned(),
            name: "keeper (laptop, 2026-10-18)".to_owned(),
        });
        assert_eq!(mine.client_id(forge), "device-7");
    }
}
