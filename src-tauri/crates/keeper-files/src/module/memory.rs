//! Online memory operations. There is no outbox, receipt lookup or local
//! fallback. Only the server can admit a proposal or a reviewer decision.
use super::{context_row, Files};
use keeper_files_api::evidence::is_memory_id;
use keeper_files_api::memory::{decode, InspectInput, ProposeInput, Review, ReviewInput};
use keeper_ports::{CommandResult, ReplicaError};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

pub(super) fn input<T: DeserializeOwned + Serialize>(raw: Value) -> Option<T> {
    let execution = raw.get("execution_id")?.as_str()?;
    if execution.is_empty()
        || execution.contains(char::is_control)
        || execution.contains(char::is_whitespace)
    {
        return None;
    }
    decode(&raw)
}

// The replica admits only applied/cached statuses as Ok. Rejection, an
// ambiguous result and an acknowledgement for another key all withhold the id.
fn acknowledgement(request_id: &str, status: Result<CommandResult, ReplicaError>) -> Option<Value> {
    (status.ok()?.request_id == request_id).then(|| json!({"id":request_id}))
}

pub(super) fn propose(files: &Files, input: &ProposeInput) -> Option<Value> {
    if !input.proposal.valid() {
        return None;
    }
    let id = &input.proposal.memory.id;
    let status = files.source.replica.remote_command(
        "context.memory_propose",
        id,
        json!({"version":1,"execution_id":input.execution_id,"proposal":input.proposal}),
    );
    acknowledgement(id, status)
}

pub(super) fn inspect(files: &Files, input: &InspectInput) -> Option<Value> {
    if !is_memory_id(&input.id) {
        return None;
    }
    let row = context_row(
        files,
        "context.memory_inspect",
        json!({"version":1,"execution_id":input.execution_id,"id":input.id}),
    )?;
    let review: Review = decode(&row)?;
    review.matches(&input.id).then_some(row)
}

pub(super) fn review(files: &Files, input: &ReviewInput) -> Option<Value> {
    if !input.decision.valid() {
        return None;
    }
    let id = &input.decision.request_id;
    let status = files.source.replica.remote_command(
        "context.memory_review",
        id,
        json!({"version":1,"execution_id":input.execution_id,"decision":input.decision}),
    );
    acknowledgement(id, status)
}

#[cfg(test)]
mod tests {
    use super::super::{answer as local_answer, context_unavailable, tests::context_fixture};
    use super::*;
    use keeper_files_api::evidence::Citation;

    const ID: &str = "00000000-0000-4000-8000-000000000001";

    #[test]
    fn only_matching_applied_or_cached_commands_acknowledge() {
        for cached in [false, true] {
            let status = || {
                Ok(CommandResult {
                    request_id: ID.into(),
                    commit_seq: None,
                    cached,
                })
            };
            assert_eq!(acknowledgement(ID, status()), Some(json!({"id":ID})));
            assert!(acknowledgement("another", status()).is_none());
        }
        for error in [
            ReplicaError::Rejected {
                code: "conflict".into(),
                message: "private reason".into(),
            },
            ReplicaError::Remote {
                code: "forbidden".into(),
                message: "private reason".into(),
                retryable: false,
            },
            ReplicaError::NotSyncing,
        ] {
            assert!(acknowledgement(ID, Err(error)).is_none());
        }
    }

    #[test]
    fn local_reviewer_answers_require_strict_inputs_and_the_open_domain() {
        let (_dir, files, remote, read) = context_fixture();
        let inspect = json!({"target":read.target,"execution_id":"run","id":ID});
        let request_id = "00000000-0000-4000-8000-000000000002";
        let review = json!({"target":read.target,"execution_id":"run","decision":{
            "id":ID,"request_id":request_id,"action":"approve","expected":"c".repeat(64),"statement":null
        }});
        for (op, input) in [
            ("files.memory_inspect", &inspect),
            ("files.memory_review", &review),
        ] {
            for (field, bad) in [
                ("execution_id", json!("bad grant")),
                ("actor", json!("injected")),
                (
                    "target",
                    json!({"server":read.target.server,"domain":"other"}),
                ),
                ("target", json!([read.target.server, read.target.domain])),
            ] {
                let mut malformed = input.clone();
                malformed[field] = bad;
                assert_eq!(
                    local_answer(&files, op, malformed),
                    Err(context_unavailable())
                );
            }
        }
        assert!(remote.remote_calls().is_empty());
        assert_eq!(
            local_answer(&files, "files.memory_review", review.clone()),
            Ok(json!({"id":request_id}))
        );
        let mut missing = review;
        missing["decision"]
            .as_object_mut()
            .expect("decision")
            .remove("statement");
        assert_eq!(
            local_answer(&files, "files.memory_review", missing),
            Err(context_unavailable())
        );
    }

    #[test]
    fn inspection_requires_one_exact_row_for_this_id_and_its_origin() {
        let (_dir, files, remote, read) = context_fixture();
        let request = InspectInput {
            target: read.target,
            execution_id: read.execution_id,
            id: ID.into(),
        };
        let citation = Citation {
            entry_id: "01J00000000000000000000000".into(),
            revision: "1".into(),
            content_id: format!("sha256:{}", "a".repeat(64)),
            byte_start: 0,
            byte_end: 4,
        };
        let snapshot = "b".repeat(64);
        let answer = json!({"revision":"c".repeat(64),"state":"pending","current":null,"previous":null,
            "candidate":{"id":ID,"kind":"preference","topic":"colors","statement":"Use blue","citation":citation},
            "origin":{"actor":"person","client":"device","execution":"d".repeat(64),"model":"test",
                "prompt":"test","audience":"person","snapshot":snapshot,"profile":"test","handle":citation.handle(&snapshot)},
            "history":[{"action":"propose","actor":"person","client":"device","at_ms":123,"request_id":ID}]});
        let set = |row: &Value, count| {
            remote.set_answer(
                &format!("context.memory_inspect:{ID}"),
                vec![row.as_object().expect("row").clone(); count],
            )
        };
        let inspect_local = || local_answer(&files, "files.memory_inspect", json!(request));
        set(&answer, 1);
        assert_eq!(inspect_local(), Ok(answer.clone()));
        assert_eq!(
            remote.remote_calls(),
            vec![(
                "context.memory_inspect".into(),
                json!({"version":1,"execution_id":"run","id":ID})
            )]
        );
        for count in [0, 2] {
            set(&answer, count);
            assert_eq!(inspect_local(), Err(context_unavailable()));
        }
        for path in [
            "/origin/actor",
            "/origin/client",
            "/origin/model",
            "/origin/prompt",
            "/origin/profile",
            "/history/0/actor",
            "/history/0/client",
        ] {
            for bad in ["", "   ", "a\u{001b}b", "a\u{007f}b", "a\u{009b}b"] {
                let mut row = answer.clone();
                *row.pointer_mut(path).expect("field") = json!(bad);
                if path == "/origin/actor" {
                    row["origin"]["audience"] = json!(bad);
                }
                set(&row, 1);
                assert_eq!(
                    inspect_local(),
                    Err(context_unavailable()),
                    "{path} {bad:?}"
                );
            }
        }
        for (path, bad) in [
            (
                "/candidate/id",
                json!("00000000-0000-4000-8000-000000000002"),
            ),
            ("/state", json!("accepted")),
            ("/origin/audience", json!("other")),
            ("/origin/execution", json!("grant")),
            ("/origin/handle", json!("e".repeat(64))),
            ("/history/0/action", json!("apply")),
            ("/previous", json!("invalid")),
        ] {
            let mut row = answer.clone();
            *row.pointer_mut(path).expect("field") = bad;
            set(&row, 1);
            assert!(inspect(&files, &request).is_none());
        }
        for field in ["current", "previous"] {
            let mut row = answer.clone();
            row.as_object_mut().expect("row").remove(field);
            set(&row, 1);
            assert!(inspect(&files, &request).is_none());
        }
    }
}
