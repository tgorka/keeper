//! The audio recorder on Linux (epic-journey-places, story 5): the microphone, and
//! the computer's own sound beside it when the person wants it, through GStreamer into
//! the same session folder a Mac's `keeper-rec` writes.
//!
//! **What it writes.** `audio-####.m4a` (AAC), or `audio-####.ogg` (Opus) where no AAC
//! encoder is installed, each under its `.partial` name until it is closed. The movie's
//! index is written with its first fragment, two seconds in, and again with each one
//! after it, so what a crash leaves is what a killed `AVAssetWriter` leaves and the
//! recovery pass needs no rule of its own (`keeper_core::recording`).
//!
//! **A run** is one pipeline: from a start, or a resume, to the pause or the stop that
//! ends it. A pause ends the run and so closes its last segment; going on opens the next
//! run and with it the next segment. Inside a run a segment that reached its size or its
//! length is followed by the next one with no sample lost (`splitmuxsink`).
//!
//! **The sound server** is PulseAudio's protocol, which PipeWire speaks too
//! ([`SoundServer`]). When the microphone goes away the run ends, what it heard is
//! kept, and the next run takes the default microphone; with none left the session is
//! paused, and says why.
//!
//! Every setting of the pipeline is made here; when to pause, where to write and what a
//! segment means to a session are not decided here.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;

use keeper_core::error::{CoreError, RecordingError};
use keeper_core::vm::{
    RecordingCapabilitiesVm, RecordingDeviceVm, RecordingSourcesVm, TccPermission,
};
use keeper_recordings::recording::{
    sync_folder, HeldSession, PartialSegmentOutcome, PartialSegmentRecovery, Recorder,
    RecordingEvent, SessionManifest, SessionParams, Writer as SessionWriter, MIC_SILENT_CODE,
    PARTIAL_SEGMENT_SUFFIX,
};
use tokio::sync::mpsc;

use crate::pause::{Loudness, PauseCommand, PauseRequests};
use crate::silence::{how_long, Hearing, Loss, QuietAlarm, Said, SilenceAlarm};
use crate::writers::{Writer, Writers};

/// Re-exported GStreamer element type so callers implementing [`SoundServer`] in tests
/// do not need a direct `gstreamer` dependency.
pub type GstElement = gst::Element;

/// How long a run may take to hear its first sound before it counts as deaf, and how
/// long a closing run may take to finish its file. One after the other they stay inside
/// the ten seconds a quit waits (`ipc::QUIT_FINALIZE_TIMEOUT`).
const START_WAIT: Duration = Duration::from_secs(4);
const CLOSE_WAIT: Duration = Duration::from_secs(5);

/// How long the sound server may take over a question, and a pipeline over letting go of
/// it. A server that hangs answers neither, and nothing of a session waits for it longer.
const SERVER_WAIT: Duration = Duration::from_secs(2);

/// How often a run is looked at: whether sound still comes, and from the same device.
const WATCH: Duration = Duration::from_secs(1);

/// A microphone that delivers nothing for this long has gone away, whatever the sound
/// server says about it.
const SILENT_FOR: Duration = Duration::from_secs(3);

/// A run that loses its microphone this soon after it was opened for a lost one is not
/// opened a third time: the session waits, paused, for the person. Longer than a silence
/// takes to be noticed, or a machine whose every microphone hangs would never settle.
const HOLDS_AFTER: Duration = Duration::from_secs(10);

/// How often a run says how loud it is, in nanoseconds.
const LEVEL_NANOS: u64 = 100_000_000;

/// How often a fragment is flushed, in milliseconds: what a crash can cost.
const FRAGMENT_MS: u32 = 2_000;

const RATE: i32 = 48_000;
const CHANNELS: i32 = 2;
const AAC_BITS: &str = "128000";
const OPUS_BITS: &str = "96000";

/// The AAC encoders GStreamer may have, the better first.
const AAC_ENCODERS: [&str; 3] = ["fdkaacenc", "avenc_aac", "voaacenc"];

/// The names of the two inputs in a pipeline: an error is attributed by them.
const MICROPHONE: &str = "microphone";
const COMPUTER: &str = "computer";

/// What this machine can write a segment as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// AAC in `.m4a`, by the named encoder.
    Aac(&'static str),
    /// Opus in `.ogg`.
    Opus,
}

impl Format {
    /// The media extension of this session's segments.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Aac(_) => "m4a",
            Self::Opus => "ogg",
        }
    }

    /// What this machine's GStreamer can do, or the sentence that says what it lacks.
    /// Blocks: the first call of a process may build GStreamer's registry.
    pub fn here() -> Result<Self, String> {
        gst::init().map_err(|error| {
            tracing::warn!(target: "keeper::recording", %error, "GStreamer does not start");
            "GStreamer does not start on this computer, and keeper records with it.".to_owned()
        })?;
        let has = |name: &str| gst::ElementFactory::find(name).is_some();
        let needed = [
            "pulsesrc",
            "queue",
            "audioconvert",
            "audioresample",
            "capsfilter",
            "audiomixer",
            "splitmuxsink",
            "filesink",
        ];
        if let Some(missing) = needed.iter().find(|name| !has(name)) {
            return Err(format!(
                "Recording needs GStreamer's base and good plugins, and {missing} is missing."
            ));
        }
        if has("aacparse") && movie_survives_a_crash() {
            if let Some(encoder) = AAC_ENCODERS.iter().find(|name| has(name)) {
                return Ok(Self::Aac(encoder));
            }
        }
        if has("opusenc") && has("opusparse") && has("oggmux") {
            return Ok(Self::Opus);
        }
        Err(
            "GStreamer has no AAC and no Opus encoder here. Install its libav plugin to record."
                .to_owned(),
        )
    }
}

/// Whether `mp4mux` is there and can write its index with the first fragment (GStreamer
/// 1.20). Without that a crash would cost the whole segment, so `.ogg` is used instead.
fn movie_survives_a_crash() -> bool {
    gst::ElementFactory::make("mp4mux")
        .build()
        .is_ok_and(|muxer| muxer.find_property("fragment-mode").is_some())
}

/// A microphone the sound server has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

/// What can be heard on this machine now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sound {
    pub microphones: Vec<Microphone>,
    /// Whether the computer's own sound can be recorded: it plays somewhere.
    pub computer: bool,
}

impl Sound {
    /// The microphone to open: the picked one while it is here, else the default one.
    pub(crate) fn microphone(&self, picked: Option<&str>) -> Option<&Microphone> {
        picked
            .and_then(|id| self.microphones.iter().find(|one| one.id == id))
            .or_else(|| self.microphones.iter().find(|one| one.is_default))
            .or_else(|| self.microphones.first())
    }

    /// Whether there is anything here to record, with the computer's sound if `computer`.
    pub fn can_be_recorded(&self, computer: bool) -> Result<(), String> {
        if self.microphones.is_empty() && !(computer && self.computer) {
            return Err("No microphone is connected".to_owned());
        }
        Ok(())
    }
}

/// The machine's sound as the recorder asks for it. A port so that a run which loses its
/// microphone can be proved on the real pipeline without a hand on a cable.
pub trait SoundServer: Send + Sync + 'static {
    /// What is here now. Blocks for one round trip.
    fn here(&self) -> Result<Sound, String>;
    /// The element that hears the named microphone.
    fn microphone(&self, id: &str) -> Result<gst::Element, String>;
    /// The element that hears what the computer plays.
    fn computer(&self) -> Result<gst::Element, String>;
    /// The device the server has this microphone's element listening to, when it says.
    /// Blocks for one round trip.
    fn listens_to(&self, microphone: &gst::Element) -> Option<String>;
}

/// Run what asks the sound server on the blocking pool, for so long at most: a server
/// that hangs holds the thread that asked it, and that is never one of the runtime's.
pub(crate) async fn within<T: Send + 'static>(
    wait: Duration,
    body: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    tokio::time::timeout(wait, tokio::task::spawn_blocking(body))
        .await
        .ok()?
        .ok()
}

/// What can be heard now, or the sentence that says why nobody knows.
pub async fn sound_here(server: Arc<dyn SoundServer>) -> Result<Sound, String> {
    within(SERVER_WAIT, move || server.here())
        .await
        .unwrap_or_else(|| Err("The sound server does not answer".to_owned()))
}

/// PulseAudio, or PipeWire answering for it.
pub struct Pulse;

impl SoundServer for Pulse {
    fn here(&self) -> Result<Sound, String> {
        const NONE: &str = "No sound server answers. keeper records through PipeWire (with its \
                            PulseAudio service) or PulseAudio.";
        let provider =
            gst::DeviceProviderFactory::by_name("pulsedeviceprovider").ok_or_else(|| {
                "GStreamer's PulseAudio plugin is missing, and keeper hears through it.".to_owned()
            })?;
        provider.start().map_err(|_| NONE.to_owned())?;
        let devices = provider.devices();
        provider.stop();
        let mut sound = Sound::default();
        for device in devices {
            let class = device.device_class();
            if class.starts_with("Audio/Sink") {
                sound.computer = true;
                continue;
            }
            let properties = device.properties();
            let said = |key: &str| {
                properties
                    .as_ref()
                    .and_then(|properties| properties.get::<String>(key).ok())
            };
            // What a loudspeaker plays is listed as a source too; it is no microphone.
            if !class.starts_with("Audio/Source")
                || said("device.class").as_deref() == Some("monitor")
            {
                continue;
            }
            let id = device
                .find_property("internal-name")
                .and_then(|_| device.property::<Option<String>>("internal-name"));
            let Some(id) = id.filter(|id| !id.is_empty() && !id.ends_with(".monitor")) else {
                continue;
            };
            sound.microphones.push(Microphone {
                name: device.display_name().to_string(),
                is_default: properties
                    .as_ref()
                    .and_then(|properties| properties.get::<bool>("is-default").ok())
                    .unwrap_or(false),
                id,
            });
        }
        Ok(sound)
    }

    fn microphone(&self, id: &str) -> Result<gst::Element, String> {
        pulse_source(id)
    }

    fn computer(&self) -> Result<gst::Element, String> {
        // The server's own name for "what the default loudspeaker plays".
        pulse_source("@DEFAULT_MONITOR@")
    }

    fn listens_to(&self, microphone: &gst::Element) -> Option<String> {
        microphone.find_property("current-device")?;
        microphone
            .property::<Option<String>>("current-device")
            .filter(|name| !name.is_empty())
    }
}

/// A tone where a microphone would be, for the end-to-end tests of a debug build
/// (`keeperd/tests/shell_e2e/stop.rs`): the pipeline, the encoder and the files are the
/// real ones, and no microphone of the machine is opened.
#[cfg(debug_assertions)]
pub struct Tone;

#[cfg(debug_assertions)]
impl SoundServer for Tone {
    fn here(&self) -> Result<Sound, String> {
        Ok(Sound {
            microphones: vec![Microphone {
                id: "tone".to_owned(),
                name: "A tone".to_owned(),
                is_default: true,
            }],
            computer: false,
        })
    }

    fn microphone(&self, _id: &str) -> Result<gst::Element, String> {
        if std::env::var("KEEPER_TEST_STALL").is_ok_and(|stalls| stalls == "deaf") {
            return Err("this microphone cannot be opened".to_owned());
        }
        let described = format!(
            "audiotestsrc is-live=true samplesperbuffer=480 volume=0.4 \
             ! capsfilter caps=audio/x-raw,rate={RATE},channels=1"
        );
        gst::parse_bin_from_description(&described, true)
            .map(|bin| bin.upcast())
            .map_err(|error| error.to_string())
    }

    fn computer(&self) -> Result<gst::Element, String> {
        Err("a tone is a microphone alone".to_owned())
    }

    fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
        None
    }
}

fn pulse_source(device: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make("pulsesrc")
        .property("device", device)
        .property("client-name", "keeper")
        .build()
        .map_err(|error| error.to_string())
}

/// Which of a run's inputs something happened to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Heard {
    Microphone,
    Computer,
}

/// What a running pipeline says, in the order it said it.
#[derive(Debug)]
enum Signal {
    /// The first sound reached the encoder.
    Sound,
    /// A segment's file was opened, at this running time.
    Opened { partial: PathBuf, at: f64 },
    /// It was closed, at this running time.
    Closed { partial: PathBuf, at: f64 },
    /// Everything there was is written.
    Ended,
    /// An element failed; an input when it was one.
    Failed {
        input: Option<Heard>,
        message: String,
    },
    /// The latency of the live inputs is another one now.
    Latency,
}

/// Where a run writes and what it hears.
struct Plan {
    folder: PathBuf,
    format: Format,
    /// The index of its first segment.
    first: u32,
    segment_bytes: u64,
    segment_nanos: u64,
    microphone: Option<Microphone>,
    computer: bool,
    /// Whether anybody waits for this run ([`Wanted`]).
    wanted: Arc<Waited>,
}

/// Whether a run that is being opened is still waited for.
#[derive(Debug)]
struct Waited(Mutex<bool>);

impl Waited {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The last thing before a run plays: one that nobody waits for never does, and one
    /// that does is known as a writer from here on. Both are one step, so whoever gives
    /// the wait up either finds the writer or knows that there is none and will be none.
    fn begins(&self, writers: &Writers) -> Option<Writer> {
        let waited = self.lock();
        waited.then(|| writers.begins())
    }
}

/// Says to a run that is still being opened when nobody waits for it any more: the wait
/// was given up, or the person stopped. It may come to life later, when the sound server
/// answers after all, and must not write over the segment of the run that came instead.
struct Wanted(Option<Arc<Waited>>);

impl Wanted {
    fn new() -> (Self, Arc<Waited>) {
        let wanted = Arc::new(Waited(Mutex::new(true)));
        (Self(Some(Arc::clone(&wanted))), wanted)
    }

    /// The run is here and is kept.
    fn keep(mut self) {
        self.0 = None;
    }
}

impl Drop for Wanted {
    fn drop(&mut self) {
        if let Some(wanted) = self.0.take() {
            *wanted.lock() = false;
        }
    }
}

/// One live pipeline. Dropping it stops it, so a recorder that is thrown away leaves no
/// microphone open.
struct Run {
    pipeline: gst::Pipeline,
    /// What writes the files, at the pipeline's end.
    sink: gst::Element,
    signals: mpsc::UnboundedReceiver<Signal>,
    /// Where what each input hears enters the rest of the pipeline.
    entries: Vec<gst::Pad>,
    /// The microphone's element and what it said it was listening to when it began.
    microphone: Option<(Microphone, gst::Element)>,
    /// When a sound was last heard from the microphone, in milliseconds since `epoch`.
    last_heard: Arc<AtomicU64>,
    epoch: Instant,
    /// Whether the pipeline said [`Signal::Ended`].
    ended: bool,
    /// Whether the microphone sends sound or only zeros, and the computer, where it is
    /// recorded.
    voice: Arc<Ear>,
    computer: Option<Arc<Ear>>,
    /// Until it is taken down, which is once.
    writes: Option<Writer>,
}

/// What an input sends, by the clock of its run: written with each buffer, by the thread
/// that brings it, and read once a second.
#[derive(Debug, Default)]
struct Ear(Mutex<Hearing>);

impl Ear {
    /// Every buffer of `pad` goes by this ear, and by nothing slower: a look at its bytes,
    /// which ends at the first that is not zero. Zero is silence in each format a sound
    /// server gives but 8 bits without a sign, which none of them does.
    fn at(self: &Arc<Self>, pad: &gst::Pad, epoch: Instant) {
        let ear = Arc::clone(self);
        pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
            if let Some(gst::PadProbeData::Buffer(buffer)) = &info.data {
                if let Ok(bytes) = buffer.map_readable() {
                    if !bytes.is_empty() {
                        let is_sound = bytes.iter().any(|byte| *byte != 0);
                        // One that does not say how long it is counts as short as they come.
                        let length = buffer
                            .duration()
                            .map_or(Duration::from_millis(10), Duration::from);
                        ear.lock().hear(is_sound, epoch.elapsed(), length);
                    }
                }
            }
            gst::PadProbeReturn::Ok
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Hearing> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// What was sent, on the clock of a session that began `by` before the run.
    fn heard(&self, by: Duration) -> Hearing {
        self.lock().after(by)
    }
}

/// Take a run down, off the runtime: this joins its threads and tells the sound server,
/// and either may hang. What writes the files goes first and by itself, so that a
/// microphone that hangs says nothing of them. `writes` ends only where GStreamer says
/// that this part has stopped; where it does not say so, or never answers, it does not.
fn take_down(pipeline: &gst::Pipeline, sink: &gst::Element, writes: Writer) {
    // Else the pipeline would start it again with itself.
    sink.set_locked_state(true);
    match sink.set_state(gst::State::Null) {
        Ok(gst::StateChangeSuccess::Success) => drop(writes),
        other => {
            tracing::error!(target: "keeper::recording", ?other, "what writes the recording did not stop");
            writes.never_ended();
        }
    }
    let _ = pipeline.set_state(gst::State::Null);
}

impl Drop for Run {
    fn drop(&mut self) {
        let Some(writes) = self.writes.take() else {
            return;
        };
        // Not on the thread that lets go of it, which may be one of the runtime's.
        let (pipeline, sink) = (self.pipeline.clone(), self.sink.clone());
        std::thread::spawn(move || take_down(&pipeline, &sink, writes));
    }
}

impl Run {
    /// Build a run and start it. Blocks while the sound server opens the devices.
    fn open(
        server: &dyn SoundServer,
        plan: &Plan,
        loudness: Loudness,
        writers: &Writers,
    ) -> Result<Self, String> {
        let pipeline = gst::Pipeline::new();
        let (tx, signals) = mpsc::unbounded_channel();
        let epoch = Instant::now();
        let last_heard = Arc::new(AtomicU64::new(0));

        let sink = sink_of(plan)?;
        let encode = encoder_of(plan.format)?;
        add_chain(&pipeline, &encode)?;
        pipeline.add(&sink).map_err(readable)?;
        // Asked for by its template: Ogg's muxer reads a pad's own number as a serial.
        let into = sink
            .request_pad_simple("audio_%u")
            .ok_or("the segment writer takes no sound")?;
        let from = encode
            .last()
            .and_then(|last| last.static_pad("src"))
            .ok_or("the encoder gives no sound")?;
        from.link(&into).map_err(readable)?;
        #[cfg(debug_assertions)]
        a_writer_that_hangs(&into);
        let entry = encode.first().ok_or("there is no encoder")?;

        // The first sound to reach the encoder is when capture began.
        let first_sound = tx.clone();
        entry
            .static_pad("sink")
            .ok_or("the encoder takes no sound")?
            .add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                let _ = first_sound.send(Signal::Sound);
                gst::PadProbeReturn::Remove
            });

        let both = plan.microphone.is_some() && plan.computer;
        let into: gst::Element = if both {
            let mixer = gst::ElementFactory::make("audiomixer")
                .property_from_str("start-time-selection", "first")
                .build()
                .map_err(readable)?;
            pipeline.add(&mixer).map_err(readable)?;
            mixer.link(entry).map_err(readable)?;
            mixer
        } else {
            entry.clone()
        };

        let mut entries = Vec::new();
        let mut microphone = None;
        let voice = Arc::new(Ear::default());
        let mut computer = None;
        if let Some(one) = &plan.microphone {
            let source = server.microphone(&one.id)?;
            entries.push(add_input(&pipeline, MICROPHONE, &source, &into)?);
            let heard = Arc::clone(&last_heard);
            let pad = source
                .static_pad("src")
                .ok_or("the microphone gives no sound")?;
            pad.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                let at = u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX);
                heard.store(at, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
            voice.at(&pad, epoch);
            microphone = Some((one.clone(), source));
        }
        if plan.computer {
            let source = server.computer()?;
            entries.push(add_input(&pipeline, COMPUTER, &source, &into)?);
            let ear = Arc::new(Ear::default());
            // One that shows no pad yet is recorded all the same, and not listened to.
            if let Some(pad) = source.static_pad("src") {
                ear.at(&pad, epoch);
            }
            computer = Some(ear);
        }

        pipeline
            .bus()
            .ok_or("the pipeline has no bus")?
            .set_sync_handler(move |_, message| {
                if let Some(decibels) = loudness_of(message) {
                    loudness.hear(decibels);
                } else if let Some(signal) = read_message(message) {
                    let _ = tx.send(signal);
                }
                gst::BusSyncReply::Drop
            });

        let mut run = Self {
            pipeline,
            sink,
            signals,
            entries,
            microphone,
            last_heard,
            epoch,
            ended: false,
            voice,
            computer,
            writes: None,
        };
        #[cfg(debug_assertions)]
        if std::env::var("KEEPER_TEST_STALL").is_ok_and(|stalls| stalls == "lookup") {
            std::thread::sleep(Duration::from_secs(3));
        }
        let Some(writes) = plan.wanted.begins(writers) else {
            return Err("nobody waits for this run any more".to_owned());
        };
        run.writes = Some(writes);
        if run.pipeline.set_state(gst::State::Playing).is_err() {
            // The state change only says that it failed; the element said why.
            let why =
                std::iter::from_fn(|| run.signals.try_recv().ok()).find_map(
                    |signal| match signal {
                        Signal::Failed { message, .. } => Some(message),
                        _ => None,
                    },
                );
            return Err(why.unwrap_or_else(|| "the sound could not be opened".to_owned()));
        }
        if !*plan.wanted.lock() {
            return Err("nobody waits for this run any more".to_owned());
        }
        Ok(run)
    }

    /// How long the microphone has sent nothing at all. One that sends zeros sends something:
    /// that is [`Session::mind_silence`]'s.
    fn silent_for(&self) -> Duration {
        self.epoch.elapsed().saturating_sub(Duration::from_millis(
            self.last_heard.load(Ordering::Relaxed),
        ))
    }
}

fn readable(error: impl std::fmt::Display) -> String {
    error.to_string()
}

fn make(name: &str) -> Result<gst::Element, String> {
    gst::ElementFactory::make(name)
        .build()
        .map_err(|error| error.to_string())
}

/// One format for everything between the inputs and the encoder.
fn sound_caps() -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("rate", RATE)
        .field("channels", CHANNELS)
        .field("layout", "interleaved")
        .build()
}

/// Add `elements` to the pipeline, linked one into the next.
fn add_chain(pipeline: &gst::Pipeline, elements: &[gst::Element]) -> Result<(), String> {
    pipeline.add_many(elements).map_err(readable)?;
    gst::Element::link_many(elements).map_err(readable)
}

/// An input under its own name: the source, room for ten seconds of it while the disk is
/// busy, and the one format everything after it has. The answer is where the source's
/// sound comes in, which is where a run is ended.
fn add_input(
    pipeline: &gst::Pipeline,
    name: &str,
    source: &gst::Element,
    into: &gst::Element,
) -> Result<gst::Pad, String> {
    let queue = gst::ElementFactory::make("queue")
        .property("max-size-time", 10_000_000_000u64)
        .property("max-size-buffers", 0u32)
        .property("max-size-bytes", 0u32)
        .build()
        .map_err(readable)?;
    let caps = gst::ElementFactory::make("capsfilter")
        .property("caps", sound_caps())
        .build()
        .map_err(readable)?;
    let entry = queue.static_pad("sink").ok_or("a queue takes no sound")?;
    let chain = [
        source.clone(),
        queue,
        make("audioconvert")?,
        make("audioresample")?,
        caps,
    ];
    // A bin of its own, so that whatever fails inside it is known by the input's name.
    let bin = gst::Bin::with_name(name);
    bin.add_many(&chain).map_err(readable)?;
    gst::Element::link_many(&chain).map_err(readable)?;
    let out = chain
        .last()
        .and_then(|last| last.static_pad("src"))
        .ok_or("an input gives no sound")?;
    let ghost = gst::GhostPad::with_target(&out).map_err(readable)?;
    bin.add_pad(&ghost).map_err(readable)?;
    pipeline.add(&bin).map_err(readable)?;
    bin.link(into).map_err(readable)?;
    Ok(entry)
}

/// The encoder and what stands before and after it. The meter hears what is written:
/// both inputs, mixed. A machine without one records all the same, with no level.
fn encoder_of(format: Format) -> Result<Vec<gst::Element>, String> {
    let (encoder, bits, parser) = match format {
        Format::Aac(encoder) => (encoder, AAC_BITS, "aacparse"),
        Format::Opus => ("opusenc", OPUS_BITS, "opusparse"),
    };
    // From text: the encoders do not agree on the width of the number.
    let encoder = gst::ElementFactory::make(encoder)
        .property_from_str("bitrate", bits)
        .build()
        .map_err(readable)?;
    let meter = gst::ElementFactory::make("level")
        .property("interval", LEVEL_NANOS)
        .build()
        .ok();
    let rest = [make("audioconvert")?, encoder, make(parser)?];
    Ok(meter.into_iter().chain(rest).collect())
}

/// The writer of the segments: each under its `.partial` name, each written through to
/// the file at once so that a killed keeper loses a fragment and not a buffer.
fn sink_of(plan: &Plan) -> Result<gst::Element, String> {
    let muxer = match plan.format {
        Format::Aac(_) => gst::ElementFactory::make("mp4mux")
            .property("fragment-duration", FRAGMENT_MS)
            .property_from_str("fragment-mode", "first-moov-then-finalise")
            .build(),
        Format::Opus => gst::ElementFactory::make("oggmux").build(),
    }
    .map_err(readable)?;
    let file = gst::ElementFactory::make("filesink")
        .property_from_str("buffer-mode", "unbuffered")
        .build()
        .map_err(readable)?;
    let sink = gst::ElementFactory::make("splitmuxsink")
        .property("muxer", &muxer)
        .property("sink", &file)
        .property("max-size-bytes", plan.segment_bytes)
        .property("max-size-time", plan.segment_nanos)
        .build()
        .map_err(readable)?;
    let folder = plan.folder.clone();
    let first = plan.first;
    let extension = plan.format.extension();
    let wanted = Arc::clone(&plan.wanted);
    sink.connect("format-location", false, move |values| {
        if !*wanted.lock() {
            return Some("/dev/null".to_value());
        }
        let nth = values.get(1).and_then(|value| value.get::<u32>().ok());
        let index = first + nth.unwrap_or(0);
        let name = format!("audio-{index:04}.{extension}{PARTIAL_SEGMENT_SUFFIX}");
        Some(folder.join(name).to_string_lossy().into_owned().to_value())
    });
    Ok(sink)
}

/// How loud the meter says it is, in decibels below full scale: the louder channel's.
fn loudness_of(message: &gst::Message) -> Option<f64> {
    let said = message.structure()?;
    if said.name() != "level" {
        return None;
    }
    let channels = said.get::<gst::glib::ValueArray>("rms").ok()?;
    channels
        .iter()
        .filter_map(|channel| channel.get::<f64>().ok())
        .reduce(f64::max)
}

/// The few messages a session is told by.
fn read_message(message: &gst::Message) -> Option<Signal> {
    match message.view() {
        gst::MessageView::Eos(_) => Some(Signal::Ended),
        gst::MessageView::Latency(_) => Some(Signal::Latency),
        gst::MessageView::Error(error) => {
            let mut above = message.src().cloned();
            let mut input = None;
            while let Some(object) = above {
                match object.name().as_str() {
                    MICROPHONE => input = Some(Heard::Microphone),
                    COMPUTER => input = Some(Heard::Computer),
                    _ => {}
                }
                above = object.parent();
            }
            tracing::warn!(
                target: "keeper::recording",
                error = %error.error(),
                detail = error.debug().as_deref().unwrap_or(""),
                "the recording pipeline reported an error"
            );
            Some(Signal::Failed {
                input,
                message: error.error().to_string(),
            })
        }
        gst::MessageView::Element(element) => {
            let said = element.structure()?;
            let opened = match said.name().as_str() {
                "splitmuxsink-fragment-opened" => true,
                "splitmuxsink-fragment-closed" => false,
                _ => return None,
            };
            let partial = PathBuf::from(said.get::<String>("location").ok()?);
            let nanos = said
                .get::<Option<gst::ClockTime>>("running-time")
                .ok()
                .flatten()?
                .nseconds();
            let at = Duration::from_nanos(nanos).as_secs_f64();
            Some(if opened {
                Signal::Opened { partial, at }
            } else {
                Signal::Closed { partial, at }
            })
        }
        _ => None,
    }
}

/// The Linux [`Recorder`]: one of these is made for each session, with the requests its
/// session's pause and resume arrive by.
pub struct LinuxAudioRecorder {
    server: Arc<dyn SoundServer>,
    format: Format,
    requests: Mutex<Option<PauseRequests>>,
    loudness: Loudness,
    quiet: QuietAlarm,
    writers: Writers,
}

impl LinuxAudioRecorder {
    pub fn new(
        server: Arc<dyn SoundServer>,
        format: Format,
        requests: PauseRequests,
        loudness: Loudness,
    ) -> Self {
        Self {
            server,
            format,
            requests: Mutex::new(Some(requests)),
            loudness,
            quiet: QuietAlarm::default(),
            writers: Writers::default(),
        }
    }

    /// By `quiet` the person says that they know of a silent microphone.
    pub fn hushed_by(self, quiet: QuietAlarm) -> Self {
        Self { quiet, ..self }
    }

    /// Whoever finishes this recorder's session, or cuts it off, asks these first.
    pub fn writers(&self) -> Writers {
        self.writers.clone()
    }

    fn refused(what: &str) -> CoreError {
        CoreError::Unsupported(format!("keeper records audio only on Linux, no {what}"))
    }
}

impl Recorder for LinuxAudioRecorder {
    fn is_available(&self) -> bool {
        true
    }

    async fn run_session(
        &self,
        params: SessionParams,
        stop: impl std::future::Future<Output = ()> + Send + 'static,
        on_event: Box<dyn FnMut(RecordingEvent) + Send>,
    ) -> Result<(), CoreError> {
        let requests = self
            .requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        let (Some(requests), Some(folder)) = (requests, Path::new(&params.output_path).parent())
        else {
            return Err(CoreError::Recording(RecordingError::SidecarFailed(
                "this recorder has already recorded its session".to_owned(),
            )));
        };
        Session {
            server: Arc::clone(&self.server),
            format: self.format,
            folder: folder.to_path_buf(),
            id: SessionManifest::load(folder)
                .ok()
                .and_then(|manifest| manifest.session_id().map(str::to_owned)),
            segment_bytes: u64::from(params.segment_mb) * 1_000_000,
            segment_nanos: u64::from(params.max_segment_seconds) * 1_000_000_000,
            picked: params.microphone.and_then(|one| one.device_id),
            computer: params.system_audio,
            loudness: self.loudness.clone(),
            quiet: self.quiet.clone(),
            alarm: SilenceAlarm::default(),
            writers: self.writers.clone(),
            wants_computer: params.system_audio,
            tell: on_event,
            began: Instant::now(),
            run_zero: 0.0,
            first_sound: None,
            open: None,
            next: 0,
            closed: 0,
            unresolved: Vec::new(),
            unsaved: None,
            microphone_lost: None,
            computer_lost: None,
        }
        .record(stop, requests)
        .await;
        Ok(())
    }

    async fn get_capabilities(&self) -> Result<RecordingCapabilitiesVm, CoreError> {
        Err(Self::refused("screen"))
    }

    async fn list_sources(&self) -> Result<RecordingSourcesVm, CoreError> {
        let sound = sound_here(Arc::clone(&self.server))
            .await
            .map_err(CoreError::Unsupported)?;
        Ok(RecordingSourcesVm {
            displays: Vec::new(),
            applications: Vec::new(),
            microphones: sound
                .microphones
                .into_iter()
                .map(|one| RecordingDeviceVm {
                    id: one.id,
                    name: one.name,
                    is_default: Some(one.is_default),
                    is_off: None,
                })
                .collect(),
            cameras: Vec::new(),
        })
    }

    async fn request_screen_recording(&self) -> Result<bool, CoreError> {
        Err(Self::refused("screen"))
    }

    /// Nothing asks on Linux: whoever runs keeper may use the microphone.
    async fn request_microphone(&self) -> Result<TccPermission, CoreError> {
        Ok(TccPermission::Granted)
    }

    async fn request_camera(&self) -> Result<TccPermission, CoreError> {
        Err(Self::refused("camera"))
    }
}

/// Why a run ended without anybody asking.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lost {
    /// The microphone is gone from the machine.
    Unplugged,
    /// It is here and says nothing.
    Silent,
    /// What the computer plays can no longer be heard.
    Computer,
    /// The files cannot be written, or something in the middle broke.
    Broken(String),
}

/// One session from its first run to its last file.
struct Session {
    server: Arc<dyn SoundServer>,
    format: Format,
    folder: PathBuf,
    /// The session's identity, as its manifest had it when it began.
    id: Option<String>,
    segment_bytes: u64,
    segment_nanos: u64,
    /// The microphone the person picked; `None`, or a lost one, is the default.
    picked: Option<String>,
    /// Whether the computer's sound is recorded, and whether the person asked for it.
    computer: bool,
    wants_computer: bool,
    loudness: Loudness,
    /// Whether the microphone in use sends only zeros, and how a person says that they know.
    alarm: SilenceAlarm,
    quiet: QuietAlarm,
    writers: Writers,
    tell: Box<dyn FnMut(RecordingEvent) + Send>,
    /// The session's own timeline: every segment's bounds are seconds after this.
    began: Instant,
    /// Where on it the present run's running time zero stands, and until its first
    /// segment is opened, when its first sound came.
    run_zero: f64,
    first_sound: Option<f64>,
    /// The segment being written: its file and where it began.
    open: Option<(PathBuf, f64)>,
    /// The index of the next segment, and how many were kept.
    next: u32,
    closed: u32,
    /// The segments whose files were left under their `.partial` names for
    /// [`Session::end`] to look into: index, and where each began and ended.
    unresolved: Vec<(u32, f64, f64)>,
    /// The last segment that could not be given its name: its sound is on the disk.
    unsaved: Option<String>,
    /// When the last run was opened because a microphone, or the computer's sound, went
    /// away: lost again soon after, that is not worth a third try ([`HOLDS_AFTER`]).
    microphone_lost: Option<Instant>,
    computer_lost: Option<Instant>,
}

impl Session {
    fn tell(&mut self, event: RecordingEvent) {
        if matches!(
            event,
            RecordingEvent::Paused | RecordingEvent::Stopping | RecordingEvent::Failed { .. }
        ) {
            let now = self.began.elapsed();
            self.alarm.pause(now);
            self.tell_silent_so_far(now);
        }
        (self.tell)(event);
    }

    /// Whether the microphone sends sound, and what is to be said of it.
    fn mind_silence(&mut self, run: &Run) {
        let Some((microphone, _)) = &run.microphone else {
            return;
        };
        let now = self.began.elapsed();
        let by = run.epoch.saturating_duration_since(self.began);
        let computer = run.computer.as_ref().map(|ear| ear.heard(by));
        let voice = run.voice.heard(by);
        let said = self
            .alarm
            .look(now, &microphone.id, &voice, computer.as_ref());
        if let Some(said) = said {
            self.tell_silence(said, &microphone.name, computer.is_some());
        }
    }

    /// What the finished recording says of itself: with each word of the alarm, and as the
    /// recording stops or stands.
    fn tell_silent_so_far(&mut self, now: Duration) {
        let seconds = self.alarm.silent_so_far(now).as_secs_f64();
        if seconds > 0.0 {
            (self.tell)(RecordingEvent::SilentSoFar { seconds });
        }
    }

    /// Say it of the microphone called `name`, and of the computer where it is recorded.
    fn tell_silence(&mut self, said: Said, name: &str, is_computer_recorded: bool) {
        let what = |loss| {
            let lost = match loss {
                Loss::Voice => "your voice is missing",
                Loss::Everything if is_computer_recorded => {
                    "and the computer plays none: only silence is being recorded"
                }
                Loss::Everything => "only silence is being recorded",
            };
            // The session keeps the microphone it opened.
            format!(
                "“{name}” sends no sound, {lost}. Look whether it is muted, or stop and start \
                 again with another microphone"
            )
        };
        self.tell_silent_so_far(self.began.elapsed());
        match said {
            Said::Raised(loss) => self.warn(loss.code(), what(loss)),
            Said::Changed { loss, is_known } => {
                let (code, message) = (loss.code(), what(loss));
                tracing::warn!(target: "keeper::recording", code, is_known, "it goes on: {message}");
                self.tell(RecordingEvent::WarningChanged {
                    code: code.to_owned(),
                    message,
                    quiet: is_known,
                });
            }
            Said::Ended { seconds } => {
                let message = format!(
                    "“{name}” sends sound again. Your voice is missing from {}",
                    how_long(seconds)
                );
                tracing::warn!(target: "keeper::recording", "{message}");
                self.tell(RecordingEvent::WarningEnded {
                    code: MIC_SILENT_CODE.to_owned(),
                    message,
                });
            }
        }
    }

    async fn record(
        mut self,
        stop: impl std::future::Future<Output = ()> + Send + 'static,
        mut requests: PauseRequests,
    ) {
        self.tell(RecordingEvent::PreflightStarted);
        tokio::pin!(stop);
        // Every start is raced with the stop: opening devices can take its whole wait.
        let opened = tokio::select! {
            biased;
            // Nothing played, and nothing will: whoever began this session takes it back.
            () = &mut stop => None,
            opened = self.start() => Some(opened),
        };
        let opened = match opened {
            None if !self.writers.any() => return,
            None => Err("Stopped before anything was recorded".to_owned()),
            Some(opened) => opened,
        };
        let mut run = match opened {
            Ok(run) => Some(run),
            Err(message) => return self.over(RecordingEvent::Failed { message }),
        };
        let quiet = self.quiet.clone();
        let mut watch = tokio::time::interval(WATCH);
        watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            let lost = tokio::select! {
                biased;
                () = &mut stop => break,
                Some(command) = requests.recv() => {
                    match command {
                        PauseCommand::Pause(done) => {
                            if let Some(run) = run.take() {
                                self.end(run).await;
                                self.tell(RecordingEvent::Paused);
                            }
                            let _ = done.send(Ok(()));
                        }
                        PauseCommand::Resume(done) => {
                            if run.is_none() {
                                // The person tries again, so everything they asked for is.
                                self.computer = self.wants_computer;
                                (self.microphone_lost, self.computer_lost) = (None, None);
                                let opened = tokio::select! {
                                    biased;
                                    () = &mut stop => break,
                                    opened = self.start() => opened,
                                };
                                match opened {
                                    Ok(opened) => run = Some(opened),
                                    Err(why) => {
                                        let _ = done.send(Err(why));
                                        continue;
                                    }
                                }
                            }
                            let _ = done.send(Ok(()));
                        }
                    }
                    None
                }
                () = quiet.asked() => {
                    if let (Some(run), Some(said)) = (&run, self.alarm.quiet()) {
                        if let Some((microphone, _)) = &run.microphone {
                            self.tell_silence(said, &microphone.name, run.computer.is_some());
                        }
                    }
                    None
                }
                signal = next_signal(&mut run) => self.hear(signal, run.as_mut()).await,
                _ = watch.tick(), if run.is_some() => match run.as_mut() {
                    Some(run) => {
                        self.mind_silence(run);
                        self.look(run).await
                    }
                    None => None,
                },
            };
            let Some(lost) = lost else {
                continue;
            };
            if let Some(ended) = run.take() {
                self.end(ended).await;
            }
            let next = tokio::select! {
                biased;
                () = &mut stop, if !matches!(lost, Lost::Broken(_)) => break,
                next = self.go_on(lost.clone()) => next,
            };
            match next {
                Ok(next) => run = next,
                Err(message) => return self.over(RecordingEvent::Failed { message }),
            }
        }
        // A stop is a pause nobody comes back from: what was heard is closed first, so
        // the last segment is in the ledger with its bounds like every other one.
        if let Some(run) = run.take() {
            self.end(run).await;
            self.tell(RecordingEvent::Paused);
        }
        self.tell(RecordingEvent::Stopping);
        self.look_into_the_left();
        if self.closed > 0 {
            self.over(RecordingEvent::Finalized);
        } else {
            let message = match self.unsaved.take() {
                Some(name) => format!(
                    "{name} could not be saved, what was recorded is in \
                     {name}{PARTIAL_SEGMENT_SUFFIX}"
                ),
                None => "Nothing was recorded: no sound came in".to_owned(),
            };
            self.over(RecordingEvent::Failed { message });
        }
    }

    /// The last word of the session. Whoever hears it finishes the manifest, and must not
    /// where files were left: the next start of keeper looks into them, and only into a
    /// session that is not finished.
    fn over(&mut self, last: RecordingEvent) {
        if self.writers.any() || !self.unresolved.is_empty() {
            tracing::warn!(target: "keeper::recording", "a file of this recording may still be written; the next start of keeper finishes it");
            self.writers.leave();
            if let (RecordingEvent::Finalized, Some(name)) = (&last, self.unsaved.take()) {
                self.warn(
                    "segmentLost",
                    format!("{name} is not finished yet, keeper does that when it starts next"),
                );
            }
        }
        self.tell(last);
    }

    /// Open the next run and wait until it hears something, falling back to the default
    /// microphone when the picked one is gone, and to the microphone alone when the
    /// computer's sound cannot be opened.
    async fn start(&mut self) -> Result<Run, String> {
        let sound = sound_here(Arc::clone(&self.server)).await?;
        sound.can_be_recorded(self.computer)?;
        let microphone = sound.microphone(self.picked.as_deref()).cloned();
        let gone = self.picked.is_some()
            && self.picked.as_deref() != microphone.as_ref().map(|one| one.id.as_str());
        if gone {
            self.picked = None;
        }
        let mut computer = self.computer && sound.computer;
        let mut run = self.open(microphone.clone(), computer).await;
        if run.is_err() && computer && microphone.is_some() {
            computer = false;
            run = self.open(microphone.clone(), false).await;
        }
        let run = run?;
        self.tell(RecordingEvent::CaptureStarted);
        // Said once capture runs: a warning belongs to a session that records.
        if let (true, Some(one)) = (gone, &microphone) {
            self.warn(
                "micMissing",
                format!(
                    "The chosen microphone is not here, recording from {}",
                    one.name
                ),
            );
        }
        if microphone.is_none() {
            self.warn(
                "micMissing",
                "No microphone is connected, recording the computer's sound alone".to_owned(),
            );
        }
        if self.computer && !computer {
            self.computer = false;
            self.warn(
                "systemAudioLost",
                "The computer's sound cannot be recorded, only the microphone is".to_owned(),
            );
        }
        Ok(run)
    }

    async fn open(
        &mut self,
        microphone: Option<Microphone>,
        computer: bool,
    ) -> Result<Run, String> {
        let server = Arc::clone(&self.server);
        let (waits, wanted) = Wanted::new();
        let plan = Plan {
            folder: self.folder.clone(),
            format: self.format,
            first: self.next,
            segment_bytes: self.segment_bytes,
            segment_nanos: self.segment_nanos,
            microphone,
            computer,
            wanted,
        };
        let loudness = self.loudness.clone();
        let deadline = tokio::time::Instant::now() + START_WAIT;
        let writers = self.writers.clone();
        let mut run = within(START_WAIT, move || {
            Run::open(server.as_ref(), &plan, loudness, &writers)
        })
        .await
        .ok_or("The sound server does not answer")??;
        loop {
            let signal = tokio::time::timeout_at(deadline, run.signals.recv()).await;
            match signal {
                Ok(Some(Signal::Sound)) => {
                    self.first_sound = Some(self.began.elapsed().as_secs_f64());
                    waits.keep();
                    return Ok(run);
                }
                Ok(Some(Signal::Failed { message, .. })) => {
                    discard(run).await;
                    return Err(message);
                }
                Ok(Some(Signal::Latency)) => {
                    let _ = run.pipeline.recalculate_latency();
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => {
                    discard(run).await;
                    return Err("The microphone gives no sound".to_owned());
                }
            }
        }
    }

    /// Fold one signal in; the answer is why the run cannot go on, when it cannot.
    async fn hear(&mut self, signal: Signal, run: Option<&mut Run>) -> Option<Lost> {
        match signal {
            Signal::Sound => None,
            Signal::Latency => {
                if let Some(run) = run {
                    let _ = run.pipeline.recalculate_latency();
                }
                None
            }
            Signal::Opened { partial, at } => {
                self.opened(partial, at);
                None
            }
            Signal::Closed { partial, at } => {
                let began = self.open.take().map_or(at, |(_, began)| began);
                // The run goes on after this close, so it was a rotation: the machine
                // walks Rotating and back around the closed segment.
                self.tell(RecordingEvent::SegmentRotating);
                self.keep(partial, began, at).await;
                self.tell(RecordingEvent::CaptureStarted);
                None
            }
            Signal::Ended => {
                if let Some(run) = run {
                    run.ended = true;
                }
                Some(Lost::Unplugged)
            }
            Signal::Failed { input, message } => Some(match input {
                Some(Heard::Microphone) => Lost::Unplugged,
                Some(Heard::Computer) => Lost::Computer,
                None => Lost::Broken(message),
            }),
        }
    }

    /// The watch's look at a run: PipeWire moves a stream whose microphone was unplugged
    /// onto another one without a word, so what it listens to is asked, not waited for. A
    /// server that does not say sends no sound either.
    async fn look(&mut self, run: &mut Run) -> Option<Lost> {
        let (listened, source) = run.microphone.as_ref()?;
        if run.silent_for() > SILENT_FOR {
            return Some(Lost::Silent);
        }
        let (server, source) = (Arc::clone(&self.server), source.clone());
        let Some(now) = within(SERVER_WAIT, move || server.listens_to(&source)).await else {
            return Some(Lost::Silent);
        };
        let now = now?;
        if now == listened.id {
            return None;
        }
        let here = sound_here(Arc::clone(&self.server)).await.ok()?;
        if here.microphones.iter().any(|one| one.id == listened.id) {
            // The person moved the stream in the sound settings: that is their choice.
            if let (Some(moved), Some((listened, _))) = (
                here.microphones.iter().find(|one| one.id == now),
                run.microphone.as_mut(),
            ) {
                *listened = moved.clone();
            }
            return None;
        }
        Some(Lost::Unplugged)
    }

    /// After a loss: the next run, or `None` when the session waits, paused, for the
    /// person. An error is a session that cannot go on at all.
    async fn go_on(&mut self, lost: Lost) -> Result<Option<Run>, String> {
        if let Lost::Broken(message) = lost {
            return Err(message);
        }
        self.tell(RecordingEvent::Paused);
        let what = match lost {
            Lost::Silent => "The microphone stopped sending sound",
            Lost::Computer => "The computer's sound went away",
            _ => "The microphone was disconnected",
        };
        let before = match lost {
            Lost::Computer => self.computer_lost.replace(Instant::now()),
            _ => self.microphone_lost.replace(Instant::now()),
        };
        let again = before.is_some_and(|at| at.elapsed() < HOLDS_AFTER);
        if lost != Lost::Computer {
            self.picked = None;
        } else if again {
            // What the computer plays comes and goes. The microphone is not to blame.
            self.computer = false;
        }
        let code = match lost {
            Lost::Silent => "micStalled",
            Lost::Computer => "systemAudioLost",
            _ => "micLost",
        };
        let next = if again && lost != Lost::Computer {
            Err("it was lost again at once".to_owned())
        } else {
            self.start().await
        };
        match next {
            Ok(run) => {
                let alone = if lost == Lost::Computer && !self.computer {
                    " alone"
                } else {
                    ""
                };
                let message = match &run.microphone {
                    Some((one, _)) => format!("{what}, recording goes on from {}{alone}", one.name),
                    None => format!("{what}, recording goes on"),
                };
                self.warn(code, message);
                // Counted from when it was heard again, not from when it was looked for.
                match lost {
                    Lost::Computer => self.computer_lost = Some(Instant::now()),
                    _ => self.microphone_lost = Some(Instant::now()),
                }
                Ok(Some(run))
            }
            Err(reason) => {
                tracing::warn!(target: "keeper::recording", %reason, "recording waits for a microphone");
                self.warn(code, format!("{what}, the recording is paused"));
                Ok(None)
            }
        }
    }

    fn warn(&mut self, code: &str, message: String) {
        tracing::warn!(target: "keeper::recording", code, "recording warning: {message}");
        self.tell(RecordingEvent::Warning {
            code: code.to_owned(),
            message,
        });
    }

    /// End a run so that everything it heard is in closed files, waiting for its end.
    async fn end(&mut self, mut run: Run) {
        let deadline = tokio::time::Instant::now() + CLOSE_WAIT;
        let over = self.began.elapsed();
        if !run.ended {
            // Said to what comes after the inputs, not to them: a microphone whose sound
            // server hangs would not pass it on, and the last seconds would be lost.
            let entries = std::mem::take(&mut run.entries);
            within(SERVER_WAIT, move || {
                for entry in entries {
                    entry.send_event(gst::event::Eos::new());
                }
            })
            .await;
        }
        // Each closed segment is told only once the next word of the pipeline is
        // known: one followed by another was a rotation, the last one was the end.
        let mut last: Option<(PathBuf, f64, f64)> = None;
        loop {
            let signal = if run.ended {
                // Everything was said before the end was.
                run.signals.try_recv().ok()
            } else {
                match tokio::time::timeout_at(deadline, run.signals.recv()).await {
                    Ok(signal) => signal,
                    Err(_) => {
                        tracing::warn!(target: "keeper::recording", "a run did not end in time");
                        None
                    }
                }
            };
            match signal {
                None => break,
                Some(Signal::Ended) => run.ended = true,
                Some(Signal::Closed { partial, at }) => {
                    let began = self.open.take().map_or(at, |(_, began)| began);
                    if let Some((partial, began, at)) = last.replace((partial, began, at)) {
                        self.tell(RecordingEvent::SegmentRotating);
                        self.keep(partial, began, at).await;
                        self.tell(RecordingEvent::CaptureStarted);
                    }
                }
                Some(Signal::Opened { partial, at }) => self.opened(partial, at),
                // A lost microphone fails and then ends; the files are what matter now.
                Some(Signal::Failed { message, .. }) => {
                    tracing::debug!(target: "keeper::recording", %message, "while a run ended");
                }
                Some(Signal::Sound | Signal::Latency) => {}
            }
        }
        discard(run).await;
        self.loudness.hush();
        // A segment that was opened and never closed ended when the run was over, not
        // when its close was given up.
        if let Some((partial, began)) = self.open.take() {
            self.leave(&partial, began, over);
        }
        if let Some((partial, began, at)) = last {
            if self.unresolved.is_empty() && !self.writers.any() {
                return self.keep(partial, began, at).await;
            }
            // One of those that are looked into together, and told in their order.
            self.unresolved
                .extend(index_of(&partial).map(|index| (index, began, at)));
        }
        self.look_into_the_left();
    }

    /// What is left half written is what a crash would have left: the crash's own rule
    /// looks into every such file and keeps it or drops it. Not while anything may still
    /// write into one of them: then they stay as they are, and are looked into when this
    /// session ends the next time, or by the next start of keeper.
    fn look_into_the_left(&mut self) {
        if self.unresolved.is_empty() {
            return;
        }
        if self.writers.any() {
            if let Some((index, ..)) = self.unresolved.last() {
                self.unsaved = Some(format!("audio-{index:04}.{}", self.format.extension()));
            }
            return;
        }
        let ends = std::mem::take(&mut self.unresolved);
        let mut resolved = match self.resolve_partials() {
            Ok(resolved) => resolved,
            Err(error) => {
                tracing::error!(target: "keeper::recording", %error, "the session's folder does not list");
                if let Some((index, ..)) = ends.last() {
                    self.unsaved = Some(format!("audio-{index:04}.{}", self.format.extension()));
                }
                // Looked into again when this session ends the next time, or by keeper.
                self.unresolved = ends;
                return;
            }
        };
        resolved.sort_by_key(|one| one.index);
        for one in resolved {
            let bounds = ends.iter().find(|(index, ..)| *index == one.index);
            let Some((index, began, at)) = bounds else {
                continue;
            };
            let name = format!("audio-{index:04}.{}", self.format.extension());
            match one.outcome {
                PartialSegmentOutcome::Finalized => {
                    self.closed_segment(*index, &self.folder.join(name), *began, *at);
                }
                PartialSegmentOutcome::Kept | PartialSegmentOutcome::Open => {
                    self.unsaved = Some(name);
                }
                PartialSegmentOutcome::Discarded => {}
            }
        }
    }

    /// Settle what is left in this session's own folder, whatever lies there by now.
    fn resolve_partials(&self) -> std::io::Result<Vec<PartialSegmentRecovery>> {
        HeldSession::open(
            &self.folder,
            self.id.as_deref(),
            &SessionWriter::IsDone(None),
        )
        .map_err(|why| std::io::Error::other(format!("the session's folder: {why:?}")))?
        .resolve_partials()
    }

    /// Leave a segment's file for [`Self::end`] to look into: it was written to until
    /// `over`, on the session's timeline.
    fn leave(&mut self, partial: &Path, began: f64, over: Duration) {
        if let Some(index) = index_of(partial) {
            let ended = over.as_secs_f64() - self.run_zero;
            self.unresolved.push((index, began, ended.max(began)));
        }
    }

    fn opened(&mut self, partial: PathBuf, at: f64) {
        if let Some(index) = index_of(&partial) {
            self.next = index + 1;
        }
        if let Some(sound) = self.first_sound.take() {
            self.run_zero = sound - at;
        }
        self.open = Some((partial, at));
    }

    /// Give a finished segment its own name and tell the session. A segment said to end
    /// where it began is left as it is: that is how a write that failed is closed too, and
    /// what was recorded until then is in the file.
    async fn keep(&mut self, partial: PathBuf, began: f64, ended: f64) {
        let Some(index) = index_of(&partial) else {
            return;
        };
        if ended <= began {
            self.leave(&partial, began, self.began.elapsed());
            return;
        }
        let name = partial.to_string_lossy();
        let finished = PathBuf::from(name.strip_suffix(PARTIAL_SEGMENT_SUFFIX).unwrap_or(&name));
        let target = finished.clone();
        let writes = self.writers.begins();
        let landed = tokio::task::spawn_blocking(move || {
            let _writes = writes;
            #[cfg(test)]
            tests::a_slow_disk();
            // On the disk, not on its way there: a pause promises that.
            std::fs::File::open(&partial)?.sync_all()?;
            std::fs::rename(&partial, &target)?;
            target.parent().map_or(Ok(()), sync_folder)
        })
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        match landed {
            Ok(()) => self.closed_segment(index, &finished, began, ended),
            Err(error) => {
                tracing::error!(target: "keeper::recording", %error, index, "a segment could not be finished");
                let name = finished
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default();
                self.warn(
                    "segmentLost",
                    format!(
                        "{name} could not be saved, it is kept as {name}{PARTIAL_SEGMENT_SUFFIX}"
                    ),
                );
                self.unsaved = Some(name);
            }
        }
    }

    fn closed_segment(&mut self, index: u32, path: &Path, began: f64, ended: f64) {
        self.closed += 1;
        self.tell(RecordingEvent::SegmentClosed {
            index,
            path: Some(path.to_string_lossy().into_owned()),
            bytes: std::fs::metadata(path).ok().map(|metadata| metadata.len()),
            track: Some("audio".to_owned()),
            pts_start: Some(self.run_zero + began),
            pts_end: Some(self.run_zero + ended),
        });
    }
}

/// The next word of a run, or never while there is none.
async fn next_signal(run: &mut Option<Run>) -> Signal {
    match run {
        // The sender lives in the pipeline's bus, so a closed channel is a dead one.
        Some(run) => run.signals.recv().await.unwrap_or(Signal::Ended),
        None => std::future::pending().await,
    }
}

/// Stop a run off the runtime and wait for it, as long as a sound server that answers
/// takes: one that hangs is let go of, and the thread that waits for it with it.
///
/// Whether what wrote the files has ended is not this function's to say: it may do so
/// later, and [`Writers`] knows it then.
async fn discard(mut run: Run) {
    let Some(writes) = run.writes.take() else {
        return;
    };
    let (pipeline, sink) = (run.pipeline.clone(), run.sink.clone());
    let stopped = within(SERVER_WAIT, move || take_down(&pipeline, &sink, writes)).await;
    if stopped.is_none() {
        tracing::warn!(target: "keeper::recording", "the sound server does not let go of a run");
    }
}

/// A debug build's seam: what writes the files hangs once this many buffers of sound
/// reached it, until this is set back to never. `KEEPER_TEST_STALL=writes` asks for it
/// too, after about four seconds of sound and for good.
#[cfg(debug_assertions)]
static WRITER_HANGS_AFTER: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(NEVER);
#[cfg(debug_assertions)]
const NEVER: u32 = u32::MAX;

/// The thread that hangs holds the writer's own lock, as one does that waits for a disk:
/// neither the end of the stream nor a stop gets past it.
#[cfg(debug_assertions)]
fn a_writer_that_hangs(into: &gst::Pad) {
    if std::env::var("KEEPER_TEST_STALL").is_ok_and(|stalls| stalls == "writes") {
        WRITER_HANGS_AFTER.store(210, Ordering::SeqCst);
    }
    if WRITER_HANGS_AFTER.load(Ordering::SeqCst) == NEVER {
        return;
    }
    let came = std::sync::atomic::AtomicU32::new(0);
    into.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
        let came = came.fetch_add(1, Ordering::SeqCst);
        while came >= WRITER_HANGS_AFTER.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(20));
        }
        gst::PadProbeReturn::Ok
    });
}

/// `7` for `audio-0007.m4a.partial`.
fn index_of(partial: &Path) -> Option<u32> {
    let name = partial.file_name()?.to_str()?;
    let stem = name.split('.').next()?;
    keeper_recordings::recording::segment_index_from_stem(stem)
}

#[cfg(test)]
#[path = "recorder_linux_tests.rs"]
mod tests;
