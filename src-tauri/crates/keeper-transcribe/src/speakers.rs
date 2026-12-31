//! Who spoke when: windows of ten seconds are each told apart into up to three
//! voices, every voice of a window gets a vector, and the vectors are grouped
//! into people.
//!
//! The rule is rather two than one: a person split in two is joined with one
//! press, two people made one are told apart line by line. So groups are joined
//! only at [`SAME`], and a voice heard for a few seconds stays one of its own.

use std::path::Path;

use keeper_recordings::transcription::{DiarOutput, DiarSegment, DiarSpeaker, EngineError};
use ort::session::Session;
use ort::value::TensorRef;

use crate::engine::{failed, session};
use crate::features::kaldi;
use crate::RATE;

/// Two groups are one person from this mean likeness on. Chosen on three parts
/// of real four-person meetings (AMI) and ten made-up talks: at 0.55 the number of
/// people was right in all thirteen, at 0.45 people were made one, at 0.65 seven
/// had a person split.
pub const SAME: f32 = 0.55;
/// Second-pass merge between already-grouped speakers whose unit centroids are
/// at least this alike. Rejoins one voice split across noisy recording shards
/// (which shrink un-normalized mean dot products) while staying well above
/// distinct-speaker centroids (at most 0.54 on AMI/MLS, 0.61 in the spread test).
pub const CENTROID_SAME: f32 = 0.65;

const WINDOW: usize = 10 * RATE;
const STEP: usize = 5 * RATE / 4;
const LOCAL: usize = 3;
/// The segmentation's frames: 270 samples apart, 589 frames per 10 s window.
const FRAME: usize = 270;
const FRAMES_PER_WINDOW: usize = 589;
/// A frame's 270-sample interval begins this many samples after the window start;
/// its center lies half a frame further in (`LATER + FRAME / 2 = 495`, matching the
/// 991-sample SincNet receptive field).
const LATER: usize = 360;
const FRAME_CENTER_OFFSET: usize = LATER + FRAME / 2;
const BATCH: usize = 8;
const MELS: usize = 80;
/// How much of a voice alone a window must hold for its vector to found a
/// group, and to be made at all.
const FOUNDS: f32 = 1.5;
const MAKES: f32 = 0.6;
/// A group heard for less than this in all is a cough or a laugh. On longer
/// recordings the floor scales with total heard speech up to [`MOST_LEAST`].
const LEAST: f64 = 1.25;
const LEAST_SHARE: f64 = 0.008;
const MOST_LEAST: f64 = 8.0;
/// Tolerance for summing frame-level coverage reciprocals at exact cutoffs.
const DURATION_EPS: f64 = 1e-9;
/// The most people told apart in one recording.
const MOST: usize = 64;
/// A voice less like everybody than this is left without a name of its own.
const STRANGER: f32 = 0.25;
/// Vectors grouped at once; longer talks are grouped piece by piece first.
const AT_ONCE: usize = 1_000;
/// A silence shorter than this is no end of a turn, a sound shorter no turn.
const BRIDGE: usize = 50;
const BLIP: usize = 25;

pub struct Speakers {
    segmentation: Session,
    embedding: Session,
}

/// One voice of one window.
#[derive(Debug, Clone)]
struct Voice {
    active: Vec<bool>,
    /// Frames where this voice speaks alone in-bounds, used to normalize
    /// duration by actual overlapping-window coverage.
    solo: Vec<bool>,
    /// Seconds it speaks alone in this window.
    alone: f32,
    vector: Option<Vec<f32>>,
}

/// One evaluated segmentation window, keeping its frame count even when no
/// voice is active after masking so every evaluated window votes in `looked`.
#[derive(Debug, Clone)]
struct Window {
    start: usize,
    frames: usize,
    voices: Vec<Voice>,
}

fn unit(mut vector: Vec<f32>) -> Option<Vec<f32>> {
    let length = vector.iter().map(|v| v * v).sum::<f32>().sqrt();
    if !length.is_finite() || length <= f32::EPSILON {
        return None;
    }
    vector.iter_mut().for_each(|v| *v /= length);
    Some(vector)
}

fn likeness(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Groups `vectors` by mean likeness until no two groups reach `same`. Each is a
/// voice, or the mean of so many voices: the product of two means is the mean
/// likeness of their pairs, as long as the means are not brought to length one.
fn grouped(vectors: &[(&[f32], f32)], same: f32) -> Vec<Vec<usize>> {
    let count = vectors.len();
    let mut voices: Vec<f32> = vectors.iter().map(|(_, count)| *count).collect();
    let mut groups: Vec<Vec<usize>> = (0..count).map(|i| vec![i]).collect();
    let mut like: Vec<Vec<f32>> = vectors
        .iter()
        .map(|(a, _)| vectors.iter().map(|(b, _)| likeness(a, b)).collect())
        .collect();
    let mut alive: Vec<usize> = (0..count).collect();
    loop {
        let mut closest = (same, None);
        for (nth, &a) in alive.iter().enumerate() {
            for &b in &alive[nth + 1..] {
                if like[a][b] >= closest.0 {
                    closest = (like[a][b], Some((a, b)));
                }
            }
        }
        let Some((a, b)) = closest.1 else { break };
        let (of_a, of_b) = (voices[a], voices[b]);
        for &c in &alive {
            let mean = (like[a][c] * of_a + like[b][c] * of_b) / (of_a + of_b);
            like[a][c] = mean;
            like[c][a] = mean;
        }
        let moved = std::mem::take(&mut groups[b]);
        groups[a].extend(moved);
        voices[a] += of_b;
        alive.retain(|&c| c != b);
    }
    alive
        .into_iter()
        .map(|a| std::mem::take(&mut groups[a]))
        .collect()
}

/// Voices that were grouped: their vectors summed as they are and by how long
/// each was heard, how many they are, and how long they were heard in all.
#[derive(Clone)]
struct Group {
    sum: Vec<f32>,
    weighted: Vec<f32>,
    voices: f32,
    heard: f64,
}

impl Group {
    fn of(parts: impl Iterator<Item = Group>) -> Option<Self> {
        parts.reduce(|mut all, part| {
            for (slot, value) in all.sum.iter_mut().zip(&part.sum) {
                *slot += value;
            }
            for (slot, value) in all.weighted.iter_mut().zip(&part.weighted) {
                *slot += value;
            }
            all.voices += part.voices;
            all.heard += part.heard;
            all
        })
    }

    fn mean(&self) -> Vec<f32> {
        self.sum.iter().map(|v| v / self.voices).collect()
    }
}

/// `groups` joined where they are one person.
fn joined(groups: &[Group], same: f32) -> Vec<Group> {
    let means: Vec<(Vec<f32>, f32)> = groups.iter().map(|g| (g.mean(), g.voices)).collect();
    let bare: Vec<(&[f32], f32)> = means.iter().map(|(m, v)| (m.as_slice(), *v)).collect();
    grouped(&bare, same)
        .into_iter()
        .filter_map(|members| Group::of(members.into_iter().map(|m| groups[m].clone())))
        .collect()
}

/// Joins groups whose duration-weighted unit centroids are at least `same`
/// alike, merging the closest pair first and updating its centroid after each
/// merge.
fn consolidate(mut groups: Vec<Group>, same: f32) -> Vec<Group> {
    if groups.len() <= 1 {
        return groups;
    }
    let mut centroids: Vec<Option<Vec<f32>>> =
        groups.iter().map(|g| unit(g.weighted.clone())).collect();
    let mut alive: Vec<usize> = (0..groups.len()).collect();
    loop {
        let mut closest = (same, None);
        for (nth, &a) in alive.iter().enumerate() {
            let Some(ca) = centroids[a].as_deref() else {
                continue;
            };
            for &b in &alive[nth + 1..] {
                let Some(cb) = centroids[b].as_deref() else {
                    continue;
                };
                let score = likeness(ca, cb);
                if score >= closest.0 {
                    closest = (score, Some((a, b)));
                }
            }
        }
        let Some((a, b)) = closest.1 else { break };
        let part = groups[b].clone();
        for (slot, value) in groups[a].sum.iter_mut().zip(&part.sum) {
            *slot += value;
        }
        for (slot, value) in groups[a].weighted.iter_mut().zip(&part.weighted) {
            *slot += value;
        }
        groups[a].voices += part.voices;
        groups[a].heard += part.heard;
        centroids[a] = unit(groups[a].weighted.clone());
        alive.retain(|&c| c != b);
    }
    alive.into_iter().map(|a| groups[a].clone()).collect()
}

/// The people behind `vectors`, each with how long it was heard alone: one
/// vector each, the longest heard first.
fn people(vectors: &[(&[f32], f64)], same: f32) -> Vec<Vec<f32>> {
    // Compute total heard duration before any AT_ONCE truncation so long,
    // fragmented recordings never undercount the proportional duration floor.
    let total_heard: f64 = vectors
        .iter()
        .map(|(_, heard)| *heard)
        .filter(|h| h.is_finite() && *h > 0.0)
        .sum();
    let mut found: Vec<Group> = Vec::new();
    for piece in vectors.chunks(AT_ONCE) {
        let single: Vec<Group> = piece
            .iter()
            .map(|(vector, heard)| {
                let weight = *heard as f32;
                Group {
                    sum: vector.to_vec(),
                    weighted: vector.iter().map(|v| v * weight).collect(),
                    voices: 1.0,
                    heard: *heard,
                }
            })
            .collect();
        found.extend(joined(&single, same));
    }
    // Pieces are joined in turn, for as long as that leaves clearly fewer: a talk
    // of nothing but noise has as many groups as it has sounds.
    while found.len() > AT_ONCE {
        let fewer: Vec<Group> = found
            .chunks(AT_ONCE)
            .flat_map(|p| joined(p, same))
            .collect();
        let settled = fewer.len() * 10 > found.len() * 9;
        found = fewer;
        if settled {
            break;
        }
    }
    if vectors.len() > AT_ONCE {
        found.sort_by(|a, b| b.heard.total_cmp(&a.heard));
        found.truncate(AT_ONCE);
        found = joined(&found, same);
    }
    found = consolidate(found, CENTROID_SAME);
    found.sort_by(|a, b| b.heard.total_cmp(&a.heard));
    // `heard` is already coverage-normalized to real solo seconds.
    let least = LEAST.max(total_heard * LEAST_SHARE).min(MOST_LEAST);
    let kept = found
        .iter()
        .filter(|g| g.heard + DURATION_EPS >= least)
        .count();
    found.truncate(kept.clamp(1, MOST));
    found.into_iter().filter_map(|g| unit(g.weighted)).collect()
}

/// Founding `(vector, solo_seconds)` pairs from `windows`, normalizing each
/// solo frame by the number of eligible founding voices covering that frame so
/// total solo duration is conserved regardless of placement at the beginning,
/// middle, or end of a recording.
fn founding_voices(windows: &[Window], least_alone: f32) -> Vec<(&[f32], f64)> {
    let total_frames = windows
        .iter()
        .map(|w| w.start / FRAME + w.frames)
        .max()
        .unwrap_or(0);
    if total_frames == 0 {
        return Vec::new();
    }
    let eligible = |voice: &Voice| voice.alone >= least_alone && voice.vector.is_some();
    let mut coverage = vec![0_u16; total_frames];
    for window in windows {
        let first = window.start / FRAME;
        for voice in window.voices.iter().filter(|v| eligible(v)) {
            for (at, &on) in voice.solo.iter().enumerate() {
                if on {
                    if let Some(slot) = coverage.get_mut(first + at) {
                        *slot = slot.saturating_add(1);
                    }
                }
            }
        }
    }
    let frame_s = FRAME as f64 / RATE as f64;
    let mut out = Vec::new();
    for window in windows {
        let first = window.start / FRAME;
        for voice in window.voices.iter().filter(|v| eligible(v)) {
            let Some(vector) = voice.vector.as_deref() else {
                continue;
            };
            let normalized: f64 = voice
                .solo
                .iter()
                .enumerate()
                .filter(|&(_, &on)| on)
                .map(|(at, _)| {
                    let cov = coverage.get(first + at).copied().unwrap_or(1).max(1);
                    frame_s / f64::from(cov)
                })
                .sum();
            if normalized > 0.0 {
                out.push((vector, normalized));
            }
        }
    }
    out
}

/// Which person each voice of one window is: no two voices are one person, and
/// the likeness in all is the greatest.
fn seated(voices: &[Voice], people: &[Vec<f32>]) -> Vec<Option<usize>> {
    fn seat(
        at: usize,
        scores: &[Vec<(usize, f32)>],
        taken: &mut Vec<Option<usize>>,
        sum: f32,
        best: &mut (f32, Vec<Option<usize>>),
    ) {
        let Some(score) = scores.get(at) else {
            if sum > best.0 {
                *best = (sum, taken.clone());
            }
            return;
        };
        taken.push(None);
        seat(at + 1, scores, taken, sum, best);
        taken.pop();
        for &(person, like) in score {
            if taken.contains(&Some(person)) {
                continue;
            }
            taken.push(Some(person));
            // Two more than the likeness: a seat is always better than none.
            seat(at + 1, scores, taken, sum + 2.0 + like, best);
            taken.pop();
        }
    }
    let scores: Vec<Vec<(usize, f32)>> = voices
        .iter()
        .map(|voice| {
            let Some(vector) = &voice.vector else {
                return Vec::new();
            };
            let mut like: Vec<(usize, f32)> = people
                .iter()
                .enumerate()
                .map(|(person, one)| (person, likeness(vector, one)))
                .filter(|(_, like)| *like >= STRANGER)
                .collect();
            // As many as there are voices to compete with: nobody further down is ever chosen.
            like.sort_by(|a, b| b.1.total_cmp(&a.1));
            like.truncate(LOCAL);
            like
        })
        .collect();
    let mut best = (-1.0, vec![None; voices.len()]);
    seat(0, &scores, &mut Vec::new(), 0.0, &mut best);
    best.1
}

/// Every person's turns out of what the windows say, in frames. Whoever is like
/// nobody stands after the last person: one more speaker, without a vector, so
/// that nobody is given those words.
fn turns(windows: &[Window], people: &[Vec<f32>], frames: usize) -> Vec<(usize, usize, usize)> {
    let mut votes = vec![vec![0_u16; frames]; people.len() + 1];
    let mut talking = vec![0_u16; frames];
    let mut looked = vec![0_u16; frames];
    for window in windows {
        let first = window.start / FRAME;
        let seats = seated(&window.voices, people);
        for at in 0..window.frames {
            let Some(slot) = looked.get_mut(first + at) else {
                break;
            };
            *slot += 1;
            for (voice, seat) in window.voices.iter().zip(&seats) {
                if voice.active.get(at).copied().unwrap_or(false) {
                    talking[first + at] += 1;
                    votes[seat.unwrap_or(people.len())][first + at] += 1;
                }
            }
        }
    }
    let mut on = vec![vec![false; frames]; people.len() + 1];
    for frame in 0..frames {
        // How many talk here, as most windows say; more than two are not told apart.
        let looked = looked[frame].max(1);
        let many = usize::from((talking[frame] + looked / 2) / looked).min(2);
        let mut order: Vec<usize> = (0..=people.len())
            .filter(|&p| votes[p][frame] > 0)
            .collect();
        order.sort_by_key(|&p| std::cmp::Reverse(votes[p][frame]));
        for person in order.into_iter().take(many) {
            on[person][frame] = true;
        }
    }
    let mut found = Vec::new();
    for (person, on) in on.iter().enumerate() {
        let mut open: Option<(usize, usize)> = None;
        for frame in (0..frames).filter(|&f| on[f]) {
            open = match open {
                Some((from, to)) if frame <= to + BRIDGE => Some((from, frame + 1)),
                Some((from, to)) => {
                    found.push((from, to, person));
                    Some((frame, frame + 1))
                }
                None => Some((frame, frame + 1)),
            };
        }
        found.extend(open.map(|(from, to)| (from, to, person)));
    }
    found.retain(|(from, to, _)| to - from >= BLIP);
    found.sort_unstable();
    found
}

/// Minimum consecutive active segmentation frames (~51 ms) required before
/// `Speakers::speech()` treats a hit as speech, suppressing isolated 1–2 frame
/// noise/rustle blips that would otherwise expand into >= 800 ms padded regions.
const MIN_SPEECH_FRAMES: usize = 3;

/// Turns per-window segmentation speech flags into padded, merged sample regions
/// restricted strictly to the selected (non-empty) windows.
fn speech_regions(
    total_samples: usize,
    spoken: &[Vec<bool>],
) -> Result<Vec<std::ops::Range<usize>>, EngineError> {
    let in_bounds = mask_padded_frames(total_samples, spoken);
    let filtered = drop_brief_speech_blips(&in_bounds, MIN_SPEECH_FRAMES);
    let regions = crate::vad::regions_where(total_samples, |sample| {
        filtered
            .get(sample / WINDOW)
            .and_then(|frames| {
                let last = frames.len().checked_sub(1)?;
                let within = ((sample % WINDOW).saturating_sub(LATER) / FRAME).min(last);
                Some(frames[within])
            })
            .unwrap_or(false)
    })?;
    Ok(clip_to_selected_windows(&regions, spoken, total_samples))
}

/// Clears predictions whose frame center falls past `total_samples` (inside the
/// zero-padded tail of a partial final window) before the minimum-run blip filter runs.
fn mask_padded_frames(total_samples: usize, spoken: &[Vec<bool>]) -> Vec<Vec<bool>> {
    spoken
        .iter()
        .enumerate()
        .map(|(window_idx, frames)| {
            let window_start = window_idx.saturating_mul(WINDOW);
            frames
                .iter()
                .enumerate()
                .map(|(frame_idx, &active)| {
                    let center = window_start
                        .saturating_add(FRAME_CENTER_OFFSET)
                        .saturating_add(frame_idx.saturating_mul(FRAME));
                    active && center < total_samples
                })
                .collect()
        })
        .collect()
}

/// Intersects sorted fallback regions with the merged union of selected (non-empty)
/// windows so downstream padding or EOF silence hysteresis never re-admits skipped loud audio.
fn clip_to_selected_windows(
    regions: &[std::ops::Range<usize>],
    spoken: &[Vec<bool>],
    total_samples: usize,
) -> Vec<std::ops::Range<usize>> {
    let mut allowed: Vec<std::ops::Range<usize>> = Vec::new();
    for (idx, frames) in spoken.iter().enumerate() {
        if frames.is_empty() {
            continue;
        }
        let start = idx.saturating_mul(WINDOW).min(total_samples);
        let end = start.saturating_add(WINDOW).min(total_samples);
        if start >= end {
            continue;
        }
        if let Some(last) = allowed.last_mut() {
            if start <= last.end {
                last.end = last.end.max(end);
                continue;
            }
        }
        allowed.push(start..end);
    }
    let mut clipped = Vec::with_capacity(regions.len());
    let mut ai = 0;
    for region in regions {
        while ai < allowed.len() && allowed[ai].end <= region.start {
            ai += 1;
        }
        let mut aj = ai;
        while aj < allowed.len() && allowed[aj].start < region.end {
            let lo = region.start.max(allowed[aj].start);
            let hi = region.end.min(allowed[aj].end);
            if lo < hi {
                clipped.push(lo..hi);
            }
            aj += 1;
        }
    }
    clipped
}

/// Clears runs of fewer than `min_run` consecutive `true` frames across adjacent
/// non-empty windows while preserving each window's frame count. An empty window
/// marks a skipped (loud) gap and breaks runs so blips on either side never merge.
fn drop_brief_speech_blips(spoken: &[Vec<bool>], min_run: usize) -> Vec<Vec<bool>> {
    let total: usize = spoken.iter().map(|window| window.len().max(1)).sum();
    let mut flat = Vec::with_capacity(total);
    let mut spans = Vec::with_capacity(spoken.len());
    for window in spoken {
        if window.is_empty() {
            flat.push(false);
            spans.push((0, 0));
        } else {
            let offset = flat.len();
            flat.extend_from_slice(window);
            spans.push((offset, window.len()));
        }
    }
    let mut i = 0;
    while i < flat.len() {
        if !flat[i] {
            i += 1;
            continue;
        }
        let start = i;
        while i < flat.len() && flat[i] {
            i += 1;
        }
        if i - start < min_run {
            flat[start..i].fill(false);
        }
    }
    spans
        .into_iter()
        .map(|(offset, len)| {
            if len == 0 {
                Vec::new()
            } else {
                flat[offset..offset + len].to_vec()
            }
        })
        .collect()
}

/// Selects `(window_index, sample_start)` pairs for `WINDOW`-sized slices whose
/// actual-sample RMS is strictly below `max_window_rms` (or all windows when `None`).
/// Fails closed (returns empty) on a non-finite or non-positive limit.
fn quiet_window_starts(samples: &[f32], max_window_rms: Option<f64>) -> Vec<(usize, usize)> {
    let window_count = samples.len().div_ceil(WINDOW);
    let limit = match max_window_rms {
        Some(limit) if limit.is_finite() && limit > 0.0 => Some(limit),
        Some(_) => return Vec::new(),
        None => None,
    };
    (0..window_count)
        .map(|idx| (idx, idx * WINDOW))
        .filter(|&(_, start)| match limit {
            None => true,
            Some(max_rms) => {
                let end = (start + WINDOW).min(samples.len());
                crate::engine::mean_square(&samples[start..end])
                    .is_some_and(|ms| ms.sqrt() < max_rms)
            }
        })
        .collect()
}

/// Validates a segmentation output tensor (`[batch, FRAMES_PER_WINDOW, 7]`, finite logits)
/// and picks each frame's top speaker combination.
fn decode_answers(
    dims: &[i64],
    scores: &[f32],
    batch: usize,
) -> Result<Vec<Vec<[bool; LOCAL]>>, EngineError> {
    let expected_batch = i64::try_from(batch)
        .map_err(|_| EngineError("the speaker model returned an unexpected shape".to_owned()))?;
    let expected_frames = i64::try_from(FRAMES_PER_WINDOW)
        .map_err(|_| EngineError("the speaker model returned an unexpected shape".to_owned()))?;
    let expected_answers = i64::try_from(ANSWERS.len())
        .map_err(|_| EngineError("the speaker model returned an unexpected shape".to_owned()))?;
    if dims.len() != 3
        || dims[0] != expected_batch
        || dims[1] != expected_frames
        || dims[2] != expected_answers
    {
        return Err(EngineError(
            "the speaker model returned an unexpected shape".to_owned(),
        ));
    }
    let frames = FRAMES_PER_WINDOW;
    let expected_len = batch
        .checked_mul(frames)
        .and_then(|n| n.checked_mul(ANSWERS.len()));
    if expected_len != Some(scores.len()) {
        return Err(EngineError(
            "the speaker model returned an unexpected shape".to_owned(),
        ));
    }
    if !scores.iter().all(|s| s.is_finite()) {
        return Err(EngineError(
            "the speaker model returned a non-finite score".to_owned(),
        ));
    }
    Ok(scores
        .chunks(frames * ANSWERS.len())
        .map(|window| {
            window
                .chunks(ANSWERS.len())
                .map(|frame| {
                    let best = (0..ANSWERS.len()).max_by(|a, b| frame[*a].total_cmp(&frame[*b]));
                    ANSWERS[best.unwrap_or(0)]
                })
                .collect()
        })
        .collect())
}

fn overlaps(range: std::ops::Range<usize>, regions: &[std::ops::Range<usize>]) -> bool {
    if range.is_empty() {
        return false;
    }
    let idx = regions.partition_point(|r| r.end <= range.start);
    regions.get(idx).is_some_and(|r| r.start < range.end)
}

/// The segmentation's seven answers: nobody, one of three, or two of them.
const ANSWERS: [[bool; LOCAL]; 7] = [
    [false, false, false],
    [true, false, false],
    [false, true, false],
    [false, false, true],
    [true, true, false],
    [true, false, true],
    [false, true, true],
];

impl Speakers {
    /// # Errors
    /// A model file that is not what its name says.
    pub fn load(
        segmentation: &Path,
        embedding: &Path,
        threads: usize,
    ) -> Result<Self, EngineError> {
        Ok(Self {
            segmentation: session(segmentation, threads)?,
            embedding: session(embedding, threads)?,
        })
    }

    /// A voice's vector, of length one; `None` for less than half a second.
    ///
    /// # Errors
    /// The model's own.
    pub fn vector(&mut self, samples: &[f32]) -> Result<Option<Vec<f32>>, EngineError> {
        if samples.len() < RATE / 2 {
            return Ok(None);
        }
        let frames = kaldi(samples, MELS);
        let shape = [1, frames.count(), MELS];
        let outputs = self
            .embedding
            .run(ort::inputs![
                "feats" => TensorRef::from_array_view((shape, frames.values.as_slice())).map_err(voices)?,
            ])
            .map_err(voices)?;
        let vector = outputs["embs"]
            .try_extract_tensor::<f32>()
            .map_err(voices)?
            .1
            .to_vec();
        Ok(unit(vector))
    }

    /// The voices of each window of `samples`, with their vectors. When `regions`
    /// is given (normalized: sorted and non-overlapping), windows outside speech
    /// are skipped and non-speech frames are masked before extracting voice vectors.
    fn windows(
        &mut self,
        samples: &[f32],
        regions: Option<&[std::ops::Range<usize>]>,
    ) -> Result<Vec<Window>, EngineError> {
        let last = samples.len().saturating_sub(WINDOW).div_ceil(STEP);
        // Starts on the frames' own grid, so that windows are laid over each other exactly.
        let mut starts: Vec<usize> = (0..=last).map(|i| i * STEP / FRAME * FRAME).collect();
        if let Some(regions) = regions {
            if regions.is_empty() {
                return Ok(Vec::new());
            }
            starts.retain(|&s| overlaps(s..(s + WINDOW).min(samples.len()), regions));
        }
        let mut found = Vec::with_capacity(starts.len());
        for batch in starts.chunks(BATCH) {
            for (mut answers, &start) in self.answers(samples, batch)?.into_iter().zip(batch) {
                let frames = answers.len();
                if let Some(regions) = regions {
                    for (at, answer) in answers.iter_mut().enumerate() {
                        let from = (start + at * FRAME + LATER).min(samples.len());
                        let to = (from + FRAME).min(samples.len());
                        if !overlaps(from..to, regions) {
                            *answer = [false; LOCAL];
                        }
                    }
                }
                let mut of_window = Vec::with_capacity(LOCAL);
                for local in 0..LOCAL {
                    let active: Vec<bool> = answers.iter().map(|a| a[local]).collect();
                    if !active.contains(&true) {
                        continue;
                    }
                    let mut sound = Vec::new();
                    let mut solo = vec![false; answers.len()];
                    for (at, answer) in answers.iter().enumerate() {
                        if answer[local] && answer.iter().filter(|on| **on).count() == 1 {
                            let from = (start + at * FRAME + LATER).min(samples.len());
                            let to = (from + FRAME).min(samples.len());
                            if to > from {
                                sound.extend_from_slice(&samples[from..to]);
                                solo[at] = true;
                            }
                        }
                    }
                    let alone = sound.len() as f32 / RATE as f32;
                    let vector = if alone >= MAKES {
                        self.vector(&sound)?
                    } else {
                        None
                    };
                    of_window.push(Voice {
                        active,
                        solo,
                        alone,
                        vector,
                    });
                }
                found.push(Window {
                    start,
                    frames,
                    voices: of_window,
                });
            }
        }
        Ok(found)
    }

    /// Where in `samples` anybody speaks, whoever it is: a second word beside the speech
    /// detector's. The track is asked once from end to end, and no voice is told apart.
    /// When `max_window_rms` is given, 10-second windows at or above that RMS are skipped
    /// without running the model, preserving timestamps for the remaining quiet windows.
    ///
    /// # Errors
    /// The model's own.
    pub fn speech(
        &mut self,
        samples: &[f32],
        max_window_rms: Option<f64>,
    ) -> Result<Vec<std::ops::Range<usize>>, EngineError> {
        let window_count = samples.len().div_ceil(WINDOW);
        let selected = quiet_window_starts(samples, max_window_rms);
        if selected.is_empty() {
            return Ok(Vec::new());
        }
        let mut spoken: Vec<Vec<bool>> = vec![Vec::new(); window_count];
        for batch in selected.chunks(BATCH) {
            let starts: Vec<usize> = batch.iter().map(|&(_, start)| start).collect();
            for (&(idx, _), scores) in batch.iter().zip(self.answers(samples, &starts)?) {
                spoken[idx] = scores.iter().map(|on| on.contains(&true)).collect();
            }
        }
        speech_regions(samples.len(), &spoken)
    }

    /// Who of three speaks in each frame of the windows that begin at `starts`.
    fn answers(
        &mut self,
        samples: &[f32],
        starts: &[usize],
    ) -> Result<Vec<Vec<[bool; LOCAL]>>, EngineError> {
        if starts.is_empty() {
            return Ok(Vec::new());
        }
        let mut input = vec![0.0; starts.len() * WINDOW];
        for (row, &start) in input.chunks_mut(WINDOW).zip(starts) {
            let heard = &samples[start.min(samples.len())..(start + WINDOW).min(samples.len())];
            row[..heard.len()].copy_from_slice(heard);
        }
        let outputs = self
            .segmentation
            .run(ort::inputs![
                "x" => TensorRef::from_array_view(([starts.len(), 1, WINDOW], input.as_slice())).map_err(voices)?,
            ])
            .map_err(voices)?;
        let y = outputs
            .get("y")
            .ok_or_else(|| EngineError("the speaker model has no output y".to_owned()))?;
        let (shape, scores) = y.try_extract_tensor::<f32>().map_err(voices)?;
        decode_answers(shape, scores, starts.len())
    }

    /// Who spoke when in `samples`.
    ///
    /// # Errors
    /// The models' own.
    pub fn hear(&mut self, samples: &[f32]) -> Result<DiarOutput, EngineError> {
        self.hear_in(samples, None)
    }

    /// Who spoke when inside `regions` of `samples`, or the whole track when
    /// `regions` is `None`. Unsorted or overlapping regions are normalized first.
    ///
    /// # Errors
    /// The models' own.
    pub fn hear_in(
        &mut self,
        samples: &[f32],
        regions: Option<&[std::ops::Range<usize>]>,
    ) -> Result<DiarOutput, EngineError> {
        let normalized = regions.map(|r| crate::vad::normalize_regions(r, samples.len()));
        if normalized
            .as_deref()
            .is_some_and(<[std::ops::Range<usize>]>::is_empty)
        {
            return Ok(DiarOutput::default());
        }
        let windows = self.windows(samples, normalized.as_deref())?;
        let mut founding = founding_voices(&windows, FOUNDS);
        if founding.is_empty() {
            founding = founding_voices(&windows, MAKES);
        }
        if founding.is_empty() {
            return Ok(DiarOutput::default());
        }
        let people = people(&founding, SAME);
        let name = |person: usize| format!("v{person}");
        let turns = turns(&windows, &people, samples.len().div_ceil(FRAME));
        let second = |frame: usize| {
            let later = if frame == 0 { 0 } else { LATER };
            (frame * FRAME + later).min(samples.len()) as f64 / RATE as f64
        };
        Ok(DiarOutput {
            speakers: people
                .into_iter()
                .enumerate()
                .filter(|(person, _)| turns.iter().any(|(.., p)| p == person))
                .map(|(person, embedding)| DiarSpeaker {
                    speaker: name(person),
                    embedding,
                })
                .collect(),
            segments: turns
                .into_iter()
                .map(|(from, to, person)| DiarSegment {
                    speaker: name(person),
                    start: second(from),
                    end: second(to),
                })
                .collect(),
        })
    }
}

fn voices(error: ort::Error) -> EngineError {
    failed("the voice models", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A vector near axis `person`, `off` away from it.
    fn near(person: usize, off: f32) -> Vec<f32> {
        let mut vector = vec![0.0; 8];
        vector[person] = 1.0;
        vector[7] = off;
        unit(vector).expect("a length")
    }

    fn voice(range: std::ops::Range<usize>, person: usize) -> Voice {
        let active: Vec<bool> = (0..592).map(|f| range.contains(&f)).collect();
        Voice {
            solo: active.clone(),
            active,
            alone: 5.0,
            vector: Some(near(person, 0.1)),
        }
    }

    fn window(start: usize, voices: Vec<Voice>) -> Window {
        Window {
            start,
            frames: 592,
            voices,
        }
    }

    #[test]
    fn as_many_people_are_found_as_there_are_voices_and_the_longest_heard_is_first() {
        let vectors: Vec<Vec<f32>> = (0..30)
            .map(|i| near(if i % 3 == 0 { 1 } else { 0 }, (i % 5) as f32 * 0.1))
            .collect();
        let heard: Vec<(&[f32], f64)> = vectors.iter().map(|v| (v.as_slice(), 4.0)).collect();
        let people = people(&heard, SAME);
        assert_eq!(people.len(), 2);
        assert!(likeness(&people[0], &near(0, 0.2)) > 0.95);
    }

    #[test]
    fn a_long_talk_grouped_in_pieces_finds_the_same_people() {
        let vectors: Vec<Vec<f32>> = (0..2_300).map(|i| near(i % 3, 0.1)).collect();
        let heard: Vec<(&[f32], f64)> = vectors.iter().map(|v| (v.as_slice(), 4.0)).collect();
        assert_eq!(people(&heard, SAME).len(), 3);
    }

    #[test]
    fn two_voices_that_are_a_little_alike_stay_two() {
        let mut other = vec![0.0; 8];
        (other[0], other[1]) = (0.5, 0.866);
        let (a, b) = (near(0, 0.0), other);
        let heard: Vec<(&[f32], f64)> = (0..20)
            .map(|i| {
                (
                    if i % 2 == 0 {
                        a.as_slice()
                    } else {
                        b.as_slice()
                    },
                    4.0,
                )
            })
            .collect();
        assert_eq!(people(&heard, SAME).len(), 2);
    }

    /// Two people whose voices are 0.46 alike in the mean, each spread out so that
    /// the middles of the two are 0.6 alike and more.
    #[test]
    fn people_are_told_apart_by_the_mean_of_their_pairs_and_not_by_their_middles() {
        let spread = |person: usize, i: usize| {
            let mut vector = vec![0.0; 40];
            vector[0] = 0.68;
            vector[1 + person] = 0.53;
            vector[3 + (i % 18) * 2 + person] = 0.507;
            unit(vector).expect("a length")
        };
        let vectors: Vec<Vec<f32>> = (0..2_400).map(|i| spread(i % 2, i / 2)).collect();
        let heard: Vec<(&[f32], f64)> = vectors.iter().map(|v| (v.as_slice(), 4.0)).collect();
        let found = people(&heard, SAME);
        assert_eq!(found.len(), 2);
        assert!(
            likeness(&found[0], &found[1]) > SAME,
            "the middles alone would join them"
        );
    }

    #[test]
    fn a_voice_like_nobody_is_not_given_to_somebody() {
        let people = vec![near(0, 0.0), near(1, 0.0)];
        assert_eq!(seated(&[voice(0..200, 5)], &people), [None]);
    }

    #[test]
    fn a_stranger_has_turns_of_their_own_and_nobody_else_gets_them() {
        let people = vec![near(0, 0.0), near(1, 0.0)];
        let windows = vec![window(0, vec![voice(0..200, 0), voice(250..400, 5)])];
        assert_eq!(turns(&windows, &people, 592), [(0, 200, 0), (250, 400, 2)]);
    }

    #[test]
    fn a_long_talk_of_noise_comes_to_an_end() {
        let noise = |i: usize| {
            let mut vector = vec![0.0; 64];
            (0..6).for_each(|k| {
                vector[(i * (k * 7 + 3) + k * k * 11) % 64] += 1.0 + (i % (k + 5)) as f32
            });
            unit(vector).expect("a length")
        };
        let vectors: Vec<Vec<f32>> = (0..2_300).map(noise).collect();
        let heard: Vec<(&[f32], f64)> = vectors.iter().map(|v| (v.as_slice(), 4.0)).collect();
        assert!(people(&heard, SAME).len() <= MOST);
    }

    #[test]
    fn a_hundred_people_cost_a_window_no_more_than_three() {
        let people: Vec<Vec<f32>> = (0..400).map(|i| near(i % 7, i as f32 * 0.01)).collect();
        let voices = [voice(0..200, 0), voice(200..300, 1), voice(300..400, 2)];
        let begun = std::time::Instant::now();
        assert!(seated(&voices, &people).iter().all(Option::is_some));
        assert!(begun.elapsed() < std::time::Duration::from_millis(100));
    }

    #[test]
    fn two_voices_of_one_window_are_never_one_person() {
        let people = vec![near(0, 0.0), near(1, 0.0)];
        let mut second = voice(300..500, 0);
        // More like the first person, and a little like the second.
        let mut between = near(0, 0.0);
        between[1] = 0.5;
        second.vector = unit(between);
        let seats = seated(&[voice(0..200, 0), second], &people);
        assert_eq!(seats, [Some(0), Some(1)]);
    }

    #[test]
    fn who_talks_at_once_has_a_turn_each() {
        let people = vec![near(0, 0.0), near(1, 0.0)];
        let windows = vec![window(0, vec![voice(0..300, 0), voice(200..500, 1)])];
        assert_eq!(turns(&windows, &people, 592), [(0, 300, 0), (200, 500, 1)]);
    }

    #[test]
    fn a_short_silence_does_not_end_a_turn_and_a_blip_is_none() {
        let people = vec![near(0, 0.0)];
        let mut spoken = voice(0..100, 0);
        spoken.active[130..200].fill(true);
        spoken.active[400..410].fill(true);
        assert_eq!(
            turns(&[window(0, vec![spoken])], &people, 592),
            [(0, 200, 0)]
        );
    }

    #[test]
    fn silent_or_masked_evaluated_windows_still_vote_in_looked() {
        let people = vec![near(0, 0.0)];
        // One positive window plus two evaluated windows with zero active voices:
        // 1/3 talking must round down to 0 instead of becoming 1/1 unanimous.
        let windows = vec![
            window(0, vec![voice(0..200, 0)]),
            window(0, Vec::new()),
            window(0, Vec::new()),
        ];
        assert!(turns(&windows, &people, 592).is_empty());
    }

    #[test]
    fn proportional_floor_uses_total_heard_before_truncation() {
        // 2,000 mutually distinct 2-hot unit vectors in 64D: max pairwise cosine is 0.50 (< SAME/CENTROID_SAME).
        let mut vectors = Vec::with_capacity(2_000);
        'outer: for i in 0..64 {
            for j in (i + 1)..64 {
                let mut v = vec![0.0_f32; 64];
                v[i] = 1.0;
                v[j] = 1.0;
                vectors.push(unit(v).expect("unit"));
                if vectors.len() == 2_000 {
                    break 'outer;
                }
            }
        }
        // Total heard = 6.5 + 4.0 + 1998*0.375 = 759.75 s -> floor = 0.008 * 759.75 = 6.078 s (< 8.0 cap).
        // Truncating to AT_ONCE first would see only 384.75 s -> floor 3.078 s and wrongly keep 4.0 s.
        let mut heard: Vec<(&[f32], f64)> = Vec::with_capacity(2_000);
        heard.push((vectors[0].as_slice(), 6.5));
        heard.push((vectors[1].as_slice(), 4.0));
        for v in &vectors[2..] {
            heard.push((v.as_slice(), 0.375));
        }
        assert_eq!(people(&heard, SAME).len(), 1);
    }

    #[test]
    fn boundary_speakers_keep_the_same_effective_duration_as_middle_speakers() {
        // 20-minute recording on the exact implemented window grid with pyannote's 589-frame output.
        let samples_len = 1_200 * RATE;
        let win_frames = 589;
        let last = samples_len.saturating_sub(WINDOW).div_ceil(STEP);
        let starts: Vec<usize> = (0..=last).map(|i| i * STEP / FRAME * FRAME).collect();
        let end_frame = starts.last().copied().unwrap_or(0) / FRAME + win_frames;
        let v0 = near(0, 0.0);
        let v1 = near(1, 0.0);

        let build = |s1_range: std::ops::Range<usize>| -> Vec<Window> {
            starts
                .iter()
                .map(|&start| {
                    let first = start / FRAME;
                    let mut voices = Vec::new();
                    for (who, vec) in [(false, &v0), (true, &v1)] {
                        let solo: Vec<bool> = (0..win_frames)
                            .map(|at| s1_range.contains(&(first + at)) == who)
                            .collect();
                        let count = solo.iter().filter(|&&on| on).count();
                        if count == 0 {
                            continue;
                        }
                        let alone = (count * FRAME) as f32 / RATE as f32;
                        voices.push(Voice {
                            active: solo.clone(),
                            solo,
                            alone,
                            vector: (alone >= MAKES).then(|| vec.clone()),
                        });
                    }
                    Window {
                        start,
                        frames: win_frames,
                        voices,
                    }
                })
                .collect()
        };

        // 8.20125 s of speech (486 frames, just above the 8 s cap) must be kept identically
        // at beginning, middle, and end; 7.7625 s (460 frames, just below) must be dropped.
        let just_above_cap = 486;
        for range in [
            0..just_above_cap,
            (end_frame / 2 - just_above_cap / 2)..(end_frame / 2 + just_above_cap / 2),
            (end_frame - just_above_cap)..end_frame,
        ] {
            let windows = build(range.clone());
            let founding = founding_voices(&windows, FOUNDS);
            let s1_s: f64 = founding
                .iter()
                .filter(|(v, _)| *v == v1.as_slice())
                .map(|(_, s)| *s)
                .sum();
            assert!(
                (s1_s - (just_above_cap * FRAME) as f64 / RATE as f64).abs() < 1e-6,
                "expected exact 8.201 s at {range:?}, got {s1_s}"
            );
            assert_eq!(
                people(&founding, SAME).len(),
                2,
                "8.2 s speaker at {range:?}"
            );
        }

        let just_below_cap = 460;
        for range in [
            0..just_below_cap,
            (end_frame / 2 - just_below_cap / 2)..(end_frame / 2 + just_below_cap / 2),
            (end_frame - just_below_cap)..end_frame,
        ] {
            let windows = build(range.clone());
            let founding = founding_voices(&windows, FOUNDS);
            assert_eq!(people(&founding, SAME).len(), 1, "7.76 s blip at {range:?}");
        }

        // Short two-window recording (10.11375 s -> 598 in-bounds frames): 95 consecutive solo
        // frames (1.603 s, above FOUNDS = 1.5 s and LEAST = 1.25 s) must keep exact duration at
        // beginning, middle, and end even when the neighboring overlapping window falls below FOUNDS.
        let short_samples: usize = 161_820;
        let short_last = short_samples.saturating_sub(WINDOW).div_ceil(STEP);
        let short_starts: Vec<usize> = (0..=short_last).map(|i| i * STEP / FRAME * FRAME).collect();
        let short_end = (short_samples - LATER).div_ceil(FRAME);
        let build_short = |s1_range: std::ops::Range<usize>| -> Vec<Window> {
            short_starts
                .iter()
                .map(|&start| {
                    let first = start / FRAME;
                    let mut voices = Vec::new();
                    for (who, vec) in [(false, &v0), (true, &v1)] {
                        let solo: Vec<bool> = (0..win_frames)
                            .map(|at| {
                                let g = first + at;
                                g < short_end && s1_range.contains(&g) == who
                            })
                            .collect();
                        let count = solo.iter().filter(|&&on| on).count();
                        if count == 0 {
                            continue;
                        }
                        let alone = (count * FRAME) as f32 / RATE as f32;
                        voices.push(Voice {
                            active: solo.clone(),
                            solo,
                            alone,
                            vector: (alone >= MAKES).then(|| vec.clone()),
                        });
                    }
                    Window {
                        start,
                        frames: win_frames,
                        voices,
                    }
                })
                .collect()
        };
        let n95 = 95;
        let mid95 = short_end / 2 - n95 / 2;
        for range in [0..n95, mid95..(mid95 + n95), (short_end - n95)..short_end] {
            let windows = build_short(range.clone());
            let founding = founding_voices(&windows, FOUNDS);
            let s1_s: f64 = founding
                .iter()
                .filter(|(v, _)| *v == v1.as_slice())
                .map(|(_, s)| *s)
                .sum();
            assert!(
                (s1_s - (n95 * FRAME) as f64 / RATE as f64).abs() < 1e-6,
                "expected exact 1.603 s at {range:?}, got {s1_s}"
            );
            assert_eq!(
                people(&founding, SAME).len(),
                2,
                "1.6 s speaker at {range:?}"
            );
        }

        // Exact proportional cutoff (0.8%): 12,000 in-bounds frames (3,240,360 samples = 202.5 s)
        // with a second speaker occupying exactly 96 frames (1.62 s == 0.8% of 202.5 s) must be
        // retained identically at beginning, middle, and end (no float-rounding placement drift),
        // while 95 frames (1.603125 s < 1.62 s) must be dropped at all three.
        let exact_samples: usize = 3_240_360;
        let exact_last = exact_samples.saturating_sub(WINDOW).div_ceil(STEP);
        let exact_starts: Vec<usize> = (0..=exact_last).map(|i| i * STEP / FRAME * FRAME).collect();
        let exact_end = (exact_samples - LATER).div_ceil(FRAME);
        assert_eq!(exact_end, 12_000);
        let build_exact = |s1_range: std::ops::Range<usize>| -> Vec<Window> {
            exact_starts
                .iter()
                .map(|&start| {
                    let first = start / FRAME;
                    let mut voices = Vec::new();
                    for (who, vec) in [(false, &v0), (true, &v1)] {
                        let solo: Vec<bool> = (0..win_frames)
                            .map(|at| {
                                let g = first + at;
                                g < exact_end && s1_range.contains(&g) == who
                            })
                            .collect();
                        let count = solo.iter().filter(|&&on| on).count();
                        if count == 0 {
                            continue;
                        }
                        let alone = (count * FRAME) as f32 / RATE as f32;
                        voices.push(Voice {
                            active: solo.clone(),
                            solo,
                            alone,
                            vector: (alone >= MAKES).then(|| vec.clone()),
                        });
                    }
                    Window {
                        start,
                        frames: win_frames,
                        voices,
                    }
                })
                .collect()
        };
        let exact_96 = 96;
        let mid_96 = exact_end / 2 - exact_96 / 2;
        for range in [
            0..exact_96,
            mid_96..(mid_96 + exact_96),
            (exact_end - exact_96)..exact_end,
        ] {
            let windows = build_exact(range.clone());
            let founding = founding_voices(&windows, FOUNDS);
            assert_eq!(
                people(&founding, SAME).len(),
                2,
                "exact 0.8% (96 frames) speaker at {range:?}"
            );
        }
        let below_95 = 95;
        let mid_95 = exact_end / 2 - below_95 / 2;
        for range in [
            0..below_95,
            mid_95..(mid_95 + below_95),
            (exact_end - below_95)..exact_end,
        ] {
            let windows = build_exact(range.clone());
            let founding = founding_voices(&windows, FOUNDS);
            assert_eq!(
                people(&founding, SAME).len(),
                1,
                "below 0.8% (95 frames) speaker at {range:?}"
            );
        }
    }

    #[test]
    fn noisy_shards_of_one_person_are_rejoined_by_their_unit_centroids() {
        // One person recorded under high acoustic variance: intra-shard pairwise
        // likeness is 0.565 (>= SAME), cross-shard pairwise mean is 0.462 (< SAME),
        // yet the unit centroids of the two shards are 0.79 alike (>= CENTROID_SAME).
        let shard = |cluster: usize, i: usize| {
            let mut v = vec![0.0; 48];
            v[0] = 0.68;
            v[1 + cluster] = 0.32;
            v[4 + (i % 20) * 2 + cluster] = 0.66;
            unit(v).expect("a length")
        };
        let vectors: Vec<Vec<f32>> = (0..120).map(|i| shard(i % 2, i / 2)).collect();
        let heard: Vec<(&[f32], f64)> = vectors.iter().map(|v| (v.as_slice(), 4.0)).collect();
        assert_eq!(people(&heard, SAME).len(), 1);
    }

    #[test]
    fn brief_blips_are_dropped_on_long_recordings_while_short_speakers_stay_on_short_ones() {
        // Long talk (600 s of person 0, 2 s of a blip -> < 0.8% share = 4.8 s)
        let p0 = near(0, 0.0);
        let p1 = near(1, 0.0);
        let mut long_heard: Vec<(&[f32], f64)> = vec![(p0.as_slice(), 5.0); 120];
        long_heard.push((p1.as_slice(), 2.0));
        assert_eq!(people(&long_heard, SAME).len(), 1);

        // Short talk (50 s of person 0): same 2 s speaker is well above LEAST (1.25 s) -> kept.
        let mut short_heard: Vec<(&[f32], f64)> = vec![(p0.as_slice(), 5.0); 10];
        short_heard.push((p1.as_slice(), 2.0));
        assert_eq!(people(&short_heard, SAME).len(), 2);
    }

    #[test]
    fn overlaps_matches_sorted_half_open_regions() {
        let regions = [100..200, 400..500];
        assert!(!overlaps(0..100, &regions));
        assert!(overlaps(50..101, &regions));
        assert!(!overlaps(200..400, &regions));
        assert!(overlaps(450..451, &regions));
        assert!(!overlaps(500..600, &regions));
        assert!(!overlaps(150..150, &regions));
    }

    #[test]
    fn speech_regions_bridge_the_window_seam_and_stay_empty_when_silent() {
        // Pyannote segmentation emits 589 frames per 10 s window; continuous speech across
        // the 10 s seam must join into one region rather than splitting at `WINDOW`.
        let frames_per_window = 589;
        let mut first = vec![false; frames_per_window];
        let mut second = vec![false; frames_per_window];
        first[400..].fill(true);
        second[..200].fill(true);
        let regions = speech_regions(2 * WINDOW, &[first, second]).expect("ok");
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(regions[0].start < WINDOW && regions[0].end > WINDOW);

        let silent = vec![vec![false; frames_per_window]; 2];
        assert!(speech_regions(2 * WINDOW, &silent).expect("ok").is_empty());

        let exact_window = vec![vec![true; frames_per_window]];
        assert_eq!(
            speech_regions(WINDOW, &exact_window).expect("ok"),
            vec![0..WINDOW]
        );
    }

    #[test]
    fn speech_regions_drop_brief_blips_and_ignore_zero_padded_tail_frames() {
        let frames_per_window = 589;
        // Isolated 1-frame and 2-frame noise blips are suppressed.
        let mut blips = vec![false; frames_per_window];
        blips[100] = true;
        blips[300..302].fill(true);
        assert!(speech_regions(WINDOW, &[blips]).expect("ok").is_empty());

        // A 3-frame burst across the 10 s seam (2 + 1) is preserved.
        let mut first = vec![false; frames_per_window];
        let mut second = vec![false; frames_per_window];
        first[frames_per_window - 2..].fill(true);
        second[0] = true;
        let seam = speech_regions(2 * WINDOW, &[first, second]).expect("ok");
        assert_eq!(seam.len(), 1, "{seam:?}");

        // Activity solely in the zero-padded tail past `total_samples` never leaks in.
        let total = WINDOW + 2 * RATE; // 12 s total: window 1 ends at ~118 frames
        let silent = vec![false; frames_per_window];
        let mut tail_only = vec![false; frames_per_window];
        tail_only[300..].fill(true);
        assert!(speech_regions(total, &[silent, tail_only])
            .expect("ok")
            .is_empty());

        // A 1-frame or 2-frame real blip at EOF followed by active frames whose centers
        // fall in zero padding must NOT combine to survive the 3-frame minimum-run filter.
        // Frame centers sit at `FRAME_CENTER_OFFSET + i * FRAME = 495 + i * 270`:
        // frames 1, 2, 3 have centers 765, 1035, 1305.
        let mut straddling = vec![false; frames_per_window];
        straddling[1..4].fill(true);
        assert!(speech_regions(
            WINDOW + 800,
            &[vec![false; frames_per_window], straddling.clone()]
        )
        .expect("ok")
        .is_empty());
        // At `WINDOW + 1_200`, frame 3's interval start (1170) is < 1200, but its center
        // (1305) lies in padding, leaving only 2 real frames -> still suppressed.
        assert!(speech_regions(
            WINDOW + 1_200,
            &[vec![false; frames_per_window], straddling]
        )
        .expect("ok")
        .is_empty());
    }

    #[test]
    fn decode_answers_validates_3d_shape_and_rejects_non_finite_scores() {
        // Valid `[1, FRAMES_PER_WINDOW, 7]`: frame 0 silent (index 0), frame 1 speaker 0 (index 1).
        let mut valid = vec![0.0_f32; FRAMES_PER_WINDOW * ANSWERS.len()];
        valid[0] = 1.0;
        valid[ANSWERS.len() + 1] = 1.0;
        let decoded = decode_answers(&[1, FRAMES_PER_WINDOW as i64, 7], &valid, 1).expect("valid");
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].len(), FRAMES_PER_WINDOW);
        assert_eq!(decoded[0][0], ANSWERS[0]);
        assert_eq!(decoded[0][1], ANSWERS[1]);

        // Zero frames, incompatible frame count (`[1, 3, 7]`), transposed, wrong rank, and
        // mismatched length all fail.
        assert!(decode_answers(&[1, 0, 7], &[], 1).is_err());
        assert!(decode_answers(&[1, 3, 7], &vec![0.0_f32; 3 * ANSWERS.len()], 1).is_err());
        assert!(decode_answers(&[1, 7, FRAMES_PER_WINDOW as i64], &valid, 1).is_err());
        assert!(decode_answers(&[FRAMES_PER_WINDOW as i64, 7], &valid, 1).is_err());
        assert!(decode_answers(&[1, FRAMES_PER_WINDOW as i64, 7], &valid[..7], 1).is_err());

        // Non-finite logits (+NaN, -NaN, +inf, -inf) must error rather than fabricate speech.
        for bad in [f32::NAN, -f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut corrupted = valid.clone();
            corrupted[6] = bad;
            assert!(
                decode_answers(&[1, FRAMES_PER_WINDOW as i64, 7], &corrupted, 1).is_err(),
                "expected error for {bad}"
            );
        }
    }

    #[test]
    fn quiet_window_starts_skips_loud_and_corrupt_windows_including_partial_tails() {
        let limit = 0.039_810_717_055_349_73_f64; // -28 dBFS
                                                  // Window 0: quiet (-40 dBFS), Window 1: loud (-20 dBFS), Window 2: quiet (-40 dBFS),
                                                  // Window 3: partial 1 s loud tail (-20 dBFS) — must not be diluted by zero-padding.
        let mut samples = vec![0.01_f32; 3 * WINDOW + RATE];
        samples[WINDOW..2 * WINDOW].fill(0.1_f32);
        samples[3 * WINDOW..].fill(0.1_f32);
        assert_eq!(
            quiet_window_starts(&samples, Some(limit)),
            vec![(0, 0), (2, 2 * WINDOW)]
        );
        // Without a limit, all four windows are selected.
        assert_eq!(quiet_window_starts(&samples, None).len(), 4);

        // Exact limit is skipped; non-finite sample in a quiet window skips that window.
        let mut at_limit = vec![limit as f32; WINDOW];
        assert!(quiet_window_starts(&at_limit, Some(limit)).is_empty());
        at_limit.fill(0.01_f32);
        at_limit[42] = f32::NAN;
        assert!(quiet_window_starts(&at_limit, Some(limit)).is_empty());

        // Non-positive or non-finite limits fail closed.
        let quiet = vec![0.01_f32; WINDOW];
        for bad in [0.0, -0.1, f64::NAN, f64::INFINITY] {
            assert!(quiet_window_starts(&quiet, Some(bad)).is_empty());
        }
    }

    #[test]
    fn speech_regions_preserve_timestamps_and_break_blip_runs_across_skipped_windows() {
        let frames_per_window = 589;
        // 2-frame blip at the end of window 0 + skipped window 1 + 1-frame blip at start of
        // window 2 must NOT merge across the 10 s skipped gap.
        let mut w0 = vec![false; frames_per_window];
        let mut w2 = vec![false; frames_per_window];
        w0[frames_per_window - 2..].fill(true);
        w2[0] = true;
        assert!(speech_regions(3 * WINDOW, &[w0, Vec::new(), w2])
            .expect("ok")
            .is_empty());

        // Real speech in window 2 after skipped window 1 stays aligned to `2 * WINDOW..3 * WINDOW`.
        let w0_silent = vec![false; frames_per_window];
        let mut w2_speech = vec![false; frames_per_window];
        w2_speech[200..250].fill(true);
        let regions = speech_regions(3 * WINDOW, &[w0_silent, Vec::new(), w2_speech]).expect("ok");
        assert_eq!(regions.len(), 1, "{regions:?}");
        assert!(
            regions[0].start >= 2 * WINDOW && regions[0].end <= 3 * WINDOW,
            "expected region inside window 2, got {regions:?}"
        );

        // Padding from speech right against an interior skipped loud window never spills into it.
        let mut w0_edge = vec![false; frames_per_window];
        w0_edge[frames_per_window - 5..].fill(true);
        let mut w2_edge = vec![false; frames_per_window];
        w2_edge[..5].fill(true);
        let interior = speech_regions(3 * WINDOW, &[w0_edge, Vec::new(), w2_edge]).expect("ok");
        assert_eq!(interior.len(), 2, "{interior:?}");
        assert!(
            interior[0].end <= WINDOW,
            "spilled into window 1: {interior:?}"
        );
        assert!(
            interior[1].start >= 2 * WINDOW,
            "spilled into window 1: {interior:?}"
        );

        // EOF silence hysteresis (< MIN_SILENCE trailing skipped loud window) never swallows
        // the skipped trailing window.
        let mut w0_tail_edge = vec![false; frames_per_window];
        w0_tail_edge[frames_per_window - 3..].fill(true);
        let eof = speech_regions(WINDOW + RATE, &[w0_tail_edge, Vec::new()]).expect("ok");
        assert_eq!(eof.len(), 1, "{eof:?}");
        assert!(eof[0].end <= WINDOW, "swallowed skipped tail: {eof:?}");
    }
}
