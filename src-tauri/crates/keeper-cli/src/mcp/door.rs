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

/// The sentence for a listener that has no window to open (`keeper-cli
/// serve`).
pub const NO_WINDOW: &str = "this keeper has no window to open";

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

    /// Bring keeper's window forward at `link`, or start it there: the
    /// launcher frame (KD/AD-17), which is no operation and carries no door.
    /// It opens whatever it is given, so the caller builds `link` itself from
    /// what the door may read. What the listener says of the window is
    /// dropped.
    pub async fn open_window(&self, link: String) -> Result<(), ToolError> {
        let client = self.client().await?;
        match client.open_window(Some(link)).await {
            Ok(_) => Ok(()),
            // A listener with no launcher does not know the frame.
            Err(error)
                if error.code == Code::InvalidArgument
                    && error.field.as_deref() == Some("/type") =>
            {
                Err(ToolError::new(Code::Unavailable, NO_WINDOW))
            }
            Err(error) => Err(error.into()),
        }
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::future::Future;
    use std::os::unix::fs::PermissionsExt as _;
    use std::pin::Pin;
    use std::sync::Mutex as StdMutex;

    use keeper_runtime_api::{Door as RtDoor, ErrorCode, Kind, OpError, Reply};
    use keeper_wire::{Dispatch, Hooks, Launcher, Limits, Server, Stream};
    use keeper_wire_api::DataLock;
    use serde_json::json;

    use super::*;

    const LINK: &str = "keeper://view/journey";

    struct Window {
        asked: StdMutex<Vec<Option<String>>>,
        answer: Reply,
    }

    impl Launcher for Window {
        fn app_version(&self) -> String {
            "0.0.0-window".into()
        }
        fn open_window(
            &self,
            link: Option<String>,
        ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'static>> {
            self.asked.lock().unwrap().push(link);
            Box::pin(std::future::ready(self.answer.clone()))
        }
    }

    /// A keeper that offers nothing, as a listener with no window.
    struct Nothing;

    impl Dispatch for Nothing {
        fn app_version(&self) -> String {
            "0.0.0-nothing".into()
        }
        fn catalogue_digest(&self) -> String {
            String::new()
        }
        fn kind(&self, _: RtDoor, _: &str) -> Option<Kind> {
            None
        }
        fn call(
            &self,
            _: RtDoor,
            _: &str,
            _: &str,
            _: Value,
        ) -> Pin<Box<dyn Future<Output = Reply> + Send + 'static>> {
            unreachable!("no operation is offered")
        }
        fn watch(&self, _: RtDoor, _: &str, _: Value) -> Stream {
            unreachable!("no operation is offered")
        }
        fn describe(&self, _: RtDoor, _: Detail) -> Vec<OperationEntry> {
            Vec::new()
        }
    }

    fn state() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// The answer of [`Door::open_window`] against a listener whose window
    /// answers `answer`, and the links it was asked for.
    async fn opened(answer: Reply) -> (Result<(), ToolError>, Vec<Option<String>>) {
        let dir = state();
        let window = Arc::new(Window {
            asked: StdMutex::new(Vec::new()),
            answer,
        });
        let lock = Arc::new(DataLock::acquire(dir.path(), "door test").unwrap());
        let launcher: Arc<dyn Launcher> = window.clone();
        let server =
            Server::start_daemon(lock, launcher, None, Limits::default(), Hooks::default())
                .unwrap();
        let answered = Door::new(dir.path().to_owned())
            .open_window(LINK.to_owned())
            .await;
        server.stop().await;
        let asked = window.asked.lock().unwrap().clone();
        (answered, asked)
    }

    /// The window is asked once with the link, and nothing it says returns.
    #[tokio::test]
    async fn open_window_asks_with_the_link_and_says_only_that_it_opened() {
        let (answered, asked) = opened(Ok(json!({"window": "focused"}))).await;
        assert_eq!(answered, Ok(()));
        assert_eq!(asked, [Some(LINK.to_owned())]);
        let refused = OpError::new(ErrorCode::Unavailable, "window_unstarted", "");
        let (answered, _) = opened(Err(refused)).await;
        assert_eq!(answered.unwrap_err().code, "UNAVAILABLE");
    }

    /// A listener with no window (`keeper-cli serve`) says so, not that the
    /// frame was wrong.
    #[tokio::test]
    async fn open_window_where_there_is_no_window_says_so() {
        let dir = state();
        let lock = Arc::new(DataLock::acquire(dir.path(), "door test").unwrap());
        let server =
            Server::start(lock, Arc::new(Nothing), Limits::default(), Hooks::default()).unwrap();
        let answered = Door::new(dir.path().to_owned())
            .open_window(LINK.to_owned())
            .await;
        server.stop().await;
        assert_eq!(answered, Err(ToolError::new(Code::Unavailable, NO_WINDOW)));
    }

    /// Nothing listening is the sentence every call gives.
    #[tokio::test]
    async fn open_window_with_no_keeper_says_it_is_not_running() {
        let dir = state();
        let answered = Door::new(dir.path().to_owned())
            .open_window(LINK.to_owned())
            .await;
        assert_eq!(
            answered,
            Err(ToolError::new(Code::Unavailable, NOT_RUNNING))
        );
    }
}
