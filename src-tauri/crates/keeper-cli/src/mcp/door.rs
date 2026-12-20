//! The door's one connection to keeper's socket (MA/AD-8). Every call and
//! every `describe` is sent with `door: mcp`; the dispatcher decides what
//! the door may do, and this side relays its answer. One connection carries
//! every call; a connection that ended is replaced at the next call. With
//! nothing listening every call is one tool error (SR-7).

use std::path::PathBuf;
use std::sync::Arc;

use keeper_wire_api::client::{CallOptions, Client, ClientError};
use keeper_wire_api::{
    sentence, Code, Describe, Detail, Door as WireDoor, OperationEntry, WireError,
};
use serde_json::Value;
use tokio::sync::Mutex;

/// The sentence every call answers while keeper does not listen (SR-7).
pub const NOT_RUNNING: &str = "keeper is not running with its wire on";

/// The name the door gives in its `hello` (for keeper's log only).
const CLIENT_NAME: &str = "keeper-cli mcp";

/// A tool error: keeper's code and its fixed sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolError {
    pub code: &'static str,
    pub message: String,
}

impl ToolError {
    #[must_use]
    pub fn new(code: Code, message: impl Into<String>) -> Self {
        Self {
            code: code.as_str(),
            message: message.into(),
        }
    }

    /// keeper's fixed sentence for `code`.
    #[must_use]
    pub fn fixed(code: Code) -> Self {
        Self::new(code, sentence(code, ""))
    }

    /// The one text line a client shows.
    #[must_use]
    pub fn text(&self) -> String {
        format!("{}: {}", self.code, self.message)
    }
}

impl From<WireError> for ToolError {
    fn from(error: WireError) -> Self {
        Self::new(error.code, error.message)
    }
}

fn unreachable(error: &ClientError) -> ToolError {
    match error {
        ClientError::Place(_) | ClientError::Connect(_) => {
            ToolError::new(Code::Unavailable, NOT_RUNNING)
        }
        ClientError::Foreign { .. } => ToolError::new(
            Code::Refused,
            "the socket belongs to another user; keeper-cli mcp does not use it",
        ),
        ClientError::Refused(error) => ToolError::from(error.clone()),
        ClientError::Version { .. } => ToolError::new(Code::Unavailable, error.to_string()),
        ClientError::Protocol(_) => ToolError::new(
            Code::Unavailable,
            "keeper's socket did not answer as keeper.wire.v1",
        ),
    }
}

/// The door's side of the socket.
pub struct Door {
    data_dir: PathBuf,
    connection: Mutex<Option<Arc<Client>>>,
}

impl Door {
    #[must_use]
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            data_dir,
            connection: Mutex::new(None),
        }
    }

    /// The live connection, made now when there is none or it ended.
    async fn client(&self) -> Result<Arc<Client>, ToolError> {
        let mut connection = self.connection.lock().await;
        if let Some(client) = connection.as_ref().filter(|c| !c.is_closed()) {
            return Ok(Arc::clone(client));
        }
        *connection = None;
        let client = Arc::new(
            Client::connect(&self.data_dir, CLIENT_NAME)
                .await
                .map_err(|e| unreachable(&e))?,
        );
        *connection = Some(Arc::clone(&client));
        Ok(client)
    }

    /// Run `operation` through the door. A stream is answered `NOT_FOUND`,
    /// the answer an unknown id gets: the door offers no stream.
    pub async fn call(
        &self,
        operation: &str,
        input: Value,
        detail: Detail,
    ) -> Result<Value, ToolError> {
        let client = self.client().await?;
        let options = CallOptions {
            door: Some(WireDoor::Mcp),
            detail: Some(detail),
            ..CallOptions::default()
        };
        let mut answer = client
            .call(operation, input, options)
            .await
            .map_err(|error| {
                // The envelope answers a `call` of a stream with its frame's
                // `/type`; to the door that id is not an operation.
                if error.code == Code::InvalidArgument && error.field.as_deref() == Some("/type") {
                    ToolError::fixed(Code::NotFound)
                } else {
                    ToolError::from(error)
                }
            })?;
        // Generic app discovery also carries operation IDs. Filter before MCP pagination.
        if operation == "app.capabilities" {
            let operations = answer
                .get_mut("operations")
                .and_then(Value::as_array_mut)
                .ok_or_else(|| ToolError::fixed(Code::Unavailable))?;
            operations.retain(|op| op["id"].as_str().is_some_and(|id| !super::context_only(id)));
        }
        Ok(answer)
    }

    /// The catalogue this door may reach, one line each (no schemas).
    pub async fn operations(&self) -> Result<Vec<OperationEntry>, ToolError> {
        let client = self.client().await?;
        let described = client
            .describe(Describe {
                detail: Some(Detail::Concise),
                door: Some(WireDoor::Mcp),
                ..Describe::default()
            })
            .await?;
        Ok(described.operations)
    }

    /// One operation, with its schemas under `Detail::Full`; `None` when
    /// the door cannot reach it or it is a stream.
    pub async fn operation(
        &self,
        id: &str,
        detail: Detail,
    ) -> Result<Option<OperationEntry>, ToolError> {
        let client = self.client().await?;
        let described = client
            .describe(Describe {
                operation: Some(id.to_owned()),
                detail: Some(detail),
                door: Some(WireDoor::Mcp),
                ..Describe::default()
            })
            .await?;
        Ok(described
            .operations
            .into_iter()
            .find(|entry| entry.id == id && entry.kind != "stream"))
    }
}
