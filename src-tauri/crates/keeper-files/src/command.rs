//! Shared command delivery, receipt polling, refusal mapping and remote
//! query helpers for `files.*` operations.

use std::time::{Duration, Instant};

use keeper_files_api::refusal::Code;
use keeper_files_api::rows::Outcome;
use keeper_ports::{ErrorClass, ReplicaError};
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{Files, FilesError};

/// One row of `files_receipts`, or a synthetic receipt built from an inline
/// contract refusal on the command transport.
pub(crate) struct ReceiptRow {
    pub outcome: Outcome,
    pub reason: Option<String>,
    pub event_id: Option<String>,
    pub seq: Option<String>,
    pub detail: Option<Value>,
}

/// How a `files.*` command delivery ended.
pub(crate) enum Delivered {
    /// Not sent: the files here of the drive it names are looked at first.
    Looking(FilesError),
    /// Refused locally before any network dispatch (`NotSyncing` / `Closed`):
    /// guaranteed never to have reached the server.
    NotSent,
    /// Network or retryable error: the request may have reached the server.
    Unreached,
    Unseen,
    Receipt(ReceiptRow),
}

/// Whether `error` means the server or the store was not reached.
pub(crate) fn unreachable(error: &ReplicaError) -> bool {
    matches!(
        error,
        ReplicaError::Unheard { .. }
            | ReplicaError::NotSyncing
            | ReplicaError::Closed
            | ReplicaError::Remote {
                retryable: true,
                ..
            }
    )
}

/// A refusal code of the files contract, read from its wire word.
pub(crate) fn code_of(word: &str) -> Option<Code> {
    Code::deserialize(Value::String(word.to_owned())).ok()
}

/// Turn a receipt's refusal reason and detail into a [`FilesError`].
pub(crate) fn refusal(reason: Option<&str>, detail: Option<Value>) -> FilesError {
    let reason = reason.unwrap_or("rejected");
    match code_of(reason) {
        Some(code) => FilesError::Refused { code, detail },
        None => FilesError::Replica(ReplicaError::Rejected {
            code: reason.to_owned(),
            message: detail.map(|d| d.to_string()).unwrap_or_default(),
        }),
    }
}

/// What the server says at its door, before it looks at the request: nothing
/// is bound to it, and an earlier sending of it may have been accepted.
const AT_THE_DOOR: [&str; 2] = ["forbidden", "hq.map_closed"];

/// Whether the server gives `answer` to this request for good, having made no
/// change: asked again under the same id it says the same for ever. The
/// command's own rejected result is one, and so is every word a request is
/// bound to, but not what is said before the request is looked at: a refused
/// credential, or a server that is not ready.
pub(crate) fn is_for_good(answer: &ReplicaError) -> bool {
    match answer {
        ReplicaError::Rejected { .. } => true,
        ReplicaError::Remote {
            message,
            retryable: false,
            ..
        } => {
            !matches!(
                answer.class(),
                ErrorClass::Credential
                    | ErrorClass::Revoked
                    | ErrorClass::Unavailable
                    | ErrorClass::Unresolved
                    | ErrorClass::ContextEnded
            ) && !AT_THE_DOOR.contains(&message.as_str())
        }
        _ => false,
    }
}

/// The word for a command that was sent and whose end nobody told.
pub(crate) const UNANSWERED: &str = "unanswered";

/// The word an error is noted by: the server's own where it gave one, and
/// nothing of what the error is about.
pub(crate) fn word_of(error: &FilesError) -> String {
    match error {
        FilesError::Replica(
            ReplicaError::Remote { code, message, .. } | ReplicaError::Rejected { code, message },
        ) if code == "operation.forbidden" => message.clone(),
        FilesError::Replica(
            ReplicaError::Remote { code, .. }
            | ReplicaError::Rejected { code, .. }
            | ReplicaError::Unheard { code, .. },
        ) => code.clone(),
        FilesError::Replica(_) => "client".to_owned(),
        FilesError::Refused { code, .. } => serde_json::to_value(code)
            .ok()
            .and_then(|word| word.as_str().map(str::to_owned))
            .unwrap_or_default(),
        FilesError::Unanswered(_) => UNANSWERED.to_owned(),
        FilesError::Storage(_) => "storage".to_owned(),
        FilesError::Row(_) => "unreadable_row".to_owned(),
        _ => "failed".to_owned(),
    }
}

impl Files {
    /// Send a `files.*` command and poll `files_receipts` up to
    /// `receipt_wait` for this device's receipt.
    pub(crate) fn deliver(
        &self,
        descriptor: &str,
        request_id: &str,
        payload: Value,
    ) -> Result<Delivered, FilesError> {
        match self.ask(descriptor, request_id, payload)? {
            Ok(delivered) => Ok(delivered),
            Err(answer) if unreachable(&answer) => Ok(Delivered::Unreached),
            Err(answer) => Err(answer.into()),
        }
    }

    /// [`Files::deliver`], where an answer of the server that decides nothing
    /// about the command, in no word of the files contract, is the inner error.
    /// Every command goes out here, puts among them, and nothing that changes a
    /// drive leaves this device another way: what must not leave yet is kept
    /// here ([`Files::still_looked_at`]), not in [`Files::deliver`].
    pub(crate) fn ask(
        &self,
        descriptor: &str,
        request_id: &str,
        payload: Value,
    ) -> Result<Result<Delivered, ReplicaError>, FilesError> {
        if let Some(looking) = self.still_looked_at(&payload)? {
            return Ok(Ok(Delivered::Looking(looking)));
        }
        let params = json!({
            "version": 1,
            "request_id": request_id,
            "context_id": null,
            "payload": payload,
        });
        match self
            .source
            .replica
            .remote_command(descriptor, request_id, params)
        {
            Ok(_) => {}
            Err(ReplicaError::NotSyncing | ReplicaError::Closed) => {
                return Ok(Ok(Delivered::NotSent));
            }
            // The server was there, and puts it off.
            Err(
                answer @ ReplicaError::Remote {
                    retryable: true, ..
                },
            ) => return Ok(Err(answer)),
            Err(error) if unreachable(&error) => return Ok(Ok(Delivered::Unreached)),
            // The server is still at work on an earlier sending of this very
            // request, or lost its end: only the receipt says what became of
            // it, and the answer refuses nothing.
            Err(error) if matches!(error.class(), ErrorClass::Unresolved) => {}
            Err(
                ReplicaError::Rejected { code, message }
                | ReplicaError::Remote {
                    code,
                    message,
                    retryable: false,
                },
            ) if code_of(&code).is_some() => {
                let outcome = if code == "conflict" {
                    Outcome::Conflict
                } else {
                    Outcome::Rejected
                };
                return Ok(Ok(Delivered::Receipt(ReceiptRow {
                    outcome,
                    reason: Some(code),
                    event_id: None,
                    seq: None,
                    detail: Some(Value::String(message)),
                })));
            }
            Err(answer @ (ReplicaError::Rejected { .. } | ReplicaError::Remote { .. })) => {
                return Ok(Err(answer));
            }
            Err(error) => return Err(error.into()),
        }
        let started = Instant::now();
        loop {
            if let Some(receipt) = self.receipt_row(descriptor, request_id)? {
                return Ok(Ok(Delivered::Receipt(receipt)));
            }
            if started.elapsed() >= self.receipt_wait {
                return Ok(Ok(Delivered::Unseen));
            }
            self.source.replica.sync_now();
            std::thread::sleep(Duration::from_millis(50).min(self.receipt_wait));
        }
    }

    /// Run a `files.*` remote query and return its first row as a JSON object.
    pub(crate) fn read(&self, operation: &str, params: Value) -> Result<Value, FilesError> {
        let rows = match self.source.replica.remote_query(operation, params) {
            Ok(rows) => rows,
            // The server is there: this device has not read enough yet to tell.
            Err(error)
                if matches!(
                    &error,
                    ReplicaError::Remote { code, .. }
                        if code == keeper_private::UNREAD || code == keeper_private::BEHIND
                ) =>
            {
                return Err(error.into());
            }
            Err(error) if unreachable(&error) => {
                return Err(FilesError::Offline(format!("{operation}: {error}")));
            }
            Err(error) => {
                if let ReplicaError::Rejected { code, .. }
                | ReplicaError::Remote {
                    code,
                    retryable: false,
                    ..
                } = &error
                {
                    if let Some(code) = code_of(code) {
                        return Err(FilesError::Refused { code, detail: None });
                    }
                }
                return Err(error.into());
            }
        };
        let first = rows
            .into_iter()
            .next()
            .ok_or_else(|| FilesError::Row(format!("{operation} returned no rows")))?;
        Ok(Value::Object(first))
    }

    pub(crate) fn receipt_row(
        &self,
        descriptor: &str,
        request_id: &str,
    ) -> Result<Option<ReceiptRow>, FilesError> {
        let id = format!("{descriptor}/{request_id}/{}", self.client_scope());
        let rows = self
            .source
            .replica
            .query("SELECT * FROM files_receipts WHERE id = ?", &[json!(id)])?;
        rows.first().map(receipt_of).transpose()
    }
}

fn receipt_of(row: &Map<String, Value>) -> Result<ReceiptRow, FilesError> {
    let outcome = row
        .get("outcome")
        .cloned()
        .ok_or_else(|| FilesError::Row("receipt missing outcome".to_owned()))
        .and_then(|value| {
            Outcome::deserialize(value)
                .map_err(|error| FilesError::Row(format!("receipt outcome: {error}")))
        })?;
    let reason = row.get("reason").and_then(Value::as_str).map(str::to_owned);
    let event_id = row
        .get("event_id")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let seq = match row.get("seq") {
        Some(Value::String(text)) => Some(text.clone()),
        Some(Value::Number(number)) => Some(number.to_string()),
        _ => None,
    };
    let detail = match row.get("detail") {
        Some(Value::String(text)) => serde_json::from_str(text).ok(),
        Some(Value::Null) | None => None,
        Some(value) => Some(value.clone()),
    };
    Ok(ReceiptRow {
        outcome,
        reason,
        event_id,
        seq,
        detail,
    })
}
