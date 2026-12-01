//! A listing's facts (story 122.6): what each file's own bytes say about it,
//! joined from the replica's `files_facts` rows by content id, with no
//! request and no file read. Two entries holding one content show the same
//! row; whether its values are outside content is each entry's, decided by
//! its path against the drive's untrusted globs (`_drive.toml`'s
//! `[integrity]` with `DEFAULT_UNTRUSTED`), never stored on the row (H-11).
//!
//! A device holds `files_facts` = `<domain>` only, never a marker
//! (`<domain>/none`, M-12); the join also reads only that value. An
//! extractor or version this build's data file does not know is skipped.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use keeper_files_api::drive_file;
use keeper_files_api::facts::{self, Catalogue, EntryFacts, Status, StoredFacts};
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_ports::Unit;
use serde_json::{json, Value};

use crate::{Files, FilesError};

/// The scope variable of a domain's facts.
pub const FACTS_VARIABLE: &str = facts::VARIABLE;

/// The drive file whose `[integrity]` names the drive's untrusted globs.
const DRIVE_FILE: &str = "_drive.toml";

/// Maximum number of ids bound per SQL `IN (...)` clause.
const CHUNK_SIZE: usize = 500;

/// The facts unit a device of `domain` holds: `files_facts` = `<domain>`.
/// Never `<domain>/none` (M-12). Held by keeper on macOS and Linux and by
/// `keeper-cli`; not on the phone.
#[must_use]
pub fn unit(domain: &str) -> Unit {
    Unit::of(FACTS_VARIABLE, &facts::facts_key(domain))
}

/// The data file this build ships, shared by every [`Files`]; `None` if it
/// does not read (its tests refuse that), and then no facts show.
pub(crate) fn shipped() -> Option<Arc<Catalogue>> {
    static SHIPPED: LazyLock<Option<Arc<Catalogue>>> =
        LazyLock::new(|| Catalogue::contract().ok().cloned().map(Arc::new));
    SHIPPED.clone()
}
impl Files {
    /// The untrusted globs of `drive`: its `_drive.toml`'s `[integrity]`
    /// list with `DEFAULT_UNTRUSTED`, when the file's body is in this
    /// device's cache and reads; `DEFAULT_UNTRUSTED` alone otherwise (a
    /// listing reads no file it does not hold and makes no request).
    pub(crate) fn untrusted_globs(&self, root: &Entry) -> Vec<String> {
        let configured = self
            .child_by_fold(&root.id, &keeper_paths::names::name_fold(DRIVE_FILE))
            .ok()
            .flatten()
            .filter(|entry| entry.kind == Kind::File && entry.lifecycle == Lifecycle::Live)
            .and_then(|entry| {
                let path = self
                    .cache
                    .valid(entry.content_id.as_deref()?, entry.size?)
                    .ok()??;
                let text = std::fs::read_to_string(path).ok()?;
                drive_file::read(&text).ok()
            })
            .map(|rules| rules.untrusted)
            .unwrap_or_default();
        drive_file::untrusted_globs(&configured)
    }

    /// The facts of each of `entries` (an entry and its drive-relative
    /// path) that has any, keyed by entry id. A replica holding no
    /// `files_facts` table answers none.
    pub(crate) fn facts_of(
        &self,
        entries: &[(&Entry, &str)],
        globs: &[String],
    ) -> Result<BTreeMap<String, EntryFacts>, FilesError> {
        let Some(catalogue) = self.facts.as_deref() else {
            return Ok(BTreeMap::new());
        };
        let mut contents: Vec<&str> = entries
            .iter()
            .filter(|(entry, _)| entry.kind == Kind::File)
            .filter_map(|(entry, _)| entry.content_id.as_deref())
            .collect();
        contents.sort_unstable();
        contents.dedup();
        let key = facts::facts_key(&self.at.domain);
        let mut by_content: BTreeMap<String, Vec<StoredFacts>> = BTreeMap::new();
        for chunk in contents.chunks(CHUNK_SIZE) {
            let sql = format!(
                "SELECT content_id, extractor, extractor_version, status, facts FROM files_facts \
                 WHERE facts_key = ? AND content_id IN ({})",
                vec!["?"; chunk.len()].join(", ")
            );
            let mut params = Vec::with_capacity(chunk.len() + 1);
            params.push(json!(key));
            params.extend(chunk.iter().map(|id| json!(*id)));
            let rows = match self.source.replica.query(&sql, &params) {
                Ok(rows) => rows,
                Err(error) if error.to_string().contains("no such table") => {
                    return Ok(BTreeMap::new());
                }
                Err(error) => return Err(error.into()),
            };
            for row in rows {
                let (Some(content), Some(extractor), Some(version), Some(status)) = (
                    row.get("content_id").and_then(Value::as_str),
                    row.get("extractor").and_then(Value::as_str),
                    row.get("extractor_version")
                        .and_then(Value::as_u64)
                        .and_then(|v| u32::try_from(v).ok()),
                    row.get("status")
                        .and_then(|s| serde_json::from_value::<Status>(s.clone()).ok()),
                ) else {
                    continue;
                };
                let facts = match row.get("facts") {
                    Some(Value::String(text)) => serde_json::from_str(text).ok(),
                    Some(Value::Null) | None => None,
                    Some(value) => Some(value.clone()),
                };
                by_content.entry(content.to_owned()).or_default().push((
                    extractor.to_owned(),
                    version,
                    status,
                    facts,
                ));
            }
        }
        let mut out = BTreeMap::new();
        for (entry, path) in entries {
            let Some(rows) = entry
                .content_id
                .as_deref()
                .and_then(|content| by_content.get(content))
            else {
                continue;
            };
            let sets = facts::readable(catalogue, rows.iter().cloned());
            if sets.is_empty() {
                continue;
            }
            out.insert(
                entry.id.clone(),
                EntryFacts {
                    outside_content: drive_file::is_untrusted(globs, path),
                    sets,
                },
            );
        }
        Ok(out)
    }
}
