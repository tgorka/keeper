//! Answer builders for the `keeper-cli files` verbs not on the module's
//! catalogue yet that change entries: a direct or proposed move and delete
//! (116.6). Every other review verb is the files module's (story 123.7).

use keeper_files::module::{failure_answer as files_failure, proposed_answer, reviewers};
use keeper_files::{Change, Committed, Files, Target};
use keeper_files_api::wire::Reviewers;
use serde_json::{json, Value};

use super::{failure, ProposeFlags};

fn reviewers_of(flags: &ProposeFlags) -> Result<Reviewers, Value> {
    reviewers(flags.reviewers_role, &flags.reviewer).map_err(|e| failure(&e.reason, &e.detail))
}

fn committed_answer(committed: &Committed) -> Value {
    json!({
        "outcome": "accepted",
        "request_id": committed.request_id,
        "event_id": committed.event_id,
        "seq": committed.seq,
    })
}

pub(crate) fn move_entry(
    files: &Files,
    target: &Target,
    to: &Target,
    propose: &ProposeFlags,
) -> Result<Value, Value> {
    let change = Change::Move {
        target: target.clone(),
        to: to.clone(),
    };
    if propose.propose {
        let reviewers = reviewers_of(propose)?;
        let proposed = files
            .propose(
                &change,
                &reviewers,
                propose.expires_at_ms,
                propose.change_set.as_deref(),
            )
            .map_err(|e| files_failure(&e))?;
        Ok(proposed_answer(&proposed))
    } else {
        let committed = files
            .change_now(&change, propose.change_set.as_deref())
            .map_err(|e| files_failure(&e))?;
        Ok(committed_answer(&committed))
    }
}

pub(crate) fn delete_entry(
    files: &Files,
    target: &Target,
    propose: &ProposeFlags,
) -> Result<Value, Value> {
    let change = Change::Delete {
        target: target.clone(),
    };
    if propose.propose {
        let reviewers = reviewers_of(propose)?;
        let proposed = files
            .propose(
                &change,
                &reviewers,
                propose.expires_at_ms,
                propose.change_set.as_deref(),
            )
            .map_err(|e| files_failure(&e))?;
        Ok(proposed_answer(&proposed))
    } else {
        let committed = files
            .change_now(&change, propose.change_set.as_deref())
            .map_err(|e| files_failure(&e))?;
        Ok(committed_answer(&committed))
    }
}
