//! Tier 3 Ecosystem & Moat Multipliers for native Rust OFCH CLI:
//! 1. Zero-config local diagnostics (`tsc`, `cargo check`, `go vet`, `ruff`/`pyright`) — 0 tokens when clean.
//! 2. Progressive-disclosure MCP client (`stdio` + Streamable HTTP) — zero Turn-1 schema tax.
//! 3. ACP (Agent Client Protocol) stdio JSON-RPC 2.0 bridge for Zed, Neovim, VS Code, and T3 Code.

use crate::ui::{accent, amber, bold, dim, red, stdout_color, Theme};
use ofch_core::mcp::{self, Launch, LoginUi};
use ofch_core::{mcp_auth, mcp_host};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};

// ─────────────────────────────────────────────────────────────────────────────
// 1. Zero-Config Stack Diagnostics (delegated to shared `ofch_core::diag`)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
pub use ofch_core::diag::detect_diag_tools;
pub use ofch_core::diag::{
    maybe_run_post_edit_diagnostics, run_local_diagnostics, snapshot_dirty_files,
};

/// Returns true when all detected checks passed (or no checker matched), false when any check failed.
pub fn print_diagnostics(cwd: &Path, wrap: &[String], theme: &Theme) -> bool {
    let c = stdout_color();
    let (results, _) = run_local_diagnostics(cwd, wrap);
    if results.is_empty() {
        println!("{}", dim("  No supported project checker detected (TS, Rust, Go, Python, Swift, Dart, Zig, Elixir, Ruby, PHP, Terraform).\n", c));
        return true;
    }
    let mut all_ok = true;
    println!();
    for (stack, ok, snippet) in results {
        if ok {
            println!("  {} {} {}", accent("✓", theme, c), bold(stack, c), dim("clean", c));
        } else {
            all_ok = false;
            println!("  {} {} {}", red("✗", c), bold(stack, c), red("errors found", c));
            for l in snippet.lines().take(10) {
                println!("    {} {}", dim("│", c), red(l, c));
            }
        }
    }
    println!();
    all_ok
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. `ofch mcp` (the client itself is `ofch_core::mcp`)
// ─────────────────────────────────────────────────────────────────────────────

fn mcp_login(cfg: &Value, open: bool, theme: &Theme) -> Result<bool, String> {
    let c = stdout_color();
    let show = |page: &str| {
        let opened = open && crate::open_browser(page);
        println!("{} {}", accent("→", theme, c), if opened { "Finish the login in your browser. If it did not open, use this address:" } else { "Open this address in your browser:" });
        println!("\n{page}\n");
        println!("{}", dim("If the browser is on another computer, it ends on a page that does not load. Paste the address of that page here.", c));
    };
    let ui = LoginUi { open: &show, paste: true, cancel: &AtomicBool::new(false) };
    let person = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    mcp::login(cfg, person.then_some(&ui))
}

/// Logs in and shows the result. Returns false on an error.
fn run_mcp_login(name: &str, cfg: &Value, open: bool, quiet_without: bool, theme: &Theme) -> bool {
    let c = stdout_color();
    match mcp_login(cfg, open, theme) {
        Ok(false) if quiet_without => {}
        Ok(false) => println!("{} {} needs no login.", accent("✓", theme, c), bold(name, c)),
        Ok(true) => match mcp::tools(cfg, &Launch::default()) {
            Ok(tools) => println!("{} Logged in to {}. Tools: {}", accent("✓", theme, c), bold(name, c), tools.len()),
            Err(e) => {
                eprintln!("{} The login worked, but the server did not answer: {e}", red("✗", c));
                return false;
            }
        },
        Err(e) => {
            eprintln!("{} {e}", red("✗", c));
            return false;
        }
    }
    true
}

const MCP_USAGE: &str = "Usage: ofch mcp <list | add <name> <url|cmd> [args...] | remove <name> | login <name> [--no-browser] | logout <name> | tools <name> [tools or words] | call <name> <tool> [json]>";

pub fn cmd_mcp(args: &[String], theme: &Theme) -> i32 {
    let c = stdout_color();
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    if matches!(sub, "-h" | "--help" | "help") {
        println!("{MCP_USAGE}");
        return 0;
    }
    // Support `ofch mcp <subcommand> --help` / `-h` cleanly (except after `add <name> <cmd>` where flags may belong to the stdio command).
    let wants_sub_help = match sub {
        "add" => args.get(1).is_some_and(|a| matches!(a.as_str(), "-h" | "--help")),
        "list" | "remove" | "rm" | "login" | "logout" | "tools" | "call" => {
            args.iter().skip(1).any(|a| matches!(a.as_str(), "-h" | "--help"))
        }
        _ => false,
    };
    if wants_sub_help {
        println!("{MCP_USAGE}");
        return 0;
    }
    if let Some(code) = mcp_host::pass_on(args) {
        return code;
    }
    match sub {
        "list" => {
            if args.len() > 1 {
                eprintln!("{} Unknown option `{}` for `ofch mcp list`.\n{MCP_USAGE}", red("✗", c), args[1]);
                return 2;
            }
            let servers = mcp::load_servers();
            if servers.is_empty() {
                println!("\n  {} No MCP servers configured in {}", dim("○", c), dim(&mcp::config_path().display().to_string(), c));
                println!("  {} {}", dim("Add one:", c), bold("ofch mcp add <name> <url-or-command> [args...]", c));
                println!();
                return 0;
            }
            println!("\n  {} {}\n", bold("Configured MCP Servers", c), dim("(zero Turn-1 schema bloat — called on demand)", c));
            for (name, cfg) in &servers {
                let target = cfg
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(|u| format!("http: {u}{}", if mcp_auth::is_logged_in(u) { " · logged in" } else { "" }))
                    .unwrap_or_else(|| {
                        let cmd = cfg.get("command").and_then(|v| v.as_str()).unwrap_or("");
                        let a: Vec<&str> = cfg.get("args").and_then(|v| v.as_array()).map(|arr| arr.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
                        format!("stdio: {cmd} {}", a.join(" "))
                    });
                println!("  {} {}  {}", accent("●", theme, c), bold(name, c), dim(&target, c));
            }
            println!();
            0
        }
        "add" if args.len() >= 3 => {
            let name = &args[1];
            let target = &args[2];
            if !mcp::valid_name(name) {
                eprintln!("{} The name can only have letters, numbers, dots, dashes and underscores.", red("✗", c));
                return 1;
            }
            let mut servers = mcp::load_servers();
            let entry = if target.starts_with("http://") || target.starts_with("https://") {
                json!({ "url": target })
            } else {
                json!({ "command": target, "args": &args[3..] })
            };
            servers.insert(name.clone(), entry.clone());
            match mcp::save_servers(&servers) {
                Ok(()) => {
                    println!("{} Added MCP server {} to {}", accent("✓", theme, c), bold(name, c), dim(&mcp::config_path().display().to_string(), c));
                    let known = entry["url"].as_str().is_none_or(mcp_auth::is_logged_in);
                    if !known && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                        run_mcp_login(name, &entry, true, true, theme);
                    }
                    0
                }
                Err(e) => {
                    eprintln!("{} Failed saving MCP config: {e}", red("✗", c));
                    1
                }
            }
        }
        "remove" | "rm" if args.len() >= 2 => {
            if args.len() > 2 {
                eprintln!("{} Unexpected argument `{}` for `ofch mcp {sub}`.\n{MCP_USAGE}", red("✗", c), args[2]);
                return 2;
            }
            let name = &args[1];
            match mcp::remove_server(name) {
                Ok(true) => {
                    println!("{} Removed MCP server {}.", accent("✓", theme, c), bold(name, c));
                    0
                }
                Ok(false) => {
                    eprintln!("{} MCP server `{name}` not found.", amber("!", c));
                    1
                }
                Err(e) => {
                    eprintln!("{} Failed saving MCP config: {e}", red("✗", c));
                    1
                }
            }
        }
        "login" | "logout" if args.len() >= 2 => {
            if sub == "logout" && args.len() > 2 {
                eprintln!("{} Unexpected argument `{}` for `ofch mcp logout`.\n{MCP_USAGE}", red("✗", c), args[2]);
                return 2;
            }
            if sub == "login" {
                for extra in &args[2..] {
                    if extra != "--no-browser" {
                        eprintln!("{} Unknown option `{extra}` for `ofch mcp login`.\n{MCP_USAGE}", red("✗", c));
                        return 2;
                    }
                }
            }
            let name = &args[1];
            let servers = mcp::load_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return 1;
            };
            if sub == "login" {
                let open = !args.iter().any(|a| a == "--no-browser");
                return if run_mcp_login(name, cfg, open, false, theme) { 0 } else { 1 };
            }
            match mcp_auth::logout(cfg["url"].as_str().unwrap_or_default()) {
                Ok(true) => {
                    println!("{} Logged out of {}.", accent("✓", theme, c), bold(name, c));
                    0
                }
                Ok(false) => {
                    println!("{} You are not logged in to `{name}`.", amber("!", c));
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    1
                }
            }
        }
        "tools" if args.len() >= 2 => {
            let name = &args[1];
            let servers = mcp::load_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return 1;
            };
            let max_desc = if std::io::stdout().is_terminal() { 80 } else { 200 };
            match mcp::tools(cfg, &Launch::default()) {
                Ok(tools) => {
                    println!("{}", mcp::describe_tools(name, &tools, &args[2..], max_desc));
                    0
                }
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    1
                }
            }
        }
        "call" if args.len() >= 3 => {
            let name = &args[1];
            let tool = &args[2];
            let raw_args = args.get(3).map(|s| s.as_str()).unwrap_or("{}");
            let parsed_args: Value = match serde_json::from_str(raw_args) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{} The parameters are not valid JSON: {e}", red("✗", c));
                    return 1;
                }
            };
            let servers = mcp::load_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return 1;
            };
            match mcp::call(cfg, tool, &parsed_args, &Launch::default()) {
                Ok(res) => {
                    let (text, failed) = mcp::result_text(&res);
                    println!("{text}");
                    if failed { 1 } else { 0 }
                }
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    1
                }
            }
        }
        "add" | "remove" | "rm" | "login" | "logout" | "tools" | "call" => {
            eprintln!("{} Missing required arguments for `ofch mcp {sub}`.\n{MCP_USAGE}", red("✗", c));
            2
        }
        _ => {
            eprintln!("{} Unknown MCP subcommand `{sub}`.\n{MCP_USAGE}", red("✗", c));
            2
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. ACP (Agent Client Protocol) Stdio JSON-RPC 2.0 Bridge (Zed / VS Code / T3 Code)
// ─────────────────────────────────────────────────────────────────────────────

struct AcpSession {
    cwd: PathBuf,
    /// Cancel flags of prompts that are running or waiting for this session
    prompts: Vec<Arc<AtomicBool>>,
}

enum AcpMsg {
    Request(Value, Arc<AtomicBool>),
    ParseError(String),
}

/// `run_prompt(session_id, cwd, prompt, cancel)` runs one prompt to completion. Stdin is read on
/// its own thread so that `session/cancel` is seen while a prompt is running.
pub fn run_acp_bridge<F>(default_cwd: PathBuf, mut run_prompt: F)
where
    F: FnMut(&str, &Path, &str, Arc<AtomicBool>) -> Result<(String, f64), String>,
{
    let sessions: Arc<Mutex<HashMap<String, AcpSession>>> = Arc::new(Mutex::new(HashMap::new()));
    let (tx, rx) = mpsc::channel::<AcpMsg>();
    let reader_sessions = sessions.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let req = match serde_json::from_str::<Value>(trimmed) {
                Ok(v) => v,
                Err(e) => {
                    if tx.send(AcpMsg::ParseError(format!("Parse error: {e}"))).is_err() {
                        break;
                    }
                    continue;
                }
            };
            let method = req["method"].as_str().unwrap_or("");
            let session_id = req.pointer("/params/sessionId").and_then(|v| v.as_str()).unwrap_or("");
            let cancel = Arc::new(AtomicBool::new(false));
            if let Some(s) = reader_sessions.lock().unwrap().get_mut(session_id) {
                match method {
                    "session/cancel" => s.prompts.iter().for_each(|c| c.store(true, Ordering::Relaxed)),
                    "session/prompt" => s.prompts.push(cancel.clone()),
                    _ => {}
                }
            }
            if tx.send(AcpMsg::Request(req, cancel)).is_err() {
                break;
            }
        }
    });

    let mut stdout = std::io::stdout();
    for msg in rx {
        let (req, cancel) = match msg {
            AcpMsg::ParseError(message) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": message }
                });
                let _ = writeln!(stdout, "{err_resp}");
                let _ = stdout.flush();
                continue;
            }
            AcpMsg::Request(req, cancel) => (req, cancel),
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(|v| v.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or_else(|| json!({}));
        let invalid = |msg: String| json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": msg } });

        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": 1,
                    "agentInfo": { "name": "ofch", "version": env!("CARGO_PKG_VERSION") },
                    "agentCapabilities": { "loadSession": false }
                }
            }),
            "session/new" => {
                let cwd = params.get("cwd").and_then(|v| v.as_str()).map(PathBuf::from).unwrap_or_else(|| default_cwd.clone());
                if cwd.is_absolute() && cwd.is_dir() {
                    let session_id = format!("ofch-acp-{}", crate::config::make_session_id());
                    sessions.lock().unwrap().insert(session_id.clone(), AcpSession { cwd, prompts: Vec::new() });
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "sessionId": session_id }
                    })
                } else {
                    invalid(format!("cwd must be an existing absolute directory: {}", cwd.display()))
                }
            }
            "session/prompt" => {
                let prompt_text = params
                    .get("prompt")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                    .or_else(|| params.get("text").and_then(|v| v.as_str()).map(String::from))
                    .unwrap_or_default();

                let session_id = params.get("sessionId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let cwd = sessions.lock().unwrap().get(&session_id).map(|s| s.cwd.clone());
                let result = match cwd {
                    None => None,
                    Some(_) if cancel.load(Ordering::Relaxed) => Some(Err(String::new())),
                    Some(cwd) => Some(run_prompt(&session_id, &cwd, &prompt_text, cancel.clone())),
                };
                if let Some(s) = sessions.lock().unwrap().get_mut(&session_id) {
                    s.prompts.retain(|c| !Arc::ptr_eq(c, &cancel));
                }

                match result {
                    None => invalid(format!("Unknown sessionId: {session_id}")),
                    // ACP answers a cancelled prompt with a normal result, not an error
                    Some(_) if cancel.load(Ordering::Relaxed) => {
                        json!({ "jsonrpc": "2.0", "id": id, "result": { "stopReason": "cancelled" } })
                    }
                    Some(Ok((reply, cost_usd))) => {
                        let notif = json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": session_id,
                                "update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": { "type": "text", "text": reply }
                                }
                            }
                        });
                        let _ = writeln!(stdout, "{notif}");
                        let _ = stdout.flush();
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": { "stopReason": "end_turn", "costUsd": cost_usd }
                        })
                    }
                    Some(Err(err)) => json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": err }
                    }),
                }
            }
            "session/cancel" => json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("Method not found: {method}") }
            }),
        };
        if !id.is_null() {
            let _ = writeln!(stdout, "{resp}");
            let _ = stdout.flush();
        }
    }
}
