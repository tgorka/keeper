//! What keeper's core lends the companion (CO/AD-3): the one state of the
//! module per [`crate::Core`], the person's own server through its provider,
//! and the ports both stand on — the switch and history's memory over
//! `wire/state.db`, keeper's redactor, its secret store, and the drives of the
//! `Hq` the core is bound to.
//!
//! [`CompanionHost`] is made once, when the core starts. Every composition of
//! the module — the start's, each binding's, Settings' transient one — is over
//! its one [`Companion`], so a binding never drops a connection or a list;
//! [`crate::Core::follow_companion`] starts and stops it with the switch.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use keeper_companion::module::CompanionModule;
use keeper_companion::{Companion, Lent, Notice};
use keeper_core::hq::Hq;
use keeper_files::readers::HeldDriveRow;
use keeper_files_api::roles::{FilesRef, SESSIONS};
use keeper_ports::companion::{
    BoxFuture, Clock, CompanionServer, Consent, ConsentScope, DriveError, DriveFacts, Drives,
    History, Reader, Redacted, Redactor, SecretError, Secrets, SessionFile, StoreError, Switch,
    Written,
};
use keeper_runtime_api::Module;
use rusqlite::{params, OptionalExtension as _, Row};
use serde_json::Value;

use crate::desktop::Shell;
use crate::state::StateStore;
use crate::StateSlot;

/// The person's companion server as this install finds it, or `None` where
/// keeper has no provider for it. Reads this process's environment and
/// nothing else; the secret store is asked only once the person connects.
#[must_use]
pub fn this_install() -> Option<Arc<dyn CompanionServer>> {
    keeper_t3::server(keeper_t3::Config {
        environment: keeper_t3::Environment::of_this_process(dirs::home_dir()),
        secrets: Arc::new(KeeperSecrets(crate::secrets::this_install())),
        clock: Arc::new(SystemClock),
    })
}

/// The companion module's one state, and the drives it is told of at each
/// binding.
pub(crate) struct CompanionHost {
    companion: Arc<Companion>,
    drives: Arc<HqDrives>,
}

impl CompanionHost {
    /// The module over `server`, its switch and memory in `state`'s store. A
    /// process with no store of its own (keeper's window attached to
    /// `keeperd`) has the switch off for good.
    pub(crate) fn new(state: Option<StateSlot>, server: Option<Arc<dyn CompanionServer>>) -> Self {
        let drives = Arc::new(HqDrives::default());
        let companion = Companion::new(Lent {
            server,
            switch: Arc::new(StateSwitch(state)),
            redactor: Arc::new(KeeperRedactor),
            clock: Arc::new(SystemClock),
            history: Arc::new(StateHistory(state)),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });
        Self { companion, drives }
    }

    /// The module for one composition.
    pub(crate) fn module(&self) -> Arc<dyn Module> {
        Arc::new(CompanionModule::new(Arc::clone(&self.companion)))
    }

    /// The core is bound to what `shell` holds now: history looks at its
    /// drives again.
    pub(crate) fn bound(&self, shell: &Arc<dyn Shell>) {
        *self
            .drives
            .0
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(shell));
        self.companion.notices().say(Notice::DrivesChanged);
    }

    pub(crate) fn companion(&self) -> &Arc<Companion> {
        &self.companion
    }
}

/// keeper's redactor: an implementation crate may not import keeper-core.
struct KeeperRedactor;

impl Redactor for KeeperRedactor {
    fn redact(&self, text: &str) -> Redacted {
        let redacted = keeper_core::agents::redact::redact_secrets(text);
        Redacted {
            count: u32::try_from(redacted.found.len()).unwrap_or(u32::MAX),
            text: redacted.text,
        }
    }
}

struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
}

/// keeper's secret store as the provider's port names it.
struct KeeperSecrets(Arc<dyn crate::secrets::Secrets>);

impl Secrets for KeeperSecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        self.0.get(key).map_err(|error| SecretError(error.0))
    }
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        self.0.set(key, value).map_err(|error| SecretError(error.0))
    }
    fn delete(&self, key: &str) -> Result<(), SecretError> {
        self.0.delete(key).map_err(|error| SecretError(error.0))
    }
}

/// How often an embedded app that does not hold the data directory yet looks
/// whether it does now.
const LOOK_AGAIN: Duration = Duration::from_secs(1);

/// `companion.enabled` in `wire/state.db`, read at every call: off while the
/// slot is empty (the lock is not held) or this process has none (CO/AD-2).
struct StateSwitch(Option<StateSlot>);

impl Switch for StateSwitch {
    fn on(&self) -> bool {
        companion_on(self.0)
    }

    fn changed(&self) -> BoxFuture<'static, ()> {
        let Some(slot) = self.0 else {
            return Box::pin(std::future::pending());
        };
        let Some(store) = slot.get() else {
            return Box::pin(async move {
                while slot.get().is_none() {
                    tokio::time::sleep(LOOK_AGAIN).await;
                }
            });
        };
        let mut writes = store.changes();
        Box::pin(async move {
            if writes.changed().await.is_err() {
                std::future::pending::<()>().await;
            }
        })
    }
}

#[must_use]
pub(crate) fn companion_on(state: Option<StateSlot>) -> bool {
    state
        .and_then(StateSlot::get)
        .is_some_and(|store| store.companion_on())
}

/// History's memory in `wire/state.db`, beside the switch: what is kept is
/// this device's, and no file or home document says it (CO/AD-13).
struct StateHistory(Option<StateSlot>);

/// The tables of [`StateHistory`].
const TABLES: &str = "
    CREATE TABLE IF NOT EXISTS companion_consents(
        environment TEXT NOT NULL,
        -- the project's id, or '' for every project
        project TEXT NOT NULL,
        drive TEXT NOT NULL,
        readers TEXT NOT NULL,
        since_ms INTEGER NOT NULL,
        PRIMARY KEY (environment, project)) WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS companion_written(
        environment TEXT NOT NULL,
        thread TEXT NOT NULL,
        drive TEXT NOT NULL,
        session TEXT NOT NULL,
        file TEXT NOT NULL,
        part INTEGER NOT NULL,
        sha256 TEXT NOT NULL,
        through TEXT NOT NULL,
        yes_ms INTEGER NOT NULL,
        PRIMARY KEY (environment, thread)) WITHOUT ROWID;";

/// What a table made by an earlier keeper lacks: what a chosen project is
/// called, or nothing where nobody said it.
const PROJECT_TITLE: &str =
    "ALTER TABLE companion_consents ADD COLUMN title TEXT NOT NULL DEFAULT ''";

/// Bring [`StateHistory`]'s tables up, when the store opens.
pub(crate) fn tables(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    conn.execute_batch(TABLES)?;
    let titled = conn
        .prepare("SELECT 1 FROM pragma_table_info('companion_consents') WHERE name = 'title'")?
        .exists([])?;
    if titled {
        Ok(())
    } else {
        conn.execute_batch(PROJECT_TITLE)
    }
}

const WRITTEN: &str = "thread, drive, session, file, part, sha256, through, yes_ms";

fn written_row(row: &Row<'_>) -> rusqlite::Result<(String, Written)> {
    Ok((
        row.get(0)?,
        Written {
            drive: row.get(1)?,
            session: row.get(2)?,
            file: row.get(3)?,
            part: row.get(4)?,
            sha256: row.get(5)?,
            through: row.get(6)?,
            // No yes was given before all dates: such a row is under none.
            yes_ms: u64::try_from(row.get::<_, i64>(7)?).unwrap_or(u64::MAX),
        },
    ))
}

/// How a scope is stored: a project's id, or nothing for every project.
fn project_of(scope: &ConsentScope) -> Result<&str, StoreError> {
    match scope {
        ConsentScope::All => Ok(""),
        ConsentScope::Project(id) if id.is_empty() => {
            Err(StoreError("a project with no id".to_owned()))
        }
        ConsentScope::Project(id) => Ok(id),
    }
}

impl StateHistory {
    fn store(&self) -> Result<Arc<StateStore>, StoreError> {
        self.0
            .and_then(StateSlot::get)
            .ok_or_else(|| StoreError("keeper does not hold this data directory yet".to_owned()))
    }

    fn sql<T>(
        &self,
        f: impl FnOnce(&rusqlite::Connection) -> rusqlite::Result<T>,
    ) -> Result<T, StoreError> {
        self.store()?
            .sql(f)
            .map_err(|error| StoreError(error.to_string()))
    }
}

impl History for StateHistory {
    fn homes(&self) -> Result<Vec<String>, StoreError> {
        self.sql(|conn| {
            conn.prepare(
                "SELECT DISTINCT environment FROM companion_consents ORDER BY environment",
            )?
            .query_map([], |row| row.get(0))?
            .collect()
        })
    }

    fn consents(&self, environment: &str) -> Result<Vec<Consent>, StoreError> {
        let rows = self.sql(|conn| {
            conn.prepare(
                "SELECT project, drive, readers, since_ms, title FROM companion_consents \
                 WHERE environment = ?1 ORDER BY project = '', project",
            )?
            .query_map([environment], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })?;
        rows.into_iter()
            .map(|(project, drive, readers, since_ms, title)| {
                Ok(Consent {
                    project_title: Some(title).filter(|title| !title.is_empty()),
                    scope: if project.is_empty() {
                        ConsentScope::All
                    } else {
                        ConsentScope::Project(project)
                    },
                    drive,
                    // Readers that do not read are not "nobody": the choice
                    // is refused rather than matched against an empty list.
                    readers: serde_json::from_str(&readers)
                        .map_err(|error| StoreError(error.to_string()))?,
                    // Nor is a date before all dates "since ever": every
                    // conversation would be begun after it.
                    since_ms: u64::try_from(since_ms)
                        .map_err(|_| StoreError(format!("a choice made at {since_ms}")))?,
                })
            })
            .collect()
    }

    fn set_consent(&self, environment: &str, consent: &Consent) -> Result<(), StoreError> {
        let project = project_of(&consent.scope)?;
        let readers = serde_json::to_string(&consent.readers)
            .map_err(|error| StoreError(error.to_string()))?;
        let since_ms = i64::try_from(consent.since_ms)
            .map_err(|_| StoreError(format!("a choice made at {}", consent.since_ms)))?;
        let title = consent.project_title.as_deref().unwrap_or_default();
        self.sql(|conn| {
            conn.execute(
                "INSERT OR REPLACE INTO companion_consents \
                 (environment, project, drive, readers, since_ms, title) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    environment,
                    project,
                    consent.drive,
                    readers,
                    since_ms,
                    title
                ],
            )
        })
        .map(drop)
    }

    fn name_project(
        &self,
        environment: &str,
        project: &str,
        title: &str,
    ) -> Result<(), StoreError> {
        // Nothing is every project's own key, which is called nothing.
        let project = project_of(&ConsentScope::Project(project.to_owned()))?.to_owned();
        self.sql(|conn| {
            conn.execute(
                "UPDATE companion_consents SET title = ?3 WHERE environment = ?1 AND project = ?2",
                [environment, &project, title],
            )
        })
        .map(drop)
    }

    fn remove_consent(&self, environment: &str, scope: &ConsentScope) -> Result<bool, StoreError> {
        let project = project_of(scope)?;
        self.sql(|conn| {
            conn.execute(
                "DELETE FROM companion_consents WHERE environment = ?1 AND project = ?2",
                [environment, project],
            )
        })
        .map(|removed| removed > 0)
    }

    fn written(&self, environment: &str, thread_id: &str) -> Result<Option<Written>, StoreError> {
        self.sql(|conn| {
            conn.prepare_cached(&format!(
                "SELECT {WRITTEN} FROM companion_written WHERE environment = ?1 AND thread = ?2"
            ))?
            .query_row([environment, thread_id], written_row)
            .optional()
        })
        .map(|row| row.map(|(_, written)| written))
    }

    fn all_written(&self, environment: &str) -> Result<Vec<(String, Written)>, StoreError> {
        self.sql(|conn| {
            conn.prepare(&format!(
                "SELECT {WRITTEN} FROM companion_written WHERE environment = ?1 ORDER BY thread"
            ))?
            .query_map([environment], written_row)?
            .collect()
        })
    }

    fn put_written(
        &self,
        environment: &str,
        thread_id: &str,
        written: &Written,
    ) -> Result<(), StoreError> {
        let yes_ms = i64::try_from(written.yes_ms)
            .map_err(|_| StoreError(format!("a choice made at {}", written.yes_ms)))?;
        self.sql(|conn| {
            conn.execute(
                &format!(
                    "INSERT OR REPLACE INTO companion_written (environment, {WRITTEN}) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)"
                ),
                params![
                    environment,
                    thread_id,
                    written.drive,
                    written.session,
                    written.file,
                    written.part,
                    written.sha256,
                    written.through,
                    yes_ms
                ],
            )
        })
        .map(drop)
    }

    fn forget_written(&self, environment: &str, thread_id: &str) -> Result<(), StoreError> {
        self.sql(|conn| {
            conn.execute(
                "DELETE FROM companion_written WHERE environment = ?1 AND thread = ?2",
                [environment, thread_id],
            )
        })
        .map(drop)
    }
}

/// The drives of the `Hq` the core is bound to; none before the first
/// binding.
#[derive(Default)]
struct HqDrives(RwLock<Option<Arc<dyn Shell>>>);

impl HqDrives {
    fn bound(&self) -> Option<(Arc<dyn Shell>, Arc<Hq>)> {
        let shell = self
            .0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()?;
        let hq = shell.hq()?;
        Some((shell, hq))
    }
}

impl Drives for HqDrives {
    fn drives(&self) -> Vec<DriveFacts> {
        let Some((shell, hq)) = self.bound() else {
            return Vec::new();
        };
        let mut drives = Vec::new();
        for source in hq.sources() {
            match of_domain(&shell, &hq, &source) {
                Ok(facts) => drives.extend(facts),
                Err(error) => {
                    tracing::debug!(domain = %source.database, %error, "companion: a domain's drives were not read");
                }
            }
        }
        drives.sort_by(|a, b| (&a.domain, &a.name).cmp(&(&b.domain, &b.name)));
        drives
    }

    fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError> {
        let drive =
            FilesRef::parse(id).ok_or_else(|| DriveError(format!("{id} does not name a drive")))?;
        let (shell, hq) = self
            .bound()
            .ok_or_else(|| DriveError("this device's domains are not open yet".to_owned()))?;
        let files = shell.open_files(&hq, &drive.domain).map_err(DriveError)?;
        let words = |error: keeper_files::FilesError| DriveError(error.to_string());
        // A drive of another server, or one with no folder here, keeps nothing;
        // nor does one whose folder is not the drive's now (a mount gone).
        let held = files
            .held_drives()
            .map_err(words)?
            .iter()
            .any(|held| held.reference == drive);
        let here = held && files.folder_is_here(&drive.drive).map_err(words)?;
        Ok(here && files.keeps_path(&drive.drive, path).map_err(words)?)
    }

    /// keeper's own flat template, with fresh ids, and the two directories
    /// every flat session has.
    fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile> {
        let ids = [(); 3].map(|()| ulid::Ulid::new().to_string());
        let mut files: Vec<SessionFile> = keeper_core::sessions::template::default_template(
            title,
            date,
            stamp,
            [&ids[0], &ids[1], &ids[2]],
        )
        .into_iter()
        .map(|file| SessionFile {
            content: (!file.dir).then_some(file.content),
            name: file.name,
        })
        .collect();
        for directory in ["artifacts", "workspace"] {
            if !files.iter().any(|file| file.name == directory) {
                files.push(SessionFile {
                    name: directory.to_owned(),
                    content: None,
                });
            }
        }
        files
    }
}

fn of_domain(
    shell: &Arc<dyn Shell>,
    hq: &Hq,
    source: &keeper_ports::Source,
) -> Result<Vec<DriveFacts>, String> {
    let domain = &source.database;
    let files = shell.open_files(hq, domain)?;
    let words = |error: keeper_files::FilesError| error.to_string();
    let mut held: HashMap<String, HeldDriveRow> = files
        .held_drives()
        .map_err(words)?
        .into_iter()
        .map(|row| (row.drive.clone(), row))
        .collect();
    let readers = readers(source);
    files
        .drives()
        .map_err(words)?
        .into_iter()
        // The reserved drive holds the devices' logs and is never kept.
        .filter(|drive| drive.name != keeper_files_api::RESERVED_DRIVE)
        .map(|drive| {
            let roles = files.roles(&drive.name).map_err(words)?;
            Ok(DriveFacts {
                id: FilesRef::new(&files.at().server, domain, &drive.name).to_string(),
                domain: domain.clone(),
                root: held.remove(&drive.name).map(|row| row.folder),
                readers: readers.clone(),
                sessions: roles.get(SESSIONS).map(str::to_owned),
                name: drive.name,
            })
        })
        .collect()
}

/// Everyone in the domain's directory, people first: who reads its drives, a
/// drive being its domain's (AD-433). `None` while the directory has not
/// arrived or does not read.
fn readers(source: &keeper_ports::Source) -> Option<Vec<Reader>> {
    let rows = source
        .replica
        .query(
            "SELECT id, kind, display_name FROM actors WHERE dir = ?1",
            &[Value::from(source.database.as_str())],
        )
        .map_err(|error| {
            tracing::debug!(domain = %source.database, %error, "companion: a domain's readers were not read");
        })
        .ok()?;
    let text = |row: &serde_json::Map<String, Value>, column: &str| {
        row.get(column).and_then(Value::as_str).map(str::to_owned)
    };
    let mut readers: Vec<Reader> = rows
        .iter()
        .filter_map(|row| {
            let id = text(row, "id")?;
            Some(Reader {
                name: text(row, "display_name").unwrap_or_else(|| id.clone()),
                agent: text(row, "kind").as_deref() != Some("person"),
                id,
            })
        })
        .collect();
    readers.sort_by(|a, b| (a.agent, &a.name, &a.id).cmp(&(b.agent, &b.name, &b.id)));
    (!readers.is_empty()).then_some(readers)
}

impl crate::Core {
    /// Follow the companion's switch until `quit` turns `true`: the holder of
    /// the data directory runs it once, beside [`crate::Core::follow_domains`].
    /// It waits for the first binding, so history meets the drives this
    /// device holds and not none.
    pub async fn follow_companion(self: Arc<Self>, mut quit: tokio::sync::watch::Receiver<bool>) {
        let companion = Arc::clone(self.companion.companion());
        let mut early = quit.clone();
        tokio::select! {
            _ = self.bound(crate::bound::BIND_WAIT) => {}
            _ = early.wait_for(|quit| *quit) => return,
        }
        companion
            .follow(async move {
                let _ = quit.wait_for(|quit| *quit).await;
            })
            .await;
    }
}

#[cfg(test)]
#[path = "tests_companion.rs"]
mod tests;
