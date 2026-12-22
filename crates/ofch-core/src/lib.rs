//! Shared Rust core for OFCH CLI and OFCH Desktop (`oneAI-company/ofch`).
//!
//! Zero proprietary harness IP lives here — only deterministic local utilities:
//! - Smart post-edit local diagnostics (`diag`: 0ms on read turns, 0 tokens when clean)
//! - Per-session HMAC-SHA256 request signing (`signing`)
//! - Provider inference & verified Terminal-Bench 2.1 savings math (`provider`)

pub mod diag;
pub mod provider;
pub mod signing;
pub mod themes;
