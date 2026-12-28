//! The texts of files nobody saved (epic-open-and-read, story 1.3; INV-3), kept on this
//! device while a person types and until they are saved or discarded: a stop by the
//! system asks nobody, and a crash or a power cut says nothing at all.
//!
//! - **Whose it is.** A text is kept under its author and its own id together, here
//!   ([`Key`]) and in the name of its file. The same id by two people is two texts, so
//!   nobody can read, change, end or take another one's, whatever a page says: a page
//!   speaks of the turn its words began in, and [`crate::authors`] says whose that is.
//! - **Offered, never put back by itself**, to its author alone, and what nobody can
//!   vouch for only while it is certain that nobody is signed in. The page shows it
//!   beside the file; what becomes of it is the person's to say, so none reaches a file
//!   others write in live.
//! - **One page has it.** A page claims an offered text before it puts it into an editor
//!   ([`Kept::claim`]), and no other is offered it then. The page itself still is, until
//!   it has it in an editor: an answer that was lost costs nothing. Should two editors
//!   write under one id all the same, their words are two texts and both are kept.
//! - **It goes for one reason**: a save or a discard was said of exactly that text
//!   ([`TextEndVm`]). Texts and ends come from several pages over several threads, so
//!   both hold in any order: a version never gives way to an older one, and an end covers
//!   its text up to its version, also when that comes after it.
//! - **On the disk** once [`Kept::take`] answers: a file of its own for each text
//!   ([`FOLDER`]), whole or not at all, synced with its folder, for this user alone. One
//!   that is typed in is written alone, however many wait beside it.
//! - **A file that cannot be read** is no reason to lose another: it is left as it is and
//!   tried again, and nothing is written or deleted in its place. One that is no text, or
//!   whose name and content disagree about the author, is set aside under another name.
//! - **A name is written down.** What somebody typed before they were known is theirs on
//!   the disk as soon as they are known ([`named`]): their file first, then nobody's goes.
//!   A stop between the two leaves both, and nobody's is read as what it is then: theirs.
//!
//! Nothing here runs on the thread of the windows: a disk may take its time.

// A phone's pages tell of their texts too; it never ends the way a desktop does.
#![cfg_attr(not(desktop), allow(dead_code))]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::authors::{self, Author, Change, NeverGiven, Turn, TurnProof, Turns, Who, UNKNOWN};

/// In keeper's data directory: `<author>-<id>.json` for each text, the author as a hash
/// ([`authors::tag`]), and `<name>.<when>.unread` for what was no text.
const FOLDER: &str = "unsaved-files";
const TEXT: &str = "json";
const ASIDE: &str = "unread";
const CUT_OFF: &str = "tmp";
const LOCK: &str = "kept.lock";

/// The text of one file, as one editor of it has it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct KeptTextVm {
    // This text's own, whatever becomes of its words: the page gives it.
    pub id: String,
    // Grows with every change of the words.
    pub version: u32,
    pub domain: String,
    pub entry_id: String,
    pub node_id: String,
    pub name: String,
    pub text: String,
    // The text the file held when the editing began.
    pub base_text: String,
    // When the words became these, in milliseconds since 1970: two texts of one note are
    // told apart by it. 0 where an earlier keeper did not say.
    #[serde(default)]
    #[ts(type = "number")]
    pub at: u64,
}

/// A text was saved or discarded as it was at `version`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TextEndVm {
    pub id: String,
    pub version: u32,
}

/// An offered text claimed by a window, paired with the acquisition token required to release it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ClaimedTextVm {
    // Non-zero monotonic token for this exact claim acquisition.
    pub claim_token: u32,
    pub text: KeptTextVm,
}

/// One unsaved text whose write to disk failed. Carries only its id, human-readable
/// name, and OS error kind — never the typed text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FailedWrite {
    pub id: String,
    pub name: String,
    pub kind: std::io::ErrorKind,
}

/// Per-text outcome of flushing pending `unsaved-files/` writes and removals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct WriteReport {
    /// Ids of texts durably confirmed on disk during this flush (filtered to the caller's
    /// active `(author, turn)`).
    pub confirmed_ids: Vec<String>,
    /// Texts belonging to the caller's active `(author, turn)` that could not be written
    /// (kept in memory and retried).
    pub failed_writes: Vec<FailedWrite>,
    /// Error kinds of any failed removals of ended or moved texts.
    pub failed_removals: Vec<std::io::ErrorKind>,
    /// Whether any write or removal belonging to another author or an earlier turn failed
    /// during this flush: invalidates confirmation (`confirmed = false`) without exposing
    /// another author's or earlier turn's draft ids or titles.
    #[cfg_attr(not(desktop), allow(dead_code))]
    pub any_other_failed: bool,
}

#[cfg(test)]
impl WriteReport {
    pub(crate) fn first_error(&self) -> Option<std::io::Error> {
        if let Some(first) = self.failed_writes.first() {
            return Some(std::io::Error::from(first.kind));
        }
        if let Some(kind) = self.failed_removals.first().copied() {
            return Some(std::io::Error::from(kind));
        }
        self.any_other_failed
            .then(|| std::io::Error::other("another turn's kept text could not be written"))
    }
}

/// Internal per-key write result before filtering to one caller's `(author, id, writer)` or
/// active `(author, turn)`.
#[derive(Default)]
struct RawWriteReport {
    confirmed: Vec<Key>,
    failed_writes: Vec<(Key, FailedWrite)>,
    failed_removals: Vec<(Key, std::io::ErrorKind)>,
    redirects: Vec<(Key, Key)>,
}

impl RawWriteReport {
    fn first_error(&self) -> Option<std::io::Error> {
        if let Some((_, first)) = self.failed_writes.first() {
            return Some(std::io::Error::from(first.kind));
        }
        self.failed_removals
            .first()
            .map(|(_, kind)| std::io::Error::from(*kind))
    }
}

/// Outcome of [`take`]: whether other windows' offered set changed plus per-text write
/// confirmation and failure details.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TakeReport {
    pub offered_changed: bool,
    pub write: WriteReport,
}

/// A text on the disk.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stored {
    /// `null` for one whose author nobody can vouch for.
    owner: Option<Author>,
    /// Stable hashed author binding when written before identity was confirmed. Never offered
    /// while signed out; promoted when that person signs in (even across credential rotation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    provisional: Option<String>,
    #[serde(flatten)]
    text: KeptTextVm,
}

/// Whose text it is, and which of theirs.
pub(crate) type Key = (Option<Author>, String);

/// The number of a page, as [`crate::close_work`] gives it: never used twice.
type Page = u32;

/// A page, in one turn of it: no two of them share an editor.
type Writer = (Page, Turn);

/// Which page holds a text, and which claim acquisition token owns it (`0` once edited/taken).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    page: Page,
    claim_token: u32,
}

/// Exclusive ownership of `<dir>/unsaved-files/`: held until the store drops so no second
/// process reads, cleans `.tmp`, writes or unlinks files in the same folder.
struct FolderLock {
    _file: std::fs::File,
    dir: PathBuf,
}

#[derive(Default)]
struct Kept {
    /// Exclusive lock on `dir/unsaved-files/kept.lock`, taken before the first read,
    /// cleanup, write or removal.
    lock: Option<FolderLock>,
    /// What is to be kept. The disk has it, but for what is `behind`.
    texts: BTreeMap<Key, KeptTextVm>,
    /// Texts stored under `None` before identity was confirmed while a remembered author mark
    /// was present, keyed by id -> stable author mark. Never offered while signed out.
    provisional: BTreeMap<String, String>,
    /// Provisional mark persisted on early writes before identity confirms (stable author
    /// mark, or legacy credential mark from an older single-line `last-here`), refreshed by [`Kept::follow`].
    remembered_provisional: Option<String>,
    /// Confirmed signed-in person with both their stable author mark and current credential
    /// mark from `Turns`, refreshed by [`Kept::follow`].
    current_person: Option<(Author, String, String)>,
    /// Whether `Turns::is_known()` is true, refreshed by [`Kept::follow`].
    known: bool,
    /// Every file there was read.
    read: bool,
    /// The files there that could not be read, by name: nobody writes or deletes them.
    unread: BTreeSet<String>,
    /// The texts whose files are not as `texts` has them, or has them no more.
    behind: BTreeSet<Key>,
    /// The texts that are kept under another key now, and which: the old file goes only
    /// once the new one is there. No other file waits for one that cannot be written.
    moved: BTreeMap<Key, Key>,
    /// Said to be over, up to a version, and who wrote it.
    ended: BTreeMap<Key, (u32, Writer)>,
    /// The turn that `held` is of.
    turn: Turn,
    /// Which page has a text in an editor now, or claimed it for one (with its claim token).
    held: BTreeMap<Key, Held>,
    /// Monotonic counter for claim acquisition tokens (never 0).
    claim_seq: u32,
    /// Which page wrote a text last, or claimed it, and in which turn: nobody else goes on
    /// with it under its id, however late they say so.
    writer: BTreeMap<Key, Writer>,
    /// Written in this run: the others only wait here since an earlier one.
    fresh: BTreeSet<Key>,
    /// Written in this run by somebody who was not known yet, and in which turn.
    early: BTreeMap<String, Turn>,
    /// A page's text that goes by another id here, because its own was taken.
    renamed: BTreeMap<(Writer, Key), String>,
    /// A text that was offered is no more: the pages that show it are to be told.
    withdrawn: bool,
}

static KEPT: Mutex<Option<Kept>> = Mutex::new(None);

impl Kept {
    /// Acquire exclusive ownership of `<dir>/unsaved-files/` via `kept.lock`, always
    /// re-validating that the recovery directory is still a real non-symlink directory even
    /// when reusing a cached lock handle.
    fn own(&mut self, dir: &Path) -> std::io::Result<&FolderLock> {
        let folder = dir.join(FOLDER);
        if self.lock.as_ref().is_some_and(|lock| lock.dir == dir) {
            match check_real_dir(&folder) {
                Ok(()) => {
                    if let Some(ref lock) = self.lock {
                        return Ok(lock);
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::NotFound
                        && std::fs::symlink_metadata(dir)
                            .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) =>
                {
                    // Transient outage where `dir` itself vanished while this process already
                    // holds ownership: keep cached ownership so `take()` records the latest
                    // in-memory state before `write()`/`make()` fails cleanly and retries once
                    // `dir` returns (re-validating `check_real_dir` before any I/O).
                    if let Some(ref lock) = self.lock {
                        return Ok(lock);
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    // `dir` exists but `unsaved-files` vanished: drop the stale lock handle
                    // and fall through to recreate the folder and re-acquire `kept.lock`.
                    self.lock = None;
                }
                Err(error) => {
                    self.lock = None;
                    return Err(error);
                }
            }
        }
        make(&folder)?;
        let path = folder.join(LOCK);
        let mut options = std::fs::OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
            std::os::unix::fs::OpenOptionsExt::custom_flags(
                &mut options,
                rustix::fs::OFlags::NOFOLLOW.bits().cast_signed(),
            );
        }
        let file = options.open(&path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ResourceBusy,
                    "another keeper process holds the unsaved-files folder",
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error),
        }
        Ok(self.lock.insert(FolderLock {
            _file: file,
            dir: dir.to_path_buf(),
        }))
    }

    /// Read what an earlier run left. What cannot be read now is tried at the next word.
    fn read(&mut self, dir: &Path) -> std::io::Result<()> {
        if self.read {
            self.own(dir)?;
            return Ok(());
        }
        let found = {
            let lock = self.own(dir)?;
            read(dir, lock)?
        };
        let (nobodys, theirs): (Vec<_>, Vec<_>) = found
            .texts
            .into_iter()
            .partition(|((author, _), _, _)| author.is_none());
        self.unread = found.unread;
        // Collect named authors per id. Multiple people may hold files under the same id;
        // reconcile an unknown twin ONLY when its persisted provisional author mark proves
        // ownership by that specific author (otherwise keep both independently).
        let mut named_by_id: BTreeMap<String, Vec<Author>> = BTreeMap::new();
        for ((author, id), _, _) in &theirs {
            if let Some(author) = author {
                named_by_id
                    .entry(id.clone())
                    .or_default()
                    .push(author.clone());
            }
        }
        for (key, _, text) in theirs {
            self.found(key, text);
        }
        for (key, provisional, mut text) in nobodys {
            let matched_author = provisional.as_deref().and_then(|mark| {
                named_by_id
                    .get(&key.1)?
                    .iter()
                    .find(|author| authors::author_mark(author) == mark)
                    .cloned()
            });
            let Some(author) = matched_author else {
                // Where the provisional author's own named file failed to read, leave this
                // provisional unknown copy untouched until that named file reads.
                let unread_twin = provisional.as_deref().is_some_and(|mark| {
                    is_hex_digest(mark)
                        && self.unread.contains(&format!("{}-{}", &mark[..16], key.1))
                });
                if unread_twin {
                    self.unread.insert(stem(&key));
                } else {
                    if let Some(mark) = provisional {
                        self.provisional.insert(key.1.clone(), mark);
                    }
                    self.found(key, text);
                }
                continue;
            };
            let mut own = (Some(author), key.1.clone());
            let has = self.texts.get(&own);
            if has.is_some_and(|has| has.version == text.version && has.text != text.text) {
                // Neither is a later state of the other: both are theirs, side by side.
                own.1 = crate::ids::new_ulid();
                text.id.clone_from(&own.1);
                self.behind.insert(own.clone());
            }
            self.moved.insert(key.clone(), own.clone());
            self.behind.insert(key);
            if self
                .texts
                .get(&own)
                .is_some_and(|has| has.version < text.version)
            {
                self.behind.insert(own.clone());
                self.texts.remove(&own);
            }
            self.found(own, text);
        }
        self.promote_provisional();
        match found.why {
            Some(why) => Err(why),
            None => {
                self.read = true;
                Ok(())
            }
        }
    }

    /// Promote any persisted provisional unknown texts whose mark matches the confirmed
    /// signed-in person's stable author mark (surviving credential rotation) OR legacy
    /// credential-bound mark. Texts still waiting in `self.early` from an unconfirmed
    /// current-run turn are skipped.
    fn promote_provisional(&mut self) {
        let Some((author, author_mark, credential_mark)) = self.current_person.clone() else {
            return;
        };
        let matched: Vec<_> = self
            .provisional
            .iter()
            .filter(|(id, mark)| {
                !self.early.contains_key(*id)
                    && (**mark == author_mark || **mark == credential_mark)
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in matched {
            self.provisional.remove(&id);
            if self.texts.contains_key(&(None, id.clone())) {
                self.belongs_to(&author, id);
            }
        }
    }

    /// Read what is there, and bring the disk to what is held here: whoever looks tries
    /// again what it did not take before.
    fn look(&mut self, dir: &Path) -> (std::io::Result<()>, std::io::Result<()>) {
        (self.read(dir), self.write(dir))
    }

    fn found(&mut self, key: Key, text: KeptTextVm) {
        // What was said since is newer, and an end that came before it holds.
        if self.has_ended(&key, text.version) {
            self.behind.insert(key);
        } else {
            self.texts.entry(key).or_insert(text);
        }
    }

    /// Bring this to what is known of the turns by now, before anything is said of it.
    fn follow(&mut self, turns: &Turns) {
        self.remembered_provisional = turns.remembered_provisional_mark().map(str::to_owned);
        self.current_person = turns
            .current_person_marks()
            .map(|(author, author_mark, cred_mark)| (author.clone(), author_mark, cred_mark));
        self.known = turns.is_known();
        if self.turn != turns.now() {
            // Every editor of the turn before is taken down.
            self.held.clear();
            self.turn = turns.now();
        }
        // Resolve texts typed before identity was known using the exact per-turn proof.
        for (id, turn) in std::mem::take(&mut self.early) {
            match turns.proof_of(turn) {
                Ok(TurnProof::Person(author)) => self.belongs_to(author, id),
                Ok(TurnProof::Nobody) => {
                    // Confirmed nobody was signed in during this turn: clear provisional mark.
                    if self.provisional.remove(&id).is_some() {
                        self.behind.insert((None, id));
                    }
                }
                Ok(TurnProof::Unconfirmed) => {
                    if turns.is_known() {
                        // First answer did not confirm the remembered credential (e.g. new sign-in
                        // or different person): drop provisional binding so it is neither
                        // auto-attributed nor stranded forever.
                        if self.provisional.remove(&id).is_some() {
                            self.behind.insert((None, id));
                        }
                    } else {
                        self.early.insert(id, turn);
                    }
                }
                Err(NeverGiven) => {}
            }
        }
        self.promote_provisional();
    }

    fn belongs_to(&mut self, author: &Author, id: String) {
        self.provisional.remove(&id);
        let theirs = |id: &str| (Some(author.clone()), id.to_owned());
        let (before, mut after) = ((None, id.clone()), theirs(&id));
        let writer = self.writer.remove(&before);
        if self.texts.contains_key(&after) || self.ended.contains_key(&after) {
            // They have another one under that id since an earlier run.
            after.1 = crate::ids::new_ulid();
            if let Some(writer) = writer {
                self.renamed.insert((writer, theirs(&id)), after.1.clone());
            }
        }
        // What went by another name before does so still.
        for ((writer, key), alias) in std::mem::take(&mut self.renamed) {
            if key.0.is_none() && alias == id {
                self.renamed
                    .insert((writer, theirs(&key.1)), after.1.clone());
            } else {
                self.renamed.insert((writer, key), alias);
            }
        }
        if let Some(mut text) = self.texts.remove(&before) {
            text.id.clone_from(&after.1);
            self.texts.insert(after.clone(), text);
            self.behind.insert(after.clone());
            self.behind.insert(before.clone());
            self.moved.insert(before.clone(), after.clone());
        }
        if let Some(over) = self.ended.remove(&before) {
            self.ended.insert(after.clone(), over);
        }
        if let Some(page) = self.held.remove(&before) {
            self.held.insert(after.clone(), page);
        }
        if let Some(writer) = writer {
            self.writer.insert(after.clone(), writer);
        }
        if self.fresh.remove(&before) {
            self.fresh.insert(after);
        }
    }

    /// The text that a page called `id` in a turn, which is `author`'s.
    fn key(&self, writer: Writer, author: Option<&Author>, id: &str) -> Key {
        let own = (author.cloned(), id.to_owned());
        match self.renamed.get(&(writer, own.clone())) {
            Some(id) => (own.0, id.clone()),
            None => own,
        }
    }

    /// The same, for a text that this page writes itself. Where another one stands under
    /// that id, or an unreadable/sealed file occupies that stem on disk, the page's own gets
    /// another id so both the prior bytes and the new text are kept side by side.
    fn own_key_for_write(&mut self, writer: Writer, author: Option<&Author>, id: &str) -> Key {
        let mut key = self.key(writer, author, id);
        let stands = self.texts.contains_key(&key) && self.writer.get(&key) != Some(&writer);
        let stood = self.ended.get(&key).is_some_and(|(_, by)| *by != writer);
        let unreadable = self.is_unread_stem(&stem(&key));
        if stands || stood || unreadable {
            let own = (key.0.clone(), id.to_owned());
            key.1 = crate::ids::new_ulid();
            self.renamed.insert((writer, own), key.1.clone());
        }
        key
    }

    /// The same, for ending a text that this page wrote.
    fn own_key(&mut self, writer: Writer, author: Option<&Author>, id: &str) -> Key {
        let mut key = self.key(writer, author, id);
        let stands = self.texts.contains_key(&key) && self.writer.get(&key) != Some(&writer);
        let stood = self.ended.get(&key).is_some_and(|(_, by)| *by != writer);
        if stands || stood {
            let own = (key.0.clone(), id.to_owned());
            key.1 = crate::ids::new_ulid();
            self.renamed.insert((writer, own), key.1.clone());
        }
        key
    }

    fn is_unread_stem(&self, candidate: &str) -> bool {
        self.unread
            .iter()
            .any(|stored| keeper_paths::names::same_entry_folded(stored, candidate))
    }

    fn held_elsewhere(&self, page: Page, key: &Key) -> bool {
        self.held.get(key).is_some_and(|held| held.page != page)
    }

    fn is_hidden_provisional(&self, key: &Key) -> bool {
        key.0.is_none() && self.provisional.contains_key(&key.1)
    }

    fn next_claim_token(&mut self) -> u32 {
        self.claim_seq = self.claim_seq.wrapping_add(1);
        if self.claim_seq == 0 {
            self.claim_seq = 1;
        }
        self.claim_seq
    }

    /// Redirect `old_key` to a fresh ULID beside an unreadable/damaged/sealed file on disk,
    /// preserving the existing file byte-for-byte while migrating all in-memory ownership tables.
    fn redirect_beside(&mut self, old_key: &Key) -> Key {
        let new_id = crate::ids::new_ulid();
        let new_key = (old_key.0.clone(), new_id.clone());
        self.unread.insert(stem(old_key));
        if let Some(mut text) = self.texts.remove(old_key) {
            text.id.clone_from(&new_id);
            self.texts.insert(new_key.clone(), text);
        }
        let writer = self.writer.remove(old_key);
        if let Some(writer) = writer {
            self.writer.insert(new_key.clone(), writer);
        }
        if let Some(held) = self.held.remove(old_key) {
            self.held.insert(new_key.clone(), held);
        }
        if self.fresh.remove(old_key) {
            self.fresh.insert(new_key.clone());
        }
        if old_key.0.is_none() {
            if let Some(mark) = self.provisional.remove(&old_key.1) {
                self.provisional.insert(new_id.clone(), mark);
            }
            if let Some(turn) = self.early.remove(&old_key.1) {
                self.early.insert(new_id.clone(), turn);
            }
        }
        let mut aliased = false;
        for ((w, orig), alias) in &mut self.renamed {
            if orig.0 == old_key.0 && *alias == old_key.1 {
                alias.clone_from(&new_id);
                if Some(*w) == writer {
                    aliased = true;
                }
            }
        }
        if !aliased {
            if let Some(writer) = writer {
                self.renamed.insert((writer, old_key.clone()), new_id);
            }
        }
        for dest in self.moved.values_mut() {
            if dest == old_key {
                *dest = new_key.clone();
            }
        }
        new_key
    }

    /// What `page` says of its texts of one turn, whose proof is `proof`; it holds them from
    /// now on if it is there `still` and not listed in `loose`. Reports per-text durable
    /// confirmation and any failed writes strictly filtered to this caller's
    /// `(author, id, writer)` — never leaking another author's, turn's, or page's retries.
    fn take(
        &mut self,
        dir: &Path,
        (page, still): (Page, bool),
        (turn, proof): (Turn, &TurnProof),
        texts: Vec<KeptTextVm>,
        ended: Vec<TextEndVm>,
        loose: &[String],
    ) -> TakeReport {
        if let Err(error) = self.own(dir) {
            let kind = error.kind();
            let mut write = WriteReport::default();
            for text in texts {
                write.failed_writes.push(FailedWrite {
                    id: text.id,
                    name: text.name,
                    kind,
                });
            }
            if !ended.is_empty() {
                write.failed_removals.push(kind);
            }
            return TakeReport {
                offered_changed: false,
                write,
            };
        }
        // A failed read is the look's to say; what is typed now is kept without it.
        let _ = self.read(dir);
        let author = proof.author();
        let writer = (page, turn);
        let loose_ids: BTreeSet<&str> = loose.iter().map(String::as_str).collect();
        let mut offered_changed = false;
        let mut incoming_removals: BTreeSet<Key> = BTreeSet::new();
        for end in ended {
            let key = self.own_key(writer, author, &end.id);
            incoming_removals.insert(key.clone());
            self.end(writer, key, end.version);
        }
        let mut incoming_writes: BTreeMap<Key, String> = BTreeMap::new();
        let mut already_confirmed: Vec<String> = Vec::new();
        for mut text in texts {
            let orig_id = text.id.clone();
            let is_loose = loose_ids.contains(orig_id.as_str());
            let key = self.own_key_for_write(writer, author, &orig_id);
            if self.has_ended(&key, text.version) {
                continue;
            }
            incoming_writes.insert(key.clone(), orig_id.clone());
            self.writer.insert(key.clone(), writer);
            if still && turn == self.turn && !is_loose {
                // Active editor hold: claim_token 0 so no obsolete claim token can release it.
                self.held.insert(
                    key.clone(),
                    Held {
                        page,
                        claim_token: 0,
                    },
                );
            }
            // Only unconfirmed early turns before the first identity answer inherit the
            // startup remembered binding — never a confirmed signed-out turn.
            if matches!(proof, TurnProof::Unconfirmed) && turn != UNKNOWN && !self.known {
                self.early.insert(key.1.clone(), turn);
                if let Some(mark) = &self.remembered_provisional {
                    self.provisional.insert(key.1.clone(), mark.clone());
                }
            }
            let has = self.texts.get(&key);
            if has.is_some_and(|has| has.version >= text.version) {
                if !self.behind.contains(&key) {
                    already_confirmed.push(orig_id);
                }
                continue;
            }
            text.id.clone_from(&key.1);
            self.fresh.insert(key.clone());
            self.behind.insert(key.clone());
            self.texts.insert(key, text);
            if is_loose || !still {
                offered_changed = true;
            }
        }
        offered_changed |= self.loosen(writer, author, loose);
        offered_changed |= std::mem::take(&mut self.withdrawn);

        let raw = self.write_raw(dir);
        for (old_key, new_key) in raw.redirects {
            if let Some(orig_id) = incoming_writes.remove(&old_key) {
                incoming_writes.insert(new_key, orig_id);
            }
        }
        let mut write = WriteReport::default();
        for key in raw.confirmed {
            if key.0.as_ref() == author && self.writer.get(&key) == Some(&writer) {
                if let Some(orig_id) = incoming_writes.get(&key) {
                    if !write.confirmed_ids.contains(orig_id) {
                        write.confirmed_ids.push(orig_id.clone());
                    }
                }
            }
        }
        for (key, mut fw) in raw.failed_writes {
            if key.0.as_ref() == author && self.writer.get(&key) == Some(&writer) {
                if let Some(orig_id) = incoming_writes.get(&key) {
                    fw.id.clone_from(orig_id);
                    write.failed_writes.push(fw);
                }
            }
        }
        for (key, kind) in raw.failed_removals {
            if key.0.as_ref() == author && incoming_removals.contains(&key) {
                write.failed_removals.push(kind);
            }
        }
        for id in already_confirmed {
            if !write.confirmed_ids.contains(&id)
                && !write.failed_writes.iter().any(|item| item.id == id)
            {
                write.confirmed_ids.push(id);
            }
        }
        TakeReport {
            offered_changed,
            write,
        }
    }

    fn has_ended(&self, key: &Key, version: u32) -> bool {
        self.ended
            .get(key)
            .is_some_and(|(over, _)| *over >= version)
    }

    /// `by` says that a text is over. What its own page still says of it later is covered
    /// by this as well.
    fn end(&mut self, by: Writer, key: Key, version: u32) {
        let wrote = self.writer.get(&key).copied().unwrap_or(by);
        let (over, _) = self.ended.entry(key.clone()).or_insert((version, wrote));
        *over = version.max(*over);
        let over = *over;
        if self.texts.get(&key).is_none_or(|text| text.version > over) {
            return;
        }
        self.withdrawn |= self.held.remove(&key).is_none();
        self.writer.remove(&key);
        self.fresh.remove(&key);
        self.texts.remove(&key);
        self.behind.insert(key);
    }

    /// `page` puts an offered text into an editor: the text and its unique claim token, for
    /// that page alone from now on, or `None` where another one has it, it is hidden as a
    /// provisional text, or it is not as it was offered. Asked twice it gets a newer token so
    /// an obsolete reply can never unclaim the newer acquisition.
    fn claim(&mut self, page: Page, key: Key, version: u32) -> Option<ClaimedTextVm> {
        if self.is_hidden_provisional(&key) || self.held_elsewhere(page, &key) {
            return None;
        }
        let text = self.texts.get(&key)?;
        if text.version != version {
            return None;
        }
        let text = text.clone();
        let claim_token = self.next_claim_token();
        self.writer.insert(key.clone(), (page, self.turn));
        self.held.insert(key, Held { page, claim_token });
        Some(ClaimedTextVm { claim_token, text })
    }

    /// Bring the disk to what is held here: only what changed, and each on its own, so
    /// that one that fails holds up no other. Inspects each target live on disk before every
    /// write or unlink so files damaged or sealed after startup are preserved byte-for-byte
    /// and new text writes beside them under a fresh ULID.
    fn write_raw(&mut self, dir: &Path) -> RawWriteReport {
        if self.behind.is_empty() {
            return RawWriteReport::default();
        }
        if let Err(error) = self.own(dir) {
            return self.fail_all_behind_raw(error.kind());
        }
        if self.lock.is_none() {
            return self.fail_all_behind_raw(std::io::ErrorKind::ResourceBusy);
        }
        let folder = dir.join(FOLDER);
        let mut report = RawWriteReport::default();
        let (written, removed): (Vec<_>, Vec<_>) = std::mem::take(&mut self.behind)
            .into_iter()
            .partition(|key| self.texts.contains_key(key));
        for key in written.into_iter().chain(removed) {
            let is_write = self.texts.contains_key(&key);
            if is_write {
                let mut active_key = key.clone();
                let current_stem = stem(&active_key);
                let live_protected = self.is_unread_stem(&current_stem)
                    || file_of(&folder, &active_key).is_ok_and(|path| {
                        matches!(
                            inspect_target(&folder, &path, &current_stem),
                            TargetState::PreserveAndSaveBeside
                        )
                    });
                if live_protected {
                    tracing::warn!(
                        "preserving unreadable or sealed kept text untouched and writing beside it"
                    );
                    let redirected = self.redirect_beside(&active_key);
                    report.redirects.push((active_key, redirected.clone()));
                    active_key = redirected;
                }
                let done = match (self.texts.get(&active_key), self.lock.as_ref()) {
                    (Some(text), Some(lock)) => {
                        let provisional = if active_key.0.is_none() {
                            self.provisional.get(&active_key.1).map(String::as_str)
                        } else {
                            None
                        };
                        write(&folder, &active_key, text, provisional, lock)
                    }
                    _ => Err(held_elsewhere_error()),
                };
                if let Err(error) = done {
                    let kind = error.kind();
                    if let Some(text) = self.texts.get(&active_key) {
                        report.failed_writes.push((
                            active_key.clone(),
                            FailedWrite {
                                id: text.id.clone(),
                                name: text.name.clone(),
                                kind,
                            },
                        ));
                    }
                    self.behind.insert(active_key);
                } else {
                    report.confirmed.push(active_key.clone());
                    self.moved.remove(&active_key);
                }
            } else {
                let done = if self.is_unread_stem(&stem(&key)) {
                    Err(std::io::Error::other("its file could not be read before"))
                } else if self
                    .moved
                    .get(&key)
                    .is_some_and(|to| self.behind.contains(to))
                {
                    Err(std::io::Error::other(
                        "it is not written under its new name yet",
                    ))
                } else if let Some(ref lock) = self.lock {
                    remove(&folder, &key, lock)
                } else {
                    Err(held_elsewhere_error())
                };
                if let Err(error) = done {
                    report.failed_removals.push((key.clone(), error.kind()));
                    self.behind.insert(key);
                } else {
                    self.moved.remove(&key);
                }
            }
        }
        report
    }

    /// Flush every pending write/removal and filter returned `confirmed_ids` and `failed_writes`
    /// strictly to the active `(author, turn)`. Any failure belonging to another author or an
    /// earlier turn sets `any_other_failed = true` without exposing its draft id or title.
    #[cfg_attr(not(desktop), allow(dead_code))]
    fn write_detailed_for(
        &mut self,
        dir: &Path,
        active_author: Option<&Author>,
        active_turn: Turn,
    ) -> WriteReport {
        let raw = self.write_raw(dir);
        let belongs_to_active = |key: &Key| -> bool {
            if key.0.as_ref() != active_author {
                return false;
            }
            if let Some((_, w_turn)) = self.writer.get(key) {
                return *w_turn == active_turn;
            }
            if let Some((_, (_, w_turn))) = self.ended.get(key) {
                return *w_turn == active_turn;
            }
            false
        };
        let mut report = WriteReport::default();
        for key in raw.confirmed {
            if belongs_to_active(&key) {
                report.confirmed_ids.push(key.1);
            }
        }
        for (key, failed) in raw.failed_writes {
            if belongs_to_active(&key) {
                report.failed_writes.push(failed);
            } else {
                report.any_other_failed = true;
            }
        }
        for (key, kind) in raw.failed_removals {
            if belongs_to_active(&key) {
                report.failed_removals.push(kind);
            } else {
                report.any_other_failed = true;
            }
        }
        report
    }

    fn fail_all_behind_raw(&self, kind: std::io::ErrorKind) -> RawWriteReport {
        let mut report = RawWriteReport::default();
        for key in &self.behind {
            if let Some(text) = self.texts.get(key) {
                report.failed_writes.push((
                    key.clone(),
                    FailedWrite {
                        id: text.id.clone(),
                        name: text.name.clone(),
                        kind,
                    },
                ));
            } else {
                report.failed_removals.push((key.clone(), kind));
            }
        }
        report
    }

    fn write(&mut self, dir: &Path) -> std::io::Result<()> {
        self.write_raw(dir).first_error().map_or(Ok(()), Err)
    }

    /// What `page` may offer to `author`: what no other page has. One of its own that is
    /// in no editor yet is offered again, for the answer to its claim may have been lost.
    fn offered(&self, page: Page, author: Option<&Author>) -> Vec<KeptTextVm> {
        self.of(author)
            .filter(|(key, _)| !self.held_elsewhere(page, key))
            .map(|(_, text)| text.clone())
            .collect()
    }

    fn of<'a>(
        &'a self,
        author: Option<&'a Author>,
    ) -> impl Iterator<Item = (&'a Key, &'a KeptTextVm)> {
        self.texts
            .iter()
            .filter(move |(key, _)| key.0.as_ref() == author && !self.is_hidden_provisional(key))
    }

    /// `page` is gone, with its editors.
    fn let_go(&mut self, page: Page) {
        self.held.retain(|_, held| held.page != page);
    }

    /// The person needs a text no more that was offered to `page`, and is in no editor.
    fn refuse(&mut self, page: Page, key: Key, version: u32) {
        if !self.is_hidden_provisional(&key) && !self.held_elsewhere(page, &key) {
            self.end((page, self.turn), key, version);
        }
    }

    /// Release a claim only when both `page` and the exact non-zero `claim_token` match.
    fn unclaim(&mut self, page: Page, key: &Key, claim_token: u32) -> bool {
        if claim_token == 0 {
            return false;
        }
        if self.held.get(key) == Some(&Held { page, claim_token }) {
            self.held.remove(key);
            return true;
        }
        false
    }

    fn loosen(&mut self, writer: Writer, author: Option<&Author>, ids: &[String]) -> bool {
        let mut changed = false;
        for id in ids {
            let key = self.key(writer, author, id);
            if self
                .held
                .get(&key)
                .is_some_and(|held| held.page == writer.0)
            {
                self.held.remove(&key);
                changed = true;
            }
        }
        changed
    }

    fn in_an_editor(&self, key: &Key) -> bool {
        self.fresh.contains(key) && self.held.contains_key(key)
    }

    fn unsaved(&self, author: Option<&Author>) -> Vec<Asked> {
        self.of(author)
            .filter(|(key, _)| self.in_an_editor(key))
            .map(|(key, text)| Asked {
                key: key.clone(),
                version: text.version,
                name: text.name.clone(),
            })
            .collect()
    }

    /// Whoever's they are: the page that wrote each text the disk has not as it is here.
    fn not_on_the_disk(&self) -> Vec<Page> {
        let written = self
            .behind
            .iter()
            .filter(|key| self.texts.contains_key(key));
        written
            .map(|key| self.writer.get(key).map_or(0, |(page, _)| *page))
            .collect()
    }

    fn waiting(&self, author: Option<&Author>) -> usize {
        self.of(author)
            .filter(|(key, _)| !self.in_an_editor(key))
            .count()
    }
}

/// A text a person is asked about before they quit without it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Asked {
    key: Key,
    version: u32,
    pub name: String,
}

static TURNS: Mutex<Option<Turns>> = Mutex::new(None);

fn turns() -> MutexGuard<'static, Option<Turns>> {
    TURNS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// On Linux, a second embedded process that did not win `keeper.lock` must never claim
/// ownership of `unsaved-files/` ahead of the process that owns the data directory.
fn process_may_own_folder() -> bool {
    #[cfg(all(target_os = "linux", not(test)))]
    {
        crate::wire::held_elsewhere().is_none()
    }
    #[cfg(not(all(target_os = "linux", not(test))))]
    {
        true
    }
}

fn held_elsewhere_error() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::ResourceBusy,
        "another keeper process holds the unsaved-files folder",
    )
}

/// Before any window is there: take ownership of the folder and read whom this disk
/// remembers. A second process that does not own the folder reads nothing there.
pub(crate) fn begin(dir: &Path) {
    let remembered = if process_may_own_folder() {
        let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
        let kept = kept.get_or_insert_default();
        kept.own(dir)
            .ok()
            .and_then(|_| authors::remembered(&dir.join(FOLDER)))
    } else {
        None
    };
    turns().get_or_insert_with(|| Turns::begin(remembered));
}

pub(crate) fn turn() -> Turn {
    turns().as_ref().map_or(UNKNOWN, Turns::now)
}

/// Somebody works here from now on, or nobody. The texts follow at the next word about
/// them, whoever says it, before anything else. It touches no disk.
pub(crate) fn works_here(who: Who) -> Change {
    let change = turns()
        .get_or_insert_with(|| Turns::begin(None))
        .works_here(who);
    if change != Change::Nothing {
        WAITING.store(-1, Ordering::Relaxed);
    }
    change
}

/// Who works here now is whom the next start remembers. Only the folder's owner writes it.
pub(crate) fn remember(dir: &Path, who: &Who) {
    if !process_may_own_folder() {
        return;
    }
    let kept = with(dir, |kept, _, dir| {
        kept.own(dir)?;
        authors::remember(&dir.join(FOLDER), who)
    });
    if let Err(error) = kept {
        tracing::warn!(kind = ?error.kind(), "who works here is not remembered for the next start");
    }
}

/// What somebody typed before they were known is theirs on the disk too. Where that does
/// not take it, it is theirs here, and tried again whenever a page looks or says a word.
pub(crate) fn named(dir: &Path) {
    if !process_may_own_folder() {
        return;
    }
    let (_, written) = with(dir, |kept, _, dir| kept.look(dir));
    if let Err(error) = written {
        tracing::warn!(kind = ?error.kind(), "a kept text is not written under its author's name yet");
    }
}

/// The pages whose texts the disk did not take, a page for each text, as it was last: for those
/// who must not wait for the disk.
static REFUSED: Mutex<Vec<Page>> = Mutex::new(Vec::new());

/// How many texts the disk did not take whose page is no more. Of a page that `is_open` it is the
/// page that says so.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn refused(is_open: impl Fn(Page) -> bool) -> u32 {
    let refused = REFUSED.lock().unwrap_or_else(PoisonError::into_inner);
    let left = refused.iter().filter(|page| !is_open(**page)).count();
    u32::try_from(left).unwrap_or(u32::MAX)
}

/// The pages whose texts are on their way to the disk, a page for each time: it may hang, and
/// say neither that it has them nor that it does not take them.
static UNDER_WAY: Mutex<Vec<Page>> = Mutex::new(Vec::new());

/// Texts of a page, from the moment they came here until the disk has answered.
pub(crate) struct UnderWay(Page);

impl UnderWay {
    pub(crate) fn of(page: Page) -> Self {
        under_way().push(page);
        Self(page)
    }
}

impl Drop for UnderWay {
    fn drop(&mut self) {
        let mut pages = under_way();
        if let Some(at) = pages.iter().position(|page| *page == self.0) {
            pages.swap_remove(at);
        }
    }
}

fn under_way() -> MutexGuard<'static, Vec<Page>> {
    UNDER_WAY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether texts of a page that is no more are on their way: nobody else can say of them. Asked
/// before [`refused`], which knows of them once they are not.
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn is_left_under_way(is_open: impl Fn(Page) -> bool) -> bool {
    under_way().iter().any(|page| !is_open(*page))
}

/// [`Kept::waiting`] as it was last, for those who must not wait for the disk; -1 until
/// that is known of whoever works here.
static WAITING: AtomicI64 = AtomicI64::new(-1);

fn with<T>(dir: &Path, body: impl FnOnce(&mut Kept, &Turns, &Path) -> T) -> T {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let kept = kept.get_or_insert_default();
    // A copy: nobody who asks for the turn alone waits for this disk.
    let as_it_is = turns().get_or_insert_with(|| Turns::begin(None)).clone();
    kept.follow(&as_it_is);
    let done = body(kept, &as_it_is, dir);
    *REFUSED.lock().unwrap_or_else(PoisonError::into_inner) = kept.not_on_the_disk();
    if kept.read && as_it_is.is_known() {
        let waiting = i64::try_from(kept.waiting(as_it_is.author())).unwrap_or(i64::MAX);
        // Under the turns' lock: a count of the last person's never outlives them.
        let turns = turns();
        if turns
            .as_ref()
            .is_some_and(|turns| turns.now() == as_it_is.now())
        {
            WAITING.store(waiting, Ordering::Relaxed);
        }
    }
    done
}

/// [`Kept::take`] for `page`, while `still` says that it is there; returns whether what
/// other pages offer changed together with per-text confirmation and failure details.
/// `loose` are those it has in no editor any more: they only wait from now on, and a quit
/// takes none of them.
pub(crate) fn take(
    dir: &Path,
    UnderWay(page): &UnderWay,
    still: impl FnOnce() -> bool,
    turn: Turn,
    texts: Vec<KeptTextVm>,
    ended: Vec<TextEndVm>,
    loose: &[String],
) -> Result<TakeReport, NeverGiven> {
    if !process_may_own_folder() {
        let kind = held_elsewhere_error().kind();
        let mut write = WriteReport::default();
        for text in texts {
            write.failed_writes.push(FailedWrite {
                id: text.id,
                name: text.name,
                kind,
            });
        }
        if !ended.is_empty() {
            write.failed_removals.push(kind);
        }
        return Ok(TakeReport {
            offered_changed: false,
            write,
        });
    }
    with(dir, |kept, turns, dir| {
        let proof = turns.proof_of(turn)?;
        // Asked under the lock: a page that is gone by now holds nothing.
        Ok(kept.take(dir, (*page, still()), (turn, proof), texts, ended, loose))
    })
}

/// [`Kept::claim`] for `page`, in the present turn alone.
pub(crate) fn claim(
    dir: &Path,
    page: Page,
    still: impl FnOnce() -> bool,
    turn: Turn,
    id: &str,
    version: u32,
) -> Option<ClaimedTextVm> {
    if !process_may_own_folder() {
        return None;
    }
    with(dir, |kept, turns, dir| {
        if kept.own(dir).is_err() {
            return None;
        }
        let _ = kept.read(dir);
        if turn != turns.now() || !turns.is_known() || !still() {
            return None;
        }
        let key = kept.key((page, turn), turns.author(), id);
        kept.claim(page, key, version)
    })
}

/// [`Kept::refuse`], in the present turn alone; and whether other pages offered it too.
pub(crate) fn refuse(
    dir: &Path,
    page: Page,
    turn: Turn,
    offered: Vec<TextEndVm>,
) -> (bool, std::io::Result<()>) {
    if offered.is_empty() {
        return (false, Ok(()));
    }
    if !process_may_own_folder() {
        return (false, Err(held_elsewhere_error()));
    }
    with(dir, |kept, turns, dir| {
        if let Err(error) = kept.own(dir) {
            return (false, Err(error));
        }
        if turn != turns.now() || !turns.is_known() {
            return (false, Ok(()));
        }
        let _ = kept.read(dir);
        for one in offered {
            let key = kept.key((page, turn), turns.author(), &one.id);
            kept.refuse(page, key, one.version);
        }
        let written = kept.write(dir);
        (std::mem::take(&mut kept.withdrawn), written)
    })
}

pub(crate) fn unclaim(dir: &Path, page: Page, turn: Turn, id: &str, claim_token: u32) -> bool {
    if !process_may_own_folder() {
        return false;
    }
    with(dir, |kept, turns, _| {
        if let Ok(author) = turns.author_of(turn) {
            let key = kept.key((page, turn), author, id);
            return kept.unclaim(page, &key, claim_token);
        }
        false
    })
}

/// What waits for whoever works here.
pub(crate) struct Offered {
    pub turn: Turn,
    pub texts: Vec<KeptTextVm>,
    /// They are of nobody known: it is certain that nobody is signed in.
    pub of_nobody: bool,
    /// There are texts here whose author nobody can vouch for, and somebody is signed in,
    /// who is not shown them.
    pub strangers: bool,
    /// Why there may be more that could not be read.
    pub unread: Option<std::io::Error>,
}

pub(crate) fn offered(dir: &Path, page: Page) -> Offered {
    if !process_may_own_folder() {
        return Offered {
            turn: turn(),
            texts: Vec::new(),
            of_nobody: false,
            strangers: false,
            unread: Some(held_elsewhere_error()),
        };
    }
    with(dir, |kept, turns, dir| {
        let unread = kept.look(dir).0.err();
        let author = turns.author();
        let texts = if turns.is_known() {
            kept.offered(page, author)
        } else {
            Vec::new()
        };
        Offered {
            turn: turns.now(),
            texts,
            of_nobody: turns.is_known() && author.is_none(),
            strangers: author.is_some() && kept.of(None).next().is_some(),
            unread,
        }
    })
}

/// These pages are gone, with their editors. It touches no disk.
pub(crate) fn let_go(pages: &[Page]) {
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    for page in pages {
        kept.get_or_insert_default().let_go(*page);
    }
}

/// The texts in an editor that whoever works here wrote on in this run: what a quit
/// without saving costs them.
pub(crate) fn unsaved(dir: &Path) -> Vec<Asked> {
    if !process_may_own_folder() {
        return Vec::new();
    }
    with(dir, |kept, turns, _| kept.unsaved(turns.author()))
}

/// How many texts wait here for whoever works here, and nobody writes on.
pub(crate) fn waiting() -> Option<u32> {
    u32::try_from(WAITING.load(Ordering::Relaxed)).ok()
}

/// The person who was asked about `asked` quits without them. Each carries its author, so
/// none of anybody else's goes with them, whoever works here by now.
pub(crate) fn discard(dir: &Path, asked: Vec<Asked>) -> std::io::Result<()> {
    if !process_may_own_folder() {
        return Err(held_elsewhere_error());
    }
    with(dir, |kept, _, dir| {
        kept.own(dir)?;
        for one in asked {
            kept.end((0, UNKNOWN), one.key, one.version);
        }
        kept.write(dir)
    })
}

/// Flush every pending kept text to disk and report per-text confirmation and failures
/// strictly filtered to the active `(author, turn)` so another author's or earlier turn's
/// draft ids/titles are never leaked (while still recording `any_other_failed`).
#[cfg_attr(not(desktop), allow(dead_code))]
pub(crate) fn settle_detailed(dir: &Path) -> std::io::Result<(usize, WriteReport)> {
    if !process_may_own_folder() {
        return Err(held_elsewhere_error());
    }
    with(dir, |kept, turns, dir| {
        kept.own(dir)?;
        let report = kept.write_detailed_for(dir, turns.author(), turns.now());
        Ok((kept.texts.len(), report))
    })
}

/// keeper ends: what the disk did not take before is tried once more. How many stay.
pub(crate) fn settle(dir: &Path) -> std::io::Result<usize> {
    if !process_may_own_folder() {
        return Err(held_elsewhere_error());
    }
    with(dir, |kept, _, dir| {
        kept.own(dir)?;
        kept.write(dir)?;
        Ok(kept.texts.len())
    })
}

fn strip_sealed_ending(name: &str) -> Option<&str> {
    let (at, _) = name.rmatch_indices('.').next()?;
    let (stem, end) = name.split_at(at);
    keeper_paths::names::same_entry_folded(end, keeper_ports::sealed::SEALED_ENDING).then_some(stem)
}

fn sealed_json_stem(name: &str) -> Option<String> {
    let plain_name = strip_sealed_ending(name)?;
    let plain_path = Path::new(plain_name);
    let is_json = plain_path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| keeper_paths::names::same_entry_folded(ext, TEXT));
    if !is_json {
        return None;
    }
    plain_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
}

fn has_sealed_companion(folder: &Path, path: &Path) -> std::io::Result<bool> {
    let Some(plain_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Ok(false);
    };
    let entries = match std::fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_name().to_str().is_some_and(|name| {
            strip_sealed_ending(name)
                .is_some_and(|stem| keeper_paths::names::same_entry_folded(stem, plain_name))
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn open_readonly_nofollow(path: &Path) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, flags.bits().cast_signed());
    }
    options.open(path)
}

/// What an earlier run left in `dir`.
#[derive(Default)]
struct Found {
    texts: Vec<(Key, Option<String>, KeptTextVm)>,
    /// The names of those files that could not be read, and why the first could not.
    unread: BTreeSet<String>,
    why: Option<std::io::Error>,
}

/// `Err` where not even the names are to be had. Requires the exclusive folder lock.
fn read(dir: &Path, _lock: &FolderLock) -> std::io::Result<Found> {
    let mut found = Found::default();
    let folder = dir.join(FOLDER);
    match std::fs::symlink_metadata(&folder) {
        Ok(_) => check_real_dir(&folder)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    }
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(found),
        Err(error) => return Err(error),
    };
    let mut plain_json: Vec<(PathBuf, String)> = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if let Some(stem) = path
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(sealed_json_stem)
        {
            found.unread.insert(stem);
            found.why = found.why.or_else(|| {
                Some(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "a sealed kept text stands here",
                ))
            });
            continue;
        }
        let end = path.extension().and_then(|end| end.to_str());
        if end == Some(CUT_OFF) {
            // Exclusive folder lock is held: this is what a write that was cut off left.
            if let Err(error) = std::fs::remove_file(&path) {
                tracing::warn!(kind = ?error.kind(), "a cut-off write of a kept text stays");
            }
            continue;
        }
        let name = path
            .file_stem()
            .and_then(|name| name.to_str())
            .map(str::to_owned);
        let (Some(TEXT), Some(name)) = (end, name) else {
            continue;
        };
        plain_json.push((path, name));
    }
    for (path, name) in plain_json {
        if found
            .unread
            .iter()
            .any(|sealed| keeper_paths::names::same_entry_folded(sealed, &name))
        {
            found.unread.insert(name);
            continue;
        }
        match read_one(&folder, &path, &name) {
            Ok(text) => found.texts.extend(text),
            Err(error) => {
                // A directory obstacle at `<stem>.json` stays a blocked path (not a preserved
                // damaged/sealed draft), so writes report failure instead of redirecting beside it.
                let is_dir =
                    std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_dir());
                if !is_dir {
                    found.unread.insert(name);
                }
                found.why = found.why.or(Some(error));
            }
        }
    }
    found.texts.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// The text in `path`; `None` for what is none, which is set aside.
fn read_one(
    folder: &Path,
    path: &Path,
    name: &str,
) -> std::io::Result<Option<(Key, Option<String>, KeptTextVm)>> {
    use std::io::Read as _;
    let lmeta = std::fs::symlink_metadata(path)?;
    if lmeta.file_type().is_symlink() || !lmeta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "a kept text is not a regular file",
        ));
    }
    let mut file = open_readonly_nofollow(path)?;
    let fmeta = file.metadata()?;
    if !fmeta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "a kept text is not a regular file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "a kept text changed while opening",
            ));
        }
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let (kind, line, column) = match serde_json::from_slice::<Stored>(&bytes) {
        Ok(Stored {
            owner,
            provisional,
            text,
        }) => {
            let key = (owner, text.id.clone());
            if stem(&key) == name {
                let provisional = if key.0.is_none() { provisional } else { None };
                return Ok(Some((key, provisional, text)));
            }
            ("not the one its name says", 0, 0)
        }
        Err(error) => {
            let kind = match error.classify() {
                serde_json::error::Category::Io => "io",
                serde_json::error::Category::Syntax => "syntax",
                serde_json::error::Category::Data => "data",
                serde_json::error::Category::Eof => "eof",
            };
            (kind, error.line(), error.column())
        }
    };
    // Never the error itself: it may quote what somebody typed.
    tracing::error!(
        kind,
        line,
        column,
        "a kept text does not read; it is set aside"
    );
    let aside = folder.join(format!("{name}.{}.{ASIDE}", crate::ids::new_ulid()));
    std::fs::rename(path, aside)?;
    sync_folder(folder)?;
    Ok(None)
}

/// The name of a text's file, without its end.
fn stem((author, id): &Key) -> String {
    format!("{}-{id}", authors::tag(author.as_deref()))
}

/// The page gives a text its id, and an id becomes part of a file's name.
fn file_of(folder: &Path, key: &Key) -> std::io::Result<PathBuf> {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '-';
    let id = &key.1;
    if id.is_empty() || id.len() > 64 || !id.chars().all(plain) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "a kept text has no plain id",
        ));
    }
    Ok(folder.join(format!("{}.json", stem(key))))
}

enum TargetState {
    Absent,
    Readable,
    PreserveAndSaveBeside,
    Blocked(std::io::ErrorKind),
}

/// Live on-disk check before every overwrite or unlink so a file damaged, replaced by a
/// symlink, or accompanied by `.kseal`/`.KSEAL` after startup is never clobbered or deleted.
fn inspect_target(folder: &Path, path: &Path, expected_stem: &str) -> TargetState {
    use std::io::Read as _;

    match check_real_dir(folder) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return TargetState::Absent,
        Err(error) => return TargetState::Blocked(error.kind()),
    }
    match has_sealed_companion(folder, path) {
        Ok(true) => return TargetState::PreserveAndSaveBeside,
        Ok(false) => {}
        Err(error) => return TargetState::Blocked(error.kind()),
    }
    let lmeta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return TargetState::Absent,
        Err(error) => return TargetState::Blocked(error.kind()),
    };
    if lmeta.file_type().is_symlink() {
        return TargetState::PreserveAndSaveBeside;
    }
    if !lmeta.file_type().is_file() {
        return TargetState::Blocked(std::io::ErrorKind::PermissionDenied);
    }
    let mut file = match open_readonly_nofollow(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return TargetState::Absent,
        Err(error) => return TargetState::Blocked(error.kind()),
    };
    let fmeta = match file.metadata() {
        Ok(meta) => meta,
        Err(error) => return TargetState::Blocked(error.kind()),
    };
    if !fmeta.file_type().is_file() {
        return TargetState::PreserveAndSaveBeside;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if fmeta.dev() != lmeta.dev() || fmeta.ino() != lmeta.ino() {
            return TargetState::PreserveAndSaveBeside;
        }
    }
    let mut bytes = Vec::new();
    if let Err(error) = file.read_to_end(&mut bytes) {
        return TargetState::Blocked(error.kind());
    }
    match serde_json::from_slice::<Stored>(&bytes) {
        Ok(Stored { owner, text, .. }) => {
            if stem(&(owner, text.id)) == expected_stem {
                TargetState::Readable
            } else {
                TargetState::PreserveAndSaveBeside
            }
        }
        Err(_) => TargetState::PreserveAndSaveBeside,
    }
}

fn remove(folder: &Path, key: &Key, _lock: &FolderLock) -> std::io::Result<()> {
    check_real_dir(folder)?;
    let path = file_of(folder, key)?;
    match inspect_target(folder, &path, &stem(key)) {
        TargetState::Absent => return Ok(()),
        TargetState::Readable => {}
        TargetState::PreserveAndSaveBeside => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "a damaged or sealed kept text is preserved untouched",
            ));
        }
        TargetState::Blocked(kind) => return Err(std::io::Error::from(kind)),
    }
    #[cfg(unix)]
    {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        use rustix::fs::{unlinkat, AtFlags};
        use rustix::io::Errno;

        let Some(name) = path.file_name() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "kept text path has no file name",
            ));
        };
        let Some(dir_fd) = open_folder(folder, LinkedFolder::Refused)? else {
            return Ok(());
        };
        match unlinkat(&dir_fd, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => std::fs::File::from(dir_fd).sync_all(),
            Err(errno) => Err(std::io::Error::from(errno)),
        }
    }
    #[cfg(not(unix))]
    {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
            // Else a power cut brings back what the person discarded.
            Ok(()) => sync_folder(folder),
        }
    }
}

/// Validate a 64-byte ASCII hexadecimal SHA-256 digest before slicing its 16-byte tag prefix.
fn is_hex_digest(mark: &str) -> bool {
    mark.len() == 64 && mark.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Validate that `folder` is a real directory, never a symlink.
fn check_real_dir(folder: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        if open_folder(folder, LinkedFolder::Refused)?.is_none() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let meta = std::fs::symlink_metadata(folder)?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the unsaved-files folder is not a real directory",
            ));
        }
        Ok(())
    }
}

/// Make the folder, for this user alone; reject symlinked or non-directory paths.
fn make(folder: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(folder) {
        Ok(_) => return check_real_dir(folder),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    #[cfg(unix)]
    let made = {
        let mut made = std::fs::DirBuilder::new();
        std::os::unix::fs::DirBuilderExt::mode(&mut made, 0o700);
        made
    };
    #[cfg(not(unix))]
    let made = std::fs::DirBuilder::new();
    match made.create(folder) {
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => check_real_dir(folder),
        Err(error) => Err(error),
        Ok(()) => {
            check_real_dir(folder)?;
            folder.parent().map_or(Ok(()), sync_parent_folder)
        }
    }
}

fn write(
    folder: &Path,
    key: &Key,
    text: &KeptTextVm,
    provisional: Option<&str>,
    _lock: &FolderLock,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let path = file_of(folder, key)?;
    make(folder)?;
    match inspect_target(folder, &path, &stem(key)) {
        TargetState::Absent | TargetState::Readable => {}
        TargetState::PreserveAndSaveBeside => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "a damaged or sealed kept text stands here",
            ));
        }
        TargetState::Blocked(kind) => return Err(std::io::Error::from(kind)),
    }
    let bytes = serde_json::to_vec(&Stored {
        owner: key.0.clone(),
        provisional: provisional.map(str::to_owned),
        text: text.clone(),
    })?;
    let temporary = folder.join(format!("{}.tmp", crate::ids::new_ulid()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        std::os::unix::fs::OpenOptionsExt::custom_flags(
            &mut options,
            rustix::fs::OFlags::NOFOLLOW.bits().cast_signed(),
        );
    }
    let written = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(&bytes)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temporary, &path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    sync_folder(folder)
}

/// Windows commits a name with its file and opens no folder.
#[cfg(unix)]
fn sync_folder(dir: &Path) -> std::io::Result<()> {
    use keeper_ports::sealed::{open_folder, LinkedFolder};
    let Some(fd) = open_folder(dir, LinkedFolder::Refused)? else {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    };
    std::fs::File::from(fd).sync_all()
}

#[cfg(not(unix))]
fn sync_folder(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn sync_parent_folder(dir: &Path) -> std::io::Result<()> {
    use keeper_ports::sealed::{open_folder, LinkedFolder};
    let Some(fd) = open_folder(dir, LinkedFolder::Followed)? else {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    };
    std::fs::File::from(fd).sync_all()
}

#[cfg(not(unix))]
fn sync_parent_folder(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
#[path = "kept_texts_tests.rs"]
mod tests;
