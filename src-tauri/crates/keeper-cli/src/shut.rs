//! What is marked private, for a verb this program runs in its own process
//! (`--state`). There is no telling a person's command line from an agent's, so it
//! hears what a caller on keeper's socket hears: nothing of such a note in a list,
//! one sentence when it is asked for by name, and no change to it but a proposal.
//!
//! The socket's own rule is the dispatcher's; this is the same one for the calls
//! that pass none.

use std::path::Path;
use std::sync::Arc;

use keeper_files::module::{FilesBinding, FilesModule};
use keeper_ports::Source;
use keeper_private::{Door, CODE, SENTENCE};
use keeper_runtime::{LocalDispatcher, Relayed};
use keeper_runtime_api::{
    Door as WireDoor, Effect, ErrorCode, OpError, OperationSpec, Private, ProposalForm, Reply,
    Scope,
};
use serde_json::{json, Value};

/// Where the state keeps what each text said of itself (`keeper_private`).
pub(crate) const PRIVATE_DB: &str = "private.db";

/// The door of a state whose files `bindings` open: what each text says is kept
/// beside its replicas.
pub(crate) fn door(state: &Path, bindings: Vec<FilesBinding>) -> Door {
    FilesModule::new(bindings).door(Some(&state.join(PRIVATE_DB)))
}

/// The door of a state whose verb opened no files: it reads those of `sources` for
/// judging alone, from the server where they are not here.
pub(crate) fn door_over(state: &Path, url: &str, sources: &[Source], token: Option<&str>) -> Door {
    door(
        state,
        crate::files::door_bindings(state, url, sources, token),
    )
}

/// The refusal of what is marked private.
pub(crate) fn refused() -> OpError {
    OpError::new(ErrorCode::Refused, CODE, SENTENCE)
}

/// Reads that go over a whole graph, whose completeness they prove: they run over
/// it as it is, and only where that says nothing private.
const WHOLE: [&str; 1] = ["graph.query"];

/// One verb's way through the door.
pub(crate) struct Shut {
    pub(crate) door: Door,
    /// The server the domains are of, as their bindings name it.
    pub(crate) server: String,
    pub(crate) sources: Vec<Source>,
}

impl Shut {
    /// Run operation `id` as a caller on the socket would have it answered.
    pub(crate) async fn call(
        self: Arc<Self>,
        dispatcher: &LocalDispatcher,
        id: &str,
        input: Value,
    ) -> Reply {
        let runtime = dispatcher.runtime();
        let spec = runtime.catalogue().into_iter().find(|spec| spec.id == id);
        let Some(spec) = spec else {
            return dispatcher.call(id, input).await;
        };
        if spec.private == Private::Undeclared {
            return Err(refused());
        }
        let source = self.source(spec, &input);
        let Some(source) = source.filter(|_| spec.private != Private::CarriesNone) else {
            return dispatcher.call(id, input).await;
        };
        let (this, asked, of) = (Arc::clone(&self), input.clone(), source.clone());
        blocking(move || this.admit(spec, &of, &asked)).await?;
        let reads = spec.effect == Effect::Read;
        let relay = (reads && !WHOLE.contains(&id)) || id == "files.restore";
        let reply = if relay {
            let caller = Relayed::Wire(WireDoor::Cli);
            dispatcher.relayed(caller, id, input).await
        } else {
            dispatcher.call(id, input).await
        };
        let mut answer = reply.map_err(keeper_files::module::sanitize_restricted_op_error)?;
        keeper_files::module::sanitize_restricted_maintenance_value(&mut answer);
        blocking(move || {
            let told = self.door.without(&self.server, &source, answer);
            match told.map_err(|error| unknown(&error))? {
                Some(answer) => Ok(answer),
                None if reads => Err(refused()),
                // It is done, whatever may be said of it.
                None => Ok(json!({"ok": true})),
            }
        })
        .await
    }

    /// The replica of the domain `input` addresses.
    fn source(&self, spec: &OperationSpec, input: &Value) -> Option<Source> {
        let Scope::Domain(pointer) = spec.scope else {
            return None;
        };
        let domain = input.pointer(pointer)?.get("domain")?.as_str()?;
        let mut sources = self.sources.iter();
        sources.find(|source| source.database == domain).cloned()
    }

    /// Refuse what is about something private.
    fn admit(&self, spec: &OperationSpec, source: &Source, input: &Value) -> Result<(), OpError> {
        let known = |answer: Result<bool, keeper_ports::ReplicaError>| {
            answer.map_err(|error| unknown(&error))
        };
        let (server, door) = (self.server.as_str(), &self.door);
        let shut = match spec.private {
            Private::Undeclared => return Err(refused()),
            Private::CarriesNone => false,
            Private::Refuses => !known(door.leaves_out_nothing(server, source))?,
            Private::NotReached => {
                known(door.names(server, source, input, true))?
                    || known(door.names_a_change(server, source, input))?
            }
            // A proposal is for the person to decide, whatever it is about.
            Private::Proposes if spec.proposal == ProposalForm::Itself => false,
            Private::Proposes => known(door.names(server, source, input, true))?,
            Private::LeavesOut => known(door.names(server, source, input, false))?,
        };
        if shut {
            return Err(refused());
        }
        Ok(())
    }
}

fn unknown(error: &keeper_ports::ReplicaError) -> OpError {
    OpError::new(ErrorCode::Unavailable, "replica", error.to_string())
}

/// `work`, which waits for a disk or for the server, off the async workers.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> Result<T, OpError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| OpError::new(ErrorCode::Internal, "client.error", error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undeclared_operation_is_refused_at_runtime() {
        use keeper_runtime_api::{CliHint, Kind, Schema};
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let shut = Shut {
            door: Door::unread(),
            server: "https://hq.example".to_owned(),
            sources: vec![source.clone()],
        };
        let spec = OperationSpec {
            id: "test.undeclared",
            kind: Kind::Query,
            effect: Effect::Read,
            summary: "undeclared",
            scope: Scope::Domain("/target"),
            private: Private::Undeclared,
            proposal: ProposalForm::None,
            input: Schema::default,
            output: Schema::default,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &["test"],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        };
        let err = shut
            .admit(&spec, &source, &json!({}))
            .expect_err("undeclared must fail closed");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);
    }

    #[test]
    fn restricted_maintenance_sanitizer_strips_raw_errors_and_preserves_private() {
        let mut value = json!({
            "outcome": "created",
            "flush_error": {
                "ok": false,
                "code": "storage",
                "error": "storage: no free conflict name for secret-diary.md",
                "detail": {"entry_id": "01J00000000000000000SECRET"}
            },
            "round_error": {
                "ok": false,
                "code": keeper_private::CODE,
                "error": keeper_private::SENTENCE,
                "detail": {"extra": "drop"}
            },
            "nested": {
                "flushError": {
                    "ok": false,
                    "code": "row",
                    "error": "entry 01J00000000000000000BROKEN missing"
                },
                "roundError": ["domain: secret-path.md failed"]
            }
        });
        keeper_files::module::sanitize_restricted_maintenance_value(&mut value);
        assert_eq!(
            value["flush_error"],
            json!({
                "ok": false,
                "code": "storage",
                "error": "local storage operation failed"
            })
        );
        assert_eq!(
            value["round_error"],
            json!({
                "ok": false,
                "code": keeper_private::CODE,
                "error": keeper_private::SENTENCE
            })
        );
        assert_eq!(
            value["nested"]["flushError"],
            json!({
                "ok": false,
                "code": "row",
                "error": "replica row could not be read"
            })
        );
        assert_eq!(
            value["nested"]["roundError"],
            json!(["maintenance operation failed"])
        );
    }
}
