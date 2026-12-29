//! `keeper-cli voices`: local voices-bank inspection, read-only contact-link
//! proposals, explicit human link confirmation/unlinking, and `OKR-2` counts
//! (Epic 2, AD-4, INV-1, INV-2, INV-3).
//!
//! Operates strictly on one explicit local drive (`--drive`), never across
//! drives and never sending voice data or transcript text to any model.

use std::path::{Path, PathBuf};

use clap::Subcommand;
use keeper_recordings::transcription::{
    execute_bank_plan, forget_person_in_drive, load_contact_pages, person_profile,
    propose_contact_matches, Bank, BankError, ContactLoadError, ForgetError, ProfileError,
};
use serde_json::{json, Value};

use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_FAILURE, EXIT_OK};

const DEFAULT_VOICES: &str = "70-comms/voices";
const DEFAULT_CONTACTS: &str = "messages/contacts";

#[derive(clap::Args)]
pub(crate) struct Args {
    /// Local drive root directory (`INV-3`: explicit, one drive at a time).
    #[arg(long, global = true)]
    drive: Option<PathBuf>,
    /// Drive-relative voices bank subfolder.
    #[arg(long, global = true, default_value = DEFAULT_VOICES)]
    voices: String,
    /// Drive-relative contacts subfolder containing `type: person` pages.
    #[arg(long, global = true, default_value = DEFAULT_CONTACTS)]
    contacts: String,
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Report voices-bank counts including `OKR-2` contact-linked coverage.
    Status,
    /// Propose voice-to-contact matches read-only (zero files written).
    ProposeContacts,
    /// Confirm a link between a voices-bank person and a drive-relative contact page.
    LinkContact {
        /// Voices-bank person id (ULID).
        person_id: String,
        /// Drive-relative `/`-separated path to the contact page.
        contact_path: String,
        /// Optional graph node id for the contact.
        #[arg(long)]
        node_id: Option<String>,
    },
    /// Remove a confirmed contact link from a voices-bank person.
    UnlinkContact {
        /// Voices-bank person id (ULID).
        person_id: String,
    },
    /// Forget a person across the voices bank and every transcript on this drive (AD-9).
    Forget {
        /// Voices-bank person id (ULID).
        person_id: String,
    },
    /// Show a privacy-safe person profile: contact details, voice summary counts,
    /// and recording appearances (no vectors, audio, or utterance text).
    Profile {
        /// Voices-bank person id (ULID) or confirmed drive-relative contact path.
        selector: String,
    },
}

pub(crate) fn main(args: Args, printer: &Printer) -> u8 {
    match run(args) {
        Ok((value, human)) => {
            printer.answer(&value, |_| human);
            EXIT_OK
        }
        Err((code, kind, detail)) => {
            eprintln!("error: {detail}");
            if printer.is_json() {
                printer.answer(
                    &json!({"ok": false, "error": kind, "detail": detail}),
                    |_| String::new(),
                );
            }
            code
        }
    }
}

fn run(args: Args) -> Result<(Value, String), (u8, &'static str, String)> {
    let drive = args.drive.as_deref().ok_or_else(|| {
        (
            EXIT_CONFIG,
            "usage",
            "voices needs --drive <path>".to_owned(),
        )
    })?;
    if !drive.is_dir() {
        return Err((
            EXIT_CONFIG,
            "usage",
            format!("drive directory does not exist: {}", drive.display()),
        ));
    }
    let bank_root = resolve_subpath(drive, &args.voices, "--voices")?;

    match args.verb {
        Verb::Status => {
            let bank = Bank::load(&bank_root);
            let stats = bank.stats();
            let value = json!({
                "ok": true,
                "voices": args.voices,
                "stats": stats,
                "warnings": bank.warnings.len(),
            });
            let human = format!(
                "{} people ({} linked to contact, {} unlinked), {} clips, {} embeddings, {} tombstones",
                stats.people,
                stats.linked_to_contact,
                stats.unlinked,
                stats.clips,
                stats.embeddings,
                stats.tombstones
            );
            Ok((value, human))
        }
        Verb::ProposeContacts => {
            let _ = resolve_subpath(drive, &args.contacts, "--contacts")?;
            let bank = Bank::load(&bank_root);
            let contacts = load_contact_pages(drive, &args.contacts).map_err(contact_err)?;
            let proposals = propose_contact_matches(&bank, &contacts);
            let count = proposals.len();
            let mut lines = Vec::with_capacity(count + 1);
            lines.push(format!(
                "{count} contact proposal(s) across {} contact page(s)",
                contacts.len()
            ));
            for proposal in &proposals {
                lines.push(format!(
                    "  {} ({}) -> {} [score {:.2}, {}]",
                    proposal.person_id,
                    proposal.person_name,
                    proposal.contact_path,
                    proposal.score,
                    proposal.reason
                ));
            }
            let value = json!({
                "ok": true,
                "contactsScanned": contacts.len(),
                "proposals": proposals,
            });
            Ok((value, lines.join("\n")))
        }
        Verb::LinkContact {
            person_id,
            contact_path,
            node_id,
        } => {
            // Confirm `contact_path` is strictly inside `--drive`, follows no symlink,
            // and is not an existing directory.
            let target = resolve_subpath(drive, &contact_path, "contact_path")?;
            if target.is_dir() {
                return Err((
                    EXIT_CONFIG,
                    "usage",
                    format!("contact_path points to a directory, not a file: {contact_path}"),
                ));
            }
            let bank = Bank::load(&bank_root);
            let plan = bank
                .link_contact(&person_id, &contact_path, node_id)
                .map_err(bank_err)?;
            execute_bank_plan(&bank_root, &plan).map_err(bank_err)?;
            let updated = Bank::load(&bank_root);
            let person = updated.person(&person_id);
            let value = json!({
                "ok": true,
                "personId": person_id,
                "contact": person.and_then(|p| p.contact.as_ref()),
            });
            let human = format!("linked person {person_id} to {contact_path}");
            Ok((value, human))
        }
        Verb::UnlinkContact { person_id } => {
            let bank = Bank::load(&bank_root);
            let plan = bank.unlink_contact(&person_id).map_err(bank_err)?;
            let changed = !plan.writes.is_empty();
            execute_bank_plan(&bank_root, &plan).map_err(bank_err)?;
            let value = json!({
                "ok": true,
                "personId": person_id,
                "unlinked": changed,
            });
            let human = if changed {
                format!("unlinked contact from person {person_id}")
            } else {
                format!("person {person_id} had no contact link")
            };
            Ok((value, human))
        }
        Verb::Forget { person_id } => {
            let report =
                forget_person_in_drive(drive, &args.voices, &person_id).map_err(forget_err)?;
            let human = format!(
                "forgot {}: deleted {} bank file(s), scrubbed {} of {} transcript(s) ({} speaker(s), {} vector(s), {} candidate(s))",
                report.person_id,
                report.bank_files_deleted,
                report.transcripts_scrubbed,
                report.transcripts_scanned,
                report.speakers_cleared,
                report.vectors_removed,
                report.candidates_removed
            );
            let value = json!({
                "ok": true,
                "report": report,
            });
            Ok((value, human))
        }
        Verb::Profile { selector } => {
            let profile = person_profile(drive, &args.voices, &selector).map_err(profile_err)?;
            let mut lines = Vec::new();
            let models = if profile.voice.embedding_models.is_empty() {
                "none".to_owned()
            } else {
                profile.voice.embedding_models.join(", ")
            };
            lines.push(format!(
                "{} ({}) — {} clip(s), embedding models: {models}",
                profile.voice.name, profile.voice.id, profile.voice.clip_count
            ));
            if let Some(contact) = &profile.contact {
                let handles = if contact.handles.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", contact.handles.join(", "))
                };
                lines.push(format!(
                    "  contact: {} ({}){handles}",
                    contact.title, contact.path
                ));
            } else if let Some(link) = &profile.contact_link {
                lines.push(format!("  contact link: {} (page unavailable)", link.path));
            }
            lines.push(format!("  appearances: {}", profile.appearances.len()));
            for app in &profile.appearances {
                lines.push(format!(
                    "    {}  {}  ({} utterance(s), {:.1}s)",
                    app.created_at, app.transcript_path, app.utterance_count, app.speaking_seconds
                ));
            }
            let value = json!({
                "ok": true,
                "profile": profile,
            });
            Ok((value, lines.join("\n")))
        }
    }
}

/// Resolve a non-empty drive-relative `/`-separated subpath strictly beneath
/// `drive`, refusing escapes, drive-root aliases, and any symlink component.
fn resolve_subpath(
    drive: &Path,
    subpath: &str,
    label: &str,
) -> Result<PathBuf, (u8, &'static str, String)> {
    if subpath.is_empty() || subpath.contains('\\') || subpath.chars().any(char::is_control) {
        return Err((
            EXIT_CONFIG,
            "usage",
            format!("{label} must be a non-empty drive-relative path: {subpath:?}"),
        ));
    }
    let segments = keeper_paths::plain_segments(subpath)
        .map_err(|error| (EXIT_CONFIG, "usage", format!("{label}: {error}")))?;
    if segments.is_empty() {
        return Err((
            EXIT_CONFIG,
            "usage",
            format!("{label} must name a path inside the drive"),
        ));
    }
    let canonical_drive = drive
        .canonicalize()
        .map_err(|error| (EXIT_FAILURE, "io", error.to_string()))?;
    let mut target = canonical_drive.clone();
    for segment in segments {
        target.push(segment);
        match std::fs::symlink_metadata(&target) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    return Err((
                        EXIT_CONFIG,
                        "usage",
                        format!("{label} may not traverse or name a symlink: {subpath}"),
                    ));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err((EXIT_FAILURE, "io", error.to_string())),
        }
    }
    if target == canonical_drive || !target.starts_with(&canonical_drive) {
        return Err((
            EXIT_CONFIG,
            "usage",
            format!("{label} must stay strictly inside the drive: {subpath}"),
        ));
    }
    Ok(target)
}

fn bank_err(error: BankError) -> (u8, &'static str, String) {
    match error {
        BankError::Io { .. } => (EXIT_FAILURE, "io", error.to_string()),
        other => (EXIT_CONFIG, "bank", other.to_string()),
    }
}

fn contact_err(error: ContactLoadError) -> (u8, &'static str, String) {
    match error {
        ContactLoadError::Io { .. } => (EXIT_FAILURE, "io", error.to_string()),
        ContactLoadError::Path(_) => (EXIT_CONFIG, "contacts", error.to_string()),
    }
}

fn forget_err(error: ForgetError) -> (u8, &'static str, String) {
    match error {
        ForgetError::Bank(bank_error) => bank_err(bank_error),
        ForgetError::Path(_) => (EXIT_CONFIG, "usage", error.to_string()),
        ForgetError::Io { .. } | ForgetError::Transcript { .. } => {
            (EXIT_FAILURE, "forget", error.to_string())
        }
    }
}

fn profile_err(error: ProfileError) -> (u8, &'static str, String) {
    match error {
        ProfileError::NotFound(_) => (EXIT_CONFIG, "not_found", error.to_string()),
        ProfileError::Path(_) => (EXIT_CONFIG, "usage", error.to_string()),
        ProfileError::Io { .. } => (EXIT_FAILURE, "io", error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_recordings::transcription::Bank;

    #[test]
    fn status_propose_link_and_unlink_end_to_end() {
        let drive = tempfile::tempdir().expect("drive");
        let bank_root = drive.path().join("70-comms/voices");
        let contacts_dir = drive.path().join("messages/contacts");
        std::fs::create_dir_all(&contacts_dir).expect("mkdir contacts");
        std::fs::write(
            contacts_dir.join("Ada Lovelace.md"),
            "---\ntype: person\ntitle: Ada Lovelace\nhandles:\n  - mailto:ada@example.com\n---\n",
        )
        .expect("write contact");

        let bank = Bank::load(&bank_root);
        let (ada, plan) = bank.create_person("Ada Lovelace").expect("create");
        execute_bank_plan(&bank_root, &plan).expect("exec create");

        let make = |verb: Verb| Args {
            drive: Some(drive.path().to_path_buf()),
            voices: DEFAULT_VOICES.to_owned(),
            contacts: DEFAULT_CONTACTS.to_owned(),
            verb,
        };

        // 1. Status before link
        let (status, _) = run(make(Verb::Status)).expect("status 1");
        assert_eq!(status["stats"]["people"], 1);
        assert_eq!(status["stats"]["linkedToContact"], 0);
        assert_eq!(status["stats"]["unlinked"], 1);

        // 2. Propose contacts is read-only and returns Ada's exact match (in JSON & human text)
        let (proposed, human_proposed) = run(make(Verb::ProposeContacts)).expect("propose");
        assert_eq!(proposed["contactsScanned"], 1);
        let list = proposed["proposals"].as_array().expect("array");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0]["personId"], ada.id);
        assert_eq!(list[0]["contactPath"], "messages/contacts/Ada Lovelace.md");
        assert_eq!(list[0]["kind"], "exactName");
        assert!(human_proposed.contains(&ada.id));
        assert!(human_proposed.contains("messages/contacts/Ada Lovelace.md"));
        assert!(human_proposed.contains("exact name match"));

        // Still unlinked after propose (INV-2)
        let (status_after_propose, _) = run(make(Verb::Status)).expect("status after propose");
        assert_eq!(status_after_propose["stats"]["linkedToContact"], 0);

        // 3. Confirm link and re-check OKR-2 status
        let (linked, _) = run(make(Verb::LinkContact {
            person_id: ada.id.clone(),
            contact_path: "messages/contacts/Ada Lovelace.md".to_owned(),
            node_id: Some("01CONTACTNODE".to_owned()),
        }))
        .expect("link");
        assert_eq!(
            linked["contact"]["path"],
            "messages/contacts/Ada Lovelace.md"
        );
        let (status_linked, _) = run(make(Verb::Status)).expect("status linked");
        assert_eq!(status_linked["stats"]["linkedToContact"], 1);
        assert_eq!(status_linked["stats"]["unlinked"], 0);

        // 3b. Profile resolves Ada by both id and contact path while linked
        let (prof, human_prof) = run(make(Verb::Profile {
            selector: ada.id.clone(),
        }))
        .expect("profile by id");
        assert_eq!(prof["profile"]["voice"]["id"], ada.id);
        assert_eq!(prof["profile"]["contact"]["title"], "Ada Lovelace");
        assert_eq!(
            prof["profile"]["contact"]["handles"][0],
            "mailto:ada@example.com"
        );
        assert!(human_prof.contains("Ada Lovelace"));
        assert!(human_prof.contains("mailto:ada@example.com"));
        let (prof_by_path, _) = run(make(Verb::Profile {
            selector: "messages/contacts/Ada Lovelace.md".to_owned(),
        }))
        .expect("profile by contact path");
        assert_eq!(prof_by_path["profile"], prof["profile"]);

        // 4. Unlink and re-check
        let (unlinked, _) = run(make(Verb::UnlinkContact {
            person_id: ada.id.clone(),
        }))
        .expect("unlink");
        assert_eq!(unlinked["unlinked"], true);
        let (status_unlinked, _) = run(make(Verb::Status)).expect("status unlinked");
        assert_eq!(status_unlinked["stats"]["linkedToContact"], 0);

        // 5. Validation & symlink refusals exit with EXIT_CONFIG (2)
        assert_eq!(
            run(Args {
                drive: None,
                voices: DEFAULT_VOICES.to_owned(),
                contacts: DEFAULT_CONTACTS.to_owned(),
                verb: Verb::Status,
            })
            .expect_err("missing drive")
            .0,
            EXIT_CONFIG
        );
        assert_eq!(
            run(Args {
                drive: Some(drive.path().join("absent-drive")),
                voices: DEFAULT_VOICES.to_owned(),
                contacts: DEFAULT_CONTACTS.to_owned(),
                verb: Verb::Status,
            })
            .expect_err("absent drive")
            .0,
            EXIT_CONFIG
        );
        assert_eq!(
            run(Args {
                drive: Some(drive.path().to_path_buf()),
                voices: "../outside".to_owned(),
                contacts: DEFAULT_CONTACTS.to_owned(),
                verb: Verb::Status,
            })
            .expect_err("escape voices")
            .0,
            EXIT_CONFIG
        );
        assert_eq!(
            run(Args {
                drive: Some(drive.path().to_path_buf()),
                voices: DEFAULT_VOICES.to_owned(),
                contacts: "../outside".to_owned(),
                verb: Verb::ProposeContacts,
            })
            .expect_err("escape contacts")
            .0,
            EXIT_CONFIG
        );
        assert_eq!(
            run(make(Verb::LinkContact {
                person_id: ada.id.clone(),
                contact_path: "messages/contacts".to_owned(),
                node_id: None,
            }))
            .expect_err("directory as contact_path")
            .0,
            EXIT_CONFIG
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(".", drive.path().join("root-link")).expect("symlink root");
            assert_eq!(
                run(Args {
                    drive: Some(drive.path().to_path_buf()),
                    voices: "root-link".to_owned(),
                    contacts: DEFAULT_CONTACTS.to_owned(),
                    verb: Verb::Status,
                })
                .expect_err("symlink to drive root")
                .0,
                EXIT_CONFIG
            );
            std::os::unix::fs::symlink(
                contacts_dir.join("Ada Lovelace.md"),
                contacts_dir.join("AliasLink.md"),
            )
            .expect("symlink contact");
            assert_eq!(
                run(make(Verb::LinkContact {
                    person_id: ada.id.clone(),
                    contact_path: "messages/contacts/AliasLink.md".to_owned(),
                    node_id: None,
                }))
                .expect_err("symlink contact_path")
                .0,
                EXIT_CONFIG
            );
        }

        // 6. Forget removes Ada from bank and scrubs transcripts
        let (forgot, human_forgot) = run(make(Verb::Forget {
            person_id: ada.id.clone(),
        }))
        .expect("forget");
        assert_eq!(forgot["report"]["personId"], ada.id);
        assert_eq!(forgot["report"]["bankFilesDeleted"], 1);
        assert!(human_forgot.contains("forgot"));
        let (after_forget, _) = run(make(Verb::Status)).expect("status after forget");
        assert_eq!(after_forget["stats"]["people"], 0);
        assert_eq!(after_forget["stats"]["tombstones"], 1);

        // 7. Profile refuses forgotten person cleanly with EXIT_CONFIG
        assert_eq!(
            run(make(Verb::Profile {
                selector: ada.id.clone(),
            }))
            .expect_err("profile after forget")
            .0,
            EXIT_CONFIG
        );
    }
}
