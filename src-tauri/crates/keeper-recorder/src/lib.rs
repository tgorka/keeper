//! Screen and audio recording capture ports and Tauri-free session engine.
//!
//! This crate owns:
//! - the `keeper-rec` sidecar [`Recorder`](keeper_recordings::recording::Recorder) port
//!   ([`sidecar`]),
//! - the Linux GStreamer audio capture port ([`recorder_linux`]),
//! - the microphone of a dictation on Linux ([`dictation_linux`]),
//! - the pause/loudness control channel ([`pause`]),
//! - when a silent microphone is said out loud ([`silence`]),
//! - the Tauri-free recording session engine: destination resolution, folder
//!   scaffolding and retitling, recovered-session scanning, durability and
//!   archive seams, status/disk-guard folding, and recordings-root planning.
//!
//! The Tauri shell (`keeper`) stays a thin command/IPC adapter over this crate
//! and carries no direct `gstreamer` dependency.

pub mod destination;
#[cfg(target_os = "linux")]
pub mod dictation_linux;
pub mod durability;
pub mod error;
pub mod pause;
#[cfg(target_os = "linux")]
pub mod recorder_linux;
pub mod roots;
pub mod session;
pub mod sidecar;
pub mod silence;
pub mod status;
pub mod writers;

pub use error::{epoch_ms_now, plain_lock, recording_core_error_to_ipc, status_lock};
pub use pause::{Loudness, PauseCommand, PauseControl, PauseRequests};
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub use sidecar::DesktopRecorder;
pub use sidecar::MobileRecorder;
pub use silence::QuietAlarm;
