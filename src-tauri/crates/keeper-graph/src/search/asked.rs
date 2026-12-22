//! Who searches, and how many at once: a search costs a file's worth of
//! reading and a question to the one model there is, so an agent that asks
//! without end must leave the person at this device theirs.

use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_graph_api::{Search, SearchIndex, Until};
use keeper_ports::Source;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::Value;

use crate::cypher::asked::{Places, Wanted, TURN};

/// How many searches run at once in this process, one of them the person's.
/// The others wait as long as a query does ([`TURN`]).
pub(super) static PLACES: Places = Places::of(4);
/// How long a search takes at most, its wait included.
const WITHIN: Duration = Duration::from_secs(5);

/// The answer to `input` over `source` for a caller at this device (`local`)
/// or on the socket. It waits for its turn without a thread, and ends when it
/// is answered, when its time is up, or soon after nobody waits for it.
///
/// # Errors
///
/// [`super::search`]'s; no place in good time; no answer in good time.
pub(crate) async fn asked(
    source: Source,
    input: Search,
    index: Option<Arc<dyn SearchIndex>>,
    local: bool,
) -> Result<Value, OpError> {
    let begun = Instant::now();
    let Some(place) = PLACES.enter(local, TURN).await else {
        return Err(OpError::new(
            ErrorCode::ResourceExhausted,
            "searches_running",
            "Other searches are still running. Try again in a moment.",
        ));
    };
    let wanted = Wanted::default();
    let until = Until {
        at: begun + WITHIN,
        off: Arc::clone(&wanted.0),
    };
    // A search let go of runs on to the next look at the flag, and keeps its
    // place so long. Not the person's: who types lets go of a question with
    // every letter, and the newest never waits for those before it.
    let (persons, others) = match local {
        true => (Some(place), None),
        false => (None, Some(place)),
    };
    let answer = tokio::task::spawn_blocking(move || {
        let _place = others;
        let answer = super::search(&source, &input, index.as_deref(), Some(&until))?;
        serde_json::to_value(answer)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    });
    let answer = answer.await;
    drop(persons);
    answer
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?
}

/// No answer came in the time there was.
pub(super) fn too_long() -> OpError {
    OpError::new(
        ErrorCode::DeadlineExceeded,
        "search_too_long",
        format!(
            "This search takes too long: it was stopped after {} seconds. Say more of what you look for.",
            WITHIN.as_secs()
        ),
    )
}
