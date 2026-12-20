//! The built-in `link` module (KD/AD-8): `link.resolve` turns a `keeper://`
//! link into the target it addresses, read from the runtime's own state
//! beside `app` — the bound domains (`AppInfo::domains`) — through the same
//! slot registry.
//!
//! - A refused link is `INVALID_ARGUMENT` `invalid_link`.
//! - A `d/` link, or a view's focus, names a domain by name: a local caller
//!   gets the first bound `{server, domain}` of that name, else `NOT_FOUND`
//!   `unknown_domain` (the graph's error). A wire caller's answer is bound by
//!   the wire's dispatcher to its visible set instead (`wire.rs`), so an
//!   unlisted domain and an unknown one answer the same bytes.
//! - An app link answers `{kind: "app_link"}` for any caller: it keeps its
//!   own parser and meaning.
//!
//! No node or path is looked up (a link addresses; the view reads), nothing
//! is written, and no line logs the link — its kind only (INV-10).

use std::sync::Arc;

use keeper_app_api::DomainVm;
use keeper_link_api::{
    LinkKind, LinkResolveInput, LinkTargetVm, INVALID_LINK, MODULE, OPERATIONS, RESOLVE,
};
use keeper_runtime_api::{Bindings, Contributions, ErrorCode, Manifest, Module, OpError};

use crate::app::{forget_runtime_state, runtime_state, runtime_state_module, StateSlot};

/// The reason of a domain the caller does not reach.
const UNKNOWN_DOMAIN: &str = "unknown_domain";

struct LinkModule {
    state: StateSlot,
}

impl Drop for LinkModule {
    fn drop(&mut self) {
        forget_runtime_state(self);
    }
}

/// Create the `link` module; its handler reads the built runtime's bound
/// domains.
#[must_use]
pub fn link_module() -> Arc<dyn Module> {
    runtime_state_module(|state| LinkModule { state })
}

/// A link this build does not read.
fn invalid_link() -> OpError {
    OpError::new(
        ErrorCode::InvalidArgument,
        INVALID_LINK,
        "not a keeper link this build reads",
    )
}

/// A domain out of the caller's reach: the graph's `NOT_FOUND`.
pub(crate) fn unknown_domain() -> OpError {
    OpError::new(ErrorCode::NotFound, UNKNOWN_DOMAIN, UNKNOWN_DOMAIN)
}

/// Give `target` (and its focus) the server `server_of` answers for its
/// domain; a domain it does not answer is [`unknown_domain`].
pub(crate) fn bind(
    target: &mut LinkTargetVm,
    server_of: &dyn Fn(&str) -> Option<String>,
) -> Result<(), OpError> {
    if let Some(domain) = &target.domain {
        target.server = Some(server_of(domain).ok_or_else(unknown_domain)?);
    }
    if let Some(focus) = target.focus.as_mut() {
        bind(focus, server_of)?;
    }
    Ok(())
}

/// The first bound pair named `domain`, as a local caller reaches it.
fn bound_server(domains: &[DomainVm], domain: &str) -> Option<String> {
    domains
        .iter()
        .find(|d| d.domain == domain)
        .map(|d| d.server.clone())
}

/// What a log line may say of a target: its kind.
fn kind(target: &LinkTargetVm) -> &'static str {
    match target.kind {
        LinkKind::Path => "path",
        LinkKind::Node => "node",
        LinkKind::View => "view",
        LinkKind::AppLink => "app_link",
    }
}

impl Module for LinkModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let state = Arc::clone(&self.state);
        bindings.read(RESOLVE, move |ctx, input: LinkResolveInput| {
            let state = Arc::clone(&state);
            let is_local = ctx.caller().is_local();
            async move {
                let inner = runtime_state(&state)?;
                let link = keeper_link_api::parse(&input.link).map_err(|error| {
                    tracing::debug!(target: "keeper::link", %error, "link refused");
                    invalid_link()
                })?;
                let mut target = LinkTargetVm::of(&link);
                // A wire caller's reach is the dispatcher's (its visible
                // set), applied to this answer after the handler.
                if is_local {
                    bind(&mut target, &|domain| {
                        bound_server(&inner.info.domains, domain)
                    })?;
                }
                tracing::debug!(target: "keeper::link", kind = kind(&target), "link resolved");
                Ok(target)
            }
        });
    }
}
