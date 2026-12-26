//! A line to the server that can be cut: every connection is carried byte for
//! byte, until it is told to stop, or to lose an answer.

use std::collections::HashSet;
use std::io::{Read as _, Write as _};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct Told {
    down: bool,
    /// Go down before the request with this number would be carried.
    after: Option<usize>,
    /// Requests that changed something and were carried.
    asked: usize,
    losing: HashSet<usize>,
    /// A question that is never carried.
    denied: Option<&'static str>,
    lost: usize,
    open: Vec<TcpStream>,
}

pub struct Relay {
    pub url: String,
    told: Arc<Mutex<Told>>,
}

impl Relay {
    pub fn to(server: &str) -> Self {
        let server = server.trim_start_matches("http://").to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let url = format!("http://{}", listener.local_addr().expect("an address"));
        let told = Arc::new(Mutex::new(Told::default()));
        let shared = Arc::clone(&told);
        std::thread::spawn(move || {
            for client in listener.incoming().flatten() {
                if shared.lock().expect("told").down {
                    continue;
                }
                let Ok(upstream) = TcpStream::connect(&server) else {
                    continue;
                };
                carry(client, upstream, &shared);
            }
        });
        Self { url, told }
    }

    /// Carry `count` more changes, then be away.
    pub fn down_after(&self, count: usize) {
        let mut told = self.told.lock().expect("told");
        if count == 0 {
            cut(&mut told);
        } else {
            told.after = Some(told.asked + count);
        }
    }

    pub fn up(&self) {
        let mut told = self.told.lock().expect("told");
        told.down = false;
        told.after = None;
        told.denied = None;
    }

    /// Carry the changes with these numbers (from 1) and lose their answers.
    pub fn lose(&self, numbers: &[usize]) {
        self.told.lock().expect("told").losing = numbers.iter().copied().collect();
    }

    /// Carry no request that names `operation` any more.
    pub fn deny(&self, operation: &'static str) {
        self.told.lock().expect("told").denied = Some(operation);
    }

    pub fn lost(&self) -> usize {
        self.told.lock().expect("told").lost
    }
}

fn cut(told: &mut Told) {
    told.down = true;
    for stream in told.open.drain(..) {
        let _ = stream.shutdown(Shutdown::Both);
    }
}

fn changes(bytes: &[u8]) -> bool {
    [&b"files.reverse"[..], b"files.change"]
        .iter()
        .any(|name| names(bytes, name))
}

fn names(bytes: &[u8], name: &[u8]) -> bool {
    bytes.windows(name.len()).any(|at| at == name)
}

fn carry(client: TcpStream, upstream: TcpStream, told: &Arc<Mutex<Told>>) {
    let lose = Arc::new(Mutex::new(false));
    {
        let mut told = told.lock().expect("told");
        told.open.push(client.try_clone().expect("a stream"));
        told.open.push(upstream.try_clone().expect("a stream"));
    }
    let (mut from, mut to) = (
        client.try_clone().expect("a stream"),
        upstream.try_clone().expect("a stream"),
    );
    let (shared, losing) = (Arc::clone(told), Arc::clone(&lose));
    std::thread::spawn(move || {
        let mut bytes = vec![0_u8; 1 << 16];
        while let Ok(read) = from.read(&mut bytes) {
            if read == 0 {
                break;
            }
            let denied = shared.lock().expect("told").denied;
            if denied.is_some_and(|name| names(&bytes[..read], name.as_bytes())) {
                let _ = from.shutdown(Shutdown::Both);
                break;
            }
            if changes(&bytes[..read]) {
                let mut told = shared.lock().expect("told");
                if told.after.is_some_and(|after| told.asked >= after) {
                    cut(&mut told);
                    return;
                }
                told.asked += 1;
                let number = told.asked;
                if told.losing.remove(&number) {
                    *losing.lock().expect("lose") = true;
                }
            }
            if to.write_all(&bytes[..read]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
    let (mut from, mut to) = (upstream, client);
    let shared = Arc::clone(told);
    std::thread::spawn(move || {
        let mut bytes = vec![0_u8; 1 << 16];
        while let Ok(read) = from.read(&mut bytes) {
            if read == 0 {
                break;
            }
            // The server answers when it is done: so what it did stands.
            if *lose.lock().expect("lose") {
                shared.lock().expect("told").lost += 1;
                let _ = from.shutdown(Shutdown::Both);
                break;
            }
            if to.write_all(&bytes[..read]).is_err() {
                break;
            }
        }
        let _ = to.shutdown(Shutdown::Both);
    });
}
