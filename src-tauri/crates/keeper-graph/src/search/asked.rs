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

/// How many searches run at once for the callers on the socket: these but
/// one, as [`Places`] keeps one for the person. They wait as long as a query
/// does ([`TURN`]). The person takes none at all: the window lets go of no
/// question it no longer needs, so a few letters typed while the model wakes
/// up would fill any number of places in front of the newest.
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
    let place = if local {
        None
    } else if let Some(place) = PLACES.enter(false, TURN).await {
        Some(place)
    } else {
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
    // place so long.
    let answer = tokio::task::spawn_blocking(move || {
        let _place = place;
        let answer = super::search(&source, &input, index.as_deref(), Some(&until))?;
        serde_json::to_value(answer)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    });
    answer
        .await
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
