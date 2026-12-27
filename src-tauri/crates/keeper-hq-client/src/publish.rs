//! A settings file the person saved in their own drive, published as a home
//! document of the domain its name says (epic makidrive-home): the one source
//! both modes ask, the embedded app's `settings_publish` and
//! `settings_publication` commands and `keeperd`'s window calls of the same
//! names.
//!
//! It finds the file, its domain and what discovery said of it; what is
//! published, what waits and every sentence is [`keeper_settings::publish`]'s.
//!
//! **Only a person's Save publishes.** Nothing else calls
//! [`Hq::publish_settings`]: no operation of the catalogue reaches it, so
//! neither `files.put` nor an accepted proposal, the socket, MCP or the
//! command line does, and no watcher of a folder or of the replicas does.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use keeper_accounts_api::DomainKind;
use keeper_files::{Files, Layout};
use keeper_ports::Source;
use keeper_settings::publish::{
    drop_waiting_under, publication, save, send_waiting, NotPublished, SettingsPublicationVm,
    Target,
};
use keeper_settings::SettingsError;
use keeper_settings_api::publish::{document_at, renamed};
use serde::{Deserialize, Serialize};

use crate::home::kind;
use crate::{databases, lock, sessions, Hq};

/// A file of a drive as an editor knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DriveFile {
    /// Its drive-relative path.
    Path(String),
    /// Its entry in the domain's manifest.
    Entry(String),
    /// Its entry, and the name the person has just given it, which may reach
    /// this device's manifest later.
    Renamed { entry: String, name: String },
}

/// Where a settings file goes: a domain the person is in and this device holds.
pub(super) struct Destination {
    key: &'static str,
    source: Source,
    kind: DomainKind,
    delegated: Vec<String>,
    domains: Vec<String>,
    removed: bool,
    waiting: PathBuf,
}

impl Hq {
    /// The person saved `text` in `file` of a drive of `domain`: publish it
    /// if it is a settings file of their own drive, and say how it stands;
    /// `None` for any other file. Blocking: it reads and writes replica
    /// files.
    pub fn publish_settings(
        &self,
        domain: &str,
        file: &DriveFile,
        text: &str,
    ) -> Option<SettingsPublicationVm> {
        self.settings_file(domain, file, true, |target, key| {
            save(target, key, text, sessions::now_ms())?;
            publication(target, key, text)
        })
    }

    /// How `file` of a drive of `domain`, holding `text`, stands with the
    /// domain it is a document of; `None` when it is none. It changes
    /// nothing. Blocking, as [`Hq::publish_settings`].
    pub fn settings_publication(
        &self,
        domain: &str,
        file: &DriveFile,
        text: &str,
    ) -> Option<SettingsPublicationVm> {
        self.settings_file(domain, file, false, |target, key| {
            publication(target, key, text)
        })
    }

    fn settings_file(
        &self,
        domain: &str,
        file: &DriveFile,
        writes: bool,
        act: impl FnOnce(&Target<'_>, &'static str) -> Result<SettingsPublicationVm, SettingsError>,
    ) -> Option<SettingsPublicationVm> {
        let to = match self.destination(domain, file)? {
            Ok(to) => to,
            Err(why) => return Some(why.into()),
        };
        Some(self.act_on_destination(to, writes, act))
    }

    pub(super) fn act_on_destination(
        &self,
        to: Destination,
        writes: bool,
        act: impl FnOnce(&Target<'_>, &'static str) -> Result<SettingsPublicationVm, SettingsError>,
    ) -> SettingsPublicationVm {
        let domains: Vec<&str> = to.domains.iter().map(String::as_str).collect();
        let target = Target {
            source: &to.source,
            kind: kind(to.kind),
            delegated: &to.delegated,
            domains: &domains,
            removed: to.removed,
            waiting: &to.waiting,
        };
        let _one = lock(&self.publishing);
        if writes
            && !self.waiting_write_allowed(
                &to.source.database,
                &to.source.actor,
                &to.source.replica,
            )
        {
            return NotPublished::NotHere.into();
        }
        act(&target, to.key).unwrap_or_else(|error| {
            tracing::warn!(domain = %to.source.database, key = to.key, %error, "a settings document was not published");
            NotPublished::Failed.into()
        })
    }

    /// The domain and the key `file` is a document of; `None` when it is
    /// none, or lies in a domain that is not the person's own.
    pub(super) fn destination(
        &self,
        domain: &str,
        file: &DriveFile,
    ) -> Option<Result<Destination, NotPublished>> {
        if lock(&self.inner).domains.kind_of(domain) != Some(DomainKind::Personal) {
            return None;
        }
        let path = match file {
            DriveFile::Path(path) => path.clone(),
            DriveFile::Entry(id) => self.entry_path(domain, id)?,
            DriveFile::Renamed { entry, name } => renamed(&self.entry_path(domain, entry)?, name),
        };
        let (named, key) = document_at(&path)?;
        Some(self.destination_of(named, key))
    }

    fn destination_of(&self, named: &str, key: &'static str) -> Result<Destination, NotPublished> {
        let (kind, domains, delegated, removed) = {
            let inner = lock(&self.inner);
            let listed = &inner.domains.domains;
            let personal = listed.iter().filter(|to| to.kind == DomainKind::Personal);
            if personal.count() > 1 {
                return Err(NotPublished::SeveralPersonal);
            }
            let to = listed.iter().find(|to| to.name == named);
            let kind = to.ok_or(NotPublished::NoSuchDrive)?.kind;
            let domains = listed.iter().map(|to| to.name.clone()).collect();
            let delegated = inner.authorization.delegated.get(named).cloned();
            let removed = inner.authorization.removed;
            (kind, domains, delegated.unwrap_or_default(), removed)
        };
        let (source, waiting) = self.held_domain(named).ok_or(NotPublished::NotHere)?;
        // Before the domain's directory unit, which holds its documents, was
        // pulled, what a write would replace is not known.
        let granted = source.replica.granted("config_values", "dir");
        if !granted.is_ok_and(|dirs| dirs.iter().any(|dir| dir == named)) {
            return Err(NotPublished::NotHere);
        }
        Ok(Destination {
            key,
            source,
            kind,
            delegated,
            domains,
            removed,
            waiting,
        })
    }

    /// `database` as this device holds it, linked or not, and where its
    /// documents wait.
    pub(super) fn held_domain(&self, database: &str) -> Option<(Source, PathBuf)> {
        let data_dir = self.data_dir().ok()?;
        let inner = lock(&self.inner);
        let (server, pairing) = (inner.server.as_ref()?, inner.pairing.as_ref()?);
        let db = inner.dbs.iter().find(|db| db.name == database)?;
        let source = Source {
            database: db.name.clone(),
            replica: Arc::clone(&db.replica),
            actor: pairing.actor_id.clone(),
            client: pairing.client_id.clone(),
        };
        let waiting = databases::settings_waiting(&data_dir, server, database, &pairing.actor_id);
        Some((source, waiting))
    }

    /// The drive-relative path of entry `id` in `domain`'s manifest; `None`
    /// when this device cannot say.
    fn entry_path(&self, domain: &str, id: &str) -> Option<String> {
        let (server, state_dir) = self.files_state(domain)?;
        let (source, _) = self.held_domain(domain)?;
        let layout = Layout::under(&state_dir);
        let found = Files::new(&server, source, None, &layout).and_then(|files| {
            let entry = files.entry(id)?;
            entry.map(|entry| files.path_of(&entry)).transpose()
        });
        match found {
            Ok(found) => found.map(|(_, path)| path),
            Err(error) => {
                tracing::warn!(domain, %error, "a file's path was not read; it is not published");
                None
            }
        }
    }

    /// Send what waits for `database`'s link, once it is live.
    pub(super) fn send_waiting_settings(&self, database: &str) {
        let Some((source, waiting)) = self.held_domain(database) else {
            return;
        };
        let sent = {
            let _one = lock(&self.publishing);
            if !self.waiting_write_allowed(&source.database, &source.actor, &source.replica) {
                return;
            }
            send_waiting(&source, &waiting, sessions::now_ms())
        };
        match sent {
            Ok(true) => self.touch(),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(database, %error, "a waiting settings document was not sent; it still waits");
            }
        }
    }

    /// Forget what waits in `waiting`, and the domain's directory if nothing
    /// else is in it: its name is not this person's to keep. Returns `false`
    /// when guarded cleanup failed and the waiting directory could not be
    /// dropped safely.
    pub(super) fn drop_waiting_settings(&self, data_dir: &Path, waiting: &Path) -> bool {
        let _one = lock(&self.publishing);
        if let Err(error) = drop_waiting_under(data_dir, waiting) {
            tracing::warn!(%error, "a left domain's waiting settings could not be deleted");
            return false;
        }
        if let Some(directory) = waiting.parent() {
            // A copy that is kept, or another actor's, is still there.
            let _ = std::fs::remove_dir(directory);
        }
        true
    }
}
