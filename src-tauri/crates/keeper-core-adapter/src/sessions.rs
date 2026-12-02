//! The sessions module (story 123.8): a listed domain's agent
//! conversations over the `Hq` the app holds.
//!
//! Every read goes through `keeper_core::hq::timeline::view` with
//! `Opened::default()` and no refusals, never `Hq::session_view`, which marks
//! the session read on a thread of its own (CR-1, CR-12). `sessions.send` is
//! the one write: the person's own message, through `Hq::send` (MA/OQ-8).
//! Every session of a listed domain is served; each answer names the drives
//! ticked for the session's agent other than the domain's own (MA/OQ-9).

use std::collections::HashSet;
use std::sync::Arc;

use keeper_core::hq::approvals::Refusals;
use keeper_core::hq::sessions::{self, AgentSessionRef};
use keeper_core::hq::timeline::{self, AgentMessageVm, AgentSessionViewVm, Opened};
use keeper_core::hq::Hq;
use keeper_runtime_api::{
    Bindings, BoxStream, CallContext, Contributions, ErrorCode, Manifest, Module, OpError, Read,
    Reply, Write,
};
use keeper_sessions_api::catalogue::OPERATIONS;
use keeper_sessions_api::{
    DomainTarget, FollowEvent, FollowInput, ListAnswer, ListInput, MessageAnswer, ReadAnswer,
    ReadInput, SendAnswer, SendInput, SessionAnswer, DEFAULT_PAGE, MAX_PAGE, MAX_SEND_BYTES,
    MODULE,
};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::stream::Channel;
use crate::{not_found, unavailable};

/// The query `keeper_core::hq::drives` reads a session's ticks with.
const TICKED: &str = "SELECT drives FROM session_drives WHERE session_id = ?1";

/// The module's state: `hq`, paired with the agents server `server` (its
/// base URL, as `target.server` names it).
struct Sessions {
    hq: Arc<Hq>,
    server: String,
}

/// The drives a `session_drives.drives` value names, other than `own`, in
/// order and once each. A missing row or `[]` names none.
fn other_drives(rows: &[Map<String, Value>], own: &str) -> Vec<String> {
    let Some(value) = rows.first().and_then(|row| row.get("drives")) else {
        return Vec::new();
    };
    let names: Vec<String> = match value {
        Value::String(raw) => serde_json::from_str(raw).unwrap_or_default(),
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    };
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter(|name| name != own && seen.insert(name.clone()))
        .collect()
}

fn message(vm: &AgentMessageVm) -> MessageAnswer {
    MessageAnswer {
        id: vm.id.clone(),
        role: serde_json::to_value(vm.role)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default(),
        author: vm.author_actor.clone(),
        author_name: vm.author_name.clone(),
        at_ms: vm.created_at_ms,
        body: vm.body.clone(),
    }
}

/// What one read of a session gives: its view and the other drives, or
/// `NOT_FOUND` for a session this device does not hold in `target`'s domain.
struct Seen {
    view: AgentSessionViewVm,
    other_drives: Vec<String>,
}

impl Sessions {
    /// The domain `target` names, if it is this module's server's.
    fn checked(&self, target: &DomainTarget) -> Result<(), OpError> {
        if target.server == self.server {
            Ok(())
        } else {
            Err(not_found())
        }
    }

    /// Read session `id` of `target`'s domain, writing nothing (CR-1).
    fn see(&self, target: &DomainTarget, id: &str) -> Result<Seen, OpError> {
        self.checked(target)?;
        let source = self
            .hq
            .sources()
            .into_iter()
            .find(|source| source.database == target.domain)
            .ok_or_else(not_found)?;
        let (view, _) = timeline::view(
            &source,
            id,
            &Opened::default(),
            &Refusals::new(),
            sessions::now_ms(),
        )
        .map_err(|_| not_found())?;
        let rows = source
            .replica
            .query(TICKED, &[Value::from(id)])
            .map_err(|e| unavailable("replica_unreadable", e))?;
        Ok(Seen {
            view,
            other_drives: other_drives(&rows, &target.domain),
        })
    }

    fn list(&self, input: &ListInput) -> Result<ListAnswer, OpError> {
        let target = &input.target;
        self.checked(target)?;
        let source = self
            .hq
            .sources()
            .into_iter()
            .find(|source| source.database == target.domain)
            .ok_or_else(not_found)?;
        let rows = sessions::list(std::slice::from_ref(&source), sessions::now_ms());
        let mut answers = Vec::with_capacity(rows.len());
        for row in rows {
            let ticked = source
                .replica
                .query(TICKED, &[Value::from(row.session_id.as_str())])
                .map_err(|e| unavailable("replica_unreadable", e))?;
            answers.push(SessionAnswer {
                other_drives: other_drives(&ticked, &target.domain),
                id: row.session_id,
                title: row.title,
                agent: row.agent_actor,
                agent_name: row.agent_name,
                archived: row.archived,
                last_activity_ms: row.last_activity_ms,
                attention: row.attention.and_then(|a| {
                    serde_json::to_value(a)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_owned))
                }),
            });
        }
        Ok(ListAnswer { sessions: answers })
    }

    fn read(&self, input: &ReadInput) -> Result<ReadAnswer, OpError> {
        let Seen { view, other_drives } = self.see(&input.target, &input.session)?;
        let limit = input.limit.unwrap_or(DEFAULT_PAGE).clamp(1, MAX_PAGE) as usize;
        let start = match &input.cursor {
            None => 0,
            Some(cursor) => {
                view.messages
                    .iter()
                    .position(|m| &m.id == cursor)
                    .ok_or_else(|| {
                        OpError::invalid_argument("/cursor", "not a cursor of this session")
                    })?
                    + 1
            }
        };
        let page: Vec<MessageAnswer> = view
            .messages
            .iter()
            .skip(start)
            .take(limit)
            .map(message)
            .collect();
        let next = (start + page.len() < view.messages.len())
            .then(|| page.last().map(|m| m.id.clone()))
            .flatten();
        Ok(ReadAnswer {
            session: view.session_id,
            title: view.title,
            archived: view.archived,
            read_only: view.read_only,
            held_from: view
                .messages
                .first()
                .map(|m| sessions::month(m.created_at_ms)),
            earlier: view.has_earlier,
            other_drives,
            messages: page,
            next,
        })
    }

    fn send(&self, input: &SendInput) -> Result<SendAnswer, OpError> {
        if input.body.trim().is_empty() {
            return Err(OpError::invalid_argument("/body", "a message has text"));
        }
        if input.body.len() > MAX_SEND_BYTES {
            return Err(OpError::invalid_argument(
                "/body",
                format!("a message holds at most {MAX_SEND_BYTES} bytes"),
            ));
        }
        let target = &input.target;
        self.checked(target)?;
        let source = self
            .hq
            .sources()
            .into_iter()
            .find(|source| source.database == target.domain)
            .ok_or_else(not_found)?;
        if timeline::session_row(&source, &input.session).is_none() {
            return Err(not_found());
        }
        let key = AgentSessionRef {
            database: target.domain.clone(),
            session_id: input.session.clone(),
        };
        self.hq
            .send(&key, &input.body, &[], None)
            .map_err(|e| OpError::new(ErrorCode::Refused, "send_refused", e.to_string()))?;
        Ok(SendAnswer {
            session: input.session.clone(),
            sent: true,
        })
    }

    /// Follow session `input.session`: every message it gains after now, in
    /// order. A task reads the session again on each change of the `Hq` and
    /// ends when the caller drops the stream.
    fn follow(self: &Arc<Self>, input: FollowInput) -> BoxStream<'static, Reply> {
        let (tx, rx) = mpsc::channel::<Reply>(64);
        let me = Arc::clone(self);
        tokio::spawn(async move {
            let mut changes = me.hq.changes();
            // Seen before the first read: a message landing between that
            // read and the loop leaves the change unseen, so it is delivered
            // at once rather than at the next change.
            changes.borrow_and_update();
            let read = {
                let me = Arc::clone(&me);
                move |target: DomainTarget, id: String| {
                    let me = Arc::clone(&me);
                    async move {
                        tokio::task::spawn_blocking(move || me.see(&target, &id))
                            .await
                            .unwrap_or_else(|e| Err(unavailable("internal", e)))
                    }
                }
            };
            let mut sent: HashSet<String> =
                match read(input.target.clone(), input.session.clone()).await {
                    Ok(seen) => seen.view.messages.into_iter().map(|m| m.id).collect(),
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        return;
                    }
                };
            loop {
                tokio::select! {
                    () = tx.closed() => return,
                    changed = changes.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                let seen = match read(input.target.clone(), input.session.clone()).await {
                    Ok(seen) => seen,
                    Err(error) => {
                        let _ = tx.send(Err(error)).await;
                        return;
                    }
                };
                for vm in &seen.view.messages {
                    if !sent.insert(vm.id.clone()) {
                        continue;
                    }
                    let event = FollowEvent {
                        session: input.session.clone(),
                        message: message(vm),
                        other_drives: seen.other_drives.clone(),
                    };
                    let value = serde_json::to_value(event).unwrap_or(Value::Null);
                    if tx.send(Ok(value)).await.is_err() {
                        return;
                    }
                }
            }
        });
        Box::pin(Channel(rx))
    }
}

/// Run `f` off the async workers: the replica's reads block.
async fn blocking<T, F>(module: &Arc<Sessions>, f: F) -> Result<Value, OpError>
where
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&Sessions) -> Result<T, OpError> + Send + 'static,
{
    let module = Arc::clone(module);
    let answer = tokio::task::spawn_blocking(move || f(&module))
        .await
        .map_err(|e| unavailable("internal", e))??;
    serde_json::to_value(answer).map_err(|e| unavailable("internal", e))
}

/// The sessions module over `hq`, paired with the agents server `server`
/// (its base URL, as `target.server` names it).
pub struct SessionsModule(Arc<Sessions>);

impl SessionsModule {
    #[must_use]
    pub fn new(hq: Arc<Hq>, server: String) -> Self {
        Self(Arc::new(Sessions { hq, server }))
    }
}

impl Module for SessionsModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let module = Arc::clone(&self.0);
        bindings.read(
            "sessions.list",
            move |_: CallContext<Read>, input: ListInput| {
                let module = Arc::clone(&module);
                async move { blocking(&module, move |m| m.list(&input)).await }
            },
        );
        let module = Arc::clone(&self.0);
        bindings.read(
            "sessions.read",
            move |_: CallContext<Read>, input: ReadInput| {
                let module = Arc::clone(&module);
                async move { blocking(&module, move |m| m.read(&input)).await }
            },
        );
        let module = Arc::clone(&self.0);
        bindings.stream(
            "sessions.follow",
            move |_: CallContext<Read>, input: FollowInput| module.follow(input),
        );
        let module = Arc::clone(&self.0);
        bindings.write(
            "sessions.send",
            move |_: CallContext<Write>, input: SendInput| {
                let module = Arc::clone(&module);
                async move { blocking(&module, move |m| m.send(&input)).await }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(drives: Value) -> Vec<Map<String, Value>> {
        vec![json!({ "drives": drives })
            .as_object()
            .cloned()
            .unwrap_or_default()]
    }

    #[test]
    fn the_other_drives_leave_out_the_domains_own_and_repeats() {
        assert!(other_drives(&[], "tgdrive").is_empty());
        assert!(other_drives(&row(json!("[]")), "tgdrive").is_empty());
        assert_eq!(
            other_drives(
                &row(json!("[\"tgdrive\",\"neuradrive\",\"neuradrive\"]")),
                "tgdrive"
            ),
            vec!["neuradrive".to_owned()]
        );
        assert_eq!(
            other_drives(&row(json!(["neuradrive"])), "tgdrive"),
            vec!["neuradrive".to_owned()]
        );
    }
}
