//! T3's `/mcp` on this device (AA/AD-11, D-124): the one door of T3's that
//! lists the conversations of the machines the person linked in T3. keeper
//! asks the T3 of this device alone; that T3 asks the others over its own
//! links.
//!
//! It is asked with a credential of its own ([`crate::list_credential`]), whose
//! one scope is reading. Such a client may call every tool of T3's that reads,
//! a conversation's text among them, so what keeper calls is a **closed list of
//! three** ([`Tool`]): none of them answers a text, and nothing else in keeper
//! can name a tool.
//!
//! One JSON-RPC request is one `POST`, on a connection checked as every other
//! ([`crate::peer`]), with no redirect and no proxy. What T3 refuses with is a
//! sentence and is read by nobody: why a machine's list does not come is asked
//! of the socket, which has a word for it ([`T3Server::linked_threads_of`]).

use hyper::body::Bytes;
use hyper::header::{HeaderName, ACCEPT, CONTENT_TYPE};
use keeper_ports::companion::{CompanionError, LinkedThreads, ServerLink};
use serde_json::{json, Value};

use crate::credential::{Credential, Token};
use crate::discover::{Base, Found};
use crate::http::{self, Answer};
use crate::{decode, limits, T3Server};

/// The version of the protocol keeper speaks there.
const PROTOCOL_VERSION: &str = "2025-06-18";
const SESSION: HeaderName = HeaderName::from_static("mcp-session-id");
const VERSION: HeaderName = HeaderName::from_static("mcp-protocol-version");
/// The longest session id keeper sends back.
const SESSION_MAX: usize = 512;

/// The statuses of a conversation in which something goes on, for a list of
/// those alone: one that waits for the person runs.
const LIVE: [&str; 5] = ["queued", "preparing", "starting", "running", "waiting"];
/// Rows asked for in one page; T3 ends one at 30,000 bytes whatever is asked.
const PAGE: u32 = 100;

/// The tools keeper calls, and no other. None answers a conversation's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tool {
    /// The machines linked, and whether each answers.
    Links,
    /// The conversations of one of them.
    Threads,
    /// Its projects.
    Projects,
}

impl Tool {
    #[cfg(test)]
    pub const ALL: [Self; 3] = [Self::Links, Self::Threads, Self::Projects];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Links => "t3_environment_links",
            Self::Threads => "t3_thread_list",
            Self::Projects => "t3_project_list",
        }
    }
}

/// What a tool answered.
#[derive(Debug)]
enum Reply {
    Value(Value),
    /// The tool refused, in words of its own.
    Refused,
}

/// A session of `/mcp`, and what it is of: another server or another credential
/// has none of it.
#[derive(Clone)]
pub(crate) struct Session {
    base: Base,
    credential: String,
    id: String,
}

/// The JSON-RPC answer matching `expected_id` in `answer`: JSON, or one of the
/// events of an event stream.
fn answered(answer: &Answer, expected_id: u64) -> Result<Value, CompanionError> {
    let ours = |text: &str| {
        serde_json::from_str::<Value>(text)
            .ok()
            .filter(|value| value.get("id").and_then(Value::as_u64) == Some(expected_id))
    };
    let text = std::str::from_utf8(&answer.body).map_err(|_| CompanionError::Protocol)?;
    let streams = answer
        .headers
        .get(CONTENT_TYPE)
        .and_then(|kind| kind.to_str().ok())
        .is_some_and(|kind| kind.contains("text/event-stream"));
    if !streams {
        return ours(text).ok_or(CompanionError::Protocol);
    }
    let lines: Vec<&str> = text.lines().collect();
    lines
        .split(|line| line.is_empty())
        .find_map(|event| {
            let data: Vec<&str> = event
                .iter()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|data| data.strip_prefix(' ').unwrap_or(data))
                .collect();
            ours(&data.join("\n"))
        })
        .ok_or(CompanionError::Protocol)
}

/// What the tool answered, out of the JSON-RPC `body`.
fn reply(body: &Value) -> Result<Reply, CompanionError> {
    let result = body
        .get("result")
        .filter(|result| result.is_object())
        .ok_or(CompanionError::Protocol)?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Ok(Reply::Refused);
    }
    if let Some(value) = result
        .get("structuredContent")
        .filter(|value| value.is_object())
    {
        return Ok(Reply::Value(value.clone()));
    }
    let text: String = result
        .get("content")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("text").and_then(Value::as_str))
        .collect();
    serde_json::from_str::<Value>(&text)
        .ok()
        .filter(Value::is_object)
        .map(Reply::Value)
        .ok_or(CompanionError::Protocol)
}

impl T3Server {
    fn mcp_session(&self, found: &Found, credential: &Credential) -> Option<String> {
        let kept = self.inner().mcp();
        let session = kept.as_ref()?;
        (session.base == found.base && session.credential == credential.session_id)
            .then(|| session.id.clone())
    }

    /// One `POST` to `/mcp`. A 401 means that the credential was taken back:
    /// one whose time is up is not sent.
    async fn mcp_post(
        &self,
        found: &Found,
        token: &Token,
        session: Option<&str>,
        body: &Value,
    ) -> Result<Answer, CompanionError> {
        let url = found.base.url(&["mcp"], None);
        let mut headers = vec![
            (ACCEPT, "application/json, text/event-stream"),
            (CONTENT_TYPE, "application/json"),
        ];
        if let Some(session) = session {
            headers.push((SESSION, session));
            headers.push((VERSION, PROTOCOL_VERSION));
        }
        let answer = http::post(
            self.inner(),
            &url,
            Some(token),
            &headers,
            Bytes::from(body.to_string()),
            self.inner().timing.mcp,
            limits::SMALL_BODY,
        )
        .await?;
        if answer.status == 401 {
            return Err(CompanionError::Revoked);
        }
        Ok(answer)
    }

    /// A new session of `/mcp`, kept for the calls after it.
    pub(crate) async fn mcp_initialize(
        &self,
        found: &Found,
        credential: &Credential,
    ) -> Result<String, CompanionError> {
        let req_id = self.inner().next_mcp_id();
        let hello = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "initialize",
            "params": {
                "protocolVersion": PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "keeper", "version": env!("CARGO_PKG_VERSION") },
            },
        });
        let answer = self
            .mcp_post(found, &credential.token, None, &hello)
            .await?
            .checked()?;
        reply_of_initialize(&answer, req_id)?;
        let id = answer
            .headers
            .get(&SESSION)
            .and_then(|id| id.to_str().ok())
            .filter(|id| !id.is_empty() && id.len() <= SESSION_MAX)
            .ok_or(CompanionError::Protocol)?
            .to_owned();
        let ready = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        self.mcp_post(found, &credential.token, Some(&id), &ready)
            .await?
            .checked()?;
        *self.inner().mcp() = Some(Session {
            base: found.base,
            credential: credential.session_id.clone(),
            id: id.clone(),
        });
        Ok(id)
    }

    async fn mcp_call(
        &self,
        found: &Found,
        credential: &Credential,
        tool: Tool,
        arguments: &Value,
    ) -> Result<Reply, CompanionError> {
        let had = self.mcp_session(found, credential);
        let kept = had.is_some();
        let mut session = match had {
            Some(session) => session,
            None => self.mcp_initialize(found, credential).await?,
        };
        let mut req_id = self.inner().next_mcp_id();
        let call = json!({
            "jsonrpc": "2.0",
            "id": req_id,
            "method": "tools/call",
            "params": { "name": tool.name(), "arguments": arguments },
        });
        let mut answer = self
            .mcp_post(found, &credential.token, Some(&session), &call)
            .await?;
        // T3 keeps its sessions in memory: after a restart it knows none.
        if answer.status == 404 && kept {
            session = self.mcp_initialize(found, credential).await?;
            req_id = self.inner().next_mcp_id();
            let retry = json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "method": "tools/call",
                "params": { "name": tool.name(), "arguments": arguments },
            });
            answer = self
                .mcp_post(found, &credential.token, Some(&session), &retry)
                .await?;
        }
        reply(&answered(&answer.checked()?, req_id)?)
    }

    /// Call `tool` with the list's credential.
    async fn tool(&self, tool: Tool, arguments: &Value) -> Result<Reply, CompanionError> {
        let (found, credential) = self.list_connected().await?;
        let answer = self.mcp_call(&found, &credential, tool, arguments).await;
        self.list_answered(&found, &credential.session_id, answer)
            .await
    }

    /// `links`: the machines linked in the T3 of this device. None of their
    /// addresses, and nothing T3 says of an error, leaves here.
    pub(crate) async fn linked_machines(&self) -> Result<Vec<ServerLink>, CompanionError> {
        match self.tool(Tool::Links, &json!({})).await? {
            Reply::Value(value) => decode::links(&value, &self.last_environment()),
            Reply::Refused => Err(CompanionError::Protocol),
        }
    }

    /// `linked_threads`: one machine's conversations, `live` alone or all but the
    /// settled. When the tool refuses, the socket's own word says why.
    pub(crate) async fn linked_threads_of(
        &self,
        environment_id: &str,
        live: bool,
    ) -> Result<LinkedThreads, CompanionError> {
        if !crate::discover::plain_id(environment_id) {
            return Err(CompanionError::LinkNotPaired);
        }
        if let Some(list) = self.linked_list(environment_id, live).await? {
            return Ok(list);
        }
        match self.link_answers(environment_id).await {
            // It answers over its link, and does not give the list.
            Ok(()) | Err(CompanionError::Refused(_)) => Err(CompanionError::LinkTooOld),
            Err(why) => Err(why),
        }
    }

    /// `None` once the tool refused.
    async fn linked_list(
        &self,
        environment_id: &str,
        live: bool,
    ) -> Result<Option<LinkedThreads>, CompanionError> {
        let mut arguments = json!({
            "environmentId": environment_id,
            "allProjects": true,
            "includeSubagents": live,
            "limit": PAGE,
        });
        if live {
            arguments["statuses"] = json!(LIVE);
        } else {
            arguments["settled"] = json!(false);
        }
        let mut list = LinkedThreads {
            complete: true,
            ..LinkedThreads::default()
        };
        for page in 1.. {
            let Reply::Value(value) = self.tool(Tool::Threads, &arguments).await? else {
                return Ok(None);
            };
            let (rows, next) = decode::linked_threads(&value)?;
            list.threads.extend(rows);
            let Some(next) = next else {
                break;
            };
            if page >= limits::LINKED_PAGES || list.threads.len() >= limits::LINKED_ROWS {
                list.complete = false;
                break;
            }
            arguments["cursor"] = json!(next);
        }
        if list.threads.len() > limits::LINKED_ROWS {
            list.threads.truncate(limits::LINKED_ROWS);
            list.complete = false;
        }
        if live {
            return Ok(Some(list));
        }
        let mut arguments = json!({ "environmentId": environment_id, "limit": PAGE });
        for page in 1.. {
            let Reply::Value(value) = self.tool(Tool::Projects, &arguments).await? else {
                return Ok(None);
            };
            let (projects, next) = decode::linked_projects(&value)?;
            list.projects.extend(projects);
            // A project past the last page shows without its title.
            let Some(next) = next.filter(|_| page < limits::LINKED_PAGES) else {
                break;
            };
            arguments["cursor"] = json!(next);
        }
        Ok(Some(list))
    }

    /// Whether a machine answers over its link now, asked over the socket of this
    /// device's T3 with keeper's first credential.
    pub(crate) async fn link_answers(&self, environment_id: &str) -> Result<(), CompanionError> {
        let mut socket = self.open().await?;
        socket
            .probe_linked_peer(environment_id, self.inner().timing.check)
            .await
    }

    /// `other_machines`: how many machines are linked, by their names alone, which
    /// keeper's first credential may read.
    pub(crate) async fn linked_names(&self) -> Result<u32, CompanionError> {
        let names = self.call("peerLinks.names", json!({})).await?;
        let links = names
            .get("links")
            .and_then(Value::as_array)
            .ok_or(CompanionError::Protocol)?;
        Ok(u32::try_from(links.len()).unwrap_or(u32::MAX))
    }
}

/// `initialize` was answered for `expected_id`, and not with an error.
fn reply_of_initialize(answer: &Answer, expected_id: u64) -> Result<(), CompanionError> {
    answered(answer, expected_id)?
        .get("result")
        .filter(|result| result.is_object())
        .map(drop)
        .ok_or(CompanionError::Protocol)
}
