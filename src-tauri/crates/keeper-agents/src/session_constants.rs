//! Pure session layout constants and kind tag shared between `keeper-agents`,
//! `keeper-core::sessions`, and `keeper-hq/agent`.

/// The zone subfolder that holds running sessions.
pub const ACTIVE_DIR: &str = "active";
/// The zone subfolder that holds finished sessions, filed by close year.
pub const ARCHIVE_DIR: &str = "archive";
/// The session subtree that is scratch: unversioned, unsynced, read-only to
/// keeper (AD-113). Spelled once so the refusal and the freshness split cannot
/// disagree about which directory they mean.
pub const WORKSPACE_DIR: &str = "workspace";
/// The session subtree holding promoted output — versioned and synced.
pub const ARTIFACTS_DIR: &str = "artifacts";

/// The frontmatter key that decides a card's column.
pub const TASK_STATUS_KEY: &str = "status";

/// The kinds a session markdown file can declare, as tags rather than folders
/// (AD-120).
///
/// A closed set, like [`keeper_notes::query`]'s flag list is closed: these five
/// are what the zone's predefined spaces select, and an open set would mean the
/// board could not name its own columns. A file may of course carry any other
/// tags it likes — they are ordinary tags and the query language reaches them;
/// what is closed is the set of kinds keeper itself surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum KindTag {
    /// The session's record — one per session, normally.
    About,
    /// One sitting. Filenames carry `YYYY-MM-DD-HHMM` so the pool self-sorts.
    Log,
    /// Reusable text worth keeping.
    Prompt,
    /// A pointer at something that lives elsewhere.
    Ref,
    /// A unit of work, carrying `status` and `order`.
    Task,
}

/// The five kinds in **declaration order**, which is also precedence order for
/// [`KindTag::of`].
pub const KINDS: [KindTag; 5] = [
    KindTag::About,
    KindTag::Log,
    KindTag::Prompt,
    KindTag::Ref,
    KindTag::Task,
];

impl KindTag {
    /// The tag that declares this kind. Singular, because it labels one file;
    /// the *spaces* that collect them are named in the plural.
    pub fn as_str(self) -> &'static str {
        match self {
            KindTag::About => "about",
            KindTag::Log => "log",
            KindTag::Prompt => "prompt",
            KindTag::Ref => "ref",
            KindTag::Task => "task",
        }
    }

    /// The kind a normalised tag list declares, or `None` for an unfiled file.
    ///
    /// Tags arrive from [`keeper_notes::tags::note_tags`], already normalised
    /// and sorted, so this compares against the normalised spelling.
    ///
    /// **First match in [`KINDS`] order wins.** A file tagged both `log` and
    /// `ref` is a log. One file, one kind, decided here — because the
    /// alternative is that the log space and the refs space each answer
    /// separately and the same file appears twice in a board that is supposed
    /// to be a partition. A file that wants to be found both ways is found both
    /// ways by *querying* its tags; its *kind* is still one thing.
    ///
    /// Hierarchy is deliberately not honoured here: `task/blocked` does not
    /// declare `Task`. A kind is an exact tag, because a hierarchical kind
    /// would make `ref/input` and `ref` the same column while `tag:ref` already
    /// matches both for query purposes (that is `tag_covers`' job, not this
    /// function's).
    pub fn of(tags: &[String]) -> Option<KindTag> {
        KINDS
            .into_iter()
            .find(|kind| tags.iter().any(|tag| tag == kind.as_str()))
    }
}
