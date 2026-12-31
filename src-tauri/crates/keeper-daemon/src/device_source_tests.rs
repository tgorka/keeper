//! A device served by a small shell script: what a run leaves in the drive, what
//! the person is told, and when it goes by itself.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::os::unix::fs::PermissionsExt as _;

use super::*;

const HOUR: i64 = 3_600_000;

struct Rig {
    dir: tempfile::TempDir,
    source: Arc<DeviceSource>,
    quit: watch::Sender<bool>,
}

/// A line that hands a recording over: its folder and document, then the event.
fn recording(id: &str, minute: &str) -> String {
    format!(
        r#"d="$into/2026/2026-12-25 {minute} omi"; mkdir -p "$d"; echo sound > "$d/audio.mp3"
printf '%s' '{{"schema":"keeper.recording.v1","source":"omi","source_id":"{id}","revision":1,"audio":"audio.mp3","recorded_at":"2026-12-25T{h}:{m}:07.480-08:00","ended_at":"2026-12-25T{h}:{e:02}:55.120-08:00","duration_ms":167640,"time_quality":"good","device":{{"name":"Omi","model":"M"}},"overlaps":[]}}' > "$d/recording.json"
echo '{{"event":"recording","source_id":"{id}","folder":"x"}}'
"#,
        h = &minute[..2],
        m = &minute[2..],
        e = minute[2..].parse::<u32>().unwrap() + 2,
    )
}

const DONE: &str =
    r#"echo '{"event":"done","outcome":"complete","recordings":1,"battery_pct":81}'"#;
const NOTHING: &str =
    r#"echo '{"event":"done","outcome":"nothing_new","recordings":0,"battery_pct":80}'"#;
const AWAY: &str = r#"echo '{"event":"failed","code":"not_reachable","detail":"x"}'; exit 1"#;

impl Rig {
    fn new(script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("drive/media/recordings")).unwrap();
        let (quit, watching) = watch::channel(false);
        let rig = Self {
            source: DeviceSource::new(dir.path().join("data"), watching),
            dir,
            quit,
        };
        std::fs::create_dir_all(rig.dir.path().join("data")).unwrap();
        rig.script(script);
        rig.define(&serde_json::json!({}));
        rig
    }

    fn path(&self, below: &str) -> PathBuf {
        self.dir.path().join(below)
    }

    /// The program: it notes its arguments, then does `body` with `$into` set.
    fn script(&self, body: &str) {
        let text = format!(
            "#!/bin/sh\necho \"$@\" >> \"{}\"\ninto=\"{}\"\n{body}\n",
            self.path("asked").display(),
            self.path("drive/media/recordings").display()
        );
        // Another file each time: one that was run a moment ago may not be written.
        let new = self.path("program.new");
        std::fs::write(&new, text).unwrap();
        std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(new, self.path("program")).unwrap();
    }

    fn define(&self, over: &serde_json::Value) {
        let mut text = serde_json::json!({
            "version": 1, "name": "Omi", "source": "omi", "every_minutes": 120, "take": true,
            "program": self.path("program"), "device": self.path("which"),
            "drive": self.path("drive"), "recordings": "media/recordings",
            "page": "activity/devices/omi.md",
        });
        for (key, value) in over.as_object().unwrap() {
            text[key] = value.clone();
        }
        std::fs::write(self.path("data").join(FILE), text.to_string()).unwrap();
    }

    async fn sync(&self) -> DeviceRunVm {
        self.source.start(false).await.unwrap().await.unwrap();
        self.device().last.unwrap()
    }

    fn device(&self) -> DeviceSourceVm {
        self.source.read().device.unwrap()
    }

    fn asked(&self) -> Vec<String> {
        let text = std::fs::read_to_string(self.path("asked")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    fn pages(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.path("drive/media/recordings"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name != "2026")
            .collect();
        names.sort();
        names
    }
}

#[tokio::test]
async fn a_press_files_a_recording_with_its_page_and_the_next_brings_nothing() {
    let rig = Rig::new(&(recording("one", "0203") + DONE));
    let run = rig.sync().await;
    assert_eq!((run.end, run.recordings), (DeviceRunEnd::Done, 1));
    assert_eq!(run.sentence, "1 new recording.");
    assert_eq!(rig.device().battery_pct, Some(81));
    assert_eq!(rig.pages(), ["2026-12-25-omi-0203.md"]);
    let text =
        std::fs::read_to_string(rig.path("drive/media/recordings/2026-12-25-omi-0203.md")).unwrap();
    let front = Frontmatter::parse(&text).0;
    for (key, value) in [
        ("title", "Omi 2026-12-25 02:03"),
        ("date", "2026-12-25"),
        ("start", "02:03"),
        ("end", "02:05"),
        ("started_at", "2026-12-25T02:03:07.480-08:00"),
        ("ended_at", "2026-12-25T02:05:55.120-08:00"),
        ("duration", "2m"),
        ("source", "omi"),
        ("device", "Omi"),
        ("session", "outside.omi.one"),
        ("recording", "media/recordings/2026/2026-12-25 0203 omi"),
    ] {
        assert_eq!(front.as_string(key), Some(value), "{key}\n{text}");
    }
    assert!(text.contains("- omi\n") && text.contains("- recordings\n"));
    assert!(text.contains("media/recordings/2026/2026-12-25 0203 omi/audio.mp3"));
    assert!(text.contains("```keeper-media\nsession = \"outside.omi.one\""));

    rig.script(NOTHING);
    let run = rig.sync().await;
    assert_eq!((run.recordings, run.sentence.as_str()), (0, "Nothing new."));
    assert_eq!(rig.pages().len(), 1);
    let asked = rig.asked();
    assert!(asked[0].starts_with("sync --state ") && asked[0].ends_with(" --take"));
    assert!(!asked[0].contains("--auto"));
}

fn done(outcome: &str, more: &str) -> String {
    format!(r#"echo '{{"event":"done","outcome":"{outcome}","recordings":0{more}}}'"#)
}

fn said(rig: &Rig) -> Vec<(DeviceWarningKind, String)> {
    let warnings = rig.device().warnings;
    warnings.into_iter().map(|w| (w.kind, w.sentence)).collect()
}

#[tokio::test]
async fn sound_that_did_not_arrive_is_said_until_the_person_has_seen_it() {
    let rig = Rig::new(&done("nothing_new", r#","lost_seconds":2400"#));
    rig.sync().await;
    let missing = (
        DeviceWarningKind::Missing,
        "About 40 minutes did not arrive. They are lost, or another app took them.".to_owned(),
    );
    assert_eq!(said(&rig), std::slice::from_ref(&missing));

    // A good run after it hides nothing, and more is added, also by a run that failed.
    rig.script(NOTHING);
    rig.sync().await;
    assert_eq!(said(&rig), [missing]);
    rig.script(
        r#"echo '{"event":"failed","code":"device","lost_seconds":60,"overwritten_seconds":10800}'"#,
    );
    rig.sync().await;
    let now = said(&rig);
    assert!(now[0].1.starts_with("About 41 minutes "));
    assert_eq!(
        now[1],
        (
            DeviceWarningKind::Overwritten,
            "About 3 hours were overwritten. Omi was full: sync it more often.".to_owned()
        )
    );
    // It outlives this process.
    let again = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    assert_eq!(again.read().device.unwrap().warnings.len(), 2);

    // What a run added after the person looked is not put away with it, nor is the other one.
    let at_ms = rig.device().warnings[0].at_ms;
    assert_eq!(rig.source.seen(DeviceWarningKind::Missing, at_ms - 1), None);
    assert_eq!(said(&rig).len(), 2);
    assert_eq!(rig.source.seen(DeviceWarningKind::Missing, at_ms), None);
    assert_eq!(said(&rig).len(), 1);
    assert_eq!(rig.source.seen(DeviceWarningKind::Overwritten, at_ms), None);
    let again = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    assert_eq!(again.read().device.unwrap().warnings, []);
}

#[tokio::test]
async fn what_is_still_to_come_is_said_until_a_run_finds_out_what_became_of_it() {
    let rig = Rig::new(&done("partial", r#","not_arrived_seconds":1500"#));
    let run = rig.sync().await;
    assert_eq!(run.end, DeviceRunEnd::Partly);
    assert_eq!(
        run.sentence,
        "The copy from Omi ended early. What came is kept, and the next run asks for the rest."
    );
    let outstanding = (
        DeviceWarningKind::Outstanding,
        "About 25 minutes are still to come. The next run that reaches Omi asks for them."
            .to_owned(),
    );
    assert_eq!(said(&rig), std::slice::from_ref(&outstanding));
    // Nobody can put it away, and a run that does not reach the device hides it no more than that.
    let at_ms = rig.device().warnings[0].at_ms;
    assert_eq!(rig.source.seen(DeviceWarningKind::Outstanding, at_ms), None);
    rig.script(AWAY);
    rig.sync().await;
    assert_eq!(said(&rig), [outstanding]);

    // Where runs may only look, none is promised to bring it.
    rig.define(&serde_json::json!({ "take": false }));
    assert_eq!(
        said(&rig)[0].1,
        "About 25 minutes are still to come. Omi is set up here to be looked at only."
    );
    rig.define(&serde_json::json!({}));

    // The next one finds that part of it is gone, and brings the rest.
    rig.script(&done(
        "complete",
        r#","not_arrived_seconds":0,"lost_seconds":20"#,
    ));
    rig.sync().await;
    assert_eq!(
        said(&rig),
        [(
            DeviceWarningKind::Missing,
            "Less than a minute did not arrive. It is lost, or another app took it.".to_owned()
        )]
    );
}

#[tokio::test]
async fn a_connection_that_stays_up_is_said_and_tried_again_soon() {
    let rig = Rig::new(&done("complete", r#","still_connected":true"#));
    assert_eq!(rig.source.set_automatic(true), None);
    let run = rig.sync().await;
    let device = rig.device();
    assert_eq!(device.warnings.len(), 1);
    assert_eq!(device.warnings[0].kind, DeviceWarningKind::Connected);
    assert!(device.warnings[0]
        .sentence
        .starts_with("Omi is still connected. "));
    assert_eq!(device.next_ms, Some(run.ended_ms + RETRY_MS));

    // A run that did not get to ask leaves it as it was.
    rig.script(r#"echo '{"event":"failed","code":"folder_missing"}'"#);
    rig.sync().await;
    assert_eq!(rig.device().warnings.len(), 1);
    rig.script(r#"echo '{"event":"failed","code":"not_reachable","still_connected":false}'"#);
    rig.sync().await;
    assert_eq!(rig.device().warnings, []);
}

const DAY_MS: i64 = 24 * HOUR;

fn told(stored: u64, free: u64) -> Told {
    Told {
        stored_seconds: Some(stored),
        free_seconds: Some(free),
        capacity_seconds: Some(31 * super::HOUR),
    }
}

const H: u64 = super::HOUR;

fn filling(room: Room, now_ms: i64) -> Option<(i64, String)> {
    let notes = Notes {
        room: Some(room),
        ..Notes::default()
    };
    let warnings = notes.warnings("Omi", true, now_ms);
    assert!(warnings
        .iter()
        .all(|w| w.kind == DeviceWarningKind::Filling));
    warnings.into_iter().next().map(|w| (w.at_ms, w.sentence))
}

#[test]
fn a_memory_that_fills_while_the_device_is_away_is_said_before_it_is_full() {
    let empty = Room::after(None, &told(0, 30 * H), 0, 0).unwrap();
    // Six hours a day until runs show another rate, and nine to be warned by: 24 are gone in 64 hours.
    assert_eq!(empty.left(2 * DAY_MS), 18 * H);
    let low = 64 * HOUR;
    assert_eq!(filling(empty, low - 1), None);
    assert_eq!(
        filling(empty, low).unwrap(),
        (
            low,
            "About 14 hours of room are left. Sync Omi, or it writes over its oldest sound."
                .to_owned()
        )
    );
    // One warning, however often it is looked at, and another once it may be full.
    assert_eq!(filling(empty, 4 * DAY_MS).unwrap().0, low);
    let (full, said) = filling(empty, 6 * DAY_MS).unwrap();
    assert_eq!(full, 5 * DAY_MS);
    assert!(said.starts_with("Omi may be full by now. "));
}

#[test]
fn how_fast_it_fills_is_learnt_from_the_runs() {
    let mut room = Room::after(None, &told(0, 31 * H), 0, 0).unwrap();
    // Twelve runs a day for ten days, each finds twenty minutes: four hours a day.
    for run in 1..=120 {
        room = Room::after(Some(room), &told(1_200, 31 * H), 0, run * 2 * HOUR).unwrap();
    }
    assert!((4 * H..5 * H).contains(&room.per_day), "{room:?}");
    // One loud hour is no loud day.
    let loud = Room::after(Some(room), &told(H, 31 * H), 0, 241 * HOUR).unwrap();
    assert!(loud.per_day < 5 * H, "{loud:?}");
    // What was there before is not new; what is gone, lost or written over, was.
    let held = Room::after(None, &told(2 * H, 29 * H), 0, 0).unwrap();
    let same = Room::after(Some(held), &told(2 * H, 29 * H), 0, DAY_MS).unwrap();
    assert_eq!(same.per_day, 18 * H / 4);
    let gone = Room::after(Some(held), &told(2 * H, 29 * H), 10 * H, DAY_MS).unwrap();
    assert_eq!(gone.per_day, 28 * H / 4);
}

#[test]
fn neither_a_drawer_nor_a_louder_week_makes_the_warning_late() {
    let empty = Room::after(None, &told(0, 31 * H), 0, 0).unwrap();
    // Two weeks in a drawer, and a year that a wrong clock makes.
    for days in [14, 365] {
        let after = Room::after(Some(empty), &told(0, 31 * H), 0, days * DAY_MS).unwrap();
        assert_eq!(after.per_day, 3 * H);
        // Then four hours a day: full after seven days and 18 hours.
        let warned = after.low_at() - after.at_ms;
        assert!(warned < 6 * DAY_MS, "{warned}");
    }
}

#[test]
fn runs_that_make_no_room_warn_once() {
    let nearly = Room::after(None, &told(30 * H, H), 0, 0).unwrap();
    assert_eq!(filling(nearly, 0).unwrap().0, 0);
    // Looked at every two hours: the same warning, until it is full, which is another.
    let again = Room::after(Some(nearly), &told(30 * H, H), 0, 2 * HOUR).unwrap();
    assert_eq!(filling(again, 2 * HOUR).unwrap().0, 0);
    let full = Room::after(Some(again), &told(31 * H, 0), 0, 3 * HOUR).unwrap();
    assert_eq!(filling(full, 3 * HOUR).unwrap().0, 3 * HOUR);
    let still = Room::after(Some(full), &told(31 * H, 0), 0, 9 * HOUR).unwrap();
    assert_eq!(filling(still, 9 * HOUR).unwrap().0, 3 * HOUR);
    // A run that made room ends it, and the next time is a new one.
    let empty = Room::after(Some(still), &told(31 * H, 31 * H), 0, 10 * HOUR).unwrap();
    assert_eq!(filling(empty, 10 * HOUR), None);
    assert_eq!((empty.low_ms, empty.full_ms), (None, None));
    // A little room more or less in between is the same warning too, and so is it with the clock set back.
    let more = Room::after(Some(nearly), &told(24 * H, 7 * H), 0, 2 * HOUR).unwrap();
    assert_eq!(filling(more, 2 * HOUR).unwrap().0, 0);
    assert!(filling(more, -DAY_MS).is_some());
    let made = Room::after(Some(more), &told(24 * H, 20 * H), 0, 4 * HOUR).unwrap();
    assert_eq!(filling(made, 4 * HOUR), None);
    // Nothing is promised of a sync that takes nothing.
    let notes = Notes {
        room: Some(nearly),
        ..Notes::default()
    };
    assert_eq!(
        notes.warnings("Omi", false, 0)[0].sentence,
        "About 60 minutes of room are left. Then Omi writes over its oldest sound."
    );
    let notes = Notes {
        overwritten: Some((2 * H, 0)),
        ..Notes::default()
    };
    assert_eq!(
        notes.warnings("Omi", false, 0)[0].sentence,
        "About 2 hours were overwritten. Its memory was full."
    );
}

#[tokio::test]
async fn a_number_that_is_none_does_not_cost_the_rest_of_the_line() {
    let rig = Rig::new(&done(
        "complete",
        r#","battery_pct":70,"free_seconds":-1,"stored_seconds":1.5,"capacity_seconds":"many","lost_seconds":null"#,
    ));
    let run = rig.sync().await;
    assert_eq!(run.end, DeviceRunEnd::Done);
    let device = rig.device();
    assert_eq!((device.battery_pct, device.room), (Some(70), None));
    assert_eq!(device.warnings, []);
    // What is lost is told beside whatever else is odd, and a whole number is one however it is written.
    rig.script(&done(
        "complete",
        r#","battery_pct":85.5,"lost_overwritten":"x","still_connected":1,"lost_seconds":2400.0"#,
    ));
    assert_eq!(rig.sync().await.end, DeviceRunEnd::Done);
    let device = rig.device();
    assert_eq!(device.battery_pct, Some(70));
    assert!(device.warnings[0].sentence.starts_with("About 40 minutes "));
}

#[tokio::test]
async fn a_warning_that_lasts_keeps_the_time_it_began() {
    let still = done(
        "partial",
        r#","still_connected":true,"not_arrived_seconds":1500"#,
    );
    let rig = Rig::new(&still);
    rig.sync().await;
    let began = |rig: &Rig| -> Vec<i64> {
        let warnings = rig.device().warnings;
        warnings.into_iter().map(|w| w.at_ms).collect()
    };
    let first = began(&rig);
    assert_eq!(first.len(), 2);
    tokio::time::sleep(Duration::from_millis(20)).await;
    rig.sync().await;
    assert_eq!(began(&rig), first);
}

#[tokio::test]
async fn how_much_fits_is_said_and_a_run_that_did_not_ask_leaves_it() {
    let rig = Rig::new(NOTHING);
    rig.sync().await;
    // An older program says nothing of it.
    assert_eq!(rig.device().room, None);
    rig.script(&done(
        "complete",
        r#","stored_seconds":7200,"free_seconds":111600,"capacity_seconds":111600"#,
    ));
    rig.sync().await;
    let room = rig.device().room.unwrap();
    assert_eq!(room.capacity_seconds, 111_600);
    assert!((111_590..=111_600).contains(&room.free_seconds));
    rig.script(AWAY);
    rig.sync().await;
    assert!(rig.device().room.is_some());
    // A look knows it too, and a full one is said at once.
    rig.script(
        r#"echo '{"event":"look","device":{"battery_pct":80,"stored_minutes":1800,"stored_seconds":108000,"free_seconds":3600,"capacity_seconds":111600}}'"#,
    );
    rig.sync().await;
    let warnings = rig.device().warnings;
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].kind, DeviceWarningKind::Filling);
    let at_ms = warnings[0].at_ms;
    assert_eq!(rig.source.seen(DeviceWarningKind::Filling, at_ms), None);
    assert_eq!(rig.device().warnings.len(), 1);
}

#[tokio::test]
async fn what_the_device_said_of_itself_stands_while_it_is_away() {
    let rig = Rig::new(
        r#"echo '{"event":"look","signal_dbm":-62,"device":{"battery_pct":81,"stored_minutes":120,"model":"R1","firmware":"3.0","hardware":"5.0","charging":true,"stored_seconds":7200,"free_seconds":100800,"capacity_seconds":108000}}'"#,
    );
    rig.define(&serde_json::json!({ "take": false }));
    let run = rig.sync().await;
    assert!(run
        .sentence
        .starts_with("Looked only: about 120 minutes wait on Omi. "));
    let device = rig.device();
    assert!(!device.take);
    // A look is no fetch.
    assert_eq!(device.fetched, None);
    let said = device.said.unwrap();
    assert_eq!(said.waiting_seconds, Some(7_200));
    assert_eq!((said.charging, said.signal_dbm), (Some(true), Some(-62)));
    assert_eq!(said.firmware.as_deref(), Some("3.0"));

    rig.define(&serde_json::json!({}));
    rig.script(&done(
        "complete",
        r#","firmware":"3.0","charging":false,"stored_seconds":7200,"free_seconds":108000,"capacity_seconds":108000"#,
    ));
    let fetched = rig.sync().await;
    // It is out of reach then: what it said, and the fetch, stand with their times.
    rig.script(AWAY);
    rig.sync().await;
    let device = rig.device();
    assert_eq!(device.fetched, Some(fetched.clone()));
    let said = device.said.unwrap();
    assert_eq!(said.at_ms, fetched.ended_ms);
    assert_eq!(said.waiting_seconds, Some(0));
    // Only the look said the model.
    assert_eq!(said.model.as_deref(), Some("R1"));
    assert_eq!(device.last.unwrap().end, DeviceRunEnd::Failed);

    // One that failed after it had asked knows how much waits, and nothing else is forgotten for it.
    rig.script(
        r#"echo '{"event":"failed","code":"link_lost","stored_seconds":3600,"free_seconds":106200,"capacity_seconds":108000}'; exit 1"#,
    );
    let ended = rig.sync().await.ended_ms;
    let said = rig.device().said.unwrap();
    assert_eq!((said.at_ms, said.waiting_seconds), (ended, Some(1_800)));
    assert_eq!(said.firmware.as_deref(), Some("3.0"));
}

#[tokio::test]
async fn the_last_fetch_of_notes_from_before_is_their_last_run() {
    let rig = Rig::new(AWAY);
    let kept = |end: &str| {
        let folder = rig.path("data").join(FOLDER);
        std::fs::create_dir_all(&folder).unwrap();
        let run = serde_json::json!({ "endedMs": 5, "end": end, "recordings": 2, "sentence": "x" });
        let notes = serde_json::json!({ "last": run }).to_string();
        std::fs::write(folder.join(NOTES), notes).unwrap();
        Notes::read(&rig.path("data"))
            .fetched
            .map(|run| run.ended_ms)
    };
    assert_eq!(kept("done"), Some(5));
    assert_eq!(kept("partly"), Some(5));
    assert_eq!(kept("looked"), None);
    assert_eq!(kept("failed"), None);
}

#[tokio::test]
async fn a_run_says_when_it_is_connected_and_how_much_came() {
    let rig = Rig::new(DONE);
    let mut heard = Heard::default();
    let mut hear = |line: &str| {
        let line = serde_json::from_str(line).unwrap();
        rig.source.heard("Omi", line, &mut heard);
        let running = rig.device().running.unwrap();
        (running.words, running.percent, running.connected)
    };
    let phase = |name: &str| format!(r#"{{"event":"phase","phase":"{name}"}}"#);
    assert_eq!(hear(&phase("connecting")).2, Some(false));
    let (words, _, connected) = hear(&phase("connected"));
    assert_eq!(
        (words.as_str(), connected),
        ("Connected to Omi", Some(true))
    );
    assert_eq!(hear(&phase("downloading")).2, Some(true));
    let (words, percent, connected) = hear(
        r#"{"event":"progress","bytes_done":250,"bytes_total":1000,"seconds_done":1500,"seconds_total":6000}"#,
    );
    assert_eq!(words, "25 of 100 minutes copied");
    assert_eq!((percent, connected), (Some(25), Some(true)));
    // A program from before counts bytes alone, and its words stand.
    hear(&phase("downloading"));
    let (words, percent, _) = hear(r#"{"event":"progress","bytes_done":500,"bytes_total":1000}"#);
    assert_eq!((words.as_str(), percent), ("Copying from Omi", Some(50)));
    // It has let go of the device by then, or is about to.
    assert_eq!(hear(&phase("saving")), ("Saving".to_owned(), None, None));
}

#[test]
fn how_long_a_copy_takes_is_said_once_it_can_be_told() {
    let secs = Duration::from_secs;
    // A quarter came in 100 seconds, so the rest takes 300.
    assert_eq!(left(secs(100), 1_500, 4_500), Some(300));
    assert_eq!(left(secs(9), 100, 8_000), None);
    assert_eq!(left(secs(60), 0, 8_000), None);
    assert_eq!(copied(1_800, 7_200, None), "30 of 120 minutes copied");
    assert_eq!(
        copied(1_800, 7_200, Some(300)),
        "30 of 120 minutes copied, about 5 minutes left"
    );
    assert_eq!(
        copied(7_100, 7_200, Some(6)),
        "118 of 120 minutes copied, less than a minute left"
    );
}

#[test]
fn a_length_is_said_as_a_person_would() {
    assert_eq!(
        [1, 59, 60, 89, 90, 1_500, 7_140, 7_200, 25_200].map(about),
        [
            "Less than a minute",
            "Less than a minute",
            "About a minute",
            "About a minute",
            "About 2 minutes",
            "About 25 minutes",
            "About 119 minutes",
            "About 2 hours",
            "About 7 hours"
        ]
    );
}

#[tokio::test]
async fn a_page_a_person_deleted_is_not_made_again_and_a_taken_name_gets_a_number() {
    let rig = Rig::new(&(recording("one", "0203") + DONE));
    std::fs::write(
        rig.path("drive/media/recordings/2026-12-25-omi-0203.md"),
        "mine",
    )
    .unwrap();
    rig.sync().await;
    assert_eq!(
        rig.pages(),
        ["2026-12-25-omi-0203-2.md", "2026-12-25-omi-0203.md"]
    );
    std::fs::remove_file(rig.path("drive/media/recordings/2026-12-25-omi-0203-2.md")).unwrap();
    rig.script(NOTHING);
    rig.sync().await;
    assert_eq!(rig.pages(), ["2026-12-25-omi-0203.md"]);
    let kept =
        std::fs::read_to_string(rig.path("drive/media/recordings/2026-12-25-omi-0203.md")).unwrap();
    assert_eq!(kept, "mine");
}

#[tokio::test]
async fn a_recording_handed_over_right_before_a_crash_still_gets_its_page_once() {
    let rig = Rig::new(&(recording("one", "0203") + "kill -9 $$"));
    let run = rig.sync().await;
    assert_eq!(run.end, DeviceRunEnd::Failed);
    assert_eq!(rig.pages().len(), 1);
    // keeper's own notes are lost: the page that stands is found by what it says.
    std::fs::remove_dir_all(rig.path("data").join(FOLDER)).unwrap();
    let again = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    rig.script(NOTHING);
    again.start(false).await.unwrap().await.unwrap();
    assert_eq!(rig.pages().len(), 1);
}

#[tokio::test]
async fn a_deleted_page_stays_gone_after_a_restart_and_without_keepers_notes() {
    let rig = Rig::new(&(recording("one", "0203") + DONE));
    rig.sync().await;
    let page = rig.path("drive/media/recordings/2026-12-25-omi-0203.md");
    std::fs::remove_file(&page).unwrap();
    rig.script(NOTHING);
    let restarted = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    restarted.start(false).await.unwrap().await.unwrap();
    assert!(!page.exists());
    // Notes that cannot be read: nobody knows any more whose page was thrown away.
    std::fs::write(rig.path("data").join(FOLDER).join(NOTES), "{ torn").unwrap();
    let again = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    again.start(false).await.unwrap().await.unwrap();
    assert!(!page.exists());
    // What comes from now on has its page.
    rig.script(&(recording("two", "0410") + DONE));
    again.start(false).await.unwrap().await.unwrap();
    assert_eq!(rig.pages(), ["2026-12-25-omi-0410.md"]);
}

#[tokio::test]
async fn a_leftover_of_a_stopped_write_is_never_written_into() {
    let rig = Rig::new(&(recording("one", "0203") + DONE));
    rig.sync().await;
    let root = rig.path("drive/media/recordings");
    let page = root.join("2026-12-25-omi-0203.md");
    let before = std::fs::read_to_string(&page).unwrap();
    // As a stop between the page and the end of its hidden copy leaves them: one file, two names.
    std::fs::hard_link(&page, root.join(".2026-12-25-omi-0203.part")).unwrap();
    let mut names = Vec::new();
    put(
        &root,
        "2026-12-25-omi-0203",
        "another recording",
        &mut names,
    )
    .unwrap();
    assert_eq!(std::fs::read_to_string(&page).unwrap(), before);
    let second = std::fs::read_to_string(root.join("2026-12-25-omi-0203-2.md")).unwrap();
    assert_eq!(second, "another recording");
    assert!(!root.join(".2026-12-25-omi-0203.part").exists());
}

#[tokio::test]
async fn a_page_that_cannot_be_written_is_said_and_tried_again() {
    let rig = Rig::new(&(recording("one", "0203") + DONE));
    let root = rig.path("drive/media/recordings");
    std::fs::create_dir_all(root.join("2026")).unwrap();
    let mode = |mode| {
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o555);
    let run = rig.sync().await;
    mode(0o755);
    assert_eq!(run.recordings, 1);
    assert!(run
        .sentence
        .starts_with("1 new recording. A page of it could not be written"));
    assert!(rig.pages().is_empty());
    rig.script(NOTHING);
    rig.sync().await;
    assert_eq!(rig.pages().len(), 1);
}

#[tokio::test]
async fn notes_that_cannot_be_written_make_no_tight_loop() {
    let rig = Rig::new(AWAY);
    assert_eq!(rig.source.set_automatic(true), None);
    // Its folder takes nothing more.
    let folder = rig.path("data").join(FOLDER);
    std::fs::create_dir_all(folder.join("program")).unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
    let following = tokio::spawn(Arc::clone(&rig.source).follow());
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let asked = rig.asked().len();
    let next = rig.device().next_ms.unwrap() - now_ms();
    // A switch that cannot be kept is not shown as if it were.
    assert!(rig.source.set_automatic(false).is_some());
    assert!(rig.device().automatic);
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    rig.quit.send(true).unwrap();
    following.await.unwrap();
    assert_eq!(asked, 1);
    assert!(next > 10 * 60_000, "{next}");
}

#[tokio::test]
async fn nothing_was_taken_is_said_only_where_that_is_so() {
    let fail = |code: &str, waiting: bool| {
        format!(r#"echo '{{"event":"failed","code":"{code}","waiting":{waiting}}}'; exit 1"#)
    };
    let rig = Rig::new(&fail("disk_full", false));
    assert_eq!(
        rig.sync().await.sentence,
        "Too little free space here. Nothing was taken off Omi."
    );
    rig.script(&fail("disk_full", true));
    let said = rig.sync().await.sentence;
    assert!(!said.contains("Nothing was taken") && said.contains("is on this computer"));
    rig.script(&(recording("one", "0203") + &fail("disk_full", false)));
    let run = rig.sync().await;
    assert_eq!(run.recordings, 1);
    assert!(
        !run.sentence.contains("Nothing was taken"),
        "{}",
        run.sentence
    );
    assert!(run.sentence.contains("Before that came 1 new recording."));
}

#[tokio::test]
async fn a_line_that_is_no_text_or_has_no_end_is_passed_over() {
    let rig = Rig::new(&format!(r"printf '\377\376\n'; {NOTHING}"));
    assert_eq!(rig.sync().await.sentence, "Nothing new.");
    rig.script(&format!("head -c 20000000 /dev/zero; {NOTHING}"));
    assert_eq!(rig.sync().await.end, DeviceRunEnd::Failed);
}

#[tokio::test]
async fn an_app_that_quits_tells_the_program_and_starts_none() {
    let rig = Rig::new("trap 'echo told > \"$into/2026\"; exit 1' TERM\necho '{\"event\":\"phase\",\"phase\":\"downloading\"}'\nwhile :; do sleep 0.05; done");
    let run = rig.source.start(false).await.unwrap();
    for _ in 0..50 {
        if rig
            .device()
            .running
            .is_some_and(|r| r.words == "Copying from Omi")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    rig.source.closing.store(true, Ordering::SeqCst);
    rig.source.stop();
    run.await.unwrap();
    assert!(rig.path("drive/media/recordings/2026").is_file());
    assert_eq!(rig.source.sync_now().await.unwrap(), "keeper is closing.");
}

#[tokio::test]
async fn a_time_the_source_does_not_vouch_for_is_marked_on_its_page() {
    let script = recording("one", "0203").replace(r#""good""#, r#""uncertain""#) + DONE;
    let rig = Rig::new(&script);
    rig.sync().await;
    let page = rig.path("drive/media/recordings/2026-12-25-omi-0203.md");
    let text = std::fs::read_to_string(page).unwrap();
    assert!(text.contains("\ntime_quality: uncertain\n"), "{text}");
}

#[tokio::test]
async fn each_failure_is_said_in_words_and_takes_the_battery_from_nowhere() {
    let rig = Rig::new(AWAY);
    let run = rig.sync().await;
    assert_eq!(run.end, DeviceRunEnd::Failed);
    assert_eq!(
        run.sentence,
        "Omi did not answer. It is out of reach, or another app is connected to it."
    );
    assert_eq!(rig.device().battery_pct, None);
    for (code, words) in [
        ("disk_full", "Nothing was taken off Omi"),
        ("bluetooth", "Bluetooth is off"),
        ("something_new", "The connection to Omi failed"),
    ] {
        rig.script(&format!(
            r#"echo '{{"event":"failed","code":"{code}","detail":"x"}}'; exit 1"#
        ));
        assert!(rig.sync().await.sentence.contains(words), "{code}");
    }
    rig.script("echo not json; exit 3");
    assert_eq!(rig.sync().await.end, DeviceRunEnd::Failed);
    std::fs::remove_file(rig.path("program")).unwrap();
    assert_eq!(rig.sync().await.end, DeviceRunEnd::Failed);
}

#[tokio::test]
async fn without_leave_to_take_it_only_looks() {
    let rig =
        Rig::new(r#"echo '{"event":"look","device":{"battery_pct":70,"stored_minutes":39}}'"#);
    rig.define(&serde_json::json!({ "take": false }));
    let run = rig.sync().await;
    assert_eq!(run.end, DeviceRunEnd::Looked);
    assert!(
        run.sentence.contains("about 39 minutes") && run.sentence.contains("Nothing was taken")
    );
    assert!(!rig.asked()[0].contains("--take"));
    assert_eq!(rig.device().battery_pct, Some(70));
}

#[tokio::test]
async fn two_presses_are_one_run() {
    let rig = Rig::new(&format!("sleep 1; {NOTHING}"));
    assert!(!rig.source.fetching());
    {
        // Admission can be held without a fetch. Reading progress must
        // never contend with Sync now for this permit.
        let _permit = rig.source.one.try_lock().unwrap();
        assert!(!rig.source.fetching());
    }
    let run = rig.source.start(false).await.unwrap();
    assert!(rig.device().running.is_some());
    assert!(rig.source.fetching());
    assert_eq!(
        rig.source.sync_now().await.unwrap(),
        "It is syncing already."
    );
    run.await.unwrap();
    assert!(!rig.source.fetching());
    assert!(rig.device().running.is_none());
    assert_eq!(rig.asked().len(), 1);
}

#[tokio::test]
async fn safe_to_close_clears_a_fetch_cancelled_before_its_first_poll() {
    let rig = Rig::new(NOTHING);
    let task = rig.source.start(false).await.unwrap();
    assert!(rig.source.fetching());
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(!rig.source.fetching());
    assert!(rig.source.one.try_lock().is_ok());
}

#[tokio::test]
async fn a_computer_without_the_file_has_no_device() {
    let rig = Rig::new(NOTHING);
    std::fs::remove_file(rig.path("data").join(FILE)).unwrap();
    assert_eq!(rig.source.read(), DeviceSourceAnswerVm::default());
    assert!(rig.source.sync_now().await.is_some());
    for over in [
        serde_json::json!({ "later": 1 }),
        serde_json::json!({ "every_minutes": 1 }),
        serde_json::json!({ "recordings": "../elsewhere" }),
        serde_json::json!({ "program": "program" }),
        serde_json::json!({ "source": "a/b" }),
        serde_json::json!({ "version": 2 }),
    ] {
        rig.define(&over);
        let answer = rig.source.read();
        assert!(
            answer.device.is_none() && answer.problem.is_some(),
            "{over}"
        );
    }
    assert!(rig.asked().is_empty());
}

#[tokio::test]
async fn it_goes_by_itself_only_while_that_is_on_and_once_an_interval() {
    let rig = Rig::new(NOTHING);
    let following = tokio::spawn(Arc::clone(&rig.source).follow());
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(rig.asked().is_empty());
    assert_eq!(rig.device().next_ms, None);

    assert_eq!(rig.source.set_automatic(true), None);
    for _ in 0..50 {
        if rig.device().last.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = rig.asked();
    assert_eq!(asked.len(), 1);
    assert!(asked[0].contains(" --auto"));
    let device = rig.device();
    assert_eq!(
        device.next_ms,
        Some(device.last.unwrap().ended_ms + 2 * HOUR)
    );
    rig.quit.send(true).unwrap();
    following.await.unwrap();
    // The switch stands after a restart.
    let again = DeviceSource::new(rig.path("data"), rig.source.quit.clone());
    assert!(again.read().device.unwrap().automatic);
}

#[tokio::test]
async fn a_quit_lets_the_program_put_away_what_it_has() {
    let rig = Rig::new(&format!(
        "trap 'echo stored > \"$into/2026\"; echo \"{}\"; exit 1' TERM\necho '{{\"event\":\"phase\",\"phase\":\"downloading\"}}'\nwhile :; do sleep 0.05; done",
        r#"{\"event\":\"failed\",\"code\":\"cancelled\",\"detail\":\"x\"}"#
    ));
    let run = rig.source.start(false).await.unwrap();
    for _ in 0..50 {
        if rig
            .device()
            .running
            .is_some_and(|r| r.words == "Copying from Omi")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    rig.quit.send(true).unwrap();
    run.await.unwrap();
    assert!(rig.path("drive/media/recordings/2026").is_file());
    assert_eq!(rig.device().last.unwrap().sentence, "It was stopped.");
}

#[test]
fn a_failure_waits_longer_each_time_and_never_longer_than_the_interval() {
    let quarter = HOUR / 4;
    let waits: Vec<i64> = (0..6).map(|n| wait_ms(2 * HOUR, n) / quarter).collect();
    assert_eq!(waits, [8, 1, 2, 4, 8, 8]);
    assert_eq!(wait_ms(quarter, 60), quarter);
    let notes = Notes {
        automatic: true,
        last: Some(DeviceRunVm {
            ended_ms: 100 * HOUR,
            end: DeviceRunEnd::Done,
            recordings: 0,
            sentence: String::new(),
        }),
        ..Notes::default()
    };
    // The clock was set back by days.
    assert_eq!(notes.next_ms(2 * HOUR, HOUR), Some(3 * HOUR));
}
