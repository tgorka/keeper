//! The socket of the program that keeps the key (AD-12): where it is, who holds
//! it, and that nobody but this person's own programs gets a connection.
//!
//! It is the second of keeper's two sockets (D-43 as amended by D-118) and has
//! nothing in common with the first but its folder: no catalogue, no operation,
//! no dispatcher. What is said on it, and which of the person's programs may say
//! it, is `keeper-key`'s.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use keeper_wire_api::place::{clear_stale, effective_uid, prepare_wire_dir_for_key, PlaceError};
use keeper_wire_api::{DataLock, LockError};
use tokio::net::{UnixListener, UnixStream};

/// `<data dir>/wire/key.sock`, bound under `<data dir>/key.lock`. Both are let
/// go of when this is dropped.
pub struct KeySocket {
    listener: UnixListener,
    socket: PathBuf,
    lock: DataLock,
}

/// Why it is not bound.
#[derive(Debug)]
pub enum KeySocketError {
    /// Another program keeps the key of this data directory, or its lock could
    /// not be asked for. Two of them never run over one directory.
    Lock(LockError),
    Place(PlaceError),
    Bind {
        path: PathBuf,
        error: std::io::Error,
    },
}

impl std::fmt::Display for KeySocketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Lock(error) => error.fmt(f),
            Self::Place(error) => error.fmt(f),
            Self::Bind { path, error } => write!(f, "key_bind: {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for KeySocketError {}

impl KeySocket {
    /// Checks the data directory, takes the lock, clears a socket that a dead
    /// program left, binds, and leaves the socket to this user alone. Must run
    /// inside a tokio runtime.
    pub fn bind(data_dir: &Path, holder: &str) -> Result<Self, KeySocketError> {
        let lock = DataLock::acquire_key(data_dir, holder).map_err(KeySocketError::Lock)?;
        let socket = prepare_wire_dir_for_key(data_dir).map_err(KeySocketError::Place)?;
        clear_stale(&lock, &socket).map_err(KeySocketError::Place)?;
        let failed = |error| KeySocketError::Bind {
            path: socket.clone(),
            error,
        };
        let listener = UnixListener::bind(&socket).map_err(failed)?;
        std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))
            .map_err(failed)?;
        Ok(Self {
            listener,
            socket,
            lock,
        })
    }

    #[must_use]
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// The next connection of this user's. Another user's is dropped unread.
    /// Can be given up at any moment without losing a connection.
    pub async fn accept(&self) -> UnixStream {
        loop {
            let stream = match self.listener.accept().await {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::warn!(%error, "the key's line failed to accept");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                }
            };
            match stream.peer_cred() {
                Ok(peer) if peer.uid() == effective_uid() => return stream,
                Ok(peer) => tracing::warn!(
                    peer_uid = peer.uid(),
                    peer_pid = peer.pid(),
                    "the key's line refused a peer of another user"
                ),
                Err(error) => {
                    tracing::warn!(%error, "the key's line could not read who a peer is");
                }
            }
        }
    }
}

impl Drop for KeySocket {
    fn drop(&mut self) {
        // Under the lock, the socket at the path is ours.
        let _ = clear_stale(&self.lock, &self.socket);
    }
}
