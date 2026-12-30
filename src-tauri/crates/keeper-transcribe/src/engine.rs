//! The [`SpeechEngine`] of these models.

use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher as _;
use std::ops::Range;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};

use keeper_recordings::transcription::{
    AsrOutput, AudioTrackInfo, DiarOutput, EngineError, EngineUnavailable, ModelSet, SpeechEngine,
    TrackSelect, TranscriptionLanguage,
};
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;

use crate::decode;
use crate::models::Checked;
use crate::speakers::Speakers;
use crate::speech::Speech;
use crate::vad::Vad;
use crate::RATE;

pub(crate) fn failed(what: &str, error: impl std::fmt::Display) -> EngineError {
    EngineError(format!("{what}: {error}"))
}

pub(crate) fn session(path: &Path, threads: usize) -> Result<Session, EngineError> {
    let build = || -> ort::Result<Session> {
        Session::builder()?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(threads)?
            .with_inter_threads(1)?
            // Waiting threads sleep: others on this computer go first.
            .with_intra_op_spinning(false)?
            .commit_from_file(path)
    };
    build().map_err(|e| failed("a model could not be opened", e))
}

/// A track at least this long is asked about twice when next to no speech is found in it:
/// less than this share of it, and the track itself is quiet. The detector misses a talk
/// far from the microphone, quiet and cut by a pendant's own silence, while continuous loud
/// non-speech (road noise, music, cloth friction) fools the speaker model into fabricating
/// speech where Silero rightly hears none.
const ASKED_TWICE_FROM: usize = 180 * RATE;
/// Under 1% (`spoken * 100 < len`) in overflow-safe integer arithmetic.
const NEXT_TO_NONE_DENOM: usize = 100;
/// Median 1-second RMS ceiling (`-35 dBFS`, `10^(-35/20)`) for entering the quiet-speech
/// fallback. Median across 1-second slices stays unaffected by brief loud bumps while
/// rejecting continuous loud non-speech tracks.
const QUIET_TRACK_MAX_RMS: f64 = 0.017_782_794_100_389_23;
/// Per-window RMS ceiling (`-28 dBFS`, `10^(-28/20)`) inside the quiet-speech fallback:
/// loud 10-second windows are skipped since Silero does not miss foreground speech there.
const QUIET_WINDOW_MAX_RMS: f64 = 0.039_810_717_055_349_73;

/// Whether `spoken` samples are next to no speech for a track of `len` samples, which is
/// some minutes long.
fn next_to_none(spoken: usize, len: usize) -> bool {
    len >= ASKED_TWICE_FROM
        && spoken
            .checked_mul(NEXT_TO_NONE_DENOM)
            .is_some_and(|scaled| scaled < len)
}

/// Mean squared amplitude of `samples`, or `None` when empty or containing non-finite values.
pub(crate) fn mean_square(samples: &[f32]) -> Option<f64> {
    if samples.is_empty() {
        return None;
    }
    let mut sum = 0.0_f64;
    for &sample in samples {
        let value = f64::from(sample);
        if !value.is_finite() {
            return None;
        }
        sum += value * value;
    }
    let mean = sum / samples.len() as f64;
    mean.is_finite().then_some(mean)
}

/// Whether `samples` has a median 1-second RMS strictly below [`QUIET_TRACK_MAX_RMS`].
/// Fails closed (`false`) on empty or non-finite audio.
fn is_quiet_track(samples: &[f32]) -> bool {
    if samples.is_empty() {
        return false;
    }
    if samples.len() < RATE {
        return mean_square(samples).is_some_and(|ms| ms.sqrt() < QUIET_TRACK_MAX_RMS);
    }
    let (chunks, remainder) = samples.as_chunks::<RATE>();
    if !remainder.iter().all(|s| s.is_finite()) {
        return false;
    }
    let mut energies = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let Some(ms) = mean_square(chunk) else {
            return false;
        };
        energies.push(ms);
    }
    let count = energies.len();
    let mid = count / 2;
    let (left, hi, _) = energies.select_nth_unstable_by(mid, f64::total_cmp);
    let median_rms = if count.is_multiple_of(2) {
        let lo = left.iter().copied().max_by(f64::total_cmp).unwrap_or(*hi);
        0.5 * (lo.sqrt() + hi.sqrt())
    } else {
        hi.sqrt()
    };
    median_rms < QUIET_TRACK_MAX_RMS
}

/// Whether to ask speaker segmentation as a second speech detector on `samples`.
fn should_ask_speakers(spoken: usize, samples: &[f32]) -> bool {
    next_to_none(spoken, samples.len()) && is_quiet_track(samples)
}

struct CachedVad {
    len: usize,
    hash: u64,
    regions: Vec<Range<usize>>,
}

struct Loaded {
    speech: Speech,
    speakers: Speakers,
    vad: Option<Vad>,
    last_vad: Option<CachedVad>,
}

fn sample_hash(samples: &[f32]) -> u64 {
    let mut hasher = DefaultHasher::new();
    hasher.write_usize(samples.len());
    for &sample in samples {
        hasher.write_u32(sample.to_bits());
    }
    hasher.finish()
}

impl Loaded {
    fn vad_regions(&mut self, samples: &[f32]) -> Result<Option<Vec<Range<usize>>>, EngineError> {
        let Some(vad) = &mut self.vad else {
            return Ok(None);
        };
        let hash = sample_hash(samples);
        if let Some(cached) = &self.last_vad {
            if cached.len == samples.len() && cached.hash == hash {
                return Ok(Some(cached.regions.clone()));
            }
        }
        let (mut regions, spoken) = vad.regions_with_count(samples)?;
        if should_ask_speakers(spoken, samples) {
            regions.extend(self.speakers.speech(samples, Some(QUIET_WINDOW_MAX_RMS))?);
            regions = crate::vad::normalize_regions(&regions, samples.len());
        }
        self.last_vad = Some(CachedVad {
            len: samples.len(),
            hash,
            regions: regions.clone(),
        });
        Ok(Some(regions))
    }
}

/// Loaded once, and used by one call at a time.
pub struct OnnxEngine {
    loaded: Mutex<Loaded>,
    /// A model failed, which is never the recording's fault.
    broken: AtomicBool,
}

impl OnnxEngine {
    /// # Errors
    /// A checked file ONNX Runtime does not open.
    pub fn open(models: &Checked, threads: usize) -> Result<Self, EngineError> {
        Ok(Self {
            loaded: Mutex::new(Loaded {
                speech: Speech::load(&models.speech, threads)?,
                speakers: Speakers::load(&models.speakers, &models.voice, threads)?,
                vad: models.vad.as_deref().map(Vad::load).transpose()?,
                last_vad: None,
            }),
            broken: AtomicBool::new(false),
        })
    }

    /// Whether an error came from a model and not from the recording.
    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    fn with<T>(
        &self,
        work: impl FnOnce(&mut Loaded) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        let done = work(&mut self.loaded.lock().unwrap_or_else(PoisonError::into_inner));
        if done.is_err() {
            self.broken.store(true, Ordering::Relaxed);
        }
        done
    }
}

impl SpeechEngine for OnnxEngine {
    fn availability(&self) -> Result<(), EngineUnavailable> {
        Ok(())
    }

    /// Nothing is left to do: [`OnnxEngine::open`] loaded a checked set.
    fn load(&self, _models_root: &Path, _set: &ModelSet) -> Result<(), EngineError> {
        Ok(())
    }

    fn audio_tracks(&self, media: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
        decode::tracks(media)
    }

    fn decode(
        &self,
        media: &Path,
        track: TrackSelect,
        range: Option<(f64, f64)>,
    ) -> Result<Vec<f32>, EngineError> {
        let samples = decode::samples(media, track)?;
        Ok(match range {
            None => samples,
            Some((from, to)) => {
                let at = |second: f64| {
                    ((second.max(0.0) * crate::RATE as f64) as usize).min(samples.len())
                };
                samples[at(from)..at(to.max(from))].to_vec()
            }
        })
    }

    /// Parakeet hears by itself which of its languages is spoken.
    fn transcribe(
        &self,
        samples: &[f32],
        _language: TranscriptionLanguage,
    ) -> Result<AsrOutput, EngineError> {
        self.with(|loaded| match loaded.vad_regions(samples)? {
            Some(regions) => loaded.speech.hear_regions(samples, &regions),
            None => loaded.speech.hear(samples),
        })
    }

    fn diarize(&self, samples: &[f32]) -> Result<DiarOutput, EngineError> {
        self.with(|loaded| {
            let regions = loaded.vad_regions(samples)?;
            loaded.speakers.hear_in(samples, regions.as_deref())
        })
    }

    fn embed(&self, samples: &[f32]) -> Result<Option<Vec<f32>>, EngineError> {
        // One of the bank's clips, which says nothing of the recording or the models.
        self.loaded
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .speakers
            .vector(samples)
    }

    /// Never: the voices were grouped by the likeness of all their pairs. Their
    /// middles are always more alike than that, and would join two people.
    fn same_voice(&self) -> f32 {
        f32::INFINITY
    }

    /// Between two files only the middles are left to compare. Those of one person
    /// were 0.81 alike and more, those of two at most 0.54 (meetings of AMI, and
    /// seventeen readers of MLS).
    fn same_across_files(&self) -> f32 {
        0.70
    }

    /// As long as what was decoded: a header may say anything.
    fn length(&self, _said_s: f64, samples: usize) -> f64 {
        samples as f64 / crate::RATE as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_track_with_next_to_no_speech_is_asked_about_twice() {
        let hour = 3_600 * RATE;
        assert!(next_to_none(0, hour));
        assert!(next_to_none(35 * RATE, hour));
        assert!(!next_to_none(36 * RATE, hour));
        assert!(!next_to_none(29_000, 2_900_000));
        assert!(next_to_none(28_999, 2_900_000));
        assert!(next_to_none(0, ASKED_TWICE_FROM));
        assert!(!next_to_none(0, ASKED_TWICE_FROM - 1));
        assert!(!next_to_none(ASKED_TWICE_FROM, ASKED_TWICE_FROM));
        assert!(!next_to_none(usize::MAX, usize::MAX));
    }

    #[test]
    fn equal_length_tracks_with_different_samples_do_not_share_a_vad_hash() {
        let track_a = vec![0.1_f32; 1_024];
        let mut track_b = vec![0.1_f32; 1_024];
        track_b[512] = -0.1;
        assert_eq!(sample_hash(&track_a), sample_hash(&track_a));
        assert_ne!(sample_hash(&track_a), sample_hash(&track_b));
    }

    #[test]
    fn quiet_track_gate_allows_quiet_audio_and_transients_while_blocking_loud_noise() {
        // -40 dBFS (0.01) is well below -35 dBFS -> quiet.
        let quiet = vec![0.01_f32; 5 * RATE];
        assert!(is_quiet_track(&quiet));

        // -30 dBFS (~0.0316) and -20 dBFS (0.1) are continuous loud noise -> blocked.
        assert!(!is_quiet_track(&vec![0.032_f32; 5 * RATE]));
        assert!(!is_quiet_track(&vec![0.1_f32; 5 * RATE]));

        // Exact -35 dBFS boundary is blocked (strict `<`).
        let at_limit = vec![QUIET_TRACK_MAX_RMS as f32; 4 * RATE];
        assert!(!is_quiet_track(&at_limit));

        // Even-length median averages the two middle 1 s slices:
        // [0.005, 0.010, 0.025, 0.100] -> median = (0.010 + 0.025) / 2 = 0.0175 < 0.01778 -> quiet.
        // [0.005, 0.010, 0.026, 0.100] -> median = (0.010 + 0.026) / 2 = 0.0180 >= 0.01778 -> loud.
        let mut even_quiet = Vec::with_capacity(4 * RATE);
        for level in [0.005_f32, 0.010, 0.025, 0.100] {
            even_quiet.extend(std::iter::repeat_n(level, RATE));
        }
        assert!(is_quiet_track(&even_quiet));

        let mut even_loud = Vec::with_capacity(4 * RATE);
        for level in [0.005_f32, 0.010, 0.026, 0.100] {
            even_loud.extend(std::iter::repeat_n(level, RATE));
        }
        assert!(!is_quiet_track(&even_loud));

        // Brief loud bangs (20% of seconds at -10 dBFS) do not block an otherwise quiet track.
        let mut with_bangs = vec![0.005_f32; 10 * RATE];
        with_bangs[..2 * RATE].fill(0.316_f32);
        assert!(is_quiet_track(&with_bangs));

        // Empty and non-finite (including in a trailing partial second) fail closed.
        assert!(!is_quiet_track(&[]));
        let mut nan_body = vec![0.005_f32; 3 * RATE];
        nan_body[RATE + 7] = f32::NAN;
        assert!(!is_quiet_track(&nan_body));

        let mut inf_tail = vec![0.005_f32; 3 * RATE + 10];
        inf_tail[3 * RATE + 5] = f32::INFINITY;
        assert!(!is_quiet_track(&inf_tail));

        // Combined fallback predicate gates long loud tracks even when Silero hears 0 s.
        let long_quiet = vec![0.005_f32; ASKED_TWICE_FROM];
        let long_loud = vec![0.1_f32; ASKED_TWICE_FROM];
        assert!(should_ask_speakers(0, &long_quiet));
        assert!(!should_ask_speakers(0, &long_loud));
    }
}
