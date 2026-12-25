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
        ("start", "02:03"),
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
        run.sentence.contains("about 39 minutes") && run.sentence.contains("nothing was taken")
    );
    assert!(!rig.asked()[0].contains("--take"));
    assert_eq!(rig.device().battery_pct, Some(70));
}

#[tokio::test]
async fn two_presses_are_one_run() {
    let rig = Rig::new(&format!("sleep 1; {NOTHING}"));
    let run = rig.source.start(false).await.unwrap();
    assert!(rig.device().running.is_some());
    assert_eq!(
        rig.source.sync_now().await.unwrap(),
        "It is syncing already."
    );
    run.await.unwrap();
    assert!(rig.device().running.is_none());
    assert_eq!(rig.asked().len(), 1);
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
