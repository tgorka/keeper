//! Decode one bounded batch at a time. File bytes and vector inputs are independently
//! checked against their pins before a transaction can become visible.

use std::collections::{HashMap, HashSet};

use anyhow::{ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use keeper_graph_protocol::private::{judge, Judged};
use regex::Regex;
use rusqlite::{params, Connection};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::private::Left;
use super::{decimal, digest, rules, state, Meta, Query, INVALID, PROFILE, RULED};

const MAX_DOCUMENT: usize = 16 * 1024 * 1024;
const MAX_BINDINGS: usize = 32_768;
const MAX_MEMORIES: usize = 16;
const BATCH_BYTES: usize = 1024 * 1024;
const BATCH_FILES: usize = 16;
const VECTOR_BYTES: usize = 384 * 4;

const SCHEMA: &str = "
CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE files(entry_id TEXT PRIMARY KEY,revision TEXT NOT NULL,content_id TEXT NOT NULL,
                   node_id TEXT,title TEXT NOT NULL,text TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE vectors(vector_digest TEXT PRIMARY KEY,payload BLOB NOT NULL CHECK(length(payload)=1536)) WITHOUT ROWID;
CREATE TABLE bindings(entry_id TEXT REFERENCES files ON DELETE CASCADE,ordinal INTEGER NOT NULL,
 byte_start INTEGER,byte_end INTEGER,input_digest TEXT,vector_digest TEXT REFERENCES vectors NOT NULL,
 PRIMARY KEY(entry_id,ordinal)) WITHOUT ROWID;
CREATE TABLE nodes(id TEXT PRIMARY KEY,kind TEXT NOT NULL,title TEXT NOT NULL,revision TEXT NOT NULL,tags TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE edges(id TEXT PRIMARY KEY,from_id TEXT REFERENCES nodes,to_id TEXT REFERENCES nodes,type TEXT NOT NULL,revision TEXT NOT NULL) WITHOUT ROWID;
CREATE INDEX outbound ON edges(from_id);
CREATE INDEX inbound ON edges(to_id);
CREATE INDEX by_node ON files(node_id);
CREATE TABLE withheld(content_id TEXT PRIMARY KEY) WITHOUT ROWID;
";

pub(super) fn decode<T: DeserializeOwned>(value: Value) -> Result<T> {
    // Deserializer diagnostics can contain the actual document.
    serde_json::from_value(value).map_err(|_| anyhow::anyhow!(INVALID))
}

#[derive(Deserialize, PartialEq)]
pub(super) struct Pin {
    pub(super) entry_id: String,
    revision: String,
    pub(super) content_id: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub(super) node_id: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Entry {
    #[serde(flatten)]
    pub(super) pin: Pin,
    size: usize,
}

#[derive(Deserialize)]
pub(super) struct Node {
    pub(super) id: String,
    pub(super) kind: String,
    title: String,
    revision: String,
    pub(super) tags: Vec<String>,
}

#[derive(Deserialize)]
pub(super) struct Edge {
    id: String,
    pub(super) from_id: String,
    pub(super) to_id: String,
    #[serde(rename = "type")]
    pub(super) kind: String,
    revision: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Memory {
    id: String,
    kind: String,
    topic: String,
    statement: String,
    citation: Citation,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Citation {
    entry_id: String,
    revision: String,
    content_id: String,
    byte_start: u32,
    byte_end: u32,
}

#[derive(Deserialize)]
pub(super) struct Manifest {
    pub version: u8,
    pub domain: String,
    pub profile: String,
    pub epoch: String,
    pub generation: String,
    pub unchanged: bool,
    pub expires_ms: u64,
    pub(super) files: Vec<Entry>,
    pub(super) nodes: Vec<Node>,
    pub(super) edges: Vec<Edge>,
    #[serde(default)]
    pub(super) memories: Vec<Value>,
    /// In version 3 alone, and there also when there are none.
    #[serde(default)]
    pub(super) rules: Option<Vec<Value>>,
}

impl Manifest {
    /// The answer to a request of `version`.
    pub fn parse(value: Value, version: u8) -> Result<Self> {
        let doc: Self = decode(value)?;
        ensure!(
            doc.version == version
                && doc.rules.is_some() == (version == RULED)
                && doc.profile == PROFILE
                && decimal(&doc.epoch)
                && digest(&doc.generation)
                && !doc.domain.trim().is_empty()
                && doc.expires_ms > state::now()?
                && doc.files.len() <= 65_536
                && doc.nodes.len() <= 65_536
                && doc.edges.len() <= 131_072
                && doc.memories.len() <= MAX_MEMORIES
                && doc.nodes.iter().map(|node| node.tags.len()).sum::<usize>() <= 131_072,
            INVALID
        );
        if doc.unchanged {
            ensure!(
                doc.files.is_empty()
                    && doc.nodes.is_empty()
                    && doc.edges.is_empty()
                    && doc.memories.is_empty()
                    && doc.rules.as_ref().is_none_or(Vec::is_empty),
                INVALID
            );
        }
        Ok(doc)
    }
}

#[derive(Deserialize)]
struct Batch {
    version: u8,
    profile: String,
    epoch: String,
    files: Vec<Document>,
}

#[derive(Deserialize)]
struct Document {
    #[serde(flatten)]
    pin: Pin,
    title: String,
    text: String,
    bindings: Vec<Binding>,
}

#[derive(Deserialize)]
struct Binding {
    ordinal: usize,
    byte_start: usize,
    byte_end: usize,
    heading: String,
    input_digest: String,
    vector_digest: String,
    vector: String,
}

/// Bring the stage to `doc`. Each batch is kept as it comes, so that a refresh that
/// is interrupted need not ask for it again; what the whole must hold is checked at
/// the end, before anything of it can be published.
pub(super) fn apply(
    db: &mut Connection,
    meta: &Meta,
    mut doc: Manifest,
    initialize: bool,
    query: &mut Query<'_>,
) -> Result<()> {
    let tx = db.transaction()?;
    if initialize {
        tx.execute_batch(SCHEMA)?;
    }
    meta.write(&tx)?;
    // What is marked private is no part of it: whatever the marks of the map and the
    // texts judged before tell is not even asked for.
    let mut left = Left::of(&doc, &withheld(&tx)?);
    left.take_from(&mut doc);
    tx.execute_batch("DELETE FROM edges; DELETE FROM nodes;")?;
    {
        let mut nodes = tx.prepare("INSERT INTO nodes VALUES (?,?,?,?,?)")?;
        for node in &doc.nodes {
            nodes.execute(params![
                &node.id,
                &node.kind,
                &node.title,
                &node.revision,
                serde_json::to_string(&node.tags)?
            ])?;
        }
        let mut edges = tx.prepare("INSERT INTO edges VALUES (?,?,?,?,?)")?;
        for edge in &doc.edges {
            edges.execute(params![
                &edge.id,
                &edge.from_id,
                &edge.to_id,
                &edge.kind,
                &edge.revision
            ])?;
        }
    }

    ensure!(
        !tx.prepare("PRAGMA foreign_key_check(edges)")?.exists([])?,
        INVALID
    );
    let changed = changed_entries(&tx, &doc.files)?;
    tx.commit()?;
    let mut pending = changed.as_slice();
    while !pending.is_empty() {
        let mut count = 1;
        let mut bytes = pending[0].size;
        while count < pending.len().min(BATCH_FILES) && bytes + pending[count].size <= BATCH_BYTES {
            bytes += pending[count].size;
            count += 1;
        }
        let (batch, rest) = pending.split_at(count);
        fetch(db, doc.version, &meta.epoch, batch, query)?;
        pending = rest;
    }
    let tx = db.transaction()?;
    // And what a text that came now says of itself.
    left.add_texts(&doc, &withheld(&tx)?);
    left.take_from(&mut doc);
    for entry in &left.entries {
        tx.execute("DELETE FROM bindings WHERE entry_id=?", [entry])?;
        tx.execute("DELETE FROM files WHERE entry_id=?", [entry])?;
    }
    for node in &left.nodes {
        tx.execute("DELETE FROM edges WHERE from_id=?1 OR to_id=?1", [node])?;
        tx.execute("DELETE FROM nodes WHERE id=?", [node])?;
    }
    replace_memories(&tx, doc.memories)?;
    rules::replace(&tx, doc.rules)?;
    tx.execute(
        "DELETE FROM vectors WHERE vector_digest NOT IN (SELECT vector_digest FROM bindings)",
        [],
    )?;
    // A WITHOUT ROWID lookup can read the whole file, including overflow
    // pages, per binding. Validate both references as sets in the private
    // stage instead. No row is published before all foreign keys pass.
    for check in [
        "SELECT entry_id FROM bindings EXCEPT SELECT entry_id FROM files",
        "SELECT vector_digest FROM bindings EXCEPT SELECT vector_digest FROM vectors",
    ] {
        ensure!(!tx.prepare(check)?.exists([])?, INVALID);
    }
    let check: String = tx.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    ensure!(check == "ok", INVALID);
    tx.commit()?;
    Ok(())
}

/// The contents whose texts were judged and are not open, by their ids alone.
fn withheld(db: &Connection) -> Result<HashSet<String>> {
    let mut rows = db.prepare("SELECT content_id FROM withheld")?;
    let rows = rows.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn replace_memories(db: &Connection, rows: Vec<Value>) -> Result<()> {
    // Older v2 images have no memory table. Upgrade only the private stage,
    // replacing the entire approved set even on a memory-only rebase.
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS memories(id TEXT PRIMARY KEY, body TEXT NOT NULL) WITHOUT ROWID;
         DELETE FROM memories;",
    )?;
    if rows.is_empty() {
        return Ok(());
    }
    let id = Regex::new(r"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")?;
    let topic = Regex::new(r"^[a-z][a-z0-9._-]{0,63}$")?;
    let mut topics = HashSet::new();
    let mut source = db.prepare(
        "SELECT 1 FROM files f
         WHERE f.entry_id=?1 AND f.revision=?2 AND f.content_id=?3 AND octet_length(f.text)>=?5
           AND EXISTS (SELECT 1 FROM bindings b WHERE b.entry_id=f.entry_id
                       AND b.byte_start=?4 AND b.byte_end=?5)",
    )?;
    let mut insert = db.prepare("INSERT INTO memories(id,body) VALUES (?,?)")?;
    for row in rows {
        // Serde also accepts positional sequences for structs. Require named fields.
        ensure!(row.get("citation").is_some_and(Value::is_object), INVALID);
        let memory: Memory = decode(row)?;
        let c = &memory.citation;
        ensure!(
            id.is_match(&memory.id)
                && matches!(memory.kind.as_str(), "preference" | "decision")
                && topic.is_match(&memory.topic)
                && (1..=512).contains(&memory.statement.len())
                && memory.statement.trim() == memory.statement
                && !memory.statement.contains(char::is_control)
                && c.byte_start < c.byte_end
                && c.byte_end as usize <= MAX_DOCUMENT,
            INVALID
        );
        ensure!(
            source.exists(params![
                c.entry_id,
                c.revision,
                c.content_id,
                c.byte_start,
                c.byte_end
            ])?,
            INVALID
        );
        insert.execute(params![memory.id, serde_json::to_string(&memory)?])?;
        ensure!(topics.insert((memory.kind, memory.topic)), INVALID);
    }
    Ok(())
}

fn changed_entries<'a>(db: &Connection, files: &'a [Entry]) -> Result<Vec<&'a Entry>> {
    let mut pins = HashMap::with_capacity(files.len());
    for file in files {
        let pin = &file.pin;
        ensure!(
            file.size <= MAX_DOCUMENT
                && (1..=128).contains(&pin.entry_id.len())
                && pin
                    .entry_id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
                && decimal(&pin.revision)
                && pin.revision.len() <= 20
                && pin.content_id.strip_prefix("sha256:").is_some_and(digest),
            INVALID
        );
        ensure!(pins.insert(&pin.entry_id, file).is_none(), INVALID);
    }

    let mut old =
        db.prepare("SELECT entry_id,revision,content_id,node_id,octet_length(text) FROM files")?;
    let mut remove = Vec::new();
    let mut rows = old.query([])?;
    while let Some(row) = rows.next()? {
        let pin = Pin {
            entry_id: row.get(0)?,
            revision: row.get(1)?,
            content_id: row.get(2)?,
            node_id: row.get(3)?,
        };
        let size = usize::try_from(row.get::<_, i64>(4)?)?;
        if pins
            .get(&pin.entry_id)
            .is_some_and(|f| f.pin == pin && f.size == size)
        {
            pins.remove(&pin.entry_id);
        } else {
            remove.push(pin.entry_id);
        }
    }
    let mut unbind = db.prepare("DELETE FROM bindings WHERE entry_id=?")?;
    let mut delete = db.prepare("DELETE FROM files WHERE entry_id=?")?;
    for id in remove {
        unbind.execute([&id])?;
        delete.execute([id])?;
    }
    Ok(files
        .iter()
        .filter(|f| pins.contains_key(&f.pin.entry_id))
        .collect())
}

fn fetch(
    db: &mut Connection,
    version: u8,
    epoch: &str,
    files: &[&Entry],
    query: &mut Query<'_>,
) -> Result<()> {
    let ids: Vec<_> = files.iter().map(|f| &f.pin.entry_id).collect();
    let batch: Batch = decode(query(
        json!({"version":version,"kind":"files","epoch":epoch,"ids":ids}),
    )?)?;
    ensure!(
        batch.version == version
            && batch.profile == PROFILE
            && batch.epoch == epoch
            && batch.files.len() == files.len(),
        INVALID
    );
    let tx = db.transaction()?;
    let mut expected: HashMap<_, _> = files.iter().map(|f| (&f.pin.entry_id, f)).collect();
    for doc in batch.files {
        let file = expected.remove(&doc.pin.entry_id).context(INVALID)?;
        ensure!(doc.pin == file.pin && doc.text.len() == file.size, INVALID);
        doc.save(&tx)?;
    }
    tx.commit()?;
    Ok(())
}

impl Document {
    fn save(self, db: &Connection) -> Result<()> {
        let pin = self.pin;
        ensure!(
            (1..=4096).contains(&self.title.len())
                && self.bindings.len() <= MAX_BINDINGS
                && pin.content_id
                    == format!(
                        "sha256:{}",
                        hex::encode(Sha256::digest(self.text.as_bytes()))
                    ),
            INVALID
        );
        if judge(&self.text) != Judged::Open {
            db.execute(
                "INSERT OR IGNORE INTO withheld VALUES (?)",
                [&pin.content_id],
            )?;
            return Ok(());
        }
        db.execute(
            "INSERT INTO files VALUES (?,?,?,?,?,?)",
            params![
                pin.entry_id,
                pin.revision,
                pin.content_id,
                pin.node_id,
                self.title,
                self.text
            ],
        )?;
        let mut vectors = db.prepare_cached("INSERT OR IGNORE INTO vectors VALUES (?,?)")?;
        let mut bindings = db.prepare_cached("INSERT INTO bindings VALUES (?,?,?,?,?,?)")?;
        let mut covered = 0;
        // Cap aggregate work even for malformed, heavily overlapping ranges.
        let mut remaining = MAX_BINDINGS * 1200;
        for (i, b) in self.bindings.into_iter().enumerate() {
            // The native windows overlap. Verify the supplied half-open UTF-8
            // ranges directly, without reconstructing sections or tokenizing.
            ensure!(
                b.ordinal == i + 1 && b.byte_start <= covered && b.byte_end > covered,
                INVALID
            );
            let span = self.text.get(b.byte_start..b.byte_end).context(INVALID)?;
            remaining = remaining.checked_sub(span.len()).context(INVALID)?;
            let payload = b.verify(&self.title, span)?;
            vectors.execute(params![b.vector_digest, payload.as_slice()])?;
            bindings.execute(params![
                pin.entry_id,
                b.ordinal as i64,
                b.byte_start as i64,
                b.byte_end as i64,
                b.input_digest,
                b.vector_digest
            ])?;
            covered = b.byte_end;
        }
        ensure!(covered == self.text.len(), INVALID);
        Ok(())
    }
}

impl Binding {
    fn verify(&self, title: &str, span: &str) -> Result<[u8; VECTOR_BYTES]> {
        ensure!(
            self.heading.len() <= 192 && self.vector.len() == 2048,
            INVALID
        );
        let mut input = Sha256::new();
        input.update(title);
        if !self.heading.is_empty() {
            input.update(" › ");
            input.update(&self.heading);
        }
        input.update("\n\n");
        input.update(span);
        ensure!(hex::encode(input.finalize()) == self.input_digest, INVALID);

        let mut bytes = [0; VECTOR_BYTES];
        let len = STANDARD
            .decode_slice(&self.vector, &mut bytes)
            .map_err(|_| anyhow::anyhow!(INVALID))?;
        ensure!(
            len == VECTOR_BYTES && hex::encode(Sha256::digest(bytes)) == self.vector_digest,
            INVALID
        );
        let mut squared = 0.0;
        for chunk in bytes.as_chunks::<4>().0 {
            let value = f64::from(f32::from_le_bytes(*chunk));
            squared += value * value;
        }
        ensure!((squared.sqrt() - 1.0).abs() <= 0.0001, INVALID);
        Ok(bytes)
    }
}
