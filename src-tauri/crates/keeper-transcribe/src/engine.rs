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
/// less than this share of it. The detector misses a talk far from the microphone, quiet
/// and cut by a pendant's own silence. The model that tells voices apart hears it, but also
/// takes noise for voices, so its word is asked only here, and what is then written is held
/// to the same sureness as everything else.
const ASKED_TWICE_FROM: usize = 180 * RATE;
/// Under 1% (`spoken * 100 < len`) in overflow-safe integer arithmetic.
const NEXT_TO_NONE_DENOM: usize = 100;

/// Whether `spoken` samples are next to no speech for a track of `len` samples, which is
/// some minutes long.
fn next_to_none(spoken: usize, len: usize) -> bool {
    len >= ASKED_TWICE_FROM
        && spoken
            .checked_mul(NEXT_TO_NONE_DENOM)
            .is_some_and(|scaled| scaled < len)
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
        let (mut regions, spoken) = vad.regions(samples)?;
        if next_to_none(spoken, samples.len()) {
            regions.extend(self.speakers.speech(samples)?);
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
}
