//! What became of a result an agent handed in (D-80), beside this device's
//! record of its proposal. The file is keeper-hq's to make once the person
//! approves it; what it is tied to is this device's own edit after that. So the
//! record says first that the person approved it here, where place and sources
//! were shown, then which change of the graph was kept for it while the server
//! had not answered, and last that nothing is left to do: a stop of keeper in
//! between loses nothing.
//!
//! Each is a line of its own, which a reader of proposals skips.

use std::collections::{HashMap, HashSet};
use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::wire_host::{append_record, record_lines, WireProposalRecord};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Step {
    /// The person approves it in keeper on this device.
    Approved,
    /// Its change of the graph is kept, and the server has not answered it.
    Sent,
    /// There is nothing left to do of it.
    Done,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Note {
    hand_in: Step,
    proposal_id: String,
    revision: String,
    /// The change kept for it, in the graph's queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    request_id: Option<String>,
}

fn note(
    data_dir: &Path,
    step: Step,
    (proposal_id, revision): (&str, &str),
    request_id: Option<&str>,
) -> io::Result<()> {
    append_record(
        data_dir,
        &Note {
            hand_in: step,
            proposal_id: proposal_id.to_owned(),
            revision: revision.to_owned(),
            request_id: request_id.map(str::to_owned),
        },
    )
}

/// A hand-in approved here that is not tied yet.
pub(crate) struct Approved {
    pub record: WireProposalRecord,
    /// The change kept for it last, whose answer was not heard.
    pub sent: Option<String>,
}

/// The person approves the hand-in `proposal_id` here. Written before the
/// decision is sent; one that is refused leaves a line that nothing follows.
///
/// # Errors
/// The record cannot be written.
pub fn note_approval(data_dir: &Path, proposal_id: &str, revision: &str) -> io::Result<()> {
    note(data_dir, Step::Approved, (proposal_id, revision), None)
}

/// The change `request_id` is kept for `record`, and not answered yet.
pub(crate) fn note_sent(
    data_dir: &Path,
    record: &WireProposalRecord,
    request_id: &str,
) -> io::Result<()> {
    let of = (record.proposal_id.as_str(), record.revision.as_str());
    note(data_dir, Step::Sent, of, Some(request_id))
}

/// Nothing is left to do of `record`.
pub(crate) fn note_done(data_dir: &Path, record: &WireProposalRecord) -> io::Result<()> {
    let of = (record.proposal_id.as_str(), record.revision.as_str());
    note(data_dir, Step::Done, of, None)
}

/// The hand-ins approved here that are not tied yet, oldest first.
pub(crate) fn approved(data_dir: &Path) -> Vec<Approved> {
    let lines = record_lines(data_dir);
    let (mut approved, mut done) = (HashSet::new(), HashSet::new());
    let mut sent = HashMap::new();
    for note in lines
        .lines()
        .filter_map(|line| serde_json::from_str::<Note>(line).ok())
    {
        let of = (note.proposal_id, note.revision);
        match note.hand_in {
            Step::Approved => drop(approved.insert(of)),
            Step::Sent => drop(sent.insert(of, note.request_id)),
            Step::Done => drop(done.insert(of)),
        }
    }
    approved.retain(|one| !done.contains(one));
    if approved.is_empty() {
        return Vec::new();
    }
    lines
        .lines()
        .filter_map(|line| serde_json::from_str::<WireProposalRecord>(line).ok())
        .filter_map(|record| {
            let of = (record.proposal_id.clone(), record.revision.clone());
            (record.hand_in.is_some() && approved.contains(&of)).then(|| Approved {
                sent: sent.remove(&of).flatten(),
                record,
            })
        })
        .collect()
}
