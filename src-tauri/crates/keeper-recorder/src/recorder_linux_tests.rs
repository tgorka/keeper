//! The recorder on the real pipeline, encoders and files. Only the sound server is a
//! stand-in: a tone where a microphone would be, which can be pulled out. A machine
//! without GStreamer's plugins skips these and says so.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use keeper_recordings::recording::{
    recover_orphaned_sessions, Asked, CaptureTarget, Locks, ManifestStatus, MicSelection, Recorder,
    RecordingClock, RecordingEvent, RecordingSession, SegmentEntry, SessionDevices,
    SessionManifest, SessionParams, SessionState,
};
use tokio::sync::oneshot;

use super::{Format, LinuxAudioRecorder, Microphone, Sound, SoundServer};
use crate::pause::{Loudness, PauseControl};
use crate::silence::QuietAlarm;

/// A room with tones in it. `first` breaks after so many buffers of ten milliseconds,
/// and is then gone from the list, as an unplugged microphone is.
#[derive(Default)]
struct Room {
    first_breaks_after: Option<i32>,
    /// Buffers it gives before it says nothing at all, still in the list: a device that
    /// hangs. Opened again it works.
    first_hangs_after: Option<u32>,
    /// The same, and its own thread hangs in it, as one does whose sound server hangs.
    first_sticks_after: Option<u32>,
    has_second: bool,
    /// While it is set, the microphone sends nothing but zeros, as a muted one does.
    is_muted: Option<Arc<AtomicBool>>,
    /// The computer plays nothing: its monitor sends zeros.
    computer_is_quiet: bool,
    opened: AtomicU32,
}

/// A tone that is all zeros while `is_muted`.
fn muted_tone(is_muted: &Arc<AtomicBool>) -> Result<gst::Element, String> {
    let element = tone("! identity name=mutes")?;
    let is_muted = Arc::clone(is_muted);
    element
        .downcast_ref::<gst::Bin>()
        .and_then(|bin| bin.by_name("mutes"))
        .and_then(|mutes| mutes.static_pad("src"))
        .ok_or("no pad")?
        .add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &mut info.data {
                if is_muted.load(Ordering::SeqCst) {
                    let mut bytes = buffer.make_mut().map_writable().expect("bytes");
                    bytes.fill(0);
                }
            }
            gst::PadProbeReturn::Ok
        });
    Ok(element)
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

/// A tone that stops coming after `buffers`, with no error and no end; its thread hangs
/// for so long too.
fn hanging_tone(buffers: u32, sticks: Duration) -> Result<gst::Element, String> {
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
                std::thread::sleep(sticks);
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
                // A device by its name, and no program that takes the noise out.
                id: match self.is_muted {
                    Some(_) => "alsa_input.first".to_owned(),
                    None => "first".to_owned(),
                },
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
        if let Some(is_muted) = &self.is_muted {
            return muted_tone(is_muted);
        }
        if let (false, Some(buffers)) = (opened_before, self.first_sticks_after) {
            return hanging_tone(buffers, Duration::from_secs(10));
        }
        match (id, self.first_breaks_after, self.first_hangs_after) {
            ("first", Some(buffers), _) => tone(&format!("! identity error-after={buffers}")),
            ("first", _, Some(buffers)) if !opened_before => hanging_tone(buffers, Duration::ZERO),
            _ => tone(""),
        }
    }

    /// Another pitch than the microphone's, so the two can never cancel out.
    fn computer(&self) -> Result<gst::Element, String> {
        if self.computer_is_quiet {
            return muted_tone(&Arc::new(AtomicBool::new(true)));
        }
        tone_at(997, "")
    }

    fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
        None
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
    writers: crate::writers::Writers,
    control: PauseControl,
    quiet: QuietAlarm,
    stop: Option<oneshot::Sender<()>>,
    kept: Arc<Mutex<Kept>>,
    driver: tokio::task::JoinHandle<()>,
}

fn now_ms() -> u64 {
    crate::error::epoch_ms_now()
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
        let quiet = QuietAlarm::default();
        let recorder = LinuxAudioRecorder::new(Arc::new(room), format, requests, loudness)
            .hushed_by(quiet.clone());
        let writers = recorder.writers();
        let driver = tokio::spawn(async move {
            recorder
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
            writers,
            control,
            quiet,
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

    /// Until the recorder has said it so many times.
    async fn until_said(&self, what: &str, times: usize, is_it: fn(&RecordingEvent) -> bool) {
        self.until_so(what, |live| {
            let kept = live.kept.lock().expect("kept");
            kept.events.iter().filter(|event| is_it(event)).count() >= times
        })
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

/// A microphone that is muted, and the switch that unmutes it.
fn muted_room() -> (Room, Arc<AtomicBool>) {
    let is_muted = Arc::new(AtomicBool::new(true));
    let room = Room {
        is_muted: Some(Arc::clone(&is_muted)),
        ..Room::default()
    };
    (room, is_muted)
}

/// The answer of the recorder to a person who knows.
fn is_known(event: &RecordingEvent) -> bool {
    matches!(event, RecordingEvent::WarningChanged { quiet: true, .. })
}

fn is_alarm(event: &RecordingEvent) -> bool {
    matches!(event, RecordingEvent::Warning { .. })
}

fn is_over(event: &RecordingEvent) -> bool {
    matches!(event, RecordingEvent::WarningEnded { .. })
}

/// What the recorder counted at last.
fn silent_seconds(events: &[RecordingEvent]) -> f64 {
    let said = events.iter().rev().find_map(|event| match event {
        RecordingEvent::SilentSoFar { seconds } => Some(*seconds),
        _ => None,
    });
    said.expect("a count")
}

/// A muted microphone sends zeros without an end, and no sound server says that it is one.
/// The person is told after three seconds, by what is lost: their voice, or every sound.
/// A person who then speaks is told that they are heard.
#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_that_sends_only_zeros_is_said_out_loud() {
    let Some(format) = format_here() else { return };
    let heard = |computer, computer_is_quiet| async move {
        let place = tempfile::tempdir().expect("place");
        let (room, is_muted) = muted_room();
        let room = Room {
            computer_is_quiet,
            ..room
        };
        let mut params = params(&place.path().join("s"), format);
        params.system_audio = computer;
        let from = Instant::now();
        let live = Live::start(room, params, format);
        live.until_said("an alarm", 1, is_alarm).await;
        assert!(from.elapsed() >= crate::silence::FROM_THE_START);
        assert_eq!(live.state(), SessionState::Recording, "it records on");
        // The person knows, and the recorder says that it heard them.
        live.quiet.ask();
        live.until_said("an answer", 1, is_known).await;
        is_muted.store(false, Ordering::SeqCst);
        live.until_said("an end", 1, is_over).await;
        let done = live.finish().await;
        assert_eq!(done.state, SessionState::Finalized);
        let silent = silent_seconds(&done.events);
        assert!((3.0..15.0).contains(&silent), "{silent}");
        let said = done.events.iter().filter_map(|event| match event {
            RecordingEvent::Warning { code, .. } => Some(code.clone()),
            RecordingEvent::WarningEnded { code, .. } => Some(format!("{code} ended")),
            _ => None,
        });
        said.collect::<Vec<_>>()
    };
    let (alone, beside, both) =
        tokio::join!(heard(false, false), heard(true, false), heard(true, true));
    assert_eq!(alone, ["nothingHeard", "micSilent ended"]);
    assert_eq!(beside, ["micSilent", "micSilent ended"]);
    assert_eq!(both, ["nothingHeard", "micSilent ended"]);
}

/// Nothing is heard in a pause, so what the person said of the silence holds after it: it is
/// shown again, once it is three seconds of the new run, and nobody is called.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_person_knows_of_a_silence_holds_over_a_pause() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let (room, is_muted) = muted_room();
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until_said("an alarm", 1, is_alarm).await;
    live.quiet.ask();
    live.until_said("an answer", 1, is_known).await;
    live.control.pause().await.expect("paused");
    let before = silent_seconds(&live.kept.lock().expect("kept").events);
    assert!((3.0..15.0).contains(&before), "{before}");
    seconds(2.0).await;
    live.control.resume().await.expect("goes on");
    let from = Instant::now();
    live.until_said("the same", 2, is_known).await;
    // Its microphone may have been open for a moment before this was answered.
    assert!(
        from.elapsed() >= Duration::from_millis(2_500),
        "{:?}",
        from.elapsed()
    );
    is_muted.store(false, Ordering::SeqCst);
    live.until_said("an end", 1, is_over).await;
    let done = live.finish().await;
    assert_eq!(done.events.iter().filter(|one| is_alarm(one)).count(), 1);
    let silent = silent_seconds(&done.events) - before;
    assert!((3.0..15.0).contains(&silent), "without the pause: {silent}");
}

/// And one whose thread hangs passes nothing on, not even the end: what it gave until then
/// is less than a fragment, so it is in the file only because the file was finished.
#[tokio::test(flavor = "multi_thread")]
async fn what_a_stuck_microphone_gave_is_kept() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Room {
        first_sticks_after: Some(100),
        ..Room::default()
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until_so("a warning", |live| live.warning().is_some())
        .await;
    let ran = seconds(1.0).await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(done.manifest.segments.len(), 2, "{:?}", done.events);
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
        fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
            None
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

/// This machine's own format, and Opus where it can be written too.
fn formats_here() -> Vec<Format> {
    let mut formats = Vec::from_iter(format_here());
    if matches!(formats[..], [Format::Aac(_)]) && gst::ElementFactory::find("opusenc").is_some() {
        formats.push(Format::Opus);
    }
    formats
}

/// Where a test process that was started by another one records into, and as what; `None`
/// in a run of every ignored test, where nobody asked.
fn asked_by_a_parent() -> Option<(PathBuf, Format)> {
    let folder = PathBuf::from(std::env::var_os("KEEPER_TEST_RECORD_INTO")?);
    let extension = std::env::var_os("KEEPER_TEST_RECORD_AS")?;
    let format = match Format::here().expect("the parent asked") {
        _ if extension == "ogg" => Format::Opus,
        format => format,
    };
    Some((folder, format))
}

/// The process that is killed by the test below; alone it has nothing to do.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by a_killed_recording_is_recovered_as_a_macs_is, as a process of its own"]
async fn records_until_it_is_killed() {
    let Some((folder, format)) = asked_by_a_parent() else {
        return;
    };
    let _live = Live::start(Room::default(), params(&folder, format), format);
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

/// The sessions a next start finishes.
fn recovered(base: &Path) -> Vec<PathBuf> {
    let asked = Asked {
        locks: &Locks::within(base.join("locks")),
        records: &|_| false,
        outlives: false,
        device: None,
    };
    recover_orphaned_sessions(base, asked).finished
}

#[test]
fn a_killed_recording_is_recovered_as_a_macs_is() {
    for format in formats_here() {
        let place = tempfile::tempdir().expect("place");
        let folder = place.path().join("2026/call");
        kill_while_recording(&folder, format, Duration::from_millis(5_000));
        assert_eq!(recovered(place.path()), std::slice::from_ref(&folder));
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
    assert_eq!(recovered(place.path()), std::slice::from_ref(&folder));
    let manifest = SessionManifest::load(&folder).expect("manifest");
    assert!(manifest.segments.is_empty(), "{:?}", manifest.segments);
    let left: Vec<_> = std::fs::read_dir(&folder)
        .expect("folder")
        .flatten()
        .map(|one| one.file_name())
        .collect();
    assert_eq!(left, ["manifest.json"]);
}

/// A good microphone; what the computer plays breaks 0.6 s after each time it is opened.
struct Flapping;

impl SoundServer for Flapping {
    fn here(&self) -> Result<Sound, String> {
        Room::default().here()
    }

    fn microphone(&self, _id: &str) -> Result<gst::Element, String> {
        tone("")
    }

    fn computer(&self) -> Result<gst::Element, String> {
        tone_at(997, "! identity error-after=60")
    }

    fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
        None
    }
}

/// The computer's sound comes and goes: it is given up, and the microphone, which never
/// failed, is not paused for it. Going on after a pause asks for both again.
#[tokio::test(flavor = "multi_thread")]
async fn a_good_microphone_outlives_the_computers_sound() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let mut params = params(&place.path().join("s"), format);
    params.system_audio = true;
    let live = Live::start(Flapping, params, format);
    let alone = "The computer's sound went away, recording goes on from First microphone alone";
    live.until_so("on the microphone alone", |live| {
        live.warning().as_deref() == Some(alone)
    })
    .await;
    seconds(1.5).await;
    assert_eq!(live.state(), SessionState::Recording);
    assert_eq!(live.warning().as_deref(), Some(alone));
    live.control.pause().await.expect("paused");
    live.control.resume().await.expect("goes on");
    live.until_so("the computer's sound lost again", |live| {
        live.warning().is_some_and(|said| !said.ends_with("alone"))
    })
    .await;
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
    let (ledger, clock, _) = done.seconds();
    assert!((ledger - clock).abs() < 0.02, "{ledger} and {clock}");
}

/// A sound server that hangs: every question after the first is answered too late, and so
/// is what it is asked of a microphone that it still sends from.
struct Hanging {
    asked: AtomicU32,
    /// How many questions are answered at once, and how long the others take.
    answers: u32,
    takes: Duration,
    /// What the first microphone does after its tone began.
    microphone: &'static str,
}

impl SoundServer for Hanging {
    fn here(&self) -> Result<Sound, String> {
        if self.asked.fetch_add(1, Ordering::SeqCst) >= self.answers {
            std::thread::sleep(self.takes);
        }
        Room::default().here()
    }

    fn microphone(&self, _id: &str) -> Result<gst::Element, String> {
        tone(self.microphone)
    }

    fn computer(&self) -> Result<gst::Element, String> {
        tone_at(997, "")
    }

    fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
        std::thread::sleep(self.takes);
        Some("first".to_owned())
    }
}

/// On a runtime of one worker, everything else in keeper stands still when that one waits
/// for the sound server.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_sound_server_that_hangs_does_not_hold_the_runtime() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Hanging {
        asked: AtomicU32::new(0),
        answers: u32::MAX,
        takes: Duration::from_secs(5),
        microphone: "",
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until(SessionState::Recording).await;
    let longest = Arc::new(AtomicU64::new(0));
    let beat = tokio::spawn({
        let longest = Arc::clone(&longest);
        async move {
            loop {
                let from = Instant::now();
                tokio::time::sleep(Duration::from_millis(20)).await;
                let took = u64::try_from(from.elapsed().as_millis()).unwrap_or(u64::MAX);
                longest.fetch_max(took, Ordering::Relaxed);
            }
        }
    });
    live.until_so("a warning", |live| live.warning().is_some())
        .await;
    beat.abort();
    let longest = longest.load(Ordering::Relaxed);
    assert!(longest < 1_500, "the runtime stood still for {longest} ms");
    assert_eq!(
        live.warning().as_deref(),
        Some("The microphone stopped sending sound, recording goes on from First microphone")
    );
    let done = live.finish().await;
    assert_eq!(done.state, SessionState::Finalized);
}

/// The microphone fails, and the next one is looked for on a server that does not answer:
/// a stop is heard at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_heard_while_the_next_microphone_is_looked_for() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Hanging {
        asked: AtomicU32::new(0),
        answers: 1,
        takes: Duration::from_millis(1_900),
        microphone: "! identity error-after=50",
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until(SessionState::Paused).await;
    let from = Instant::now();
    let done = live.finish().await;
    let took = from.elapsed();
    assert!(took < Duration::from_millis(1_000), "{took:?}");
    assert_eq!(done.state, SessionState::Finalized);
    assert_eq!(done.manifest.segments.len(), 1);
}

/// The same before anything was recorded at all, and while a person goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_stop_is_heard_while_the_first_microphone_is_opened() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("s");
    let room = Hanging {
        asked: AtomicU32::new(0),
        answers: 0,
        takes: Duration::from_millis(1_900),
        microphone: "",
    };
    let live = Live::start(room, params(&folder, format), format);
    live.until(SessionState::Preflight).await;
    let from = Instant::now();
    let done = live.finish().await;
    let took = from.elapsed();
    assert!(took < Duration::from_millis(1_000), "{took:?}");
    // It never began, so it says nothing of an end: whoever began it takes it back.
    assert_eq!(done.events, [RecordingEvent::PreflightStarted]);
    seconds(2.0).await;
    let names = std::fs::read_dir(&folder).expect("folder").flatten();
    let names: Vec<_> = names.map(|one| one.file_name()).collect();
    assert_eq!(names, ["manifest.json"], "the microphone came later");

    let room = Hanging {
        asked: AtomicU32::new(0),
        answers: 1,
        takes: Duration::from_millis(1_900),
        microphone: "",
    };
    let live = Live::start(room, params(&place.path().join("t"), format), format);
    live.until(SessionState::Recording).await;
    live.control.pause().await.expect("paused");
    let control = live.control.clone();
    let goes_on = tokio::spawn(async move { control.resume().await });
    seconds(0.2).await;
    let from = Instant::now();
    live.finish().await;
    let took = from.elapsed();
    assert!(took < Duration::from_millis(1_000), "{took:?}");
    assert_eq!(
        goes_on.await.expect("answered"),
        Err("This recording has ended".to_owned())
    );
}

/// A microphone that opens and never gives a sound: a start does not wait for it for ever,
/// and says so.
#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_that_gives_no_sound_does_not_hold_a_start() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("s");
    let room = Hanging {
        asked: AtomicU32::new(0),
        answers: u32::MAX,
        takes: Duration::ZERO,
        microphone: "! valve drop=true",
    };
    let from = Instant::now();
    let mut live = Live::start(room, params(&folder, format), format);
    // It ends by itself: nobody stops it.
    let ended = tokio::time::timeout(Duration::from_secs(12), &mut live.driver).await;
    ended.expect("in its time").expect("ran");
    assert!(
        from.elapsed() >= Duration::from_secs(3),
        "it was waited for"
    );
    let events = live.kept.lock().expect("kept").events.clone();
    assert_eq!(
        events,
        [
            RecordingEvent::PreflightStarted,
            RecordingEvent::Failed {
                message: "The microphone gives no sound".to_owned()
            }
        ]
    );
}

/// A run whose opening took too long comes to life after the next one began: it has no
/// file of this session to write into.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_nobody_waits_for_writes_into_no_segment() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let (waits, wanted) = super::Wanted::new();
    drop(waits);
    let plan = super::Plan {
        folder: place.path().to_path_buf(),
        format,
        first: 0,
        segment_bytes: 500_000_000,
        segment_nanos: 0,
        microphone: Some(Microphone {
            id: "first".to_owned(),
            name: "First microphone".to_owned(),
            is_default: true,
        }),
        computer: false,
        wanted: Arc::clone(&wanted),
    };
    let writers = crate::writers::Writers::default();
    let opened = super::Run::open(&Room::default(), &plan, Loudness::default(), &writers);
    assert!(opened.is_err());
    assert!(!writers.any(), "it never played");
    seconds(0.5).await;
    let left: Vec<_> = std::fs::read_dir(place.path())
        .expect("folder")
        .flatten()
        .map(|one| one.file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// How long [`a_slow_disk`] holds a segment before it takes its name, in milliseconds.
static HELD_MS: AtomicU64 = AtomicU64::new(0);

pub(super) fn a_slow_disk() {
    std::thread::sleep(Duration::from_millis(HELD_MS.load(Ordering::SeqCst)));
}

/// What of a folder a later start has to find as it was left.
fn bytes_in(folder: &Path) -> Vec<(String, Vec<u8>)> {
    let mut found: Vec<_> = std::fs::read_dir(folder)
        .expect("folder")
        .flatten()
        .map(|one| {
            let name = one.file_name().to_string_lossy().into_owned();
            (name, std::fs::read(one.path()).expect("file"))
        })
        .collect();
    found.sort();
    found
}

/// The writer of the files hangs: the end of the stream never comes out of it, and no
/// stop gets into it. An ordinary stop leaves its file and says so, while the file is
/// too short to be played and would be removed as empty.
#[tokio::test(flavor = "multi_thread")]
async fn an_ordinary_stop_leaves_a_file_whose_writer_does_not_stop() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("s");
    super::WRITER_HANGS_AFTER.store(20, Ordering::SeqCst);
    let mut live = Live::start(Room::default(), params(&folder, format), format);
    live.until(SessionState::Recording).await;
    seconds(1.0).await;
    let before = bytes_in(&folder);
    let partial = format!("audio-0000.{}.partial", format.extension());
    let begun = |(name, bytes): &&(String, Vec<u8>)| *name == partial && !bytes.is_empty();
    assert!(before.iter().any(|one| begun(&one)), "{:?}", before.len());
    let _ = live.stop.take().expect("one stop").send(());
    let ended = tokio::time::timeout(Duration::from_secs(10), &mut live.driver).await;
    ended
        .expect("within the time of a stop")
        .expect("the driver ends");
    assert_eq!(live.state(), SessionState::Failed);
    assert!(live.writers.any() && !live.writers.are_through());
    assert_eq!(bytes_in(&folder), before, "nobody touched a thing");
    // Else this test's own runtime would wait for it.
    super::WRITER_HANGS_AFTER.store(super::NEVER, Ordering::SeqCst);
    let ended = tokio::time::timeout(Duration::from_secs(10), live.writers.ended()).await;
    ended.expect("known once it does end");
    assert!(
        !live.writers.are_through(),
        "and the files stay as they were left"
    );
}

/// A microphone that hangs says nothing of the files: what writes them is stopped by
/// itself, and the session is finished as ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_recording_is_let_go_of_with_its_writer() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let room = Room {
        // Its thread hangs for ten seconds after the first one of sound.
        first_sticks_after: Some(100),
        ..Room::default()
    };
    let live = Live::start(room, params(&place.path().join("s"), format), format);
    live.until(SessionState::Recording).await;
    seconds(1.5).await;
    live.driver.abort();
    assert!(live.driver.await.expect_err("cut off").is_cancelled());
    tokio::time::timeout(Duration::from_secs(5), live.writers.ended())
        .await
        .expect("the files are let go of long before the microphone is");
}

/// And one that is cut off while a segment is on its way to its name: the rename comes
/// after the task's end, and is waited for.
#[tokio::test(flavor = "multi_thread")]
async fn a_cut_off_recording_is_let_go_of_only_with_its_last_rename() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("s");
    let mut live = Live::start(Room::default(), params(&folder, format), format);
    live.until(SessionState::Recording).await;
    seconds(1.0).await;
    HELD_MS.store(3_000, Ordering::SeqCst);
    let _ = live.stop.take().expect("one stop").send(());
    // The pipeline is down well within this, and the segment waits.
    seconds(1.5).await;
    live.driver.abort();
    let _ = live.driver.await;
    let named = folder.join(format!("audio-0000.{}", format.extension()));
    assert!(!named.exists(), "not yet");
    assert!(live.writers.any());
    tokio::time::timeout(Duration::from_secs(10), live.writers.ended())
        .await
        .expect("renamed");
    assert!(named.is_file(), "nothing moves the file after this");
}

/// The segment is written and cannot take its own name: something else has it. What was
/// recorded is there, and what is said names the file.
#[tokio::test(flavor = "multi_thread")]
async fn a_recording_that_cannot_be_named_says_where_it_is() {
    let Some(format) = format_here() else { return };
    let place = tempfile::tempdir().expect("place");
    let folder = place.path().join("s");
    let live = Live::start(Room::default(), params(&folder, format), format);
    live.until(SessionState::Recording).await;
    let name = format!("audio-0000.{}", format.extension());
    std::fs::create_dir_all(folder.join(&name).join("x")).expect("in the way");
    seconds(3.0).await;
    let done = live.finish().await;
    assert!(
        matches!(
            done.events.last(),
            Some(RecordingEvent::Failed { message }) if *message == format!(
                "{name} could not be saved, what was recorded is in {name}.partial"
            )
        ),
        "{:?}",
        done.events.last()
    );
    assert_eq!(
        done.warning,
        Some(format!(
            "{name} could not be saved, it is kept as {name}.partial"
        ))
    );
    let kept = place.path().join(&name);
    std::fs::copy(folder.join(format!("{name}.partial")), &kept).expect("it is there");
    assert!(heard(&kept).0 > 2.5, "{:?}", heard(&kept));
}

/// A process of its own whose files may hold 64 KiB, about four seconds: every write after
/// that fails, as on a disk that is full. Run by the test below; by hand on a real one, a
/// tmpfs of that size.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "run by what_was_recorded_survives_a_write_that_fails, with a limit on its files"]
async fn records_onto_a_full_disk() {
    let Some((folder, format)) = asked_by_a_parent() else {
        return;
    };
    let live = Live::start(Room::default(), params(&folder, format), format);
    live.until_so("over", |live| {
        matches!(
            live.state(),
            SessionState::Failed | SessionState::Finalized | SessionState::Paused
        )
    })
    .await;
    let done = live.finish().await;
    let what = format!("{format:?}: {:?}", done.events);
    println!("{what}");
    assert_eq!(done.state, SessionState::Failed, "{what}");
    let first = done.manifest.segments.first().expect("what was recorded");
    assert_eq!(first.index, 0, "{what}");
    let (held, loud) = heard(&done.files()[0]);
    assert!(held > 1.5 && loud > 0.1, "{held} s, {loud}, {what}");
    // What was not flushed yet is lost, a fragment at most.
    let written = first.pts_end.expect("end") - first.pts_start.expect("start");
    assert!((written - held).abs() < 2.5, "{written} and {held}, {what}");
    let (ledger, clock, _) = done.seconds();
    assert!(
        (ledger - clock).abs() < 0.02,
        "{ledger} and {clock}, {what}"
    );
}

/// A write that fails is reported as a segment that ends where it began. It holds what was
/// recorded until then, and is kept by the rule a crash's is.
#[test]
fn what_was_recorded_survives_a_write_that_fails() {
    for format in formats_here() {
        let place = tempfile::tempdir().expect("place");
        // `trap` leaves the signal ignored in what is run, so the write fails with an error.
        let done = std::process::Command::new("bash")
            .args(["-c", "trap '' XFSZ; ulimit -f 64; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe().expect("this test"))
            .args([
                "--exact",
                "recorder_linux::tests::records_onto_a_full_disk",
                "--ignored",
            ])
            .env("KEEPER_TEST_RECORD_INTO", place.path().join("s"))
            .env("KEEPER_TEST_RECORD_AS", format.extension())
            .output()
            .expect("another process");
        assert!(
            done.status.success(),
            "{}{}",
            String::from_utf8_lossy(&done.stdout),
            String::from_utf8_lossy(&done.stderr)
        );
    }
}

/// By hand, against the sound server `PULSE_SERVER` names (this machine's when it names
/// none): `KEEPER_TEST_STEPS`, separated by `;`, are `wait <seconds>`, `pause`, `resume`
/// and `sh <command>`; without them ten seconds with a pause of three in the middle. It
/// records into the folder `KEEPER_TEST_ROOM` names, the computer's sound too with
/// `KEEPER_TEST_COMPUTER=1`, from `KEEPER_TEST_MICROPHONE`. What it recorded is somebody's
/// room: measure it and delete it.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "by hand: records this machine's microphone (KEEPER_TEST_ROOM=<folder>)"]
async fn this_room_by_hand() {
    let Some(place) = std::env::var_os("KEEPER_TEST_ROOM") else {
        return;
    };
    let steps = std::env::var("KEEPER_TEST_STEPS")
        .unwrap_or_else(|_| "wait 5; pause; wait 3; resume; wait 5".to_owned());
    let format = Format::here().expect("a format");
    println!("{format:?}, {:?}", super::Pulse.here());
    let mut params = params(&PathBuf::from(place), format);
    params.system_audio = std::env::var_os("KEEPER_TEST_COMPUTER").is_some();
    params.microphone = Some(MicSelection {
        device_id: std::env::var("KEEPER_TEST_MICROPHONE").ok(),
        echo_cancellation: false,
    });
    let zero = Instant::now();
    let live = Live::start(super::Pulse, params, format);
    let told = std::cell::Cell::new(0);
    let say = |live: &Live, what: &str| {
        let kept = live.kept.lock().expect("kept");
        for event in &kept.events[told.replace(kept.events.len())..] {
            println!("         {event:?}");
        }
        println!(
            "[{:6.2}] {what}: {:?} {:?} level {:?}",
            zero.elapsed().as_secs_f64(),
            kept.machine.state(),
            kept.clock,
            live.control.loudness().now()
        );
    };
    live.until_so("begun", |live| {
        !matches!(live.state(), SessionState::Idle | SessionState::Preflight)
    })
    .await;
    say(&live, "begun");
    for step in steps.split(';').map(str::trim) {
        let (verb, rest) = step.split_once(' ').unwrap_or((step, ""));
        match verb {
            "wait" => {
                seconds(rest.parse().expect("seconds")).await;
            }
            "sh" => {
                let done = std::process::Command::new("sh").args(["-c", rest]).status();
                println!("         {done:?}");
            }
            "pause" => println!("         {:?}", live.control.pause().await),
            "resume" => println!("         {:?}", live.control.resume().await),
            other => panic!("{other} is no step"),
        }
        say(&live, step);
    }
    let from = Instant::now();
    let done = live.finish().await;
    println!(
        "stopped after {:?}: {:?} {:?}, {:?}",
        from.elapsed(),
        done.state,
        done.warning,
        done.clock
    );
    for one in &done.manifest.segments {
        let file = done.manifest.folder().join(&one.file);
        println!("{one:?} {:?} (seconds, loudest)", heard(&file));
    }
}
