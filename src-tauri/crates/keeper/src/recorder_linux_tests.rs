//! The recorder on the real pipeline, encoders and files. Only the sound server is a
//! stand-in: a tone where a microphone would be, which can be pulled out. A machine
//! without GStreamer's plugins skips these and says so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use keeper_core::recording::{
    recover_orphaned_sessions, CaptureTarget, ManifestStatus, MicSelection, Recorder,
    RecordingClock, RecordingEvent, RecordingSession, SegmentEntry, SessionDevices,
    SessionManifest, SessionParams, SessionState,
};
use tokio::sync::oneshot;

use super::{Format, LinuxAudioRecorder, Microphone, Sound, SoundServer};
use crate::recording_audio::PauseControl;

/// A room with tones in it. `first` breaks after so many buffers of ten milliseconds,
/// and is then gone from the list, as an unplugged microphone is.
#[derive(Default)]
struct Room {
    first_breaks_after: Option<i32>,
    /// Buffers it gives before it says nothing at all, still in the list: a device that
    /// hangs. Opened again it works.
    first_hangs_after: Option<u32>,
    has_second: bool,
    opened: AtomicU32,
}

fn tone(chain: &str) -> Result<gst::Element, String> {
    tone_at(440, chain)
}

fn tone_at(pitch: u32, chain: &str) -> Result<gst::Element, String> {
    let described = format!(
        "audiotestsrc is-live=true samplesperbuffer=480 volume=0.4 freq={pitch} \
         ! capsfilter caps=audio/x-raw,rate=48000,channels=1 {chain}"
    );
    let bin =
        gst::parse_bin_from_description(&described, true).map_err(|error| error.to_string())?;
    Ok(bin.upcast())
}

/// A tone that stops coming after `buffers`, with no error and no end.
fn hanging_tone(buffers: u32) -> Result<gst::Element, String> {
    let element = tone("! identity name=hangs")?;
    let given = AtomicU32::new(0);
    element
        .downcast_ref::<gst::Bin>()
        .and_then(|bin| bin.by_name("hangs"))
        .and_then(|hangs| hangs.static_pad("src"))
        .ok_or("no pad")?
        .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            if given.fetch_add(1, Ordering::Relaxed) < buffers {
                gst::PadProbeReturn::Ok
            } else {
                gst::PadProbeReturn::Drop
            }
        });
    Ok(element)
}

impl SoundServer for Room {
    fn here(&self) -> Result<Sound, String> {
        let first_is_gone =
            self.first_breaks_after.is_some() && self.opened.load(Ordering::SeqCst) > 0;
        let mut microphones = Vec::new();
        if !first_is_gone {
            microphones.push(Microphone {
                id: "first".to_owned(),
                name: "First microphone".to_owned(),
                is_default: true,
            });
        }
        if self.has_second {
            microphones.push(Microphone {
                id: "second".to_owned(),
                name: "Second microphone".to_owned(),
                is_default: first_is_gone,
            });
        }
        Ok(Sound {
            microphones,
            computer: true,
        })
    }

    fn microphone(&self, id: &str) -> Result<gst::Element, String> {
        let opened_before = self.opened.fetch_add(1, Ordering::SeqCst) > 0;
        match (id, self.first_breaks_after, self.first_hangs_after) {
            ("first", Some(buffers), _) => tone(&format!("! identity error-after={buffers}")),
            ("first", _, Some(buffers)) if !opened_before => hanging_tone(buffers),
            _ => tone(""),
        }
    }

    /// Another pitch than the microphone's, so the two can never cancel out.
    fn computer(&self) -> Result<gst::Element, String> {
        tone_at(997, "")
    }
}

/// This machine's format, or `None` with the reason said.
fn format_here() -> Option<Format> {
    match Format::here() {
        Ok(format) => Some(format),
        Err(sentence) => {
            eprintln!("SKIPPED, this machine cannot record: {sentence}");
            None
        }
    }
}

fn params(folder: &Path, format: Format) -> SessionParams {
    SessionParams {
        output_path: folder
            .join(format!("audio-0000.{}", format.extension()))
            .to_string_lossy()
            .into_owned(),
        display_id: None,
        application: None,
        system_audio: false,
        microphone: Some(MicSelection {
            device_id: None,
            echo_cancellation: false,
        }),
        camera: None,
        segment_mb: 500,
        max_segment_seconds: 1_800,
        fps: 30,
        codec: "h264".to_owned(),
        scale_percent: 100,
        audio_only: true,
    }
}

/// What the shell folds a session's events into, kept by the same rules.
struct Kept {
    machine: RecordingSession,
    clock: RecordingClock,
    manifest: SessionManifest,
    events: Vec<RecordingEvent>,
}

/// One session under way.
struct Live {
    control: PauseControl,
    stop: Option<oneshot::Sender<()>>,
    kept: Arc<Mutex<Kept>>,
    driver: tokio::task::JoinHandle<()>,
}

fn now_ms() -> u64 {
    crate::ipc::epoch_ms_now()
}

impl Live {
    fn start(room: impl SoundServer, params: SessionParams, format: Format) -> Self {
        let folder = Path::new(&params.output_path)
            .parent()
            .expect("folder")
            .to_path_buf();
        let manifest = SessionManifest::create(
            folder,
            CaptureTarget::audio_only(),
            SessionDevices {
                system_audio: params.system_audio,
                microphone: true,
                camera: false,
            },
        )
        .expect("session folder");
        let kept = Arc::new(Mutex::new(Kept {
            machine: RecordingSession::new(),
            clock: RecordingClock::default(),
            manifest,
            events: Vec::new(),
        }));
        let (control, requests) = PauseControl::new();
        let loudness = control.loudness();
        let (stop, stopped) = oneshot::channel::<()>();
        let told = Arc::clone(&kept);
        let driver = tokio::spawn(async move {
            LinuxAudioRecorder::new(Arc::new(room), format, requests, loudness)
                .run_session(
                    params,
                    async move {
                        let _ = stopped.await;
                    },
                    Box::new(move |event| {
                        let mut kept = told.lock().expect("kept");
                        let state = kept.machine.state();
                        kept.machine
                            .apply(event.clone())
                            .unwrap_or_else(|error| panic!("{event:?} in {state:?}: {error}"));
                        kept.clock.apply(&event, now_ms());
                        if let RecordingEvent::SegmentClosed {
                            index,
                            path: Some(path),
                            bytes,
                            pts_start,
                            pts_end,
                            ..
                        } = &event
                        {
                            assert!(
                                Path::new(path).is_file(),
                                "{path} is on disk when it is told"
                            );
                            kept.manifest.record_segment(SegmentEntry {
                                index: *index,
                                file: Path::new(path)
                                    .file_name()
                                    .expect("name")
                                    .to_string_lossy()
                                    .into_owned(),
                                bytes: bytes.unwrap_or(0),
                                track: "audio".to_owned(),
                                pts_start: *pts_start,
                                pts_end: *pts_end,
                            });
                        }
                        kept.events.push(event);
                    }),
                )
                .await
                .expect("the session runs");
        });
        Self {
            control,
            stop: Some(stop),
            kept,
            driver,
        }
    }

    fn state(&self) -> SessionState {
        self.kept.lock().expect("kept").machine.state()
    }

    fn clock(&self) -> RecordingClock {
        self.kept.lock().expect("kept").clock
    }

    fn warning(&self) -> Option<String> {
        let kept = self.kept.lock().expect("kept");
        kept.machine.warning().map(str::to_owned)
    }

    async fn until(&self, state: SessionState) {
        self.until_so(&format!("{state:?}"), |live| live.state() == state)
            .await;
    }

    async fn until_so(&self, what: &str, so: impl Fn(&Self) -> bool) {
        let from = Instant::now();
        while !so(self) {
            assert!(
                from.elapsed() < Duration::from_secs(20),
                "never {what}: {:?}",
                self.kept.lock().expect("kept").events
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    /// Stop, and hand back what is on disk once the session is over.
    async fn finish(mut self) -> Finished {
        let _ = self.stop.take().expect("one stop").send(());
        self.driver.await.expect("the driver ends");
        let mut kept = Arc::try_unwrap(self.kept)
            .unwrap_or_else(|_| panic!("the session let go of its events"))
            .into_inner()
            .expect("kept");
        kept.manifest.reconcile_from_dir().expect("ledger");
        Finished {
            state: kept.machine.state(),
            clock: kept.clock,
            manifest: kept.manifest,
            warning: kept.machine.warning().map(str::to_owned),
            events: kept.events,
        }
    }
}

struct Finished {
    state: SessionState,
    clock: RecordingClock,
    manifest: SessionManifest,
    warning: Option<String>,
    events: Vec<RecordingEvent>,
}

impl Finished {
    fn files(&self) -> Vec<PathBuf> {
        self.manifest
            .segments
            .iter()
            .map(|one| self.manifest.folder().join(&one.file))
            .collect()
    }

    /// The seconds the ledger, the clock and the files each say were recorded.
    fn seconds(&self) -> (f64, f64, f64) {
        let ledger = self
            .manifest
            .segments
            .iter()
            .map(|one| one.pts_end.expect("end") - one.pts_start.expect("start"))
            .sum();
        assert_eq!(
            self.clock.running_since_epoch_ms(),
            None,
            "the clock stands"
        );
        let files = self.files().iter().map(|file| heard(file).0).sum();
        (ledger, self.clock.recorded_ms() as f64 / 1000.0, files)
    }

    #[track_caller]
    fn agree_on(&self, seconds: f64) {
        let (ledger, clock, files) = self.seconds();
        for (who, said) in [("manifest", ledger), ("clock", clock), ("files", files)] {
            assert!(
                (said - seconds).abs() <= 0.3,
                "the {who} says {said:.3} s where {seconds} s were recorded \
                 (manifest {ledger:.3}, clock {clock:.3}, files {files:.3})"
            );
        }
        assert!((ledger - clock).abs() < 0.02, "{ledger} and {clock}");
        assert!((ledger - files).abs() < 0.1, "{ledger} and {files}");
    }
}

/// Decode a whole file: how many seconds of sound it holds, and its loudest sample.
fn heard(file: &Path) -> (f64, f64) {
    gst::init().expect("gstreamer");
    let pipeline = gst::parse_launch(&format!(
        "filesrc location=\"{}\" ! decodebin ! audioconvert ! audioresample \
         ! audio/x-raw,format=S16LE,rate=48000,channels=1 ! fakesink name=out sync=false",
        file.display()
    ))
    .expect("a decoder")
    .downcast::<gst::Pipeline>()
    .expect("pipeline");
    let samples = Arc::new(AtomicU64::new(0));
    let loudest = Arc::new(AtomicU64::new(0));
    let (counted, peak) = (Arc::clone(&samples), Arc::clone(&loudest));
    pipeline
        .by_name("out")
        .and_then(|out| out.static_pad("sink"))
        .expect("the end")
        .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &info.data {
                let data = buffer.map_readable().expect("sound");
                counted.fetch_add(data.len() as u64 / 2, Ordering::Relaxed);
                for sample in data.as_chunks::<2>().0 {
                    let level = i16::from_le_bytes(*sample).unsigned_abs();
                    peak.fetch_max(u64::from(level), Ordering::Relaxed);
                }
            }
            gst::PadProbeReturn::Ok
        });
    pipeline.set_state(gst::State::Playing).expect("plays");
    let end = pipeline
        .bus()
        .expect("bus")
        .timed_pop_filtered(
            gst::ClockTime::from_seconds(20),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        )
        .expect("the file ends");
    pipeline.set_state(gst::State::Null).expect("stops");
    if let gst::MessageView::Error(error) = end.view() {
        panic!("{} does not play: {}", file.display(), error.error());
    }
    (
        samples.load(Ordering::Relaxed) as f64 / 48_000.0,
        loudest.load(Ordering::Relaxed) as f64 / f64::from(i16::MAX),
    )
}

/// Let it record for so long; the answer is how long that really was, which on a busy
/// machine is a little more.
async fn seconds(of: f64) -> f64 {
    let from = Instant::now();
    tokio::time::sleep(Duration::from_secs_f64(of)).await;
    from.elapsed().as_secs_f64()
}

/// E06-REQ-14: a pause is not in the recording, and everything that says how long it is
/// says the same.
#[tokio::test(flavor = "multi_thread")]
async fn a_paused_recording_holds_what_was_recorded_and_not_the_pause() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("call");
    let live = Live::start(Room::default(), params(&folder, format), format);
    live.until(SessionState::Recording).await;
    let mut ran = seconds(2.0).await;
    live.control.pause().await.expect("paused");

    assert_eq!(live.state(), SessionState::Paused);
    let stands = live.clock();
    assert_eq!(stands.running_since_epoch_ms(), None);
    let first = folder.join(format!("audio-0000.{}", format.extension()));
    assert!(first.is_file(), "the segment is closed before the answer");
    let (before, loud) = heard(&first);
    assert!((before - ran).abs() < 0.3, "{before}");
    assert!(loud > 0.1, "a tone was there: {loud}");
    live.control
        .pause()
        .await
        .expect("paused already is paused");
    seconds(2.0).await;
    assert_eq!(live.clock(), stands, "a pause adds nothing");

    live.control.resume().await.expect("goes on");
    assert_eq!(live.state(), SessionState::Recording);
    live.control
        .resume()
        .await
        .expect("going on already goes on");
    ran += seconds(2.0).await;
    let done = live.finish().await;

    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(done.manifest.segments.len(), 2);
    assert_eq!(done.warning, None);
    done.agree_on(ran);
    let gap = done.manifest.segments[1].pts_start.expect("start")
        - done.manifest.segments[0].pts_end.expect("end");
    assert!(
        (1.8..3.5).contains(&gap),
        "the ledger shows the pause: {gap}"
    );
    let left: Vec<_> = std::fs::read_dir(&folder)
        .expect("folder")
        .flatten()
        .filter(|one| one.file_name().to_string_lossy().ends_with(".partial"))
        .collect();
    assert!(left.is_empty(), "nothing is left half written: {left:?}");
}

/// The meter says how loud what is written is: a tone of amplitude 0.4 is 11 dB below
/// full scale, 19 of the 30 above the loudest quiet room. A paused recording is not loud.
#[tokio::test(flavor = "multi_thread")]
async fn a_recording_says_how_loud_it_is_while_it_runs() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let live = Live::start(
        Room::default(),
        params(&place.path().join("s"), format),
        format,
    );
    live.until(SessionState::Recording).await;
    live.until_so("loud", |live| live.control.loudness().now().is_some())
        .await;
    seconds(0.3).await;
    let level = live.control.loudness().now().expect("a level");
    assert!((level - 19.0 / 30.0).abs() < 0.03, "{level}");
    live.control.pause().await.expect("paused");
    assert_eq!(live.control.loudness().now(), None);
    live.control.resume().await.expect("goes on");
    live.until_so("loud again", |live| live.control.loudness().now().is_some())
        .await;
    live.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_recording_stopped_while_paused_finishes_with_what_there_is() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let live = Live::start(
        Room::default(),
        params(&place.path().join("s"), format),
        format,
    );
    live.until(SessionState::Recording).await;
    let ran = seconds(1.0).await;
    live.control.pause().await.expect("paused");
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(done.manifest.segments.len(), 1);
    done.agree_on(ran);
}

/// A segment that is full is followed by the next with nothing lost, and a pause that
/// comes while one is being closed waits for it.
#[tokio::test(flavor = "multi_thread")]
async fn a_rotation_loses_nothing_and_a_pause_in_it_waits() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let mut params = params(&place.path().join("s"), format);
    params.max_segment_seconds = 1;
    let live = Live::start(Room::default(), params, format);
    live.until_so("a second segment", |live| {
        live.kept.lock().expect("kept").machine.segments_closed() == 1
    })
    .await;
    live.control.pause().await.expect("paused");
    let paused_at = live.clock().recorded_ms();
    assert!((900..1_600).contains(&paused_at), "{paused_at}");
    live.control.resume().await.expect("goes on");
    let ran = seconds(2.5).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    let ledger = &done.manifest.segments;
    assert!(ledger.len() >= 4, "{ledger:?}");
    let indexes: Vec<u32> = ledger.iter().map(|one| one.index).collect();
    assert_eq!(indexes, (0..ledger.len() as u32).collect::<Vec<_>>());
    let last = ledger.len() - 1;
    // The last two of one run touch: no sample stands between them.
    assert!(
        (ledger[last].pts_start.expect("start") - ledger[last - 1].pts_end.expect("end")).abs()
            < 0.001
    );
    done.agree_on(paused_at as f64 / 1000.0 + ran);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_microphone_keeps_what_it_heard_and_the_default_one_goes_on() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Room {
        first_breaks_after: Some(100),
        has_second: true,
        ..Room::default()
    };
    let mut params = params(&place.path().join("s"), format);
    params.microphone = Some(MicSelection {
        device_id: Some("first".to_owned()),
        echo_cancellation: false,
    });
    let live = Live::start(room, params, format);
    live.until_so("a warning", |live| live.warning().is_some())
        .await;
    live.until(SessionState::Recording).await;
    let ran = seconds(1.0).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(
        done.warning.as_deref(),
        Some("The microphone was disconnected, recording goes on from Second microphone")
    );
    assert_eq!(done.manifest.segments.len(), 2, "{:?}", done.events);
    done.agree_on(1.0 + ran);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_only_microphone_lost_pauses_the_recording_and_says_why() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Room {
        first_breaks_after: Some(50),
        ..Room::default()
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until_so("a warning", |live| live.warning().is_some())
        .await;
    assert_eq!(live.state(), SessionState::Paused);
    assert_eq!(
        live.warning().as_deref(),
        Some("The microphone was disconnected, the recording is paused")
    );
    assert_eq!(
        live.control.resume().await,
        Err("No microphone is connected".to_owned())
    );
    assert_eq!(live.state(), SessionState::Paused, "still waiting");
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    done.agree_on(0.5);
}

/// Nothing says that a hung microphone is gone, so the silence does.
#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_that_stops_sending_is_opened_again() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Room {
        first_hangs_after: Some(100),
        ..Room::default()
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until_so("a warning", |live| live.warning().is_some())
        .await;
    assert_eq!(live.state(), SessionState::Recording);
    let ran = seconds(1.0).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(
        done.warning.as_deref(),
        Some("The microphone stopped sending sound, recording goes on from First microphone")
    );
    done.agree_on(1.0 + ran);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_with_no_microphone_says_so() {
    struct Silent;
    impl SoundServer for Silent {
        fn here(&self) -> Result<Sound, String> {
            Ok(Sound::default())
        }
        fn microphone(&self, _id: &str) -> Result<gst::Element, String> {
            Err("nothing to open".to_owned())
        }
        fn computer(&self) -> Result<gst::Element, String> {
            Err("nothing to open".to_owned())
        }
    }
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let live = Live::start(Silent, params(&place.path().join("s"), format), format);
    live.until(SessionState::Failed).await;
    assert!(matches!(
        live.kept.lock().expect("kept").events.last(),
        Some(RecordingEvent::Failed { message }) if message == "No microphone is connected"
    ));
    assert_eq!(
        live.control.pause().await,
        Err("This recording has ended".to_owned())
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_computers_sound_is_mixed_into_the_one_track() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let alone = {
        let live = Live::start(
            Room::default(),
            params(&place.path().join("alone"), format),
            format,
        );
        live.until(SessionState::Recording).await;
        seconds(1.0).await;
        live.finish().await
    };
    let mut both = params(&place.path().join("both"), format);
    both.system_audio = true;
    let live = Live::start(Room::default(), both, format);
    live.until(SessionState::Recording).await;
    let ran = seconds(1.0).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    done.agree_on(ran);
    let (alone, both) = (heard(&alone.files()[0]).1, heard(&done.files()[0]).1);
    assert!(both > alone * 1.5, "one tone {alone}, two tones {both}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_machine_without_an_aac_encoder_records_opus() {
    if format_here().is_none() {
        return;
    }
    if gst::ElementFactory::find("opusenc").is_none() {
        eprintln!("SKIPPED, GStreamer has no Opus encoder here");
        return;
    }
    let place = tempfile::tempdir().expect("place");
    let live = Live::start(
        Room::default(),
        params(&place.path().join("s"), Format::Opus),
        Format::Opus,
    );
    live.until(SessionState::Recording).await;
    let mut ran = seconds(1.0).await;
    live.control.pause().await.expect("paused");
    live.control.resume().await.expect("goes on");
    ran += seconds(1.0).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(
        done.manifest
            .segments
            .iter()
            .map(|one| one.file.as_str())
            .collect::<Vec<_>>(),
        ["audio-0000.ogg", "audio-0001.ogg"]
    );
    done.agree_on(ran);
}

/// Whichever AAC encoder a machine has is one a session can be recorded with.
#[tokio::test(flavor = "multi_thread")]
async fn every_aac_encoder_here_records() {
    let Some(Format::Aac(_)) = format_here() else {
        return;
    };
    let place = tempfile::tempdir().expect("place");
    for encoder in super::AAC_ENCODERS {
        if gst::ElementFactory::find(encoder).is_none() {
            eprintln!("SKIPPED, no {encoder} here");
            continue;
        }
        let format = Format::Aac(encoder);
        let live = Live::start(
            Room::default(),
            params(&place.path().join(encoder), format),
            format,
        );
        live.until(SessionState::Recording).await;
        let ran = seconds(0.5).await;
        let done = live.finish().await;
        assert_eq!(done.state, SessionState::Finalized, "{encoder}");
        done.agree_on(ran);
    }
}

/// The process that is killed by the test below; alone it has nothing to do.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by a_killed_recording_is_recovered_as_a_macs_is, as a process of its own"]
async fn records_until_it_is_killed() {
    let (Some(folder), Some(extension)) = (
        std::env::var_os("KEEPER_TEST_RECORD_INTO"),
        std::env::var_os("KEEPER_TEST_RECORD_AS"),
    ) else {
        return;
    };
    let format = match Format::here().expect("the parent asked") {
        _ if extension == "ogg" => Format::Opus,
        format => format,
    };
    let _live = Live::start(Room::default(), params(Path::new(&folder), format), format);
    seconds(60.0).await;
}

/// Record in another process, and kill it `after` its first file appeared.
fn kill_while_recording(folder: &Path, format: Format, after: Duration) {
    let mut child = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args([
            "--exact",
            "recorder_linux::tests::records_until_it_is_killed",
            "--ignored",
        ])
        .env("KEEPER_TEST_RECORD_INTO", folder)
        .env("KEEPER_TEST_RECORD_AS", format.extension())
        .stdout(std::process::Stdio::null())
        .spawn()
        .expect("another process");
    let partial = folder.join(format!("audio-0000.{}.partial", format.extension()));
    let from = Instant::now();
    while !partial.exists() {
        if from.elapsed() > Duration::from_secs(30) {
            let _ = child.kill();
            panic!("the other process never recorded");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(after);
    child.kill().expect("killed");
    child.wait().expect("gone");
    assert!(partial.exists(), "it was killed in the middle of a segment");
}

#[test]
fn a_killed_recording_is_recovered_as_a_macs_is() {
    let Some(format) = format_here() else { return };
    let mut formats = vec![format];
    if format != Format::Opus && gst::ElementFactory::find("opusenc").is_some() {
        formats.push(Format::Opus);
    }
    for format in formats {
        let place = tempfile::tempdir().expect("place");
        let folder = place.path().join("2026/call");
        kill_while_recording(&folder, format, Duration::from_millis(5_000));
        assert_eq!(
            recover_orphaned_sessions(place.path(), &|_| false),
            std::slice::from_ref(&folder)
        );
        let manifest = SessionManifest::load(&folder).expect("manifest");
        assert_eq!(manifest.status, ManifestStatus::Recovered);
        let name = format!("audio-0000.{}", format.extension());
        assert_eq!(manifest.segments.len(), 1, "{format:?}");
        assert_eq!(manifest.segments[0].file, name);
        let (seconds, loud) = heard(&folder.join(&name));
        assert!(
            seconds > 2.5,
            "{format:?}: {seconds} of five seconds were kept"
        );
        assert!(loud > 0.1, "{format:?}: {loud}");
    }
}

#[test]
fn a_recording_killed_before_its_first_sound_was_kept_leaves_no_file() {
    let Some(format @ Format::Aac(_)) = format_here() else {
        return;
    };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("call");
    kill_while_recording(&folder, format, Duration::from_millis(300));
    assert_eq!(
        recover_orphaned_sessions(place.path(), &|_| false),
        std::slice::from_ref(&folder)
    );
    let manifest = SessionManifest::load(&folder).expect("manifest");
    assert!(manifest.segments.is_empty(), "{:?}", manifest.segments);
    let left: Vec<_> = std::fs::read_dir(&folder)
        .expect("folder")
        .flatten()
        .map(|one| one.file_name())
        .collect();
    assert_eq!(left, ["manifest.json"]);
}

/// By hand: this machine's own microphone, and what it plays when
/// `KEEPER_TEST_COMPUTER=1`, ten seconds with a pause of three in the middle, into the
/// folder `KEEPER_TEST_ROOM` names. What it recorded is somebody's room: measure it and
/// delete it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "by hand: records this machine's microphone (KEEPER_TEST_ROOM=<folder>)"]
async fn this_room_by_hand() {
    let Some(place) = std::env::var_os("KEEPER_TEST_ROOM") else {
        return;
    };
    let format = Format::here().expect("a format");
    println!(
        "{format:?}, {:?}",
        super::Pulse.here().expect("a sound server")
    );
    let mut params = params(&PathBuf::from(place), format);
    params.system_audio = std::env::var_os("KEEPER_TEST_COMPUTER").is_some();
    params.microphone = Some(MicSelection {
        device_id: std::env::var("KEEPER_TEST_MICROPHONE").ok(),
        echo_cancellation: false,
    });
    let live = Live::start(super::Pulse, params, format);
    live.until(SessionState::Recording).await;
    for _ in 0..10 {
        seconds(0.5).await;
        println!("level {:?}", live.control.loudness().now());
    }
    live.control.pause().await.expect("paused");
    seconds(3.0).await;
    live.control.resume().await.expect("goes on");
    seconds(5.0).await;
    let done = live.finish().await;
    for event in &done.events {
        println!("{event:?}");
    }
    let (ledger, clock, files) = done.seconds();
    println!("manifest {ledger:.3} s, clock {clock:.3} s, files {files:.3} s");
    for file in done.files() {
        println!("{} {:?} (seconds, loudest)", file.display(), heard(&file));
    }
}
