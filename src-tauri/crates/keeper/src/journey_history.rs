//! Where the person was on the river map, kept on this device (MW/AD-5): read,
//! changed and heard of as the flags are (`journey_places`), in a row of its own,
//! so that a visit does not rewrite what they pinned.
//!
//! What a document may hold and what a change does is
//! `keeper_settings::journey_history`'s. No line of the log names a visit.

use std::path::Path;
use std::sync::{Mutex, PoisonError};

use keeper_core::error::CoreError;
use keeper_core::vm::IpcError;
use keeper_settings::journey_history::{JourneyHistoryChangeVm, JourneyHistoryVm};
use tauri::ipc::Channel;

use crate::ipc::AppState;
use crate::journey_places::{data_dir, failed, not_kept, NotKept};
use crate::journey_window::Listening;

/// The settings row; `keeper_settings_api::keys` says who may set it (nobody).
const JOURNEY_HISTORY_KEY: &str = "ui.journey_history";

/// The windows that hear of a change, each on the channel its page gave.
static WATCHING: Listening = Listening::new();

/// Held from the read of the row to its write.
static KEPT: Mutex<()> = Mutex::new(());

fn read(dir: &Path) -> Result<JourneyHistoryVm, CoreError> {
    let stored = keeper_core::registry::get_setting(dir, JOURNEY_HISTORY_KEY)?;
    Ok(JourneyHistoryVm::read(stored.as_deref()))
}

/// `change` made to what `dir` keeps, and whether that moved anything.
fn change(dir: &Path, change: JourneyHistoryChangeVm) -> Result<(JourneyHistoryVm, bool), NotKept> {
    let _one_at_a_time = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let before = read(dir)?;
    let mut kept = before.clone();
    kept.apply(change)?;
    let moved = kept != before;
    if moved {
        let text = serde_json::to_string(&kept)?;
        keeper_core::registry::set_setting(dir, JOURNEY_HISTORY_KEY, &text)?;
    }
    Ok((kept, moved))
}

/// Where the person was: keeper's app window and a journey window.
#[tauri::command]
pub async fn journey_history_get(
    state: tauri::State<'_, AppState>,
) -> Result<JourneyHistoryVm, IpcError> {
    let dir = data_dir(&state)?;
    tauri::async_runtime::spawn_blocking(move || read(&dir))
        .await
        .map_err(|error| failed(error, true))?
        .map_err(|error| failed(NotKept::from(error), true))
}

/// Make one change and answer all that is kept now; every window hears of it.
/// Rejects with the sentence of a refusal, and then nothing was kept.
#[tauri::command]
pub async fn journey_history_change(
    state: tauri::State<'_, AppState>,
    change: JourneyHistoryChangeVm,
) -> Result<JourneyHistoryVm, IpcError> {
    let dir = data_dir(&state)?;
    let (kept, moved) = tauri::async_runtime::spawn_blocking(move || self::change(&dir, change))
        .await
        .map_err(|error| failed(error, true))?
        .map_err(not_kept)?;
    if moved {
        WATCHING.say_to_all();
    }
    Ok(kept)
}

/// The page of the window that asks hears on `channel`, from here on, that the history changed.
#[tauri::command]
pub fn journey_history_watch(webview: tauri::Webview, channel: Channel<()>) {
    let hears = Box::new(move || channel.send(()).is_ok());
    WATCHING.listens(webview.label(), hears);
}

/// Window `label` is gone.
pub(crate) fn forget(label: &str) {
    WATCHING.ends(label);
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_settings::journey_history::{JourneyVisitVm, JourneyVisitedVm};

    fn visit(id: &str, at_ms: i64) -> JourneyHistoryChangeVm {
        JourneyHistoryChangeVm::Visit {
            visit: JourneyVisitVm {
                what: JourneyVisitedVm::Place { id: id.to_owned() },
                title: id.to_owned(),
                at_ms,
            },
        }
    }

    /// Over the real `keeper.db`: what two windows write is all there, and the flags are untouched.
    #[test]
    fn visits_of_two_windows_are_all_kept_in_a_row_of_their_own() {
        let home = tempfile::tempdir().expect("a data directory");
        let dir = home.path();
        std::thread::scope(|windows| {
            for window in ["left", "right"] {
                windows.spawn(move || {
                    for turn in 0..20 {
                        change(dir, visit(&format!("{window}-{turn}"), turn)).expect("kept");
                    }
                });
            }
        });
        assert_eq!(read(dir).expect("read").visits.len(), 40);
        let flags = keeper_core::registry::get_setting(dir, "ui.journey_places").expect("read");
        assert_eq!(flags, None);
    }

    #[test]
    fn a_refused_visit_writes_nothing_and_turned_off_nothing_is_written() {
        let home = tempfile::tempdir().expect("a data directory");
        let dir = home.path();
        change(dir, visit("", 1)).expect_err("no address");
        assert_eq!(
            keeper_core::registry::get_setting(dir, JOURNEY_HISTORY_KEY).expect("read"),
            None
        );
        let (_, moved) = change(dir, JourneyHistoryChangeVm::Turn { off: true }).expect("off");
        assert!(moved);
        let (kept, moved) = change(dir, visit("a", 2)).expect("said nowhere");
        assert!(!moved && kept.visits.is_empty());
    }
}
