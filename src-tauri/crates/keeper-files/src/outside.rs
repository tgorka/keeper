//! The text from outside beside a file of a drive (D-95): one entry of a folder
//! with the file it is another version of, and one of the file's versions once a
//! person chose the other. keeper writes neither: a connection's runner puts the
//! text there, and takes it away when the conflict is over.

use std::collections::HashSet;

use keeper_files_api::rows::{Entry, Kind, Lifecycle, Operation, OriginClass};
use keeper_files_api::versions::OutsideText;
use keeper_paths::outside::{beside, original, MARK};
use keeper_ports::outside::{self, Among, Beside};
use keeper_settings_api::connections::{both_ways, one_way};
use serde_json::{json, Value};

use crate::tree::entry_of;
use crate::{Files, FilesError, Target};

/// The most texts from outside told of one file, the newest of them.
const TOLD: usize = 20;
/// The most conflicts of one file looked into, each an entry with a history.
const LOOKED_INTO: usize = 5;

impl Files {
    /// The texts from outside among `children`, the live entries of `folder`.
    /// When `paginated` is true, `children` is only one page of `folder`, so a
    /// companion text may sit on another page; check `folder` in SQL before
    /// short-circuiting.
    pub(crate) fn besides(
        &self,
        folder: &str,
        children: &[Entry],
        paginated: bool,
    ) -> Result<Vec<Beside>, FilesError> {
        // Hardly any folder has a file of such a name, and then nothing is asked.
        if !children.iter().any(|one| original(&one.name).is_some()) {
            if !paginated {
                return Ok(Vec::new());
            }
            let has_mark = !self
                .source
                .replica
                .query(
                    &format!(
                        "SELECT 1 FROM files_entries WHERE parent_id = ? AND id <> parent_id \
                         AND lifecycle = 'live' AND instr(name, '{MARK}') > 0 LIMIT 1"
                    ),
                    &[json!(folder)],
                )?
                .is_empty();
            if !has_mark {
                return Ok(Vec::new());
            }
        }
        let replica = self.source.replica.as_ref();
        let kept = outside::folders(replica, both_ways)?;
        let folder = [folder.to_owned()];
        let among = Among::Folders(&folder);
        Ok(outside::beside(replica, &self.at.domain, &kept, among)?)
    }

    /// The file `target` names, one that was removed too where it is named by
    /// its entry: its versions stay with it.
    pub(crate) fn file_ever(&self, target: &Target) -> Result<Entry, FilesError> {
        self.guard_left()?;
        let entry = match target {
            Target::Entry(id) => match self.entry(id)?.filter(|entry| self.shows(entry)) {
                Some(entry) => entry,
                None if self.any_drive_missing_file_list()? => {
                    return Err(FilesError::NoFileList(
                        "this credential no longer receives the file list from the server; \
                         connect to keeper's local socket (without --state) or use a device \
                         credential that syncs the drive"
                            .to_owned(),
                    ));
                }
                None => return Err(FilesError::NotFound(format!("entry {id}"))),
            },
            Target::Path { .. } => self.resolve(target)?,
        };
        match entry.kind {
            Kind::File => Ok(entry),
            Kind::Dir => Err(FilesError::NotAFile(entry.id)),
        }
    }

    /// The texts a runner put beside the file `target` names, the newest first:
    /// what stands there now, and what stood there and was not chosen. A text the
    /// file itself held is among its versions already and is left out.
    ///
    /// # Errors
    ///
    /// As [`Files::versions`].
    pub fn outside_texts(&self, target: &Target) -> Result<Vec<OutsideText>, FilesError> {
        let file = self.file_ever(target)?;
        let rows = self.source.replica.query(
            &format!(
                "SELECT * FROM files_entries WHERE domain = ? AND kind = 'file' \
                 AND instr(name, '{MARK}') > 0 ORDER BY length(updated_seq) DESC, updated_seq DESC"
            ),
            &[json!(self.at.domain)],
        )?;
        let texts = rows.iter().map(entry_of).collect::<Result<Vec<_>, _>>()?;
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let was = self.was(&file)?;
        let replica = self.source.replica.as_ref();
        // Not only below a folder that has such texts now: they stay with the file
        // once its connection was taken away.
        let read_only = outside::folders(replica, one_way)?;
        let mut told = Vec::new();
        let beside = texts
            .iter()
            .filter(|text| text.id != file.id)
            .filter(|text| {
                was.places
                    .contains(&(text.parent_id.clone(), text.name.clone()))
            });
        for text in beside.take(LOOKED_INTO) {
            if outside::is_in(replica, &text.parent_id, &read_only)? {
                continue;
            }
            let versions = self.versions_of(text)?;
            let brought = versions
                .into_iter()
                // A person's own file of that name is no text from outside.
                .filter(|version| version.origin == Some(OriginClass::Tool))
                .filter(|version| was.since_ms.is_none_or(|since| version.at_ms >= since))
                .filter(|version| !was.held.contains(&version.content_id))
                .map(|version| OutsideText {
                    entry_id: text.id.clone(),
                    now: text.lifecycle == Lifecycle::Live
                        && text.content_id.as_ref() == Some(&version.content_id),
                    version,
                });
            told.extend(brought);
        }
        told.sort_by_key(|text| std::cmp::Reverse((text.now, text.version.at_ms)));
        told.truncate(TOLD);
        Ok(told)
    }

    /// Where the texts beside `file` stood, wherever it was, and what it held.
    fn was(&self, file: &Entry) -> Result<Was, FilesError> {
        let mut was = Was::default();
        let mut place = (file.parent_id.clone(), file.name.clone());
        was.places.insert((place.0.clone(), beside(&place.1)));
        self.each_change(&file.id, &mut |event, op| {
            was.held.extend(op.after_content_id.clone());
            let gave = |key: &str| {
                let value = op.after_value.as_ref()?.get(key);
                value.and_then(Value::as_str).map(str::to_owned)
            };
            if matches!(op.operation, Operation::Create | Operation::Move) {
                place = (
                    gave("parent_id").unwrap_or_else(|| place.0.clone()),
                    gave("name").unwrap_or_else(|| place.1.clone()),
                );
                was.places.insert((place.0.clone(), beside(&place.1)));
            }
            let at = event.event_time_ms.unwrap_or(event.recorded_at_ms);
            was.since_ms.get_or_insert(at);
        })?;
        Ok(was)
    }
}

/// What a file's history tells of the texts beside it.
#[derive(Default)]
struct Was {
    /// Each folder the file was in, with the name a text beside it has there.
    places: HashSet<(String, String)>,
    /// When the file came.
    since_ms: Option<i64>,
    /// Every content it held.
    held: HashSet<String>,
}

/// What `files.compare` compares: a version of a file, and the file.
#[cfg(feature = "module")]
pub(crate) type Side = (Entry, keeper_files_api::versions::FileVersion);
