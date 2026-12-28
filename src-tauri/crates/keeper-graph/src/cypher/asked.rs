//! Who runs a query, and how many at once.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_graph_api::{Cypher, GraphCypherProblemVm, GraphCypherVm, SearchIndex};
use keeper_ports::Source;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::Value as Json;
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, SemaphorePermit};
use tracing::field::DisplayValue;

use super::{MAX_ROWS, PARAMS};

/// How many queries run at once in this process, each with the memory a query
/// may have, and how many are only checked: a check holds little and takes
/// milliseconds, so it never waits for a query.
pub(crate) static RUNS: Places = Places::of(3);
pub(crate) static CHECKS: Places = Places::of(8);
/// How long a query waits for its turn, of the seconds it has in all.
pub(crate) const TURN: Duration = Duration::from_secs(2);
/// From here on a query is slow, and the log says where its time went.
const SLOW: Duration = Duration::from_millis(500);

/// So many at once, and the others wait, the first of them first. One place
/// is kept for the person at this device: agents and others on the socket ask
/// as often as they like and never fill them all.
pub(crate) struct Places {
    anyone: Semaphore,
    person: Semaphore,
}

impl Places {
    pub(crate) const fn of(most: usize) -> Self {
        Self {
            anyone: Semaphore::const_new(most - 1),
            person: Semaphore::const_new(1),
        }
    }

    /// A place, given back when it is dropped, or `None` when there is none
    /// `within` that time.
    pub(crate) async fn enter(
        &'static self,
        local: bool,
        within: Duration,
    ) -> Option<SemaphorePermit<'static>> {
        let place = async {
            if !local {
                return self.anyone.acquire().await;
            }
            // Where there is room for anyone, the kept one stays for the
            // person's next.
            tokio::select! {
                biased;
                place = self.anyone.acquire() => place,
                place = self.person.acquire() => place,
            }
        };
        tokio::time::timeout(within, place).await.ok()?.ok()
    }
}

/// A call on its way: when it was made, and whether anybody still wants its
/// answer.
pub struct Call {
    pub begun: Instant,
    pub off: Arc<AtomicBool>,
}

/// Calls a query or a search off when the call that asked is let go of.
#[derive(Default)]
pub(crate) struct Wanted(pub Arc<AtomicBool>);

impl Drop for Wanted {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// The answer to `input` over `source` for a caller at this device (`local`)
/// or on the socket. It waits for its turn without a thread, and runs on one
/// that may block until it is answered or nobody waits for it.
///
/// # Errors
///
/// An input out of its bounds, or rows not on this device.
pub(crate) async fn asked(
    source: Source,
    input: Cypher,
    index: Option<Arc<dyn SearchIndex>>,
    local: bool,
) -> Result<Json, OpError> {
    bounds(&input)?;
    let begun = Instant::now();
    let places = if input.check { &CHECKS } else { &RUNS };
    let Some(place) = places.enter(local, TURN).await else {
        return json(busy(&source, &input, begun));
    };
    let wanted = Wanted::default();
    let call = Call {
        begun,
        off: Arc::clone(&wanted.0),
    };
    let answer = tokio::task::spawn_blocking(move || {
        // Kept until the answer is made: it is the largest thing there is.
        let _place = place;
        json(super::cypher(&source, &call, &input, index.as_deref())?)
    });
    answer
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?
}

fn json(answer: GraphCypherVm) -> Result<Json, OpError> {
    super::answer::as_json(answer)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// Whether `input` is within its bounds.
fn bounds(input: &Cypher) -> Result<(), OpError> {
    if !(1..=MAX_ROWS).contains(&input.limit) {
        return Err(OpError::invalid_argument(
            "/limit",
            format!("1 to {MAX_ROWS}"),
        ));
    }
    if input.params.len() > PARAMS {
        return Err(OpError::invalid_argument(
            "/params",
            format!("at most {} KiB", PARAMS >> 10),
        ));
    }
    Ok(())
}

/// An answer over the rows of `revision` with nothing in it yet.
pub(super) fn nothing(source: &Source, revision: u64) -> GraphCypherVm {
    GraphCypherVm {
        ok: true,
        domain: source.database.clone(),
        revision: revision.to_string(),
        columns: Vec::new(),
        rows: Vec::new(),
        truncated: false,
        elapsed_ms: 0,
        problem: None,
        note: None,
    }
}

/// What the log calls a query: the first eight digits of its text's SHA-256, always the same for
/// the same text. One that is only checked has no name there: it is asked again with every few
/// letters typed, and so short a text can be guessed from its digits.
fn called(input: &Cypher) -> Option<DisplayValue<String>> {
    (!input.check).then(|| {
        let digest = Sha256::digest(&input.query);
        tracing::field::display(
            digest[..4]
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        )
    })
}

fn ms(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// One line for a query that took long: how long it waited for its turn, then for the graph to
/// be in memory, then ran. The second counts the reading of any other domain's graph it waited
/// behind. `at` is when it was asked, had its turn and had the graph, or was told it has none.
pub(super) fn tell_if_slow(source: &Source, input: &Cypher, at: [Instant; 3]) {
    let [begun, entered, ready] = at;
    if begun.elapsed() < SLOW {
        return;
    }
    tracing::info!(
        target: "keeper::graph",
        domain = %source.database,
        query = called(input),
        check = input.check,
        waited_ms = ms(entered.duration_since(begun)),
        graph_ms = ms(ready.duration_since(entered)),
        ran_ms = ms(ready.elapsed()),
        "a slow query"
    );
}

/// One line for a graph that took long to read into memory, with its own time alone.
pub(super) fn tell_if_slowly_read(domain: &str, took: Duration, read: bool) {
    if took >= SLOW {
        tracing::info!(target: "keeper::graph", domain = %domain, took_ms = ms(took), read, "a graph slowly read into memory");
    }
}

/// Too many queries run already. No words of this one are at fault.
fn busy(source: &Source, input: &Cypher, begun: Instant) -> GraphCypherVm {
    tracing::info!(
        target: "keeper::graph",
        domain = %source.database,
        query = called(input),
        check = input.check,
        "a query got no turn"
    );
    let mut vm = nothing(source, source.replica.state().rows);
    let end = keeper_cypher::utf16(&input.query, input.query.len());
    vm.problem = Some(GraphCypherProblemVm {
        message: "Other queries are still running. Try again in a moment.".to_owned(),
        start: end,
        end,
        unfinished: false,
        replacement: None,
    });
    vm.elapsed_ms = super::elapsed(begun);
    vm
}
