//! The agents and hq modules (socket rung B): a listed domain's agents and
//! the person's grants to them, and where this device stands with the agents
//! server, over the `Hq` the app holds.
//!
//! The reads are the Settings › Agents reads (`Hq::agent_instances`,
//! `Hq::default_agent`, `Hq::grants`, `Hq::status`), none of which writes.
//! `agents.revoke_grant` is the one write: the person's own revocation of a
//! grant in the listed domain, which only narrows what an agent may do.

use std::collections::HashMap;
use std::sync::Arc;

use keeper_core::hq::sessions;
use keeper_core::hq::Hq;
use keeper_runtime_api::{Bindings, Contributions, ErrorCode, Manifest, Module, OpError};
use keeper_sessions_api::catalogue::{AGENTS_OPERATIONS, HQ_OPERATIONS};
use keeper_sessions_api::{
    AgentAnswer, AgentsAnswer, DatabaseAnswer, DomainInput, GrantAnswer, GrantsAnswer,
    InstanceAnswer, RevokeAnswer, RevokeInput, StatusAnswer, AGENTS_MODULE, HQ_MODULE,
};

use crate::not_found;
use crate::sessions::{bind_read, bind_write, domain_held, refused, word};

/// The modules' state: `hq`, paired with the agents server `server` (its
/// base URL, as `target.server` names it).
struct Domain {
    hq: Arc<Hq>,
    server: String,
}

impl Domain {
    /// The agents a session of the domain can be opened with — the
    /// composer's own list — with their instances there and whether each is
    /// the person's default.
    fn agents(&self, input: &DomainInput) -> Result<AgentsAnswer, OpError> {
        let domain = &input.target.domain;
        domain_held(&self.hq, &self.server, &input.target)?;
        let sources = self.hq.sources();
        let default = self.hq.default_agent().ok().and_then(|d| d.default_agent);
        let instances = self.hq.agent_instances();
        let agents = sessions::choices(&sources, &HashMap::new())
            .into_iter()
            .filter(|choice| choice.databases.iter().any(|d| d == domain))
            .map(|choice| AgentAnswer {
                default: default.as_deref() == Some(choice.agent_actor.as_str()),
                instances: instances
                    .iter()
                    .filter(|a| a.agent_actor == choice.agent_actor)
                    .flat_map(|a| &a.instances)
                    .filter(|i| i.databases.iter().any(|d| d == domain))
                    .map(|i| InstanceAnswer {
                        client: i.client_id.clone(),
                        label: i.label.clone(),
                        presence: word(&i.presence),
                        rank: i.rank,
                    })
                    .collect(),
                agent: choice.agent_actor,
                name: choice.agent_name,
            })
            .collect();
        Ok(AgentsAnswer { agents })
    }

    /// The person's grants in the domain, newest first.
    fn grants(&self, input: &DomainInput) -> Result<GrantsAnswer, OpError> {
        domain_held(&self.hq, &self.server, &input.target)?;
        Ok(GrantsAnswer {
            grants: self
                .hq
                .grants()
                .grants
                .into_iter()
                .filter(|g| g.database == input.target.domain)
                .map(|g| GrantAnswer {
                    state: word(&g.state),
                    id: g.id,
                    agent: g.agent_actor,
                    agent_name: g.agent_name,
                    tool: g.tool,
                    scope: g.scope,
                    session: g.session,
                    expires_at_ms: g.expires_at_ms,
                    created_at_ms: g.created_at_ms,
                    can_revoke: g.can_revoke,
                    sentence: g.sentence,
                })
                .collect(),
        })
    }

    /// Revoke one of the person's grants in the domain, as Settings does. A
    /// grant of another domain, or none, is `NOT_FOUND`; one keeper offers
    /// no revocation of (revoked, ended, expired) is refused.
    fn revoke(&self, input: &RevokeInput) -> Result<RevokeAnswer, OpError> {
        domain_held(&self.hq, &self.server, &input.target)?;
        let grant = self
            .hq
            .grants()
            .grants
            .into_iter()
            .find(|g| g.id == input.grant && g.database == input.target.domain)
            .ok_or_else(not_found)?;
        if !grant.can_revoke {
            return Err(OpError::new(
                ErrorCode::Refused,
                "not_revocable",
                "keeper offers no revocation of this grant",
            ));
        }
        self.hq
            .revoke_grant(&input.target.domain, &input.grant)
            .map_err(refused("revoke_refused"))?;
        Ok(RevokeAnswer {
            grant: input.grant.clone(),
            revoked: true,
        })
    }

    /// The status Settings shows, of the listed domain alone: another
    /// database this device holds is not named.
    fn status(&self, input: &DomainInput) -> Result<StatusAnswer, OpError> {
        if input.target.server != self.server {
            return Err(not_found());
        }
        let status = self.hq.status().borrow().clone();
        Ok(StatusAnswer {
            phase: word(&status.phase),
            sentence: status.sentence,
            device: status.device.map(|d| d.name),
            database: status
                .databases
                .into_iter()
                .find(|d| d.name == input.target.domain)
                .map(|d| DatabaseAnswer {
                    state: word(&d.state),
                    name: d.name,
                    waiting: d.waiting,
                    sentence: d.sentence,
                }),
        })
    }
}

/// The agents module over `hq`, paired with the agents server `server`.
pub struct AgentsModule(Arc<Domain>);

impl AgentsModule {
    #[must_use]
    pub fn new(hq: Arc<Hq>, server: String) -> Self {
        Self(Arc::new(Domain { hq, server }))
    }
}

impl Module for AgentsModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: AGENTS_MODULE,
            requires: &[],
            operations: AGENTS_OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        bind_read(bindings, "agents.list", &self.0, Domain::agents);
        bind_read(bindings, "agents.grants", &self.0, Domain::grants);
        bind_write(bindings, "agents.revoke_grant", &self.0, Domain::revoke);
    }
}

/// The hq module over `hq`, paired with the agents server `server`.
pub struct HqModule(Arc<Domain>);

impl HqModule {
    #[must_use]
    pub fn new(hq: Arc<Hq>, server: String) -> Self {
        Self(Arc::new(Domain { hq, server }))
    }
}

impl Module for HqModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: HQ_MODULE,
            requires: &[],
            operations: HQ_OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        bind_read(bindings, "hq.status", &self.0, Domain::status);
    }
}
