//! The old versions that may go (graph-modules E09 S5, D-97): what the server
//! lists of a drive, what it removed of a file, and the owner's start of the
//! removal.
//!
//! Which version may go is the server's to say (`syncular/README.md`, *Which old
//! versions may go*). Nothing here works it out: an answer is read, and shown as
//! it is. What the server does not say is not guessed either: one that is older
//! than the query keeps every version, and that is the answer.
//!
//! **The start cannot be undone.** It is sent once, for the setting its person
//! was shown, and never kept to be sent later. Who may ask for it at all is the
//! module's to say ([`crate::module`]).

use std::collections::HashMap;

use keeper_files_api::retention::{OldVersion, OldVersionsPage, Setting, OLD_VERSIONS, PAGE_MAX};
use keeper_files_api::rows::Outcome;
use keeper_files_api::versions::OldFileVersion;
use keeper_files_api::wire::START_REMOVAL;
use keeper_ports::ReplicaError;
use serde_json::{json, Value};

use crate::command::{refusal, Delivered};
use crate::tree::Folders;
use crate::{Files, FilesError};

/// What a server older than the query answers it with.
const UNKNOWN: &str = "operation.unknown";

/// A page as the server judged it, each version with where its file lies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OldPage {
    pub page: OldVersionsPage,
    pub versions: Vec<OldFileVersion>,
}

/// What became of the owner's start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    /// The server removes what is due, and what becomes due.
    Started,
    /// The drive goes by another setting than the one that was shown: nothing
    /// was started.
    Moved,
}

impl Files {
    /// One page of the old versions that may go, of the whole domain or of the
    /// file `entry`; `None` where the server is older than the query and keeps
    /// every version.
    ///
    /// # Errors
    ///
    /// [`FilesError::Offline`] when the server cannot be asked, its refusal, and
    /// [`FilesError::Row`] for an answer this keeper cannot read.
    pub fn old_versions(
        &self,
        entry: Option<&str>,
        after: Option<&str>,
        limit: u32,
    ) -> Result<Option<OldPage>, FilesError> {
        self.guard_left()?;
        let Some(page) = self.old_page(entry, after, limit)? else {
            return Ok(None);
        };
        let mut known = Folders::default();
        let versions = page
            .versions
            .iter()
            .map(|version| self.old_version(version, page.now_ms, &mut known))
            .collect::<Result<_, _>>()?;
        Ok(Some(OldPage { page, versions }))
    }

    fn old_page(
        &self,
        entry: Option<&str>,
        after: Option<&str>,
        limit: u32,
    ) -> Result<Option<OldVersionsPage>, FilesError> {
        let mut params = json!({ "version": 1, "limit": limit });
        if let Some(after) = after {
            params["after"] = json!(after);
        }
        if let Some(entry) = entry {
            params["entity_id"] = json!(entry);
        }
        match self.read(OLD_VERSIONS, params) {
            Ok(page) => serde_json::from_value(page)
                .map(Some)
                .map_err(|error| FilesError::Row(format!("{OLD_VERSIONS}: {error}"))),
            Err(FilesError::Replica(
                ReplicaError::Remote { code, .. } | ReplicaError::Rejected { code, .. },
            )) if code == UNKNOWN => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn old_version(
        &self,
        version: &OldVersion,
        now_ms: i64,
        known: &mut Folders,
    ) -> Result<OldFileVersion, FilesError> {
        // A file that came a moment ago may not be among the rows yet; and of a
        // device's log nobody hears more than that a version is there (D-94).
        let entry = self.entry(&version.entity_id)?;
        let place = match entry.filter(|entry| self.shows(entry)) {
            Some(entry) => Some(self.path_through(&entry, known)?),
            None => None,
        };
        let (drive, path) = place.unzip();
        Ok(OldFileVersion {
            entry_id: version.entity_id.clone(),
            revision: version.revision.clone(),
            size: version.size,
            replaced_at_ms: version.replaced_at_ms,
            // The two moments the server gave, held together as it says.
            due: version.due_at_ms.is_some_and(|last| now_ms > last),
            due_at_ms: version.due_at_ms,
            removed_at_ms: version.removed_at_ms,
            drive,
            path,
        })
    }

    /// When each removed version of the file `entry` went, by its revision.
    ///
    /// # Errors
    ///
    /// As [`Files::old_versions`].
    pub fn removed_of(&self, entry: &str) -> Result<HashMap<String, i64>, FilesError> {
        let mut removed = HashMap::new();
        let mut after: Option<String> = None;
        // The removed ones stand last, so every page is asked for.
        while let Some(page) = self.old_page(Some(entry), after.as_deref(), PAGE_MAX)? {
            removed.extend(
                page.versions
                    .into_iter()
                    .filter_map(|one| Some((one.revision, one.removed_at_ms?))),
            );
            match page.next {
                Some(next) if Some(&next) != after.as_ref() => after = Some(next),
                _ => break,
            }
        }
        Ok(removed)
    }

    /// Have the server remove what is due by the setting `shown`, from now on.
    /// The server is asked first what the drive goes by: where it cannot be
    /// reached nothing was sent, and where that is another setting nothing is.
    ///
    /// # Errors
    ///
    /// [`FilesError::Offline`] when nothing was sent, [`FilesError::Unanswered`]
    /// when it was and nobody said what became of it, and the server's refusal,
    /// `forbidden` to anyone but an owner.
    pub fn start_removal(&self, shown: &Setting) -> Result<Started, FilesError> {
        self.guard_left()?;
        let now = self.old_page(None, None, 1)?;
        if now.and_then(|page| page.setting).as_ref() != Some(shown) {
            return Ok(Started::Moved);
        }
        let request_id = ulid::Ulid::new().to_string();
        let payload: Value = json!(shown);
        match self.deliver(START_REMOVAL, &request_id, payload)? {
            Delivered::NotSent => Err(FilesError::Offline(format!(
                "{START_REMOVAL}: replica is not syncing"
            ))),
            // The server may have heard it and not been heard.
            Delivered::Looking(why) => Err(why),
            Delivered::Unreached | Delivered::Unseen => Err(FilesError::Unanswered(request_id)),
            Delivered::Receipt(receipt) => match receipt.outcome {
                Outcome::Accepted => Ok(Started::Started),
                // Its one precondition is the setting.
                Outcome::Conflict => Ok(Started::Moved),
                Outcome::Rejected | Outcome::Proposed => {
                    Err(refusal(receipt.reason.as_deref(), receipt.detail))
                }
            },
        }
    }
}
