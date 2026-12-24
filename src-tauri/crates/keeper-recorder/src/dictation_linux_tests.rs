//! Dictation on the real pipeline; only the sound server is a stand-in, with a tone where a
//! microphone would be. A machine without GStreamer's plugins skips these and says so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;

use super::{Dictation, ELSEWHERE, NOT_LISTENING, NO_MICROPHONE};
use crate::recorder_linux::{Microphone, Sound, SoundServer};

/// A room whose microphone is `chain`; it notes when that is let go.
struct Room {
    chain: &'static str,
    here: bool,
    slow: Duration,
    gone: Arc<AtomicBool>,
}

impl Room {
    fn with(chain: &'static str) -> Self {
        Self {
            chain,
            here: true,
            slow: Duration::ZERO,
            gone: Arc::default(),
        }
    }
}

const TONE: &str = "audiotestsrc is-live=true samplesperbuffer=480 volume=0.4 ! \
                    capsfilter caps=audio/x-raw,rate=48000,channels=2";
/// As fast as it can: minutes of sound in a moment.
const FAST: &str = "audiotestsrc samplesperbuffer=48000 ! \
                    capsfilter caps=audio/x-raw,rate=48000,channels=1";

impl SoundServer for Room {
    fn here(&self) -> Result<Sound, String> {
        std::thread::sleep(self.slow);
        let one = Microphone {
            id: "one".to_owned(),
            name: "One".to_owned(),
            is_default: true,
        };
        Ok(Sound {
            microphones: self.here.then_some(one).into_iter().collect(),
            computer: false,
        })
    }

    fn microphone(&self, _id: &str) -> Result<gst::Element, String> {
        let bin =
            gst::parse_bin_from_description(self.chain, true).map_err(|error| error.to_string())?;
        let gone = Arc::clone(&self.gone);
        // The element is freed with its pipeline, once that has let it go.
        bin.add_weak_ref_notify(move || gone.store(true, Ordering::SeqCst));
        Ok(bin.upcast())
    }

    fn computer(&self) -> Result<gst::Element, String> {
        Err("not asked for".to_owned())
    }

    fn listens_to(&self, _microphone: &gst::Element) -> Option<String> {
        None
    }
}

fn can() -> bool {
    let can = gst::init().is_ok()
        && ["audiotestsrc", "audioconvert", "audioresample"]
            .iter()
            .all(|name| gst::ElementFactory::find(name).is_some());
    if !can {
        eprintln!("skipped: GStreamer's base plugins are not here");
    }
    can
}

async fn until(flag: &AtomicBool) {
    for _ in 0..500 {
        if flag.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the microphone was not let go");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dictation_gives_16khz_mono_and_lets_the_microphone_go() {
    if !can() {
        return;
    }
    let room = Room::with(TONE);
    let gone = Arc::clone(&room.gone);
    let one = Arc::new(Dictation::default());
    let id = Arc::clone(&one)
        .start("main".to_owned(), Arc::new(room))
        .await
        .expect("opens");
    assert!(!gone.load(Ordering::SeqCst));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let pcm = one.stop(id).await.expect("sound");
    until(&gone).await;
    // Half a second is 16,000 bytes; a busy machine may give more or less, never 48 kHz.
    assert!(pcm.len() > 3_200 && pcm.len() < 60_000, "{}", pcm.len());
    assert_eq!(pcm.len() % 2, 0);
    let loudest = pcm
        .as_chunks::<2>()
        .0
        .iter()
        .map(|two| i16::from_le_bytes(*two).unsigned_abs())
        .max();
    assert!(loudest > Some(5_000), "a tone, not silence: {loudest:?}");
    assert_eq!(one.stop(id).await, Err(NOT_LISTENING.to_owned()));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_minute_is_kept_and_nothing_beyond_it() {
    if !can() {
        return;
    }
    let one = Arc::new(Dictation::default());
    let id = Arc::clone(&one)
        .start("main".to_owned(), Arc::new(Room::with(FAST)))
        .await
        .expect("opens");
    for _ in 0..500 {
        let full = one.active().as_ref().is_some_and(|active| {
            active.microphone.heard.lock().expect("heard").len() >= super::MOST_BYTES
        });
        if full {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let pcm = one.stop(id).await.expect("sound");
    assert_eq!(pcm.len(), super::MOST_BYTES);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_or_losing_the_window_lets_the_microphone_go() {
    if !can() {
        return;
    }
    for cancel in [true, false] {
        let room = Room::with(TONE);
        let gone = Arc::clone(&room.gone);
        let one = Arc::new(Dictation::default());
        let id = Arc::clone(&one)
            .start("main".to_owned(), Arc::new(room))
            .await
            .expect("opens");
        one.window_gone("another");
        assert!(one.active().is_some());
        if cancel {
            one.cancel(id);
        } else {
            one.window_gone("main");
        }
        until(&gone).await;
        assert_eq!(one.stop(id).await, Err(NOT_LISTENING.to_owned()));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_microphone_that_opens_too_late_is_let_go() {
    if !can() {
        return;
    }
    let mut room = Room::with(TONE);
    room.slow = Duration::from_millis(300);
    let gone = Arc::clone(&room.gone);
    let one = Arc::new(Dictation::default());
    let opening = tokio::spawn(Arc::clone(&one).start("main".to_owned(), Arc::new(room)));
    tokio::time::sleep(Duration::from_millis(100)).await;
    one.window_gone("main");
    assert_eq!(
        opening.await.expect("joined"),
        Err(NOT_LISTENING.to_owned())
    );
    until(&gone).await;
    assert!(one.active().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn one_window_listens_at_a_time_and_no_microphone_is_said() {
    if !can() {
        return;
    }
    let one = Arc::new(Dictation::default());
    let mut none = Room::with(TONE);
    none.here = false;
    assert_eq!(
        Arc::clone(&one)
            .start("main".to_owned(), Arc::new(none))
            .await,
        Err(NO_MICROPHONE.to_owned())
    );
    let first = Room::with(TONE);
    let gone = Arc::clone(&first.gone);
    let id = Arc::clone(&one)
        .start("main".to_owned(), Arc::new(first))
        .await
        .expect("opens");
    assert_eq!(
        Arc::clone(&one)
            .start("another".to_owned(), Arc::new(Room::with(TONE)))
            .await,
        Err(ELSEWHERE.to_owned())
    );
    // The same window again: a page that was loaded anew left the first one open.
    let again = Arc::clone(&one)
        .start("main".to_owned(), Arc::new(Room::with(TONE)))
        .await
        .expect("opens");
    until(&gone).await;
    assert!(again > id);
    one.cancel(again);
}
