//! Non-secret control protocol between `keeperd` (`unlock_host`) and the
//! standalone unlock window (`unlock_mode`) over `KEEPER_UNLOCK_CTRL_FD`.
//!
//! No key byte (`K`, `P`, or `R`) ever crosses this channel. On `RetryService`,
//! `keeperd` may attach a freshly lent `keeper-key` socket descriptor via
//! `SCM_RIGHTS` (`MSG_CMSG_CLOEXEC`) alongside `CtrlToUnlock::State`.

use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd as _, BorrowedFd, OwnedFd};
use std::time::Duration;

use rustix::net::{
    recvmsg, sendmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use tokio::io::Interest;
use tokio::net::UnixStream;

/// Maximum JSON control frame body size (8 KiB; messages hold only enum tags).
const MAX_FRAME_LEN: usize = 8 * 1024;

/// Default write deadline for non-secret control frames (`send_ctrl`).
pub const DEFAULT_CTRL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Non-secret diagnostic state for the unlock / recovery window (`screens.md`
/// rows 01–07, 51–53, 58, 59, 64–68).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnlockDiag {
    /// Healthy locked envelope and reachable `keeper-key` (screens 01–06).
    Ready,
    /// `keeper-key.service` (`wire/key.sock`) is unreachable (screen 07).
    ServiceUnavailable,
    /// Envelope missing or unreadable while protection stands (screen 53).
    EnvelopeMissing,
    /// Envelope damaged / malformed (screen 58).
    EnvelopeDamaged,
    /// Envelope older than latch (screen 59).
    EnvelopeOlder,
    /// Latch differs from envelope or is damaged (screen 59).
    LatchDiffers,
    /// Envelope or latch written by a newer/other keeper version.
    OtherVersion,
    /// Encrypted folder is older than the data directory (screen 64).
    FolderOlder,
    /// Data directory is older than the encrypted folder (screen 65).
    DirectoryOlder,
    /// Data directory and closed folder pair mismatch (screen 66).
    PairMismatch,
    /// Core store damaged or refused key after `keeper-key` opened (screen 67).
    StoreDamaged,
    /// Bare closed folder contains unexpected files (screen 68).
    BareFolderNotEmpty,
    /// Bare closed folder is missing its sentinel or is damaged.
    BareFolderDamaged,
    /// `gocryptfs` missing/too old or mount failed.
    MountUnavailable,
    /// No active login session to bind the key to.
    NoSession,
}

impl UnlockDiag {
    /// Map a `keeper-key` [`crate::Refusal`] into the corresponding diagnostic
    /// screen state, or `None` for a normal key refusal / transient state that
    /// stays on the key entry form.
    #[must_use]
    pub fn from_refusal(refusal: crate::Refusal) -> Option<Self> {
        match refusal {
            crate::Refusal::KeyRefused
            | crate::Refusal::Locked
            | crate::Refusal::Shutting
            | crate::Refusal::NeedsKey
            | crate::Refusal::NotUnderstood => None,
            crate::Refusal::Envelope => Some(Self::EnvelopeDamaged),
            crate::Refusal::NoSession => Some(Self::NoSession),
            crate::Refusal::BareFolderNotEmpty => Some(Self::BareFolderNotEmpty),
            crate::Refusal::BareFolderDamaged => Some(Self::BareFolderDamaged),
            crate::Refusal::FolderOlder => Some(Self::FolderOlder),
            crate::Refusal::DirectoryOlder => Some(Self::DirectoryOlder),
            crate::Refusal::OtherPair | crate::Refusal::PairDamaged => Some(Self::PairMismatch),
            crate::Refusal::GocryptfsTooOld | crate::Refusal::FolderMount => {
                Some(Self::MountUnavailable)
            }
        }
    }

    /// Map a read-only `keeper-vault` [`keeper_vault::VaultError`] into its
    /// diagnostic screen state.
    #[must_use]
    pub fn from_vault_error(error: &keeper_vault::VaultError) -> Self {
        match error {
            keeper_vault::VaultError::Recovery(keeper_vault::Recovery::EnvelopeMissing) => {
                Self::EnvelopeMissing
            }
            keeper_vault::VaultError::Recovery(keeper_vault::Recovery::EnvelopeDamaged) => {
                Self::EnvelopeDamaged
            }
            keeper_vault::VaultError::Recovery(keeper_vault::Recovery::EnvelopeOlder) => {
                Self::EnvelopeOlder
            }
            keeper_vault::VaultError::Recovery(keeper_vault::Recovery::LatchDiffers) => {
                Self::LatchDiffers
            }
            keeper_vault::VaultError::OtherVersion { .. }
            | keeper_vault::VaultError::Format(keeper_vault::FormatError::Unknown) => {
                Self::OtherVersion
            }
            keeper_vault::VaultError::Unreadable { file: "latch", .. } => Self::LatchDiffers,
            _ => Self::EnvelopeDamaged,
        }
    }
}

/// Messages sent from `keeperd` to `unlock_mode` (zero secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum CtrlToUnlock {
    /// Initial state or refreshed diagnostic state (optionally accompanied by a
    /// freshly lent `keeper-key` fd via `SCM_RIGHTS`).
    State {
        diag: UnlockDiag,
        has_key_line: bool,
    },
    /// Raise and focus the unlock window.
    Focus,
    /// `keeperd` opened its stores and spawned the real `keeper` window; exit 0.
    Opened,
    /// `keeperd` failed to open stores and rolled back to `State::Locked`.
    Failed { diag: UnlockDiag },
    /// `keeperd` is shutting down or transitioning; exit 0.
    Close,
}

/// Messages sent from `unlock_mode` to `keeperd` (zero secrets).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum UnlockToCtrl {
    /// User clicked "Try again" on Screen 07: probe `wire/key.sock` ONLY
    /// (never invoke `systemctl start`).
    RetryService,
    /// User clicked "Check again" on a read-only recovery diagnostic screen.
    CheckAgain,
    /// This unlock child successfully unwrapped `P`/`R` and `keeper-key`
    /// accepted `K` on `Handing::give` for `attempt_id`. Used by `keeperd` to
    /// bind `fresh_unlock = true` strictly to this child's completed attempt.
    KeyAccepted { attempt_id: u64 },
}

/// Send one length-prefixed JSON control message over `stream`, optionally
/// attaching one descriptor via `SCM_RIGHTS`, bounded by
/// [`DEFAULT_CTRL_WRITE_TIMEOUT`].
pub async fn send_ctrl<T: Serialize>(
    stream: &UnixStream,
    msg: &T,
    attached_fd: Option<BorrowedFd<'_>>,
) -> io::Result<()> {
    send_ctrl_timeout(stream, msg, attached_fd, DEFAULT_CTRL_WRITE_TIMEOUT).await
}

/// Send one length-prefixed JSON control message over `stream`, optionally
/// attaching one descriptor via `SCM_RIGHTS`, bounded by `timeout`.
///
/// Uses Tokio's non-blocking readiness (`Interest::WRITABLE`) with
/// `MSG_DONTWAIT | MSG_NOSIGNAL` so a stalled/unreading peer never blocks a
/// worker thread or leaks a `spawn_blocking` thread on timeout.
pub async fn send_ctrl_timeout<T: Serialize>(
    stream: &UnixStream,
    msg: &T,
    attached_fd: Option<BorrowedFd<'_>>,
    timeout: Duration,
) -> io::Result<()> {
    let payload = serde_json::to_vec(msg)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if payload.is_empty() || payload.len() > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "control frame exceeds maximum length",
        ));
    }
    let len = u32::try_from(payload.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "control frame too large"))?;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);

    let write_all = async {
        let mut offset = 0;
        let mut fd_to_send = attached_fd;
        while offset < frame.len() {
            let written = match stream
                .async_io(Interest::WRITABLE, || {
                    let slice = [IoSlice::new(&frame[offset..])];
                    let fds = fd_to_send.map(|fd| [fd]);
                    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                    let mut control = SendAncillaryBuffer::new(&mut space);
                    if let Some(ref fds) = fds {
                        if !control.push(SendAncillaryMessage::ScmRights(fds)) {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidInput,
                                "control message buffer too small for fd",
                            ));
                        }
                    }
                    sendmsg(
                        stream.as_fd(),
                        &slice,
                        &mut control,
                        SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
                    )
                    .map_err(io::Error::from)
                })
                .await
            {
                Ok(written) => written,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "unlock control peer closed during write",
                ));
            }
            fd_to_send = None;
            offset += written;
        }
        Ok(())
    };

    tokio::time::timeout(timeout, write_all)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "unlock control write timed out"))?
}

/// Cancel-safe frame reader for [`send_ctrl`] / [`recv_ctrl`] streams.
///
/// Holds partial header, payload, and `SCM_RIGHTS` state across `tokio::select!`
/// cancellations so concurrent outbound writes can never drop bytes or lose an
/// attached descriptor from an in-progress inbound frame.
#[derive(Default)]
pub struct CtrlReader {
    head: [u8; 4],
    head_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
    fds: Vec<OwnedFd>,
}

impl CtrlReader {
    fn reset(&mut self) {
        self.head = [0u8; 4];
        self.head_read = 0;
        self.payload.clear();
        self.payload_read = 0;
        self.fds.clear();
    }

    async fn read_chunk(stream: &UnixStream, buf: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
        stream
            .async_io(Interest::READABLE, || {
                let mut iov = [IoSliceMut::new(buf)];
                let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(4))];
                let mut control = RecvAncillaryBuffer::new(&mut space);
                let ret = recvmsg(
                    stream.as_fd(),
                    &mut iov,
                    &mut control,
                    RecvFlags::CMSG_CLOEXEC,
                )
                .map_err(io::Error::from)?;
                if ret.flags.contains(ReturnFlags::CTRUNC) {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "unlock control message truncated (MSG_CTRUNC)",
                    ));
                }
                let mut batch = Vec::new();
                for cmsg in control.drain() {
                    if let RecvAncillaryMessage::ScmRights(fds) = cmsg {
                        batch.extend(fds);
                    }
                }
                Ok((ret.bytes, batch))
            })
            .await
    }

    /// Receive one length-prefixed JSON control message and at most one optional
    /// `SCM_RIGHTS` descriptor (`MSG_CMSG_CLOEXEC`). Cancel-safe when polled
    /// inside `tokio::select!`. Returns `Ok(None)` on clean EOF at a frame
    /// boundary.
    pub async fn recv<T: DeserializeOwned>(
        &mut self,
        stream: &UnixStream,
    ) -> io::Result<Option<(T, Option<OwnedFd>)>> {
        while self.head_read < 4 {
            let (got, batch) =
                match Self::read_chunk(stream, &mut self.head[self.head_read..]).await {
                    Ok(pair) => pair,
                    Err(error) => {
                        self.reset();
                        return Err(error);
                    }
                };
            self.fds.extend(batch);
            if self.fds.len() > 1 {
                self.reset();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unlock control message carried more than one descriptor",
                ));
            }
            if got == 0 {
                if self.head_read == 0 && self.fds.is_empty() {
                    return Ok(None);
                }
                self.reset();
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated unlock control header",
                ));
            }
            self.head_read += got;
        }

        if self.payload.is_empty() {
            let len = usize::try_from(u32::from_be_bytes(self.head)).map_err(|_| {
                self.reset();
                io::Error::new(io::ErrorKind::InvalidData, "invalid control frame length")
            })?;
            if len == 0 || len > MAX_FRAME_LEN {
                self.reset();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "control frame length out of bounds",
                ));
            }
            self.payload = vec![0u8; len];
            self.payload_read = 0;
        }

        while self.payload_read < self.payload.len() {
            let (got, batch) =
                match Self::read_chunk(stream, &mut self.payload[self.payload_read..]).await {
                    Ok(pair) => pair,
                    Err(error) => {
                        self.reset();
                        return Err(error);
                    }
                };
            self.fds.extend(batch);
            if self.fds.len() > 1 {
                self.reset();
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unlock control message carried more than one descriptor",
                ));
            }
            if got == 0 {
                self.reset();
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "truncated unlock control payload",
                ));
            }
            self.payload_read += got;
        }

        let payload = std::mem::take(&mut self.payload);
        let fd = self.fds.pop();
        self.reset();
        let msg: T = serde_json::from_slice(&payload)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        Ok(Some((msg, fd)))
    }
}

/// Receive one length-prefixed JSON control message and at most one optional
/// `SCM_RIGHTS` descriptor (`MSG_CMSG_CLOEXEC`). Returns `Ok(None)` on clean EOF.
///
/// For callers polling inside `tokio::select!`, keep a [`CtrlReader`] outside
/// the loop so partial frames survive branch cancellation.
pub async fn recv_ctrl<T: DeserializeOwned>(
    stream: &UnixStream,
) -> io::Result<Option<(T, Option<OwnedFd>)>> {
    CtrlReader::default().recv(stream).await
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::os::fd::AsRawFd as _;

    use super::*;

    #[tokio::test]
    async fn control_messages_round_trip_with_and_without_fd() {
        let (a, b) = UnixStream::pair().unwrap();
        let (pipe_r, _pipe_w) = std::io::pipe().unwrap();
        let pipe_fd = OwnedFd::from(pipe_r);

        send_ctrl(
            &a,
            &CtrlToUnlock::State {
                diag: UnlockDiag::Ready,
                has_key_line: true,
            },
            Some(pipe_fd.as_fd()),
        )
        .await
        .unwrap();

        let (msg, fd) = recv_ctrl::<CtrlToUnlock>(&b).await.unwrap().unwrap();
        assert_eq!(
            msg,
            CtrlToUnlock::State {
                diag: UnlockDiag::Ready,
                has_key_line: true
            }
        );
        let fd = fd.expect("attached fd received");
        assert!(fd.as_raw_fd() > 2);
        let flags = rustix::io::fcntl_getfd(&fd).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));

        send_ctrl(&b, &UnlockToCtrl::RetryService, None)
            .await
            .unwrap();
        let (reply, no_fd) = recv_ctrl::<UnlockToCtrl>(&a).await.unwrap().unwrap();
        assert_eq!(reply, UnlockToCtrl::RetryService);
        assert!(no_fd.is_none());

        send_ctrl(&b, &UnlockToCtrl::KeyAccepted { attempt_id: 7 }, None)
            .await
            .unwrap();
        let (reply, no_fd) = recv_ctrl::<UnlockToCtrl>(&a).await.unwrap().unwrap();
        assert_eq!(reply, UnlockToCtrl::KeyAccepted { attempt_id: 7 });
        assert!(no_fd.is_none());

        assert_eq!(
            UnlockDiag::from_refusal(crate::Refusal::FolderOlder),
            Some(UnlockDiag::FolderOlder)
        );
        assert_eq!(
            UnlockDiag::from_refusal(crate::Refusal::DirectoryOlder),
            Some(UnlockDiag::DirectoryOlder)
        );
        assert_eq!(
            UnlockDiag::from_refusal(crate::Refusal::OtherPair),
            Some(UnlockDiag::PairMismatch)
        );
        assert_eq!(
            UnlockDiag::from_refusal(crate::Refusal::BareFolderNotEmpty),
            Some(UnlockDiag::BareFolderNotEmpty)
        );

        drop(a);
        assert!(recv_ctrl::<CtrlToUnlock>(&b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn ctrl_reader_is_cancel_safe_across_partial_header_and_payload_in_select() {
        use tokio::io::AsyncWriteExt as _;

        let (mut writer, reader_stream) = UnixStream::pair().unwrap();
        let (pipe_r, _pipe_w) = std::io::pipe().unwrap();
        let pipe_fd = OwnedFd::from(pipe_r);

        let expected = CtrlToUnlock::State {
            diag: UnlockDiag::FolderOlder,
            has_key_line: true,
        };
        let payload = serde_json::to_vec(&expected).unwrap();
        let len_bytes = u32::try_from(payload.len()).unwrap().to_be_bytes();

        // Send only 2 header bytes + attached fd via sendmsg.
        writer
            .async_io(Interest::WRITABLE, || {
                let slice = [IoSlice::new(&len_bytes[..2])];
                let fds = [pipe_fd.as_fd()];
                let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
                let mut control = SendAncillaryBuffer::new(&mut space);
                assert!(control.push(SendAncillaryMessage::ScmRights(&fds)));
                sendmsg(writer.as_fd(), &slice, &mut control, SendFlags::NOSIGNAL)
                    .map_err(io::Error::from)
            })
            .await
            .unwrap();

        let mut ctrl_reader = CtrlReader::default();

        // Cancel `ctrl_reader.recv` mid-header via `tokio::select!`.
        let (tx1, mut rx1) = tokio::sync::mpsc::channel::<()>(1);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let _ = tx1.send(()).await;
        });
        tokio::select! {
            _ = ctrl_reader.recv::<CtrlToUnlock>(&reader_stream) => {
                panic!("incomplete header must not resolve");
            }
            _ = rx1.recv() => {}
        }

        // Send remaining 2 header bytes + first 5 bytes of payload, then cancel again mid-payload.
        writer.write_all(&len_bytes[2..]).await.unwrap();
        writer.write_all(&payload[..5]).await.unwrap();
        let (tx2, mut rx2) = tokio::sync::mpsc::channel::<()>(1);
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            let _ = tx2.send(()).await;
        });
        tokio::select! {
            _ = ctrl_reader.recv::<CtrlToUnlock>(&reader_stream) => {
                panic!("incomplete payload must not resolve");
            }
            _ = rx2.recv() => {}
        }

        // Send remaining payload bytes and resume reading on the same `CtrlReader`.
        writer.write_all(&payload[5..]).await.unwrap();
        let (got, got_fd) = ctrl_reader
            .recv::<CtrlToUnlock>(&reader_stream)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(got, expected);
        let got_fd = got_fd.expect("attached fd survived mid-header cancellation");
        assert!(got_fd.as_raw_fd() > 2);
        assert!(rustix::io::fcntl_getfd(&got_fd)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC));
    }

    #[tokio::test]
    async fn send_ctrl_timeout_returns_timed_out_when_peer_stalls_full_socket() {
        let (writer, _stalled_reader) = UnixStream::pair().unwrap();
        // Saturate the socket send buffer completely via direct non-blocking
        // kernel writes (4 KiB -> 64 B -> 1 B) so Tokio's cached readiness flag
        // cannot mask remaining partial buffer space while `_stalled_reader`
        // never reads.
        for chunk in [&[0x41u8; 4096][..], &[0x41u8; 64][..], &[0x41u8; 1][..]] {
            loop {
                match rustix::io::write(writer.as_fd(), chunk) {
                    Ok(0) => panic!("unexpected zero write"),
                    Ok(_) => continue,
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(err) => panic!("unexpected write error: {err}"),
                }
            }
        }

        let started = tokio::time::Instant::now();
        let err = send_ctrl_timeout(
            &writer,
            &CtrlToUnlock::Focus,
            None,
            Duration::from_millis(120),
        )
        .await
        .expect_err("write to stalled full socket must time out");
        assert_eq!(err.kind(), io::ErrorKind::TimedOut, "{err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "bounded write exceeded deadline: {:?}",
            started.elapsed()
        );
    }
}
