//! What history remembers across restarts and what it asks of the drives
//! (CO/AD-13). Both ports read this device's stores on the caller's thread:
//! an async caller runs them off the runtime's workers.

use std::path::PathBuf;
use std::sync::Arc;

use super::AboutSubjectLink;

/// Whose conversations a choice covers.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ConsentScope {
    /// One project's, by its id.
    Project(String),
    /// Every project's that has no choice of its own.
    All,
}

/// The person's yes for one scope: where its conversations are kept, the
/// readers named to them before it, and since when.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Consent {
    pub scope: ConsentScope,
    /// What its project was called when the server last said so, clean: what
    /// names the choice while the server says nothing. `None` for every
    /// project, and where nobody said it yet.
    pub project_title: Option<String>,
    /// The drive, as [`DriveFacts::id`] names it.
    pub drive: String,
    /// The ids of the readers the person saw ([`Reader::id`]).
    pub readers: Vec<String>,
    pub since_ms: u64,
}

impl Consent {
    /// Whether `other` is this very yes, whatever its project is called by now.
    #[must_use]
    pub fn is(&self, other: &Self) -> bool {
        let yes = |one: &Self| Self {
            project_title: None,
            ..one.clone()
        };
        yes(self) == yes(other)
    }
}

/// What history last wrote for one conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Written {
    /// The drive, as [`DriveFacts::id`] names it.
    pub drive: String,
    /// The session folder, relative to the drive.
    pub session: String,
    /// The file, relative to the session.
    pub file: String,
    /// The part (`1` for the first file, `2` for `-2.md`, …).
    pub part: u32,
    /// The SHA-256 (hex) of what was written.
    pub sha256: String,
    /// The last message id written.
    pub through: String,
    /// The yes it was last written under, by when it was given
    /// ([`Consent::since_ms`]): a later one does not cover it by itself.
    pub yes_ms: u64,
}

/// The store behind [`History`] did not open, read or write.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("what keeper remembers of the companion could not be read or written: {0}")]
pub struct StoreError(pub String);

/// History's memory across restarts. Everything is kept per server home
/// (`environment`, [`super::ServerFacts::environment_id`]): another home's
/// projects and conversations are others.
pub trait History: Send + Sync {
    /// The homes a choice stands for.
    fn homes(&self) -> Result<Vec<String>, StoreError>;
    /// The choices that stand, `All` last.
    fn consents(&self, environment: &str) -> Result<Vec<Consent>, StoreError>;
    /// Remember `consent`, in place of the one of its scope.
    fn set_consent(&self, environment: &str, consent: &Consent) -> Result<(), StoreError>;
    /// Remember that the project `project` is called `title`, where a choice of
    /// its own stands: it makes none.
    fn name_project(&self, environment: &str, project: &str, title: &str)
        -> Result<(), StoreError>;
    /// Forget the choice of `scope`; whether there was one.
    fn remove_consent(&self, environment: &str, scope: &ConsentScope) -> Result<bool, StoreError>;
    /// What was last written for the conversation `thread_id`, by its full id.
    fn written(&self, environment: &str, thread_id: &str) -> Result<Option<Written>, StoreError>;
    /// Every conversation written, with what was last written for it.
    fn all_written(&self, environment: &str) -> Result<Vec<(String, Written)>, StoreError>;
    /// Remember `written` for `thread_id`, in place of what stood there.
    fn put_written(
        &self,
        environment: &str,
        thread_id: &str,
        written: &Written,
    ) -> Result<(), StoreError>;
    /// Forget what was written for `thread_id`: the file itself stays.
    fn forget_written(&self, environment: &str, thread_id: &str) -> Result<(), StoreError>;
}

/// Someone who reads a drive: a person or an agent.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reader {
    pub id: String,
    pub name: String,
    pub agent: bool,
}

/// A drive on this device did not open or read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("a drive on this device could not be read: {0}")]
pub struct DriveError(pub String);

/// A drive as it stands on this device now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriveFacts {
    /// The reference a setting carries for it (`files:<server>/<domain>/<drive>`).
    pub id: String,
    pub domain: String,
    pub name: String,
    /// Its folder on this device, when it has one.
    pub root: Option<PathBuf>,
    /// Who reads it, as keeper knows; `None` while it does not.
    pub readers: Option<Vec<Reader>>,
    /// The folder of its sessions zone, when it names one here. Whether this
    /// device keeps what is written there is [`Drives::keeps_path`]'s to say.
    pub sessions: Option<String>,
}

/// The drives a conversation may be kept in.
pub trait Drives: Send + Sync {
    /// Every drive this device holds, by domain and name.
    fn drives(&self) -> Vec<DriveFacts>;
    /// The drive `id` names, when this device holds it.
    fn drive(&self, id: &str) -> Option<DriveFacts> {
        self.drives().into_iter().find(|drive| drive.id == id)
    }
    /// Whether the drive `id` names may still be opened: it is this person's, and
    /// this device has not got to it yet since keeper started. One that
    /// [`Self::drive`] does not find is not here only when this is `false`.
    fn opening(&self, _id: &str) -> bool {
        false
    }
    /// Whether this device keeps a file at `path`, relative to the drive `id`
    /// names, written there yet or not: what is written where it does not
    /// stays here alone. Ask it for the very file about to be written: a
    /// device may keep the active sessions and not the archive one was moved
    /// to, and a drive's folder may not be the drive's now (a mount gone). What
    /// cannot be answered is an error, never a yes.
    fn keeps_path(&self, id: &str, path: &str) -> Result<bool, DriveError>;
    /// keeper's own flat session template, rendered for a new session titled
    /// `title`: `date` is `YYYY-MM-DD` and `stamp` `YYYY-MM-DD-HHMM`, both in
    /// local time. History makes a project's session from it when none binds
    /// the project; the template lives where an implementation crate may not
    /// reach.
    fn session_template(&self, title: &str, date: &str, stamp: &str) -> Vec<SessionFile>;
    /// Resolve one conversation's changed files and explicitly named notes or
    /// people in memory against currently held, readable drives (Story 3.3).
    /// Strictly read-only: creates no files/stores/nodes, never adopts drive
    /// bindings, honors `cancelled` cooperatively, and sets `stale = true` if
    /// the binding or replica stamp differs from `expected_stamp` or moves
    /// during resolution.
    fn resolve_neighbours(
        &self,
        query: &NeighbourDriveQuery,
        _expected_stamp: &str,
        cancelled: &std::sync::atomic::AtomicBool,
    ) -> NeighbourDriveReply {
        let Some(stamp_after) = self.neighbours_stamp(cancelled) else {
            return NeighbourDriveReply {
                files: vec![None; query.files.len()],
                notes: vec![None; query.notes.len()],
                subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
                partial: false,
                stale: true,
                stamp_after: String::new(),
            };
        };
        NeighbourDriveReply {
            files: vec![None; query.files.len()],
            notes: vec![None; query.notes.len()],
            subjects: vec![ResolvedNeighbourSubject::Absent; query.subjects.len()],
            partial: false,
            stale: false,
            stamp_after,
        }
    }
    /// A cheap, strictly read-only stamp of the binding instance, server,
    /// currently verified drive folders/generations, and held domains' replica
    /// revisions: a change invalidates cached neighbour resolutions immediately.
    /// Honors `cancelled` cooperatively and returns `None` when cancelled or
    /// when a concurrent rebind/mutation invalidated the snapshot mid-walk.
    fn neighbours_stamp(&self, cancelled: &std::sync::atomic::AtomicBool) -> Option<String> {
        (!cancelled.load(std::sync::atomic::Ordering::Acquire)).then(String::new)
    }
    /// Cheap, non-blocking monotonic revision of this device's drive bindings
    /// (incremented on shell rebind or local folder/left mutation).
    fn binding_revision(&self) -> u64 {
        0
    }
    /// Strictly read-only reverse lookup of saved conversations about or
    /// linking to `target` on this device's currently held drives (Story 3.4).
    /// Never opens read-write stores, adopts bindings, stats/reads supplied
    /// paths, creates graph nodes, or mutates any replica or drive. Honors
    /// `cancelled` cooperatively.
    fn about_node(
        &self,
        _target: &AboutDriveTarget,
        _cancelled: &std::sync::atomic::AtomicBool,
    ) -> Result<AboutDriveReply, AboutDriveError> {
        Err(AboutDriveError::Unavailable)
    }
}

/// One changed file to look up in held drives under its validated scope base.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct NeighbourFileRequest {
    /// Absolute directory of the checkpoint scope (worktree root or project workspace root).
    pub base: String,
    /// Validated relative path inside `base` (forward slashes, plain segments only).
    pub relative_path: String,
}

impl std::fmt::Debug for NeighbourFileRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NeighbourFileRequest")
            .field("base_len", &self.base.len())
            .field("path_len", &self.relative_path.len())
            .finish()
    }
}

/// What a user-sent `keeper://d/…` resource link names inside one domain.
#[derive(Clone, PartialEq, Eq, Hash)]
pub enum NeighbourNoteTarget {
    Node { node_id: String },
    Path { path: String },
}

impl std::fmt::Debug for NeighbourNoteTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Node { node_id } => f.debug_struct("Node").field("node_id", node_id).finish(),
            Self::Path { path } => f
                .debug_struct("Path")
                .field("path_len", &path.len())
                .finish(),
        }
    }
}

/// One explicitly named note or person link to look up inside a uniquely held domain.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct NeighbourNoteRequest {
    pub domain: String,
    pub target: NeighbourNoteTarget,
}

/// Batch read-only lookup for one conversation's changed files, named
/// notes/people, and bounded explicit subject operands (Stories 3.3 & 3.4).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NeighbourDriveQuery {
    pub files: Vec<NeighbourFileRequest>,
    pub notes: Vec<NeighbourNoteRequest>,
    /// Bounded explicit canonical subject links verified against the same
    /// active-target rules as [`Drives::about_node`] before applying the
    /// per-thread subject cap (Story 3.4).
    pub subjects: Vec<AboutSubjectLink>,
}

/// Outcome of verifying one bounded explicit subject operand in
/// [`Drives::resolve_neighbours`] against a uniquely held server/domain
/// (Story 3.4). Redacted in [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub enum ResolvedNeighbourSubject {
    /// Active target verified on this exact uniquely held `(server, domain)`.
    Verified(AboutDriveTarget),
    /// Target is absent, inactive, left, or broken on held drives (never
    /// retained and never consumes a subject slot).
    Absent,
    /// Domain is duplicated across sources, unreadable, or incomplete so the
    /// subject could not be resolved uniquely (marks partial; never retained).
    Ambiguous,
}

impl std::fmt::Debug for ResolvedNeighbourSubject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Verified(_) => f.write_str("Verified(..)"),
            Self::Absent => f.write_str("Absent"),
            Self::Ambiguous => f.write_str("Ambiguous"),
        }
    }
}

/// Which kind of neighbour node a drive lookup resolved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ResolvedNeighbourKind {
    Changed,
    Note,
    Person,
}

/// One existing, readable graph node resolved from a held drive's replica.
#[derive(Clone, PartialEq, Eq)]
pub struct ResolvedNeighbourNode {
    pub server: String,
    pub domain: String,
    pub node_id: String,
    pub title: String,
    pub kind: ResolvedNeighbourKind,
}

impl std::fmt::Debug for ResolvedNeighbourNode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResolvedNeighbourNode")
            .field("server", &self.server)
            .field("domain", &self.domain)
            .field("node_id", &self.node_id)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// Positional results for [`NeighbourDriveQuery`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NeighbourDriveReply {
    pub files: Vec<Option<ResolvedNeighbourNode>>,
    pub notes: Vec<Option<ResolvedNeighbourNode>>,
    /// Positional verification results for [`NeighbourDriveQuery::subjects`].
    pub subjects: Vec<ResolvedNeighbourSubject>,
    /// `true` when drives were not bound yet, any binding was incomplete, or any
    /// held domain/drive could not be read.
    pub partial: bool,
    /// `true` when resolution was cancelled or the drive/binding/replica stamp
    /// changed before or during resolution (must not be published under the old stamp).
    pub stale: bool,
    /// The stamp observed at completion of resolution for post-check verification.
    pub stamp_after: String,
}

/// One entry of a new session, relative to the session's folder and flat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionFile {
    pub name: String,
    /// The file's text; `None` is a directory.
    pub content: Option<String>,
}

/// The target graph node for a read-only reverse drive lookup
/// ([`Drives::about_node`], Story 3.4). Redacted in [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AboutDriveTarget {
    pub server: String,
    pub domain: String,
    pub node_id: String,
}

impl std::fmt::Debug for AboutDriveTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutDriveTarget").finish_non_exhaustive()
    }
}

/// How a saved conversation file relates to an inspected node (Story 3.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AboutDriveRelation {
    /// Explicit canonical subject listed in `t3_about` frontmatter.
    About,
    /// Active outgoing `okf:links_to` edge from the saved Chat Log to the node.
    LinksHere,
}

/// One verified saved Chat Log candidate returned by [`Drives::about_node`]
/// (Story 3.4). Carries the manifest drive id and optional 1-based part number
/// so the companion module can coalesce sequential parts on one drive, check
/// project consistency, and clean/redact titles. Redacted in [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq)]
pub struct AboutDriveCandidate {
    pub saved_node_id: String,
    pub drive_id: String,
    pub environment_id: String,
    pub project_id: String,
    pub thread_id: String,
    pub title: String,
    pub part: Option<u32>,
    pub relation: AboutDriveRelation,
}

impl std::fmt::Debug for AboutDriveCandidate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutDriveCandidate")
            .field("part", &self.part)
            .field("relation", &self.relation)
            .finish_non_exhaustive()
    }
}

/// The target node's own saved conversation identity when the inspected node
/// itself is a saved Chat Log file, so the companion module excludes its entire
/// `(environment_id, thread_id)` pair including other parts (Story 3.4).
/// Redacted in [`std::fmt::Debug`].
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct AboutSavedSelf {
    pub environment_id: String,
    pub project_id: String,
    pub thread_id: String,
}

impl std::fmt::Debug for AboutSavedSelf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutSavedSelf").finish_non_exhaustive()
    }
}

/// Opaque, strictly synchronous, in-memory freshness token captured alongside
/// a verified [`AboutDriveReply`] stamp (Story 3.4).
///
/// Implementations MUST perform zero disk I/O, zero SQLite I/O, and zero
/// blocking waits (no blocking mutex/rwlock acquisitions and no watch borrows)
/// so the companion module can re-verify source identity and replica write
/// generations synchronously after its final awaited settings read
/// (outside listing and leaf locks).
pub trait AboutSourceFreshness: Send + Sync {
    /// Whether the captured source identity and replica write generation still
    /// match their verified values, as far as it can be told without blocking.
    fn look(&self) -> SourceLook;

    /// Whether they were just now seen to match.
    fn is_still_fresh(&self) -> bool {
        self.look() == SourceLook::Fresh
    }
}

/// What one look at a captured source tells ([`AboutSourceFreshness::look`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceLook {
    /// It is as it was verified.
    Fresh,
    /// It was written, bound again or left since.
    Changed,
    /// Somebody else holds what it stands in, who may only be reading: nothing
    /// is known of it yet.
    Held,
}

impl SourceLook {
    /// The waits between the looks at a source that is held. Whoever reads it
    /// is done within the first ones; one held longer, as by a scan of the
    /// disk, is refused after them all.
    pub const HELD_WAITS: [std::time::Duration; 5] = [
        std::time::Duration::from_millis(1),
        std::time::Duration::from_millis(2),
        std::time::Duration::from_millis(4),
        std::time::Duration::from_millis(8),
        std::time::Duration::from_millis(16),
    ];
}

/// Strictly read-only reply from [`Drives::about_node`] (Story 3.4).
/// Redacted in [`std::fmt::Debug`].
#[derive(Clone, Default)]
pub struct AboutDriveReply {
    pub candidates: Vec<AboutDriveCandidate>,
    pub target_saved: Option<AboutSavedSelf>,
    pub stamp: String,
    pub partial: bool,
    /// Optional opaque synchronous in-memory freshness token verified right
    /// before publication after all `.await` points complete.
    pub source_freshness: Option<Arc<dyn AboutSourceFreshness>>,
}

impl PartialEq for AboutDriveReply {
    fn eq(&self, other: &Self) -> bool {
        self.candidates == other.candidates
            && self.target_saved == other.target_saved
            && self.stamp == other.stamp
            && self.partial == other.partial
    }
}

impl Eq for AboutDriveReply {}

impl std::fmt::Debug for AboutDriveReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AboutDriveReply")
            .field("candidates", &self.candidates.len())
            .field("has_target_saved", &self.target_saved.is_some())
            .field("partial", &self.partial)
            .finish_non_exhaustive()
    }
}

/// Why [`Drives::about_node`] did not return a reply (Story 3.4).
/// Carries fixed variant names only: zero paths, URIs, titles, or identifiers.
#[derive(Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum AboutDriveError {
    /// The node is not there to be asked about: said only by a source that
    /// could be read and stood still meanwhile.
    #[error("about_node_unavailable")]
    Unavailable,
    /// Nothing is known of it just now: its source was written meanwhile, or
    /// could not be read. It may be asked for again.
    #[error("about_node_stale")]
    Stale,
    #[error("about_node_cancelled")]
    Cancelled,
}

impl std::fmt::Debug for AboutDriveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable => f.write_str("Unavailable"),
            Self::Stale => f.write_str("Stale"),
            Self::Cancelled => f.write_str("Cancelled"),
        }
    }
}
