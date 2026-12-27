//! Parakeet TDT: a buffer in, its pieces of words with times out.

use std::path::Path;

use keeper_recordings::transcription::{AsrOutput, AsrToken, EngineError};
use ort::session::Session;
use ort::value::TensorRef;

use crate::engine::{failed, session};
use crate::features::nemo;
use crate::RATE;

const MELS: usize = 128;
/// One step of the encoder: eight frames of 10 ms.
const STEP_S: f64 = 0.08;
const ENCODED: usize = 1_024;
const HIDDEN: usize = 640;
const LAYERS: usize = 2;
/// The model's own durations of a piece, in steps: 0 to 4.
const DURATIONS: usize = 5;
/// The most pieces one step may hold, so that a loop of the model ends.
const PIECES_A_STEP: usize = 10;

/// The longest piece of sound heard at once, and how far back from its end a
/// quiet place to cut at is looked for.
const PIECE: usize = 40 * RATE;
const LOOK_BACK: usize = 15 * RATE;
/// The width a quiet place is measured over.
const QUIET: usize = RATE / 5;

pub struct Speech {
    encoder: Session,
    decoder: Session,
    joiner: Session,
    vocabulary: Vec<String>,
}

/// Where `samples` are cut: at the quietest place near the end of each piece.
fn cuts(samples: &[f32]) -> Vec<std::ops::Range<usize>> {
    let mut pieces = Vec::new();
    let mut from = 0;
    while samples.len() - from > PIECE {
        let end = from + PIECE;
        let begin = end - LOOK_BACK;
        let quietest = (begin..end - QUIET)
            .step_by(QUIET / 2)
            .min_by(|a, b| {
                let loud = |at: &usize| samples[*at..at + QUIET].iter().map(|s| s * s).sum::<f32>();
                loud(a).total_cmp(&loud(b))
            })
            .unwrap_or(end - QUIET);
        pieces.push(from..quietest + QUIET / 2);
        from = quietest + QUIET / 2;
    }
    pieces.push(from..samples.len());
    pieces
}

fn vocabulary(text: &str) -> Result<Vec<String>, EngineError> {
    let mut words = Vec::new();
    for line in text.lines().filter(|line| !line.is_empty()) {
        let entry = line
            .rsplit_once(' ')
            .and_then(|(word, id)| Some((word, id.parse::<usize>().ok()?)));
        match entry {
            Some((word, id)) if id == words.len() => words.push(word.to_owned()),
            _ => {
                return Err(EngineError(
                    "the speech model's list of words is broken".to_owned(),
                ))
            }
        }
    }
    Ok(words)
}

fn best(scores: &[f32]) -> usize {
    scores
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map_or(0, |(i, _)| i)
}

/// How likely `chosen` is among `scores`.
fn sure(scores: &[f32], chosen: usize) -> f32 {
    let top = scores[chosen];
    1.0 / scores.iter().map(|s| (s - top).exp()).sum::<f32>()
}

/// What the decoder remembers of the pieces so far.
struct Memory {
    states: [Vec<f32>; 2],
    output: Vec<f32>,
}

impl Speech {
    /// # Errors
    /// A model file that is not what its name says.
    pub fn load(dir: &Path, threads: usize) -> Result<Self, EngineError> {
        let words = std::fs::read_to_string(dir.join("tokens.txt"))
            .map_err(|e| failed("the speech model's list of words", e))?;
        Ok(Self {
            encoder: session(&dir.join("encoder.int8.onnx"), threads)?,
            decoder: session(&dir.join("decoder.int8.onnx"), 1)?,
            joiner: session(&dir.join("joiner.int8.onnx"), 1)?,
            vocabulary: vocabulary(&words)?,
        })
    }

    /// The words in `samples`.
    ///
    /// # Errors
    /// The model's own.
    pub fn hear(&mut self, samples: &[f32]) -> Result<AsrOutput, EngineError> {
        if samples.is_empty() {
            return self.hear_regions(samples, &[]);
        }
        let whole = 0..samples.len();
        self.hear_regions(samples, std::slice::from_ref(&whole))
    }

    /// The words in `regions` of `samples`, keeping each word's time in the
    /// whole track. Unsorted or overlapping regions are normalized first, and
    /// separated regions always begin a new word.
    ///
    /// # Errors
    /// The model's own.
    pub fn hear_regions(
        &mut self,
        samples: &[f32],
        regions: &[std::ops::Range<usize>],
    ) -> Result<AsrOutput, EngineError> {
        let normalized = crate::vad::normalize_regions(regions, samples.len());
        let mut tokens: Vec<AsrToken> = Vec::new();
        for region in normalized {
            let slice = &samples[region.start..region.end];
            let mut region_tokens = Vec::new();
            for piece in cuts(slice) {
                let offset = (region.start + piece.start) as f64 / RATE as f64;
                let until = (region.start + piece.end) as f64 / RATE as f64;
                for mut token in self.piece(&slice[piece])? {
                    token.start = (token.start + offset).min(until);
                    token.end = (token.end + offset).min(until);
                    region_tokens.push(token);
                }
            }
            if !tokens.is_empty() {
                start_new_word(&mut region_tokens);
            }
            tokens.extend(region_tokens);
        }
        let confidence = if tokens.is_empty() {
            0.0
        } else {
            tokens.iter().map(|t| t.confidence).sum::<f32>() / tokens.len() as f32
        };
        let text: String = tokens.iter().map(|t| t.text.as_str()).collect();
        Ok(AsrOutput {
            text: text.replace('\u{2581}', " ").trim().to_owned(),
            confidence,
            tokens,
        })
    }

    fn piece(&mut self, samples: &[f32]) -> Result<Vec<AsrToken>, EngineError> {
        let frames = nemo(samples, MELS);
        if frames.count() == 0 {
            return Ok(Vec::new());
        }
        let shape = [1, MELS, frames.count()];
        let length = [frames.count() as i64];
        let encoded: Vec<f32> = {
            let outputs = self
                .encoder
                .run(ort::inputs![
                    "audio_signal" => TensorRef::from_array_view((shape, frames.values.as_slice())).map_err(speech)?,
                    "length" => TensorRef::from_array_view(([1_usize], length.as_slice())).map_err(speech)?,
                ])
                .map_err(speech)?;
            outputs["outputs"]
                .try_extract_tensor::<f32>()
                .map_err(speech)?
                .1
                .to_vec()
        };
        let steps = encoded.len() / ENCODED;
        let blank = self.vocabulary.len() - 1;
        let empty = vec![0.0; LAYERS * HIDDEN];
        let mut memory = self.remember(blank, &[empty.clone(), empty])?;
        let mut tokens = Vec::new();
        let (mut step, mut here) = (0, 0);
        let mut at = vec![0.0_f32; ENCODED];
        while step < steps {
            for (i, slot) in at.iter_mut().enumerate() {
                *slot = encoded[i * steps + step];
            }
            let scores = self.join(&at, &memory.output)?;
            let (pieces, durations) = scores.split_at(scores.len() - DURATIONS);
            let piece = best(pieces);
            let mut lasts = best(durations);
            if piece == blank {
                lasts = lasts.max(1);
            } else {
                here += 1;
                tokens.push(AsrToken {
                    text: self.vocabulary[piece].clone(),
                    start: step as f64 * STEP_S,
                    end: (step + lasts.max(1)) as f64 * STEP_S,
                    confidence: sure(pieces, piece),
                });
                memory = self.remember(piece, &memory.states)?;
                if here >= PIECES_A_STEP {
                    lasts = lasts.max(1);
                }
            }
            if lasts > 0 {
                here = 0;
            }
            step += lasts;
        }
        Ok(tokens)
    }

    fn remember(&mut self, piece: usize, states: &[Vec<f32>; 2]) -> Result<Memory, EngineError> {
        let target = [i32::try_from(piece).unwrap_or(i32::MAX)];
        let shape = [LAYERS, 1, HIDDEN];
        let outputs = self
            .decoder
            .run(ort::inputs![
                "targets" => TensorRef::from_array_view(([1_usize, 1], target.as_slice())).map_err(speech)?,
                "target_length" => TensorRef::from_array_view(([1_usize], [1_i32].as_slice())).map_err(speech)?,
                "states.1" => TensorRef::from_array_view((shape, states[0].as_slice())).map_err(speech)?,
                "onnx::Slice_3" => TensorRef::from_array_view((shape, states[1].as_slice())).map_err(speech)?,
            ])
            .map_err(speech)?;
        let read = |name: &str| -> Result<Vec<f32>, EngineError> {
            let value = outputs
                .get(name)
                .ok_or_else(|| EngineError(format!("the speech model has no {name}")))?;
            Ok(value
                .try_extract_tensor::<f32>()
                .map_err(speech)?
                .1
                .to_vec())
        };
        Ok(Memory {
            output: read("outputs")?,
            states: [read("states")?, read("162")?],
        })
    }

    fn join(&mut self, encoded: &[f32], decoded: &[f32]) -> Result<Vec<f32>, EngineError> {
        let outputs = self
            .joiner
            .run(ort::inputs![
                "encoder_outputs" => TensorRef::from_array_view(([1, ENCODED, 1], encoded)).map_err(speech)?,
                "decoder_outputs" => TensorRef::from_array_view(([1, HIDDEN, 1], decoded)).map_err(speech)?,
            ])
            .map_err(speech)?;
        let scores = outputs["outputs"]
            .try_extract_tensor::<f32>()
            .map_err(speech)?
            .1
            .to_vec();
        if scores.len() != self.vocabulary.len() + DURATIONS {
            return Err(EngineError(
                "the speech model does not fit its list of words".to_owned(),
            ));
        }
        Ok(scores)
    }
}

/// Marks the first piece of a separated speech region as a new word so
/// downstream word assembly never glues it (or its timestamp) onto the
/// previous region's last word.
fn start_new_word(tokens: &mut [AsrToken]) {
    if let Some(first) = tokens.first_mut() {
        if !first.text.starts_with(['\u{2581}', ' ', '\t', '\n']) {
            first.text.insert(0, '\u{2581}');
        }
    }
}

fn speech(error: ort::Error) -> EngineError {
    failed("the speech model", error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_talk_is_cut_where_it_is_quiet_and_nothing_is_lost() {
        let mut talk = vec![0.2_f32; 100 * RATE];
        for quiet in [30 * RATE, 61 * RATE] {
            talk[quiet..quiet + RATE].fill(0.0);
        }
        let pieces = cuts(&talk);
        assert_eq!(pieces.first().map(|p| p.start), Some(0));
        assert_eq!(pieces.last().map(|p| p.end), Some(talk.len()));
        assert!(pieces.windows(2).all(|p| p[0].end == p[1].start));
        assert!(pieces.iter().all(|p| p.len() <= PIECE));
        let first = pieces[0].end;
        assert!((30 * RATE..=31 * RATE).contains(&first), "{first}");
        assert!((61 * RATE..=62 * RATE).contains(&pieces[1].end));
    }

    #[test]
    fn a_short_one_is_one_piece() {
        assert_eq!(cuts(&vec![0.1; RATE]), vec![0..RATE]);
    }

    #[test]
    fn a_list_of_words_with_a_hole_is_refused() {
        assert!(vocabulary("a 0\nb 2\n").is_err());
        assert_eq!(vocabulary("a 0\n\u{2581}b 1\n").map(|v| v.len()), Ok(2));
    }

    #[test]
    fn how_sure_a_piece_is_is_its_share() {
        assert!((sure(&[0.0, 0.0], 0) - 0.5).abs() < 1e-6);
        assert!(sure(&[9.0, 0.0, 0.0], 0) > 0.99);
    }

    #[test]
    fn separated_regions_never_merge_into_one_word() {
        let token = |text: &str, start: f64, end: f64| AsrToken {
            text: text.to_owned(),
            start,
            end,
            confidence: 0.9,
        };
        let mut tokens = vec![token("\u{2581}hello", 1.0, 1.5)];
        let mut next_region = vec![token("", 20.0, 20.0), token("world", 20.0, 20.5)];
        start_new_word(&mut next_region);
        tokens.extend(next_region);
        let words = keeper_recordings::transcription::words::words_from_tokens(&tokens);
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].text, "hello");
        assert_eq!(words[0].end, 1.5);
        assert_eq!(words[1].text, "world");
        assert_eq!(words[1].start, 20.0);
    }
}
