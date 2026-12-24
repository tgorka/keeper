//! Which files of a drive are the text from outside of another (D-95). While a
//! file was changed here and at its source, the runner of its connection keeps
//! the source's text beside it, under the name [`keeper_paths::outside`] tells.
//! The two are one thing to a person: whoever lists, counts or finds files for
//! one asks here, so that they all say the same.
//!
//! A name alone proves nothing, for anybody may give it. A file is such a text
//! when it lies below a folder whose runner keeps both texts ([`folders`]), the
//! file it is named after lies beside it, and nobody the domain's directory
//! names wrote it last: a person and an agent stand there, a runner does not.
//! While that directory is not on this device, nobody can say so and no file is
//! one. What somebody wrote stays a file of its own.

use std::collections::{BTreeSet, HashMap};

use keeper_paths::names::name_fold;
use keeper_paths::outside::original;
/// What the name of every such text holds.
pub use keeper_paths::outside::MARK;
use serde_json::{json, Map, Value};

use crate::{Replica, ReplicaError};

/// Where to look.
#[derive(Debug, Clone, Copy)]
pub enum Among<'a> {
    /// Every live file of the domain. It reads each one's name.
    All,
    /// The live files right in these folders, by their entries.
    Folders(&'a [String]),
    /// These files alone, by their entries.
    Files(&'a [String]),
}

impl Among<'_> {
    /// How `row` is told to be among them: a column, and what it is one of.
    fn ids(&self) -> Option<(&'static str, &[String])> {
        match self {
            Self::All => None,
            Self::Folders(ids) => Some(("parent_id", ids)),
            Self::Files(ids) => Some(("id", ids)),
        }
    }
}

/// A text from outside, and the file it stands beside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beside {
    /// The entry of the text from outside.
    pub text: String,
    /// The entry of the file it is another version of.
    pub of: String,
    /// The folder both lie in.
    pub folder: String,
}

const CONNECTIONS: &str = "connections/";

/// The folders of the domain below which a runner keeps both texts of a conflict,
/// by the documents of its connections. `both` is the contract's word on them
/// (`keeper_settings_api::connections::both_ways`), each given by its key and its
/// text. Most domains have none, and then there is nothing to look for.
///
/// # Errors
///
/// The replica does not read.
pub fn folders(
    replica: &dyn Replica,
    both: fn(&[(String, String)]) -> Vec<String>,
) -> Result<Vec<String>, ReplicaError> {
    let documents: Vec<(String, String)> = documents(replica)?
        .into_iter()
        .filter_map(|(key, text)| Some((key, text?)))
        .collect();
    Ok(match documents.is_empty() {
        true => Vec::new(),
        false => both(&documents),
    })
}

/// The document of every connection of the domain, by its key; without its text
/// where that is not on this device.
///
/// # Errors
///
/// The replica does not read.
pub fn documents(replica: &dyn Replica) -> Result<Vec<(String, Option<String>)>, ReplicaError> {
    let sql =
        format!("SELECT key, value, value_blob FROM config_values WHERE key LIKE '{CONNECTIONS}%'");
    let found = rows(replica, &sql, &[])?;
    Ok(found
        .iter()
        .filter(|row| text(row, "key").starts_with(CONNECTIONS))
        .map(|row| (text(row, "key").to_owned(), document(replica, row)))
        .collect())
}

/// The text of a document's row; `None` where it is not on this device.
fn document(replica: &dyn Replica, row: &Map<String, Value>) -> Option<String> {
    let column = |key: &str| serde_json::from_str::<Value>(text(row, key)).unwrap_or_default();
    if let Value::String(text) = column("value") {
        return Some(text);
    }
    let blob = column("value_blob");
    let bytes = replica.cached_blob(blob.get("blobId")?.as_str()?).ok()?;
    String::from_utf8(bytes).ok()
}

/// How many ids one statement is given.
const BATCH: usize = 500;

const FILES: &str = "SELECT id, parent_id, name, kind, lifecycle, author_actor \
     FROM files_entries WHERE domain = ?1 AND kind = 'file' AND lifecycle = 'live'";

/// The texts from outside `among` the live files of `domain`, as this device's
/// rows have them: below `folders`, which [`folders`] tells.
///
/// # Errors
///
/// The replica does not read. One that has no files or no directory has no such
/// text.
pub fn beside(
    replica: &dyn Replica,
    domain: &str,
    folders: &[String],
    among: Among<'_>,
) -> Result<Vec<Beside>, ReplicaError> {
    if folders.is_empty() {
        return Ok(Vec::new());
    }
    let named = format!("{FILES} AND instr(name, '{MARK}') > 0");
    let mut found = Vec::new();
    match among.ids() {
        None => found = rows(replica, &named, &[json!(domain)])?,
        Some((column, ids)) => {
            let sql = format!("{named} AND {column} IN (SELECT value FROM json_each(?2))");
            for part in ids.chunks(BATCH) {
                found.extend(rows(replica, &sql, &[json!(domain), list(part)])?);
            }
        }
    }
    let texts: Vec<(&Map<String, Value>, String)> = found
        .iter()
        .filter(|row| is_live_file(row))
        .filter(|row| match among.ids() {
            None => true,
            Some((column, ids)) => ids.iter().any(|id| id == text(row, column)),
        })
        .filter_map(|row| Some((row, original(text(row, "name"))?)))
        .collect();
    if texts.is_empty() {
        return Ok(Vec::new());
    }
    let of = originals(replica, domain, &texts)?;
    let Some(known) = directory(replica, texts.iter().map(|(row, _)| *row))? else {
        return Ok(Vec::new());
    };
    let mut lies: HashMap<String, bool> = HashMap::new();
    let mut besides = Vec::with_capacity(texts.len());
    for (row, name) in texts {
        let folder = text(row, "parent_id").to_owned();
        if known.contains(text(row, "author_actor")) {
            continue;
        }
        if !lies.contains_key(&folder) {
            lies.insert(folder.clone(), is_in(replica, &folder, folders)?);
        }
        if lies.get(&folder) != Some(&true) {
            continue;
        }
        let place = (folder, name);
        if let Some(of) = of.get(&place) {
            besides.push(Beside {
                text: text(row, "id").to_owned(),
                of: of.clone(),
                folder: place.0,
            });
        }
    }
    Ok(besides)
}

/// The live files that `texts` are named after, by folder and name.
fn originals(
    replica: &dyn Replica,
    domain: &str,
    texts: &[(&Map<String, Value>, String)],
) -> Result<HashMap<(String, String), String>, ReplicaError> {
    let folders = distinct(texts.iter().map(|(row, _)| text(row, "parent_id")));
    let names = distinct(texts.iter().map(|(_, name)| name.as_str()));
    let sql = format!(
        "{FILES} AND parent_id IN (SELECT value FROM json_each(?2)) \
         AND name IN (SELECT value FROM json_each(?3))"
    );
    let mut found = HashMap::new();
    for folders in folders.chunks(BATCH) {
        for names in names.chunks(BATCH) {
            let asked = [json!(domain), list(folders), list(names)];
            for row in rows(replica, &sql, &asked)? {
                if is_live_file(&row) {
                    let of = |key: &str| text(&row, key).to_owned();
                    found.insert((of("parent_id"), of("name")), of("id"));
                }
            }
        }
    }
    Ok(found)
}

/// A drive is no deeper than this.
const DEEPEST: usize = 256;

/// The names of the folders from the drive's root down to `folder`; none where
/// one of them is not here.
fn path(replica: &dyn Replica, folder: &str) -> Result<Vec<String>, ReplicaError> {
    let mut names = Vec::new();
    let mut at = folder.to_owned();
    for _ in 0..DEEPEST {
        let sql = "SELECT id, parent_id, name FROM files_entries WHERE id = ?1";
        let found = rows(replica, sql, &[json!(at)])?;
        let Some(row) = found.iter().find(|row| text(row, "id") == at) else {
            break;
        };
        // A drive's root is its own parent, and its name is the drive's.
        if text(row, "parent_id") == at {
            names.reverse();
            return Ok(names);
        }
        names.push(text(row, "name").to_owned());
        at = text(row, "parent_id").to_owned();
    }
    Ok(Vec::new())
}

/// Whether the folder `folder`, by its entry, is one of `folders` or lies below
/// one, as far as this device's rows say.
///
/// # Errors
///
/// The replica does not read.
pub fn is_in(
    replica: &dyn Replica,
    folder: &str,
    folders: &[String],
) -> Result<bool, ReplicaError> {
    if folders.is_empty() {
        return Ok(false);
    }
    let path = path(replica, folder)?;
    Ok(folders.iter().any(|target| is_below(target, &path)))
}

/// Whether `path` is the folder `target` or lies below it, names compared as the
/// drive compares them.
fn is_below(target: &str, path: &[String]) -> bool {
    let target: Vec<String> = target.split('/').map(name_fold).collect();
    path.len() >= target.len() && target.iter().zip(path).all(|(a, b)| *a == name_fold(b))
}

/// Who of the last writers of `files` the domain's directory names; `None` while
/// that is not on this device.
fn directory<'a>(
    replica: &dyn Replica,
    files: impl Iterator<Item = &'a Map<String, Value>>,
) -> Result<Option<BTreeSet<String>>, ReplicaError> {
    if rows(replica, "SELECT id FROM actors LIMIT 1", &[])?.is_empty() {
        return Ok(None);
    }
    let writers = distinct(files.map(|row| text(row, "author_actor")));
    let mut known = BTreeSet::new();
    for part in writers.chunks(BATCH) {
        let sql = "SELECT id FROM actors WHERE id IN (SELECT value FROM json_each(?1))";
        let found = rows(replica, sql, &[list(part)])?;
        known.extend(found.iter().map(|row| text(row, "id").to_owned()));
    }
    Ok(Some(known))
}

fn is_live_file(row: &Map<String, Value>) -> bool {
    text(row, "kind") == "file" && text(row, "lifecycle") == "live"
}

fn distinct<'a>(all: impl Iterator<Item = &'a str>) -> Vec<String> {
    let all: BTreeSet<&str> = all.collect();
    all.into_iter().map(str::to_owned).collect()
}

/// `ids` as one parameter, for `json_each`.
fn list(ids: &[String]) -> Value {
    json!(json!(ids).to_string())
}

/// Rows of the replica; a table it has not is one with no rows.
fn rows(
    replica: &dyn Replica,
    sql: &str,
    params: &[Value],
) -> Result<Vec<Map<String, Value>>, ReplicaError> {
    match replica.query(sql, params) {
        Err(error) if error.to_string().contains("no such table") => Ok(Vec::new()),
        found => found,
    }
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}
