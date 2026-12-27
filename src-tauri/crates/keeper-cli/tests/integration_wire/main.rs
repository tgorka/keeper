#![allow(clippy::unwrap_used, clippy::expect_used)]

mod a2ui;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../a2ui_common/mod.rs"]
mod a2ui_common;
mod a2ui_graph;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod adapter;
mod app_composition;
mod atlas_facts;
mod atlas_open;
mod by_name;
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod handed;
mod mcp;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../mcp_common/mod.rs"]
mod mcp_common;
mod mcp_levels;
#[path = "../own_home/mod.rs"]
mod own_home;
mod packet_wire;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../reaped/mod.rs"]
mod reaped;
mod serve;
mod serve_live;
#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "../standin/mod.rs"]
mod standin;
mod window_show;
mod wire_cli;
