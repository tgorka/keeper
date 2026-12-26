//! A listing's facts (story 122.6): what each file's own bytes say about it,
//! joined from the replica's `files_facts` rows by content id, with no
//! request and no file read. Two entries holding one content show the same
//! row; whether its values are outside content is each entry's, decided by
//! its path against the drive's untrusted globs (`_drive.toml`'s
//! `[integrity]` with `DEFAULT_UNTRUSTED`), never stored on the row (H-11).
//! While the drive has a live `_drive.toml` whose body this device does not
//! hold or cannot read, its list is unknown and every entry is outside
//! content (fail closed). `outside_content: false` never makes a value safe
//! to read as instructions: every value is file content, data.
//!
//! A device holds `files_facts` = `<domain>` only, never a marker
//! (`<domain>/none`, M-12); the join also reads only that value. An
//! extractor or version this build's data file does not know is skipped.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use keeper_files_api::drive_file;
use keeper_files_api::facts::{self, Catalogue, EntryFacts, Status, StoredFacts};
use keeper_files_api::outside::is_a_saved_panel;
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_ports::Unit;
use serde_json::{json, Value};

use crate::{Files, FilesError};

/// The scope variable of a domain's facts.
pub const FACTS_VARIABLE: &str = facts::VARIABLE;

/// The drive file whose `[integrity]` names the drive's untrusted globs.
pub(crate) const DRIVE_FILE: &str = "_drive.toml";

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

/// Which paths of a drive are outside content.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Untrusted {
    /// The paths these globs match ([`drive_file::untrusted_globs`]).
    Globs(Vec<String>),
    /// Every path: the drive has a live `_drive.toml` whose body this
    /// device does not hold, cannot read or cannot parse, so its
    /// `[integrity]` list is unknown (fail closed).
    All,
}

impl Untrusted {
    /// The defaults alone: a drive with no `_drive.toml`.
    pub(crate) fn defaults() -> Self {
        Self::Globs(drive_file::untrusted_globs(&[]))
    }

    /// Whether the drive-relative path `rel` is outside content: a saved
    /// panel by its name, any other file by the drive's globs.
    fn covers(&self, rel: &str) -> bool {
        if is_a_saved_panel(rel) {
            return true;
        }
        match self {
            Self::Globs(globs) => drive_file::is_untrusted(globs, rel),
            Self::All => true,
        }
    }
}

impl Files {
    /// The untrusted paths of `drive`: its `_drive.toml`'s `[integrity]`
    /// list with `DEFAULT_UNTRUSTED` when the file's body is in this
    /// device's cache and reads; `DEFAULT_UNTRUSTED` alone when the drive has
    /// no live `_drive.toml`; every path when it has one this device cannot
    /// read (a listing reads no file it does not hold and makes no request).
    pub(crate) fn untrusted(&self, root: &Entry) -> Untrusted {
        let Ok(found) = self.child_by_fold(&root.id, &keeper_paths::names::name_fold(DRIVE_FILE))
        else {
            return Untrusted::All;
        };
        let Some(entry) =
            found.filter(|entry| entry.kind == Kind::File && entry.lifecycle == Lifecycle::Live)
        else {
            return Untrusted::defaults();
        };
        entry
            .content_id
            .as_deref()
            .zip(entry.size)
            .and_then(|(content, size)| self.cache.valid(content, size).ok().flatten())
            .and_then(|path| std::fs::read_to_string(path).ok())
            .and_then(|text| drive_file::read(&text).ok())
            .map_or(Untrusted::All, |rules| {
                Untrusted::Globs(drive_file::untrusted_globs(&rules.untrusted))
            })
    }

    /// The facts of each of `entries` (an entry and its drive-relative
    /// path) that has any, keyed by entry id. A replica holding no
    /// `files_facts` table answers none.
    pub(crate) fn facts_of(
        &self,
        entries: &[(&Entry, &str)],
        untrusted: &Untrusted,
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
                    outside_content: untrusted.covers(path),
                    sets,
                },
            );
        }
        Ok(out)
    }
}
