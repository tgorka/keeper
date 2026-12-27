//! What is taken back from a transcript before it is written: words nobody may
//! have said, and voices that are no person of their own.

use std::collections::HashMap;

use keeper_recordings::transcription::assemble::refresh_clips;
use keeper_recordings::transcription::{Speaker, Transcript, TranscriptionLanguage, Utterance};

/// A line surer than this is written. Of 2 757 words of public speech, read, on the
/// phone and at a meeting, 4 stand in lines below it.
const LINE: f64 = 0.75;
/// A whole recording surer than this holds speech. Public recordings were 0.94 sure
/// and more, among them one with noise over the talk; one with no speech in it, a
/// pendant that rubbed against cloth, was 0.61. When a noisy recording still holds
/// at least [`WHOLE_KEEP`] sure words averaging at least [`WHOLE`], those survive.
const WHOLE: f64 = 0.80;
const WHOLE_KEEP: usize = 20;

/// Who spoke less than this may be a scrap of somebody else.
const SCRAP_S: f64 = 30.0;
/// How like a scrap must be to somebody: two people were at most 0.54 alike.
const LIKE: f32 = 0.55;
/// And how much more like them than like anybody else.
const CLEARLY: f32 = 0.15;

fn sureness<'a>(lines: impl IntoIterator<Item = &'a Utterance>) -> Option<f64> {
    let (sum, count) = lines
        .into_iter()
        .flat_map(|line| &line.words)
        .fold((0.0_f64, 0_u64), |(sum, n), word| {
            (sum + f64::from(word.confidence), n + 1)
        });
    (count > 0).then_some(sum / count as f64)
}

/// Take out what the model made of noise; answers how many words that was. Speakers
/// left without a line go with them.
pub fn leave_out_the_unsure(transcript: &mut Transcript) -> usize {
    let words = |t: &Transcript| t.utterances.iter().map(|u| u.words.len()).sum::<usize>();
    let before = words(transcript);
    let before_sure = sureness(&transcript.utterances);
    transcript
        .utterances
        .retain(|line| sureness([line]).is_none_or(|sure| sure >= LINE));
    let kept_words = words(transcript);
    let kept_sure = sureness(&transcript.utterances);
    if before_sure.is_some_and(|sure| sure < WHOLE)
        && (kept_words < WHOLE_KEEP || kept_sure.is_some_and(|sure| sure < WHOLE))
    {
        transcript.utterances.clear();
    }
    settle(transcript);
    before - words(transcript)
}

fn settle(transcript: &mut Transcript) {
    let lines = &transcript.utterances;
    transcript
        .speakers
        .retain(|speaker| lines.iter().any(|line| line.speaker == speaker.id));
    refresh_clips(transcript);
}

fn likeness(a: &[f32], b: &[f32]) -> f32 {
    let dot = |x: &[f32], y: &[f32]| x.iter().zip(y).map(|(x, y)| x * y).sum::<f32>();
    let size = (dot(a, a) * dot(b, b)).sqrt();
    if size > 0.0 && a.len() == b.len() {
        dot(a, b) / size
    } else {
        0.0
    }
}

/// Give the lines of a scrap to the one speaker of its own track it clearly sounds
/// like. Two who both spoke at length are never joined, however alike.
pub fn join_scraps(transcript: &mut Transcript) {
    let mut spoke: HashMap<&str, f64> = HashMap::new();
    for line in &transcript.utterances {
        *spoke.entry(&line.speaker).or_default() += line.end - line.start;
    }
    let long = |s: &Speaker| spoke.get(s.id.as_str()).is_some_and(|t| *t >= SCRAP_S);
    let mut whose: HashMap<String, String> = HashMap::new();
    for scrap in transcript.speakers.iter().filter(|s| !long(s)) {
        let Some(voice) = &scrap.embedding else {
            continue;
        };
        let mut like: Vec<(f32, &Speaker)> = transcript
            .speakers
            .iter()
            .filter(|s| long(s) && s.origin == scrap.origin)
            .filter_map(|s| Some((likeness(voice, s.embedding.as_ref()?), s)))
            .collect();
        like.sort_by(|a, b| b.0.total_cmp(&a.0));
        let next = like.get(1).map_or(0.0, |(score, _)| *score);
        if let Some((score, person)) = like.first() {
            if *score >= LIKE && score - next >= CLEARLY {
                whose.insert(scrap.id.clone(), person.id.clone());
            }
        }
    }
    for line in &mut transcript.utterances {
        if let Some(person) = whose.get(&line.speaker) {
            line.speaker.clone_from(person);
        }
    }
    settle(transcript);
}

/// How many people were surely told apart: who said too little to have a voice may be
/// one of the others.
#[must_use]
pub fn people(transcript: &Transcript) -> usize {
    let known = |s: &&Speaker| s.embedding.is_some();
    transcript.speakers.iter().filter(known).count()
}

const POLISH: &str = " i w na z że nie to jest się jak co tak ale czy już mam ja ty my był była \
    było są od po za by bo też tylko jeszcze który która mnie sobie tutaj gdzie wiem no ";
const ENGLISH: &str = " the and of is it that you in we this so for have be are with not just \
    what but can like was they there would about know think really if at ";

/// The language of the text, where it is long enough and plainly one of the two a
/// transcript can name. The model hears by itself and does not say.
#[must_use]
pub fn language(transcript: &Transcript) -> TranscriptionLanguage {
    let (mut words, mut polish, mut english) = (0_usize, 0_usize, 0_usize);
    for line in &transcript.utterances {
        for word in line.text.split(|c: char| !c.is_alphabetic()) {
            if word.is_empty() {
                continue;
            }
            words += 1;
            let word = format!(" {} ", word.to_lowercase());
            let own = word.contains(['ą', 'ć', 'ę', 'ł', 'ń', 'ó', 'ś', 'ź', 'ż']);
            polish += usize::from(own || POLISH.contains(&word));
            english += usize::from(ENGLISH.contains(&word));
        }
    }
    let plainly = |mine: usize, other: usize| words >= 20 && mine * 8 >= words && mine > 4 * other;
    if plainly(polish, english) {
        TranscriptionLanguage::Polish
    } else if plainly(english, polish) {
        TranscriptionLanguage::English
    } else {
        TranscriptionLanguage::Auto
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `(speaker, origin, voice, [(seconds, words, how sure)])`
    type Said<'a> = (
        &'a str,
        &'a str,
        Option<[f32; 2]>,
        &'a [(f64, &'a str, f32)],
    );

    fn transcript(said: &[Said]) -> Transcript {
        let (mut lines, mut at) = (Vec::new(), 0.0);
        for (speaker, origin, _, texts) in said {
            for (seconds, text, sure) in *texts {
                let words: Vec<_> = text
                    .split(' ')
                    .map(|w| json!({"text": w, "start": at, "end": at + 0.1, "confidence": sure}))
                    .collect();
                lines.push(
                    json!({"id": format!("U{}", lines.len()), "speaker": speaker,
                    "origin": origin, "start": at, "end": at + seconds, "text": text,
                    "asrText": text, "edited": false, "words": words}),
                );
                at += seconds;
            }
        }
        let speakers: Vec<_> = said
            .iter()
            .map(|(id, origin, voice, _)| {
                json!({"id": id, "origin": origin, "personId": null, "name": null,
                    "status": "unknown", "score": null, "candidates": [], "embedding": voice,
                    "clip": null})
            })
            .collect();
        serde_json::from_value(json!({
            "version": 1, "source": {"kind": "file", "files": []}, "createdAt": "",
            "engine": {"asr": "", "diarizer": "", "embedding": ""}, "language": "auto",
            "duration": at, "speakers": speakers, "utterances": lines, "dictionaryApplied": [],
        }))
        .expect("a transcript")
    }

    fn ids(transcript: &Transcript) -> Vec<&str> {
        transcript.speakers.iter().map(|s| s.id.as_str()).collect()
    }

    #[test]
    fn words_made_of_noise_are_not_written_nor_who_said_them() {
        let mut noise = transcript(&[
            (
                "S1",
                "mixed",
                None,
                &[(2.0, "a b c", 0.5), (2.0, "d e", 0.6)],
            ),
            ("S2", "mixed", None, &[(2.0, "sure alone", 0.9)]),
        ]);
        assert_eq!(leave_out_the_unsure(&mut noise), 7);
        assert!(noise.utterances.is_empty() && noise.speakers.is_empty());
    }

    #[test]
    fn a_talk_loses_its_unsure_lines_alone() {
        let mut talk = transcript(&[
            (
                "S1",
                "mixed",
                None,
                &[(9.0, "one two three four five six", 0.95)],
            ),
            ("S2", "mixed", None, &[(1.0, "hm", 0.4)]),
        ]);
        assert_eq!(leave_out_the_unsure(&mut talk), 1);
        assert_eq!((ids(&talk), talk.utterances.len()), (vec!["S1"], 1));
    }

    #[test]
    fn real_speech_in_a_long_noisy_recording_survives_the_whole_recording_check() {
        let noise_words = "n ".repeat(59) + "n"; // 60 noisy words @ 0.55
        let real_words = "word ".repeat(24) + "word"; // 25 sure words @ 0.90
        let mut mixed = transcript(&[
            ("S1", "mixed", None, &[(10.0, &real_words, 0.90)]),
            ("S2", "mixed", None, &[(40.0, &noise_words, 0.55)]),
        ]);
        // Whole-recording mean before filtering is ~0.65 (< WHOLE = 0.80),
        // yet 25 sure words averaging 0.90 must survive.
        assert_eq!(leave_out_the_unsure(&mut mixed), 60);
        assert_eq!((ids(&mixed), mixed.utterances.len()), (vec!["S1"], 1));
    }

    #[test]
    fn borderline_noise_crumbs_do_not_bypass_the_whole_recording_check() {
        let noise_words = "n ".repeat(59) + "n"; // 60 noisy words @ 0.55
        let borderline = "b ".repeat(24) + "b"; // 25 barely-above-LINE words @ 0.76 (< WHOLE)
        let mut noisy = transcript(&[
            ("S1", "mixed", None, &[(10.0, &borderline, 0.76)]),
            ("S2", "mixed", None, &[(40.0, &noise_words, 0.55)]),
        ]);
        assert_eq!(leave_out_the_unsure(&mut noisy), 85);
        assert!(noisy.utterances.is_empty() && noisy.speakers.is_empty());
    }

    #[test]
    fn exact_threshold_words_are_not_lost_to_float_accumulation() {
        let noise_words = "n ".repeat(59) + "n";
        let exact_whole = "w ".repeat(23) + "w"; // 24 words each at 0.80_f32
        let mut mixed = transcript(&[
            ("S1", "mixed", None, &[(10.0, &exact_whole, 0.80_f32)]),
            ("S2", "mixed", None, &[(40.0, &noise_words, 0.55_f32)]),
        ]);
        assert_eq!(leave_out_the_unsure(&mut mixed), 60);
        assert_eq!((ids(&mixed), mixed.utterances.len()), (vec!["S1"], 1));

        let exact_line = "l ".repeat(23) + "l"; // 24 words each at 0.75_f32
        let mut clean = transcript(&[
            (
                "S1",
                "mixed",
                None,
                &[(10.0, "a b c d e f g h i j", 0.95_f32)],
            ),
            ("S2", "mixed", None, &[(10.0, &exact_line, 0.75_f32)]),
        ]);
        assert_eq!(leave_out_the_unsure(&mut clean), 0);
        assert_eq!(clean.utterances.len(), 2);
    }

    #[test]
    fn a_scrap_merges_when_margin_reaches_clearly_and_stays_separate_below_it() {
        // S1 = [1, 0], S2 = [0.45, 0.893] (distinct speakers, likeness 0.45).
        // S3 = [0.80, 0.60]: like S1 = 0.80, like S2 = 0.896 (margin 0.096 < 0.15) -> kept separate.
        // S4 = [0.90, 0.436]: like S1 = 0.90, like S2 = 0.794 (margin 0.106 < 0.15) -> kept separate.
        // S5 = [0.94, 0.341]: like S1 = 0.94, like S2 = 0.728 (margin 0.212 >= 0.15) -> joins S1.
        let mut talk = transcript(&[
            ("S1", "mixed", Some([1.0, 0.0]), &[(40.0, "long", 1.0)]),
            ("S2", "mixed", Some([0.45, 0.893]), &[(40.0, "long", 1.0)]),
            ("S3", "mixed", Some([0.80, 0.60]), &[(5.0, "ambig", 1.0)]),
            ("S4", "mixed", Some([0.90, 0.436]), &[(5.0, "close", 1.0)]),
            ("S5", "mixed", Some([0.94, 0.341]), &[(5.0, "clear", 1.0)]),
        ]);
        join_scraps(&mut talk);
        assert_eq!(ids(&talk), ["S1", "S2", "S3", "S4"]);
        assert_eq!(talk.utterances[4].speaker, "S1");
    }

    #[test]
    fn a_scrap_goes_to_whom_it_clearly_sounds_like_on_its_own_track() {
        let me = Some([1.0, 0.0]);
        let mut talk = transcript(&[
            ("ME", "microphone", me, &[(40.0, "long", 1.0)]),
            ("S1", "system", Some([0.0, 1.0]), &[(40.0, "long", 1.0)]),
            (
                "S2",
                "microphone",
                Some([0.7, 0.71]),
                &[(5.0, "scrap", 1.0)],
            ),
            ("S3", "system", me, &[(5.0, "mine but from afar", 1.0)]),
            ("S4", "microphone", None, &[(1.0, "mhm", 1.0)]),
        ]);
        join_scraps(&mut talk);
        assert_eq!(ids(&talk), ["ME", "S1", "S3", "S4"]);
        assert_eq!(talk.utterances[2].speaker, "ME");
        assert_eq!(people(&talk), 3, "a mumble is counted as nobody");
    }

    #[test]
    fn two_people_are_not_joined_by_a_scrap_between_them_nor_for_being_alike() {
        let mut talk = transcript(&[
            ("S1", "mixed", Some([1.0, 0.0]), &[(40.0, "long", 1.0)]),
            ("S2", "mixed", Some([0.8, 0.6]), &[(40.0, "long", 1.0)]),
            ("S3", "mixed", Some([0.95, 0.31]), &[(5.0, "between", 1.0)]),
        ]);
        join_scraps(&mut talk);
        assert_eq!(ids(&talk), ["S1", "S2", "S3"]);
    }

    #[test]
    fn a_language_is_named_only_where_it_is_plain() {
        let of = |text: &str| language(&transcript(&[("S1", "mixed", None, &[(9.0, text, 1.0)])]));
        let polish = "no i wiem że to jest tak jak było ale jeszcze nie mam tego co tutaj był on";
        let english =
            "and we know that this is what you have but it was not there in the end so ok";
        assert_eq!(of(&polish.repeat(2)), TranscriptionLanguage::Polish);
        assert_eq!(
            of(&format!("{english} {english}")),
            TranscriptionLanguage::English
        );
        assert_eq!(of("tak wiem"), TranscriptionLanguage::Auto);
        assert_eq!(
            of(&format!("{polish} {english}")),
            TranscriptionLanguage::Auto
        );
    }
}
