//! One transcription from its plan to its text, in the order every machine
//! takes (AD-339): each part's tracks and length, then decoding, speech and
//! speakers track by track, then the bank's names.
//!
//! Who asked for it, what a surface sees of it and where the text is written
//! are the caller's. So the Mac's window and a runner without one hear the
//! same recording the same way, and differ in their engine alone.

use super::assemble::{assemble, AssembleContext, PartResult};
use super::bank::Bank;
use super::engine::{EngineError, SpeechEngine, TranscriptionLanguage};
use super::model::{EngineStamp, PartTrack, SourcePart, Transcript, TranscriptSource};
use super::models::ModelSet;
use super::plan::TranscriptionPlan;
use super::progress::PartLoad;
use super::vm::TranscriptionPhase;

/// Who watches a job while it hears, and may end it between two steps. A step
/// of the engine is never cut short.
pub trait Watch {
    /// How the caller says that a job ended without a text.
    type Stop: From<EngineError>;

    /// Asked before every step.
    ///
    /// # Errors
    /// The caller's own reason to end the job here.
    fn check(&self) -> Result<(), Self::Stop>;

    /// A step begins: `track` (from 0) of `part` (from 1) of `parts`.
    fn step(&self, phase: TranscriptionPhase, part: u32, parts: u32, track: usize);

    /// Every part's length and tracks are known, before the first is heard.
    fn loads(&self, _parts: &[PartLoad]) {}
}

/// What the engine heard of a whole plan, and which files and tracks it was.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Heard {
    pub tracks: Vec<PartResult>,
    pub parts: Vec<SourcePart>,
}

/// Hear every part of `plan`. The engine's models are loaded by the caller.
///
/// # Errors
/// What the engine refused, or what [`Watch::check`] ended the job with.
pub fn hear<W: Watch>(
    engine: &dyn SpeechEngine,
    plan: &TranscriptionPlan,
    language: TranscriptionLanguage,
    watch: &W,
) -> Result<Heard, W::Stop> {
    let parts = u32::try_from(plan.parts.len()).unwrap_or(u32::MAX);

    // A metadata read per file, so the whole job is known before its first step.
    watch.step(TranscriptionPhase::Decoding, 1, parts, 0);
    let mut probed_parts = Vec::with_capacity(plan.parts.len());
    for part in &plan.parts {
        watch.check()?;
        let probed = engine.audio_tracks(&part.file)?;
        let duration = probed
            .iter()
            .map(|track| track.duration_s)
            .fold(0.0_f64, f64::max);
        probed_parts.push((duration, part.resolve(&probed)));
    }
    watch.loads(
        &probed_parts
            .iter()
            .map(|(duration, roles)| PartLoad {
                duration: *duration,
                tracks: roles.len(),
            })
            .collect::<Vec<_>>(),
    );

    let mut heard = Heard::default();
    let mut offset = 0.0_f64;
    for (index, (part, (duration, roles))) in plan.parts.iter().zip(probed_parts).enumerate() {
        let number = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let mut heard_s = 0.0_f64;
        for (nth, (track, origin)) in roles.iter().enumerate() {
            watch.check()?;
            watch.step(TranscriptionPhase::Decoding, number, parts, nth);
            let samples = engine.decode(&part.file, *track, None)?;
            heard_s = heard_s.max(engine.length(duration, samples.len()));
            watch.check()?;
            watch.step(TranscriptionPhase::Transcribing, number, parts, nth);
            let asr = engine.transcribe(&samples, language)?;
            // The microphone is diarized too: someone beside the person
            // recording is a voice of their own (AD-345).
            watch.check()?;
            watch.step(TranscriptionPhase::Diarizing, number, parts, nth);
            let diar = Some(engine.diarize(&samples)?);
            heard.tracks.push(PartResult {
                offset,
                origin: *origin,
                asr,
                diar,
            });
        }
        let duration = if roles.is_empty() { duration } else { heard_s };
        heard.parts.push(SourcePart {
            file: part.relative_name(),
            offset,
            duration,
            tracks: roles
                .iter()
                .map(|(track, origin)| PartTrack {
                    track: track.index(),
                    origin: *origin,
                })
                .collect(),
        });
        offset += duration;
    }
    watch.check()?;
    Ok(heard)
}

/// The transcript of what was heard: the bank's names and terms on it, dated
/// by the recording where it says when it was heard, and by `now` where not.
#[must_use]
pub fn write_up(
    plan: &TranscriptionPlan,
    heard: Heard,
    bank: Option<&Bank>,
    set: &ModelSet,
    language: TranscriptionLanguage,
    engine: &dyn SpeechEngine,
    now: impl FnOnce() -> String,
) -> Transcript {
    let Heard { tracks, parts } = heard;
    assemble(
        &tracks,
        bank,
        bank.map_or(&[][..], |bank| &bank.terms[..]),
        AssembleContext {
            source: TranscriptSource {
                kind: plan.source,
                files: parts.iter().map(|part| part.file.clone()).collect(),
                parts,
                title: plan.title(),
            },
            created_at: plan.recorded_at.clone().unwrap_or_else(now),
            engine: EngineStamp {
                asr: set.asr_dir.clone(),
                diarizer: set.diarizer_dir.clone(),
                embedding: set.embedding_model.clone(),
                program: None,
            },
            language,
            same_voice: engine.same_voice(),
            same_across_files: engine.same_across_files(),
        },
    )
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::path::{Path, PathBuf};

    use super::super::engine::{
        AsrOutput, AsrToken, AudioTrackInfo, DiarOutput, DiarSegment, DiarSpeaker,
        EngineUnavailable, TrackSelect,
    };
    use super::super::model::SourceKind;
    use super::super::plan::PlanPart;
    use super::*;

    /// Says one word a file and has one voice; the engine is not what is proved here.
    struct OneWord;

    impl SpeechEngine for OneWord {
        fn availability(&self) -> Result<(), EngineUnavailable> {
            Ok(())
        }
        fn load(&self, _: &Path, _: &ModelSet) -> Result<(), EngineError> {
            Ok(())
        }
        fn audio_tracks(&self, media: &Path) -> Result<Vec<AudioTrackInfo>, EngineError> {
            if media.ends_with("broken.mp3") {
                return Err(EngineError("not audio".to_owned()));
            }
            Ok(vec![AudioTrackInfo {
                index: 0,
                channels: 1,
                duration_s: 10.0,
            }])
        }
        fn decode(
            &self,
            _: &Path,
            _: TrackSelect,
            _: Option<(f64, f64)>,
        ) -> Result<Vec<f32>, EngineError> {
            Ok(vec![0.0; 16])
        }
        fn transcribe(
            &self,
            _: &[f32],
            _: TranscriptionLanguage,
        ) -> Result<AsrOutput, EngineError> {
            Ok(AsrOutput {
                text: "hello".to_owned(),
                confidence: 1.0,
                tokens: vec![AsrToken {
                    text: " hello".to_owned(),
                    start: 1.0,
                    end: 2.0,
                    confidence: 1.0,
                }],
            })
        }
        fn diarize(&self, _: &[f32]) -> Result<DiarOutput, EngineError> {
            Ok(DiarOutput {
                segments: vec![DiarSegment {
                    speaker: "a".to_owned(),
                    start: 0.0,
                    end: 9.0,
                }],
                speakers: vec![DiarSpeaker {
                    speaker: "a".to_owned(),
                    embedding: vec![1.0, 0.0],
                }],
            })
        }
        fn embed(&self, _: &[f32]) -> Result<Option<Vec<f32>>, EngineError> {
            Ok(None)
        }
    }

    #[derive(Debug, PartialEq)]
    enum Stop {
        Ended,
        Engine(String),
    }

    impl From<EngineError> for Stop {
        fn from(error: EngineError) -> Self {
            Self::Engine(error.0)
        }
    }

    /// Lets `left` checks pass, then ends the job.
    struct Watching {
        left: Cell<usize>,
        steps: RefCell<Vec<(TranscriptionPhase, u32)>>,
        loads: Cell<usize>,
    }

    fn watching(left: usize) -> Watching {
        Watching {
            left: Cell::new(left),
            steps: RefCell::new(Vec::new()),
            loads: Cell::new(0),
        }
    }

    impl Watch for Watching {
        type Stop = Stop;
        fn check(&self) -> Result<(), Stop> {
            let left = self.left.get().checked_sub(1).ok_or(Stop::Ended)?;
            self.left.set(left);
            Ok(())
        }
        fn step(&self, phase: TranscriptionPhase, part: u32, _: u32, _: usize) {
            self.steps.borrow_mut().push((phase, part));
        }
        fn loads(&self, parts: &[PartLoad]) {
            self.loads.set(parts.len());
        }
    }

    fn plan(files: &[&str], recorded_at: Option<&str>) -> TranscriptionPlan {
        TranscriptionPlan {
            out_json: PathBuf::from("/drive/2026-10-20 1403 omi/transcript.json"),
            out_md: PathBuf::from("/drive/2026-10-20 1403 omi/transcript.md"),
            parts: files
                .iter()
                .map(|file| PlanPart {
                    file: Path::new("/drive/2026-10-20 1403 omi").join(file),
                    tracks: Vec::new(),
                    devices: None,
                })
                .collect(),
            source: SourceKind::Recording,
            recorded_at: recorded_at.map(str::to_owned),
        }
    }

    #[test]
    fn the_second_file_is_heard_after_the_first_and_stands_after_it() {
        let watch = watching(usize::MAX);
        let plan = plan(&["a.mp3", "b.mp3"], Some("2026-10-20T14:03:07+02:00"));
        let heard = hear(&OneWord, &plan, TranscriptionLanguage::Auto, &watch).expect("heard");
        let transcript = write_up(
            &plan,
            heard,
            None,
            &ModelSet::default(),
            TranscriptionLanguage::Auto,
            &OneWord,
            || panic!("a recording that says when it was heard is dated by that"),
        );
        assert_eq!(transcript.source.files, ["a.mp3", "b.mp3"]);
        assert_eq!(
            transcript.source.title.as_deref(),
            Some("2026-10-20 1403 omi")
        );
        assert_eq!(transcript.created_at, "2026-10-20T14:03:07+02:00");
        let starts: Vec<f64> = transcript
            .utterances
            .iter()
            .map(|line| line.start)
            .collect();
        assert_eq!(starts, [1.0, 11.0]);
        assert_eq!(
            transcript.speakers.len(),
            1,
            "one voice in both files is one speaker"
        );
        assert_eq!(watch.loads.get(), 2);
        assert_eq!(
            watch.steps.into_inner()[1..],
            [
                (TranscriptionPhase::Decoding, 1),
                (TranscriptionPhase::Transcribing, 1),
                (TranscriptionPhase::Diarizing, 1),
                (TranscriptionPhase::Decoding, 2),
                (TranscriptionPhase::Transcribing, 2),
                (TranscriptionPhase::Diarizing, 2),
            ]
        );
    }

    #[test]
    fn a_job_ended_before_a_step_does_not_begin_it() {
        // One check for the length, one before decoding, none before speech.
        let watch = watching(2);
        let plan = plan(&["a.mp3"], None);
        let ended = hear(&OneWord, &plan, TranscriptionLanguage::Auto, &watch);
        assert_eq!(ended, Err(Stop::Ended));
        assert_eq!(
            watch.steps.into_inner().last(),
            Some(&(TranscriptionPhase::Decoding, 1))
        );
    }

    #[test]
    fn a_file_the_engine_refuses_ends_the_job_before_anything_is_heard() {
        let watch = watching(usize::MAX);
        let plan = plan(&["a.mp3", "broken.mp3"], None);
        let refused = hear(&OneWord, &plan, TranscriptionLanguage::Auto, &watch);
        assert_eq!(refused, Err(Stop::Engine("not audio".to_owned())));
        assert_eq!(watch.steps.into_inner().len(), 1);
    }
}
