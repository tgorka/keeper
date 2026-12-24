//! Account-backed model-provider credential resolution (Epic 82, AD-315).
//!
//! Kept in `keeper-oidc` so `keeper-core`'s provider metadata and keychain
//! store do not depend on the OIDC client.

use keeper_core::error::CoreError;
use keeper_core::org_account::descriptor::AccountDescriptor;
use keeper_core::org_account::AccountError;
use keeper_core::platform::Platform;

/// The bearer token for `provider_id`, honouring the provider's credential
/// source (Epic 82, AD-315).
///
/// `account` is the shell's in-memory view of the configured account. With
/// none, this is exactly [`keeper_core::providers::resolve_token`]: no
/// registry row is read, so an install without an account pays nothing and
/// cannot fail on the database. A provider opted into *this* account
/// (`bots.provider_credential_source.<id> = account:<account id>`) sends the
/// account's access token — refreshed as needed, never stored under the
/// provider — and fails with the account's own error when it cannot give one,
/// so the caller can say "Sign in again" rather than "the token went missing".
pub async fn resolve_credential(
    platform: &dyn Platform,
    http: &reqwest::Client,
    account: Option<&AccountDescriptor>,
    provider_id: &str,
) -> Result<Option<String>, AccountError> {
    resolve_credential_with(platform, http, account, provider_id, || {
        keeper_core::providers::resolve_token(platform, provider_id)
    })
    .await
}

/// The bearer token for `(provider_id, bot)`, honouring the provider's
/// credential source (Epic 82, AD-315).
pub async fn resolve_bot_credential(
    platform: &dyn Platform,
    http: &reqwest::Client,
    account: Option<&AccountDescriptor>,
    provider_id: &str,
    bot: Option<&str>,
) -> Result<Option<String>, AccountError> {
    resolve_credential_with(platform, http, account, provider_id, || {
        keeper_core::bots::resolve_token(platform, provider_id, bot)
    })
    .await
}

/// [`resolve_credential`] with the keychain read supplied by the caller — the
/// one place the account-or-keychain decision is made, whichever key the
/// keychain half reads.
async fn resolve_credential_with(
    platform: &dyn Platform,
    http: &reqwest::Client,
    account: Option<&AccountDescriptor>,
    provider_id: &str,
    keychain: impl FnOnce() -> Result<Option<String>, CoreError>,
) -> Result<Option<String>, AccountError> {
    let internal = |e: CoreError| AccountError::Internal(e.to_string());
    let Some(account) = account else {
        return keychain().map_err(internal);
    };
    let data_dir = platform.data_dir().map_err(internal)?;
    let source = keeper_core::registry::get_bots_provider_credential_source(
        &data_dir,
        provider_id,
        Some(&account.id),
    )
    .map_err(internal)?;
    if source.as_deref() != Some("account") {
        return keychain().map_err(internal);
    }
    crate::oidc::access_token(platform, http, account)
        .await
        .map(Some)
}
