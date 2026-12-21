//! Isolated worker roles for a headless install. The model server never sees
//! the device secret. Only the timer has the paired credential and it has no
//! network, only the host's private control socket.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod worker {
    use anyhow::{ensure, Result};
    use keeper_kce::e5::{serve_pool, Encoder};
    use serde::Deserialize;
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;
    use std::path::Path;
    use std::time::{Duration, Instant};

    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Progress {
        indexed: u64,
        vectors: u64,
        remaining: u64,
        skipped: u64,
    }

    fn request(path: &Path, request: &str) -> Result<Vec<u8>> {
        let mut stream = UnixStream::connect(path)?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        stream.set_read_timeout(Some(Duration::from_secs(95)))?;
        stream.write_all(request.as_bytes())?;
        response(stream)
    }
    // Bun may keep the Unix stream open after a complete response. Do not
    // pay the server's idle timeout on every producer pulse.
    fn response(mut stream: impl Read) -> Result<Vec<u8>> {
        let mut reply = [0u8; 8192];
        let mut read = 0;
        loop {
            let n = stream.read(&mut reply[read..])?;
            ensure!(n > 0, "truncated or oversized response");
            read += n;
            let mut headers = [httparse::EMPTY_HEADER; 32];
            let mut message = httparse::Response::new(&mut headers);
            let httparse::Status::Complete(head) = message.parse(&reply[..read])? else {
                continue;
            };
            ensure!(message.code == Some(200));
            let mut lengths = message
                .headers
                .iter()
                .filter(|h| h.name.eq_ignore_ascii_case("content-length"));
            let length = lengths
                .next()
                .ok_or_else(|| anyhow::anyhow!("missing length"))?;
            let size = std::str::from_utf8(length.value)?.parse::<usize>()?;
            ensure!(lengths.next().is_none() && size <= reply.len() - head && read <= head + size);
            stream.read_exact(&mut reply[read..head + size])?;
            return Ok(reply[head..head + size].to_vec());
        }
    }
    #[test]
    fn framed_response_does_not_need_eof() {
        let mut input = &b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"[..];
        assert_eq!(response(&mut input).expect("valid progress body"), b"{}");
        assert!(response(&b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\n{}"[..]).is_err());
    }
    fn step(path: &Path, device: &Path) -> Result<Progress> {
        let secret = std::fs::read_to_string(device)?;
        let bearer = secret.trim();
        ensure!(
            !bearer.is_empty()
                && bearer.len() < 4096
                && bearer.bytes().all(|c| c.is_ascii_graphic())
        );
        let body=request(path,&format!("POST /step HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {bearer}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"))?;
        Ok(serde_json::from_slice(&body)?)
    }
    fn drive(path: &Path, device: &Path, stamp: &Path) -> Result<()> {
        let mut wait = 1;
        let mut last = Instant::now();
        let (mut files, mut keys, mut skipped) = (0_u64, 0_u64, 0_u64);
        loop {
            let pause = match step(path, device) {
                Ok(row) => {
                    std::fs::write(stamp, b"ok")?;
                    files = files.saturating_add(row.indexed);
                    keys = keys.saturating_add(row.vectors);
                    skipped = skipped.saturating_add(row.skipped);
                    if row.remaining == 0 || last.elapsed().as_secs() >= 20 {
                        writeln!(
                            std::io::stdout(),
                            "{}",
                            serde_json::json!({"indexed":files,"vectors":keys,"skipped":skipped,"remaining":row.remaining})
                        )?;
                        last = Instant::now();
                    }
                    wait = 1;
                    if row.remaining == 0 {
                        (files, keys, skipped) = (0, 0, 0);
                        Duration::from_secs(60)
                    } else {
                        Duration::from_millis(40)
                    }
                }
                Err(_) => {
                    let delay = Duration::from_secs(wait);
                    wait = (wait * 2).min(60);
                    writeln!(std::io::stderr(), "Index step unavailable")?;
                    delay
                }
            };
            std::thread::sleep(pause);
        }
    }

    pub(super) fn run() -> Result<()> {
        let args = std::env::args_os()
            .skip(1)
            .map(std::path::PathBuf::from)
            .collect::<Vec<_>>();
        match args.as_slice() {
            [mode, socket] if mode == Path::new("--health") => {
                request(
                    socket,
                    "GET /health HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                )?;
                Ok(())
            }
            [mode, stamp] if mode == Path::new("--recent") => {
                ensure!(stamp.metadata()?.modified()?.elapsed()?.as_secs() < 180);
                Ok(())
            }
            [mode, socket, device, stamp] if mode == Path::new("--drive") => {
                drive(socket, device, stamp)
            }
            [model, lib, socket] => {
                let count = std::env::var("KEEPER_ENCODER_WORKERS")
                    .unwrap_or_else(|_| "1".into())
                    .parse::<usize>()?;
                ensure!((1..=3).contains(&count));
                let pool = (0..count)
                    .map(|_| Encoder::load(model, lib))
                    .collect::<Result<Vec<_>>>()?;
                serve_pool(pool, socket)
            }
            _ => anyhow::bail!("Invalid arguments"),
        }
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if worker::run().is_ok() {
        return std::process::ExitCode::SUCCESS;
    }
    std::process::ExitCode::FAILURE
}
