//! Speech activity: where in a track somebody is talking, from Silero VAD v6
//! on the processor, so neither speech recognition nor diarization listens to
//! long stretches of cloth rustle or silence.

use std::ops::Range;
use std::path::Path;

use keeper_recordings::transcription::EngineError;
use ort::session::Session;
use ort::value::TensorRef;

use crate::engine::{failed, session};
use crate::RATE;

/// Samples per VAD frame (32 ms at 16 kHz).
const WINDOW: usize = 512;
/// Trailing samples of the previous frame prepended to each input row (4 ms).
const CONTEXT: usize = 64;
const INPUT: usize = WINDOW + CONTEXT;
/// Size of Silero v6's recurrent `h` and `c` tensors: `[1, 1, 128]`.
const STATE: usize = 128;
/// Frames processed per ONNX call; keeps peak tensor memory small on hour-long tracks.
const BATCH: usize = 10_000;

/// Speech probability that starts a speech region.
const THRESHOLD: f32 = 0.5;
/// Probability below which silence begins (hysteresis below [`THRESHOLD`]).
const NEG_THRESHOLD: f32 = 0.35;
/// Continuous silence needed to end a speech region (2.0 s).
const MIN_SILENCE: usize = 2 * RATE;
/// Context kept before and after each speech region (400 ms).
const PAD: usize = RATE * 400 / 1_000;

pub struct Vad {
    session: Session,
}

impl Vad {
    /// # Errors
    /// A model file ONNX Runtime does not open.
    pub fn load(path: &Path) -> Result<Self, EngineError> {
        // Silero VAD is tiny and sequential; one thread processes an hour in ~1.5 s.
        Ok(Self {
            session: session(path, 1)?,
        })
    }

    /// Sample ranges in `samples` that hold speech, sorted and non-overlapping.
    ///
    /// # Errors
    /// The model's own.
    pub fn regions(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, EngineError> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }
        let probs = self.probabilities(samples)?;
        Ok(regions_from_probs(&probs, samples.len()))
    }

    fn probabilities(&mut self, samples: &[f32]) -> Result<Vec<f32>, EngineError> {
        let frames = samples.len().div_ceil(WINDOW);
        let mut probs = Vec::with_capacity(frames);
        let mut h = vec![0.0_f32; STATE];
        let mut c = vec![0.0_f32; STATE];
        let mut batch_input = Vec::new();
        let mut offset = 0;

        while offset < frames {
            let count = (frames - offset).min(BATCH);
            batch_input.clear();
            batch_input.resize(count * INPUT, 0.0);

            for local in 0..count {
                let frame = offset + local;
                let row = &mut batch_input[local * INPUT..(local + 1) * INPUT];
                if frame > 0 {
                    let ctx_start = frame * WINDOW - CONTEXT;
                    let ctx_end = (frame * WINDOW).min(samples.len());
                    if ctx_start < ctx_end {
                        row[..ctx_end - ctx_start].copy_from_slice(&samples[ctx_start..ctx_end]);
                    }
                }
                let start = frame * WINDOW;
                let end = (start + WINDOW).min(samples.len());
                if start < end {
                    row[CONTEXT..CONTEXT + (end - start)].copy_from_slice(&samples[start..end]);
                }
            }

            let outputs = self
                .session
                .run(ort::inputs![
                    "input" => TensorRef::from_array_view(([count, INPUT], batch_input.as_slice())).map_err(vad_err)?,
                    "h" => TensorRef::from_array_view(([1_usize, 1, STATE], h.as_slice())).map_err(vad_err)?,
                    "c" => TensorRef::from_array_view(([1_usize, 1, STATE], c.as_slice())).map_err(vad_err)?,
                ])
                .map_err(vad_err)?;

            let batch_probs = outputs["speech_probs"]
                .try_extract_tensor::<f32>()
                .map_err(vad_err)?
                .1;
            if batch_probs.len() != count {
                return Err(EngineError(
                    "the speech-activity model answered the wrong number of frames".to_owned(),
                ));
            }
            probs.extend_from_slice(batch_probs);

            let next_h = outputs["hn"]
                .try_extract_tensor::<f32>()
                .map_err(vad_err)?
                .1;
            let next_c = outputs["cn"]
                .try_extract_tensor::<f32>()
                .map_err(vad_err)?
                .1;
            if next_h.len() != STATE || next_c.len() != STATE {
                return Err(EngineError(
                    "the speech-activity model returned an unexpected state shape".to_owned(),
                ));
            }
            h.copy_from_slice(next_h);
            c.copy_from_slice(next_c);

            offset += count;
        }

        Ok(probs)
    }
}

/// Turns per-frame speech probabilities into sorted, padded, non-overlapping
/// sample ranges bounded by `total_samples`.
fn regions_from_probs(probs: &[f32], total_samples: usize) -> Vec<Range<usize>> {
    if total_samples == 0 || probs.is_empty() {
        return Vec::new();
    }

    let mut speeches: Vec<Range<usize>> = Vec::new();
    let mut triggered = false;
    let mut current_start: Option<usize> = None;
    let mut temp_end: Option<usize> = None;

    for (i, &prob) in probs.iter().enumerate() {
        let at = i * WINDOW;
        if prob >= THRESHOLD {
            temp_end = None;
            if !triggered {
                triggered = true;
                current_start = Some(at);
            }
        } else if prob < NEG_THRESHOLD && triggered {
            let end_at = *temp_end.get_or_insert(at);
            if at.saturating_sub(end_at) >= MIN_SILENCE {
                if let Some(start) = current_start.take() {
                    let start = start.min(total_samples);
                    let end = end_at.min(total_samples);
                    if start < end {
                        speeches.push(start..end);
                    }
                }
                temp_end = None;
                triggered = false;
            }
        }
    }

    if let Some(start) = current_start {
        let start = start.min(total_samples);
        if start < total_samples {
            speeches.push(start..total_samples);
        }
    }

    // Pad each region while preserving non-overlap with neighbors.
    let count = speeches.len();
    for i in 0..count {
        if i == 0 {
            speeches[i].start = speeches[i].start.saturating_sub(PAD);
        }
        if i + 1 < count {
            let gap = speeches[i + 1].start.saturating_sub(speeches[i].end);
            if gap < 2 * PAD {
                let half = gap / 2;
                speeches[i].end = (speeches[i].end + half).min(total_samples);
                speeches[i + 1].start = speeches[i + 1].start.saturating_sub(half);
            } else {
                speeches[i].end = (speeches[i].end + PAD).min(total_samples);
                speeches[i + 1].start = speeches[i + 1].start.saturating_sub(PAD);
            }
        } else {
            speeches[i].end = (speeches[i].end + PAD).min(total_samples);
        }
    }

    speeches.retain(|r| r.start < r.end);
    speeches
}

fn vad_err(error: ort::Error) -> EngineError {
    failed("the speech-activity model", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_gives_no_regions_and_empty_audio_gives_none() {
        assert!(regions_from_probs(&[], 0).is_empty());
        assert!(regions_from_probs(&vec![0.1; 200], 200 * WINDOW).is_empty());
        assert!(regions_from_probs(&vec![0.49; 200], 200 * WINDOW).is_empty());
    }

    #[test]
    fn hysteresis_keeps_speech_across_short_pauses_and_splits_on_long_silence() {
        // 1 s speech, 1 s pause (< 2 s MIN_SILENCE), 1 s speech, 3 s silence, 1 s speech, 3 s silence.
        let mut probs = vec![0.0_f32; 350];
        let frames_per_s = RATE / WINDOW;
        // Speech island 1a: [31..62], short pause [62..93] (1 s), speech 1b: [93..124]
        probs[frames_per_s..2 * frames_per_s].fill(0.8);
        probs[3 * frames_per_s..4 * frames_per_s].fill(0.8);
        // Long silence [124..220] (> 3 s), then speech island 2: [220..251]
        probs[220..251].fill(0.9);

        let total = probs.len() * WINDOW;
        let regions = regions_from_probs(&probs, total);
        assert_eq!(regions.len(), 2, "{regions:?}");
        // First region spans both 1a and 1b (bridged across the 1 s pause), padded by PAD.
        assert_eq!(regions[0].start, frames_per_s * WINDOW - PAD);
        assert_eq!(regions[0].end, 4 * frames_per_s * WINDOW + PAD);
        // Second region starts at frame 220 - PAD and ends at 251 + PAD.
        assert_eq!(regions[1].start, 220 * WINDOW - PAD);
        assert_eq!(regions[1].end, 251 * WINDOW + PAD);
        assert!(regions[0].end < regions[1].start);
    }

    #[test]
    fn probabilities_between_neg_and_pos_thresholds_continue_speech_without_starting_it() {
        let mut probs = vec![0.40_f32; 150];
        // Never hits 0.5 -> stays quiet.
        assert!(regions_from_probs(&probs, probs.len() * WINDOW).is_empty());

        // Hits 0.5 once at frame 20, then stays at 0.40 (> 0.35) -> remains active until end.
        probs[20] = 0.6;
        let total = probs.len() * WINDOW;
        let regions = regions_from_probs(&probs, total);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0], (20 * WINDOW - PAD)..total);
    }

    #[test]
    fn regions_are_clamped_to_exact_sample_length() {
        let probs = vec![0.9_f32; 10];
        let total = 9 * WINDOW + 123;
        let regions = regions_from_probs(&probs, total);
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0], 0..total);
    }
}
