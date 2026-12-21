//! Only the authorized snapshot supplies approved memories. A suggestion made
//! in this session cannot enter a packet until it arrives through replication.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{ensure, Result};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

use super::{
    evidence::{Citation, Document},
    schema, DENIED,
};

const MAX_MEMORIES: usize = 16;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Memory {
    id: String,
    kind: String,
    topic: String,
    statement: String,
    citation: Citation,
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
}

impl Memory {
    fn matches(&self, terms: &BTreeSet<&str>) -> bool {
        // Approved statements use exact lowercased words. Prefixes and accent
        // folding belong only to document ranking.
        [&self.topic, &self.statement]
            .into_iter()
            .any(|s| words(&s.to_lowercase()).any(|word| terms.contains(word)))
    }
}

#[derive(Default)]
pub(super) struct Approved {
    pending: BTreeMap<String, Vec<Memory>>,
    verified: Vec<Memory>,
}

impl Approved {
    pub fn load(db: &Connection) -> Result<Self> {
        let mut set = Self::default();
        // Older mirrors lack this table. Other SQLite or decoding errors must
        // abort the packet, including a malformed row unrelated to the query.
        let present: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name='memories')",
            [], |r| r.get(0))?;
        if !present {
            return Ok(set);
        }
        let mut stmt = db.prepare("SELECT id,body FROM main.memories LIMIT ?")?;
        let mut rows = stmt.query([(MAX_MEMORIES + 1) as i64])?;
        let mut ids = BTreeSet::new();
        let mut topics = BTreeSet::new();
        while let Some(row) = rows.next()? {
            ensure!(ids.len() < MAX_MEMORIES, DENIED);
            let body = row.get_ref(1)?.as_str()?;
            // Deserialize directly to reject duplicate keys, then check the
            // catalogue's closed object shapes and bounded scalar fields.
            let memory: Memory = serde_json::from_str(body)?;
            schema::approved_memory(&serde_json::from_str(body)?)?;
            ensure!(
                row.get_ref(0)?.as_str()? == memory.id
                    && ids.insert(memory.id.clone())
                    && topics.insert((memory.kind.clone(), memory.topic.clone())),
                DENIED
            );
            set.pending
                .entry(memory.citation.entry_id.clone())
                .or_default()
                .push(memory);
        }
        Ok(set)
    }

    // Use the existing scan of hash-checked documents, including files outside
    // the ranked page. A memory can cite any current UTF-8 span within a file.
    pub fn check(&mut self, doc: &Document) -> Result<()> {
        if let Some(memories) = self.pending.remove(&doc.entry) {
            for memory in memories {
                doc.check_pin(&memory.citation)?;
                self.verified.push(memory);
            }
        }
        Ok(())
    }

    // Exact predicates and expansion skip the ranking scan.
    pub fn verify_sources(mut self, db: &Connection) -> Result<()> {
        while let Some(entry) = self.pending.keys().next() {
            let doc = Document::load(db, entry)?;
            self.check(&doc)?;
        }
        Ok(())
    }

    pub fn finish(mut self, query: Option<&str>) -> Result<Vec<Memory>> {
        ensure!(self.pending.is_empty(), DENIED);
        let Some(query) = query else {
            return Ok(Vec::new());
        };
        let query = query.to_lowercase();
        let terms = words(&query).collect();
        self.verified.retain(|memory| memory.matches(&terms));
        self.verified
            .sort_by(|a, b| (&a.kind, &a.topic).cmp(&(&b.kind, &b.topic)));
        Ok(self.verified)
    }
}
