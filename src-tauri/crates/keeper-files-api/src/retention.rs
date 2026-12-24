//! Which old versions of a file may go (D-76; `syncular/README.md`, *Which
//! old versions may go*).
//!
//! A version is a content a file held and a newer one replaced. What is removed
//! cannot be brought back, so [`judge`] answers [`Answer::Due`] only when it
//! knows every fact and no line of the keep list holds. It fails closed: a
//! setting or a fact that is absent, null or of a value this build does not
//! know keeps the version. A caller that cannot read a fact leaves it out, and
//! never guesses it.
//!
//! The days of a version run from the moment its file came under the rule and the
//! server began to list it: whatever a file, a setting or a name does, no version
//! goes that was not listed for all its days.
//!
//! The removal waits for the domain's owner, who starts it for the setting they
//! were shown ([`start`]); a setting that covers more afterwards ends the start
//! ([`still_started`]). The server removes and records; this module reads and
//! writes nothing. `syncular/files-retention.vectors.json` pins every answer.

use std::collections::BTreeSet;

use keeper_accounts_api::Role;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::caller::Caller;
use crate::names::fold;
use crate::outside::fact;
use crate::refusal::{Code, Refusal};
use crate::rows::{Lifecycle, Operation, OriginClass};
use crate::rules::parse::{check_version, envelope};
use crate::wire::START_REMOVAL;
use crate::{ids, RESERVED_DRIVE};

/// The read's name: what is due in a domain or will be when its days are over,
/// and what was removed of a file.
pub const OLD_VERSIONS: &str = "files.old_versions";

/// The days a setting may keep a replaced version; 0 keeps every one.
pub const KEEP_DAYS: [u32; 5] = [0, 30, 90, 180, 365];

/// The most days a folder of its own may say, as a connection's document.
pub const MOST_FOLDER_DAYS: u32 = 3_650;

/// The folders at the top of a drive whose versions are always kept; the last
/// two are what a drive calls them until it is reshaped.
pub const KEPT_FOLDERS: [&str; 4] = ["files/legal", "files/records", "20-legal", "20-records"];

/// The most versions one page of [`OLD_VERSIONS`] holds.
pub const PAGE_MAX: u32 = 100;

/// The kind of the tool identity that is a connection's runner.
pub const RUNNER: &str = "connection";

/// The conflict precondition of [`start`]: the setting is another by now.
pub const PRECONDITION: &str = "setting";

const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

/// Which files a setting speaks of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(rename = "OldVersionsScope")
)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Audio and video.
    Media,
    All,
}

/// A folder with days of its own, for every kind of file that a connection's
/// runner brought there. For what anybody else wrote it can only add days to the
/// drive's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(
        rename = "OldVersionsFolder",
        description = "A folder with days of its own, for what its connection brought there."
    )
)]
#[serde(deny_unknown_fields)]
pub struct Folder {
    /// Its path in the drive.
    pub path: String,
    /// 0 keeps every version; `None` leaves the folder to the drive's own
    /// days and scope, also below another folder of the list.
    #[cfg_attr(
        feature = "catalogue",
        schemars(description = "0: for ever; null: as the rest of the drive.")
    )]
    #[serde(deserialize_with = "Option::deserialize")]
    pub keep_days: Option<u32>,
}

/// What a drive goes by. It holds only what the contract admits: any other
/// value has no `Setting`, and without one nothing goes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(rename = "OldVersionsSetting", description = "What a drive goes by.")
)]
#[serde(try_from = "Raw")]
pub struct Setting {
    keep_days: u32,
    scope: Scope,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    folders: Vec<Folder>,
}

/// What keeper offers where a drive has no setting. It is no default: a drive
/// without a document keeps everything.
pub const OFFERED: Setting = Setting {
    keep_days: 90,
    scope: Scope::Media,
    folders: Vec::new(),
};

#[derive(Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(rename = "OldVersionsSetting", description = "What a drive goes by.")
)]
#[serde(deny_unknown_fields)]
struct Raw {
    /// 0 keeps every version.
    keep_days: u32,
    scope: Scope,
    #[serde(default)]
    folders: Vec<Folder>,
}

impl TryFrom<Raw> for Setting {
    type Error = &'static str;

    fn try_from(raw: Raw) -> Result<Self, Self::Error> {
        Self::new(raw.keep_days, raw.scope, raw.folders).ok_or("no setting the contract admits")
    }
}

impl Setting {
    /// The setting of a document's two values and of the folders with days of
    /// their own, ascending by path in byte order; `None` when the contract
    /// does not admit one of them, a folder named twice included.
    #[must_use]
    pub fn new(keep_days: u32, scope: Scope, folders: Vec<Folder>) -> Option<Self> {
        let mut seen = BTreeSet::new();
        let admitted = KEEP_DAYS.contains(&keep_days)
            && folders.windows(2).all(|two| two[0].path < two[1].path)
            && folders.iter().all(|folder| {
                is_path(&folder.path)
                    && folder.keep_days.is_none_or(|days| days <= MOST_FOLDER_DAYS)
                    && seen.insert(fold(&folder.path))
            });
        admitted.then_some(Self {
            keep_days,
            scope,
            folders,
        })
    }

    #[must_use]
    pub const fn keep_days(&self) -> u32 {
        self.keep_days
    }

    #[must_use]
    pub const fn scope(&self) -> Scope {
        self.scope
    }

    #[must_use]
    pub fn folders(&self) -> &[Folder] {
        &self.folders
    }

    /// The days of the deepest folder that holds `path`; `None` where none has
    /// days of its own.
    fn folder_days(&self, path: &str) -> Option<u32> {
        let folders = self.folders.iter();
        let holding =
            folders.filter_map(|folder| Some((inside(&folder.path, path)?, folder.keep_days)));
        holding.max_by_key(|(depth, _)| *depth)?.1
    }

    /// The days a replaced version of the file at `path` stays, `None` for ever:
    /// one that a connection's runner `brought`, or one that somebody else wrote.
    fn days(&self, path: &str, media: bool, brought: bool) -> Option<u32> {
        if self.keep_days == 0 {
            return None;
        }
        let own = (media || self.scope == Scope::All).then_some(self.keep_days);
        match self.folder_days(path) {
            None => own,
            Some(0) => None,
            Some(days) if brought => Some(days),
            Some(days) => own.map(|own| own.max(days)),
        }
    }

    /// Whether nothing is due by this setting that is not due by `other`.
    fn covers_no_more_than(&self, other: &Self) -> bool {
        // Below no folder of either list, and at each of them: between two of
        // them neither setting changes its answer. And of what a runner brought
        // alone, since for the rest a folder never has fewer days than the drive.
        let folders = self.folders.iter().chain(&other.folders);
        let paths = folders.map(|folder| folder.path.as_str()).chain([""]);
        paths
            .flat_map(|path| [(path, true), (path, false)])
            .all(|(path, media)| {
                let Some(mine) = self.days(path, media, true) else {
                    return true;
                };
                let theirs = other.days(path, media, true);
                theirs.is_some_and(|theirs| mine >= theirs)
            })
    }
}

/// A setting a domain went by, and since when: the server's own time as it wrote
/// it down, never the document's, and later than the one before.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InForce {
    pub from_ms: i64,
    /// `None` when there was no setting to go by.
    pub setting: Option<Setting>,
}

/// The setting a domain goes by now: the last of `settings`, which are in the
/// order of their time.
#[must_use]
pub fn present(settings: &[InForce]) -> Option<&Setting> {
    settings.last()?.setting.as_ref()
}

/// Since when `settings` cover such a version as far as the present one does,
/// which keeps it `days`, or further. `None` when their times cannot be right.
fn covered_since(
    settings: &[InForce],
    days: u32,
    of: impl Fn(&Setting) -> Option<u32>,
) -> Option<i64> {
    if !settings
        .windows(2)
        .all(|two| two[0].from_ms < two[1].from_ms)
    {
        return None;
    }
    let as_far = |then: &&InForce| {
        let then = then.setting.as_ref().and_then(&of);
        then.is_some_and(|then| then <= days)
    };
    let first = settings.iter().rev().take_while(as_far).last()?;
    time(first.from_ms)
}

/// A time that was never set is no time: 1970 would be long ago.
fn time(ms: i64) -> Option<i64> {
    (ms > 0).then_some(ms)
}

/// How deep `folder` lies when `path` is it or stands below it, names compared
/// as the drive compares them.
fn inside(folder: &str, path: &str) -> Option<usize> {
    let mut names = path.split('/');
    let mut depth = 0;
    for name in folder.split('/') {
        if fold(names.next()?) != fold(name) {
            return None;
        }
        depth += 1;
    }
    Some(depth)
}

/// A plain path below the drive's root. Any other spelling (`/files/legal/a`)
/// could pass a kept folder by.
fn is_path(path: &str) -> bool {
    !path.is_empty() && !path.contains('\0') && keeper_paths::plain_segments(path).is_ok()
}

/// `None` for what is no media type.
fn is_media(media_type: &str) -> Option<bool> {
    let (kind, rest) = media_type.split_once('/')?;
    (!kind.is_empty() && !rest.is_empty()).then_some(matches!(kind, "audio" | "video"))
}

/// The revisions of its file at which a version stood ([`past`]): from the one
/// that gave the file these bytes to the last before the one that replaced them.
/// A name may point at any of them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revisions {
    pub first: String,
    pub last: String,
}

/// One operation on a file, as its event and its row in `files_event_ops` say.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub operation: Operation,
    pub before_revision: Option<String>,
    pub after_revision: String,
    pub before_content_id: Option<String>,
    pub after_content_id: Option<String>,
    pub recorded_at_ms: i64,
    pub origin_class: OriginClass,
    /// The kind that the tool identity the event's `actor_id` names had then;
    /// `None` where that is not known any more, and for any other sender.
    pub tool_kind: Option<String>,
}

impl Step {
    /// Whether a connection's runner sent it; `None` where nobody can tell.
    fn is_a_runners(&self) -> Option<bool> {
        match self.origin_class {
            OriginClass::Tool => Some(self.tool_kind.as_deref()? == RUNNER),
            _ => Some(false),
        }
    }

    /// Whether it may have changed where the file lies, its name, or whether it
    /// is there.
    const fn places(&self) -> bool {
        matches!(
            self.operation,
            Operation::Create | Operation::Move | Operation::Restore
        )
    }
}

/// One version as its file's history tells it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Stood {
    pub content_id: String,
    pub revisions: Revisions,
    pub replaced_at_ms: i64,
    /// [`Version::brought`].
    pub brought: Option<bool>,
}

/// What a file's history tells the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Past {
    /// [`Version::placed_at_ms`] of each of its versions.
    pub placed_at_ms: i64,
    /// Its old versions, the oldest first; what it holds now is none of them.
    pub versions: Vec<Stood>,
}

/// Reads a file's history: every operation on it, in the order of its
/// revisions, and for each folder it lies in now, up to the drive's root, the
/// `recorded_at_ms` of the event that folder's `updated_event_id` names (`None`
/// where it cannot be read).
///
/// Only an operation that gives the file other bytes ends a version: a move, a
/// deletion, a restore and a `replace` with the same content (another mode, say)
/// are revisions within it. A version is its first operation's, whoever ended
/// it, and brought only while the file lies where the runner put it. `None` when
/// something is missing, no folder above it included (its drive's root is one),
/// when an event is older than the one before it, or when the file is a folder.
#[must_use]
pub fn past(steps: &[Step], above: &[Option<i64>]) -> Option<Past> {
    let (made, later) = steps.split_first()?;
    if made.operation != Operation::Create || above.is_empty() {
        return None;
    }
    let placed = steps.iter().filter(|step| step.places());
    let placed = placed.map(|step| Some(step.recorded_at_ms));
    let placed: Vec<i64> = placed.chain(above.iter().copied()).collect::<Option<_>>()?;
    let placed_at_ms = placed.into_iter().max()?;
    let mut versions = Vec::new();
    let mut content = made.after_content_id.as_ref()?;
    let (mut first, mut last) = (made, made);
    for step in later {
        if step.before_revision.as_ref() != Some(&last.after_revision)
            || step.before_content_id.as_ref() != Some(content)
            || step.recorded_at_ms < last.recorded_at_ms
        {
            return None;
        }
        let after = step.after_content_id.as_ref()?;
        if after != content {
            versions.push(Stood {
                content_id: content.clone(),
                revisions: Revisions {
                    first: first.after_revision.clone(),
                    last: last.after_revision.clone(),
                },
                replaced_at_ms: step.recorded_at_ms,
                brought: first
                    .is_a_runners()
                    .map(|runners| runners && first.recorded_at_ms >= placed_at_ms),
            });
            (content, first) = (after, step);
        }
        last = step;
    }
    Some(Past {
        placed_at_ms,
        versions,
    })
}

/// What is known of one version, its file's facts as they are now. Every member
/// may be missing, and one that is keeps the version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Version {
    /// The name of the file's drive.
    pub drive: Option<String>,
    /// The file's path in its drive; `None` unless it was read up to the
    /// drive's root.
    pub path: Option<String>,
    /// The manifest's `media_type`.
    pub media_type: Option<String>,
    pub lifecycle: Option<Lifecycle>,
    pub revisions: Option<Revisions>,
    /// `recorded_at_ms` of the event that replaced it.
    pub replaced_at_ms: Option<i64>,
    /// Since when the file lies where it does, under the name it has: the last
    /// time it was made, moved or restored, or a folder above it was changed
    /// ([`past`]).
    pub placed_at_ms: Option<i64>,
    /// Whether a connection's runner brought its bytes to where the file lies
    /// now. Needed only in a folder with days of its own.
    pub brought: Option<bool>,
    /// The revisions named by `keeper:versions` of every node that names the
    /// file, whatever the node's lifecycle; `None` when one of those lists
    /// cannot be read or has another shape than the contract's.
    pub named: Option<Vec<String>>,
    /// Whether `files.unreviewed` lists an event on the file, or on a folder it
    /// lies in: a change nobody has accepted yet can be taken back.
    pub unreviewed: Option<bool>,
}

/// What is known of one content that a file's history names.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(from = "Map<String, Value>")]
pub struct Content {
    /// Whether an entry of the domain holds it now, live or deleted.
    pub held: Option<bool>,
    /// Whether a proposal names it that is open, or ended less than the sweep's
    /// grace ago, or an upload was told less than that ago that it is there.
    pub proposed: Option<bool>,
    /// When it was removed; `Some(None)` while it is there. A time before a
    /// version was replaced is an old record: its bytes came again since.
    pub removed_at_ms: Option<Option<i64>>,
    /// Since when the server lists it, as it wrote down: since then nothing but
    /// its days kept it. `None` while it has not written that down.
    pub listed_at_ms: Option<i64>,
    /// Every version in the domain that has it, whichever drive its file is in;
    /// `None` when one of them cannot be read.
    pub versions: Option<Vec<Version>>,
}

impl From<Map<String, Value>> for Version {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            drive: fact(&of, "drive"),
            path: fact(&of, "path"),
            media_type: fact(&of, "media_type"),
            lifecycle: fact(&of, "lifecycle"),
            revisions: fact(&of, "revisions"),
            replaced_at_ms: fact(&of, "replaced_at_ms"),
            placed_at_ms: fact(&of, "placed_at_ms"),
            brought: fact(&of, "brought"),
            named: fact(&of, "named"),
            unreviewed: fact(&of, "unreviewed"),
        }
    }
}

impl From<Map<String, Value>> for Content {
    fn from(of: Map<String, Value>) -> Self {
        Self {
            held: fact(&of, "held"),
            proposed: fact(&of, "proposed"),
            removed_at_ms: fact(&of, "removed_at_ms"),
            listed_at_ms: fact(&of, "listed_at_ms"),
            versions: fact(&of, "versions"),
        }
    }
}

/// What the rule says of a version. Only [`Answer::Due`] lets a content go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Kept,
    Due,
    /// Its content is gone already.
    Removed,
}

/// What the rule says at `now_ms` of every version that has `content`: they
/// share one content, so one of them that is kept keeps them all. `settings` are
/// those the domain went by, the present one last; empty when they cannot be
/// read.
#[must_use]
pub fn judge(settings: &[InForce], content: &Content, now_ms: i64) -> Answer {
    // What an entry or a proposal names is there, whatever a record says.
    let free = content.held == Some(false) && content.proposed == Some(false);
    let (true, Some(removed_at), Some(versions)) =
        (free, content.removed_at_ms, content.versions.as_deref())
    else {
        return Answer::Kept;
    };
    let gone = |at: i64| {
        let mut versions = versions.iter();
        versions.all(|version| version.replaced_at_ms.is_some_and(|ms| ms <= at))
    };
    if !versions.is_empty() && removed_at.is_some_and(gone) {
        Answer::Removed
    } else if due_at_ms(settings, content, now_ms).is_some_and(|at| now_ms > at) {
        Answer::Due
    } else {
        Answer::Kept
    }
}

/// The last moment `content` stays for its days alone, those of the version that
/// stays longest: it is due after it. `None` when another line of the keep list
/// holds, when no day ends it, and when a fact is missing. A content that has
/// such a moment is listed until then, and its server writes down since when: a
/// content with no such note has all its days from `now_ms` on.
#[must_use]
pub fn due_at_ms(settings: &[InForce], content: &Content, now_ms: i64) -> Option<i64> {
    if content.held? || content.proposed? || content.removed_at_ms.is_none() {
        return None;
    }
    let listed_at = content.listed_at_ms.and_then(time).unwrap_or(now_ms);
    let versions = content.versions.as_deref()?.iter();
    let ends: Vec<i64> = versions
        .map(|version| ends_at_ms(settings, version, listed_at))
        .collect::<Option<_>>()?;
    ends.into_iter().max()
}

/// The last moment of `version`'s days, which begin at `listed_at` or later;
/// `None` where something else of its own keeps it, or a fact is missing.
fn ends_at_ms(settings: &[InForce], version: &Version, listed_at: i64) -> Option<i64> {
    let drive = version.drive.as_deref().filter(|name| !name.is_empty())?;
    let path = version.path.as_deref().filter(|path| is_path(path))?;
    let media = is_media(version.media_type.as_deref()?)?;
    let free = version.lifecycle? == Lifecycle::Live
        && fold(drive) != RESERVED_DRIVE
        && !KEPT_FOLDERS
            .iter()
            .any(|folder| inside(folder, path).is_some())
        && !is_named(version)?
        && !version.unreviewed?;
    if !free {
        return None;
    }
    let setting = present(settings)?;
    let brought = match setting.folder_days(path) {
        Some(_) => version.brought?,
        // The drive's own days hold for either. A setting before this one may
        // have had a folder here, and what is not known to be brought stays.
        None => version.brought.unwrap_or(false),
    };
    let of = |setting: &Setting| setting.days(path, media, brought);
    let days = of(setting)?;
    let since = time(version.replaced_at_ms?)?
        .max(time(version.placed_at_ms?)?)
        .max(covered_since(settings, days, of)?)
        .max(listed_at);
    since.checked_add(i64::from(days) * DAY_MS)
}

/// Whether one of its file's names points at `version`.
fn is_named(version: &Version) -> Option<bool> {
    let revisions = version.revisions.as_ref()?;
    let stood = revision(&revisions.first)?..=revision(&revisions.last)?;
    if stood.is_empty() {
        return None;
    }
    let named = version.named.as_deref()?;
    let named: Vec<u64> = named.iter().map(|r| revision(r)).collect::<Option<_>>()?;
    Some(named.iter().any(|revision| stood.contains(revision)))
}

/// An entry's revision: a decimal from 1 with no leading zero.
fn revision(text: &str) -> Option<u64> {
    let plain = !text.starts_with('0') && text.bytes().all(|b| b.is_ascii_digit());
    plain.then(|| text.parse().ok()).flatten()
}

/// Which document a drive's setting is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(rename = "OldVersionsLayer")
)]
#[serde(rename_all = "snake_case")]
pub enum Layer {
    /// The domain's own.
    Drive,
    /// The general domain's.
    General,
}

/// How far the removal is in a domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(rename = "OldVersionsState")
)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// There is no setting to go by, or it keeps everything.
    Off,
    /// What is due is listed, and stays until the owner starts the removal.
    Listed,
    /// The sweep removes what is due.
    Started,
}

/// What still holds of the owner's start once the domain's setting is
/// `present`: the start for that setting, or nothing when it covers more than
/// was started or removes nothing. A server keeps the answer in place of the
/// start with every change of the setting, so days that rise and fall again,
/// or a setting switched off and on, are listed again.
#[must_use]
pub fn still_started(started: Option<&Setting>, present: Option<&Setting>) -> Option<Setting> {
    let (started, present) = (started?, present?);
    (present.keep_days > 0 && present.covers_no_more_than(started)).then(|| present.clone())
}

/// The state of a domain whose setting is `present`, `started` being what
/// [`still_started`] left of the last start.
#[must_use]
pub fn state(started: Option<&Setting>, present: Option<&Setting>) -> State {
    if present.is_none_or(|present| present.keep_days == 0) {
        State::Off
    } else if still_started(started, present).is_some() {
        State::Started
    } else {
        State::Listed
    }
}

/// The reference rule of the command [`START_REMOVAL`], as far as it is this
/// command's own: `present` is the domain's setting now, and the answer the
/// setting that is started. The payload is the `setting` its sender was shown.
///
/// # Errors
/// In the order of every `files.*` command: the envelope's own refusals,
/// `invalid_change` for a payload that is no setting or one that removes
/// nothing, `forbidden` to anyone but an owner, and `conflict` with the
/// precondition [`PRECONDITION`] when the setting is another by now.
pub fn start(
    caller: &Caller,
    params: &Value,
    present: Option<&Setting>,
) -> Result<Setting, Refusal> {
    check_version(params)?;
    let payload = envelope(caller, START_REMOVAL, params)?.payload;
    let shown: Setting = serde_json::from_value(payload).map_err(|_| invalid())?;
    if shown.keep_days == 0 {
        return Err(invalid());
    }
    if !matches!(
        caller,
        Caller::Person {
            role: Role::Owner,
            ..
        }
    ) {
        return Err(Refusal::new(Code::Forbidden));
    }
    if present != Some(&shown) {
        return Err(Refusal::with_detail(
            Code::Conflict,
            json!({ "precondition": PRECONDITION }),
        ));
    }
    Ok(shown)
}

const fn invalid() -> Refusal {
    Refusal::new(Code::InvalidChange)
}

/// [`OLD_VERSIONS`]' params: the versions of the domain that are due or that
/// nothing but their days keeps, or with `entity_id` those and the removed ones
/// of one file, at most `limit`
/// (1–[`PAGE_MAX`]) after the page whose `next` is `after`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OldVersionsParams {
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    pub limit: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
}

/// Parses [`OLD_VERSIONS`]' params as `caller` sent them.
///
/// # Errors
/// `unsupported_version` for a version other than 1, `invalid_change` for any
/// other shape, `forbidden` to anyone but a person with a role in the domain.
pub fn parse_old_versions(caller: &Caller, params: &Value) -> Result<OldVersionsParams, Refusal> {
    check_version(params)?;
    let parsed: OldVersionsParams =
        serde_json::from_value(params.clone()).map_err(|_| invalid())?;
    if !(1..=PAGE_MAX).contains(&parsed.limit)
        || parsed.after.as_deref().is_some_and(str::is_empty)
        || parsed
            .entity_id
            .as_deref()
            .is_some_and(|id| !ids::is_ulid(id))
    {
        return Err(invalid());
    }
    match caller {
        Caller::Person { .. } => Ok(parsed),
        _ => Err(Refusal::new(Code::Forbidden)),
    }
}

/// A number of versions, and the bytes their removal frees: a content that
/// several of them have is counted once.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(
    feature = "catalogue",
    derive(schemars::JsonSchema),
    schemars(
        rename = "OldVersionsSum",
        description = "How many versions, and what their removal frees."
    )
)]
#[serde(deny_unknown_fields)]
pub struct Sum {
    pub count: u64,
    pub bytes: u64,
}

/// One version that is due, will be when its days are over, or is removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OldVersion {
    pub entity_id: String,
    /// The revision that gave the file this content ([`Revisions::first`]).
    pub revision: String,
    pub content_id: String,
    pub size: u64,
    pub replaced_at_ms: i64,
    /// [`due_at_ms`]: the version is due when [`OldVersionsPage::now_ms`] is
    /// later. `None` for a removed one.
    pub due_at_ms: Option<i64>,
    /// `None` while its content is there.
    pub removed_at_ms: Option<i64>,
}

/// One page of [`OLD_VERSIONS`]. `setting` is `None` beside a `layer` when
/// there is a document that cannot be followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OldVersionsPage {
    pub setting: Option<Setting>,
    pub layer: Option<Layer>,
    pub state: State,
    /// The server's time, by which it judged.
    pub now_ms: i64,
    /// What is due, of the whole domain or with `entity_id` of the one file.
    pub due: Sum,
    /// What nothing but its days keeps, counted alike.
    pub waiting: Sum,
    pub versions: Vec<OldVersion>,
    /// Where the next page starts; `None` on the last.
    pub next: Option<String>,
}
