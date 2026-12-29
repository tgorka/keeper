//! The file transfer of one database (story 115.3): a file goes between
//! this device and its database's object store by presigned URLs the
//! server grants, never through the replica's SQLite file, never inside a
//! sync round, never through `syncular-client`'s blob calls. Each request
//! has its own deadline. The plan of an upload in parts is a file in the
//! transfer's plan directory, so a cut, or a kill and restart, resumes from
//! the parts the store holds.
//!
//! - `upload`: read the file once (content id and every part's SHA-256),
//!   ask for a grant, send one `PUT` or the parts, complete.
//! - `download`: stream to `<dest>.part`, resume by `Range`, ask again on
//!   an expired URL, check the SHA-256, rename.
//! - `grants`: the server half over HTTP (`syncular/README.md` § *Objects
//!   in parts*).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keeper_ports::transfer::{
    DownloadReference, Downloaded, FileTransfer, PlacementPlan, Progress, ScopedFileTransfer,
    SignedUrl, StagedPut, TransferGrants, UploadAsk, UploadGrant, UploadTarget, Uploaded,
};
use keeper_ports::{ReplicaError, StoreOrigin, StoreSlot};

use crate::limits::{FILE_PART_BYTES, FILE_PART_THRESHOLD_BYTES};

mod download;
mod grants;
mod upload;

pub use grants::{announced_store, connections_body, discovery_body, BlobRouteGrants, HttpGrants};

/// The code a URL off the server's and its store's origins fails with.
pub const FOREIGN: &str = "transport.foreign_origin";

/// The sentence of [`FOREIGN`] (story 115.3, amendment 2).
pub const FOREIGN_SENTENCE: &str =
    "the server named a host other than its own or its object store; keeper contacts only those";

/// Whether a presigned blob URL may be fetched: on the store origin last
/// announced for the database, or on the server's own origin.
pub fn blob_url_allowed(url: &url::Url, server: &url::Origin, store: Option<&StoreOrigin>) -> bool {
    &url.origin() == server || store.is_some_and(|store| store.holds(url))
}

/// The refusal of a URL [`blob_url_allowed`] does not allow.
pub fn foreign() -> ReplicaError {
    ReplicaError::Remote {
        code: FOREIGN.to_owned(),
        message: FOREIGN_SENTENCE.to_owned(),
        retryable: false,
    }
}

/// How a transfer is cut into requests.
#[derive(Debug, Clone)]
pub struct TransferConfig {
    /// At most this many bytes go in one `PUT`; above, in parts.
    pub threshold: u64,
    /// The least part size (every part but the last).
    pub part_bytes: u64,
    /// One request's deadline: the connection, the wait for an answer's
    /// head, and each silence while sending or receiving the body (every
    /// write or read restarts it). Never the whole body's, nor the
    /// transfer's: a slow but steady link finishes.
    pub request_timeout: Duration,
    /// Where the plans of uploads in parts are kept: device-local, beside
    /// the file cache, never the replica file.
    pub plan_dir: PathBuf,
}

impl TransferConfig {
    /// The contract's values (`syncular/limits.json`).
    pub fn contract(plan_dir: PathBuf) -> TransferConfig {
        TransferConfig {
            threshold: FILE_PART_THRESHOLD_BYTES,
            part_bytes: FILE_PART_BYTES,
            request_timeout: Duration::from_secs(30),
            plan_dir,
        }
    }

    /// The part size of a file of `size` bytes: `0` for one `PUT`; else
    /// `part_bytes`, or `⌈size / 10 000⌉` rounded up to a MiB when larger.
    pub fn part_size(&self, size: u64) -> u64 {
        if size <= self.threshold {
            return 0;
        }
        let least = size.div_ceil(crate::limits::MAX_PARTS);
        if least <= self.part_bytes {
            self.part_bytes
        } else {
            least.div_ceil(1 << 20) * (1 << 20)
        }
    }
}

const MAX_CACHED_AGENTS: usize = 16;

static SHARED_AGENTS: LazyLock<Mutex<HashMap<Duration, ureq::Agent>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn make_agent(timeout: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(timeout))
        .timeout_recv_response(Some(timeout))
        .timeout_per_read(Some(timeout))
        .timeout_per_write(Some(timeout))
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

/// Shared connection-pooling HTTP agent keyed by per-request `timeout`, so
/// repeated grants and range transfers reuse warm TCP+TLS sockets without
/// cross-request redirects or status-as-error mangling.
pub(crate) fn shared_agent(timeout: Duration) -> ureq::Agent {
    let mut cache = SHARED_AGENTS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(agent) = cache.get(&timeout) {
        return agent.clone();
    }
    let agent = make_agent(timeout);
    if cache.len() < MAX_CACHED_AGENTS {
        cache.insert(timeout, agent.clone());
    }
    agent
}

/// [`FileTransfer`] over a database's grants and its announced store.
pub struct StoreTransfer {
    pub(crate) grants: Arc<dyn TransferGrants>,
    pub(crate) server: url::Origin,
    pub(crate) store: StoreSlot,
    pub(crate) config: TransferConfig,
    pub(crate) agent: ureq::Agent,
}

impl StoreTransfer {
    /// A transfer for the database mounted at `base_url`, whose server
    /// announces its store into `store`.
    pub fn new(
        grants: Arc<dyn TransferGrants>,
        base_url: &str,
        store: StoreSlot,
        config: TransferConfig,
    ) -> Result<StoreTransfer, ReplicaError> {
        let server = url::Url::parse(base_url)
            .map_err(|error| ReplicaError::Client(format!("the server's address: {error}")))?
            .origin();
        let agent = shared_agent(config.request_timeout);
        Ok(StoreTransfer {
            grants,
            server,
            store,
            config,
            agent,
        })
    }

    /// `url`, if the origin rule allows it; else [`FOREIGN`].
    pub(crate) fn checked(&self, url: &str) -> Result<url::Url, ReplicaError> {
        let parsed = url::Url::parse(url).map_err(|_| foreign())?;
        if blob_url_allowed(&parsed, &self.server, self.store.get().as_ref()) {
            Ok(parsed)
        } else {
            Err(foreign())
        }
    }
}

impl FileTransfer for StoreTransfer {
    fn upload(
        &self,
        file: &std::path::Path,
        media_type: Option<&str>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Uploaded, ReplicaError> {
        upload::run(self, file, media_type, upload::Scope::Generic, progress)
            .map(|stage| stage.upload)
    }

    fn download(
        &self,
        content_id: &str,
        size: u64,
        dest: &std::path::Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        download::run(self, content_id, None, None, size, dest, progress)
    }
}

impl ScopedFileTransfer for StoreTransfer {
    fn stage_put(
        &self,
        file: &std::path::Path,
        media_type: Option<&str>,
        target: UploadTarget<'_>,
        handoff: Option<&std::path::Path>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<StagedPut, ReplicaError> {
        upload::run(
            self,
            file,
            media_type,
            upload::Scope::Put(target, handoff),
            progress,
        )
    }

    fn holds(
        &self,
        content_id: &str,
        size: u64,
        target: UploadTarget<'_>,
    ) -> Result<bool, ReplicaError> {
        let ask = UploadAsk {
            target: Some(target),
            content_id,
            size,
            media_type: None,
            part_bytes: 0,
            parts: &[],
        };
        match self.grants.grant_upload(&ask) {
            Ok(grant) => Ok(grant == UploadGrant::Present),
            // Bytes that are not there are refused where they go in parts and none is named.
            // A target that is not there is refused before anybody looks for them.
            Err(ReplicaError::Remote { code, message, .. })
                if self.config.part_size(size) > 0
                    && code == "files.invalid_request"
                    && !message.contains("target") =>
            {
                Ok(false)
            }
            Err(error) => Err(error),
        }
    }

    fn recover_put(
        &self,
        handoff: &std::path::Path,
        content_id: &str,
        size: u64,
    ) -> Result<Option<StagedPut>, ReplicaError> {
        upload::recover(self, handoff, content_id, size)
    }

    fn confirm_put(
        &self,
        plan: &mut PlacementPlan,
        content_id: &str,
        size: u64,
        media_type: Option<&str>,
        target: UploadTarget<'_>,
    ) -> Result<(), ReplicaError> {
        let ask = UploadAsk {
            content_id,
            size,
            target: Some(target),
            media_type,
            part_bytes: plan.part_bytes,
            parts: &plan.parts,
        };
        upload::confirm(self, &ask, &plan.plan_id, &mut plan.presence_unconfirmed)
    }

    fn upload_proposal(
        &self,
        file: &std::path::Path,
        media_type: Option<&str>,
        target: UploadTarget<'_>,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Uploaded, ReplicaError> {
        upload::run(
            self,
            file,
            media_type,
            upload::Scope::Proposal(target),
            progress,
        )
        .map(|stage| stage.upload)
    }

    fn download_file(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        size: u64,
        dest: &std::path::Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        download::run(
            self,
            content_id,
            Some(reference),
            None,
            size,
            dest,
            progress,
        )
    }

    fn download_into(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        size: u64,
        file: &mut std::fs::File,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        download::run_into(
            self,
            content_id,
            Some(reference),
            None,
            size,
            file,
            progress,
        )
    }

    fn grant_download(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
    ) -> Result<SignedUrl, ReplicaError> {
        self.grants.grant_download(content_id, Some(reference))
    }

    fn download_granted(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
        granted: SignedUrl,
        size: u64,
        dest: &std::path::Path,
        progress: &mut dyn FnMut(Progress),
    ) -> Result<Downloaded, ReplicaError> {
        download::run(
            self,
            content_id,
            Some(reference),
            Some(granted),
            size,
            dest,
            progress,
        )
    }

    fn prove_held(
        &self,
        content_id: &str,
        reference: DownloadReference<'_>,
    ) -> Result<(), ReplicaError> {
        self.grants
            .grant_download(content_id, Some(reference))
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Two separately constructed `HttpGrants` + `StoreTransfer` instances with
    /// the same timeout share the warm keep-alive socket pool instead of
    /// performing a fresh TCP handshake per request.
    #[test]
    fn shared_agent_reuses_keep_alive_connection_across_instances() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let addr = listener.local_addr().expect("addr");
        let accepts = Arc::new(AtomicUsize::new(0));
        let server_accepts = Arc::clone(&accepts);

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("one connection");
            server_accepts.fetch_add(1, Ordering::SeqCst);
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .expect("timeout");
            let mut reader = BufReader::new(stream.try_clone().expect("clone"));
            for n in 1..=2 {
                let mut content_len = 0usize;
                loop {
                    let mut line = String::new();
                    let read = reader.read_line(&mut line).expect("header line");
                    assert!(read > 0, "request {n} arrived on reused socket");
                    if line == "\r\n" || line == "\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().expect("content-length");
                        }
                    }
                }
                if content_len > 0 {
                    let mut body = vec![0u8; content_len];
                    reader.read_exact(&mut body).expect("body");
                }
                let payload =
                    format!("{{\"url\":\"http://{addr}/blob/{n}\",\"expiresAtMs\":1700000000000}}");
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{payload}",
                    payload.len()
                )
                .expect("response");
                stream.flush().expect("flush");
            }
        });

        let base = format!("http://{addr}/tgdrive");
        let timeout = Duration::from_millis(4_321);
        let dir = tempfile::tempdir().expect("dir");
        for n in 1..=2 {
            let grants = Arc::new(HttpGrants::new(&base, "tok", timeout).expect("grants"));
            let mut cfg = TransferConfig::contract(dir.path().join("plans"));
            cfg.request_timeout = timeout;
            let transfer =
                StoreTransfer::new(grants, &base, StoreSlot::default(), cfg).expect("transfer");
            let signed = transfer
                .grant_download(
                    "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
                    DownloadReference::Entry { entry_id: "e1" },
                )
                .expect("grant");
            assert_eq!(signed.url, format!("http://{addr}/blob/{n}"));
        }

        server.join().expect("server");
        assert_eq!(accepts.load(Ordering::SeqCst), 1);
    }
}
