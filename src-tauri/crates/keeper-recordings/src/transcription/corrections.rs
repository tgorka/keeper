//! A person's corrections to a transcript (AD-347). Pure edits: the shell
//! reads the file, applies one of these, writes it back and re-renders the
//! markdown. None of them touches the bank — confirming a speaker is what
//! the shell turns into a bank sample, from the speaker's clip. Every one
//! marks the transcript [`Transcript::corrected`], so a re-run never
//! overwrites a person's work.

use std::collections::HashSet;

use super::assemble::refresh_clips;
use super::bank::Person;
use super::dictionary::{suggestions, DictionarySuggestion};
use super::model::{MatchStatus, Speaker, Transcript, Utterance, SELF_SPEAKER_ID};
use super::plan::TrackOrigin;
use super::words::{join_words, Word};

/// Counts of biometric & identity references scrubbed from one transcript when
/// forgetting a person (`AD-9`, `INV-4`, `INV-5`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TranscriptForgetCounts {
    pub speakers_cleared: usize,
    pub vectors_removed: usize,
    pub candidates_removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CorrectionError {
    #[error("That line is no longer in the transcript ({0}).")]
    UnknownUtterance(String),
    #[error("That speaker is no longer in the transcript ({0}).")]
    UnknownSpeaker(String),
    #[error("A speaker cannot be merged into itself.")]
    SameSpeaker,
    #[error("A line cannot be emptied; reassign it instead.")]
    EmptyText,
    #[error("A line heard on your microphone cannot move to a voice from the call, or back.")]
    CrossOrigin,
    #[error("A line splits between two of its words.")]
    SplitPoint,
}

fn utterance_index(t: &Transcript, id: &str) -> Result<usize, CorrectionError> {
    t.utterances
        .iter()
        .position(|utterance| utterance.id == id)
        .ok_or_else(|| CorrectionError::UnknownUtterance(id.to_owned()))
}

fn speaker_index(t: &Transcript, id: &str) -> Result<usize, CorrectionError> {
    t.speakers
        .iter()
        .position(|speaker| speaker.id == id)
        .ok_or_else(|| CorrectionError::UnknownSpeaker(id.to_owned()))
}

/// The microphone and the call are different tracks: a line, and a voice's
/// embedding, never cross between them. System and mixed audio may.
fn crosses_origin(left: TrackOrigin, right: TrackOrigin) -> bool {
    (left == TrackOrigin::Microphone) != (right == TrackOrigin::Microphone)
}

/// Replace an utterance's text. `asrText` keeps what the recognizer heard;
/// the words keep their timings when the count is unchanged and are spread
/// evenly over the old span when it is not. Returns the one-word
/// substitutions the dictionary could learn from the edit.
pub fn edit_utterance(
    mut t: Transcript,
    id: &str,
    text: &str,
) -> Result<(Transcript, Vec<DictionarySuggestion>), CorrectionError> {
    let index = utterance_index(&t, id)?;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(CorrectionError::EmptyText);
    }
    let text = tokens.join(" ");
    let utterance = &mut t.utterances[index];
    if utterance.text == text {
        return Ok((t, Vec::new()));
    }
    let offered = suggestions(&utterance.text, &text);
    if tokens.len() == utterance.words.len() {
        for (word, token) in utterance.words.iter_mut().zip(&tokens) {
            (*token).clone_into(&mut word.text);
        }
    } else {
        let step = (utterance.end - utterance.start) / tokens.len() as f64;
        utterance.words = tokens
            .iter()
            .enumerate()
            .map(|(position, token)| Word {
                text: (*token).to_owned(),
                start: utterance.start + step * position as f64,
                end: utterance.start + step * (position + 1) as f64,
                confidence: 1.0,
            })
            .collect();
    }
    utterance.text = text;
    utterance.edited = true;
    t.corrected = true;
    Ok((t, offered))
}

/// Say an utterance was spoken by another (existing) speaker — one heard on
/// the same side of the call ([`CorrectionError::CrossOrigin`]).
pub fn reassign_utterance(
    mut t: Transcript,
    id: &str,
    speaker: &str,
) -> Result<Transcript, CorrectionError> {
    let index = utterance_index(&t, id)?;
    let target = speaker_index(&t, speaker)?;
    if crosses_origin(t.utterances[index].origin, t.speakers[target].origin) {
        return Err(CorrectionError::CrossOrigin);
    }
    speaker.clone_into(&mut t.utterances[index].speaker);
    settle(&mut t);
    Ok(t)
}

/// Two speakers are one voice: every line of `from` becomes `into`'s. A
/// voice from the microphone and one from the call are never one
/// ([`CorrectionError::CrossOrigin`]), and `into` only takes `from`'s
/// embedding when it has none and both were heard on the same track. When
/// both name the same person, `from` is gone afterwards — it has nothing
/// left that `into` does not carry; otherwise it stays, lineless, so the
/// merge can be undone.
pub fn merge_speakers(
    mut t: Transcript,
    from: &str,
    into: &str,
) -> Result<Transcript, CorrectionError> {
    if from == into {
        return Err(CorrectionError::SameSpeaker);
    }
    let source = speaker_index(&t, from)?;
    let target = speaker_index(&t, into)?;
    let (source_origin, target_origin) = (t.speakers[source].origin, t.speakers[target].origin);
    if crosses_origin(source_origin, target_origin) {
        return Err(CorrectionError::CrossOrigin);
    }
    if t.speakers[target].embedding.is_none() && source_origin == target_origin {
        t.speakers[target].embedding = t.speakers[source].embedding.clone();
    }
    for utterance in t.utterances.iter_mut().filter(|u| u.speaker == from) {
        into.clone_into(&mut utterance.speaker);
    }
    let person = t.speakers[source].person_id.as_deref();
    if person.is_some() && person == t.speakers[target].person_id.as_deref() {
        t.speakers.remove(source);
    }
    settle(&mut t);
    Ok(t)
}

/// A person confirmed who a speaker is. When another speaker heard on the
/// same track, with lines of its own, already names that person, the two
/// are one voice: this speaker's lines move to that one
/// ([`merge_speakers`]), this speaker is gone and that one is confirmed. A
/// voice from the microphone and one from the call stay two speakers even
/// when they name the same person.
pub fn assign_speaker(
    mut t: Transcript,
    speaker: &str,
    person: &Person,
) -> Result<Transcript, CorrectionError> {
    let index = speaker_index(&t, speaker)?;
    let origin = t.speakers[index].origin;
    let same_person = t.speakers.iter().position(|other| {
        other.id != speaker
            && other.origin == origin
            && other.person_id.as_deref() == Some(person.id.as_str())
            && t.utterances.iter().any(|u| u.speaker == other.id)
    });
    let target = match same_person {
        Some(target) => {
            let into = t.speakers[target].id.clone();
            t = merge_speakers(t, speaker, &into)?;
            t.speakers.retain(|absorbed| absorbed.id != speaker);
            speaker_index(&t, &into)?
        }
        None => index,
    };
    let entry = &mut t.speakers[target];
    entry.person_id = Some(person.id.clone());
    entry.name = Some(person.name.clone());
    entry.status = MatchStatus::Confirmed;
    entry.candidates.clear();
    t.corrected = true;
    Ok(t)
}

/// Name a speaker in this transcript only; an empty name clears it.
pub fn rename_speaker_label(
    mut t: Transcript,
    speaker: &str,
    name: &str,
) -> Result<Transcript, CorrectionError> {
    let index = speaker_index(&t, speaker)?;
    let name = name.trim();
    t.speakers[index].name = (!name.is_empty()).then(|| name.to_owned());
    t.corrected = true;
    Ok(t)
}

/// A voice the diarizer did not tell apart: a new speaker heard on `origin`,
/// `S<n>` one past the highest `S<n>`, with no lines, person, embedding or
/// clip yet — lines move to it by [`reassign_utterance`], on its own side of
/// the call only. An empty label is none. Answers the new speaker's id.
pub fn add_speaker(
    mut t: Transcript,
    origin: TrackOrigin,
    label: Option<&str>,
) -> (Transcript, String) {
    let highest = t
        .speakers
        .iter()
        .filter_map(|speaker| speaker.id.strip_prefix('S')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    let id = format!("S{}", highest + 1);
    t.speakers.push(Speaker {
        id: id.clone(),
        origin,
        person_id: None,
        name: label
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .map(str::to_owned),
        status: MatchStatus::Unknown,
        score: None,
        candidates: Vec::new(),
        embedding: None,
        clip: None,
    });
    t.corrected = true;
    (t, id)
}

/// Cut a line in two before its `word_index`th word: the words before stay,
/// the rest become a new line right after it — same speaker, same track.
/// Each half takes its times from its words and its text from its words
/// re-joined. An untouched line's `asrText` is cut at the same word when
/// the recognizer's words are the line's words one for one; otherwise (an
/// edit, or a dictionary term that joined words) the whole `asrText` stays
/// on the first half and the second half's is its own text. Answers the
/// new line's id.
pub fn split_utterance(
    mut t: Transcript,
    utterance_id: &str,
    word_index: usize,
) -> Result<(Transcript, String), CorrectionError> {
    let index = utterance_index(&t, utterance_id)?;
    let id = next_utterance_id(&t);
    let first = &mut t.utterances[index];
    if word_index == 0 || word_index >= first.words.len() {
        return Err(CorrectionError::SplitPoint);
    }
    let words = first.words.split_off(word_index);
    let text = join_words(&words);
    let asr_split = {
        let tokens: Vec<&str> = first.asr_text.split_whitespace().collect();
        (!first.edited && tokens.len() == word_index + words.len()).then(|| {
            (
                tokens[..word_index].join(" "),
                tokens[word_index..].join(" "),
            )
        })
    };
    let asr_text = match asr_split {
        Some((kept, moved)) => {
            first.asr_text = kept;
            moved
        }
        None => text.clone(),
    };
    first.start = first.words[0].start;
    first.end = first.words[word_index - 1].end;
    first.text = join_words(&first.words);
    let second = Utterance {
        id: id.clone(),
        speaker: first.speaker.clone(),
        origin: first.origin,
        start: words[0].start,
        end: words[words.len() - 1].end,
        text,
        asr_text,
        edited: first.edited,
        words,
    };
    t.utterances.insert(index + 1, second);
    settle(&mut t);
    Ok((t, id))
}

/// A line the recognizer missed, said by `speaker_id`, right after
/// `after_id`: it starts and ends where that line ends (never past the start
/// of the line after it) and has no words and no `asrText` — nothing was
/// heard. Answers the new line's id.
pub fn insert_utterance_after(
    mut t: Transcript,
    after_id: &str,
    speaker_id: &str,
    text: &str,
) -> Result<(Transcript, String), CorrectionError> {
    let index = utterance_index(&t, after_id)?;
    let speaker = speaker_index(&t, speaker_id)?;
    let tokens: Vec<&str> = text.split_whitespace().collect();
    if tokens.is_empty() {
        return Err(CorrectionError::EmptyText);
    }
    let at = t
        .utterances
        .get(index + 1)
        .map_or(t.utterances[index].end, |next| {
            t.utterances[index].end.min(next.start)
        });
    let line = Utterance {
        id: next_utterance_id(&t),
        speaker: speaker_id.to_owned(),
        origin: t.speakers[speaker].origin,
        start: at,
        end: at,
        text: tokens.join(" "),
        asr_text: String::new(),
        edited: true,
        words: Vec::new(),
    };
    let id = line.id.clone();
    t.utterances.insert(index + 1, line);
    settle(&mut t);
    Ok((t, id))
}

/// `u<n>` one past the highest `u<n>` in the transcript, so an id is never
/// given to two lines.
fn next_utterance_id(t: &Transcript) -> String {
    let highest = t
        .utterances
        .iter()
        .filter_map(|utterance| utterance.id.strip_prefix('u')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    format!("u{}", highest + 1)
}

/// After lines moved: re-pick every clip — the lines a clip came from may
/// have just gone to someone else. A speaker left without a line is kept,
/// with its embedding, person and identity, so the move can be undone.
fn settle(t: &mut Transcript) {
    t.corrected = true;
    refresh_clips(t);
}

/// Remove every biometric and identity reference to any id in `person_ids`
/// from `t` (AD-9, INV-4, INV-5):
/// - clears `person_id`, `name`, `score`, `embedding`, and `clip` on speakers
///   assigned to a forgotten id, resetting `status` to `MatchStatus::Me` on
///   `ME` or `MatchStatus::Unknown` on any other speaker;
/// - strips every matching `Candidate` from every speaker's candidate list
///   (resetting `Suggested` to `Unknown` when no candidates remain, or
///   updating `score` to the top remaining candidate);
/// - leaves all utterances, timings, `asrText`, and `source` media intact.
///
/// Returns `None` when `t` contains no reference to `person_ids`, so callers
/// never rewrite unrelated transcripts.
pub fn forget_person_in_transcript(
    mut t: Transcript,
    person_ids: &HashSet<&str>,
) -> Option<(Transcript, TranscriptForgetCounts)> {
    if person_ids.is_empty() {
        return None;
    }
    let mut counts = TranscriptForgetCounts::default();
    let mut changed = false;

    for speaker in &mut t.speakers {
        let was_top_candidate = speaker
            .candidates
            .first()
            .is_some_and(|candidate| person_ids.contains(candidate.person_id.as_str()));
        let before_candidates = speaker.candidates.len();
        speaker
            .candidates
            .retain(|candidate| !person_ids.contains(candidate.person_id.as_str()));
        let removed_candidates = before_candidates.saturating_sub(speaker.candidates.len());
        if removed_candidates > 0 {
            changed = true;
            counts.candidates_removed += removed_candidates;
        }

        let assigned_forgotten = speaker
            .person_id
            .as_deref()
            .is_some_and(|id| person_ids.contains(id));
        if assigned_forgotten {
            changed = true;
            counts.speakers_cleared += 1;
            if speaker.embedding.take().is_some() {
                counts.vectors_removed += 1;
            }
            speaker.person_id = None;
            speaker.name = None;
            speaker.score = None;
            speaker.clip = None;
            speaker.candidates.clear();
            speaker.status = if speaker.id == SELF_SPEAKER_ID {
                MatchStatus::Me
            } else {
                MatchStatus::Unknown
            };
        } else if speaker.person_id.is_none() && removed_candidates > 0 {
            // Unassigned speakers (including `keeper-transcribe` `propose_only` matches and
            // `ME` suggestions) carry the speaker's biometric embedding and clip even when
            // `person_id` is `None`. Scrub vector/clip/score whenever the forgotten person was
            // the top candidate or no other candidate remains (`INV-5`).
            if was_top_candidate || speaker.candidates.is_empty() {
                if speaker.embedding.take().is_some() {
                    counts.vectors_removed += 1;
                }
                speaker.name = None;
                speaker.clip = None;
                speaker.score = None;
                speaker.candidates.clear();
                speaker.status = if speaker.id == SELF_SPEAKER_ID {
                    MatchStatus::Me
                } else {
                    MatchStatus::Unknown
                };
            } else if speaker.status == MatchStatus::Suggested {
                speaker.score = speaker.candidates.first().map(|top| top.score);
            }
        }
    }

    if changed {
        // Mark corrected so an automatic re-transcription pass never overwrites
        // the scrubbed transcript and re-extracts the forgotten speaker's vector.
        t.corrected = true;
        Some((t, counts))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::assemble::tests::{asr, ctx};
    use crate::transcription::assemble::{assemble, best_clip, PartResult};
    use crate::transcription::bank::tests::person;
    use crate::transcription::engine::{DiarOutput, DiarSegment, DiarSpeaker};

    fn transcript() -> Transcript {
        let segments = [("a", 0.0, 3.0), ("b", 5.0, 9.0)]
            .map(|(speaker, start, end)| DiarSegment {
                speaker: speaker.to_owned(),
                start,
                end,
            })
            .to_vec();
        let mut output = asr("we met tom gorker today", 0.0, 0.5);
        output
            .tokens
            .extend(asr("nice to meet you all", 5.0, 0.5).tokens);
        assemble(
            &[PartResult {
                offset: 0.0,
                origin: TrackOrigin::Mixed,
                asr: output,
                diar: Some(DiarOutput {
                    segments,
                    speakers: Vec::new(),
                }),
            }],
            None,
            &[],
            ctx(&[]),
        )
    }

    #[test]
    fn an_edit_keeps_what_was_heard_and_marks_itself() {
        let t = transcript();
        let (t, offered) = edit_utterance(t, "u1", "We met Tom Gorka today.").expect("edit");
        let u = &t.utterances[0];
        assert_eq!(u.text, "We met Tom Gorka today.");
        assert_eq!(u.asr_text, "we met tom gorker today");
        assert!(u.edited);
        assert_eq!(u.words[3].text, "Gorka");
        assert_eq!(
            (u.words[3].start, u.words[3].end),
            (1.5, 1.9),
            "same count keeps timings"
        );
        assert_eq!(offered.len(), 1);
        assert_eq!(
            (offered[0].from.as_str(), offered[0].to.as_str()),
            ("gorker", "Gorka")
        );

        let (t, _) = edit_utterance(t, "u1", "Hello").expect("edit");
        let u = &t.utterances[0];
        assert_eq!(u.words.len(), 1);
        assert_eq!((u.words[0].start, u.words[0].end), (u.start, u.end));
        assert_eq!(
            u.asr_text, "we met tom gorker today",
            "asrText survives every edit"
        );
        assert_eq!(
            edit_utterance(t, "u1", "  "),
            Err(CorrectionError::EmptyText)
        );
    }

    #[test]
    fn a_speaker_left_without_lines_is_kept_so_the_move_can_be_undone() {
        let t = transcript();
        assert_eq!(t.speakers.len(), 2);
        let t = reassign_utterance(t, "u2", "S1").expect("reassign");
        assert!(t.utterances.iter().all(|u| u.speaker == "S1"));
        assert_eq!(t.speakers.len(), 2, "S2 stays, lineless");
        assert_eq!(t.speaker("S2").and_then(|s| s.clip.clone()), None);
        let t = reassign_utterance(t, "u2", "S2").expect("and back");
        assert_eq!(t.utterances[1].speaker, "S2");
        assert!(matches!(
            reassign_utterance(t, "u2", "S9"),
            Err(CorrectionError::UnknownSpeaker(_))
        ));
    }

    #[test]
    fn merging_and_assigning_speakers() {
        let t = merge_speakers(transcript(), "S2", "S1").expect("merge");
        assert_eq!(t.speakers.len(), 2);
        assert!(t.utterances.iter().all(|u| u.speaker == "S1"));
        assert_eq!(
            merge_speakers(t.clone(), "S1", "S1"),
            Err(CorrectionError::SameSpeaker)
        );
        let ada = person("A", "Ada", false, "");
        let t = assign_speaker(t, "S1", &ada).expect("assign");
        let s1 = t.speaker("S1").expect("S1");
        assert_eq!(s1.status, MatchStatus::Confirmed);
        assert_eq!(
            (s1.person_id.as_deref(), s1.name.as_deref()),
            (Some("A"), Some("Ada"))
        );
        let t = rename_speaker_label(t, "S1", "  ").expect("rename");
        assert_eq!(t.speaker("S1").and_then(|s| s.name.clone()), None);
    }

    #[test]
    fn every_correction_marks_the_transcript_corrected() {
        let fresh = transcript();
        assert!(!fresh.corrected);
        let ada = person("A", "Ada", false, "");
        let corrections: [Transcript; 7] = [
            edit_utterance(fresh.clone(), "u1", "hello")
                .expect("edit")
                .0,
            reassign_utterance(fresh.clone(), "u2", "S1").expect("reassign"),
            merge_speakers(fresh.clone(), "S2", "S1").expect("merge"),
            assign_speaker(fresh.clone(), "S1", &ada).expect("assign"),
            rename_speaker_label(fresh.clone(), "S1", "Bo").expect("rename"),
            split_utterance(fresh.clone(), "u1", 1).expect("split").0,
            insert_utterance_after(fresh.clone(), "u1", "S1", "hm")
                .expect("insert")
                .0,
        ];
        for (index, t) in corrections.iter().enumerate() {
            assert!(t.corrected, "correction {index}");
        }
        let (unchanged, _) =
            edit_utterance(fresh.clone(), "u1", &fresh.utterances[0].text).expect("no-op");
        assert!(!unchanged.corrected, "saving the same text changes nothing");
    }

    /// The call's voice S1 (embedding [1, 0]) and the microphone's ME.
    fn call_and_mic() -> Transcript {
        const TRACKS: &[(Option<u32>, TrackOrigin)] = &[
            (Some(0), TrackOrigin::System),
            (Some(1), TrackOrigin::Microphone),
        ];
        assemble(
            &[
                PartResult {
                    offset: 0.0,
                    origin: TrackOrigin::System,
                    asr: asr("one two three four five six seven eight", 0.0, 0.5),
                    diar: Some(DiarOutput {
                        segments: vec![DiarSegment {
                            speaker: "x".to_owned(),
                            start: 0.0,
                            end: 4.0,
                        }],
                        speakers: vec![DiarSpeaker {
                            speaker: "x".to_owned(),
                            embedding: vec![1.0, 0.0],
                        }],
                    }),
                },
                PartResult {
                    offset: 0.0,
                    origin: TrackOrigin::Microphone,
                    // Longer than the call's stretch: only the track rule
                    // keeps it out of the call voice's clip.
                    asr: asr("my own words here now again and again once more", 10.0, 0.6),
                    diar: None,
                },
            ],
            None,
            &[],
            ctx(&[("screen-0000.mov", 0.0, 30.0, TRACKS)]),
        )
    }

    #[test]
    fn a_line_or_a_voice_never_crosses_between_the_microphone_and_the_call() {
        let t = call_and_mic();
        let mic_line = t
            .utterances
            .iter()
            .find(|u| u.speaker == "ME")
            .map(|u| u.id.clone())
            .expect("a mic line");
        assert_eq!(
            merge_speakers(t.clone(), "S1", "ME"),
            Err(CorrectionError::CrossOrigin)
        );
        assert_eq!(
            merge_speakers(t.clone(), "ME", "S1"),
            Err(CorrectionError::CrossOrigin)
        );
        assert_eq!(
            reassign_utterance(t.clone(), &mic_line, "S1"),
            Err(CorrectionError::CrossOrigin)
        );
        assert_eq!(
            reassign_utterance(t.clone(), "u1", "ME"),
            Err(CorrectionError::CrossOrigin)
        );
        assert_eq!(
            CorrectionError::CrossOrigin.to_string(),
            "A line heard on your microphone cannot move to a voice from the call, or back."
        );
    }

    #[test]
    fn a_clip_is_cut_only_from_lines_heard_on_the_speakers_own_track() {
        let mut t = call_and_mic();
        // A file from before lines carried their track, or a hand edit: the
        // microphone's line filed under the call's voice.
        for utterance in t.utterances.iter_mut().filter(|u| u.speaker == "ME") {
            "S1".clone_into(&mut utterance.speaker);
        }
        let clip = best_clip(&t, "S1").expect("clip");
        assert_eq!(clip.track, Some(0));
        assert!(
            clip.start < 1.0 && clip.end < 4.5,
            "the call's own stretch, not the longer mic line: {clip:?}"
        );
    }

    #[test]
    fn a_merge_within_one_side_carries_the_embedding_only_on_the_same_track() {
        let mut t = call_and_mic();
        let mut s2 = t.speaker("S1").expect("S1").clone();
        s2.id = "S2".to_owned();
        s2.origin = TrackOrigin::Mixed;
        s2.embedding = None;
        t.speakers.push(s2);
        let merged = merge_speakers(t.clone(), "S1", "S2").expect("system into mixed");
        assert_eq!(
            merged.speaker("S2").and_then(|s| s.embedding.clone()),
            None,
            "a system voice's embedding does not become a mixed one's"
        );
        t.speakers.last_mut().expect("S2").origin = TrackOrigin::System;
        let merged = merge_speakers(t, "S1", "S2").expect("same track");
        assert!(merged
            .speaker("S2")
            .and_then(|s| s.embedding.clone())
            .is_some());
    }

    #[test]
    fn confirming_a_second_voice_as_a_person_already_named_merges_it_away() {
        let ada = person("A", "Ada", false, "");
        let t = assign_speaker(transcript(), "S1", &ada).expect("assign S1");
        let t = assign_speaker(t, "S2", &ada).expect("assign S2");
        assert!(
            t.utterances.iter().all(|u| u.speaker == "S1"),
            "S2's lines joined S1"
        );
        let s1 = t.speaker("S1").expect("S1 survives");
        assert_eq!(
            (s1.status, s1.person_id.as_deref()),
            (MatchStatus::Confirmed, Some("A"))
        );
        assert!(t.speaker("S2").is_none(), "the absorbed speaker is gone");
        let md = crate::transcription::render::markdown(&t);
        assert!(!md.contains("(S2,"), "one legend row for Ada: {md}");
    }

    #[test]
    fn a_merge_into_the_same_person_drops_the_absorbed_speaker_and_any_other_keeps_it() {
        let ada = person("A", "Ada", false, "");
        let bo = person("B", "Bo", false, "");
        let named = |second: &Person| {
            let t = assign_speaker(transcript(), "S1", &ada).expect("S1");
            let mut t = assign_speaker(t, "S2", &bo).expect("S2");
            let s2 = t.speakers.iter_mut().find(|s| s.id == "S2").expect("S2");
            s2.person_id = Some(second.id.clone());
            t
        };
        let same = merge_speakers(named(&ada), "S2", "S1").expect("merge");
        assert!(same.speaker("S2").is_none(), "Ada twice is one speaker");
        let other = merge_speakers(named(&bo), "S2", "S1").expect("merge");
        assert!(
            other.speaker("S2").is_some(),
            "Bo's speaker stays, lineless, so the merge can be undone"
        );
    }

    #[test]
    fn an_added_speaker_is_the_next_number_on_its_track_and_takes_only_its_tracks_lines() {
        let t = call_and_mic();
        let (t, id) = add_speaker(t, TrackOrigin::Microphone, Some("  Guest "));
        assert_eq!(id, "S2", "one past S1");
        let added = t.speaker(&id).expect("added");
        assert_eq!(
            (added.origin, added.name.as_deref(), added.status),
            (TrackOrigin::Microphone, Some("Guest"), MatchStatus::Unknown)
        );
        assert!(added.embedding.is_none() && added.clip.is_none() && added.person_id.is_none());
        assert!(t.corrected);
        let mic_line = t
            .utterances
            .iter()
            .find(|u| u.speaker == "ME")
            .map(|u| u.id.clone())
            .expect("a mic line");
        let moved = reassign_utterance(t.clone(), &mic_line, &id).expect("a mic line moves");
        assert!(moved.utterances.iter().any(|u| u.speaker == id));
        assert_eq!(
            reassign_utterance(t.clone(), "u1", &id),
            Err(CorrectionError::CrossOrigin),
            "a call line never goes to a microphone speaker"
        );
        let (t, next) = add_speaker(t, TrackOrigin::System, Some(" "));
        assert_eq!(next, "S3");
        assert_eq!(t.speaker(&next).and_then(|s| s.name.clone()), None);
    }

    #[test]
    fn the_microphone_and_the_call_stay_two_speakers_for_one_person() {
        let ada = person("A", "Ada", false, "");
        let t = assign_speaker(call_and_mic(), "ME", &ada).expect("assign ME");
        let t = assign_speaker(t, "S1", &ada).expect("assign S1");
        assert!(t.utterances.iter().any(|u| u.speaker == "ME"));
        assert!(t.utterances.iter().any(|u| u.speaker == "S1"));
        assert_eq!(
            t.speaker("S1").map(|s| s.status),
            Some(MatchStatus::Confirmed)
        );
    }

    #[test]
    fn a_split_cuts_words_times_and_what_was_heard_at_one_word() {
        let (t, id) = split_utterance(transcript(), "u1", 2).expect("split");
        assert_eq!(id, "u3", "one past the highest id");
        let (first, second) = (&t.utterances[0], &t.utterances[1]);
        assert_eq!((first.id.as_str(), first.text.as_str()), ("u1", "we met"));
        assert_eq!(first.asr_text, "we met");
        assert_eq!((first.start, first.end), (0.0, 0.9));
        assert_eq!(
            (second.id.as_str(), second.speaker.as_str(), second.origin),
            ("u3", "S1", first.origin)
        );
        assert_eq!(second.text, "tom gorker today");
        assert_eq!(second.asr_text, "tom gorker today");
        assert_eq!((second.start, second.end), (1.0, 2.4));
        assert_eq!(second.words.len(), 3);
        assert!(!second.edited && t.corrected);
        assert_eq!(t.utterances[2].id, "u2", "the new line sits right after");

        let (t, id) = split_utterance(t, "u3", 1).expect("again");
        assert_eq!(id, "u4", "an id is never given twice");
        assert_eq!(
            split_utterance(t, "u9", 1),
            Err(CorrectionError::UnknownUtterance("u9".to_owned()))
        );
    }

    #[test]
    fn a_split_happens_only_between_two_words() {
        let t = transcript();
        let words = t.utterances[0].words.len();
        assert_eq!(
            split_utterance(t.clone(), "u1", 0),
            Err(CorrectionError::SplitPoint)
        );
        assert_eq!(
            split_utterance(t.clone(), "u1", words),
            Err(CorrectionError::SplitPoint)
        );
        let (t, _) = split_utterance(t, "u1", words - 1).expect("before the last word");
        assert_eq!(t.utterances[1].text, "today");
    }

    #[test]
    fn a_split_keeps_what_was_heard_whole_when_words_no_longer_match_it() {
        let (edited, _) =
            edit_utterance(transcript(), "u1", "We met Tom Gorka today.").expect("edit");
        let (t, _) = split_utterance(edited, "u1", 2).expect("split");
        assert_eq!(t.utterances[0].text, "We met");
        assert_eq!(t.utterances[0].asr_text, "we met tom gorker today");
        assert_eq!(t.utterances[1].text, "Tom Gorka today.");
        assert_eq!(t.utterances[1].asr_text, "Tom Gorka today.");
        assert!(t.utterances[1].edited);

        // The dictionary joined two heard words into one: the counts differ.
        let term = crate::transcription::bank::DictionaryTerm {
            version: 1,
            id: "T".to_owned(),
            text: "Tom Gorka".to_owned(),
            aliases: vec!["tom gorker".to_owned()],
            created_at: String::new(),
        };
        let joined = assemble(
            &[PartResult {
                offset: 0.0,
                origin: TrackOrigin::Mixed,
                asr: asr("we met tom gorker today", 0.0, 0.5),
                diar: None,
            }],
            None,
            &[term],
            ctx(&[]),
        );
        assert_eq!(joined.utterances[0].text, "we met Tom Gorka today");
        let (t, _) = split_utterance(joined, "u1", 3).expect("split");
        assert_eq!(t.utterances[0].text, "we met Tom Gorka");
        assert_eq!(t.utterances[0].asr_text, "we met tom gorker today");
        assert_eq!(t.utterances[1].asr_text, "today");
    }

    #[test]
    fn an_added_line_sits_after_its_neighbour_and_was_never_heard() {
        let (t, id) =
            insert_utterance_after(transcript(), "u1", "S2", "  sorry,  go on ").expect("insert");
        assert_eq!(id, "u3");
        let line = &t.utterances[1];
        assert_eq!(line.id, "u3");
        assert_eq!(
            (line.speaker.as_str(), line.text.as_str()),
            ("S2", "sorry, go on")
        );
        assert_eq!((line.start, line.end), (2.4, 2.4));
        assert!(line.edited && line.asr_text.is_empty() && line.words.is_empty());
        assert!(t.corrected);

        let mut overlapping = transcript();
        overlapping.utterances[0].end = 6.0;
        let (t, _) = insert_utterance_after(overlapping, "u1", "S1", "hm").expect("insert");
        assert_eq!(
            t.utterances[1].start, 5.0,
            "never past the next line's start"
        );
        let (t, _) = insert_utterance_after(t, "u2", "S1", "bye").expect("at the end");
        assert_eq!(
            t.utterances.last().map(|u| (u.start, u.end)),
            Some((7.4, 7.4))
        );

        let (t, id) = insert_utterance_after(call_and_mic(), "u1", "ME", "right").expect("mic");
        assert_eq!(
            t.utterances.iter().find(|u| u.id == id).map(|u| u.origin),
            Some(TrackOrigin::Microphone),
            "the line takes its speaker's track"
        );
        assert_eq!(
            insert_utterance_after(t.clone(), "u1", "ME", " "),
            Err(CorrectionError::EmptyText)
        );
        assert_eq!(
            insert_utterance_after(t.clone(), "u1", "S9", "x"),
            Err(CorrectionError::UnknownSpeaker("S9".to_owned()))
        );
        assert_eq!(
            insert_utterance_after(t, "u99", "ME", "x"),
            Err(CorrectionError::UnknownUtterance("u99".to_owned()))
        );
    }

    #[test]
    fn forgetting_a_person_scrubs_vectors_names_and_candidates_while_keeping_utterances() {
        let mut t = call_and_mic();
        let ada = person("A", "Ada", false, "");
        let bo = person("B", "Bo", false, "");
        let sample_clip = || {
            Some(crate::transcription::model::ClipRef {
                file: "audio.wav".to_owned(),
                track: None,
                start: 0.0,
                end: 2.0,
            })
        };
        t = assign_speaker(t, "S1", &ada).expect("assign S1");
        // Simulate `keeper-transcribe` `propose_only` on `ME`: `person_id: None`, `status: Me`,
        // `score: Some(0.95)`, `candidates: [Ada]`, with biometric embedding and clip present.
        let me_mut = t.speakers.iter_mut().find(|s| s.id == "ME").expect("ME");
        me_mut.person_id = None;
        me_mut.name = None;
        me_mut.status = MatchStatus::Me;
        me_mut.score = Some(0.95);
        me_mut.embedding = Some(vec![0.1, 0.9]);
        me_mut.clip = sample_clip();
        me_mut.candidates = vec![crate::transcription::model::Candidate {
            person_id: "A".to_owned(),
            name: "Ada".to_owned(),
            score: 0.95,
        }];

        // S2: `propose_only` top-candidate Ada with runner-up Bo and manual speaker label
        // (name, embedding & clip MUST all be wiped).
        let (mut t, s2_id) = add_speaker(t, TrackOrigin::System, None);
        let s2 = t.speakers.iter_mut().find(|s| s.id == s2_id).expect("S2");
        s2.status = MatchStatus::Suggested;
        s2.name = Some("Ada".to_owned());
        s2.score = Some(0.88);
        s2.embedding = Some(vec![0.2, 0.8]);
        s2.clip = sample_clip();
        s2.candidates = vec![
            crate::transcription::model::Candidate {
                person_id: "A".to_owned(),
                name: "Ada".to_owned(),
                score: 0.88,
            },
            crate::transcription::model::Candidate {
                person_id: "B".to_owned(),
                name: "Bo".to_owned(),
                score: 0.55,
            },
        ];
        // S3: sole-candidate Ada (embedding & clip MUST be wiped).
        let (mut t, s3_id) = add_speaker(t, TrackOrigin::System, None);
        let s3 = t.speakers.iter_mut().find(|s| s.id == s3_id).expect("S3");
        s3.status = MatchStatus::Suggested;
        s3.score = Some(0.62);
        s3.embedding = Some(vec![0.3, 0.7]);
        s3.clip = sample_clip();
        s3.candidates = vec![crate::transcription::model::Candidate {
            person_id: "A".to_owned(),
            name: "Ada".to_owned(),
            score: 0.62,
        }];
        // S4: top-candidate Bo with runner-up Ada (only Ada candidate removed; Bo's embedding kept).
        let (mut t, s4_id) = add_speaker(t, TrackOrigin::System, None);
        let s4 = t.speakers.iter_mut().find(|s| s.id == s4_id).expect("S4");
        s4.status = MatchStatus::Suggested;
        s4.score = Some(0.65);
        s4.embedding = Some(vec![0.9, 0.1]);
        s4.clip = sample_clip();
        s4.candidates = vec![
            crate::transcription::model::Candidate {
                person_id: "B".to_owned(),
                name: "Bo".to_owned(),
                score: 0.65,
            },
            crate::transcription::model::Candidate {
                person_id: "A".to_owned(),
                name: "Ada".to_owned(),
                score: 0.51,
            },
        ];

        let utterances_before = t.utterances.clone();
        let source_before = t.source.clone();

        // Unrelated id returns None without mutating.
        assert!(forget_person_in_transcript(t.clone(), &HashSet::from([bo.id.as_str()])).is_some());
        assert!(forget_person_in_transcript(t.clone(), &HashSet::from(["Z"])).is_none());

        let (scrubbed, counts) =
            forget_person_in_transcript(t, &HashSet::from(["A"])).expect("scrubbed");
        assert_eq!(counts.speakers_cleared, 1);
        assert_eq!(counts.vectors_removed, 4, "S1 + ME + S2 + S3");
        assert_eq!(counts.candidates_removed, 4, "ME + S2 + S3 + S4");

        let s1 = scrubbed.speaker("S1").expect("S1");
        assert_eq!(s1.status, MatchStatus::Unknown);
        assert!(
            s1.person_id.is_none()
                && s1.name.is_none()
                && s1.score.is_none()
                && s1.embedding.is_none()
                && s1.clip.is_none()
        );
        let me = scrubbed.speaker("ME").expect("ME");
        assert_eq!(me.status, MatchStatus::Me);
        assert!(
            me.person_id.is_none()
                && me.name.is_none()
                && me.score.is_none()
                && me.embedding.is_none()
                && me.clip.is_none()
                && me.candidates.is_empty()
        );

        let s2 = scrubbed.speaker(&s2_id).expect("S2");
        assert_eq!(s2.status, MatchStatus::Unknown);
        assert!(
            s2.name.is_none()
                && s2.candidates.is_empty()
                && s2.score.is_none()
                && s2.embedding.is_none()
                && s2.clip.is_none()
        );

        let s3 = scrubbed.speaker(&s3_id).expect("S3");
        assert_eq!(s3.status, MatchStatus::Unknown);
        assert!(
            s3.candidates.is_empty()
                && s3.score.is_none()
                && s3.embedding.is_none()
                && s3.clip.is_none()
        );

        let s4 = scrubbed.speaker(&s4_id).expect("S4");
        assert_eq!(s4.status, MatchStatus::Suggested);
        assert_eq!(s4.candidates.len(), 1);
        assert_eq!(s4.candidates[0].person_id, "B");
        assert_eq!(s4.score, Some(0.65));
        assert!(s4.embedding.is_some());

        // Utterances & source media are completely untouched (INV-4), and the
        // transcript is marked corrected so auto re-transcription cannot undo it.
        assert!(scrubbed.corrected);
        assert_eq!(scrubbed.utterances, utterances_before);
        assert_eq!(scrubbed.source, source_before);
    }
}
