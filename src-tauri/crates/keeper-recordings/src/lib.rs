//! `keeper-recordings` — Keeper recording, transcription, recordings archive,
//! and voice domains (tauri-free, matrix-free).
//!
//! One-way sibling of `keeper-core` and `keeper-notes`: carries neither
//! `tauri` nor `matrix-sdk` anywhere in its tree.

pub mod archive_recordings;
pub mod recording;
pub mod session_lock;
pub mod transcription;
pub mod voice;
pub mod voice_reach;
