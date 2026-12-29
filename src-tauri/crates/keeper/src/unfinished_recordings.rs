//! The recordings this computer began and has not finished, by their exact folders.
//!
//! A start of keeper finishes what a crash or a stop left ([`look`]). The folders that
//! are recorded into now tell only of those that are in them: a destination that was
//! changed, paused or taken away since would hide one for good. So each session is
//! written down before it records, and struck out once its folder is as it stays and the
//! archive has it.
//!
//! In keeper's data directory, two files for each: `unfinished-recordings/<session>.json`
//! with the folder's path and how often it was tried, and nothing of what is recorded;
//! and an empty `<session>.lock`, locked by whoever writes the session
//! ([`keeper_recordings::session_lock`]).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keeper_recordings::recording::{
    finish_unfinished_session, is_plain, sync_folder, Asked, Locks, SessionManifest, Unfinished,
};
use keeper_recordings::session_lock::SessionLock;
use serde::{Deserialize, Serialize};

const FOLDER: &str = "unfinished-recordings";

/// A session of which something does not read is tried at each start of keeper, this many
/// times, and after that no more often than once in [`RESTS`]. What is there stays.
const TRIES: u32 = 5;
const RESTS: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long a folder that is not where it was is looked for: a drive may be away for long.
const MISSED: Duration = Duration::from_secs(90 * 24 * 60 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    folder: PathBuf,
    #[serde(default)]
    tries: u32,
    /// Milliseconds since the Unix epoch, as `missing_since`.
    #[serde(default)]
    tried_at: i64,
    #[serde(default)]
    missing_since: Option<i64>,
}

impl Entry {
    fn of(folder: &Path) -> Self {
        Self {
            folder: folder.to_path_buf(),
            tries: 0,
            tried_at: 0,
            missing_since: None,
        }
    }

    fn rests(&self, now: i64) -> bool {
        self.tries >= TRIES && !is_over(self.tried_at, RESTS, now)
    }
}

/// Whether `time` has gone by since `from`. A clock that was set back counts as that: one
/// look too many costs nothing.
fn is_over(from: i64, time: Duration, now: i64) -> bool {
    let gone = now
        .checked_sub(from)
        .and_then(|gone| u64::try_from(gone).ok());
    gone.is_none_or(|gone| Duration::from_millis(gone) >= time)
}

fn entry(data_dir: &Path, session_id: &str) -> PathBuf {
    data_dir.join(FOLDER).join(format!("{session_id}.json"))
}

/// Where the locks of the sessions are.
pub(crate) fn locks(data_dir: &Path) -> Locks {
    Locks::within(data_dir.join(FOLDER))
}

fn made_list(data_dir: &Path) -> std::io::Result<PathBuf> {
    let list = data_dir.join(FOLDER);
    if !list.is_dir() {
        std::fs::create_dir_all(&list)?;
        sync_folder(data_dir)?;
    }
    Ok(list)
}

fn write(data_dir: &Path, session_id: &str, one: &Entry) -> std::io::Result<()> {
    use std::io::Write as _;
    // An id may come from a manifest of another computer: it is a name here, or nothing.
    if !is_plain(session_id) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let list = made_list(data_dir)?;
    let at = entry(data_dir, session_id);
    let beside = at.with_extension("tmp");
    let mut file = std::fs::File::create(&beside)?;
    file.write_all(&serde_json::to_vec(one)?)?;
    file.sync_all()?;
    std::fs::rename(&beside, &at)?;
    sync_folder(&list)
}

/// Write `folder` down as the one session `session_id` records into. On the disk once it
/// answers. A recording goes on without it: it only is found less surely.
pub(crate) fn remember(data_dir: &Path, session_id: &str, folder: &Path) {
    if let Err(error) = write(data_dir, session_id, &Entry::of(folder)) {
        tracing::warn!(%error, "an unfinished recording could not be written down");
    }
}

/// Lock the session `session_id` for whoever writes it. A recording goes on without it,
/// and its manifest says so ([`keeper_recordings::recording::SessionMeta::unlocked`]).
pub(crate) fn lock_session(data_dir: &Path, session_id: &str) -> Option<SessionLock> {
    let at = locks(data_dir).of(session_id);
    let at = at.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput));
    let locked = made_list(data_dir).and_then(|_| SessionLock::take(&at?));
    locked
        .inspect_err(|error| tracing::warn!(%error, "a recording could not be locked"))
        .ok()
}

/// The session's folder is as it stays, or was taken back.
pub(crate) fn forget(data_dir: &Path, session_id: &str) {
    let entry = is_plain(session_id).then(|| entry(data_dir, session_id));
    for file in entry.into_iter().chain(locks(data_dir).of(session_id)) {
        match std::fs::remove_file(file) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                tracing::warn!(%error, "a finished recording stays on the list of unfinished ones");
            }
            // One that comes back after a power cut is looked at once more, and struck out.
            _ => {}
        }
    }
}

fn session_id(folder: &Path) -> Option<String> {
    SessionManifest::load(folder).ok()?.meta?.session_id
}

/// Every entry that reads, by its session.
fn entries(data_dir: &Path) -> Vec<(String, Entry)> {
    let Ok(files) = std::fs::read_dir(data_dir.join(FOLDER)) else {
        return Vec::new();
    };
    let mut all = Vec::new();
    for file in files.flatten().map(|file| file.path()) {
        let is_one = file.extension().is_some_and(|end| end == "json");
        let Some(id) = file
            .file_stem()
            .and_then(|id| id.to_str())
            .filter(|_| is_one)
        else {
            continue;
        };
        match std::fs::read(&file).map(|text| serde_json::from_slice(&text)) {
            Ok(Ok(one)) => all.push((id.to_owned(), one)),
            _ => tracing::warn!("an entry of the list of unfinished recordings does not read"),
        }
    }
    all.sort_by(|a, b| a.0.cmp(&b.0));
    all
}

/// The folders that were tried often enough for now ([`TRIES`]).
pub(crate) fn resting(data_dir: &Path, now: i64) -> BTreeSet<PathBuf> {
    entries(data_dir)
        .into_iter()
        .filter(|(_, one)| one.rests(now))
        .map(|(_, one)| one.folder)
        .collect()
}

/// The session in `folder` was found by a walk and stays unfinished: write it down where
/// nobody had, so that it is looked at again. `now` where that was a try that is counted.
/// Its id.
pub(crate) fn write_down(data_dir: &Path, folder: &Path, now: Option<i64>) -> Option<String> {
    let id = session_id(folder).filter(|id| is_plain(id))?;
    let known = std::fs::read(entry(data_dir, &id))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok());
    // One that is on the list was tried, and counted, by [`look`].
    if known.is_none_or(|one: Entry| one.folder != folder) {
        match now {
            Some(now) => count(data_dir, &id, Entry::of(folder), now),
            None => update(data_dir, &id, &Entry::of(folder)),
        }
    }
    Some(id)
}

fn count(data_dir: &Path, id: &str, mut one: Entry, now: i64) {
    one.tries = one.tries.saturating_add(1);
    one.tried_at = now;
    one.missing_since = None;
    if one.tries == TRIES {
        tracing::error!(
            "a part of a recording does not read, start after start: it stays where it is, and keeper tries it once a week from now on"
        );
    }
    update(data_dir, id, &one);
}

fn update(data_dir: &Path, id: &str, one: &Entry) {
    if let Err(error) = write(data_dir, id, one) {
        tracing::warn!(%error, "the list of unfinished recordings could not be written");
    }
}

/// What one look came to.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Look {
    /// The folders whose session was finished by it.
    pub finished: Vec<PathBuf>,
    /// Whether a session has to wait for whoever writes it, or may.
    pub waits: bool,
    /// The sessions of which something did not read, or could not be renamed or written.
    pub hindered: BTreeSet<String>,
}

/// Which of the sessions a look is about, and what it knows of them.
pub(crate) struct About<'a> {
    pub now: i64,
    /// The first look of this start of keeper: the one whose tries are counted.
    pub first: bool,
    /// These are left out.
    pub skip: &'a BTreeSet<String>,
    /// Who writes them.
    pub asked: Asked<'a>,
    /// Whether the archive has the finished session in the folder, or never will.
    pub archived: &'a dyn Fn(&Path) -> bool,
}

/// Finish every session on the list that can be finished now.
///
/// An entry goes at a later look than the one that finished its session: when the session
/// is archived too. Whatever ends keeper before that, the next start still knows of it.
pub(crate) fn look(data_dir: &Path, about: &About<'_>) -> Look {
    let mut came = Look::default();
    for (id, mut one) in entries(data_dir) {
        let records = (about.asked.records)(&one.folder);
        if about.skip.contains(&id) || one.rests(about.now) || records {
            continue;
        }
        let known = one.clone();
        let after = finish_unfinished_session(&one.folder, &id, about.asked);
        match after {
            Unfinished::Finished => {
                tracing::info!("an unfinished recording was finished where it was made");
                came.finished.push(one.folder.clone());
            }
            Unfinished::Over if (about.archived)(&one.folder) => {
                forget(data_dir, &id);
                continue;
            }
            // Its recorder outlived the last keeper, or somebody is at it just now.
            Unfinished::Live => came.waits = true,
            Unfinished::Over | Unfinished::Elsewhere => {}
            Unfinished::Missing => {
                let since = *one.missing_since.get_or_insert(about.now);
                if since <= about.now && is_over(since, MISSED, about.now) {
                    tracing::warn!(
                        "an unfinished recording is gone for months; keeper looks for it no longer"
                    );
                    forget(data_dir, &id);
                    continue;
                }
            }
            Unfinished::Hindered => {
                came.hindered.insert(id.clone());
                if about.first {
                    count(data_dir, &id, one, about.now);
                    continue;
                }
            }
        }
        if after != Unfinished::Missing {
            one.missing_since = None;
        }
        if one != known {
            update(data_dir, &id, &one);
        }
    }
    came
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_recordings::recording::{CaptureTarget, SessionDevices, SessionMeta};

    const DAY: i64 = 24 * 60 * 60 * 1000;

    /// An unfinished session with one segment, remembered.
    fn session(data: &Path, folder: &Path, id: &str) {
        let devices = SessionDevices {
            system_audio: false,
            microphone: true,
            camera: false,
        };
        let meta = SessionMeta {
            session_id: Some(id.to_owned()),
            ..SessionMeta::default()
        };
        let target = CaptureTarget::audio_only();
        SessionManifest::create_with_meta(folder.to_owned(), target, devices, Some(meta), None)
            .expect("a session");
        std::fs::write(folder.join("audio-0000.m4a"), [1; 64]).expect("a segment");
        remember(data, id, folder);
    }

    fn status(folder: &Path) -> String {
        let manifest = SessionManifest::load(folder).expect("a manifest");
        format!("{:?}", manifest.status)
    }

    fn listed(data: &Path) -> Vec<String> {
        entries(data).into_iter().map(|(id, _)| id).collect()
    }

    fn look_at(data: &Path, now: i64, records: &dyn Fn(&Path) -> bool, archived: bool) -> Look {
        look(
            data,
            &About {
                now,
                first: true,
                skip: &BTreeSet::new(),
                asked: Asked {
                    locks: &locks(data),
                    records,
                    outlives: false,
                    device: None,
                },
                archived: &|_| archived,
            },
        )
    }

    fn plain(data: &Path, now: i64) -> Look {
        look_at(data, now, &|_| false, true)
    }

    /// Whatever is recorded into now: what was begun is found by its own folder. One that
    /// records is left alone, one that is away is kept, and one that is finished stays on
    /// the list until the archive has it.
    #[test]
    fn each_unfinished_session_is_finished_where_it_was_made() {
        let place = tempfile::tempdir().expect("a place");
        let (data, drive) = (place.path().join("data"), place.path().join("drive"));
        std::fs::create_dir_all(&data).expect("data");
        let [crashed, live, away] = ["crashed", "live", "away"].map(|name| drive.join(name));
        for (id, folder) in [("0", &crashed), ("1", &live), ("2", &away)] {
            session(&data, folder, id);
        }
        let unplugged = place.path().join("unplugged");
        std::fs::rename(&away, &unplugged).expect("its drive is away");

        let records = |folder: &Path| folder == live;
        let first = look_at(&data, DAY, &records, true);
        assert_eq!(first.finished, std::slice::from_ref(&crashed));
        assert_eq!(
            (status(&crashed), status(&live)),
            ("Recovered".into(), "Recording".into())
        );
        assert_eq!(look_at(&data, DAY, &records, false), Look::default());
        assert_eq!(listed(&data), ["0", "1", "2"], "the archive has it not");
        assert_eq!(look_at(&data, DAY, &records, true), Look::default());
        assert_eq!(listed(&data), ["1", "2"]);

        std::fs::rename(&unplugged, &away).expect("back");
        assert_eq!(look_at(&data, 9 * DAY, &records, true).finished, [away]);
        forget(&data, "1");
        plain(&data, 9 * DAY);
        assert_eq!(listed(&data), Vec::<String>::new());
    }

    /// A folder that is not where it was is no proof of anything for ninety days, and
    /// another session that lies there by now is not touched.
    #[test]
    fn a_missing_folder_is_looked_for_for_a_long_time() {
        let place = tempfile::tempdir().expect("a place");
        let (data, folder) = (place.path().join("data"), place.path().join("one"));
        std::fs::create_dir_all(&data).expect("data");
        session(&data, &folder, "0");
        std::fs::rename(&folder, place.path().join("moved")).expect("moved");
        plain(&data, DAY);
        plain(&data, 60 * DAY);
        assert_eq!(listed(&data), ["0"]);
        // It was there again meanwhile: the days are counted anew.
        std::fs::rename(place.path().join("moved"), &folder).expect("back");
        look_at(&data, 80 * DAY, &|_| false, false);
        std::fs::rename(&folder, place.path().join("moved")).expect("moved");
        session(&data, &folder, "1");
        remember(&data, "0", &folder);
        look_at(&data, 100 * DAY, &|_| true, true);
        plain(&data, 100 * DAY);
        assert_eq!(listed(&data), ["0", "1"]);
        plain(&data, 189 * DAY);
        assert_eq!(listed(&data), ["0"]);
        plain(&data, 190 * DAY);
        assert_eq!(listed(&data), Vec::<String>::new());
    }

    /// A part that never reads is tried at five starts, then once a week, and is there
    /// all the time. Once it reads the session is finished whole.
    #[test]
    fn what_never_reads_is_tried_rarely_and_kept() {
        let place = tempfile::tempdir().expect("a place");
        let (data, folder) = (place.path().join("data"), place.path().join("one"));
        std::fs::create_dir_all(&data).expect("data");
        session(&data, &folder, "0");
        let in_the_way = folder.join(".manifest.json.tmp");
        std::fs::create_dir(&in_the_way).expect("in the way");
        for start in 0..5 {
            assert_eq!(plain(&data, DAY + start).hindered.len(), 1, "{start}");
            assert!(resting(&data, DAY + start).is_empty() || start == 4);
        }
        assert_eq!(plain(&data, 3 * DAY), Look::default());
        assert_eq!(resting(&data, 3 * DAY), BTreeSet::from([folder.clone()]));
        assert_eq!(plain(&data, 9 * DAY).hindered.len(), 1);
        assert_eq!(plain(&data, 10 * DAY), Look::default());
        assert_eq!(status(&folder), "Recording");
        std::fs::remove_dir(&in_the_way).expect("away");
        assert_eq!(plain(&data, 17 * DAY).finished, [folder]);
    }

    /// One that nobody wrote down, of an older keeper, is counted from the walk that found
    /// it; one that is on the list is counted once at each start.
    #[test]
    fn a_session_the_walk_could_not_finish_is_written_down() {
        let place = tempfile::tempdir().expect("a place");
        let (data, folder) = (place.path().join("data"), place.path().join("one"));
        std::fs::create_dir_all(&data).expect("data");
        session(&data, &folder, "0");
        forget(&data, "0");
        for _ in 0..2 {
            let id = write_down(&data, &folder, Some(DAY));
            assert_eq!(id.as_deref(), Some("0"));
        }
        assert_eq!(entries(&data)[0].1.tries, 1);
        // One that only waits is no try.
        forget(&data, "0");
        write_down(&data, &folder, None);
        assert_eq!(entries(&data)[0].1.tries, 0);
        // And an id that is a path writes nothing anywhere.
        let mut manifest = SessionManifest::load(&folder).expect("a manifest");
        manifest.meta.as_mut().expect("meta").session_id = Some("../../one".to_owned());
        manifest.write().expect("written");
        assert_eq!(write_down(&data, &folder, None), None);
        assert_eq!(listed(&data), ["0"]);
    }

    /// keeper was killed, and the program that records for it still closes its files: the
    /// session is left as it is until that ends, and is finished whole then.
    #[cfg(unix)]
    #[test]
    fn a_session_is_left_to_a_recorder_that_outlives_keeper() {
        use std::io::Write as _;
        use std::process::{Command, Stdio};
        let place = tempfile::tempdir().expect("a place");
        let (data, folder) = (place.path().join("data"), place.path().join("one"));
        std::fs::create_dir_all(&data).expect("data");
        session(&data, &folder, "0");
        // A whole Ogg segment but for its last byte, which the recorder still has.
        let page = |granule: i64, body: u8| {
            let mut page = b"OggS\0\0".to_vec();
            page.extend_from_slice(&granule.to_le_bytes());
            page.extend_from_slice(&[0; 12]);
            page.extend_from_slice(&[1, body]);
            page.resize(page.len() + usize::from(body), b'x');
            page
        };
        let sound = [page(0, 19), page(0, 60), page(24_000, 200)].concat();
        let partial = folder.join("audio-0001.ogg.partial");
        std::fs::write(&partial, &sound[..sound.len() - 1]).expect("a partial");

        let lock = lock_session(&data, "0").expect("free");
        let spawn = || {
            Command::new("sh")
                .args(["-c", "exec 9>>\"$1\"; read line; printf x >&9", "sh"])
                .arg(&partial)
                .stdin(Stdio::piped())
                .spawn()
        };
        let mut recorder = lock.hand_over(spawn).expect("handed over").expect("begun");
        // keeper dies.
        drop(lock);
        let before = std::fs::read(folder.join("manifest.json")).expect("a manifest");
        let while_it_lives = plain(&data, DAY);
        assert!(while_it_lives.waits && while_it_lives.finished.is_empty());
        assert_eq!(
            std::fs::read(&partial).expect("there").len(),
            sound.len() - 1
        );
        let after = std::fs::read(folder.join("manifest.json")).expect("a manifest");
        assert_eq!(before, after);

        let mut word = recorder.stdin.take().expect("its input");
        word.write_all(b"\n").expect("told");
        recorder.wait().expect("ended");
        assert_eq!(plain(&data, DAY).finished, std::slice::from_ref(&folder));
        assert_eq!(
            std::fs::read(folder.join("audio-0001.ogg")).expect("whole"),
            sound
        );
        assert_eq!(plain(&data, DAY), Look::default(), "once");
        assert_eq!(listed(&data), Vec::<String>::new());
        assert!(!locks(&data).of("0").expect("a name").exists());
    }
}
