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

/// Where this device's copies lie, where it has any, and its data directory.
static HERE: OnceLock<(Picked, PathBuf)> = OnceLock::new();

/// What earlier runs left and what waits since this one began, less what a drive was seen to have.
static LEFT: Mutex<Vec<Left>> = Mutex::new(Vec::new());

/// One [`settle`] at a time: it asks servers, and nobody waits for it, nor for [`LEFT`] meanwhile.
#[cfg(not(desktop))]
static SETTLING: Mutex<()> = Mutex::new(());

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
    let _ = HERE.set((picked, data_dir.to_path_buf()));
}

/// The file a chooser answered, in keeper's own folder when it is the system's copy.
pub(crate) fn take(path: PathBuf) -> PathBuf {
    match HERE.get() {
        Some((picked, _)) => picked.take(&path),
        None => path,
    }
}

/// The file at `path` is sent, or waits in a queue that has its bytes.
pub(crate) fn let_go(path: &Path) {
    if let Some((picked, _)) = HERE.get() {
        picked.let_go(path);
    }
}

/// The file at `path` was copied to `kept`.
pub(crate) fn kept_at(path: &Path, kept: &Path) {
    if let Some((picked, _)) = HERE.get() {
        picked.kept_at(path, kept);
    }
}

/// `files` uploaded `sources` and answered `run`.
pub(crate) fn uploaded(files: &Files, sources: &[String], run: &UploadRunVm) {
    let Some((picked, data_dir)) = HERE.get() else {
        return;
    };
    if let Some(states) = states(data_dir) {
        let stay = files.let_go_sent(picked, sources, run, &states);
        let mut left = locked(&LEFT);
        left.retain(|copy| stay.iter().all(|one| one.path != copy.path));
        left.extend(stay);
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

/// The files state of every domain this device ever held one for, whichever server and account it is
/// of; `None` when that cannot be told, and then no copy is deleted.
fn states(data_dir: &Path) -> Option<Vec<PathBuf>> {
    keeper_hq_client::databases::files_states(data_dir)
        .map_err(|error| tracing::warn!(%error, "files: which queues lie here is not known"))
        .ok()
}

/// Every domain this device holds: with its transfer, which asks the server, or, before that was
/// reached, for its queue alone.
#[cfg(not(desktop))]
fn domains() -> Vec<Files> {
    let Some(hq) = crate::hq_ipc::service() else {
        return Vec::new();
    };
    let known = hq.domains().borrow().domains.clone();
    let open = |name: &str| {
        crate::files_readonly_ipc::open(&hq, name, true)
            .or_else(|_| crate::files_readonly_ipc::open_here(&hq, name))
            .map_err(
                |error| tracing::debug!(%error, "files: a domain was not asked for picked copies"),
            )
            .ok()
    };
    known
        .iter()
        .filter_map(|domain| open(&domain.name))
        .collect()
}

/// Let what is left go where a drive is sure to have it. It may wait for a server, so nobody waits
/// for it: it runs on a thread of its own, unless one does already.
#[cfg(not(desktop))]
pub(crate) fn settle() {
    if HERE.get().is_none() || locked(&LEFT).is_empty() {
        return;
    }
    tauri::async_runtime::spawn_blocking(|| {
        let Some((picked, data_dir)) = HERE.get() else {
            return;
        };
        let Ok(_one) = SETTLING.try_lock() else {
            return;
        };
        let Some(states) = states(data_dir) else {
            return;
        };
        let asked = locked(&LEFT).clone();
        let stay = picked.settle(asked.clone(), &domains(), &states);
        settled(&mut locked(&LEFT), &asked, stay);
    });
}

/// Of `asked`, `stay` is what stays in `left`; what came to it meanwhile was not asked about.
#[cfg(any(test, not(desktop)))]
fn settled(left: &mut Vec<Left>, asked: &[Left], stay: Vec<Left>) {
    left.retain(|copy| asked.iter().all(|one| one.path != copy.path));
    left.extend(stay);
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

/// The copies of picked files that are left here and that no drive is seen to have, as known now;
/// they are asked about again behind the answer.
#[tauri::command]
pub async fn picked_left() -> Result<PickedLeftVm, IpcError> {
    #[cfg(not(desktop))]
    settle();
    Ok(left_vm(&locked(&LEFT), None))
}

/// Delete the copies `ids` of what is left, which the person confirmed: `known` as copies that have a
/// second one. What is left then, and why something of it stayed.
#[tauri::command]
pub async fn picked_delete(ids: Vec<String>, known: bool) -> Result<PickedLeftVm, IpcError> {
    #[cfg(not(desktop))]
    {
        blocking(move || delete(&ids, known)).await
    }
    #[cfg(desktop)]
    {
        let _ = (ids, known);
        Ok(PickedLeftVm::default())
    }
}

#[cfg(not(desktop))]
fn delete(ids: &[String], known: bool) -> PickedLeftVm {
    let Some((picked, data_dir)) = HERE.get() else {
        return PickedLeftVm::default();
    };
    // Which uploads wait is known only from all of their queues.
    let Some(states) = states(data_dir) else {
        let why = "keeper could not see what still waits to be sent, so it deleted nothing.";
        return left_vm(&locked(&LEFT), Some(why.to_owned()));
    };
    let _one = locked(&SETTLING);
    let asked = locked(&LEFT).clone();
    let (stay, said) = picked.delete_asked(asked.clone(), ids, known, &domains(), &states);
    let mut left = locked(&LEFT);
    settled(&mut left, &asked, stay);
    left_vm(&left, said)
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

    #[test]
    fn what_came_while_the_others_were_asked_about_stays_in_the_list() {
        let dir = tempfile::tempdir().expect("tempdir");
        let [own, tmp, caches] = ["own", "tmp", "caches"].map(|name| dir.path().join(name));
        std::fs::create_dir_all(&caches).expect("folder");
        for name in ["a", "b", "c"] {
            std::fs::write(caches.join(name), name).expect("write");
        }
        let there = Picked::new(own, tmp, caches).left();
        let mut left = there.clone();
        settled(&mut left, &there[..2], vec![there[1].clone()]);
        assert_eq!(left, [there[2].clone(), there[1].clone()]);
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
