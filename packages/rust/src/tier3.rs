//! Tier 3 Ecosystem & Moat Multipliers for native Rust OFCH CLI:
//! 1. Zero-config local diagnostics (`tsc`, `cargo check`, `go vet`, `ruff`/`pyright`) — 0 tokens when clean.
//! 2. Progressive-disclosure MCP client (`stdio` + HTTP JSON-RPC 2.0) — zero Turn-1 schema tax.
//! 3. ACP (Agent Client Protocol) stdio JSON-RPC 2.0 bridge for Zed, Neovim, VS Code, and T3 Code.

use crate::config::config_dir;
use crate::ui::{accent, amber, bold, dim, red, stdout_color, Theme};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

// ─────────────────────────────────────────────────────────────────────────────
// 1. Zero-Config Stack Diagnostics (delegated to shared `ofch_core::diag`)
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
pub use ofch_core::diag::detect_diag_tools;
pub use ofch_core::diag::{
    maybe_run_post_edit_diagnostics, run_local_diagnostics, snapshot_dirty_files,
};

pub fn print_diagnostics(cwd: &Path, theme: &Theme) {
    let c = stdout_color();
    let (results, _) = run_local_diagnostics(cwd);
    if results.is_empty() {
        println!("{}", dim("  No supported project checker detected (TS, Rust, Go, Python, Swift, Dart, Zig, Elixir, Ruby, PHP, Terraform).\n", c));
        return;
    }
    println!();
    for (stack, ok, snippet) in results {
        if ok {
            println!("  {} {} {}", accent("✓", theme, c), bold(stack, c), dim("clean", c));
        } else {
            println!("  {} {} {}", red("✗", c), bold(stack, c), red("errors found", c));
            for l in snippet.lines().take(10) {
                println!("    {} {}", dim("│", c), red(l, c));
            }
        }
    }
    println!();
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. Zero-Bloat Progressive MCP Client (stdio + HTTP JSON-RPC 2.0)
// ─────────────────────────────────────────────────────────────────────────────

pub fn mcp_config_path() -> PathBuf {
    config_dir().join("mcp.json")
}

pub fn load_mcp_servers() -> Map<String, Value> {
    fs::read_to_string(mcp_config_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("mcpServers").or(Some(&v)).and_then(|x| x.as_object()).cloned())
        .unwrap_or_default()
}

pub fn save_mcp_servers(servers: &Map<String, Value>) -> Result<(), String> {
    let p = mcp_config_path();
    let target = fs::canonicalize(&p).unwrap_or(p);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string_pretty(&json!({ "mcpServers": servers })).map_err(|e| e.to_string())? + "\n";
    fs::write(&target, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

pub fn mcp_server_names() -> Vec<String> {
    load_mcp_servers().keys().cloned().collect()
}

fn mcp_rpc_call(server_cfg: &Value, method: &str, params: Value) -> Result<Value, String> {
    // HTTP MCP transport
    if let Some(url) = server_cfg.get("url").and_then(|v| v.as_str()) {
        let client = Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
        let mut req = client.post(url).header("Content-Type", "application/json");
        if let Some(hdrs) = server_cfg.get("headers").and_then(|v| v.as_object()) {
            for (k, v) in hdrs {
                if let Some(s) = v.as_str() {
                    req = req.header(k.as_str(), s);
                }
            }
        }
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let resp = req.json(&body).send().map_err(|e| e.to_string())?;
        if !resp.status().is_success() {
            return Err(format!("HTTP {}: {}", resp.status(), resp.text().unwrap_or_default()));
        }
        let val: Value = resp.json().map_err(|e| e.to_string())?;
        if let Some(err) = val.get("error") {
            return Err(format!("MCP error: {err}"));
        }
        return Ok(val.get("result").cloned().unwrap_or(val));
    }

    // Stdio MCP transport
    let cmd = server_cfg.get("command").and_then(|v| v.as_str()).ok_or("MCP server missing `command` or `url`")?;
    let args: Vec<String> = server_cfg
        .get("args")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();

    let mut command = Command::new(cmd);
    command.args(&args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(env_map) = server_cfg.get("env").and_then(|v| v.as_object()) {
        for (k, v) in env_map {
            if let Some(s) = v.as_str() {
                command.env(k, s);
            }
        }
    }
    let mut child = command.spawn().map_err(|e| format!("Failed spawning MCP server `{cmd}`: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("No stdin")?;
    let stdout = child.stdout.take().ok_or("No stdout")?;
    let mut reader = BufReader::new(stdout);

    // 1. MCP initialize handshake
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "ofch", "version": env!("CARGO_PKG_VERSION") }
        }
    });
    writeln!(stdin, "{init_req}").map_err(|e| e.to_string())?;
    let mut line = String::new();
    let _ = reader.read_line(&mut line);

    // 2. notifications/initialized + actual call
    writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).map_err(|e| e.to_string())?;
    let rpc = json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params });
    writeln!(stdin, "{rpc}").map_err(|e| e.to_string())?;
    let _ = stdin.flush();

    let mut resp_val = Value::Null;
    for _ in 0..20 {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
            if v.get("id") == Some(&json!(2)) {
                resp_val = v;
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    if let Some(err) = resp_val.get("error") {
        return Err(format!("MCP error: {err}"));
    }
    Ok(resp_val.get("result").cloned().unwrap_or(resp_val))
}

pub fn cmd_mcp(args: &[String], theme: &Theme) {
    let c = stdout_color();
    let sub = args.first().map(|s| s.as_str()).unwrap_or("list");
    match sub {
        "list" => {
            let servers = load_mcp_servers();
            if servers.is_empty() {
                println!("\n  {} No MCP servers configured in {}", dim("○", c), dim(&mcp_config_path().display().to_string(), c));
                println!("  {} {}", dim("Add one:", c), bold("ofch mcp add <name> <url-or-command> [args...]", c));
                println!();
                return;
            }
            println!("\n  {} {}\n", bold("Configured MCP Servers", c), dim("(zero Turn-1 schema bloat — called on demand)", c));
            for (name, cfg) in &servers {
                let target = cfg
                    .get("url")
                    .and_then(|v| v.as_str())
                    .map(|u| format!("http: {u}"))
                    .unwrap_or_else(|| {
                        let cmd = cfg.get("command").and_then(|v| v.as_str()).unwrap_or("");
                        let a: Vec<&str> = cfg.get("args").and_then(|v| v.as_array()).map(|arr| arr.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
                        format!("stdio: {cmd} {}", a.join(" "))
                    });
                println!("  {} {}  {}", accent("●", theme, c), bold(name, c), dim(&target, c));
            }
            println!();
        }
        "add" if args.len() >= 3 => {
            let name = &args[1];
            let target = &args[2];
            let mut servers = load_mcp_servers();
            let entry = if target.starts_with("http://") || target.starts_with("https://") {
                json!({ "url": target })
            } else {
                json!({ "command": target, "args": &args[3..] })
            };
            servers.insert(name.clone(), entry);
            match save_mcp_servers(&servers) {
                Ok(()) => println!("{} Added MCP server {} to {}", accent("✓", theme, c), bold(name, c), dim(&mcp_config_path().display().to_string(), c)),
                Err(e) => eprintln!("{} Failed saving MCP config: {e}", red("✗", c)),
            }
        }
        "remove" | "rm" if args.len() >= 2 => {
            let name = &args[1];
            let mut servers = load_mcp_servers();
            if servers.remove(name).is_some() {
                let _ = save_mcp_servers(&servers);
                println!("{} Removed MCP server {}.", accent("✓", theme, c), bold(name, c));
            } else {
                println!("{} MCP server `{name}` not found.", amber("!", c));
            }
        }
        "tools" if args.len() >= 2 => {
            let name = &args[1];
            let servers = load_mcp_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return;
            };
            match mcp_rpc_call(cfg, "tools/list", json!({})) {
                Ok(res) => {
                    if let Some(tools) = res.get("tools").and_then(|v| v.as_array()) {
                        println!("\n  {} ({} tools)\n", bold(name, c), tools.len());
                        for t in tools {
                            let tn = t.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let td = t.get("description").and_then(|v| v.as_str()).unwrap_or("");
                            println!("  {} {}  {}", accent("•", theme, c), bold(tn, c), dim(&td.chars().take(80).collect::<String>(), c));
                        }
                        println!();
                    } else {
                        println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default());
                    }
                }
                Err(e) => eprintln!("{} {e}", red("✗", c)),
            }
        }
        "call" if args.len() >= 3 => {
            let name = &args[1];
            let tool = &args[2];
            let raw_args = args.get(3).map(|s| s.as_str()).unwrap_or("{}");
            let parsed_args: Value = serde_json::from_str(raw_args).unwrap_or_else(|_| json!({}));
            let servers = load_mcp_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return;
            };
            match mcp_rpc_call(cfg, "tools/call", json!({ "name": tool, "arguments": parsed_args })) {
                Ok(res) => println!("{}", serde_json::to_string_pretty(&res).unwrap_or_default()),
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!("Usage: ofch mcp <list | add <name> <url|cmd> [args...] | remove <name> | tools <name> | call <name> <tool> [json]>");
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

/// `run_prompt(session_id, cwd, prompt, cancel)` runs one prompt to completion. Stdin is read on
/// its own thread so that `session/cancel` is seen while a prompt is running.
pub fn run_acp_bridge<F>(default_cwd: PathBuf, mut run_prompt: F)
where
    F: FnMut(&str, &Path, &str, Arc<AtomicBool>) -> Result<(String, f64), String>,
{
    let sessions: Arc<Mutex<HashMap<String, AcpSession>>> = Arc::new(Mutex::new(HashMap::new()));
    let (tx, rx) = mpsc::channel::<(Value, Arc<AtomicBool>)>();
    let reader_sessions = sessions.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(req) = serde_json::from_str::<Value>(line.trim()) else { continue };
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
            if tx.send((req, cancel)).is_err() {
                break;
            }
        }
    });

    let mut stdout = std::io::stdout();
    for (req, cancel) in rx {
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
