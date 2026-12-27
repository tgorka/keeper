//! Shell call sites of `keeper_files::picked`: an iPhone's copies of the files a person picks, taken
//! as they are picked and let go once keeper has their bytes.
//!
//! Only an iPhone and an iPad have them ([`begin`]). Everywhere else each of these does nothing: a
//! computer's chooser answers the person's own file, and Android's answers no path.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, MutexGuard, OnceLock, PoisonError};

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_files::organise::UploadRunVm;
use keeper_files::picked::{left_vm, Left, Picked, PickedLeftVm};
use keeper_files::Files;

/// keeper's own folder of them, below the data directory.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
const PICKED_DIR: &str = "picked";

/// Where this device's copies lie, where it has any.
static HERE: OnceLock<Picked> = OnceLock::new();

/// What earlier runs left, less what a drive was seen to have since.
static LEFT: Mutex<Vec<Left>> = Mutex::new(Vec::new());

/// The copies read into an agent's message that is not sent yet, by the handles of [`handed`].
static HANDED: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Mutex::default);

fn locked<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Look where the copies lie, before anybody can pick a file: what lies there now is an earlier
/// run's.
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
pub(crate) fn begin(data_dir: &Path) {
    let Some(caches) = dirs::cache_dir() else {
        return;
    };
    let picked = Picked::new(data_dir.join(PICKED_DIR), std::env::temp_dir(), caches);
    *locked(&LEFT) = picked.left();
    let _ = HERE.set(picked);
}

/// The file a chooser answered, in keeper's own folder when it is the system's copy.
pub(crate) fn take(path: PathBuf) -> PathBuf {
    match HERE.get() {
        Some(picked) => picked.take(&path),
        None => path,
    }
}

/// The file at `path` is sent, or waits in a queue that has its bytes.
pub(crate) fn let_go(path: &Path) {
    if let Some(picked) = HERE.get() {
        picked.let_go(path);
    }
}

/// The file at `path` was copied to `kept`.
pub(crate) fn kept_at(path: &Path, kept: &Path) {
    if let Some(picked) = HERE.get() {
        picked.kept_at(path, kept);
    }
}

/// `files` uploaded `sources` and answered `run`.
pub(crate) fn uploaded(files: &Files, sources: &[String], run: &UploadRunVm) {
    if let Some(picked) = HERE.get() {
        files.let_go_sent(picked, sources, run);
    }
}

/// The files at `paths` were read into a message, under `handles`: in memory alone until it is sent.
pub(crate) fn handed(handles: &[String], paths: &[PathBuf]) {
    if HERE.get().is_some() {
        locked(&HANDED).extend(handles.iter().cloned().zip(paths.iter().cloned()));
    }
}

/// The message with `handles` is `sent`, or they are spent without it: then the person sends the same
/// files again.
pub(crate) fn spent(handles: &[String], sent: bool) {
    let paths = of_handles(&mut locked(&HANDED), handles);
    if sent {
        paths.iter().for_each(|path| let_go(path));
    }
}

fn of_handles(handed: &mut HashMap<String, PathBuf>, handles: &[String]) -> Vec<PathBuf> {
    let paths = handles.iter().filter_map(|handle| handed.remove(handle));
    paths.collect()
}

/// Every domain this device holds, opened; `false` beside them when one could not be.
fn domains() -> (Vec<Files>, bool) {
    let Some(hq) = crate::hq_ipc::service() else {
        return (Vec::new(), true);
    };
    let known = hq.domains().borrow().domains.clone();
    let opened: Vec<Files> = known
        .iter()
        .filter_map(|domain| {
            crate::files_readonly_ipc::open(&hq, &domain.name, false)
                .map_err(|error| tracing::debug!(%error, "files: a domain was not asked for picked copies"))
                .ok()
        })
        .collect();
    let all = opened.len() == known.len();
    (opened, all)
}

/// Let what earlier runs left go where a drive has it, once every domain can be asked; what to tell
/// the person of the rest. Reads files and the replica: never on the async runtime.
pub(crate) fn settle() -> PickedLeftVm {
    let Some(picked) = HERE.get() else {
        return PickedLeftVm::default();
    };
    let mut left = locked(&LEFT);
    if left.is_empty() {
        return PickedLeftVm::default();
    }
    let (domains, all) = domains();
    if all {
        *left = picked.settle(std::mem::take(&mut *left), &domains);
    }
    left_vm(&left, all)
}

/// Take what the web's file chooser answered into keeper's own folder: each path where it is now, in
/// order. A path that is no copy of the system's comes back as it is.
#[tauri::command]
pub async fn picked_take(paths: Vec<String>) -> Result<Vec<String>, IpcError> {
    let taken = |raw: String| {
        let path = keeper_files::organise::source_path(&raw).map(take);
        path.and_then(|path| path.to_str().map(str::to_owned))
            .unwrap_or(raw)
    };
    blocking(move || paths.into_iter().map(taken).collect()).await
}

/// The copies of picked files that earlier runs left and no drive is seen to have.
#[tauri::command]
pub async fn picked_left() -> Result<PickedLeftVm, IpcError> {
    blocking(settle).await
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, IpcError> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|error| IpcError {
            code: IpcErrorCode::Internal,
            message: error.to_string(),
            account_id: None,
            retriable: true,
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_handle_names_its_file_once() {
        let of = |names: &[&str]| -> Vec<String> { names.iter().map(|&n| n.to_owned()).collect() };
        let mut handed: HashMap<String, PathBuf> = of(&["h1", "h2"])
            .into_iter()
            .zip([PathBuf::from("/a"), PathBuf::from("/b")])
            .collect();
        assert_eq!(
            of_handles(&mut handed, &of(&["h2", "pasted"])),
            [PathBuf::from("/b")]
        );
        assert!(of_handles(&mut handed, &of(&["h2"])).is_empty());
        assert_eq!(handed.len(), 1);
    }

    /// Where the system makes no copies, a path stays what it was.
    #[tokio::test]
    async fn a_computers_own_file_is_answered_as_it_came() {
        let paths = vec![
            "/home/ana/a.pdf".to_owned(),
            "file:///home/ana/b%20c.pdf".to_owned(),
            "content://media/1".to_owned(),
        ];
        assert_eq!(
            picked_take(paths).await.expect("answers"),
            ["/home/ana/a.pdf", "/home/ana/b c.pdf", "content://media/1"]
        );
        assert_eq!(
            picked_left().await.expect("answers"),
            PickedLeftVm::default()
        );
    }
}
