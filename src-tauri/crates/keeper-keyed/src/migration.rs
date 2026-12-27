//! Narrow, explicitly scoped migration permits for `keeper-migrate` (AD-2,
//! Story 3.2, Q2 = A).
//!
//! Zero `unsafe` code: reuses the existing audited hook/shim callbacks so a
//! migration thread can open staging/copy databases inside `<data_dir>` across
//! `Forward`, `Back`, and `RotateRoot` directions — even while `HELD` is
//! `Locked`, `Open(K_old)`, or `Never` — without affecting any other thread,
//! without exempting any other file path, and while still forbidding SQLite
//! temporary files on disk (`may_spill() == false`).

use std::cell::{Cell, RefCell};
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{PoisonError, RwLock};

use keeper_paths::protection::real;
use rusqlite::{ffi, Connection, ErrorCode, OpenFlags};
use zeroize::Zeroizing;

use crate::device::{same_path_folded, spelled};
use crate::hook;
use crate::judge::{State, HELD};
use crate::key::Key;
use crate::refusal::Why;
use crate::shim;
use crate::told::Failed;

/// How a database opened during migration should be keyed.
#[derive(Clone, Copy)]
pub enum MigrationKey<'a> {
    /// Open as plain SQLite (no SQLCipher key, plain header accepted).
    Plain,
    /// Open as SQLCipher 4 with this exact raw key.
    Cipher(&'a Key),
}

enum PermitMode {
    Plain,
    Cipher(Key),
}

impl PermitMode {
    fn from_key(key: MigrationKey<'_>) -> Self {
        match key {
            MigrationKey::Plain => Self::Plain,
            MigrationKey::Cipher(k) => Self::Cipher(k.duplicate()),
        }
    }
}

struct ThreadPermit {
    target: PathBuf,
    mode: PermitMode,
    applied: Rc<Cell<bool>>,
}

struct DirPermit {
    id: u64,
    dir: PathBuf,
    mode: PermitMode,
}

#[derive(Default)]
struct DirPermitState {
    permits: Vec<DirPermit>,
    never_hook_refs: usize,
}

thread_local! {
    /// Single-thread permits for exact file paths (`open_for_migration` and
    /// `with_migration_attach_target`).
    static THREAD_PERMITS: RefCell<Vec<ThreadPermit>> = const { RefCell::new(Vec::new()) };
}

static DIR_PERMITS: RwLock<DirPermitState> = RwLock::new(DirPermitState {
    permits: Vec::new(),
    never_hook_refs: 0,
});
static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

fn canonical_for_match(path: &Path) -> PathBuf {
    let resolved = real(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_path_buf());
    spelled(resolved)
}

/// Positive exact-path match for granting a migration permit. Uses strict
/// equality on case-sensitive platforms (Linux/Android/BSD) so permitting
/// `keeper.db` can never grant access to `KEEPER.DB`.
fn path_matches_file(candidate: &Path, target: &Path) -> bool {
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        candidate == target || same_path_folded(candidate, target)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        candidate == target
    }
}

/// Positive directory-containment check for granting a staging-directory
/// permit. Uses strict path prefix on case-sensitive platforms.
fn path_strictly_inside_dir(candidate: &Path, dir: &Path) -> bool {
    if let Ok(rest) = candidate.strip_prefix(dir) {
        return !rest.as_os_str().is_empty();
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        candidate
            .ancestors()
            .skip(1)
            .any(|ancestor| same_path_folded(ancestor, dir))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b
        || same_path_folded(a, b)
        || b.strip_prefix(a).is_ok()
        || a.strip_prefix(b).is_ok()
        || b.ancestors().skip(1).any(|anc| same_path_folded(anc, a))
        || a.ancestors().skip(1).any(|anc| same_path_folded(anc, b))
}

struct ThreadPermitGuard;

impl Drop for ThreadPermitGuard {
    fn drop(&mut self) {
        let _ = THREAD_PERMITS.try_with(|permits| {
            if let Ok(mut list) = permits.try_borrow_mut() {
                list.pop();
            }
        });
    }
}

fn push_thread_permit(target: PathBuf, mode: PermitMode) -> (ThreadPermitGuard, Rc<Cell<bool>>) {
    let applied = Rc::new(Cell::new(false));
    let applied_ref = Rc::clone(&applied);
    THREAD_PERMITS.with_borrow_mut(|permits| {
        permits.push(ThreadPermit {
            target,
            mode,
            applied: applied_ref,
        });
    });
    (ThreadPermitGuard, applied)
}

/// RAII guard returned by [`permit_migration_dir`]. Drops and zeroizes the
/// scoped directory permit immediately when dropped; only removes the
/// `State::Never` auto-extension hook once the last overlapping guard drops.
pub struct MigrationDirGuard {
    id: u64,
    holds_never_hook: bool,
}

impl Drop for MigrationDirGuard {
    fn drop(&mut self) {
        let mut state = DIR_PERMITS.write().unwrap_or_else(PoisonError::into_inner);
        state.permits.retain(|entry| entry.id != self.id);
        if self.holds_never_hook {
            state.never_hook_refs = state.never_hook_refs.saturating_sub(1);
            if state.never_hook_refs == 0 {
                let is_never = HELD
                    .read()
                    .is_ok_and(|held| matches!(held.state, State::Never));
                if is_never {
                    hook::remove();
                }
            }
        }
    }
}

/// Decodes an SQLite `file:` URI (used when `OpenFlags::SQLITE_OPEN_URI` is
/// set, e.g. `file:///abs/path/keeper.db?immutable=1`) back into its raw OS
/// filesystem path so thread permits and header checks match the exact path
/// SQLite hands to `shim::open` and `hook::on_open`.
fn decode_file_uri_to_path(uri: &Path) -> Option<PathBuf> {
    let raw = uri.to_str()?;
    let rest = raw.strip_prefix("file:")?;
    let without_frag = rest.split('#').next().unwrap_or(rest);
    let path_part = without_frag.split('?').next().unwrap_or(without_frag);

    let stripped = if let Some(after_slashes) = path_part.strip_prefix("//") {
        // Authority form: `file:///path` (empty authority) or `file://localhost/path`.
        let slash = after_slashes.find('/')?;
        let authority = &after_slashes[..slash];
        if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
            return None;
        }
        &after_slashes[slash..]
    } else {
        path_part
    };

    let bytes = percent_decode(stripped)?;

    #[cfg(unix)]
    {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt as _;
        Some(PathBuf::from(OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    {
        let mut s = String::from_utf8(bytes).ok()?;
        // Strip leading `/` before a Windows drive letter (`file:///C:/foo`).
        if s.len() >= 3
            && s.as_bytes()[0] == b'/'
            && s.as_bytes()[1].is_ascii_alphabetic()
            && s.as_bytes()[2] == b':'
        {
            s.remove(0);
        }
        Some(PathBuf::from(s))
    }
}

fn percent_decode(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_nibble(bytes[i + 1])?;
            let lo = hex_nibble(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenPermit {
    Plain,
    Cipher,
}

/// Checks whether `file` is covered by an active single-thread exact-path
/// migration permit (`open_for_migration` / `with_migration_attach_target`).
pub(crate) fn match_thread_open(file: &Path) -> Option<OpenPermit> {
    let candidate = canonical_for_match(file);
    THREAD_PERMITS
        .try_with(|permits| {
            let list = permits.try_borrow().ok()?;
            list.iter()
                .rev()
                .find(|permit| path_matches_file(&candidate, &permit.target))
                .map(|permit| match permit.mode {
                    PermitMode::Plain => OpenPermit::Plain,
                    PermitMode::Cipher(_) => OpenPermit::Cipher,
                })
        })
        .ok()
        .flatten()
}

/// Checks whether `file` is covered by an active staging-directory migration
/// permit (`permit_migration_dir`). Callers must enforce live protected roots
/// in `HELD` first so a directory permit can never bypass `Locked`/`Closing`.
pub(crate) fn match_dir_open(file: &Path) -> Option<OpenPermit> {
    let candidate = canonical_for_match(file);
    let state = DIR_PERMITS.read().ok()?;
    state
        .permits
        .iter()
        .rev()
        .find(|permit| path_strictly_inside_dir(&candidate, &permit.dir))
        .map(|permit| match permit.mode {
            PermitMode::Plain => OpenPermit::Plain,
            PermitMode::Cipher(_) => OpenPermit::Cipher,
        })
}

pub(crate) enum ConnectionMatch<T, F> {
    Handled(Option<T>),
    NotMatched(F),
}

/// Checks whether `file` is covered by an active single-thread exact-path
/// migration permit for `hook::on_open`.
pub(crate) fn match_thread_connection<T, F>(
    file: &Path,
    brings_a_key: bool,
    give: F,
) -> Result<ConnectionMatch<T, F>, Why>
where
    F: FnOnce(&Key) -> T,
{
    let candidate = canonical_for_match(file);
    let mut give_opt = Some(give);
    let thread_result = THREAD_PERMITS
        .try_with(|permits| -> Result<Option<Option<T>>, Why> {
            let Ok(list) = permits.try_borrow() else {
                return Ok(None);
            };
            let Some(permit) = list
                .iter()
                .rev()
                .find(|permit| path_matches_file(&candidate, &permit.target))
            else {
                return Ok(None);
            };
            match &permit.mode {
                PermitMode::Plain => {
                    permit.applied.set(true);
                    Ok(Some(None))
                }
                PermitMode::Cipher(key) => {
                    if brings_a_key {
                        return Err(Why::KeyInAddress);
                    }
                    permit.applied.set(true);
                    let f = give_opt.take().ok_or(Why::Untold)?;
                    Ok(Some(Some(f(key))))
                }
            }
        })
        .unwrap_or(Ok(None))?;
    if let Some(handled) = thread_result {
        return Ok(ConnectionMatch::Handled(handled));
    }
    let give = give_opt.ok_or(Why::Untold)?;
    Ok(ConnectionMatch::NotMatched(give))
}

/// Checks whether `file` is covered by an active staging-directory migration
/// permit for `hook::on_open` (consulted ONLY for paths outside live protected
/// roots in `HELD`).
pub(crate) fn match_dir_connection<T, F>(
    file: &Path,
    brings_a_key: bool,
    give: F,
) -> Result<ConnectionMatch<T, F>, Why>
where
    F: FnOnce(&Key) -> T,
{
    let candidate = canonical_for_match(file);
    if let Ok(state) = DIR_PERMITS.read() {
        if let Some(permit) = state
            .permits
            .iter()
            .rev()
            .find(|permit| path_strictly_inside_dir(&candidate, &permit.dir))
        {
            return match &permit.mode {
                PermitMode::Plain => Ok(ConnectionMatch::Handled(None)),
                PermitMode::Cipher(key) => {
                    if brings_a_key {
                        return Err(Why::KeyInAddress);
                    }
                    Ok(ConnectionMatch::Handled(Some(give(key))))
                }
            };
        }
    }
    Ok(ConnectionMatch::NotMatched(give))
}

fn file_starts_with_plain_header(path: &Path) -> io::Result<bool> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    let mut head = [0_u8; 16];
    match file.read_exact(&mut head) {
        Ok(()) => Ok(&head == shim::PLAIN),
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(err),
    }
}

/// Opens a single database at `path` for migration with explicit `key`
/// (`Plain` or `Cipher(&Key)`), scoped strictly to the current thread and the
/// exact canonical path `path`.
///
/// Works identically whether `keeper-keyed` is in `Never`, `Locked`, `Open`,
/// or `Untold`, never exposes keys to other threads, refuses a plain file when
/// `Cipher` is requested, and enforces `PRAGMA temp_store = MEMORY`.
pub fn open_for_migration(
    path: &Path,
    flags: OpenFlags,
    key: MigrationKey<'_>,
) -> rusqlite::Result<Connection> {
    let os_path = if flags.contains(OpenFlags::SQLITE_OPEN_URI) {
        decode_file_uri_to_path(path).unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    };
    let target = canonical_for_match(&os_path);
    let fallback_key = match &key {
        MigrationKey::Plain => None,
        MigrationKey::Cipher(k) => Some(k.duplicate()),
    };
    let (_guard, applied) = push_thread_permit(target, PermitMode::from_key(key));
    let conn = shim::open_via_shim(path, flags)?;
    if let Some(k) = fallback_key {
        if !applied.get() {
            // Hook was not installed (e.g. `State::Never` or `begin()` not called).
            // Refuse a plain header before applying `PRAGMA key`, matching `shim::open`.
            if file_starts_with_plain_header(&os_path).unwrap_or(false) {
                drop(conn);
                return Err(rusqlite::Error::SqliteFailure(
                    ffi::Error {
                        code: ErrorCode::AuthorizationForStatementDenied,
                        extended_code: Why::PlainFile.code(),
                    },
                    Some(Why::PlainFile.sentence().to_owned()),
                ));
            }
            // `k.text()` is strictly validated by `Key::raw` as `x'<64 lower hex>'`.
            // Pre-allocate exact capacity (14 + 67 + 35 = 116 bytes) inside a
            // zeroized buffer so key bytes can never reallocate on the heap.
            const PREFIX: &str = "PRAGMA key = \"";
            const SUFFIX: &str = "\"; PRAGMA cipher_compatibility = 4;";
            let key_text = k.text();
            let cap = PREFIX.len() + key_text.len() + SUFFIX.len();
            let mut pragma = Zeroizing::new(String::with_capacity(cap));
            let initial_cap = pragma.capacity();
            pragma.push_str(PREFIX);
            pragma.push_str(key_text);
            pragma.push_str(SUFFIX);
            debug_assert_eq!(pragma.capacity(), initial_cap);
            conn.execute_batch(pragma.as_str())?;
        }
    }
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    Ok(conn)
}

/// Runs `work` on the current thread with `target` permitted for `ATTACH` in
/// `key` mode (`Plain` for reverse export, `Cipher` for forward / rotate-root
/// export), without exposing any other path or thread.
pub fn with_migration_attach_target<T>(
    target: &Path,
    key: MigrationKey<'_>,
    work: impl FnOnce() -> T,
) -> T {
    let canonical = canonical_for_match(target);
    let (_guard, _applied) = push_thread_permit(canonical, PermitMode::from_key(key));
    work()
}

/// Permits every SQLite connection opened strictly inside `dir` (including from
/// pooled blocking worker threads such as `matrix-sdk-sqlite`) to use `key`
/// until the returned [`MigrationDirGuard`] is dropped.
///
/// Refuses the filesystem root and refuses any path overlapping (equal to,
/// ancestor of, or subdirectory inside) an active protected root in `HELD`, so
/// live stores and their subdirectories can never be blanket-opened.
pub fn permit_migration_dir(
    dir: &Path,
    key: MigrationKey<'_>,
) -> Result<MigrationDirGuard, Failed> {
    let canonical = spelled(real(dir).map_err(|err| Failed::Directory(err.kind()))?);
    if canonical.parent().is_none() {
        return Err(Failed::Directory(io::ErrorKind::InvalidInput));
    }
    let was_never = {
        let held = HELD.read().unwrap_or_else(PoisonError::into_inner);
        let overlaps_live_root = match &held.state {
            State::Untold => return Err(Failed::Directory(io::ErrorKind::PermissionDenied)),
            State::Locked(roots) => roots
                .iter()
                .any(|root| paths_overlap(&canonical, root.dir())),
            State::Open(open) | State::Closing(open) => paths_overlap(&canonical, open.root.dir()),
            State::Never => false,
        };
        if overlaps_live_root {
            return Err(Failed::Directory(io::ErrorKind::PermissionDenied));
        }
        matches!(held.state, State::Never)
    };
    let mode = PermitMode::from_key(key);
    let mut state = DIR_PERMITS.write().unwrap_or_else(PoisonError::into_inner);
    let mut holds_never_hook = false;
    if was_never && matches!(mode, PermitMode::Cipher(_)) {
        if state.never_hook_refs == 0 {
            hook::install()?;
        }
        state.never_hook_refs += 1;
        holds_never_hook = true;
    }
    let id = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
    state.permits.push(DirPermit {
        id,
        dir: canonical,
        mode,
    });
    Ok(MigrationDirGuard {
        id,
        holds_never_hook,
    })
}

/// Synchronous wrapper around [`permit_migration_dir`].
pub fn with_migration_dir<T>(
    dir: &Path,
    key: MigrationKey<'_>,
    work: impl FnOnce() -> T,
) -> Result<T, Failed> {
    let _guard = permit_migration_dir(dir, key)?;
    Ok(work())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_sqlite_file_uri_with_reserved_characters() {
        let decoded = decode_file_uri_to_path(Path::new(
            "file:///tmp/dir%20with%25pct%3Fq%23hash/keeper.db?immutable=1",
        ))
        .expect("decode uri");
        assert_eq!(decoded, PathBuf::from("/tmp/dir with%pct?q#hash/keeper.db"));
        let localhost = decode_file_uri_to_path(Path::new(
            "file://localhost/var/data/a%20b.sqlite?immutable=1#frag",
        ))
        .expect("decode localhost");
        assert_eq!(localhost, PathBuf::from("/var/data/a b.sqlite"));
        assert!(decode_file_uri_to_path(Path::new("file://remote/a.db")).is_none());
    }
}
