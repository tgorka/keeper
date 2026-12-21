//! `keeper-core` — the tauri-free hexagon (AD-6).
//!
//! Owns keeper's Matrix state, IPC view models, and platform ports. It reaches
//! the OS only through the [`platform::Platform`] port and carries no `tauri`
//! dependency anywhere in its tree. New backend code defaults into this crate;
//! the `keeper` shell holds only IPC/plugin/protocol glue.

// matrix-sdk's deeply-nested async futures (Client build + Timeline subscribe)
// overflow rustc's default type-layout recursion depth; raise it for this crate.
#![recursion_limit = "256"]

pub mod account;
pub mod agents;
pub mod agents_cleanup;
pub mod archive;
pub mod asset_url;
pub mod auth;
pub mod backup;
pub mod badge;
pub mod bots;
pub mod bridge;
pub mod bridges;
pub mod capture;
pub mod chat;
pub mod config;
pub mod container;
pub mod demo;
pub mod device_name;
pub mod disclosure;
pub mod document;
pub mod drafts;
pub mod egress;
pub mod error;
pub mod failure;
pub mod file_asset;
pub mod file_properties;
pub mod forges;
pub mod hq;
pub mod inbox;
#[cfg(all(feature = "native-kce", any(target_os = "linux", target_os = "macos")))]
pub mod kce;
pub mod media;
pub mod notes;
pub mod notify;
pub mod oauth;
pub mod old_agent_rooms;
pub mod org_account;
pub mod palette;
pub mod panels;
pub mod platform;
pub mod providers;
pub mod recording;
pub mod registry;
pub mod release_check;
pub mod secret_file;
pub mod send;
pub mod sessions;
pub mod sign_in_link;
pub mod sign_in_sheet;
pub mod signals;
pub mod size;
pub mod telemetry;
pub mod text_file;
pub mod timeline;
pub mod toml_order;
pub mod transcription;
pub mod update;
pub mod vault_link;
pub mod verification;
pub mod vm;
pub mod voice;
pub mod voice_reach;
