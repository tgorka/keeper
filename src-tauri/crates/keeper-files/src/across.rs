//! Batched cross-drive folder moves when a single `files.move` would exceed
//! [`CHANGE_LIMIT`].

use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_files_api::wire::WireOp;
use keeper_files_api::CHANGE_LIMIT;
use serde_json::json;

use crate::review::Committed;
use crate::writeback::dir_create;
use crate::{Files, FilesError};

impl Files {
    /// Charge the server assesses for moving `entry` across drives: `2` for a
    /// file, `2 * (descendant rows of every lifecycle + 1)` for a folder.
    pub(crate) fn cross_charge(&self, entry: &Entry) -> Result<usize, FilesError> {
        if entry.kind == Kind::File {
            return Ok(2);
        }
        let mut descendants: usize = 0;
        let mut stack = vec![entry.id.clone()];
        while let Some(dir_id) = stack.pop() {
            for child in self.rows_under(&dir_id)? {
                descendants = descendants.saturating_add(1);
                if child.kind == Kind::Dir {
                    stack.push(child.id);
                }
            }
        }
        Ok(descendants.saturating_add(1).saturating_mul(2))
    }

    /// Move `source` across drives to `(parent, name)` in `files.change`
    /// batches whose charge stays within [`CHANGE_LIMIT`].
    ///
    /// Each created target directory id is recorded in [`crate::local::LocalStore`] before
    /// any batch is sent so a retry after an error resumes into the same
    /// destination folder without creating a duplicate.
    pub(crate) fn move_across(
        &self,
        source: &Entry,
        parent: &Entry,
        name: &str,
        change_set_id: Option<&str>,
    ) -> Result<Committed, FilesError> {
        if self.awaits_file_list_key(&source.drive_key)? {
            return Err(self.no_file_list_key(&source.drive_key));
        }
        if self.awaits_file_list_key(&parent.drive_key)? {
            return Err(self.no_file_list_key(&parent.drive_key));
        }
        let mut units = Vec::new();
        let mut planned_dirs = Vec::new();
        self.plan_dir(source, &parent.id, name, &mut units, &mut planned_dirs)?;

        let mut last: Option<Committed> = None;
        while !units.is_empty() {
            if self.awaits_file_list_key(&source.drive_key)? {
                return Err(self.no_file_list_key(&source.drive_key));
            }
            if self.awaits_file_list_key(&parent.drive_key)? {
                return Err(self.no_file_list_key(&parent.drive_key));
            }
            let mut charge: usize = 0;
            let mut take: usize = 0;
            for (_, unit_charge) in &units {
                if take > 0 && charge.saturating_add(*unit_charge) > CHANGE_LIMIT {
                    break;
                }
                charge = charge.saturating_add(*unit_charge);
                take += 1;
            }
            let ops: Vec<WireOp> = units.drain(..take).map(|(op, _)| op).collect();
            let mut payload = json!({ "operations": ops });
            if let (Some(change_set_id), Some(map)) = (change_set_id, payload.as_object_mut()) {
                map.insert("change_set_id".to_owned(), json!(change_set_id));
            }
            let request_id = ulid::Ulid::new().to_string();
            last = Some(self.expect_committed("files.change", request_id, payload)?);
        }

        for dir_id in &planned_dirs {
            self.local_store().clear_split_target(dir_id)?;
        }

        last.ok_or_else(|| FilesError::Storage("split move produced no operations".to_owned()))
    }

    fn plan_dir(
        &self,
        src: &Entry,
        target_parent_id: &str,
        target_name: &str,
        units: &mut Vec<(WireOp, usize)>,
        planned_dirs: &mut Vec<String>,
    ) -> Result<(), FilesError> {
        let target_fold = keeper_paths::names::name_fold(target_name);
        let (tid, needs_create) = match self.local_store().split_target(&src.id)? {
            Some(id) => match self.entry(&id)? {
                Some(existing)
                    if existing.lifecycle == Lifecycle::Live
                        && existing.kind == Kind::Dir
                        && existing.parent_id == target_parent_id
                        && existing.name_fold == target_fold =>
                {
                    (id, false)
                }
                Some(_) => (ulid::Ulid::new().to_string(), true),
                None => (id, true),
            },
            None => (ulid::Ulid::new().to_string(), true),
        };
        planned_dirs.push(src.id.clone());
        if needs_create {
            self.local_store().set_split_target(&src.id, &tid)?;
            units.push((dir_create(&tid, target_parent_id, target_name), 1));
        }
        for child in self.children(&src.id)? {
            let charge = self.cross_charge(&child)?;
            let needs_split = child.kind == Kind::Dir
                && (charge > CHANGE_LIMIT || self.local_store().split_target(&child.id)?.is_some());
            if !needs_split {
                units.push((
                    WireOp::Move {
                        id: child.id,
                        expected_revision: child.revision,
                        parent_id: tid.clone(),
                        name: child.name,
                        provenance: None,
                    },
                    charge,
                ));
            } else {
                self.plan_dir(&child, &tid, &child.name, units, planned_dirs)?;
            }
        }
        units.push((
            WireOp::Delete {
                id: src.id.clone(),
                expected_revision: src.revision.clone(),
                provenance: None,
            },
            1,
        ));
        Ok(())
    }
}
