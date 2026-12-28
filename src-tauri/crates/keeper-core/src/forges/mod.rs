//! Forge sources ([`source`]), stored session tokens ([`tokens`]), and
//! remote matching ([`mark`]).

pub mod mark;
pub mod source;
pub mod tokens;

#[cfg(test)]
pub(crate) mod testing;

pub use source::{
    credential_for, find, forge_credential_id, remote_on_source, sources, ForgeKind, ForgeSource,
    TokenVia, ACCOUNT_FORGE_ID, BUILTIN_GITHUB_CLIENT_ID, GITHUB_ID,
};
pub use tokens::{token_origins, token_origins_readonly, ForgeError};

/// The host of `url`, or the text itself when it has none.
pub(crate) fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_else(|| url.to_owned())
}
