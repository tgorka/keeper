//! What the drives of this device leave out of the search (D-60): the one
//! source both modes ask, the embedded app's `search_left_out` and
//! `search_leave_out` commands and `keeperd`'s window calls of the same names.
//!
//! It finds the domains and who the person is in them; what is counted, what is
//! written and every sentence is [`keeper_settings::left_out`]'s. As with a
//! home document, only keeper's own window reaches it: no operation of the
//! catalogue changes what is searched.

use std::path::PathBuf;
use std::sync::Arc;

use keeper_accounts_api::DomainKind;
use keeper_ports::{Replica, Source};
use keeper_settings::left_out::{change, read, rules, SearchLeftOutChange, SearchLeftOutVm};
use keeper_settings::publish::Target;

use crate::hq::home::kind;
use crate::hq::{lock, sessions, Hq};

/// Why a drive's list is not changed here yet.
const NOT_HERE: &str =
    "This drive's settings are not on this device yet. They come with its next sync.";

/// One domain this device holds.
struct Held {
    display_name: String,
    kind: DomainKind,
    source: Source,
    waiting: PathBuf,
    domains: Vec<String>,
    removed: bool,
}

impl Held {
    fn with<T>(&self, act: impl FnOnce(&Target<'_>) -> T) -> T {
        let domains: Vec<&str> = self.domains.iter().map(String::as_str).collect();
        act(&Target {
            source: &self.source,
            kind: kind(self.kind),
            delegated: &[],
            domains: &domains,
            removed: self.removed,
            waiting: &self.waiting,
        })
    }

    /// Whether the domain's directory unit, which holds its documents, was
    /// pulled: before that, what a write would replace is not known.
    fn is_here(&self) -> bool {
        let granted = self.source.replica.granted("config_values", "dir");
        granted.is_ok_and(|dirs| dirs.contains(&self.source.database))
    }
}

impl Hq {
    /// The general domain's replica, as this device holds it: what it leaves
    /// out holds for every drive without a list of its own.
    #[must_use]
    pub fn general_replica(&self) -> Option<Arc<dyn Replica>> {
        let inner = lock(&self.inner);
        let general = inner
            .domains
            .domains
            .iter()
            .find(|domain| domain.kind == DomainKind::General)?;
        let db = inner.dbs.iter().find(|db| db.name == general.name)?;
        Some(Arc::clone(&db.replica))
    }

    /// What each drive of this device leaves out of the search, the person's
    /// own first and the general one last; with `domain` that one alone, and
    /// with `node` how the folder of its map stands. Blocking: it counts the
    /// files of a replica.
    #[must_use]
    pub fn search_left_out(
        &self,
        domain: Option<&str>,
        node: Option<&str>,
    ) -> Vec<SearchLeftOutVm> {
        let mut held = self.domains_held(domain);
        held.sort_by_key(|held| match held.kind {
            DomainKind::Personal => 0,
            DomainKind::Group => 1,
            DomainKind::General => 2,
        });
        held.iter()
            .filter_map(|held| self.left_out_of(held, node))
            .collect()
    }

    /// What `domain` leaves out of the search, as a document, for the index of its
    /// notes; `None` where it is not known now. Blocking, and quick: it counts
    /// nothing.
    #[must_use]
    pub fn search_rules(&self, domain: &str) -> Option<String> {
        let held = self.domains_held(Some(domain)).pop()?;
        let general = self.general_beside(&held);
        rules(&held.source, general.as_deref()).map(|rules| rules.render())
    }

    /// The person makes `change` of what `domain` leaves out of the search. How
    /// it stands then, `None` for a domain this device does not hold. Blocking.
    #[must_use]
    pub fn search_leave_out(
        &self,
        domain: &str,
        one: &SearchLeftOutChange,
        node: Option<&str>,
    ) -> Option<SearchLeftOutVm> {
        let held = self.domains_held(Some(domain)).pop()?;
        let refused = if held.is_here() || held.removed {
            let general = self.general_beside(&held);
            let _one = lock(&self.publishing);
            held.with(|target| change(target, general.as_deref(), one, sessions::now_ms()))
                .unwrap_or_else(|error| {
                    tracing::warn!(domain, %error, "what a drive leaves out was not written");
                    Some("Not saved. keeper could not write it on this device.".to_owned())
                })
        } else {
            None
        };
        let mut vm = self.left_out_of(&held, node)?;
        vm.said = refused.or(vm.said);
        Some(vm)
    }

    fn left_out_of(&self, held: &Held, node: Option<&str>) -> Option<SearchLeftOutVm> {
        let general = self.general_beside(held);
        let read = held.with(|target| read(target, &held.display_name, general.as_deref(), node));
        let mut vm = read
            .inspect_err(|error| {
                let domain = &held.source.database;
                tracing::warn!(%domain, %error, "what a drive leaves out could not be read");
            })
            .ok()?;
        if vm.fixed.is_none() && !held.is_here() {
            vm.fixed = Some(NOT_HERE.to_owned());
        }
        Some(vm)
    }

    fn general_beside(&self, held: &Held) -> Option<Arc<dyn Replica>> {
        self.general_replica()
            .filter(|_| held.kind != DomainKind::General)
    }

    /// The domains the person is in that this device holds, or `only` that one.
    fn domains_held(&self, only: Option<&str>) -> Vec<Held> {
        let (listed, removed) = {
            let inner = lock(&self.inner);
            (inner.domains.domains.clone(), inner.authorization.removed)
        };
        let domains: Vec<String> = listed.iter().map(|domain| domain.name.clone()).collect();
        let wanted = listed
            .into_iter()
            .filter(|domain| only.is_none_or(|only| domain.name == only));
        wanted
            .filter_map(|domain| {
                let (source, waiting) = self.held_domain(&domain.name)?;
                Some(Held {
                    display_name: domain.display_name,
                    kind: domain.kind,
                    source,
                    waiting,
                    domains: domains.clone(),
                    removed,
                })
            })
            .collect()
    }
}
