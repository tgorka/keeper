//! Shared helpers for headless runners (`workflows` and `rooms bridge`):
//! bounded config loading, `0600`/env token reading, sensitive-env stripping,
//! atomic JSON persistence, health-file checks, backoff tracking, domain
//! discovery verification, text sanitization, and graceful shutdown signals.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_ports::ReplicaError;
use keeper_replica::transfer::discovery_body;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::files;
use crate::{EXIT_CONFIG, EXIT_FAILURE};

/// Sensitive environment variables always stripped from every `t3` child
/// process in addition to configured `token_env` variables (`op run` leaves
/// `OP_SERVICE_ACCOUNT_TOKEN` in the runner's environment).
pub(crate) const ALWAYS_STRIPPED_ENV_VARS: &[&str] = &["OP_SERVICE_ACCOUNT_TOKEN"];

/// Maximum TOML configuration file size accepted by headless runners (1 MiB).
pub(crate) const MAX_CONFIG_BYTES: u64 = 1024 * 1024;

/// Default HTTP timeout for server discovery requests.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

pub(crate) fn sentence(answer: &Value) -> String {
    if answer["ok"] == true {
        if let Some(detail) = answer["detail"].as_str() {
            return detail.to_owned();
        }
        return "ok".to_owned();
    }
    if matches!(
        answer["reason"].as_str(),
        Some(keeper_wire_api::STATE_LOCKED | keeper_wire_api::STATE_RECOVERY)
    ) {
        let code = answer["error"].as_str().unwrap_or("UNAVAILABLE");
        let detail = answer["detail"].as_str().unwrap_or("failed");
        return format!("Failed: {code} ({detail}).");
    }
    let code = answer["code"].as_str().unwrap_or("error");
    let detail = answer["error"]
        .as_str()
        .or_else(|| answer["detail"].as_str())
        .unwrap_or("failed");
    format!("{code}: {detail}")
}

pub(crate) fn err_config(code: &str, message: &str) -> (u8, Value) {
    (EXIT_CONFIG, files::failure(code, message))
}

pub(crate) fn err_failure(code: &str, message: &str) -> (u8, Value) {
    (EXIT_FAILURE, files::failure(code, message))
}

pub(crate) fn read_config_text(path: &Path) -> Result<String, (u8, Value)> {
    let mut raw = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_CONFIG_BYTES + 1).read_to_end(&mut raw))
        .map_err(|e| {
            err_config(
                "config",
                &format!("cannot read config {}: {e}", path.display()),
            )
        })?;
    if raw.len() as u64 > MAX_CONFIG_BYTES {
        return Err(err_config("config", "config file exceeds 1 MiB"));
    }
    String::from_utf8(raw).map_err(|_| err_config("config", "config file is not valid UTF-8"))
}

/// Read a bearer token from either a `0600` file or an environment variable
/// (never both, never an argv flag). Any environment variable name used is
/// recorded in `secret_env_vars` so child processes strip it.
pub(crate) fn load_token(
    token_file: Option<&PathBuf>,
    token_env: Option<&String>,
    label: &str,
    secret_env_vars: &mut Vec<String>,
) -> Result<String, (u8, Value)> {
    match (token_file, token_env) {
        (Some(file), None) => files::token_from_file(file).map_err(|v| (EXIT_CONFIG, v)),
        (None, Some(env_name)) => {
            if env_name.trim().is_empty() {
                return Err(err_config(
                    "config",
                    &format!("{label} has empty `token_env`"),
                ));
            }
            secret_env_vars.push(env_name.clone());
            let raw_tok = std::env::var(env_name).map_err(|_| {
                err_config(
                    "config",
                    &format!("environment variable `{env_name}` is not set"),
                )
            })?;
            let trimmed = raw_tok.trim();
            if trimmed.is_empty() {
                return Err(err_config(
                    "config",
                    &format!("environment variable `{env_name}` is empty"),
                ));
            }
            Ok(trimmed.to_owned())
        }
        (Some(_), Some(_)) => Err(err_config(
            "config",
            &format!("{label} must set only one of `token_file` or `token_env`"),
        )),
        (None, None) => Err(err_config(
            "config",
            &format!("{label} must set `token_file` or `token_env`"),
        )),
    }
}

pub(crate) fn has_control_char(text: &str) -> bool {
    text.chars()
        .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f)
}

pub(crate) fn sanitize_single_line(text: &str, max_bytes: usize, fallback: &str) -> String {
    let mut out = String::with_capacity(text.len().min(max_bytes));
    let mut prev_space = true;
    for ch in text.chars() {
        let code = ch as u32;
        if code < 0x20 || code == 0x7f || ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        return truncate_utf8(fallback, max_bytes);
    }
    truncate_utf8(trimmed, max_bytes)
}

pub(crate) fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    const ELLIPSIS: &str = "…";
    if max_bytes <= ELLIPSIS.len() {
        let mut end = max_bytes;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        return text[..end].to_owned();
    }
    let budget = max_bytes - ELLIPSIS.len();
    let mut end = budget;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", text[..end].trim_end(), ELLIPSIS)
}

pub(crate) fn write_json_atomic<T: Serialize>(
    path: &Path,
    value: &T,
    mode: u32,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), now_ms()));
    std::fs::write(&tmp, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(mode));
    }
    std::fs::rename(&tmp, path)
}

/// Check a runner health JSON file (`{ ok, pid, updated_at_ms, active, ... }`).
pub(crate) fn check_health_file(
    path: &Path,
    max_age_ms: u64,
    label: &str,
) -> Result<Value, (u8, Value)> {
    let bytes = std::fs::read(path).map_err(|_| {
        err_failure(
            "unhealthy",
            &format!("{label} health file is missing or unreadable"),
        )
    })?;
    let mut value: Value = serde_json::from_slice(&bytes)
        .map_err(|_| err_failure("unhealthy", &format!("{label} health file is malformed")))?;
    let Some(obj) = value.as_object_mut() else {
        return Err(err_failure(
            "unhealthy",
            &format!("{label} health file is malformed"),
        ));
    };
    let ok = obj.get("ok").and_then(Value::as_bool).unwrap_or(false);
    let updated_at_ms = obj
        .get("updated_at_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| err_failure("unhealthy", &format!("{label} health file is malformed")))?;
    let active = obj.get("active").and_then(Value::as_u64).unwrap_or(0);
    let now = now_ms();
    let age_ms = now.saturating_sub(updated_at_ms);
    if !ok {
        return Err(err_failure(
            "unhealthy",
            &format!("{label} reported unhealthy"),
        ));
    }
    if age_ms > max_age_ms {
        return Err(err_failure(
            "stale",
            &format!("{label} health file is stale ({age_ms} ms > {max_age_ms} ms)"),
        ));
    }
    obj.insert("age_ms".to_owned(), json!(age_ms));
    obj.insert(
        "detail".to_owned(),
        json!(format!("healthy ({active} active, {age_ms} ms ago)")),
    );
    Ok(value)
}

/// Verify via `GET /databases` that `token` is admitted for `domain`.
/// Returns `Ok(true)` when listed, `Ok(false)` on a transient error, and
/// `Err(reason)` on a definitive refusal or missing domain.
pub(crate) fn verify_domain_admitted(url: &str, token: &str, domain: &str) -> Result<bool, String> {
    match discovery_body(url, token, REQUEST_TIMEOUT) {
        Ok(body) => {
            let listed = body
                .get("databases")
                .and_then(Value::as_array)
                .is_some_and(|arr| {
                    arr.iter()
                        .any(|entry| entry.get("name").and_then(Value::as_str) == Some(domain))
                });
            if listed {
                Ok(true)
            } else {
                Err(format!("credential does not open domain `{domain}`"))
            }
        }
        Err(
            ReplicaError::Rejected { code, .. }
            | ReplicaError::Remote {
                code,
                retryable: false,
                ..
            },
        ) => Err(format!("discovery refused ({code})")),
        Err(_) => Ok(false),
    }
}

/// Per-target exponential backoff helper.
pub(crate) struct BackoffState {
    backoff: Mutex<Duration>,
    next_try: Mutex<Instant>,
}

impl BackoffState {
    pub(crate) fn new(initial: Duration) -> Self {
        Self {
            backoff: Mutex::new(initial),
            next_try: Mutex::new(Instant::now()),
        }
    }

    pub(crate) fn reset(&self, initial: Duration) {
        if let Ok(mut b) = self.backoff.lock() {
            *b = initial;
        }
        if let Ok(mut next) = self.next_try.lock() {
            *next = Instant::now();
        }
    }

    pub(crate) fn bump(&self, max: Duration) {
        let next_wait = if let Ok(mut b) = self.backoff.lock() {
            let current = *b;
            *b = (current.saturating_mul(2)).min(max);
            current
        } else {
            max
        };
        if let Ok(mut next) = self.next_try.lock() {
            *next = Instant::now() + next_wait;
        }
    }

    pub(crate) fn is_due(&self) -> bool {
        self.next_try.lock().map_or(true, |t| Instant::now() >= *t)
    }
}

pub(crate) async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let mut sigint = signal(SignalKind::interrupt()).ok();
        match (&mut sigterm, &mut sigint) {
            (Some(t), Some(i)) => {
                tokio::select! {
                    _ = t.recv() => {}
                    _ = i.recv() => {}
                }
            }
            (Some(t), None) => {
                let _ = t.recv().await;
            }
            (None, Some(i)) => {
                let _ = i.recv().await;
            }
            (None, None) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

pub(crate) async fn sleep_or_shutdown(
    duration: Duration,
    shutdown: &mut watch::Receiver<bool>,
) -> bool {
    if *shutdown.borrow() {
        return true;
    }
    tokio::select! {
        _ = shutdown.changed() => *shutdown.borrow(),
        _ = tokio::time::sleep(duration) => false,
    }
}
