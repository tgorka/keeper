//! Speech activity: where in a track somebody is talking, from Silero VAD v6
//! on the processor, so neither speech recognition nor diarization listens to
//! long stretches of cloth rustle or silence.

use std::ops::Range;
use std::path::Path;

use keeper_recordings::transcription::EngineError;
use ort::session::{Session, SessionOutputs};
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

const REQUIRED_INPUTS: [&str; 3] = ["input", "h", "c"];
const REQUIRED_OUTPUTS: [&str; 3] = ["speech_probs", "hn", "cn"];

pub struct Vad {
    session: Session,
}

impl Vad {
    /// # Errors
    /// A model file ONNX Runtime does not open, or a graph missing Silero v6's
    /// expected inputs or outputs.
    pub fn load(path: &Path) -> Result<Self, EngineError> {
        // Silero VAD is tiny and sequential; one thread processes an hour in ~1.5 s.
        let session = session(path, 1)?;
        for name in REQUIRED_INPUTS {
            if !session.inputs().iter().any(|input| input.name() == name) {
                return Err(EngineError(format!(
                    "the speech-activity model has no input {name}"
                )));
            }
        }
        for name in REQUIRED_OUTPUTS {
            if !session.outputs().iter().any(|output| output.name() == name) {
                return Err(EngineError(format!(
                    "the speech-activity model has no output {name}"
                )));
            }
        }
        Ok(Self { session })
    }

    /// Sample ranges in `samples` that hold speech, sorted and non-overlapping.
    ///
    /// # Errors
    /// The model's own, or non-finite probabilities/states from the model.
    pub fn regions(&mut self, samples: &[f32]) -> Result<Vec<Range<usize>>, EngineError> {
        self.regions_with_count(samples).map(|(regions, _)| regions)
    }

    /// Sample ranges in `samples` that hold speech, sorted and non-overlapping, and how
    /// many real samples of them the model itself takes for speech, without pauses and padding.
    ///
    /// # Errors
    /// The model's own, or non-finite probabilities/states from the model.
    pub(crate) fn regions_with_count(
        &mut self,
        samples: &[f32],
    ) -> Result<(Vec<Range<usize>>, usize), EngineError> {
        if samples.is_empty() {
            return Ok((Vec::new(), 0));
        }
        let probs = self.probabilities(samples)?;
        let spoken = spoken_samples(&probs, samples.len());
        Ok((regions_from_probs(&probs, samples.len())?, spoken))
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

            let batch_probs = read_tensor(&outputs, "speech_probs")?;
            if batch_probs.len() != count {
                return Err(EngineError(
                    "the speech-activity model answered the wrong number of frames".to_owned(),
                ));
            }
            validate_finite(batch_probs, "probability")?;
            probs.extend_from_slice(batch_probs);

            let next_h = read_tensor(&outputs, "hn")?;
            let next_c = read_tensor(&outputs, "cn")?;
            if next_h.len() != STATE || next_c.len() != STATE {
                return Err(EngineError(
                    "the speech-activity model returned an unexpected state shape".to_owned(),
                ));
            }
            validate_finite(next_h, "state")?;
            validate_finite(next_c, "state")?;
            h.copy_from_slice(next_h);
            c.copy_from_slice(next_c);

            offset += count;
        }

        Ok(probs)
    }
}

fn read_tensor<'a>(outputs: &'a SessionOutputs<'_>, name: &str) -> Result<&'a [f32], EngineError> {
    let value = outputs
        .get(name)
        .ok_or_else(|| EngineError(format!("the speech-activity model has no output {name}")))?;
    Ok(value.try_extract_tensor::<f32>().map_err(vad_err)?.1)
}

fn validate_finite(values: &[f32], kind: &str) -> Result<(), EngineError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(EngineError(format!(
            "the speech-activity model returned a non-finite {kind}"
        )))
    }
}

/// Clamps, sorts and merges sample ranges into non-empty, sorted, strictly
/// non-overlapping ranges inside `0..max_len`.
pub(crate) fn normalize_regions(regions: &[Range<usize>], max_len: usize) -> Vec<Range<usize>> {
    let mut normalized: Vec<Range<usize>> = regions
        .iter()
        .filter_map(|r| {
            let start = r.start.min(max_len);
            let end = r.end.min(max_len);
            (start < end).then_some(start..end)
        })
        .collect();
    normalized.sort_unstable_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(normalized.len());
    for range in normalized {
        if let Some(last) = merged.last_mut() {
            if range.start <= last.end {
                last.end = last.end.max(range.end);
                continue;
            }
        }
        merged.push(range);
    }
    merged
}

/// The regions where `speaks` says yes of the sample it is asked about, joined and padded
/// as the detector's own.
///
/// # Errors
/// None of its own: every answer is a finite probability.
pub(crate) fn regions_where(
    total_samples: usize,
    speaks: impl Fn(usize) -> bool,
) -> Result<Vec<Range<usize>>, EngineError> {
    if total_samples == 0 {
        return Ok(Vec::new());
    }
    let probs: Vec<f32> = (0..total_samples.div_ceil(WINDOW))
        .map(|frame| {
            let mid = (frame * WINDOW + WINDOW / 2).min(total_samples - 1);
            f32::from(u8::from(speaks(mid)))
        })
        .collect();
    regions_from_probs(&probs, total_samples)
}

/// Turns per-frame speech probabilities into sorted, padded, non-overlapping
/// sample ranges bounded by `total_samples`.
fn regions_from_probs(
    probs: &[f32],
    total_samples: usize,
) -> Result<Vec<Range<usize>>, EngineError> {
    validate_finite(probs, "probability")?;
    if total_samples == 0 || probs.is_empty() {
        return Ok(Vec::new());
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
            let frame_end = (at + WINDOW).min(total_samples);
            if frame_end.saturating_sub(end_at) >= MIN_SILENCE {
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
    Ok(speeches)
}

/// Actual sample count covered by frames at or above [`THRESHOLD`], counting
/// only real samples in a partial trailing frame rather than its zero padding.
fn spoken_samples(probs: &[f32], total_samples: usize) -> usize {
    probs
        .iter()
        .enumerate()
        .filter(|(_, p)| **p >= THRESHOLD)
        .map(|(idx, _)| {
            total_samples
                .saturating_sub(idx.saturating_mul(WINDOW))
                .min(WINDOW)
        })
        .sum()
}

fn vad_err(error: ort::Error) -> EngineError {
    failed("the speech-activity model", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_gives_no_regions_and_empty_audio_gives_none() {
        assert!(regions_from_probs(&[], 0).expect("ok").is_empty());
        assert!(regions_from_probs(&vec![0.1; 200], 200 * WINDOW)
            .expect("ok")
            .is_empty());
        assert!(regions_from_probs(&vec![0.49; 200], 200 * WINDOW)
            .expect("ok")
            .is_empty());
    }

    #[test]
    fn non_finite_probabilities_and_states_are_rejected() {
        assert!(regions_from_probs(&[0.8, f32::NAN, 0.0], 3 * WINDOW).is_err());
        assert!(regions_from_probs(&[f32::INFINITY], WINDOW).is_err());
        assert!(validate_finite(&[0.0, f32::NEG_INFINITY], "state").is_err());
        assert!(validate_finite(&[0.0, f32::NAN], "state").is_err());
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
        let regions = regions_from_probs(&probs, total).expect("ok");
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
    fn two_second_silence_splits_at_63_frames_not_62_and_honors_partial_tails() {
        // 62 frames = 31_744 samples (< 32_000 MIN_SILENCE): stays one region.
        // 63 frames = 32_256 samples (>= 32_000): splits into two regions.
        // 64 frames = 32_768 samples (>= 32_000): splits into two regions.
        let run = |silent_frames: usize| {
            let mut probs = vec![0.0_f32; 20 + silent_frames + 10];
            probs[0..10].fill(0.9);
            probs[10 + silent_frames..10 + silent_frames + 10].fill(0.9);
            regions_from_probs(&probs, probs.len() * WINDOW).expect("ok")
        };
        assert_eq!(run(62).len(), 1);
        assert_eq!(run(63).len(), 2);
        assert_eq!(run(64).len(), 2);

        // Partial tail: 62 full silent frames (31_744) + 255 tail samples = 31_999 < 32_000 -> open to end.
        // 62 full silent frames + 256 tail samples = 32_000 >= 32_000 -> closes at speech end + PAD.
        let mut tail_probs = vec![0.0_f32; 10 + 63];
        tail_probs[0..10].fill(0.9);
        let short_tail = 72 * WINDOW + 255;
        let exact_tail = 72 * WINDOW + 256;
        assert_eq!(
            regions_from_probs(&tail_probs, short_tail).expect("ok")[0],
            0..short_tail
        );
        assert_eq!(
            regions_from_probs(&tail_probs, exact_tail).expect("ok")[0],
            0..(10 * WINDOW + PAD)
        );
    }

    #[test]
    fn probabilities_between_neg_and_pos_thresholds_continue_speech_without_starting_it() {
        let mut probs = vec![0.40_f32; 150];
        // Never hits 0.5 -> stays quiet.
        assert!(regions_from_probs(&probs, probs.len() * WINDOW)
            .expect("ok")
            .is_empty());

        // Hits 0.5 once at frame 20, then stays at 0.40 (> 0.35) -> remains active until end.
        probs[20] = 0.6;
        let total = probs.len() * WINDOW;
        let regions = regions_from_probs(&probs, total).expect("ok");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0], (20 * WINDOW - PAD)..total);
    }

    #[test]
    fn a_yes_or_no_of_each_sample_gives_regions_joined_and_padded_as_the_detectors() {
        let talk = |at: usize| {
            (10 * RATE..12 * RATE).contains(&at) || (13 * RATE..14 * RATE).contains(&at)
        };
        let regions = regions_where(60 * RATE, talk).expect("ok");
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(regions[0].start.abs_diff(10 * RATE - PAD) <= WINDOW);
        assert!(regions[0].end.abs_diff(14 * RATE + PAD) <= WINDOW);
        assert!(regions_where(60 * RATE, |_| false).expect("ok").is_empty());
        assert!(regions_where(0, |_| true).expect("ok").is_empty());
        for total in [100, 10 * RATE] {
            let regions = regions_where(total, |at| {
                assert!(at < total, "queried sample {at} >= {total}");
                true
            })
            .expect("ok");
            assert_eq!(regions, vec![0..total]);
        }
    }

    #[test]
    fn regions_are_clamped_to_exact_sample_length() {
        let probs = vec![0.9_f32; 10];
        let total = 9 * WINDOW + 123;
        let regions = regions_from_probs(&probs, total).expect("ok");
        assert_eq!(regions.len(), 1);
        assert_eq!(regions[0], 0..total);
    }

    #[test]
    fn normalize_regions_sorts_merges_and_clamps_arbitrary_ranges() {
        let out = normalize_regions(
            &[400..600, 100..250, 200..300, 250..250, 120..180, 900..1000],
            500,
        );
        assert_eq!(out, vec![100..300, 400..500]);
    }

    #[test]
    fn spoken_samples_counts_exact_partial_final_frame() {
        // 2,880,001 samples = 5,625 full 512-sample frames + 1 trailing 1-sample frame.
        // 56 full positive frames (28,672) + the 1-sample final frame = 28,673 (< 1%),
        // whereas multiplying frame count by 512 would overcount to 29,184 (> 1%).
        let total: usize = 2_880_001;
        let frames = total.div_ceil(WINDOW);
        let mut probs = vec![0.0_f32; frames];
        probs[..56].fill(0.9);
        probs[frames - 1] = 0.9;
        let spoken = spoken_samples(&probs, total);
        assert_eq!(spoken, 56 * WINDOW + 1);
        assert!(spoken * 100 < total);

        assert_eq!(spoken_samples(&[], 0), 0);
        assert_eq!(spoken_samples(&[0.9, 0.9], WINDOW + 7), WINDOW + 7);
    }
}
