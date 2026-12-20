//! The host's two pumps (KD/AD-6): the browser's messages to keeper's
//! socket, and keeper's lines back.
//!
//! - Browser → keeper: a 32-bit length in native byte order, then that many
//!   bytes of JSON. A length over the envelope's line limit, or a body that
//!   is not one JSON object, ends the conversation with one `close`. A
//!   `call`, `watch` or `describe` is forwarded with `"door":"web"` set
//!   (whatever it said); a `cancel` as it came; any other type — `hello`,
//!   `open_window`, one the envelope does not know — is answered here with
//!   `INVALID_ARGUMENT` on `/type` and goes no further.
//! - keeper → browser: each line, without its `\n`, as one message; a line
//!   longer than [`PART_LIMIT`] as numbered `part` messages the extension
//!   joins. One task owns stdout, so the parts of one line never interleave
//!   with anything.

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;

use keeper_wire_api::browser::{origin, PART_LIMIT};
use keeper_wire_api::client::{RawLink, RawReader, RawWriter};
use keeper_wire_api::{line, Close, Code, ServerFrame, WireError, MAX_LINE_BYTES, WIRE_V1};
use serde_json::{json, Value};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

use crate::{EXIT_FAILURE, EXIT_OK, EXIT_ORIGIN};

/// The app's data directory's name under the platform's data directory
/// (keeper-core's `container::DATA_DIR_NAME`, as keeper-cli names it).
const APP_DATA_DIR: &str = "dev.tgorka.keeper";
/// The name this host gives in its `hello` (for keeper's log).
const CLIENT_NAME: &str = "keeper-web-host";
/// Room a part's own fields take besides its `data`.
const PART_FIELDS: usize = 512;
/// How long the queued messages may take to reach the browser at the end.
const DRAIN: Duration = Duration::from_secs(5);
/// keeper's lines waiting for stdout: past this many the socket is not read,
/// so a browser that stops reading holds keeper back (its stream bounds and
/// 10 s write limit apply), never this host's memory.
const QUEUE: usize = 64;

pub(crate) fn run() -> u8 {
    // The origin first: nothing is dialled for another caller.
    let expected = origin();
    let given = std::env::args_os().nth(1);
    if given.as_deref() != Some(OsStr::new(&expected)) {
        tracing::error!(
            origin = ?given,
            "keeper-web-host answers keeper's extension only; refused"
        );
        return EXIT_ORIGIN;
    }
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(error) => {
            tracing::error!(%error, "keeper-web-host's runtime did not start");
            return EXIT_FAILURE;
        }
    };
    let data_dir = dirs::data_dir().map(|base| base.join(APP_DATA_DIR));
    let code = runtime.block_on(serve(data_dir));
    // A read of stdin may still be waiting on its blocking thread: leave it.
    runtime.shutdown_background();
    code
}

/// What a message from the browser becomes.
#[derive(Debug, PartialEq, Eq)]
enum Translated {
    /// A line for keeper's socket, its `\n` included.
    Line(Vec<u8>),
    /// The host's own answer for the browser; the conversation goes on.
    Answer(Vec<u8>),
    /// The host's last message for the browser; the conversation ends.
    Close(Vec<u8>),
}

/// A `close` frame for the browser, with keeper's sentence for `error`.
fn close_message(error: WireError) -> Vec<u8> {
    let mut bytes = line(&ServerFrame::Close(Close {
        error,
        wire: vec![WIRE_V1.to_owned()],
    }));
    bytes.pop();
    bytes
}

/// One browser message (its JSON body), as the Web door's frame.
fn translate(body: &[u8]) -> Translated {
    let framing = |field: &str| {
        Translated::Close(close_message(
            WireError::fixed(Code::InvalidArgument, "framing").with_field(field),
        ))
    };
    let Ok(Value::Object(mut frame)) = serde_json::from_slice::<Value>(body) else {
        return framing("/");
    };
    match frame.get("type").and_then(Value::as_str) {
        Some("call" | "watch" | "describe") => {
            frame.insert("door".to_owned(), Value::from("web"));
        }
        Some("cancel") => {}
        // `hello` is the host's own, `open_window` is the launcher's
        // (Decision (f)), and the envelope knows no other type.
        _ => {
            let mut reply = json!({
                "type": "reply",
                "error": WireError::fixed(Code::InvalidArgument, "framing").with_field("/type"),
            });
            if let (Some(call_id), Some(object)) = (
                frame.get("call_id").and_then(Value::as_str),
                reply.as_object_mut(),
            ) {
                object.insert("call_id".to_owned(), Value::from(call_id));
            }
            return Translated::Answer(serde_json::to_vec(&reply).unwrap_or_default());
        }
    }
    let mut bytes = match serde_json::to_vec(&Value::Object(frame)) {
        Ok(bytes) => bytes,
        Err(_) => return framing("/"),
    };
    bytes.push(b'\n');
    if bytes.len() > MAX_LINE_BYTES {
        return Translated::Close(close_message(WireError::fixed(
            Code::ResourceExhausted,
            "line_too_long",
        )));
    }
    Translated::Line(bytes)
}

/// The length of `text` as a JSON string, its quotes included.
fn escaped_len(text: &str) -> usize {
    serde_json::to_string(text).map_or(usize::MAX, |escaped| escaped.len())
}

/// `text` cut on character boundaries into slices whose JSON string fits a
/// part beside its fields: at most `(PART_LIMIT - 512) / 2` bytes each (JSON
/// escaping at most doubles a `"` or a `\`), smaller where escaping would
/// take more.
fn slices(text: &str) -> Vec<&str> {
    let room = PART_LIMIT - PART_FIELDS;
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(room / 2);
        loop {
            while end > 0 && !rest.is_char_boundary(end) {
                end -= 1;
            }
            if end == 0 {
                // One character always fits: take it whole.
                end = rest.chars().next().map_or(rest.len(), char::len_utf8);
                break;
            }
            if escaped_len(&rest[..end]) <= room {
                break;
            }
            end /= 2;
        }
        let (head, tail) = rest.split_at(end);
        out.push(head);
        rest = tail;
    }
    out
}

/// keeper's line (without its `\n`) as the browser's messages: the line
/// itself when it fits [`PART_LIMIT`], else its parts numbered under `id`.
fn messages(line: Vec<u8>, id: u64) -> Vec<Vec<u8>> {
    if line.len() <= PART_LIMIT {
        return vec![line];
    }
    let text = String::from_utf8_lossy(&line);
    let slices = slices(&text);
    let count = slices.len();
    slices
        .into_iter()
        .enumerate()
        .map(|(index, data)| {
            serde_json::to_vec(&json!({
                "type": "part",
                "id": id,
                "index": index,
                "count": count,
                "data": data,
            }))
            .unwrap_or_default()
        })
        .collect()
}

/// Write one native message: its length in native byte order, then it.
async fn write_message<W: AsyncWrite + Unpin>(out: &mut W, body: &[u8]) -> std::io::Result<()> {
    let length = u32::try_from(body.len()).map_err(std::io::Error::other)?;
    out.write_all(&length.to_ne_bytes()).await?;
    out.write_all(body).await?;
    out.flush().await
}

/// The one owner of stdout: each queued line, as its messages, in order.
async fn write_out<W: AsyncWrite + Unpin>(mut out: W, mut rx: mpsc::Receiver<Vec<u8>>) {
    let mut next_id: u64 = 1;
    while let Some(line) = rx.recv().await {
        let id = next_id;
        if line.len() > PART_LIMIT {
            next_id = next_id.wrapping_add(1);
        }
        for message in messages(line, id) {
            if let Err(error) = write_message(&mut out, &message).await {
                tracing::warn!(%error, "the browser stopped reading");
                return;
            }
        }
    }
}

/// Browser → keeper, until the browser closes stdin (`0`) or a message is
/// not a frame (`1`, after one `close`).
async fn pump_browser<R: AsyncRead + Unpin>(
    mut stdin: R,
    mut socket: RawWriter,
    out: mpsc::Sender<Vec<u8>>,
) -> u8 {
    loop {
        let mut header = [0_u8; 4];
        if let Err(error) = stdin.read_exact(&mut header).await {
            if error.kind() != std::io::ErrorKind::UnexpectedEof {
                tracing::warn!(%error, "the browser's messages could not be read");
            }
            return EXIT_OK;
        }
        let length = u32::from_ne_bytes(header) as usize;
        if length > MAX_LINE_BYTES {
            tracing::warn!(length, "a message from the browser is over the line limit");
            let _ = out
                .send(close_message(WireError::fixed(
                    Code::ResourceExhausted,
                    "line_too_long",
                )))
                .await;
            return EXIT_FAILURE;
        }
        let mut body = vec![0_u8; length];
        if let Err(error) = stdin.read_exact(&mut body).await {
            tracing::warn!(%error, "the browser's message ended early");
            return EXIT_FAILURE;
        }
        match translate(&body) {
            Translated::Line(bytes) => {
                if let Err(error) = socket.write_line(&bytes).await {
                    // keeper closed: what it said last still comes through
                    // the other pump, which ends the conversation.
                    tracing::warn!(%error, "keeper's socket stopped reading");
                    return std::future::pending().await;
                }
            }
            Translated::Answer(bytes) => {
                let _ = out.send(bytes).await;
            }
            Translated::Close(bytes) => {
                tracing::warn!("a message from the browser is not a frame of keeper.wire.v1");
                let _ = out.send(bytes).await;
                return EXIT_FAILURE;
            }
        }
    }
}

/// keeper → browser, until keeper closes the connection (`0`).
async fn pump_socket(mut socket: RawReader, out: mpsc::Sender<Vec<u8>>) -> u8 {
    loop {
        match socket.read_line().await {
            Ok(Some(mut bytes)) => {
                bytes.pop();
                // Waits while the writer is [`QUEUE`] lines behind.
                if out.send(bytes).await.is_err() {
                    return EXIT_OK;
                }
            }
            Ok(None) => return EXIT_OK,
            Err(error) => {
                tracing::warn!(%error, "keeper's line could not be read");
                return EXIT_FAILURE;
            }
        }
    }
}

/// The conversation: dial keeper, pass its `hello` on, then both pumps until
/// one ends; what is queued reaches the browser before the exit.
async fn serve(data_dir: Option<PathBuf>) -> u8 {
    let (tx, rx) = mpsc::channel(QUEUE);
    let writer = tokio::spawn(write_out(tokio::io::stdout(), rx));
    let link = match data_dir {
        Some(dir) => RawLink::connect(&dir, CLIENT_NAME)
            .await
            .map_err(|error| error.to_string()),
        None => Err("this platform names no data directory".to_owned()),
    };
    let code = match link {
        Err(error) => {
            tracing::warn!(%error, "keeper's socket did not answer");
            let _ = tx
                .send(close_message(WireError::fixed(
                    Code::Unavailable,
                    "not_running",
                )))
                .await;
            EXIT_FAILURE
        }
        Ok(link) => {
            let mut hello = link.hello_line().to_vec();
            hello.pop();
            let _ = tx.send(hello).await;
            let (reader, writer_half) = link.into_split();
            tracing::info!("keeper-web-host: connected to keeper's socket");
            tokio::select! {
                code = pump_browser(tokio::io::stdin(), writer_half, tx.clone()) => code,
                code = pump_socket(reader, tx.clone()) => code,
            }
        }
    };
    drop(tx);
    if tokio::time::timeout(DRAIN, writer).await.is_err() {
        tracing::warn!("the browser did not take keeper's last messages");
    }
    code
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn parsed(bytes: &[u8]) -> Value {
        serde_json::from_slice(bytes).unwrap()
    }

    #[test]
    fn a_call_goes_out_as_the_web_door() {
        let body =
            br#"{"type":"call","call_id":"01J","operation":"app.version","input":{},"door":"cli"}"#;
        let Translated::Line(bytes) = translate(body) else {
            panic!("a line")
        };
        assert_eq!(bytes.last(), Some(&b'\n'));
        let frame = parsed(&bytes[..bytes.len() - 1]);
        assert_eq!(frame["door"], "web");
        assert_eq!(frame["operation"], "app.version");
        for kind in ["watch", "describe"] {
            let body = format!(r#"{{"type":"{kind}","call_id":"01J"}}"#);
            let Translated::Line(bytes) = translate(body.as_bytes()) else {
                panic!("a line")
            };
            assert_eq!(parsed(&bytes[..bytes.len() - 1])["door"], "web");
        }
        let Translated::Line(bytes) = translate(br#"{"type":"cancel","call_id":"01J"}"#) else {
            panic!("a line")
        };
        assert!(parsed(&bytes[..bytes.len() - 1]).get("door").is_none());
    }

    #[test]
    fn other_types_are_answered_here() {
        for body in [
            r#"{"type":"hello","wire":["keeper.wire.v1"],"call_id":"X"}"#,
            r#"{"type":"open_window","call_id":"X"}"#,
            r#"{"type":"telnet","call_id":"X"}"#,
        ] {
            let Translated::Answer(bytes) = translate(body.as_bytes()) else {
                panic!("an answer for {body}")
            };
            let reply = parsed(&bytes);
            assert_eq!(reply["type"], "reply");
            assert_eq!(reply["call_id"], "X");
            assert_eq!(reply["error"]["code"], "INVALID_ARGUMENT");
            assert_eq!(reply["error"]["field"], "/type");
        }
        let Translated::Answer(bytes) = translate(br#"{"type":"open_window"}"#) else {
            panic!("an answer")
        };
        assert!(parsed(&bytes).get("call_id").is_none());
    }

    #[test]
    fn a_body_that_is_no_object_closes() {
        for body in [&b"[1]"[..], b"nope", b"\"call\"", b""] {
            let Translated::Close(bytes) = translate(body) else {
                panic!("a close")
            };
            let close = parsed(&bytes);
            assert_eq!(close["type"], "close");
            assert_eq!(close["error"]["code"], "INVALID_ARGUMENT");
            assert_eq!(close["error"]["reason"], "framing");
        }
    }

    fn join(messages: &[Vec<u8>]) -> String {
        messages
            .iter()
            .enumerate()
            .map(|(i, message)| {
                let part = parsed(message);
                assert_eq!(part["type"], "part");
                assert_eq!(part["index"], i);
                assert_eq!(part["count"], messages.len());
                part["data"].as_str().unwrap().to_owned()
            })
            .collect()
    }

    #[test]
    fn a_long_line_is_parts_each_within_the_limit() {
        // Quotes and backslashes (escaped twice their size), multi-byte
        // characters across every cut, and control characters.
        let filler = "\"\\ż€😀\u{1}abc".repeat(3 * 1024 * 1024 / 16);
        let line = serde_json::to_vec(&json!({"type": "reply", "call_id": "X",
            "output": {"text": filler}}))
        .unwrap();
        assert!(line.len() > 3 * 1024 * 1024);
        let parts = messages(line.clone(), 7);
        assert!(parts.len() >= 3, "{}", parts.len());
        for part in &parts {
            assert!(part.len() <= PART_LIMIT, "{}", part.len());
            assert_eq!(parsed(part)["id"], 7);
        }
        assert_eq!(join(&parts).as_bytes(), line.as_slice());

        let small = b"{\"type\":\"reply\"}".to_vec();
        assert_eq!(messages_of(small.clone()), vec![small]);
    }

    fn messages_of(line: Vec<u8>) -> Vec<Vec<u8>> {
        messages(line, 1)
    }

    #[test]
    fn the_worst_case_escaping_still_fits() {
        let line = "\"".repeat(PART_LIMIT * 2).into_bytes();
        let parts = messages(line.clone(), 1);
        assert!(parts.iter().all(|m| m.len() <= PART_LIMIT));
        assert_eq!(join(&parts).as_bytes(), line.as_slice());
        let controls = "\u{1}".repeat(PART_LIMIT + 1).into_bytes();
        let parts = messages(controls.clone(), 2);
        assert!(parts.iter().all(|m| m.len() <= PART_LIMIT));
        assert_eq!(join(&parts).as_bytes(), controls.as_slice());
    }
}
