//! The sessions module (story 123.8): a listed domain's agent
//! conversations over the `Hq` the app holds.
//!
//! Every read goes through `keeper_hq_client::timeline::view` with
//! `Opened::default()` and no refusals, never `Hq::session_view`, which marks
//! the session read on a thread of its own (CR-1, CR-12). `sessions.send` is
//! the person's own message, through `Hq::send` (MA/OQ-8).
//! Every session of a listed domain is served; each answer names the drives
//! ticked for the session's agent other than the domain's own (MA/OQ-9).
//!
//! Socket rung B adds the People sheet, the drives, the waiting approvals and
//! the `@` preview — each read through keeper-core's pure view of the
//! replica, never through an `Hq` method that settles or records anything —
//! and four writes the person's Agents window makes: rename, archive,
//! settings and a new session. A write reaches only a session this device
//! holds in the listed domain; a new session only an agent of that domain.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use keeper_agents::bots::chat::Effort;
use keeper_hq_client::approvals::{self, Refusals};
use keeper_hq_client::sessions::{self, AgentSessionRef};
use keeper_hq_client::settings::{AgentSettingsChange, AgentSettingsPick};
use keeper_hq_client::timeline::{
    self, AgentMessageStateVm, AgentMessageVm, AgentSessionViewVm, Opened, SessionRow,
};
use keeper_hq_client::{drives, members, mention, usage, Hq};
use keeper_runtime_api::{
    Bindings, BoxStream, CallContext, Contributions, ErrorCode, Manifest, Module, OpError, Read,
    Reply, Write,
};
use keeper_sessions_api::catalogue::OPERATIONS;
use keeper_sessions_api::{
    ApprovalAnswer, ApprovalsAnswer, ApprovalsInput, ArchiveInput, ChangedAnswer, DomainTarget,
    DriveAnswer, DrivesAnswer, FollowEvent, FollowInput, ListAnswer, ListInput, MemberAnswer,
    MembersAnswer, MentionAnswer, MentionInput, MentionRow, MessageAnswer, NewAnswer, NewInput,
    ReadAnswer, ReadInput, RenameInput, SendAnswer, SendInput, SessionAnswer, SessionInput,
    SettingsAnswer, SettingsChange, SettingsInput, UsageAnswer, UsageInput, UsageSpan, UsageSum,
    UsageTokens, DEFAULT_PAGE, MAX_PAGE, MAX_SEND_BYTES, MAX_TITLE_CHARS, MAX_USAGE_DAYS, MODULE,
};
use serde_json::{Map, Value};
use tokio::sync::mpsc;

use crate::stream::Channel;
use crate::{not_found, unavailable};

/// The query `keeper_hq_client::drives` reads a session's ticks with.
const TICKED: &str = "SELECT drives FROM session_drives WHERE session_id = ?1";

/// The source of `$target`'s domain, if `$target` names `$server` and this
/// device holds the domain; `NOT_FOUND` otherwise. A macro: the adapter
/// reaches no port crate, so it never names `Source`.
macro_rules! source_of {
    ($hq:expr, $server:expr, $target:expr) => {
        if $target.server == $server {
            $hq.sources()
                .into_iter()
                .find(|source| source.database == $target.domain)
                .ok_or_else(not_found)
        } else {
            Err(not_found())
        }
    };
}

/// Session `$id` as this device holds it in `$target`'s domain: its source
/// and row, or `NOT_FOUND` — the one gate every rung B operation on a
/// session passes first.
macro_rules! held {
    ($me:expr, $target:expr, $id:expr) => {
        source_of!($me.hq, $me.server, $target).and_then(|source| {
            let row: SessionRow = timeline::session_row(&source, $id).ok_or_else(not_found)?;
            Ok((source, row))
        })
    };
}

/// Whether this device holds `target`'s domain of `server`: `NOT_FOUND`
/// otherwise.
pub(crate) fn domain_held(hq: &Hq, server: &str, target: &DomainTarget) -> Result<(), OpError> {
    source_of!(hq, server, target).map(drop)
}

/// A view model's enum as the word its serde form spells.
pub(crate) fn word<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// keeper-core refused a write the person could make: its sentence stays in
/// the log; the wire says `REFUSED` with `reason`.
pub(crate) fn refused(reason: &'static str) -> impl FnOnce(keeper_hq_client::HqError) -> OpError {
    move |error| OpError::new(ErrorCode::Refused, reason, error.to_string())
}

/// An effort word, as `agent.toml` and the wire spell it.
fn effort(pointer: &str, word: &str) -> Result<Effort, OpError> {
    serde_json::from_value(Value::from(word))
        .map_err(|_| OpError::invalid_argument(pointer, "low, medium, high or xhigh"))
}

/// A title a person could give: text, at most [`MAX_TITLE_CHARS`].
fn title<'a>(pointer: &str, raw: &'a str) -> Result<&'a str, OpError> {
    let title = raw.trim();
    if title.is_empty() {
        return Err(OpError::invalid_argument(pointer, "a title has text"));
    }
    if title.chars().count() > MAX_TITLE_CHARS {
        return Err(OpError::invalid_argument(
            pointer,
            format!("a title holds at most {MAX_TITLE_CHARS} characters"),
        ));
    }
    Ok(title)
}

/// A message a person could write: text, at most [`MAX_SEND_BYTES`].
fn body(raw: &str) -> Result<(), OpError> {
    if raw.trim().is_empty() {
        return Err(OpError::invalid_argument("/body", "a message has text"));
    }
    if raw.len() > MAX_SEND_BYTES {
        return Err(OpError::invalid_argument(
            "/body",
            format!("a message holds at most {MAX_SEND_BYTES} bytes"),
        ));
    }
    Ok(())
}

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

/// Why the tokens of a domain are not known yet.
pub(crate) const NOT_HERE: &str = "the conversations with agents are not on this device yet";

fn used(read: usage::Usage) -> UsageAnswer {
    let tokens = |of: usage::Tokens, words: usage::Words| UsageTokens {
        prompt_tokens: of.prompt,
        completion_tokens: of.completion,
        said: words.said,
        total: words.total,
    };
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let span = |of: &usage::Span| UsageSpan {
        tokens: tokens(of.tokens, read.words(of)),
        unrecorded: count(of.unrecorded),
        missing: count(of.missing),
    };
    let sums = read.sums.iter().map(|sum| {
        let (today, days) = read.words_of_sum(sum);
        UsageSum {
            agent: sum.agent.clone(),
            agent_name: sum.agent_name.clone(),
            model: sum.model.clone(),
            today: tokens(sum.today, today),
            days: tokens(sum.days, days),
        }
    });
    UsageAnswer {
        brief: read.brief(),
        today: span(&read.today),
        days: span(&read.days),
        sums: sums.collect(),
        date: read.date,
        from: read.from,
        held_from: read.held_from,
        connected: read.connected,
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
        if timeline::session_row(&source, id).is_none() {
            return Err(not_found());
        }
        let (mut view, _) = timeline::view(
            &source,
            id,
            &Opened::default(),
            &Refusals::new(),
            sessions::now_ms(),
        )
        .map_err(|_| not_found())?;
        // MessageAnswer carries no refusal state; never present a refused local
        // write as a sent message over the local API or CLI.
        view.messages
            .retain(|m| m.state != Some(AgentMessageStateVm::Refused));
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
            if row.not_sent.is_some() {
                continue;
            }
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

    fn key(target: &DomainTarget, id: &str) -> AgentSessionRef {
        AgentSessionRef {
            database: target.domain.clone(),
            session_id: id.to_owned(),
        }
    }

    /// The People sheet, from the replica (as `Hq::session_members` reads
    /// it). Its in-memory notice bookkeeping only forgets what the replica
    /// already shows settled; no row, commit or file is written.
    fn members(&self, input: &SessionInput) -> Result<MembersAnswer, OpError> {
        let (source, _) = held!(self, &input.target, &input.session)?;
        let sheet = members::view(&source, &input.session).map_err(|_| not_found())?;
        Ok(MembersAnswer {
            session: input.session.clone(),
            owner: sheet.owner,
            members: sheet
                .members
                .iter()
                .map(|m| MemberAnswer {
                    actor: m.actor_id.clone(),
                    name: m.name.clone(),
                    role: word(&m.role),
                    reads_trace: m.reads_trace,
                    me: m.me,
                    joining: m.joining,
                })
                .collect(),
            notice: sheet.notice,
        })
    }

    /// The session's drives as its drive chips judge them; where the person
    /// has no control, the ticked ones alone. Judged from the listed
    /// domain's replica alone, so `drives::view` names only the drives that
    /// are ticked, the domain itself, or offered by one of the domain's
    /// agents, and no other held domain's directory says who cannot read
    /// one.
    fn drives(&self, input: &SessionInput) -> Result<DrivesAnswer, OpError> {
        let (source, row) = held!(self, &input.target, &input.session)?;
        if let Some(vm) = drives::view(&source, &input.session, &row, std::slice::from_ref(&source))
        {
            return Ok(DrivesAnswer {
                session: input.session.clone(),
                drives: vm
                    .drives
                    .into_iter()
                    .map(|d| DriveAnswer {
                        name: d.name,
                        ticked: d.ticked,
                        reason: d.reason,
                    })
                    .collect(),
                changeable: true,
                pending: vm.pending,
                refused: vm.refused,
            });
        }
        let rows = source
            .replica
            .query(TICKED, &[Value::from(input.session.as_str())])
            .map_err(|e| unavailable("replica_unreadable", e))?;
        Ok(DrivesAnswer {
            session: input.session.clone(),
            // No drive name is empty: leaving out "" keeps every one.
            drives: other_drives(&rows, "")
                .into_iter()
                .map(|name| DriveAnswer {
                    name,
                    ticked: true,
                    reason: None,
                })
                .collect(),
            changeable: false,
            pending: false,
            refused: None,
        })
    }

    /// The approvals the domain's agents wait for, read without the
    /// decisions ledger `Hq::approvals_waiting` settles (and saves) on the
    /// way: a refusal of a decision made in keeper is keeper's to show.
    fn approvals(&self, input: &ApprovalsInput) -> Result<ApprovalsAnswer, OpError> {
        let source = match &input.session {
            Some(id) => held!(self, &input.target, id)?.0,
            None => source_of!(self.hq, self.server, &input.target)?,
        };
        let waiting = approvals::waiting(
            std::slice::from_ref(&source),
            &Refusals::new(),
            sessions::now_ms(),
        );
        Ok(ApprovalsAnswer {
            approvals: waiting
                .into_iter()
                .filter(|a| a.database == input.target.domain)
                .filter(|a| input.session.as_ref().is_none_or(|id| &a.session_id == id))
                .map(|a| ApprovalAnswer {
                    state: word(&a.state),
                    id: a.id,
                    session: a.session_id,
                    tool: a.tool_name,
                    tier: a.tier,
                    summary: a.summary,
                    created_at_ms: a.created_at_ms,
                    expires_at_ms: a.expires_at_ms,
                    decided_by: a.decided_by,
                    yours: a.can_decide,
                    sentence: a.sentence,
                })
                .collect(),
        })
    }

    /// What the domain's agents used, summed anew at each call from its
    /// replica alone; `usage` judges what is an answer.
    fn usage(&self, input: &UsageInput) -> Result<UsageAnswer, OpError> {
        if !(1..=MAX_USAGE_DAYS).contains(&input.days) {
            return Err(OpError::invalid_argument(
                "/days",
                format!("a sum is of 1 to {MAX_USAGE_DAYS} days"),
            ));
        }
        let source = source_of!(self.hq, self.server, &input.target)?;
        let read = usage::read(&source, input.days).map_err(|why| match why {
            usage::Unread::NotHere => unavailable("not_here", NOT_HERE),
            usage::Unread::Replica(error) => unavailable("replica_unreadable", error),
        })?;
        Ok(used(read))
    }

    fn mention_preview(&self, input: &MentionInput) -> Result<MentionAnswer, OpError> {
        for (pointer, text) in [("/before", &input.before), ("/after", &input.after)] {
            if text.len() > MAX_SEND_BYTES {
                return Err(OpError::invalid_argument(
                    pointer,
                    format!("a draft holds at most {MAX_SEND_BYTES} bytes"),
                ));
            }
        }
        let (source, _) = held!(self, &input.target, &input.session)?;
        let vm = mention::preview(&source, &input.session, &input.before, &input.after);
        Ok(MentionAnswer {
            token: vm.token,
            rows: vm
                .rows
                .into_iter()
                .map(|row| MentionRow {
                    kind: word(&row.kind),
                    key: row.key,
                    label: row.label,
                    detail: row.detail,
                    insert: row.insert,
                })
                .collect(),
            note: vm.note,
        })
    }

    /// The session as it now stands, after a rename or an archive.
    fn changed(&self, target: &DomainTarget, id: &str) -> Result<ChangedAnswer, OpError> {
        let (_, row) = held!(self, target, id)?;
        Ok(ChangedAnswer {
            session: id.to_owned(),
            title: row.title,
            archived: row.archived,
        })
    }

    fn rename(&self, input: &RenameInput) -> Result<ChangedAnswer, OpError> {
        let title = title("/title", &input.title)?;
        held!(self, &input.target, &input.session)?;
        self.hq
            .rename_session(&Self::key(&input.target, &input.session), title)
            .map_err(refused("rename_refused"))?;
        self.changed(&input.target, &input.session)
    }

    fn archive(&self, input: &ArchiveInput) -> Result<ChangedAnswer, OpError> {
        held!(self, &input.target, &input.session)?;
        self.hq
            .set_archived(&Self::key(&input.target, &input.session), input.archived)
            .map_err(refused("archive_refused"))?;
        self.changed(&input.target, &input.session)
    }

    /// A model, effort or reset through the pickers' own path; a tool switch
    /// through the session's tool switches. Switching a tool on is refused
    /// to a wire caller by the catalogue's `wire_refuse`, before this runs.
    fn settings(&self, input: &SettingsInput) -> Result<SettingsAnswer, OpError> {
        held!(self, &input.target, &input.session)?;
        let key = Self::key(&input.target, &input.session);
        let change = match &input.change {
            SettingsChange::Model { model } => AgentSettingsChange::Model {
                model: model.clone(),
            },
            SettingsChange::Effort { effort: raw } => AgentSettingsChange::Effort {
                effort: effort("/change/effort", raw)?,
            },
            SettingsChange::Reset => AgentSettingsChange::Reset,
            SettingsChange::Tool { name, on } => {
                self.hq
                    .set_session_tool(&key, name, *on)
                    .map_err(refused("settings_refused"))?;
                return Ok(SettingsAnswer {
                    session: input.session.clone(),
                    model: None,
                    effort: None,
                    note: None,
                });
            }
        };
        let changed = self
            .hq
            .change_session_settings(&key, change)
            .map_err(refused("settings_refused"))?;
        Ok(SettingsAnswer {
            session: input.session.clone(),
            model: changed.pick.model,
            effort: changed.pick.effort.map(|e| e.as_str().to_owned()),
            note: changed.note,
        })
    }

    /// A new session with one of the domain's agents: the composer's own
    /// path, with the model and effort asked for (what the agent still
    /// offers of them is written) and no note in front of the person.
    fn new_session(&self, input: &NewInput) -> Result<NewAnswer, OpError> {
        body(&input.body)?;
        let title = input
            .title
            .as_deref()
            .map(|raw| title("/title", raw))
            .transpose()?;
        let pick = match (&input.model, &input.effort) {
            (None, None) => None,
            (model, raw) => Some(AgentSettingsPick {
                model: model.clone(),
                effort: raw
                    .as_deref()
                    .map(|raw| effort("/effort", raw))
                    .transpose()?,
            }),
        };
        let target = &input.target;
        domain_held(&self.hq, &self.server, target)?;
        let offered = sessions::choices(&self.hq.sources(), &HashMap::new())
            .into_iter()
            .any(|choice| {
                choice.agent_actor == input.agent
                    && choice.databases.iter().any(|d| d == &target.domain)
            });
        if !offered {
            return Err(OpError::invalid_argument(
                "/agent",
                "not one of this domain's agents",
            ));
        }
        let key = self
            .hq
            .new_session(
                &target.domain,
                &input.agent,
                &input.body,
                pick.as_ref(),
                None,
            )
            .map_err(refused("new_refused"))?;
        // The session exists and its first message is written: a refused
        // title is said beside its id, never as a refusal of the call, which
        // a caller would retry into a second session.
        let title_refused = title.and_then(|title| {
            self.hq
                .rename_session(&key, title)
                .err()
                .map(|e| e.to_string())
        });
        Ok(NewAnswer {
            session: key.session_id,
            sent: true,
            title_refused,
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
pub(crate) async fn blocking<S, T, F>(module: &Arc<S>, f: F) -> Result<Value, OpError>
where
    S: Send + Sync + 'static,
    T: serde::Serialize + Send + 'static,
    F: FnOnce(&S) -> Result<T, OpError> + Send + 'static,
{
    let module = Arc::clone(module);
    let answer = tokio::task::spawn_blocking(move || f(&module))
        .await
        .map_err(|e| unavailable("internal", e))??;
    serde_json::to_value(answer).map_err(|e| unavailable("internal", e))
}

/// Bind read `id` to `f` over `module`, run off the async workers.
pub(crate) fn bind_read<S, I, T>(
    bindings: &mut Bindings,
    id: &'static str,
    module: &Arc<S>,
    f: fn(&S, &I) -> Result<T, OpError>,
) where
    S: Send + Sync + 'static,
    I: serde::de::DeserializeOwned + Send + 'static,
    T: serde::Serialize + Send + 'static,
{
    let module = Arc::clone(module);
    bindings.read(id, move |_: CallContext<Read>, input: I| {
        let module = Arc::clone(&module);
        async move { blocking(&module, move |m| f(m, &input)).await }
    });
}

/// Bind write `id` to `f` over `module`, run off the async workers.
pub(crate) fn bind_write<S, I, T>(
    bindings: &mut Bindings,
    id: &'static str,
    module: &Arc<S>,
    f: fn(&S, &I) -> Result<T, OpError>,
) where
    S: Send + Sync + 'static,
    I: serde::de::DeserializeOwned + Send + 'static,
    T: serde::Serialize + Send + 'static,
{
    let module = Arc::clone(module);
    bindings.write(id, move |_: CallContext<Write>, input: I| {
        let module = Arc::clone(&module);
        async move { blocking(&module, move |m| f(m, &input)).await }
    });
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
        let m = &self.0;
        bind_read(bindings, "sessions.members", m, Sessions::members);
        bind_read(bindings, "sessions.drives", m, Sessions::drives);
        bind_read(bindings, "sessions.approvals", m, Sessions::approvals);
        bind_read(
            bindings,
            "sessions.mention_preview",
            m,
            Sessions::mention_preview,
        );
        bind_read(bindings, "sessions.usage", m, Sessions::usage);
        bind_write(bindings, "sessions.rename", m, Sessions::rename);
        bind_write(bindings, "sessions.archive", m, Sessions::archive);
        bind_write(bindings, "sessions.settings", m, Sessions::settings);
        bind_write(bindings, "sessions.new", m, Sessions::new_session);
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
