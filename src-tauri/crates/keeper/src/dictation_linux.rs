//! The microphone of one dictation on Linux (story 2.7, CV/AD-14): what a person says is
//! heard natively, as keeper's own recordings are ([`crate::recorder_linux`]), because
//! keeper's web view opens no media devices there. The sound stays in this process's memory
//! as 16 kHz mono 16-bit PCM, for a minute at most, and is let go with the dictation: it
//! reaches no file and no log.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;

use crate::recorder_linux::{within, Pulse, SoundServer};

/// The most one dictation holds: a minute, as `companion.transcribe` takes it.
const MOST_BYTES: usize = keeper_companion_api::SPEECH_MAX_PCM16_BYTES;
/// How long the microphone may take to give its first sound.
const FIRST_SOUND: Duration = Duration::from_secs(4);
/// How long one step may hold the person up: opening, with its first sound, or closing.
const OPEN_WAIT: Duration = Duration::from_secs(8);
const CLOSE_WAIT: Duration = Duration::from_secs(2);

const NO_MICROPHONE: &str = "No microphone was found on this device — connect one and try again.";
const DOES_NOT_ANSWER: &str =
    "The microphone does not answer — check that it is connected and try again.";
const NOT_LISTENING: &str = "keeper is not listening any more — start again.";
const ELSEWHERE: &str = "keeper is already listening in another window.";

type Heard = Arc<Mutex<Vec<u8>>>;

/// An open microphone. Dropping it lets the microphone go.
struct Microphone {
    pipeline: gst::Pipeline,
    heard: Heard,
}

impl Drop for Microphone {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl Microphone {
    /// Open the default microphone and wait for its first sound. Blocks.
    fn open(server: &dyn SoundServer) -> Result<Self, String> {
        gst::init().map_err(|_| "GStreamer does not start on this computer.".to_owned())?;
        let sound = server.here()?;
        let id = &sound.microphone(None).ok_or(NO_MICROPHONE)?.id;
        let make = |name: &str| {
            gst::ElementFactory::make(name)
                .build()
                .map_err(|_| format!("Dictation needs GStreamer's {name}, which is missing."))
        };
        let source = server.microphone(id)?;
        let caps = gst::ElementFactory::make("capsfilter")
            .property(
                "caps",
                gst::Caps::builder("audio/x-raw")
                    .field("format", "S16LE")
                    .field("rate", 16_000_i32)
                    .field("channels", 1_i32)
                    .field("layout", "interleaved")
                    .build(),
            )
            .build()
            .map_err(|error| error.to_string())?;
        let sink = gst::ElementFactory::make("fakesink")
            .property("sync", false)
            .property("signal-handoffs", true)
            .build()
            .map_err(|error| error.to_string())?;

        let heard = Heard::default();
        let (tell, told) = std::sync::mpsc::channel::<Result<(), String>>();
        let into = Arc::clone(&heard);
        let first = tell.clone();
        sink.connect("handoff", false, move |values| {
            let buffer = values.get(1)?.get::<gst::Buffer>().ok()?;
            let bytes = buffer.map_readable().ok()?;
            let mut heard = into.lock().unwrap_or_else(PoisonError::into_inner);
            if heard.is_empty() {
                let _ = first.send(Ok(()));
            }
            let room = MOST_BYTES.saturating_sub(heard.len());
            heard.extend_from_slice(&bytes[..bytes.len().min(room)]);
            None
        });

        let pipeline = gst::Pipeline::new();
        let chain = [
            source,
            make("queue")?,
            make("audioconvert")?,
            make("audioresample")?,
            caps,
            sink,
        ];
        pipeline
            .add_many(&chain)
            .and_then(|()| gst::Element::link_many(&chain))
            .map_err(|error| error.to_string())?;
        pipeline
            .bus()
            .ok_or("the pipeline has no bus")?
            .set_sync_handler(move |_, message| {
                if let gst::MessageView::Error(error) = message.view() {
                    let _ = tell.send(Err(error.error().to_string()));
                }
                gst::BusSyncReply::Drop
            });
        let opened = Self { pipeline, heard };
        let playing = opened.pipeline.set_state(gst::State::Playing).is_ok();
        // Without a state change the element has said why already, or never will.
        let wait = if playing { FIRST_SOUND } else { Duration::ZERO };
        match told.recv_timeout(wait) {
            Ok(Ok(())) => Ok(opened),
            Ok(Err(why)) => Err(format!("The microphone could not be opened: {why}")),
            Err(_) => Err(DOES_NOT_ANSWER.to_owned()),
        }
    }

    /// Let the microphone go, then give what it heard. Blocks.
    fn close(self) -> Vec<u8> {
        let _ = self.pipeline.set_state(gst::State::Null);
        std::mem::take(&mut self.heard.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

struct Active {
    id: u64,
    window: String,
    microphone: Microphone,
}

/// keeper's one dictation: at most one microphone is open at a time.
#[derive(Default)]
pub(crate) struct Dictation {
    active: Mutex<Option<Active>>,
    /// Counts starts and cancellations: a microphone that opened for a start nobody waits
    /// for any more is let go at once.
    turn: AtomicU64,
}

impl Dictation {
    fn active(&self) -> std::sync::MutexGuard<'_, Option<Active>> {
        self.active.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open the microphone for `window`, in place of one the same window left open.
    pub(crate) async fn start(
        self: Arc<Self>,
        window: String,
        server: Arc<dyn SoundServer>,
    ) -> Result<u64, String> {
        {
            let mut active = self.active();
            if active.as_ref().is_some_and(|one| one.window != window) {
                return Err(ELSEWHERE.to_owned());
            }
            let_go(active.take());
        }
        let id = self.turn.fetch_add(1, Ordering::SeqCst) + 1;
        // The blocking part stores what it opened, or drops it: also when nobody waits here.
        within(OPEN_WAIT, move || {
            let microphone = Microphone::open(server.as_ref())?;
            let mut active = self.active();
            if self.turn.load(Ordering::SeqCst) != id {
                return Err(NOT_LISTENING.to_owned());
            }
            let_go(active.replace(Active {
                id,
                window,
                microphone,
            }));
            Ok(id)
        })
        .await
        .unwrap_or_else(|| Err(DOES_NOT_ANSWER.to_owned()))
    }

    /// End dictation `id`: the microphone is let go before its sound is given.
    pub(crate) async fn stop(&self, id: u64) -> Result<Vec<u8>, String> {
        let taken = self.active().take_if(|one| one.id == id);
        let taken = taken.ok_or_else(|| NOT_LISTENING.to_owned())?;
        within(CLOSE_WAIT, move || taken.microphone.close())
            .await
            .ok_or_else(|| DOES_NOT_ANSWER.to_owned())
    }

    /// Give up dictation `id` and what it heard.
    pub(crate) fn cancel(&self, id: u64) {
        let taken = self.active().take_if(|one| one.id == id);
        let_go(taken);
    }

    /// `window` went away or out of sight: nothing listens for it any longer, nor will a
    /// microphone that is still opening.
    pub(crate) fn window_gone(&self, window: &str) {
        let taken = {
            let mut active = self.active();
            if active.as_ref().is_some_and(|one| one.window != window) {
                return;
            }
            self.turn.fetch_add(1, Ordering::SeqCst);
            active.take()
        };
        let_go(taken);
    }
}

/// Close on a thread of its own: a sound server that hangs holds up no window.
fn let_go(taken: Option<Active>) {
    if let Some(one) = taken {
        std::thread::spawn(move || drop(one));
    }
}

/// The process's dictation, and the machine's sound.
pub(crate) fn dictation() -> &'static Arc<Dictation> {
    static ONE: std::sync::OnceLock<Arc<Dictation>> = std::sync::OnceLock::new();
    ONE.get_or_init(Arc::default)
}

pub(crate) fn machine() -> Arc<dyn SoundServer> {
    Arc::new(Pulse)
}

#[cfg(test)]
#[path = "dictation_linux_tests.rs"]
mod tests;
