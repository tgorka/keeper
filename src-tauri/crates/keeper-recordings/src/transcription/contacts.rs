//! Read-only voice-to-contact matching (AD-4, INV-1, INV-2, INV-3).
//!
//! Reads `type: person` markdown contact pages from a drive's contacts folder
//! (e.g. `messages/contacts/*.md`) and ranks candidate matches for unlinked
//! people in a voices [`Bank`]. Never writes any file on its own — a link only
//! enters the bank after explicit human confirmation via [`Bank::link_contact`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use keeper_notes::frontmatter::{FieldValue, Frontmatter};
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

use super::bank::Bank;
use super::words::fold;

/// Maximum contact markdown page size read from disk (1 MiB).
const MAX_CONTACT_BYTES: u64 = 1024 * 1024;

/// A contact page parsed from a drive's contacts folder (`type: person`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactPage {
    /// Drive-relative `/`-separated path (e.g. `messages/contacts/Ana Novak.md`).
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default)]
    pub handles: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub google_id: Option<String>,
}

/// How a proposed contact matched a voices-bank person, strongest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ContactMatchKind {
    ExactName,
    ExactAlias,
    TokenOverlap,
}

/// One proposed link between an unlinked voices-bank person and a contact page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContactProposal {
    pub person_id: String,
    pub person_name: String,
    pub contact_path: String,
    pub contact_title: String,
    pub kind: ContactMatchKind,
    pub score: f32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ContactLoadError {
    #[error("{0}")]
    Path(String),
    #[error("{path}: {message}")]
    Io { path: String, message: String },
}

/// Load every `type: person` markdown contact page under `<drive_root>/<contacts_subfolder>`.
///
/// Missing `contacts_subfolder` under an existing `drive_root` returns an empty
/// list; a missing `drive_root` or an escaping path/symlink is refused via
/// `keeper_paths::resolve_known`. Symlinks encountered during traversal are
/// never followed.
pub fn load_contact_pages(
    drive_root: &Path,
    contacts_subfolder: &str,
) -> Result<Vec<ContactPage>, ContactLoadError> {
    if contacts_subfolder.contains('\\') {
        return Err(ContactLoadError::Path(format!(
            "\"{contacts_subfolder}\" is not a valid drive-relative contacts folder"
        )));
    }
    let landed = keeper_paths::resolve_known(drive_root, contacts_subfolder)
        .and_then(keeper_paths::Known::under_root)
        .map_err(|error| ContactLoadError::Path(error.to_string()))?;
    let Some(landing) = landed else {
        return Ok(Vec::new());
    };
    let base_dir = landing.path().to_path_buf();
    if !base_dir.is_dir() {
        return Err(ContactLoadError::Path(format!(
            "\"{contacts_subfolder}\" is not a directory"
        )));
    }
    let base_rel = landing.relative();

    let mut pages = Vec::new();
    let mut stack: Vec<(PathBuf, String)> = vec![(base_dir, base_rel)];
    while let Some((dir, rel_prefix)) = stack.pop() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                return Err(ContactLoadError::Io {
                    path: dir.display().to_string(),
                    message: error.to_string(),
                });
            }
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            // Never follow symlinks inside a drive walk.
            if meta.file_type().is_symlink() {
                continue;
            }
            let rel_path = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };
            if meta.is_dir() {
                stack.push((path, rel_path));
                continue;
            }
            if !meta.is_file() || meta.len() > MAX_CONTACT_BYTES {
                continue;
            }
            let Some(stem) = name.strip_suffix(".md") else {
                continue;
            };
            let Ok(raw) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(page) = parse_contact_page(&rel_path, stem, &raw) {
                pages.push(page);
            }
        }
    }
    pages.sort_by(|a, b| {
        fold(&a.title)
            .cmp(&fold(&b.title))
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(pages)
}

/// Parse one markdown contact page; returns `None` if it is not `type: person`.
pub fn parse_contact_page(rel_path: &str, filename_stem: &str, raw: &str) -> Option<ContactPage> {
    let (fm, _) = Frontmatter::parse(raw);
    let kind = fm.as_string("type")?.trim();
    if !kind.eq_ignore_ascii_case("person") {
        return None;
    }
    let title = fm
        .as_string("title")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .or_else(|| {
            let stem = filename_stem.trim();
            (!stem.is_empty()).then_some(stem)
        })?
        .to_owned();
    let description = fm
        .as_string("description")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let handles = fm
        .as_list("handles")
        .unwrap_or_default()
        .into_iter()
        .map(|handle| handle.trim().to_owned())
        .filter(|handle| !handle.is_empty())
        .collect();
    let google_id = match fm.get("google") {
        Some(FieldValue::Map(pairs)) => pairs.iter().find_map(|(key, value)| {
            (key == "id")
                .then(|| match value {
                    FieldValue::Str(id) => Some(id.trim().to_owned()),
                    _ => None,
                })
                .flatten()
                .filter(|id| !id.is_empty())
        }),
        _ => None,
    };
    Some(ContactPage {
        path: rel_path.to_owned(),
        title,
        description,
        handles,
        google_id,
    })
}

/// Rank candidate contact matches for every unlinked live person in `bank`.
///
/// Pure and read-only: performs zero disk I/O (`INV-2`).
pub fn propose_contact_matches(bank: &Bank, contacts: &[ContactPage]) -> Vec<ContactProposal> {
    let mut proposals = Vec::new();
    for person in bank.people.iter().filter(|person| person.contact.is_none()) {
        let primary_norm = normalize_phrase(&person.name);
        let primary_tokens = tokens_of(&person.name);
        let alias_norms: Vec<(String, Vec<String>, &str)> = person
            .aliases
            .iter()
            .map(|alias| (normalize_phrase(alias), tokens_of(alias), alias.as_str()))
            .filter(|(norm, _, _)| !norm.is_empty())
            .collect();

        for contact in contacts {
            let contact_norm = normalize_phrase(&contact.title);
            if contact_norm.is_empty() {
                continue;
            }
            let contact_tokens = tokens_of(&contact.title);
            let candidate = score_pair(
                &primary_norm,
                &primary_tokens,
                &alias_norms,
                &contact_norm,
                &contact_tokens,
            );
            if let Some((kind, score, reason)) = candidate {
                proposals.push(ContactProposal {
                    person_id: person.id.clone(),
                    person_name: person.name.clone(),
                    contact_path: contact.path.clone(),
                    contact_title: contact.title.clone(),
                    kind,
                    score,
                    reason,
                });
            }
        }
    }
    proposals.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.kind.cmp(&b.kind))
            .then_with(|| a.person_id.cmp(&b.person_id))
            .then_with(|| a.contact_path.cmp(&b.contact_path))
    });
    proposals
}

fn score_pair(
    primary_norm: &str,
    primary_tokens: &[String],
    alias_norms: &[(String, Vec<String>, &str)],
    contact_norm: &str,
    contact_tokens: &[String],
) -> Option<(ContactMatchKind, f32, String)> {
    if !primary_norm.is_empty() && primary_norm == contact_norm {
        return Some((
            ContactMatchKind::ExactName,
            1.0,
            "exact name match".to_owned(),
        ));
    }
    if let Some((_, _, alias)) = alias_norms.iter().find(|(norm, _, _)| norm == contact_norm) {
        return Some((
            ContactMatchKind::ExactAlias,
            0.95,
            format!("exact alias match ({alias})"),
        ));
    }
    let mut best_overlap: Option<(f32, String)> = None;
    for (label, p_tokens) in std::iter::once(("name", primary_tokens)).chain(
        alias_norms
            .iter()
            .map(|(_, tokens, _)| ("alias", tokens.as_slice())),
    ) {
        if let Some(score) = token_overlap_score(p_tokens, contact_tokens) {
            if best_overlap.as_ref().is_none_or(|(best, _)| score > *best) {
                best_overlap = Some((score, format!("{label} token overlap")));
            }
        }
    }
    best_overlap.map(|(score, reason)| (ContactMatchKind::TokenOverlap, score, reason))
}

fn token_overlap_score(person_tokens: &[String], contact_tokens: &[String]) -> Option<f32> {
    if person_tokens.is_empty() || contact_tokens.is_empty() {
        return None;
    }
    let contact_set: HashSet<&str> = contact_tokens.iter().map(String::as_str).collect();
    let shared: Vec<&str> = person_tokens
        .iter()
        .map(String::as_str)
        .filter(|token| contact_set.contains(*token))
        .collect();
    if shared.is_empty() {
        return None;
    }
    // Avoid matching two multi-word names on a single tiny 2-letter token (e.g. initials).
    if shared.len() == 1
        && person_tokens.len() >= 2
        && contact_tokens.len() >= 2
        && shared[0].chars().count() < 3
    {
        return None;
    }
    let denom = person_tokens.len().max(contact_tokens.len()) as f32;
    let raw = (shared.len() as f32 / denom) * 0.85;
    Some(raw.clamp(0.01, 0.85))
}

fn normalize_phrase(text: &str) -> String {
    let nfc: String = text.nfc().collect();
    fold(&nfc).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tokens_of(text: &str) -> Vec<String> {
    let nfc: String = text.nfc().collect();
    let folded = fold(&nfc);
    let mut seen = HashSet::new();
    let mut tokens = Vec::new();
    for piece in folded.split(|ch: char| !ch.is_alphanumeric()) {
        if piece.chars().count() >= 2 && seen.insert(piece.to_owned()) {
            tokens.push(piece.to_owned());
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcription::bank::{execute_bank_plan, Bank};

    #[test]
    fn loads_person_contact_pages_skips_non_person_and_symlinks() {
        let drive = tempfile::tempdir().expect("drive");
        let outside = tempfile::tempdir().expect("outside");
        let contacts_dir = drive.path().join("messages/contacts");
        std::fs::create_dir_all(&contacts_dir).expect("mkdir contacts");

        std::fs::write(
            contacts_dir.join("Ana Novak.md"),
            "---\ntype: person\ntitle: Ana Novak\ndescription: Acme, Designer\nhandles:\n  - mailto:ana@example.com\n  - tel:+48123456789\ngoogle:\n  id: people/c1\n  etag: e1\n---\n\n## Notes here\n",
        )
        .expect("write ana");
        std::fs::write(
            contacts_dir.join("NotAPerson.md"),
            "---\ntype: note\ntitle: Meeting Notes\n---\nbody\n",
        )
        .expect("write note");
        std::fs::write(
            outside.path().join("Secret.md"),
            "---\ntype: person\ntitle: Outside Person\n---\n",
        )
        .expect("write outside");
        #[cfg(unix)]
        std::os::unix::fs::symlink(
            outside.path().join("Secret.md"),
            contacts_dir.join("Link.md"),
        )
        .expect("symlink");

        let pages = load_contact_pages(drive.path(), "messages/contacts").expect("load");
        assert_eq!(pages.len(), 1);
        let ana = &pages[0];
        assert_eq!(ana.path, "messages/contacts/Ana Novak.md");
        assert_eq!(ana.title, "Ana Novak");
        assert_eq!(ana.description.as_deref(), Some("Acme, Designer"));
        assert_eq!(ana.handles, ["mailto:ana@example.com", "tel:+48123456789"]);
        assert_eq!(ana.google_id.as_deref(), Some("people/c1"));

        // Absent contacts folder under an existing drive is empty, not an error.
        assert!(load_contact_pages(drive.path(), "messages/empty")
            .expect("empty")
            .is_empty());

        // Escaping path is refused.
        assert!(matches!(
            load_contact_pages(drive.path(), "../outside"),
            Err(ContactLoadError::Path(_))
        ));
    }

    #[test]
    fn proposes_ranked_matches_read_only_and_skips_linked_people() {
        let drive = tempfile::tempdir().expect("drive");
        let bank_root = drive.path().join("70-comms/voices");
        let bank = Bank::load(&bank_root);
        let (lukasz, p1) = bank.create_person("Łukasz Kowalski").expect("create 1");
        execute_bank_plan(&bank_root, &p1).expect("exec 1");
        let bank = Bank::load(&bank_root);
        let (ada, p2) = bank.create_person("Ada").expect("create 2");
        execute_bank_plan(&bank_root, &p2).expect("exec 2");
        let bank = Bank::load(&bank_root);
        let (linked, p3) = bank.create_person("Marek Nowak").expect("create 3");
        execute_bank_plan(&bank_root, &p3).expect("exec 3");
        let bank = Bank::load(&bank_root);
        execute_bank_plan(
            &bank_root,
            &bank
                .link_contact(&linked.id, "messages/contacts/Marek Nowak.md", None)
                .expect("link"),
        )
        .expect("exec link");

        let contacts = vec![
            ContactPage {
                path: "messages/contacts/Lukasz.md".to_owned(),
                title: "łukasz kowalski".to_owned(),
                description: None,
                handles: Vec::new(),
                google_id: None,
            },
            ContactPage {
                path: "messages/contacts/Ada Lovelace.md".to_owned(),
                title: "Ada Lovelace".to_owned(),
                description: None,
                handles: Vec::new(),
                google_id: None,
            },
            ContactPage {
                path: "messages/contacts/Marek Nowak.md".to_owned(),
                title: "Marek Nowak".to_owned(),
                description: None,
                handles: Vec::new(),
                google_id: None,
            },
        ];

        let bank = Bank::load(&bank_root);
        let proposals = propose_contact_matches(&bank, &contacts);
        assert_eq!(proposals.len(), 2, "already-linked Marek is skipped");
        assert_eq!(proposals[0].person_id, lukasz.id);
        assert_eq!(proposals[0].kind, ContactMatchKind::ExactName);
        assert_eq!(proposals[0].score, 1.0);
        assert_eq!(proposals[1].person_id, ada.id);
        assert_eq!(proposals[1].kind, ContactMatchKind::TokenOverlap);
        assert!(proposals[1].score > 0.0 && proposals[1].score < 0.85);

        // Confirm read-only invariant: reloading bank still shows only 1 linked person.
        let after = Bank::load(&bank_root);
        assert_eq!(after.stats().linked_to_contact, 1);
    }

    #[test]
    fn alias_nfd_duplicates_broken_frontmatter_and_edge_paths() {
        let drive = tempfile::tempdir().expect("drive");
        let outside = tempfile::tempdir().expect("outside");
        let contacts_dir = drive.path().join("messages/contacts");
        std::fs::create_dir_all(&contacts_dir).expect("mkdir contacts");

        // Duplicate titles (`Jan Kowalski.md` and `Jan Kowalski (2).md`), plus broken frontmatter.
        std::fs::write(
            contacts_dir.join("Jan Kowalski.md"),
            "---\ntype: person\ntitle: Jan Kowalski\n---\n",
        )
        .expect("write jan 1");
        std::fs::write(
            contacts_dir.join("Jan Kowalski (2).md"),
            "---\ntype: person\ntitle: Jan Kowalski\n---\n",
        )
        .expect("write jan 2");
        std::fs::write(
            contacts_dir.join("Broken.md"),
            "---\ntype: person\ntitle: Unterminated\nno closing fence\n",
        )
        .expect("write broken");
        // NFD-decomposed `Łukasz` (`L` + stroke isn't decomposed, so use `e\u{0301}` = `é`).
        std::fs::write(
            contacts_dir.join("Rene.md"),
            "---\ntype: person\ntitle: Rene\u{0301} Martin\n---\n",
        )
        .expect("write nfd");

        // Symlinked subdirectory inside contacts dir must be skipped.
        let outside_sub = outside.path().join("sub");
        std::fs::create_dir_all(&outside_sub).expect("mkdir sub");
        std::fs::write(
            outside_sub.join("Ghost.md"),
            "---\ntype: person\ntitle: Ghost\n---\n",
        )
        .expect("write ghost");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside_sub, contacts_dir.join("linked_dir"))
            .expect("symlink dir");

        let pages = load_contact_pages(drive.path(), "messages/contacts").expect("load");
        assert_eq!(
            pages.len(),
            3,
            "2 Jans + 1 NFD Rene; Broken & symlinked dir skipped"
        );

        // Trailing slash, regular file passed as contacts folder, and missing drive root are refused.
        assert!(matches!(
            load_contact_pages(drive.path(), "messages/contacts/"),
            Err(ContactLoadError::Path(_))
        ));
        assert!(matches!(
            load_contact_pages(drive.path(), "messages/contacts/Jan Kowalski.md"),
            Err(ContactLoadError::Path(_))
        ));
        assert!(matches!(
            load_contact_pages(&drive.path().join("no-such-drive"), "messages/contacts"),
            Err(ContactLoadError::Path(_))
        ));

        // ExactAlias ranking and NFD-vs-NFC matching.
        let bank_root = drive.path().join("voices");
        let bank = Bank::load(&bank_root);
        let (a, p1) = bank.create_person("Johnny").expect("create a");
        execute_bank_plan(&bank_root, &p1).expect("exec a");
        let bank = Bank::load(&bank_root);
        let (b, p2) = bank.create_person("Jan Kowalski").expect("create b");
        execute_bank_plan(&bank_root, &p2).expect("exec b");
        // Merge b into a -> a keeps name "Johnny" and gains alias "Jan Kowalski".
        let bank = Bank::load(&bank_root);
        execute_bank_plan(&bank_root, &bank.merge_people(&b.id, &a.id).expect("merge"))
            .expect("exec merge");
        let bank = Bank::load(&bank_root);
        // NFC `René Martin` matches NFD `Rene\u{0301} Martin` as ExactName.
        let (rene, p3) = bank
            .create_person("Ren\u{00e9} Martin")
            .expect("create rene");
        execute_bank_plan(&bank_root, &p3).expect("exec rene");

        let bank = Bank::load(&bank_root);
        let proposals = propose_contact_matches(&bank, &pages);
        assert_eq!(proposals[0].person_id, rene.id);
        assert_eq!(proposals[0].kind, ContactMatchKind::ExactName);
        assert_eq!(proposals[1].person_id, a.id);
        assert_eq!(proposals[1].kind, ContactMatchKind::ExactAlias);
        assert_eq!(proposals[1].score, 0.95);
        assert_eq!(proposals[2].person_id, a.id);
        assert_eq!(proposals[2].kind, ContactMatchKind::ExactAlias);
    }
}
