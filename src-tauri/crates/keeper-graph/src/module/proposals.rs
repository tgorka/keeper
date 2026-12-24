//! Proposal, review, reversal and discard verbs.

use std::collections::BTreeSet;

use keeper_graph_api as api;
use keeper_runtime_api::{Decide, ErrorCode, OpError, Read, Reply, Write};
use serde_json::{json, Map, Value};

use super::edits::{
    entry_node, of_a_file, standing, ENTRY_NODE_ELSEWHERE, MARK_ELSEWHERE, NAMES_STAY,
};
use super::sync::{lifecycle_error, signals};
use super::{applied, blocking, fail, now_ms, reply, GraphFacade, Opened};
use crate::client::{GraphClient, GraphClientError};
use crate::protocol::change::{self, ChangeOp};
use crate::protocol::generated::{GENERATOR, GENERATOR_NAME, SOURCE_NAME};
use crate::protocol::inverse::{Plan, PreviewOutcome, Reverse};
use crate::protocol::proposal::{self, Decision, Verdict};
use crate::protocol::review::Target;
use crate::protocol::tag::normalise;
use crate::protocol::wire::ProposalRow;
use crate::queue::State;
use crate::ui::source_edits::STANDS;
use crate::written;

impl GraphFacade {
    pub async fn discard(&self, _: &Decide, input: api::Discard) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        let request_id = input.request_id;
        reply(
            match lifecycle.with_queue(|q| q.discard(&request_id, now_ms())) {
                // `was`: the state it was withdrawn from (a never-sent entry
                // may be kept again; a suspended or locked one never is).
                Ok(was) => json!({"ok": true, "request_id": request_id,
                                      "state": State::Withdrawn.as_str(), "was": was.as_str()}),
                Err(e) => lifecycle_error(&e),
            },
        )
    }

    pub async fn propose(&self, _: &Write, input: api::Targeted) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let mut payload = input.payload;
        // `graph.edit`'s proposal form: the edit, planned over the replica
        // alone (a proposal never joins this device's queue) into the
        // change proposed under the fixed fields the dispatcher set.
        if let Some(edit) = payload.remove("edit") {
            if payload.contains_key("change") {
                return Err(OpError::invalid_argument(
                    "/change",
                    "a proposal carries a change or an edit, not both",
                ));
            }
            let edit = api::GraphEditVm::strict(&edit)
                .map_err(|detail| OpError::invalid_argument("/edit", detail))?;
            if entry_node(&edit) || of_a_file(&edit) {
                return reply(fail("invalid_change", ENTRY_NODE_ELSEWHERE));
            }
            let planning = source.clone();
            let programs = self.programs(&input.target.server);
            let (planned, stands) = tokio::task::spawn_blocking(move || {
                let graph = crate::ui::Graph::new(planning.replica.as_ref(), &planning.database)
                    .taking_programs(programs(&planning.database));
                let mut mint = || ulid::Ulid::new().to_string();
                let nothing = crate::ui::Overlay::empty();
                let planned = crate::ui::plan(&graph, &nothing, &edit, &|_| None, &mut mint);
                let stands = match &planned {
                    Err(sentence) if sentence == STANDS => standing(&graph, &nothing, &edit),
                    _ => None,
                };
                (planned, stands)
            })
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?;
            match planned {
                Ok(planned) => {
                    payload.insert("change".to_owned(), planned.change.payload());
                }
                // Nothing to propose, and no refusal: as `graph.edit` answers it.
                Err(sentence) if stands.is_some() => {
                    return Ok(json!({"ok": true, "kept": false, "sentence": sentence,
                        "created_node": stands}));
                }
                Err(sentence) => return reply(fail("invalid_change", &sentence)),
            }
        }
        let proposal = match proposal::parse(&Value::Object(payload), normalise) {
            Ok(p) => p,
            Err(r) => return reply(fail(r.code(), "payload")),
        };
        if Self::marks(&source, &lifecycle, &proposal.change, false).await {
            return reply(fail("forbidden", MARK_ELSEWHERE));
        }
        if let Some(why) = Self::takes_a_name(&source, proposal.change.ops()).await {
            return reply(fail("forbidden", why));
        }
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.propose(&proposal))
            })
            .await,
        )
    }

    pub async fn decide(&self, _: &Decide, local: bool, input: api::Targeted) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let decision = match proposal::parse_decide(&Value::Object(input.payload)) {
            Ok(d) => d,
            Err(r) => return reply(fail(r.code(), "payload")),
        };
        // An approval is the person's act, and the server cannot tell a program
        // that gives it on this device from them.
        let looked_at = !self.at_the_window(local) && decision.verdict == Verdict::Approve;
        let looking = source.clone();
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                if looked_at {
                    match proposed_ops(&client, &decision) {
                        Ok(ops) => {
                            if let Some(why) = written::would_take_a_name(&looking, &ops) {
                                return fail("forbidden", why);
                            }
                        }
                        Err(refusal) => return refusal,
                    }
                }
                applied(lifecycle, client.decide(&decision))
            })
            .await,
        )
    }

    pub async fn proposal(&self, _: &Read, input: api::ProposalRead) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.proposal_id;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                proposal_answer(&client, &id)
            })
            .await,
        )
    }

    pub async fn proposals(&self, _: &Read, input: api::Proposals) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let after = input.after;
        let limit = input.limit;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.proposals(after.as_deref(), limit) {
                    Ok(page) => json!({"ok": true, "page": page}),
                    Err(GraphClientError::Refused(r)) => fail(r.code(), "params"),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    pub async fn acknowledge(&self, _: &Decide, input: api::Acknowledge) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let target = match Target::new(&input.event_id, &input.delta_digest) {
            Ok(t) => t,
            Err(r) => return reply(fail(r.code(), "target")),
        };
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                applied(lifecycle, client.acknowledge(&target))
            })
            .await,
        )
    }

    pub async fn preview_reversal(&self, _: &Read, input: api::EventId) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.event_id;
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.preview_reversal(&id) {
                    Ok(preview) => json!({"ok": true, "preview": preview}),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    pub async fn reverse(&self, _: &Decide, local: bool, input: api::Reverse) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let id = input.event_id;
        let approval_id = input.approval_id;
        let window = self.at_the_window(local);
        reply(
            blocking(&source, &lifecycle, move |client, lifecycle| {
                let preview = match client.preview_reversal(&id) {
                    Ok(p) => p,
                    Err(e) => return fail("refused", &e.to_string()),
                };
                let ready = match preview.outcome {
                    PreviewOutcome::Ready => true,
                    PreviewOutcome::ApprovalRequired => approval_id.is_some(),
                    PreviewOutcome::Conflict | PreviewOutcome::Rejected => false,
                };
                // Taking back the change that gave a name takes the name away.
                let takes =
                    |plan: &Plan| !window && plan.ops.iter().any(written::plans_to_take_a_name);
                match preview.plan.as_ref().filter(|_| ready) {
                    Some(plan) if takes(plan) => fail("forbidden", NAMES_STAY),
                    Some(plan) => match Reverse::of(plan, approval_id, None) {
                        Ok(reverse) => applied(lifecycle, client.reverse(&reverse)),
                        Err(r) => fail(r.code(), "reverse"),
                    },
                    None if preview.outcome == PreviewOutcome::ApprovalRequired => {
                        json!({"ok": false, "error": "approval_required", "preview": preview})
                    }
                    None => json!({"ok": false, "error": "not_ready", "preview": preview}),
                }
            })
            .await,
        )
    }
}

/// Entry ids named by `okf:source_content_id` on describe `update_node` ops
/// across a proposal's revisions, deduplicated and sorted. An `update_node`
/// carries a node's properties in its own `set_properties` (contract §4,
/// `change.rs`), never under `set`.
pub(super) fn describe_sources(rows: &[ProposalRow]) -> Vec<String> {
    let mut ids = BTreeSet::new();
    for row in rows {
        let Some(ops) = row.change.get("ops").and_then(Value::as_array) else {
            continue;
        };
        for op in ops {
            if op.get("op").and_then(Value::as_str) != Some("update_node") {
                continue;
            }
            let Some(props) = op.get("set_properties").and_then(Value::as_object) else {
                continue;
            };
            if props.get(GENERATOR_NAME).and_then(Value::as_str) != Some(GENERATOR) {
                continue;
            }
            if let Some(entry_id) = props
                .get(SOURCE_NAME)
                .and_then(|s| s.get("entry_id"))
                .and_then(Value::as_str)
            {
                ids.insert(entry_id.to_owned());
            }
        }
    }
    ids.into_iter().collect()
}

/// What the revision `decision` is on would change, or why that cannot be read:
/// nobody approves for a person what they could not look at.
fn proposed_ops(client: &GraphClient, decision: &Decision) -> Result<Vec<ChangeOp>, Value> {
    let rows = client
        .proposal(&decision.proposal_id)
        .map_err(|error| fail("refused", &error.to_string()))?;
    let row = rows
        .iter()
        .find(|row| row.revision == decision.proposal_revision);
    let row = row.ok_or_else(|| fail("not_found", "no such revision of this proposal"))?;
    change::parse(&row.change, normalise)
        .map(|change| change.ops().to_vec())
        .map_err(|refusal| fail(refusal.code(), "the proposal"))
}

/// `graph.proposal`'s answer: the revisions, and the place of each document
/// a describe revision was written from (`sources`, entry id → path) as the
/// server's files read rule shows it to this person, so a device that holds
/// no file unit (a graph-only state) names it all the same. A document the
/// person may not see, or not resolved now, is left out: the reader prints
/// its entry id.
pub(super) fn proposal_answer(client: &GraphClient, id: &str) -> Value {
    match client.proposal(id) {
        Ok(rows) => {
            let mut sources = Map::new();
            for entry_id in describe_sources(&rows) {
                match client.document(&entry_id) {
                    Ok(Some(crate::marks::Document {
                        path: Some(path), ..
                    })) => {
                        sources.insert(entry_id, Value::String(path));
                    }
                    Ok(_) => {}
                    // Not reached now: the reader prints the entry id.
                    Err(e) if e.is_unreached() => {}
                    // The caller's refusal, learnt after the revisions were
                    // read: none of them is answered (review R1).
                    Err(e) => return fail("refused", &e.to_string()),
                }
            }
            json!({"ok": true, "revisions": rows, "sources": sources})
        }
        Err(e) => fail("refused", &e.to_string()),
    }
}
