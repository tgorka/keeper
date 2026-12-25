//! `keeper-core` — the tauri-free, Matrix-free hexagon (AD-6).
//!
//! Owns keeper's IPC view models, platform ports, local archive, registry,
//! and local agent glue. It reaches the OS only through the
//! [`platform::Platform`] port and carries neither `tauri` nor `matrix-sdk`
//! anywhere in its tree. The Matrix layer lives in `keeper-matrix`; the
//! recording/transcription/voice domains live in `keeper-recordings`; the
//! sessions domain and local session index live in `keeper-sessions`; the
//! `keeper` shell holds only IPC/plugin/protocol glue.

pub mod agents;
pub mod agents_cleanup;
pub mod archive;
pub mod asset_url;
pub mod bots;
pub mod capture;
pub mod chat;
pub mod config;
pub mod container;
pub mod demo;
pub mod device_name;
pub mod disclosure;
pub mod egress;
pub mod error;
pub mod failure;
pub mod file_asset;
pub mod file_properties;
pub mod forges;
pub mod org_account;
pub mod palette;
pub mod panels;
pub mod platform;
pub mod providers;
pub mod registry;
pub mod release_check;
pub mod sign_in_link;
pub use keeper_notes::size;
pub mod update;
pub mod vault_link;
pub mod vm;
