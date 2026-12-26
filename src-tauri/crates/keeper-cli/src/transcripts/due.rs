//! What has no transcript yet, told from a drive's rows and its jobs alone.

use std::collections::{HashMap, HashSet};

use keeper_files_api::recording::{DOCUMENT, MANIFEST, TRANSCRIPT_JSON, TRANSCRIPT_MD};
use keeper_notes::transcription::is_media_file;

/// What a single media file's transcript adds to its name.
const OF_A_FILE: [&str; 2] = [".transcript.json", ".transcript.md"];
/// A recording whose files changed so lately may still be written, or still be on
/// its way: its later parts have no row yet, and nothing here says so.
const SETTLED_MS: i64 = 10 * 60 * 1_000;
/// keeper's own films of the person: their sound is the screen file's.
const CAMERA: &str = "camera";

/// A row of the drive, dead ones too: one whose transcript somebody deleted is
/// not transcribed again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub id: String,
    pub parent: String,
    pub name: String,
    pub dir: bool,
    pub live: bool,
    pub mtime_ms: i64,
    pub content: String,
    pub size: u64,
}

/// What is looked for, beside where.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Look {
    /// The least a recording another program made must hold, in bytes of sound: its
    /// row says no length. keeper's own sessions are heard however short.
    pub least: u64,
    /// Also what had a transcript that somebody deleted.
    pub again: bool,
}

/// One thing to hear: a recording's folder, or a media file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Due {
    /// The entry the job names.
    pub entry: String,
    /// The folder the transcript goes into.
    pub folder: String,
    /// What has to be here to hear it.
    pub files: Vec<Part>,
    /// Whether `entry` is a recording's folder.
    pub recording: bool,
    /// Whether another program made it, a pendant for one.
    outside: bool,
    /// What it is called in the drive.
    pub name: String,
    /// `yyyymmddhhmm`, from the name where it begins with a time.
    when: String,
}

/// A file a recording is heard from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Part {
    pub entry: String,
    pub name: String,
    /// The content it had when it was found due.
    pub content: String,
}

impl Part {
    fn of(row: &Row) -> Self {
        Self {
            entry: row.id.clone(),
            name: row.name.clone(),
            content: row.content.clone(),
        }
    }
}

/// `yyyymmddhhmm` of `name` where it begins with a day, of `mtime_ms` else.
fn when(name: &str, mtime_ms: i64) -> String {
    let digits: String = name
        .chars()
        .take(17)
        .filter(char::is_ascii_digit)
        .take(12)
        .collect();
    if digits.len() >= 8 && (digits.starts_with("19") || digits.starts_with("20")) {
        return format!("{digits:0<12}");
    }
    let (year, month, day, hour, minute, ..) = keeper_paths::civil_from_unix_ms(mtime_ms);
    format!("{year:04}{month:02}{day:02}{hour:02}{minute:02}")
}

/// Everything below `roots` without a transcript: the first root's before the
/// next one's; of one root keeper's own sessions before what another program made,
/// and of each the newest first.
pub(super) fn due(rows: &[Row], roots: &[String], now_ms: i64, look: Look) -> Vec<Due> {
    let settled = |row: &&&Row| (now_ms - row.mtime_ms).abs() >= SETTLED_MS;
    let mut inside: HashMap<&str, Vec<&Row>> = HashMap::new();
    for row in rows.iter().filter(|row| row.id != row.parent) {
        inside.entry(row.parent.as_str()).or_default().push(row);
    }
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for root in roots {
        let begin = found.len();
        let mut open = vec![root.as_str()];
        while let Some(folder) = open.pop() {
            // A root may lie below another one, and a broken tree may close on itself.
            if !seen.insert(folder) {
                continue;
            }
            let members = inside.get(folder).map_or(&[][..], Vec::as_slice);
            let live = || members.iter().filter(|row| row.live);
            let named = |name: &str| {
                members
                    .iter()
                    .any(|row| !row.dir && row.name == name && (row.live || !look.again))
            };
            let document =
                live().find(|row| !row.dir && (row.name == MANIFEST || row.name == DOCUMENT));
            if let Some(document) = document {
                let sound: Vec<&&Row> = live()
                    .filter(|row| {
                        !row.dir && is_media_file(&row.name) && !row.name.starts_with(CAMERA)
                    })
                    .collect();
                let told = named(TRANSCRIPT_JSON) || named(TRANSCRIPT_MD);
                let whole = settled(&document) && sound.iter().all(settled);
                let outside = document.name == DOCUMENT;
                let held: u64 = sound.iter().map(|row| row.size).sum();
                let enough = !outside || held >= look.least;
                if !told && whole && enough && !sound.is_empty() {
                    let own = rows.iter().find(|row| row.id == folder);
                    let name = own.map_or("", |row| row.name.as_str());
                    found.push(Due {
                        entry: folder.to_owned(),
                        folder: folder.to_owned(),
                        files: std::iter::once(&document)
                            .chain(&sound)
                            .map(|row| Part::of(row))
                            .collect(),
                        recording: true,
                        outside,
                        name: name.to_owned(),
                        when: when(name, document.mtime_ms),
                    });
                }
                // Nothing in a recording is a recording of its own.
                continue;
            }
            for row in live() {
                if row.dir {
                    if !row.name.starts_with('.') {
                        open.push(&row.id);
                    }
                } else if is_media_file(&row.name)
                    && settled(&row)
                    && !OF_A_FILE
                        .iter()
                        .any(|end| named(&format!("{}{end}", row.name)))
                {
                    found.push(Due {
                        entry: row.id.clone(),
                        folder: folder.to_owned(),
                        files: vec![Part::of(row)],
                        recording: false,
                        outside: false,
                        name: row.name.clone(),
                        when: when(&row.name, row.mtime_ms),
                    });
                }
            }
        }
        found[begin..].sort_by(|a, b| {
            (a.outside.cmp(&b.outside))
                .then_with(|| b.when.cmp(&a.when))
                .then_with(|| a.entry.cmp(&b.entry))
        });
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 2_000_000_000_000;

    fn row(id: &str, parent: &str, name: &str) -> Row {
        Row {
            id: id.to_owned(),
            parent: parent.to_owned(),
            name: name.to_owned(),
            dir: !name.contains('.') || name.starts_with("20"),
            live: true,
            mtime_ms: 0,
            content: String::new(),
            size: 10,
        }
    }

    /// The root is its own parent, as the server keeps it.
    fn drive() -> Vec<Row> {
        vec![
            row("root", "root", "main"),
            row("rec", "root", "recordings"),
            row("old", "rec", "2031-02-03 1015 pendant"),
            row("old-doc", "old", "recording.json"),
            row("old-mp3", "old", "audio.mp3"),
            row("new", "rec", "2031-04-05 06.07 call"),
            row("new-doc", "new", "manifest.json"),
            row("new-screen", "new", "screen-0000.mov"),
            row("new-camera", "new", "camera-0000.mov"),
            row("films", "root", "films"),
            row("film", "films", "party.mp4"),
            row("song", "films", "note.md"),
        ]
    }

    fn roots(names: &[&str]) -> Vec<String> {
        names.iter().map(|n| (*n).to_owned()).collect()
    }

    fn entries(rows: &[Row], of: &[&str]) -> Vec<String> {
        due(rows, &roots(of), NOW, Look::default())
            .into_iter()
            .map(|d| d.entry)
            .collect()
    }

    #[test]
    fn the_first_folder_comes_first_and_in_it_the_newest() {
        assert_eq!(entries(&drive(), &["rec", "films"]), ["new", "old", "film"]);
        assert_eq!(entries(&drive(), &["films", "rec"]), ["film", "new", "old"]);
    }

    #[test]
    fn keepers_own_sessions_come_first_and_a_short_one_of_another_program_not_at_all() {
        let mut rows = drive();
        rows.push(row("late", "rec", "2031-09-09 0900 pendant"));
        rows.push(row("late-doc", "late", "recording.json"));
        rows.push(row("late-mp3", "late", "audio.mp3"));
        assert_eq!(entries(&rows, &["rec"]), ["new", "late", "old"]);
        rows.last_mut().expect("row").size = 500;
        let look = Look {
            least: 400,
            again: false,
        };
        let found = due(&rows, &roots(&["rec", "films"]), NOW, look);
        let found: Vec<&str> = found.iter().map(|d| d.entry.as_str()).collect();
        assert_eq!(found, ["new", "late", "film"]);
    }

    #[test]
    fn one_whose_transcript_was_deleted_is_due_when_it_is_asked_for_again() {
        let mut rows = drive();
        rows.push(row("t1", "new", "transcript.json"));
        rows.push(Row {
            live: false,
            ..row("t2", "old", "transcript.json")
        });
        let look = Look {
            least: 0,
            again: true,
        };
        let found = due(&rows, &roots(&["rec"]), NOW, look);
        assert_eq!(found.len(), 1, "one that stands is never heard over");
        assert_eq!(found[0].entry, "old");
    }

    #[test]
    fn a_whole_drive_as_root_ends_although_it_is_its_own_parent_and_names_nothing_twice() {
        assert_eq!(entries(&drive(), &["root", "rec"]).len(), 3);
    }

    #[test]
    fn a_recording_needs_its_document_and_its_sound_and_not_the_camera() {
        let found = due(&drive(), &roots(&["rec"]), NOW, Look::default());
        let names: Vec<&str> = found[0]
            .files
            .iter()
            .map(|part| part.name.as_str())
            .collect();
        assert_eq!(names, ["manifest.json", "screen-0000.mov"]);
        assert!(found[0].recording);
    }

    #[test]
    fn what_has_a_transcript_or_had_one_is_left_alone() {
        let mut rows = drive();
        rows.push(row("t1", "new", "transcript.json"));
        rows.push(Row {
            live: false,
            ..row("t2", "old", "transcript.json")
        });
        rows.push(row("t3", "films", "party.mp4.transcript.json"));
        assert!(entries(&rows, &["rec", "films"]).is_empty());
    }

    #[test]
    fn what_is_gone_hidden_or_still_without_sound_is_not_due() {
        let mut rows = drive();
        rows.retain(|r| r.id != "old-mp3" && r.id != "new-screen");
        rows.push(row("half", "rec", ".half-1"));
        rows.last_mut().expect("row").dir = true;
        rows.push(row("half-doc", "half", "recording.json"));
        rows.push(row("half-mp3", "half", "audio.mp3"));
        rows.push(Row {
            live: false,
            ..row("gone", "films", "gone.mp4")
        });
        assert_eq!(entries(&rows, &["rec", "films"]), ["film"]);
    }

    #[test]
    fn a_text_without_its_other_half_is_a_transcript_too() {
        let mut rows = drive();
        rows.push(row("t1", "new", "transcript.md"));
        rows.push(row("t2", "films", "party.mp4.transcript.md"));
        assert_eq!(entries(&rows, &["rec", "films"]), ["old"]);
    }

    #[test]
    fn what_changed_a_moment_ago_waits_until_it_is_still() {
        let mut rows = drive();
        for id in ["new-screen", "film"] {
            let fresh = rows.iter_mut().find(|r| r.id == id).expect("row");
            fresh.mtime_ms = NOW - 60_000;
        }
        assert_eq!(entries(&rows, &["rec", "films"]), ["old"]);
        assert_eq!(
            due(
                &rows,
                &roots(&["rec", "films"]),
                NOW + SETTLED_MS,
                Look::default()
            )
            .len(),
            3
        );
    }
}
