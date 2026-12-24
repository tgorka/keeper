//! A file's content as a new file beside another (graph-modules E09 S3): what a
//! variant starts from.
//!
//! It is the contract's `files.put` create, naming a content the server holds
//! already, so no byte travels and a large file is copied as fast as a line. Like
//! a restore it never waits in the queue: whoever copies looks at the file, and a
//! copy made later would hold what they did not see.

use keeper_files_api::refusal::Code;
use serde_json::json;

use crate::{Files, FilesError, Target};

/// What became of a copy somebody asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Copied {
    /// The new file's entry and its drive-relative path.
    Made { entry_id: String, path: String },
    /// The folder has something of that name: nothing was made.
    Taken,
    /// This device has bytes of the file that the server has not: nothing was
    /// made, and they go first.
    Unsent,
}

impl Files {
    /// Make a file `name` that holds what `target` holds now, in the folder of
    /// the file `beside`, or of `target` itself. It is a file of its own: neither
    /// history nor mark comes with it.
    ///
    /// # Errors
    ///
    /// A name no drive allows or a place in the drive's `temp`; the server not
    /// reached ([`FilesError::Unanswered`] when it may have been done), or its
    /// refusal.
    pub fn copy(
        &self,
        target: &Target,
        beside: Option<&str>,
        name: &str,
    ) -> Result<Copied, FilesError> {
        // A name is one step of a path; the rules of any put say the rest.
        if name.contains(['/', '\\']) {
            return Err(FilesError::NameRefused(name.to_owned()));
        }
        let entry = self.file_at(target)?;
        let place = match beside {
            Some(beside) => self.file_at(&Target::Entry(beside.to_owned()))?,
            None => entry.clone(),
        };
        let (drive, path) = self.path_of(&place)?;
        let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let path = crate::writeback::join(folder, name);
        let at = Target::Path {
            drive,
            path: path.clone(),
        };
        let (
            _,
            crate::queue::PendingOp::Create {
                entry_id,
                parent_id,
                name,
            },
        ) = self.plan(&at)?
        else {
            return Ok(Copied::Taken);
        };
        let Some((content_id, size)) = self.newest_content(&entry)? else {
            return Ok(Copied::Unsent);
        };
        let operation = json!({
            "op": "create",
            "id": entry_id,
            "kind": "file",
            "parent_id": parent_id,
            "name": name,
            "content_id": content_id,
            "size": size,
            "mtime_ms": self.now(),
        });
        let sent = self.expect_committed(
            "files.put",
            ulid::Ulid::new().to_string(),
            json!({ "operation": operation }),
        );
        match sent {
            Ok(_) => Ok(Copied::Made { entry_id, path }),
            // Somebody took the name a moment before.
            Err(FilesError::Refused {
                code: Code::Conflict,
                detail: Some(detail),
            }) if detail["precondition"] == "name" => Ok(Copied::Taken),
            Err(error) => Err(error),
        }
    }
}
