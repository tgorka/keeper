//! What `keeper-cli serve` needs before checking its reach list: the person's
//! domains kept from `GET /databases` and each listed domain's `dir` unit.

use std::path::Path;
use std::time::Duration;

use keeper_accounts::DomainsState;
use keeper_accounts_api::discovery::Discovery;
use keeper_graph::wire_host::{eligibility, HeldDomain, Ineligible};
use keeper_ports::server::ServerUrl;
use keeper_ports::{LinkState, ReplicaError, Source, Unit, CREDENTIAL_REFUSED};
use keeper_replica::transfer::discovery_body;
use keeper_runtime::system_now_ms;
use keeper_runtime_api::DomainRef;
use tokio::time::{timeout, Instant};

/// How long `serve` waits at start for a listed domain's directory to reach this device.
pub(crate) const DIRECTORY_WAIT: Duration = Duration::from_secs(30);
/// How often `serve` asks the server again for the person's domains (keeper-core's REDISCOVERY).
pub(crate) const REDISCOVERY: Duration = Duration::from_secs(30);
/// HTTP timeout for `GET /databases`.
const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(30);

/// Why the server's list of domains was not kept.
#[derive(Debug)]
pub(crate) struct Undiscovered {
    /// The server refused the credential: it no longer knows this device.
    pub(crate) removed: bool,
    pub(crate) sentence: String,
}

impl From<String> for Undiscovered {
    fn from(sentence: String) -> Self {
        Self {
            removed: false,
            sentence,
        }
    }
}

impl From<ReplicaError> for Undiscovered {
    fn from(error: ReplicaError) -> Self {
        Self {
            removed: matches!(&error, ReplicaError::Remote { code, .. } if code == CREDENTIAL_REFUSED),
            sentence: error.to_string(),
        }
    }
}

/// Ask `GET <url>/databases` with `token` (`keeper_replica::transfer::discovery_body`, 30 s timeout),
/// parse it as `keeper_accounts_api::discovery::Discovery`, fold `discovery.databases` into the view
/// kept for `url` under `state` (existing view via `keeper_accounts::read_kept_view`, else default;
/// `view.discovered(&entries, now_ms)`, `view.state = DomainsState::Current`) and keep it with
/// `keeper_accounts::keep_view`. Blocking (`ureq`). On an error the kept view is untouched.
pub(crate) fn keep_discovered(state: &Path, url: &str, token: &str) -> Result<(), Undiscovered> {
    let server = match ServerUrl::parse(url) {
        Ok(Some(server)) => server,
        Ok(None) => {
            return Err(format!("{url:?} is not an agents server address keeper contacts").into())
        }
        Err(refusal) => return Err(refusal.to_string().into()),
    };
    let body = discovery_body(server.as_str(), token, DISCOVERY_TIMEOUT)?;
    let discovery: Discovery = serde_json::from_value(body)
        .map_err(|err| format!("the server's domain list could not be read: {err}"))?;
    let mut view = keeper_accounts::read_kept_view(state, server.as_str()).unwrap_or_default();
    let now_ms = i64::try_from(system_now_ms()).unwrap_or(i64::MAX);
    view.discovered(&discovery.databases, now_ms);
    view.state = DomainsState::Current;
    keeper_accounts::keep_view(state, &server, &view)
        .map_err(|err| format!("could not write the kept domain view: {err}"))?;
    Ok(())
}

fn directory_settled(source: &Source) -> bool {
    if eligibility(source) != Err(Ineligible::NeverSynced) {
        return true;
    }
    matches!(
        source.replica.state().link,
        LinkState::Local | LinkState::Offline | LinkState::Refused | LinkState::Closed
    )
}

/// Subscribe the replica of each `held` domain that is in `listed` to `Unit::of("dir", database)`
/// (as keeper-core's app holds it) and wait, at most `wait` in total, until each such replica's
/// directory reached this device: `eligibility(source) != Err(Ineligible::NeverSynced)`, or its
/// link stopped trying (`replica.state().link` is `Local`, `Offline`, `Refused` or `Closed`).
/// Waits on `replica.watch()` changes (`tokio::time::timeout` on the remaining budget), never
/// busy-polls. A held domain not in `listed` is not touched.
pub(crate) async fn follow_directory(held: &[HeldDomain], listed: &[DomainRef], wait: Duration) {
    let mut waiting = Vec::new();
    for item in held {
        if !listed.contains(&item.domain) {
            continue;
        }
        let unit = Unit::of("dir", &item.source.database);
        if let Err(err) = item.source.replica.subscribe(unit) {
            tracing::warn!(
                database = %item.source.database,
                error = %err,
                "could not subscribe directory unit"
            );
            continue;
        }
        waiting.push(&item.source);
    }
    if waiting.is_empty() {
        return;
    }
    let deadline = Instant::now() + wait;
    for source in waiting {
        let mut rx = source.replica.watch();
        loop {
            if directory_settled(source) {
                break;
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if remaining.is_zero() {
                break;
            }
            match timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) | Err(_) => break,
            }
        }
    }
}

#[cfg(test)]
mod tests;
