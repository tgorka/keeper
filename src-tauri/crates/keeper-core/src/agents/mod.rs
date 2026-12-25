//! Local seeding and push notification glue for agents.
//!
//! All pure agent domain logic (souls, homes, labels, approvals, runs, session
//! logs, MCP, KVM, screen, Paseo, web search, etc.) lives in `keeper-agents`,
//! and the local `.keeper/agents.db` session index lives in
//! `keeper-sessions::index`. What stays here is local seeding ([`seed`]) and
//! mobile/Matrix push ([`push`], [`unifiedpush`]).

pub mod push;
pub mod seed;
pub mod unifiedpush;
