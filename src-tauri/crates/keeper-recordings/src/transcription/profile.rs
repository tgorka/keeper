//! Read-only person profile projection (Epic 2 Story 2.4, E02-REQ-09,
//! INV-1, INV-6).
//!
//! Assembles a live voices-bank person's identity, voice-bank summary counts
//! (zero raw audio bytes, zero embedding vector floats), confirmed contact page
//! metadata, and recording appearances across a single explicit drive (zero
//! utterance text). Never mutates disk.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::bank::{Bank, ContactLink};
use super::contacts::{parse_contact_page, ContactPage};
use super::model::{MatchStatus, Transcript};

/// Maximum contact markdown page size read from disk (1 MiB).
const MAX_CONTACT_BYTES: u64 = 1024 * 1024;
/// Maximum transcript JSON size read from disk during profile scans (32 MiB).
const MAX_TRANSCRIPT_BYTES: u64 = 32 * 1024 * 1024;

/// Privacy-safe summary of a person's voice-bank footprint (no raw audio bytes
/// and no embedding floats — `INV-1`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonVoiceSummary {
    pub id: String,
    pub name: String,
    pub aliases: Vec<String>,
    pub is_self: bool,
    pub clip_count: usize,
    /// Sorted, deduplicated embedding model ids holding at least one sample for
    /// this person.
    pub embedding_models: Vec<String>,
}

/// Summary of one transcribed recording in which the person speaks (no
/// utterance text — `INV-6`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingAppearance {
    /// Drive-relative `/`-separated path to the transcript JSON.
    pub transcript_path: String,
    pub created_at: String,
    pub match_status: MatchStatus,
    pub utterance_count: usize,
    pub speaking_seconds: f64,
}

/// Combined read-only person profile (`E02-REQ-09`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonProfile {
    pub voice: PersonVoiceSummary,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact_link: Option<ContactLink>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contact: Option<ContactPage>,
    pub appearances: Vec<RecordingAppearance>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProfileError {
    #[error("Nobody matching \"{0}\" is in the voices bank.")]
    NotFound(String),
    #[error("{0}")]
    Path(String),
    #[error("{path}: {message}")]
    Io { path: String, message: String },
}

/// Assemble a privacy-safe [`PersonProfile`] for `selector` (either a live
/// voices-bank person id or a confirmed drive-relative contact path) inside
/// `drive_root`.
///
/// Strictly read-only: performs zero disk writes, never follows symlinks, and
/// returns [`ProfileError::NotFound`] for unknown or tombstoned people.
pub fn person_profile(
    drive_root: &Path,
    voices_subfolder: &str,
    selector: &str,
) -> Result<PersonProfile, ProfileError> {
    let selector = selector.trim();
    if selector.is_empty() {
        return Err(ProfileError::NotFound(String::new()));
    }
    let canonical_drive = drive_root
        .canonicalize()
        .map_err(|error| ProfileError::Io {
            path: drive_root.display().to_string(),
            message: error.to_string(),
        })?;
    if !canonical_drive.is_dir() {
        return Err(ProfileError::Path(format!(
            "drive root is not a directory: {}",
            drive_root.display()
        )));
    }
    let bank_root = resolve_no_symlink_subpath(&canonical_drive, voices_subfolder, "voices")?;
    if let Ok(meta) = std::fs::symlink_metadata(&bank_root) {
        if !meta.is_dir() {
            return Err(ProfileError::Path(format!(
                "voices path is not a directory: {voices_subfolder}"
            )));
        }
    }

    let bank = Bank::load(&bank_root);
    let person = bank
        .person(selector)
        .or_else(|| {
            bank.people
                .iter()
                .find(|p| p.contact.as_ref().is_some_and(|c| c.path == selector))
        })
        .ok_or_else(|| ProfileError::NotFound(selector.to_owned()))?;

    let clip_count = bank
        .clips
        .iter()
        .filter(|clip| clip.person == person.id)
        .count();
    let embedding_models: Vec<String> = bank
        .samples
        .iter()
        .filter(|sample| sample.person == person.id)
        .map(|sample| sample.model.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let voice = PersonVoiceSummary {
        id: person.id.clone(),
        name: person.name.clone(),
        aliases: person.aliases.clone(),
        is_self: person.is_self,
        clip_count,
        embedding_models,
    };

    let contact_link = person.contact.clone();
    let contact = contact_link
        .as_ref()
        .and_then(|link| load_linked_contact(&canonical_drive, &link.path));

    let ids = bank.ids_for_forget(&person.id);
    let appearances = scan_appearances(&canonical_drive, &bank_root, &ids)?;

    Ok(PersonProfile {
        voice,
        contact_link,
        contact,
        appearances,
    })
}

fn load_linked_contact(canonical_drive: &Path, rel_path: &str) -> Option<ContactPage> {
    let target = resolve_no_symlink_subpath(canonical_drive, rel_path, "contact").ok()?;
    let stem = target
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".md"))?;
    let raw = read_regular_string_bounded(&target, MAX_CONTACT_BYTES)?;
    parse_contact_page(rel_path, stem, &raw)
}

fn read_regular_string_bounded(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::Read as _;

    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        let flags = i32::try_from(flags.bits()).ok()?;
        options.custom_flags(flags);
    }
    let file = options.open(path).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .ok()?;
    if (buf.len() as u64) > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn scan_appearances(
    canonical_drive: &Path,
    bank_root: &Path,
    person_ids: &HashSet<String>,
) -> Result<Vec<RecordingAppearance>, ProfileError> {
    let canonical_bank = bank_root.canonicalize().ok();
    let mut appearances = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(canonical_drive.to_path_buf(), String::new())];
    while let Some((dir, rel_prefix)) = stack.pop() {
        let mut entries: Vec<(String, PathBuf)> = std::fs::read_dir(&dir)
            .map_err(|error| ProfileError::Io {
                path: dir.display().to_string(),
                message: error.to_string(),
            })?
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                Some((name, entry.path()))
            })
            .collect();
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (name, path) in entries {
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if meta.is_dir() {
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
            if !meta.is_file() || !(name == "transcript.json" || name.ends_with(".transcript.json"))
            {
                continue;
            }
            let Some(raw) = read_regular_string_bounded(&path, MAX_TRANSCRIPT_BYTES) else {
                continue;
            };
            let Ok(transcript) = Transcript::from_json(&raw) else {
                continue;
            };
            if let Some(appearance) = appearance_in(&transcript, &rel_path, person_ids) {
                appearances.push(appearance);
            }
        }
    }

    // Newest recording first by parsed RFC 3339 instant (valid timestamps before
    // unparseable strings), tie-broken deterministically by raw timestamp then path.
    appearances.sort_by(|a, b| {
        let a_ms = keeper_paths::epoch_ms_from_rfc3339(&a.created_at);
        let b_ms = keeper_paths::epoch_ms_from_rfc3339(&b.created_at);
        b_ms.cmp(&a_ms)
            .then_with(|| b.created_at.cmp(&a.created_at))
            .then_with(|| a.transcript_path.cmp(&b.transcript_path))
    });
    Ok(appearances)
}

fn appearance_in(
    transcript: &Transcript,
    rel_path: &str,
    person_ids: &HashSet<String>,
) -> Option<RecordingAppearance> {
    let spoken_speakers: HashSet<&str> = transcript
        .utterances
        .iter()
        .map(|u| u.speaker.as_str())
        .collect();

    let mut speaker_ids: HashSet<&str> = HashSet::new();
    let mut best_status: Option<MatchStatus> = None;
    for speaker in &transcript.speakers {
        let assigned = matches!(
            speaker.status,
            MatchStatus::Confirmed | MatchStatus::Me | MatchStatus::Auto
        );
        let matches = assigned
            && speaker
                .person_id
                .as_deref()
                .is_some_and(|id| person_ids.contains(id))
            && spoken_speakers.contains(speaker.id.as_str());
        if matches {
            speaker_ids.insert(speaker.id.as_str());
            best_status = Some(match best_status {
                Some(current) => stronger_status(current, speaker.status),
                None => speaker.status,
            });
        }
    }
    let match_status = best_status?;

    let mut utterance_count = 0usize;
    let mut intervals: Vec<(f64, f64)> = Vec::new();
    for utterance in &transcript.utterances {
        if speaker_ids.contains(utterance.speaker.as_str()) {
            utterance_count += 1;
            if utterance.start.is_finite()
                && utterance.end.is_finite()
                && utterance.end > utterance.start
            {
                intervals.push((utterance.start, utterance.end));
            }
        }
    }
    if utterance_count == 0 {
        return None;
    }

    // Merge overlapping intervals so concurrent tracks/edits are never double-counted.
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
    let mut raw_seconds = 0.0f64;
    let mut current: Option<(f64, f64)> = None;
    for (start, end) in intervals {
        match current {
            Some((cur_start, cur_end)) if start <= cur_end => {
                current = Some((cur_start, cur_end.max(end)));
            }
            Some((cur_start, cur_end)) => {
                let span = cur_end - cur_start;
                if span.is_finite() && (raw_seconds + span).is_finite() {
                    raw_seconds += span;
                }
                current = Some((start, end));
            }
            None => current = Some((start, end)),
        }
    }
    if let Some((cur_start, cur_end)) = current {
        let span = cur_end - cur_start;
        if span.is_finite() && (raw_seconds + span).is_finite() {
            raw_seconds += span;
        }
    }
    let speaking_seconds = if !raw_seconds.is_finite() {
        0.0
    } else if (raw_seconds * 1000.0).is_finite() {
        (raw_seconds * 1000.0).round() / 1000.0
    } else {
        raw_seconds.round()
    };

    Some(RecordingAppearance {
        transcript_path: rel_path.to_owned(),
        created_at: transcript.created_at.clone(),
        match_status,
        utterance_count,
        speaking_seconds,
    })
}

fn status_rank(status: MatchStatus) -> u8 {
    match status {
        MatchStatus::Confirmed => 4,
        MatchStatus::Me => 3,
        MatchStatus::Auto => 2,
        MatchStatus::Suggested => 1,
        MatchStatus::Unknown => 0,
    }
}

fn stronger_status(left: MatchStatus, right: MatchStatus) -> MatchStatus {
    if status_rank(right) > status_rank(left) {
        right
    } else {
        left
    }
}

fn resolve_no_symlink_subpath(
    canonical_drive: &Path,
    subpath: &str,
    label: &str,
) -> Result<PathBuf, ProfileError> {
    if subpath.is_empty() || subpath.contains('\\') || subpath.chars().any(char::is_control) {
        return Err(ProfileError::Path(format!(
            "{label} path must be a plain drive-relative path: {subpath:?}"
        )));
    }
    let segments = keeper_paths::plain_segments(subpath)
        .map_err(|error| ProfileError::Path(format!("{label}: {error}")))?;
    if segments.is_empty() {
        return Err(ProfileError::Path(format!(
            "{label} path may not be the drive root"
        )));
    }
    let mut target = canonical_drive.to_path_buf();
    for segment in segments {
        target.push(segment);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(ProfileError::Path(format!(
                    "{label} path may not traverse or name a symlink: {subpath}"
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(ProfileError::Io {
                    path: subpath.to_owned(),
                    message: error.to_string(),
                });
            }
        }
    }
    if target == canonical_drive || !target.starts_with(canonical_drive) {
        return Err(ProfileError::Path(format!(
            "{label} path escapes drive root: {subpath}"
        )));
    }
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::assemble::tests::{asr, ctx};
    use crate::transcription::assemble::{assemble, PartResult};
    use crate::transcription::bank::{execute_bank_plan, wav_bytes, SampleSource};
    use crate::transcription::corrections::assign_speaker;
    use crate::transcription::engine::{DiarOutput, DiarSegment, DiarSpeaker};
    use crate::transcription::forget::forget_person_in_drive;
    use crate::transcription::model::Candidate;
    use crate::transcription::plan::TrackOrigin;

    fn make_transcript(words: &str, created_at: &str, vector: Vec<f32>) -> Transcript {
        let mut t = assemble(
            &[PartResult {
                offset: 0.0,
                origin: TrackOrigin::Mixed,
                asr: asr(words, 0.0, 0.5),
                diar: Some(DiarOutput {
                    segments: vec![DiarSegment {
                        speaker: "a".to_owned(),
                        start: 0.0,
                        end: 4.0,
                    }],
                    speakers: vec![DiarSpeaker {
                        speaker: "a".to_owned(),
                        embedding: vector,
                    }],
                }),
            }],
            None,
            &[],
            ctx(&[]),
        );
        t.created_at = created_at.to_owned();
        t
    }

    #[test]
    fn person_profile_combines_contact_voice_summary_and_appearances_without_biometric_or_text_leaks(
    ) {
        let drive = tempfile::tempdir().expect("drive");
        let outside = tempfile::tempdir().expect("outside");
        let bank_root = drive.path().join("70-comms/voices");
        let contacts_dir = drive.path().join("messages/contacts");
        std::fs::create_dir_all(&contacts_dir).expect("mkdir contacts");
        std::fs::write(
            contacts_dir.join("Ada Lovelace.md"),
            "---\ntype: person\ntitle: Ada Lovelace\ndescription: Analytical Engine\nhandles:\n  - mailto:ada@example.com\n  - tel:+441234567890\ngoogle:\n  id: people/c42\n---\n\nPrivate note body\n",
        )
        .expect("write contact");

        let bank = Bank::load(&bank_root);
        let (ada_alias, p0) = bank.create_person("Lady Ada").expect("create alias");
        execute_bank_plan(&bank_root, &p0).expect("exec alias");
        let bank = Bank::load(&bank_root);
        let (ada, p1) = bank.create_person("Ada Lovelace").expect("create ada");
        execute_bank_plan(&bank_root, &p1).expect("exec ada");
        let bank = Bank::load(&bank_root);
        let (_, s1) = bank
            .add_sample(
                &ada.id,
                wav_bytes(&[0.25; 64]),
                vec![0.12345, 0.98765],
                "model-a",
                SampleSource {
                    transcript: "40-media/c1/transcript.json".to_owned(),
                    start: 0.0,
                    end: 2.0,
                },
            )
            .expect("sample 1");
        execute_bank_plan(&bank_root, &s1).expect("exec s1");
        let bank = Bank::load(&bank_root);
        let (_, s2) = bank
            .add_sample(
                &ada.id,
                wav_bytes(&[0.3; 64]),
                vec![0.54321, 0.11111],
                "model-b",
                SampleSource {
                    transcript: "40-media/c2/transcript.json".to_owned(),
                    start: 1.0,
                    end: 3.0,
                },
            )
            .expect("sample 2");
        execute_bank_plan(&bank_root, &s2).expect("exec s2");
        let bank = Bank::load(&bank_root);
        execute_bank_plan(
            &bank_root,
            &bank.merge_people(&ada_alias.id, &ada.id).expect("merge"),
        )
        .expect("exec merge");
        let bank = Bank::load(&bank_root);
        execute_bank_plan(
            &bank_root,
            &bank
                .link_contact(&ada.id, "messages/contacts/Ada Lovelace.md", None)
                .expect("link"),
        )
        .expect("exec link");

        // Transcript 1 (newer): Ada confirmed directly.
        let t1_dir = drive.path().join("40-media/c1");
        std::fs::create_dir_all(&t1_dir).expect("mkdir c1");
        let t1 = assign_speaker(
            make_transcript(
                "top secret spoken phrase alpha",
                "2026-12-20T10:00:00Z",
                vec![0.12345, 0.98765],
            ),
            "S1",
            &ada,
        )
        .expect("assign t1");
        std::fs::write(t1_dir.join("transcript.json"), t1.to_json().expect("j1"))
            .expect("write t1");

        // Transcript 2 (older): carries merged-away `ada_alias.id` (`Auto`).
        let t2_dir = drive.path().join("40-media/c2");
        std::fs::create_dir_all(&t2_dir).expect("mkdir c2");
        let mut t2 = make_transcript(
            "confidential utterance beta",
            "2026-12-10T08:00:00Z",
            vec![0.54321, 0.11111],
        );
        t2.speakers[0].person_id = Some(ada_alias.id.clone());
        t2.speakers[0].name = Some("Lady Ada".to_owned());
        t2.speakers[0].status = MatchStatus::Auto;
        std::fs::write(
            t2_dir.join("memo.m4a.transcript.json"),
            t2.to_json().expect("j2"),
        )
        .expect("write t2");

        // Transcript 3: Ada is ONLY a suggested candidate (not assigned) — must NOT appear.
        let t3_dir = drive.path().join("40-media/c3");
        std::fs::create_dir_all(&t3_dir).expect("mkdir c3");
        let mut t3 = make_transcript(
            "someone else talking",
            "2026-12-22T09:00:00Z",
            vec![0.1, 0.9],
        );
        t3.speakers[0].status = MatchStatus::Suggested;
        t3.speakers[0].candidates = vec![Candidate {
            person_id: ada.id.clone(),
            name: ada.name.clone(),
            score: 0.6,
        }];
        std::fs::write(t3_dir.join("transcript.json"), t3.to_json().expect("j3"))
            .expect("write t3");

        // Transcript 4: Ada is a lineless speaker (0 utterances) — must NOT appear.
        let t4_dir = drive.path().join("40-media/c4");
        std::fs::create_dir_all(&t4_dir).expect("mkdir c4");
        let mut t4 = make_transcript("someone else", "2026-12-23T09:00:00Z", vec![0.1, 0.9]);
        t4.speakers.push(crate::transcription::model::Speaker {
            id: "S2".to_owned(),
            origin: TrackOrigin::Mixed,
            person_id: Some(ada.id.clone()),
            name: Some(ada.name.clone()),
            status: MatchStatus::Confirmed,
            score: None,
            candidates: Vec::new(),
            embedding: None,
            clip: None,
        });
        std::fs::write(t4_dir.join("transcript.json"), t4.to_json().expect("j4"))
            .expect("write t4");

        // Outside symlinked transcript must be ignored.
        let out_t = assign_speaker(
            make_transcript("outside secret", "2026-12-25T12:00:00Z", vec![0.5, 0.5]),
            "S1",
            &ada,
        )
        .expect("assign out");
        std::fs::write(
            outside.path().join("transcript.json"),
            out_t.to_json().expect("jo"),
        )
        .expect("write out");
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), drive.path().join("40-media/out-link"))
            .expect("symlink");

        // Query by bank id AND by confirmed contact path yield identical profiles.
        let by_id = person_profile(drive.path(), "70-comms/voices", &ada.id).expect("by id");
        let by_contact = person_profile(
            drive.path(),
            "70-comms/voices",
            "messages/contacts/Ada Lovelace.md",
        )
        .expect("by contact");
        assert_eq!(by_id, by_contact);

        assert_eq!(by_id.voice.id, ada.id);
        assert_eq!(by_id.voice.name, "Ada Lovelace");
        assert_eq!(by_id.voice.aliases, ["Lady Ada"]);
        assert_eq!(by_id.voice.clip_count, 2);
        assert_eq!(by_id.voice.embedding_models, ["model-a", "model-b"]);

        let contact = by_id.contact.as_ref().expect("contact parsed");
        assert_eq!(contact.title, "Ada Lovelace");
        assert_eq!(contact.description.as_deref(), Some("Analytical Engine"));
        assert_eq!(
            contact.handles,
            ["mailto:ada@example.com", "tel:+441234567890"]
        );
        assert_eq!(contact.google_id.as_deref(), Some("people/c42"));

        assert_eq!(by_id.appearances.len(), 2);
        assert_eq!(
            by_id.appearances[0].transcript_path,
            "40-media/c1/transcript.json"
        );
        assert_eq!(by_id.appearances[0].match_status, MatchStatus::Confirmed);
        assert_eq!(by_id.appearances[0].utterance_count, 1);
        assert!(by_id.appearances[0].speaking_seconds > 0.0);
        assert_eq!(
            by_id.appearances[1].transcript_path,
            "40-media/c2/memo.m4a.transcript.json"
        );
        assert_eq!(by_id.appearances[1].match_status, MatchStatus::Auto);

        // Privacy boundary check (`INV-1`, `INV-6`): ZERO utterance text, ZERO contact note body,
        // ZERO embedding floats, ZERO audio bytes anywhere in serialized JSON.
        let serialized = serde_json::to_string(&by_id).expect("serialize");
        for forbidden in [
            "secret",
            "confidential",
            "alpha",
            "beta",
            "Private note body",
            "0.12345",
            "0.98765",
            "0.54321",
            "RIFF",
        ] {
            assert!(
                !serialized.contains(forbidden),
                "profile JSON leaked forbidden content `{forbidden}`: {serialized}"
            );
        }

        // Nonexistent person returns NotFound.
        assert!(matches!(
            person_profile(drive.path(), "70-comms/voices", "01NOBODY"),
            Err(ProfileError::NotFound(_))
        ));

        // After forgetting Ada, querying by id OR contact path returns NotFound.
        forget_person_in_drive(drive.path(), "70-comms/voices", &ada.id).expect("forget");
        assert!(matches!(
            person_profile(drive.path(), "70-comms/voices", &ada.id),
            Err(ProfileError::NotFound(_))
        ));
        assert!(matches!(
            person_profile(
                drive.path(),
                "70-comms/voices",
                "messages/contacts/Ada Lovelace.md"
            ),
            Err(ProfileError::NotFound(_))
        ));
    }

    #[test]
    fn person_profile_edge_cases_offsets_overlaps_symlinks_and_read_only() {
        let drive = tempfile::tempdir().expect("drive");
        let outside = tempfile::tempdir().expect("outside");
        let bank_root = drive.path().join("70-comms/voices");
        let bank = Bank::load(&bank_root);
        let (ada, p1) = bank.create_person("Ada").expect("create");
        execute_bank_plan(&bank_root, &p1).expect("exec");

        // Regular file as voices_subfolder is rejected cleanly.
        std::fs::write(drive.path().join("not-a-dir"), "x").expect("write file");
        assert!(matches!(
            person_profile(drive.path(), "not-a-dir", &ada.id),
            Err(ProfileError::Path(_))
        ));

        // Symlinked bank person JSON and symlinked `people/` directory pointing outside drive
        // are ignored by Bank::load (using valid `Person` JSON so parse failures cannot
        // masquerade as symlink rejection).
        let escaped_person = crate::transcription::bank::Person {
            version: 1,
            id: "01SYMPERSON".to_owned(),
            name: "Escaped".to_owned(),
            aliases: Vec::new(),
            is_self: false,
            contact: None,
            created_at: "2026-12-20T00:00:00Z".to_owned(),
            updated_at: "2026-12-20T00:00:00Z".to_owned(),
        };
        let escaped_json = serde_json::to_string(&escaped_person).expect("serialize person");
        assert!(
            serde_json::from_str::<crate::transcription::bank::Person>(&escaped_json).is_ok(),
            "fixture must deserialize as a valid Person"
        );
        #[cfg(unix)]
        {
            let outside_person = outside.path().join("01SYMPERSON.json");
            std::fs::write(&outside_person, &escaped_json).expect("outside person");
            std::os::unix::fs::symlink(&outside_person, bank_root.join("people/01SYMPERSON.json"))
                .expect("symlink person");
            let loaded = Bank::load(&bank_root);
            assert!(
                loaded.warnings.is_empty(),
                "symlinked person file must be skipped silently without parse warnings: {:?}",
                loaded.warnings
            );
            assert!(loaded.person("01SYMPERSON").is_none());
            assert!(matches!(
                person_profile(drive.path(), "70-comms/voices", "01SYMPERSON"),
                Err(ProfileError::NotFound(_))
            ));

            let outside_people_dir = outside.path().join("outside-people");
            std::fs::create_dir_all(&outside_people_dir).expect("mkdir outside-people");
            let dir_person = crate::transcription::bank::Person {
                id: "01SYMDIRPERSON".to_owned(),
                name: "EscapedDir".to_owned(),
                ..escaped_person
            };
            let dir_json = serde_json::to_string(&dir_person).expect("serialize dir person");
            assert!(serde_json::from_str::<crate::transcription::bank::Person>(&dir_json).is_ok());
            std::fs::write(outside_people_dir.join("01SYMDIRPERSON.json"), &dir_json)
                .expect("write outside dir person");
            let sym_bank_root = drive.path().join("70-comms/sym-voices");
            std::fs::create_dir_all(&sym_bank_root).expect("mkdir sym-voices");
            std::os::unix::fs::symlink(&outside_people_dir, sym_bank_root.join("people"))
                .expect("symlink people dir");
            let sym_loaded = Bank::load(&sym_bank_root);
            assert!(sym_loaded.warnings.is_empty());
            assert!(sym_loaded.people.is_empty());
            assert!(matches!(
                person_profile(drive.path(), "70-comms/sym-voices", "01SYMDIRPERSON"),
                Err(ProfileError::NotFound(_))
            ));
        }

        // Mixed timezone offsets: `12:30:00Z` is 27 minutes NEWER than `14:03:07+02:00` (12:03:07Z).
        // Also tests lineless Confirmed + speaking Auto (must report Auto, NOT Confirmed),
        // overlapping utterances (must merge [0,3] + [1,4] = 4.0s, not 6.0s), and extreme finite
        // spans (must serialize valid JSON, never `null`).
        let d_utc = drive.path().join("40-media/utc-newer");
        std::fs::create_dir_all(&d_utc).expect("mkdir utc");
        let mut t_utc = make_transcript("hello there", "2026-10-20T12:30:00Z", vec![0.1, 0.2]);
        t_utc.speakers[0].person_id = Some(ada.id.clone());
        t_utc.speakers[0].name = Some("Ada".to_owned());
        t_utc.speakers[0].status = MatchStatus::Auto;
        // Lineless Confirmed speaker for the same person must NOT upgrade Auto -> Confirmed.
        t_utc.speakers.push(crate::transcription::model::Speaker {
            id: "S9".to_owned(),
            origin: TrackOrigin::System,
            person_id: Some(ada.id.clone()),
            name: Some("Ada".to_owned()),
            status: MatchStatus::Confirmed,
            score: None,
            candidates: Vec::new(),
            embedding: None,
            clip: None,
        });
        // Two overlapping utterances [0.0, 3.0] and [1.0, 4.0] => merged 4.0s (not 6.0s).
        t_utc.utterances[0].start = 0.0;
        t_utc.utterances[0].end = 3.0;
        let mut overlap = t_utc.utterances[0].clone();
        overlap.id = "u2".to_owned();
        overlap.start = 1.0;
        overlap.end = 4.0;
        t_utc.utterances.push(overlap);
        std::fs::write(d_utc.join("transcript.json"), t_utc.to_json().expect("j"))
            .expect("write utc");

        let d_off = drive.path().join("40-media/offset-older");
        std::fs::create_dir_all(&d_off).expect("mkdir off");
        let mut t_off =
            make_transcript("earlier call", "2026-10-20T14:03:07+02:00", vec![0.3, 0.4]);
        t_off.speakers[0].person_id = Some(ada.id.clone());
        t_off.speakers[0].name = Some("Ada".to_owned());
        t_off.speakers[0].status = MatchStatus::Me;
        t_off.utterances[0].start = 0.0;
        t_off.utterances[0].end = 1e306;
        std::fs::write(d_off.join("transcript.json"), t_off.to_json().expect("j"))
            .expect("write off");

        // Bogus Suggested speaker carrying person_id must NOT appear.
        let d_sug = drive.path().join("40-media/bogus-suggested");
        std::fs::create_dir_all(&d_sug).expect("mkdir sug");
        let mut t_sug = make_transcript("maybe", "2026-10-21T00:00:00Z", vec![0.5, 0.5]);
        t_sug.speakers[0].person_id = Some(ada.id.clone());
        t_sug.speakers[0].status = MatchStatus::Suggested;
        std::fs::write(d_sug.join("transcript.json"), t_sug.to_json().expect("j"))
            .expect("write sug");

        let prof = person_profile(drive.path(), "70-comms/voices", &ada.id).expect("profile");
        assert_eq!(prof.appearances.len(), 2);
        assert_eq!(
            prof.appearances[0].transcript_path,
            "40-media/utc-newer/transcript.json"
        );
        assert_eq!(prof.appearances[0].match_status, MatchStatus::Auto);
        assert_eq!(prof.appearances[0].utterance_count, 2);
        assert_eq!(prof.appearances[0].speaking_seconds, 4.0);
        assert_eq!(
            prof.appearances[1].transcript_path,
            "40-media/offset-older/transcript.json"
        );
        assert_eq!(prof.appearances[1].match_status, MatchStatus::Me);
        let roundtrip: PersonProfile =
            serde_json::from_str(&serde_json::to_string(&prof).expect("json")).expect("roundtrip");
        assert_eq!(roundtrip, prof);
    }
}
