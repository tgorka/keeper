//! Owner-only storage. A missing lease or a denial marker always wins over SQLite.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OpenFlags};
use rustix::{fs::OFlags, process::geteuid};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{decimal, digest, Manifest, INVALID, PLAIN, PROFILE, RULED};

const DAY_MS: u64 = 86_400_000;
const ACTIVE: &str = "active.sqlite";
const ACTIVE_SIDECARS: [&str; 3] = [
    "active.sqlite-journal",
    "active.sqlite-wal",
    "active.sqlite-shm",
];
const STAGING: &str = "staging.sqlite";
const STAGING_SIDECARS: [&str; 3] = [
    "staging.sqlite-journal",
    "staging.sqlite-wal",
    "staging.sqlite-shm",
];
const PART: &str = "lease.part";

#[derive(PartialEq, Serialize, Deserialize)]
pub(super) struct Meta {
    version: String,
    client: String,
    pub domain: String,
    pub profile: String,
    pub generation: String,
    pub epoch: String,
    /// The rule by which what is marked private was kept out of it. A snapshot of
    /// another rule, or of none, is no snapshot.
    private: String,
}

/// The number of that rule here. It rises when the rule's answers change, or what is
/// kept out by it.
const PRIVATE: &str = "2";

impl Meta {
    pub fn new(client: &str, manifest: &Manifest) -> Self {
        Self {
            version: manifest.version.to_string(),
            client: client.into(),
            domain: manifest.domain.clone(),
            profile: manifest.profile.clone(),
            generation: manifest.generation.clone(),
            epoch: manifest.epoch.clone(),
            private: PRIVATE.to_owned(),
        }
    }

    /// Whether it is of a replica of `version`.
    pub fn is(&self, version: u8) -> bool {
        self.version == version.to_string()
    }

    /// Whether what one holds is a base for the other. The files of either
    /// version are the same, byte for byte.
    pub fn same_scope(&self, other: &Self) -> bool {
        self.client == other.client
            && self.domain == other.domain
            && self.profile == other.profile
            && self.epoch == other.epoch
            && self.private == other.private
    }

    /// What `db` says it is of.
    fn read(db: &Connection) -> Result<Self> {
        let mut statement = db.prepare("SELECT key,value FROM meta")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, Value::String(row.get(1)?))))?;
        let rows = rows.collect::<rusqlite::Result<serde_json::Map<String, Value>>>()?;
        serde_json::from_value(Value::Object(rows)).map_err(|_| anyhow::anyhow!(INVALID))
    }

    fn entries(&self) -> [(&'static str, &str); 7] {
        [
            ("version", &self.version),
            ("client", &self.client),
            ("domain", &self.domain),
            ("profile", &self.profile),
            ("generation", &self.generation),
            ("epoch", &self.epoch),
            ("private", &self.private),
        ]
    }

    pub fn write(&self, db: &Connection) -> Result<()> {
        db.execute("DELETE FROM meta", [])?;
        let mut insert = db.prepare("INSERT INTO meta VALUES (?,?)")?;
        for (key, value) in self.entries() {
            insert.execute(params![key, value])?;
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Lease {
    #[serde(flatten)]
    meta: Meta,
    verified: u64,
    expires: u64,
}

pub(super) fn now() -> Result<u64> {
    Ok(SystemTime::now()
        .duration_since(UNIX_EPOCH)?
        .as_millis()
        .try_into()?)
}

impl Lease {
    fn validate(&self, client: &str) -> Result<()> {
        let t = now()?;
        ensure!(
            (self.meta.is(PLAIN) || self.meta.is(RULED))
                && !client.trim().is_empty()
                && self.meta.client == client
                && !self.meta.domain.trim().is_empty()
                && self.meta.profile == PROFILE
                && decimal(&self.meta.epoch)
                && digest(&self.meta.generation)
                && self.verified <= t + 5_000
                && t < self.expires
                && self.verified < self.expires
                && self.expires - self.verified <= DAY_MS,
            INVALID
        );
        Ok(())
    }
}

fn private(st: &Metadata) -> bool {
    st.uid() == geteuid().as_raw() && st.mode() & 0o077 == 0
}

pub(super) fn private_root(root: &Path) -> Result<()> {
    let st = root.symlink_metadata()?;
    ensure!(st.is_dir() && private(&st), INVALID);
    Ok(())
}

fn checked_file(st: &Metadata) -> Result<()> {
    ensure!(st.is_file() && st.nlink() == 1 && private(st), INVALID);
    Ok(())
}

fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    options
        .mode(0o600)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32);
    options
}

fn read_private(path: &Path) -> Result<File> {
    let file = options().read(true).open(path)?;
    checked_file(&file.metadata()?)?;
    Ok(file)
}

pub(super) fn lock(root: &Path) -> Result<File> {
    let file = options()
        .append(true)
        .create(true)
        .open(root.join("sync.lock"))?;
    checked_file(&file.metadata()?)?;
    file.try_lock()?;
    Ok(file)
}

/// [`lock`] for the one who writes. Whoever only looks whether anybody does
/// ([`super::renewing`]) has it for an instant, which is no reason to give up.
pub(super) fn writer(root: &Path) -> Result<File> {
    for _ in 0..5 {
        if let Ok(file) = lock(root) {
            return Ok(file);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    lock(root)
}

fn absent(path: &Path) -> bool {
    matches!(path.symlink_metadata(), Err(e) if e.kind() == ErrorKind::NotFound)
}

/// The device, inode, length and time of a published snapshot's file.
pub type Stamp = (u64, u64, u64, i64, i64);

pub(super) fn stamp(root: &Path) -> Result<Stamp> {
    ensure!(absent(&root.join("denied")), INVALID);
    // A published database is self-contained. Never replay another image's journal.
    for name in ACTIVE_SIDECARS {
        ensure!(absent(&root.join(name)), INVALID);
    }
    let st = root.join(ACTIVE).symlink_metadata()?;
    checked_file(&st)?;
    Ok((st.dev(), st.ino(), st.len(), st.mtime(), st.mtime_nsec()))
}

/// The lease of the snapshot that is there, and which file that is.
fn lease(root: &Path, client: &str) -> Result<(Stamp, Lease)> {
    private_root(root)?;
    let stamp = stamp(root)?;
    let file = read_private(&root.join("lease"))?;
    ensure!(file.metadata()?.len() <= 8192, INVALID);
    let lease: Lease = serde_json::from_reader(file).map_err(|_| anyhow::anyhow!(INVALID))?;
    lease.validate(client)?;
    Ok((stamp, lease))
}

pub(super) fn leased(root: &Path, client: &str) -> Result<Duration> {
    let (_, lease) = lease(root, client)?;
    Ok(Duration::from_millis(lease.expires.saturating_sub(now()?)))
}

pub(super) fn snapshot(root: &Path, client: &str) -> Result<(Connection, Meta)> {
    let (start, lease) = lease(root, client)?;
    let db = Connection::open_with_flags(
        root.canonicalize()?.join(ACTIVE),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    {
        let mut statement = db.prepare("SELECT key,value FROM meta")?;
        let mut rows = statement.query([])?;
        let mut expected = std::collections::HashMap::from(lease.meta.entries());
        while let Some(row) = rows.next()? {
            let key: String = row.get(0)?;
            let value: String = row.get(1)?;
            ensure!(
                expected.remove(key.as_str()) == Some(value.as_str()),
                INVALID
            );
        }
        ensure!(expected.is_empty(), INVALID);
    }
    ensure!(lease.meta.private == PRIVATE, INVALID);
    ensure!(stamp(root)? == start, INVALID);
    lease.validate(client)?;
    Ok((db, lease.meta))
}

fn unlink(root: &Path, name: &str) -> io::Result<()> {
    match fs::remove_file(root.join(name)) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn sync_dir(root: &Path) -> io::Result<()> {
    File::open(root)?.sync_all()
}

pub(super) fn block(root: &Path) -> Result<()> {
    let marker = options()
        .create_new(true)
        .write(true)
        .open(root.join("denied"));
    let revoked = unlink(root, "lease");
    if let Err(error) = marker {
        if error.kind() != ErrorKind::AlreadyExists {
            return Err(error.into());
        }
    }
    revoked?;
    sync_dir(root)?;
    Ok(())
}

pub(super) fn clean_stage(root: &Path) -> Result<()> {
    for name in [PART, STAGING].into_iter().chain(STAGING_SIDECARS) {
        unlink(root, name)?;
    }
    Ok(())
}

/// Take away everything but the stage an interrupted refresh left: the snapshot
/// that may not be read any more, and a lease that was not given.
pub(super) fn keep_stage(root: &Path) -> Result<()> {
    for name in [PART, ACTIVE].into_iter().chain(ACTIVE_SIDECARS) {
        unlink(root, name)?;
    }
    sync_dir(root)?;
    Ok(())
}

/// Whether the snapshot may not be read: it was refused, or a refresh has begun
/// to write the next one, or was killed at it.
pub(super) fn denied(root: &Path) -> bool {
    !absent(&root.join("denied"))
}

pub(super) fn purge(root: &Path) -> Result<()> {
    // Attempt all three even if one path is damaged. Removing PART also
    // prevents an in-flight refresh from installing a lease after refusal.
    let blocked = block(root);
    let staged = clean_stage(root);
    let active = unlink(root, ACTIVE);
    blocked?;
    staged?;
    active?;
    for name in ACTIVE_SIDECARS {
        unlink(root, name)?;
    }
    sync_dir(root)?;
    Ok(())
}

pub(super) fn pending_lease(root: &Path) -> Result<File> {
    Ok(options()
        .create_new(true)
        .write(true)
        .open(root.join(PART))?)
}

pub(super) fn stage(root: &Path, reuse: bool) -> Result<Connection> {
    let path = root.canonicalize()?.join(STAGING);
    let mut file = options().create_new(true).write(true).open(&path)?;
    if reuse {
        let mut source = read_private(&root.join(ACTIVE))?;
        io::copy(&mut source, &mut file)?;
    }
    let new = file.metadata()?.len() == 0;
    drop(file);
    if new {
        // Where keeper's data is protected any other empty file is damage.
        let address = keeper_paths::sqlite::address(&path, keeper_paths::sqlite::JUST_MADE);
        return writable(Path::new(&address));
    }
    writable(&path)
}

/// The stage that an interrupted refresh left, where it is of the same device,
/// domain, profile and epoch as `meta`. Any other is taken away: another's, one
/// cut off in the middle of a write, and one older than a lease may be.
pub(super) fn resume(root: &Path, meta: &Meta) -> Result<Option<Connection>> {
    let held = || -> Result<Connection> {
        for name in STAGING_SIDECARS {
            ensure!(absent(&root.join(name)), INVALID);
        }
        let path = root.canonicalize()?.join(STAGING);
        ensure!(recent(&read_private(&path)?)?, INVALID);
        let db = writable(&path)?;
        ensure!(Meta::read(&db)?.same_scope(meta), INVALID);
        Ok(db)
    };
    if absent(&root.join(STAGING)) {
        return Ok(None);
    }
    match held() {
        Ok(db) => Ok(Some(db)),
        Err(_) => {
            drop_stage(root)?;
            Ok(None)
        }
    }
}

fn drop_stage(root: &Path) -> Result<()> {
    for name in [STAGING].into_iter().chain(STAGING_SIDECARS) {
        unlink(root, name)?;
    }
    Ok(())
}

/// Whether it was written no longer ago than a lease may run.
fn recent(stage: &File) -> Result<bool> {
    let age = SystemTime::now().duration_since(stage.metadata()?.modified()?)?;
    Ok(age <= Duration::from_millis(DAY_MS))
}

/// Take away a stage that is too old to go on from, whether or not the server is
/// heard: private text does not lie here for longer than a lease would let it.
pub(super) fn drop_old_stage(root: &Path) -> Result<()> {
    if !absent(&root.join(STAGING))
        && !read_private(&root.join(STAGING)).is_ok_and(|stage| recent(&stage).unwrap_or(false))
    {
        drop_stage(root)?;
    }
    Ok(())
}

/// Whether the stage an interrupted refresh left is of `version`.
pub(super) fn staged(root: &Path, version: u8) -> bool {
    let path = root.join(STAGING);
    let meta = || -> Result<Meta> {
        read_private(&path)?;
        Meta::read(&Connection::open_with_flags(
            root.canonicalize()?.join(STAGING),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?)
    };
    // One that cannot be read is nobody's: it goes, too.
    !absent(&path) && meta().map_or(true, |meta| meta.is(version))
}

/// Whether nobody refused the device since this refresh began: a refusal takes the
/// lease it is to write away.
pub(super) fn undenied(root: &Path) -> bool {
    !absent(&root.join(PART))
}

fn writable(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    // projection::apply checks every foreign key in bulk before commit.
    db.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA foreign_keys=OFF; PRAGMA secure_delete=ON;
         PRAGMA temp_store=MEMORY; PRAGMA journal_mode=DELETE; PRAGMA synchronous=FULL;",
    )?;
    Ok(db)
}

pub(super) fn publish(
    root: &Path,
    mut pending: &mut File,
    meta: Meta,
    expires: u64,
    changed: bool,
) -> Result<()> {
    let verified = now()?;
    let lease = Lease {
        meta,
        verified,
        expires: expires.min(verified + DAY_MS),
    };
    lease.validate(&lease.meta.client)?;
    serde_json::to_writer(&mut pending, &lease)?;
    pending.sync_all()?;
    checked_file(&pending.metadata()?)?;
    if changed {
        fs::rename(root.join(STAGING), root.join(ACTIVE))?;
    }
    fs::rename(root.join(PART), root.join("lease"))?;
    sync_dir(root)?;
    if changed {
        fs::remove_file(root.join("denied"))?;
        sync_dir(root)?;
    }
    Ok(())
}
