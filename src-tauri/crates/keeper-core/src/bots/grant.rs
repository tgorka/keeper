//! Grants — keeper-core's store-backed [`check`] door over [`keeper_agents::bots::grant`].

pub use keeper_agents::bots::grant::*;

use super::store;
use crate::error::CoreError;

/// The per-call door: re-read the store and decide (Story 61.10, FR-386,
/// AD-158).
///
/// **This function re-reads `keeper.db` on every call, and that is the whole
/// point.** A grant set cached in a struct that outlives one tool call is an
/// unrevocable grant: the pane would keep writing under a permission the user
/// removed two calls ago, and "revoke" would be a button that lies. The cost is
/// one indexed `SELECT` over a table with a handful of rows, against a WAL
/// database the same conversation is already writing audit rows to.
///
/// A target that no live grant covers, but a **revoked** grant would have,
/// reports [`DENY_REVOKED`] instead of [`DENY_NO_GRANT`] — because those are
/// different facts, and the one a person needs to hear is that the permission
/// they removed is the reason this stopped working.
pub fn check(
    data_dir: &std::path::Path,
    provider_id: &str,
    bot_id: Option<&str>,
    target: &ToolTarget,
    effect: Effect,
) -> Result<GrantVerdict, CoreError> {
    let listing = store::list_grants_for_bot(data_dir, provider_id, bot_id)?;
    let verdict = decide(&listing.live, target, effect);
    if let GrantVerdict::Deny { reason } = &verdict {
        if reason == DENY_NO_GRANT
            && listing
                .revoked
                .iter()
                .any(|grant| grant.scope.covers(target))
        {
            return Ok(GrantVerdict::Deny {
                reason: DENY_REVOKED.to_owned(),
            });
        }
    }
    Ok(verdict)
}
