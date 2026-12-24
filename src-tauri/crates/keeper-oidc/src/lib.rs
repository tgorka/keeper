//! `keeper-oidc` — OIDC/OAuth sign-in, flow registry, RFC 8252 loopback
//! listener, iOS sign-in sheet state machine, and setup QR rendering
//! (tauri-free, matrix-free).

pub mod attempt;
pub mod claims;
pub mod loopback;
pub mod oauth;
pub mod oidc;
pub mod providers;
pub mod restore;
pub(crate) mod session;
pub mod setup_qr;
pub mod sign_in_sheet;
