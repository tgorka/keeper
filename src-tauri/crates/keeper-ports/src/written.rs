//! The mark on a note its person wrote in keeper's own editor
//! (`keeper:written`, D-59), as whoever puts a file's bytes needs it: an agent
//! believes a marked note as the person's own words, so the mark goes before
//! any other bytes come. The graph keeps the mark and implements the port; the
//! files side only asks.

/// Why a mark could not be taken away now. The bytes wait, or are refused:
/// they never go first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MarkStays {
    /// Nobody can tell yet: the server is not reached, or an edit of this
    /// device that names the file is on its way there. Ask again later.
    Waiting,
    /// It was refused, for the reason said.
    Refused(String),
}

/// Takes the mark off the nodes of one domain's files.
pub trait WrittenMarks: Send + Sync {
    /// Take the mark from every node that names file entry `entry_id`: an
    /// active one, an archived one, and one an edit of this device still
    /// waits to make. `Ok` once the server has accepted it, or where there is
    /// none to take. Blocks on the network; asking again does no harm.
    ///
    /// # Errors
    ///
    /// [`MarkStays`]: a mark may still stand.
    fn take_away(&self, entry_id: &str) -> Result<(), MarkStays>;
}
