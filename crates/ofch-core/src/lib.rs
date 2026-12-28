//! Shared Rust core for OFCH CLI and OFCH Desktop (`oneAI-company/ofch`).
//!
//! Zero proprietary harness IP lives here — only deterministic local utilities:
//! - Smart post-edit local diagnostics (`diag`: 0ms on read turns, 0 tokens when clean)
//! - Per-session HMAC-SHA256 request signing (`signing`)
//! - Sandbox rules and secret redaction (`sandbox`), the repository's own rules (`rules`), image files (`images`)
//! - MCP client with browser login (`mcp`, `mcp_auth`), and the door between the agent's shell and it (`mcp_host`)
//! - Provider inference & verified Terminal-Bench 2.1 savings math (`provider`)

#[cfg(unix)]
pub mod bubblewrap;
pub mod customization;
pub mod diag;
pub mod images;
pub mod mcp;
pub mod mcp_auth;
pub mod mcp_host;
pub mod provider;
pub mod rules;
pub mod sandbox;
pub mod sessions;
pub mod signing;
pub mod skills;
pub mod themes;
pub mod validate;
