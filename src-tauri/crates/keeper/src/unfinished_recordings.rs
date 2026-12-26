//! The recordings this computer began and has not finished, by their exact folders.
//!
//! A start of keeper finishes what a crash or a stop left ([`look`]). The folders that
//! are recorded into now tell only of those that are in them: a destination that was
//! changed, paused or taken away since would hide one for good. So each session is
//! written down before it records, and struck out once its folder is as it stays.
//!
//! A file for each in keeper's data directory (`unfinished-recordings/<session>.json`),
//! with the folder's path and nothing of what is recorded.

use std::path::{Path, PathBuf};

use keeper_recordings::recording::{finish_unfinished_session, sync_folder, Unfinished};

const FOLDER: &str = "unfinished-recordings";

fn entry(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join(FOLDER).join(format!("{session_id}.json"))
}

/// Write `folder` down as the one session `session_id` records into. On the disk once it
/// answers. A recording goes on without it: it only is found less surely.
pub(crate) fn remember(data_dir: &Path, session_id: &str, folder: &Path) {
    use std::io::Write as _;
    let write = || {
        let at = entry(data_dir, session_id);
        let folder = folder.to_str().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "a path that is no text")
        })?;
        let list = data_dir.join(FOLDER);
        if !list.is_dir() {
            std::fs::create_dir_all(&list)?;
            sync_folder(data_dir)?;
        }
        let beside = at.with_extension("tmp");
        let mut file = std::fs::File::create(&beside)?;
        file.write_all(serde_json::to_string(folder)?.as_bytes())?;
        file.sync_all()?;
        std::fs::rename(&beside, &at)?;
        sync_folder(&list)
    };
    if let Err(error) = write() {
        tracing::warn!(%error, "an unfinished recording could not be written down");
    }
}

/// The session's folder is as it stays.
pub(crate) fn forget(data_dir: &Path, session_id: &str) {
    strike(&entry(data_dir, session_id));
}

fn strike(entry: &Path) {
    match std::fs::remove_file(entry) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(%error, "a finished recording stays on the list of unfinished ones");
        }
        // One that comes back after a power cut is looked at once more, and struck out.
        _ => {}
    }
}

/// Finish every session on the list that can be finished now. The folders that changed.
pub(crate) fn look(data_dir: &Path, is_active: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(data_dir.join(FOLDER)) else {
        return Vec::new();
    };
    let mut finished = Vec::new();
    for entry in entries.flatten().map(|entry| entry.path()) {
        if entry.extension().is_none_or(|end| end != "json") {
            continue;
        }
        let read = std::fs::read(&entry).map(|text| serde_json::from_slice::<PathBuf>(&text));
        let folder = match read {
            Ok(Ok(folder)) => folder,
            _ => {
                tracing::warn!("an entry of the list of unfinished recordings does not read");
                continue;
            }
        };
        match finish_unfinished_session(&folder, is_active) {
            Unfinished::Finished => {
                tracing::info!("an unfinished recording was finished where it was made");
                finished.push(folder);
                strike(&entry);
            }
            Unfinished::Over => strike(&entry),
            // Its drive is not here, or something of it is not to be touched yet.
            Unfinished::Stays => {}
        }
    }
    finished.sort();
    finished
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_recordings::recording::{CaptureTarget, SessionDevices, SessionManifest};

    fn session(folder: &Path) {
        let devices = SessionDevices {
            system_audio: false,
            microphone: true,
            camera: false,
        };
        SessionManifest::create(folder.to_owned(), CaptureTarget::audio_only(), devices)
            .expect("a session");
        std::fs::write(folder.join("audio-0000.m4a"), [1; 64]).expect("a segment");
    }

    fn status(folder: &Path) -> String {
        let manifest = SessionManifest::load(folder).expect("a manifest");
        format!("{:?}", manifest.status)
    }

    fn listed(data: &Path) -> usize {
        std::fs::read_dir(data.join(FOLDER)).map_or(0, |all| all.flatten().count())
    }

    /// It is found by its own folder, whatever is recorded into by then; one that is
    /// recorded now, or whose drive is away, waits; one that a person removed is over.
    #[test]
    fn a_start_finds_each_where_it_was_made() {
        let place = tempfile::tempdir().expect("a place");
        let (data, drive) = (place.path().join("data"), place.path().join("drive"));
        std::fs::create_dir(&data).expect("data");
        let [crashed, live, away, removed] =
            ["crashed", "live", "away/on it", "removed"].map(|name| drive.join(name));
        std::fs::create_dir_all(&drive).expect("drive");
        std::fs::create_dir(drive.join("away")).expect("a drive of its own");
        for (id, folder) in [("1", &crashed), ("2", &live), ("3", &away), ("4", &removed)] {
            session(folder);
            remember(&data, id, folder);
        }
        std::fs::rename(drive.join("away"), place.path().join("unplugged")).expect("away");
        std::fs::remove_dir_all(&removed).expect("removed");

        let is_active = |folder: &Path| folder == live;
        assert_eq!(look(&data, &is_active), std::slice::from_ref(&crashed));
        assert_eq!(status(&crashed), "Recovered");
        assert_eq!(status(&live), "Recording");
        assert_eq!(listed(&data), 2);
        assert_eq!(look(&data, &is_active), Vec::<PathBuf>::new());

        std::fs::rename(place.path().join("unplugged"), drive.join("away")).expect("back");
        assert_eq!(look(&data, &is_active), [away]);
        forget(&data, "2");
        assert_eq!(listed(&data), 0);
    }
}
