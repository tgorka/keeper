//! Making room for another build of keeper while there is no key.
//!
//! "Another" is another build, as keeperd tells it when it says hello, and not
//! another file: a package may start this program through a script, and a file
//! that is not this one says nothing. Whether systemd then really starts that
//! build nobody can know from here. So room is made **once** for each finding,
//! and the finding is noted where the next holder sees it: one that is there for
//! that very reason, and finds the same again, stays and says so.

use std::path::PathBuf;

/// The file of the note.
const NOTE: &str = "renewed-for";

pub(crate) struct Renewal {
    /// A folder that outlives this process and not the machine's next start.
    /// Without one nothing could be noted, and so nothing is renewed.
    folder: Option<PathBuf>,
    /// What was last said about it, to say it once.
    said: Option<String>,
}

impl Renewal {
    pub fn new(folder: Option<PathBuf>) -> Self {
        Self { folder, said: None }
    }

    /// Whether to end for this finding. It is noted by then.
    pub fn is_due(&mut self, finding: &str) -> bool {
        let refused = match self.note(finding) {
            Ok(true) => return true,
            Ok(false) => "there was room made for it before",
            Err(error) => {
                tracing::debug!(%error, "the renewal could not be noted");
                "that could not be noted, and it might go on for ever"
            }
        };
        if self.said.as_deref() != Some(finding) {
            tracing::warn!(
                finding,
                "another build of keeper is there, and this keeper of the key stays: {refused}. \
                 systemctl --user daemon-reload and a restart of keeper-key.service replace it"
            );
            self.said = Some(finding.to_owned());
        }
        false
    }

    /// Notes `finding`. `false` when it is what was noted last.
    fn note(&self, finding: &str) -> std::io::Result<bool> {
        let folder = self.folder.as_ref();
        let place = folder.ok_or(std::io::ErrorKind::NotFound)?.join(NOTE);
        match std::fs::read_to_string(&place) {
            Ok(before) if before == finding => return Ok(false),
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        std::fs::write(place, finding)?;
        Ok(true)
    }
}
