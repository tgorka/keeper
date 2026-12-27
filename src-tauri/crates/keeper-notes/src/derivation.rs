//! Offline, revision-bound retrieval. Use distinct roots for local drafts and
//! accepted sources. Each (domain, access partition) gets its own SQLite file.
//! Only the caller supplies text, canonical artifacts and optional query vectors.
//! A tombstone or a loss of authority must be delivered as [`Index::purge`].

use super::{
    chunk::{self, Chunk},
    search_index::{self, MatchWhy, SearchIndex, SearchIndexError},
};
use rusqlite::{params, Connection, OptionalExtension, Transaction};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

pub const V1: &str = "kce-test-16-v1";
pub const V2: &str = "kce-test-16-v2";
pub const E5_SMALL: &str = "kce-e5-small-384-v1";
pub(super) const TEST_DIM: usize = 16;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid derivation identity or revision")]
    Identity,
    #[error("derivation revision is stale or inconsistent")]
    Stale,
    #[error("unsupported derivation profile")]
    Profile,
    #[error("invalid derivation vector or input binding")]
    Artifact,
    #[error(transparent)]
    Search(#[from] SearchIndexError),
    #[error("derivation storage failed")]
    Storage(#[from] rusqlite::Error),
}

pub struct Index {
    pub(super) db: SearchIndex,
    scope: String,
    accepted: bool,
}

#[derive(Debug, PartialEq)]
pub struct Hit {
    pub entry_id: String,
    pub revision: String,
    /// Zero is a title match. Body ranges are half-open UTF-8 byte offsets.
    pub ordinal: u32,
    pub byte_start: usize,
    pub byte_end: usize,
    pub score: f32,
    pub why: MatchWhy,
}

fn scope_id(domain: &str, partition: &str) -> String {
    search_index::hash_parts(&["derivation/1", domain, partition])
}

/// The profile pins the width, independently of any bytes supplied by a peer.
pub fn dimensions(profile: &str) -> Result<usize, Error> {
    match profile {
        V1 | V2 => Ok(TEST_DIM),
        E5_SMALL => Ok(384),
        _ => Err(Error::Profile),
    }
}

pub(super) fn valid(profile: &str, vector: &[f32]) -> bool {
    if dimensions(profile).ok() != Some(vector.len()) {
        return false;
    }
    let norm = vector
        .iter()
        .map(|v| f64::from(*v).powi(2))
        .sum::<f64>()
        .sqrt();
    norm.is_finite() && (norm - 1.0).abs() <= 0.0001
}

pub(super) fn raw(profile: &str, vector: &[f32]) -> Option<Vec<u8>> {
    valid(profile, vector).then(|| vector.iter().flat_map(|v| v.to_le_bytes()).collect())
}

pub(super) fn from_bytes(profile: &str, bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() != dimensions(profile).ok()? * size_of::<f32>() {
        return None;
    }
    let vector: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(f32::from_le_bytes)
        .collect();
    valid(profile, &vector).then_some(vector)
}

fn active(conn: &Connection) -> Result<String, Error> {
    let profile: String = conn.query_row("SELECT profile FROM selection", [], |r| r.get(0))?;
    dimensions(&profile)?;
    Ok(profile)
}

fn select(tx: &Transaction<'_>, profile: &str) -> Result<(), Error> {
    tx.execute("UPDATE selection SET profile=?1", [profile])?;
    refresh(tx, profile, None)
}

// The ordinary Notes scorer consumes one vector per row. Project just the
// selected profile onto every matching occurrence, including repeated chunks.
fn refresh(tx: &Transaction<'_>, profile: &str, entry: Option<&str>) -> Result<(), Error> {
    let dim = dimensions(profile)?;
    // A nullable OR filter lets SQLite scan all artifacts for every single
    // note edit. Keep the equality visible to the (note_id, ordinal) index.
    const PROJECT: &str = "INSERT INTO vectors(chunk_rowid,model,dim,vec)
         SELECT c.rowid,a.profile,?1,a.vec FROM chunks c
         JOIN artifacts a ON a.note_id=c.note_id AND a.digest=c.text_hash
         WHERE c.ordinal>0 AND a.profile=?2";
    if let Some(id) = entry {
        tx.execute(
            "DELETE FROM vectors WHERE chunk_rowid IN
             (SELECT rowid FROM chunks WHERE note_id=?1)",
            [id],
        )?;
        tx.execute(
            &format!("{PROJECT} AND c.note_id=?3"),
            params![dim, profile, id],
        )?;
    } else {
        tx.execute("DELETE FROM vectors", [])?;
        tx.execute(PROJECT, params![dim, profile])?;
    }
    Ok(())
}

impl Index {
    pub fn open(root: &Path, domain: &str, partition: &str) -> Result<Self, Error> {
        Self::open_scoped(root, domain, partition, false)
    }

    pub(super) fn open_scoped(
        root: &Path,
        domain: &str,
        partition: &str,
        accepted: bool,
    ) -> Result<Self, Error> {
        let scope = Self::scope(domain, partition)?;
        let kind = if accepted { "accepted" } else { "draft" };
        let db =
            SearchIndex::open_for_derivation(&root.join(format!("{kind}-{scope}.db")), &scope)?;
        Self::initialize(db, scope, accepted)
    }

    /// Fresh, isolated index for a single authorized set. Populate with
    /// `accept` before retrieval. Never reopens a draft or replica cache.
    pub fn memory(domain: &str, partition: &str) -> Result<Self, Error> {
        let scope = Self::scope(domain, partition)?;
        Self::initialize(SearchIndex::memory(&scope)?, scope, true)
    }

    fn scope(domain: &str, partition: &str) -> Result<String, Error> {
        if domain.trim().is_empty() || partition.trim().is_empty() {
            return Err(Error::Identity);
        }
        Ok(scope_id(domain, partition))
    }

    fn initialize(db: SearchIndex, scope: String, accepted: bool) -> Result<Self, Error> {
        db.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS artifacts(
                note_id TEXT NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
                profile TEXT NOT NULL, digest TEXT NOT NULL, vec BLOB NOT NULL,
                PRIMARY KEY(note_id,profile,digest));
             CREATE TABLE IF NOT EXISTS selection(
                id INTEGER PRIMARY KEY CHECK(id=1), profile TEXT NOT NULL);",
        )?;
        db.conn
            .execute("INSERT OR IGNORE INTO selection VALUES(1,?1)", [V1])?;
        Ok(Self {
            db,
            scope,
            accepted,
        })
    }

    pub fn matches_scope(&self, domain: &str, partition: &str) -> bool {
        self.scope == scope_id(domain, partition)
    }

    pub(super) fn accepted_cache(
        &self,
        entry_id: &str,
        profile: &str,
    ) -> Result<BTreeMap<String, Vec<f32>>, Error> {
        // The server will only select these bytes if a current binding
        // independently reproduces their digest, even after a section moves.
        let revision: Option<String> = self
            .db
            .conn
            .query_row("SELECT stat FROM notes WHERE id=?1", [entry_id], |row| {
                row.get(0)
            })
            .optional()?;
        match revision {
            Some(revision) => self.vectors(entry_id, &revision, profile),
            None => Ok(BTreeMap::new()),
        }
    }

    pub(super) fn is_accepted(&self) -> bool {
        self.accepted
    }

    /// Replace all ranges together. Identical encoder inputs retain their
    /// artifacts across moves, independently for each staged profile.
    pub fn apply(
        &mut self,
        entry_id: &str,
        revision: &str,
        title: &str,
        body: &str,
    ) -> Result<(), Error> {
        let tx = self.db.conn.transaction()?;
        if Self::bind(&tx, entry_id, revision, title, body)? {
            refresh(&tx, &active(&tx)?, Some(entry_id))?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Atomically accept a source, its granted profile and its canonical set.
    /// A failed validation leaves the previous revision and selection intact.
    pub fn accept(
        &mut self,
        entry_id: &str,
        revision: &str,
        title: &str,
        body: &str,
        profile: &str,
        artifacts: &BTreeMap<String, Vec<f32>>,
    ) -> Result<(), Error> {
        let tx = self.db.conn.transaction()?;
        Self::bind(&tx, entry_id, revision, title, body)?;
        Self::replace(&tx, entry_id, revision, profile, artifacts)?;
        if active(&tx)? == profile {
            refresh(&tx, profile, Some(entry_id))?;
        } else {
            select(&tx, profile)?;
        }
        tx.commit()?;
        Ok(())
    }

    fn bind(
        tx: &Transaction<'_>,
        entry_id: &str,
        revision: &str,
        title: &str,
        body: &str,
    ) -> Result<bool, Error> {
        if entry_id.trim().is_empty()
            || revision.is_empty()
            || !revision.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(Error::Identity);
        }
        let hash = search_index::hash_parts(&[title, body]);
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT stat,text_hash FROM notes WHERE id=?1",
                [entry_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((previous, old_hash)) = old {
            if previous == revision && old_hash == hash {
                return Ok(false);
            }
            // Compare decimal strings without rounding or overflowing.
            let new = revision.trim_start_matches('0');
            let old = previous.trim_start_matches('0');
            if (new.len(), new) <= (old.len(), old) {
                return Err(Error::Stale);
            }
        }
        tx.execute(
            "INSERT INTO notes(id,path,title,text_hash,stat) VALUES(?1,'',?2,?3,?4)
             ON CONFLICT(id) DO UPDATE SET title=excluded.title,text_hash=excluded.text_hash,stat=excluded.stat",
            params![entry_id,title,hash,revision],
        )?;
        tx.execute("DELETE FROM chunks WHERE note_id=?1", [entry_id])?;
        let head = Chunk {
            ordinal: 0,
            heading: String::new(),
            byte_start: 0,
            byte_end: 0,
            text: title.to_owned(),
        };
        search_index::insert_chunk(tx, entry_id, title, &head, "")?;
        for c in chunk::chunk_body(body) {
            let digest = hex::encode(Sha256::digest(chunk::embedding_text(title, &c)));
            search_index::insert_chunk(tx, entry_id, title, &c, &digest)?;
        }
        tx.execute(
            "DELETE FROM artifacts WHERE note_id=?1 AND digest NOT IN
             (SELECT text_hash FROM chunks WHERE note_id=?1 AND ordinal>0)",
            [entry_id],
        )?;
        Ok(true)
    }

    /// Replace the complete confirmed set, including removal of any missing
    /// or quarantined inputs. Preserve canonical f32 bytes without renormalizing.
    pub fn install(
        &mut self,
        entry_id: &str,
        revision: &str,
        profile: &str,
        artifacts: &BTreeMap<String, Vec<f32>>,
    ) -> Result<(), Error> {
        let tx = self.db.conn.transaction()?;
        Self::replace(&tx, entry_id, revision, profile, artifacts)?;
        if active(&tx)? == profile {
            refresh(&tx, profile, Some(entry_id))?;
        }
        tx.commit()?;
        Ok(())
    }

    fn replace(
        tx: &Transaction<'_>,
        entry_id: &str,
        revision: &str,
        profile: &str,
        artifacts: &BTreeMap<String, Vec<f32>>,
    ) -> Result<(), Error> {
        dimensions(profile)?;
        if !tx
            .prepare("SELECT 1 FROM notes WHERE id=?1 AND stat=?2")?
            .exists(params![entry_id, revision])?
        {
            return Err(Error::Stale);
        }
        tx.execute(
            "DELETE FROM artifacts WHERE note_id=?1 AND profile=?2",
            params![entry_id, profile],
        )?;
        for (digest, vector) in artifacts {
            let bytes = raw(profile, vector).ok_or(Error::Artifact)?;
            let stored = tx.execute(
                "INSERT INTO artifacts(note_id,profile,digest,vec)
                 SELECT ?1,?2,?3,?4 WHERE EXISTS
                 (SELECT 1 FROM chunks WHERE note_id=?1 AND ordinal>0 AND text_hash=?3)",
                params![entry_id, profile, digest, bytes],
            )?;
            if stored == 0 {
                return Err(Error::Artifact);
            }
        }
        Ok(())
    }

    /// Unknown, purged and superseded revisions have no known vectors.
    pub fn vectors(
        &self,
        entry_id: &str,
        revision: &str,
        profile: &str,
    ) -> Result<BTreeMap<String, Vec<f32>>, Error> {
        dimensions(profile)?;
        let mut stmt = self.db.conn.prepare(
            "SELECT digest,vec FROM artifacts a JOIN notes n ON a.note_id=n.id
             WHERE n.id=?1 AND n.stat=?2 AND a.profile=?3",
        )?;
        let mut rows = stmt.query(params![entry_id, revision, profile])?;
        let mut artifacts = BTreeMap::new();
        while let Some(row) = rows.next()? {
            let bytes: Vec<u8> = row.get(1)?;
            let vector = from_bytes(profile, &bytes).ok_or(Error::Artifact)?;
            artifacts.insert(row.get(0)?, vector);
        }
        Ok(artifacts)
    }

    /// For local-only documents. Feed each distinct missing input to the
    /// selected on-device encoder once. None leaves a lexical-only binding.
    pub fn encode_missing(
        &mut self,
        entry_id: &str,
        revision: &str,
        profile: &str,
        mut encode: impl FnMut(&str) -> Option<Vec<f32>>,
    ) -> Result<usize, Error> {
        let mut artifacts = self.vectors(entry_id, revision, profile)?;
        let known = artifacts.len();
        {
            let mut stmt = self.db.conn.prepare(
                "SELECT n.title,c.ordinal,c.heading,c.byte_start,c.byte_end,c.text,c.text_hash
                 FROM chunks c JOIN notes n ON n.id=c.note_id
                 WHERE n.id=?1 AND n.stat=?2 AND c.ordinal>0
                 GROUP BY c.text_hash ORDER BY MIN(c.ordinal)",
            )?;
            let mut rows = stmt.query(params![entry_id, revision])?;
            while let Some(row) = rows.next()? {
                let digest: String = row.get(6)?;
                if artifacts.contains_key(&digest) {
                    continue;
                }
                let c = Chunk {
                    ordinal: row.get(1)?,
                    heading: row.get(2)?,
                    byte_start: row.get(3)?,
                    byte_end: row.get(4)?,
                    text: row.get(5)?,
                };
                let input = chunk::embedding_text(&row.get::<_, String>(0)?, &c);
                if let Some(vector) = encode(&input) {
                    artifacts.insert(digest, vector);
                }
            }
        }
        self.install(entry_id, revision, profile, &artifacts)?;
        Ok(artifacts.len() - known)
    }

    pub fn purge(&mut self, entry_id: &str) -> Result<(), Error> {
        self.db.remove_note(entry_id)?;
        Ok(())
    }

    pub fn active_profile(&self) -> Result<String, Error> {
        active(&self.db.conn)
    }

    /// Stage via `install`, then switch (or roll back) in one transaction.
    pub fn activate(&mut self, profile: &str) -> Result<(), Error> {
        dimensions(profile)?;
        let tx = self.db.conn.transaction()?;
        select(&tx, profile)?;
        tx.commit()?;
        Ok(())
    }

    /// A missing, incompatible or invalid query embedding leaves lexical
    /// search available. Ranking and hit ranges share one SQLite snapshot.
    pub fn search(
        &self,
        text: &str,
        query: Option<(&str, &[f32])>,
        limit: usize,
    ) -> Result<Vec<Hit>, Error> {
        let tx = self.db.conn.unchecked_transaction()?;
        let lexical = self.db.query(text, search_index::LEXICAL_POOL)?;
        let semantic = match query {
            Some((profile, vector)) if profile == active(&tx)? && valid(profile, vector) => self
                .db
                .cosine_top_k(profile, vector, search_index::VECTOR_POOL)?,
            _ => Vec::new(),
        };
        let mut ranges = tx.prepare("SELECT n.stat,c.byte_start,c.byte_end FROM chunks c JOIN notes n ON n.id=c.note_id WHERE c.rowid=?1")?;
        let mut hits = Vec::new();
        for row in search_index::fuse(&lexical, &semantic)
            .into_iter()
            .take(limit)
        {
            hits.push(ranges.query_row([row.chunk_rowid], |r| {
                Ok(Hit {
                    entry_id: row.note_id,
                    revision: r.get(0)?,
                    ordinal: row.ordinal,
                    byte_start: r.get(1)?,
                    byte_end: r.get(2)?,
                    score: row.score,
                    why: row.why,
                })
            })?);
        }
        Ok(hits)
    }
}

#[cfg(test)]
mod tests;
