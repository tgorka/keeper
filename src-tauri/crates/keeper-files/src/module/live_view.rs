//! Online only. The execution chooses the pairing. The sender cannot supply
//! a window or an operation to execute on the recipient. The request is
//! itself a proposal. Only the paired window can accept it under current
//! selection and prior consent. A receipt grants no approval authority.
use super::{context_row, now_ms, Files};
use keeper_files_api::{
    catalogue::DomainTarget,
    evidence::is_memory_id,
    live_view::{Failure, PresentInput, Reply, Selection, SelectionInput},
    memory::decode,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{json, Value};

pub(super) fn input<T: DeserializeOwned + Serialize>(raw: Value) -> Option<T> {
    is_memory_id(raw.get("execution_id")?.as_str()?).then_some(())?;
    decode(&raw)
}

fn read(
    files: &Files,
    target: &DomainTarget,
    execution_id: &str,
    expected: Option<&str>,
) -> Option<Reply<Selection>> {
    if target.server != files.at().server
        || target.domain != files.at().domain
        || !expected.is_none_or(is_memory_id)
    {
        return None;
    }
    let row = context_row(
        files,
        "context.view_selection",
        json!({"version":1, "execution_id": execution_id, "revision": expected}),
    )?;
    Selection::checked(&row, expected, now_ms())
}

pub(super) fn selection(files: &Files, input: &SelectionInput) -> Option<Value> {
    let reply = read(
        files,
        &input.target,
        &input.execution_id,
        input.revision.as_deref(),
    )?;
    serde_json::to_value(reply).ok()
}

pub(super) fn present(files: &Files, input: &PresentInput) -> Option<Value> {
    let intent = &input.intent;
    let start = now_ms();
    if !intent.valid(start) {
        return None;
    }
    if intent.expires_at_ms <= start {
        return Some(json!({"status":Failure::Expired}));
    }
    let selection = match read(
        files,
        &input.target,
        &input.execution_id,
        Some(&intent.revision),
    )? {
        Reply::Accepted(s) => s,
        Reply::Refused { status } => return Some(json!({"status":status})),
    };
    let params = json!({"version":1, "execution_id":input.execution_id, "intent":intent});
    let now = now_ms();
    if !intent.valid(now) {
        return None;
    }
    if let Some(status) = intent.refusal(&selection, now) {
        return Some(json!({"status":status}));
    }
    // Only applied/cached commands return Ok. Even an exact replay must
    // obtain a live receipt for the same target and immutable intent.
    let command = files
        .source
        .replica
        .remote_command("context.view_present", &intent.request_id, params.clone())
        .ok()?;
    if command.request_id != intent.request_id {
        return None;
    }
    let row = context_row(files, "context.view_receipt", params)?;
    serde_json::to_value(intent.receipt(&row, &selection, now_ms())?).ok()
}

#[cfg(test)]
mod tests {
    use super::super::tests::context_fixture;
    use super::*;

    const EXEC: &str = "12345678-0000-4000-8000-000000000001";
    const REV: &str = "12345678-0000-4000-8000-000000000002";
    const KEY: &str = "12345678-0000-4000-8000-000000000003";
    const ENTRY: &str = "01J00000000000000000000000";

    fn ready() -> Value {
        json!({"status":"ready","target":{"pair":EXEC,"device":KEY,"window":REV,"surface":"notes"},
            "revision":REV,"items":[{"entry_id":ENTRY,"revision":"2"}],"expires_at_ms":now_ms()+60000})
    }

    fn row(value: &Value) -> serde_json::Map<String, Value> {
        value.as_object().expect("row").clone()
    }

    #[test]
    fn selection_has_one_live_row_and_never_retargets() {
        let (_dir, files, remote, fixture) = context_fixture();
        let mut raw = json!({"target":fixture.target,"execution_id":EXEC,"revision":null});
        let mut request: SelectionInput = input(raw.clone()).expect("initial");
        raw.as_object_mut().expect("object").remove("revision");
        assert!(input::<SelectionInput>(raw).is_none());
        let selected = ready();
        for count in [0, 2, 1] {
            remote.set_answer("context.view_selection:", vec![row(&selected); count]);
            assert_eq!(
                selection(&files, &request),
                (count == 1).then(|| selected.clone())
            );
        }
        assert_eq!(
            remote.remote_calls()[0],
            (
                "context.view_selection".into(),
                json!({"version":1,"execution_id":EXEC,"revision":null})
            )
        );
        request.revision = Some(KEY.into());
        assert_eq!(selection(&files, &request), Some(json!({"status":"stale"})));
        request.revision = Some("bad".into());
        assert!(selection(&files, &request).is_none());
        request.revision = None;
        request.target.domain = "another".into();
        assert!(selection(&files, &request).is_none());
        assert_eq!(remote.remote_calls().len(), 4);
    }

    #[test]
    fn command_requires_a_selected_entry_and_a_separate_bound_receipt() {
        let (_dir, files, remote, fixture) = context_fixture();
        let raw = json!({"target":fixture.target,"execution_id":EXEC,"intent":{
            "request_id":KEY,"revision":REV,"entry_id":ENTRY,"expires_at_ms":now_ms()+14000}});
        for field in ["action", "window", "url", "target"] {
            let mut bad = raw.clone();
            bad["intent"][field] = json!("injected");
            assert!(input::<PresentInput>(bad).is_none());
        }
        let request: PresentInput = input(raw).expect("input");
        let run = || present(&files, &request);
        let mut selected = ready();
        let receipt = json!({"status":"highlighted","target":selected["target"],"revision":REV,"request_id":KEY,"entry_id":ENTRY});
        let set =
            |selection: &Value| remote.set_answer("context.view_selection:", vec![row(selection)]);
        set(&json!({"status":"closed"}));
        assert_eq!(run(), Some(json!({"status":"closed"})));
        selected["items"] = json!([]);
        set(&selected);
        assert_eq!(run(), Some(json!({"status":"stale"})));
        assert!(remote
            .remote_calls()
            .iter()
            .all(|(op, _)| op == "context.view_selection"));
        set(&ready());
        assert!(run().is_none());
        remote.set_answer("context.view_receipt:", vec![row(&receipt)]);
        assert_eq!(run(), Some(receipt.clone()));
        let calls = remote.remote_calls();
        assert_eq!(
            calls[4],
            (
                "context.view_selection".into(),
                json!({"version":1,"execution_id":EXEC,"revision":REV})
            )
        );
        assert_eq!(
            calls[5],
            (
                "context.view_receipt".into(),
                json!({"version":1,"execution_id":EXEC,"intent":request.intent})
            )
        );
        let mut other = receipt;
        other["target"]["window"] = json!(KEY);
        remote.set_answer("context.view_receipt:", vec![row(&other)]);
        assert!(run().is_none());
        remote.set_answer(
            "context.view_receipt:",
            vec![row(&json!({"status":"offline"}))],
        );
        assert_eq!(run(), Some(json!({"status":"offline"})));
    }
}
