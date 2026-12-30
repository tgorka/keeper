//! The databases this device holds (R-HQ-17): one replica per server,
//! database and actor under `Platform::data_dir()`, at
//! `hq/servers/<server>/<database>/<actor>.sqlite`, plus
//! `hq/local/local.sqlite` for what is written while no server is paired. The
//! two namespaces never meet, whatever a server is called. The whole `hq/`
//! tree is kept out of device backup.
//!
//! Which databases sync is the server's answer to `GET /databases`. What it
//! last said is kept beside the replicas ([`Authorization`], no secret in
//! it), so a restart opens every held replica local-only and links only what
//! that answer — or the next — authorised; a device the server did not know
//! links nothing until an answer knows it again.
//!
//! Which server this device last synced with is kept too
//! ([`remember_server`], its base URL and nothing else): with the address
//! cleared, that server's replicas stay listed and written to, and what is
//! written waits in each one's outbox — no request is made.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::routes::is_database_name;
use keeper_ports::server::ServerUrl;

/// The directory under the data dir every replica lives in.
pub fn root(data_dir: &Path) -> PathBuf {
    data_dir.join("hq")
}

/// The replica of what is written while no server is paired.
pub fn local_replica(data_dir: &Path) -> PathBuf {
    root(data_dir).join("local").join("local.sqlite")
}

/// The server this device last held replicas of with a pairing.
pub(crate) fn last_server_file(data_dir: &Path) -> PathBuf {
    root(data_dir).join("last-server.json")
}

#[derive(Serialize, Deserialize)]
struct LastServer {
    server: String,
}

/// Fail closed (`Err(InvalidData)`) if `hq/` is a symbolic link or
/// non-directory (used for files stored directly under `hq/`).
fn reject_linked_hq_root(data_dir: &Path) -> std::io::Result<()> {
    let hq_dir = root(data_dir);
    match std::fs::symlink_metadata(&hq_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "refusing to traverse a symbolic link in hq root path",
        )),
        Ok(meta) if !meta.is_dir() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "hq root path is not a directory",
        )),
        Ok(_) => Ok(()),
    }
}

/// Remember `server` as the one this device last synced with; a no-op when
/// it already is. Refuses symlinked `hq/` or symlinked `last-server.json` /
/// staging files.
pub fn remember_server(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
    reject_linked_hq_root(data_dir)?;
    let path = last_server_file(data_dir);
    let staged = path.with_extension("json.new");
    reject_linked_file(&path)?;
    reject_linked_file(&staged)?;
    if remembered_server(data_dir).as_ref() == Some(server) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(&LastServer {
        server: server.as_str().to_owned(),
    })
    .map_err(std::io::Error::other)?;
    use std::io::Write as _;
    let written = std::fs::File::create(&staged)
        .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&staged, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written
}

/// The server this device last synced with; nothing kept, unreadable,
/// symlinked, or no longer an address the grammar takes is none.
pub fn remembered_server(data_dir: &Path) -> Option<ServerUrl> {
    if reject_linked_hq_root(data_dir).is_err() {
        return None;
    }
    let path = last_server_file(data_dir);
    if reject_linked_file(&path).is_err() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let last: LastServer = serde_json::from_slice(&bytes).ok()?;
    ServerUrl::parse(&last.server).ok().flatten()
}

/// Whether this device remembers a server and nobody can read which.
pub fn is_remembered_unread(data_dir: &Path) -> bool {
    let kept = std::fs::symlink_metadata(last_server_file(data_dir));
    let is_kept = !matches!(kept, Err(error) if error.kind() == std::io::ErrorKind::NotFound);
    is_kept && remembered_server(data_dir).is_none()
}

/// Forget that this device synced with `server`, when it is the one kept.
pub fn forget_server(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
    reject_linked_hq_root(data_dir)?;
    let path = last_server_file(data_dir);
    reject_linked_file(&path)?;
    if remembered_server(data_dir).as_ref() != Some(server) {
        return Ok(());
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// One server's directory.
pub fn server_dir(data_dir: &Path, server: &ServerUrl) -> PathBuf {
    root(data_dir).join("servers").join(server.dir_name())
}

/// One database's replica of `actor`.
pub fn replica(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    server_dir(data_dir, server)
        .join(database)
        .join(format!("{actor}.sqlite"))
}

/// One database's files state directory for `actor`, beside its replica: the
/// waiting puts, the drafts, the cache and the upload plans.
pub fn files_state(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("files")
}

/// Whose files state lies beside a replica, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesBeside {
    /// The server as its settings name it.
    pub server: String,
    pub actor: String,
    pub state: PathBuf,
}

/// What [`replica`] and [`files_state`] put together, read from a linked `spec` of theirs. `None`:
/// it is no such spec.
#[must_use]
pub fn files_beside(spec: &keeper_ports::ReplicaSpec) -> Option<FilesBeside> {
    let base = &spec.link.as_ref()?.base_url;
    let server = base.strip_suffix(&spec.database)?.strip_suffix('/')?;
    let actor = spec.path.file_name()?.to_str()?.strip_suffix(".sqlite")?;
    Some(FilesBeside {
        server: server.to_owned(),
        actor: actor.to_owned(),
        state: spec.path.with_extension("files"),
    })
}

/// Every [`files_state`] on this device, whichever server, database and actor it is of, also of those
/// it is not signed in to now. Links are not followed.
///
/// # Errors
/// A folder that is there cannot be read: then not all of them are known.
pub fn files_states(data_dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let folders = |at: &Path| -> std::io::Result<Vec<PathBuf>> {
        let entries = match std::fs::read_dir(at) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            entries => entries?,
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                found.push(entry.path());
            }
        }
        Ok(found)
    };
    reject_linked_servers_root(data_dir)?;
    let mut states = Vec::new();
    for server in folders(&root(data_dir).join("servers"))? {
        for database in folders(&server)? {
            states.extend(folders(&database)?);
        }
    }
    states.retain(|path| path.extension().is_some_and(|kind| kind == "files"));
    states.sort();
    Ok(states)
}

/// The [`files_state`] of `actor` in every database of `server` that has one here, by its name, also
/// of those the person left. What cannot be read, or is reached through a link, is left out.
#[must_use]
pub fn files_states_of(data_dir: &Path, server: &ServerUrl, actor: &str) -> Vec<(String, PathBuf)> {
    let entries = std::fs::read_dir(server_dir(data_dir, server));
    let names = entries.into_iter().flatten().flatten();
    let mut states: Vec<_> = names
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_safe_replica_path(data_dir, server, name, actor))
        .map(|name| (name.clone(), files_state(data_dir, server, &name, actor)))
        .filter(|(_, state)| state.is_dir())
        .collect();
    states.sort();
    states
}

/// The graph query projection of one database's replica of `actor`: beside
/// the replica, under the same trusted server/database/actor identity, never
/// a caller-chosen path and never inside Syncular's own file. Forgetting the
/// server removes it with the replicas.
pub fn projection(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    server_dir(data_dir, server)
        .join(database)
        .join(format!("{actor}.projection"))
}

/// The databases of `server` this device already holds a replica of for
/// `actor`, by name. Refuses symlinked server/database directories, symlinked
/// replica files, and symlinked files-state / sidecar paths (never following
/// links).
pub fn held(data_dir: &Path, server: &ServerUrl, actor: &str) -> Vec<String> {
    if reject_linked_server_dir(data_dir, server).is_err() {
        return Vec::new();
    }
    let sdir = server_dir(data_dir, server);
    let Ok(entries) = std::fs::read_dir(&sdir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| is_database_name(name))
        .filter(|name| {
            is_safe_replica_path(data_dir, server, name, actor)
                && holds_copy(&replica(data_dir, server, name, actor)).unwrap_or(false)
        })
        .collect();
    names.sort();
    names
}

/// Whether a copy is held at `replica`: its file, or the `-wal` that outlived it
/// with commits in it, which may be all that is left of what was not sent. The
/// sync client opens no new copy over that one either.
pub(crate) fn holds_copy(replica: &Path) -> std::io::Result<bool> {
    let entry = |path: &Path| match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "replica file is a symbolic link",
        )),
        Ok(meta) => Ok(Some(meta)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    };
    if let Some(meta) = entry(replica)? {
        return Ok(meta.is_file());
    }
    let mut wal = replica.as_os_str().to_owned();
    wal.push("-wal");
    let wal = entry(Path::new(&wal))?;
    Ok(wal.is_some_and(|meta| meta.is_file() && meta.len() > 0))
}

/// Fail closed (`Err(InvalidData)`) if `hq/`, `hq/servers/`, or `server_dir`
/// is a symbolic link or non-directory. Missing directories are `Ok(())` so
/// fresh installs succeed.
fn reject_linked_server_dir(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
    let hq_dir = root(data_dir);
    let servers_dir = hq_dir.join("servers");
    let sdir = server_dir(data_dir, server);
    for ancestor in [&hq_dir, &servers_dir, &sdir] {
        match std::fs::symlink_metadata(ancestor) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "refusing to traverse a symbolic link in server metadata path",
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "server metadata ancestor is not a directory",
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Fail closed (`Err(InvalidData)`) if `hq/` or `hq/servers/` is a symbolic
/// link or non-directory (used for sibling metadata files stored beside
/// `server_dir` in `hq/servers/`).
fn reject_linked_servers_root(data_dir: &Path) -> std::io::Result<()> {
    let hq_dir = root(data_dir);
    let servers_dir = hq_dir.join("servers");
    for ancestor in [&hq_dir, &servers_dir] {
        match std::fs::symlink_metadata(ancestor) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "refusing to traverse a symbolic link in servers root path",
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "servers root ancestor is not a directory",
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Fail closed (`Err(InvalidData)`) if `path` itself is a symbolic link.
fn reject_linked_file(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
        Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "refusing to read or write a symlinked metadata file",
        )),
        Ok(_) => Ok(()),
    }
}

/// Fallible counterpart to [`held`] used when recovering from unreadable
/// metadata: returns every database under `server` that holds a replica file
/// or waiting settings directory for `actor`, failing closed (`Err`) if the
/// server directory or any candidate database directory / replica metadata
/// cannot be inspected (ignoring only `NotFound`).
pub fn held_strict(
    data_dir: &Path,
    server: &ServerUrl,
    actor: &str,
) -> std::io::Result<Vec<String>> {
    reject_linked_server_dir(data_dir, server)?;
    let dir = server_dir(data_dir, server);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_database_name(&name) {
            continue;
        }
        let db_meta = std::fs::symlink_metadata(entry.path())?;
        if db_meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "server database directory is a symbolic link",
            ));
        }
        if !db_meta.is_dir() {
            continue;
        }
        let has_replica = holds_copy(&replica(data_dir, server, &name, actor))?;
        let has_waiting =
            match std::fs::symlink_metadata(settings_waiting(data_dir, server, &name, actor)) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "waiting settings path is a symbolic link",
                    ));
                }
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error),
            };
        check_safe_replica_path(data_dir, server, &name, actor)?;
        if has_replica || has_waiting {
            names.push(name);
        }
    }
    names.sort();
    Ok(names)
}

/// Conservative inventory returned by [`held_or_unreadable`]: separates real
/// directories confirmed to hold files for the actor from uninspectable or
/// symlinked database directories so callers can retain stale markers without
/// running destructive cleanup through symlinks or unreadable folders.
#[derive(Debug, Default)]
pub struct HeldInventory {
    pub held: Vec<String>,
    pub uninspectable: Vec<String>,
}

/// Whether both `server_dir` and `server_dir/<database>` are real,
/// non-symlinked directories (checked via `symlink_metadata`, never following
/// links) so destructive cleanup (`remove_search_index`, `local::leave`,
/// `drop_waiting_settings`) never traverses a symlinked database directory.
#[must_use]
pub fn is_real_database_dir(data_dir: &Path, server: &ServerUrl, database: &str) -> bool {
    if reject_linked_server_dir(data_dir, server).is_err() {
        return false;
    }
    let sdir = server_dir(data_dir, server);
    let Ok(smeta) = std::fs::symlink_metadata(&sdir) else {
        return false;
    };
    if smeta.file_type().is_symlink() || !smeta.is_dir() {
        return false;
    }
    let db_dir = sdir.join(database);
    let Ok(dmeta) = std::fs::symlink_metadata(&db_dir) else {
        return false;
    };
    !dmeta.file_type().is_symlink() && dmeta.is_dir()
}

/// Validate that opening/clearing a listed domain's replica, files state, and
/// sidecars under `data_dir` does not traverse any symbolic link or wrong file
/// type (`InvalidData`), preserving transient OS metadata errors (`Err(other)`)
/// so callers can distinguish permanent corruption/symlinks from transient I/O
/// failures (Round 14, P1 #4).
pub fn check_safe_replica_path(
    data_dir: &Path,
    server: &ServerUrl,
    database: &str,
    actor: &str,
) -> std::io::Result<()> {
    reject_linked_server_dir(data_dir, server)?;
    let db_dir = server_dir(data_dir, server).join(database);
    match std::fs::symlink_metadata(&db_dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "database directory is a symbolic link or non-directory",
            ));
        }
        Ok(_) => {}
    }
    let rep = replica(data_dir, server, database, actor);
    match std::fs::symlink_metadata(&rep) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "replica path is a symbolic link or non-file",
            ));
        }
        Ok(_) => {}
    }
    let fstate = files_state(data_dir, server, database, actor);
    match std::fs::symlink_metadata(&fstate) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "database files state path is a symbolic link or non-directory",
            ));
        }
        Ok(_) => {}
    }
    for sidecar in beside_replica(data_dir, server, database, actor) {
        match std::fs::symlink_metadata(&sidecar) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "replica sidecar path is a symbolic link",
                ));
            }
            Ok(_) => {}
        }
    }
    Ok(())
}

/// Whether opening/clearing a listed domain's replica and files state under
/// `data_dir` is free of symlinks (`NotFound` is safe because a freshly joined
/// domain creates its directory and replica file; any symlink or non-`NotFound`
/// metadata error on `hq/`, `hq/servers/`, `server_dir`, `<db>`, `<actor>.sqlite`,
/// or `<actor>.files` returns `false`).
#[must_use]
pub fn is_safe_replica_path(
    data_dir: &Path,
    server: &ServerUrl,
    database: &str,
    actor: &str,
) -> bool {
    check_safe_replica_path(data_dir, server, database, actor).is_ok()
}

/// Best-effort conservative inventory while metadata or a database directory is
/// unreadable: separates real database directories holding a replica or waiting
/// directory for `actor` (`held`) from symlinked or uninspectable `<db>`
/// directories (`uninspectable`), so callers retain stale markers for
/// `uninspectable` names while deferring destructive cleanup. Fails (`Err`)
/// only if `server_dir` itself cannot be read or is a symbolic link.
pub fn held_or_unreadable(
    data_dir: &Path,
    server: &ServerUrl,
    actor: &str,
) -> std::io::Result<HeldInventory> {
    reject_linked_server_dir(data_dir, server)?;
    let dir = server_dir(data_dir, server);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(HeldInventory::default());
        }
        Err(error) => return Err(error),
    };
    let mut inv = HeldInventory::default();
    for entry in entries {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_database_name(&name) {
            continue;
        }
        let db_meta = match std::fs::symlink_metadata(entry.path()) {
            Ok(meta) => meta,
            Err(_) => {
                inv.uninspectable.push(name);
                continue;
            }
        };
        if db_meta.file_type().is_symlink() {
            inv.uninspectable.push(name);
            continue;
        }
        if !db_meta.is_dir() {
            continue;
        }
        let replica_state = holds_copy(&replica(data_dir, server, &name, actor));
        let waiting_state =
            match std::fs::symlink_metadata(settings_waiting(data_dir, server, &name, actor)) {
                Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "waiting settings path is a symbolic link",
                )),
                Ok(_) => Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
            };
        if !is_safe_replica_path(data_dir, server, &name, actor) {
            inv.uninspectable.push(name);
            continue;
        }
        match (replica_state, waiting_state) {
            (Err(_), _) | (_, Err(_)) => inv.uninspectable.push(name),
            (Ok(true), _) | (_, Ok(true)) => inv.held.push(name),
            (Ok(false), Ok(false)) => {}
        }
    }
    inv.held.sort();
    inv.uninspectable.sort();
    Ok(inv)
}

/// One database's graph intent queue for `actor`, beside its replica (the
/// queue's place is `keeper_graph::queue::beside`'s, pinned by a test below).
pub fn graph_queue(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    replica(data_dir, server, database, actor).with_file_name(format!("{actor}.graph-queue"))
}

/// One database's jobs state directory for `actor`, beside its replica.
pub fn jobs_state(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("jobs")
}

/// Where a home document of one database waits for `actor`'s link
/// (`keeper_settings::publish`), beside its replica.
pub fn settings_waiting(
    data_dir: &Path,
    server: &ServerUrl,
    database: &str,
    actor: &str,
) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("settings")
}

/// One database's search index for `actor` (`keeper-search`), beside its
/// replica: a cache of what the replica and the drive hold, with the text of
/// the person's files in it, so it goes when they do.
pub fn search_index(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("search")
}

/// What this device knows of the recordings of one database's drive for `actor`
/// (`keeper-daemon`'s calendar): their titles and times, and which were asked about.
pub fn recordings_known(
    data_dir: &Path,
    server: &ServerUrl,
    database: &str,
    actor: &str,
) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("recordings.json")
}

/// Where the journal page of a day waits until the server of one database has it.
pub fn days_waiting(data_dir: &Path, server: &ServerUrl, database: &str, actor: &str) -> PathBuf {
    replica(data_dir, server, database, actor).with_extension("days")
}

/// The files of the search index `index`. The log first: an index left without
/// it is only older, where a log left alone would be played back into the next
/// one.
pub(crate) fn index_files(index: PathBuf) -> [PathBuf; 3] {
    [
        index.with_extension("search-wal"),
        index.with_extension("search-shm"),
        index,
    ]
}

/// Delete the search index `index` ([`search_index`]), its log with it: it goes
/// whenever the text in it may not stay, whatever else of its database does.
/// Nobody writes it any more. None there is none to delete.
pub fn remove_search_index(index: &Path) -> std::io::Result<()> {
    for file in index_files(index.to_owned()) {
        match std::fs::remove_file(&file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}

/// What else of one database's copy for `actor` lies beside its replica:
/// the graph's query projection and intent queue, the jobs state directory,
/// the settings waiting to be published, what is known of its recordings, the
/// journal pages on their way and the search index with its log.
/// The replica's own files are the opener's
/// ([`keeper_ports::Opener::remove`]).
pub fn beside_replica(
    data_dir: &Path,
    server: &ServerUrl,
    database: &str,
    actor: &str,
) -> [PathBuf; 9] {
    let [log, shared, index] = index_files(search_index(data_dir, server, database, actor));
    [
        projection(data_dir, server, database, actor),
        graph_queue(data_dir, server, database, actor),
        jobs_state(data_dir, server, database, actor),
        settings_waiting(data_dir, server, database, actor),
        recordings_known(data_dir, server, database, actor),
        days_waiting(data_dir, server, database, actor),
        log,
        shared,
        index,
    ]
}

/// The stored names of a graph intent's terminal states
/// (`keeper_graph::queue::State::is_terminal`, pinned by a test below). A
/// state not named here counts as unsent: a name added later keeps a copy
/// rather than deleting one.
const GRAPH_TERMINAL: [&str; 9] = [
    "accepted",
    "proposed",
    "conflict",
    "rejected",
    "technical_refusal",
    "idempotency_mismatch",
    "unsupported",
    "withdrawn",
    "refused_locally",
];

/// How many graph intents in the queue at `path` the server has not
/// resolved (114.5), read-only; no queue there is none. keeper-core does not
/// link the graph client, so this reads the file's one table itself.
pub fn unresolved_graph_intents(path: &Path) -> Result<u32, String> {
    count_unresolved(path, false)
}

/// [`unresolved_graph_intents`] for whoever may change nothing on the disk. SQLite makes a log
/// and an index beside a file that nobody has open, and leaves them there; such a file has
/// everything in itself, and is read as one that does not change. Where a stop left a log
/// without its index, what waits is not known before the queue's owner has opened it.
pub fn unresolved_graph_intents_untouched(path: &Path) -> Result<u32, String> {
    count_unresolved(path, true)
}

/// What to open to read the database at `path` and make no file beside it.
fn untouched(path: &Path) -> Result<PathBuf, String> {
    let beside = |ending: &str| {
        let mut name = path.as_os_str().to_owned();
        name.push(ending);
        PathBuf::from(name).try_exists().map_err(|e| e.to_string())
    };
    if beside("-wal")? {
        return match beside("-shm")? {
            true => Ok(path.to_owned()),
            false => Err("the log of the graph queue has no index".to_owned()),
        };
    }
    let mut address = url::Url::from_file_path(path)
        .map_err(|()| "the path of the graph queue is not absolute".to_owned())?;
    address.set_query(Some("immutable=1"));
    Ok(PathBuf::from(String::from(address)))
}

fn count_unresolved(path: &Path, changes_nothing: bool) -> Result<u32, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.to_string()),
        Ok(meta) if meta.file_type().is_symlink() || !meta.is_file() => {
            return Err("graph queue is a symbolic link or not a regular file".to_owned());
        }
        Ok(_) => {}
    }
    let (place, flags) = if changes_nothing {
        (untouched(path)?, rusqlite::OpenFlags::SQLITE_OPEN_URI)
    } else {
        (path.to_owned(), rusqlite::OpenFlags::empty())
    };
    let flags = flags | rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY;
    let conn =
        rusqlite::Connection::open_with_flags(place, flags).map_err(|error| error.to_string())?;
    let terminal = GRAPH_TERMINAL
        .iter()
        .map(|state| format!("'{state}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let count: i64 = conn
        .query_row(
            &format!("SELECT COUNT(*) FROM graph_intents WHERE state NOT IN ({terminal})"),
            [],
            |row| row.get(0),
        )
        .map_err(|error| error.to_string())?;
    Ok(u32::try_from(count).unwrap_or(u32::MAX))
}

/// The person's domains as this device last showed them (114.5): kept so an
/// offline device, a restart and `keeper-cli accounts domains` show the last
/// known. Nothing secret.
pub fn domains_file(data_dir: &Path, server: &ServerUrl) -> PathBuf {
    server_dir(data_dir, server).join("domains.json")
}

/// How often `GET /databases` has omitted a previously held domain in
/// consecutive answers, over how much active elapsed time, and when last
/// (`K1-REQ-27`, mirroring `Said` in `tools/syncular-client/src/client.rs`).
///
/// Only intervals up to [`Self::PAUSE_MS`] count toward [`Self::over_ms`]: a
/// longer pause (such as a closed lid) keeps the count without adding gap
/// time. A clock set back (`now_ms < last_ms`) resets the count.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OmissionSaid {
    pub times: u32,
    pub over_ms: i64,
    pub last_ms: i64,
}

impl OmissionSaid {
    /// Minimum equal omitting answers required before believing a departure.
    pub const TIMES: u32 = 5;
    /// Minimum active elapsed time (10 minutes) across omitting answers.
    pub const OVER_MS: i64 = 10 * 60 * 1000;
    /// Longest gap between consecutive answers that counts as active elapsed time (5 minutes).
    pub const PAUSE_MS: i64 = 5 * 60 * 1000;

    /// Record another omitting `GET /databases` answer at `now_ms`.
    #[must_use]
    pub fn again(self, now_ms: i64) -> Self {
        if self.times == 0 || now_ms < self.last_ms {
            return Self {
                times: 1,
                over_ms: 0,
                last_ms: now_ms,
            };
        }
        let passed = now_ms.saturating_sub(self.last_ms);
        let counts = passed <= Self::PAUSE_MS;
        Self {
            times: self.times.saturating_add(1),
            over_ms: self
                .over_ms
                .max(0)
                .saturating_add(if counts { passed } else { 0 }),
            last_ms: now_ms,
        }
    }

    /// Whether the omission has been repeated often enough and over enough
    /// active elapsed time to be believed.
    #[must_use]
    pub fn is_believed(self) -> bool {
        self.is_believed_with(Self::TIMES, Self::OVER_MS)
    }

    /// Same as [`Self::is_believed`] with explicit thresholds.
    #[must_use]
    pub fn is_believed_with(self, min_times: u32, min_over_ms: i64) -> bool {
        self.times >= min_times && self.over_ms >= min_over_ms
    }
}

/// Persisted withdrawal-doubt progress for one `(database, actor_id)` pair
/// inside `domains.json` (`K1-REQ-27`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WithdrawalDoubt {
    pub database: String,
    pub actor_id: String,
    #[serde(flatten)]
    pub said: OmissionSaid,
}

/// On-disk envelope for `hq/servers/<server>/domains.json`: flattens the
/// public [`keeper_accounts::DomainsVm`] so `keeper-accounts::read_kept_view`
/// and the UI read the exact same fields unchanged, while carrying private
/// actor-scoped fallback departure markers (`private_stale`), withdrawal-doubt
/// progress (`withdrawal_doubt`), and explicit self-leave markers (`self_left`)
/// without creating unmapped sidecar files or exposing private metadata in
/// user-visible `domains.left` ("You left") (INV-2, K1-REQ-27).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptDomains {
    #[serde(flatten)]
    pub view: keeper_accounts::DomainsVm,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub private_stale: Vec<StaleWaiting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawal_doubt: Vec<WithdrawalDoubt>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub self_left: Vec<StaleWaiting>,
}

/// Load `domains.json` including its private fallback markers, failing closed
/// on symlinked server dirs, symlinked files, or corrupt/unreadable JSON.
pub fn load_kept_domains_strict(
    data_dir: &Path,
    server: &ServerUrl,
) -> std::io::Result<KeptDomains> {
    reject_linked_server_dir(data_dir, server)?;
    let path = domains_file(data_dir, server);
    reject_linked_file(&path)?;
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(KeptDomains::default()),
        Err(error) => Err(error),
    }
}

/// The view kept for `server`, distinguishing absent (`Ok(default)`) from
/// unreadable or corrupt JSON (`Err`) so security-critical paths fail closed
/// instead of silently discarding fallback departure markers.
pub fn load_domains_strict(
    data_dir: &Path,
    server: &ServerUrl,
) -> std::io::Result<keeper_accounts::DomainsVm> {
    Ok(load_kept_domains_strict(data_dir, server)?.view)
}

/// The view kept for `server`; nothing kept (or unreadable) is an empty one.
pub fn load_domains(data_dir: &Path, server: &ServerUrl) -> keeper_accounts::DomainsVm {
    load_domains_strict(data_dir, server).unwrap_or_default()
}

/// Atomically persist [`KeptDomains`] (public [`DomainsVm`] plus private
/// actor-scoped fallback stale markers) to `domains.json`.
pub fn save_kept_domains(
    data_dir: &Path,
    server: &ServerUrl,
    kept: &KeptDomains,
) -> std::io::Result<()> {
    use std::io::Write as _;
    reject_linked_server_dir(data_dir, server)?;
    let path = domains_file(data_dir, server);
    let staged = path.with_extension("json.new");
    reject_linked_file(&path)?;
    reject_linked_file(&staged)?;
    std::fs::create_dir_all(server_dir(data_dir, server))?;
    let bytes = serde_json::to_vec(kept).map_err(std::io::Error::other)?;
    let written = std::fs::File::create(&staged)
        .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
        .and_then(|()| std::fs::rename(&staged, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    written?;
    sync_server_dir(data_dir, server)
}

pub fn save_domains(
    data_dir: &Path,
    server: &ServerUrl,
    domains: &keeper_accounts::DomainsVm,
) -> std::io::Result<()> {
    save_kept_domains(
        data_dir,
        server,
        &KeptDomains {
            view: domains.clone(),
            ..KeptDomains::default()
        },
    )
}

/// One `(database, actor_id)` pair whose `settings_waiting` directory belongs
/// to a departed domain and MUST be drained before that actor may reopen,
/// re-authorize, or auto-publish settings for `database` (INV-2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaleWaiting {
    pub database: String,
    pub actor_id: String,
}

/// Durable record of a discovery window answered while `server_dir` itself
/// could not be read: any disk-held domain for `actor_id` absent from
/// `always_listed` was omitted during the blind window and must be treated as
/// stale until inspected and drained (INV-2).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlindWindow {
    pub actor_id: String,
    pub always_listed: std::collections::BTreeSet<String>,
}

/// Durable per-server set of `(database, actor_id)` pairs with pending
/// departure cleanup (`hq/servers/<server>.waiting-stale.json`). Stored
/// beside `server_dir` (never inside it) so even when `server_dir` itself is
/// temporarily inaccessible (`chmod 000`), blind-window omissions persist
/// across restarts, and kept independent of `authorization.json` so
/// `Authorization::forget` never erases cleanup markers (INV-2).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingStale {
    #[serde(default)]
    pub entries: Vec<StaleWaiting>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blind_windows: Vec<BlindWindow>,
    /// Those of `entries` whose copy did not open when they were left: nobody
    /// knows what waits in it, so nothing of it and nothing beside it is
    /// deleted. Kept here, for a change of person empties `domains.json`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unopened: Vec<StaleWaiting>,
}

/// What the server last said about this device: whether it did not know it
/// (`removed`: it was taken off the server, or something else answered there),
/// which databases its token opens, and the repositories the cut-over ones
/// replaced. Nothing secret.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Authorization {
    pub removed: bool,
    pub open: Vec<String>,
    /// The `replaced_repository` of every domain this device opens whose
    /// `files_writes` is `open`, as [`normalize_remote`] reads a remote
    /// (120.2): their git drives are not offered any more. A domain told to
    /// its own people only, so nothing here names a domain this device does
    /// not open.
    ///
    /// [`normalize_remote`]: keeper_core::org_account::settings_sync::normalize_remote
    #[serde(default)]
    pub replaced: Vec<String>,
    /// The home documents delegated to this person, by domain: the
    /// `delegated_keys` of each entry that names any.
    #[serde(default)]
    pub delegated: BTreeMap<String, Vec<String>>,
}

/// Put on the disk what was renamed or removed in `server`'s directory.
#[cfg(unix)]
fn sync_server_dir(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
    std::fs::File::open(server_dir(data_dir, server))?.sync_all()
}

#[cfg(not(unix))]
fn sync_server_dir(_data_dir: &Path, _server: &ServerUrl) -> std::io::Result<()> {
    Ok(())
}

/// Put on the disk what was renamed or removed in `hq/servers/`.
#[cfg(unix)]
fn sync_servers_dir(data_dir: &Path) -> std::io::Result<()> {
    std::fs::File::open(root(data_dir).join("servers"))?.sync_all()
}

#[cfg(not(unix))]
fn sync_servers_dir(_data_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

fn authorization_file(data_dir: &Path, server: &ServerUrl) -> PathBuf {
    server_dir(data_dir, server).join("authorization.json")
}

/// Path to `server`'s durable stale-waiting marker file, stored beside
/// `server_dir` under `hq/servers/` so an inaccessible `server_dir` does not
/// block persisting blind-window omissions across restarts.
pub fn waiting_stale_file(data_dir: &Path, server: &ServerUrl) -> PathBuf {
    root(data_dir)
        .join("servers")
        .join(format!("{}.waiting-stale.json", server.dir_name()))
}

impl WaitingStale {
    /// Whether `(database, actor_id)` still has stale departure waiting
    /// settings (explicitly marked OR omitted during an unresolved blind
    /// discovery window) that must be drained before opening or publishing
    /// (INV-2).
    #[must_use]
    pub fn is_stale(&self, database: &str, actor_id: &str) -> bool {
        self.entries
            .iter()
            .any(|entry| entry.database == database && entry.actor_id == actor_id)
            || self
                .blind_windows
                .iter()
                .any(|w| w.actor_id == actor_id && !w.always_listed.contains(database))
    }

    /// Record `(database, actor_id)` as needing stale waiting-settings cleanup.
    /// Returns `true` if newly added.
    pub fn mark(&mut self, database: &str, actor_id: &str) -> bool {
        if self
            .entries
            .iter()
            .any(|entry| entry.database == database && entry.actor_id == actor_id)
        {
            return false;
        }
        self.entries.push(StaleWaiting {
            database: database.to_owned(),
            actor_id: actor_id.to_owned(),
        });
        self.entries.sort();
        true
    }

    /// [`WaitingStale::mark`], of a database left with a copy that did not open.
    pub fn mark_unopened(&mut self, database: &str, actor_id: &str) {
        self.mark(database, actor_id);
        if !self.is_unopened(database, actor_id) {
            self.unopened.push(StaleWaiting {
                database: database.to_owned(),
                actor_id: actor_id.to_owned(),
            });
            self.unopened.sort();
        }
    }

    /// Whether `actor_id` left `database` with a copy that did not open.
    #[must_use]
    pub fn is_unopened(&self, database: &str, actor_id: &str) -> bool {
        self.unopened
            .iter()
            .any(|entry| entry.database == database && entry.actor_id == actor_id)
    }

    /// Clear `(database, actor_id)` once its waiting directory has been drained
    /// cleanly. Returns `true` if removed.
    pub fn clear(&mut self, database: &str, actor_id: &str) -> bool {
        let others =
            |entry: &StaleWaiting| !(entry.database == database && entry.actor_id == actor_id);
        let before = self.entries.len();
        self.entries.retain(others);
        self.unopened.retain(others);
        self.entries.len() != before
    }

    /// The unresolved blind discovery window for `actor_id`, if any.
    #[must_use]
    pub fn blind_window(&self, actor_id: &str) -> Option<&std::collections::BTreeSet<String>> {
        self.blind_windows
            .iter()
            .find(|w| w.actor_id == actor_id)
            .map(|w| &w.always_listed)
    }

    /// Record or narrow the unresolved blind discovery window for `actor_id`
    /// (intersecting with `listed`). Returns `true` if modified.
    pub fn record_blind_window(
        &mut self,
        actor_id: &str,
        listed: &std::collections::BTreeSet<String>,
    ) -> bool {
        if let Some(existing) = self
            .blind_windows
            .iter_mut()
            .find(|w| w.actor_id == actor_id)
        {
            let before = existing.always_listed.len();
            existing.always_listed.retain(|name| listed.contains(name));
            return existing.always_listed.len() != before;
        }
        self.blind_windows.push(BlindWindow {
            actor_id: actor_id.to_owned(),
            always_listed: listed.clone(),
        });
        self.blind_windows.sort();
        true
    }

    /// Remove the resolved blind discovery window for `actor_id`. Returns
    /// `true` if one existed.
    pub fn clear_blind_window(&mut self, actor_id: &str) -> bool {
        let before = self.blind_windows.len();
        self.blind_windows.retain(|w| w.actor_id != actor_id);
        self.blind_windows.len() != before
    }

    /// Load `waiting-stale.json` for `server`. Absent file is `Ok(default)`;
    /// unreadable or corrupt JSON fails closed (`Err`) so stale markers are
    /// never silently dropped.
    pub fn load(data_dir: &Path, server: &ServerUrl) -> std::io::Result<WaitingStale> {
        reject_linked_servers_root(data_dir)?;
        let path = waiting_stale_file(data_dir, server);
        reject_linked_file(&path)?;
        match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(WaitingStale::default())
            }
            Err(error) => Err(error),
        }
    }

    /// Persist `waiting-stale.json` atomically beside `server_dir`. Never
    /// removes an existing file on failure.
    pub fn save(&self, data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
        use std::io::Write as _;
        reject_linked_servers_root(data_dir)?;
        let servers_root = root(data_dir).join("servers");
        std::fs::create_dir_all(&servers_root)?;
        let path = waiting_stale_file(data_dir, server);
        let staged = path.with_extension("json.new");
        reject_linked_file(&path)?;
        reject_linked_file(&staged)?;
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        let written = std::fs::File::create(&staged)
            .and_then(|mut file| file.write_all(&bytes).and_then(|()| file.sync_all()))
            .and_then(|()| std::fs::rename(&staged, path));
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        written?;
        sync_servers_dir(data_dir)
    }

    /// Remove `server`'s stale-waiting file after the server has been
    /// explicitly forgotten (`Hq::forget`) and its directory tree removed.
    pub fn forget(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
        reject_linked_servers_root(data_dir)?;
        let path = waiting_stale_file(data_dir, server);
        reject_linked_file(&path)?;
        match std::fs::remove_file(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            Ok(()) => sync_servers_dir(data_dir),
        }
    }
}

impl Authorization {
    /// What a successful answer said: `open` are the databases it names.
    pub fn listed(
        open: Vec<String>,
        entries: &[keeper_accounts_api::discovery::DomainEntry],
    ) -> Authorization {
        Authorization {
            removed: false,
            open,
            replaced: Authorization::replaced_by(entries),
            delegated: entries
                .iter()
                .filter_map(|entry| Some((entry.name.clone(), entry.delegated_keys.clone()?)))
                .collect(),
        }
    }

    /// The repositories the cut-over domains among `entries` replaced:
    /// `files_writes` `open` and a `replaced_repository`, normalised.
    pub fn replaced_by(entries: &[keeper_accounts_api::discovery::DomainEntry]) -> Vec<String> {
        let mut replaced: Vec<String> = entries
            .iter()
            .filter(|entry| entry.files_writes == Some(keeper_accounts_api::FilesWrites::Open))
            .filter_map(|entry| entry.replaced_repository.as_deref())
            .map(keeper_core::org_account::settings_sync::normalize_remote)
            .collect();
        replaced.sort();
        replaced.dedup();
        replaced
    }

    /// What was kept for `server`; nothing kept (or unreadable / symlinked) is
    /// no authorisation at all — every held replica stays local until the
    /// server answers.
    pub fn load(data_dir: &Path, server: &ServerUrl) -> Authorization {
        Self::read_raw(data_dir, server)
            .ok()
            .flatten()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    /// Keep it for `server`: on the disk when this returns, not only in the
    /// system's memory, as what a device may read after a restart hangs on it.
    pub fn save(&self, data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
        use std::io::Write as _;
        reject_linked_server_dir(data_dir, server)?;
        let path = authorization_file(data_dir, server);
        reject_linked_file(&path)?;
        std::fs::create_dir_all(server_dir(data_dir, server))?;
        let bytes = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        let staged = path.with_extension("json.new");
        let written = match std::fs::symlink_metadata(&staged) {
            Ok(meta) if meta.file_type().is_symlink() => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "staged authorization path is a symlink",
            )),
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => std::fs::File::create(&staged)
                .and_then(|mut file| {
                    if !file.metadata()?.is_file() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "staged authorization path is not a regular file",
                        ));
                    }
                    file.write_all(&bytes).and_then(|()| file.sync_all())
                })
                .and_then(|()| {
                    if !std::fs::symlink_metadata(&staged)?.file_type().is_file() {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidInput,
                            "staged authorization path is not a regular file",
                        ));
                    }
                    std::fs::rename(&staged, path)
                }),
        };
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
        }
        written?;
        sync_server_dir(data_dir, server)
    }

    /// Keep nothing for `server` any more: until it answers again, no replica
    /// of it opens by its last word.
    pub fn forget(data_dir: &Path, server: &ServerUrl) -> std::io::Result<()> {
        reject_linked_server_dir(data_dir, server)?;
        let path = authorization_file(data_dir, server);
        reject_linked_file(&path)?;
        match std::fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        sync_server_dir(data_dir, server)
    }

    /// Snapshot raw `authorization.json` bytes if present (`Ok(None)` when
    /// absent; `Err` on real I/O errors or symlinked server directory) so
    /// rollback on a partial `save` failure restores the exact previous file
    /// without ever deleting an unreadable existing file or traversing links.
    pub fn read_raw(data_dir: &Path, server: &ServerUrl) -> std::io::Result<Option<Vec<u8>>> {
        reject_linked_server_dir(data_dir, server)?;
        let path = authorization_file(data_dir, server);
        reject_linked_file(&path)?;
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Restore raw `authorization.json` bytes (or remove the file when `None`).
    /// No-ops if the file on disk already matches `raw`.
    pub fn restore_raw(
        data_dir: &Path,
        server: &ServerUrl,
        raw: Option<&[u8]>,
    ) -> std::io::Result<()> {
        reject_linked_server_dir(data_dir, server)?;
        if let Ok(current) = Self::read_raw(data_dir, server) {
            if current.as_deref() == raw {
                return Ok(());
            }
        }
        let Some(bytes) = raw else {
            return Self::forget(data_dir, server);
        };
        use std::io::Write as _;
        let path = authorization_file(data_dir, server);
        let staged = path.with_extension("json.new");
        reject_linked_file(&path)?;
        reject_linked_file(&staged)?;
        std::fs::create_dir_all(server_dir(data_dir, server))?;
        let written = std::fs::File::create(&staged)
            .and_then(|mut file| file.write_all(bytes).and_then(|()| file.sync_all()))
            .and_then(|()| std::fs::rename(&staged, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&staged);
            // Best-effort direct write fallback if `.json.new` itself failed.
            std::fs::write(&path, bytes)?;
        }
        sync_server_dir(data_dir, server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(raw: &str) -> ServerUrl {
        ServerUrl::parse(raw).expect("parses").expect("an address")
    }

    #[test]
    fn a_linked_spec_says_whose_files_lie_beside_it() {
        let data = Path::new("/data");
        for raw in ["http://100.64.0.7:8790", "https://hq.example.org/keeper"] {
            let at = server(raw);
            for actor in ["ana", "ana.b", "01J0000000000000000000KB01"] {
                let mut spec = keeper_ports::ReplicaSpec {
                    database: "alpha".to_owned(),
                    path: replica(data, &at, "alpha", actor),
                    client_id: Some("ana.dev".to_owned()),
                    link: Some(keeper_ports::Link {
                        base_url: at.mount("alpha"),
                        token: String::new(),
                        store: keeper_ports::StoreSlot::default(),
                    }),
                    units: Vec::new(),
                    watch_presence: None,
                };
                let beside = files_beside(&spec).expect("known");
                assert_eq!(beside.server, at.as_str());
                assert_eq!(beside.actor, actor);
                assert_eq!(beside.state, files_state(data, &at, "alpha", actor));
                spec.link = None;
                assert_eq!(files_beside(&spec), None);
            }
        }
    }

    #[test]
    fn one_replica_per_server_database_and_actor_and_none_in_the_local_namespace() {
        let data = Path::new("/data");
        let a = server("http://100.64.0.7:8790");
        let path = replica(data, &a, "alpha", "ana");
        assert!(path.starts_with("/data/hq/servers/"), "{}", path.display());
        assert!(path.ends_with("alpha/ana.sqlite"));
        assert_ne!(path, replica(data, &a, "beta", "ana"));
        assert_ne!(
            path,
            replica(data, &server("https://other.example.org"), "alpha", "ana")
        );
        assert_eq!(
            local_replica(data),
            Path::new("/data/hq/local/local.sqlite")
        );
        // A server named `local` is not the local store.
        assert!(!server_dir(data, &server("http://local")).starts_with(root(data).join("local")));
    }

    #[test]
    fn every_files_state_is_listed_whoever_it_is_of() {
        let dir = tempfile::tempdir().expect("tempdir");
        let data = dir.path();
        assert!(files_states(data).expect("nothing yet").is_empty());
        let (a, b) = (
            server("http://100.64.0.7:8790"),
            server("https://b.example.org"),
        );
        let mut made = vec![
            files_state(data, &a, "alpha", "ana"),
            files_state(data, &a, "alpha", "bob"),
            files_state(data, &a, "beta", "ana"),
            files_state(data, &b, "alpha", "ana"),
        ];
        for state in &made {
            std::fs::create_dir_all(state).expect("state");
        }
        std::fs::create_dir_all(jobs_state(data, &a, "alpha", "ana")).expect("jobs");
        std::fs::write(replica(data, &a, "alpha", "ana"), b"").expect("replica");
        made.sort();
        assert_eq!(files_states(data).expect("states"), made);
        // Where the tree is not what it should be, nobody says these are all.
        std::fs::remove_dir_all(root(data)).expect("remove");
        std::fs::write(root(data), b"").expect("write");
        assert!(files_states(data).is_err());
    }

    /// The graph client's queue rule (`keeper_graph::queue::beside`) puts a
    /// replica's intent queue beside it, under this layout's
    /// server/database/actor directory, so forgetting the server removes it.
    #[test]
    fn the_graph_queue_lies_beside_its_replica() {
        let data = Path::new("/data");
        let a = server("http://100.64.0.7:8790");
        let at = replica(data, &a, "alpha", "ana");
        let queue = keeper_graph::queue::beside(&at, "ana");
        assert_eq!(queue.parent(), at.parent());
        assert_eq!(queue.file_name(), Some("ana.graph-queue".as_ref()));
        assert!(queue.starts_with(server_dir(data, &a)));
        // What a left domain's removal deletes beside the replica (114.5).
        assert_eq!(beside_replica(data, &a, "alpha", "ana")[1], queue);
    }

    /// A look at a queue that nobody has open leaves no file behind, one that is open is read
    /// with its log, and one a stop left half open cannot be told.
    #[test]
    fn a_graph_queue_is_counted_and_nothing_is_made_beside_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let queue = dir.path().join("a name, with #1 & 100%?.graph-queue");
        let files = || {
            let list = std::fs::read_dir(dir.path()).expect("list");
            let mut names: Vec<_> = list.map(|item| item.expect("item").file_name()).collect();
            names.sort();
            names
        };
        assert_eq!(unresolved_graph_intents_untouched(&queue), Ok(0), "none");
        assert!(files().is_empty());
        let add = |db: &rusqlite::Connection, state: &str| {
            db.execute("INSERT INTO graph_intents VALUES (?1)", [state])
                .expect("row");
        };
        let owner = || rusqlite::Connection::open(&queue).expect("opens");
        {
            let db = owner();
            db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE graph_intents (state TEXT);")
                .expect("queue");
            add(&db, "suspended");
            add(&db, "accepted");
        }
        let closed = files();
        assert_eq!(closed.len(), 1);
        assert_eq!(unresolved_graph_intents_untouched(&queue), Ok(1));
        assert_eq!(files(), closed);

        let db = owner();
        add(&db, "queued");
        let open = files();
        assert_eq!(open.len(), 3, "a log and its index");
        assert_eq!(unresolved_graph_intents_untouched(&queue), Ok(2));
        assert_eq!(files(), open);
        drop(db);

        let mut log = queue.clone().into_os_string();
        log.push("-wal");
        std::fs::write(&log, "a log").expect("log");
        assert!(unresolved_graph_intents_untouched(&queue).is_err());
        assert_eq!(files().len(), 2);
    }

    #[test]
    fn the_jobs_state_dir_lies_beside_its_replica() {
        let data = Path::new("/data");
        let a = server("http://100.64.0.7:8790");
        let at = replica(data, &a, "alpha", "ana");
        let jobs_dir = jobs_state(data, &a, "alpha", "ana");
        assert_eq!(jobs_dir.parent(), at.parent());
        assert_eq!(jobs_dir.file_name(), Some("ana.jobs".as_ref()));
        assert!(jobs_dir.starts_with(server_dir(data, &a)));
        assert_eq!(beside_replica(data, &a, "alpha", "ana")[2], jobs_dir);
        // The names of recordings and a page that waits go with it too; the calendar's own
        // names for these are in `keeper-daemon`.
        let replica = replica(data, &a, "alpha", "ana");
        for more in ["recordings.json", "days"] {
            let path = replica.with_extension(more);
            assert!(beside_replica(data, &a, "alpha", "ana").contains(&path));
        }
    }

    /// The search index lies beside its replica under names SQLite gives its
    /// log too, and all three go with a left domain.
    #[test]
    fn the_search_index_lies_beside_its_replica_and_goes_with_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("http://100.64.0.7:8790");
        let index = search_index(dir.path(), &a, "alpha", "ana");
        assert_eq!(
            index.parent(),
            replica(dir.path(), &a, "alpha", "ana").parent()
        );
        assert_eq!(index.file_name(), Some("ana.search".as_ref()));
        std::fs::create_dir_all(index.parent().expect("parent")).expect("mkdir");
        let db = rusqlite::Connection::open(&index).expect("opens");
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t (x);")
            .expect("written");
        let beside = beside_replica(dir.path(), &a, "alpha", "ana");
        let made = std::fs::read_dir(index.parent().expect("parent")).expect("lists");
        let made: Vec<PathBuf> = made.map(|entry| entry.expect("an entry").path()).collect();
        assert_eq!(made.len(), 3, "{made:?}");
        assert!(made.iter().all(|path| beside.contains(path)), "{made:?}");
    }

    /// The terminal names counted as resolved are exactly the graph
    /// client's terminal states; a state added there fails the match below.
    #[test]
    fn the_graph_terminal_states_are_the_graph_clients() {
        use keeper_graph::queue::State;
        let every = [
            State::AwaitingApproval,
            State::Queued,
            State::Submitting,
            State::PendingVisibility,
            State::Unresolved,
            State::Suspended,
            State::Disabled,
            State::Accepted,
            State::Proposed,
            State::Conflict,
            State::Rejected,
            State::TechnicalRefusal,
            State::IdempotencyMismatch,
            State::Unsupported,
            State::Withdrawn,
            State::RefusedLocally,
        ];
        for state in every {
            // Exhaustive: a new state must be placed in `every`.
            match state {
                State::AwaitingApproval
                | State::Queued
                | State::Submitting
                | State::PendingVisibility
                | State::Unresolved
                | State::Suspended
                | State::Disabled
                | State::Accepted
                | State::Proposed
                | State::Conflict
                | State::Rejected
                | State::TechnicalRefusal
                | State::IdempotencyMismatch
                | State::Unsupported
                | State::Withdrawn
                | State::RefusedLocally => {}
            }
            assert_eq!(
                GRAPH_TERMINAL.contains(&state.as_str()),
                state.is_terminal(),
                "{state:?}"
            );
        }
    }

    #[test]
    fn the_held_replicas_are_found_on_disk_by_actor() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("https://hq.example.org");
        for (db, actor) in [("alpha", "ana"), ("beta", "ana"), ("gamma", "ben")] {
            let path = replica(dir.path(), &a, db, actor);
            std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            std::fs::write(&path, b"").expect("write");
        }
        std::fs::create_dir_all(server_dir(dir.path(), &a).join("Not A Name")).expect("mkdir");
        assert_eq!(held(dir.path(), &a, "ana"), ["alpha", "beta"]);
        assert!(held(dir.path(), &server("https://x.example.org"), "ana").is_empty());
    }

    #[test]
    fn what_the_server_said_survives_a_restart_and_nothing_kept_authorises_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("https://hq.example.org");
        assert_eq!(
            Authorization::load(dir.path(), &a),
            Authorization::default()
        );
        let said = Authorization {
            removed: true,
            open: vec!["alpha".to_owned()],
            replaced: vec!["github.com/org/drive".to_owned()],
            delegated: BTreeMap::from([("alpha".to_owned(), vec!["drive/card.toml".to_owned()])]),
        };
        said.save(dir.path(), &a).expect("saves");
        assert_eq!(Authorization::load(dir.path(), &a), said);
        std::fs::write(authorization_file(dir.path(), &a), b"{not json").expect("write");
        assert_eq!(
            Authorization::load(dir.path(), &a),
            Authorization::default()
        );

        assert_eq!(
            WaitingStale::load(dir.path(), &a).expect("absent ok"),
            WaitingStale::default()
        );
        let mut stale = WaitingStale::default();
        assert!(stale.mark("beta", "ana"));
        assert!(!stale.mark("beta", "ana"));
        stale.save(dir.path(), &a).expect("save waiting_stale");
        assert_eq!(WaitingStale::load(dir.path(), &a).expect("loads"), stale);
        std::fs::write(waiting_stale_file(dir.path(), &a), b"{not json").expect("corrupt");
        assert!(
            WaitingStale::load(dir.path(), &a).is_err(),
            "corrupt waiting-stale.json must fail closed"
        );
    }

    #[cfg(unix)]
    #[test]
    fn last_server_and_held_refuse_symlinks() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside");
        let target = outside.path().join("victim.txt");
        std::fs::write(&target, b"keep-me").expect("seed victim");
        let a = server("https://hq.example.org");
        std::fs::create_dir_all(root(dir.path())).expect("mkdir hq");

        // Linked staging file must not be overwritten.
        let staged = last_server_file(dir.path()).with_extension("json.new");
        symlink(&target, &staged).expect("symlink staging");
        assert!(remember_server(dir.path(), &a).is_err());
        assert_eq!(std::fs::read(&target).expect("victim intact"), b"keep-me");
        std::fs::remove_file(&staged).expect("rm staged symlink");

        // Linked last-server.json must be rejected on read, write, and forget.
        let ls = last_server_file(dir.path());
        symlink(&target, &ls).expect("symlink last-server.json");
        assert!(remembered_server(dir.path()).is_none());
        assert!(remember_server(dir.path(), &a).is_err());
        assert!(forget_server(dir.path(), &a).is_err());
        assert_eq!(std::fs::read(&target).expect("victim intact"), b"keep-me");
        std::fs::remove_file(&ls).expect("rm ls symlink");

        // Ordinary `held()` must ignore symlinked database dirs and symlinked replica files.
        let sdir = server_dir(dir.path(), &a);
        std::fs::create_dir_all(&sdir).expect("mkdir server dir");
        let fake_db = outside.path().join("fake-crew");
        std::fs::create_dir_all(&fake_db).expect("mkdir fake-crew");
        std::fs::write(fake_db.join("ana.sqlite"), b"fake").expect("seed fake replica");
        symlink(&fake_db, sdir.join("crew")).expect("symlink crew dir");
        std::fs::create_dir_all(sdir.join("own")).expect("mkdir real own dir");
        symlink(
            fake_db.join("ana.sqlite"),
            sdir.join("own").join("ana.sqlite"),
        )
        .expect("symlink replica");
        assert!(
            held(dir.path(), &a, "ana").is_empty(),
            "held() must exclude symlinked db directories and symlinked replica files"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_a_fifo_and_removes_it_without_replacing_authorization() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("https://hq.example.org");
        let before = Authorization {
            open: vec!["alpha".to_owned()],
            ..Authorization::default()
        };
        before.save(dir.path(), &a).expect("initial save");
        let path = authorization_file(dir.path(), &a);
        let staged = path.with_extension("json.new");
        let status = std::process::Command::new("mkfifo")
            .arg(&staged)
            .status()
            .expect("mkfifo");
        assert!(status.success());
        let pipe = staged.clone();
        let reader = std::thread::spawn(move || std::fs::read(pipe));
        let err = Authorization::default()
            .save(dir.path(), &a)
            .expect_err("fifo must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        reader.join().expect("reader joins").expect("reader reads");
        assert!(!staged.exists(), "fifo must be removed after refusal");
        assert!(
            std::fs::symlink_metadata(&path)
                .expect("authorization exists")
                .file_type()
                .is_file(),
            "authorization.json must remain a regular file"
        );
        assert_eq!(Authorization::load(dir.path(), &a), before);
    }

    #[cfg(unix)]
    #[test]
    fn save_refuses_a_symlink_without_truncating_its_target() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("https://hq.example.org");
        let target = dir.path().join("other.txt");
        std::fs::write(&target, b"keep me").expect("write target");
        let path = authorization_file(dir.path(), &a);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        let staged = path.with_extension("json.new");
        std::os::unix::fs::symlink(&target, &staged).expect("symlink");
        let err = Authorization::default()
            .save(dir.path(), &a)
            .expect_err("symlink must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(
            std::fs::symlink_metadata(&staged).is_err(),
            "symlink must be removed after refusal"
        );
        assert_eq!(std::fs::read(&target).expect("read target"), b"keep me");
    }

    #[test]
    fn omission_said_requires_five_answers_over_ten_minutes_handles_pauses_and_resets_on_clock_setback(
    ) {
        const MIN: i64 = 60_000;
        assert_eq!(OmissionSaid::TIMES, 5);
        assert_eq!(OmissionSaid::OVER_MS, 10 * MIN);
        assert_eq!(OmissionSaid::PAUSE_MS, 5 * MIN);

        // 1..4 answers even spanning 12 minutes -> not believed.
        let mut s = OmissionSaid::default();
        for minute in [0, 4, 8, 12] {
            s = s.again(minute * MIN);
            assert!(!s.is_believed(), "times={} over_ms={}", s.times, s.over_ms);
        }
        assert_eq!((s.times, s.over_ms), (4, 12 * MIN));
        // 5th answer -> believed.
        s = s.again(13 * MIN);
        assert_eq!((s.times, s.over_ms), (5, 13 * MIN));
        assert!(s.is_believed());

        // Many rapid answers within < 10 minutes -> not believed.
        let mut rapid = OmissionSaid::default();
        for second in 0..20 {
            rapid = rapid.again(MIN + second * 1_000);
            assert!(!rapid.is_believed());
        }
        assert_eq!(rapid.times, 20);
        assert_eq!(rapid.over_ms, 19_000);

        // Exact 5-minute pause counts; 5 min + 1 ms adds 0 without resetting count.
        let mut paused = OmissionSaid::default().again(0);
        paused = paused.again(5 * MIN);
        assert_eq!((paused.times, paused.over_ms), (2, 5 * MIN));
        paused = paused.again(10 * MIN + 1);
        assert_eq!((paused.times, paused.over_ms), (3, 5 * MIN));
        // Short sessions separated by long lid-closed gaps add up cleanly.
        let mut sessions = OmissionSaid::default().again(0).again(4 * MIN);
        sessions = sessions.again(64 * MIN).again(68 * MIN);
        assert_eq!((sessions.times, sessions.over_ms), (4, 8 * MIN));
        assert!(!sessions.is_believed());
        sessions = sessions.again(200 * MIN).again(202 * MIN);
        assert_eq!((sessions.times, sessions.over_ms), (6, 10 * MIN));
        assert!(sessions.is_believed());

        // Clock set back resets the count to a fresh observation at now_ms.
        let mut rewound = OmissionSaid::default();
        for minute in [100, 103, 106, 109] {
            rewound = rewound.again(minute * MIN);
        }
        assert_eq!((rewound.times, rewound.over_ms), (4, 9 * MIN));
        rewound = rewound.again(20 * MIN);
        assert_eq!(
            rewound,
            OmissionSaid {
                times: 1,
                over_ms: 0,
                last_ms: 20 * MIN,
            }
        );
        rewound = rewound.again(21 * MIN);
        assert!(
            !rewound.is_believed(),
            "clock setback must reset prior progress"
        );
    }

    #[test]
    fn kept_domains_withdrawal_doubt_and_self_left_serde_compat() {
        let dir = tempfile::tempdir().expect("tempdir");
        let a = server("https://hq.example.org");

        // Empty doubt & self_left are omitted from JSON.
        let empty = KeptDomains::default();
        save_kept_domains(dir.path(), &a, &empty).expect("saves empty");
        let raw = std::fs::read_to_string(domains_file(dir.path(), &a)).expect("reads");
        assert!(!raw.contains("withdrawalDoubt"), "{raw}");
        assert!(!raw.contains("selfLeft"), "{raw}");

        // Legacy JSON without the new fields reads cleanly.
        let legacy = r#"{"state":"current","readAtMs":1,"domains":[],"left":[]}"#;
        std::fs::write(domains_file(dir.path(), &a), legacy).expect("writes legacy");
        let loaded = load_kept_domains_strict(dir.path(), &a).expect("loads legacy");
        assert!(loaded.withdrawal_doubt.is_empty());
        assert!(loaded.self_left.is_empty());

        // Populated withdrawal_doubt & self_left round-trip and are ignored by keeper-accounts.
        let populated = KeptDomains {
            view: loaded.view,
            private_stale: Vec::new(),
            withdrawal_doubt: vec![WithdrawalDoubt {
                database: "crew".to_owned(),
                actor_id: "ana".to_owned(),
                said: OmissionSaid {
                    times: 3,
                    over_ms: 360_000,
                    last_ms: 900_000,
                },
            }],
            self_left: vec![StaleWaiting {
                database: "old".to_owned(),
                actor_id: "ana".to_owned(),
            }],
        };
        save_kept_domains(dir.path(), &a, &populated).expect("saves populated");
        assert_eq!(
            load_kept_domains_strict(dir.path(), &a).expect("reloads"),
            populated
        );
        let public = keeper_accounts::read_kept_view(dir.path(), a.as_str())
            .expect("keeper-accounts reads domains.json cleanly");
        assert_eq!(public, populated.view);
    }
}
