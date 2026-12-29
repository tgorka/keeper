//! The files module of keeper's runtime (story 123.7, rung `files-read`):
//! the operations of `keeper-files-api`'s catalogue bound to one opener of
//! [`Files`] per domain the composition root holds.
//!
//! The composition root opens (SR-5): it links the domain's replica, finds
//! its store and hands this module a [`FilesBinding`] whose opener gives a
//! [`Files`] at every call. A domain with no binding here is not held:
//! asking for it is `NOT_FOUND`, and the answer does not name it
//! (DF/OQ-16, DF/OQ-18). Except for context, memory and standalone nodes,
//! each call flushes the queue and runs the device's round, as 116.4's verbs
//! did. The answers are the JSON those verbs printed, without `ok`.

mod hand_in;
mod live_file;
mod live_view;
mod memory;
mod review;
mod text;
mod versions;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_app_api::{ATTACH_TO_NOTE_FILL, FILES_SELECTION_ACTIONS_SLOT};
use keeper_files_api::catalogue::{
    drive_root_refused, AcknowledgeInput, CompareInput, ContextCheckAnswer, ContextCheckInput,
    ContextReadAnswer, ContextReadInput, CopyInput, DecideInput, DeleteInput, DomainTarget,
    DrivesInput, EventInput, FilesWritesInput, GetInput, HandInInput, HistoryInput, LsInput,
    MkdirInput, MoveInput, OldVersionsInput, ProposalInput, ProposalsInput, ProposeInput, PutInput,
    RestoreInput, StartRemovalInput, TextInput, UnreviewedInput, VersionsInput, MODULE, OPERATIONS,
    PROPOSAL_RELIES_ON_NOTHING, PUT_INLINE_MAX_BYTES, WIRE_PROPOSAL_INLINE_MAX_BYTES,
};
use keeper_files_api::catalogue::{EvidenceInput, ReleaseInput};
use keeper_files_api::evidence::{is_digest, Packet, Request};
use keeper_files_api::live_view::{PresentInput, SelectionInput};
use keeper_files_api::memory::{InspectInput, ProposeInput as MemoryProposeInput, ReviewInput};
use keeper_files_api::rows::{Entry, Kind};
use keeper_files_api::wire::{ReviewerRole, Reviewers, RoleReviewers};
use keeper_graph_api::{EntryFile, EntryText, EntryTexts};
use keeper_ports::{ReplicaError, Source};
use keeper_private::{At, Door};
use keeper_runtime_api::{
    Bindings, CallContext, Caller, Contributions, Decide, ErrorCode, Manifest, Module, OpError,
    Read, SlotDecl, Write,
};
use serde_json::{json, Value};

use crate::readonly::Writes;
use crate::tree::{is_for_logs, Listed};
use crate::{Change, Files, FilesError, Proposed, PutOutcome, PutReport, Relies, Target};

/// What the module adds to the interface: Files' header, acting on the
/// current selection and given `{ sources }` (story 124.3). The `app` module
/// declared it while files was no module (MA/AD-10); its fill, *Attach to
/// note*, stays the app's.
static CONTRIBUTIONS: Contributions = Contributions {
    slots: &[SlotDecl {
        id: FILES_SELECTION_ACTIONS_SLOT,
        agents: false,
        order: &[ATTACH_TO_NOTE_FILL],
    }],
    ..Contributions::NONE
};

/// Opens the domain's [`Files`] for one call; the error is a sentence.
pub type Opener = Arc<dyn Fn() -> Result<Files, String> + Send + Sync>;

/// One domain of one server, as the composition root holds it.
pub struct FilesBinding {
    /// keeper-hq's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
    pub open: Opener,
}

/// The composition supplies the pure ranking and assembly function. The
/// files module owns source admission and the final online release check.
pub type Assemble = fn(&str, &str, &Request, Value) -> Option<Packet>;

enum Evidence {
    Off,
    Node(Assemble),
    Desktop(Assemble),
}

/// Reads the text of files of the domains the module holds, for the graph's
/// levels: over [`Files::get`], so a label, a budget and the cache count as
/// they do for `files.get`. It sends no queued put and runs no round.
struct Texts {
    bindings: Arc<Vec<FilesBinding>>,
}

impl Texts {
    fn open(&self, server: &str, domain: &str) -> Result<Files, String> {
        let target = DomainTarget {
            server: server.to_owned(),
            domain: domain.to_owned(),
        };
        chosen(&self.bindings, &target)
            .map_err(|error| error.detail)
            .and_then(|binding| (binding.open)())
            .map(Files::without_logs)
    }
}

impl EntryTexts for Texts {
    fn text(&self, server: &str, domain: &str, entry: &str, most: u64) -> EntryText {
        match self.open(server, domain) {
            Ok(files) => entry_text(&files, entry, most),
            Err(why) => EntryText::Unreadable(why),
        }
    }

    fn file(&self, server: &str, domain: &str, entry: &str) -> EntryFile {
        let had = self
            .open(server, domain)
            .and_then(|files| entry_file(&files, entry));
        had.map_or_else(EntryFile::Unreadable, EntryFile::Here)
    }
}

/// Reads the files of the domains the module holds for judging them alone: whole,
/// and for nobody to see. What is on this device is read from its cache.
struct ToJudge {
    bindings: Arc<Vec<FilesBinding>>,
    /// The domains opened last and when: one call asks for many texts.
    open: Mutex<Vec<(DomainTarget, Instant, Arc<Files>)>>,
}

/// How long an opened domain is used for judging before it is opened anew.
const OPEN_FOR: Duration = Duration::from_secs(5);

impl ToJudge {
    fn open(&self, at: At<'_>) -> Option<Arc<Files>> {
        if keeper_private::deadline_over() {
            return None;
        }
        let target = DomainTarget {
            server: at.server.to_owned(),
            domain: at.domain.to_owned(),
        };
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        if keeper_private::deadline_over() {
            return None;
        }
        open.retain(|(_, since, _)| since.elapsed() < OPEN_FOR);
        if let Some((.., files)) = open.iter().find(|(of, ..)| *of == target) {
            return Some(Arc::clone(files));
        }
        let files = (chosen(&self.bindings, &target).ok()?.open)().ok()?;
        if keeper_private::deadline_over() {
            return None;
        }
        let files = Arc::new(files);
        if files.transfer.is_some() {
            open.push((target, Instant::now(), Arc::clone(&files)));
        }
        Some(files)
    }
}

/// What the file `at` holds, when it is at most `most` bytes.
fn small(at: &std::path::Path, most: u64) -> Option<Vec<u8>> {
    let size = std::fs::metadata(at).ok()?.len();
    (size <= most).then(|| std::fs::read(at).ok())?
}

impl keeper_private::Texts for ToJudge {
    fn here(&self, at: At<'_>, content: &str, most: u64) -> Option<Vec<u8>> {
        if keeper_private::deadline_over() {
            return None;
        }
        let files = self.open(at)?;
        files.read_here(at.entry, content, most)
    }

    fn fetch(&self, at: At<'_>, content: &str, size: u64, most: u64) -> Option<Vec<u8>> {
        if keeper_private::deadline_over() {
            return None;
        }
        let files = self.open(at)?;
        if keeper_private::deadline_over() {
            return None;
        }
        let entry = files.entry(at.entry).ok()??;
        if keeper_private::deadline_over() {
            return None;
        }
        let fetched = files.obtain_body(&entry, content, size, &mut |_| {}, &|content| {
            files.now_theirs(content);
        });
        match fetched {
            Ok(fetched) => small(&fetched.file, most),
            Err(error) => {
                tracing::debug!(
                    code = %code_of(&error),
                    "files: a text was not brought to be judged"
                );
                None
            }
        }
    }
}

/// Why a file of the drive is not to be had while its server is away.
const AWAY: &str = "it is not on this device, and the server is not reached";

/// Why a file is not to be had here now, in words.
fn not_had(error: &FilesError) -> String {
    match error {
        FilesError::Offline(_) => AWAY.to_owned(),
        FilesError::Replica(error) if crate::command::unreachable(error) => AWAY.to_owned(),
        error => error.to_string(),
    }
}

/// The live file `target` names, one of another domain being none.
fn file_here(files: &Files, target: &Target) -> Result<Entry, FilesError> {
    let found = files.file_at(target)?;
    match found.domain == files.at().domain {
        true => Ok(found),
        false => Err(FilesError::NotFound(format!("entry {}", found.id))),
    }
}

/// Where the body of the live file `entry` stands, fetched if it is not here.
fn entry_file(files: &Files, entry: &str) -> Result<std::path::PathBuf, String> {
    let target = Target::Entry(entry.to_owned());
    file_here(files, &target)
        .and_then(|_| files.get(&target, &mut |_| {}))
        .map(|fetched| fetched.file)
        .map_err(|error| not_had(&error))
}

/// Whether a file of `media_type` is known to be no text before it is read:
/// its bytes are not fetched to find out.
fn no_text(media_type: &str) -> bool {
    let (kind, of) = media_type.split_once('/').unwrap_or((media_type, ""));
    match kind {
        "image" => of != "svg+xml",
        "audio" | "video" | "font" => true,
        "application" => {
            matches!(
                of,
                "pdf" | "zip" | "gzip" | "epub+zip" | "msword" | "x-7z-compressed" | "x-tar"
            ) || of.starts_with("vnd.")
        }
        _ => false,
    }
}

/// Why there is no text of a file.
enum NoText {
    NotText,
    TooLarge,
    Failed(FilesError),
}

/// The live file `target` names and its text, when it is at most `most` bytes. A
/// larger one, or one that is no text by its type, is not fetched. The one place
/// that says what a file's text is, and when it has none.
fn read_text(files: &Files, target: &Target, most: u64) -> Result<(Listed, String), NoText> {
    let found = file_here(files, target).map_err(NoText::Failed)?;
    if found.media_type.as_deref().is_some_and(no_text) {
        return Err(NoText::NotText);
    }
    if found.size.is_some_and(|size| size > most) {
        return Err(NoText::TooLarge);
    }
    let fetched = files
        .get(&Target::Entry(found.id), &mut |_| {})
        .map_err(NoText::Failed)?;
    let bytes = std::fs::read(&fetched.file)
        .map_err(|error| NoText::Failed(FilesError::storage("read a file", &error)))?;
    // It may have grown since it was looked at.
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > most {
        return Err(NoText::TooLarge);
    }
    let text = versions::text_of(bytes).ok_or(NoText::NotText)?;
    Ok((fetched.entry, text))
}

/// [`read_text`] of the live file `entry`, as the graph's levels ask for it.
fn entry_text(files: &Files, entry: &str, most: u64) -> EntryText {
    match read_text(files, &Target::Entry(entry.to_owned()), most) {
        Ok((_, text)) => EntryText::Text(text),
        Err(NoText::NotText) => EntryText::NotText,
        Err(NoText::TooLarge) => EntryText::TooLarge,
        Err(NoText::Failed(error)) => EntryText::Unreadable(not_had(&error)),
    }
}

/// Whether a domain, by its server and its replica here, is its person's own: a
/// personal one that names them and nobody else (D-86). The composition says it.
pub type Own = Arc<dyn Fn(&str, &Source) -> bool + Send + Sync>;

/// Which files of a domain `files.text` may read (D-98, D-103). The composition
/// says it.
pub type TextPolicy = Arc<dyn Fn(&str, &Source) -> TextAccess + Send + Sync>;

pub use live_file::LiveRegistry;
pub use text::TextAccess;

/// The files module.
pub struct FilesModule {
    evidence: Evidence,
    bindings: Arc<Vec<FilesBinding>>,
    live_sessions: Arc<live_file::LiveRegistry>,
    /// Whether this composition serves keeper's own window.
    editing: bool,
    /// Which files of each domain `files.text` may read; `None`: refused everywhere.
    text_access: Option<TextPolicy>,
    /// Whether read verbs flush waiting puts synchronously before answering.
    /// Off by default so long-lived hosts (`keeperd`, embedded app, MCP) never
    /// block reads behind active uploads; enabled only for standalone one-shot
    /// `keeper-cli` invocations that close the replica immediately on return.
    flush_on_read: bool,
    /// Whether write-verb maintenance (`flushed`, `flush_error`,
    /// `round_error`) is filtered and sanitized through [`Self::door`] even for
    /// local callers (standalone `keeper-cli`, where local dispatch stands in
    /// for a restricted CLI invocation).
    restrict_maintenance: bool,
    /// What stands between these drives and whoever is not the person.
    door: Door,
}

impl FilesModule {
    /// The module over `bindings`.
    #[must_use]
    pub fn new(bindings: Vec<FilesBinding>) -> Self {
        Self {
            bindings: Arc::new(bindings),
            live_sessions: Arc::new(live_file::LiveRegistry::default()),
            evidence: Evidence::Off,
            editing: false,
            text_access: None,
            flush_on_read: false,
            restrict_maintenance: false,
            door: Door::unread(),
        }
    }

    /// A door over the same domains, which keeps what each text said at `kept`.
    #[must_use]
    pub fn door(&self, kept: Option<&std::path::Path>) -> Door {
        let bindings = Arc::clone(&self.bindings);
        let open = Mutex::default();
        Door::new(kept, Arc::new(ToJudge { bindings, open }))
    }

    /// What stands between the drives and whoever is not the person: the other
    /// modules over the same domains share it.
    #[must_use]
    pub fn its_door(&self) -> &Door {
        &self.door
    }

    /// The module with `door` between its drives and whoever is not the person.
    /// Without one no text can be judged, and no file that can hold a tag is there
    /// for them.
    #[must_use]
    pub fn behind(mut self, door: Door) -> Self {
        self.door = door;
        self
    }

    /// Flush queued puts synchronously on read verbs (still skipping
    /// `on_round()`). Intended strictly for one-shot standalone CLI processes
    /// that hold an exclusive state lock and close the replica upon returning.
    #[must_use]
    pub fn flush_on_read(mut self) -> Self {
        self.flush_on_read = true;
        self
    }

    /// Filter and sanitize write-verb maintenance output (`flushed`,
    /// `flush_error`, `round_error`) through [`Self::door`] even for
    /// local callers (used by standalone `keeper-cli`).
    #[must_use]
    pub fn restrict_maintenance(mut self) -> Self {
        self.restrict_maintenance = true;
        self
    }

    /// The module over the live files `open` holds, which outlive this binding.
    #[must_use]
    pub fn over_live(mut self, open: Arc<LiveRegistry>) -> Self {
        self.live_sessions = open;
        self
    }

    /// The module told which domains are the person's own: in those alone
    /// `files.text` hands out a file's text (D-98).
    #[must_use]
    pub fn owned_by(mut self, own: Own) -> Self {
        self.text_access = Some(Arc::new(move |server, source| {
            if own(server, source) {
                TextAccess::Own
            } else {
                TextAccess::Refused
            }
        }));
        self
    }

    /// The module told which files of each domain `files.text` may read
    /// (D-98, D-103). Only `keeper-cli serve` passes [`TextAccess::GroupInboxOnly`].
    #[must_use]
    pub fn text_access(mut self, policy: TextPolicy) -> Self {
        self.text_access = Some(policy);
        self
    }

    /// The module with keeper's own editor in front of it: its local caller is
    /// the person at keeper's window, and a put it calls `written` is theirs
    /// ([`PutInput::written`]). From anybody else the word counts for nothing.
    #[must_use]
    pub fn editing(mut self) -> Self {
        self.editing = true;
        self
    }

    /// What reads a file's text for the graph's levels, over the same
    /// domains.
    #[must_use]
    pub fn texts(&self) -> Arc<dyn EntryTexts> {
        Arc::new(Texts {
            bindings: Arc::clone(&self.bindings),
        })
    }

    #[must_use]
    pub fn with_evidence(mut self, assemble: Assemble) -> Self {
        self.evidence = Evidence::Desktop(assemble);
        self
    }

    /// Only scoped evidence and reviewed memory proposals, without live view.
    #[must_use]
    pub fn with_node_context(mut self, assemble: Assemble) -> Self {
        self.evidence = Evidence::Node(assemble);
        self
    }
}

/// The sentence a domain this device does not hold is refused with: it
/// never names the domain.
pub const NOT_HELD: &str = "This device holds no such domain.";

fn not_held() -> OpError {
    OpError::new(ErrorCode::NotFound, "not_held", NOT_HELD)
}

fn usage(detail: &str) -> OpError {
    OpError::new(ErrorCode::InvalidArgument, "usage", detail)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

fn replica_code(error: &ReplicaError) -> String {
    match error {
        ReplicaError::Remote { code, .. }
        | ReplicaError::Rejected { code, .. }
        | ReplicaError::Unheard { code, .. } => code.clone(),
        ReplicaError::Client(_) => "client.error".to_owned(),
        ReplicaError::NotSyncing => "client.not_syncing".to_owned(),
        ReplicaError::Closed => "client.closed".to_owned(),
    }
}

/// The code 116.4's verbs printed for `error`.
#[must_use]
pub fn code_of(error: &FilesError) -> String {
    match error {
        FilesError::PathRefused(_) => "path_refused".to_owned(),
        FilesError::NameRefused(_) => "name_refused".to_owned(),
        FilesError::NotFound(_) => "not_found".to_owned(),
        FilesError::NotAFolder(_) => "not_a_folder".to_owned(),
        FilesError::NotAFile(_) => "not_a_file".to_owned(),
        FilesError::Offline(_) => "offline".to_owned(),
        FilesError::Unanswered(_) => "unanswered".to_owned(),
        FilesError::Refused { code, .. } => serde_json::to_value(code)
            .ok()
            .and_then(|code| code.as_str().map(str::to_owned))
            .unwrap_or_else(|| "refused".to_owned()),
        FilesError::Marked(_) => "marked".to_owned(),
        FilesError::Row(_) => "row".to_owned(),
        FilesError::Storage(_) => "storage".to_owned(),
        FilesError::Replica(error) => replica_code(error),
        FilesError::Local(refusal) => serde_json::to_value(refusal)
            .ok()
            .and_then(|value| value["refusal"].as_str().map(str::to_owned))
            .unwrap_or_else(|| "local".to_owned()),
        FilesError::Declined(_) => "declined".to_owned(),
        FilesError::Labelled(_) => "left_out".to_owned(),
        FilesError::Reentrant(_) => "reentrant".to_owned(),
        FilesError::Changed { .. } => "files.changed".to_owned(),
        FilesError::Exists(_) => "files.exists".to_owned(),
        FilesError::NoFileList(_) => "no_file_list".to_owned(),
        FilesError::Private => keeper_private::CODE.to_owned(),
        FilesError::Open(_) => "open".to_owned(),
    }
}

/// `error`'s structured detail, as 116.4's and 119.1's verbs printed it
/// beside its code and sentence: a refusal's detail, a local refusal, a
/// declined release.
fn detail_of(error: &FilesError) -> Option<Value> {
    match error {
        FilesError::Refused {
            detail: Some(detail),
            ..
        } => Some(detail.clone()),
        FilesError::Local(refusal) => Some(json!(refusal)),
        FilesError::Declined(declined) => Some(json!(declined)),
        FilesError::Labelled(path) => Some(json!({"path": path, "reason": "labelled"})),
        FilesError::Changed {
            entry_id,
            revision,
            waiting,
        } => Some(json!({"entry_id": entry_id, "revision": revision, "waiting": waiting})),
        FilesError::Exists(there) => Some(json!({"there": there})),
        FilesError::Open(path) => Some(json!({"path": path})),
        _ => None,
    }
}

/// `error` as 116.4's verbs printed it: `ok: false`, its code, its sentence
/// and, where it has one, its detail.
#[must_use]
pub fn failure_answer(error: &FilesError) -> Value {
    let mut answer = json!({"ok": false, "code": code_of(error), "error": error.to_string()});
    if let Some(detail) = detail_of(error) {
        answer["detail"] = detail;
    }
    answer
}

/// What a caller hears where another part of keeper had the files store for too long.
pub const BUSY_SENTENCE: &str = "keeper was busy with its files; try again";

/// Sanitized error document for maintenance operations (`flush`, `on_round`)
/// that run on the unfiltered store when answering a restricted view.
/// Preserves [`FilesError::Private`] verbatim and replaces all other error
/// messages and details with generic non-identifying text carrying only the
/// stable error code.
#[must_use]
pub fn restricted_maintenance_failure(error: &FilesError) -> Value {
    if matches!(error, FilesError::Private) {
        return failure_answer(error);
    }
    let code = code_of(error);
    let sentence = match error {
        FilesError::Offline(_) => "offline",
        FilesError::Unanswered(_) => "sent; no receipt yet",
        FilesError::Storage(why) if why == crate::local::store::BUSY_STORE => BUSY_SENTENCE,
        FilesError::Storage(_) => "local storage operation failed",
        FilesError::Row(_) => "replica row could not be read",
        FilesError::Marked(_) => "file mark prevented update",
        FilesError::Local(keeper_files_api::local::LocalRefusal::Looking { .. }) => {
            "the drive is still being checked after a stop"
        }
        FilesError::Local(keeper_files_api::local::LocalRefusal::NoFolder { .. }) => {
            "no folder is bound for the drive"
        }
        FilesError::Local(keeper_files_api::local::LocalRefusal::Left { .. }) => {
            keeper_files_api::local::LEFT_SENTENCE
        }
        FilesError::Local(_) => "local files operation refused",
        FilesError::Declined(_) => "release declined by drive mode",
        _ => "files operation failed",
    };
    json!({"ok": false, "code": code, "error": sentence})
}

/// Sanitized error document for a restricted-view command failure.
/// Preserves [`FilesError::Private`] verbatim, strips raw `Storage`, `Row`,
/// and `Marked` error strings that may embed local paths or entry identifiers,
/// and leaves structured command refusals intact for caller filtering.
#[must_use]
pub fn restricted_command_failure(error: &FilesError) -> Value {
    match error {
        FilesError::Private => failure_answer(error),
        FilesError::Storage(_) | FilesError::Row(_) | FilesError::Marked(_) => {
            restricted_maintenance_failure(error)
        }
        _ => failure_answer(error),
    }
}

/// Generic non-identifying sentence for a maintenance error code when
/// sanitizing a serialized maintenance error object at a restricted boundary.
fn restricted_sentence_for_code(code: &str) -> &'static str {
    match code {
        "offline" => "offline",
        "unanswered" => "sent; no receipt yet",
        "storage" => "local storage operation failed",
        "row" => "replica row could not be read",
        "marked" => "file mark prevented update",
        "local" => "local files operation refused",
        "declined" => "release declined by drive mode",
        _ => "files operation failed",
    }
}

/// Sanitize a single maintenance error JSON value (`flush_error`,
/// `round_error`, `flushError`, `roundError`) at a restricted boundary so
/// unverified storage, conflict, or row strings cannot carry hidden filenames
/// or entry identifiers, while preserving explicit `private` refusals
/// verbatim.
fn sanitize_maintenance_error_entry(value: &mut Value) {
    match value {
        Value::Object(map) => {
            let code = map.get("code").and_then(Value::as_str).map(str::to_owned);
            if code.as_deref() == Some(keeper_private::CODE) {
                map.clear();
                map.insert("ok".to_owned(), Value::Bool(false));
                map.insert(
                    "code".to_owned(),
                    Value::String(keeper_private::CODE.to_owned()),
                );
                map.insert(
                    "error".to_owned(),
                    Value::String(keeper_private::SENTENCE.to_owned()),
                );
                return;
            }
            let code = code.unwrap_or_else(|| "storage".to_owned());
            let sentence = restricted_sentence_for_code(&code);
            map.clear();
            map.insert("ok".to_owned(), Value::Bool(false));
            map.insert("code".to_owned(), Value::String(code));
            map.insert("error".to_owned(), Value::String(sentence.to_owned()));
        }
        Value::Array(items) => {
            for item in items {
                sanitize_maintenance_error_entry(item);
            }
        }
        Value::String(_) => {
            *value = Value::String("maintenance operation failed".to_owned());
        }
        _ => {}
    }
}

/// Walk a restricted operation reply and sanitize any attached maintenance
/// error fields (`flush_error`, `round_error`, `flushError`, `roundError`)
/// so background flush or round failures never carry raw filenames or entry
/// identifiers across a restricted boundary.
pub fn sanitize_restricted_maintenance_value(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, val) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "flush_error" | "round_error" | "flushError" | "roundError"
                ) {
                    sanitize_maintenance_error_entry(val);
                } else {
                    sanitize_restricted_maintenance_value(val);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                sanitize_restricted_maintenance_value(item);
            }
        }
        _ => {}
    }
}

/// Sanitize a restricted [`OpError`] returned across a restricted boundary:
/// preserves explicit `private` refusals verbatim and replaces raw `storage`,
/// `row`, and `marked` messages with generic non-identifying sentences.
#[must_use]
pub fn sanitize_restricted_op_error(mut error: OpError) -> OpError {
    if error.reason == keeper_private::CODE {
        error.detail = keeper_private::SENTENCE.to_owned();
        error.data = None;
        return error;
    }
    if matches!(error.reason.as_str(), "storage" | "row" | "marked") {
        error.detail = restricted_sentence_for_code(&error.reason).to_owned();
        error.data = None;
    }
    error
}

/// `error` as an operation's error: its reason is the code 116.4's verbs
/// printed, its detail their sentence, and its data their structured
/// `detail`, so the command line prints the same JSON (123.7).
#[must_use]
pub fn op_error(error: &FilesError) -> OpError {
    let code = match error {
        FilesError::NotFound(_) => ErrorCode::NotFound,
        FilesError::Changed { .. } | FilesError::Exists(_) => ErrorCode::Conflict,
        FilesError::PathRefused(_)
        | FilesError::NameRefused(_)
        | FilesError::NotAFolder(_)
        | FilesError::NotAFile(_) => ErrorCode::InvalidArgument,
        FilesError::Offline(_)
        | FilesError::Unanswered(_)
        | FilesError::Replica(ReplicaError::Unheard { .. } | ReplicaError::NotSyncing) => {
            ErrorCode::Unavailable
        }
        FilesError::Replica(ReplicaError::Remote { code, .. })
            if code == keeper_private::UNREAD || code == keeper_private::BEHIND =>
        {
            ErrorCode::Unavailable
        }
        FilesError::Refused { .. }
        | FilesError::Local(_)
        | FilesError::Declined(_)
        | FilesError::Labelled(_)
        | FilesError::Marked(_)
        | FilesError::NoFileList(_)
        | FilesError::Private
        | FilesError::Open(_)
        | FilesError::Replica(ReplicaError::Remote { .. } | ReplicaError::Rejected { .. }) => {
            ErrorCode::Refused
        }
        FilesError::Row(_)
        | FilesError::Storage(_)
        | FilesError::Reentrant(_)
        | FilesError::Replica(_) => ErrorCode::Internal,
    };
    let detail = match error {
        FilesError::Replica(ReplicaError::Rejected { code, message })
            if code == keeper_private::CODE =>
        {
            message.clone()
        }
        FilesError::Replica(ReplicaError::Remote { code, message, .. })
            if code == keeper_private::BEHIND =>
        {
            message.clone()
        }
        _ => error.to_string(),
    };
    let op = OpError::new(code, code_of(error), detail);
    match detail_of(error) {
        Some(detail) => op.with_data(json!({ "detail": detail })),
        None => op,
    }
}

/// A put's report as 116.4's verbs printed it.
#[must_use]
pub fn put_answer(report: &PutReport) -> Value {
    let mut answer = json!({
        "request_id": report.request_id,
        "entry_id": report.entry_id,
        "content_id": report.content_id,
        "size": report.size,
        "bytes_sent": report.bytes_sent,
        "parts_sent": report.parts_sent,
        "parts_skipped": report.parts_skipped,
    });
    answer["outcome"] = json!(match &report.outcome {
        PutOutcome::Accepted => "accepted",
        PutOutcome::ConflictCopy { .. } => "conflict_copy",
        PutOutcome::Recreated { .. } => "recreated",
        PutOutcome::Queued => "queued",
        PutOutcome::Sent => "sent",
        PutOutcome::Refused { .. } => "refused",
        PutOutcome::Dropped(_) => "dropped",
    });
    if let Some(revision) = &report.revision {
        answer["revision"] = json!(revision);
    }
    match &report.outcome {
        PutOutcome::ConflictCopy { of, entry_id, name } => {
            answer["conflict"] = json!({"of": of, "entry_id": entry_id, "name": name});
        }
        PutOutcome::Recreated { of, entry_id } => {
            answer["recreated"] = json!({"of": of, "entry_id": entry_id});
        }
        PutOutcome::Refused { reason } => {
            answer["refused"] = json!(reason);
        }
        PutOutcome::Dropped(reason) => {
            answer["dropped"] = json!(reason.word());
        }
        PutOutcome::Accepted | PutOutcome::Queued | PutOutcome::Sent => {}
    }
    answer
}

/// A proposal as 116.6's verbs printed it.
#[must_use]
pub fn proposed_answer(proposed: &Proposed) -> Value {
    json!({
        "outcome": "proposed",
        "request_id": proposed.request_id,
        "proposal_id": proposed.detail.proposal_id,
        "proposal_revision": proposed.detail.proposal_revision,
        "proposal_digest": proposed.detail.proposal_digest,
        "operations": proposed.operations,
    })
}

/// Who may decide a proposal: the domain's reviewer role, or the named
/// actors (sorted, once each); one of the two, never both.
///
/// # Errors
/// `INVALID_ARGUMENT` (`usage`) when both or neither are given.
pub fn reviewers(role: bool, actors: &[String]) -> Result<Reviewers, OpError> {
    if role {
        if !actors.is_empty() {
            return Err(usage(
                "pass either --reviewer <actor> or --reviewers-role, not both",
            ));
        }
        return Ok(Reviewers::Role(RoleReviewers {
            role: ReviewerRole::Reviewer,
        }));
    }
    if actors.is_empty() {
        return Err(usage(
            "proposing requires --reviewer <actor> or --reviewers-role",
        ));
    }
    let mut actors = actors.to_vec();
    actors.sort();
    actors.dedup();
    Ok(Reviewers::Actors(actors))
}

/// A drive and a path in it, or an entry by id.
fn target(
    drive: Option<&String>,
    entry: Option<&String>,
    path: Option<&String>,
) -> Result<Target, OpError> {
    match (entry, drive) {
        (Some(entry), None) if path.is_none() => Ok(Target::Entry(entry.clone())),
        (None, Some(drive)) => Ok(Target::Path {
            drive: drive.clone(),
            path: path.cloned().unwrap_or_default(),
        }),
        _ => Err(usage("name --drive <drive> [path], or --entry <id> alone")),
    }
}

/// A wire caller's move or delete names an entry below a drive's root,
/// never the root (the row that is its own parent): a socket tool never
/// moves or deletes a drive.
fn not_a_root(
    files: &Files,
    drive: Option<&String>,
    entry: Option<&String>,
    path: Option<&String>,
) -> Result<(), OpError> {
    let at = target(drive, entry, path)?;
    let named = files.resolve(&at).map_err(|e| op_error(&e))?;
    if named.parent_id == named.id {
        return Err(drive_root_refused());
    }
    Ok(())
}

/// `files.drives`.
///
/// # Errors
/// The drives cannot be read from the replica.
pub fn drives(files: &Files) -> Result<Value, OpError> {
    let drives = files.person_drives().map_err(|e| op_error(&e))?;
    Ok(json!({ "drives": drives }))
}

/// Default entries returned per page by `files.ls` when `limit` is omitted
/// (~550 KiB JSON, safely under the 4 MiB wire frame ceiling).
pub const DEFAULT_WIRE_LS_PAGE_LIMIT: usize = 1_000;

/// Maximum entries permitted in a single `files.ls` page.
const MAX_LS_PAGE_LIMIT: u32 = 2_000;

/// `files.ls`: a folder's entries, or, with no drive or entry named, the
/// domain's read-only roots.
///
/// # Errors
/// A usage error, an invalid cursor or limit, or the folder cannot be listed.
pub fn ls(files: &Files, input: &LsInput) -> Result<Value, OpError> {
    if input.drive.is_none() && input.entry.is_none() {
        if input.path.is_some() {
            return Err(usage("name --drive <drive> [path], or --entry <id> alone"));
        }
        if input.after.is_some() {
            return Err(OpError::invalid_argument(
                "after",
                "cursor is only valid when listing a drive or folder",
            ));
        }
        if let Some(limit) = input.limit {
            if !(1..=MAX_LS_PAGE_LIMIT).contains(&limit) {
                return Err(OpError::invalid_argument(
                    "limit",
                    format!("limit must be between 1 and {MAX_LS_PAGE_LIMIT}"),
                ));
            }
        }
        let writes = input.files_writes.map(|w| match w {
            FilesWritesInput::Shadow => Writes::Shadow,
            FilesWritesInput::Open => Writes::Open,
        });
        let roots = files
            .read_only_root_vms(writes, now_ms())
            .map_err(|e| op_error(&e))?;
        return Ok(json!({ "read_only_roots": roots }));
    }
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let parsed_after = match input.after.as_deref() {
        None => None,
        Some(cursor) => Some(
            crate::tree::parse_cursor(cursor)
                .ok_or_else(|| OpError::invalid_argument("after", "invalid listing cursor"))?,
        ),
    };
    let effective_limit = match input.limit {
        None => DEFAULT_WIRE_LS_PAGE_LIMIT,
        Some(limit) if (1..=MAX_LS_PAGE_LIMIT).contains(&limit) => {
            usize::try_from(limit).unwrap_or(DEFAULT_WIRE_LS_PAGE_LIMIT)
        }
        Some(_) => {
            return Err(OpError::invalid_argument(
                "limit",
                format!("limit must be between 1 and {MAX_LS_PAGE_LIMIT}"),
            ));
        }
    };
    let page = files
        .list_page(
            &at,
            parsed_after
                .as_ref()
                .map(|(fold, id)| (fold.as_str(), id.as_str())),
            Some(effective_limit),
        )
        .map_err(|e| op_error(&e))?;
    let mut out = json!({
        "folder": page.listing.folder,
        "entries": page.listing.entries,
        "collection": page.listing.collection,
    });
    if let Some(next) = page.next {
        out["next"] = json!(next);
    }
    if let Some(total) = page.total {
        out["total"] = json!(total);
    }
    Ok(out)
}

/// `files.get`: the file as this device has it, or one of its versions, into the
/// cache, and a copy to `out`.
///
/// # Errors
/// A usage error, or the file cannot be fetched or copied.
pub fn get(files: &Files, input: &GetInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let (fetched, version) = files
        .get_at(&at, input.revision.as_deref(), &mut |_| {})
        .map_err(|e| op_error(&e))?;
    if let Some(out) = &input.out {
        std::fs::copy(&fetched.file, out)
            .map_err(|e| OpError::new(ErrorCode::Internal, "storage", e.to_string()))?;
    }
    let mut answer = json!({
        "entry": fetched.entry,
        "file": fetched.file,
        "out": input.out,
        "fetched": fetched.fetched,
        "bytes_fetched": fetched.bytes_fetched,
        "grants": fetched.grants,
    });
    if let Some(version) = version {
        answer["version"] = json!(version);
    }
    if let Some(unsent) = &fetched.unsent {
        answer["unsent"] = json!(unsent);
    }
    if let Some(why) = fetched.not_shown {
        answer["not_shown"] = json!(why.word());
    }
    Ok(answer)
}

/// A put's inline bytes (`content`), decoded: base64, at most
/// [`PUT_INLINE_MAX_BYTES`]. The length is checked before decoding, so no
/// more than the bound is ever held.
///
/// # Errors
/// `INVALID_ARGUMENT` naming `content`: not base64, or over the bound.
pub fn inline_bytes(content: &str) -> Result<Vec<u8>, OpError> {
    use base64::Engine as _;
    let over = || {
        OpError::invalid_argument(
            "content",
            format!("at most {PUT_INLINE_MAX_BYTES} bytes travel inline"),
        )
    };
    if content.len() > PUT_INLINE_MAX_BYTES.div_ceil(3) * 4 {
        return Err(over());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(content)
        .map_err(|e| OpError::invalid_argument("content", format!("not base64: {e}")))?;
    if bytes.len() > PUT_INLINE_MAX_BYTES {
        return Err(over());
    }
    Ok(bytes)
}

/// A file proposal made from the wire carries at most
/// [`WIRE_PROPOSAL_INLINE_MAX_BYTES`] inline, checked on its base64 before
/// the domain is opened, so one proposal never fills the device's open
/// wire-proposal bytes (DR-11).
///
/// # Errors
/// `INVALID_ARGUMENT` naming `content`, over the bound.
fn wire_proposal_bound(content: Option<&str>) -> Result<(), OpError> {
    if content.is_some_and(|c| c.len() > WIRE_PROPOSAL_INLINE_MAX_BYTES.div_ceil(3) * 4) {
        return Err(OpError::invalid_argument(
            "content",
            format!(
                "a proposal from the wire carries at most {WIRE_PROPOSAL_INLINE_MAX_BYTES} bytes \
                 inline"
            ),
        ));
    }
    Ok(())
}

/// Inline bytes kept where a queued put finds them ([`Files::stage_bytes`]).
fn stage(files: &Files, bytes: &[u8]) -> Result<PathBuf, OpError> {
    files.stage_bytes(bytes).map_err(|e| op_error(&e))
}

/// Where a put's bytes are read from: its local file (the device's own
/// command line; a wire caller may not name one), or its inline bytes.
fn source_of(
    files: &Files,
    file: Option<&String>,
    content: Option<&String>,
) -> Result<PathBuf, OpError> {
    match (file, content) {
        (Some(file), None) => Ok(PathBuf::from(file)),
        (None, Some(content)) => stage(files, &inline_bytes(content)?),
        _ => Err(usage(
            "name the bytes: --file <path>, or --content <base64>; one of the two",
        )),
    }
}

/// `files.put`: upload then commit (queued while offline), or propose.
///
/// # Errors
/// A usage error, or the put or the proposal fails.
pub fn put(files: &Files, input: &PutInput) -> Result<Value, OpError> {
    put_as(files, input, false)
}

/// [`put`], for a program on the socket when `wire` is set: then it never
/// writes over a file that waits in the inbox.
fn put_as(files: &Files, input: &PutInput, wire: bool) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let made_from = input.expected_content.as_deref();
    let relies = match (input.expected_revision.as_deref(), made_from, input.create) {
        (None, None, false) => Relies::Nothing,
        _ if input.propose => return Err(usage(PROPOSAL_RELIES_ON_NOTHING)),
        (Some(expected), None, false) if input.entry.is_some() => Relies::On(expected),
        (None, Some(content), false) if input.entry.is_some() => Relies::Bytes(content),
        (None, None, true) if input.entry.is_none() => Relies::Free,
        (Some(_), None, false) => return Err(usage("expected_revision goes with entry")),
        (None, Some(_), false) => return Err(usage("expected_content goes with entry")),
        (None, None, true) => return Err(usage("create goes with drive and path")),
        _ => {
            return Err(usage(
                "give one of expected_revision, expected_content and create",
            ))
        }
    };
    let file = source_of(files, input.file.as_ref(), input.content.as_ref())?;
    if input.propose {
        let reviewers = reviewers(input.reviewers_role, &input.reviewers)?;
        let change = Change::Put { file, target: at };
        let proposed = files
            .propose(
                &change,
                &reviewers,
                input.expires_at_ms,
                input.change_set.as_deref(),
            )
            .map_err(|e| op_error(&e))?;
        return Ok(proposed_answer(&proposed));
    }
    let report = if wire {
        files
            .put_relying(&file, &at, relies, (false, true), &mut |_| {})
            .map_err(|e| op_error(&e))?
            .ok_or_else(|| {
                OpError::new(
                    ErrorCode::Conflict,
                    "waits_in_inbox",
                    "a file waits there in the inbox by now, which only the person replaces",
                )
            })?
    } else {
        files
            .put_relying(&file, &at, relies, (input.written, false), &mut |_| {})
            .map_err(|e| op_error(&e))?
            .ok_or_else(|| usage("the put was not made"))?
    };
    Ok(put_answer(&report))
}

/// `files.mkdir`: one empty folder at a drive-relative path
/// ([`Files::make_folder_at`], the pane's New folder's own step); a folder
/// already there is the answer, `already_exists`.
///
/// # Errors
/// The path or name refused, the parent missing or a file, a file holding
/// the name, the server not reached or its refusal.
pub fn mkdir(files: &Files, input: &MkdirInput) -> Result<Value, OpError> {
    let made = files
        .make_folder_at(&input.drive, &input.path)
        .map_err(|e| op_error(&e))?;
    Ok(json!({
        "outcome": if made.created { "created" } else { "already_exists" },
        "id": made.id,
        "path": made.path,
    }))
}

/// Why a command line hears that the start of a removal is no operation.
pub const NOT_BY_A_COMMAND: &str =
    "old versions are removed from keeper's own window, by the drive's owner, and nowhere else";

/// There is no such operation: also said of the one that is for the person at
/// keeper's own window alone, in the words an unknown id gets (D-97).
fn unknown_operation(id: &str) -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_operation", id)
}

/// One operation's own answer, by id, over an opened [`Files`]. A command line
/// asks here, which an agent may run, so it never starts a removal.
///
/// # Errors
/// `input` is not the operation's, the id is not the module's, or the
/// operation fails.
pub fn answer(files: &Files, id: &str, input: Value) -> Result<Value, OpError> {
    fn read<T: serde::de::DeserializeOwned>(input: Value) -> Result<T, OpError> {
        serde_json::from_value(input).map_err(|e| usage(&e.to_string()))
    }
    // The local caller already opened the domain that dispatch would select.
    let at = |target: &DomainTarget| {
        target.server == files.at().server && target.domain == files.at().domain
    };
    match id {
        "files.memory_inspect" => memory::input::<InspectInput>(input)
            .filter(|i| at(&i.target))
            .and_then(|i| memory::inspect(files, &i))
            .ok_or_else(context_unavailable),
        "files.memory_review" => memory::input::<ReviewInput>(input)
            .filter(|i| at(&i.target))
            .and_then(|i| memory::review(files, &i))
            .ok_or_else(context_unavailable),
        "files.context_read" => context_read(files, &read(input)?).ok_or_else(context_unavailable),
        "files.context_check" => {
            context_check(files, &read(input)?).ok_or_else(context_unavailable)
        }
        "files.drives" => read::<DrivesInput>(input).and_then(|_| drives(files)),
        "files.ls" => ls(files, &read(input)?),
        "files.get" => get(files, &read(input)?),
        // Whose the domain is, only a composition says.
        "files.text" => text::text(files, &read(input)?, TextAccess::Refused),
        "files.put" => put(files, &read(input)?),
        "files.propose" => review::propose(files, &read(input)?),
        "files.hand_in" => Err(hand_in::elsewhere()),
        "files.move" => review::move_entry(files, &read(input)?),
        "files.delete" => review::delete_entry(files, &read(input)?),
        "files.mkdir" => mkdir(files, &read(input)?),
        "files.history" => review::history(files, &read(input)?),
        "files.versions" => versions::versions(files, &read(input)?),
        "files.compare" => versions::compare(files, &read(input)?),
        "files.restore" => versions::restore(files, &read(input)?),
        "files.old_versions" => versions::old_versions(files, &read(input)?),
        "files.start_removal" => Err(OpError {
            detail: NOT_BY_A_COMMAND.to_owned(),
            ..unknown_operation(id)
        }),
        "files.copy" => versions::copy(files, &read(input)?),
        "files.proposals" => review::proposals(files, &read(input)?),
        "files.proposal" => review::proposal(files, &read(input)?),
        "files.unreviewed" => review::unreviewed(files, &read(input)?),
        "files.preview_reversal" => review::preview_reversal(files, &read(input)?),
        "files.decide" => review::decide(files, &read(input)?),
        "files.acknowledge" => review::acknowledge(files, &read(input)?),
        "files.reverse" => review::reverse(files, &read(input)?),
        _ => Err(OpError::new(
            ErrorCode::NotFound,
            "unknown_operation",
            format!("{id} is not an operation of the files module"),
        )),
    }
}

/// `verb`'s answer beside what every files answer carries: first the queue
/// is committed (`flushed`, or `flush_error`), then the round runs
/// (`round_error`, where it failed), as 116.4's verbs did.
///
/// # Errors
/// `verb`'s own error; the queue's and the round's are part of the answer.
pub fn call(
    files: &Files,
    verb: impl FnOnce(&Files) -> Result<Value, OpError>,
) -> Result<Value, OpError> {
    // A log that goes with them is told to nobody (D-94).
    let logs: HashSet<String> = files
        .pending()
        .unwrap_or_default()
        .into_iter()
        .filter(|put| is_for_logs(&put.drive))
        .map(|put| put.request_id)
        .collect();
    let (flushed, flush_error) = match files.flush() {
        Ok(reports) => {
            let told = reports
                .iter()
                .filter(|report| !logs.contains(&report.waited_as));
            (told.map(put_answer).collect::<Vec<_>>(), None)
        }
        Err(e) => (Vec::new(), Some(failure_answer(&e))),
    };
    let at = json!(files.at());
    let round = files.on_round_after_flush();
    let mut answer = verb(files)?;
    answer["at"] = at;
    answer["flushed"] = json!(flushed);
    if let Some(flush_error) = flush_error {
        answer["flush_error"] = flush_error;
    }
    // What it did is about files nobody asked for here, and a number tells of them, too.
    if let Err(error) = round {
        answer["round_error"] = failure_answer(&error);
    }
    Ok(answer)
}

/// Restricted counterpart of [`call`] for wire callers and restricted CLI
/// compositions: runs maintenance (`flush`, `on_round_after_flush`) and `verb`
/// on the full `maintenance` handle while filtering `flushed` through `view`
/// and sanitizing any `flush_error`, `round_error`, or unverified command
/// error.
fn call_restricted(
    maintenance: &Files,
    view: &Files,
    verb: impl FnOnce(&Files) -> Result<Value, OpError>,
) -> Result<Value, OpError> {
    // A log that goes with them is told to nobody (D-94), and a restricted
    // view sees only puts its replica lets out.
    read_what_waits(maintenance, view);
    let visible_ids: HashSet<String> = view
        .pending()
        .unwrap_or_default()
        .into_iter()
        .filter(|put| !is_for_logs(&put.drive))
        .map(|put| put.request_id)
        .collect();
    let (flushed, flush_error) = match maintenance.flush() {
        Ok(reports) => (told_of(maintenance, view, &reports, &visible_ids), None),
        Err(e) => (Vec::new(), Some(restricted_maintenance_failure(&e))),
    };
    let at = json!(view.at());
    let round = maintenance.on_round_after_flush();
    let mut answer = verb(maintenance).map_err(sanitize_restricted_op_error)?;
    answer["at"] = at;
    answer["flushed"] = json!(flushed);
    if let Some(flush_error) = flush_error {
        answer["flush_error"] = flush_error;
    }
    // What it did is about files nobody asked for here, and a number tells of them, too.
    if let Err(error) = round {
        answer["round_error"] = restricted_maintenance_failure(&error);
    }
    Ok(answer)
}

/// Where another device changed a file whose save waits here, nobody may have read its new text
/// yet, and the door of `view` would leave that save out, and so what becomes of it: the texts
/// are read for a moment. What cannot be read now stays left out.
pub fn read_what_waits(maintenance: &Files, view: &Files) {
    let Some(door) = &view.door else { return };
    let waits = maintenance.pending().unwrap_or_default();
    if waits.is_empty() {
        return;
    }
    let files: Vec<Value> = waits
        .iter()
        .map(|put| json!([put.entry_id(), put.conflict_of]))
        .collect();
    let waits = json!({ "flushed": files });
    if let Err(error) = door.read_sent(&maintenance.at.server, &maintenance.source, &waits) {
        tracing::debug!(%error, "files: what waits could not be read for the door");
    }
}

/// What `view` hears of `reports`: of the puts it could see wait (`visible`, by the request they
/// waited under), and through a door only what that lets out. Nobody has read yet what was just
/// sent, a conflict copy above all: it is read for a moment first.
fn told_of(
    maintenance: &Files,
    view: &Files,
    reports: &[PutReport],
    visible: &HashSet<String>,
) -> Vec<Value> {
    let reports = reports.iter();
    let mut told: Vec<Value> = reports
        .filter(|report| visible.contains(&report.waited_as))
        .map(put_answer)
        .collect();
    if !view.lesser || told.is_empty() {
        return told;
    }
    if let Some(door) = &view.door {
        let sent = json!({ "flushed": told });
        if door
            .read_sent(&maintenance.at.server, &maintenance.source, &sent)
            .is_err()
        {
            return Vec::new();
        }
    }
    told.retain(|answer| view.source.replica.lets_out(answer).unwrap_or(false));
    told
}

/// Fast read wrapper for read-only verbs: never flushes pending puts and never
/// runs `files.on_round()` (both are owned by the background round/write-back
/// loops, write verbs, and `blocking_read`'s non-blocking background flush),
/// so a read never blocks behind an active upload or takes over uploading
/// queued files.
///
/// # Errors
/// `verb`'s own error.
pub fn call_read(
    files: &Files,
    verb: impl FnOnce(&Files) -> Result<Value, OpError>,
) -> Result<Value, OpError> {
    let at = json!(files.at());
    let mut answer = verb(files)?;
    answer["at"] = at;
    answer["flushed"] = json!([]);
    Ok(answer)
}

/// Synchronous-flush variant of [`call_read`] for one-shot standalone CLI
/// processes ([`FilesModule::flush_on_read`]): flushes pending puts and/or
/// pending mark-cleanup obligations on the full `maintenance` handle while
/// reading and filtering reported flushes through `view`, still skipping
/// `on_round()`.
fn call_read_flushing(
    maintenance: &Files,
    view: &Files,
    verb: impl FnOnce(&Files) -> Result<Value, OpError>,
) -> Result<Value, OpError> {
    let (flushed, flush_error) = match (maintenance.pending(), maintenance.has_mark_cleanups()) {
        (Ok(pending), Ok(false)) if pending.is_empty() => (Vec::new(), None),
        (Ok(pending), _) => {
            // A log that goes with them is told to nobody (D-94), and a
            // restricted view sees only puts its replica lets out.
            let visible_ids: HashSet<String> = if view.lesser {
                read_what_waits(maintenance, view);
                view.pending()
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|put| !is_for_logs(&put.drive))
                    .map(|put| put.request_id)
                    .collect()
            } else {
                pending
                    .into_iter()
                    .filter(|put| !is_for_logs(&put.drive))
                    .map(|put| put.request_id)
                    .collect()
            };
            match maintenance.flush() {
                Ok(reports) => (told_of(maintenance, view, &reports, &visible_ids), None),
                Err(e) => {
                    let error = if view.lesser {
                        restricted_maintenance_failure(&e)
                    } else {
                        failure_answer(&e)
                    };
                    (Vec::new(), Some(error))
                }
            }
        }
        (Err(e), has_cleanups) => {
            if matches!(
                &e,
                FilesError::Replica(ReplicaError::Remote { code, .. })
                    if code == keeper_private::BEHIND
            ) {
                return Err(op_error(&e));
            }
            if !matches!(has_cleanups, Ok(false)) {
                let _ = maintenance.flush();
            }
            let error = if view.lesser {
                restricted_maintenance_failure(&e)
            } else {
                failure_answer(&e)
            };
            (Vec::new(), Some(error))
        }
    };
    let at = json!(view.at());
    let mut answer = verb(view)?;
    answer["at"] = at;
    answer["flushed"] = json!(flushed);
    if let Some(flush_error) = flush_error {
        answer["flush_error"] = flush_error;
    }
    Ok(answer)
}

/// The binding of the asked domain.
fn chosen<'a>(
    bindings: &'a [FilesBinding],
    target: &DomainTarget,
) -> Result<&'a FilesBinding, OpError> {
    bindings
        .iter()
        .find(|b| b.server == target.server && b.domain == target.domain)
        .ok_or_else(not_held)
}

/// Who a drive is opened for: the person, or anybody else, who reads it through
/// the door. A change is made as the person's own: the dispatcher made it a
/// proposal where it touches something private.
#[derive(Clone)]
struct For(Option<Door>);

impl For {
    fn reading(door: &Door, caller: &Caller) -> Self {
        Self((!caller.is_local()).then(|| door.clone()))
    }

    fn maintenance(door: &Door, caller: &Caller, restrict_maintenance: bool) -> Self {
        Self((restrict_maintenance || !caller.is_local()).then(|| door.clone()))
    }

    /// Prepare `asked` against the full `files`, returning a restricted view
    /// through the door (when the caller is not local) plus any unread folder
    /// count while keeping `files` intact for maintenance work such as flushing
    /// queued puts.
    fn prepare(
        &self,
        files: &Files,
        asked: &Asked,
    ) -> Result<(Option<Files>, Option<u32>), OpError> {
        let Some(door) = &self.0 else {
            return Ok((None, None));
        };
        let mut unread = None;
        match asked {
            Asked::Nothing => {}
            Asked::Folder(at) => {
                let raw = files.source.clone();
                let behind = files.view_behind(door);
                let folder = match behind.resolve(at) {
                    Ok(entry) if entry.kind == Kind::Dir => Some(entry),
                    Err(FilesError::Replica(error)) if matches!(&error, ReplicaError::Remote { code, .. } if code == keeper_private::BEHIND) =>
                    {
                        return Err(op_error(&FilesError::Replica(error)));
                    }
                    _ => None,
                };
                if let Some(folder) = folder {
                    let server = &behind.at().server;
                    match door.unread_in(server, &raw, Some(&folder.id)) {
                        Ok(count) if count > 0 => {
                            unread = Some(u32::try_from(count).unwrap_or(u32::MAX));
                        }
                        Err(error) if matches!(&error, ReplicaError::Remote { code, .. } if code == keeper_private::BEHIND) =>
                        {
                            return Err(op_error(&FilesError::Replica(error)));
                        }
                        _ => {}
                    }
                }
                return Ok((Some(behind), unread));
            }
            Asked::Versions(pairs) => {
                for (at, first) in pairs {
                    admit_historical_revisions(files, door, at, first)?;
                }
            }
        }
        Ok((Some(files.view_behind(door)), unread))
    }

    /// `files`, read first where `asked` is about one of its folders or files that
    /// nobody has read yet, and how many of the folder stay unread. Refuses with
    /// the uniform `private` error when an explicitly requested historical
    /// revision exists and is private or unreadable.
    fn open(&self, files: Files, asked: &Asked) -> Result<(Files, Option<u32>), OpError> {
        let (view, unread) = self.prepare(&files, asked)?;
        Ok((view.unwrap_or(files), unread))
    }
}

/// What a caller asks about that may have to be read before it can be told.
enum Asked {
    Nothing,
    Folder(Target),
    /// One or more `(target, requested_revisions)` pairs whose versions are
    /// admitted independently.
    Versions(Vec<(Target, Vec<String>)>),
}

/// Uniform `private` refusal for files/versions.
fn private_refusal() -> OpError {
    OpError::new(
        ErrorCode::Refused,
        keeper_private::CODE,
        keeper_private::SENTENCE,
    )
}

/// Judge a few versions of the file `at` (requested `first` revisions first),
/// and refuse with the uniform `private` error if any explicitly requested
/// revision in `first` exists in the file's history and is private or
/// unreadable under any taggable filename its content held.
fn admit_historical_revisions(
    files: &Files,
    door: &Door,
    at: &Target,
    first: &[String],
) -> Result<(), OpError> {
    door.ensure_settled(&files.at().server, &files.source)
        .map_err(|error| op_error(&FilesError::Replica(error)))?;
    let entry = match files.file_ever(at) {
        Ok(entry) => entry,
        Err(error) => {
            if matches!(
                &error,
                FilesError::Replica(ReplicaError::Remote { code, .. })
                    if code == keeper_private::BEHIND
            ) {
                return Err(op_error(&error));
            }
            tracing::debug!(code = %code_of(&error), "files: older versions were not read");
            return Ok(());
        }
    };
    let history = match files.versions_and_revisions(&entry, first) {
        Ok(found) => found,
        Err(error) => {
            if matches!(
                &error,
                FilesError::Replica(ReplicaError::Remote { code, .. })
                    if code == keeper_private::BEHIND
            ) {
                return Err(op_error(&error));
            }
            tracing::debug!(code = %code_of(&error), "files: older versions were not read");
            if !first.is_empty() {
                return Err(op_error(&error));
            }
            return Ok(());
        }
    };
    let domain_at = files.at();
    // Judge explicitly requested revisions first (using the widest taggable
    // size bound among the filenames each revision's content held).
    for item in &history.matched {
        let Some(size) = item.version.size else {
            continue;
        };
        if let Some(name) = item
            .names
            .iter()
            .map(String::as_str)
            .filter(|name| keeper_private::can_hold_a_tag(name))
            .max_by_key(|name| keeper_private::max_bytes_for(name))
        {
            door.read_versions(
                &domain_at.server,
                &domain_at.domain,
                &entry.id,
                name,
                &[(item.version.content_id.clone(), size)],
            );
        }
    }
    // For listings without explicit revisions, warm taggable versions using
    // their own historical filenames.
    if first.is_empty() {
        let mut by_name: std::collections::BTreeMap<&str, Vec<(String, u64)>> =
            std::collections::BTreeMap::new();
        for (version, names) in &history.versions {
            let Some(size) = version.size else {
                continue;
            };
            if let Some(name) = names
                .iter()
                .map(String::as_str)
                .filter(|name| keeper_private::can_hold_a_tag(name))
                .max_by_key(|name| keeper_private::max_bytes_for(name))
            {
                by_name
                    .entry(name)
                    .or_default()
                    .push((version.content_id.clone(), size));
            }
        }
        for (name, to_read) in by_name {
            door.read_versions(
                &domain_at.server,
                &domain_at.domain,
                &entry.id,
                name,
                &to_read,
            );
        }
    }
    for item in &history.matched {
        let taggable_names: Vec<&str> = item
            .names
            .iter()
            .map(String::as_str)
            .filter(|name| keeper_private::can_hold_a_tag(name))
            .collect();
        let blocked = if !taggable_names.is_empty() {
            taggable_names.iter().any(|name| {
                !door.is_content_open(name, &item.version.content_id, item.version.size)
            })
        } else {
            door.is_content_known_private(&item.version.content_id)
        };
        if blocked {
            return Err(private_refusal());
        }
    }
    Ok(())
}

/// The versions `input`'s file has, those of `first` first; nothing where it names
/// none.
fn versions_asked(
    (drive, entry, path): (Option<&String>, Option<&String>, Option<&String>),
    first: impl IntoIterator<Item = String>,
) -> Asked {
    target(drive, entry, path).map_or(Asked::Nothing, |at| {
        Asked::Versions(vec![(at, first.into_iter().collect())])
    })
}

/// Open the asked domain and run `verb` on it, off the async workers: the
/// replica's commands and the transfer block. No caller of an operation reads the
/// devices' logs (D-94).
async fn opened<F>(
    bindings: &Arc<Vec<FilesBinding>>,
    target: DomainTarget,
    whom: For,
    verb: F,
) -> Result<Value, OpError>
where
    F: FnOnce(&Files) -> Result<Value, OpError> + Send + 'static,
{
    opened_asked(bindings, target, whom, Asked::Nothing, verb).await
}

async fn opened_asked<F>(
    bindings: &Arc<Vec<FilesBinding>>,
    target: DomainTarget,
    whom: For,
    asked: Asked,
    verb: F,
) -> Result<Value, OpError>
where
    F: FnOnce(&Files) -> Result<Value, OpError> + Send + 'static,
{
    let bindings = Arc::clone(bindings);
    tokio::task::spawn_blocking(move || {
        let binding = chosen(&bindings, &target)?;
        let files = (binding.open)()
            .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence))?
            .without_logs();
        let (files, _) = whom.open(files, &asked)?;
        verb(&files)
    })
    .await
    .map_err(|e| OpError::new(ErrorCode::Internal, "client.error", e.to_string()))?
}

/// [`opened`], `verb` run through [`call`] (or [`call_restricted`] when
/// `whom` carries a door).
async fn blocking<F>(
    bindings: &Arc<Vec<FilesBinding>>,
    target: DomainTarget,
    run_round: bool,
    whom: For,
    verb: F,
) -> Result<Value, OpError>
where
    F: FnOnce(&Files) -> Result<Value, OpError> + Send + 'static,
{
    let bindings = Arc::clone(bindings);
    tokio::task::spawn_blocking(move || {
        let binding = chosen(&bindings, &target)?;
        let raw = (binding.open)()
            .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence))?
            .without_logs();
        if !run_round {
            // A read on a node must not flush puts left by a previous writer.
            let mut answer = match &whom.0 {
                Some(_) => verb(&raw).map_err(sanitize_restricted_op_error)?,
                None => verb(&raw)?,
            };
            answer["at"] = json!(raw.at());
            answer["flushed"] = json!([]);
            return Ok(answer);
        }
        match &whom.0 {
            Some(door) => {
                let view = raw.view_behind(door);
                call_restricted(&raw, &view, verb)
            }
            None => call(&raw, verb),
        }
    })
    .await
    .map_err(|e| OpError::new(ErrorCode::Internal, "client.error", e.to_string()))?
}

/// [`opened`], `verb` run through [`call_read`] (no synchronous flush, no
/// `on_round`). When `run_round && flush_on_read` (standalone one-shot CLI),
/// flushes synchronously via `call_read_flushing`. Otherwise, when `run_round`
/// is true and puts wait in an uncontended queue on a connected replica, starts
/// at most one non-blocking background flush so queued puts still drain in
/// processes without a `Drives` loop.
async fn blocking_read<F>(
    bindings: &Arc<Vec<FilesBinding>>,
    target: DomainTarget,
    run_round: bool,
    flush_on_read: bool,
    (whom, asked): (For, Asked),
    verb: F,
) -> Result<Value, OpError>
where
    F: FnOnce(&Files) -> Result<Value, OpError> + Send + 'static,
{
    let bindings = Arc::clone(bindings);
    let (answer, bg_flush) = tokio::task::spawn_blocking(move || {
        let binding = chosen(&bindings, &target)?;
        let raw = (binding.open)()
            .map_err(|sentence| OpError::new(ErrorCode::Unavailable, "not_open", sentence))?
            .without_logs();
        let (view, unread) = whom.prepare(&raw, &asked)?;
        let reader = view.as_ref().unwrap_or(&raw);
        let verb = move |files: &Files| {
            let mut answer = verb(files)?;
            if let Some(unread) = unread {
                answer["unread"] = json!(unread);
            }
            Ok::<Value, OpError>(answer)
        };
        if run_round && flush_on_read {
            return Ok::<_, OpError>((call_read_flushing(&raw, reader, verb)?, None));
        }
        let answer = call_read(reader, verb)?;
        let bg = run_round
            .then(|| raw.claim_background_flush())
            .flatten()
            .map(|guard| (raw, guard));
        Ok::<_, OpError>((answer, bg))
    })
    .await
    .map_err(|e| OpError::new(ErrorCode::Internal, "client.error", e.to_string()))??;
    if let Some((files, guard)) = bg_flush {
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            if let Err(error) = files.flush_if_idle() {
                tracing::debug!(code = %code_of(&error), "files: background queue flush after read did not finish");
            }
        });
    }
    Ok(answer)
}

fn context_unavailable() -> OpError {
    OpError::new(ErrorCode::Unavailable, "unavailable", "Context unavailable")
}

// Context queries require exactly one live row, without a flush, round or cache lookup.
fn context_row(files: &Files, operation: &str, params: Value) -> Option<Value> {
    let rows = files.source.replica.remote_query(operation, params).ok()?;
    let [row]: [_; 1] = rows.try_into().ok()?;
    Some(Value::Object(row))
}

fn context_read(files: &Files, input: &ContextReadInput) -> Option<Value> {
    let row = context_row(
        files,
        "files.context_read",
        json!({
            "version": 1, "execution_id": input.execution_id, "entry_id": input.entry_id
        }),
    )?;
    let answer: ContextReadAnswer = serde_json::from_value(row).ok()?;
    if !answer.matches(input) {
        return None;
    }
    serde_json::to_value(answer).ok()
}

// The second decision is metadata only.
fn context_check(files: &Files, input: &ContextCheckInput) -> Option<Value> {
    let row = context_row(
        files,
        "files.context_check",
        json!({
            "version": 1, "execution_id": input.execution_id, "entry_id": input.entry_id,
            "revision": input.revision, "content_id": input.content_id
        }),
    )?;
    ContextCheckAnswer::positive(&row).then_some(row)
}

fn context_release(files: &Files, input: &ReleaseInput) -> Option<Value> {
    if !is_digest(&input.revision) {
        return None;
    }
    let answer = context_row(
        files,
        "context.evidence_check",
        json!({
            "version":1,"execution_id":input.execution_id,"revision":input.revision
        }),
    )?;
    ContextCheckAnswer::positive(&answer).then_some(answer)
}

fn context_evidence(files: &Files, input: &EvidenceInput, assemble: Assemble) -> Option<Value> {
    if !input.request.valid() {
        return None;
    }
    // Questions, handles and budgets remain local to the device.
    let row = context_row(
        files,
        "context.evidence_snapshot",
        json!({
            "version":1,"execution_id":input.execution_id
        }),
    )?;
    let answer = assemble(
        &input.target.domain,
        &input.execution_id,
        &input.request,
        row,
    )?;
    let check = ReleaseInput {
        target: input.target.clone(),
        execution_id: input.execution_id.clone(),
        revision: answer.revision.clone(),
    };
    let prepared = serde_json::to_value(answer).ok()?;
    context_release(files, &check)?;
    Some(prepared)
}

impl Module for FilesModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: match self.evidence {
                Evidence::Off => OPERATIONS,
                Evidence::Node(_) => keeper_files_api::catalogue::with_node_context(),
                Evidence::Desktop(_) => keeper_files_api::catalogue::with_evidence(),
            },
            contributions: &CONTRIBUTIONS,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let run_round = !matches!(self.evidence, Evidence::Node(_));
        let flush_on_read = self.flush_on_read;
        let restrict_maintenance = self.restrict_maintenance;
        /// Bind `$id` as `$method` (its class's facade): open the asked
        /// domain and run `$verb` on the decoded input through [`call`] (or
        /// [`call_restricted`] for wire callers / restricted CLI compositions).
        macro_rules! bind {
            ($method:ident, $witness:ty, $id:literal, $input:ty, $verb:path) => {{
                let held = Arc::clone(&self.bindings);
                let door = self.door.clone();
                bindings.$method($id, move |ctx: CallContext<$witness>, input: $input| {
                    let held = Arc::clone(&held);
                    let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                    async move {
                        let target = input.target.clone();
                        blocking(&held, target, run_round, whom, move |files| {
                            $verb(files, &input)
                        })
                        .await
                    }
                });
            }};
        }
        /// Bind read verb `$id`: open the asked domain and run `$verb` through
        /// [`call_read`] without triggering `on_round()`.
        macro_rules! bind_read {
            ($id:literal, $input:ty, $verb:path) => {{
                bind_read!($id, $input, $verb, |_input| Asked::Nothing);
            }};
            ($id:literal, $input:ty, $verb:path, |$asks:ident| $asked:expr) => {{
                let held = Arc::clone(&self.bindings);
                let door = self.door.clone();
                bindings.read($id, move |context: CallContext<Read>, input: $input| {
                    let held = Arc::clone(&held);
                    let whom = For::reading(&door, context.caller());
                    async move {
                        let target = input.target.clone();
                        let asked = {
                            let $asks = &input;
                            $asked
                        };
                        let whom = (whom, asked);
                        blocking_read(
                            &held,
                            target,
                            run_round,
                            flush_on_read,
                            whom,
                            move |files| $verb(files, &input),
                        )
                        .await
                    }
                });
            }};
        }
        // No context decision may pass through the flush/round wrapper.
        macro_rules! bind_context {
            ($id:literal, $input:ty, $query:expr) => {{
                bind_context!(read, $id, $input, $query, Some);
            }};
            ($method:ident, $id:literal, $input:ty, $query:expr, $decode:expr $(, $caller:pat)?) => {{
                let query = $query;
                let held = Arc::clone(&self.bindings);
                let door = self.door.clone();
                bindings.$method($id, move |_context, raw| {
                    let held = Arc::clone(&held);
                    let whom = For::reading(&door, _context.caller());
                    async move {
                        $(if !matches!(_context.caller(), $caller) {
                            return Err(context_unavailable());
                        })?
                        tokio::task::spawn_blocking(move || {
                            let input: $input = $decode(raw).ok_or_else(context_unavailable)?;
                            let binding =
                                chosen(&held, &input.target).map_err(|_| context_unavailable())?;
                            let files = (binding.open)().map_err(|_| context_unavailable())?;
                            let gated = whom.0.is_some();
                            let (files, _) = match whom.open(files, &Asked::Nothing) {
                                Ok(opened) => opened,
                                Err(err) if err.reason == keeper_private::BEHIND => return Err(err),
                                Err(_) => return Err(context_unavailable()),
                            };
                            if gated && files.source.replica.arrears().behind {
                                return Err(OpError::new(
                                    ErrorCode::Unavailable,
                                    keeper_private::BEHIND,
                                    keeper_private::BEHIND_SENTENCE,
                                ));
                            }
                            match query(&files, &input) {
                                Some(value) => Ok(value),
                                None if gated && files.source.replica.arrears().behind => {
                                    Err(OpError::new(
                                        ErrorCode::Unavailable,
                                        keeper_private::BEHIND,
                                        keeper_private::BEHIND_SENTENCE,
                                    ))
                                }
                                None => Err(context_unavailable()),
                            }
                        })
                        .await
                        .map_err(|_| context_unavailable())?
                    }
                });
            }};
        }
        if let Evidence::Desktop(_) = self.evidence {
            // Keep the ephemeral highlight proposal on the restricted MCP
            // route. Neither a local call nor another door can submit it.
            use keeper_runtime_api::{Caller, Door};
            bind_context!(
                read,
                "files.view_selection",
                SelectionInput,
                live_view::selection,
                live_view::input,
                Caller::Wire { door: Door::Mcp }
            );
            bind_context!(
                write,
                "files.view_present",
                PresentInput,
                live_view::present,
                live_view::input,
                Caller::Wire { door: Door::Mcp }
            );
        }
        if let Evidence::Node(assemble) | Evidence::Desktop(assemble) = self.evidence {
            bind_context!(
                "files.context_evidence",
                EvidenceInput,
                move |files: &Files, input: &EvidenceInput| context_evidence(
                    files, input, assemble
                )
            );
            bind_context!("files.context_release", ReleaseInput, context_release);
            bind_context!(
                write,
                "files.memory_propose",
                MemoryProposeInput,
                memory::propose,
                memory::input
            );
        }
        bind_context!(
            secret,
            "files.memory_inspect",
            InspectInput,
            memory::inspect,
            memory::input
        );
        bind_context!(
            decide,
            "files.memory_review",
            ReviewInput,
            memory::review,
            memory::input
        );
        bind_context!("files.context_read", ContextReadInput, context_read);
        bind_context!("files.context_check", ContextCheckInput, context_check);
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.read(
            "files.drives",
            move |context: CallContext<Read>, input: DrivesInput| {
                let held = Arc::clone(&held);
                let whom = (For::reading(&door, context.caller()), Asked::Nothing);
                async move {
                    blocking_read(&held, input.target, run_round, flush_on_read, whom, drives).await
                }
            },
        );
        bind_read!("files.ls", LsInput, ls, |input| {
            let at = (
                input.drive.as_ref(),
                input.entry.as_ref(),
                input.path.as_ref(),
            );
            target(at.0, at.1, at.2).map_or(Asked::Nothing, Asked::Folder)
        });
        bind_read!("files.get", GetInput, get, |input| {
            let at = (
                input.drive.as_ref(),
                input.entry.as_ref(),
                input.path.as_ref(),
            );
            match &input.revision {
                Some(revision) => versions_asked(at, [revision.clone()]),
                None => Asked::Nothing,
            }
        });
        // A page of a text sends nothing that waits and runs no round.
        let (held, text_access) = (Arc::clone(&self.bindings), self.text_access.clone());
        let door = self.door.clone();
        bindings.read(
            "files.text",
            move |context: CallContext<Read>, input: TextInput| {
                let (held, text_access) = (Arc::clone(&held), text_access.clone());
                let whom = For::reading(&door, context.caller());
                async move {
                    opened(&held, input.target.clone(), whom, move |files| {
                        let access = text_access.map_or(TextAccess::Refused, |policy| {
                            policy(&files.at().server, &files.source)
                        });
                        text::text(files, &input, access)
                    })
                    .await
                }
            },
        );
        bind_read!("files.history", HistoryInput, review::history, |input| {
            versions_asked((None, input.entity.as_ref(), None), [])
        });
        bind_read!(
            "files.versions",
            VersionsInput,
            versions::versions,
            |input| {
                let at = (
                    input.drive.as_ref(),
                    input.entry.as_ref(),
                    input.path.as_ref(),
                );
                versions_asked(at, [])
            }
        );
        bind_read!("files.compare", CompareInput, versions::compare, |input| {
            let at = (
                input.drive.as_ref(),
                input.entry.as_ref(),
                input.path.as_ref(),
            );
            match &input.to_entry {
                None => versions_asked(at, [input.from.clone(), input.to.clone()]),
                Some(other) => {
                    let mut pairs = Vec::new();
                    if let Ok(from_at) = target(at.0, at.1, at.2) {
                        pairs.push((from_at, vec![input.from.clone()]));
                    }
                    pairs.push((Target::Entry(other.clone()), vec![input.to.clone()]));
                    Asked::Versions(pairs)
                }
            }
        });
        // A wire caller may not directly restore a private or unreadable
        // historical revision of a currently open file; both `files.restore`
        // and `files.copy` read history through `Door` for non-local callers.
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.restore",
            move |ctx: CallContext<Write>, input: RestoreInput| {
                let (held, door) = (Arc::clone(&held), door.clone());
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                async move {
                    let dom = input.target.clone();
                    blocking(&held, dom, run_round, whom, move |files| {
                        if wire {
                            let at = target(
                                input.drive.as_ref(),
                                input.entry.as_ref(),
                                input.path.as_ref(),
                            )?;
                            admit_historical_revisions(
                                files,
                                &door,
                                &at,
                                std::slice::from_ref(&input.revision),
                            )?;
                            return versions::restore(&files.view_behind(&door), &input);
                        }
                        versions::restore(files, &input)
                    })
                    .await
                }
            },
        );
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.copy",
            move |ctx: CallContext<Write>, input: CopyInput| {
                let (held, door) = (Arc::clone(&held), door.clone());
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                async move {
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        if wire {
                            versions::copy(&files.view_behind(&door), &input)
                        } else {
                            versions::copy(files, &input)
                        }
                    })
                    .await
                }
            },
        );
        bind_read!(
            "files.old_versions",
            OldVersionsInput,
            versions::old_versions
        );
        // The one act nothing undoes is the person's at keeper's own window. To
        // whoever else asks it does not exist, whatever they sent with it.
        let held = Arc::clone(&self.bindings);
        let editing = self.editing;
        bindings.decide(
            "files.start_removal",
            move |ctx: CallContext<Decide>, raw: Value| {
                let held = Arc::clone(&held);
                let theirs = editing && ctx.caller().is_local();
                async move {
                    if !theirs {
                        return Err(unknown_operation("files.start_removal"));
                    }
                    let input: StartRemovalInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    let target = input.target.clone();
                    blocking(&held, target, run_round, For(None), move |files| {
                        versions::start_removal(files, &input)
                    })
                    .await
                }
            },
        );
        bind_read!("files.proposals", ProposalsInput, review::proposals);
        bind_read!("files.proposal", ProposalInput, review::proposal);
        bind_read!("files.unreviewed", UnreviewedInput, review::unreviewed);
        bind_read!(
            "files.preview_reversal",
            EventInput,
            review::preview_reversal
        );
        // Only keeper's own window says that its editor wrote the bytes.
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        let editing = self.editing;
        bindings.write(
            "files.put",
            move |ctx: CallContext<Write>, mut input: PutInput| {
                let held = Arc::clone(&held);
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                input.written &= editing && !wire;
                async move {
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        put_as(files, &input, wire)
                    })
                    .await
                }
            },
        );
        bind!(write, Write, "files.mkdir", MkdirInput, mkdir);
        // A wire caller never moves or deletes a drive's root: named by
        // path it is refused before the write mode (`wire_refuse`); named
        // by its entry id, here, where the replica is read.
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.move",
            move |ctx: CallContext<Write>, input: MoveInput| {
                let held = Arc::clone(&held);
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                async move {
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        if wire {
                            let (drive, entry) = (input.drive.as_ref(), input.entry.as_ref());
                            not_a_root(files, drive, entry, input.path.as_ref())?;
                        }
                        review::move_entry(files, &input)
                    })
                    .await
                }
            },
        );
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.delete",
            move |ctx: CallContext<Write>, input: DeleteInput| {
                let held = Arc::clone(&held);
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                async move {
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        if wire {
                            let (drive, entry) = (input.drive.as_ref(), input.entry.as_ref());
                            not_a_root(files, drive, entry, input.path.as_ref())?;
                        }
                        review::delete_entry(files, &input)
                    })
                    .await
                }
            },
        );
        // A result handed in is a program's: from the socket alone, where the
        // host keeps its place and its sources (D-80).
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.hand_in",
            move |ctx: CallContext<Write>, input: HandInInput| {
                let held = Arc::clone(&held);
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                let refused = if ctx.caller().is_local() {
                    Err(hand_in::elsewhere())
                } else {
                    wire_proposal_bound(Some(&input.content))
                };
                async move {
                    refused?;
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        hand_in::hand_in(files, &input)
                    })
                    .await
                }
            },
        );
        // A wire caller's proposal (`files.propose`, or `files.put`,
        // `files.move` or `files.delete` proposed through it) is bounded
        // before the domain is opened, and never moves or deletes a root.
        let (held, door) = (Arc::clone(&self.bindings), self.door.clone());
        bindings.write(
            "files.propose",
            move |ctx: CallContext<Write>, input: ProposeInput| {
                let held = Arc::clone(&held);
                let wire = !ctx.caller().is_local();
                let whom = For::maintenance(&door, ctx.caller(), restrict_maintenance);
                let bound = if wire {
                    wire_proposal_bound(input.content.as_deref())
                } else {
                    Ok(())
                };
                let places = input.delete || input.to.is_some() || input.to_drive.is_some();
                async move {
                    bound?;
                    let target = input.target.clone();
                    blocking(&held, target, run_round, whom, move |files| {
                        if wire && places {
                            let (drive, entry) = (input.drive.as_ref(), input.entry.as_ref());
                            not_a_root(files, drive, entry, input.path.as_ref())?;
                        }
                        review::propose(files, &input)
                    })
                    .await
                }
            },
        );
        bind!(decide, Decide, "files.decide", DecideInput, review::decide);
        bind!(
            decide,
            Decide,
            "files.acknowledge",
            AcknowledgeInput,
            review::acknowledge
        );
        bind!(decide, Decide, "files.reverse", EventInput, review::reverse);
        live_file::bind(bindings, &self.bindings, &self.live_sessions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest as _, Sha256};

    pub(super) fn context_fixture() -> (
        tempfile::TempDir,
        Files,
        Arc<keeper_testkit::scripted::Scripted>,
        ContextReadInput,
    ) {
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use keeper_testkit::scripted::Scripted;
        let replica = FilesReplica::new(
            FilesServer::new("private"),
            "owner",
            "device",
            keeper_accounts_api::Role::Owner,
        );
        let mut source = replica.source("private");
        let remote = Arc::new(Scripted::new(replica));
        source.replica = remote.clone();
        let state = tempfile::tempdir().expect("state");
        let server = "https://example.test";
        let files =
            Files::new(server, source, None, &crate::Layout::under(state.path())).expect("files");
        let input = ContextReadInput {
            target: DomainTarget {
                server: server.into(),
                domain: "private".into(),
            },
            execution_id: "run".into(),
            entry_id: "entry".into(),
        };
        (state, files, remote, input)
    }

    #[test]
    fn context_check_requires_exactly_one_positive_row_and_sends_only_identifiers() {
        let (_state, files, remote, read) = context_fixture();
        let check = ContextCheckInput {
            target: read.target,
            execution_id: read.execution_id,
            entry_id: read.entry_id,
            revision: "7".into(),
            content_id: format!("sha256:{:x}", Sha256::digest(b"text")),
        };
        let yes = json!({"allowed":true});
        let row = |value: Value| value.as_object().expect("object").clone();
        remote.set_answer("files.context_check:", vec![row(yes.clone())]);
        assert_eq!(
            answer(&files, "files.context_check", json!(check)).expect("check"),
            yes
        );
        assert_eq!(
            remote.remote_calls(),
            vec![(
                "files.context_check".into(),
                json!({
                    "version":1,"execution_id":"run","entry_id":"entry","revision":"7","content_id":check.content_id
                })
            )]
        );
        for rows in [
            vec![],
            vec![row(yes.clone()), row(yes)],
            vec![row(json!({"allowed":false}))],
            vec![row(json!({"allowed":"true"}))],
            vec![row(json!({"allowed":true,"excerpt":"unexpected"}))],
            vec![row(json!({}))],
        ] {
            remote.set_answer("files.context_check:", rows);
            assert!(context_check(&files, &check).is_none());
        }
    }

    #[test]
    fn context_read_requires_a_fresh_remote_answer_even_with_cached_content() {
        let (_state, files, remote, input) = context_fixture();
        let content_id = format!("sha256:{:x}", Sha256::digest(b"text"));
        let row = json!({"excerpt":"text","citation":{"domain":"private","entry_id":"entry",
            "revision":"1","content_id":content_id,"byte_start":0,"byte_end":4}});
        let cache = files.cache().path(&content_id).expect("path");
        remote.set_answer(
            "files.context_read:",
            vec![row.as_object().expect("row").clone()],
        );
        assert_eq!(
            answer(&files, "files.context_read", json!(input)).expect("read"),
            row
        );
        assert!(!cache.exists());
        assert_eq!(
            remote.remote_calls(),
            vec![(
                "files.context_read".into(),
                json!({"version":1,"execution_id":"run","entry_id":"entry"})
            )]
        );
        std::fs::write(cache, b"text").expect("cached");
        remote.set_answer(
            "files.context_read:",
            vec![row.as_object().expect("row").clone(); 2],
        );
        assert!(context_read(&files, &input).is_none());
        remote.set_answer("files.context_read:", vec![]);
        assert!(context_read(&files, &input).is_none());
        for (pointer, value) in [
            ("/citation/domain", json!("other")),
            ("/citation/entry_id", json!("other")),
            ("/citation/byte_end", json!(3)),
            ("/excerpt", json!("fake")),
        ] {
            let mut bad = row.clone();
            *bad.pointer_mut(pointer).expect("field") = value;
            remote.set_answer(
                "files.context_read:",
                vec![bad.as_object().expect("row").clone()],
            );
            assert!(context_read(&files, &input).is_none());
        }
    }

    fn binding(domain: &str) -> FilesBinding {
        FilesBinding {
            server: "https://hq.example".to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(|| Err("never opened in this test".to_owned())),
        }
    }

    /// A domain this device holds no binding for is `NOT_FOUND`, and the
    /// answer never names it (DF/OQ-16, DF/OQ-18); a held one is found.
    #[test]
    fn a_domain_not_held_is_not_found_without_its_name() {
        let bindings = vec![binding("mine")];
        let asked = DomainTarget {
            server: "https://hq.example".to_owned(),
            domain: "theirs-secret".to_owned(),
        };
        let Err(error) = chosen(&bindings, &asked) else {
            panic!("a domain not held was found");
        };
        assert_eq!(error.code, ErrorCode::NotFound);
        assert_eq!(error.detail, NOT_HELD);
        assert!(!error.to_string().contains("theirs-secret"), "{error}");
        let held = DomainTarget {
            server: "https://hq.example".to_owned(),
            domain: "mine".to_owned(),
        };
        assert!(chosen(&bindings, &held).is_ok());
    }

    /// Reviewers: the role or the actors, never both, never neither;
    /// actors sorted and once each.
    #[test]
    fn reviewers_are_the_role_or_the_actors() {
        let both = reviewers(true, &["a".to_owned()]).expect_err("both");
        let neither = reviewers(false, &[]).expect_err("neither");
        for refused in [both, neither] {
            assert_eq!(refused.code, ErrorCode::InvalidArgument);
            assert_eq!(refused.reason, "usage");
        }
        assert!(matches!(reviewers(true, &[]), Ok(Reviewers::Role(_))));
        let actors =
            reviewers(false, &["b".to_owned(), "a".to_owned(), "b".to_owned()]).expect("actors");
        assert!(matches!(actors, Reviewers::Actors(a) if a == ["a", "b"]));
    }

    /// A put's inline bytes: base64 up to the bound decode; one byte over
    /// it, or text that is not base64, is `INVALID_ARGUMENT` naming
    /// `content`.
    #[test]
    fn inline_bytes_are_bounded() {
        use base64::Engine as _;
        let encode = |n: usize| base64::engine::general_purpose::STANDARD.encode(vec![7_u8; n]);
        assert_eq!(
            inline_bytes(&encode(PUT_INLINE_MAX_BYTES)).map(|b| b.len()),
            Ok(PUT_INLINE_MAX_BYTES)
        );
        for refused in [
            inline_bytes(&encode(PUT_INLINE_MAX_BYTES + 1)),
            inline_bytes("not base64!"),
        ] {
            let error = refused.expect_err("refused");
            assert_eq!(error.code, ErrorCode::InvalidArgument);
            assert_eq!(error.reason, "content");
        }
    }

    /// Inline bytes are said to be kept once they are on the disk with their name:
    /// where that cannot be, the put fails, and no queue speaks of them.
    #[test]
    fn inline_bytes_are_on_the_disk_before_they_are_kept() {
        let (_state, files, _, _) = context_fixture();
        let kept = files.stage_bytes(b"kept").expect("kept");
        assert_eq!(std::fs::read(&kept).expect("body"), b"kept");
        let folder = kept.parent().expect("folder").to_owned();
        for dir in [folder.as_path(), folder.parent().expect("cache")] {
            let _fails = crate::local::FailDirSyncGuard::on(dir);
            // Also the second time, when the body lies there and nobody flushed its name.
            for _ in 0..2 {
                assert!(files.stage_bytes(b"not kept").is_err(), "{}", dir.display());
            }
        }
        assert!(files.stage_bytes(b"not kept").is_ok());
    }

    /// The same text kept twice at one moment: both are told that it is there, and nothing else is
    /// left beside it.
    #[test]
    fn one_text_kept_twice_at_one_moment_is_kept_for_both() {
        let (_state, files, _, _) = context_fixture();
        for n in 0..40 {
            let text = format!("text {n} ").repeat(2_000);
            let (files, text) = (&files, text.as_bytes());
            let start = std::sync::Barrier::new(4);
            let kept: Vec<_> = std::thread::scope(|scope| {
                let all: Vec<_> = (0..4)
                    .map(|_| {
                        scope.spawn(|| {
                            start.wait();
                            files.stage_bytes(text)
                        })
                    })
                    .collect();
                all.into_iter()
                    .map(|one| one.join().expect("a save"))
                    .collect()
            });
            for path in kept {
                let path = path.expect("kept");
                assert_eq!(std::fs::read(&path).expect("body"), text);
                let beside = std::fs::read_dir(path.parent().expect("folder")).expect("folder");
                let name =
                    |item: std::io::Result<std::fs::DirEntry>| item.expect("item").file_name();
                let left = beside
                    .map(name)
                    .filter(|name| name.to_string_lossy().contains("inline"));
                assert_eq!(left.count(), 0, "nothing half made is left");
            }
        }
    }

    /// CR-5: `files.put`'s `to_proposal` over its committed vectors is the
    /// committed output, which, once the dispatcher's fixed fields are
    /// set, is a `files.propose` input; the put's `propose` never travels.
    #[test]
    fn to_proposal_over_its_vectors() {
        use keeper_files_api::catalogue::{
            delete_to_proposal, move_to_proposal, put_to_proposal, DELETE_TO_PROPOSAL_VECTORS,
            MOVE_TO_PROPOSAL_VECTORS, PUT_TO_PROPOSAL_VECTORS,
        };
        type Form = fn(&Value) -> Result<Value, OpError>;
        let forms: [(&str, Form); 3] = [
            (PUT_TO_PROPOSAL_VECTORS, put_to_proposal),
            (MOVE_TO_PROPOSAL_VECTORS, move_to_proposal),
            (DELETE_TO_PROPOSAL_VECTORS, delete_to_proposal),
        ];
        for (file, to_proposal) in forms {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../..")
                .join(file);
            let text = std::fs::read_to_string(&path).expect("the vectors file");
            let vectors: Value = serde_json::from_str(&text).expect("json");
            let cases = vectors["cases"].as_array().expect("cases");
            assert!(!cases.is_empty());
            for case in cases {
                let made = to_proposal(&case["input"]);
                if let Some(code) = case.get("refused") {
                    let error = made.expect_err("no proposal is made of it");
                    assert_eq!(error.code.as_str(), code, "{file}: {}", case["id"]);
                    continue;
                }
                let output = made.expect("to_proposal");
                assert_eq!(output, case["expect"], "{file}: {}", case["id"]);
                assert!(output.get("propose").is_none(), "{}", case["id"]);
                let mut fixed = output.clone();
                fixed["reviewers"] = json!(["ana"]);
                fixed["expires_at_ms"] = json!(1_700_000_000_000_u64);
                let parsed: Result<ProposeInput, _> = serde_json::from_value(fixed);
                assert!(parsed.is_ok(), "{}: {parsed:?}", case["id"]);
            }
        }
    }

    /// CR-5, E04-REQ-20: `files.put`'s `wire_gate` over its committed vectors:
    /// a file that waits in the inbox, or one nobody could look up, is proposed.
    #[test]
    fn put_gate_over_its_vectors() {
        use keeper_files_api::catalogue::{put_gate, PUT_WIRE_GATE_VECTORS};
        use keeper_runtime_api::{EdgeFacts, Facts, FileAt, Gate};
        struct Said(Option<bool>);
        impl Facts for Said {
            fn node_kind(&self, _: &str) -> Option<String> {
                None
            }
            fn edge(&self, _: &str) -> Option<EdgeFacts> {
                None
            }
            fn waits_in_inbox(&self, _: FileAt<'_>) -> Option<bool> {
                self.0
            }
        }
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join(PUT_WIRE_GATE_VECTORS);
        let text = std::fs::read_to_string(&path).expect("the vectors file");
        let vectors: Value = serde_json::from_str(&text).expect("json");
        let cases = vectors["cases"].as_array().expect("cases");
        assert!(!cases.is_empty());
        for case in cases {
            let gate = put_gate(&case["input"], &Said(case["waits"].as_bool()));
            let said = match gate {
                Gate::Pass => "pass",
                Gate::Refuse(_) => "refuse",
                Gate::ProposeOnly(_) => "propose_only",
            };
            assert_eq!(said, case["expect"], "{}", case["id"]);
        }
    }

    /// When the server revokes `files_drive` for a credential (so the local
    /// replica receives no synced file rows), path and entry lookups say so
    /// clearly rather than returning a misleading `not_found`.
    #[test]
    fn revoked_drive_rows_refuse_with_no_file_list() {
        struct RevokedDrive {
            inner: Arc<dyn keeper_ports::Replica>,
            revoked: Vec<String>,
        }
        impl keeper_ports::Replica for RevokedDrive {
            fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
                self.inner.query(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &keeper_ports::WindowBase,
                units: &[String],
            ) -> Result<keeper_ports::Covered, ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
            }
            fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), ReplicaError> {
                self.inner.subscribe(unit)
            }
            fn set_window(
                &self,
                base: &keeper_ports::WindowBase,
                units: &[String],
            ) -> Result<(), ReplicaError> {
                self.inner.set_window(base, units)
            }
            fn window_state(
                &self,
                base: &keeper_ports::WindowBase,
            ) -> Result<keeper_ports::WindowState, ReplicaError> {
                self.inner.window_state(base)
            }
            fn set_presence(
                &self,
                scope_key: &str,
                doc: Option<Value>,
            ) -> Result<(), ReplicaError> {
                self.inner.set_presence(scope_key, doc)
            }
            fn presence(&self, scope_key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
                self.inner.presence(scope_key)
            }
            fn commit_with_blobs(
                &self,
                blobs: Vec<keeper_ports::BlobBody>,
                ops: Vec<keeper_ports::RowOp>,
            ) -> Result<String, ReplicaError> {
                self.inner.commit_with_blobs(blobs, ops)
            }
            fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.fetch_blob(blob)
            }
            fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.cached_blob(blob)
            }
            fn delivery(&self, commit_id: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
                self.inner.delivery(commit_id)
            }
            fn row_writes(
                &self,
                table: &str,
                row_id: &str,
                field: Option<&str>,
            ) -> Result<keeper_ports::RowWrites, ReplicaError> {
                self.inner.row_writes(table, row_id, field)
            }
            fn refused_commits(
                &self,
                table: &str,
            ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
                self.inner.refused_commits(table)
            }
            fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
                self.inner.granted(table, variable)
            }
            fn awaited(&self, unit: &keeper_ports::Unit) -> Result<bool, ReplicaError> {
                self.inner.awaited(unit)
            }
            fn revoked_units(
                &self,
                base: &keeper_ports::WindowBase,
            ) -> Result<Vec<String>, ReplicaError> {
                if base.variable == crate::DRIVE_VARIABLE {
                    return Ok(self.revoked.clone());
                }
                self.inner.revoked_units(base)
            }
            fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
                self.inner.upload_refusals()
            }
            fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
                self.inner.blob_cache_bytes()
            }
            fn mutate_superseding(
                &self,
                ops: Vec<keeper_ports::RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, ReplicaError> {
                self.inner.mutate_superseding(ops, earlier)
            }
            fn remote_query(
                &self,
                operation_id: &str,
                params: Value,
            ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
                self.inner.remote_query(operation_id, params)
            }
            fn remote_command(
                &self,
                operation_id: &str,
                request_id: &str,
                params: Value,
            ) -> Result<keeper_ports::CommandResult, ReplicaError> {
                self.inner.remote_command(operation_id, request_id, params)
            }
            fn sync_now(&self) {
                self.inner.sync_now();
            }
            fn state(&self) -> keeper_ports::ReplicaState {
                self.inner.state()
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close();
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
        }
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        tables.put(
            "files_head",
            json!({"id": "mine", "domain": "mine", "seq": "1",
                "drives": [{"name": "notes", "root_id": "01J0000000000000000000ROOT"}]}),
        );
        let source = Source {
            database: "mine".to_owned(),
            replica: Arc::new(RevokedDrive {
                inner: tables,
                revoked: vec!["mine/notes".to_owned()],
            }),
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let state = tempfile::tempdir().expect("state");
        let files = Files::new(
            "https://hq.example",
            source,
            None,
            &crate::Layout::under(state.path()),
        )
        .expect("files");
        let target = DomainTarget {
            server: "https://hq.example".to_owned(),
            domain: "mine".to_owned(),
        };
        for err in [
            ls(
                &files,
                &LsInput {
                    target: target.clone(),
                    drive: Some("notes".to_owned()),
                    entry: None,
                    path: Some(String::new()),
                    files_writes: None,
                    after: None,
                    limit: None,
                },
            )
            .expect_err("ls revoked"),
            get(
                &files,
                &GetInput {
                    target: target.clone(),
                    drive: Some("notes".to_owned()),
                    entry: None,
                    path: Some("open.md".to_owned()),
                    revision: None,
                    out: None,
                },
            )
            .expect_err("get path revoked"),
            get(
                &files,
                &GetInput {
                    target: target.clone(),
                    drive: None,
                    entry: Some("01J0000000000000000000FILE".to_owned()),
                    path: None,
                    revision: None,
                    out: None,
                },
            )
            .expect_err("get entry revoked"),
        ] {
            assert_eq!(err.code, ErrorCode::Refused, "{err}");
            assert_eq!(err.reason, "no_file_list", "{err}");
            assert!(err.detail.contains("file list"), "{err}");
            assert!(err.detail.contains("local socket"), "{err}");
        }

        // Case (a): single revoked drive alongside a synced drive.
        // Case (b): ungranted direct drive with no revoked_units row yet.
        for revoked_units in [vec!["mine/notes".to_owned()], Vec::new()] {
            let mixed_tables = Arc::new(keeper_testkit::tables::Tables::new());
            *mixed_tables.granted.lock().expect("granted") = vec!["mine/shared".to_owned()];
            mixed_tables.put(
                "files_head",
                json!({"id": "mine", "domain": "mine", "seq": "2",
                "drives": [
                    {"name": "notes", "root_id": "01J000000000000000000NROOT"},
                    {"name": "shared", "root_id": "01J000000000000000000SROOT"}
                ]}),
            );
            mixed_tables.put(
                "files_entries",
                json!({"id": "01J000000000000000000SROOT", "parent_id": "01J000000000000000000SROOT",
                    "name": "shared", "name_fold": "shared", "domain": "mine",
                    "drive_key": "mine/shared", "kind": "dir", "lifecycle": "live",
                    "revision": "1", "updated_seq": "1", "mode": "normal", "mtime_ms": 1}),
            );
            let mixed_source = Source {
                database: "mine".to_owned(),
                replica: Arc::new(RevokedDrive {
                    inner: mixed_tables,
                    revoked: revoked_units,
                }),
                actor: "ana".to_owned(),
                client: "cli".to_owned(),
            };
            let mixed_state = tempfile::tempdir().expect("state");
            let mixed = Files::new(
                "https://hq.example",
                mixed_source,
                None,
                &crate::Layout::under(mixed_state.path()),
            )
            .expect("files");
            // Missing file list on `notes` returns `no_file_list`, even though `shared` is synced.
            let notes_err = get(
                &mixed,
                &GetInput {
                    target: target.clone(),
                    drive: Some("notes".to_owned()),
                    entry: None,
                    path: Some("open.md".to_owned()),
                    revision: None,
                    out: None,
                },
            )
            .expect_err("notes missing file list");
            assert_eq!(notes_err.code, ErrorCode::Refused, "{notes_err}");
            assert_eq!(notes_err.reason, "no_file_list", "{notes_err}");

            // Entry lookup when a drive lacks its file list returns `no_file_list`.
            let entry_err = get(
                &mixed,
                &GetInput {
                    target: target.clone(),
                    drive: None,
                    entry: Some("01J0000000000000000000FILE".to_owned()),
                    path: None,
                    revision: None,
                    out: None,
                },
            )
            .expect_err("entry missing file list");
            assert_eq!(entry_err.code, ErrorCode::Refused, "{entry_err}");
            assert_eq!(entry_err.reason, "no_file_list", "{entry_err}");

            // Ordinary missing path inside the synced `shared` drive still returns `not_found`.
            let missing_err = get(
                &mixed,
                &GetInput {
                    target: target.clone(),
                    drive: Some("shared".to_owned()),
                    entry: None,
                    path: Some("absent.md".to_owned()),
                    revision: None,
                    out: None,
                },
            )
            .expect_err("absent in synced drive");
            assert_eq!(missing_err.code, ErrorCode::NotFound, "{missing_err}");
            assert_eq!(missing_err.reason, "not_found", "{missing_err}");
        }
    }

    #[tokio::test]
    async fn private_historical_revision_refused_for_get_compare_and_restore() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let priv_bytes = b"Secret #private\n";
        let unread_bytes = b"Unread revision\n";
        let open_bytes = b"Open now\n";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (priv_cid, unread_cid, open_cid) =
            (cid(priv_bytes), cid(unread_bytes), cid(open_bytes));

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");
        let entry_id =
            server.create_file("ana", &root, "note.md", &priv_cid, priv_bytes.len() as u64);
        server.replace_file("ana", &entry_id, &unread_cid, unread_bytes.len() as u64);
        server.replace_file("ana", &entry_id, &open_cid, open_bytes.len() as u64);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        // Cache priv and open bodies locally; leave unread_bytes uncached/unreadable.
        files.stage_bytes(priv_bytes).expect("priv staged");
        files.stage_bytes(open_bytes).expect("open staged");

        let at = Target::Entry(entry_id.clone());
        let entry = files.file_ever(&at).expect("entry");
        let versions = files.versions_of(&entry).expect("versions");
        let rev_of = |content: &str| {
            versions
                .iter()
                .find(|v| v.content_id == content)
                .expect("revision")
                .revision
                .clone()
        };
        let (priv_rev, unread_rev, open_rev) =
            (rev_of(&priv_cid), rev_of(&unread_cid), rev_of(&open_cid));

        let module = FilesModule::new(vec![FilesBinding {
            server: server_url.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(open_files),
        }]);
        let door = module.door(Some(&state.path().join("private.db")));
        let module = module.behind(door.clone());

        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_runtime, local) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");
        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);

        // Wire `files.get --revision`, `files.compare`, and `files.restore` all
        // refuse private and unreadable historical revisions with the uniform
        // `private` refusal without echoing the revision id or mutating the file.
        for rev in [&priv_rev, &unread_rev] {
            for (op, input) in [
                (
                    "files.get",
                    json!({"target": target_json, "entry": entry_id, "revision": rev}),
                ),
                (
                    "files.compare",
                    json!({"target": target_json, "entry": entry_id, "from": rev, "to": open_rev}),
                ),
                (
                    "files.restore",
                    json!({"target": target_json, "entry": entry_id, "revision": rev, "over": open_rev}),
                ),
            ] {
                let err = local.relayed(wire, op, input).await.expect_err(op);
                assert_eq!(err.code, ErrorCode::Refused, "{op} {rev}: {err}");
                assert_eq!(err.reason, keeper_private::CODE, "{op} {rev}: {err}");
                assert_eq!(err.detail, keeper_private::SENTENCE, "{op} {rev}: {err}");
                assert!(!err.detail.contains(rev), "{op} echoed revision id");
            }
        }
        // Restoring a private or unread revision never modified the server's file.
        assert_eq!(
            server
                .entry(&entry_id)
                .expect("entry")
                .content_id
                .as_deref(),
            Some(open_cid.as_str())
        );

        // Open historical revision is admitted; nonexistent revision yields NotFound.
        admit_historical_revisions(&files, &door, &at, std::slice::from_ref(&open_rev))
            .expect("open rev admitted");
        let missing = local
            .relayed(
                wire,
                "files.get",
                json!({"target": target_json, "entry": entry_id, "revision": "99999"}),
            )
            .await
            .expect_err("missing rev not found");
        assert_eq!(missing.code, ErrorCode::NotFound, "{missing}");
    }

    #[tokio::test]
    async fn historical_moves_mode_changes_and_cross_entry_compare_enforce_private_rule() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_files_api::caller::Caller as FilesCaller;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let bin_bytes: &[u8] = &[0xff, 0x00, 0xfe, 0x01];
        let priv_bytes: &[u8] = b"Moved secret #private\n";
        let open_bin_bytes: &[u8] = b"\x89PNG\r\n\x1a\nopen";
        let b_priv_bytes: &[u8] = b"Second entry #private\n";
        let b_open_bytes: &[u8] = b"Second entry open now\n";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (bin_cid, priv_cid, open_bin_cid, b_priv_cid, b_open_cid) = (
            cid(bin_bytes),
            cid(priv_bytes),
            cid(open_bin_bytes),
            cid(b_priv_bytes),
            cid(b_open_bytes),
        );

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");

        // Entry A: pure binary rev 1 (`a.bin`, control) -> private text rev 2
        // (`a.bin`) -> move to `a.md` (rev 3) -> mode change (rev 4) -> move
        // back to `a.bin` (rev 5) -> open binary rev 6 (`a.bin`).
        let entry_a = server.create_file("ana", &root, "a.bin", &bin_cid, bin_bytes.len() as u64);
        server.replace_file("ana", &entry_a, &priv_cid, priv_bytes.len() as u64);
        server.move_entry("ana", &entry_a, &root, "a.md");
        let rev_after_move_to_md = server.entry(&entry_a).expect("entry_a").revision;
        server
            .apply(
                &FilesCaller::Person {
                    actor_id: "ana".to_owned(),
                    role: Role::Editor,
                    domain_person: true,
                },
                "ana.1",
                "files.put",
                json!({
                    "version": 1,
                    "request_id": ulid::Ulid::new().to_string(),
                    "context_id": null,
                    "payload": {
                        "operation": {
                            "op": "replace",
                            "id": entry_a,
                            "expected_revision": rev_after_move_to_md,
                            "content_id": priv_cid,
                            "size": priv_bytes.len() as u64,
                            "mode": "executable"
                        }
                    }
                }),
            )
            .expect("mode change");
        server.move_entry("ana", &entry_a, &root, "a.bin");
        server.replace_file("ana", &entry_a, &open_bin_cid, open_bin_bytes.len() as u64);

        // Entry B: private historical rev 1 (`b.md`) -> open rev 2 (`b.md`).
        let entry_b =
            server.create_file("ana", &root, "b.md", &b_priv_cid, b_priv_bytes.len() as u64);
        server.replace_file("ana", &entry_b, &b_open_cid, b_open_bytes.len() as u64);

        // Collect every revision of entry_a and entry_b in chronological order.
        let revisions_of = |id: &str| -> Vec<String> {
            server
                .events()
                .into_iter()
                .flat_map(|(_, ops)| ops)
                .filter(|op| op.entity_id == id)
                .filter_map(|op| op.after_revision)
                .collect()
        };
        let a_revs = revisions_of(&entry_a);
        assert_eq!(
            a_revs.len(),
            6,
            "expected 6 revisions for entry_a: {a_revs:?}"
        );
        let (a_bin_rev, a_priv_create, a_md_rev, a_mode_rev, a_back_bin_rev, a_open_rev) = (
            &a_revs[0], &a_revs[1], &a_revs[2], &a_revs[3], &a_revs[4], &a_revs[5],
        );
        let b_revs = revisions_of(&entry_b);
        assert_eq!(
            b_revs.len(),
            2,
            "expected 2 revisions for entry_b: {b_revs:?}"
        );
        let (b_priv_rev, b_open_rev) = (&b_revs[0], &b_revs[1]);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        for bytes in [
            bin_bytes,
            priv_bytes,
            open_bin_bytes,
            b_priv_bytes,
            b_open_bytes,
        ] {
            files.stage_bytes(bytes).expect("staged");
        }

        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);

        // Fresh runtime with an empty judgement cache for every check so no
        // prior cache hit masks missing historical filename recovery.
        let build_runtime = |db_name: &str| {
            let module = FilesModule::new(vec![FilesBinding {
                server: server_url.to_owned(),
                domain: domain.to_owned(),
                open: Arc::new(open_files.clone()),
            }]);
            let door = module.door(Some(&state.path().join(db_name)));
            let module = module.behind(door);
            let info = AppInfo {
                version: "test".to_owned(),
                build: "test".to_owned(),
                snapshot_digest: String::new(),
                module_digests: BTreeMap::new(),
                domains: Vec::new(),
                reserved_actions: Vec::new(),
            };
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>])
                .expect("runtime")
                .1
        };

        // Finding 3: every revision holding `priv_bytes` (before move, after
        // move to `a.md`, after mode change, and after move back to `a.bin`)
        // is refused across `files.get`, `files.compare`, and `files.restore`
        // even with an initially empty `private.db`.
        for (idx, rev) in [a_back_bin_rev, a_mode_rev, a_md_rev, a_priv_create]
            .into_iter()
            .enumerate()
        {
            for (op_idx, (op, input)) in [
                (
                    "files.get",
                    json!({"target": target_json, "entry": entry_a, "revision": rev}),
                ),
                (
                    "files.compare",
                    json!({"target": target_json, "entry": entry_a, "from": rev, "to": a_open_rev}),
                ),
                (
                    "files.restore",
                    json!({"target": target_json, "entry": entry_a, "revision": rev, "over": a_open_rev}),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let local = build_runtime(&format!("empty-{idx}-{op_idx}.db"));
                let err = local.relayed(wire, op, input).await.expect_err(op);
                assert_eq!(err.code, ErrorCode::Refused, "{op} rev={rev}: {err}");
                assert_eq!(
                    err.reason,
                    keeper_private::CODE,
                    "{op} rev={rev}: {err}"
                );
                assert_eq!(
                    err.detail,
                    keeper_private::SENTENCE,
                    "{op} rev={rev}: {err}"
                );
                assert!(!err.detail.contains(rev), "{op} echoed revision id");
            }
        }
        // Restore never mutated entry_a.
        assert_eq!(
            server
                .entry(&entry_a)
                .expect("entry_a")
                .content_id
                .as_deref(),
            Some(open_bin_cid.as_str())
        );

        // Control: pure-binary rev 1 never held a taggable filename, so it
        // stays open even though a later revision of the same entry was `a.md`.
        let local = build_runtime("control-bin.db");
        local
            .relayed(
                wire,
                "files.get",
                json!({"target": target_json, "entry": entry_a, "revision": a_bin_rev}),
            )
            .await
            .expect("unrelated pure-binary revision must stay open");

        // Finding 4: cross-entry `files.compare` admits `to_entry`/`to`
        // independently and returns uniform `REFUSED` (`private`) without
        // echoing `to` when `to_entry` names a private historical revision.
        let local = build_runtime("cross-entry.db");
        let err = local
            .relayed(
                wire,
                "files.compare",
                json!({
                    "target": target_json,
                    "entry": entry_a,
                    "to_entry": entry_b,
                    "from": a_open_rev,
                    "to": b_priv_rev,
                }),
            )
            .await
            .expect_err("cross-entry private historical revision");
        assert_eq!(err.code, ErrorCode::Refused, "{err}");
        assert_eq!(err.reason, keeper_private::CODE, "{err}");
        assert_eq!(err.detail, keeper_private::SENTENCE, "{err}");
        assert!(!err.detail.contains(b_priv_rev), "echoed to revision id");

        // Control: cross-entry compare against entry_b's open revision succeeds.
        local
            .relayed(
                wire,
                "files.compare",
                json!({
                    "target": target_json,
                    "entry": entry_a,
                    "to_entry": entry_b,
                    "from": a_open_rev,
                    "to": b_open_rev,
                }),
            )
            .await
            .expect("cross-entry open revision admitted");
    }

    #[tokio::test]
    async fn unfiltered_and_filtered_history_and_versions_hide_private_moved_and_recording_revisions(
    ) {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_files_api::caller::Caller as FilesCaller;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let bin_bytes: &[u8] = &[0xff, 0x00, 0xfe, 0x01];
        let text_priv_bytes: &[u8] = b"Moved secret #private\n";
        let rec_priv_bytes: &[u8] = br#"{"meta":{"tags":["private"]}}"#;
        let open_bin_bytes: &[u8] = b"\x89PNG\r\n\x1a\nopen";
        let b_priv_bytes: &[u8] = b"Second entry #private\n";
        let b_open_bytes: &[u8] = b"Second entry open now\n";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (bin_cid, text_priv_cid, rec_priv_cid, open_bin_cid, b_priv_cid, b_open_cid) = (
            cid(bin_bytes),
            cid(text_priv_bytes),
            cid(rec_priv_bytes),
            cid(open_bin_bytes),
            cid(b_priv_bytes),
            cid(b_open_bytes),
        );

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");

        let mode_change = |entry_id: &str, content_id: &str, size: u64| {
            let rev = server.entry(entry_id).expect("entry").revision;
            server
                .apply(
                    &FilesCaller::Person {
                        actor_id: "ana".to_owned(),
                        role: Role::Editor,
                        domain_person: true,
                    },
                    "ana.1",
                    "files.put",
                    json!({
                        "version": 1,
                        "request_id": ulid::Ulid::new().to_string(),
                        "context_id": null,
                        "payload": {
                            "operation": {
                                "op": "replace",
                                "id": entry_id,
                                "expected_revision": rev,
                                "content_id": content_id,
                                "size": size,
                                "mode": "executable"
                            }
                        }
                    }),
                )
                .expect("mode change");
        };

        // Entry A: a.bin (pure binary) -> text_priv -> move a.md -> mode -> move a.bin -> open_bin.
        let entry_a = server.create_file("ana", &root, "a.bin", &bin_cid, bin_bytes.len() as u64);
        server.replace_file(
            "ana",
            &entry_a,
            &text_priv_cid,
            text_priv_bytes.len() as u64,
        );
        server.move_entry("ana", &entry_a, &root, "a.md");
        mode_change(&entry_a, &text_priv_cid, text_priv_bytes.len() as u64);
        server.move_entry("ana", &entry_a, &root, "a.bin");
        server.replace_file("ana", &entry_a, &open_bin_cid, open_bin_bytes.len() as u64);

        // Entry R: r.bin (pure binary) -> rec_priv (nested private tag, plain-text open) ->
        // move manifest.json -> mode -> move r.bin -> open_bin.
        let entry_r = server.create_file("ana", &root, "r.bin", &bin_cid, bin_bytes.len() as u64);
        server.replace_file("ana", &entry_r, &rec_priv_cid, rec_priv_bytes.len() as u64);
        server.move_entry("ana", &entry_r, &root, "manifest.json");
        mode_change(&entry_r, &rec_priv_cid, rec_priv_bytes.len() as u64);
        server.move_entry("ana", &entry_r, &root, "r.bin");
        server.replace_file("ana", &entry_r, &open_bin_cid, open_bin_bytes.len() as u64);

        // Entry B: b.md private rev 1 -> open rev 2.
        let entry_b =
            server.create_file("ana", &root, "b.md", &b_priv_cid, b_priv_bytes.len() as u64);
        server.replace_file("ana", &entry_b, &b_open_cid, b_open_bytes.len() as u64);

        let revisions_of = |id: &str| -> Vec<String> {
            server
                .events()
                .into_iter()
                .flat_map(|(_, ops)| ops)
                .filter(|op| op.entity_id == id)
                .filter_map(|op| op.after_revision)
                .collect()
        };
        let a_revs = revisions_of(&entry_a);
        let r_revs = revisions_of(&entry_r);
        let b_revs = revisions_of(&entry_b);
        assert_eq!(a_revs.len(), 6);
        assert_eq!(r_revs.len(), 6);
        assert_eq!(b_revs.len(), 2);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        for bytes in [
            bin_bytes,
            text_priv_bytes,
            rec_priv_bytes,
            open_bin_bytes,
            b_priv_bytes,
            b_open_bytes,
        ] {
            files.stage_bytes(bytes).expect("staged");
        }

        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);

        let build_runtime = |db_name: &str| {
            let module = FilesModule::new(vec![FilesBinding {
                server: server_url.to_owned(),
                domain: domain.to_owned(),
                open: Arc::new(open_files.clone()),
            }]);
            let door = module.door(Some(&state.path().join(db_name)));
            let module = module.behind(door);
            let info = AppInfo {
                version: "test".to_owned(),
                build: "test".to_owned(),
                snapshot_digest: String::new(),
                module_digests: BTreeMap::new(),
                domains: Vec::new(),
                reserved_actions: Vec::new(),
            };
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>])
                .expect("runtime")
                .1
        };
        let final_check = |db_name: &str, val: Value| {
            let module = FilesModule::new(vec![FilesBinding {
                server: server_url.to_owned(),
                domain: domain.to_owned(),
                open: Arc::new(open_files.clone()),
            }]);
            let door = module.door(Some(&state.path().join(db_name)));
            door.without(server_url, &source, val)
                .expect("answer")
                .expect("open")
        };

        // Fresh empty caches on every call: unfiltered, paginated, filtered, and versions.
        let all_hist = final_check(
            "all.db",
            build_runtime("all.db")
                .relayed(wire, "files.history", json!({"target": target_json}))
                .await
                .expect("unfiltered history"),
        );
        // Paginated unfiltered history (`limit: 2` forces per-entity history walk).
        let paged_rt = build_runtime("paged.db");
        let mut paged_events = Vec::new();
        let mut after = "0".to_owned();
        for _ in 0..20 {
            let page = final_check(
                "paged.db",
                paged_rt
                    .relayed(
                        wire,
                        "files.history",
                        json!({"target": target_json, "after": after, "limit": 2}),
                    )
                    .await
                    .expect("paged history"),
            );
            if let Some(items) = page["events"].as_array() {
                paged_events.extend(items.iter().cloned());
            }
            let scanned = page["scanned_through"].as_str().unwrap_or(&after);
            if scanned == after {
                break;
            }
            after = scanned.to_owned();
        }
        let paged_all = Value::Array(paged_events);

        let a_hist = final_check(
            "a-hist.db",
            build_runtime("a-hist.db")
                .relayed(
                    wire,
                    "files.history",
                    json!({"target": target_json, "entity": entry_a}),
                )
                .await
                .expect("entry_a history"),
        );
        let r_hist = final_check(
            "r-hist.db",
            build_runtime("r-hist.db")
                .relayed(
                    wire,
                    "files.history",
                    json!({"target": target_json, "entity": entry_r}),
                )
                .await
                .expect("entry_r history"),
        );
        let a_versions = final_check(
            "a-ver.db",
            build_runtime("a-ver.db")
                .relayed(
                    wire,
                    "files.versions",
                    json!({"target": target_json, "entry": entry_a}),
                )
                .await
                .expect("entry_a versions"),
        );
        let r_versions = final_check(
            "r-ver.db",
            build_runtime("r-ver.db")
                .relayed(
                    wire,
                    "files.versions",
                    json!({"target": target_json, "entry": entry_r}),
                )
                .await
                .expect("entry_r versions"),
        );

        fn ops_of<'a>(val: &'a Value, entity_id: &str) -> Vec<(Option<&'a str>, Option<&'a str>)> {
            let events = val
                .get("events")
                .and_then(Value::as_array)
                .or_else(|| val.as_array());
            events
                .into_iter()
                .flatten()
                .flat_map(|ev| ev["ops"].as_array().into_iter().flatten())
                .filter(|op| op["entity_id"].as_str() == Some(entity_id))
                .map(|op| {
                    (
                        op["before_revision"].as_str(),
                        op["after_revision"].as_str(),
                    )
                })
                .collect()
        }

        for (label, val, cid) in [
            ("all_hist (a)", &all_hist, &text_priv_cid),
            ("all_hist (r)", &all_hist, &rec_priv_cid),
            ("all_hist (b)", &all_hist, &b_priv_cid),
            ("paged_hist (a)", &paged_all, &text_priv_cid),
            ("paged_hist (r)", &paged_all, &rec_priv_cid),
            ("paged_hist (b)", &paged_all, &b_priv_cid),
            ("a_hist", &a_hist, &text_priv_cid),
            ("r_hist", &r_hist, &rec_priv_cid),
            ("a_versions", &a_versions, &text_priv_cid),
            ("r_versions", &r_versions, &rec_priv_cid),
        ] {
            let text = val.to_string();
            assert!(
                !text.contains(cid),
                "{label} must not contain private content_id {cid}: {text}"
            );
        }

        // Exact op revision checks: private revisions (2..=5 for a/r, 1 for b)
        // never appear in before_revision or after_revision; open revisions remain.
        let expected_a_ops = vec![
            (None, Some(a_revs[0].as_str())),
            (None, Some(a_revs[5].as_str())),
        ];
        let expected_r_ops = vec![
            (None, Some(r_revs[0].as_str())),
            (None, Some(r_revs[5].as_str())),
        ];
        let expected_b_ops = vec![(None, Some(b_revs[1].as_str()))];
        assert_eq!(ops_of(&all_hist, &entry_a), expected_a_ops, "all_hist a");
        assert_eq!(ops_of(&all_hist, &entry_r), expected_r_ops, "all_hist r");
        assert_eq!(ops_of(&all_hist, &entry_b), expected_b_ops, "all_hist b");
        assert_eq!(ops_of(&paged_all, &entry_a), expected_a_ops, "paged a");
        assert_eq!(ops_of(&paged_all, &entry_r), expected_r_ops, "paged r");
        assert_eq!(ops_of(&paged_all, &entry_b), expected_b_ops, "paged b");
        assert_eq!(ops_of(&a_hist, &entry_a), expected_a_ops, "a_hist");
        assert_eq!(ops_of(&r_hist, &entry_r), expected_r_ops, "r_hist");

        // Open pure-binary revisions remain visible in versions.
        for (label, val, expected_revs) in [
            ("a_versions", &a_versions, vec![&a_revs[5], &a_revs[0]]),
            ("r_versions", &r_versions, vec![&r_revs[5], &r_revs[0]]),
        ] {
            let revs: Vec<&str> = val["versions"]
                .as_array()
                .expect("versions array")
                .iter()
                .filter_map(|v| v["revision"].as_str())
                .collect();
            assert_eq!(revs, expected_revs, "{label}");
        }
    }

    #[tokio::test]
    async fn saved_panel_historical_revisions_respect_panel_role_in_get_versions_and_history() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let open_panel_v1: &[u8] =
            br##"{"format":1,"panel_id":"p1","tags":["work"],"body":"#private"}"##;
        let open_panel_v2: &[u8] = br##"{"format":1,"panel_id":"p1","tags":["work"]}"##;
        let priv_panel_v1: &[u8] = br##"{"format":1,"panel_id":"p2","tags":["private"]}"##;
        let priv_panel_v2: &[u8] = br##"{"format":1,"panel_id":"p2","tags":["work"]}"##;
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (x_v1_cid, x_v2_cid, y_v1_cid, y_v2_cid) = (
            cid(open_panel_v1),
            cid(open_panel_v2),
            cid(priv_panel_v1),
            cid(priv_panel_v2),
        );

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");

        let entry_x = server.create_file(
            "ana",
            &root,
            "x.panel.json",
            &x_v1_cid,
            open_panel_v1.len() as u64,
        );
        server.replace_file("ana", &entry_x, &x_v2_cid, open_panel_v2.len() as u64);

        let entry_y = server.create_file(
            "ana",
            &root,
            "y.panel.json",
            &y_v1_cid,
            priv_panel_v1.len() as u64,
        );
        server.replace_file("ana", &entry_y, &y_v2_cid, priv_panel_v2.len() as u64);

        let revisions_of = |id: &str| -> Vec<String> {
            server
                .events()
                .into_iter()
                .flat_map(|(_, ops)| ops)
                .filter(|op| op.entity_id == id)
                .filter_map(|op| op.after_revision)
                .collect()
        };
        let x_revs = revisions_of(&entry_x);
        let y_revs = revisions_of(&entry_y);
        assert_eq!(x_revs.len(), 2);
        assert_eq!(y_revs.len(), 2);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        for bytes in [open_panel_v1, open_panel_v2, priv_panel_v1, priv_panel_v2] {
            files.stage_bytes(bytes).expect("staged");
        }

        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);
        let build_runtime = |db_name: &str| {
            let module = FilesModule::new(vec![FilesBinding {
                server: server_url.to_owned(),
                domain: domain.to_owned(),
                open: Arc::new(open_files.clone()),
            }]);
            let door = module.door(Some(&state.path().join(db_name)));
            let module = module.behind(door);
            let info = AppInfo {
                version: "test".to_owned(),
                build: "test".to_owned(),
                snapshot_digest: String::new(),
                module_digests: BTreeMap::new(),
                domains: Vec::new(),
                reserved_actions: Vec::new(),
            };
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>])
                .expect("runtime")
                .1
        };
        let final_check = |db_name: &str, val: Value| {
            let module = FilesModule::new(vec![FilesBinding {
                server: server_url.to_owned(),
                domain: domain.to_owned(),
                open: Arc::new(open_files.clone()),
            }]);
            let door = module.door(Some(&state.path().join(db_name)));
            door.without(server_url, &source, val)
                .expect("answer")
                .expect("open")
        };

        // Open saved panel whose state body contains `#private`: rev 1 stays
        // readable under `files.get --revision`, `files.versions`, and `files.history`.
        let got = build_runtime("x-get.db")
            .relayed(
                wire,
                "files.get",
                json!({"target": target_json, "entry": entry_x, "revision": x_revs[0]}),
            )
            .await
            .expect("open saved panel revision must remain accessible");
        let _ = final_check("x-get.db", got);

        let x_versions = final_check(
            "x-ver.db",
            build_runtime("x-ver.db")
                .relayed(
                    wire,
                    "files.versions",
                    json!({"target": target_json, "entry": entry_x}),
                )
                .await
                .expect("x versions"),
        );
        let listed_x: Vec<&str> = x_versions["versions"]
            .as_array()
            .expect("versions")
            .iter()
            .filter_map(|v| v["revision"].as_str())
            .collect();
        assert_eq!(listed_x, vec![x_revs[1].as_str(), x_revs[0].as_str()]);

        fn hist_ops<'a>(
            val: &'a Value,
            entity_id: &str,
        ) -> Vec<(Option<&'a str>, Option<&'a str>)> {
            val["events"]
                .as_array()
                .into_iter()
                .flatten()
                .flat_map(|ev| ev["ops"].as_array().into_iter().flatten())
                .filter(|op| op["entity_id"].as_str() == Some(entity_id))
                .map(|op| {
                    (
                        op["before_revision"].as_str(),
                        op["after_revision"].as_str(),
                    )
                })
                .collect()
        }

        let x_hist = final_check(
            "x-hist.db",
            build_runtime("x-hist.db")
                .relayed(
                    wire,
                    "files.history",
                    json!({"target": target_json, "entity": entry_x}),
                )
                .await
                .expect("x history"),
        );
        assert_eq!(
            hist_ops(&x_hist, &entry_x),
            vec![
                (None, Some(x_revs[0].as_str())),
                (Some(x_revs[0].as_str()), Some(x_revs[1].as_str())),
            ]
        );

        // Private saved panel (`tags: ["private"]` at top level): rev 1 is
        // refused with uniform `REFUSED` (`private`) and hidden from versions/history.
        let err = build_runtime("y-get.db")
            .relayed(
                wire,
                "files.get",
                json!({"target": target_json, "entry": entry_y, "revision": y_revs[0]}),
            )
            .await
            .expect_err("private saved panel revision must be refused");
        assert_eq!(err.code, ErrorCode::Refused, "{err}");
        assert_eq!(err.reason, keeper_private::CODE, "{err}");
        assert_eq!(err.detail, keeper_private::SENTENCE, "{err}");
        assert!(!err.detail.contains(&y_revs[0]));

        let y_versions = final_check(
            "y-ver.db",
            build_runtime("y-ver.db")
                .relayed(
                    wire,
                    "files.versions",
                    json!({"target": target_json, "entry": entry_y}),
                )
                .await
                .expect("y versions"),
        );
        let listed_y: Vec<&str> = y_versions["versions"]
            .as_array()
            .expect("versions")
            .iter()
            .filter_map(|v| v["revision"].as_str())
            .collect();
        assert_eq!(listed_y, vec![y_revs[1].as_str()]);
        assert!(!y_versions.to_string().contains(&y_v1_cid));

        let y_hist = final_check(
            "y-hist.db",
            build_runtime("y-hist.db")
                .relayed(
                    wire,
                    "files.history",
                    json!({"target": target_json, "entity": entry_y}),
                )
                .await
                .expect("y history"),
        );
        assert!(!y_hist.to_string().contains(&y_v1_cid));
        assert_eq!(
            hist_ops(&y_hist, &entry_y),
            vec![(None, Some(y_revs[1].as_str()))]
        );
    }

    #[tokio::test]
    async fn lagging_replica_does_not_reuse_stale_binary_history_cache() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let bin_bytes: &[u8] = &[0xff, 0x00, 0xfe, 0x01];
        let priv_bytes: &[u8] = b"Hidden after server rename #private\n";
        let open_bin_bytes: &[u8] = b"\x89PNG\r\n\x1a\nopen";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (bin_cid, priv_cid, open_bin_cid) =
            (cid(bin_bytes), cid(priv_bytes), cid(open_bin_bytes));

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");

        // Phase 1: entry_a is binary (`a.bin`) at rev 1 (`bin_cid`) and rev 2 (`priv_cid`).
        let entry_a = server.create_file("ana", &root, "a.bin", &bin_cid, bin_bytes.len() as u64);
        server.replace_file("ana", &entry_a, &priv_cid, priv_bytes.len() as u64);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        for bytes in [bin_bytes, priv_bytes, open_bin_bytes] {
            files.stage_bytes(bytes).expect("staged");
        }

        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);
        let module = FilesModule::new(vec![FilesBinding {
            server: server_url.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(open_files.clone()),
        }]);
        let door = module.door(Some(&state.path().join("lag.db")));
        let module = module.behind(door);
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_, runtime) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");

        // Warm the history cache while entry_a has only ever been `a.bin`.
        let initial = runtime
            .relayed(
                wire,
                "files.history",
                json!({"target": target_json, "entity": entry_a}),
            )
            .await
            .expect("initial history");
        assert!(
            initial.to_string().contains(&priv_cid),
            "before rename, binary entry has no taggable name"
        );

        // Phase 2: advance SERVER history (rename to `a.md`, rename back to
        // `a.bin`, replace with open binary) WITHOUT pulling the local replica.
        server.move_entry("ana", &entry_a, &root, "a.md");
        server.move_entry("ana", &entry_a, &root, "a.bin");
        server.replace_file("ana", &entry_a, &open_bin_cid, open_bin_bytes.len() as u64);

        // Confirm local replica deliberately lags at rev 2 (`a.bin`).
        let local_entry = files.entry(&entry_a).expect("local").expect("present");
        assert_eq!(local_entry.name, "a.bin");
        assert_eq!(local_entry.revision, "2");

        // Query an earlier page (`after: "0", limit: 2`) on the SAME warm runtime.
        let earlier = runtime
            .relayed(
                wire,
                "files.history",
                json!({"target": target_json, "entity": entry_a, "after": "0", "limit": 2}),
            )
            .await
            .expect("earlier page");
        assert!(
            !earlier.to_string().contains(&priv_cid),
            "stale binary-only cache must refresh against server head and hide rev 2: {earlier}"
        );
        let earlier_revs: Vec<&str> = earlier["events"]
            .as_array()
            .expect("events")
            .iter()
            .flat_map(|ev| ev["ops"].as_array().into_iter().flatten())
            .filter_map(|op| op["after_revision"].as_str())
            .collect();
        assert_eq!(earlier_revs, vec!["1"]);

        // Full history query also omits private revisions 2..=4 and keeps 1 and 5.
        let full = runtime
            .relayed(
                wire,
                "files.history",
                json!({"target": target_json, "entity": entry_a}),
            )
            .await
            .expect("full history");
        assert!(!full.to_string().contains(&priv_cid));
        let full_revs: Vec<(Option<&str>, Option<&str>)> = full["events"]
            .as_array()
            .expect("events")
            .iter()
            .flat_map(|ev| ev["ops"].as_array().into_iter().flatten())
            .map(|op| {
                (
                    op["before_revision"].as_str(),
                    op["after_revision"].as_str(),
                )
            })
            .collect();
        assert_eq!(full_revs, vec![(None, Some("1")), (None, Some("5"))]);
    }

    #[tokio::test]
    async fn change_set_history_advances_past_private_shortened_first_page() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_files_api::caller::Caller as FilesCaller;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::{Door as WireDoor, Module};
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};

        let domain = "mine";
        let server_url = "https://hq.example";
        let priv_bytes: &[u8] = b"Secret filler #private\n";
        let open_a: &[u8] = b"Open filler alpha\n";
        let open_b: &[u8] = b"Open filler beta\n";
        let cs_bytes: &[u8] = b"Change set target on page two\n";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let (priv_cid, open_a_cid, open_b_cid, cs_cid) =
            (cid(priv_bytes), cid(open_a), cid(open_b), cid(cs_bytes));

        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("ana", "notes");

        // Emit 5 private events + 96 open filler events (> LIMIT_MAX = 100) so
        // page 1 (`seq 1..=100`) is shortened below 100 after private filtering.
        let secret = server.create_file(
            "ana",
            &root,
            "secret.md",
            &priv_cid,
            priv_bytes.len() as u64,
        );
        for _ in 0..4 {
            server.replace_file("ana", &secret, &priv_cid, priv_bytes.len() as u64);
        }
        let filler =
            server.create_file("ana", &root, "filler.md", &open_a_cid, open_a.len() as u64);
        for i in 0..95 {
            let (c, len) = if i % 2 == 0 {
                (&open_b_cid, open_b.len() as u64)
            } else {
                (&open_a_cid, open_a.len() as u64)
            };
            server.replace_file("ana", &filler, c, len);
        }

        // Emit the target open event with `change_set_id` past seq 100 (page 2).
        let cs_id = "01K0000000000000000000CS99";
        let target_id = ulid::Ulid::new().to_string();
        server
            .apply(
                &FilesCaller::Person {
                    actor_id: "ana".to_owned(),
                    role: Role::Editor,
                    domain_person: true,
                },
                "ana.1",
                "files.put",
                json!({
                    "version": 1,
                    "request_id": ulid::Ulid::new().to_string(),
                    "context_id": null,
                    "payload": {
                        "change_set_id": cs_id,
                        "operation": {
                            "op": "create",
                            "id": target_id,
                            "parent_id": root,
                            "name": "target.md",
                            "kind": "file",
                            "content_id": cs_cid,
                            "size": cs_bytes.len() as u64
                        }
                    }
                }),
            )
            .expect("create change-set target on page 2");

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = tempfile::tempdir().expect("state");
        let layout = crate::Layout::under(state.path());
        let source = replica.source(domain);
        let open_files = {
            let (source, layout) = (source.clone(), layout.clone());
            move || Files::new(server_url, source.clone(), None, &layout).map_err(|e| e.to_string())
        };
        let files = open_files().expect("files");
        files.subscribe_drives().expect("drives");
        replica.pull();
        for bytes in [priv_bytes, open_a, open_b, cs_bytes] {
            files.stage_bytes(bytes).expect("staged");
        }

        let target_json = json!({"server": server_url, "domain": domain});
        let wire = Relayed::Wire(WireDoor::Cli);
        let module = FilesModule::new(vec![FilesBinding {
            server: server_url.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(open_files.clone()),
        }]);
        let door = module.door(Some(&state.path().join("cs.db")));
        let module = module.behind(door);
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_, runtime) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");

        // Confirm first raw-filtered page is indeed shortened below LIMIT_MAX (100).
        let page1 = runtime
            .relayed(
                wire,
                "files.history",
                json!({"target": target_json, "after": "0", "limit": 100}),
            )
            .await
            .expect("page 1");
        assert!(
            page1["events"].as_array().expect("events").len() < 100,
            "page 1 must be shortened by private filtering"
        );
        assert_eq!(page1["scanned_through"].as_str(), Some("100"));

        // `files.history` with `change_set` calls `change_set_history`, which
        // must keep paging past the shortened first page and find the page-2 event.
        let cs_page = runtime
            .relayed(
                wire,
                "files.history",
                json!({"target": target_json, "change_set": cs_id}),
            )
            .await
            .expect("change set history");
        let events = cs_page["events"].as_array().expect("events");
        assert_eq!(
            events.len(),
            1,
            "expected page-2 change_set event: {cs_page}"
        );
        assert_eq!(events[0]["event"]["change_set_id"].as_str(), Some(cs_id));
        assert!(!cs_page.to_string().contains(&priv_cid));
    }

    #[test]
    fn cross_drive_carried_move_histories_remain_visible_through_private_door() {
        use keeper_files_api::rules::{evaluate, history, Manifest, Server};
        use keeper_ports::Source;
        use keeper_private::{At, Door, Texts};
        use keeper_testkit::tables::Tables;
        use sha2::{Digest as _, Sha256};

        struct EmptyTexts;
        impl Texts for EmptyTexts {
            fn here(&self, _: At<'_>, _: &str, _: u64) -> Option<Vec<u8>> {
                None
            }
            fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
                None
            }
        }

        let ulid_of = |tag: &str| {
            let tag = tag.to_ascii_uppercase().replace(['I', 'L', 'O', 'U'], "0");
            format!("01J{}{tag}", "0".repeat(23 - tag.len()))
        };
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let old = cid(b"old");
        let new = cid(b"new");
        let domain = "mine";
        let actor: keeper_files_api::caller::Caller = serde_json::from_value(json!({
            "kind": "person",
            "role": "owner",
            "actor_id": "person:ana"
        }))
        .expect("actor");

        for scenario in [
            "create-carry",
            "carry",
            "carry-rename",
            "rename-carry",
            "carry-back",
            "double-carry",
            "replace",
            "rename",
            "carry-replace",
            "replace-carry",
        ] {
            let mut m = Manifest {
                domain: domain.to_owned(),
                ..Default::default()
            };
            m.objects.extend([old.clone(), new.clone()]);
            let run = |m: &mut Manifest, n: &str, ops: Value| {
                let srv: Server = serde_json::from_value(json!({
                    "event_id": ulid_of(&format!("ev{n}")),
                    "recorded_at_ms": 1_795_478_400_000_i64,
                    "client_id": "device"
                }))
                .expect("server");
                evaluate(
                    m,
                    &actor,
                    "files.change",
                    &json!({
                        "version": 1,
                        "request_id": ulid_of(&format!("req{n}")),
                        "payload": {"operations": ops}
                    }),
                    &srv,
                )
                .expect("evaluate");
            };

            let create = json!({
                "op": "create", "kind": "file", "id": ulid_of("child"),
                "parent_id": ulid_of("sub"), "name": "old.bin", "content_id": old, "size": 3
            });
            let carry = json!({
                "op": "move", "id": ulid_of("sub"), "parent_id": ulid_of("dest"),
                "name": "sub", "expected_revision": "1"
            });
            let replace = json!({
                "op": "replace", "id": ulid_of("child"), "expected_revision": "1",
                "content_id": new, "size": 3
            });
            let rename = json!({
                "op": "move", "id": ulid_of("child"), "parent_id": ulid_of("sub"),
                "name": "new.bin", "expected_revision": "1"
            });
            let mut first = json!([
                {"op": "create", "kind": "dir", "id": ulid_of("root"), "name": "notes"},
                {"op": "create", "kind": "dir", "id": ulid_of("dest"), "name": "dest"},
                {"op": "create", "kind": "dir", "id": ulid_of("sub"), "parent_id": ulid_of("root"), "name": "sub"},
                {"op": "create", "kind": "dir", "id": ulid_of("outer"), "parent_id": ulid_of("dest"), "name": "outer"}
            ]);
            if scenario != "create-carry" {
                first.as_array_mut().expect("arr").push(create.clone());
            }
            run(&mut m, "1", first);
            let ops = match scenario {
                "create-carry" => json!([create, carry]),
                "carry-replace" => json!([carry, replace]),
                "replace-carry" => json!([replace, carry]),
                "carry" => json!([carry]),
                "rename" => json!([rename]),
                "replace" => json!([replace]),
                "carry-rename" => json!([carry, rename]),
                "rename-carry" => json!([rename, carry]),
                "carry-back" => json!([
                    carry,
                    {"op": "move", "id": ulid_of("child"), "parent_id": ulid_of("root"),
                        "name": "new.bin", "expected_revision": "1"}
                ]),
                "double-carry" => json!([
                    {"op": "move", "id": ulid_of("sub"), "parent_id": ulid_of("outer"),
                        "name": "sub", "expected_revision": "1"},
                    {"op": "move", "id": ulid_of("outer"), "parent_id": ulid_of("root"),
                        "name": "outer", "expected_revision": "1"}
                ]),
                _ => unreachable!(),
            };
            run(&mut m, "2", ops);

            let params = json!({
                "version": 1,
                "after": "0",
                "limit": 50,
                "filter": {"entity_id": ulid_of("child")}
            });
            let page =
                serde_json::to_value(history(&m, &actor, &params).expect("history")).expect("json");
            let tables = Arc::new(Tables::new());
            *tables.remote.lock().expect("remote") =
                vec![page.as_object().expect("page object").clone()];
            let door = Door::new(None, Arc::new(EmptyTexts));
            let source = Source {
                database: domain.to_owned(),
                replica: tables,
                actor: "ana".to_owned(),
                client: "device".to_owned(),
            };
            let lesser = door.source("https://hq.example", &source);
            let shown = lesser
                .replica
                .remote_query("files.history", params)
                .expect("filtered history");
            assert_eq!(
                shown[0]["events"], page["events"],
                "valid cross-drive scenario `{scenario}` must remain visible"
            );
        }

        // Verify strict Decision 15 fields, known-dir lifecycle replay, and review envelope checks.
        let filter_page = |page: Value, params: Value, put_root_dir: bool| -> Value {
            let tables = Arc::new(Tables::new());
            if put_root_dir {
                tables.put(
                    "files_entries",
                    json!({"id": ulid_of("root"), "parent_id": ulid_of("root"), "name": "notes",
                        "kind": "dir", "domain": domain, "drive_key": "mine/notes", "lifecycle": "live"}),
                );
            }
            *tables.remote.lock().expect("remote") =
                vec![page.as_object().expect("page object").clone()];
            let door = Door::new(None, Arc::new(EmptyTexts));
            let source = Source {
                database: domain.to_owned(),
                replica: tables,
                actor: "ana".to_owned(),
                client: "device".to_owned(),
            };
            let lesser = door.source("https://hq.example", &source);
            lesser
                .replica
                .remote_query("files.history", params)
                .expect("filtered")
                .first()
                .and_then(|r| r.get("events"))
                .cloned()
                .unwrap_or_else(|| json!([]))
        };

        // Missing create fields & one-sided optional fields on move/replace must fail validation.
        for (scenario, idx, key) in [
            ("rename", 0_usize, "media_type"),
            ("rename", 0, "mtime_ms"),
            ("rename", 1, "media_type"),
            ("rename", 1, "drive_key"),
            ("replace", 1, "mode"),
        ] {
            let mut m = Manifest {
                domain: domain.to_owned(),
                ..Default::default()
            };
            m.objects.extend([old.clone(), new.clone()]);
            let run = |m: &mut Manifest, n: &str, ops: Value| {
                let srv: Server = serde_json::from_value(json!({
                    "event_id": ulid_of(&format!("ev{n}")),
                    "recorded_at_ms": 1_795_478_400_000_i64,
                    "client_id": "device"
                }))
                .expect("server");
                evaluate(
                    m,
                    &actor,
                    "files.change",
                    &json!({
                        "version": 1,
                        "request_id": ulid_of(&format!("req{n}")),
                        "payload": {"operations": ops}
                    }),
                    &srv,
                )
                .expect("evaluate");
            };
            run(
                &mut m,
                "1",
                json!([
                    {"op": "create", "kind": "dir", "id": ulid_of("root"), "name": "notes"},
                    {"op": "create", "kind": "file", "id": ulid_of("child"), "parent_id": ulid_of("root"),
                        "name": "old.bin", "content_id": old, "size": 3}
                ]),
            );
            let op2 = if scenario == "rename" {
                json!([{"op": "move", "id": ulid_of("child"), "parent_id": ulid_of("root"),
                    "name": "new.bin", "expected_revision": "1"}])
            } else {
                json!([{"op": "replace", "id": ulid_of("child"), "expected_revision": "1",
                    "content_id": new, "size": 3}])
            };
            run(&mut m, "2", op2);
            let params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("child")}});
            let mut page =
                serde_json::to_value(history(&m, &actor, &params).expect("history")).expect("json");
            let av = &mut page["events"][idx]["ops"][0]["after_value"];
            if idx == 0 {
                av.as_object_mut().expect("obj").remove(key);
            } else {
                av[key] = json!(match key {
                    "mode" => "executable",
                    "drive_key" => "mine/other",
                    _ => "text/plain",
                });
            }
            assert_eq!(
                filter_page(page, params, false),
                json!([]),
                "malformed decision-15 field `{scenario}[{idx}].{key}` must be rejected"
            );
        }

        // Known live directory followed immediately by `restore` must fail lifecycle replay.
        let event_header = |ev_id: &str, seq: &str, descriptor: &str, op_count: u32| -> Value {
            json!({
                "id": ev_id, "domain": domain, "seq": seq, "page_key": "mine/2025-11",
                "descriptor": descriptor, "request_id": ev_id, "request_digest": "1".repeat(64),
                "actor_id": "person:ana", "client_id": "device", "origin_class": "human",
                "origin_actor": null, "origin_chain": null, "context_id": null,
                "approval_id": null, "approval_basis": {"basis": "direct"},
                "proposal_id": null, "change_set_id": null, "job_id": null,
                "job_ordinal": null, "job_attempt_id": null, "reverses_event_id": null,
                "event_time_ms": null, "recorded_at_ms": 1_795_478_400_000_i64,
                "op_count": op_count, "delta_digest": "2".repeat(64)
            })
        };
        let dir_params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("root")}});
        let dir_page = json!({
            "events": [
                {
                    "event": event_header(&ulid_of("ev1"), "1", "files.change", 1),
                    "ops": [{
                        "id": format!("{}/0", ulid_of("ev1")), "domain": domain,
                        "event_id": ulid_of("ev1"), "ordinal": 0, "page_key": "mine/2025-11",
                        "entity_type": "entry", "entity_id": ulid_of("root"), "operation": "create",
                        "before_revision": null, "after_revision": "1", "before_value": null,
                        "before_content_id": null, "after_content_id": null,
                        "after_value": {
                            "kind": "dir", "drive_key": "mine/notes", "parent_id": ulid_of("root"),
                            "name": "notes", "name_fold": "notes", "content_id": null,
                            "size": null, "media_type": null, "mtime_ms": null,
                            "mode": "normal", "lifecycle": "live"
                        }
                    }]
                },
                {
                    "event": event_header(&ulid_of("ev2"), "2", "files.change", 1),
                    "ops": [{
                        "id": format!("{}/0", ulid_of("ev2")), "domain": domain,
                        "event_id": ulid_of("ev2"), "ordinal": 0, "page_key": "mine/2025-11",
                        "entity_type": "entry", "entity_id": ulid_of("root"), "operation": "restore",
                        "before_revision": "1", "after_revision": "2",
                        "before_value": {"lifecycle": "deleted"}, "after_value": {"lifecycle": "live"},
                        "before_content_id": null, "after_content_id": null
                    }]
                }
            ],
            "scanned_through": "2"
        });
        assert_eq!(
            filter_page(dir_page, dir_params, true),
            json!([]),
            "restore of live known directory must fail lifecycle replay"
        );

        // Missing envelope fields or u32-overflow ordinal on review ops must be dropped.
        let mut ack_ev = event_header(&ulid_of("ev8"), "8", "files.acknowledge", 1);
        ack_ev["actor_id"] = json!("person:reviewer");
        let base_review = json!({
            "events": [{
                "event": ack_ev,
                "ops": [{
                    "id": format!("{}/0", ulid_of("ev8")), "domain": domain,
                    "event_id": ulid_of("ev8"), "ordinal": 0, "page_key": "mine/2025-11",
                    "entity_type": "review", "entity_id": ulid_of("rev1"), "operation": "create",
                    "before_revision": null, "after_revision": "1", "before_value": null,
                    "before_content_id": null, "after_content_id": null,
                    "after_value": {
                        "target_event_id": ulid_of("ev1"),
                        "kind": "acknowledgement",
                        "reviewer_actor": "person:reviewer"
                    }
                }]
            }],
            "scanned_through": "8"
        });
        let rev_params = json!({"version": 1, "after": "0", "limit": 50});
        assert_eq!(
            filter_page(base_review.clone(), rev_params.clone(), false)
                .as_array()
                .expect("events")
                .len(),
            1
        );
        for key in [
            "id", "domain", "event_id", "page_key", "ordinal", "overflow",
        ] {
            let mut mutated = base_review.clone();
            let op = mutated["events"][0]["ops"][0].as_object_mut().expect("op");
            if key == "overflow" {
                op.insert("ordinal".to_owned(), json!(4_294_967_296_u64));
            } else {
                op.remove(key);
            }
            assert_eq!(
                filter_page(mutated, rev_params.clone(), false),
                json!([]),
                "review missing/overflowing `{key}` must be dropped"
            );
        }

        // Duplicate ordinal/id or conflicting final drive keys on nested carries must fail closed.
        {
            let mut m = Manifest {
                domain: domain.to_owned(),
                ..Default::default()
            };
            m.objects.insert(old.clone());
            let run = |m: &mut Manifest, n: &str, ops: Value| {
                let srv: Server = serde_json::from_value(json!({
                    "event_id": ulid_of(&format!("ev{n}")),
                    "recorded_at_ms": 1_795_478_400_000_i64,
                    "client_id": "device"
                }))
                .expect("server");
                evaluate(
                    m,
                    &actor,
                    "files.change",
                    &json!({
                        "version": 1,
                        "request_id": ulid_of(&format!("req{n}")),
                        "payload": {"operations": ops}
                    }),
                    &srv,
                )
                .expect("evaluate");
            };
            run(
                &mut m,
                "1",
                json!([
                    {"op": "create", "kind": "dir", "id": ulid_of("root"), "name": "notes"},
                    {"op": "create", "kind": "dir", "id": ulid_of("dest"), "name": "dest"},
                    {"op": "create", "kind": "dir", "id": ulid_of("sub"), "parent_id": ulid_of("root"), "name": "sub"},
                    {"op": "create", "kind": "dir", "id": ulid_of("outer"), "parent_id": ulid_of("dest"), "name": "outer"},
                    {"op": "create", "kind": "file", "id": ulid_of("child"), "parent_id": ulid_of("sub"), "name": "old.bin", "content_id": old, "size": 3}
                ]),
            );
            run(
                &mut m,
                "2",
                json!([
                    {"op": "move", "id": ulid_of("sub"), "parent_id": ulid_of("outer"), "name": "sub", "expected_revision": "1"},
                    {"op": "move", "id": ulid_of("outer"), "parent_id": ulid_of("root"), "name": "outer", "expected_revision": "1"}
                ]),
            );
            let params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("child")}});
            let page =
                serde_json::to_value(history(&m, &actor, &params).expect("history")).expect("json");
            let mut dupe = page.clone();
            dupe["events"][1]["ops"][1] = dupe["events"][1]["ops"][0].clone();
            let mut divergent = page;
            divergent["events"][1]["ops"][1]["after_value"]["drive_key"] = json!("mine/dest");
            assert_eq!(filter_page(dupe, params.clone(), false), json!([]));
            assert_eq!(filter_page(divergent, params, false), json!([]));
        }

        // Entry-kind invariants: file move to null media_type, dir move changing media_type,
        // and executable dir create must all be rejected.
        {
            let file_params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("child")}});
            let mut m = Manifest {
                domain: domain.to_owned(),
                ..Default::default()
            };
            m.objects.insert(old.clone());
            let run = |m: &mut Manifest, n: &str, ops: Value| {
                let srv: Server = serde_json::from_value(json!({
                    "event_id": ulid_of(&format!("ev{n}")),
                    "recorded_at_ms": 1_795_478_400_000_i64,
                    "client_id": "device"
                }))
                .expect("server");
                evaluate(
                    m,
                    &actor,
                    "files.change",
                    &json!({
                        "version": 1,
                        "request_id": ulid_of(&format!("req{n}")),
                        "payload": {"operations": ops}
                    }),
                    &srv,
                )
                .expect("evaluate");
            };
            run(
                &mut m,
                "1",
                json!([
                    {"op": "create", "kind": "dir", "id": ulid_of("root"), "name": "notes"},
                    {"op": "create", "kind": "file", "id": ulid_of("child"), "parent_id": ulid_of("root"),
                        "name": "old.bin", "content_id": old, "size": 3}
                ]),
            );
            run(
                &mut m,
                "2",
                json!([{"op": "move", "id": ulid_of("child"), "parent_id": ulid_of("root"),
                    "name": "new.bin", "expected_revision": "1"}]),
            );
            let mut null_mt =
                serde_json::to_value(history(&m, &actor, &file_params).expect("history"))
                    .expect("json");
            null_mt["events"][1]["ops"][0]["before_value"]["media_type"] =
                json!("application/octet-stream");
            null_mt["events"][1]["ops"][0]["after_value"]["media_type"] = Value::Null;
            assert_eq!(filter_page(null_mt, file_params, false), json!([]));

            let sub_params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("sub")}});
            let dir_base = json!({
                "events": [
                    {
                        "event": event_header(&ulid_of("ev1"), "1", "files.change", 1),
                        "ops": [{
                            "id": format!("{}/0", ulid_of("ev1")), "domain": domain,
                            "event_id": ulid_of("ev1"), "ordinal": 0, "page_key": "mine/2025-11",
                            "entity_type": "entry", "entity_id": ulid_of("sub"), "operation": "create",
                            "before_revision": null, "after_revision": "1", "before_value": null,
                            "before_content_id": null, "after_content_id": null,
                            "after_value": {
                                "kind": "dir", "drive_key": "mine/notes", "parent_id": ulid_of("root"),
                                "name": "sub", "name_fold": "sub", "content_id": null,
                                "size": null, "media_type": null, "mtime_ms": null,
                                "mode": "normal", "lifecycle": "live"
                            }
                        }]
                    },
                    {
                        "event": event_header(&ulid_of("ev2"), "2", "files.change", 1),
                        "ops": [{
                            "id": format!("{}/0", ulid_of("ev2")), "domain": domain,
                            "event_id": ulid_of("ev2"), "ordinal": 0, "page_key": "mine/2025-11",
                            "entity_type": "entry", "entity_id": ulid_of("sub"), "operation": "move",
                            "before_revision": "1", "after_revision": "2",
                            "before_content_id": null, "after_content_id": null,
                            "before_value": {"parent_id": ulid_of("root"), "name": "sub", "name_fold": "sub"},
                            "after_value": {"parent_id": ulid_of("root"), "name": "sub2", "name_fold": "sub2"}
                        }]
                    }
                ],
                "scanned_through": "2"
            });
            assert_eq!(
                filter_page(dir_base.clone(), sub_params.clone(), false),
                dir_base["events"]
            );
            let mut exec_dir = dir_base.clone();
            exec_dir["events"][0]["ops"][0]["after_value"]["mode"] = json!("executable");
            assert_eq!(filter_page(exec_dir, sub_params.clone(), false), json!([]));
            let mut mt_dir = dir_base;
            mt_dir["events"][1]["ops"][0]["before_value"]["media_type"] = json!("text/plain");
            mt_dir["events"][1]["ops"][0]["after_value"]["media_type"] = json!("image/png");
            assert_eq!(filter_page(mt_dir, sub_params, false), json!([]));
        }

        // Round-13 invariants: review event framing, ordinal < op_count, and explicit
        // rename-carry drive_key consistency.
        {
            // Review event with wrong parent event_id, duplicate ordinal, or descending ordinals.
            let mut wrong_ev = base_review.clone();
            wrong_ev["events"][0]["event"]["id"] = json!(ulid_of("other"));
            let mut dupe_ord = base_review.clone();
            let op0 = dupe_ord["events"][0]["ops"][0].clone();
            dupe_ord["events"][0]["ops"]
                .as_array_mut()
                .expect("ops")
                .push(op0);
            dupe_ord["events"][0]["event"]["op_count"] = json!(2);
            let mut desc_ord = dupe_ord.clone();
            desc_ord["events"][0]["ops"][0]["ordinal"] = json!(1);
            desc_ord["events"][0]["ops"][0]["id"] = json!(format!("{}/1", ulid_of("ev8")));
            for bad in [wrong_ev, dupe_ord, desc_ord] {
                assert_eq!(filter_page(bad, rev_params.clone(), false), json!([]));
            }

            // Ordinal == op_count (out of zero-based range) and explicit rename-carry drive errors.
            let mut m = Manifest {
                domain: domain.to_owned(),
                ..Default::default()
            };
            m.objects.insert(old.clone());
            let run = |m: &mut Manifest, n: &str, ops: Value| {
                let srv: Server = serde_json::from_value(json!({
                    "event_id": ulid_of(&format!("ev{n}")),
                    "recorded_at_ms": 1_795_478_400_000_i64,
                    "client_id": "device"
                }))
                .expect("server");
                evaluate(
                    m,
                    &actor,
                    "files.change",
                    &json!({
                        "version": 1,
                        "request_id": ulid_of(&format!("req{n}")),
                        "payload": {"operations": ops}
                    }),
                    &srv,
                )
                .expect("evaluate");
            };
            run(
                &mut m,
                "1",
                json!([
                    {"op": "create", "kind": "dir", "id": ulid_of("root"), "name": "notes"},
                    {"op": "create", "kind": "dir", "id": ulid_of("dest"), "name": "dest"},
                    {"op": "create", "kind": "dir", "id": ulid_of("sub"), "parent_id": ulid_of("root"), "name": "sub"},
                    {"op": "create", "kind": "file", "id": ulid_of("child"), "parent_id": ulid_of("sub"), "name": "old.bin", "content_id": old, "size": 3}
                ]),
            );
            run(
                &mut m,
                "2",
                json!([
                    {"op": "move", "id": ulid_of("child"), "parent_id": ulid_of("sub"), "name": "new.bin", "expected_revision": "1"},
                    {"op": "move", "id": ulid_of("sub"), "parent_id": ulid_of("dest"), "name": "sub", "expected_revision": "1"}
                ]),
            );
            let params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("child")}});
            let page =
                serde_json::to_value(history(&m, &actor, &params).expect("history")).expect("json");
            let mut wrong_before = page.clone();
            wrong_before["events"][1]["ops"][0]["before_value"]["drive_key"] = json!("mine/other");
            let mut missing_dk = page.clone();
            for v in ["before_value", "after_value"] {
                missing_dk["events"][1]["ops"][0][v]
                    .as_object_mut()
                    .expect("obj")
                    .remove("drive_key");
            }
            let mut wrong_after = page.clone();
            wrong_after["events"][1]["ops"][0]["after_value"]["drive_key"] = json!("mine/other");
            let mut wrong_carried = page.clone();
            wrong_carried["events"][1]["ops"][1]["before_value"]["drive_key"] = json!("mine/other");
            let mut oob_ord = page;
            let op_count = oob_ord["events"][1]["event"]["op_count"]
                .as_u64()
                .expect("op_count");
            oob_ord["events"][1]["ops"][1]["ordinal"] = json!(op_count);
            oob_ord["events"][1]["ops"][1]["id"] = json!(format!("{}/{op_count}", ulid_of("ev2")));
            for bad in [
                wrong_before,
                missing_dk,
                wrong_after,
                wrong_carried,
                oob_ord,
            ] {
                assert_eq!(filter_page(bad, params.clone(), false), json!([]));
            }
        }

        // Round-14 invariants: required/bounded `op_count`, same-parent & earlier-carry
        // drive checks, underfilled unfiltered events, and renumbered ordinals after
        // stripping private ops.
        {
            let run_writer = |kind: &str, entity: Option<&str>| -> (Value, Value, String) {
                let mut m = Manifest {
                    domain: domain.to_owned(),
                    ..Default::default()
                };
                m.roles.insert(
                    "person:ana".into(),
                    serde_json::from_value(json!("owner")).expect("role"),
                );
                let body = if kind == "private" {
                    "a #private\n"
                } else {
                    "old"
                };
                let body_cid = cid(body.as_bytes());
                m.objects.insert(body_cid.clone());
                let exec = |m: &mut Manifest, n: &str, desc: &str, payload: Value| {
                    let srv: Server = serde_json::from_value(json!({
                        "event_id": ulid_of(&format!("r14ev{n}")),
                        "review_id": ulid_of("r14revA"),
                        "review_ids": [ulid_of("r14revB")],
                        "recorded_at_ms": 1_795_478_400_000_i64,
                        "client_id": "device"
                    }))
                    .expect("server");
                    evaluate(
                        m,
                        &actor,
                        desc,
                        &json!({"version": 1, "request_id": ulid_of(&format!("r14req{n}")), "payload": payload}),
                        &srv,
                    )
                    .expect("evaluate");
                };
                exec(
                    &mut m,
                    "1",
                    "files.change",
                    json!({"operations": [
                        {"op": "create", "kind": "dir", "id": ulid_of("r14root"), "name": "notes"},
                        {"op": "create", "kind": "dir", "id": ulid_of("r14dest"), "name": "dest"},
                        {"op": "create", "kind": "dir", "id": ulid_of("r14third"), "name": "third"},
                        {"op": "create", "kind": "dir", "id": ulid_of("r14sub"), "parent_id": ulid_of("r14root"), "name": "sub"},
                        {"op": "create", "kind": "file", "id": ulid_of("r14child"), "parent_id": ulid_of("r14sub"),
                         "name": if kind == "private" { "child.md" } else { "old.bin" },
                         "content_id": body_cid, "size": body.len()}
                    ]}),
                );
                let carry = json!({"op": "move", "id": ulid_of("r14sub"), "parent_id": ulid_of("r14dest"), "name": "sub", "expected_revision": "1"});
                let mv = |parent: &str| {
                    json!({"op": "move", "id": ulid_of("r14child"), "parent_id": ulid_of(parent),
                           "name": if kind == "private" { "new.md" } else { "new.bin" }, "expected_revision": "1"})
                };
                let ops = match kind {
                    "carry-third" => json!([carry, mv("r14third")]),
                    "carry-rename" => json!([carry, mv("r14sub")]),
                    _ => json!([mv("r14sub")]),
                };
                exec(&mut m, "2", "files.change", json!({"operations": ops}));
                if kind == "ack" {
                    let targets = ["r14ev1", "r14ev2"].map(|e| {
                        json!({"target_event_id": ulid_of(e), "target_delta_digest": m.events[&ulid_of(e)].0.delta_digest})
                    });
                    exec(
                        &mut m,
                        "3",
                        "files.acknowledge",
                        json!({"targets": targets}),
                    );
                } else if kind == "reverse" || kind == "private" {
                    exec(
                        &mut m,
                        "3",
                        "files.reverse",
                        json!({"event_id": ulid_of("r14ev2")}),
                    );
                }
                let mut params = json!({"version": 1, "after": "0", "limit": 50});
                if let Some(e) = entity {
                    params["filter"] = json!({"entity_id": ulid_of(e)});
                }
                (
                    serde_json::to_value(history(&m, &actor, &params).expect("history"))
                        .expect("json"),
                    params,
                    body_cid,
                )
            };

            // 1. Valid controls pass verbatim.
            for kind in ["rename", "carry-third", "carry-rename", "ack", "reverse"] {
                let (page, params, _) = run_writer(kind, None);
                assert_eq!(
                    filter_page(page.clone(), params, false),
                    page["events"],
                    "control {kind}"
                );
            }

            // 2. Missing, null, or over-bound `op_count` rejected for both entry & review events.
            for review in [false, true] {
                let (base, params, _) = if review {
                    run_writer("ack", Some("r14revB"))
                } else {
                    run_writer("carry-third", Some("r14child"))
                };
                let idx = usize::from(!review);
                for mode in ["missing", "null", "over128", "inflated"] {
                    let mut bad = base.clone();
                    let ev = &mut bad["events"][idx];
                    match mode {
                        "missing" => {
                            ev["event"].as_object_mut().expect("ev").remove("op_count");
                        }
                        "null" => ev["event"]["op_count"] = Value::Null,
                        "over128" => {
                            ev["event"]["op_count"] = json!(129);
                            ev["ops"][0]["ordinal"] = json!(128);
                            ev["ops"][0]["id"] = json!(format!(
                                "{}/128",
                                ev["ops"][0]["event_id"].as_str().expect("id")
                            ));
                        }
                        _ => {
                            ev["event"]["op_count"] = json!(u32::MAX);
                            ev["ops"][0]["ordinal"] = json!(u32::MAX - 1);
                            ev["ops"][0]["id"] = json!(format!(
                                "{}/{}",
                                ev["ops"][0]["event_id"].as_str().expect("id"),
                                u32::MAX - 1
                            ));
                        }
                    }
                    assert_eq!(
                        filter_page(bad, params.clone(), false),
                        json!([]),
                        "op_count {review} {mode}"
                    );
                }
            }

            // 3. Earlier carry + impossible explicit before_drive_key (`carry-third`, `carry-rename`).
            for kind in ["carry-third", "carry-rename"] {
                let (mut bad, params, _) = run_writer(kind, Some("r14child"));
                let ops = bad["events"][1]["ops"].as_array_mut().expect("ops");
                ops[1]["before_value"]["drive_key"] = ops[0]["before_value"]["drive_key"].clone();
                ops[1]["after_value"]["drive_key"] = ops[0]["after_value"]["drive_key"].clone();
                assert_eq!(
                    filter_page(bad, params, false),
                    json!([]),
                    "earlier carry {kind}"
                );
            }

            // 4. Same-parent rename with fabricated drive_key rejected.
            {
                let (mut bad, params, _) = run_writer("rename", Some("r14child"));
                let op = &mut bad["events"][1]["ops"][0];
                op["before_value"]["drive_key"] = json!("mine/notes");
                op["after_value"]["drive_key"] = json!("mine/dest");
                assert_eq!(filter_page(bad, params, false), json!([]));
            }

            // 5. Underfilled unfiltered events (`ops.len() < op_count`) dropped for ack & reverse.
            for kind in ["ack", "reverse"] {
                let (mut bad, params, _) = run_writer(kind, None);
                bad["events"][2]["ops"]
                    .as_array_mut()
                    .expect("ops")
                    .remove(0);
                let shown = filter_page(bad, params, false);
                assert!(
                    !shown
                        .as_array()
                        .expect("events")
                        .iter()
                        .any(|e| e["event"]["seq"] == "3"),
                    "underfilled {kind} must drop seq 3: {shown}"
                );
            }

            // 6. Stripping a private op from `files.reverse` renumbers kept ops (`ordinal < op_count`,
            // matching `id = "<ev>/<ordinal>"`, and valid under `check_event`).
            {
                let (page, params, priv_cid) = run_writer("private", None);
                let tables = Arc::new(Tables::new());
                for row in [
                    json!({"id": ulid_of("r14root"), "domain": domain, "drive_key": "mine/notes",
                           "parent_id": ulid_of("r14root"), "kind": "dir", "name": "notes", "lifecycle": "live"}),
                    json!({"id": ulid_of("r14sub"), "domain": domain, "drive_key": "mine/notes",
                           "parent_id": ulid_of("r14root"), "kind": "dir", "name": "sub", "lifecycle": "live"}),
                    json!({"id": ulid_of("r14child"), "domain": domain, "drive_key": "mine/notes",
                           "parent_id": ulid_of("r14sub"), "kind": "file", "name": "child.md",
                           "content_id": priv_cid, "size": 11, "lifecycle": "live"}),
                ] {
                    tables.put("files_entries", row);
                }
                *tables.remote.lock().expect("remote") =
                    vec![page.as_object().expect("obj").clone()];
                let door = Door::new(None, Arc::new(EmptyTexts));
                let lesser = door.source(
                    "https://example.invalid",
                    &Source {
                        database: domain.to_owned(),
                        replica: tables,
                        actor: "ana".to_owned(),
                        client: "device".to_owned(),
                    },
                );
                let rows = lesser
                    .replica
                    .remote_query("files.history", params)
                    .expect("filtered private reverse");
                let ev3 = rows[0]["events"]
                    .as_array()
                    .expect("events")
                    .iter()
                    .find(|e| e["event"]["seq"] == "3")
                    .expect("seq 3 review survives");
                assert_eq!(ev3["event"]["op_count"], json!(1));
                assert_eq!(ev3["ops"].as_array().expect("ops").len(), 1);
                assert_eq!(ev3["ops"][0]["entity_type"], json!("review"));
                assert_eq!(ev3["ops"][0]["ordinal"], json!(0));
                assert_eq!(
                    ev3["ops"][0]["id"],
                    json!(format!("{}/0", ulid_of("r14ev3")))
                );
                assert!(
                    keeper_files_api::rules::check_event(&ev3["event"], &ev3["ops"]).is_ok(),
                    "filtered reversal event must stay valid under check_event: {ev3}"
                );
            }

            // Round-15 invariants: full reversal validation (129-op control, reserved review
            // slot, target/kind/descriptor checks), impossible rename-then-carry round trip,
            // and closed `rows::Event` header checks on review-only events.
            {
                // 1. Reversal header & slot invariants (all 10 descriptor/target/position modes).
                for mode in [
                    "null-target",
                    "absent-target",
                    "other-target",
                    "missing-descriptor",
                    "numeric-descriptor",
                    "nonreverse",
                    "bad-target",
                    "wrong-kind",
                    "wrong-position",
                    "no-review",
                ] {
                    let (mut bad, params, _) = run_writer("reverse", None);
                    let e = &mut bad["events"][2];
                    match mode {
                        "null-target" => e["event"]["reverses_event_id"] = Value::Null,
                        "absent-target" => {
                            e["event"]
                                .as_object_mut()
                                .expect("ev")
                                .remove("reverses_event_id");
                        }
                        "other-target" => {
                            e["event"]["reverses_event_id"] = json!(ulid_of("r14ev1"))
                        }
                        "missing-descriptor" => {
                            e["event"].as_object_mut().expect("ev").remove("descriptor");
                        }
                        "numeric-descriptor" => e["event"]["descriptor"] = json!(42),
                        "nonreverse" => e["event"]["descriptor"] = json!("files.change"),
                        "bad-target" => e["event"]["reverses_event_id"] = json!("oops"),
                        "wrong-kind" => {
                            e["ops"][1]["after_value"]["kind"] = json!("acknowledgement");
                        }
                        "wrong-position" => {
                            let ops = e["ops"].as_array_mut().expect("ops");
                            ops.reverse();
                            ops[0]["ordinal"] = json!(0);
                            ops[0]["id"] = json!(format!("{}/0", ulid_of("r14ev3")));
                            ops[1]["ordinal"] = json!(1);
                            ops[1]["id"] = json!(format!("{}/1", ulid_of("r14ev3")));
                        }
                        _ => {
                            e["ops"].as_array_mut().expect("ops").pop();
                            e["event"]["op_count"] = json!(1);
                        }
                    }
                    let shown = filter_page(bad, params, false);
                    assert!(
                        !shown
                            .as_array()
                            .expect("events")
                            .iter()
                            .any(|ev| ev["event"]["seq"] == "3"),
                        "invalid reversal `{mode}` must be dropped: {shown}"
                    );
                }

                // 2. Entity-filtered reversal entry cannot occupy reserved trailing review slot.
                for count in [2_u64, 129_u64] {
                    let (mut bad, params, _) = run_writer("reverse", Some("r14child"));
                    let e = &mut bad["events"][2];
                    e["event"]["op_count"] = json!(count);
                    e["ops"][0]["ordinal"] = json!(count - 1);
                    e["ops"][0]["id"] = json!(format!("{}/{}", ulid_of("r14ev3"), count - 1));
                    assert_eq!(
                        filter_page(bad, params, false),
                        json!([]),
                        "entry in reserved reversal slot {count} must fail closed"
                    );
                }

                // 3. Genuine 129-op reversal passes, while all-entry or swapped-slot 129-op fails.
                let mut m129 = Manifest {
                    domain: domain.to_owned(),
                    ..Default::default()
                };
                m129.roles.insert(
                    "person:ana".into(),
                    serde_json::from_value(json!("owner")).expect("role"),
                );
                let run129 = |m: &mut Manifest, n: &str, desc: &str, payload: Value| {
                    let srv: Server = serde_json::from_value(json!({
                        "event_id": ulid_of(&format!("f129e{n}")),
                        "review_id": ulid_of("f129rev"),
                        "recorded_at_ms": 1_795_478_400_000_i64,
                        "client_id": "device"
                    }))
                    .expect("server");
                    evaluate(
                        m,
                        &actor,
                        desc,
                        &json!({"version": 1, "request_id": ulid_of(&format!("f129r{n}")), "payload": payload}),
                        &srv,
                    )
                    .expect("evaluate");
                };
                run129(
                    &mut m129,
                    "1",
                    "files.change",
                    json!({"operations": [{"op": "create", "kind": "dir", "id": ulid_of("f129root"), "name": "notes"}]}),
                );
                let creates: Vec<Value> = (0..128)
                    .map(|i| {
                        json!({"op": "create", "kind": "dir", "id": ulid_of(&format!("f129d{i}")),
                               "name": format!("d{i}"), "parent_id": ulid_of("f129root")})
                    })
                    .collect();
                run129(
                    &mut m129,
                    "2",
                    "files.change",
                    json!({"operations": creates}),
                );
                run129(
                    &mut m129,
                    "3",
                    "files.reverse",
                    json!({"event_id": ulid_of("f129e2")}),
                );
                let p129 = json!({"version": 1, "after": "0", "limit": 50});
                let full129 = serde_json::to_value(history(&m129, &actor, &p129).expect("history"))
                    .expect("json");
                assert_eq!(
                    filter_page(full129.clone(), p129.clone(), false),
                    full129["events"]
                );
                let mut all_entries = full129.clone();
                let op127 = all_entries["events"][2]["ops"][127].clone();
                all_entries["events"][2]["ops"][128] = op127;
                all_entries["events"][2]["ops"][128]["entity_id"] = json!(ulid_of("f129root"));
                all_entries["events"][2]["ops"][128]["ordinal"] = json!(128);
                all_entries["events"][2]["ops"][128]["id"] =
                    json!(format!("{}/128", ulid_of("f129e3")));
                let mut swapped_slot = full129;
                swapped_slot["events"][2]["ops"]
                    .as_array_mut()
                    .expect("ops")
                    .swap(127, 128);
                for slot in [127_u64, 128_u64] {
                    swapped_slot["events"][2]["ops"][slot as usize]["ordinal"] = json!(slot);
                    swapped_slot["events"][2]["ops"][slot as usize]["id"] =
                        json!(format!("{}/{slot}", ulid_of("f129e3")));
                }
                for bad in [all_entries, swapped_slot] {
                    let shown = filter_page(bad, p129.clone(), false);
                    assert!(
                        !shown
                            .as_array()
                            .expect("events")
                            .iter()
                            .any(|ev| ev["event"]["seq"] == "3"),
                        "invalid 129-op reversal must be dropped"
                    );
                }

                // 4. Impossible same-parent rename + single carry round trip to original drive.
                let mut m_rc = Manifest {
                    domain: domain.to_owned(),
                    ..Default::default()
                };
                m_rc.objects.insert(old.clone());
                let run_rc = |m: &mut Manifest, n: &str, ops: Value| {
                    let srv: Server = serde_json::from_value(json!({
                        "event_id": ulid_of(&format!("rce{n}")),
                        "recorded_at_ms": 1_795_478_400_000_i64,
                        "client_id": "device"
                    }))
                    .expect("server");
                    evaluate(
                        m,
                        &actor,
                        "files.change",
                        &json!({"version": 1, "request_id": ulid_of(&format!("rcr{n}")), "payload": {"operations": ops}}),
                        &srv,
                    )
                    .expect("evaluate");
                };
                run_rc(
                    &mut m_rc,
                    "1",
                    json!([
                        {"op": "create", "kind": "dir", "id": ulid_of("rcroot"), "name": "notes"},
                        {"op": "create", "kind": "dir", "id": ulid_of("rcdest"), "name": "dest"},
                        {"op": "create", "kind": "dir", "id": ulid_of("rcsub"), "parent_id": ulid_of("rcroot"), "name": "sub"},
                        {"op": "create", "kind": "file", "id": ulid_of("rcchild"), "parent_id": ulid_of("rcsub"), "name": "old.bin", "content_id": old, "size": 3}
                    ]),
                );
                run_rc(
                    &mut m_rc,
                    "2",
                    json!([
                        {"op": "move", "id": ulid_of("rcchild"), "parent_id": ulid_of("rcsub"), "name": "new.bin", "expected_revision": "1"},
                        {"op": "move", "id": ulid_of("rcsub"), "parent_id": ulid_of("rcdest"), "name": "sub", "expected_revision": "1"}
                    ]),
                );
                let rc_params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("rcchild")}});
                let mut rc_bad =
                    serde_json::to_value(history(&m_rc, &actor, &rc_params).expect("history"))
                        .expect("json");
                for k in ["before_value", "after_value"] {
                    rc_bad["events"][1]["ops"][0][k]
                        .as_object_mut()
                        .expect("obj")
                        .remove("drive_key");
                }
                rc_bad["events"][1]["ops"][1]["after_value"]["drive_key"] =
                    rc_bad["events"][1]["ops"][1]["before_value"]["drive_key"].clone();
                assert_eq!(filter_page(rc_bad, rc_params, false), json!([]));

                // 5. Closed `rows::Event` header validation on review-only events.
                for mode in [
                    "missing-seq",
                    "numeric-seq",
                    "null-seq",
                    "missing-descriptor",
                    "numeric-descriptor",
                    "extra",
                ] {
                    let (mut bad, params, _) = run_writer("ack", Some("r14revB"));
                    let e = &mut bad["events"][0];
                    match mode {
                        "missing-seq" => {
                            e["event"].as_object_mut().expect("ev").remove("seq");
                        }
                        "numeric-seq" => e["event"]["seq"] = json!(3),
                        "null-seq" => e["event"]["seq"] = Value::Null,
                        "missing-descriptor" => {
                            e["event"].as_object_mut().expect("ev").remove("descriptor");
                        }
                        "numeric-descriptor" => e["event"]["descriptor"] = json!(30),
                        _ => e["event"]["extra"] = json!("field"),
                    }
                    assert_eq!(
                        filter_page(bad, params, false),
                        json!([]),
                        "invalid review header `{mode}` must be rejected"
                    );
                }
            }

            // Round-16 invariants: person-approved job proposal (`files.decide` with
            // `origin_class: "human"` + `approval_basis: "proposal"` + job columns),
            // no-create reversal, unique ack targets, ack reviewer/origin/basis/request_id,
            // page-level cursor/sequence/filter checks, and fail-closed missing `events`.
            {
                use keeper_files_api::rules::{decide, propose};

                // 1. Writer-generated job proposal approved by a person (`files.decide`) passes.
                let job_caller: keeper_files_api::caller::Caller = serde_json::from_value(json!({
                    "kind": "job",
                    "actor_id": "job:test",
                    "grant": {"grant_id": ulid_of("r16grt"), "grant_revision": "1"},
                    "files": [{"roots": [ulid_of("r16rt")], "classes": ["write"], "mode": "propose"}]
                }))
                .expect("job caller");
                let mut m_job = Manifest {
                    domain: domain.to_owned(),
                    ..Default::default()
                };
                m_job.roles.insert(
                    "person:ana".into(),
                    serde_json::from_value(json!("owner")).expect("role"),
                );
                let srv_of = |n: &str| -> Server {
                    serde_json::from_value(json!({
                        "event_id": ulid_of(&format!("r16ev{n}")),
                        "recorded_at_ms": 1_795_478_400_000_i64,
                        "client_id": "device"
                    }))
                    .expect("server")
                };
                evaluate(
                    &mut m_job,
                    &actor,
                    "files.change",
                    &json!({"version": 1, "request_id": ulid_of("r16rq1"), "payload": {"operations": [
                        {"op": "create", "kind": "dir", "id": ulid_of("r16rt"), "name": "notes"},
                        {"op": "create", "kind": "dir", "id": ulid_of("r16sb"), "parent_id": ulid_of("r16rt"), "name": "old"}
                    ]}}),
                    &srv_of("1"),
                )
                .expect("seed dir");
                let prop = propose(
                    &mut m_job,
                    &job_caller,
                    &json!({
                        "version": 1,
                        "request_id": ulid_of("r16rq2"),
                        "job": {"job_id": ulid_of("r16jb"), "ordinal": 1, "attempt_id": ulid_of("r16at")},
                        "payload": {
                            "proposal_id": ulid_of("r16pr"),
                            "base_revision": null,
                            "reviewers": ["person:ana"],
                            "expires_at_ms": null,
                            "change": {"operations": [
                                {"op": "move", "id": ulid_of("r16sb"), "parent_id": ulid_of("r16rt"), "name": "new", "expected_revision": "1"}
                            ]}
                        }
                    }),
                    &srv_of("2"),
                )
                .expect("propose");
                decide(
                    &mut m_job,
                    &actor,
                    &json!({
                        "version": 1,
                        "request_id": ulid_of("r16rq3"),
                        "payload": {"decisions": [{
                            "proposal_id": ulid_of("r16pr"),
                            "proposal_revision": "1",
                            "proposal_digest": prop.proposal_digest,
                            "decision": "approve"
                        }]}
                    }),
                    &srv_of("3"),
                )
                .expect("decide");
                let job_params = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": ulid_of("r16sb")}});
                let job_page =
                    serde_json::to_value(history(&m_job, &actor, &job_params).expect("history"))
                        .expect("json");
                assert_eq!(
                    job_page["events"][1]["event"]["descriptor"],
                    json!("files.decide")
                );
                assert_eq!(
                    job_page["events"][1]["event"]["origin_class"],
                    json!("human")
                );
                assert_eq!(
                    job_page["events"][1]["event"]["job_id"],
                    json!(ulid_of("r16jb"))
                );
                assert_eq!(
                    filter_page(job_page.clone(), job_params, false),
                    job_page["events"],
                    "person-approved job proposal must remain visible"
                );

                // 2. Reversal cannot contain an entry `create`.
                let (mut rev_create, rev_p, _) = run_writer("reverse", Some("r14child"));
                let mut item = rev_create["events"][0].clone();
                item["event"]["descriptor"] = json!("files.reverse");
                item["event"]["reverses_event_id"] = json!(ulid_of("r16pv"));
                item["event"]["seq"] = json!("2");
                item["event"]["op_count"] = json!(2);
                item["ops"][0]["ordinal"] = json!(0);
                item["ops"][0]["id"] = json!(format!(
                    "{}/0",
                    item["ops"][0]["event_id"].as_str().expect("id")
                ));
                rev_create["events"] = json!([item]);
                assert_eq!(filter_page(rev_create, rev_p, false), json!([]));

                // 3. Duplicate acknowledgement targets dropped.
                let (mut dup_ack, dup_p, _) = run_writer("ack", None);
                let ack_ops = dup_ack["events"][2]["ops"].as_array_mut().expect("ops");
                for k in ["target_event_id", "target_delta_digest"] {
                    ack_ops[1]["after_value"][k] = ack_ops[0]["after_value"][k].clone();
                }
                let shown_dup = filter_page(dup_ack, dup_p, false);
                assert!(
                    !shown_dup
                        .as_array()
                        .expect("events")
                        .iter()
                        .any(|ev| ev["event"]["seq"] == "3"),
                    "duplicate ack targets must be dropped"
                );

                // 4. Review-only page ordering, cursor, filter, and ack-specific checks.
                for mode in [
                    "after",
                    "past-scanned",
                    "full-cursor",
                    "duplicate-seq",
                    "wrong-actor",
                    "bad-page",
                    "bad-item",
                    "bad-domain",
                    "bad-page-key",
                    "bad-job",
                    "bad-release",
                    "bad-origin",
                    "bad-basis",
                    "bad-request-id",
                    "wrong-reviewer",
                ] {
                    let (mut page, mut p, _) = run_writer("ack", Some("r14revB"));
                    let ev = &mut page["events"][0];
                    match mode {
                        "after" => p["after"] = json!("3"),
                        "past-scanned" => page["scanned_through"] = json!("2"),
                        "full-cursor" => {
                            p["limit"] = json!(1);
                            page["scanned_through"] = json!("4");
                        }
                        "duplicate-seq" => {
                            let other = ev.clone();
                            page["events"].as_array_mut().expect("events").push(other);
                        }
                        "wrong-actor" => p["filter"]["actor_id"] = json!("person:bob"),
                        "bad-page" => page["extra"] = json!("bad"),
                        "bad-item" => ev["extra"] = json!("bad"),
                        "bad-domain" => ev["ops"][0]["domain"] = json!("other"),
                        "bad-page-key" => ev["ops"][0]["page_key"] = json!("other"),
                        "bad-job" => ev["event"]["job_id"] = json!(ulid_of("r16jb")),
                        "bad-release" => {
                            ev["event"]["approval_basis"] = json!({
                                "basis": "release", "release_id": "r",
                                "released_by_actor": "x", "released_by_client": "y"
                            });
                            ev["event"]["context_id"] = json!(ulid_of("r16cx"));
                        }
                        "bad-origin" => ev["event"]["origin_class"] = json!("agent"),
                        "bad-basis" => ev["event"]["approval_basis"] = json!({"basis": "import"}),
                        "bad-request-id" => ev["event"]["request_id"] = json!("invalid"),
                        _ => ev["ops"][0]["after_value"]["reviewer_actor"] = json!("person:bob"),
                    }
                    assert_eq!(
                        filter_page(page, p, false),
                        json!([]),
                        "invalid review page `{mode}` must be rejected"
                    );
                }

                // 5. Missing or non-array `events` fails closed (returns zero rows).
                for bad_page in [
                    json!({"scanned_through": "0"}),
                    json!({"events": null, "scanned_through": "0"}),
                    json!({"events": {}, "scanned_through": "0", "extra": "unexpected"}),
                ] {
                    let tables = Arc::new(Tables::new());
                    *tables.remote.lock().expect("remote") =
                        vec![bad_page.as_object().expect("obj").clone()];
                    let door = Door::new(None, Arc::new(EmptyTexts));
                    let lesser = door.source(
                        "https://example.invalid",
                        &Source {
                            database: domain.to_owned(),
                            replica: tables,
                            actor: "ana".to_owned(),
                            client: "device".to_owned(),
                        },
                    );
                    let rows = lesser
                        .replica
                        .remote_query(
                            "files.history",
                            json!({"version": 1, "after": "0", "limit": 50}),
                        )
                        .expect("query");
                    assert!(
                        rows.is_empty(),
                        "non-array events must return no rows: {rows:?}"
                    );
                }
            }

            // Round-17 invariants: restrict inherited job columns to `files.decide`,
            // reject malformed page framing whole (never returning an invalid cursor),
            // require complete job triples for `origin_class: "job"`, enforce closed
            // query params, and support canonical decimal cursors above `u128::MAX`.
            {
                let raw_query =
                    |page: Value, params: Value| -> Vec<serde_json::Map<String, Value>> {
                        let tables = Arc::new(Tables::new());
                        *tables.remote.lock().expect("remote") =
                            vec![page.as_object().expect("obj").clone()];
                        let door = Door::new(None, Arc::new(EmptyTexts));
                        let lesser = door.source(
                            "https://example.invalid",
                            &Source {
                                database: domain.to_owned(),
                                replica: tables,
                                actor: "ana".to_owned(),
                                client: "device".to_owned(),
                            },
                        );
                        lesser
                            .replica
                            .remote_query("files.history", params)
                            .expect("query")
                    };

                // 1. Backwards cursor and invalid full-page cursor reject whole page (0 rows).
                let (page, mut p_back, _) = run_writer("ack", Some("r14revB"));
                p_back["after"] = json!("4");
                assert!(raw_query(page, p_back).is_empty());

                let (mut full_bad, mut p_full, _) = run_writer("ack", Some("r14revB"));
                p_full["limit"] = json!(1);
                full_bad["scanned_through"] = json!("9");
                assert!(raw_query(full_bad, p_full).is_empty());

                // 2. Canonical decimal `after` > u128::MAX passes cleanly.
                let empty_m = Manifest {
                    domain: domain.to_owned(),
                    ..Default::default()
                };
                let big_p = json!({"version": 1, "limit": 1, "after": "340282366920938463463374607431768211456"});
                let big_page =
                    serde_json::to_value(history(&empty_m, &actor, &big_p).expect("history"))
                        .expect("json");
                assert_eq!(json!(raw_query(big_page.clone(), big_p)), json!([big_page]));

                // 3. Closed top-level query params reject unknown keys.
                let (page, mut p_unk, _) = run_writer("ack", Some("r14revB"));
                p_unk["unknown"] = json!(true);
                assert!(raw_query(page, p_unk).is_empty());

                // 4. `files.reverse` cannot carry proposal basis + inherited job columns.
                let (mut job_rev, p_jrev, _) = run_writer("reverse", Some("r14child"));
                let ev = &mut job_rev["events"][2]["event"];
                ev["approval_basis"] = json!({
                    "basis": "proposal", "proposal_id": ulid_of("r17pr"),
                    "proposal_revision": "1", "proposal_digest": "3".repeat(64),
                    "proposer_actor": "job:test", "proposer_client": "device"
                });
                ev["proposal_id"] = json!(ulid_of("r17pr"));
                ev["job_id"] = json!(ulid_of("r17jb"));
                ev["job_ordinal"] = json!(1);
                ev["job_attempt_id"] = json!(ulid_of("r17at"));
                assert_eq!(filter_page(job_rev, p_jrev, false), json!([]));

                // 5. `files.decide` requires human origin + proposal basis, and `job` origin requires triple.
                let (base_ren, p_ren, _) = run_writer("rename", Some("r14child"));
                let mut decide_direct = base_ren.clone();
                decide_direct["events"][1]["event"]["descriptor"] = json!("files.decide");
                let mut decide_tool = base_ren.clone();
                decide_tool["events"][1]["event"]["descriptor"] = json!("files.decide");
                decide_tool["events"][1]["event"]["origin_class"] = json!("tool");
                decide_tool["events"][1]["event"]["approval_basis"] = json!({
                    "basis": "proposal", "proposal_id": ulid_of("r17pr"),
                    "proposal_revision": "1", "proposal_digest": "3".repeat(64),
                    "proposer_actor": "agent:test", "proposer_client": "device"
                });
                decide_tool["events"][1]["event"]["proposal_id"] = json!(ulid_of("r17pr"));
                let mut job_no_triple = base_ren;
                job_no_triple["events"][1]["event"]["origin_class"] = json!("job");
                job_no_triple["events"][1]["event"]["actor_id"] = json!("job:test");
                job_no_triple["events"][1]["event"]["approval_basis"] = json!({
                    "basis": "grant", "grant_id": ulid_of("r17gr"),
                    "grant_revision": "1", "mode": "apply"
                });
                for bad in [decide_direct, decide_tool, job_no_triple] {
                    assert_eq!(filter_page(bad, p_ren.clone(), false), json!([]));
                }
            }

            // Round-18 invariants: agent-origin releases remain visible, multi-row responses
            // fail closed, explicit `filter: null` is rejected, and authorization matrix forbids
            // tool/job approvals, agent `ask` grants, and all `propose` grants.
            {
                // 1. Real writer agent-origin approval and agent-origin release both remain visible.
                let corpus: Value =
                    serde_json::from_str(include_str!("../../../../syncular/files.vectors.json"))
                        .expect("vectors");
                let step = &corpus["cases"]
                    .as_array()
                    .expect("cases")
                    .iter()
                    .find(|c| c["id"] == "release-accepted")
                    .expect("release-accepted")["steps"][0];
                for is_release in [false, true] {
                    let mut m_rel = Manifest {
                        domain: domain.to_owned(),
                        ..Default::default()
                    };
                    let new_cid = step["params"]["payload"]["operation"]["content_id"]
                        .as_str()
                        .expect("cid");
                    let root_id = step["caller"]["files"][1]["roots"][0].clone();
                    let child_id = step["params"]["payload"]["operation"]["id"].clone();
                    m_rel.objects.extend([old.clone(), new_cid.to_owned()]);
                    let seed_srv: Server = serde_json::from_value(json!({
                        "event_id": ulid_of("r18e1"),
                        "recorded_at_ms": 1_795_478_400_000_i64,
                        "client_id": "device"
                    }))
                    .expect("server");
                    evaluate(
                        &mut m_rel,
                        &actor,
                        "files.change",
                        &json!({"version": 1, "request_id": ulid_of("r18q1"), "payload": {"operations": [
                            {"op": "create", "kind": "dir", "id": root_id, "name": "notes"},
                            {"op": "create", "kind": "file", "id": child_id, "parent_id": root_id,
                             "name": "old.bin", "content_id": old, "size": 3}
                        ]}}),
                        &seed_srv,
                    )
                    .expect("seed");
                    let agent: keeper_files_api::caller::Caller =
                        serde_json::from_value(step["caller"].clone()).expect("agent");
                    let mut rel_srv: Server =
                        serde_json::from_value(step["server"].clone()).expect("srv");
                    if !is_release {
                        rel_srv.release = None;
                    }
                    evaluate(
                        &mut m_rel,
                        &agent,
                        step["descriptor"].as_str().expect("desc"),
                        &step["params"],
                        &rel_srv,
                    )
                    .expect("agent write");
                    let rel_p = json!({"version": 1, "after": "0", "limit": 50, "filter": {"entity_id": child_id}});
                    let rel_page =
                        serde_json::to_value(history(&m_rel, &actor, &rel_p).expect("history"))
                            .expect("json");
                    assert_eq!(
                        filter_page(rel_page.clone(), rel_p, false),
                        rel_page["events"],
                        "agent write (release={is_release}) must remain visible"
                    );
                }

                // 2. Explicit `filter: null` rejected (0 rows).
                {
                    let tables = Arc::new(Tables::new());
                    *tables.remote.lock().expect("remote") = vec![json!({
                        "events": [],
                        "scanned_through": "0"
                    })
                    .as_object()
                    .expect("obj")
                    .clone()];
                    let door = Door::new(None, Arc::new(EmptyTexts));
                    let lesser = door.source(
                        "https://example.invalid",
                        &Source {
                            database: domain.to_owned(),
                            replica: tables,
                            actor: "ana".to_owned(),
                            client: "device".to_owned(),
                        },
                    );
                    let rows = lesser
                        .replica
                        .remote_query(
                            "files.history",
                            json!({"version": 1, "after": "0", "limit": 50, "filter": null}),
                        )
                        .expect("query");
                    assert!(rows.is_empty(), "explicit filter: null must return 0 rows");
                }

                // 3. Multi-row response rejected whole (second row never promoted).
                {
                    let (page, mut p_multi, _) = run_writer("ack", Some("r14revB"));
                    p_multi["after"] = json!("2");
                    p_multi["limit"] = json!(1);
                    let mut first = page;
                    first["scanned_through"] = json!("10");
                    let second = json!({"events": [], "scanned_through": "99"});
                    let tables = Arc::new(Tables::new());
                    *tables.remote.lock().expect("remote") = vec![
                        first.as_object().expect("first").clone(),
                        second.as_object().expect("second").clone(),
                    ];
                    let door = Door::new(None, Arc::new(EmptyTexts));
                    let lesser = door.source(
                        "https://example.invalid",
                        &Source {
                            database: domain.to_owned(),
                            replica: tables,
                            actor: "ana".to_owned(),
                            client: "device".to_owned(),
                        },
                    );
                    let rows = lesser
                        .replica
                        .remote_query("files.history", p_multi)
                        .expect("query");
                    assert!(rows.is_empty(), "multi-row response must fail closed");
                }

                // 4. Invalid authorization matrix pairings rejected.
                let (base_mat, p_mat, _) = run_writer("rename", Some("r14child"));
                for mode in [
                    "tool-approval",
                    "job-approval",
                    "agent-ask",
                    "tool-propose",
                    "agent-propose",
                    "job-propose",
                ] {
                    let mut bad = base_mat.clone();
                    let ev = &mut bad["events"][1]["event"];
                    let (origin, basis) = mode.split_once('-').expect("pair");
                    ev["origin_class"] = json!(origin);
                    ev["actor_id"] = json!(format!("{origin}:test"));
                    if origin == "job" {
                        ev["job_id"] = json!(ulid_of("r18jb"));
                        ev["job_ordinal"] = json!(1);
                        ev["job_attempt_id"] = json!(ulid_of("r18at"));
                    }
                    if origin == "agent" {
                        ev["context_id"] = json!(ulid_of("r18cx"));
                    }
                    if basis == "approval" {
                        let a = format!("mine/{}", ulid_of("r18ap"));
                        ev["approval_basis"] = json!({"basis": "approval", "approval_id": a});
                        ev["approval_id"] = json!(a);
                    } else {
                        ev["approval_basis"] = json!({
                            "basis": "grant", "grant_id": ulid_of("r18gr"),
                            "grant_revision": "1", "mode": basis
                        });
                    }
                    assert_eq!(
                        filter_page(bad, p_mat.clone(), false),
                        json!([]),
                        "invalid auth pairing `{mode}` must be rejected"
                    );
                }
            }
        }
    }

    #[test]
    fn bound_folder_read_here_aborts_parent_walk_on_deadline() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        use keeper_ports::{
            BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
            ReplicaState, RowOp, RowWrites, RowsAt, Source, Unit, UploadRefusal, WindowBase,
            WindowState,
        };
        use keeper_testkit::tables::Tables;
        use serde_json::{Map, Value};
        use sha2::{Digest as _, Sha256};

        struct ParentCancellingReplica {
            inner: Arc<Tables>,
            off: Arc<AtomicBool>,
            target_parent: String,
            parent_lookups: Arc<AtomicUsize>,
            after_cancel: Arc<AtomicUsize>,
        }

        impl Replica for ParentCancellingReplica {
            fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                if self.off.load(Ordering::SeqCst) {
                    self.after_cancel.fetch_add(1, Ordering::SeqCst);
                }
                if sql.contains("FROM files_entries WHERE id = ?")
                    && params.first().and_then(Value::as_str) == Some(self.target_parent.as_str())
                    && self.parent_lookups.fetch_add(1, Ordering::SeqCst) == 0
                {
                    self.off.store(true, Ordering::SeqCst);
                }
                self.inner.query(sql, params)
            }
            fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
                if self.off.load(Ordering::SeqCst) {
                    self.after_cancel.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.query_at(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &WindowBase,
                units: &[String],
            ) -> Result<Covered, ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
            }
            fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
                self.inner.subscribe(unit)
            }
            fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
                self.inner.set_window(base, units)
            }
            fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
                self.inner.window_state(base)
            }
            fn set_presence(
                &self,
                scope_key: &str,
                doc: Option<Value>,
            ) -> Result<(), ReplicaError> {
                self.inner.set_presence(scope_key, doc)
            }
            fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
                self.inner.presence(scope_key)
            }
            fn commit_with_blobs(
                &self,
                blobs: Vec<BlobBody>,
                ops: Vec<RowOp>,
            ) -> Result<String, ReplicaError> {
                self.inner.commit_with_blobs(blobs, ops)
            }
            fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.fetch_blob(blob)
            }
            fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.cached_blob(blob)
            }
            fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
                self.inner.delivery(commit_id)
            }
            fn row_writes(
                &self,
                table: &str,
                row_id: &str,
                field: Option<&str>,
            ) -> Result<RowWrites, ReplicaError> {
                self.inner.row_writes(table, row_id, field)
            }
            fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
                self.inner.refused_commits(table)
            }
            fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
                self.inner.granted(table, variable)
            }
            fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
                self.inner.awaited(unit)
            }
            fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
                self.inner.revoked_units(base)
            }
            fn upload_refusals(&self) -> Vec<UploadRefusal> {
                self.inner.upload_refusals()
            }
            fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
                self.inner.blob_cache_bytes()
            }
            fn mutate_superseding(
                &self,
                ops: Vec<RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, ReplicaError> {
                self.inner.mutate_superseding(ops, earlier)
            }
            fn remote_query(
                &self,
                operation_id: &str,
                params: Value,
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                self.inner.remote_query(operation_id, params)
            }
            fn remote_command(
                &self,
                operation_id: &str,
                request_id: &str,
                params: Value,
            ) -> Result<CommandResult, ReplicaError> {
                self.inner.remote_command(operation_id, request_id, params)
            }
            fn sync_now(&self) {
                self.inner.sync_now()
            }
            fn state(&self) -> ReplicaState {
                self.inner.state()
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close()
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let drive_dir = dir.path().join("drive-notes");
        let deep_dir = drive_dir.join("a").join("b").join("c").join("d");
        std::fs::create_dir_all(&deep_dir).expect("dirs");
        let body = b"Open deep note on disk.\n";
        std::fs::write(deep_dir.join("deep.md"), body).expect("write note");
        let cid = format!("sha256:{:x}", Sha256::digest(body));

        let tables = Arc::new(Tables::new());
        let domain = "mine";
        let server = "https://hq.example";
        let root_id = "01J00000000000000000000001";
        let d1 = "01J00000000000000000000002";
        let d2 = "01J00000000000000000000003";
        let d3 = "01J00000000000000000000004";
        let d4 = "01J00000000000000000000005";
        let file_id = "01J00000000000000000000006";
        for (id, parent, name, kind, content, size) in [
            (root_id, root_id, "notes", "dir", None, None),
            (d1, root_id, "a", "dir", None, None),
            (d2, d1, "b", "dir", None, None),
            (d3, d2, "c", "dir", None, None),
            (d4, d3, "d", "dir", None, None),
            (
                file_id,
                d4,
                "deep.md",
                "file",
                Some(cid.as_str()),
                Some(body.len() as u64),
            ),
        ] {
            tables.put(
                "files_entries",
                json!({
                    "id": id,
                    "parent_id": parent,
                    "name": name,
                    "name_fold": name,
                    "kind": kind,
                    "domain": domain,
                    "drive_key": "mine/notes",
                    "lifecycle": "live",
                    "content_id": content,
                    "size": size,
                    "media_type": null,
                    "mtime_ms": 1,
                    "mode": "normal",
                    "revision": "1",
                    "created_event_id": "e1",
                    "updated_event_id": "e1",
                    "updated_seq": "1",
                    "author_actor": "ana",
                    "author_client": "dev1",
                }),
            );
        }

        let off = Arc::new(AtomicBool::new(false));
        let parent_lookups = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let files_replica: Arc<dyn Replica> = Arc::new(ParentCancellingReplica {
            inner: Arc::clone(&tables),
            off: Arc::clone(&off),
            target_parent: d4.to_owned(),
            parent_lookups: Arc::clone(&parent_lookups),
            after_cancel: Arc::clone(&after_cancel),
        });
        let files_source = Source {
            database: domain.to_owned(),
            replica: Arc::clone(&files_replica),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let layout = crate::Layout::under(&dir.path().join("state"));
        let store = crate::local::LocalStore::open(&layout.local_db, server, domain).expect("open");
        store.set_folder("notes", &drive_dir).expect("set folder");
        drop(store);

        let binding = FilesBinding {
            server: server.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new({
                let layout = layout.clone();
                let files_source = files_source.clone();
                move || {
                    Files::new(server, files_source.clone(), None, &layout)
                        .map_err(|e| e.to_string())
                }
            }),
        };
        let module = FilesModule::new(vec![binding]);
        let door = module.door(None);
        // `Door::source()` wraps the raw `tables` handle while `Files::read_here`
        // traverses parents through its own separate `files_replica` handle.
        let door_source = Source {
            database: domain.to_owned(),
            replica: Arc::clone(&tables) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let lesser = door.source(server, &door_source);

        let err = keeper_private::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&off),
            || {
                lesser
                    .replica
                    .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            },
        )
        .expect_err("bound-folder parent walk must abort on deadline");
        assert_eq!(err, ReplicaError::Client("search_too_long".to_owned()));
        assert_eq!(
            parent_lookups.load(Ordering::SeqCst),
            1,
            "expected cancellation during first parent lookup"
        );
        assert_eq!(
            after_cancel.load(Ordering::SeqCst),
            0,
            "bound-folder path walk must execute ZERO extra SQL statements after cancel"
        );

        // Reset `off` and verify the cancelled probe did NOT poison `away` cache:
        // the very next non-cancelled read judges `deep.md` from disk and shows it.
        off.store(false, Ordering::SeqCst);
        let rows = lesser
            .replica
            .query("SELECT id FROM files_entries WHERE kind = 'file'", &[])
            .expect("follow-up query must succeed");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], file_id);
    }

    #[test]
    fn to_judge_open_and_query_drives_abort_on_deadline() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::{Duration, Instant};

        use keeper_ports::{
            BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
            ReplicaState, RowOp, RowWrites, RowsAt, Source, Unit, UploadRefusal, WindowBase,
            WindowState,
        };
        use keeper_private::Texts as _;
        use keeper_testkit::tables::Tables;
        use serde_json::{Map, Value};
        use sha2::{Digest as _, Sha256};

        struct DrivesCountingReplica {
            inner: Arc<Tables>,
            off: Arc<AtomicBool>,
            after_cancel: Arc<AtomicUsize>,
        }

        impl Replica for DrivesCountingReplica {
            fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                if self.off.load(Ordering::SeqCst) {
                    self.after_cancel.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.query(sql, params)
            }
            fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
                if self.off.load(Ordering::SeqCst) {
                    self.after_cancel.fetch_add(1, Ordering::SeqCst);
                }
                self.inner.query_at(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &WindowBase,
                units: &[String],
            ) -> Result<Covered, ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
            }
            fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
                self.inner.subscribe(unit)
            }
            fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
                self.inner.set_window(base, units)
            }
            fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
                self.inner.window_state(base)
            }
            fn set_presence(
                &self,
                scope_key: &str,
                doc: Option<Value>,
            ) -> Result<(), ReplicaError> {
                self.inner.set_presence(scope_key, doc)
            }
            fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
                self.inner.presence(scope_key)
            }
            fn commit_with_blobs(
                &self,
                blobs: Vec<BlobBody>,
                ops: Vec<RowOp>,
            ) -> Result<String, ReplicaError> {
                self.inner.commit_with_blobs(blobs, ops)
            }
            fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.fetch_blob(blob)
            }
            fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.cached_blob(blob)
            }
            fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
                self.inner.delivery(commit_id)
            }
            fn row_writes(
                &self,
                table: &str,
                row_id: &str,
                field: Option<&str>,
            ) -> Result<RowWrites, ReplicaError> {
                self.inner.row_writes(table, row_id, field)
            }
            fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
                self.inner.refused_commits(table)
            }
            fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
                self.inner.granted(table, variable)
            }
            fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
                self.inner.awaited(unit)
            }
            fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
                self.inner.revoked_units(base)
            }
            fn upload_refusals(&self) -> Vec<UploadRefusal> {
                self.inner.upload_refusals()
            }
            fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
                self.inner.blob_cache_bytes()
            }
            fn mutate_superseding(
                &self,
                ops: Vec<RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, ReplicaError> {
                self.inner.mutate_superseding(ops, earlier)
            }
            fn remote_query(
                &self,
                operation_id: &str,
                params: Value,
            ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                self.inner.remote_query(operation_id, params)
            }
            fn remote_command(
                &self,
                operation_id: &str,
                request_id: &str,
                params: Value,
            ) -> Result<CommandResult, ReplicaError> {
                self.inner.remote_command(operation_id, request_id, params)
            }
            fn sync_now(&self) {
                self.inner.sync_now()
            }
            fn state(&self) -> ReplicaState {
                self.inner.state()
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close()
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let tables = Arc::new(Tables::new());
        let domain = "mine";
        let server = "https://hq.example";
        let layout = crate::Layout::under(&dir.path().join("state"));
        let body = b"Open note.\n";
        let cid = format!("sha256:{:x}", Sha256::digest(body));

        // 1. Cancellation while waiting on `ToJudge::open`'s mutex must abort
        // before invoking the opener closure or running any SQL.
        {
            let off = Arc::new(AtomicBool::new(false));
            let after_cancel = Arc::new(AtomicUsize::new(0));
            let opener_calls = Arc::new(AtomicUsize::new(0));
            let entering = Arc::new(AtomicBool::new(false));
            let files_source = Source {
                database: domain.to_owned(),
                replica: Arc::new(DrivesCountingReplica {
                    inner: Arc::clone(&tables),
                    off: Arc::clone(&off),
                    after_cancel: Arc::clone(&after_cancel),
                }),
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            };
            let to_judge = Arc::new(ToJudge {
                bindings: Arc::new(vec![FilesBinding {
                    server: server.to_owned(),
                    domain: domain.to_owned(),
                    open: Arc::new({
                        let layout = layout.clone();
                        let files_source = files_source.clone();
                        let opener_calls = Arc::clone(&opener_calls);
                        move || {
                            opener_calls.fetch_add(1, Ordering::SeqCst);
                            let files = Files::new(server, files_source.clone(), None, &layout)
                                .map_err(|e| e.to_string())?;
                            let _ = files.drives().map_err(|e| e.to_string())?;
                            Ok(files)
                        }
                    }),
                }]),
                open: Mutex::default(),
            });

            let guard = to_judge.open.lock().expect("lock open");
            let worker_judge = Arc::clone(&to_judge);
            let worker_off = Arc::clone(&off);
            let worker_entering = Arc::clone(&entering);
            let worker_cid = cid.clone();
            let handle = std::thread::spawn(move || {
                keeper_private::with_deadline(
                    Instant::now() + Duration::from_secs(60),
                    worker_off,
                    move || {
                        worker_entering.store(true, Ordering::Release);
                        worker_judge.here(
                            At {
                                server,
                                domain,
                                entry: "01J00000000000000000000006",
                            },
                            &worker_cid,
                            1024,
                        )
                    },
                )
            });
            while !entering.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(20));
            off.store(true, Ordering::SeqCst);
            drop(guard);

            assert!(handle.join().expect("joined").is_none());
            assert_eq!(opener_calls.load(Ordering::SeqCst), 0);
            assert_eq!(after_cancel.load(Ordering::SeqCst), 0);
        }

        // 2. Cancellation inside the opener closure right before `files.drives()`
        // must execute ZERO SQL statements in `query_drives`.
        {
            let off = Arc::new(AtomicBool::new(false));
            let after_cancel = Arc::new(AtomicUsize::new(0));
            let opener_calls = Arc::new(AtomicUsize::new(0));
            let files_source = Source {
                database: domain.to_owned(),
                replica: Arc::new(DrivesCountingReplica {
                    inner: Arc::clone(&tables),
                    off: Arc::clone(&off),
                    after_cancel: Arc::clone(&after_cancel),
                }),
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            };
            let to_judge = ToJudge {
                bindings: Arc::new(vec![FilesBinding {
                    server: server.to_owned(),
                    domain: domain.to_owned(),
                    open: Arc::new({
                        let layout = layout.clone();
                        let files_source = files_source.clone();
                        let off = Arc::clone(&off);
                        let opener_calls = Arc::clone(&opener_calls);
                        move || {
                            opener_calls.fetch_add(1, Ordering::SeqCst);
                            let files = Files::new(server, files_source.clone(), None, &layout)
                                .map_err(|e| e.to_string())?;
                            off.store(true, Ordering::SeqCst);
                            let _ = files.drives().map_err(|e| e.to_string())?;
                            Ok(files)
                        }
                    }),
                }]),
                open: Mutex::default(),
            };
            // What the drives' folders are is published by whoever opened them
            // before.
            drop(Files::new(server, files_source.clone(), None, &layout).expect("opened before"));
            let known = crate::read_only::verified_drives(&layout, server, domain)
                .expect("published before the search");
            let answer = keeper_private::with_deadline(
                Instant::now() + Duration::from_secs(60),
                Arc::clone(&off),
                || {
                    to_judge.here(
                        At {
                            server,
                            domain,
                            entry: "01J00000000000000000000006",
                        },
                        &cid,
                        1024,
                    )
                },
            );
            assert!(answer.is_none());
            assert_eq!(opener_calls.load(Ordering::SeqCst), 1);
            assert_eq!(
                after_cancel.load(Ordering::SeqCst),
                0,
                "query_drives must execute ZERO SQL after cancellation"
            );
            assert_eq!(
                crate::read_only::verified_drives(&layout, server, domain)
                    .expect("a search that is cut off takes nothing back"),
                known
            );
        }

        // 3. Cancellation during `Files::subscribe_drives()`'s `drives()` lookup
        // must execute ZERO `subscribe` or `set_window` writes and ZERO extra SQL.
        {
            struct SubscribeTrackingReplica {
                inner: Arc<Tables>,
                off: Arc<AtomicBool>,
                drives_seen: Arc<AtomicUsize>,
                after_cancel: Arc<AtomicUsize>,
                subscribes: Arc<AtomicUsize>,
                set_windows: Arc<AtomicUsize>,
            }

            impl Replica for SubscribeTrackingReplica {
                fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
                    self.inner.mutate(ops)
                }
                fn query(
                    &self,
                    sql: &str,
                    params: &[Value],
                ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                    if self.off.load(Ordering::SeqCst) {
                        self.after_cancel.fetch_add(1, Ordering::SeqCst);
                    }
                    if sql.contains("FROM files_head")
                        && self.drives_seen.fetch_add(1, Ordering::SeqCst) == 0
                    {
                        self.off.store(true, Ordering::SeqCst);
                    }
                    self.inner.query(sql, params)
                }
                fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
                    if self.off.load(Ordering::SeqCst) {
                        self.after_cancel.fetch_add(1, Ordering::SeqCst);
                    }
                    self.inner.query_at(sql, params)
                }
                fn query_covered(
                    &self,
                    sql: &str,
                    params: &[Value],
                    base: &WindowBase,
                    units: &[String],
                ) -> Result<Covered, ReplicaError> {
                    self.inner.query_covered(sql, params, base, units)
                }
                fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
                    self.subscribes.fetch_add(1, Ordering::SeqCst);
                    self.inner.subscribe(unit)
                }
                fn set_window(
                    &self,
                    base: &WindowBase,
                    units: &[String],
                ) -> Result<(), ReplicaError> {
                    self.set_windows.fetch_add(1, Ordering::SeqCst);
                    self.inner.set_window(base, units)
                }
                fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
                    self.inner.window_state(base)
                }
                fn set_presence(
                    &self,
                    scope_key: &str,
                    doc: Option<Value>,
                ) -> Result<(), ReplicaError> {
                    self.inner.set_presence(scope_key, doc)
                }
                fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
                    self.inner.presence(scope_key)
                }
                fn commit_with_blobs(
                    &self,
                    blobs: Vec<BlobBody>,
                    ops: Vec<RowOp>,
                ) -> Result<String, ReplicaError> {
                    self.inner.commit_with_blobs(blobs, ops)
                }
                fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                    self.inner.fetch_blob(blob)
                }
                fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                    self.inner.cached_blob(blob)
                }
                fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
                    self.inner.delivery(commit_id)
                }
                fn row_writes(
                    &self,
                    table: &str,
                    row_id: &str,
                    field: Option<&str>,
                ) -> Result<RowWrites, ReplicaError> {
                    self.inner.row_writes(table, row_id, field)
                }
                fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
                    self.inner.refused_commits(table)
                }
                fn granted(
                    &self,
                    table: &str,
                    variable: &str,
                ) -> Result<Vec<String>, ReplicaError> {
                    self.inner.granted(table, variable)
                }
                fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
                    self.inner.awaited(unit)
                }
                fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
                    self.inner.revoked_units(base)
                }
                fn upload_refusals(&self) -> Vec<UploadRefusal> {
                    self.inner.upload_refusals()
                }
                fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
                    self.inner.blob_cache_bytes()
                }
                fn mutate_superseding(
                    &self,
                    ops: Vec<RowOp>,
                    earlier: Vec<String>,
                ) -> Result<String, ReplicaError> {
                    self.inner.mutate_superseding(ops, earlier)
                }
                fn remote_query(
                    &self,
                    operation_id: &str,
                    params: Value,
                ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
                    self.inner.remote_query(operation_id, params)
                }
                fn remote_command(
                    &self,
                    operation_id: &str,
                    request_id: &str,
                    params: Value,
                ) -> Result<CommandResult, ReplicaError> {
                    self.inner.remote_command(operation_id, request_id, params)
                }
                fn sync_now(&self) {
                    self.inner.sync_now()
                }
                fn state(&self) -> ReplicaState {
                    self.inner.state()
                }
                fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
                    self.inner.watch()
                }
                fn close(&self) {
                    self.inner.close()
                }
                fn join(&self) -> bool {
                    self.inner.join()
                }
            }

            let head_tables = Arc::new(Tables::new());
            head_tables.put(
                "files_head",
                json!({
                    "id": domain,
                    "drives": json!([{"name": "notes", "root_id": "r1"}]).to_string(),
                }),
            );
            let off = Arc::new(AtomicBool::new(false));
            let drives_seen = Arc::new(AtomicUsize::new(0));
            let after_cancel = Arc::new(AtomicUsize::new(0));
            let subscribes = Arc::new(AtomicUsize::new(0));
            let set_windows = Arc::new(AtomicUsize::new(0));
            let source = Source {
                database: domain.to_owned(),
                replica: Arc::new(SubscribeTrackingReplica {
                    inner: Arc::clone(&head_tables),
                    off: Arc::clone(&off),
                    drives_seen: Arc::clone(&drives_seen),
                    after_cancel: Arc::clone(&after_cancel),
                    subscribes: Arc::clone(&subscribes),
                    set_windows: Arc::clone(&set_windows),
                }),
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            };
            let files = Files::new(server, source, None, &layout).expect("files");
            let err = keeper_private::with_deadline(
                Instant::now() + Duration::from_secs(60),
                Arc::clone(&off),
                || files.subscribe_drives(),
            )
            .expect_err("subscribe_drives must abort on cancellation during drives lookup");
            assert!(
                matches!(
                    err,
                    FilesError::Replica(ReplicaError::Client(ref msg)) if msg == "search_too_long"
                ),
                "unexpected error: {err:?}"
            );
            assert_eq!(drives_seen.load(Ordering::SeqCst), 1);
            assert_eq!(after_cancel.load(Ordering::SeqCst), 0);
            assert_eq!(
                subscribes.load(Ordering::SeqCst),
                0,
                "subscribe_drives must not subscribe units after cancel"
            );
            assert_eq!(
                set_windows.load(Ordering::SeqCst),
                0,
                "subscribe_drives must not update window after cancel"
            );
        }
    }

    #[tokio::test]
    async fn read_flushing_behind_door_preserves_hidden_unsure_and_respects_is_behind() {
        use keeper_ports::{
            BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
            ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase, WindowState,
        };
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicBool, Ordering};

        use keeper_accounts_api::Role;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::Door as WireDoor;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use tempfile::TempDir;

        use crate::Layout;

        struct BehindReplica {
            inner: Arc<dyn Replica>,
            behind: Arc<AtomicBool>,
        }

        impl Replica for BehindReplica {
            fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
                self.inner.query(sql, params)
            }
            fn query_at(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<(Vec<serde_json::Map<String, Value>>, Option<String>), ReplicaError>
            {
                self.inner.query_at(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &WindowBase,
                units: &[String],
            ) -> Result<Covered, ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
            }
            fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
                self.inner.subscribe(unit)
            }
            fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
                self.inner.set_window(base, units)
            }
            fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
                self.inner.window_state(base)
            }
            fn set_presence(
                &self,
                scope_key: &str,
                doc: Option<Value>,
            ) -> Result<(), ReplicaError> {
                self.inner.set_presence(scope_key, doc)
            }
            fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
                self.inner.presence(scope_key)
            }
            fn commit_with_blobs(
                &self,
                blobs: Vec<BlobBody>,
                ops: Vec<RowOp>,
            ) -> Result<String, ReplicaError> {
                self.inner.commit_with_blobs(blobs, ops)
            }
            fn commit_with_blobs_superseding(
                &self,
                blobs: Vec<BlobBody>,
                ops: Vec<RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, ReplicaError> {
                self.inner
                    .commit_with_blobs_superseding(blobs, ops, earlier)
            }
            fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.fetch_blob(blob)
            }
            fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
                self.inner.cached_blob(blob)
            }
            fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
                self.inner.delivery(commit_id)
            }
            fn row_writes(
                &self,
                table: &str,
                row_id: &str,
                field: Option<&str>,
            ) -> Result<RowWrites, ReplicaError> {
                self.inner.row_writes(table, row_id, field)
            }
            fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
                self.inner.row_unheard(table, row_id)
            }
            fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
                self.inner.refused_commits(table)
            }
            fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
                self.inner.granted(table, variable)
            }
            fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
                self.inner.awaited(unit)
            }
            fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
                self.inner.revoked_units(base)
            }
            fn upload_refusals(&self) -> Vec<UploadRefusal> {
                self.inner.upload_refusals()
            }
            fn is_behind(&self) -> bool {
                self.behind.load(Ordering::SeqCst)
            }
            fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
                self.inner.blob_cache_bytes()
            }
            fn mutate_superseding(
                &self,
                ops: Vec<RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, ReplicaError> {
                self.inner.mutate_superseding(ops, earlier)
            }
            fn remote_query(
                &self,
                operation_id: &str,
                params: Value,
            ) -> Result<Vec<serde_json::Map<String, Value>>, ReplicaError> {
                self.inner.remote_query(operation_id, params)
            }
            fn remote_command(
                &self,
                operation_id: &str,
                request_id: &str,
                params: Value,
            ) -> Result<CommandResult, ReplicaError> {
                self.inner.remote_command(operation_id, request_id, params)
            }
            fn sync_now(&self) {
                self.inner.sync_now();
            }
            fn state(&self) -> ReplicaState {
                self.inner.state()
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close();
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
        }

        let domain = "alpha";
        let server_url = "https://hq.example";
        let server = FilesServer::new(domain);
        let root = server.create_drive("owner", "main");
        let secret_bytes = b"---\ntags: [private]\n---\nprivate body\n";
        let pub_bytes = b"visible body\n";
        let secret_cid = format!("sha256:{:x}", Sha256::digest(secret_bytes));
        let pub_cid = format!("sha256:{:x}", Sha256::digest(pub_bytes));
        let secret_id = server.create_file(
            "owner",
            &root,
            "secret.md",
            &secret_cid,
            secret_bytes.len() as u64,
        );
        let pub_id = server.create_file("owner", &root, "pub.md", &pub_cid, pub_bytes.len() as u64);

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.dev", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.dev") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();
        let state = TempDir::new().expect("state");
        let folder = TempDir::new().expect("folder");
        let layout = Layout::under(state.path());
        let behind_flag = Arc::new(AtomicBool::new(false));
        let wrapped_source = {
            let base = replica.source(domain);
            Source {
                database: base.database,
                replica: Arc::new(BehindReplica {
                    inner: base.replica,
                    behind: Arc::clone(&behind_flag),
                }),
                actor: base.actor,
                client: base.client,
            }
        };

        // Bind folder, materialize both files into it (via local cache), and queue both a new
        // local-only `.md` carrying `#private` (with an ordinary filename, no manifest row) and
        // a visible queued `.md`.
        let staged_priv = state.path().join("local-secret.md");
        let (priv_req_id, priv_entry_id, priv_content_id, vis_req_id) = {
            let files = Files::new(server_url, wrapped_source.clone(), None, &layout)
                .expect("files")
                .without_passes();
            replica.pull();
            files.subscribe_drives().expect("drives");
            replica.pull();
            files.stage_bytes(secret_bytes).expect("stage secret");
            files.stage_bytes(pub_bytes).expect("stage pub");
            files.set_folder("main", folder.path()).expect("set folder");
            files
                .materialize(
                    &Target::Path {
                        drive: "main".to_owned(),
                        path: "secret.md".to_owned(),
                    },
                    &mut |_| {},
                )
                .expect("materialize secret");
            files
                .materialize(
                    &Target::Path {
                        drive: "main".to_owned(),
                        path: "pub.md".to_owned(),
                    },
                    &mut |_| {},
                )
                .expect("materialize pub");

            std::fs::write(&staged_priv, b"ordinary filename with #private content\n")
                .expect("write local private queued");
            let priv_put = files
                .put(
                    &staged_priv,
                    &Target::Path {
                        drive: "main".to_owned(),
                        path: "local-secret.md".to_owned(),
                    },
                    &mut |_| {},
                )
                .expect("queue local private put");

            let staged_new = state.path().join("queued.md");
            std::fs::write(&staged_new, b"new visible edit\n").expect("write queued");
            let vis_put = files
                .put(
                    &staged_new,
                    &Target::Path {
                        drive: "main".to_owned(),
                        path: "queued.md".to_owned(),
                    },
                    &mut |_| {},
                )
                .expect("queue visible put");
            assert!(
                files.local.seen(&secret_id).expect("seen").is_some(),
                "secret.md must have seen row before stop"
            );
            assert!(
                files.local.row(&secret_id).expect("mat").is_some(),
                "secret.md must have materialized row before stop"
            );
            (
                priv_put.request_id,
                priv_put.entry_id,
                priv_put.content_id,
                vis_put.request_id,
            )
        };

        // Simulate an unclean stop so the next LocalStore::open populates `unsure` + `unwalked`.
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute_batch(
                "DELETE FROM meta WHERE key IN ('ended_whole', 'ending');
                 INSERT OR REPLACE INTO meta (key, value) VALUES ('run', 'prior-boot-id');",
            )
            .expect("simulate unclean stop");
        }

        let open_source = wrapped_source.clone();
        let open_layout = layout.clone();
        let open_files = move || {
            Files::new(server_url, open_source.clone(), None, &open_layout)
                .map(Files::without_passes)
                .map_err(|e| e.to_string())
        };
        let module = FilesModule::new(vec![FilesBinding {
            server: server_url.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(open_files),
        }]);
        let door = module.door(Some(&state.path().join("private.db")));
        let module = module.behind(door.clone()).flush_on_read();

        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_runtime, local) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");

        // Trigger an indirect CLI read (`files.ls`) while the locally-private queued put is first.
        let reply = local
            .relayed(
                Relayed::Wire(WireDoor::Cli),
                "files.ls",
                json!({
                    "target": {"server": server_url, "domain": domain},
                    "drive": "main"
                }),
            )
            .await
            .expect("files.ls");
        let listed_names: Vec<&str> = reply["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .filter_map(|e| e["name"].as_str())
            .collect();
        assert!(listed_names.contains(&"pub.md"), "{listed_names:?}");
        assert!(
            !listed_names.contains(&"secret.md"),
            "private file must stay hidden from files.ls: {listed_names:?}"
        );
        let flushed_text = reply["flushed"].to_string();
        assert!(
            !flushed_text.contains(&priv_req_id)
                && !flushed_text.contains(&priv_entry_id)
                && !flushed_text.contains(&priv_content_id),
            "locally-private queued .md must not appear in reply.flushed: {reply}"
        );

        // Remove the locally-private queued source so the next flush drops it as SourceGone
        // (must still stay omitted from `flushed`) and advances to report the visible queued put.
        std::fs::remove_file(&staged_priv).expect("remove local private source");
        let reply2 = local
            .relayed(
                Relayed::Wire(WireDoor::Cli),
                "files.ls",
                json!({
                    "target": {"server": server_url, "domain": domain},
                    "drive": "main"
                }),
            )
            .await
            .expect("files.ls second");
        let flushed2_ids: Vec<&str> = reply2["flushed"]
            .as_array()
            .expect("flushed2")
            .iter()
            .filter_map(|item| item["request_id"].as_str())
            .collect();
        assert!(
            flushed2_ids.contains(&vis_req_id.as_str()),
            "visible queued put must appear in reply2.flushed: {reply2}"
        );
        let flushed2_text = reply2["flushed"].to_string();
        assert!(
            !flushed2_text.contains(&priv_req_id)
                && !flushed2_text.contains(&priv_entry_id)
                && !flushed2_text.contains(&priv_content_id),
            "dropped locally-private queued .md must not appear in reply2.flushed: {reply2}"
        );

        // Verify hidden `secret.md`'s local recovery rows (`seen` and `materialized`) were NOT
        // dropped as unknown/lost during the read-triggered flush!
        let store =
            crate::local::LocalStore::open(&layout.local_db, server_url, domain).expect("store");
        assert!(
            store.seen(&secret_id).expect("seen").is_some(),
            "hidden secret.md seen row was dropped during read-triggered flush behind door"
        );
        assert!(
            store.row(&secret_id).expect("mat").is_some(),
            "hidden secret.md materialized row was dropped during read-triggered flush behind door"
        );
        assert!(
            store.seen(&pub_id).expect("pub seen").is_some(),
            "pub.md seen row must remain intact"
        );

        // Also verify connected replica with `is_behind() == true`: Lesser forwards `is_behind()`,
        // and calling `flush()` directly on a behind-wrapped `Files` never deletes hidden rows.
        behind_flag.store(true, Ordering::SeqCst);
        let direct_behind = Files::new(server_url, wrapped_source, None, &layout)
            .expect("direct")
            .without_passes()
            .behind(&door);
        assert!(
            direct_behind.source.replica.is_behind(),
            "behind-wrapped Files must forward is_behind() == true"
        );
        {
            let conn = rusqlite::Connection::open(&layout.local_db).expect("db");
            conn.execute_batch(
                "DELETE FROM meta WHERE key IN ('ended_whole', 'ending');
                 INSERT OR REPLACE INTO meta (key, value) VALUES ('run', 'prior-boot-id-2');",
            )
            .expect("simulate second stop");
        }
        let direct_behind2 = Files::new(
            server_url,
            Source {
                database: domain.to_owned(),
                replica: Arc::new(BehindReplica {
                    inner: replica.source(domain).replica,
                    behind: Arc::clone(&behind_flag),
                }),
                actor: "ana".to_owned(),
                client: "ana.dev".to_owned(),
            },
            None,
            &layout,
        )
        .expect("direct2")
        .without_passes()
        .behind(&door);
        let _ = direct_behind2.flush();
        let store2 =
            crate::local::LocalStore::open(&layout.local_db, server_url, domain).expect("store2");
        assert!(
            store2.seen(&secret_id).expect("seen2").is_some(),
            "direct behind-wrapped flush must not drop hidden seen row"
        );
        assert!(
            store2.row(&secret_id).expect("mat2").is_some(),
            "direct behind-wrapped flush must not drop hidden materialized row"
        );
    }

    #[tokio::test]
    async fn read_flushing_behind_door_sanitizes_hidden_storage_error() {
        use std::collections::BTreeMap;

        use keeper_accounts_api::Role;
        use keeper_ports::Replica as _;
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::Door as WireDoor;
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use sha2::{Digest as _, Sha256};
        use tempfile::TempDir;

        use crate::Layout;

        let domain = "alpha";
        let server_url = "https://hq.example";
        let server = FilesServer::new(domain);
        server.set_objects(|_| true);
        let root = server.create_drive("owner", "main");
        let secret_bytes = b"---\ntags: [private]\n---\nprivate diary\n";
        let secret_v2 = b"---\ntags: [private]\n---\nprivate diary v2\n";
        let pub_bytes = b"visible body\n";
        let cid = |b: &[u8]| format!("sha256:{:x}", Sha256::digest(b));
        let secret_cid = cid(secret_bytes);
        let secret_v2_cid = cid(secret_v2);
        let pub_cid = cid(pub_bytes);

        let secret_id = server.create_file(
            "owner",
            &root,
            "secret-diary.md",
            &secret_cid,
            secret_bytes.len() as u64,
        );
        server.create_file("owner", &root, "pub.md", &pub_cid, pub_bytes.len() as u64);

        // NUL in queued `planned_name` makes `conflict_copy_name`'s `admit_name` fail,
        // deterministically triggering `FilesError::Storage("no free conflict name for secret-diary\0.md")`
        // during `flush()` without needing 1,000 synthetic conflict entries.
        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.dev", Role::Editor);
        for unit in crate::units(domain, "ana", "ana.dev") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = TempDir::new().expect("state");
        let layout = Layout::under(state.path());
        let source = replica.source(domain);
        {
            let files = Files::new(server_url, source.clone(), None, &layout)
                .expect("files")
                .without_passes();
            files.subscribe_drives().expect("drives");
            replica.pull();
            files.stage_bytes(secret_bytes).expect("stage secret");
            files.stage_bytes(secret_v2).expect("stage secret v2");
            files.stage_bytes(pub_bytes).expect("stage pub");
        }

        // Advance `secret-diary.md` on the server to revision 2 so a queued Replace expecting
        // revision 1 produces a real `Outcome::Conflict` receipt on flush.
        server.replace_file("owner", &secret_id, &secret_v2_cid, secret_v2.len() as u64);
        replica.pull();

        let pending_req_id = "01J00000000000000000000CF1";
        let queue_json = json!([
            {
                "request_id": pending_req_id,
                "drive": "main",
                "op": {
                    "op": "replace",
                    "entry_id": secret_id,
                    "expected_revision": "1",
                    "parent_id": root,
                    "name": "secret-diary\u{0000}.md"
                },
                "content_id": secret_cid,
                "size": secret_bytes.len(),
                "mtime_ms": 1000,
                "body": null,
                "domain": domain,
                "membership": 0
            }
        ]);
        std::fs::write(&layout.queue_file, queue_json.to_string()).expect("write queue");

        let open_source = source.clone();
        let open_layout = layout.clone();
        let open_files = move || {
            Files::new(server_url, open_source.clone(), None, &open_layout)
                .map(Files::without_passes)
                .map_err(|e| e.to_string())
        };
        let module = FilesModule::new(vec![FilesBinding {
            server: server_url.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(open_files),
        }]);
        let door = module.door(Some(&state.path().join("private.db")));
        let module = module.behind(door).flush_on_read();

        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_runtime, local) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");

        let reply = local
            .relayed(
                Relayed::Wire(WireDoor::Cli),
                "files.ls",
                json!({
                    "target": {"server": server_url, "domain": domain},
                    "drive": "main"
                }),
            )
            .await
            .expect("files.ls");
        assert_eq!(
            reply["flush_error"]["code"],
            json!("storage"),
            "flush should report sanitized storage error: {reply}"
        );
        let text = reply.to_string();
        assert!(
            !text.contains("secret-diary")
                && !text.contains(&secret_id)
                && !text.contains(pending_req_id),
            "restricted module flush_error leaked hidden filename or id: {reply}"
        );
    }

    #[test]
    fn op_error_uses_uniform_sentence_for_private_rejection() {
        let err = op_error(&FilesError::Replica(ReplicaError::Rejected {
            code: keeper_private::CODE.to_owned(),
            message: keeper_private::SENTENCE.to_owned(),
        }));
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);
        assert_eq!(err.detail, keeper_private::SENTENCE);
    }

    /// `Caller::Local` context calls keep working while a drive is behind; wire
    /// callers receive `still_fetching`.
    #[tokio::test]
    async fn local_context_check_succeeds_while_behind_and_wire_is_refused() {
        use keeper_runtime::{AppInfo, Relayed, Runtime};
        use keeper_runtime_api::Door as WireDoor;
        use keeper_testkit::scripted::Scripted;
        use keeper_testkit::tables::Tables;
        use std::collections::BTreeMap;
        use std::sync::atomic::Ordering;

        let tables = Arc::new(Tables::new());
        tables.is_behind.store(true, Ordering::SeqCst);
        let remote = Arc::new(Scripted::new(Arc::clone(&tables) as _));
        let yes = json!({"allowed": true});
        remote.set_answer(
            "files.context_check:",
            vec![yes.as_object().expect("object").clone()],
        );
        let server = "https://example.test";
        let domain = "work";
        let state = tempfile::tempdir().expect("state");
        let state_path = state.path().to_path_buf();
        let remote_for_open = Arc::clone(&remote);
        let module = FilesModule::new(vec![FilesBinding {
            server: server.to_owned(),
            domain: domain.to_owned(),
            open: Arc::new(move || {
                let source = Source {
                    database: domain.to_owned(),
                    replica: Arc::clone(&remote_for_open) as _,
                    actor: "owner".to_owned(),
                    client: "device".to_owned(),
                };
                Files::new(server, source, None, &crate::Layout::under(&state_path))
                    .map_err(|e| e.to_string())
            }),
        }]);
        let door = module.door(Some(&state.path().join("private.db")));
        let module = module.behind(door);
        let info = AppInfo {
            version: "test".to_owned(),
            build: "test".to_owned(),
            snapshot_digest: String::new(),
            module_digests: BTreeMap::new(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_rt, local) =
            Runtime::build(info, vec![Arc::new(module) as Arc<dyn Module>]).expect("runtime");
        let input = json!({
            "target": {"server": server, "domain": domain},
            "execution_id": "run",
            "entry_id": "entry",
            "revision": "1",
            "content_id": format!("sha256:{:x}", Sha256::digest(b"text")),
        });
        let ok = local
            .call("files.context_check", input.clone())
            .await
            .expect("Caller::Local context_check must not be blocked while behind");
        assert_eq!(ok, yes);
        let err = local
            .relayed(Relayed::Wire(WireDoor::Cli), "files.context_check", input)
            .await
            .expect_err("Caller::Wire context_check must refuse while behind");
        assert_eq!(err.code, ErrorCode::Unavailable);
        assert_eq!(err.reason, keeper_private::BEHIND);
    }
}
