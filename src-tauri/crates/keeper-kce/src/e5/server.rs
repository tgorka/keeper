//! Private, single-request HTTP/1.x transport. No request text or internal
//! diagnostic is returned to the client or written to a log.

use std::fs::{self, File, Permissions};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use rustix::net::{self, AddressFamily, SocketAddrUnix, SocketType};
use serde::Deserialize;
use serde_json::{json, Value};

use super::windows::MAX_INPUT_BYTES;
use super::{Encoder, Kind, MAX_TEXTS, MAX_TEXT_BYTES, PROFILE};

const MAX_ENCODERS: usize = 3;
const MAX_BODY: usize = 512 * 1024;
const MAX_HEADER: usize = 16 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// Serve the encoder on an owner-only Unix socket. Blocks on one client at
/// a time, sharing the loaded session and passage cache across requests.
pub fn serve(encoder: Encoder, socket: &Path) -> Result<()> {
    serve_pool(vec![encoder], socket)
}

/// Serve one request at a time using one to three preloaded CPU sessions.
/// Only passage batches fan out. Queries always use the first session.
pub fn serve_pool(mut encoders: Vec<Encoder>, socket: &Path) -> Result<()> {
    ensure!(
        (1..=MAX_ENCODERS).contains(&encoders.len()),
        "invalid E5 pool size"
    );
    let listener = bind(socket)?;
    for client in listener.incoming() {
        match client {
            Ok(mut stream) => {
                // A disconnect or malformed request must not stop the worker.
                let _ = handle(&mut stream, &mut encoders);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::ConnectionAborted
                ) =>
            {
                continue
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn bind(path: &Path) -> Result<UnixListener> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .context("missing socket directory")?;
    if let Err(e) = fs::DirBuilder::new().mode(0o700).create(dir) {
        if e.kind() != io::ErrorKind::AlreadyExists {
            return Err(e.into());
        }
    }
    let uid = rustix::process::geteuid().as_raw();
    let meta = dir.symlink_metadata()?;
    ensure!(
        meta.is_dir() && meta.uid() == uid && meta.mode() & 0o7777 == 0o700,
        "unsafe socket directory"
    );

    // Serialize stale-path recovery and bind across concurrent starts.
    let directory = File::open(dir)?;
    rustix::fs::flock(
        &directory,
        rustix::fs::FlockOperation::NonBlockingLockExclusive,
    )?;
    let addr = SocketAddrUnix::new(path)?;
    match path.symlink_metadata() {
        Ok(old) => {
            ensure!(
                old.file_type().is_socket() && old.uid() == uid,
                "unsafe socket path"
            );
            let probe = net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
            rustix::io::ioctl_fionbio(&probe, true)?;
            match net::connect(probe, &addr) {
                Err(rustix::io::Errno::CONNREFUSED) => fs::remove_file(path)?,
                _ => bail!("encoder socket already in use"),
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    // Set permissions before accepting connections, without touching umask.
    let fd = net::socket(AddressFamily::UNIX, SocketType::STREAM, None)?;
    rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
    net::bind(&fd, &addr)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    net::listen(&fd, 8)?;
    Ok(UnixListener::from(fd))
}

struct TimedReader<'a> {
    stream: &'a UnixStream,
    deadline: Instant,
}

impl Read for TimedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buf)
    }
}

fn encode_batch(encoders: &mut [Encoder], kind: Kind, texts: &[String]) -> Result<Vec<Vec<f32>>> {
    ensure!(
        (1..=MAX_TEXTS).contains(&texts.len()) && texts.iter().all(|t| t.len() <= MAX_TEXT_BYTES),
        "invalid E5 batch"
    );
    let workers = encoders.len().min(texts.len());
    if kind == Kind::Query || workers == 1 {
        return encoders
            .first_mut()
            .context("empty E5 pool")?
            .encode(kind, texts);
    }

    // Borrow disjoint sessions and contiguous input ranges only for this
    // request. No queued text survives the scope. Join in input order even
    // when the final range finishes first.
    thread::scope(|scope| {
        let mut jobs = Vec::with_capacity(workers);
        for (i, encoder) in encoders.iter_mut().take(workers).enumerate() {
            let chunk = &texts[i * texts.len() / workers..(i + 1) * texts.len() / workers];
            jobs.push(
                thread::Builder::new().spawn_scoped(scope, move || encoder.encode(kind, chunk)),
            );
        }

        // Explicitly join every worker before propagating any failure. A
        // startup, inference or join error discards the entire response.
        let mut batches = Vec::with_capacity(workers);
        for job in jobs {
            batches.push(
                job.map_err(anyhow::Error::from)
                    .and_then(|handle| handle.join().map_err(|_| anyhow!("E5 worker failed"))?),
            );
        }
        let mut vectors = Vec::with_capacity(texts.len());
        for batch in batches {
            vectors.extend(batch?);
        }
        ensure!(vectors.len() == texts.len(), "incomplete E5 batch");
        Ok(vectors)
    })
}

fn handle(stream: &mut UnixStream, encoders: &mut [Encoder]) -> io::Result<()> {
    let reader = TimedReader {
        stream,
        deadline: Instant::now() + TIMEOUT,
    };
    let response = match request(reader) {
        Ok(Request::Health) => Ok(json!({"ok":true, "profile":PROFILE})),
        Ok(Request::Windows(text)) => encoders
            .first()
            .ok_or(500)
            .and_then(|encoder| encoder.windows(&text).map_err(|_| 500))
            .map(|windows| json!({"profile": PROFILE, "windows": windows})),
        Ok(Request::Encode(kind, texts)) => encode_batch(encoders, kind, &texts)
            .map(wire_response)
            .map_err(|_| 500),
        Err(status) => Err(status),
    };
    stream.set_write_timeout(Some(TIMEOUT))?;
    reply(stream, response)
}

fn wire_response(vectors: Vec<Vec<f32>>) -> Value {
    let vectors: Vec<_> = vectors
        .into_iter()
        .map(|vector| {
            let bytes: Vec<_> = vector.into_iter().flat_map(f32::to_le_bytes).collect();
            STANDARD.encode(bytes)
        })
        .collect();
    json!({"profile": PROFILE, "vectors": vectors})
}

fn reply(stream: &mut impl Write, response: Result<Value, u16>) -> io::Result<()> {
    let (status, payload) = match response {
        Ok(value) => (200, value),
        Err(status) => (status, json!({"error":reason(status)})),
    };
    let body = payload.to_string();
    write!(stream, "HTTP/1.1 {status} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        reason(status), body.len())
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        411 => "Length Required",
        413 => "Request Entity Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        501 => "Not Implemented",
        _ => "Internal Server Error",
    }
}

#[derive(Debug, PartialEq)]
enum Request {
    Health,
    Windows(String),
    Encode(Kind, Vec<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowBody {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Body {
    kind: String,
    texts: Vec<String>,
}

fn request(reader: impl Read) -> Result<Request, u16> {
    let mut reader = BufReader::new(reader);
    let mut head = Vec::new();
    let mut limited = reader.by_ref().take(MAX_HEADER as u64);
    loop {
        let count = limited.read_until(b'\n', &mut head).map_err(|_| 400u16)?;
        if count == 0 {
            return Err(if head.len() == MAX_HEADER { 431 } else { 400 });
        }
        if matches!(&head[head.len() - count..], b"\r\n" | b"\n") {
            break;
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut req = httparse::Request::new(&mut headers);
    match req.parse(&head) {
        Ok(httparse::Status::Complete(n)) if n == head.len() => {}
        Err(httparse::Error::TooManyHeaders) => return Err(431),
        _ => return Err(400),
    }
    match (req.method, req.path) {
        (Some("GET"), Some("/health")) => return Ok(Request::Health),
        (Some("POST"), Some("/encode" | "/windows")) => {}
        (Some("GET" | "POST"), _) => return Err(404),
        _ => return Err(501),
    }
    let length = content_length(req.headers)?;
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).map_err(|_| 400u16)?;
    // Serde also accepts positional arrays for structs. Require named fields.
    if bytes.iter().find(|b| !b.is_ascii_whitespace()) != Some(&b'{') {
        return Err(400);
    }
    if req.path == Some("/windows") {
        let WindowBody { text } = serde_json::from_slice(&bytes).map_err(|_| 400u16)?;
        if text.len() > MAX_INPUT_BYTES {
            return Err(413);
        }
        return Ok(Request::Windows(text));
    }
    let Body { kind, texts } = serde_json::from_slice(&bytes).map_err(|_| 400u16)?;
    let kind = match kind.as_str() {
        "query" => Kind::Query,
        "passage" => Kind::Passage,
        _ => return Err(400),
    };
    if !(1..=MAX_TEXTS).contains(&texts.len()) {
        return Err(400);
    }
    if texts.iter().any(|s| s.len() > MAX_TEXT_BYTES) {
        return Err(413);
    }
    Ok(Request::Encode(kind, texts))
}

fn content_length(headers: &[httparse::Header<'_>]) -> Result<usize, u16> {
    let values = |name: &'static str| {
        headers
            .iter()
            .filter(move |h| h.name.eq_ignore_ascii_case(name))
            .map(|h| h.value)
    };
    if values("transfer-encoding").next().is_some() {
        return Err(400);
    }
    let mut types = values("content-type");
    let json = types
        .next()
        .and_then(|v| v.split(|&b| b == b';').next())
        .is_some_and(|v| v.trim_ascii().eq_ignore_ascii_case(b"application/json"));
    if !json || types.next().is_some() || values("content-encoding").next().is_some() {
        return Err(415);
    }
    let mut lengths = values("content-length");
    let digits = lengths.next().ok_or(411u16)?;
    if lengths.next().is_some() || digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(400);
    }
    if digits.len() > 10 {
        return Err(413);
    }
    let length = std::str::from_utf8(digits)
        .map_err(|_| 400u16)?
        .parse::<usize>()
        .map_err(|_| 413u16)?;
    if length > MAX_BODY {
        return Err(413);
    }
    Ok(length)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn post(body: &str) -> Result<Request, u16> {
        post_to("/encode", body)
    }

    fn post_to(path: &str, body: &str) -> Result<Request, u16> {
        let http = format!(
            "POST {path} HTTP/1.1\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        request(http.as_bytes())
    }

    #[test]
    fn windows_requires_one_bounded_utf8_string() {
        let windows = |body: &str| post_to("/windows", body);
        for body in [
            r#"["text"]"#,
            r#"{"text":null}"#,
            r#"{"text":"a","text":"b"}"#,
            r#"{"text":"a","extra":true}"#,
            r#"{"texts":["a"]}"#,
        ] {
            assert_eq!(windows(body), Err(400));
        }
        let text = "🌙".repeat(MAX_INPUT_BYTES / 4);
        assert_eq!(
            windows(&json!({"text":text}).to_string()),
            Ok(Request::Windows(text.clone()))
        );
        assert_eq!(windows(&json!({"text":text+"!"}).to_string()), Err(413));
        assert_eq!(request(&b"GET /windows HTTP/1.1\r\n\r\n"[..]), Err(404));
    }

    #[test]
    fn empty_pool_fails_before_binding() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let socket = dir.path().join("private/encoder.sock");
        assert!(serve_pool(Vec::new(), &socket).is_err());
        assert!(!dir.path().join("private").exists());
        Ok(())
    }

    #[test]
    #[ignore = "requires KCE_E5_MODEL_DIR and KCE_E5_LIB pointing at local E5 assets"]
    fn three_sessions_match_serial_and_fail_as_one() -> Result<()> {
        let dir = std::env::var_os("KCE_E5_MODEL_DIR").context("missing model directory")?;
        let lib = std::env::var_os("KCE_E5_LIB").context("missing runtime library")?;
        let mut encoders = (0..3)
            .map(|_| Encoder::load(Path::new(&dir), Path::new(&lib)))
            .collect::<Result<Vec<_>>>()?;
        let mut texts =
            ["water", "ice", "Sterne", "水", "ice", "agua", "śnieg", ""].map(String::from);
        texts[0] = "water ".repeat(540);
        let serial = wire_response(encoders[0].encode(Kind::Passage, &texts)?);
        encoders[0].passages.clear();
        let parallel = wire_response(encode_batch(&mut encoders, Kind::Passage, &texts)?);
        assert_eq!(parallel, serial);
        assert!(encoders.iter().all(|e| !e.passages.is_empty()));
        let query = encoders[0].encode(Kind::Query, &texts[1..3])?;
        assert_eq!(
            encode_batch(&mut encoders, Kind::Query, &texts[1..3])?,
            query
        );
        assert!(encode_batch(&mut encoders, Kind::Passage, &[]).is_err());
        assert!(encode_batch(&mut encoders, Kind::Passage, &vec![String::new(); 9]).is_err());

        // Force the middle session's input schema to disagree with the model.
        // The server must return only a generic error even when its peers succeed.
        encoders[1].token_types = !encoders[1].token_types;
        let (mut client, mut server) = UnixStream::pair()?;
        let body = r#"{"kind":"passage","texts":["red","green","blue"]}"#;
        write!(client, "POST /encode HTTP/1.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
        handle(&mut server, &mut encoders)?;
        drop(server);
        let mut reply = String::new();
        client.read_to_string(&mut reply)?;
        assert!(reply.starts_with("HTTP/1.1 500 "));
        assert!(reply.ends_with(r#"{"error":"Internal Server Error"}"#));
        Ok(())
    }

    #[test]
    fn health_and_ordered_batches() {
        assert_eq!(
            request(&b"GET /health HTTP/1.1\r\n\r\n"[..]),
            Ok(Request::Health)
        );
        assert_eq!(request(&b"GET /encode HTTP/1.1\r\n\r\n"[..]), Err(404));
        assert_eq!(
            post(r#"{"kind":"query","texts":["a","é","a"]}"#),
            Ok(Request::Encode(
                Kind::Query,
                vec!["a".into(), "é".into(), "a".into()]
            ))
        );
        let texts = vec!["x".repeat(MAX_TEXT_BYTES); MAX_TEXTS];
        let body = json!({"kind":"passage","texts":texts});
        assert_eq!(
            post(&body.to_string()),
            Ok(Request::Encode(Kind::Passage, texts))
        );
    }

    #[test]
    fn replies_are_length_delimited_and_use_little_endian_floats() -> Result<()> {
        let mut vector = vec![0.; super::super::DIM];
        vector[0] = 1.;
        let mut bytes = Vec::new();
        reply(&mut bytes, Ok(wire_response(vec![vector])))?;
        let http = std::str::from_utf8(&bytes)?;
        let (head, body) = http.split_once("\r\n\r\n").context("missing headers")?;
        assert!(head.starts_with("HTTP/1.1 200 OK"));
        assert!(head.contains(&format!("Content-Length: {}", body.len())));
        assert!(head.contains("Connection: close"));
        let payload: Value = serde_json::from_str(body)?;
        assert_eq!(payload["profile"], "kce-e5-small-384-v1");
        let raw = STANDARD.decode(payload["vectors"][0].as_str().context("missing vector")?)?;
        assert_eq!(raw.len(), 384 * 4);
        assert_eq!(&raw[..4], &[0, 0, 128, 63]);
        assert!(raw[4..].iter().all(|&b| b == 0));
        Ok(())
    }

    #[test]
    fn rejects_bad_json_shapes_and_oversized_text() {
        for body in [
            r#"["query",["one"]]"#,
            r#"{"kind":"query","texts":["one"],"extra":0}"#,
            r#"{"kind":"query","kind":"passage","texts":["one"]}"#,
            r#"{"kind":"unknown","texts":["one"]}"#,
            r#"{"kind":"query","texts":[]}"#,
            r#"{"kind":"query","texts":[null]}"#,
        ] {
            assert_eq!(post(body), Err(400));
        }
        let body = json!({"kind":"query","texts":vec!["x"; MAX_TEXTS+1]});
        assert_eq!(post(&body.to_string()), Err(400));
        let body = json!({"kind":"passage","texts":["é".repeat(MAX_TEXT_BYTES/2+1)]});
        assert_eq!(post(&body.to_string()), Err(413));
    }

    #[test]
    fn rejects_ambiguous_or_unbounded_http() {
        for (header, status) in [
            ("Transfer-Encoding: chunked", 400),
            ("Content-Encoding: gzip", 415),
            ("Content-Type: application/json", 415),
            ("Content-Length: 1\r\nContent-Length: 1", 400),
            ("Content-Length: +1", 400),
            ("Content-Length: 524289", 413),
            ("Content-Length: 00000000000", 413),
            ("Host: localhost", 411),
            ("Content-Length: 15", 400),
        ] {
            let http = format!(
                "POST /encode HTTP/1.1\r\nContent-Type: application/json\r\n{header}\r\n\r\n"
            );
            assert_eq!(request(http.as_bytes()), Err(status));
        }
        assert_eq!(request(&vec![b'x'; MAX_HEADER + 1][..]), Err(431));
    }

    #[test]
    fn protects_socket_path_and_recovers_stale_listener() -> Result<()> {
        let root = tempfile::tempdir()?;
        let dir = root.path().join("e5");
        let path = dir.join("e.sock");
        let listener = bind(&path)?;
        assert_eq!(dir.metadata()?.mode() & 0o777, 0o700);
        assert_eq!(path.metadata()?.mode() & 0o777, 0o600);
        assert!(bind(&path).is_err());
        drop(listener);
        drop(bind(&path)?);
        fs::remove_file(&path)?;
        fs::write(&path, b"keep")?;
        assert!(bind(&path).is_err());
        assert_eq!(fs::read(&path)?, b"keep");
        fs::remove_file(&path)?;
        std::os::unix::fs::symlink("missing", &path)?;
        assert!(bind(&path).is_err());
        assert!(path.is_symlink());
        fs::remove_file(&path)?;
        fs::set_permissions(&dir, Permissions::from_mode(0o755))?;
        assert!(bind(&path).is_err());
        Ok(())
    }
}
