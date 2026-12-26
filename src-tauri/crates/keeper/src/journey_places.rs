//! The river map's pins, kept searches, their commands and seen notices, kept on
//! this device (epic-journey-places, JP/AD-2; MW/AD-3): the two commands every
//! window that draws the map asks, and the channel on which each of them hears of
//! a change. Where the person was stands beside it (`journey_history`).
//!
//! What a document may hold and what a change does is
//! `keeper_settings::journey_places`'; this reads the row, writes it and speaks.
//! A change is read, applied and written under [`KEPT`], so two windows changing
//! two flags at the same moment both keep theirs. One process holds every window
//! of keeper, and `keeperd` has no use for the row, so the lock is this
//! process's.
//!
//! In daemon mode nothing differs: the row is this window's own, in `keeper.db`.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use keeper_core::error::CoreError;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_settings::journey_places::{JourneyPlacesChangeVm, JourneyPlacesVm, Refused};
use tauri::ipc::Channel;

use crate::ipc::AppState;
use crate::journey_window::Listening;

/// The settings row; `keeper_settings_api::keys` says who may set it (nobody).
const JOURNEY_PLACES_KEY: &str = "ui.journey_places";

/// The windows that hear of a change, each on the channel its page gave. No event of
/// Tauri's: whoever may listen to those hears what is sent to any window.
static WATCHING: Listening = Listening::new();

/// Held from the read of the row to its write.
static KEPT: Mutex<()> = Mutex::new(());

/// Why a change was not kept.
#[derive(Debug, thiserror::Error)]
pub(crate) enum NotKept {
    /// A bound of the document: the person can do something about it.
    #[error(transparent)]
    Refused(#[from] Refused),
    #[error("keeper could not read or write what the map keeps: {0}")]
    Store(#[from] CoreError),
    #[error("keeper could not write what the map keeps: {0}")]
    Spelling(#[from] serde_json::Error),
}

/// `own` are the slash commands keeper has itself (`shell_registry`).
fn read(dir: &Path, own: &[String]) -> Result<JourneyPlacesVm, CoreError> {
    let stored = keeper_core::registry::get_setting(dir, JOURNEY_PLACES_KEY)?;
    Ok(JourneyPlacesVm::read(stored.as_deref(), own))
}

/// `change` made to what `dir` keeps, and whether that moved anything.
fn change(
    dir: &Path,
    change: JourneyPlacesChangeVm,
    own: &[String],
) -> Result<(JourneyPlacesVm, bool), NotKept> {
    let _one_at_a_time = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let before = read(dir, own)?;
    let mut kept = before.clone();
    kept.apply(change, own)?;
    let moved = kept != before;
    if moved {
        let text = serde_json::to_string(&kept)?;
        keeper_core::registry::set_setting(dir, JOURNEY_PLACES_KEY, &text)?;
    }
    Ok((kept, moved))
}

pub(crate) fn failed(error: impl std::fmt::Display, retriable: bool) -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable,
    }
}

pub(crate) fn data_dir(state: &AppState) -> Result<PathBuf, IpcError> {
    state
        .platform
        .data_dir()
        .map_err(|error| failed(error, false))
}

/// What the map keeps on this device: keeper's app window and a journey window.
#[tauri::command]
pub async fn journey_places_get(
    state: tauri::State<'_, AppState>,
) -> Result<JourneyPlacesVm, IpcError> {
    let dir = data_dir(&state)?;
    let own = crate::shell_registry::own_slash_commands();
    tauri::async_runtime::spawn_blocking(move || read(&dir, &own))
        .await
        .map_err(|error| failed(error, true))?
        .map_err(|error| failed(NotKept::from(error), true))
}

/// Make one change and answer all that is kept now; every window hears of it.
/// Rejects with the sentence of a refusal, and then nothing was kept.
#[tauri::command]
pub async fn journey_places_change(
    state: tauri::State<'_, AppState>,
    change: JourneyPlacesChangeVm,
) -> Result<JourneyPlacesVm, IpcError> {
    let dir = data_dir(&state)?;
    let own = crate::shell_registry::own_slash_commands();
    let (kept, moved) =
        tauri::async_runtime::spawn_blocking(move || self::change(&dir, change, &own))
            .await
            .map_err(|error| failed(error, true))?
            .map_err(not_kept)?;
    if moved {
        WATCHING.say_to_all();
    }
    Ok(kept)
}

/// A refusal as the person reads it; anything else is logged too.
pub(crate) fn not_kept(error: NotKept) -> IpcError {
    let refused = matches!(error, NotKept::Refused(_));
    if !refused {
        tracing::warn!(%error, "river map: a change was not kept");
    }
    failed(error, !refused)
}

/// The page of the window that asks hears on `channel`, from here on, that what is
/// kept changed: it reads it again. One that loads again takes its last page's place.
#[tauri::command]
pub fn journey_places_watch(webview: tauri::Webview, channel: Channel<()>) {
    let hears = Box::new(move || channel.send(()).is_ok());
    WATCHING.listens(webview.label(), hears);
}

/// Window `label` is gone.
pub(crate) fn forget(label: &str) {
    WATCHING.ends(label);
    crate::journey_history::forget(label);
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_settings::journey_places::{JourneyPinVm, SLOTS};

    fn place(id: &str) -> JourneyPinVm {
        JourneyPinVm::Place { id: id.to_owned() }
    }

    fn pin(slot: u32, id: &str) -> JourneyPlacesChangeVm {
        JourneyPlacesChangeVm::Pin {
            slot,
            pin: place(id),
        }
    }

    fn store(dir: &Path, text: &str) {
        keeper_core::registry::set_setting(dir, JOURNEY_PLACES_KEY, text).expect("stored");
    }

    /// Two windows at once, over the real `keeper.db`: what one changes the other
    /// never takes back.
    #[test]
    fn changes_of_two_windows_are_all_kept() {
        const EACH: i64 = 20;
        let home = tempfile::tempdir().expect("a data directory");
        let dir = home.path();
        std::thread::scope(|windows| {
            for (slot, window) in [(0, "left"), (4, "right")] {
                windows.spawn(move || {
                    for turn in 0..EACH {
                        let place = format!("{window}-{turn}");
                        change(dir, pin(slot, &place), &[]).expect("pinned");
                        change(
                            dir,
                            JourneyPlacesChangeVm::See {
                                notices: vec![place],
                                at_ms: turn,
                            },
                            &[],
                        )
                        .expect("seen");
                    }
                });
            }
        });
        let kept = read(dir, &[]).expect("read");
        assert_eq!(kept.pins[0], Some(place("left-19")));
        assert_eq!(kept.pins[4], Some(place("right-19")));
        assert_eq!(kept.pins[1], Some(place("messages")), "untouched");
        assert_eq!(kept.seen.len(), 40, "no notice was lost between them");
    }

    #[test]
    fn a_damaged_value_shows_the_first_flags_and_the_next_change_mends_it() {
        let home = tempfile::tempdir().expect("a data directory");
        let dir = home.path();
        let first = JourneyPlacesVm::read(None, &[]);
        assert_eq!(read(dir, &[]).expect("nothing kept"), first);
        store(dir, "{\"pins\": [nul");
        assert_eq!(read(dir, &[]).expect("damaged"), first);
        let (kept, moved) = change(dir, pin(4, "sync"), &[]).expect("pinned");
        assert!(moved);
        assert_eq!(kept.pins[4], Some(place("sync")));
        // As a restart reads it: from the file alone.
        assert_eq!(read(dir, &[]).expect("mended"), kept);
    }

    #[test]
    fn a_refused_change_writes_nothing_and_the_same_again_says_nothing() {
        let home = tempfile::tempdir().expect("a data directory");
        let dir = home.path();
        let sixth = u32::try_from(SLOTS).expect("small");
        let error = change(dir, pin(sixth, "sync"), &[]).expect_err("no sixth slot");
        assert!(error.to_string().contains("five flags"), "{error}");
        assert_eq!(
            keeper_core::registry::get_setting(dir, JOURNEY_PLACES_KEY).expect("read"),
            None
        );
        let (_, moved) = change(dir, pin(0, "recordings"), &[]).expect("the flag that is there");
        assert!(!moved, "no window is told of a change that is none");
    }
}
