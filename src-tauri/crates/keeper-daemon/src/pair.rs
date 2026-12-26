//! `keeperd`'s end of the shell's inherited socket pair (KD/AD-7, story E02
//! S3; E02-REQ-15, E02-REQ-16): the one channel whose frames are the
//! person's.
//!
//! One pair carries both directions, and each frame's `type` says which
//! conversation it belongs to (the shell speaks first):
//!
//! ```text
//! shell → keeperd  hello · call · watch · describe · cancel   → keeper-wire's conn (Caller::Local)
//! keeperd → shell  hello · reply · event · end · close        ← conn (answers to the shell's requests)
//! shell → keeperd  attach · domains · server_url · reply · event · end → the ShellLink
//! keeperd → shell  call · watch · cancel · open_window       ← the ShellLink (relays)
//! ```
//!
//! No type is ambiguous in a direction: the shell's `cancel` is always about
//! its own request, and a `reply` from the shell always answers a relay. The
//! shell's requests run through `keeper-wire`'s connection code
//! ([`keeper_wire::serve_channel`] over an in-memory duplex), so the pair has
//! the envelope's framing, limits, order, cancellation and deadlines; the
//! dispatcher behind it is [`LocalChannel`], keeperd's `LocalDispatcher`,
//! which writes the audit line `WireDispatcher` writes for wire callers.

use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{BoxFuture, Door, Effect, Kind, Reply};
use keeper_wire::{Dispatch, Limits, Stream};
use keeper_wire_api::{Detail, OperationEntry, OperationPage, MAX_LINE_BYTES};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::manifest::{Hosting, MODULES};
use crate::shell::{AttachError, ShellLink};

/// The channel name of the audit line and the `core.call` span (OKR-1).
pub const CHANNEL: &str = "shell";

/// `keeperd`'s modules as the person reaches them over the pair: every
/// operation of the composition (decide and secret included), through its
/// `LocalDispatcher`.
#[derive(Clone)]
pub struct LocalChannel {
    local: LocalDispatcher,
    version: String,
    digest: String,
}

impl LocalChannel {
    /// The channel over `local`, answering `hello` and `describe` with
    /// `version` and `digest` (the composition's `AppInfo`).
    #[must_use]
    pub fn new(local: LocalDispatcher, version: String, digest: String) -> Self {
        Self {
            local,
            version,
            digest,
        }
    }

    fn spec(&self, operation: &str) -> Option<&'static keeper_runtime_api::OperationSpec> {
        self.local
            .runtime()
            .catalogue()
            .into_iter()
            .find(|spec| spec.id == operation)
    }
}

/// Where `module` runs in daemon mode, as `describe` marks it.
fn hosted(module: &str) -> Option<String> {
    MODULES
        .iter()
        .any(|(id, hosting)| *id == module && *hosting == Hosting::Shell)
        .then(|| "shell".to_owned())
}

fn class(effect: Effect) -> &'static str {
    effect.as_str()
}

/// One audit line per call or stream: never a payload (MA/AD-5 step 11).
fn audit(operation: &str, effect: Effect, outcome: &str, what: &'static str) {
    tracing::info!(
        target: "keeper::wire",
        operation,
        class = class(effect),
        channel = CHANNEL,
        outcome,
        "{what}"
    );
}

fn outcome(answer: &Reply) -> &'static str {
    match answer {
        Ok(_) => "OK",
        Err(error) => error.code.as_str(),
    }
}

impl Dispatch for LocalChannel {
    fn app_version(&self) -> String {
        self.version.clone()
    }

    fn catalogue_digest(&self) -> String {
        self.digest.clone()
    }

    /// Every operation is reachable: the pair is the person.
    fn kind(&self, _door: Door, operation: &str) -> Option<Kind> {
        self.spec(operation).map(|spec| spec.kind)
    }

    fn call(
        &self,
        _door: Door,
        _call_id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        let local = self.local.clone();
        let operation = operation.to_owned();
        let effect = self
            .spec(&operation)
            .map_or(Effect::Read, |spec| spec.effect);
        Box::pin(async move {
            let started = Instant::now();
            let answer = local.call(&operation, input).await;
            audit(&operation, effect, outcome(&answer), "shell call");
            tracing::debug!(
                target: "core",
                channel = CHANNEL,
                operation = %operation,
                elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
                "core.call"
            );
            answer
        })
    }

    fn watch(&self, _door: Door, operation: &str, input: Value) -> Stream {
        audit(operation, Effect::Read, "OK", "shell stream");
        self.local.watch(operation, input)
    }

    fn describe(&self, _door: Door, detail: Detail) -> Vec<OperationEntry> {
        let schema = |f: fn() -> keeper_runtime_api::Schema| {
            (detail == Detail::Full).then(|| f().to_value())
        };
        self.local
            .runtime()
            .catalogue()
            .into_iter()
            .map(|spec| OperationEntry {
                id: spec.id.to_owned(),
                kind: spec.kind.as_str().to_owned(),
                effect: spec.effect.as_str().to_owned(),
                summary: spec.summary.to_owned(),
                input_schema: schema(spec.input),
                output_schema: schema(spec.output),
                write_as: None,
                page: spec.page.map(|page| OperationPage {
                    cursor: page.cursor.to_owned(),
                    limit: page.limit.to_owned(),
                    next: page.next.to_owned(),
                }),
                hosted: hosted(spec.module()),
            })
            .collect()
    }
}

/// Which conversation a frame from the shell belongs to.
#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// The shell's own request: keeper-wire's connection.
    Conn,
    /// The link's: the attach report, its updates, and relay answers.
    Link,
}

fn route(line: &[u8]) -> Route {
    #[derive(serde::Deserialize)]
    struct Typed<'a> {
        #[serde(rename = "type", borrow, default)]
        kind: Option<std::borrow::Cow<'a, str>>,
    }
    match serde_json::from_slice::<Typed<'_>>(line)
        .ok()
        .and_then(|typed| typed.kind)
        .as_deref()
    {
        Some("attach" | "domains" | "server_url" | "reply" | "event" | "end") => Route::Link,
        // `hello`, `call`, `watch`, `describe`, `cancel`, and anything the
        // envelope does not know: the connection answers or closes.
        _ => Route::Conn,
    }
}

/// One line of at most `limit` bytes; `None` at the end or past the limit.
async fn read_line<R>(read: &mut BufReader<R>, limit: usize) -> Option<Vec<u8>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let mut buf = Vec::new();
    let n = (&mut *read)
        .take(limit as u64)
        .read_until(b'\n', &mut buf)
        .await
        .ok()?;
    (n > 0 && buf.last() == Some(&b'\n')).then_some(buf)
}

/// Serve the shell at the other end of `stream`, `keeperd`'s end of the
/// pair it started the shell with: its requests through `local` (as
/// `Caller::Local`, under `limits`), its attach and its relay answers
/// through `link`. Answers once the shell attached (its `attach` within
/// `within` of the start), or why not; on a refusal everything is torn
/// down and the pair closed. The pair stays served until the shell hangs
/// up or `shutdown` turns `true`; keep its sender alive while it should.
pub async fn attach_pair(
    stream: UnixStream,
    local: Arc<dyn Dispatch>,
    link: ShellLink,
    limits: Limits,
    within: Duration,
    shutdown: watch::Receiver<bool>,
) -> Result<(), AttachError> {
    let reservation = link.reserve()?;
    let (pair_read, mut pair_write) = stream.into_split();
    let (conn_side, ours) = tokio::io::duplex(1 << 20);
    let (conn_read, conn_write) = tokio::io::split(conn_side);
    let (from_conn, mut to_conn) = tokio::io::split(ours);
    let max_line = limits.max_line_bytes.min(MAX_LINE_BYTES);
    let (out, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
    let (link_tx, link_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (conn_done, mut conn_ended) = watch::channel(false);

    let mut stops = shutdown.clone();
    let mut tasks = tokio::task::JoinSet::new();
    // keeper-wire's connection: the shell's requests, as the person.
    tasks.spawn(keeper_wire::serve_channel(
        conn_read,
        conn_write,
        local,
        limits.of_the_window(),
        shutdown,
    ));
    // The connection's lines, onto the pair.
    let conn_out = out.clone();
    tasks.spawn(async move {
        let mut read = BufReader::new(from_conn);
        while let Some(line) = read_line(&mut read, MAX_LINE_BYTES).await {
            if conn_out.send(line).is_err() {
                break;
            }
        }
        // The connection ended (a `close`, or the shell went away): the pair
        // ends with it once what is queued is written.
        conn_done.send_replace(true);
    });
    // One writer interleaves both conversations onto the pair.
    tasks.spawn(async move {
        loop {
            let next = tokio::select! {
                biased;
                next = queue.recv() => next,
                ended = conn_ended.wait_for(|done| *done) => {
                    drop(ended);
                    None
                }
            };
            let Some(line) = next else { break };
            if pair_write.write_all(&line).await.is_err() {
                break;
            }
        }
        // What was queued before the connection ended is still written.
        while let Ok(line) = queue.try_recv() {
            if pair_write.write_all(&line).await.is_err() {
                break;
            }
        }
        let _ = pair_write.shutdown().await;
    });
    // The pair's lines, each to its conversation.
    tasks.spawn(async move {
        let mut read = BufReader::new(pair_read);
        while let Some(line) = read_line(&mut read, max_line).await {
            match route(&line) {
                Route::Link => {
                    if link_tx.send(line).is_err() {
                        break;
                    }
                }
                Route::Conn => {
                    if to_conn.write_all(&line).await.is_err() {
                        break;
                    }
                }
            }
        }
        // The shell hung up (or sent a line past the bound): the link
        // detaches as `link_tx` drops, and the connection reads its end.
        let _ = to_conn.shutdown().await;
    });

    let attached = tokio::select! {
        biased;
        attached = link.attach_lines(reservation, link_rx, out, within) => attached,
        // keeperd stops before the window attached: the pair closes, which is all that
        // window can hear of it. A sender that is gone ends nothing, as ever.
        Ok(_) = stops.wait_for(|stops| *stops) => Err(AttachError::Stopping),
    };
    match attached {
        Ok(()) => {
            // The tasks run on detached: they end with the pair.
            tasks.detach_all();
            Ok(())
        }
        Err(error) => {
            tasks.abort_all();
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{route, Route};

    #[test]
    fn each_type_goes_to_its_conversation() {
        for kind in [
            "hello",
            "call",
            "watch",
            "describe",
            "cancel",
            "open_window",
        ] {
            let line = format!(r#"{{"type":"{kind}","call_id":"x"}}"#);
            assert_eq!(route(line.as_bytes()), Route::Conn, "{kind}");
        }
        for kind in ["attach", "domains", "server_url", "reply", "event", "end"] {
            let line = format!(r#"{{"type":"{kind}"}}"#);
            assert_eq!(route(line.as_bytes()), Route::Link, "{kind}");
        }
        assert_eq!(route(b"not json\n"), Route::Conn);
        assert_eq!(route(br#"{"no":"type"}"#), Route::Conn);
    }
}
