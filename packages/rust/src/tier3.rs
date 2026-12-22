//! Tier 3 Ecosystem & Moat Multipliers for native Rust OFCH CLI:
//! 1. Zero-config local diagnostics (`tsc`, `cargo check`, `go vet`, `ruff`/`pyright`) — 0 tokens when clean.
//! 2. Progressive-disclosure MCP client (`stdio` + Streamable HTTP) — zero Turn-1 schema tax.
//! 3. ACP (Agent Client Protocol) stdio JSON-RPC 2.0 bridge for Zed, Neovim, VS Code, and T3 Code.

use crate::config::config_dir;
use crate::mcp_auth;
use crate::ui::{accent, amber, bold, dim, red, stdout_color, Theme};
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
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

/// One MCP connection: `initialize` first, then any number of requests.
enum McpConnection {
    Http { client: Client, url: String, headers: Vec<(String, String)>, token: Option<String>, session: Option<String>, version: String },
    Stdio { child: Child, stdin: ChildStdin, reader: BufReader<ChildStdout> },
}

const MCP_VERSION: &str = "2025-06-18";

fn initialize_params() -> Value {
    json!({
        "protocolVersion": MCP_VERSION,
        "capabilities": {},
        "clientInfo": { "name": "ofch", "version": env!("CARGO_PKG_VERSION") }
    })
}

fn string_map(cfg: &Value, key: &str) -> Vec<(String, String)> {
    let Some(map) = cfg.get(key).and_then(|v| v.as_object()) else { return Vec::new() };
    map.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()
}

/// The answer to request `id` from a stream of server-sent events. The server may send other messages first and may
/// keep the stream open afterwards.
fn read_sse_answer(stream: impl BufRead, id: u64) -> Result<Value, String> {
    let mut data = String::new();
    for line in stream.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if let Some(part) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(part.strip_prefix(' ').unwrap_or(part));
        } else if line.is_empty() {
            match serde_json::from_str::<Value>(&data) {
                Ok(msg) if msg["id"] == json!(id) => return Ok(msg),
                _ => data.clear(),
            }
        }
    }
    match serde_json::from_str::<Value>(&data) {
        Ok(msg) if msg["id"] == json!(id) => Ok(msg),
        _ => Err("The MCP server closed the connection without an answer.".into()),
    }
}

impl McpConnection {
    fn open(cfg: &Value) -> Result<Self, String> {
        let mut conn = if let Some(url) = cfg.get("url").and_then(|v| v.as_str()) {
            let headers = string_map(cfg, "headers");
            let own_login = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
            McpConnection::Http {
                client: Client::builder().timeout(Duration::from_secs(120)).build().map_err(|e| e.to_string())?,
                url: url.to_string(),
                headers,
                token: if own_login { None } else { mcp_auth::token(url) },
                session: None,
                version: MCP_VERSION.to_string(),
            }
        } else {
            let cmd = cfg.get("command").and_then(|v| v.as_str()).ok_or("MCP server missing `command` or `url`")?;
            let args = cfg.get("args").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let mut child = Command::new(cmd)
                .args(args.iter().filter_map(|a| a.as_str()))
                .envs(string_map(cfg, "env"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Failed spawning MCP server `{cmd}`: {e}"))?;
            let stdin = child.stdin.take().ok_or("No stdin")?;
            let reader = BufReader::new(child.stdout.take().ok_or("No stdout")?);
            McpConnection::Stdio { child, stdin, reader }
        };
        let hello = conn.request(1, "initialize", initialize_params())?;
        if let (McpConnection::Http { version, .. }, Some(v)) = (&mut conn, hello["protocolVersion"].as_str()) {
            *version = v.to_string();
        }
        conn.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), None)?;
        Ok(conn)
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value, String> {
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = self.send(&msg, Some(id))?;
        match answer.get("error") {
            Some(err) => Err(format!("MCP error: {}", err["message"].as_str().map_or_else(|| err.to_string(), String::from))),
            None => Ok(answer.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    /// Send a message. With an `id`, wait for the answer to it.
    fn send(&mut self, msg: &Value, id: Option<u64>) -> Result<Value, String> {
        match self {
            McpConnection::Http { client, url, headers, token, session, version } => {
                let post = |token: &Option<String>| {
                    let mut req = client.post(url.as_str()).header("Accept", "application/json, text/event-stream");
                    if msg["method"] != json!("initialize") {
                        req = req.header("MCP-Protocol-Version", version.as_str());
                    }
                    if let Some(s) = &*session {
                        req = req.header("Mcp-Session-Id", s.as_str());
                    }
                    for (k, v) in headers.iter() {
                        req = req.header(k.as_str(), v.as_str());
                    }
                    if let Some(t) = token {
                        req = req.bearer_auth(t);
                    }
                    req.json(msg).send().map_err(|e| e.to_string())
                };
                let mut resp = post(token)?;
                if resp.status().as_u16() == 401 {
                    // The token can end early, for example after a password change
                    if let Some(new) = token.as_deref().and_then(|old| mcp_auth::renew(url, old).ok()) {
                        *token = Some(new);
                        resp = post(token)?;
                    }
                }
                let status = resp.status();
                if status.as_u16() == 401 {
                    return Err(login_hint(url));
                }
                if !status.is_success() {
                    let text: String = resp.text().unwrap_or_default().chars().take(400).collect();
                    return Err(format!("HTTP {status}: {text}"));
                }
                if let Some(s) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
                    *session = Some(s.to_string());
                }
                let Some(id) = id else { return Ok(Value::Null) };
                let is_stream = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|t| t.starts_with("text/event-stream"));
                if is_stream {
                    read_sse_answer(BufReader::new(resp), id)
                } else {
                    resp.json().map_err(|_| "This address did not answer like an MCP server.".to_string())
                }
            }
            McpConnection::Stdio { stdin, reader, .. } => {
                const STOPPED: &str = "The MCP server stopped without an answer. Run its command by hand to see why.";
                writeln!(stdin, "{msg}").and_then(|_| stdin.flush()).map_err(|_| STOPPED.to_string())?;
                let Some(id) = id else { return Ok(Value::Null) };
                let mut line = String::new();
                loop {
                    line.clear();
                    if reader.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
                        return Err(STOPPED.into());
                    }
                    // Servers also send log messages and notifications
                    if let Ok(v) = serde_json::from_str::<Value>(line.trim()) {
                        if v["id"] == json!(id) && v.get("method").is_none() {
                            return Ok(v);
                        }
                    }
                }
            }
        }
    }
}

impl Drop for McpConnection {
    fn drop(&mut self) {
        if let McpConnection::Stdio { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// All tools of a server. Long lists come in pages.
fn mcp_tools(cfg: &Value) -> Result<Vec<Value>, String> {
    let mut conn = McpConnection::open(cfg)?;
    let mut tools = Vec::new();
    let mut params = json!({});
    for page in 0..20 {
        let res = conn.request(2 + page, "tools/list", params)?;
        tools.extend(res["tools"].as_array().cloned().unwrap_or_default());
        match res["nextCursor"].as_str() {
            Some(next) => params = json!({ "cursor": next }),
            None => break,
        }
    }
    Ok(tools)
}

const MAX_LISTED_TOOLS: usize = 40;

/// The tool list as text. `query` is a tool name, which shows its parameters, or a word to search for.
/// What is printed here is paid for as tokens, so parameters appear for one tool at a time.
fn describe_tools(server: &str, tools: &[Value], query: Option<&str>, max_desc: usize) -> String {
    let field = |t: &Value, k: &str| t[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some(t) = query.and_then(|q| tools.iter().find(|t| t["name"].as_str() == Some(q))) {
        let schema = t.get("inputSchema").cloned().unwrap_or_else(|| json!({}));
        return format!("{}: {}\nParameters (JSON schema): {schema}", field(t, "name"), field(t, "description"));
    }
    let word = query.unwrap_or("").to_lowercase();
    let hits: Vec<&Value> = tools
        .iter()
        .filter(|t| field(t, "name").to_lowercase().contains(&word) || field(t, "description").to_lowercase().contains(&word))
        .collect();
    if hits.is_empty() {
        return format!("No tool in `{server}` matches. It has {} tools.", tools.len());
    }
    let mut out: Vec<String> = hits
        .iter()
        .take(MAX_LISTED_TOOLS)
        .map(|t| format!("{}: {}", field(t, "name"), field(t, "description").chars().take(max_desc).collect::<String>()))
        .collect();
    if hits.len() > MAX_LISTED_TOOLS {
        out.push(format!("... and {} more. Search with: ofch mcp tools {server} <word>", hits.len() - MAX_LISTED_TOOLS));
    }
    out.push(format!("Parameters of one tool: ofch mcp tools {server} <tool>"));
    out.join("\n")
}

/// Text parts as they are. JSON around them would only cost tokens.
fn print_tool_result(res: &Value) {
    let parts = res["content"].as_array().cloned().unwrap_or_default();
    if parts.is_empty() || parts.iter().any(|p| p["type"] != json!("text")) {
        println!("{}", serde_json::to_string(res).unwrap_or_default());
    } else {
        for p in &parts {
            println!("{}", p["text"].as_str().unwrap_or(""));
        }
    }
    if res["isError"] == json!(true) {
        std::process::exit(1);
    }
}

fn login_hint(url: &str) -> String {
    let name = load_mcp_servers().into_iter().find(|(_, cfg)| cfg["url"].as_str() == Some(url)).map_or("<name>".into(), |(n, _)| n);
    format!("This server needs a login. The user has to run this in a terminal: ofch mcp login {name}")
}

/// Log in to a server if it asks for it. Returns false if it does not.
fn mcp_login(cfg: &Value, open: bool, theme: &Theme) -> Result<bool, String> {
    let c = stdout_color();
    let url = cfg["url"].as_str().ok_or("Only servers with a web address have a login. For others, add an \"env\" block in the config.")?;
    if string_map(cfg, "headers").iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")) {
        return Err("This server has its own \"Authorization\" header in the config. Remove it to use a browser login.".into());
    }
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": initialize_params() });
    let client = Client::builder().timeout(Duration::from_secs(30)).build().map_err(|e| e.to_string())?;
    let mut req = client.post(url).header("Accept", "application/json, text/event-stream");
    for (k, v) in string_map(cfg, "headers") {
        req = req.header(k, v);
    }
    let resp = req.json(&hello).send().map_err(|e| e.to_string())?;
    let Some(challenge) = mcp_auth::wants_login(&resp) else { return Ok(false) };
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return Err(login_hint(url));
    }
    mcp_auth::login(url, &challenge, &cfg["oauth"], |page| {
        let opened = open && crate::open_browser(page);
        println!("{} {}", accent("→", theme, c), if opened { "Finish the login in your browser. If it did not open, use this address:" } else { "Open this address in your browser:" });
        println!("\n{page}\n");
        println!("{}", dim("If the browser is on another computer, it ends on a page that does not load. Paste the address of that page here.", c));
    })?;
    Ok(true)
}

/// Logs in and shows the result. Returns false on an error.
fn run_mcp_login(name: &str, cfg: &Value, open: bool, quiet_without: bool, theme: &Theme) -> bool {
    let c = stdout_color();
    match mcp_login(cfg, open, theme) {
        Ok(false) if quiet_without => {}
        Ok(false) => println!("{} {} needs no login.", accent("✓", theme, c), bold(name, c)),
        Ok(true) => match mcp_tools(cfg) {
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
                    .map(|u| format!("http: {u}{}", if mcp_auth::is_logged_in(u) { " · logged in" } else { "" }))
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
            servers.insert(name.clone(), entry.clone());
            match save_mcp_servers(&servers) {
                Ok(()) => {
                    println!("{} Added MCP server {} to {}", accent("✓", theme, c), bold(name, c), dim(&mcp_config_path().display().to_string(), c));
                    let known = entry["url"].as_str().is_none_or(mcp_auth::is_logged_in);
                    if !known && std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                        run_mcp_login(name, &entry, true, true, theme);
                    }
                }
                Err(e) => eprintln!("{} Failed saving MCP config: {e}", red("✗", c)),
            }
        }
        "remove" | "rm" if args.len() >= 2 => {
            let name = &args[1];
            let mut servers = load_mcp_servers();
            if let Some(cfg) = servers.remove(name) {
                let _ = save_mcp_servers(&servers);
                if let Some(url) = cfg["url"].as_str().filter(|u| !servers.values().any(|s| s["url"].as_str() == Some(u))) {
                    let _ = mcp_auth::logout(url);
                }
                println!("{} Removed MCP server {}.", accent("✓", theme, c), bold(name, c));
            } else {
                println!("{} MCP server `{name}` not found.", amber("!", c));
            }
        }
        "login" | "logout" if args.len() >= 2 => {
            let name = &args[1];
            let servers = load_mcp_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                std::process::exit(1);
            };
            if sub == "login" {
                let open = !args.iter().any(|a| a == "--no-browser");
                if !run_mcp_login(name, cfg, open, false, theme) {
                    std::process::exit(1);
                }
                return;
            }
            match mcp_auth::logout(cfg["url"].as_str().unwrap_or_default()) {
                Ok(true) => println!("{} Logged out of {}.", accent("✓", theme, c), bold(name, c)),
                Ok(false) => println!("{} You are not logged in to `{name}`.", amber("!", c)),
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    std::process::exit(1);
                }
            }
        }
        "tools" if args.len() >= 2 => {
            let name = &args[1];
            let servers = load_mcp_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return;
            };
            let max_desc = if std::io::stdout().is_terminal() { 80 } else { 200 };
            match mcp_tools(cfg) {
                Ok(tools) => println!("{}", describe_tools(name, &tools, args.get(2).map(String::as_str), max_desc)),
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    std::process::exit(1);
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
                    std::process::exit(1);
                }
            };
            let servers = load_mcp_servers();
            let Some(cfg) = servers.get(name) else {
                eprintln!("{} Unknown MCP server `{name}`.", red("✗", c));
                return;
            };
            let params = json!({ "name": tool, "arguments": parsed_args });
            match McpConnection::open(cfg).and_then(|mut conn| conn.request(2, "tools/call", params)) {
                Ok(res) => print_tool_result(&res),
                Err(e) => {
                    eprintln!("{} {e}", red("✗", c));
                    std::process::exit(1);
                }
            }
        }
        _ => {
            println!("Usage: ofch mcp <list | add <name> <url|cmd> [args...] | remove <name> | login <name> [--no-browser] | logout <name> | tools <name> [tool or word] | call <name> <tool> [json]>");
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

#[cfg(test)]
mod mcp_tests {
    use super::*;

    #[test]
    fn finds_the_answer_in_an_event_stream() {
        let stream = "event: message\ndata: {\"method\":\"notifications/progress\"}\n\n: ping\n\ndata: {\"id\":2,\ndata: \"result\":{\"a\":1}}\n\ndata: {\"id\":3}\n\n";
        assert_eq!(read_sse_answer(stream.as_bytes(), 2).unwrap()["result"]["a"], 1);
        assert_eq!(read_sse_answer("data: {\"id\":7}".as_bytes(), 7).unwrap()["id"], 7);
        assert!(read_sse_answer("data: {\"id\":1}\n\n".as_bytes(), 2).is_err());
    }

    #[test]
    fn tool_lists_are_short_and_parameters_come_one_tool_at_a_time() {
        let mut tools = vec![json!({ "name": "ticket", "description": "Get a\n ticket", "inputSchema": { "required": ["id"] } })];
        tools.extend((0..60).map(|i| json!({ "name": format!("t{i}"), "description": "x".repeat(500) })));
        let all = describe_tools("s", &tools, None, 80);
        assert!(all.contains("ticket: Get a ticket\n") && !all.contains("required"));
        assert!(all.contains("and 21 more") && all.len() < 5_000);
        assert!(describe_tools("s", &tools, Some("ticket"), 80).contains(r#"{"required":["id"]}"#));
        assert_eq!(describe_tools("s", &tools, Some("get a"), 80).lines().count(), 2);
        assert!(describe_tools("s", &tools, Some("zzz"), 80).contains("61 tools"));
    }
}
