//! What another program recorded is transcribed by itself (D-73).
//!
//! A recording from elsewhere (D-66) comes into a drive whether anybody is at a
//! computer or not. One Mac transcribes it, the one that says so for the drive
//! ([`named`]); which are due is [`due`]'s answer, and when it may start is
//! [`Moment::free`]'s. The shell only asks the drive, fetches and starts the job.
//!
//! What was tried and what was written is this Mac's own [`Ledger`], kept across a
//! restart. It also says what may be removed again: a source may take its recording
//! back, and what keeper wrote beside it would stay behind ([`only_ours`]).
//!
//! keeper's own recordings are none of this: they have no `recording.json`.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use keeper_files::recordings::{Arrival, Holding};
use serde::{Deserialize, Serialize};

pub use keeper_settings::transcriber::{named, Word};

/// How long ago a recording may have been heard to be transcribed by itself. An
/// archive that is brought in whole is not worked through unasked.
pub const LAST_MS: i64 = 30 * 24 * 60 * 60 * 1000;

/// After so many failures it waits for a person.
pub const TRIES: u32 = 2;

/// Why a try counts as a failure when keeper was gone before its end.
const STOPPED: &str = "keeper stopped before the transcript was done.";

/// One drive, as it was read for this.
#[derive(Debug, Clone, Copy)]
pub struct DriveArrivals<'a> {
    /// The id keeper keys the drive by.
    pub drive: &'a str,
    /// What each of the person's devices said of it.
    pub words: &'a [Word],
    pub arrivals: &'a [Arrival],
}

/// What comes next for a recording that is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// Its audio is on the server.
    Fetch,
    Transcribe,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Due<'a> {
    pub drive: &'a str,
    pub recording: &'a Arrival,
    pub step: Step,
}

/// What `this_device` has to transcribe: in each drive it is the one device named for,
/// every recording of the last [`LAST_MS`] without a transcript that did not fail
/// [`TRIES`] times. One that failed comes after those that did not, and of those the
/// newest is first. What this Mac transcribed once is not due again: whoever deleted
/// that transcript did not want it.
///
/// A recording whose clock ran ahead is not older than that, so it is due too.
pub fn due<'a>(
    drives: &[DriveArrivals<'a>],
    ledger: &Ledger,
    this_device: &str,
    now_ms: i64,
) -> Vec<Due<'a>> {
    let mut due: Vec<Due<'a>> = drives
        .iter()
        .filter(|of| named(of.words) == Some(this_device))
        .flat_map(|of| of.arrivals.iter().map(|recording| (of.drive, recording)))
        .filter(|(drive, recording)| {
            !recording.transcribed
                && !ledger.wrote.contains_key(&key(drive, &recording.id))
                && now_ms.saturating_sub(recording.recorded_ms) <= LAST_MS
                && ledger.failed(drive, recording) < TRIES
        })
        .map(|(drive, recording)| Due {
            drive,
            recording,
            step: if recording.here {
                Step::Transcribe
            } else {
                Step::Fetch
            },
        })
        .collect();
    due.sort_by_key(|one| {
        (
            ledger.failed(one.drive, one.recording),
            Reverse(one.recording.recorded_ms),
            one.recording.folder.as_str(),
        )
    });
    due
}

/// What this Mac is doing now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    /// Something is being recorded.
    pub recording: bool,
    /// Something is being transcribed, or waits to be.
    pub transcribing: bool,
    /// It runs on mains power; `None` where that cannot be told.
    pub on_mains: Option<bool>,
}

impl Moment {
    /// Whether a recording may be taken now: one at a time, while nothing is being
    /// recorded, and on mains power, which has to be known.
    pub fn free(&self) -> bool {
        !self.recording && !self.transcribing && self.on_mains == Some(true)
    }
}

/// What `pmset -g batt` says of the power this Mac runs on. A Mac without a battery
/// says the same of its mains.
pub fn on_mains(said: &str) -> Option<bool> {
    let (_, source) = said.split_once("Now drawing from '")?;
    let (source, _) = source.split_once('\'')?;
    Some(source == "AC Power")
}

/// How a try ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ended {
    Done,
    /// With the sentence a person reads.
    Failed(String),
    /// It gave way, to a recording or to a person: it is due as before.
    GaveWay,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Tried {
    revision: u32,
    recorded_ms: i64,
    failed: u32,
    why: String,
    /// It was begun and has not ended.
    running: bool,
}

/// What this Mac wrote beside one recording from elsewhere.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wrote {
    pub drive: String,
    /// The recording's identity.
    pub id: String,
    /// Its folder, drive-relative.
    pub folder: String,
    /// Each file's name, and `sha256:<hex>` of what was written into it.
    pub files: BTreeMap<String, String>,
}

/// What this Mac tried and what it wrote, by drive and recording. It is this Mac's
/// alone: a transcript, wherever it came from, says of itself that there is one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ledger {
    tried: BTreeMap<String, Tried>,
    wrote: BTreeMap<String, Wrote>,
}

/// Neither a drive's id nor a recording's holds a `/`.
fn key(drive: &str, id: &str) -> String {
    format!("{drive}/{id}")
}

impl Ledger {
    /// The ledger as an earlier keeper left it. A try that was running then did not
    /// end, and counts as failed: what makes keeper itself stop must not be begun
    /// again at every start.
    ///
    /// # Errors
    ///
    /// Any JSON error of a text that is no ledger.
    pub fn read(text: &str) -> Result<Self, serde_json::Error> {
        let mut ledger: Self = serde_json::from_str(text)?;
        for tried in ledger.tried.values_mut().filter(|tried| tried.running) {
            tried.running = false;
            tried.failed += 1;
            STOPPED.clone_into(&mut tried.why);
        }
        Ok(ledger)
    }

    /// # Errors
    ///
    /// Any JSON error of writing it.
    pub fn text(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string_pretty(self)
    }

    /// How often `recording` failed. A new revision is another audio, so it begins
    /// anew.
    fn failed(&self, drive: &str, recording: &Arrival) -> u32 {
        self.tried
            .get(&key(drive, &recording.id))
            .filter(|tried| tried.revision == recording.revision)
            .map_or(0, |tried| tried.failed)
    }

    /// A try of `recording` begins. What nobody will ask for any more is forgotten.
    pub fn begin(&mut self, drive: &str, recording: &Arrival, now_ms: i64) {
        self.tried
            .retain(|_, tried| now_ms.saturating_sub(tried.recorded_ms) <= LAST_MS);
        let failed = self.failed(drive, recording);
        let tried = self.tried.entry(key(drive, &recording.id)).or_default();
        tried.revision = recording.revision;
        tried.recorded_ms = recording.recorded_ms;
        tried.failed = failed;
        tried.running = true;
    }

    /// The try of the recording `id` that began ended so.
    pub fn end(&mut self, drive: &str, id: &str, ended: Ended) {
        let key = key(drive, id);
        match ended {
            Ended::Done => drop(self.tried.remove(&key)),
            Ended::Failed(why) => {
                if let Some(tried) = self.tried.get_mut(&key) {
                    tried.running = false;
                    tried.failed += 1;
                    tried.why = why;
                }
            }
            Ended::GaveWay => {
                if let Some(tried) = self.tried.get_mut(&key) {
                    tried.running = false;
                }
            }
        }
    }

    /// Why the recording `id` of `drive` waits for a person, where it does.
    pub fn waits(&self, drive: &str, id: &str, revision: u32) -> Option<&str> {
        self.tried
            .get(&key(drive, id))
            .filter(|tried| tried.revision == revision && tried.failed >= TRIES)
            .map(|tried| tried.why.as_str())
    }

    /// keeper wrote these files beside a recording, in place of what it wrote before.
    pub fn wrote(&mut self, wrote: Wrote) {
        self.wrote.insert(key(&wrote.drive, &wrote.id), wrote);
    }

    /// All that was written and is not known to be gone.
    pub fn written(&self) -> impl Iterator<Item = &Wrote> {
        self.wrote.values()
    }

    /// Its recording stands in another folder now: the folder's name is a label.
    pub fn moved(&mut self, drive: &str, id: &str, folder: &str) {
        if let Some(wrote) = self.wrote.get_mut(&key(drive, id)) {
            folder.clone_into(&mut wrote.folder);
        }
    }

    /// Nothing of it is left.
    pub fn forget(&mut self, drive: &str, id: &str) {
        self.wrote.remove(&key(drive, id));
    }
}

/// Whether all a folder holds is keeper's own text as keeper wrote it: `files` by
/// name, each with the very bytes. The recording's document, its audio, a note
/// somebody put there or one word a person corrected, and it is not. The Finder's
/// own file says nothing about that.
pub fn only_ours(files: &BTreeMap<String, String>, holds: &[Holding]) -> bool {
    holds
        .iter()
        .filter(|one| one.name != ".DS_Store")
        .all(|one| one.content.is_some() && files.get(&one.name) == one.content.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;
    const NOW: i64 = 1_800_000_000_000;

    fn heard(name: &str, days_ago: i64) -> Arrival {
        Arrival {
            folder: format!("media/recordings/2026/{name}"),
            id: format!("outside.omi.{name}"),
            revision: 1,
            recorded_ms: NOW - days_ago * DAY,
            here: true,
            transcribed: false,
        }
    }

    fn word(device: &str, transcribes: bool, at_ms: i64) -> Word {
        Word {
            device: device.to_owned(),
            transcribes,
            at_ms,
        }
    }

    fn names<'a>(due: &[Due<'a>]) -> Vec<(&'a str, Step)> {
        let name = |one: &Due<'a>| one.recording.id.trim_start_matches("outside.omi.");
        due.iter().map(|one| (name(one), one.step)).collect()
    }

    /// E13-REQ-04, row by row.
    #[test]
    fn a_new_recording_without_a_transcript_is_due() {
        let arrivals = [
            heard("new", 0),
            Arrival {
                transcribed: true,
                ..heard("transcribed", 1)
            },
            heard("old", 40),
            Arrival {
                here: false,
                ..heard("on-the-server", 2)
            },
            heard("a-month-old", 30),
            // Its clock ran ahead.
            heard("tomorrow", -1),
        ];
        let words = [word("desk", true, 1)];
        let drives = [DriveArrivals {
            drive: "files-a",
            words: &words,
            arrivals: &arrivals,
        }];
        assert_eq!(
            names(&due(&drives, &Ledger::default(), "desk", NOW)),
            [
                ("tomorrow", Step::Transcribe),
                ("new", Step::Transcribe),
                ("on-the-server", Step::Fetch),
                ("a-month-old", Step::Transcribe),
            ]
        );
    }

    /// E13-REQ-04: the same drive on two Macs, and one of them takes it.
    #[test]
    fn one_of_two_macs_takes_it() {
        let arrivals = [heard("new", 0)];
        let takes = |words: &[Word]| {
            ["desk", "lap"]
                .into_iter()
                .filter(|device| {
                    let drives = [DriveArrivals {
                        drive: "files-a",
                        words,
                        arrivals: &arrivals,
                    }];
                    !due(&drives, &Ledger::default(), device, NOW).is_empty()
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(takes(&[]), Vec::<&str>::new(), "off until somebody says so");
        assert_eq!(takes(&[word("desk", true, 1)]), ["desk"]);
        let both = [word("desk", true, 1), word("lap", true, 2)];
        assert_eq!(takes(&both), ["lap"]);
        assert_eq!(takes(&[both[1].clone(), both[0].clone()]), ["lap"]);
        // Said in one moment, apart from each other.
        assert_eq!(
            takes(&[word("desk", true, 1), word("lap", true, 1)]).len(),
            1
        );
        assert_eq!(
            takes(&[word("desk", true, 1), word("lap", false, 2)]),
            Vec::<&str>::new()
        );
    }

    /// INV-1: what one drive is named for says nothing of another.
    #[test]
    fn a_drive_nobody_is_named_for_is_left_alone() {
        let (named, not) = ([heard("here", 0)], [heard("there", 0)]);
        let words = [word("desk", true, 1)];
        let drives = [
            DriveArrivals {
                drive: "files-a",
                words: &words,
                arrivals: &named,
            },
            DriveArrivals {
                drive: "files-b",
                words: &[],
                arrivals: &not,
            },
        ];
        let due = due(&drives, &Ledger::default(), "desk", NOW);
        assert_eq!(names(&due), [("here", Step::Transcribe)]);
        assert_eq!(due[0].drive, "files-a");
    }

    #[test]
    fn it_waits_for_a_free_moment_on_mains_power() {
        let free = Moment {
            recording: false,
            transcribing: false,
            on_mains: Some(true),
        };
        assert!(free.free());
        for not in [
            Moment {
                recording: true,
                ..free
            },
            Moment {
                transcribing: true,
                ..free
            },
            Moment {
                on_mains: Some(false),
                ..free
            },
            Moment {
                on_mains: None,
                ..free
            },
        ] {
            assert!(!not.free(), "{not:?}");
        }
        let battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t83%;";
        assert_eq!(on_mains(battery), Some(false));
        assert_eq!(
            on_mains("Now drawing from 'AC Power'\n -InternalBattery-0\t100%; charged;"),
            Some(true)
        );
        assert_eq!(on_mains("Now drawing from 'UPS Power'\n"), Some(false));
        assert_eq!(on_mains("pmset: no such thing"), None);
    }

    /// A Mac that runs the queue as the shell does: it takes what is due, writes down
    /// that it began, transcribes, and writes down how that ended.
    struct Mac {
        ledger: Ledger,
        words: Vec<Word>,
        arrivals: Vec<Arrival>,
        heard: Vec<String>,
    }

    impl Mac {
        fn new(arrivals: Vec<Arrival>) -> Self {
            Self {
                ledger: Ledger::default(),
                words: vec![word("desk", true, 1)],
                arrivals,
                heard: Vec::new(),
            }
        }

        /// One round; whether something was due.
        fn round(&mut self, engine: impl Fn(&str) -> Ended) -> bool {
            let drives = [DriveArrivals {
                drive: "files-a",
                words: &self.words,
                arrivals: &self.arrivals,
            }];
            let Some(recording) = due(&drives, &self.ledger, "desk", NOW)
                .first()
                .map(|one| one.recording.clone())
            else {
                return false;
            };
            self.ledger.begin("files-a", &recording, NOW);
            self.heard.push(recording.folder.clone());
            let ended = engine(&recording.id);
            if ended == Ended::Done {
                for one in &mut self.arrivals {
                    one.transcribed |= one.id == recording.id;
                }
            }
            self.ledger.end("files-a", &recording.id, ended);
            true
        }

        fn restart(&mut self) {
            let text = self.ledger.text().expect("text");
            self.ledger = Ledger::read(&text).expect("a ledger");
        }
    }

    /// The story's *Verify*: once, and not again after a restart.
    #[test]
    fn a_new_recording_is_taken_once_and_not_again_after_a_restart() {
        let mut mac = Mac::new(vec![heard("new", 0)]);
        assert!(mac.round(|_| Ended::Done));
        assert!(!mac.round(|_| Ended::Done));
        mac.restart();
        assert!(!mac.round(|_| Ended::Done));
        assert_eq!(mac.heard.len(), 1);
    }

    /// A person deleted it: it is not written again, and one its source took back and
    /// brought again is a new one.
    #[test]
    fn a_transcript_somebody_deleted_is_not_written_again() {
        let mut mac = Mac::new(vec![heard("new", 0)]);
        mac.ledger.wrote(Wrote {
            drive: "files-a".to_owned(),
            id: "outside.omi.new".to_owned(),
            folder: "media/recordings/2026/new".to_owned(),
            files: BTreeMap::new(),
        });
        mac.restart();
        assert!(!mac.round(|_| Ended::Done));
        mac.ledger.forget("files-a", "outside.omi.new");
        assert!(mac.round(|_| Ended::Done));
    }

    /// Two failures and it waits, over a restart too; what came later is not kept
    /// waiting by it, and a corrected recording is tried anew.
    #[test]
    fn after_two_failures_it_waits_for_a_person() {
        let broken = |id: &str| match id {
            "outside.omi.broken" => Ended::Failed("audio.mp3 could not be decoded.".to_owned()),
            _ => Ended::Done,
        };
        let mut mac = Mac::new(vec![heard("broken", 0), heard("other", 3)]);
        assert!(mac.round(broken));
        assert_eq!(mac.ledger.waits("files-a", "outside.omi.broken", 1), None);
        mac.restart();
        assert!(mac.round(broken));
        assert_eq!(mac.heard[1], "media/recordings/2026/other");
        assert!(mac.round(broken));
        assert!(!mac.round(broken), "it waits");
        mac.restart();
        assert!(!mac.round(broken));
        assert_eq!(
            mac.ledger.waits("files-a", "outside.omi.broken", 1),
            Some("audio.mp3 could not be decoded.")
        );
        assert_eq!(mac.ledger.waits("files-a", "outside.omi.other", 1), None);
        assert_eq!(mac.ledger.waits("files-b", "outside.omi.broken", 1), None);

        mac.arrivals[0].revision = 2;
        assert_eq!(mac.ledger.waits("files-a", "outside.omi.broken", 2), None);
        assert!(mac.round(|_| Ended::Done));
        assert_eq!(mac.heard.len(), 4);
    }

    /// Giving way is no failure, and keeper going down in the middle is one: a file
    /// that takes keeper with it is not begun a third time.
    #[test]
    fn a_try_that_gave_way_does_not_count_and_one_keeper_did_not_outlive_does() {
        let mut mac = Mac::new(vec![heard("new", 0)]);
        for _ in 0..5 {
            assert!(mac.round(|_| Ended::GaveWay));
        }
        for _ in 0..TRIES {
            let recording = mac.arrivals[0].clone();
            mac.ledger.begin("files-a", &recording, NOW);
            mac.restart();
        }
        assert!(!mac.round(|_| Ended::Done));
        assert_eq!(
            mac.ledger.waits("files-a", "outside.omi.new", 1),
            Some(STOPPED)
        );
        // A month later nobody asks for it, and nothing is kept of it.
        mac.ledger
            .begin("files-a", &heard("later", -31), NOW + 31 * DAY);
        assert_eq!(mac.ledger.waits("files-a", "outside.omi.new", 1), None);
    }

    fn holds(files: &[(&str, Option<&str>)]) -> Vec<Holding> {
        files
            .iter()
            .map(|(name, content)| Holding {
                name: (*name).to_owned(),
                content: content.map(str::to_owned),
            })
            .collect()
    }

    /// What the source left behind goes only when all of it is what keeper wrote.
    #[test]
    fn nothing_but_keepers_own_text_is_ever_what_is_left() {
        let files: BTreeMap<String, String> = [
            ("transcript.json", "sha256:aa"),
            ("transcript.md", "sha256:bb"),
        ]
        .map(|(name, content)| (name.to_owned(), content.to_owned()))
        .into();
        let ours = ("transcript.json", Some("sha256:aa"));
        for left in [
            vec![],
            vec![ours],
            vec![ours, ("transcript.md", Some("sha256:bb"))],
            vec![ours, (".DS_Store", Some("sha256:ff"))],
        ] {
            assert!(only_ours(&files, &holds(&left)), "{left:?}");
        }
        for stays in [
            // The recording is still there, or a part of it.
            vec![ours, ("recording.json", Some("sha256:cc"))],
            vec![ours, ("audio.mp3", Some("sha256:cc"))],
            // A person's: a corrected line, a note, a folder.
            vec![("transcript.json", Some("sha256:a2")), ours],
            vec![ours, ("transcript.md", Some("sha256:b2"))],
            vec![ours, ("notes.md", Some("sha256:aa"))],
            vec![ours, ("more", None)],
            // Which bytes they are is not known.
            vec![("transcript.json", None)],
        ] {
            assert!(!only_ours(&files, &holds(&stays)), "{stays:?}");
        }
    }

    #[test]
    fn what_was_written_is_kept_over_a_restart_and_follows_its_folder() {
        let mut ledger = Ledger::default();
        let wrote = Wrote {
            drive: "files-a".to_owned(),
            id: "outside.omi.one".to_owned(),
            folder: "media/recordings/2026/a".to_owned(),
            files: BTreeMap::from([("transcript.json".to_owned(), "sha256:aa".to_owned())]),
        };
        ledger.wrote(wrote.clone());
        ledger.moved("files-a", "outside.omi.one", "media/recordings/2026/b");
        ledger.moved("files-b", "outside.omi.one", "elsewhere");
        let mut ledger = Ledger::read(&ledger.text().expect("text")).expect("a ledger");
        assert_eq!(
            ledger.written().collect::<Vec<_>>(),
            [&Wrote {
                folder: "media/recordings/2026/b".to_owned(),
                ..wrote
            }]
        );
        ledger.forget("files-a", "outside.omi.one");
        assert_eq!(ledger, Ledger::default());
    }
}
