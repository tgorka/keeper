//! What is written into the index, and when it differs from the replica's
//! rows (E05-REQ-08): a pass over the rows, the texts the pass found wanted,
//! and the passages those left to embed. Every batch is one commit, so a
//! question in the middle of a build answers from what is there, and a build
//! that was killed goes on from its last batch.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::{Duration, Instant};

use keeper_paths::names::name_fold;
use keeper_ports::{outside, ReplicaError, Source};
use keeper_settings_api::connections::both_ways;
use keeper_settings_api::search::{is_temp, Reach, SearchDoc};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::cut::{self, Piece};
use crate::drive::{signed, unsigned, Change, Drive, Known, Progress};
use crate::fold::{each_word, folded, folded_parts};
use crate::kind::{extension, junk, minified, vendored, Kind};
use crate::lead::Parts;
use crate::left::{self, Left};
use crate::store::{self, row_of, rows_of, Trouble, MOST_PLACES};
use crate::{html, Entry, News, Read};

/// The rows of one page of a listing. The replica has one reader for
/// everyone, so none holds it for long.
pub const PAGE: usize = 4096;

/// The rows of one commit.
const ROWS: usize = 512;

/// The files, the bytes and the time one batch of texts takes at most.
const TEXTS: i64 = 64;
const TEXT_BYTES: usize = 1024 * 1024;
const TEXT_TIME: Duration = Duration::from_millis(100);

/// The longest one text is worked on, once it is read. One of 2 MiB takes a
/// tenth of that beside a busy machine; whatever takes longer is put aside
/// and the others go on ([`slow`]).
pub const TOO_LONG: Duration = Duration::from_secs(10);

/// How often a text that took too long is tried in all, until it changes.
const SLOW_TRIES: i64 = 3;

/// The bytes looked at for a NUL.
const HEAD: usize = 8 * 1024;

/// The texts of one commit whose lead changed: each may have hundreds of
/// passages.
const LEADS: usize = 64;

/// The passages looked up at once to be embedded.
const PASSAGES: usize = 32;

/// How often a passage the encoder cannot take is given to it again before
/// it is given up, each time after a longer rest.
const TRIES: i64 = 5;

/// The rows of one page of a look ([`look`]).
const LOOK: usize = 16 * 1024;

/// The pages of the word index one step of [`sweep`] writes, and the time
/// one call takes.
const SWEPT: i64 = 64;
const SWEEP_TIME: Duration = Duration::from_millis(50);

/// The words a passage of a text needs to mean anything. A title alone stands near
/// every question: measured, `## Corrections` was among the nearest of 4 000
/// passages to a third of the questions that had nothing to do with any.
const MEANT: usize = 4;

/// The bytes of a node's text properties that are kept.
const PROPERTIES: usize = 8 * 1024;

/// The bytes of a folder's path that are kept, the nearest folders first:
/// every folder has its own, and they may be hundreds deep.
const PATH: usize = 1024;

/// What became of a file's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// It is to be read.
    Due = 1,
    Held = 2,
    /// Its bytes are not on this device.
    Missing = 3,
    NotText = 4,
    /// It took too long, and is tried again when nothing else is to be read.
    Slow = 5,
    /// It is source code, and there is no room for more ([`room`]).
    Full = 6,
}

impl State {
    pub fn of(number: i64) -> Self {
        match number {
            2 => Self::Held,
            3 => Self::Missing,
            4 => Self::NotText,
            5 => Self::Slow,
            6 => Self::Full,
            _ => Self::Due,
        }
    }
}

/// Answers [`Trouble::Stopped`] once the writer is asked to stop.
pub type Stopping<'a> = &'a dyn Fn() -> Result<(), Trouble>;

/// One commit, and what questions keep in memory changed after it.
fn batch<T>(
    drive: &Drive,
    db: &mut Connection,
    write: impl FnOnce(&Transaction<'_>, &mut Vec<Change>) -> Result<T, Trouble>,
) -> Result<T, Trouble> {
    let mut changes = Vec::new();
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let out = write(&tx, &mut changes)?;
    let progress = Progress::read(&tx)?;
    tx.commit()?;
    drive.change(changes);
    drive.set_progress(progress);
    Ok(out)
}

/// Replaces the vectors when the encoder is not the one they are of. The
/// words stay, and what is embedded is made of them: no text is read again.
pub fn profile(drive: &Drive, db: &mut Connection) -> Result<(), Trouble> {
    let Some(encoder) = &drive.encoder else {
        return Ok(());
    };
    if store::get(db, "profile")?.as_deref() == Some(encoder.profile()) {
        return Ok(());
    }
    batch(drive, db, |tx, _| {
        // What one encoder could not take another may.
        tx.execute_batch("DELETE FROM vectors; UPDATE meanings SET due = 1 WHERE due <> 1;")?;
        store::set(tx, "profile", encoder.profile())
    })
}

// ── The pass ──────────────────────────────────────────────────────────────

/// How the replica's own rows stand, for a pass to be made only when those
/// of the drive or the graph moved: a replica also holds talks, settings and
/// jobs, and any row of theirs says that something changed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Looked {
    /// Sums over every file's row: revisions and sequences only grow, and a
    /// row that comes or goes moves the count or the sum of their numbers.
    files: [i64; 4],
    /// A digest of what the graph's rows are told apart by.
    graph: u64,
}

/// Both halves of a pass, or the one whose rows moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Halves {
    pub files: bool,
    pub graph: bool,
}

impl Looked {
    pub fn moved(&self, was: &Self) -> Halves {
        Halves {
            files: self.files != was.files,
            graph: self.graph != was.graph,
        }
    }
}

pub fn look(drive: &Drive, stopping: Stopping<'_>) -> Result<Looked, Trouble> {
    const SUMS: [&str; 3] = [
        "at",
        "CAST(revision AS INTEGER) % 1000000007",
        "CAST(updated_seq AS INTEGER) % 1000000007",
    ];
    const GRAPH: [(&str, &str); 6] = [
        (
            "kg_nodes",
            "id || revision || '.' || lifecycle_revision || lifecycle || coalesce(merged_into_id, '')",
        ),
        ("kg_tags", "id || revision"),
        ("kg_node_tags", "id || node_id || tag_id"),
        ("kg_file_refs", "entry_id || node_id"),
        // What tells a text from outside from any other file ([`besides`]).
        ("actors", "id"),
        (
            "config_values",
            "CASE WHEN key LIKE 'connections/%' THEN key || revision END",
        ),
    ];
    let mut looked = Looked::default();
    let sql = format!(
        "SELECT count(*) AS n, max(at) AS last, sum({}) AS a, sum({}) AS b, sum({}) AS c FROM \
         (SELECT rowid AS at, revision, updated_seq FROM files_entries WHERE rowid > ?1 \
          ORDER BY rowid LIMIT ?2)",
        SUMS[0], SUMS[1], SUMS[2]
    );
    pages(&drive.source, &sql, LOOK, stopping, |page| {
        for (sum, key) in looked.files.iter_mut().zip(["n", "a", "b", "c"]) {
            *sum = sum.wrapping_add(number(page, key).unwrap_or_default());
        }
    })?;
    let mut digest = DefaultHasher::new();
    for (table, record) in GRAPH {
        let sql = format!(
            "SELECT count(*) AS n, max(at) AS last, group_concat(record, ' ') AS page FROM \
             (SELECT rowid AS at, {record} AS record FROM {table} WHERE rowid > ?1 \
              ORDER BY rowid LIMIT ?2)"
        );
        pages(&drive.source, &sql, PAGE, stopping, |page| {
            text(page, "page").hash(&mut digest);
        })?;
        table.hash(&mut digest);
    }
    looked.graph = digest.finish();
    Ok(looked)
}

/// Every page of `sql`, which reads at most `?2` rows after row `?1` and
/// says how many they were (`n`) and which was the last (`last`).
fn pages(
    source: &Source,
    sql: &str,
    size: usize,
    stopping: Stopping<'_>,
    mut each: impl FnMut(&Map<String, Value>),
) -> Result<(), Trouble> {
    let mut after = 0;
    loop {
        stopping()?;
        let found = rows(source, sql, &[json!(after), json!(size)])?;
        let Some(page) = found.first() else {
            return Ok(());
        };
        each(page);
        match number(page, "last") {
            Some(last) if number(page, "n") == Some(size as i64) => after = last,
            _ => return Ok(()),
        }
    }
}

/// What a pass found changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub any: bool,
    /// Things went, and what they said must go from the disk.
    pub gone: bool,
}

impl Moved {
    fn add(&mut self, other: Self) {
        self.any |= other.any;
        self.gone |= other.gone;
    }
}

/// What one pass found that the next goes on from.
pub struct Places {
    folders: Folders,
    left: Left,
}

/// Compares every row of `halves` with what is held and takes only what
/// differs, of what `rules` leave in, and whether they are `known` to be the
/// drive's. `before` is of the last pass, if that came to its end by the same.
pub fn pass(
    drive: &Drive,
    db: &mut Connection,
    mut halves: Halves,
    (rules, known): (&SearchDoc, bool),
    before: Option<Places>,
    stopping: Stopping<'_>,
) -> Result<(Moved, Places), Trouble> {
    let mut moved = Moved::default();
    let (folders, was) = match before {
        Some(before) if !halves.files => (before.folders, Some(before.left)),
        before => (
            folders(drive, db, rules, stopping)?,
            before.map(|before| before.left),
        ),
    };
    // A file that moves takes its node out, and a node's tag its file.
    let left = left::left(drive, rules, &folders, stopping)?;
    halves.graph |= was.as_ref().is_none_or(|was| was.nodes != left.nodes);
    halves.files |= was.as_ref().is_none_or(|was| was.files != left.files);
    if halves.graph {
        moved.add(nodes(drive, db, &left, stopping)?);
    }
    if halves.files {
        moved.add(files(drive, db, rules, &folders, &left, stopping)?);
        moved.add(room(drive, db, known, stopping)?);
    }
    moved.any |= homes(drive, db, stopping)?;
    // Last: a lead is made of what all of these wrote.
    moved.any |= leads(drive, db, stopping)?;
    if store::get(db, "whole")?.is_none() {
        batch(drive, db, |tx, _| store::set(tx, "whole", "1"))?;
    }
    Ok((moved, Places { folders, left }))
}

/// Rows of the replica. A table it has not is one with no rows; any other
/// failure is no answer, and nothing is dropped on it.
pub fn rows(
    source: &Source,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Map<String, Value>>, Trouble> {
    match source.replica.query(sql, params) {
        Ok(rows) => Ok(rows),
        Err(error) if error.to_string().contains("no such table") => Ok(Vec::new()),
        Err(error) => Err(Trouble::Replica(error.to_string())),
    }
}

pub fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub fn number(row: &Map<String, Value>, key: &str) -> Option<i64> {
    row.get(key).and_then(Value::as_i64)
}

/// A file's row and its bytes as last taken: its revision, and the beginning
/// of its content id. A server set back to an earlier day may give a revision
/// twice.
const MARK: &str = "revision || '.' || coalesce(substr(content_id, 8, 12), '')";

/// The mark of what `reach` is left of: another one once that is another.
fn left_of(mark: &str, reach: Reach) -> String {
    match reach {
        Reach::Meaning => mark.to_owned(),
        Reach::Words => format!("{mark}!words"),
        Reach::Name | Reach::Nothing => format!("{mark}{NAME}"),
    }
}

/// How the mark of what only its name is left of ends.
const NAME: &str = "!name";

/// Stands in the mark of a file in a folder of somebody else's code.
const VENDORED: &str = "!vendored";

/// Lists `record` of every entry of `kind` (live only when `live_only`), a page
/// at a time, in the order of their ids. A page is one text with `between`
/// between its records: a hundred thousand rows are compared at every start,
/// and as rows of values each of them would be a dozen small ones. It is
/// counted in rows walked, not in rows found: nothing in the table leads to the
/// folders alone.
fn listing(
    source: &Source,
    record: &str,
    between: char,
    kind: &str,
    live_only: bool,
    mut each: impl FnMut(&str) -> Result<(), Trouble>,
) -> Result<(), Trouble> {
    let lifecycle = if live_only {
        " AND lifecycle = 'live'"
    } else {
        ""
    };
    let sql = format!(
        "SELECT group_concat(CASE WHEN domain = ?1 AND kind = '{kind}'{lifecycle} \
         THEN {record} END, char({})) AS page, max(id) AS last, count(*) AS n FROM \
         (SELECT * FROM files_entries WHERE id > ?2 ORDER BY id LIMIT ?3)",
        u32::from(between)
    );
    let mut after = String::new();
    loop {
        let found = rows(
            source,
            &sql,
            &[json!(source.database), json!(after), json!(PAGE)],
        )?;
        let Some(page) = found.first() else {
            return Ok(());
        };
        each(text(page, "page"))?;
        if number(page, "n").unwrap_or_default() < PAGE as i64 {
            return Ok(());
        }
        after = text(page, "last").to_owned();
    }
}

const TAGS: &str = "(SELECT group_concat(t.text || CASE WHEN t.label IS NULL OR t.label = t.text \
     THEN '' ELSE ' ' || t.label END, char(10) ORDER BY t.text) \
     FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
     WHERE nt.graph = n.graph AND nt.node_id = n.id)";

fn nodes(
    drive: &Drive,
    db: &mut Connection,
    left: &Left,
    stopping: Stopping<'_>,
) -> Result<Moved, Trouble> {
    let source = &drive.source;
    let mut held: HashMap<String, (i64, String)> = HashMap::new();
    {
        let mut things =
            db.prepare_cached("SELECT node, id, mark FROM things WHERE node IS NOT NULL")?;
        let mut rows = things.query([])?;
        while let Some(row) = rows.next()? {
            held.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
        }
    }
    // A tag's name changes with no node's revision, so the tags are part of
    // the mark.
    let sql = format!(
        "SELECT n.id AS id, n.revision || '.' || n.lifecycle_revision || ' ' || \
         coalesce({TAGS}, '') AS mark FROM kg_nodes n WHERE n.graph = ?1 \
         AND n.lifecycle = 'active' AND n.merged_into_id IS NULL AND n.id > ?2 \
         ORDER BY n.id LIMIT ?3"
    );
    // Each with whether it had words that are left out now.
    let mut changed: Vec<(String, String, Reach, bool)> = Vec::new();
    let mut out: Vec<i64> = Vec::new();
    let mut after = String::new();
    loop {
        stopping()?;
        let page = rows(
            source,
            &sql,
            &[json!(source.database), json!(after), json!(PAGE)],
        )?;
        for row in &page {
            let id = text(row, "id");
            let reach = left.nodes.get(id).copied().unwrap_or(Reach::Meaning);
            let held = held.remove(id);
            if reach == Reach::Nothing {
                out.extend(held.map(|(thing, _)| thing));
                continue;
            }
            let mark = left_of(text(row, "mark"), reach);
            let held = held.map(|(_, held)| held);
            if held.as_ref() != Some(&mark) {
                let had = held.is_some_and(|held| !held.ends_with(NAME));
                changed.push((id.to_owned(), mark, reach, had && reach < Reach::Words));
            }
        }
        match page.last() {
            Some(last) if page.len() == PAGE => after = text(last, "id").to_owned(),
            _ => break,
        }
    }
    let gone: Vec<i64> = held.into_values().map(|(thing, _)| thing).collect();
    drop_things(drive, db, &gone, false, stopping)?;
    drop_things(drive, db, &out, true, stopping)?;
    let mut less = false;
    let sql = format!(
        "SELECT n.id AS id, n.title AS title, n.description AS description, \
         n.properties AS properties, n.updated_event_id AS event, {TAGS} AS tags \
         FROM kg_nodes n WHERE n.graph = ?1 AND n.id IN (SELECT value FROM json_each(?2))"
    );
    for part in changed.chunks(ROWS) {
        stopping()?;
        let marks: HashMap<&str, (&str, Reach, bool)> = part
            .iter()
            .map(|(id, mark, reach, less)| (id.as_str(), (mark.as_str(), *reach, *less)))
            .collect();
        let ids: Vec<&str> = part.iter().map(|(id, ..)| id.as_str()).collect();
        let ids = json!(ids).to_string();
        let page = rows(source, &sql, &[json!(source.database), json!(ids)])?;
        batch(drive, db, |tx, changes| {
            for row in &page {
                if let Some((mark, reach, had)) = marks.get(text(row, "id")) {
                    if *had {
                        less = true;
                        store::set(tx, SWEEP, "1")?;
                    }
                    take_node(tx, row, mark, *reach, changes)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(Moved {
        any: !gone.is_empty() || !out.is_empty() || !changed.is_empty(),
        gone: !gone.is_empty() || !out.is_empty() || less,
    })
}

fn take_node(
    tx: &Transaction<'_>,
    row: &Map<String, Value>,
    mark: &str,
    reach: Reach,
    changes: &mut Vec<Change>,
) -> Result<(), Trouble> {
    let (id, title) = (text(row, "id"), text(row, "title"));
    // Its name alone, or its words too.
    let (tags, description) = match reach < Reach::Words {
        true => ("", ""),
        false => (text(row, "tags"), text(row, "description").trim()),
    };
    let mut about = description.to_owned();
    if reach >= Reach::Words {
        if let Ok(properties) = serde_json::from_str(text(row, "properties")) {
            said_by(&properties, &mut about, description.len() + PROPERTIES);
        }
    }
    let changed = made(text(row, "event"));
    tx.prepare_cached(
        "INSERT INTO things (node, mark, title, tags, about, changed) VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (node) WHERE node IS NOT NULL DO UPDATE SET mark = excluded.mark, \
         title = excluded.title, tags = excluded.tags, about = excluded.about, \
         changed = excluded.changed",
    )?
    .execute(params![id, mark, title, tags, about, changed])?;
    let thing: i64 = tx
        .prepare_cached("SELECT id FROM things WHERE node = ?1")?
        .query_row([id], |row| row.get(0))?;
    let home: i64 = tx
        .prepare_cached("SELECT home FROM things WHERE id = ?1")?
        .query_row([thing], |row| row.get(0))?;
    tx.prepare_cached(
        "INSERT OR REPLACE INTO words (rowid, title, tags, description) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![
        row_of(thing, 0),
        folded(title),
        folded(tags),
        folded(&about)
    ])?;
    changes.push(Change::Thing {
        thing,
        known: Known::new(0, home, changed, true, title),
    });
    if reach < Reach::Meaning {
        forget_now(tx, thing, true)?;
    }
    unsay(tx, thing, true, changes)?;
    if reach < Reach::Meaning {
        return Ok(());
    }
    // The beginning of a long one says what it is about.
    let end = description.char_indices().nth(cut::MOST);
    let said = &description[..end.map_or(description.len(), |(at, _)| at)];
    if !said.is_empty() {
        say(tx, row_of(thing, 0), ["", title, said], changes)?;
    }
    Ok(())
}

/// Appends every text `value` holds, a line each, up to `most` bytes in all.
/// A key that begins with `$` is the graph's own.
fn said_by(value: &Value, out: &mut String, most: usize) {
    match value {
        Value::String(text) if !text.trim().is_empty() && out.len() + text.len() < most => {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(text.trim());
        }
        Value::Array(values) => values.iter().for_each(|value| said_by(value, out, most)),
        Value::Object(members) => members
            .iter()
            .filter(|(key, _)| !key.starts_with('$'))
            .for_each(|(_, value)| said_by(value, out, most)),
        _ => {}
    }
}

/// When the event `id` was made, in milliseconds: a ULID says so.
fn made(id: &str) -> i64 {
    const DIGITS: &str = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let time = id.get(..10).filter(|_| id.len() == 26);
    time.and_then(|time| {
        time.chars().try_fold(0_i64, |ms, c| {
            Some(ms * 32 + i64::try_from(DIGITS.find(c)?).ok()?)
        })
    })
    .unwrap_or_default()
}

/// Where a file's folder is, by the folder's entry.
pub type Folders = HashMap<String, Place>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Under a folder nothing is indexed of, but what the map says of a node
    /// there, and what is left of that.
    Junk(Reach),
    /// `temp`, or under it: its own top-level folder keeps its name, nothing
    /// below it is indexed.
    Temp,
    /// A voices bank folder or under it (AD-10, INV-1): nothing is indexed,
    /// not even a node bound to the voices bank folder itself.
    Voices,
    At(At),
}

/// A folder whose files are indexed.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct At {
    /// Its number, 0 at a drive's root.
    folder: i64,
    /// What is left of what is in it.
    reach: Reach,
    /// It is a folder of somebody else's code, or in one.
    vendored: bool,
}

impl At {
    const ROOT: Self = Self {
        folder: 0,
        reach: Reach::Meaning,
        vendored: false,
    };

    /// The mark of a file that is here.
    fn mark(self, mark: &str) -> String {
        match self.vendored {
            true => left_of(&format!("{mark}{VENDORED}"), self.reach),
            false => left_of(mark, self.reach),
        }
    }
}

impl Place {
    /// What is left of a node that is here.
    pub fn reach(self) -> Reach {
        match self {
            Self::Temp | Self::Voices => Reach::Nothing,
            Self::Junk(reach) | Self::At(At { reach, .. }) => reach,
        }
    }
}

fn folders(
    drive: &Drive,
    db: &mut Connection,
    rules: &SearchDoc,
    stopping: Stopping<'_>,
) -> Result<Folders, Trouble> {
    // No name holds a `/`, so nothing in a name ends a record early. Both live
    // and deleted directories are listed so deleting a voices bank or one of
    // its marker subfolders never declassifies biometric files or bound nodes
    // (AD-10, INV-1); non-bank deleted directories are dropped below.
    let mut listed: HashMap<String, (String, String)> = HashMap::new();
    let mut live_dirs: HashSet<String> = HashSet::new();
    listing(
        &drive.source,
        "id || ' ' || parent_id || ' ' || (lifecycle = 'live') || ' ' || name",
        '/',
        "dir",
        false,
        |page| {
            stopping()?;
            for record in page.split('/') {
                let mut fields = record.splitn(4, ' ');
                if let (Some(id), Some(parent), Some(live), Some(name)) =
                    (fields.next(), fields.next(), fields.next(), fields.next())
                {
                    if live == "1" {
                        live_dirs.insert(id.to_owned());
                    }
                    listed.insert(id.to_owned(), (parent.to_owned(), name.to_owned()));
                }
            }
            Ok(())
        },
    )?;
    let paths = paths(&listed, rules);
    let mut held: HashMap<String, (i64, String)> = HashMap::new();
    {
        let mut folders = db.prepare_cached("SELECT entry, id, path FROM folders")?;
        let mut rows = folders.query([])?;
        while let Some(row) = rows.next()? {
            held.insert(row.get(0)?, (row.get(1)?, row.get(2)?));
        }
    }
    let mut found = Folders::with_capacity(paths.len());
    let mut changed: Vec<(String, String, At)> = Vec::new();
    for (entry, folder) in paths {
        let place = match folder {
            Folder::Voices => Place::Voices,
            _ if !live_dirs.contains(&entry) => continue,
            Folder::Junk(reach) => Place::Junk(reach),
            Folder::Temp => Place::Temp,
            Folder::At(path, at) if path.is_empty() => Place::At(at),
            Folder::At(path, at) => match held.remove(&entry) {
                Some((folder, held)) if held == path => Place::At(At { folder, ..at }),
                _ => {
                    changed.push((entry, path, at));
                    continue;
                }
            },
        };
        found.insert(entry, place);
    }
    let gone: Vec<i64> = held.into_values().map(|(id, _)| id).collect();
    for part in changed.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, _| {
            for (entry, path, at) in part {
                tx.prepare_cached(
                    "INSERT INTO folders (entry, path) VALUES (?1, ?2) \
                     ON CONFLICT (entry) DO UPDATE SET path = excluded.path",
                )?
                .execute([entry, path])?;
                let folder: i64 = tx
                    .prepare_cached("SELECT id FROM folders WHERE entry = ?1")?
                    .query_row([entry], |row| row.get(0))?;
                tx.prepare_cached("INSERT OR REPLACE INTO places (rowid, path) VALUES (?1, ?2)")?
                    .execute(params![folder, folded(path)])?;
                found.insert(entry.clone(), Place::At(At { folder, ..*at }));
            }
            Ok(())
        })?;
    }
    for part in gone.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, _| {
            for id in part {
                tx.prepare_cached("DELETE FROM places WHERE rowid = ?1")?
                    .execute([id])?;
                tx.prepare_cached("DELETE FROM folders WHERE id = ?1")?
                    .execute([id])?;
            }
            Ok(())
        })?;
    }
    Ok(found)
}

/// A folder by its path from its drive's root ([`PATH`]). It has no number yet.
#[derive(Clone)]
enum Folder {
    Junk(Reach),
    Temp,
    Voices,
    At(String, At),
}

impl Folder {
    fn root() -> Self {
        Self::At(String::new(), At::ROOT)
    }

    /// The folder `name` in this one. Its reach is this one's or less: the path
    /// is cut, so what is above it is known here alone. A rule is shorter than
    /// any path that is cut.
    fn child(self, name: &str, rules: &SearchDoc) -> Self {
        match self {
            Self::At(_, above) if junk(name) => Self::Junk(above.reach),
            Self::At(path, _) if path.is_empty() && is_temp(name) => Self::Temp,
            Self::At(path, above) => {
                let path = match path.as_str() {
                    "" => name.to_owned(),
                    path => nearest(format!("{path}/{name}")),
                };
                let at = At {
                    reach: above.reach.min(rules.just(&path)),
                    vendored: above.vendored || vendored(name),
                    ..above
                };
                Self::At(path, at)
            }
            out => out,
        }
    }
}

/// Subfolder names beside `people/` that identify a voices bank (AD-343, AD-10).
const VOICE_BANK_SIBLINGS: [&str; 4] = ["clips", "embeddings", "tombstones", "dictionary"];
/// Any bank subfolder inside a folder named `voices`.
const VOICE_BANK_ANY: [&str; 5] = ["people", "clips", "embeddings", "tombstones", "dictionary"];

/// Non-root directories (live or deleted) matching the voices bank layout
/// (AD-10, INV-1): either `people/` plus at least one sibling bank folder, or a
/// folder named `voices` holding any bank subfolder. Excluded completely from
/// search via [`Place::Voices`] (`Reach::Nothing`, withholding bound graph node
/// titles on the bank root folder itself, unlike [`Place::Temp`]).
fn voices_banks(listed: &HashMap<String, (String, String)>) -> HashSet<&str> {
    let mut children: HashMap<&str, Vec<String>> = HashMap::new();
    for (id, (parent, name)) in listed {
        if parent != id {
            children
                .entry(parent.as_str())
                .or_default()
                .push(name_fold(name));
        }
    }
    let mut banks = HashSet::new();
    for (id, (parent, name)) in listed {
        if parent == id {
            continue;
        }
        let Some(kids) = children.get(id.as_str()) else {
            continue;
        };
        let has_people_and_sibling = kids.iter().any(|k| k == "people")
            && kids
                .iter()
                .any(|k| VOICE_BANK_SIBLINGS.contains(&k.as_str()));
        let named_voices = name_fold(name) == "voices"
            && kids.iter().any(|k| VOICE_BANK_ANY.contains(&k.as_str()));
        if has_people_and_sibling || named_voices {
            banks.insert(id.as_str());
        }
    }
    banks
}

/// Each folder. One whose parent is not here is as at the root, and one that
/// holds itself ends where it does.
fn paths(listed: &HashMap<String, (String, String)>, rules: &SearchDoc) -> HashMap<String, Folder> {
    let banks = voices_banks(listed);
    let mut paths: HashMap<String, Folder> = HashMap::with_capacity(listed.len());
    for entry in listed.keys() {
        let mut above = Vec::new();
        let mut at = entry;
        let mut path = loop {
            if let Some(known) = paths.get(at) {
                break known.clone();
            }
            match listed.get(at) {
                Some((parent, _)) if parent == at => {
                    paths.insert(at.clone(), Folder::root());
                    break Folder::root();
                }
                Some((parent, name)) if !above.iter().any(|(seen, _)| *seen == at) => {
                    above.push((at, name));
                    at = parent;
                }
                _ => break Folder::root(),
            }
        };
        for (entry, name) in above.into_iter().rev() {
            path = if banks.contains(entry.as_str()) {
                Folder::Voices
            } else {
                path.child(name, rules)
            };
            paths.insert(entry.clone(), path.clone());
        }
    }
    paths
}

/// The last whole steps of `path` that [`PATH`] bytes hold.
fn nearest(path: String) -> String {
    let Some(over) = path.len().checked_sub(PATH).filter(|over| *over > 0) else {
        return path;
    };
    // No name is as long, so one of its steps begins after that.
    let bytes = path.bytes().enumerate().skip(over - 1);
    let step = bytes
        .filter(|(_, b)| *b == b'/')
        .map(|(at, _)| at + 1)
        .next();
    step.and_then(|at| path.get(at..))
        .unwrap_or(&path)
        .to_owned()
}

fn files(
    drive: &Drive,
    db: &mut Connection,
    rules: &SearchDoc,
    folders: &Folders,
    left: &Left,
    stopping: Stopping<'_>,
) -> Result<Moved, Trouble> {
    let mut changed: Vec<(String, At)> = Vec::new();
    let mut gone: Vec<i64> = Vec::new();
    let mut out: Vec<i64> = Vec::new();
    // The files whose text is wanted no more.
    let mut let_go: Vec<String> = Vec::new();
    {
        // Both lists are in the order of the entries' ids, so one walk along
        // the two finds every difference and holds neither.
        struct Held {
            entry: String,
            thing: i64,
            mark: String,
            folder: i64,
        }
        let mut things = db.prepare_cached(
            "SELECT entry, id, mark, folder FROM things WHERE entry IS NOT NULL ORDER BY entry",
        )?;
        let mut held = things
            .query_map([], |row| {
                Ok(Held {
                    entry: row.get(0)?,
                    thing: row.get(1)?,
                    mark: row.get(2)?,
                    folder: row.get(3)?,
                })
            })?
            .peekable();
        // The next one held, while its entry is `which` the listing says.
        let mut next = |which: &dyn Fn(&str) -> bool| {
            held.next_if(|held| held.as_ref().map_or(true, |held| which(&held.entry)))
                .transpose()
        };
        listing(
            &drive.source,
            &format!("id || ' ' || {MARK} || ' ' || parent_id || ' ' || coalesce(size, 0)"),
            '\n',
            "file",
            true,
            |page| {
                stopping()?;
                let mut records: Vec<&str> = page.lines().collect();
                // SQLite does not promise the order inside an aggregate.
                records.sort_unstable();
                for record in records {
                    let mut fields = record.splitn(4, ' ');
                    let (Some(id), Some(mark), Some(parent), Some(size)) =
                        (fields.next(), fields.next(), fields.next(), fields.next())
                    else {
                        continue;
                    };
                    let place = folders.get(parent).copied();
                    if matches!(place, Some(Place::Junk(_))) {
                        continue;
                    }
                    while let Some(before) = next(&|entry| entry < id)? {
                        gone.push(before.thing);
                    }
                    let held = next(&|entry| entry == id)?;
                    let at = match place {
                        Some(Place::At(at)) => at,
                        Some(Place::Temp | Place::Voices) => {
                            if let Some(held) = held {
                                out.push(held.thing);
                                let_go.push(held.entry);
                            }
                            continue;
                        }
                        _ => At::ROOT,
                    };
                    let reach = at
                        .reach
                        .min(rules.size(size.parse().unwrap_or_default()))
                        .min(left.files.get(id).copied().unwrap_or(Reach::Meaning));
                    let at = At { reach, ..at };
                    let same = held
                        .is_some_and(|held| held.mark == at.mark(mark) && held.folder == at.folder);
                    if !same {
                        changed.push((id.to_owned(), at));
                    }
                }
                Ok(())
            },
        )?;
        while let Some(after) = next(&|_| true)? {
            gone.push(after.thing);
        }
    }
    drop_things(drive, db, &gone, false, stopping)?;
    drop_things(drive, db, &out, true, stopping)?;
    drive.let_go(&let_go);
    let mut less = false;
    for part in changed.chunks(ROWS) {
        stopping()?;
        let part: HashMap<&str, At> = part.iter().map(|(id, at)| (id.as_str(), *at)).collect();
        let ids: Vec<&&str> = part.keys().collect();
        let page = rows(
            &drive.source,
            &format!(
                "SELECT id, parent_id, name, content_id, size, media_type, mtime_ms, \
                 updated_event_id, {MARK} AS mark FROM files_entries \
                 WHERE domain = ?1 AND kind = 'file' AND lifecycle = 'live' \
                 AND id IN (SELECT value FROM json_each(?2))"
            ),
            &[json!(drive.source.database), json!(json!(ids).to_string())],
        )?;
        let_go.clear();
        batch(drive, db, |tx, changes| {
            for row in &page {
                let id = text(row, "id");
                let at = match folders.get(text(row, "parent_id")) {
                    Some(Place::At(at)) => *at,
                    // Moved since the listing: the next pass sees it.
                    Some(Place::Junk(_) | Place::Temp | Place::Voices) => continue,
                    None => At::ROOT,
                };
                let Some(At { reach, .. }) = part.get(id).copied() else {
                    continue;
                };
                let taken = take_file(tx, row, At { reach, ..at }, changes)?;
                if taken != Taken::In {
                    let_go.push(id.to_owned());
                }
                less |= taken == Taken::LeftOut;
            }
            Ok(())
        })?;
        drive.let_go(&let_go);
    }
    Ok(Moved {
        any: !gone.is_empty() || !out.is_empty() || !changed.is_empty(),
        gone: !gone.is_empty() || !out.is_empty() || less,
    })
}

/// What became of a file's text as its row was taken in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Taken {
    /// It belongs, or never did.
    In,
    /// It did, and is no text to be read any more.
    Out,
    /// It did, and the drive leaves it out now.
    LeftOut,
}

/// Takes in the row of a file that is `at` a folder, and what is left of it.
fn take_file(
    tx: &Transaction<'_>,
    row: &Map<String, Value>,
    at: At,
    changes: &mut Vec<Change>,
) -> Result<Taken, Trouble> {
    let At { folder, reach, .. } = at;
    let (entry, name) = (text(row, "id"), text(row, "name"));
    let changed = number(row, "mtime_ms").unwrap_or_else(|| made(text(row, "updated_event_id")));
    let held: Option<(i64, String, i64)> = tx
        .prepare_cached("SELECT id, title, home FROM things WHERE entry = ?1")?
        .query_row([entry], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .optional()?;
    let mark = at.mark(text(row, "mark"));

    let thing = match &held {
        Some((thing, ..)) => {
            tx.prepare_cached(
                "UPDATE things SET mark = ?2, folder = ?3, title = ?4, changed = ?5 WHERE id = ?1",
            )?
            .execute(params![thing, mark, folder, name, changed])?;
            *thing
        }
        None => {
            tx.prepare_cached(
                "INSERT INTO things (entry, mark, folder, title, changed) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?
            .execute(params![entry, mark, folder, name, changed])?;
            tx.last_insert_rowid()
        }
    };
    let was = held.as_ref().map(|(_, name, _)| name.as_str());
    if was != Some(name) {
        tx.prepare_cached("INSERT OR REPLACE INTO words (rowid, name) VALUES (?1, ?2)")?
            .execute(params![row_of(thing, 0), folded(name)])?;
    }
    let home = held.as_ref().map_or(0, |(.., home)| *home);

    // Its text: whether it belongs, and whether it is to be read (again).
    let size = number(row, "size").unwrap_or_default();
    let media = row.get("media_type").and_then(Value::as_str);
    let content = Some(text(row, "content_id")).filter(|content| !content.is_empty());
    let kind = Kind::of(name, media, bytes(size));
    // A source file in a folder of somebody else's is found by its name alone.
    let kind = kind.filter(|kind| *kind != Kind::Code || !at.vendored);
    let wanted = content.zip(kind).filter(|_| reach >= Reach::Words);
    let code = wanted.is_some_and(|(_, kind)| kind == Kind::Code);
    changes.push(Change::Thing {
        thing,
        known: Known::new(folder, home, changed, false, name).of_code(code),
    });
    let known: Option<(Option<Kind>, String, bool, bool)> = tx
        .prepare_cached("SELECT media, size, content, meant, code FROM texts WHERE thing = ?1")?
        .query_row([thing], |row| {
            let media: Option<String> = row.get(0)?;
            let kind = Kind::of(was.unwrap_or(name), media.as_deref(), bytes(row.get(1)?));
            Ok((kind, row.get(2)?, row.get(3)?, row.get(4)?))
        })
        .optional()?;
    let meant = reach == Reach::Meaning;
    if !meant && known.is_some() {
        forget_now(tx, thing, false)?;
    }
    let Some((content, kind)) = wanted else {
        if known.is_none() {
            return Ok(Taken::In);
        }
        let less = reach < Reach::Words;
        if less {
            sweep_later(tx, thing)?;
        }
        drop_text(tx, thing, changes)?;
        tx.prepare_cached("DELETE FROM texts WHERE thing = ?1")?
            .execute([thing])?;
        return Ok(if less { Taken::LeftOut } else { Taken::Out });
    };
    // Its words are kept in another place from now on.
    if known.as_ref().is_some_and(|(.., was)| *was != code) {
        drop_text(tx, thing, changes)?;
    }
    // Read another way, what is held of it no longer counts.
    let alike = known
        .as_ref()
        .is_some_and(|(kind_was, .., was)| *kind_was == Some(kind) && *was == code);
    // The same bytes read the same way are not read again: a file that
    // moved, or whose name alone changed. Whether a tool made source code small
    // is told by its extension too.
    let alike = alike && (!code || extension(was.unwrap_or(name)) == extension(name));
    let same = alike && known.as_ref().is_some_and(|(_, held, ..)| held == content);
    let was_meant = known.is_none_or(|(_, _, meant, _)| meant);
    if was_meant && !meant {
        unsay(tx, thing, false, changes)?;
        tx.prepare_cached("UPDATE texts SET lead = NULL WHERE thing = ?1")?
            .execute([thing])?;
    } else if same && meant && !was_meant && kind.prose() {
        // The words that are held are embedded under a lead of their own again:
        // none is empty, so [`leads`] finds this one.
        tx.prepare_cached("UPDATE texts SET lead = '' WHERE thing = ?1")?
            .execute([thing])?;
    }
    tx.prepare_cached(
        "INSERT INTO texts (thing, state, changed, size, media, content, meant, code) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?9, ?10) ON CONFLICT (thing) DO UPDATE SET \
         state = CASE WHEN ?7 THEN state ELSE excluded.state END, \
         slow = CASE WHEN ?7 THEN slow ELSE 0 END, \
         held = CASE WHEN ?8 THEN held END, changed = excluded.changed, \
         size = excluded.size, media = excluded.media, content = excluded.content, \
         meant = excluded.meant, code = excluded.code",
    )?
    .execute(params![
        thing,
        State::Due as i64,
        changed,
        size,
        media,
        content,
        same,
        alike,
        meant,
        code
    ])?;
    Ok(Taken::In)
}

/// A size as the file keeps it.
fn bytes(size: i64) -> u64 {
    u64::try_from(size).unwrap_or_default()
}

/// The texts from outside that stand beside another file (D-95), each as the
/// thing it is and the thing that file is.
fn besides(drive: &Drive, db: &Connection) -> Result<Vec<(i64, i64)>, Trouble> {
    let named: Vec<String> = db
        .prepare_cached(
            "SELECT entry FROM things WHERE entry IS NOT NULL AND instr(title, ?1) > 0",
        )?
        .query_map([outside::MARK], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    if named.is_empty() {
        return Ok(Vec::new());
    }
    let (replica, domain) = (drive.source.replica.as_ref(), &drive.source.database);
    let failed = |error: ReplicaError| Trouble::Replica(error.to_string());
    let kept = outside::folders(replica, both_ways).map_err(failed)?;
    let among = outside::Among::Files(&named);
    let besides = outside::beside(replica, domain, &kept, among).map_err(failed)?;
    let mut thing = db.prepare_cached("SELECT id FROM things WHERE entry = ?1")?;
    let mut found = Vec::with_capacity(besides.len());
    for one in besides {
        let text: Option<i64> = thing.query_row([&one.text], |row| row.get(0)).optional()?;
        let of: Option<i64> = thing.query_row([&one.of], |row| row.get(0)).optional()?;
        found.extend(text.zip(of));
    }
    Ok(found)
}

/// Which node each file is of, and which file each text from outside: that one
/// is found as a part of the file it stands beside, and so is a node made of it.
fn homes(drive: &Drive, db: &mut Connection, stopping: Stopping<'_>) -> Result<bool, Trouble> {
    let mut held: HashMap<i64, i64> = HashMap::new();
    {
        let mut homes = db.prepare_cached("SELECT id, home FROM things WHERE home <> 0")?;
        let mut rows = homes.query([])?;
        while let Some(row) = rows.next()? {
            held.insert(row.get(0)?, row.get(1)?);
        }
    }
    let mut homes: HashMap<i64, i64> = HashMap::new();
    {
        let mut of = db.prepare_cached(
            "SELECT f.id, n.id FROM things f JOIN things n ON n.node = ?2 WHERE f.entry = ?1",
        )?;
        let mut after = String::new();
        loop {
            stopping()?;
            let page = rows(
                &drive.source,
                "SELECT entry_id, node_id FROM kg_file_refs WHERE graph = ?1 AND entry_id > ?2 \
                 ORDER BY entry_id LIMIT ?3",
                &[json!(drive.source.database), json!(after), json!(PAGE)],
            )?;
            for row in &page {
                let found: Option<(i64, i64)> = of
                    .query_row([text(row, "entry_id"), text(row, "node_id")], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?;
                homes.extend(found);
            }
            match page.last() {
                Some(last) if page.len() == PAGE => after = text(last, "entry_id").to_owned(),
                _ => break,
            }
        }
    }
    for (text, of) in besides(drive, db)? {
        let home = homes.get(&of).copied().unwrap_or(of);
        if let Some(node) = homes.insert(text, home).filter(|node| *node != home) {
            homes.insert(node, home);
        }
    }
    let mut changed: Vec<(i64, i64)> = homes
        .into_iter()
        .filter(|(thing, home)| held.remove(thing) != Some(*home))
        .collect();
    changed.extend(held.into_keys().map(|file| (file, 0)));
    for part in changed.chunks(ROWS) {
        batch(drive, db, |tx, changes| {
            for (thing, home) in part {
                tx.prepare_cached("UPDATE things SET home = ?2 WHERE id = ?1")?
                    .execute([thing, home])?;
                changes.push(Change::Home {
                    thing: *thing,
                    home: *home,
                });
            }
            Ok(())
        })?;
    }
    Ok(!changed.is_empty())
}

/// What a file's lead is made of ([`crate::lead`]), as columns of its text
/// `x`: its folder, its name, and its node's title, tags and description, all
/// of them rows of this index's own domain. The description is the beginning
/// of `about` that is embedded for the node itself.
const LEAD: &str = "coalesce(p.path, ''), f.title, coalesce(n.title, ''), coalesce(n.tags, ''), \
     coalesce(n.about, ''), coalesce(d.stop, 0) FROM texts x JOIN things f ON f.id = x.thing \
     LEFT JOIN folders p ON p.id = f.folder LEFT JOIN things n ON n.id = f.home \
     LEFT JOIN meanings d ON d.id = n.id << 16";

/// The lead a row says that has the columns of [`LEAD`] from `at` on.
fn lead_in(row: &Row<'_>, at: usize) -> Result<String, rusqlite::Error> {
    let column = |n: usize| Ok::<_, rusqlite::Error>(row.get_ref(at + n)?.as_str()?);
    let l0 = place(row.get(at + 5)?);
    let parts = Parts {
        path: column(0)?,
        name: column(1)?,
        title: column(2)?,
        tags: column(3)?,
        l0: column(4)?.get(..l0).unwrap_or_default(),
    };
    Ok(parts.lead())
}

/// Compares the lead of every text that is embedded with the one it was
/// embedded under. Where it is another, the text's passages are to be embedded
/// again, and until they are the vectors they had answer.
fn leads(drive: &Drive, db: &mut Connection, stopping: Stopping<'_>) -> Result<bool, Trouble> {
    let mut changed: Vec<(i64, String)> = Vec::new();
    {
        let sql = format!("SELECT x.thing, x.lead, {LEAD} WHERE x.lead IS NOT NULL");
        let mut texts = db.prepare_cached(&sql)?;
        let mut rows = texts.query([])?;
        while let Some(row) = rows.next()? {
            let lead = lead_in(row, 2)?;
            if row.get_ref(1)?.as_str().ok() != Some(&lead) {
                changed.push((row.get(0)?, lead));
            }
        }
    }
    for part in changed.chunks(LEADS) {
        stopping()?;
        batch(drive, db, |tx, changes| {
            for (thing, lead) in part {
                stopping()?;
                tx.prepare_cached("UPDATE texts SET lead = ?2 WHERE thing = ?1")?
                    .execute(params![thing, lead])?;
                let range = rows_of(*thing);
                let passages: Vec<(i64, String, String)> = tx
                    .prepare_cached(
                        "SELECT id, heading, text FROM passages WHERE id BETWEEN ?1 AND ?2",
                    )?
                    .query_map([range.start(), range.end()], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?))
                    })?
                    .collect::<Result<_, _>>()?;
                for (row, heading, text) in passages.iter().filter(|(.., text)| means(text)) {
                    say(tx, *row, [lead, heading, text], changes)?;
                }
            }
            Ok(())
        })?;
    }
    Ok(!changed.is_empty())
}

/// Drops `gone`; with their vectors where the drive leaves them `out`. Any other
/// may only have moved, and is whole again with those it had ([`forget`]).
fn drop_things(
    drive: &Drive,
    db: &mut Connection,
    gone: &[i64],
    out: bool,
    stopping: Stopping<'_>,
) -> Result<(), Trouble> {
    for part in gone.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, changes| {
            for thing in part {
                sweep_later(tx, *thing)?;
                if out {
                    forget_now(tx, *thing, false)?;
                    forget_now(tx, *thing, true)?;
                }
                drop_text(tx, *thing, changes)?;
                unsay(tx, *thing, true, changes)?;
                tx.prepare_cached("DELETE FROM words WHERE rowid = ?1")?
                    .execute([row_of(*thing, 0)])?;
                tx.prepare_cached("DELETE FROM texts WHERE thing = ?1")?
                    .execute([thing])?;
                tx.prepare_cached("DELETE FROM things WHERE id = ?1")?
                    .execute([thing])?;
                changes.push(Change::Thing {
                    thing: *thing,
                    known: Known::default(),
                });
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Gives the drive's source code the room there is ([`crate::room`]): what does
/// not fit is found by its name and not asked for, and what does now is read.
/// There is none before the drive's rules are `known`, which may leave it out: a
/// gigabyte is not fetched for nothing.
pub fn room(
    drive: &Drive,
    db: &mut Connection,
    known: bool,
    stopping: Stopping<'_>,
) -> Result<Moved, Trouble> {
    let (mut out, mut let_go, mut back) = (Vec::new(), Vec::new(), Vec::new());
    drive.room.share(drive.at, |left| -> Result<u64, Trouble> {
        let left = if known { left } else { 0 };
        let mut texts = db.prepare_cached(
            "SELECT x.thing, x.size, x.state, t.entry FROM texts x JOIN things t ON t.id = x.thing \
             WHERE x.code <> 0 AND x.state <> ?1 ORDER BY x.changed DESC, x.thing DESC",
        )?;
        let mut rows = texts.query([State::NotText as i64])?;
        let (mut held, mut full) = (0, false);
        while let Some(row) = rows.next()? {
            let (thing, size): (i64, u64) = (row.get(0)?, bytes(row.get(1)?));
            let state = State::of(row.get(2)?);
            // Once one does not fit none after it does, however small.
            full |= held + size > left;
            if full && state != State::Full {
                out.push(thing);
                let_go.push(row.get(3)?);
            } else if !full {
                held += size;
                if state == State::Full {
                    back.push(thing);
                }
            }
        }
        Ok(held)
    })?;
    if known && !out.is_empty() {
        tracing::info!(
            domain = %drive.source.database, files = out.len(),
            "search: there is no room for so much source code, and these are found by their names"
        );
    }
    drive.let_go(&let_go);
    for part in out.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, changes| {
            for thing in part {
                sweep_later(tx, *thing)?;
                drop_text(tx, *thing, changes)?;
                tx.prepare_cached(
                    "UPDATE texts SET state = ?2, held = NULL, lent = 0 WHERE thing = ?1",
                )?
                .execute(params![thing, State::Full as i64])?;
            }
            Ok(())
        })?;
    }
    for part in back.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, _| {
            tx.execute(
                "UPDATE texts SET state = ?1 WHERE thing IN (SELECT value FROM json_each(?2))",
                params![State::Due as i64, json!(part).to_string()],
            )?;
            Ok(())
        })?;
    }
    Ok(Moved {
        any: !out.is_empty() || !back.is_empty(),
        gone: !out.is_empty(),
    })
}

/// The bytes of source code the index holds or asks for.
pub fn held_code(db: &Connection) -> Result<u64, Trouble> {
    let sql = "SELECT coalesce(sum(size), 0) FROM texts WHERE code <> 0 AND state NOT IN (?1, ?2)";
    let asked = [State::NotText as i64, State::Full as i64];
    Ok(bytes(db.query_row(sql, asked, |row| row.get(0))?))
}

// ── Texts ─────────────────────────────────────────────────────────────────

struct Wanted {
    thing: i64,
    entry: Entry,
    held: Option<String>,
    state: State,
    /// The text here is lent.
    lent: bool,
    /// Its meaning is read too.
    meant: bool,
}

/// What one batch of texts came to.
#[derive(Debug, Default)]
pub struct Took {
    /// The things whose text was asked for.
    pub asked: usize,
    /// Those of them whose bytes are not on this device, and those of these that
    /// may be in a moment.
    pub missing: Vec<i64>,
    pub soon: HashSet<i64>,
    /// Those there was no time for.
    pub left: Vec<i64>,
    /// A text that was lent went.
    pub gone: bool,
    /// Source code came to nothing, and leaves its room to other.
    pub roomier: bool,
}

/// Reads one batch of the texts that are due: source code after all others, and
/// of both the most recently changed first.
pub fn texts(drive: &Drive, db: &mut Connection, stopping: Stopping<'_>) -> Result<Took, Trouble> {
    let wanted = wanted(
        db,
        "x.state = ?1 ORDER BY x.code, x.changed DESC LIMIT ?2",
        [State::Due as i64, TEXTS],
    )?;
    take(drive, db, wanted, stopping)
}

/// Asks again for the texts of `things`, those of them that are missing
/// still.
pub fn missing(
    drive: &Drive,
    db: &mut Connection,
    things: &[i64],
    stopping: Stopping<'_>,
) -> Result<Took, Trouble> {
    let wanted = wanted(
        db,
        "x.state = ?1 AND x.thing IN (SELECT value FROM json_each(?2)) ORDER BY x.thing",
        params![State::Missing as i64, json!(things).to_string()],
    )?;
    take(drive, db, wanted, stopping)
}

/// Those of the files in a JSON object, `files_entries` id to `content_id`,
/// whose text is missing. The files first: they are few, the missing many.
pub const MISSING_OF: &str = "SELECT x.thing FROM json_each(?1) e \
    CROSS JOIN things t ON t.entry = e.key CROSS JOIN texts x ON x.thing = t.id \
    WHERE x.state = ?2 AND x.content = coalesce(e.value, x.content)";

/// Takes in what `news` tells. The things to ask for again soon, and whether a
/// text went that was lent and is no more. One whose bytes came is due.
pub fn news(
    drive: &Drive,
    db: &mut Connection,
    news: &News,
    stopping: Stopping<'_>,
) -> Result<(Vec<i64>, bool), Trouble> {
    let came: HashSet<&String> = news.came.iter().collect();
    let lent = news.lent.iter().flatten();
    let mut named: HashMap<&String, Option<&String>> = lent
        .map(|(entry, content)| (entry, Some(content)))
        .collect();
    named.extend(came.iter().map(|entry| (*entry, None)));
    let missing = db
        .prepare_cached(MISSING_OF)?
        .query_map(
            params![json!(named).to_string(), State::Missing as i64],
            |row| row.get(0),
        )?
        .collect::<Result<Vec<i64>, _>>()?;

    // Whether each of those lent still is, and still has to be.
    let (mut over, mut here) = (Vec::new(), Vec::new());
    let mut held = db.prepare_cached(
        "SELECT x.thing, t.entry, x.held FROM texts x JOIN things t ON t.id = x.thing \
         WHERE x.lent <> 0 AND x.held IS NOT NULL",
    )?;
    let mut rows = held.query([])?;
    while let Some(row) = rows.next()? {
        let (thing, entry, of): (i64, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        let still = |lent: &HashMap<String, String>| lent.get(&entry) == Some(&of);
        if news.lent.as_ref().is_some_and(|lent| !still(lent)) {
            over.push(thing);
        } else if came.contains(&entry) {
            here.push(thing);
        }
    }
    drop(rows);
    drop(held);
    unlend(drive, db, &over, stopping)?;
    if !here.is_empty() {
        batch(drive, db, |tx, _| {
            tx.execute(
                "UPDATE texts SET state = ?1 WHERE thing IN (SELECT value FROM json_each(?2))",
                params![State::Due as i64, json!(here).to_string()],
            )?;
            Ok(())
        })?;
    }
    Ok((missing, !over.is_empty()))
}

/// The things whose text is lent.
pub fn lent(db: &Connection) -> Result<Vec<i64>, Trouble> {
    let mut things = db.prepare_cached("SELECT thing FROM texts WHERE lent <> 0")?;
    let rows = things.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The texts of `things` are lent no more: they go, and each is asked for again,
/// as it may be here by now without that.
pub fn unlend(
    drive: &Drive,
    db: &mut Connection,
    things: &[i64],
    stopping: Stopping<'_>,
) -> Result<(), Trouble> {
    for part in things.chunks(ROWS) {
        stopping()?;
        batch(drive, db, |tx, changes| {
            for thing in part {
                sweep_later(tx, *thing)?;
                drop_text(tx, *thing, changes)?;
                tx.prepare_cached(
                    "UPDATE texts SET state = ?2, held = NULL, lent = 0 WHERE thing = ?1",
                )?
                .execute(params![thing, State::Due as i64])?;
            }
            Ok(())
        })?;
    }
    Ok(())
}

/// Tries one of the texts again that took too long, the one that did so least
/// often. Nothing is asked when there is none, or each was tried
/// [`SLOW_TRIES`] times.
pub fn slow(drive: &Drive, db: &mut Connection, stopping: Stopping<'_>) -> Result<Took, Trouble> {
    let wanted = wanted(
        db,
        "x.state = ?1 AND x.slow < ?2 ORDER BY x.slow, x.changed DESC LIMIT 1",
        [State::Slow as i64, SLOW_TRIES],
    )?;
    take(drive, db, wanted, stopping)
}

/// Every thing whose text is missing.
pub fn all_missing(db: &Connection) -> Result<Vec<i64>, Trouble> {
    let mut things = db.prepare_cached("SELECT thing FROM texts WHERE state = ?1")?;
    let rows = things.query_map([State::Missing as i64], |row| row.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

fn wanted(
    db: &Connection,
    which: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<Wanted>, Trouble> {
    let mut statement = db.prepare_cached(&format!(
        "SELECT x.thing, t.entry, x.content, x.size, x.media, t.title, x.held, x.state, x.lent, \
         x.meant FROM texts x JOIN things t ON t.id = x.thing WHERE {which}"
    ))?;
    let rows = statement.query_map(params, |row| {
        Ok(Wanted {
            thing: row.get(0)?,
            entry: Entry {
                id: row.get(1)?,
                content_id: row.get(2)?,
                size: bytes(row.get(3)?),
                media_type: row.get(4)?,
                name: row.get(5)?,
            },
            held: row.get(6)?,
            state: State::of(row.get(7)?),
            lent: row.get(8)?,
            meant: row.get(9)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The texts read at once.
pub const BATCH: usize = TEXTS as usize;

/// A text as it is written, or why there is none.
enum Prepared {
    Text {
        kind: Kind,
        text: String,
        pieces: Vec<Piece>,
        lent: bool,
    },
    NotHere {
        /// It may be in a moment.
        soon: bool,
    },
    NotText,
    TooLong,
}

/// Reads as many of `wanted` as one batch takes and writes what came.
fn take(
    drive: &Drive,
    db: &mut Connection,
    wanted: Vec<Wanted>,
    stopping: Stopping<'_>,
) -> Result<Took, Trouble> {
    let began = Instant::now();
    let mut read: Vec<(Wanted, Prepared)> = Vec::new();
    let mut bytes = 0;
    let mut took = Took::default();
    // Read and cut before the commit begins: a slow disk holds no lock.
    for wanted in wanted {
        stopping()?;
        if bytes >= TEXT_BYTES || took.asked > 0 && began.elapsed() >= TEXT_TIME {
            took.left.push(wanted.thing);
            continue;
        }
        // One file whose reading panics is not the end of the index.
        let prepare = AssertUnwindSafe(|| {
            let answer = drive.texts.read(&wanted.entry);
            in_time(drive, stopping, |go_on| {
                prepared(&wanted.entry, answer, go_on)
            })
        });
        let answer = match catch_unwind(prepare) {
            Ok(Err(Trouble::TooLong)) => Prepared::TooLong,
            Ok(answer) => answer?,
            Err(_) => {
                tracing::warn!(entry = %wanted.entry.id, "search: a text could not be read");
                Prepared::NotText
            }
        };
        took.asked += 1;
        match &answer {
            Prepared::Text { text, .. } => bytes += text.len(),
            Prepared::NotHere { soon }
                if wanted.held.as_ref() != Some(&wanted.entry.content_id) =>
            {
                if *soon {
                    took.soon.insert(wanted.thing);
                }
                took.missing.push(wanted.thing);
            }
            Prepared::NotText => took.roomier |= wanted.entry.is_code(),
            _ => {}
        }
        // Still not here: nothing to write, however many they are.
        if !matches!(answer, Prepared::NotHere { .. }) || wanted.state != State::Missing {
            read.push((wanted, answer));
        }
    }
    if read.is_empty() {
        return Ok(took);
    }
    took.gone = batch(drive, db, |tx, changes| {
        let mut gone = false;
        for (wanted, answer) in read {
            stopping()?;
            // What was written of one that takes too long is taken back, and
            // the others of the batch stay.
            let before = changes.len();
            tx.execute_batch("SAVEPOINT one")?;
            let written = in_time(drive, stopping, |go_on| {
                take_text(tx, &wanted, answer, changes, go_on)
            });
            gone |= match written {
                Err(Trouble::TooLong) => {
                    tx.execute_batch("ROLLBACK TO one")?;
                    changes.truncate(before);
                    put_aside(tx, &wanted, changes)?;
                    wanted.lent
                }
                written => written?,
            };
            tx.execute_batch("RELEASE one")?;
        }
        Ok(gone)
    })?;
    Ok(took)
}

/// What `work` comes to when it is done in time. It asks what it is given
/// whether to go on, many times a second.
fn in_time<T>(
    drive: &Drive,
    stopping: Stopping<'_>,
    work: impl FnOnce(Stopping<'_>) -> Result<T, Trouble>,
) -> Result<T, Trouble> {
    let began = Instant::now();
    work(&|| {
        stopping()?;
        match began.elapsed() >= drive.too_long {
            true => Err(Trouble::TooLong),
            false => Ok(()),
        }
    })
}

/// Marks a text that took too long. It is not due any more, so the next start
/// does not begin with it; and what it said before it no longer says.
fn put_aside(
    tx: &Transaction<'_>,
    wanted: &Wanted,
    changes: &mut Vec<Change>,
) -> Result<(), Trouble> {
    tracing::warn!(entry = %wanted.entry.id, "search: a text takes too long and is put aside");
    drop_text(tx, wanted.thing, changes)?;
    tx.prepare_cached(
        "UPDATE texts SET state = ?2, held = NULL, lent = 0, slow = slow + 1 WHERE thing = ?1",
    )?
    .execute(params![wanted.thing, State::Slow as i64])?;
    Ok(())
}

/// The words of what was read, cut into passages.
fn prepared(entry: &Entry, answer: Read, go_on: Stopping<'_>) -> Result<Prepared, Trouble> {
    let lent = matches!(answer, Read::Lent(_));
    let text = match answer {
        Read::Text(text) | Read::Lent(text) if !nul(text.as_bytes()) => text,
        Read::NotHere => return Ok(Prepared::NotHere { soon: false }),
        Read::NotYet => return Ok(Prepared::NotHere { soon: true }),
        _ => return Ok(Prepared::NotText),
    };
    let Some(kind) = Kind::of(&entry.name, entry.media_type.as_deref(), entry.size) else {
        return Ok(Prepared::NotText);
    };
    if kind == Kind::Code && minified(&entry.name, &text) {
        return Ok(Prepared::NotText);
    }
    go_on()?;
    // A page's markup is not its text.
    let text = match kind {
        Kind::Html => html::text(&text, go_on)?,
        _ => text,
    };
    let mut pieces = cut::pieces(&text, kind, go_on)?;
    // Never so many (`cut::BESIDE`), and the numbers of the rows hang on it.
    pieces.truncate(MOST_PLACES);
    Ok(Prepared::Text {
        kind,
        text,
        pieces,
        lent,
    })
}

/// How many passages are written between two looks at whether to go on.
const WRITTEN: usize = 64;

/// Writes what came of one text. Whether one that was lent went.
fn take_text(
    tx: &Transaction<'_>,
    wanted: &Wanted,
    answer: Prepared,
    changes: &mut Vec<Change>,
    go_on: Stopping<'_>,
) -> Result<bool, Trouble> {
    let entry = &wanted.entry;
    let set = |state: State, held: Option<&str>, lent: bool| -> Result<(), Trouble> {
        tx.prepare_cached("UPDATE texts SET state = ?2, held = ?3, lent = ?4 WHERE thing = ?1")?
            .execute(params![wanted.thing, state as i64, held, lent])?;
        Ok(())
    };
    let state = match &answer {
        Prepared::NotHere { .. } => State::Missing,
        Prepared::NotText => State::NotText,
        Prepared::TooLong => return Err(Trouble::TooLong),
        Prepared::Text { .. } => State::Held,
    };
    let Prepared::Text {
        kind,
        text,
        pieces,
        lent,
    } = answer
    else {
        // Asked for as its bytes were told to have come, and the text here is
        // of them.
        if state == State::Missing && wanted.held.as_ref() == Some(&entry.content_id) {
            set(State::Held, Some(&entry.content_id), wanted.lent)?;
            return Ok(false);
        }
        // What it said before it no longer says.
        drop_text(tx, wanted.thing, changes)?;
        set(state, None, false)?;
        return Ok(wanted.lent);
    };
    drop_text(tx, wanted.thing, changes)?;
    // What stands before each passage as it is embedded, and is kept as it was
    // used: their digests are of it.
    let lead: Option<String> = match kind.prose() && wanted.meant {
        true => Some(
            tx.prepare_cached(&format!("SELECT {LEAD} WHERE x.thing = ?1"))?
                .query_row([wanted.thing], |row| lead_in(row, 0))?,
        ),
        false => None,
    };
    tx.prepare_cached("UPDATE texts SET lead = ?2 WHERE thing = ?1")?
        .execute(params![wanted.thing, lead])?;
    for (place, piece) in pieces.iter().enumerate() {
        if place.is_multiple_of(WRITTEN) {
            go_on()?;
        }
        let row = row_of(wanted.thing, place + 1);
        let part = text.get(piece.start..piece.end).unwrap_or_default();
        tx.prepare_cached("INSERT INTO passages (id, heading, text) VALUES (?1, ?2, ?3)")?
            .execute(params![row, piece.heading, part])?;
        if kind == Kind::Code {
            tx.prepare_cached("INSERT INTO code (rowid, text, parts) VALUES (?1, ?2, ?3)")?
                .execute(params![row, folded(part), folded_parts(part)])?;
            continue;
        }
        let heading = folded(&piece.heading);
        tx.prepare_cached("INSERT INTO words (rowid, headings, text) VALUES (?1, ?2, ?3)")?
            .execute(params![row, heading, folded(part)])?;
        if !heading.is_empty() {
            tx.prepare_cached("INSERT INTO headings (rowid, path) VALUES (?1, ?2)")?
                .execute(params![row, heading])?;
        }
        if let Some(lead) = lead.as_ref().filter(|_| means(part)) {
            say(tx, row, [lead, &piece.heading, part], changes)?;
        }
    }
    changes.push(Change::Lent {
        thing: wanted.thing,
        lent,
    });
    set(State::Held, Some(&entry.content_id), lent)?;
    Ok(false)
}

fn drop_text(tx: &Transaction<'_>, thing: i64, changes: &mut Vec<Change>) -> Result<(), Trouble> {
    let range = rows_of(thing);
    let rows: Vec<i64> = tx
        .prepare_cached("SELECT id FROM passages WHERE id BETWEEN ?1 AND ?2")?
        .query_map([range.start(), range.end()], |row| row.get(0))?
        .collect::<Result<_, _>>()?;
    if !rows.is_empty() {
        let tables: &[&str] = match is_code(tx, thing)? {
            true => &["code"],
            false => &["words", "headings"],
        };
        for table in tables {
            let mut words = tx.prepare_cached(&format!("DELETE FROM {table} WHERE rowid = ?1"))?;
            for row in &rows {
                words.execute([row])?;
            }
        }
        tx.prepare_cached("DELETE FROM passages WHERE id BETWEEN ?1 AND ?2")?
            .execute([range.start(), range.end()])?;
    }
    // It is of passages that are gone.
    tx.prepare_cached("UPDATE texts SET lead = NULL WHERE thing = ?1 AND lead IS NOT NULL")?
        .execute([thing])?;
    unsay(tx, thing, false, changes)
}

/// Whether the words of `thing`'s text are with those of source code.
fn is_code(tx: &Transaction<'_>, thing: i64) -> Result<bool, Trouble> {
    let code = tx
        .prepare_cached("SELECT code FROM texts WHERE thing = ?1")?
        .query_row([thing], |row| row.get(0))
        .optional()?;
    Ok(code.unwrap_or_default())
}

fn nul(bytes: &[u8]) -> bool {
    bytes.iter().take(HEAD).any(|byte| *byte == 0)
}

/// [`Read::of`]'s text.
pub fn decoded(bytes: Vec<u8>) -> Option<String> {
    if nul(&bytes) {
        return None;
    }
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let text = String::from_utf8_lossy(error.as_bytes()).into_owned();
            let lost = text.matches(char::REPLACEMENT_CHARACTER).count();
            // One letter in ten: more than any language writes outside
            // ASCII in an old encoding, less than any binary holds.
            if lost * 10 > text.chars().count() {
                return None;
            }
            text
        }
    };
    Some(match text.strip_prefix('\u{feff}') {
        Some(text) => text.to_owned(),
        None => text,
    })
}

/// A place in a text as the file keeps it, and back.
fn number_of(place: usize) -> i64 {
    i64::try_from(place).unwrap_or(i64::MAX)
}

fn place(number: i64) -> usize {
    usize::try_from(number).unwrap_or_default()
}

// ── Meaning ───────────────────────────────────────────────────────────────

/// Whether a passage has words enough to mean anything ([`MEANT`]).
fn means(text: &str) -> bool {
    let mut count = 0;
    each_word(text, |_, _| count += 1);
    count >= MEANT
}

/// The words the encoder is given: a file's lead ([`crate::lead`]), a heading
/// and a text, each that says something apart from the next. A description has
/// no lead and stands under its node's title.
fn meant(words: [&str; 3]) -> String {
    let words = words.map(str::trim);
    let said: Vec<&str> = words.into_iter().filter(|part| !part.is_empty()).collect();
    said.join("\n\n")
}

/// Records what `row` means: `words` as [`meant`] puts them together, the last
/// of them its own. By the vector held for the same words, or by none yet. The
/// one the row had answers until then under a changed lead alone ([`leads`]):
/// a text or a description that is taken again is unsaid first ([`unsay`]).
fn say(
    tx: &Transaction<'_>,
    row: i64,
    words: [&str; 3],
    changes: &mut Vec<Change>,
) -> Result<(), Trouble> {
    let digest = Sha256::digest(meant(words).as_bytes());
    let digest = digest.as_slice();
    let vector = tx
        .prepare_cached("SELECT vector FROM vectors WHERE digest = ?1")?
        .query_row([digest], |row| row.get::<_, Vec<u8>>(0))
        .optional()?
        .map(|vector| signed(&vector));
    let [.., text] = words;
    tx.prepare_cached(
        "INSERT OR REPLACE INTO meanings (id, stop, digest, due) VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![
        row,
        number_of(text.len()),
        digest,
        vector.is_none()
    ])?;
    changes.extend(vector.map(|vector| Change::Said { row, vector }));
    Ok(())
}

/// Forgets what `thing`'s description means, or its text. The vectors stay
/// for a while: a passage that moved is found by its words ([`forget`]).
fn unsay(
    tx: &Transaction<'_>,
    thing: i64,
    description: bool,
    changes: &mut Vec<Change>,
) -> Result<(), Trouble> {
    let gone = tx
        .prepare_cached("DELETE FROM meanings WHERE id BETWEEN ?1 AND ?2")?
        .execute(said_at(thing, description))?;
    if gone > 0 {
        changes.push(Change::Unsaid { thing, description });
    }
    Ok(())
}

/// The first and the last row of `thing`'s description, or of its text.
fn said_at(thing: i64, description: bool) -> [i64; 2] {
    match description {
        true => [row_of(thing, 0); 2],
        false => [row_of(thing, 1), row_of(thing, MOST_PLACES)],
    }
}

/// Drops at once the vectors of what is to be unsaid of `thing`, but for those
/// that something else says too: the drive leaves it out from now on.
fn forget_now(tx: &Transaction<'_>, thing: i64, description: bool) -> Result<(), Trouble> {
    tx.prepare_cached(
        "DELETE FROM vectors WHERE digest IN \
         (SELECT digest FROM meanings WHERE id BETWEEN ?1 AND ?2) AND NOT EXISTS \
         (SELECT 1 FROM meanings m WHERE m.digest = vectors.digest \
          AND m.id NOT BETWEEN ?1 AND ?2)",
    )?
    .execute(said_at(thing, description))?;
    Ok(())
}

/// A passage to be embedded.
pub struct Due {
    row: i64,
    pub digest: Vec<u8>,
    /// The encoder could not take it before.
    pub failed: bool,
}

impl Due {
    /// The words the encoder is given.
    pub fn words(&self, db: &Connection) -> Result<String, Trouble> {
        words_of(db, self.row)
    }
}

/// Some of the passages to be embedded, those of the most recently changed
/// things first and those that failed before last, if `again`. Those whose
/// digest `known` names are left out.
pub fn due(db: &Connection, again: bool, known: &HashSet<Vec<u8>>) -> Result<Vec<Due>, Trouble> {
    let mut due = db.prepare_cached(
        "SELECT m.id, m.digest, m.due FROM meanings m \
         JOIN things t ON t.id = m.id >> 16 \
         WHERE m.due > 0 AND m.due <= ?1 ORDER BY m.due, t.changed DESC, m.id LIMIT ?2",
    )?;
    let tries = if again { TRIES } else { 1 };
    let most = i64::try_from(PASSAGES + known.len()).unwrap_or(i64::MAX);
    let rows = due.query_map([tries, most], |row| {
        Ok(Due {
            row: row.get(0)?,
            digest: row.get(1)?,
            failed: row.get::<_, i64>(2)? > 1,
        })
    })?;
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for due in rows {
        let due = due?;
        if !known.contains(&due.digest) && seen.insert(due.digest.clone()) {
            found.push(due);
        }
    }
    Ok(found)
}

/// Records what the encoder made of passages, by their digests: a vector, or
/// that it could not take it. One it never can is no longer waited for, and
/// is remembered as such until another encoder comes.
pub fn embedded(
    drive: &Drive,
    db: &mut Connection,
    made: Vec<(Vec<u8>, Option<Vec<i8>>)>,
) -> Result<(), Trouble> {
    batch(drive, db, |tx, changes| {
        for (digest, vector) in made {
            let Some(vector) = vector else {
                let given_up = tx
                    .prepare_cached(
                        "UPDATE meanings SET due = CASE WHEN due >= ?2 THEN -1 ELSE due + 1 END \
                         WHERE digest = ?1 AND due > 0 RETURNING due = -1",
                    )?
                    .query_map(params![digest, TRIES], |row| row.get(0))?
                    .collect::<Result<Vec<bool>, _>>()?;
                if given_up.contains(&true) {
                    tracing::warn!(
                        passages = given_up.len(),
                        "search: a passage is one the model cannot take"
                    );
                }
                continue;
            };
            let said: Vec<i64> = tx
                .prepare_cached(
                    "UPDATE meanings SET due = 0 WHERE digest = ?1 AND due <> 0 RETURNING id",
                )?
                .query_map([&digest], |row| row.get(0))?
                .collect::<Result<_, _>>()?;
            // Nobody means it any more: it was changed while it was made.
            if said.is_empty() {
                continue;
            }
            tx.prepare_cached("INSERT OR REPLACE INTO vectors (digest, vector) VALUES (?1, ?2)")?
                .execute(params![digest, unsigned(&vector)])?;
            changes.extend(said.into_iter().map(|row| Change::Said {
                row,
                vector: vector.clone(),
            }));
        }
        Ok(())
    })
}

/// The words `row` was recorded to mean ([`meant`]), from what is held.
fn words_of(db: &Connection, row: i64) -> Result<String, Trouble> {
    if store::names_row(row) {
        let mut described = db.prepare_cached(
            "SELECT t.title, t.about, m.stop FROM meanings m JOIN things t ON t.id = m.id >> 16 \
             WHERE m.id = ?1",
        )?;
        return Ok(described.query_row([row], |row| {
            let (title, about) = (row.get_ref(0)?.as_str()?, row.get_ref(1)?.as_str()?);
            let said = about.get(..place(row.get(2)?)).unwrap_or(about);
            Ok(meant(["", title, said]))
        })?);
    }
    let mut passage = db.prepare_cached(
        "SELECT coalesce(x.lead, ''), p.heading, p.text FROM passages p \
         JOIN texts x ON x.thing = p.id >> 16 WHERE p.id = ?1",
    )?;
    Ok(passage.query_row([row], |row| {
        let [lead, heading, text] = [0, 1, 2].map(|n| row.get_ref(n));
        Ok(meant([
            lead?.as_str()?,
            heading?.as_str()?,
            text?.as_str()?,
        ]))
    })?)
}

/// Drops the vectors no passage has any more, unless the drive is only gone
/// for now: a replica that is set back loses its rows and gets them again,
/// and what is still to be read may need the vectors it had. Whether it did.
pub fn forget(drive: &Drive, db: &mut Connection) -> Result<bool, Trouble> {
    let away: bool = db
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM texts WHERE state = ?1) \
             OR NOT EXISTS (SELECT 1 FROM things WHERE entry IS NOT NULL)",
        )?
        .query_row([State::Due as i64], |row| row.get(0))?;
    if away {
        return Ok(false);
    }
    batch(drive, db, |tx, _| {
        tx.execute(
            "DELETE FROM vectors WHERE NOT EXISTS \
             (SELECT 1 FROM meanings m WHERE m.digest = vectors.digest)",
            [],
        )?;
        Ok(())
    })?;
    Ok(true)
}

/// Set while words of things that went may be left in `words`, and in `code`.
const SWEEP: &str = "sweep";
const SWEEP_CODE: &str = "sweep code";

/// Whether something is to be swept.
pub fn to_sweep(db: &Connection) -> Result<bool, Trouble> {
    Ok(store::get(db, SWEEP)?.is_some() || store::get(db, SWEEP_CODE)?.is_some())
}

/// What `thing` says is about to go, its name too, and is swept from the disk.
fn sweep_later(tx: &Transaction<'_>, thing: i64) -> Result<(), Trouble> {
    store::set(tx, SWEEP, "1")?;
    match is_code(tx, thing)? {
        true => store::set(tx, SWEEP_CODE, "1"),
        false => Ok(()),
    }
}

/// Rewrites the word index without the words of what was deleted, a little
/// at a time: FTS5 only marks a row as gone, and its words, with their
/// places, stay on the disk until the piece they are in is merged.
pub struct Sweep {
    /// The tables to be done, the last one first, and what says so.
    left: Vec<(&'static str, &'static str)>,
    /// Every piece of that one was taken in.
    begun: bool,
}

impl Sweep {
    pub fn new(db: &Connection) -> Result<Self, Trouble> {
        let mut left = Vec::new();
        for (table, key) in [("code", SWEEP_CODE), ("words", SWEEP)] {
            if store::get(db, key)?.is_some() {
                left.push((table, key));
            }
        }
        Ok(Self { left, begun: false })
    }

    /// Goes on with it; `more` keeps it to be done again. Whether it is done.
    pub fn go_on(&mut self, db: &Connection, more: bool) -> Result<bool, Trouble> {
        let began = Instant::now();
        while let Some((table, key)) = self.left.last().copied() {
            let merge = |pages: i64| -> Result<bool, Trouble> {
                let sql = format!("INSERT INTO {table} ({table}, rank) VALUES ('merge', ?1)");
                let before = db.total_changes();
                db.prepare_cached(&sql)?.execute([pages])?;
                // As FTS5 tells it: under two changes, there was nothing to merge.
                Ok(db.total_changes() - before < 2)
            };
            if !self.begun {
                merge(-SWEPT)?;
                self.begun = true;
            }
            while !merge(SWEPT)? {
                if began.elapsed() >= SWEEP_TIME {
                    return Ok(false);
                }
            }
            if table == "words" {
                db.execute_batch(
                    "INSERT INTO headings (headings) VALUES ('optimize');
                     INSERT INTO places (places) VALUES ('optimize');",
                )?;
            }
            if !more {
                db.prepare_cached("DELETE FROM meta WHERE key = ?1")?
                    .execute([key])?;
            }
            self.left.pop();
            self.begun = false;
        }
        Ok(true)
    }
}
