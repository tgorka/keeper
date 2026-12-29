//! keeper's home as this device resolves it (epic makidrive-home): the one
//! source both modes stream, the embedded app's `home_subscribe` and
//! `keeperd`'s window stream `home`.
//!
//! It gathers the domains this device holds and the device's own facts, and
//! passes on what [`keeper_settings::home::read`] answers; every decision is
//! made there.

use std::sync::{Arc, Once};
use std::time::Duration;

use keeper_ports::{Replica, Source};
use keeper_settings::home::{read, read_with_personal, DomainSource, HomeVm};
use keeper_settings::publish::Target;
use keeper_settings_api::home::DeviceFacts;
use keeper_settings_api::write::DomainKind;

use crate::{lock, Hq, LocalOpen};
use keeper_core::org_account::layout::DeviceClass;

/// How long [`follow`] waits after a change before it reads. Fixed, never
/// started again by a later change: a burst is read once, and changes that
/// never pause still arrive.
const SETTLE: Duration = Duration::from_millis(150);

/// How long [`follow`] waits before it reads the organisation's rows again
/// after they did not read, when nothing changes sooner.
#[cfg(not(test))]
const RETRY: Duration = Duration::from_secs(5);
#[cfg(test)]
const RETRY: Duration = Duration::from_millis(200);

/// One domain given to [`read`], copied out of the lock.
struct Held {
    domain: String,
    display_name: String,
    kind: DomainKind,
    replica: Arc<dyn Replica>,
}

/// A domain's kind as the server lists it, in the words [`read`] takes.
#[must_use]
pub fn kind(kind: keeper_accounts_api::DomainKind) -> DomainKind {
    match kind {
        keeper_accounts_api::DomainKind::General => DomainKind::General,
        keeper_accounts_api::DomainKind::Personal => DomainKind::Personal,
        keeper_accounts_api::DomainKind::Group => DomainKind::Group,
    }
}

/// keeper's home with no domain at all: every built-in default, no drives.
#[must_use]
pub fn built_in() -> HomeVm {
    // With no document, nothing the device is changes the answer.
    let nobody = DeviceFacts {
        id: String::new(),
        name: String::new(),
        class: String::new(),
    };
    read(&[], &nobody)
}

impl Hq {
    /// keeper's home on this device, of `class`, from the domains it holds
    /// and the person's listing names, linked or not. `None` while it is not
    /// known, which always ends in a tick of [`Hq::changes`]: the replicas are
    /// being reopened, or the server was never yet heard on which domains the
    /// person has. Blocking: it reads replica files.
    pub fn home(&self, class: DeviceClass) -> Option<HomeVm> {
        let (generation, held, personal_info, closed) = {
            let inner = lock(&self.inner);
            let connected = match inner.local_open {
                LocalOpen::Opening => return None,
                LocalOpen::Failed(_) => false,
                // With no address the last server's replicas stay open, but
                // no agents server means the default.
                LocalOpen::Open => inner.server.is_some() && inner.pairing.is_some(),
            };
            // A device that kept no listing yet waits for its server's first
            // answer, or for word that none came.
            let asking = inner.discovering && !inner.answered && !inner.offline;
            if connected && asking && inner.domains.domains.is_empty() {
                return None;
            }
            let listed = inner.domains.domains.iter().filter(|_| connected);
            // What the documents in a copy that does not open say is not known.
            let closed: Vec<_> = listed
                .clone()
                .filter_map(|domain| {
                    let why = inner.unopened.get(&domain.name)?.said;
                    let name = (domain.name.clone(), domain.display_name.clone());
                    Some((name, kind(domain.kind), why))
                })
                .collect();
            let held: Vec<Held> = listed
                .filter_map(|domain| {
                    let db = inner.dbs.iter().find(|db| db.name == domain.name)?;
                    Some(Held {
                        domain: domain.name.clone(),
                        display_name: domain.display_name.clone(),
                        kind: kind(domain.kind),
                        replica: Arc::clone(&db.replica),
                    })
                })
                .collect();
            let personal_domains: Vec<&str> = held
                .iter()
                .filter(|d| d.kind == DomainKind::Personal)
                .map(|d| d.domain.as_str())
                .collect();
            let personal_info = if connected && personal_domains.len() == 1 {
                let name = personal_domains[0].to_owned();
                let delegated = inner
                    .authorization
                    .delegated
                    .get(&name)
                    .cloned()
                    .unwrap_or_default();
                let domains: Vec<String> = inner
                    .domains
                    .domains
                    .iter()
                    .map(|d| d.name.clone())
                    .collect();
                let removed = inner.authorization.removed;
                Some((name, delegated, domains, removed))
            } else {
                None
            };
            (inner.generation, held, personal_info, closed)
        };
        let with_closed = |home: HomeVm| {
            closed
                .iter()
                .fold(home, |home, ((domain, name), kind, why)| {
                    home.with_closed(domain, name, *kind, why)
                })
        };
        if held.is_empty() {
            return Some(with_closed(built_in()));
        }
        let sources: Vec<DomainSource<'_>> = held
            .iter()
            .map(|held| DomainSource {
                domain: &held.domain,
                display_name: &held.display_name,
                kind: held.kind,
                replica: held.replica.as_ref(),
            })
            .collect();
        struct PersonalHeld {
            source: Source,
            waiting: std::path::PathBuf,
            delegated: Vec<String>,
            domains: Vec<String>,
            removed: bool,
        }
        let personal_held = personal_info.and_then(|(name, delegated, domains, removed)| {
            let (source, waiting) = self.held_domain(&name)?;
            Some(PersonalHeld {
                source,
                waiting,
                delegated,
                domains,
                removed,
            })
        });
        let domain_refs: Vec<&str> = personal_held
            .as_ref()
            .map(|held| held.domains.iter().map(String::as_str).collect())
            .unwrap_or_default();
        let personal_target = personal_held.as_ref().map(|held| Target {
            source: &held.source,
            kind: DomainKind::Personal,
            delegated: &held.delegated,
            domains: &domain_refs,
            removed: held.removed,
            waiting: &held.waiting,
        });
        let home = read_with_personal(
            &sources,
            &self.device_facts(class),
            personal_target.as_ref(),
        );
        // A restart that began during the read has its own answer.
        let inner = lock(&self.inner);
        (inner.generation == generation && !matches!(inner.local_open, LocalOpen::Opening))
            .then(|| with_closed(home))
    }

    /// This device as the documents may name it. An id that does not read
    /// leaves its name and class.
    pub(crate) fn device_facts(&self, class: DeviceClass) -> DeviceFacts {
        static UNREAD: Once = Once::new();
        let id = self
            .data_dir()
            .map_err(|error| error.to_string())
            .and_then(|dir| {
                keeper_settings::identity::device_id(&dir).map_err(|error| error.to_string())
            })
            .unwrap_or_else(|error| {
                // Asked at every read: said once.
                UNREAD.call_once(|| {
                    tracing::warn!(%error, "this device's id does not read; its home follows its name and class");
                });
                String::new()
            });
        DeviceFacts {
            id,
            name: (self.device_host)().name,
            class: class.as_str().to_owned(),
        }
    }
}

/// Send `hq`'s home to a subscriber as soon as it is known, then again
/// whenever it differs from the last one sent, until `send` answers `false`.
///
/// Nothing is sent while the home is not known ([`Hq::home`]): the built-in
/// default would show, for a moment, everything the organisation hides. For
/// the same reason a home whose organisation did not read never replaces one
/// that did.
pub async fn follow(hq: Arc<Hq>, class: DeviceClass, mut send: impl FnMut(&HomeVm) -> bool) {
    let mut changes = hq.changes();
    let mut shown: Option<HomeVm> = None;
    loop {
        // Before the read: a change landing during it is read again.
        changes.borrow_and_update();
        let reading = Arc::clone(&hq);
        let read = tokio::task::spawn_blocking(move || reading.home(class))
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "keeper's home could not be read");
                None
            });
        let unread = read.as_ref().is_some_and(HomeVm::organisation_unread);
        // A copy that does not open is told in a tick once it does.
        let is_closed = read.as_ref().is_some_and(|home| {
            let mut drives = home.drives.iter();
            drives.any(|drive| {
                drive.kind == DomainKind::General && hq.unopened(&drive.domain).is_some()
            })
        });
        let news = |home: &HomeVm| shown.as_ref() != Some(home) && !(unread && shown.is_some());
        if let Some(home) = read.filter(news) {
            if !send(&home) {
                return;
            }
            shown = Some(home);
        }
        tokio::select! {
            changed = changes.changed() => if changed.is_err() { return },
            () = tokio::time::sleep(RETRY), if unread && !is_closed => continue,
        }
        if shown.is_some() {
            tokio::time::sleep(SETTLE).await;
        }
    }
}
