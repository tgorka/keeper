//! `keeper-core` — the tauri-free, Matrix-free hexagon (AD-6).
//!
//! Owns keeper's IPC view models, platform ports, local archive, registry,
//! agents, notes, sessions, recording, and voice domains. It reaches the OS
//! only through the [`platform::Platform`] port and carries neither `tauri` nor
//! `matrix-sdk` anywhere in its tree. The Matrix layer lives in `keeper-matrix`;
//! the `keeper` shell holds only IPC/plugin/protocol glue.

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
pub mod document;
pub mod egress;
pub mod error;
pub mod failure;
pub mod file_asset;
pub mod file_properties;
pub mod forges;
pub mod hq;
pub mod notes;
pub mod oauth;
pub mod org_account;
pub mod palette;
pub mod panels;
pub mod platform;
pub mod providers;
pub mod recording;
pub mod registry;
pub mod release_check;
pub mod secret_file;
pub mod sessions;
pub mod sign_in_link;
pub mod sign_in_sheet;
pub mod size;
pub mod telemetry;
pub mod text_file;
pub mod toml_order;
pub mod transcription;
pub mod update;
pub mod vault_link;
pub mod vm;
pub mod voice;
pub mod voice_reach;
