//! From history to a row: the link of the file a conversation is kept in.

use keeper_files_api::roles::FilesRef;
use keeper_ports::companion::Written;

use crate::Companion;

/// The `keeper://` link of the file `written` names; `None` when its drive or
/// path is not one a link can name.
#[must_use]
pub fn link_of(written: &Written) -> Option<String> {
    let drive = FilesRef::parse(&written.drive)?;
    let path = format!("{}/{}", written.session, written.file);
    let link = keeper_link_api::path_link(&drive.domain, &path);
    keeper_link_api::parse(&link).is_ok().then_some(link)
}

impl Companion {
    /// The link of the file the conversation `thread_id` is kept in, as a row
    /// and `companion.save` answer it; `None` while it is kept in none.
    #[must_use]
    pub fn saved(&self, thread_id: &str) -> Option<String> {
        let environment = self.environment()?;
        match self.lent.history.written(&environment, thread_id) {
            Ok(written) => link_of(&written?),
            Err(error) => {
                tracing::warn!(%error, "companion: a conversation's file could not be looked up");
                None
            }
        }
    }
}
