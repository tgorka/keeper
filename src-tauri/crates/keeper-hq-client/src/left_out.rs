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
use std::time::{Duration, Instant};

use keeper_accounts_api::DomainKind;
use keeper_ports::{Replica, Source};
use keeper_settings::left_out::{
    change, has_own, is_here, read, rules, saving, NoteRules, SearchLeftOutChange, SearchLeftOutVm,
};
use keeper_settings::publish::Target;

use crate::home::kind;
use crate::{lock, sessions, Hq};

/// Why a drive's list is not changed here yet.
pub(super) const NOT_HERE: &str =
    "This drive's settings are not on this device yet. They come with its next sync.";

/// Why a drive's list is not changed while the organisation's cannot be read here.
const DEFAULT_AWAY: &str = "The organisation's list is not on this device now, and this drive \
     goes by it. It can be changed once it is here.";

/// How long a change waits for the server's word on it, and how often it looks.
pub(super) const ANSWER: Duration = Duration::from_secs(3);
pub(super) const LOOK: Duration = Duration::from_millis(100);

/// One domain this device holds, for a document of its shared configuration.
pub(super) struct Held {
    pub(super) display_name: String,
    kind: DomainKind,
    pub(super) source: Source,
    waiting: PathBuf,
    domains: Vec<String>,
    pub(super) removed: bool,
}

impl Held {
    pub(super) fn with<T>(&self, act: impl FnOnce(&Target<'_>) -> T) -> T {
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

    /// Whether what a write would replace is known.
    pub(super) fn is_here(&self) -> bool {
        is_here(self.source.replica.as_ref())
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

    /// The organisation's replica for what `domain`'s drive says of its settings
    /// (D-78): `None` where there is none beside it.
    ///
    /// # Errors
    ///
    /// There is one, and this device does not hold it.
    pub fn organisation_beside(&self, domain: &str) -> Result<Option<Arc<dyn Replica>>, String> {
        let general = {
            let inner = lock(&self.inner);
            let mut domains = inner.domains.domains.iter();
            let general = domains.find(|domain| domain.kind == DomainKind::General);
            general.map(|general| general.name.clone())
        };
        if general.is_none_or(|general| general == domain) {
            return Ok(None);
        }
        let replica = self.general_replica();
        let away = || "the organisation's list is not on this device".to_owned();
        replica.map(Some).ok_or_else(away)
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
        self.domains_held(domain)
            .iter()
            .filter_map(|held| self.left_out_of(held, node))
            .collect()
    }

    /// What `domain` leaves out of the search, for the index of its notes; `None`
    /// where it is not known now. Blocking, and quick: it counts nothing.
    #[must_use]
    pub fn search_rules(&self, domain: &str) -> Option<NoteRules> {
        let held = self.domains_held(Some(domain)).pop()?;
        let general = self.general_beside(&held);
        (held.is_here() && !self.is_default_away(&held))
            .then(|| rules(&held.source, general.as_deref()))
            .flatten()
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
        let refused = if self.is_default_away(&held) {
            None
        } else if held.is_here() || held.removed {
            let general = self.general_beside(&held);
            let _one = lock(&self.publishing);
            if !self.waiting_write_allowed(
                &held.source.database,
                &held.source.actor,
                &held.source.replica,
            ) {
                return None;
            }
            held.with(|target| change(target, general.as_deref(), one, sessions::now_ms()))
                .unwrap_or_else(|error| {
                    tracing::warn!(domain, %error, "what a drive leaves out was not written");
                    Some("Not saved. keeper could not write it on this device.".to_owned())
                })
        } else {
            None
        };
        // Most often the server answers at once, and the files are counted once.
        let began = Instant::now();
        while refused.is_none() && held.with(saving) && began.elapsed() < ANSWER {
            std::thread::sleep(LOOK);
        }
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
        if vm.fixed.is_none() && self.is_default_away(held) {
            vm.fixed = Some(DEFAULT_AWAY.to_owned());
        }
        Some(vm)
    }

    /// Whether the drive goes by the organisation's list, which this device does
    /// not hold open now: what it leaves out is not known then, and is not none.
    fn is_default_away(&self, held: &Held) -> bool {
        self.organisation_beside(&held.source.database).is_err() && !held.with(has_own)
    }

    pub(super) fn general_beside(&self, held: &Held) -> Option<Arc<dyn Replica>> {
        self.general_replica()
            .filter(|_| held.kind != DomainKind::General)
    }

    /// The domains the person is in that this device holds, or `only` that one:
    /// their own first, the general one last.
    pub(super) fn domains_held(&self, only: Option<&str>) -> Vec<Held> {
        let (listed, removed) = {
            let inner = lock(&self.inner);
            (inner.domains.domains.clone(), inner.authorization.removed)
        };
        let domains: Vec<String> = listed.iter().map(|domain| domain.name.clone()).collect();
        let wanted = listed
            .into_iter()
            .filter(|domain| only.is_none_or(|only| domain.name == only));
        let mut held: Vec<Held> = wanted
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
            .collect();
        held.sort_by_key(|held| match held.kind {
            DomainKind::Personal => 0,
            DomainKind::Group => 1,
            DomainKind::General => 2,
        });
        held
    }
}
