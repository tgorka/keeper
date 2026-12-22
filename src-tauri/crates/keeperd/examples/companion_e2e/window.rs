//! keeper's window, standing in: the program `keeperd` starts for it, with one
//! end of its socket pair. It attaches with the window's own `ShellChannel`,
//! draws nothing, and asks for the run what the run asks it to, one question
//! a connection, over a socket in the sandbox.

use std::os::fd::AsFd as _;
use std::sync::Arc;

use keeper_daemon::attach::{AttachReport, RelayHost, ShellChannel};
use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, ErrorCode, OpError, Reply};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::{UnixListener, UnixStream};

/// Where the run asks: a socket path, in keeperd's environment and so in the
/// window's.
pub const SOCKET: &str = "KEEPER_E2E_WINDOW";

/// It hosts no module of keeper's and shows nothing.
struct Bare;

fn not_here() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        "window_closed",
        "nothing is hosted here",
    )
}

impl RelayHost for Bare {
    fn relayed_call(&self, _: Relayed, _: String, _: Value) -> BoxFuture<'static, Reply> {
        Box::pin(async { Err(not_here()) })
    }
    fn relayed_watch(&self, _: Relayed, _: String, _: Value) -> BoxStream<'static, Reply> {
        keeper_runtime_api::stream_error(not_here())
    }
    fn open_window(&self, _: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(async { Ok(()) })
    }
}

/// Attach over the pair on standard input, and answer until keeperd hangs up.
pub fn run() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime");
    runtime.block_on(async {
        let pair = std::io::stdin()
            .as_fd()
            .try_clone_to_owned()
            .expect("keeperd's end");
        let pair = std::os::unix::net::UnixStream::from(pair);
        pair.set_nonblocking(true).expect("a socket");
        let pair = UnixStream::from_std(pair).expect("a socket");
        let digest = keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest;
        let channel = ShellChannel::connect(pair, &digest, AttachReport::default(), Arc::new(Bare));
        let channel = Arc::new(channel.await.expect("attached"));
        let socket = std::env::var_os(SOCKET).expect("where the run asks");
        let listener = UnixListener::bind(socket).expect("a socket");
        loop {
            tokio::select! {
                () = channel.closed() => return,
                asked = listener.accept() => {
                    if let Ok((stream, _)) = asked {
                        tokio::spawn(answer(stream, Arc::clone(&channel)));
                    }
                }
            }
        }
    });
}

async fn answer(stream: UnixStream, channel: Arc<ShellChannel>) {
    let (read, mut write) = stream.into_split();
    let mut line = String::new();
    if BufReader::new(read).read_line(&mut line).await.unwrap_or(0) == 0 {
        return;
    }
    let asked: Value = serde_json::from_str(&line).expect("a question");
    let operation = asked["operation"].as_str().unwrap_or_default();
    let said = match channel.call(operation, asked["input"].clone()).await {
        Ok(output) => json!({ "output": output }),
        Err(error) => json!({"error": {
            "code": error.code.as_str(), "reason": error.reason, "message": error.detail,
        }}),
    };
    let _ = write.write_all(format!("{said}\n").as_bytes()).await;
}
