//! Session-scoped reads of a caller-authorized, immutable SQLite snapshot.
//! The caller holds the lease across the call and checks it before releasing results.
//! Only identifiers, fingerprints and issued citations survive between calls.

mod evidence;
mod graph;
mod memory;
mod rank;
mod rules;
mod schema;
#[cfg(test)]
mod tests;

use anyhow::{ensure, Context, Result};
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    time::{Duration, Instant},
};

pub use self::rules::{Places, Snapshot as SnapshotAlone};

const DENIED: &str = "Context unavailable";
const MAX_WINDOWS: usize = 12;
const TTL: Duration = Duration::from_secs(600);
const MAX_DOCUMENT: usize = 16 * 1024 * 1024;
type Encoder<'a> = dyn FnMut(&str) -> Result<Vec<f32>> + 'a;

/// Return the MCP tool array, including the pending-review proposal tool.
pub fn tools() -> Value {
    schema::catalogue().clone()
}

fn digest(bytes: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit())
}

fn ulid(s: &str) -> bool {
    s.len() == 26
        && matches!(s.as_bytes()[0], b'0'..=b'7')
        && s.bytes()
            .all(|c| b"0123456789ABCDEFGHJKMNPQRSTVWXYZ".contains(&c))
}

fn result(row: Value, more: bool) -> Result<Value> {
    let text = serde_json::to_string(&row)?;
    let mut answer = json!({"content":[{"type":"text", "text":text}], "isError":false});
    answer["structuredContent"] = row;
    if more {
        answer["_meta"] = json!({"more":true});
    }
    Ok(answer)
}

#[derive(PartialEq)]
struct Snapshot {
    domain: String,
    profile: String,
    generation: String,
    epoch: String,
    client: Option<String>,
}

impl Snapshot {
    fn load(db: &Connection) -> Result<Self> {
        let mut stmt = db.prepare("SELECT key,value FROM meta WHERE key IN ('generation','profile','epoch','domain','client')")?;
        let mut meta = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<HashMap<_, _>>>()?;
        ensure!(meta.values().all(|s| !s.trim().is_empty()), DENIED);
        Ok(Self {
            domain: meta.remove("domain").context(DENIED)?,
            profile: meta.remove("profile").context(DENIED)?,
            generation: meta.remove("generation").context(DENIED)?,
            epoch: meta.remove("epoch").context(DENIED)?,
            client: meta.remove("client"),
        })
    }
}

#[derive(Clone)]
struct Window {
    expires: Instant,
    graph_revision: String,
    revision: String,
    graph: Option<graph::Grant>,
    citations: HashMap<String, evidence::Citation>,
}

impl Window {
    fn new(now: Instant) -> Self {
        let mut uuid = rand::random::<[u8; 16]>();
        uuid[6] = (uuid[6] & 0x0f) | 0x40;
        uuid[8] = (uuid[8] & 0x3f) | 0x80;
        let id = hex::encode(uuid);
        Self {
            expires: now + TTL,
            graph_revision: format!(
                "{}-{}-{}-{}-{}",
                &id[..8],
                &id[8..12],
                &id[12..16],
                &id[16..20],
                &id[20..]
            ),
            revision: hex::encode(rand::random::<[u8; 32]>()),
            graph: None,
            citations: HashMap::new(),
        }
    }
}

/// One engine per MCP session. Never share windows between clients.
#[derive(Default)]
pub struct Engine {
    snapshot: Option<Snapshot>,
    windows: VecDeque<Window>,
    submitted: HashSet<String>,
}

impl Engine {
    /// Reads yield MCP tool results. For memory_propose only, return the validated
    /// argument object for the caller to submit once, without an acknowledgement.
    pub fn call(
        &mut self,
        db: &Connection,
        name: &str,
        args: &Value,
        encode: &mut dyn FnMut(&str) -> Result<Vec<f32>>,
    ) -> Result<Value> {
        self.call_in(db, &SnapshotAlone, name, args, encode)
    }

    /// [`Engine::call`] for one who knows more of `places` than the snapshot
    /// says: which rules stand above a node is asked of them too.
    pub fn call_in(
        &mut self,
        db: &Connection,
        places: &dyn Places,
        name: &str,
        args: &Value,
        encode: &mut dyn FnMut(&str) -> Result<Vec<f32>>,
    ) -> Result<Value> {
        self.run(db, places, name, args, encode)
            .map_err(|_| anyhow::anyhow!(DENIED))
    }

    fn run(
        &mut self,
        db: &Connection,
        places: &dyn Places,
        name: &str,
        args: &Value,
        encode: &mut Encoder<'_>,
    ) -> Result<Value> {
        schema::validate(name, args)?;
        let snapshot = Snapshot::load(db)?;
        if self.snapshot.as_ref() != Some(&snapshot) {
            self.windows.clear();
            self.snapshot = Some(snapshot);
        }
        let snapshot = self.snapshot.as_ref().context(DENIED)?;
        let now = Instant::now();
        self.windows.retain(|w| now < w.expires);
        if name == "context_read" {
            return evidence::read((db, places), snapshot, args);
        }

        let previous = if let Some(handle) = args["handle"].as_str() {
            Some(
                self.windows
                    .iter()
                    .position(|w| w.citations.contains_key(handle))
                    .context(DENIED)?,
            )
        } else if let Some(revision) = args["revision"].as_str() {
            Some(
                self.windows
                    .iter()
                    .position(|w| w.graph.is_some() && w.graph_revision == revision)
                    .context(DENIED)?,
            )
        } else {
            None
        };
        let mut window = previous
            .map(|index| self.windows[index].clone())
            .unwrap_or_else(|| Window::new(now));
        let at = (db, places);
        let answer = match name {
            "context_map" | "context_query" | "context_focus" => {
                graph::call(at, snapshot, &mut window, name, args)?
            }
            "context_expand" | "memory_propose" => {
                evidence::expand(at, snapshot, &window, name, args)?
            }
            "context_search" | "context_assemble" => {
                evidence::discover(at, snapshot, &mut window, name, args, encode)?
            }
            _ => anyhow::bail!(DENIED),
        };
        ensure!(Instant::now() < window.expires, DENIED);
        if name == "memory_propose" {
            // A lost acknowledgement must not allow a second submission.
            ensure!(
                self.submitted
                    .insert(args["id"].as_str().context(DENIED)?.to_owned()),
                DENIED
            );
        }
        if let Some(index) = previous {
            self.windows.remove(index);
        }
        self.windows.push_back(window);
        if self.windows.len() > MAX_WINDOWS {
            self.windows.pop_front();
        }
        Ok(answer)
    }
}
