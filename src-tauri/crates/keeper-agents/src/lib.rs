//! Agents — named souls that live in a drive and work in its sessions
//! (Epics 89–99, `ARCHITECTURE-AGENTS.md`).
//!
//! An agent is a soul and a home drive running on a provider bot (AD-360):
//! "bot" stays the provider's word ([`bots`]), and an agent *runs on* one.
//! Everything in this crate is pure decision logic over text the host read —
//! zero `keeper-core`, zero `rusqlite`, Tauri-free, and Matrix-free — except
//! the session log's writer and reader, which own their own log files (AD-366).

pub mod agentd;
pub mod approval;
pub mod bots;
pub mod card;
pub mod console;
pub mod drive;
pub mod drive_write;
pub mod home;
pub mod id;
pub mod knowledge;
pub mod kvm;
pub mod label;
pub mod log;
pub mod mcp;
pub mod model;
pub mod mount;
pub mod paseo;
pub mod redact;
pub mod run;
pub mod screen;
pub mod seed;
pub mod session;
pub mod session_constants;
pub mod soul;
pub mod tier;
pub mod vm;
pub mod web_search;
pub mod zone;

pub use session_constants::{
    KindTag, ACTIVE_DIR, ARCHIVE_DIR, ARTIFACTS_DIR, KINDS, TASK_STATUS_KEY, WORKSPACE_DIR,
};
