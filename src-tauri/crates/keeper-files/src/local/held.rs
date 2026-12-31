//! What this device is not sure of after the system stopped with keeper at work.
//!
//! A system that stops takes with it what it had not put on the disk yet: of the
//! files, and of what the store says about them, each its own part. Whether that may
//! have happened is decided once, by whoever opens the store first: it was last opened
//! in another run of the system ([`super::boot`]), and there is no mark that keeper
//! ended with all of it on the disk. The mark goes with the next write of anybody, so
//! none stands that says too much, also where an older keeper wrote.
//!
//! Then each row that was there is **unsure** until its file was looked at, and what is
//! not as its row says is **held** ([`crate::after_stop`]).

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use keeper_files_api::local::LocalRefusal;
use rusqlite::{params, OptionalExtension as _, TransactionBehavior};
use serde::{Deserialize, Serialize};

use super::boot::Start;
use super::store::{db_err, map_seen, to_write, u64_to_i64, LocalStore, Seen};
use crate::after_stop::HeldWhy;
use crate::FilesError;

#[cfg(test)]
thread_local! {
    pub(crate) static HELD_ROWS_READS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Made with the rest of the store's tables.
pub(super) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS unsure (
    server TEXT NOT NULL, domain TEXT NOT NULL, entry_id TEXT NOT NULL, drive TEXT NOT NULL,
    path TEXT NOT NULL, content_id TEXT NOT NULL, size_bytes INTEGER NOT NULL,
    mtime_ns TEXT NOT NULL, inode TEXT NOT NULL,
    PRIMARY KEY (server, domain, entry_id)
);
CREATE TABLE IF NOT EXISTS unwalked (
    server TEXT NOT NULL, domain TEXT NOT NULL, drive TEXT NOT NULL,
    PRIMARY KEY (server, domain, drive)
);
CREATE TABLE IF NOT EXISTS held (
    server TEXT NOT NULL, domain TEXT NOT NULL, drive TEXT NOT NULL, path TEXT NOT NULL,
    entry_id TEXT, why TEXT NOT NULL, content_id TEXT NOT NULL, size_bytes INTEGER NOT NULL,
    mtime_ns TEXT NOT NULL, inode TEXT NOT NULL, failed TEXT,
    PRIMARY KEY (server, domain, drive, path)
);
";

/// The tables whose writes take the mark away.
const WRITTEN: [&str; 4] = ["seen", "materialized", "pending", "held"];

const RUN: &str = "run";
const ENDED: &str = "ended_whole";
/// Set while keeper ends, before the disks are flushed; what is written then takes it away.
const ENDING: &str = "ending";
/// The last time known from before the stop, in nanoseconds.
const KNOWN: &str = "known_before";

/// `why` as the store has it.
fn word(why: HeldWhy) -> String {
    serde_json::to_string(&why).unwrap_or_default()
}

#[cfg(all(test, unix))]
type DevProbe = Box<dyn Fn(&Path) -> Option<u64>>;

#[cfg(all(test, unix))]
thread_local! {
    pub(crate) static DEV_OVERRIDE: std::cell::RefCell<Option<DevProbe>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, unix))]
pub(crate) fn effective_dev(path: &Path, raw: u64) -> u64 {
    let said = DEV_OVERRIDE.with(|ov| ov.borrow().as_ref().and_then(|f| f(path)));
    said.unwrap_or_else(|| raw + super::boot::seam::RENUMBERED.with(std::cell::Cell::get))
}

/// Volume device identifier of `path` (`st_dev` on Unix, `0` where unavailable).
pub(crate) fn dev_of(path: &Path) -> u64 {
    #[cfg(unix)]
    {
        std::fs::metadata(path).map_or(0, |meta| dev_of_metadata(path, &meta))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        0
    }
}

/// Volume device identifier from already-read metadata (`st_dev` on Unix, `0` elsewhere).
pub(crate) fn dev_of_metadata(path: &Path, meta: &std::fs::Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let raw = meta.dev();
        #[cfg(test)]
        {
            effective_dev(path, raw)
        }
        #[cfg(not(test))]
        {
            let _ = path;
            raw
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (path, meta);
        0
    }
}

/// A held or missing file's disk identity remembered across drives and rounds, until
/// explicitly released by the person ("send mine") or handled by keeper itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeldIdentity {
    pub(crate) dev: u64,
    pub(crate) inode: u64,
    pub(crate) size: u64,
    pub(crate) mtime_ns: i128,
    pub(crate) content_id: String,
}

impl HeldIdentity {
    /// Whether `dev` matches this remembered identity (`0` means unknown or pre-device-scoped
    /// legacy entry and matches conservatively across devices).
    pub(crate) fn matches_dev(&self, dev: u64) -> bool {
        self.dev == 0 || dev == 0 || self.dev == dev
    }
}

/// Normalize a `held_id:` key's `dev` segment to `0` so a remembered identity matches after a
/// reboot or remount where volume device numbers change (e.g. btrfs).
pub(super) fn normalize_held_id_key_dev(key: &str) -> String {
    // From its end, as [`LocalStore::held_id_key`] writes it: a server's address has colons too.
    let parts: Vec<&str> = key.rsplitn(5, ':').collect();
    let [size, mtime, inode, dev, of] = parts[..] else {
        return key.to_owned();
    };
    if dev.parse::<u64>().is_ok_and(|dev| dev != 0) {
        format!("{of}:0:{inode}:{mtime}:{size}")
    } else {
        key.to_owned()
    }
}

/// What is remembered of held files is of whatever disk from now on: in another run of the
/// system one may have another number, and btrfs gives them out anew with every mount.
fn forget_the_disks(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
    let keys = conn
        .prepare("SELECT key FROM meta WHERE key >= 'held_id:' AND key < 'held_id;'")?
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    for key in keys {
        let normalized = normalize_held_id_key_dev(&key);
        if normalized != key {
            conn.execute(
                "UPDATE OR REPLACE meta SET key = ?2 WHERE key = ?1",
                [key.as_str(), normalized.as_str()],
            )?;
        }
    }
    Ok(())
}

/// Clear the clean-end markers inside an active write transaction so an unclean stop after a
/// departure or laid-by write is always detected on the next boot.
pub(super) fn clear_ended_whole_tx(tx: &rusqlite::Transaction<'_>) -> Result<(), FilesError> {
    tx.execute("DELETE FROM meta WHERE key IN (?1, ?2)", [ENDED, ENDING])
        .map(|_| ())
        .map_err(db_err)
}

/// Serializable snapshot of one `held` table row for a departed domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct HeldRowSnapshot {
    pub(crate) drive: String,
    pub(crate) path: String,
    pub(crate) entry_id: Option<String>,
    pub(crate) why: String,
    pub(crate) content_id: String,
    pub(crate) size_bytes: i64,
    pub(crate) mtime_ns: String,
    pub(crate) inode: String,
    pub(crate) failed: Option<String>,
}

/// Serializable snapshot of one `unsure` / `seen` row for a departed domain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SeenRowSnapshot {
    pub(crate) entry_id: String,
    pub(crate) drive: String,
    pub(crate) path: String,
    pub(crate) content_id: String,
    pub(crate) size_bytes: i64,
    pub(crate) mtime_ns: String,
    pub(crate) inode: String,
    /// Whether the server already held these bytes (from `materialized` before departure),
    /// preserved so post-rejoin `look_at_rows` still recovers empty files and holds deleted ones.
    #[serde(default)]
    pub(crate) server_had: bool,
}

/// Serializable snapshot of a domain's post-stop hold state (`held`, `unsure`, `unwalked`, and
/// domain-scoped `meta` keys), laid by in `laid-by/<hash>/after-stop.json` when a domain leaves
/// and restored into `files.sqlite` before the domain reopens on rejoin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AfterStopSnapshot {
    pub(crate) run: String,
    pub(crate) held: Vec<HeldRowSnapshot>,
    pub(crate) unsure: Vec<SeenRowSnapshot>,
    pub(crate) unwalked: Vec<String>,
    pub(crate) meta: Vec<(String, String)>,
}

impl AfterStopSnapshot {
    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty()
            && self.unsure.is_empty()
            && self.unwalked.is_empty()
            && self.meta.is_empty()
    }

    /// Merge an earlier laid-by snapshot into `self` (where `self` is newer), preserving entries
    /// from `earlier` that `self` does not override, keeping `earlier`'s `stop_dirid:`/`stop_dirat:`
    /// (earliest pre-stop folder identity, matching `note_run`'s `INSERT OR IGNORE`), and
    /// normalizing `earlier`'s `held_id:` device numbers to `0` when the boot run changed.
    pub(crate) fn merge_earlier(&mut self, earlier: Self, prefixes: &[String; 5]) {
        let same_run = !earlier.run.is_empty() && earlier.run == self.run;
        let held_id_prefix = &prefixes[0];
        let stop_dirid_prefix = &prefixes[2];
        let stop_dirat_prefix = &prefixes[3];

        let mut held: BTreeMap<(String, String), HeldRowSnapshot> = BTreeMap::new();
        for row in earlier.held {
            held.insert((row.drive.clone(), row.path.clone()), row);
        }
        for row in std::mem::take(&mut self.held) {
            held.insert((row.drive.clone(), row.path.clone()), row);
        }
        self.held = held.into_values().collect();

        let mut unsure: BTreeMap<String, SeenRowSnapshot> = BTreeMap::new();
        for row in earlier.unsure {
            unsure.insert(row.entry_id.clone(), row);
        }
        for mut row in std::mem::take(&mut self.unsure) {
            if let Some(prev) = unsure.get(&row.entry_id) {
                if prev.content_id == row.content_id && prev.server_had {
                    row.server_had = true;
                }
            }
            unsure.insert(row.entry_id.clone(), row);
        }
        self.unsure = unsure.into_values().collect();

        let mut unwalked: BTreeSet<String> = earlier.unwalked.into_iter().collect();
        unwalked.extend(std::mem::take(&mut self.unwalked));
        self.unwalked = unwalked.into_iter().collect();

        let mut meta: BTreeMap<String, String> = BTreeMap::new();
        for (key, value) in earlier.meta {
            let key = if !same_run && key.starts_with(held_id_prefix) {
                normalize_held_id_key_dev(&key)
            } else {
                key
            };
            meta.insert(key, value);
        }
        for (key, value) in std::mem::take(&mut self.meta) {
            if (key.starts_with(stop_dirid_prefix) || key.starts_with(stop_dirat_prefix))
                && meta.contains_key(&key)
            {
                continue;
            }
            meta.insert(key, value);
        }
        self.meta = meta.into_iter().collect();
    }
}

fn parse_held_id_suffix(rest: &str) -> Option<(u64, u64, i128, u64)> {
    let mut parts = rest.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    let third = parts.next()?;
    match (parts.next(), parts.next()) {
        (Some(fourth), None) => Some((
            first.parse().ok()?,
            second.parse().ok()?,
            third.parse().ok()?,
            fourth.parse().ok()?,
        )),
        (None, None) => Some((
            0,
            first.parse().ok()?,
            second.parse().ok()?,
            third.parse().ok()?,
        )),
        _ => None,
    }
}

/// One held place of a drive: `file.entry_id` is empty where no entry is named, `dev` is
/// the file's own volume device id when observed on disk (`0` when unknown, e.g. loaded from
/// SQLite or derived from a pre-stop `seen`/`unsure` row), and the rest of `file` is what lay
/// there when it was looked at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hold {
    pub(crate) file: Seen,
    pub(crate) dev: u64,
    pub(crate) why: HeldWhy,
    /// What went wrong last with fetching it, for a person.
    pub(crate) failed: Option<String>,
}

/// The entry and the content of a waiting put.
pub(crate) type LastCopy = (String, String);

impl LocalStore {
    /// Decide whether what the store says is sure in this run of the system. `written` is
    /// when the store was written last. Returns `true` when this call wrote to the store.
    pub(super) fn note_run(
        conn: &rusqlite::Connection,
        written: Option<i128>,
    ) -> rusqlite::Result<bool> {
        let (run, is) = (super::boot::run(), super::boot::is);
        let value = |key: &str| {
            conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()
        };
        if value(RUN)?.as_deref().is_some_and(is) && value(ENDED)?.is_none() {
            return Ok(false);
        }
        // For good, before anything else is done.
        conn.execute_batch("PRAGMA fullfsync = ON; PRAGMA synchronous = FULL;")?;
        let noted = (|| {
            let tx = rusqlite::Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
            if !value(RUN)?.as_deref().is_some_and(is) && value(ENDED)?.is_none() {
                // The two rows of a file are written one after the other: where the stop came
                // in between, the ledger is a version ahead, and nobody would fetch that one.
                tx.execute_batch(
                    "INSERT OR REPLACE INTO unsure SELECT server, domain, entry_id, drive, path, \
                      content_id, size_bytes, mtime_ns, inode FROM seen; \
                     INSERT OR IGNORE INTO unwalked SELECT server, domain, drive FROM drives \
                      WHERE folder IS NOT NULL; \
                     INSERT OR IGNORE INTO meta (key, value) \
                      SELECT 'stop_dirid:' || substr(key, 7), value FROM meta \
                      WHERE key >= 'dirid:' AND key < 'dirid;'; \
                     INSERT OR IGNORE INTO meta (key, value) \
                      SELECT 'stop_dirat:' || substr(key, 7), value FROM meta \
                      WHERE key >= 'dirat:' AND key < 'dirat;'; \
                     UPDATE materialized SET revision = '', content_id = (SELECT content_id \
                       FROM seen AS s WHERE s.server = materialized.server \
                       AND s.domain = materialized.domain AND s.entry_id = materialized.entry_id) \
                      WHERE fetch_tmp IS NULL AND EXISTS (SELECT 1 FROM seen AS s \
                       WHERE s.server = materialized.server AND s.domain = materialized.domain \
                       AND s.entry_id = materialized.entry_id \
                       AND s.content_id <> materialized.content_id);",
                )?;
                let known = tx
                    .prepare("SELECT mtime_ns FROM seen")?
                    .query_map([], |r| r.get::<_, String>(0))?
                    .filter_map(|ns| ns.ok()?.parse::<i128>().ok())
                    .chain(written)
                    .max();
                tx.execute(
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                    params![KNOWN, known.map(|ns| ns.to_string()).unwrap_or_default()],
                )?;
            }
            if !value(RUN)?.as_deref().is_some_and(is) {
                forget_the_disks(&tx)?;
            }
            tx.execute("DELETE FROM meta WHERE key = ?1", [ENDED])?;
            tx.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
                [RUN, run.as_str()],
            )?;
            tx.commit()
        })();
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA fullfsync = OFF;")?;
        noted.map(|()| true)
    }

    /// When this run of the system started.
    pub(crate) fn start(&self) -> Result<Start, FilesError> {
        let known: Option<String> = self
            .conn()?
            .query_row("SELECT value FROM meta WHERE key = ?1", [KNOWN], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)?;
        Ok(Start::after(known.and_then(|ns| ns.parse().ok())))
    }

    /// The triggers that take the mark away with any write.
    pub(super) fn unmark_on_write() -> String {
        let one = |table: &str, when: &str| {
            format!(
                "CREATE TRIGGER IF NOT EXISTS {table}_{when}_unmarks AFTER {when} ON {table} \
                 BEGIN DELETE FROM meta WHERE key IN ('{ENDED}', '{ENDING}'); END;"
            )
        };
        WRITTEN
            .iter()
            .flat_map(|table| ["INSERT", "UPDATE", "DELETE"].map(|when| one(table, when)))
            .collect()
    }

    /// Keeper ends: the disks are flushed next.
    pub(crate) fn begin_end(&self) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, '1')",
                [ENDING],
            )
            .map(|_| ())
            .map_err(db_err)
        })
    }

    /// Mark, for good, that all this store speaks of is on the disk: its files were flushed
    /// since [`Self::begin_end`], and nothing was written meanwhile.
    pub(crate) fn mark_whole(&self) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute_batch(&format!(
                "PRAGMA fullfsync = ON; PRAGMA synchronous = FULL; \
                 UPDATE OR REPLACE meta SET key = '{ENDED}' WHERE key = '{ENDING}'; \
                 PRAGMA synchronous = NORMAL; PRAGMA fullfsync = OFF;"
            ))
            .map_err(db_err)
        })
    }

    /// The rows of `drive` whose files were not looked at since the stop, as they were.
    pub(crate) fn unsure(&self, drive: &str) -> Result<Vec<Seen>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT entry_id, drive, path, content_id, size_bytes, mtime_ns, inode FROM unsure \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 ORDER BY path",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![self.server(), self.domain(), drive], map_seen)
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// All unsure rows across every drive of this `(server, domain)`.
    pub(crate) fn unsure_all(&self) -> Result<Vec<Seen>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT entry_id, drive, path, content_id, size_bytes, mtime_ns, inode FROM unsure \
                 WHERE server = ?1 AND domain = ?2 ORDER BY drive, path",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![self.server(), self.domain()], map_seen)
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    fn held_id_prefix(&self) -> String {
        format!("held_id:{}:{}:", self.server(), self.domain())
    }

    fn held_id_key(&self, dev: u64, inode: u64, mtime_ns: i128, size: u64) -> String {
        format!(
            "held_id:{}:{}:{dev}:{inode}:{mtime_ns}:{size}",
            self.server(),
            self.domain()
        )
    }

    fn legacy_held_id_key(&self, inode: u64, mtime_ns: i128, size: u64) -> String {
        format!(
            "held_id:{}:{}:{inode}:{mtime_ns}:{size}",
            self.server(),
            self.domain()
        )
    }

    fn delete_matching_held_ids(
        &self,
        tx: &rusqlite::Transaction<'_>,
        dev: u64,
        inode: u64,
        mtime_ns: i128,
        size: u64,
    ) -> Result<(), FilesError> {
        if inode == 0 {
            return Ok(());
        }
        if dev == 0 {
            // Without a known device id, clear only unscoped (dev=0) and legacy 3-part
            // records so a release never deletes entries scoped to another volume.
            tx.execute(
                "DELETE FROM meta WHERE key IN (?1, ?2, ?3, ?4)",
                params![
                    self.held_id_key(0, inode, mtime_ns, size),
                    self.held_id_key(0, inode, 0, 0),
                    self.legacy_held_id_key(inode, mtime_ns, size),
                    self.legacy_held_id_key(inode, 0, 0),
                ],
            )
            .map_err(db_err)?;
            return Ok(());
        }
        tx.execute(
            "DELETE FROM meta WHERE key IN (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                self.held_id_key(dev, inode, mtime_ns, size),
                self.held_id_key(dev, inode, 0, 0),
                self.held_id_key(0, inode, mtime_ns, size),
                self.held_id_key(0, inode, 0, 0),
                self.legacy_held_id_key(inode, mtime_ns, size),
                self.legacy_held_id_key(inode, 0, 0),
            ],
        )
        .map_err(db_err)?;
        Ok(())
    }

    /// All held or missing file identities remembered for this `(server, domain)`.
    pub(crate) fn remembered_holds(&self) -> Result<Vec<HeldIdentity>, FilesError> {
        let prefix = self.held_id_prefix();
        let upper = prefix
            .strip_suffix(':')
            .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
        let conn = self.conn()?;
        let mut stmt = conn
            .prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![prefix, upper], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?;
        let mut found = Vec::new();
        for row in rows {
            let (key, content_id) = row.map_err(db_err)?;
            let Some(rest) = key.strip_prefix(prefix.as_str()) else {
                continue;
            };
            let Some((dev, inode, mtime_ns, size)) = parse_held_id_suffix(rest) else {
                continue;
            };
            found.push(HeldIdentity {
                dev,
                inode,
                size,
                mtime_ns,
                content_id,
            });
        }
        Ok(found)
    }

    /// Remove all remembered `held_id:` identities for this `(server, domain)` once every
    /// bound drive has finished its post-stop walk and no unsure or held rows remain.
    pub(crate) fn clear_remembered_holds(&self) -> Result<usize, FilesError> {
        self.with_write_if(
            false,
            |&removed| removed > 0,
            |conn| {
                let tx = to_write(conn)?;
                if let Some(drive) = tx
                    .query_row(
                        "SELECT u.drive FROM unwalked AS u WHERE u.server = ?1 AND u.domain = ?2 \
                         AND EXISTS (SELECT 1 FROM drives AS d WHERE d.server = u.server \
                          AND d.domain = u.domain AND d.drive = u.drive AND d.folder IS NOT NULL) \
                         ORDER BY u.drive LIMIT 1",
                        params![self.server(), self.domain()],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(db_err)?
                {
                    return Err(FilesError::Local(LocalRefusal::Looking { drive }));
                }
                if let Some(drive) = tx
                    .query_row(
                        "SELECT drive FROM unsure WHERE server = ?1 AND domain = ?2 \
                         ORDER BY drive LIMIT 1",
                        params![self.server(), self.domain()],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(db_err)?
                {
                    return Err(FilesError::Local(LocalRefusal::Looking { drive }));
                }
                if let Some(path) = tx
                    .query_row(
                        "SELECT path FROM held WHERE server = ?1 AND domain = ?2 \
                         ORDER BY drive, path LIMIT 1",
                        params![self.server(), self.domain()],
                        |r| r.get::<_, String>(0),
                    )
                    .optional()
                    .map_err(db_err)?
                {
                    return Err(FilesError::Local(LocalRefusal::ToCheck { path }));
                }
                let prefix = self.held_id_prefix();
                let upper = prefix
                    .strip_suffix(':')
                    .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
                let removed = tx
                    .execute(
                        "DELETE FROM meta WHERE key >= ?1 AND key < ?2",
                        params![prefix, upper],
                    )
                    .map_err(db_err)?;
                tx.commit().map_err(db_err)?;
                Ok(removed)
            },
        )
    }

    /// The files of `looked` were looked at, and `holds` came of it, while `drive` is still
    /// bound at `generation`: `lost` entries are forgotten, `seen_updates` refresh adopted
    /// `seen` rows, `displaced` pre-stop inodes are remembered, `verified_in_place`
    /// clears stale wildcard entries from earlier unreadable checks, and `last_copies` are
    /// noted ([`Self::last_copies`]) — all in one transaction.
    /// `false`, changing nothing, if `drive` was bound anew meanwhile.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn looked_at_in(
        &self,
        drive: &str,
        generation: &str,
        lost: &[&str],
        looked: &[&str],
        seen_updates: &[Seen],
        holds: &[Hold],
        displaced: &[(u64, u64, &str)],
        verified_in_place: &[(u64, u64)],
        last_copies: &[LastCopy],
    ) -> Result<bool, FilesError> {
        self.with_write_if(
            false,
            |&wrote| wrote,
            |conn| {
                let tx = to_write(conn)?;
                let same: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1 AND value = ?2)",
                        params![self.generation_key(drive), generation],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !same {
                    return Ok(false);
                }
                for table in ["seen", "materialized"] {
                    let gone = format!(
                        "DELETE FROM {table} WHERE server = ?1 AND domain = ?2 AND entry_id = ?3"
                    );
                    let mut gone = tx.prepare_cached(&gone).map_err(db_err)?;
                    for id in lost {
                        gone.execute(params![self.server(), self.domain(), id])
                            .map_err(db_err)?;
                    }
                }
                for seen in seen_updates {
                    let size = u64_to_i64(seen.size)?;
                    tx.prepare_cached(
                        "INSERT OR REPLACE INTO seen \
                         (server, domain, entry_id, drive, path, content_id, size_bytes, mtime_ns, inode) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                    )
                    .and_then(|mut row| {
                        row.execute(params![
                            self.server(),
                            self.domain(),
                            &seen.entry_id,
                            &seen.drive,
                            &seen.path,
                            &seen.content_id,
                            size,
                            seen.mtime_ns.to_string(),
                            seen.inode.to_string(),
                        ])
                    })
                    .map_err(db_err)?;
                }
                self.write_looks(&tx, looked, holds, displaced, verified_in_place)?;
                self.note_last_copies(&tx, last_copies)?;
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    fn last_copy_prefix(&self) -> String {
        format!("last_copy:{}:{}:", self.server(), self.domain())
    }

    fn note_last_copies(
        &self,
        tx: &rusqlite::Transaction<'_>,
        last_copies: &[LastCopy],
    ) -> Result<(), FilesError> {
        let prefix = self.last_copy_prefix();
        for (id, content_id) in last_copies {
            tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")
                .and_then(|mut row| row.execute(params![format!("{prefix}{id}"), content_id]))
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// The waiting puts whose bytes did not lie at their place any more after a stop: nothing
    /// that is saved there later was made over them, and nobody else may have them.
    pub(crate) fn last_copies(&self) -> Result<HashSet<LastCopy>, FilesError> {
        let prefix = self.last_copy_prefix();
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT substr(key, length(?1) + 1), value FROM meta WHERE key >= ?1 AND key < ?2",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![prefix, format!("{prefix}\u{10ffff}")], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// Its put is over: `copy` is noted no more.
    pub(crate) fn forget_last_copy(&self, copy: &LastCopy) -> Result<(), FilesError> {
        let key = format!("{}{}", self.last_copy_prefix(), copy.0);
        self.with_write(false, |conn| {
            conn.execute("DELETE FROM meta WHERE key = ?1", [key])
                .map(|_| ())
                .map_err(db_err)
        })
    }

    /// The files of `looked` were looked at, and `holds` came of it.
    pub(crate) fn looked_at(&self, looked: &[&str], holds: &[Hold]) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = to_write(conn)?;
            self.write_looks(&tx, looked, holds, &[], &[])?;
            tx.commit().map_err(db_err)
        })
    }

    fn write_looks(
        &self,
        tx: &rusqlite::Transaction<'_>,
        looked: &[&str],
        holds: &[Hold],
        displaced: &[(u64, u64, &str)],
        verified_in_place: &[(u64, u64)],
    ) -> Result<(), FilesError> {
        for &(dev, inode) in verified_in_place {
            if dev == 0 || inode == 0 {
                continue;
            }
            // Clear only the exact device-scoped wildcard for this volume; never touch
            // unscoped (dev=0) or legacy entries that may belong to another volume.
            tx.prepare_cached("DELETE FROM meta WHERE key = ?1")
                .and_then(|mut row| row.execute(params![self.held_id_key(dev, inode, 0, 0)]))
                .map_err(db_err)?;
        }
        for id in looked {
            tx.prepare_cached(
                "DELETE FROM unsure WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
            )
            .and_then(|mut row| row.execute(params![self.server(), self.domain(), id]))
            .map_err(db_err)?;
            tx.prepare_cached("DELETE FROM meta WHERE key = ?1")
                .and_then(|mut row| row.execute(params![self.server_had_key(id)]))
                .map_err(db_err)?;
        }
        for hold in holds {
            let file = &hold.file;
            tx.prepare_cached(
                "INSERT OR REPLACE INTO held VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,NULL)",
            )
            .and_then(|mut row| {
                row.execute(params![
                    self.server(),
                    self.domain(),
                    &file.drive,
                    &file.path,
                    Some(&file.entry_id).filter(|id| !id.is_empty()),
                    word(hold.why),
                    &file.content_id,
                    u64_to_i64(file.size).unwrap_or(i64::MAX),
                    file.mtime_ns.to_string(),
                    file.inode.to_string(),
                ])
            })
            .map_err(db_err)?;
            if file.inode != 0 && !matches!(hold.why, HeldWhy::Folder | HeldWhy::Back) {
                let (mtime_ns, size) = match hold.why {
                    HeldWhy::Missing | HeldWhy::Unread => (0, 0),
                    _ => (file.mtime_ns, file.size),
                };
                tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")
                    .and_then(|mut row| {
                        row.execute(params![
                            self.held_id_key(hold.dev, file.inode, mtime_ns, size),
                            &file.content_id,
                        ])
                    })
                    .map_err(db_err)?;
            }
        }
        for &(dev, inode, content_id) in displaced {
            if inode == 0 {
                continue;
            }
            tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")
                .and_then(|mut row| {
                    row.execute(params![self.held_id_key(dev, inode, 0, 0), content_id])
                })
                .map_err(db_err)?;
        }
        Ok(())
    }

    /// What is held of `drive`.
    pub(crate) fn holds(&self, drive: &str) -> Result<Vec<Hold>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT coalesce(entry_id, ''), drive, path, content_id, size_bytes, mtime_ns, \
                 inode, why, failed FROM held WHERE server = ?1 AND domain = ?2 AND drive = ?3 \
                 ORDER BY path",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![self.server(), self.domain(), drive], |r| {
                Ok(Hold {
                    file: map_seen(r)?,
                    dev: 0,
                    why: serde_json::from_str(&r.get::<_, String>(7)?).unwrap_or(HeldWhy::Differs),
                    failed: r.get(8)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// The rows whose file is the very one `file` names, wherever it was.
    pub(crate) fn rows_of(&self, file: &Seen) -> Result<Vec<Seen>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT entry_id, drive, path, content_id, size_bytes, mtime_ns, inode FROM seen \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND inode = ?4 AND mtime_ns = ?5",
            )
            .map_err(db_err)?;
        let (inode, mtime) = (file.inode.to_string(), file.mtime_ns.to_string());
        let rows = found
            .query_map(
                params![self.server(), self.domain(), &file.drive, inode, mtime],
                map_seen,
            )
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    /// The entries of `drive` that are held or not looked at yet.
    pub(crate) fn held_rows(&self, drive: &str) -> Result<HashSet<String>, FilesError> {
        #[cfg(test)]
        HELD_ROWS_READS.with(|n| n.set(n.get() + 1));
        let unsure = self.unsure(drive)?.into_iter();
        let holds = self.holds(drive)?.into_iter();
        let held = holds
            .filter(|hold| hold.why != HeldWhy::Back)
            .map(|hold| hold.file);
        Ok(unsure.chain(held).map(|file| file.entry_id).collect())
    }

    /// `hold` is held for another reason from now on, or, with none, no more; not one
    /// that was written anew since it was read.
    pub(crate) fn rehold(&self, hold: &Hold, why: Option<HeldWhy>) -> Result<bool, FilesError> {
        let file = &hold.file;
        let what = match why {
            Some(_) => "UPDATE held SET why = ?6, failed = NULL",
            None => "DELETE FROM held",
        };
        self.with_write_if(
            false,
            |&changed| changed,
            |conn| {
                conn.execute(
                    &format!(
                        "{what} WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND path = ?4 \
                         AND why = ?5 AND ?6 = ?6 AND mtime_ns = ?7 AND inode = ?8"
                    ),
                    params![
                        self.server(),
                        self.domain(),
                        &file.drive,
                        &file.path,
                        word(hold.why),
                        word(why.unwrap_or(hold.why)),
                        file.mtime_ns.to_string(),
                        file.inode.to_string(),
                    ],
                )
                .map(|changed| changed > 0)
                .map_err(db_err)
            },
        )
    }

    /// Note what went wrong last with `hold`.
    pub(crate) fn note_failure(&self, hold: &Hold, failed: Option<&str>) -> Result<(), FilesError> {
        let (file, why) = (&hold.file, word(hold.why));
        self.with_write(false, |conn| {
            conn.execute(
                "UPDATE held SET failed = coalesce(?6, failed) WHERE server = ?1 AND domain = ?2 \
                 AND drive = ?3 AND path = ?4 AND why = ?5",
                params![
                    self.server(),
                    self.domain(),
                    &file.drive,
                    &file.path,
                    why,
                    failed
                ],
            )
            .map(|_| ())
            .map_err(db_err)
        })
    }

    /// Apply a person's choice to `hold` in one transaction: `rehold`, and only where that
    /// changed the row, optionally `doubt` its seen row so the next pass reads it and `let_go`
    /// of earlier missing/back notes of the same file. Whether the row changed.
    pub(crate) fn choose_row(
        &self,
        hold: &Hold,
        why: Option<HeldWhy>,
        doubt: bool,
        let_go: bool,
        file_dev: u64,
    ) -> Result<bool, FilesError> {
        let file = &hold.file;
        self.with_write_if(
            false,
            |&changed| changed,
            |conn| {
                let tx = to_write(conn)?;
                let what = match why {
                    Some(_) => "UPDATE held SET why = ?6, failed = NULL",
                    None => "DELETE FROM held",
                };
                let changed = tx
                    .execute(
                        &format!(
                            "{what} WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND path = ?4 \
                             AND why = ?5 AND ?6 = ?6 AND mtime_ns = ?7 AND inode = ?8"
                        ),
                        params![
                            self.server(),
                            self.domain(),
                            &file.drive,
                            &file.path,
                            word(hold.why),
                            word(why.unwrap_or(hold.why)),
                            file.mtime_ns.to_string(),
                            file.inode.to_string(),
                        ],
                    )
                    .map_err(db_err)?;
                if changed == 0 {
                    return Ok(false);
                }
                if doubt {
                    tx.execute(
                        "UPDATE seen SET mtime_ns = '0' \
                         WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
                        params![self.server(), self.domain(), &file.entry_id],
                    )
                    .map_err(db_err)?;
                }
                if let_go {
                    tx.execute(
                        "UPDATE held SET mtime_ns = '0', inode = '0' WHERE server = ?1 AND domain = ?2 \
                         AND inode = ?3 AND mtime_ns = ?4 AND why IN (?5, ?6, ?7)",
                        params![
                            self.server(),
                            self.domain(),
                            file.inode.to_string(),
                            file.mtime_ns.to_string(),
                            word(HeldWhy::Missing),
                            word(HeldWhy::Back),
                            word(HeldWhy::Copy),
                        ],
                    )
                    .map_err(db_err)?;
                    self.delete_matching_held_ids(
                        &tx,
                        file_dev,
                        file.inode,
                        file.mtime_ns,
                        file.size,
                    )?;
                }
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    /// A person has sent the held `file`, or keeper handled it in place: nothing else that
    /// was said of it holds it again.
    pub(crate) fn release_held_note(&self, file: &Seen, file_dev: u64) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = to_write(conn)?;
            tx.execute(
                "UPDATE held SET mtime_ns = '0', inode = '0' WHERE server = ?1 AND domain = ?2 \
                 AND inode = ?3 AND mtime_ns = ?4 AND why IN (?5, ?6)",
                params![
                    self.server(),
                    self.domain(),
                    file.inode.to_string(),
                    file.mtime_ns.to_string(),
                    word(HeldWhy::Missing),
                    word(HeldWhy::Back),
                ],
            )
            .map_err(db_err)?;
            self.delete_matching_held_ids(&tx, file_dev, file.inode, file.mtime_ns, file.size)?;
            tx.commit().map_err(db_err)
        })
    }

    /// In `tx`, the rows of `drive` in `tables` go, and with them what is known of its files
    /// here. Those that are not sure or held are looked at once more, by the next walk of its
    /// folder.
    pub(super) fn drop_rows(
        &self,
        tx: &rusqlite::Transaction<'_>,
        drive: &str,
        tables: &[&str],
    ) -> rusqlite::Result<()> {
        let of = params![self.server(), self.domain(), drive];
        for table in ["unsure", "held"] {
            tx.execute(
                &format!(
                    "INSERT OR IGNORE INTO unwalked SELECT server, domain, drive FROM {table} \
                     WHERE server = ?1 AND domain = ?2 AND drive = ?3 LIMIT 1"
                ),
                of,
            )?;
        }
        for table in tables.iter().chain(&["unsure", "held"]) {
            tx.execute(
                &format!("DELETE FROM {table} WHERE server = ?1 AND domain = ?2 AND drive = ?3"),
                of,
            )?;
        }
        Ok(())
    }

    /// A fetch of `entry_id` that was begun is given up; its row is what it was before.
    pub(crate) fn end_flight(&self, entry_id: &str) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            conn.execute(
                "UPDATE materialized SET fetch_tmp = NULL, fetch_done = NULL \
                 WHERE server = ?1 AND domain = ?2 AND entry_id = ?3 AND fetch_tmp IS NOT NULL",
                params![self.server(), self.domain(), entry_id],
            )
            .map(|_| ())
            .map_err(db_err)
        })
    }

    /// The drives with a folder here whose files were not all looked at since the stop.
    pub(crate) fn unwalked(&self) -> Result<Vec<String>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT drive FROM unwalked AS u WHERE server = ?1 AND domain = ?2 \
                 AND EXISTS (SELECT 1 FROM drives AS d WHERE d.server = u.server \
                  AND d.domain = u.domain AND d.drive = u.drive AND d.folder IS NOT NULL)",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![self.server(), self.domain()], |r| r.get(0))
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    pub(crate) fn is_unwalked(&self, drive: &str) -> Result<bool, FilesError> {
        Ok(self.unwalked()?.iter().any(|one| one == drive))
    }

    /// `hold` is held no more, and its drive's files are looked at once more: this one, and
    /// those no row speaks of.
    pub(crate) fn look_again(&self, hold: &Hold) -> Result<(), FilesError> {
        self.with_write(false, |conn| {
            let tx = to_write(conn)?;
            let file = &hold.file;
            let of = params![self.server(), self.domain(), &file.drive];
            tx.execute("INSERT OR IGNORE INTO unwalked VALUES (?1, ?2, ?3)", of)
                .map_err(db_err)?;
            tx.execute(
                "INSERT OR REPLACE INTO unsure SELECT server, domain, entry_id, drive, path, \
                  content_id, size_bytes, mtime_ns, inode FROM seen \
                 WHERE server = ?1 AND domain = ?2 AND entry_id = ?3",
                params![self.server(), self.domain(), &file.entry_id],
            )
            .map_err(db_err)?;
            tx.execute(
                "DELETE FROM held WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND path = ?4",
                params![self.server(), self.domain(), &file.drive, &file.path],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)
        })
    }

    /// Record `holds` from a walk of `drive` and, when `done`, mark `drive` walked — only while
    /// `drive` is still bound at `generation`. `false`, changing nothing, if it was bound anew.
    pub(crate) fn finish_walk(
        &self,
        drive: &str,
        generation: &str,
        holds: &[Hold],
        last_copies: &[LastCopy],
        done: bool,
    ) -> Result<bool, FilesError> {
        self.with_write_if(
            false,
            |&wrote| wrote,
            |conn| {
                let tx = to_write(conn)?;
                let same: bool = tx
                    .query_row(
                        "SELECT EXISTS (SELECT 1 FROM meta WHERE key = ?1 AND value = ?2)",
                        params![self.generation_key(drive), generation],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?;
                if !same {
                    return Ok(false);
                }
                self.write_looks(&tx, &[], holds, &[], &[])?;
                self.note_last_copies(&tx, last_copies)?;
                if done {
                    tx.execute(
                        "DELETE FROM unwalked WHERE server = ?1 AND domain = ?2 AND drive = ?3",
                        params![self.server(), self.domain(), drive],
                    )
                    .map_err(db_err)?;
                    self.clear_stop_folders(&tx, drive).map_err(db_err)?;
                }
                tx.commit().map_err(db_err)?;
                Ok(true)
            },
        )
    }

    /// The entries of `drive` a fetch of which was begun, and whether a row speaks of a file
    /// of theirs that was here before.
    pub(crate) fn flights(&self, drive: &str) -> Result<Vec<(String, bool)>, FilesError> {
        let conn = self.conn()?;
        let mut found = conn
            .prepare_cached(
                "SELECT entry_id, EXISTS (SELECT 1 FROM seen AS s WHERE s.server = m.server \
                  AND s.domain = m.domain AND s.entry_id = m.entry_id) FROM materialized AS m \
                 WHERE server = ?1 AND domain = ?2 AND drive = ?3 AND fetch_tmp IS NOT NULL",
            )
            .map_err(db_err)?;
        let rows = found
            .query_map(params![self.server(), self.domain(), drive], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .map_err(db_err)?;
        rows.collect::<Result<_, _>>().map_err(db_err)
    }

    fn server_had_key(&self, entry_id: &str) -> String {
        format!("server_had:{}:{}:{entry_id}", self.server(), self.domain())
    }

    /// Whether a restored `unsure` row's bytes were already known to be on the server before
    /// departure wiped `materialized`.
    pub(crate) fn restored_server_had(
        &self,
        entry_id: &str,
        content_id: &str,
        inode: u64,
    ) -> Result<bool, FilesError> {
        let conn = self.conn()?;
        let found: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![self.server_had_key(entry_id)],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        Ok(found.is_some_and(|saved| inode == 0 || saved == content_id))
    }

    pub(super) fn after_stop_meta_prefixes(&self) -> [String; 5] {
        [
            format!("held_id:{}:{}:", self.server(), self.domain()),
            format!("last_copy:{}:{}:", self.server(), self.domain()),
            format!("stop_dirid:{}:{}:", self.server(), self.domain()),
            format!("stop_dirat:{}:{}:", self.server(), self.domain()),
            format!("own_save:{}:{}:", self.server(), self.domain()),
        ]
    }

    /// Clear `ended_whole`/`ending` so an unclean stop after writing `laid-by/` is always caught
    /// by `note_run` on the next boot, even when `seen`/`materialized`/`pending`/`held` were empty.
    pub(crate) fn clear_ended_whole(&self) -> Result<(), FilesError> {
        self.with_write_if(
            false,
            |&changed| changed > 0,
            |conn| {
                conn.execute("DELETE FROM meta WHERE key IN (?1, ?2)", [ENDED, ENDING])
                    .map_err(db_err)
            },
        )?;
        Ok(())
    }

    /// Snapshot all post-stop hold state of this `(server, domain)` before `delete_domain_rows`
    /// clears it on departure. Returns `Ok(None)` when nothing post-stop is active.
    pub(crate) fn snapshot_after_stop(&self) -> Result<Option<AfterStopSnapshot>, FilesError> {
        let conn = self.conn()?;
        let run: String = conn
            .query_row("SELECT value FROM meta WHERE key = ?1", [RUN], |r| r.get(0))
            .optional()
            .map_err(db_err)?
            .unwrap_or_else(super::boot::run);

        let mut held_stmt = conn
            .prepare(
                "SELECT drive, path, entry_id, why, content_id, size_bytes, mtime_ns, inode, failed \
                 FROM held WHERE server = ?1 AND domain = ?2 ORDER BY drive, path",
            )
            .map_err(db_err)?;
        let held: Vec<HeldRowSnapshot> = held_stmt
            .query_map(params![self.server(), self.domain()], |r| {
                Ok(HeldRowSnapshot {
                    drive: r.get(0)?,
                    path: r.get(1)?,
                    entry_id: r.get(2)?,
                    why: r.get(3)?,
                    content_id: r.get(4)?,
                    size_bytes: r.get(5)?,
                    mtime_ns: r.get(6)?,
                    inode: r.get(7)?,
                    failed: r.get(8)?,
                })
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;

        let mut unsure_stmt = conn
            .prepare(
                "SELECT u.entry_id, u.drive, u.path, u.content_id, u.size_bytes, u.mtime_ns, u.inode, \
                        (EXISTS ( \
                            SELECT 1 FROM materialized AS m \
                            WHERE m.server = u.server AND m.domain = u.domain AND m.entry_id = u.entry_id \
                              AND (u.inode = '0' OR m.content_id = u.content_id) \
                              AND NOT (m.local_origin <> 0 AND m.synced_at_ms IS NULL) \
                        ) OR EXISTS ( \
                            SELECT 1 FROM meta AS k \
                            WHERE k.key = ('server_had:' || u.server || ':' || u.domain || ':' || u.entry_id) \
                              AND (u.inode = '0' OR k.value = u.content_id) \
                        )) AS server_had \
                 FROM unsure AS u WHERE u.server = ?1 AND u.domain = ?2 ORDER BY u.drive, u.path",
            )
            .map_err(db_err)?;
        let unsure: Vec<SeenRowSnapshot> = unsure_stmt
            .query_map(params![self.server(), self.domain()], |r| {
                Ok(SeenRowSnapshot {
                    entry_id: r.get(0)?,
                    drive: r.get(1)?,
                    path: r.get(2)?,
                    content_id: r.get(3)?,
                    size_bytes: r.get(4)?,
                    mtime_ns: r.get(5)?,
                    inode: r.get(6)?,
                    server_had: r.get::<_, i64>(7)? != 0,
                })
            })
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;

        let mut unwalked_stmt = conn
            .prepare("SELECT drive FROM unwalked WHERE server = ?1 AND domain = ?2 ORDER BY drive")
            .map_err(db_err)?;
        let unwalked: Vec<String> = unwalked_stmt
            .query_map(params![self.server(), self.domain()], |r| r.get(0))
            .map_err(db_err)?
            .collect::<Result<_, _>>()
            .map_err(db_err)?;

        let mut meta = Vec::new();
        for prefix in self.after_stop_meta_prefixes() {
            let upper = prefix
                .strip_suffix(':')
                .map_or_else(|| format!("{prefix}\u{10ffff}"), |head| format!("{head};"));
            let mut stmt = conn
                .prepare("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2 ORDER BY key")
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![prefix, upper], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })
                .map_err(db_err)?;
            for row in rows {
                meta.push(row.map_err(db_err)?);
            }
        }

        let snap = AfterStopSnapshot {
            run,
            held,
            unsure,
            unwalked,
            meta,
        };
        Ok((!snap.is_empty()).then_some(snap))
    }

    /// Restore a laid-by post-stop hold snapshot into `files.sqlite` inside one transaction before
    /// the domain reopens. Restores matching `seen` rows for every restored `unsure` entry so
    /// `look_at_rows` inspects them rather than treating them as newly written, and normalizes
    /// `held_id:` device ids to `0` if the system rebooted since the snapshot was taken.
    pub(crate) fn restore_after_stop(&self, snap: &AfterStopSnapshot) -> Result<(), FilesError> {
        if snap.is_empty() {
            return Ok(());
        }
        let same_run = !snap.run.is_empty() && super::boot::is(&snap.run);
        let prefixes = self.after_stop_meta_prefixes();
        let held_id_prefix = &prefixes[0];
        let stop_dirid_prefix = &prefixes[2];
        let stop_dirat_prefix = &prefixes[3];
        self.with_write(true, |conn| {
            let tx = to_write(conn)?;
            for row in &snap.held {
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO held \
                     (server, domain, drive, path, entry_id, why, content_id, size_bytes, mtime_ns, inode, failed) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                )
                .and_then(|mut stmt| {
                    stmt.execute(params![
                        self.server(),
                        self.domain(),
                        &row.drive,
                        &row.path,
                        row.entry_id.as_deref(),
                        &row.why,
                        &row.content_id,
                        row.size_bytes,
                        &row.mtime_ns,
                        &row.inode,
                        row.failed.as_deref(),
                    ])
                })
                .map_err(db_err)?;
            }
            for row in &snap.unsure {
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO unsure \
                     (server, domain, entry_id, drive, path, content_id, size_bytes, mtime_ns, inode) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .and_then(|mut stmt| {
                    stmt.execute(params![
                        self.server(),
                        self.domain(),
                        &row.entry_id,
                        &row.drive,
                        &row.path,
                        &row.content_id,
                        row.size_bytes,
                        &row.mtime_ns,
                        &row.inode,
                    ])
                })
                .map_err(db_err)?;
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO seen \
                     (server, domain, entry_id, drive, path, content_id, size_bytes, mtime_ns, inode) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                )
                .and_then(|mut stmt| {
                    stmt.execute(params![
                        self.server(),
                        self.domain(),
                        &row.entry_id,
                        &row.drive,
                        &row.path,
                        &row.content_id,
                        row.size_bytes,
                        &row.mtime_ns,
                        &row.inode,
                    ])
                })
                .map_err(db_err)?;
                if row.server_had {
                    tx.prepare_cached("INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)")
                        .and_then(|mut stmt| {
                            stmt.execute(params![
                                self.server_had_key(&row.entry_id),
                                &row.content_id
                            ])
                        })
                        .map_err(db_err)?;
                }
            }
            for drive in &snap.unwalked {
                tx.prepare_cached(
                    "INSERT OR IGNORE INTO unwalked (server, domain, drive) VALUES (?1, ?2, ?3)",
                )
                .and_then(|mut stmt| stmt.execute(params![self.server(), self.domain(), drive]))
                .map_err(db_err)?;
            }
            for (key, value) in &snap.meta {
                if !prefixes.iter().any(|p| key.starts_with(p)) {
                    continue;
                }
                let restored_key = if !same_run && key.starts_with(held_id_prefix) {
                    normalize_held_id_key_dev(key)
                } else {
                    key.clone()
                };
                // A reboot while left may have caused `note_run` to copy post-stop `dirid:`/`dirat:`
                // into `stop_dirid:`/`stop_dirat:`; the laid-by snapshot carries the true pre-stop
                // folder ids and must replace those shadowed keys.
                let sql = if key.starts_with(stop_dirid_prefix) || key.starts_with(stop_dirat_prefix)
                {
                    "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)"
                } else {
                    "INSERT OR IGNORE INTO meta (key, value) VALUES (?1, ?2)"
                };
                tx.prepare_cached(sql)
                    .and_then(|mut stmt| stmt.execute(params![restored_key, value]))
                    .map_err(db_err)?;
            }
            clear_ended_whole_tx(&tx)?;
            tx.commit().map_err(db_err)
        })
    }

    /// Fail-closed fallback when a laid-by `after-stop.json` snapshot is unreadable on rejoin:
    /// mark every bound drive of this `(server, domain)` unwalked so nothing leaves unchecked.
    pub(crate) fn mark_bound_drives_unwalked(&self) -> Result<(), FilesError> {
        self.with_write(true, |conn| {
            let tx = to_write(conn)?;
            tx.execute(
                "INSERT OR IGNORE INTO unwalked (server, domain, drive) \
                 SELECT server, domain, drive FROM drives \
                 WHERE server = ?1 AND domain = ?2 AND folder IS NOT NULL",
                params![self.server(), self.domain()],
            )
            .map_err(db_err)?;
            clear_ended_whole_tx(&tx)?;
            tx.commit().map_err(db_err)
        })
    }
}
