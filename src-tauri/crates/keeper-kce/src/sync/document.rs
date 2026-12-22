//! A file of the snapshot as its projection pinned it: its text, and the
//! passages it was cut into with their vectors.

use std::collections::HashMap;

use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};

use super::INVALID;

/// A text and what was embedded of it.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    pub text: String,
    /// In order, each beginning inside the one before or where it ends.
    pub passages: Vec<Passage>,
}

/// A range of a [`Document::text`], in bytes, and its vector: of
/// [`crate::e5::DIM`] numbers and length 1, by the profile
/// [`crate::e5::PROFILE`].
#[derive(Clone, Debug, PartialEq)]
pub struct Passage {
    pub start: usize,
    pub end: usize,
    pub vector: Vec<f32>,
}

/// Every file `db` has a document of, and of which bytes.
pub fn listing(db: &Connection) -> Result<HashMap<String, String>> {
    let mut files = db.prepare("SELECT entry_id,content_id FROM files")?;
    let rows = files.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The document of `entry` in `db`, which [`super::open`] answered, when it
/// is of the bytes `content` names; `None` when the snapshot has no such file
/// or has other bytes of it.
pub fn document(db: &Connection, entry: &str, content: &str) -> Result<Option<Document>> {
    let text: Option<String> = db
        .prepare_cached("SELECT text FROM files WHERE entry_id=? AND content_id=?")?
        .query_row(params![entry, content], |row| row.get(0))
        .optional()?;
    let Some(text) = text else {
        return Ok(None);
    };
    let mut bindings = db.prepare_cached(
        "SELECT b.byte_start,b.byte_end,v.payload FROM bindings b \
         JOIN vectors v ON v.vector_digest=b.vector_digest WHERE b.entry_id=? ORDER BY b.ordinal",
    )?;
    let mut rows = bindings.query([entry])?;
    let mut passages = Vec::new();
    while let Some(row) = rows.next()? {
        let (start, end) = (
            usize::try_from(row.get::<_, i64>(0)?)?,
            usize::try_from(row.get::<_, i64>(1)?)?,
        );
        let payload = row.get_ref(2)?.as_blob()?;
        ensure!(text.get(start..end).is_some(), INVALID);
        let (numbers, rest) = payload.as_chunks::<4>();
        ensure!(rest.is_empty(), INVALID);
        passages.push(Passage {
            start,
            end,
            vector: numbers.iter().map(|n| f32::from_le_bytes(*n)).collect(),
        });
    }
    Ok(Some(Document { text, passages }))
}
