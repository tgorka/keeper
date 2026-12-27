//! A loopback HTTP fake, in-memory platform, and config-layer guard for
//! `keeper-hq-client` unit tests.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keeper_core::error::CoreError;
use keeper_core::platform::Platform;
use keeper_core::vm::NotifyTarget;

/// One request as the fake saw it. Header names are lowercase.
#[derive(Debug, Clone)]
pub struct Seen {
    pub method: String,
    /// The path without the query.
    pub path: String,
    #[allow(dead_code)]
    pub query: HashMap<String, String>,
    pub headers: HashMap<String, String>,
    pub body: String,
}

impl Seen {
    pub fn json(&self) -> serde_json::Value {
        serde_json::from_str(&self.body).unwrap_or(serde_json::Value::Null)
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Reply {
    pub fn json(status: u16, body: &str) -> Reply {
        Reply {
            status,
            headers: Vec::new(),
            body: body.to_owned(),
        }
    }
}

pub struct Fake {
    /// `http://127.0.0.1:<port>`.
    pub base: String,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Fake {
    pub fn requests(&self) -> Vec<Seen> {
        self.seen.lock().expect("seen").clone()
    }
}

/// Serve `handler` on a loopback port until the test binary exits.
pub fn serve(handler: impl Fn(&Seen) -> Reply + Send + Sync + 'static) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake server");
    let base = format!("http://{}", listener.local_addr().expect("addr"));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let handler = Arc::new(handler);
    let fake = Fake {
        base,
        seen: Arc::clone(&seen),
    };
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (seen, handler) = (Arc::clone(&seen), Arc::clone(&handler));
            std::thread::spawn(move || {
                let Some(request) = read_request(&mut stream) else {
                    return;
                };
                seen.lock().expect("seen").push(request.clone());
                let reply = handler(&request);
                write_reply(&mut stream, &reply);
            });
        }
    });
    fake
}

fn read_request(stream: &mut TcpStream) -> Option<Seen> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let mut first = lines.next()?.split(' ');
    let method = first.next()?.to_owned();
    let target = first.next()?.to_owned();
    let headers: HashMap<String, String> = lines
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        })
        .collect();
    let length = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < head_end + length {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let (path, query) = match target.split_once('?') {
        Some((path, query)) => (path.to_owned(), query),
        None => (target.clone(), ""),
    };
    Some(Seen {
        method,
        path,
        query: url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect(),
        headers,
        body: String::from_utf8_lossy(&buf[head_end..]).into_owned(),
    })
}

fn write_reply(stream: &mut TcpStream, reply: &Reply) {
    let mut head = format!(
        "HTTP/1.1 {} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in &reply.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(reply.body.as_bytes());
}

/// The client the shell passes: no redirects followed.
pub fn http() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("client")
}

/// A keychain in memory and a scratch data directory.
pub struct FakePlatform {
    pub keychain: Mutex<HashMap<String, String>>,
    pub fail_keychain_set: std::sync::atomic::AtomicBool,
    /// When true, the next successful `keychain_set` flips `fail_keychain_set`
    /// to `true` (used to deterministically simulate rollback `keychain_set`
    /// failure after initial credential persistence).
    pub fail_keychain_set_after_write: std::sync::atomic::AtomicBool,
    pub fail_keychain_get: std::sync::atomic::AtomicBool,
    /// When true, the next successful `keychain_set` flips `fail_keychain_get`
    /// to `true` (used to deterministically inject post-persist `restart()`
    /// keychain read failures).
    pub fail_keychain_get_after_set: std::sync::atomic::AtomicBool,
    /// Optional blocking sleep inside `keychain_get` (simulates a slow Linux
    /// Secret Service D-Bus call to verify `settle()` honors Tokio timeouts).
    pub keychain_get_delay: Mutex<Option<std::time::Duration>>,
    /// Optional one-shot hook invoked inside `keychain_get` before returning
    /// (used to deterministically simulate protected-store admission expiring
    /// mid-keychain-read).
    pub on_keychain_get: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub data_dir: PathBuf,
}

impl Default for FakePlatform {
    fn default() -> Self {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let data_dir = std::env::temp_dir().join(format!(
            "keeper-hq-client-{}-{n}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        std::fs::create_dir_all(&data_dir).expect("scratch dir");
        FakePlatform {
            keychain: Mutex::new(HashMap::new()),
            fail_keychain_set: std::sync::atomic::AtomicBool::new(false),
            fail_keychain_set_after_write: std::sync::atomic::AtomicBool::new(false),
            fail_keychain_get: std::sync::atomic::AtomicBool::new(false),
            fail_keychain_get_after_set: std::sync::atomic::AtomicBool::new(false),
            keychain_get_delay: Mutex::new(None),
            on_keychain_get: Mutex::new(None),
            data_dir,
        }
    }
}

impl Drop for FakePlatform {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.data_dir);
    }
}

impl Platform for FakePlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data_dir.clone())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        if self
            .fail_keychain_set
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(CoreError::Platform(
                keeper_core::error::PlatformError::Keychain(
                    "simulated keychain write failure".to_owned(),
                ),
            ));
        }
        self.keychain
            .lock()
            .expect("keychain")
            .insert(key.to_owned(), value.to_owned());
        if self
            .fail_keychain_set_after_write
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.fail_keychain_set
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if self
            .fail_keychain_get_after_set
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            self.fail_keychain_get
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        Ok(())
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        if let Some(delay) = *self.keychain_get_delay.lock().expect("delay") {
            std::thread::sleep(delay);
        }
        if let Some(hook) = self.on_keychain_get.lock().expect("hook").take() {
            hook();
        }
        if self
            .fail_keychain_get
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(CoreError::Platform(
                keeper_core::error::PlatformError::Keychain(
                    "simulated keychain read failure".to_owned(),
                ),
            ));
        }
        Ok(self.keychain.lock().expect("keychain").get(key).cloned())
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.keychain.lock().expect("keychain").remove(key);
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Ok(())
    }
    fn notify(&self, _: &str, _: &str, _: &NotifyTarget) -> Result<(), CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported("no sidecars in tests".to_owned()))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

/// An account whose access token is fresh in `p`'s keychain, so
/// `oidc::access_token` answers `account-token` without the network.
pub fn signed_in_account(
    p: &FakePlatform,
    extra: &str,
) -> keeper_core::org_account::descriptor::AccountDescriptor {
    let d = keeper_core::org_account::descriptor::parse_json(&format!(
        r#"{{ "version": 1, "id": "acme", "name": "Acme",
             "auth": {{ "issuer": "https://id.acme.dev", "client_id": "keeper" }},
             "config": {{ "url": "https://git.acme.dev/people/keeper-config.git" }} {extra} }}"#
    ))
    .expect("descriptor");
    let session = serde_json::json!({
        "binding": {
            "issuer": d.auth.issuer,
            "client_id": d.auth.client_id,
            "token_endpoint": d.auth.endpoints.token,
            "repo_url": null,
        },
        "iss": d.auth.issuer,
        "sub": "sub-1",
        "refresh_token": null,
        "access_token": "account-token",
        "access_expires_ms": chrono::Utc::now().timestamp_millis() + 3_600_000,
        "id_token": "",
        "login": "tgorka",
        "display_name": "tgorka",
        "email": null,
        "roles": [],
        "sign_in": "seeded",
    });
    p.keychain_set(&format!("account/{}/session", d.id), &session.to_string())
        .expect("seed session");
    d
}

static ACCOUNT_LAYERS_LOCK: Mutex<()> = Mutex::new(());

/// Serialises tests that install process-wide account layers via
/// `keeper_core::config::install_account_layers`, clearing on drop.
pub struct AccountLayerGuard {
    _lock: MutexGuard<'static, ()>,
    _dir: Option<tempfile::TempDir>,
}

impl Drop for AccountLayerGuard {
    fn drop(&mut self) {
        keeper_core::config::install_account_layers(None);
    }
}

/// Lock the account-layers slot and clear it on drop.
pub fn lock_account_layers() -> AccountLayerGuard {
    let lock = ACCOUNT_LAYERS_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    keeper_core::config::install_account_layers(None);
    AccountLayerGuard {
        _lock: lock,
        _dir: None,
    }
}

/// Install a temporary account layer file setting `(key, value)` pairs for the
/// lifetime of the returned guard.
pub fn install_layer_for_test(entries: &[(&str, &str)]) -> AccountLayerGuard {
    let lock = ACCOUNT_LAYERS_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let dir = tempfile::tempdir().expect("tempdir");
    let mut body = String::from("[settings]\n");
    for (key, value) in entries {
        body.push_str(&format!("{key:?} = {value:?}\n"));
    }
    std::fs::write(dir.path().join("keeper.toml"), body).expect("write layer");
    let layers =
        keeper_core::config::load_account_layers(&keeper_core::config::AccountLayerSource {
            dir: dir.path().to_owned(),
            device: "laptop".to_owned(),
            account_name: "Acme".to_owned(),
            repo_host: "git.acme.dev".to_owned(),
        });
    keeper_core::config::install_account_layers(Some(layers));
    AccountLayerGuard {
        _lock: lock,
        _dir: Some(dir),
    }
}
