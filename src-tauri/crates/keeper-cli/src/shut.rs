//! What is marked private, for a verb this program runs in its own process
//! (`--state`). There is no telling a person's command line from an agent's, so it
//! hears what a caller on keeper's socket hears: nothing of such a note in a list,
//! one sentence when it is asked for by name, and no change to it but a proposal.
//!
//! The socket's own rule is the dispatcher's; this is the same one for the calls
//! that pass none.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_files::module::{FilesBinding, FilesModule};
use keeper_files::{Files, Layout};
use keeper_ports::{LinkState, Source, Unit};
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

/// Add the graph and files units [`Door`] needs to judge a domain's notes,
/// preserving any units the verb already subscribed without duplicates.
pub(crate) fn units_for_door(
    mut units: Vec<Unit>,
    domain: &str,
    actor: &str,
    client: &str,
) -> Vec<Unit> {
    for unit in keeper_files::units(domain, actor, client) {
        if !units.iter().any(|has| has.scopes == unit.scopes) {
            units.push(unit);
        }
    }
    units
}

/// Wait, at most `limit` in total, for each opened `source` to finish its
/// initial sync round and (when connected and holding drives) pull any pending
/// drive snapshots so [`Door`] sees both graph nodes and file entries. Returns
/// immediately when a link is offline, refused, closed, or local.
pub(crate) async fn settle_for_door(state: &Path, url: &str, sources: &[Source], limit: Duration) {
    let deadline = tokio::time::Instant::now() + limit;
    let base = url.trim_end_matches('/');
    for source in sources {
        let mut rx = source.replica.watch();
        source.replica.sync_now();
        loop {
            let link = rx.borrow_and_update().link;
            if link != LinkState::Connecting {
                break;
            }
            let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
                break;
            };
            if tokio::time::timeout(left, rx.changed()).await.is_err() {
                break;
            }
        }
        if rx.borrow_and_update().link != LinkState::Connected {
            continue;
        }
        let has_files = source
            .replica
            .granted("files_head", keeper_files::DOMAIN_VARIABLE)
            .is_ok_and(|domains| domains.contains(&source.database));
        if !has_files {
            continue;
        }
        let dir = state.join(format!("{}.files", source.database));
        let layout = Layout::under(&dir);
        let (base_owned, held) = (base.to_owned(), source.clone());
        let subscribed = tokio::task::spawn_blocking(move || {
            let files = Files::new(&base_owned, held, None, &layout).ok()?;
            let drives = files.subscribe_drives().ok()?;
            Some((files, drives))
        })
        .await
        .ok()
        .flatten();
        let Some((files, drives)) = subscribed else {
            continue;
        };
        if drives.is_empty() {
            continue;
        }
        let files = Arc::new(files);
        let drives = Arc::new(drives);
        let mut kicked = false;
        loop {
            if rx.borrow_and_update().link != LinkState::Connected {
                break;
            }
            let (f, d) = (Arc::clone(&files), Arc::clone(&drives));
            let pending = tokio::task::spawn_blocking(move || f.drives_pending(&d).ok())
                .await
                .ok()
                .flatten();
            if pending.is_none_or(|list| list.is_empty()) {
                break;
            }
            if !kicked {
                source.replica.sync_now();
                kicked = true;
            }
            let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
                break;
            };
            if tokio::time::timeout(left, rx.changed()).await.is_err() {
                break;
            }
        }
    }
}

/// Read unread unlabelled taggable files of each connected `source` through
/// `door` within `limit` in total, caching verdicts in `private.db` so
/// one-shot CLI verbs do not hide open notes for want of having been read.
pub(crate) async fn warm_for_door(door: &Door, url: &str, sources: &[Source], limit: Duration) {
    if limit.is_zero() {
        return;
    }
    let deadline = tokio::time::Instant::now() + limit;
    for source in sources {
        if source.replica.state().link != LinkState::Connected {
            continue;
        }
        let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
            break;
        };
        let (door, server, source) = (door.clone(), url.to_owned(), source.clone());
        let _ = tokio::task::spawn_blocking(move || {
            if let Err(error) = door.read_all(&server, &source, left) {
                tracing::debug!(
                    domain = %source.database,
                    %error,
                    "cli: unread texts were not read before running verb"
                );
            }
        })
        .await;
    }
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
        let answer = if relay {
            let caller = Relayed::Wire(WireDoor::Cli);
            dispatcher.relayed(caller, id, input).await?
        } else {
            dispatcher.call(id, input).await?
        };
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
    fn units_for_door_adds_graph_and_files_units_without_duplicates() {
        let base = keeper_graph::client::units("mine", "ana", "cli");
        let combined = units_for_door(base.clone(), "mine", "ana", "cli");
        assert!(combined.len() > base.len(), "files units were added");
        let mut seen = std::collections::HashSet::new();
        for unit in &combined {
            let key = serde_json::to_string(&unit.scopes).expect("scopes json");
            assert!(seen.insert(key), "duplicate unit scope: {:?}", unit.scopes);
        }
        assert!(
            combined.iter().any(|u| {
                u.scopes
                    .get(keeper_files::DOMAIN_VARIABLE)
                    .is_some_and(|v| v == "mine")
            }),
            "files_head unit must be present"
        );
    }

    #[tokio::test]
    async fn settle_for_door_returns_immediately_when_not_connecting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let started = std::time::Instant::now();
        settle_for_door(
            dir.path(),
            "https://hq.example",
            &[source],
            Duration::from_secs(5),
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "non-connecting local replica must settle immediately"
        );
        assert!(
            !dir.path().join("mine.files").exists(),
            "domains without files_head grant must not create .files state"
        );
    }
}
