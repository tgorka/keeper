//! Poll the authorized projection and publish a complete, leased SQLite snapshot.
//! Transport and device admission belong to the caller.

mod document;
mod private;
mod projection;
mod rules;
mod state;
#[cfg(test)]
mod tests;

use std::path::Path;
use std::time::Duration;

use anyhow::{bail, ensure, Result};
use rusqlite::Connection;
use serde_json::{json, Value};

pub use self::document::{document, listing, Document, Passage};
use self::projection::Manifest;
pub(crate) use self::rules::{BY_PLACE as RULES_BY_PLACE, TABLE as RULES_TABLE};
use self::state::Meta;
pub use self::state::Stamp;

/// The version of the server's answer without rules, which an older server has.
const PLAIN: u8 = 2;
/// Version 2 with one member more: the rules a person wrote for a place.
pub const RULED: u8 = 3;
const PROFILE: &str = "kce-e5-small-384-v1";
const INVALID: &str = "Invalid context replica";
// The first replica transfer can span hundreds of file batches. During a
// backfill the producer can finish a new batch between several consecutive
// head checks. Keep reusing the private stage, with a finite retry bound.
const MAX_REBASES: usize = 64;

type Query<'a> = dyn FnMut(Value) -> Result<Value> + 'a;

/// Invalidate the lease immediately, including any in-flight publication.
/// May be called by the transport from inside a query on explicit refusal.
pub fn deny(root: &Path) {
    if state::private_root(root).is_ok() {
        let _ = state::purge(root);
    }
}

/// Validate the device's lease and the exact snapshot it names on every open.
pub fn open(root: &Path, client: &str) -> Result<Connection> {
    Ok(state::snapshot(root, client)?.0)
}

/// Which file the snapshot is now, for one who keeps something about it: it
/// changes with every generation. `None` while there is none to open. It
/// admits nobody: [`open`] does.
pub fn stamp(root: &Path) -> Option<Stamp> {
    state::stamp(root).ok()
}

/// Whether another generation of the snapshot is being written now, so that
/// the last one may not be read any more and the next one not yet.
pub fn renewing(root: &Path) -> bool {
    state::denied(root) && state::lock(root).is_err()
}

/// How much longer the device's lease of the snapshot runs; `None` when it has
/// none, or it is over. For one who kept something of the snapshot elsewhere,
/// who may show it no longer than that.
pub fn leased(root: &Path, client: &str) -> Option<Duration> {
    state::leased(root, client).ok()
}

/// What the callback of [`refresh`] answers when the server refused the
/// operation itself (`operation.forbidden`). An older server says no more of a
/// version it does not know than of a device it does not admit.
#[derive(Debug)]
pub struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Context replica refused")
    }
}

impl std::error::Error for Refused {}

/// What the callback of [`refresh`] answers when nothing was refused and nothing
/// was wrong, but there is no answer now: the server was busy, or not heard.
#[derive(Debug)]
pub struct Interrupted;

impl std::fmt::Display for Interrupted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Context replica interrupted")
    }
}

impl std::error::Error for Interrupted {}

/// The callback accepts raw params and returns a single unwrapped row.
/// The transport supplies its configured `domain` on every manifest response.
/// A transport outage before the first manifest leaves a valid lease intact.
/// Once a change is known, the previous generation must never be served again.
///
/// What was brought until the callback answers [`Interrupted`] stays in the private
/// stage, which nobody reads, for at most a day after a manifest last admitted the
/// device. The next refresh goes on from there,
/// whatever the generation is by then: a file counts as brought only while its pin and
/// size are those of the manifest. Any other error takes everything away at once.
///
/// `ruled`: ask for the version that has rules, and go on with the one before it
/// where the server [`Refused`] that. Only an answer to the second question shows
/// that the version was meant and not the device: until then a replica without
/// rules keeps its lease, as in an outage. One with rules came from a server that
/// knows them, so its lease ends at once.
pub fn refresh(
    root: &Path,
    client: &str,
    ruled: bool,
    query: &mut dyn FnMut(Value) -> Result<Value>,
) -> Result<()> {
    state::private_root(root)?;
    ensure!(!client.trim().is_empty(), INVALID);
    let _writer = state::writer(root)?;
    let mut previous = match state::snapshot(root, client) {
        Ok((_, meta)) => {
            state::clean_stage(root)?;
            Some(meta)
        }
        // Nothing may be read; what an interrupted refresh had brought stays.
        Err(_) => {
            state::block(root)?;
            state::keep_stage(root)?;
            state::drop_old_stage(root)?;
            None
        }
    };
    let mut pending = state::pending_lease(root)?;
    let mut version = if ruled { RULED } else { PLAIN };
    let mut reply = query(manifest_request(version, previous.as_ref()));
    if ruled && reply.as_ref().is_err_and(|error| error.is::<Refused>()) {
        if previous.as_ref().is_some_and(|held| held.is(RULED)) || state::staged(root, RULED) {
            state::purge(root)?;
            previous = None;
            pending = state::pending_lease(root)?;
        }
        version = PLAIN;
        reply = query(manifest_request(version, previous.as_ref()));
    }
    let reply = match reply {
        Ok(reply) => reply,
        Err(error) => {
            if previous.is_none() && error.is::<Interrupted>() && state::undenied(root) {
                state::keep_stage(root)?;
            } else {
                state::clean_stage(root)?;
            }
            return Err(error);
        }
    };

    let result = (|| {
        // Block before decoding a possibly large list of tombstones or new labels.
        let changed = reply.get("unchanged") != Some(&Value::Bool(true));
        if changed {
            state::block(root)?;
        }
        let manifest = Manifest::parse(reply, version)?;
        let (meta, expires) = if changed {
            build_current(root, client, previous.as_ref(), manifest, query)?
        } else {
            let meta = Meta::new(client, &manifest);
            ensure!(previous.as_ref() == Some(&meta), INVALID);
            (meta, manifest.expires_ms)
        };
        state::publish(root, &mut pending, meta, expires, changed)
    })();
    match &result {
        Ok(()) => {}
        Err(error)
            if error.is::<Interrupted>()
                && state::undenied(root)
                && state::keep_stage(root).is_ok() => {}
        Err(_) => deny(root),
    }
    result
}

fn build_current(
    root: &Path,
    client: &str,
    previous: Option<&Meta>,
    mut manifest: Manifest,
    query: &mut Query<'_>,
) -> Result<(Meta, u64)> {
    let mut meta = Meta::new(client, &manifest);
    let (mut stage, mut fresh) = match state::resume(root, &meta)? {
        Some(stage) => (stage, false),
        None => {
            let reuse = previous.is_some_and(|old| old.same_scope(&meta));
            (state::stage(root, reuse)?, !reuse)
        }
    };
    for _ in 0..=MAX_REBASES {
        let version = manifest.version;
        projection::apply(&mut stage, &meta, manifest, fresh, query)?;
        fresh = false;

        // A moving head returns the full next manifest. Keep the committed
        // stage private and use its verified pins as the next delta's base.
        manifest = Manifest::parse(query(manifest_request(version, Some(&meta)))?, version)?;
        let next = Meta::new(client, &manifest);
        if manifest.unchanged {
            ensure!(next == meta, INVALID);
            stage.close().map_err(|(_, error)| error)?;
            return Ok((meta, manifest.expires_ms));
        }
        ensure!(
            meta.same_scope(&next) && next.generation != meta.generation,
            INVALID
        );
        meta = next;
    }
    bail!("Context replica still changing")
}

fn manifest_request(version: u8, known: Option<&Meta>) -> Value {
    let mut request = json!({"kind":"manifest","version":version});
    // A generation is known to the version it is of alone.
    if let Some(meta) = known.filter(|meta| meta.is(version)) {
        request["known"] = json!(meta.generation);
    }
    request
}

fn decimal(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit())
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
