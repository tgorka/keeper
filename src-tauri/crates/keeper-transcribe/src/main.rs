//! `keeper-transcribe`: one recording in, its two transcript files out.
//!
//! It is given a folder or a file to hear, the models and what they must be,
//! and a copy of the drive's voices it may write vectors into. It answers one
//! line of JSON, which holds nothing that was said. Its caller holds the token
//! and moves the files, and runs this without a network.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::Parser;
use keeper_recordings::recording::SessionManifest;
use keeper_recordings::transcription::hear::{hear, write_up, Watch};
use keeper_recordings::transcription::plan::is_session_folder;
use keeper_recordings::transcription::vm::TranscriptionPhase;
use keeper_recordings::transcription::{
    plan_for_file, plan_for_session, render, wav_samples, Bank, Candidate, EngineError,
    MatchStatus, PlanRefusal, SpeechEngine as _, Transcript, TranscriptionLanguage,
};
use keeper_transcribe::{honest, models, OnnxEngine};
use serde_json::json;

#[derive(Parser)]
#[command(about = "Hear one recording and write its transcript")]
struct Args {
    /// Only look whether the models are what they must be.
    #[arg(long)]
    check: bool,
    /// The recording's folder, or one media file.
    #[arg(long, required_unless_present = "check")]
    media: Option<PathBuf>,
    /// The folder of the models, with their list.
    #[arg(long)]
    models: PathBuf,
    /// The sha256 the list of models must have.
    #[arg(long)]
    models_sha256: String,
    /// A copy of the drive's voices; missing vectors are added to the copy.
    #[arg(long)]
    voices: Option<PathBuf>,
    /// A file that holds what the recording is called; without it, its folder's or file's name.
    #[arg(long)]
    title_file: Option<PathBuf>,
    /// What the transcript says it was written by: this program's version, for one.
    #[arg(long)]
    program: Option<String>,
    /// Where the two files are written.
    #[arg(long, required_unless_present = "check")]
    out: Option<PathBuf>,
    /// Where the answer is written too, for a caller that does not read the output.
    #[arg(long)]
    answer: Option<PathBuf>,
    /// How many threads the models may use.
    #[arg(long, default_value_t = 4)]
    threads: usize,
}

/// What a caller may tell apart: whether another try can help.
#[derive(Debug, thiserror::Error)]
enum Refused {
    /// The recording is none, or not whole.
    #[error("{0}")]
    Recording(String),
    /// The recording is not whole here yet: a later try may find it so.
    #[error("{0}")]
    Incomplete(String),
    /// This computer or its models are not as they should be.
    #[error("{0}")]
    Setup(String),
}

impl Refused {
    /// What is still on its way is no fault of the recording.
    fn of(refusal: &PlanRefusal) -> Self {
        let sentence = refusal.to_string();
        match refusal {
            PlanRefusal::StillRecording
            | PlanRefusal::MediaMissing { .. }
            | PlanRefusal::MediaNotHere { .. } => Self::Incomplete(sentence),
            PlanRefusal::NotMedia { .. } | PlanRefusal::NoAudio => Self::Recording(sentence),
        }
    }

    fn code(&self) -> &'static str {
        match self {
            Self::Recording(_) => "unreadable",
            Self::Incomplete(_) => "incomplete",
            Self::Setup(_) => "setup",
        }
    }
}

/// What the recording is called: the first line of `path`, as short as a file's name.
fn title(path: &Path) -> Result<Option<String>, Refused> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Refused::Setup(format!("the recording's name could not be read: {e}")))?;
    let line = text.lines().next().unwrap_or_default().trim();
    Ok((!line.is_empty()).then(|| line.chars().take(255).collect()))
}

/// Nobody looks on, and the caller ends the job by ending the process.
struct Alone;

impl Watch for Alone {
    type Stop = EngineError;
    fn check(&self) -> Result<(), EngineError> {
        Ok(())
    }
    fn step(&self, _: TranscriptionPhase, _: u32, _: u32, _: usize) {}
}

/// Every clip a person confirmed gets a vector of this voice model, in the copy.
fn complete(engine: &OnnxEngine, root: &Path, model: &str) -> Result<Bank, Refused> {
    let bank = Bank::load(root);
    for (person, clip, rel) in bank.missing_embeddings(model) {
        let vector = std::fs::read(root.join(&rel))
            .ok()
            .and_then(|bytes| wav_samples(&bytes).ok())
            .and_then(|samples| engine.embed(&samples).ok().flatten());
        // A clip that is not here or too short leaves its person to the others.
        let Some(plan) = vector.and_then(|v| bank.plan_embedding(&person, &clip, v, model).ok())
        else {
            continue;
        };
        for write in &plan.writes {
            let path = root.join(&write.rel_path);
            path.parent()
                .map_or(Ok(()), std::fs::create_dir_all)
                .and_then(|()| std::fs::write(&path, &write.bytes))
                .map_err(|e| Refused::Setup(format!("a voice's vector could not be kept: {e}")))?;
        }
    }
    Ok(Bank::load(root))
}

/// A name is only ever proposed here (D-117), the owner's too: whom the Mac would
/// write down stands first among the candidates, and the speaker keeps their
/// number.
fn propose_only(transcript: &mut Transcript) {
    for speaker in &mut transcript.speakers {
        let person = speaker.person_id.take();
        let name = speaker.name.take();
        if let (Some(person_id), Some(name)) = (person, name) {
            if speaker.candidates.iter().all(|c| c.person_id != person_id) {
                let score = speaker.score.unwrap_or_default();
                let candidate = Candidate {
                    person_id,
                    name,
                    score,
                };
                speaker.candidates.insert(0, candidate);
            }
        }
        if speaker.status == MatchStatus::Auto {
            speaker.status = MatchStatus::Suggested;
        }
    }
}

fn run(args: &Args) -> Result<serde_json::Value, Refused> {
    let checked = models::check(&args.models, &args.models_sha256)
        .map_err(|e| Refused::Setup(e.to_string()))?;
    let open = || {
        OnnxEngine::open(&checked, args.threads.max(1)).map_err(|e| Refused::Setup(e.to_string()))
    };
    let (Some(media), Some(out)) = (&args.media, &args.out) else {
        // A file may be the one it should be and still not open here.
        open()?;
        return Ok(json!({"ok": true, "checked": true}));
    };
    let plan = if media.is_dir() && is_session_folder(media) {
        let manifest =
            SessionManifest::load(media).map_err(|e| Refused::Recording(e.to_string()))?;
        plan_for_session(media, &manifest)
    } else {
        plan_for_file(media)
    }
    .map_err(|refusal| Refused::of(&refusal))?;
    let engine = open()?;
    let bank = args
        .voices
        .as_deref()
        .map(|root| complete(&engine, root, &checked.set.embedding_model))
        .transpose()?;
    let language = TranscriptionLanguage::Auto;
    let heard = hear(&engine, &plan, language, &Alone).map_err(|e| {
        if engine.is_broken() {
            Refused::Setup(e.0)
        } else {
            Refused::Recording(e.0)
        }
    })?;
    let now = || chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let mut transcript = write_up(
        &plan,
        heard,
        bank.as_ref(),
        &checked.set,
        language,
        &engine,
        now,
    );
    let left_out = honest::leave_out_the_unsure(&mut transcript);
    honest::join_scraps(&mut transcript);
    transcript.language = honest::language(&transcript);
    if let Some(told) = args.title_file.as_deref().map(title).transpose()?.flatten() {
        transcript.source.title = Some(told);
    }
    transcript.engine.program.clone_from(&args.program);
    propose_only(&mut transcript);

    let name = |path: &Path| path.file_name().map(PathBuf::from).unwrap_or_default();
    let (json_name, md_name) = (name(&plan.out_json), name(&plan.out_md));
    let json_text = transcript
        .to_json()
        .map_err(|e| Refused::Setup(e.to_string()))?;
    for (name, text) in [
        (&json_name, json_text),
        (&md_name, render::markdown(&transcript)),
    ] {
        std::fs::write(out.join(name), text)
            .map_err(|e| Refused::Setup(format!("the transcript could not be written: {e}")))?;
    }
    Ok(json!({
        "ok": true,
        "files": [json_name, md_name],
        "heard_ms": (transcript.duration * 1_000.0) as u64,
        "speakers": honest::people(&transcript),
        "language": transcript.language.as_wire(),
        "words": transcript.utterances.iter().map(|u| u.words.len()).sum::<usize>(),
        "left_out_words": left_out,
        "lines": transcript.utterances.len(),
    }))
}

fn main() -> ExitCode {
    use std::io::Write as _;
    let args = Args::parse();
    let (answer, code) = match run(&args) {
        Ok(answer) => (answer, ExitCode::SUCCESS),
        Err(refused) => (
            json!({"ok": false, "code": refused.code(), "error": refused.to_string()}),
            match refused {
                Refused::Recording(_) | Refused::Incomplete(_) => ExitCode::from(1),
                Refused::Setup(_) => ExitCode::from(2),
            },
        ),
    };
    if let Some(path) = &args.answer {
        if std::fs::write(path, answer.to_string()).is_err() {
            return ExitCode::from(2);
        }
    }
    // Nobody is left to tell when the pipe is closed.
    let _ = writeln!(std::io::stdout(), "{answer}");
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    fn speaker(status: &str, person: Option<&str>, candidates: &[&str]) -> serde_json::Value {
        let candidate = |id: &&str| json!({"personId": id, "name": id, "score": 0.55});
        json!({
            "id": "S1", "origin": "mixed", "personId": person, "name": person, "status": status,
            "score": 0.85, "candidates": candidates.iter().map(candidate).collect::<Vec<_>>(),
            "embedding": null, "clip": null,
        })
    }

    fn proposed(speaker: serde_json::Value) -> (MatchStatus, Option<String>, Vec<String>) {
        let mut transcript: Transcript = serde_json::from_value(json!({
            "version": 1, "source": {"kind": "file", "files": []}, "createdAt": "",
            "engine": {"asr": "", "diarizer": "", "embedding": ""}, "language": "auto",
            "duration": 0.0, "speakers": [speaker], "utterances": [], "dictionaryApplied": [],
        }))
        .expect("a transcript");
        propose_only(&mut transcript);
        let one = transcript.speakers.remove(0);
        let people = one.candidates.into_iter().map(|c| c.person_id).collect();
        (one.status, one.name, people)
    }

    #[test]
    fn the_surest_match_is_proposed_first_and_named_by_nobody() {
        let sure = proposed(speaker("auto", Some("A"), &["B"]));
        assert_eq!(
            sure,
            (
                MatchStatus::Suggested,
                None,
                vec!["A".to_owned(), "B".to_owned()]
            )
        );
        let alone = proposed(speaker("auto", Some("A"), &[]));
        assert_eq!(alone.2, ["A"]);
    }

    #[test]
    fn a_recording_on_its_way_is_told_from_one_at_fault() {
        let file = || "a.mov".to_owned();
        for refusal in [
            PlanRefusal::StillRecording,
            PlanRefusal::MediaMissing { file: file() },
            PlanRefusal::MediaNotHere { file: file() },
        ] {
            assert_eq!(Refused::of(&refusal).code(), "incomplete");
        }
        for refusal in [PlanRefusal::NoAudio, PlanRefusal::NotMedia { name: file() }] {
            assert_eq!(Refused::of(&refusal).code(), "unreadable");
        }
    }

    #[test]
    fn the_owner_is_proposed_too_and_a_stranger_stays_one() {
        let owner = proposed(speaker("self", Some("me"), &[]));
        assert_eq!(owner, (MatchStatus::Me, None, vec!["me".to_owned()]));
        assert_eq!(
            proposed(speaker("unknown", None, &[])),
            (MatchStatus::Unknown, None, vec![])
        );
    }
}
