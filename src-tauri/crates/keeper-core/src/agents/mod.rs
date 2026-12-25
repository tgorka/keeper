//! Local SQLite and push notification glue for agents.
//!
//! All pure agent domain logic (souls, homes, labels, approvals, runs, session
//! logs, MCP, KVM, screen, Paseo, web search, etc.) lives in `keeper-agents`.
//! What stays here is the local `.keeper/` SQLite index ([`index`]), local
//! seeding ([`seed`]), and mobile/Matrix push ([`push`], [`unifiedpush`]).

pub mod index;
pub mod push;
pub mod seed;
pub mod unifiedpush;
