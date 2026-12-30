//! Drive-wide one-command biometric forget (AD-9, E02-REQ-06, E02-REQ-07,
//! INV-4, INV-5).
//!
//! Removes a person's voice-bank files and writes their tombstone, then walks
//! the drive safely (never following symlinks) to scrub the person's identity,
//! candidates, clip reference, and embedding vector from every `transcript.json`
//! and re-render its twin `transcript.md`, leaving media files, utterance text,
//! and unrelated transcripts byte-identical.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::bank::{
    execute_bank_plan, read_regular_bytes_nofollow, write_atomic_file, Bank, BankError,
};
use super::corrections::{forget_person_in_transcript, TranscriptForgetCounts};
use super::model::{Transcript, TranscriptFormatError};
use super::render;

/// Maximum transcript JSON size read from disk during forget scans (64 MiB).
const MAX_FORGET_TRANSCRIPT_BYTES: u64 = 64 * 1024 * 1024;

/// Summary of everything removed or rewritten by [`forget_person_in_drive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ForgetReport {
    pub person_id: String,
    pub scrubbed_ids: Vec<String>,
    pub bank_files_deleted: usize,
    pub transcripts_scanned: usize,
    pub transcripts_scrubbed: usize,
    pub speakers_cleared: usize,
    pub vectors_removed: usize,
    pub candidates_removed: usize,
    /// Drive-relative `/`-separated paths of deleted bank files and rewritten
    /// transcript JSON/MD pairs (usable to locate entries for server-side
    /// old-version erasure via `/admin/files/forget-versions`).
    pub affected_rel_paths: Vec<String>,
    /// Drive-relative `/`-separated paths of rewritten transcript JSON files
    /// alone (for UI write announcements, never naming bank files).
    #[serde(default)]
    pub rewritten_transcript_paths: Vec<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ForgetError {
    #[error(transparent)]
    Bank(#[from] BankError),
    #[error("{0}")]
    Path(String),
    #[error("{path}: {message}")]
    Io { path: String, message: String },
    #[error("{path}: {source}")]
    Transcript {
        path: String,
        #[source]
        source: TranscriptFormatError,
    },
}

/// Forget `person_id` across the voices bank (`<drive_root>/<voices_subfolder>`)
/// and every transcript JSON/MD inside `drive_root`.
///
/// Idempotent: calling again on an already-tombstoned id still sweeps stray
/// resurrected bank files and any late-arriving transcripts carrying their
/// vector or name. Never follows symlinks and never alters media files or
/// unrelated transcripts.
pub fn forget_person_in_drive(
    drive_root: &Path,
    voices_subfolder: &str,
    person_id: &str,
) -> Result<ForgetReport, ForgetError> {
    let canonical_drive = drive_root.canonicalize().map_err(|error| ForgetError::Io {
        path: drive_root.display().to_string(),
        message: error.to_string(),
    })?;
    if !canonical_drive.is_dir() {
        return Err(ForgetError::Path(format!(
            "drive root is not a directory: {}",
            drive_root.display()
        )));
    }
    let bank_root = resolve_drive_subpath(&canonical_drive, voices_subfolder)?;

    // Phase 1 (zero disk writes): plan bank forget AND scan/validate/serialize every affected
    // transcript before mutating disk so mid-walk errors leave zero partial mutations (`INV-4`,
    // `INV-5`).
    let bank = Bank::load(&bank_root);
    let plan = bank.forget_person(person_id)?;
    let mut scrubbed_ids: Vec<String> = bank.ids_for_forget(person_id).into_iter().collect();
    scrubbed_ids.sort();

    let mut existing_deletes: Vec<String> = Vec::new();
    for delete in &plan.deletes {
        if is_plain_file_without_symlinks(&bank_root, &delete.rel_path) {
            existing_deletes.push(format!("{voices_subfolder}/{}", delete.rel_path));
        }
    }

    struct PlannedTranscriptWrite {
        json_path: PathBuf,
        md_path: PathBuf,
        rel_path: String,
        md_rel: String,
        json_bytes: Vec<u8>,
        md_bytes: Vec<u8>,
        counts: TranscriptForgetCounts,
    }

    let id_refs: HashSet<&str> = scrubbed_ids.iter().map(String::as_str).collect();
    let canonical_bank = bank_root.canonicalize().ok();
    let mut transcripts_scanned = 0usize;
    let mut planned_writes: Vec<PlannedTranscriptWrite> = Vec::new();

    let mut stack: Vec<(PathBuf, String)> = vec![(canonical_drive.clone(), String::new())];
    while let Some((dir, rel_prefix)) = stack.pop() {
        let read_dir = std::fs::read_dir(&dir).map_err(|error| ForgetError::Io {
            path: dir.display().to_string(),
            message: error.to_string(),
        })?;
        let mut entries: Vec<(String, PathBuf)> = Vec::new();
        for entry in read_dir {
            let entry = entry.map_err(|error| ForgetError::Io {
                path: dir.display().to_string(),
                message: error.to_string(),
            })?;
            let entry_path = entry.path();
            let raw_name = entry.file_name();
            let name = match raw_name.into_string() {
                Ok(name) => name,
                Err(invalid) => {
                    // Fail closed on non-UTF-8 non-symlink entries so no subtree or transcript is
                    // silently skipped (`INV-5`).
                    let lossy = invalid.to_string_lossy();
                    if lossy.starts_with('.') {
                        continue;
                    }
                    let meta = match std::fs::symlink_metadata(&entry_path) {
                        Ok(meta) => meta,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(error) => {
                            return Err(ForgetError::Io {
                                path: entry_path.display().to_string(),
                                message: error.to_string(),
                            });
                        }
                    };
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    if meta.is_dir() || lossy.ends_with(".transcript.json") {
                        return Err(ForgetError::Path(format!(
                            "non-UTF-8 path encountered during forget walk: {}",
                            entry_path.display()
                        )));
                    }
                    continue;
                }
            };
            entries.push((name, entry_path));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, path) in entries {
            if name.starts_with('.') {
                continue;
            }
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(ForgetError::Io {
                        path: path.display().to_string(),
                        message: error.to_string(),
                    });
                }
            };
            // Never follow symlinks inside a drive walk (`E02-REQ-07`).
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if meta.is_dir() {
                // Skip the voices bank itself (holds bank JSONs, not transcripts).
                if path == bank_root
                    || canonical_bank
                        .as_ref()
                        .is_some_and(|cb| path.canonicalize().ok().as_ref() == Some(cb))
                {
                    continue;
                }
                stack.push((path, rel_path));
                continue;
            }
            if !meta.is_file() || !is_transcript_json_name(&name) {
                continue;
            }

            transcripts_scanned += 1;
            let raw_bytes = read_regular_bytes_nofollow(&path, MAX_FORGET_TRANSCRIPT_BYTES)
                .map_err(|error| ForgetError::Io {
                    path: rel_path.clone(),
                    message: error.to_string(),
                })?;
            let raw = String::from_utf8(raw_bytes).map_err(|error| ForgetError::Io {
                path: rel_path.clone(),
                message: error.to_string(),
            })?;
            let transcript =
                Transcript::from_json(&raw).map_err(|source| ForgetError::Transcript {
                    path: rel_path.clone(),
                    source,
                })?;
            let Some((scrubbed, counts)) = forget_person_in_transcript(transcript, &id_refs) else {
                continue;
            };

            let md_path = markdown_twin(&path);
            let md_rel = markdown_twin_rel(&rel_path);
            // Refuse to write through a symlinked, non-file, or unreadable `.md` twin before
            // mutating anything on disk.
            match std::fs::symlink_metadata(&md_path) {
                Ok(md_meta) if md_meta.file_type().is_symlink() || !md_meta.is_file() => {
                    return Err(ForgetError::Path(format!(
                        "refusing to overwrite non-file or symlinked transcript markdown: {md_rel}"
                    )));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(ForgetError::Io {
                        path: md_rel,
                        message: error.to_string(),
                    });
                }
            }

            let json_text = scrubbed
                .to_json()
                .map_err(|source| ForgetError::Transcript {
                    path: rel_path.clone(),
                    source,
                })?;
            let md_text = render::markdown(&scrubbed);
            planned_writes.push(PlannedTranscriptWrite {
                json_path: path,
                md_path,
                rel_path,
                md_rel,
                json_bytes: json_text.into_bytes(),
                md_bytes: md_text.into_bytes(),
                counts,
            });
        }
    }

    // Phase 2: execute the bank plan first (tombstone before deletes), then apply every planned
    // atomic transcript write.
    let bank_files_deleted = execute_bank_plan(&bank_root, &plan)?;
    let mut affected_rel_paths = existing_deletes;
    let mut rewritten_transcript_paths = Vec::with_capacity(planned_writes.len());
    let mut report = ForgetReport {
        person_id: person_id.to_owned(),
        scrubbed_ids,
        bank_files_deleted,
        transcripts_scanned,
        transcripts_scrubbed: 0,
        speakers_cleared: 0,
        vectors_removed: 0,
        candidates_removed: 0,
        affected_rel_paths: Vec::new(),
        rewritten_transcript_paths: Vec::new(),
    };

    for planned in planned_writes {
        write_atomic_file(&planned.json_path, &planned.json_bytes).map_err(|error| {
            ForgetError::Io {
                path: planned.rel_path.clone(),
                message: error.to_string(),
            }
        })?;
        write_atomic_file(&planned.md_path, &planned.md_bytes).map_err(|error| {
            ForgetError::Io {
                path: planned.md_rel.clone(),
                message: error.to_string(),
            }
        })?;

        report.transcripts_scrubbed += 1;
        report.speakers_cleared += planned.counts.speakers_cleared;
        report.vectors_removed += planned.counts.vectors_removed;
        report.candidates_removed += planned.counts.candidates_removed;
        rewritten_transcript_paths.push(planned.rel_path.clone());
        affected_rel_paths.push(planned.rel_path);
        affected_rel_paths.push(planned.md_rel);
    }

    affected_rel_paths.sort();
    affected_rel_paths.dedup();
    rewritten_transcript_paths.sort();
    rewritten_transcript_paths.dedup();
    report.affected_rel_paths = affected_rel_paths;
    report.rewritten_transcript_paths = rewritten_transcript_paths;
    Ok(report)
}

fn is_plain_file_without_symlinks(root: &Path, rel_path: &str) -> bool {
    let Ok(segments) = keeper_paths::plain_segments(rel_path) else {
        return false;
    };
    if segments.is_empty() {
        return false;
    }
    let mut current = root.to_path_buf();
    let last_index = segments.len() - 1;
    for (index, segment) in segments.into_iter().enumerate() {
        current.push(segment);
        let Ok(meta) = std::fs::symlink_metadata(&current) else {
            return false;
        };
        if meta.file_type().is_symlink() {
            return false;
        }
        if index < last_index {
            if !meta.is_dir() {
                return false;
            }
        } else if !meta.is_file() {
            return false;
        }
    }
    true
}

fn is_transcript_json_name(name: &str) -> bool {
    name == "transcript.json" || name.ends_with(".transcript.json")
}

fn markdown_twin(json_path: &Path) -> PathBuf {
    let name = json_path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = name.strip_suffix(".json").unwrap_or(&name);
    json_path.with_file_name(format!("{stem}.md"))
}

fn markdown_twin_rel(rel_json: &str) -> String {
    let stem = rel_json.strip_suffix(".json").unwrap_or(rel_json);
    format!("{stem}.md")
}

fn resolve_drive_subpath(canonical_drive: &Path, subpath: &str) -> Result<PathBuf, ForgetError> {
    if subpath.is_empty() || subpath.contains('\\') || subpath.chars().any(char::is_control) {
        return Err(ForgetError::Path(format!(
            "voices subfolder must be a plain drive-relative path: {subpath:?}"
        )));
    }
    let segments = keeper_paths::plain_segments(subpath)
        .map_err(|error| ForgetError::Path(error.to_string()))?;
    if segments.is_empty() {
        return Err(ForgetError::Path(
            "voices subfolder may not be the drive root".to_owned(),
        ));
    }
    let mut target = canonical_drive.to_path_buf();
    for segment in segments {
        target.push(segment);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err(ForgetError::Path(format!(
                        "voices subfolder may not traverse or name a symlink: {subpath}"
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ForgetError::Io {
                    path: subpath.to_owned(),
                    message: error.to_string(),
                });
            }
        }
    }
    if target == canonical_drive || !target.starts_with(canonical_drive) {
        return Err(ForgetError::Path(format!(
            "voices subfolder escapes drive root: {subpath}"
        )));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::assemble::tests::{asr, ctx};
    use crate::transcription::assemble::{assemble, PartResult};
    use crate::transcription::bank::{wav_bytes, SampleSource};
    use crate::transcription::corrections::{add_speaker, assign_speaker};
    use crate::transcription::engine::{DiarOutput, DiarSegment, DiarSpeaker};
    use crate::transcription::model::{Candidate, MatchStatus};
    use crate::transcription::plan::TrackOrigin;

    fn sample_transcript(speaker_vector: Vec<f32>) -> Transcript {
        assemble(
            &[PartResult {
                offset: 0.0,
                origin: TrackOrigin::Mixed,
                asr: asr("hello everyone nice to see you", 0.0, 0.5),
                diar: Some(DiarOutput {
                    segments: vec![DiarSegment {
                        speaker: "a".to_owned(),
                        start: 0.0,
                        end: 3.0,
                    }],
                    speakers: vec![DiarSpeaker {
                        speaker: "a".to_owned(),
                        embedding: speaker_vector,
                    }],
                }),
            }],
            None,
            &[],
            ctx(&[]),
        )
    }

    fn write_transcript_pair(dir: &Path, json_name: &str, t: &Transcript) {
        std::fs::create_dir_all(dir).expect("mkdir");
        let json_path = dir.join(json_name);
        std::fs::write(&json_path, t.to_json().expect("json")).expect("write json");
        let md_path = markdown_twin(&json_path);
        std::fs::write(&md_path, render::markdown(t)).expect("write md");
    }

    #[test]
    fn one_command_forgets_across_bank_transcripts_merged_ids_idempotently_and_safely() {
        let drive = tempfile::tempdir().expect("drive");
        let outside = tempfile::tempdir().expect("outside");
        let bank_root = drive.path().join("70-comms/voices");

        // Create Ada (A) and Ada L. (B), add voice samples, then merge A into B.
        let bank = Bank::load(&bank_root);
        let (ada_old, p1) = bank.create_person("Ada Old").expect("create old");
        execute_bank_plan(&bank_root, &p1).expect("exec old");
        let bank = Bank::load(&bank_root);
        let (ada, p2) = bank.create_person("Ada Lovelace").expect("create ada");
        execute_bank_plan(&bank_root, &p2).expect("exec ada");
        let bank = Bank::load(&bank_root);
        let (_, s1) = bank
            .add_sample(
                &ada.id,
                wav_bytes(&[0.2; 64]),
                vec![1.0, 0.0],
                "m1",
                SampleSource::default(),
            )
            .expect("sample");
        execute_bank_plan(&bank_root, &s1).expect("exec sample");
        let bank = Bank::load(&bank_root);
        execute_bank_plan(
            &bank_root,
            &bank.merge_people(&ada_old.id, &ada.id).expect("merge"),
        )
        .expect("exec merge");

        // Transcript 1: confirmed Ada with embedding vector + media file beside it.
        let t1_dir = drive.path().join("40-media/call-1");
        let t1 = assign_speaker(sample_transcript(vec![0.8, 0.6]), "S1", &ada).expect("assign t1");
        write_transcript_pair(&t1_dir, "transcript.json", &t1);
        let media_path = t1_dir.join("audio.wav");
        let media_bytes = b"RIFF-original-media-untouched";
        std::fs::write(&media_path, media_bytes).expect("write media");

        // Transcript 2: standalone file transcript holding Ada ONLY as a candidate, plus old merged id.
        let t2_dir = drive.path().join("40-media/memos");
        let mut t2 = sample_transcript(vec![0.5, 0.5]);
        t2.speakers[0].status = MatchStatus::Suggested;
        t2.speakers[0].score = Some(0.61);
        t2.speakers[0].candidates = vec![Candidate {
            person_id: ada.id.clone(),
            name: ada.name.clone(),
            score: 0.61,
        }];
        let (mut t2, s2_id) = add_speaker(t2, TrackOrigin::Mixed, None);
        let s2 = t2.speakers.iter_mut().find(|s| s.id == s2_id).expect("S2");
        s2.person_id = Some(ada_old.id.clone());
        s2.name = Some("Ada Old".to_owned());
        s2.status = MatchStatus::Auto;
        s2.embedding = Some(vec![0.3, 0.4]);
        write_transcript_pair(&t2_dir, "memo.m4a.transcript.json", &t2);

        // Transcript 3: completely unrelated transcript (must remain byte-identical).
        let t3_dir = drive.path().join("40-media/other");
        let t3 = sample_transcript(vec![0.0, 1.0]);
        write_transcript_pair(&t3_dir, "transcript.json", &t3);
        let t3_json_before = std::fs::read(t3_dir.join("transcript.json")).expect("read t3");
        let t3_md_before = std::fs::read(t3_dir.join("transcript.md")).expect("read t3 md");

        // Symlink inside drive pointing outside drive (must be ignored safely).
        let outside_t =
            assign_speaker(sample_transcript(vec![0.9, 0.1]), "S1", &ada).expect("assign outside");
        write_transcript_pair(outside.path(), "transcript.json", &outside_t);
        let outside_before = std::fs::read(outside.path().join("transcript.json")).expect("read");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), drive.path().join("40-media/escaped-link"))
            .expect("symlink");

        // Run one-command forget on Ada!
        let report =
            forget_person_in_drive(drive.path(), "70-comms/voices", &ada.id).expect("forget");
        assert_eq!(report.bank_files_deleted, 3, "person + clip + embedding");
        assert_eq!(report.transcripts_scanned, 3);
        assert_eq!(report.transcripts_scrubbed, 2);
        assert_eq!(report.speakers_cleared, 2, "t1 S1 + t2 S2 (merged-away id)");
        assert_eq!(
            report.vectors_removed, 3,
            "t1 S1 + t2 S1 (sole-candidate Suggested) + t2 S2"
        );
        assert_eq!(report.candidates_removed, 1);
        assert_eq!(
            report.rewritten_transcript_paths,
            vec![
                "40-media/call-1/transcript.json",
                "40-media/memos/memo.m4a.transcript.json"
            ]
        );
        assert!(report.scrubbed_ids.contains(&ada.id));
        assert!(report.scrubbed_ids.contains(&ada_old.id));

        // Bank has zero live Ada, zero clips, zero embeddings, and a tombstone.
        let after_bank = Bank::load(&bank_root);
        assert!(after_bank.person(&ada.id).is_none());
        assert!(after_bank.clips.is_empty());
        assert!(after_bank.samples.is_empty());
        assert!(after_bank.tombstones.iter().any(|t| t.id == ada.id));

        // Transcript 1 & 2 are scrubbed (JSON and MD), utterances & media untouched.
        let t1_raw = std::fs::read_to_string(t1_dir.join("transcript.json")).expect("read t1");
        let t1_md = std::fs::read_to_string(t1_dir.join("transcript.md")).expect("read t1 md");
        assert!(!t1_raw.contains(&ada.id) && !t1_raw.contains("Ada Lovelace"));
        assert!(!t1_md.contains("Ada Lovelace"));
        let t1_after = Transcript::from_json(&t1_raw).expect("parse t1");
        assert!(t1_after.speakers[0].embedding.is_none());
        assert_eq!(t1_after.utterances, t1.utterances);
        assert_eq!(std::fs::read(&media_path).expect("media"), media_bytes);

        let t2_raw =
            std::fs::read_to_string(t2_dir.join("memo.m4a.transcript.json")).expect("read t2");
        assert!(
            !t2_raw.contains(&ada.id) && !t2_raw.contains(&ada_old.id) && !t2_raw.contains("Ada")
        );
        let t2_after = Transcript::from_json(&t2_raw).expect("parse t2");
        assert!(t2_after.speakers[0].candidates.is_empty());
        assert_eq!(t2_after.speakers[0].status, MatchStatus::Unknown);
        assert!(
            t2_after.speakers[0].embedding.is_none() && t2_after.speakers[0].clip.is_none(),
            "sole-candidate Suggested speaker vector and clip must be wiped (INV-5)"
        );
        assert!(t2_after.speakers[1].embedding.is_none());

        // Unrelated transcript & outside symlink target are byte-identical.
        assert_eq!(
            std::fs::read(t3_dir.join("transcript.json")).expect("t3"),
            t3_json_before
        );
        assert_eq!(
            std::fs::read(t3_dir.join("transcript.md")).expect("t3 md"),
            t3_md_before
        );
        assert_eq!(
            std::fs::read(outside.path().join("transcript.json")).expect("outside"),
            outside_before
        );

        // Idempotency (`E02-REQ-07`): a late-arriving transcript carrying Ada's vector is scrubbed
        // by a second forget call without failing on the existing tombstone.
        let late_dir = drive.path().join("40-media/late-sync");
        let late = assign_speaker(sample_transcript(vec![0.7, 0.7]), "S1", &ada).expect("late");
        write_transcript_pair(&late_dir, "transcript.json", &late);
        let second =
            forget_person_in_drive(drive.path(), "70-comms/voices", &ada.id).expect("second");
        assert_eq!(second.transcripts_scrubbed, 1);
        assert_eq!(second.vectors_removed, 1);
        let late_after = Transcript::from_json(
            &std::fs::read_to_string(late_dir.join("transcript.json")).expect("late after"),
        )
        .expect("parse late");
        assert!(late_after.speakers[0].person_id.is_none());
        assert!(late_after.speakers[0].embedding.is_none());

        // Unknown non-tombstoned id is refused cleanly.
        assert!(matches!(
            forget_person_in_drive(drive.path(), "70-comms/voices", "01NOBODY"),
            Err(ForgetError::Bank(BankError::UnknownPerson(_)))
        ));

        // Escaping voices subfolder is refused cleanly.
        assert!(matches!(
            forget_person_in_drive(drive.path(), "../outside", &ada.id),
            Err(ForgetError::Path(_))
        ));

        // Two-phase safety: symlinked markdown twin aborts BEFORE mutating the bank or any
        // earlier transcript on disk.
        #[cfg(unix)]
        {
            let bank = Bank::load(&bank_root);
            let (bob, bp) = bank.create_person("Bob").expect("create bob");
            execute_bank_plan(&bank_root, &bp).expect("exec bob");

            let clean_dir = drive.path().join("40-media/aa-bob-clean");
            let bob_clean =
                assign_speaker(sample_transcript(vec![0.2, 0.8]), "S1", &bob).expect("assign bob");
            write_transcript_pair(&clean_dir, "transcript.json", &bob_clean);
            let clean_before =
                std::fs::read(clean_dir.join("transcript.json")).expect("read bob clean");

            let sym_dir = drive.path().join("40-media/zz-bob-sym-twin");
            let sym_t =
                assign_speaker(sample_transcript(vec![0.4, 0.9]), "S1", &bob).expect("sym_t");
            std::fs::create_dir_all(&sym_dir).expect("mkdir sym");
            std::fs::write(sym_dir.join("transcript.json"), sym_t.to_json().expect("j"))
                .expect("write sym j");
            let victim = outside.path().join("victim.md");
            std::fs::write(&victim, "keep-me").expect("victim");
            std::os::unix::fs::symlink(&victim, sym_dir.join("transcript.md")).expect("symlink md");

            assert!(matches!(
                forget_person_in_drive(drive.path(), "70-comms/voices", &bob.id),
                Err(ForgetError::Path(_))
            ));
            assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "keep-me");
            assert!(
                Bank::load(&bank_root).person(&bob.id).is_some(),
                "bank must remain unmutated when phase-1 validation fails"
            );
            assert_eq!(
                std::fs::read(clean_dir.join("transcript.json")).expect("bob clean after"),
                clean_before,
                "earlier transcript must remain unmutated when phase-1 validation fails"
            );
        }
    }
}
