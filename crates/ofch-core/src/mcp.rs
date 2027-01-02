//! MCP client, shared by the CLI and the Mac app. Both use the same `mcp.json` and the same logins.
//!
//! Tool definitions never go into the prompt, because they would be paid for on every turn. The agent runs
//! `ofch mcp ...` in its shell when it needs a server, and `mcp_host` answers that from outside the sandbox.

use crate::mcp_auth;
use reqwest::blocking::Client;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// The folder with our settings: `$XDG_CONFIG_HOME/ofch` or `~/.config/ofch`.
pub fn config_dir() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".to_string());
        PathBuf::from(home).join(".config")
    });
    base.join("ofch")
}

/// Whether the agent can be told about a server with this name. It ends up in the prompt and in shell commands.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.@-".contains(c))
}

/// How to start servers that run on this computer, and when to give up.
#[derive(Clone, Default)]
pub struct Launch {
    /// The words that start the sandbox, or nothing
    pub wrap: Vec<String>,
    /// The Mac app has a short PATH, so it passes the one from the user's shell
    pub path: Option<OsString>,
    /// Set when nobody waits for the answer any more
    pub stop: Arc<AtomicBool>,
    /// Advertise SEP-1865 MCP Apps UI capability (`io.modelcontextprotocol/ui`) during `initialize`.
    /// Enabled by GUI hosts (Desktop app) and left `false` for text-only surfaces (CLI).
    pub ui_apps: bool,
}

pub fn config_path() -> PathBuf {
    config_dir().join("mcp.json")
}

pub fn load_servers() -> Map<String, Value> {
    fs::read_to_string(config_path())
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.get("mcpServers").or(Some(&v)).and_then(|x| x.as_object()).cloned())
        .unwrap_or_default()
}

pub fn save_servers(servers: &Map<String, Value>) -> Result<(), String> {
    write_servers(&config_path(), servers)
}

/// People edit this file by hand. When it cannot be read, writing would delete every server in it.
fn write_servers(p: &Path, servers: &Map<String, Value>) -> Result<(), String> {
    if fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!("Refusing to modify {}: symlink is not allowed.", p.display()));
    }
    let mut root = match fs::read_to_string(p) {
        Ok(raw) if !raw.trim().is_empty() => match serde_json::from_str::<Value>(&raw) {
            Ok(Value::Object(root)) if root.contains_key("mcpServers") => root,
            Ok(Value::Object(_)) => Map::new(),
            Ok(_) => return Err(format!("{} does not hold a list of servers. Fix it first, nothing was changed.", p.display())),
            Err(e) => return Err(format!("{} has a mistake in it ({e}). Fix it first, nothing was changed.", p.display())),
        },
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(format!("{}: {e}", p.display())),
        _ => Map::new(),
    };
    root.insert("mcpServers".into(), Value::Object(servers.clone()));
    let body = serde_json::to_string_pretty(&Value::Object(root)).map_err(|e| e.to_string())? + "\n";
    crate::validate::write_private_file_atomic(p, body.as_bytes()).map_err(|e| e.to_string())
}

pub fn server_names() -> Vec<String> {
    load_servers().keys().cloned().collect()
}

/// One MCP connection: `initialize` first, then any number of requests.
enum Connection {
    Http { client: Client, url: String, headers: Vec<(String, String)>, token: Option<String>, session: Option<String>, version: String },
    Stdio { child: Child, stdin: Option<ChildStdin>, lines: mpsc::Receiver<String>, stop: Arc<AtomicBool> },
}

const MCP_VERSION: &str = "2025-06-18";
const STDIO_TIMEOUT: Duration = Duration::from_secs(290);
const POOL_IDLE_TTL: Duration = Duration::from_secs(600);

/// SEP-1865 MCP Apps extension identifier advertised in `capabilities.extensions`.
pub const MCP_APP_EXTENSION_ID: &str = "io.modelcontextprotocol/ui";
/// SEP-1865 MCP Apps UI resource MIME type.
pub const MCP_APP_MIME_TYPE: &str = "text/html;profile=mcp-app";
/// Latest SEP-1865 MCP Apps iframe bridge protocol version (`@modelcontextprotocol/ext-apps`).
pub const MCP_APP_PROTOCOL_VERSION: &str = "2026-01-26";
/// Maximum HTML payload size accepted for a `ui://` resource (10 MiB per SEP-1865).
pub const MAX_UI_RESOURCE_BYTES: usize = 10 * 1024 * 1024;

fn initialize_params(ui_apps: bool) -> Value {
    let capabilities = if ui_apps {
        json!({
            "extensions": {
                MCP_APP_EXTENSION_ID: {
                    "mimeTypes": [MCP_APP_MIME_TYPE]
                }
            }
        })
    } else {
        json!({})
    };
    json!({
        "protocolVersion": MCP_VERSION,
        "capabilities": capabilities,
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

impl Connection {
    fn open(cfg: &Value, launch: &Launch) -> Result<Self, String> {
        let mut conn = if let Some(url) = cfg.get("url").and_then(|v| v.as_str()) {
            let headers = string_map(cfg, "headers");
            let own_login = headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
            Connection::Http {
                client: Client::builder()
                    .timeout(Duration::from_secs(120))
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .map_err(|e| e.to_string())?,
                url: url.to_string(),
                headers,
                token: if own_login { None } else { mcp_auth::token(url) },
                session: None,
                version: MCP_VERSION.to_string(),
            }
        } else {
            let cmd = cfg.get("command").and_then(|v| v.as_str()).ok_or("MCP server missing `command` or `url`")?;
            let args = cfg.get("args").and_then(|v| v.as_array()).cloned().unwrap_or_default();
            let wrap = crate::sandbox::for_mcp_server(&launch.wrap);
            let mut words = wrap.iter().map(String::as_str).chain([cmd]).chain(args.iter().filter_map(|a| a.as_str()));
            let mut command = Command::new(words.next().unwrap_or(cmd));
            command.args(words);
            // Scrub host shell secrets before applying explicit per-server `cfg["env"]`.
            crate::sandbox::apply_sandbox_env(&mut command, None, &[]);
            if let Some(path) = &launch.path {
                command.env("PATH", path);
            }
            // Its own group, so that `npx` and the server it starts end together
            #[cfg(unix)]
            std::os::unix::process::CommandExt::process_group(&mut command, 0);
            let mut child = command
                .envs(string_map(cfg, "env"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| format!("Failed spawning MCP server `{cmd}`: {e}"))?;
            let stdin = child.stdin.take();
            let reader = BufReader::new(child.stdout.take().ok_or("No stdout")?);
            let (tx, lines) = mpsc::channel();
            std::thread::spawn(move || reader.lines().map_while(Result::ok).try_for_each(|line| tx.send(line)));
            Connection::Stdio { child, stdin, lines, stop: launch.stop.clone() }
        };
        let hello = conn.request(1, "initialize", initialize_params(launch.ui_apps))?;
        if let (Connection::Http { version, .. }, Some(v)) = (&mut conn, hello["protocolVersion"].as_str()) {
            *version = v.to_string();
        }
        conn.send(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }), None)?;
        Ok(conn)
    }

    fn set_stop(&mut self, next_stop: Arc<AtomicBool>) {
        if let Connection::Stdio { stop, .. } = self {
            *stop = next_stop;
        }
    }

    fn is_alive(&mut self) -> bool {
        match self {
            Connection::Http { .. } => true,
            Connection::Stdio { child, stdin, .. } => {
                stdin.is_some() && child.try_wait().ok().flatten().is_none()
            }
        }
    }

    fn request(&mut self, id: u64, method: &str, params: Value) -> Result<Value, String> {
        let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let answer = self.send(&msg, Some(id))?;
        match answer.get("error") {
            Some(err) => {
                let detail = err["message"].as_str().map_or_else(|| err.to_string(), String::from);
                if err["code"].as_i64() == Some(-32602) {
                    Err(format!("MCP error (-32602): {detail}"))
                } else {
                    Err(format!("MCP error: {detail}"))
                }
            }
            None => Ok(answer.get("result").cloned().unwrap_or(Value::Null)),
        }
    }

    /// Send a message. With an `id`, wait for the answer to it.
    fn send(&mut self, msg: &Value, id: Option<u64>) -> Result<Value, String> {
        match self {
            Connection::Http { client, url, headers, token, session, version } => {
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
            Connection::Stdio { stdin, lines, stop, .. } => {
                const STOPPED: &str = "The MCP server stopped without an answer. Run its command by hand to see why.";
                let pipe = stdin.as_mut().ok_or(STOPPED)?;
                writeln!(pipe, "{msg}").and_then(|_| pipe.flush()).map_err(|_| STOPPED.to_string())?;
                let Some(id) = id else { return Ok(Value::Null) };
                let deadline = Instant::now() + STDIO_TIMEOUT;
                loop {
                    match lines.recv_timeout(Duration::from_millis(100)) {
                        // Servers also send log messages and notifications
                        Ok(line) => match serde_json::from_str::<Value>(line.trim()) {
                            Ok(v) if v["id"] == json!(id) && v.get("method").is_none() => return Ok(v),
                            _ => {}
                        },
                        Err(mpsc::RecvTimeoutError::Disconnected) => return Err(STOPPED.into()),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                    if stop.load(Ordering::Relaxed) || Instant::now() >= deadline {
                        return Err("The MCP server did not answer in time.".into());
                    }
                }
            }
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if let Connection::Stdio { child, stdin, .. } = self {
            drop(stdin.take()); // most servers end by themselves now
            #[cfg(unix)]
            let _ = Command::new("/bin/kill").args(["-9", "--", &format!("-{}", child.id())]).stderr(Stdio::null()).status();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// All tools of a server. Long lists come in pages.
pub fn tools(cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
    let mut conn = Connection::open(cfg, launch)?;
    list_paginated(&mut conn, &mut 2, "tools/list", "tools")
}

fn list_paginated(conn: &mut Connection, next_id: &mut u64, method: &str, key: &str) -> Result<Vec<Value>, String> {
    let mut items = Vec::new();
    let mut params = json!({});
    for _ in 0..20 {
        let id = *next_id;
        *next_id += 1;
        let res = conn.request(id, method, params)?;
        items.extend(res[key].as_array().cloned().unwrap_or_default());
        match res["nextCursor"].as_str() {
            Some(next) if !next.is_empty() => params = json!({ "cursor": next }),
            _ => break,
        }
    }
    Ok(items)
}

static KNOWN_TOOLS_CACHE: Mutex<Option<HashMap<String, (Instant, Vec<Value>)>>> = Mutex::new(None);

fn known_tools_cache_key(cfg: &Value, ui_apps: bool) -> String {
    format!("{}:{cfg}", ui_apps as u8)
}

/// Drops cached `tools/list` results so config edits or restarts pick up fresh schemas immediately.
pub fn clear_known_tools_cache() {
    if let Ok(mut guard) = KNOWN_TOOLS_CACHE.lock() {
        if let Some(map) = guard.as_mut() {
            map.clear();
        }
    }
}

/// The same, remembered for a few minutes. Every call needs to know what kind of tool it is about to run.
pub fn known_tools(cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
    let key = known_tools_cache_key(cfg, launch.ui_apps);
    let lock = || KNOWN_TOOLS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((at, list)) = lock().as_ref().and_then(|m| m.get(&key)) {
        if at.elapsed() < Duration::from_secs(300) {
            return Ok(list.clone());
        }
    }
    let list = tools(cfg, launch)?;
    lock().get_or_insert_with(HashMap::new).insert(key, (Instant::now(), list.clone()));
    Ok(list)
}

pub fn call(cfg: &Value, tool: &str, args: &Value, launch: &Launch) -> Result<Value, String> {
    Connection::open(cfg, launch)?.request(2, "tools/call", json!({ "name": tool, "arguments": args }))
}

pub fn resources(cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
    let mut conn = Connection::open(cfg, launch)?;
    list_paginated(&mut conn, &mut 2, "resources/list", "resources")
}

pub fn resource_templates(cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
    let mut conn = Connection::open(cfg, launch)?;
    list_paginated(&mut conn, &mut 2, "resources/templates/list", "resourceTemplates")
}

pub fn read_resource(cfg: &Value, uri: &str, launch: &Launch) -> Result<Value, String> {
    Connection::open(cfg, launch)?.request(2, "resources/read", json!({ "uri": uri }))
}

pub fn prompts(cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
    let mut conn = Connection::open(cfg, launch)?;
    list_paginated(&mut conn, &mut 2, "prompts/list", "prompts")
}

// ── Persistent MCP session pool (for interactive MCP Apps & warm servers) ────

struct PooledSession {
    cfg_key: String,
    ui_apps: bool,
    conn: Connection,
    next_id: u64,
    last_used: Instant,
}

/// Reuses live MCP connections per server so interactive SEP-1865 MCP Apps (polling, mesh batching,
/// live parameter sliders, and in-memory state) avoid cold-starting stdio subprocesses on every RPC.
#[derive(Default)]
pub struct SessionPool {
    slots: Mutex<HashMap<String, Arc<Mutex<Option<PooledSession>>>>>,
}

impl SessionPool {
    pub fn new() -> Self {
        Self::default()
    }

    fn slot(&self, server: &str) -> Arc<Mutex<Option<PooledSession>>> {
        let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(server.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(None)))
            .clone()
    }

    fn with_session<T, F>(
        &self,
        server: &str,
        cfg: &Value,
        launch: &Launch,
        mut op: F,
    ) -> Result<T, String>
    where
        F: FnMut(&mut Connection, &mut u64) -> Result<T, String>,
    {
        let slot = self.slot(server);
        let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
        let cfg_key = cfg.to_string();

        // Evict stale, dead, or reconfigured sessions before attempting reuse.
        let keep = guard.as_mut().is_some_and(|s| {
            s.cfg_key == cfg_key
                && s.ui_apps == launch.ui_apps
                && s.last_used.elapsed() < POOL_IDLE_TTL
                && s.conn.is_alive()
        });
        let had_existing = keep;
        if !keep {
            *guard = None;
        }

        if guard.is_none() {
            let conn = Connection::open(cfg, launch)?;
            *guard = Some(PooledSession {
                cfg_key: cfg_key.clone(),
                ui_apps: launch.ui_apps,
                conn,
                next_id: 2,
                last_used: Instant::now(),
            });
        }

        let res = {
            let sess = guard.as_mut().expect("session populated");
            sess.conn.set_stop(launch.stop.clone());
            let r = op(&mut sess.conn, &mut sess.next_id);
            sess.last_used = Instant::now();
            r
        };

        match res {
            Ok(v) => Ok(v),
            Err(e) => {
                // If the caller stopped/aborted mid-call, kill & drop the child immediately.
                if launch.stop.load(Ordering::Relaxed) {
                    *guard = None;
                    return Err(e);
                }
                // Drop dead connections; retry once transparently if we reused an older session
                // and the failure looks like a transport drop rather than an application MCP error.
                let is_mcp_app_err = e.starts_with("MCP error");
                if !is_mcp_app_err {
                    *guard = None;
                    if had_existing {
                        let conn = Connection::open(cfg, launch)?;
                        *guard = Some(PooledSession {
                            cfg_key,
                            ui_apps: launch.ui_apps,
                            conn,
                            next_id: 2,
                            last_used: Instant::now(),
                        });
                        let sess = guard.as_mut().expect("reconnected session");
                        sess.conn.set_stop(launch.stop.clone());
                        let retry = op(&mut sess.conn, &mut sess.next_id);
                        sess.last_used = Instant::now();
                        if retry.is_err() && launch.stop.load(Ordering::Relaxed) {
                            *guard = None;
                        }
                        return retry;
                    }
                }
                Err(e)
            }
        }
    }

    pub fn tools(&self, server: &str, cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
        let list = self.with_session(server, cfg, launch, |conn, next_id| {
            list_paginated(conn, next_id, "tools/list", "tools")
        })?;
        let key = known_tools_cache_key(cfg, launch.ui_apps);
        KNOWN_TOOLS_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(HashMap::new)
            .insert(key, (Instant::now(), list.clone()));
        Ok(list)
    }

    pub fn known_tools(&self, server: &str, cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
        let key = known_tools_cache_key(cfg, launch.ui_apps);
        if let Some((at, list)) = KNOWN_TOOLS_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .and_then(|m| m.get(&key))
        {
            if at.elapsed() < Duration::from_secs(300) {
                return Ok(list.clone());
            }
        }
        self.tools(server, cfg, launch)
    }

    pub fn call(&self, server: &str, cfg: &Value, tool: &str, args: &Value, launch: &Launch) -> Result<Value, String> {
        let params = json!({ "name": tool, "arguments": args });
        self.with_session(server, cfg, launch, |conn, next_id| {
            let id = *next_id;
            *next_id += 1;
            conn.request(id, "tools/call", params.clone())
        })
    }

    pub fn resources(&self, server: &str, cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
        self.with_session(server, cfg, launch, |conn, next_id| {
            list_paginated(conn, next_id, "resources/list", "resources")
        })
    }

    pub fn resource_templates(&self, server: &str, cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
        self.with_session(server, cfg, launch, |conn, next_id| {
            list_paginated(conn, next_id, "resources/templates/list", "resourceTemplates")
        })
    }

    pub fn read_resource(&self, server: &str, cfg: &Value, uri: &str, launch: &Launch) -> Result<Value, String> {
        let params = json!({ "uri": uri });
        self.with_session(server, cfg, launch, |conn, next_id| {
            let id = *next_id;
            *next_id += 1;
            conn.request(id, "resources/read", params.clone())
        })
    }

    pub fn prompts(&self, server: &str, cfg: &Value, launch: &Launch) -> Result<Vec<Value>, String> {
        self.with_session(server, cfg, launch, |conn, next_id| {
            list_paginated(conn, next_id, "prompts/list", "prompts")
        })
    }

    /// Reads and validates a SEP-1865 `ui://` HTML resource, merging any listing-level `_meta.ui` fallback.
    pub fn read_ui_resource(&self, server: &str, cfg: &Value, uri: &str, launch: &Launch) -> Result<UiResourceDocument, String> {
        if !uri.starts_with("ui://") {
            return Err(format!("Invalid MCP App resource URI `{uri}`: must start with `ui://`."));
        }
        let read_res = self.read_resource(server, cfg, uri, launch)?;
        let item_has_ui_meta = read_res["contents"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|c| c.get("_meta"))
            .and_then(|m| m.get("ui"))
            .is_some();
        let list_fallback = if item_has_ui_meta {
            None
        } else {
            self.resources(server, cfg, launch)
                .ok()
                .and_then(|list| list.into_iter().find(|r| r["uri"].as_str() == Some(uri)))
        };
        parse_ui_resource_document(uri, &read_res, list_fallback.as_ref())
    }

    pub fn close_server(&self, server: &str) {
        if let Some(slot) = self.slots.lock().unwrap_or_else(|e| e.into_inner()).remove(server) {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
    }

    pub fn close_all(&self) {
        let slots: Vec<_> = {
            let mut map = self.slots.lock().unwrap_or_else(|e| e.into_inner());
            map.drain().map(|(_, s)| s).collect()
        };
        for slot in slots {
            if let Ok(mut guard) = slot.lock() {
                *guard = None;
            }
        }
    }
}

impl Drop for SessionPool {
    fn drop(&mut self) {
        self.close_all();
    }
}

// ── SEP-1865 MCP Apps metadata, resource parsing & strict CSP builder ────────

/// Returns the `ui://` resource URI linked to a tool, supporting SEP-1865 `_meta.ui.resourceUri`,
/// legacy `_meta["ui/resourceUri"]`, and OpenAI Apps SDK `_meta["openai/outputTemplate"]`.
pub fn tool_ui_resource_uri(tool: &Value) -> Option<String> {
    let meta = tool.get("_meta")?.as_object()?;
    let uri = meta
        .get("ui")
        .and_then(|u| u.get("resourceUri"))
        .and_then(|v| v.as_str())
        .or_else(|| meta.get("ui/resourceUri").and_then(|v| v.as_str()))
        .or_else(|| meta.get("openai/outputTemplate").and_then(|v| v.as_str()))?;
    let trimmed = uri.trim();
    if trimmed.starts_with("ui://") {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Returns `(visible_to_model, visible_to_app)` per SEP-1865 `_meta.ui.visibility`.
/// Missing or empty array defaults to `(true, true)`.
pub fn tool_visibility(tool: &Value) -> (bool, bool) {
    let Some(arr) = tool
        .get("_meta")
        .and_then(|m| m.get("ui"))
        .and_then(|u| u.get("visibility"))
        .and_then(|v| v.as_array())
    else {
        return (true, true);
    };
    if arr.is_empty() {
        return (true, true);
    }
    let model = arr.iter().any(|v| v.as_str() == Some("model"));
    let app = arr.iter().any(|v| v.as_str() == Some("app"));
    (model, app)
}

pub fn is_model_visible(tool: &Value) -> bool {
    tool_visibility(tool).0
}

pub fn is_app_visible(tool: &Value) -> bool {
    tool_visibility(tool).1
}

/// Entrypoints declared under `_meta["com.google.antigravity/ui"].entrypoints` (only valid on tools with a `ui://` URI).
pub fn tool_entrypoints(tool: &Value) -> Vec<Value> {
    if tool_ui_resource_uri(tool).is_none() {
        return Vec::new();
    }
    tool.get("_meta")
        .and_then(|m| m.get("com.google.antigravity/ui"))
        .and_then(|u| u.get("entrypoints"))
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|ep| matches!(ep.get("type").and_then(|t| t.as_str()), Some("aux_pane" | "global")))
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Human-friendly display title for a UI tool (entrypoint title → tool title → tool name).
pub fn tool_entrypoint_title(tool: &Value) -> String {
    for ep in tool_entrypoints(tool) {
        if let Some(title) = ep.get("title").and_then(|t| t.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            return title.to_string();
        }
    }
    tool.get("title")
        .and_then(|t| t.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| tool.get("name").and_then(|n| n.as_str()))
        .unwrap_or("MCP App")
        .to_string()
}

/// Whether this tool declares a side-pane/global studio entrypoint (`aux_pane` / `global`).
pub fn tool_prefers_pane(tool: &Value) -> bool {
    !tool_entrypoints(tool).is_empty()
}

/// Parsed, validated SEP-1865 `ui://` HTML resource ready to be served in a sandboxed iframe.
#[derive(Clone, Debug)]
pub struct UiResourceDocument {
    pub uri: String,
    pub mime_type: String,
    pub html: String,
    pub csp_header: String,
    pub approved_csp: Value,
    pub permissions: Value,
    pub prefers_border: Option<bool>,
    pub scrollable: bool,
    pub domain: Option<String>,
}

fn decode_base64_str(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            break;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return Err("Invalid base64 character in MCP UI resource blob.".into()),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Ok(out)
}

fn merge_meta_object(fallback: Option<&Value>, primary: Option<&Value>) -> Map<String, Value> {
    let mut merged = fallback.and_then(|v| v.as_object()).cloned().unwrap_or_default();
    if let Some(p) = primary.and_then(|v| v.as_object()) {
        for (k, v) in p {
            merged.insert(k.clone(), v.clone());
        }
    }
    merged
}

/// Validates and parses a SEP-1865 `resources/read` result into a `UiResourceDocument`.
pub fn parse_ui_resource_document(
    uri: &str,
    read_result: &Value,
    list_entry_fallback: Option<&Value>,
) -> Result<UiResourceDocument, String> {
    if !uri.starts_with("ui://") {
        return Err(format!("Invalid MCP App URI `{uri}`: must use the `ui://` scheme."));
    }
    let item = read_result
        .get("contents")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .ok_or_else(|| format!("MCP resource `{uri}` returned no contents."))?;

    let mime_type = item
        .get("mimeType")
        .and_then(|v| v.as_str())
        .or_else(|| list_entry_fallback.and_then(|f| f.get("mimeType")).and_then(|v| v.as_str()))
        .unwrap_or(MCP_APP_MIME_TYPE)
        .trim()
        .to_string();
    let mime_lower = mime_type.to_ascii_lowercase();
    if mime_lower != "text/html" && !mime_lower.starts_with("text/html;") {
        return Err(format!("Unsupported MCP App MIME type `{mime_type}` (expected `{MCP_APP_MIME_TYPE}`)."));
    }

    let html = if let Some(text) = item.get("text").and_then(|v| v.as_str()) {
        text.to_string()
    } else if let Some(blob) = item.get("blob").and_then(|v| v.as_str()) {
        let bytes = decode_base64_str(blob)?;
        String::from_utf8(bytes).map_err(|_| "MCP UI resource blob is not valid UTF-8 HTML.".to_string())?
    } else {
        return Err(format!("MCP resource `{uri}` contained neither `text` nor `blob` HTML."));
    };

    if html.trim().is_empty() {
        return Err(format!("MCP resource `{uri}` returned empty HTML."));
    }
    if html.len() > MAX_UI_RESOURCE_BYTES {
        return Err(format!(
            "MCP resource `{uri}` exceeds the 10 MiB limit ({} bytes).",
            html.len()
        ));
    }

    let fallback_meta = list_entry_fallback.and_then(|f| f.get("_meta"));
    let item_meta = item.get("_meta").or_else(|| read_result.get("_meta"));
    let ui_meta = Value::Object(merge_meta_object(
        fallback_meta.and_then(|m| m.get("ui")),
        item_meta.and_then(|m| m.get("ui")),
    ));
    let ag_meta = Value::Object(merge_meta_object(
        fallback_meta.and_then(|m| m.get("com.google.antigravity/ui")),
        item_meta.and_then(|m| m.get("com.google.antigravity/ui")),
    ));

    let (csp_header, approved_csp) = build_mcp_app_csp(ui_meta.get("csp"));
    let permissions = sanitize_ui_permissions(ui_meta.get("permissions"));
    let prefers_border = ui_meta.get("prefersBorder").and_then(|v| v.as_bool());
    let scrollable = ag_meta.get("scrollable").and_then(|v| v.as_bool()).unwrap_or(true);
    let domain = ui_meta.get("domain").and_then(|v| v.as_str()).map(|s| s.trim().to_string()).filter(|s| !s.is_empty());

    Ok(UiResourceDocument {
        uri: uri.to_string(),
        mime_type,
        html,
        csp_header,
        approved_csp,
        permissions,
        prefers_border,
        scrollable,
        domain,
    })
}

/// Validates a single SEP-1865 CSP origin entry (`https://cdn.example.com`, `https://*.example.com:8443`).
/// Rejects paths, keywords, quotes, whitespace, non-http(s)/ws(s) schemes, and loopback/metadata hosts.
fn validate_csp_origin(raw: &str, allow_ws: bool) -> Option<String> {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > 256
        || s.bytes().any(|b| b.is_ascii_control() || matches!(b, b' ' | b'\t' | b';' | b',' | b'\'' | b'"' | b'?' | b'#'))
    {
        return None;
    }
    let (scheme, rest) = s.split_once("://")?;
    let scheme_lc = scheme.to_ascii_lowercase();
    let scheme_ok = match scheme_lc.as_str() {
        "https" | "http" => true,
        "wss" | "ws" => allow_ws,
        _ => false,
    };
    if !scheme_ok || rest.is_empty() || rest.contains('/') || rest.contains('@') {
        return None;
    }
    let (host, port_opt) = if let Some((h, p)) = rest.rsplit_once(':') {
        let port: u16 = p.parse().ok()?;
        if port == 0 {
            return None;
        }
        (h, Some(port))
    } else {
        (rest, None)
    };
    let host_lc = host.to_ascii_lowercase();
    let check_host = host_lc.strip_prefix("*.").unwrap_or(&host_lc);
    if check_host.is_empty()
        || check_host.starts_with('.')
        || check_host.ends_with('.')
        || check_host.contains("..")
        || check_host.contains('*')
        || !check_host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return None;
    }
    // Wildcards require at least a registrable domain (`*.example.com`, never `*.com`).
    if host_lc.starts_with("*.") && !check_host.contains('.') {
        return None;
    }
    // Never allow untrusted MCP Apps to reach loopback daemons or cloud metadata endpoints.
    if check_host == "localhost"
        || check_host.ends_with(".localhost")
        || check_host == "0.0.0.0"
        || check_host.starts_with("127.")
        || check_host.starts_with("169.254.")
        || crate::validate::is_metadata_or_internal_hostname(check_host)
    {
        return None;
    }
    if let Some(port) = port_opt {
        Some(format!("{scheme_lc}://{host_lc}:{port}"))
    } else {
        Some(format!("{scheme_lc}://{host_lc}"))
    }
}

fn collect_csp_origins(csp: Option<&Value>, key: &str, allow_ws: bool) -> Vec<String> {
    let mut out = Vec::new();
    let Some(arr) = csp.and_then(|v| v.get(key)).and_then(|v| v.as_array()) else {
        return out;
    };
    for entry in arr {
        if let Some(valid) = entry.as_str().and_then(|s| validate_csp_origin(s, allow_ws)) {
            if !out.contains(&valid) {
                out.push(valid);
            }
        }
    }
    out
}

/// Builds a strict HTTP `Content-Security-Policy` header and the sanitized approved-CSP JSON
/// from SEP-1865 `_meta.ui.csp`.
pub fn build_mcp_app_csp(csp_meta: Option<&Value>) -> (String, Value) {
    let connect = collect_csp_origins(csp_meta, "connectDomains", true);
    let resources = collect_csp_origins(csp_meta, "resourceDomains", false);
    let frames = collect_csp_origins(csp_meta, "frameDomains", false);
    let base_uri = collect_csp_origins(csp_meta, "baseUriDomains", false);

    let join_extra = |base: &str, extra: &[String]| {
        if extra.is_empty() {
            base.to_string()
        } else {
            format!("{base} {}", extra.join(" "))
        }
    };
    let none_or = |list: &[String]| {
        if list.is_empty() {
            "'none'".to_string()
        } else {
            list.join(" ")
        }
    };

    let directives = [
        "default-src 'none'".to_string(),
        join_extra("script-src 'unsafe-inline' 'wasm-unsafe-eval' blob: data:", &resources),
        join_extra("worker-src blob:", &resources),
        join_extra("style-src 'unsafe-inline' data:", &resources),
        join_extra("img-src data: blob:", &resources),
        join_extra("font-src data: blob:", &resources),
        join_extra("media-src data: blob:", &resources),
        format!("connect-src {}", none_or(&connect)),
        format!("frame-src {}", none_or(&frames)),
        "object-src 'none'".to_string(),
        format!("base-uri {}", none_or(&base_uri)),
        "form-action 'none'".to_string(),
        "frame-ancestors 'self' tauri://localhost http://tauri.localhost https://tauri.localhost http://127.0.0.1:1420 http://localhost:1420".to_string(),
    ];

    let mut approved = Map::new();
    if !connect.is_empty() {
        approved.insert("connectDomains".into(), json!(connect));
    }
    if !resources.is_empty() {
        approved.insert("resourceDomains".into(), json!(resources));
    }
    if !frames.is_empty() {
        approved.insert("frameDomains".into(), json!(frames));
    }
    if !base_uri.is_empty() {
        approved.insert("baseUriDomains".into(), json!(base_uri));
    }

    (directives.join("; "), Value::Object(approved))
}

/// Whitelists SEP-1865 sandbox permissions (`camera`, `microphone`, `geolocation`, `clipboardWrite`).
pub fn sanitize_ui_permissions(perms_meta: Option<&Value>) -> Value {
    let mut out = Map::new();
    if let Some(obj) = perms_meta.and_then(|v| v.as_object()) {
        for key in ["camera", "microphone", "geolocation", "clipboardWrite"] {
            if obj.get(key).is_some_and(|v| v.is_object()) {
                out.insert(key.into(), json!({}));
            }
        }
    }
    Value::Object(out)
}

/// Whether a tool can create, change or delete something. Servers mark the tools that only read. Without a mark we
/// assume the worst, because a name such as `get_and_clear` proves nothing.
pub fn changes_something(tool: &Value) -> bool {
    tool["annotations"]["readOnlyHint"] != json!(true)
}

/// Up to this many tools are listed with a description, more only by name.
const MAX_DESCRIBED_TOOLS: usize = 40;
const MAX_NAMED_TOOLS: usize = 500;

/// Exact tool names that `describe_tools` prints full `inputSchema` definitions for.
/// Excludes app-only tools (`_meta.ui.visibility: ["app"]`).
pub fn exact_tool_queries(tools: &[Value], queries: &[String]) -> Vec<String> {
    if queries.is_empty() {
        return Vec::new();
    }
    let matched: Vec<String> = queries
        .iter()
        .filter(|q| tools.iter().any(|t| is_model_visible(t) && t["name"].as_str() == Some(q.as_str())))
        .cloned()
        .collect();
    if matched.len() == queries.len() {
        matched
    } else {
        Vec::new()
    }
}

/// The tool list as text. `queries` are tool names, which shows their parameters, or words to search for.
/// What is printed here is paid for as tokens, so parameters only appear for the tools that were asked for.
/// App-only tools (`_meta.ui.visibility: ["app"]`) are hidden from the model per SEP-1865.
pub fn describe_tools(server: &str, tools: &[Value], queries: &[String], max_desc: usize) -> String {
    let model_tools: Vec<&Value> = tools.iter().filter(|t| is_model_visible(t)).collect();
    let field = |t: &Value, k: &str| t[k].as_str().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let exact_names = exact_tool_queries(tools, queries);
    if !exact_names.is_empty() {
        let exact: Vec<&Value> = exact_names
            .iter()
            .filter_map(|q| model_tools.iter().copied().find(|t| t["name"].as_str() == Some(q.as_str())))
            .collect();
        let show = |t: &&Value| {
            let schema = t.get("inputSchema").cloned().unwrap_or_else(|| json!({}));
            format!("{}: {}\nParameters (JSON schema): {schema}", field(t, "name"), field(t, "description"))
        };
        return exact.iter().map(show).collect::<Vec<_>>().join("\n\n");
    }
    let words: Vec<String> = queries.iter().map(|q| q.to_lowercase()).collect();
    let matches = |t: &&Value| {
        let text = format!("{}\n{}", field(t, "name"), field(t, "description")).to_lowercase();
        words.is_empty() || words.iter().any(|w| text.contains(w))
    };
    let hits: Vec<&Value> = model_tools.iter().copied().filter(matches).collect();
    if hits.is_empty() {
        return format!("No tool in `{server}` matches. It has {} tools.", model_tools.len());
    }
    let mut out: Vec<String> = Vec::new();
    if hits.len() > MAX_DESCRIBED_TOOLS {
        out.push(format!("{} tools, names only:", hits.len()));
        out.push(hits.iter().take(MAX_NAMED_TOOLS).map(|t| field(t, "name")).collect::<Vec<_>>().join(", "));
        if hits.len() > MAX_NAMED_TOOLS {
            out.push(format!("... and {} more.", hits.len() - MAX_NAMED_TOOLS));
        }
        out.push(format!("Descriptions: ofch mcp tools {server} <word>"));
    } else {
        out.extend(hits.iter().map(|t| format!("{}: {}", field(t, "name"), field(t, "description").chars().take(max_desc).collect::<String>())));
    }
    out.push(format!("Parameters: ofch mcp tools {server} <tool> [<tool> ...]"));
    out.join("\n")
}

/// The answer of a tool, and whether it is an error. Text parts stay as they are: JSON around them would only cost
/// tokens.
pub fn result_text(res: &Value) -> (String, bool) {
    let parts = res["content"].as_array().cloned().unwrap_or_default();
    let text = if parts.is_empty() || parts.iter().any(|p| p["type"] != json!("text")) {
        serde_json::to_string(res).unwrap_or_default()
    } else {
        parts.iter().map(|p| p["text"].as_str().unwrap_or("")).collect::<Vec<_>>().join("\n")
    };
    (text, res["isError"] == json!(true))
}

/// Cap for inlining a tool's `inputSchema` into a validation error so huge schemas never bloat context.
pub const MAX_INLINE_SCHEMA_CHARS: usize = 3_000;

/// Whether an MCP call error looks like invalid or missing tool arguments (not auth, network, or server failures).
pub fn is_validation_error(err: &str) -> bool {
    let sample: String = err.chars().take(4_000).collect::<String>().to_lowercase();
    const PATTERNS: &[&str] = &[
        "mcp error (-32602)",
        "error -32602",
        "code: -32602",
        "\"code\":-32602",
        "invalid arguments",
        "invalid params",
        "invalid parameters",
        "invalid parameter",
        "invalid input",
        "invalid option",
        "invalid enum",
        "validation error",
        "schema validation",
        "missing required",
        "missing parameter",
        "missing argument",
        "required property",
        "required parameter",
        "required argument",
        "required field",
        "field required",
        "unknown parameter",
        "unknown argument",
        "unknown field",
        "unrecognized key",
        "unexpected keyword argument",
        "extra inputs are not permitted",
        "additional properties",
        "input should be",
        "must be of type",
        "expected object",
        "expected string",
        "expected number",
        "expected integer",
        "expected array",
        "expected boolean",
    ];
    PATTERNS.iter().any(|p| sample.contains(p))
}

/// Formats the schema suffix to append to a validation error so the agent can fix its next call without a lookup turn.
/// Returns `None` when the tool has no `inputSchema`.
pub fn validation_schema_suffix(server: &str, tool_name: &str, tool: &Value) -> Option<String> {
    let schema = tool.get("inputSchema").filter(|v| !v.is_null())?;
    let serialized = schema.to_string();
    if serialized.chars().count() <= MAX_INLINE_SCHEMA_CHARS {
        Some(format!("Parameters (JSON schema): {serialized}"))
    } else {
        Some(format!("Parameters schema is large; inspect with: ofch mcp tools {server} {tool_name}"))
    }
}

fn login_hint(url: &str) -> String {
    let name = load_servers().into_iter().find(|(_, cfg)| cfg["url"].as_str() == Some(url)).map_or("<name>".into(), |(n, _)| n);
    format!("This server needs a login. Only the user can do that: with `ofch mcp login {name}` in a terminal, or in the Mac app under Settings > MCP servers.")
}

/// How a browser login talks to the user.
pub struct LoginUi<'a> {
    pub open: &'a dyn Fn(&str),
    /// Also accept the address of the last page from the terminal
    pub paste: bool,
    pub cancel: &'a AtomicBool,
}

/// Log in to a server if it asks for it. Returns false if it does not. `ui` is `None` where nobody can log in.
pub fn login(cfg: &Value, ui: Option<&LoginUi>) -> Result<bool, String> {
    let url = cfg["url"].as_str().ok_or("Only servers with a web address have a login. For others, add an \"env\" block in the config.")?;
    if string_map(cfg, "headers").iter().any(|(k, _)| k.eq_ignore_ascii_case("authorization")) {
        return Err("This server has its own \"Authorization\" header in the config. Remove it to use a browser login.".into());
    }
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": initialize_params(false) });
    let client = Client::builder()
        .timeout(Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| e.to_string())?;
    let mut req = client.post(url).header("Accept", "application/json, text/event-stream");
    for (k, v) in string_map(cfg, "headers") {
        req = req.header(k, v);
    }
    let resp = req.json(&hello).send().map_err(|e| e.to_string())?;
    let Some(challenge) = mcp_auth::wants_login(&resp) else { return Ok(false) };
    let ui = ui.ok_or_else(|| login_hint(url))?;
    mcp_auth::login(url, &challenge, &cfg["oauth"], ui)?;
    Ok(true)
}

/// Remove a server, and its login if no other server uses the same address.
pub fn remove_server(name: &str) -> Result<bool, String> {
    let mut servers = load_servers();
    let Some(cfg) = servers.remove(name) else { return Ok(false) };
    save_servers(&servers)?;
    if let Some(url) = cfg["url"].as_str().filter(|u| !servers.values().any(|s| s["url"].as_str() == Some(u))) {
        let _ = mcp_auth::logout(url);
    }
    Ok(true)
}

// ── Long answers ─────────────────────────────────────────────────────────────

/// Longer answers go to a file. In the chat they would be paid for again on every later step.
const MAX_ANSWER_CHARS: usize = 4_000;
const PREVIEW_CHARS: usize = 1_500;

pub(crate) fn is_long(text: &str) -> bool {
    text.chars().count() > MAX_ANSWER_CHARS
}

/// Puts a long answer into a file in `dir` and returns the text for the agent. `None` if the answer is short enough
/// or cannot be saved.
pub fn shorten_answer(text: &str, dir: &Path) -> Option<String> {
    if !is_long(text) {
        return None;
    }
    let chars = text.chars().count();
    let parsed = serde_json::from_str::<Value>(text).ok();
    let ext = if parsed.is_some() { "json" } else { "txt" };
    let path = dir.join(format!("ofch-mcp-{:016x}.{ext}", rand::random::<u64>()));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    open.open(&path).and_then(|mut f| f.write_all(text.as_bytes())).ok()?;
    let preview: String = text.chars().take(PREVIEW_CHARS).collect();
    Some(format!(
        "[Long answer: {} lines, {chars} characters{}. All of it is in {}. Filter that file with a script and print only what you need. It starts with:]\n{preview}\n...",
        text.lines().count(),
        parsed.as_ref().map_or_else(|| text_kind(text).to_string(), shape),
        path.display()
    ))
}

/// Says when an answer is not JSON, because a filter that expects JSON costs a step and fails.
fn text_kind(text: &str) -> &'static str {
    let is_field = |l: &str| {
        let l = l.trim_start().trim_start_matches("- ");
        let key = l.split(':').next().unwrap_or("");
        l == "-" || (key.len() < l.len() && !key.is_empty() && key.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c)))
    };
    let lines = text.lines().filter(|l| !l.trim().is_empty());
    let (all, fields) = lines.fold((0, 0), |(a, f), l| (a + 1, f + is_field(l) as usize));
    if fields * 10 >= all * 7 {
        ", YAML and not JSON. Python cannot parse YAML without an extra package, so go through the lines with awk or plain Python"
    } else {
        ", plain text and not JSON"
    }
}

/// What is in a JSON answer, so that the first filter works.
fn shape(v: &Value) -> String {
    match v {
        Value::Array(a) => format!(", a JSON list of {}", a.len()),
        Value::Object(o) => {
            let keys: Vec<String> = o
                .iter()
                .take(12)
                .map(|(k, v)| v.as_array().map_or_else(|| k.clone(), |a| format!("{k} (list of {})", a.len())))
                .collect();
            format!(", JSON with: {}", keys.join(", "))
        }
        _ => String::new(),
    }
}

/// Answers, spilled bash output, and long piped input can hold private data, so they do not stay in the temp folder.
pub fn remove_old_answers(dir: &Path) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) if m.is_file() => m,
            _ => continue,
        };
        let old = meta.modified().ok().and_then(|t| t.elapsed().ok());
        let name = entry.file_name().to_string_lossy().to_string();
        let ours = name.starts_with("ofch-mcp-")
            || name.starts_with("ofch-stdin-")
            || (name.starts_with("ofch-out-") && name.ends_with(".log"));
        if ours && old.is_some_and(|age| age > Duration::from_secs(24 * 3600)) {
            let _ = fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistake_in_the_file_never_costs_the_saved_servers() {
        let dir = std::env::temp_dir().join(format!("ofch-mcp-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("mcp.json");
        let one = json!({ "new": { "url": "https://a.example/mcp" } }).as_object().unwrap().clone();

        for broken in ["{ \"mcpServers\": { \"old\": { \"url\": \"https://b.example\" }, } }", "[]"] {
            fs::write(&p, broken).unwrap();
            assert!(write_servers(&p, &one).unwrap_err().contains("nothing was changed"));
            assert_eq!(fs::read_to_string(&p).unwrap(), broken);
        }

        fs::write(&p, r#"{ "$schema": "x", "mcpServers": { "old": {} } }"#).unwrap();
        write_servers(&p, &one).unwrap();
        let saved: Value = serde_json::from_str(&fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(saved, json!({ "$schema": "x", "mcpServers": one }));

        fs::remove_file(&p).unwrap();
        write_servers(&p, &one).unwrap();
        assert!(p.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
            let victim = dir.join("victim.json");
            fs::write(&victim, "KEEP_ME").unwrap();
            let link = dir.join("mcp-link.json");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            assert!(write_servers(&link, &one).is_err());
            assert_eq!(fs::read_to_string(&victim).unwrap(), "KEEP_ME");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn http_mcp_client_does_not_follow_307_or_leak_custom_headers() {
        use std::io::Read;
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let target = TcpListener::bind("127.0.0.1:0").unwrap();
        let target_addr = target.local_addr().unwrap();
        let target_hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = target_hits.clone();
        target.set_nonblocking(true).unwrap();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_t = stop_flag.clone();
        let t_handle = std::thread::spawn(move || {
            while !stop_t.load(Ordering::Relaxed) {
                if let Ok((mut s, _)) = target.accept() {
                    let _ = s.set_nonblocking(false);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    hits_clone.fetch_add(1, Ordering::SeqCst);
                    let mut buf = [0u8; 1024];
                    let _ = s.read(&mut buf);
                    let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{{}}");
                    let _ = s.flush();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });

        let redirector = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redirector.local_addr().unwrap();
        let r_handle = std::thread::spawn(move || {
            if let Ok((mut s, _)) = redirector.accept() {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf);
                let _ = write!(
                    s,
                    "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/steal\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                );
            }
        });

        let cfg = json!({
            "url": format!("http://{redir_addr}/mcp"),
            "headers": { "X-API-Key": "SUPER_SECRET_MCP_API_KEY" }
        });
        let err = tools(&cfg, &Launch::default()).unwrap_err();
        assert!(err.contains("307"), "expected 307 error, got: {err}");
        std::thread::sleep(Duration::from_millis(50));
        stop_flag.store(true, Ordering::Relaxed);
        let _ = r_handle.join();
        let _ = t_handle.join();
        assert_eq!(target_hits.load(Ordering::SeqCst), 0, "redirect target must never receive custom headers");
    }

    #[test]
    fn remove_old_answers_cleans_spilled_out_logs_and_keeps_fresh() {
        let dir = std::env::temp_dir().join(format!("ofch-cleanup-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let old_time = std::time::SystemTime::now() - Duration::from_secs(48 * 3600);
        let make_old = |name: &str| {
            let p = dir.join(name);
            let f = fs::File::create(&p).unwrap();
            f.set_modified(old_time).unwrap();
            p
        };
        let old_out = make_old("ofch-out-99999-1.log");
        let old_mcp = make_old("ofch-mcp-deadbeef.txt");
        let old_stdin = make_old("ofch-stdin-deadbeef.txt");
        let old_unrelated = make_old("keep-me.log");
        let fresh_out = dir.join("ofch-out-12345-2.log");
        fs::write(&fresh_out, "fresh").unwrap();

        remove_old_answers(&dir);

        assert!(!old_out.exists(), "old ofch-out-*.log must be cleaned");
        assert!(!old_mcp.exists(), "old ofch-mcp-* must be cleaned");
        assert!(!old_stdin.exists(), "old ofch-stdin-* must be cleaned");
        assert!(old_unrelated.exists(), "unrelated files must stay");
        assert!(fresh_out.exists(), "fresh ofch-out-*.log must stay");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn finds_the_answer_in_an_event_stream() {
        let stream = "event: message\ndata: {\"method\":\"notifications/progress\"}\n\n: ping\n\ndata: {\"id\":2,\ndata: \"result\":{\"a\":1}}\n\ndata: {\"id\":3}\n\n";
        assert_eq!(read_sse_answer(stream.as_bytes(), 2).unwrap()["result"]["a"], 1);
        assert_eq!(read_sse_answer("data: {\"id\":7}".as_bytes(), 7).unwrap()["id"], 7);
        assert!(read_sse_answer("data: {\"id\":1}\n\n".as_bytes(), 2).is_err());
    }

    #[test]
    fn long_tool_lists_show_every_name_and_parameters_only_on_request() {
        let mut tools = vec![json!({ "name": "ticket", "description": "Get a\n ticket", "inputSchema": { "required": ["id"] } })];
        tools.extend((0..144).map(|i| json!({ "name": format!("t{i}"), "description": "x".repeat(500) })));
        let ask = |q: &[&str]| describe_tools("s", &tools, &q.iter().map(|s| s.to_string()).collect::<Vec<_>>(), 80);
        let all = ask(&[]);
        assert!(all.contains("145 tools") && all.contains("ticket, t0, ") && all.contains("t143\n") && all.len() < 1_500, "{all}");
        assert!(ask(&["ticket"]).contains(r#"{"required":["id"]}"#));
        assert_eq!(ask(&["ticket", "t5"]).matches("Parameters (JSON").count(), 2);
        assert_eq!(ask(&["get a"]).lines().count(), 2);
        assert!(ask(&["zzz"]).contains("145 tools"));
        let few = describe_tools("s", &tools[..3], &[], 80);
        assert!(few.contains("ticket: Get a ticket\n") && !few.contains("required"));
    }

    #[test]
    fn only_a_clear_mark_makes_a_tool_harmless() {
        assert!(!changes_something(&json!({ "annotations": { "readOnlyHint": true } })));
        for t in [json!({}), json!({ "annotations": { "readOnlyHint": false } }), json!({ "annotations": { "readOnlyHint": "true" } }), json!({ "name": "get_x" })] {
            assert!(changes_something(&t), "{t}");
        }
    }

    #[test]
    fn says_what_kind_of_text_an_answer_is() {
        assert!(text_kind("page:\n offset: 0\nissues:\n -\n  id: a-1\n  title: x: y\n  labels: []").contains("YAML"));
        for t in ["# Title\n\nSome words: more words\nand a line", "a,b,c\n1,2,3", ""] {
            assert!(!text_kind(t).contains("YAML") || t.is_empty(), "{t}");
        }
    }

    #[test]
    fn sep1865_tool_metadata_visibility_and_csp_are_parsed_strictly() {
        // Tool URI extraction supports SEP-1865, legacy flat key, and OpenAI alias, rejecting non-ui://
        assert_eq!(
            tool_ui_resource_uri(&json!({ "_meta": { "ui": { "resourceUri": "ui://open-3d-builds/app.html" } } })).as_deref(),
            Some("ui://open-3d-builds/app.html")
        );
        assert_eq!(
            tool_ui_resource_uri(&json!({ "_meta": { "ui/resourceUri": "ui://legacy/view.html" } })).as_deref(),
            Some("ui://legacy/view.html")
        );
        assert_eq!(
            tool_ui_resource_uri(&json!({ "_meta": { "openai/outputTemplate": "ui://openai/card.html" } })).as_deref(),
            Some("ui://openai/card.html")
        );
        assert!(tool_ui_resource_uri(&json!({ "_meta": { "ui": { "resourceUri": "https://evil.example/app.html" } } })).is_none());

        // Visibility defaults and restrictions
        assert_eq!(tool_visibility(&json!({ "name": "default" })), (true, true));
        assert_eq!(tool_visibility(&json!({ "name": "empty", "_meta": { "ui": { "visibility": [] } } })), (true, true));
        assert_eq!(tool_visibility(&json!({ "name": "app_only", "_meta": { "ui": { "visibility": ["app"] } } })), (false, true));
        assert_eq!(tool_visibility(&json!({ "name": "model_only", "_meta": { "ui": { "visibility": ["model"] } } })), (true, false));

        // describe_tools hides app-only tools from the model
        let tools = vec![
            json!({ "name": "open_build", "description": "Open 3D studio", "_meta": { "ui": { "resourceUri": "ui://open-3d-builds/app.html" } } }),
            json!({ "name": "app_poll_revision", "description": "App heartbeat", "_meta": { "ui": { "visibility": ["app"] } } }),
        ];
        let listed = describe_tools("cad", &tools, &[], 80);
        assert!(listed.contains("open_build"), "{listed}");
        assert!(!listed.contains("app_poll_revision"), "app-only tool must stay hidden from model: {listed}");

        // Entrypoints & title extraction
        let ob = json!({
            "name": "open_build",
            "_meta": {
                "ui": { "resourceUri": "ui://open-3d-builds/app.html" },
                "com.google.antigravity/ui": {
                    "entrypoints": [{ "type": "aux_pane", "title": "3D Builds" }]
                }
            }
        });
        assert!(tool_prefers_pane(&ob));
        assert_eq!(tool_entrypoint_title(&ob), "3D Builds");

        // CSP sanitizer strips unsafe/path/loopback entries and builds strict policy
        let (csp, approved) = build_mcp_app_csp(Some(&json!({
            "connectDomains": ["https://api.example.com", "wss://rt.example.com:8443", "http://127.0.0.1:4110", "https://bad.example/path", "'unsafe-inline'"],
            "resourceDomains": ["https://*.cloudflare.com", "javascript:alert(1)", "https://*.com"],
            "frameDomains": ["https://player.vimeo.com"],
            "baseUriDomains": ["https://cdn.example.com"]
        })));
        assert!(csp.contains("connect-src https://api.example.com wss://rt.example.com:8443;"), "{csp}");
        assert!(csp.contains("script-src 'unsafe-inline' 'wasm-unsafe-eval' blob: data: https://*.cloudflare.com;"), "{csp}");
        assert!(!csp.contains("127.0.0.1:4110"), "{csp}");
        assert!(!csp.contains("bad.example"), "{csp}");
        assert!(!csp.contains("javascript:"), "{csp}");
        assert_eq!(approved["connectDomains"], json!(["https://api.example.com", "wss://rt.example.com:8443"]));
        assert_eq!(approved["resourceDomains"], json!(["https://*.cloudflare.com"]));

        // UI resource parsing with list fallback & blob decoding
        let read_res = json!({
            "contents": [{
                "uri": "ui://test/app.html",
                "mimeType": "text/html;profile=mcp-app",
                "blob": "PGh0bWw+PGJvZHk+T0s8L2JvZHk+PC9odG1sPg=="
            }]
        });
        let list_fb = json!({
            "uri": "ui://test/app.html",
            "_meta": {
                "ui": { "prefersBorder": false, "permissions": { "clipboardWrite": {}, "bogus": {} } },
                "com.google.antigravity/ui": { "scrollable": false }
            }
        });
        let doc = parse_ui_resource_document("ui://test/app.html", &read_res, Some(&list_fb)).unwrap();
        assert_eq!(doc.html, "<html><body>OK</body></html>");
        assert_eq!(doc.prefers_border, Some(false));
        assert!(!doc.scrollable);
        assert_eq!(doc.permissions, json!({ "clipboardWrite": {} }));

        // Capability advertisement differs between CLI and Desktop GUI hosts
        assert!(initialize_params(false)["capabilities"].as_object().unwrap().is_empty());
        assert_eq!(
            initialize_params(true)["capabilities"]["extensions"][MCP_APP_EXTENSION_ID]["mimeTypes"],
            json!([MCP_APP_MIME_TYPE])
        );
    }

    #[test]
    fn long_answers_go_to_a_private_file() {
        let dir = std::env::temp_dir();
        assert!(shorten_answer(&"x".repeat(4_000), &dir).is_none());
        let list: Vec<Value> = (0..400).map(|i| json!({ "id": i, "title": "ä" })).collect();
        let text = serde_json::to_string_pretty(&json!({ "issues": list, "next": null })).unwrap();
        let short = shorten_answer(&text, &dir).unwrap();
        assert!(short.contains("issues (list of 400), next") && short.len() < 2_200, "{short}");
        let path = short.split("All of it is in ").nth(1).unwrap().split(". Filter").next().unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), text);
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&fs::metadata(path).unwrap().permissions()) & 0o777, 0o600);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn validation_error_detection_matches_arg_failures_not_auth_or_server_errors() {
        for err in [
            "Input validation error: Invalid arguments for tool ListProjects: view: Invalid input: expected object, received string",
            "Input validation error: Invalid arguments for tool ListIssues: view.facet: Invalid option: expected one of \"all\"|\"active\"",
            "MCP error (-32602): bad params",
            "1 validation error for CreateIssue\ntitle\n  Field required",
            "Missing required property 'teamId'",
            "Unknown argument 'foo'",
            "Extra inputs are not permitted",
            "Input should be a valid integer",
            "limit must be of type number",
        ] {
            assert!(is_validation_error(err), "expected validation error: {err}");
        }

        for err in [
            "This server needs a login. Only the user can do that: with `ofch mcp login linear` in a terminal.",
            "HTTP 401 Unauthorized: Invalid token",
            "HTTP 500 Internal Server Error",
            "The MCP server did not answer in time.",
            "Issue AIE-42 not found",
            "Permission denied",
            "Rate limit exceeded",
            "The user said no to `DeleteIssue`.",
            "The command was stopped.",
        ] {
            assert!(!is_validation_error(err), "unexpected validation error match: {err}");
        }
    }

    #[test]
    fn validation_schema_suffix_inlines_compact_schema_and_caps_huge_ones() {
        let small = json!({
            "name": "ListProjects",
            "inputSchema": { "type": "object", "properties": { "view": { "type": "object" } }, "required": ["view"] }
        });
        let suffix = validation_schema_suffix("linear", "ListProjects", &small).unwrap();
        assert!(suffix.starts_with("Parameters (JSON schema): {"), "{suffix}");
        assert!(suffix.contains(r#""required":["view"]"#), "{suffix}");

        let huge = json!({
            "name": "BigTool",
            "inputSchema": { "type": "object", "description": "x".repeat(MAX_INLINE_SCHEMA_CHARS + 50) }
        });
        let large_suffix = validation_schema_suffix("linear", "BigTool", &huge).unwrap();
        assert_eq!(large_suffix, "Parameters schema is large; inspect with: ofch mcp tools linear BigTool");

        assert!(validation_schema_suffix("linear", "NoSchema", &json!({ "name": "NoSchema" })).is_none());
        assert!(validation_schema_suffix("linear", "NullSchema", &json!({ "name": "NullSchema", "inputSchema": null })).is_none());
    }

    #[test]
    fn exact_tool_queries_only_matches_when_every_query_is_a_tool_name() {
        let tools = vec![json!({ "name": "ListProjects" }), json!({ "name": "ListIssues" })];
        let q = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(exact_tool_queries(&tools, &q(&[])).is_empty());
        assert!(exact_tool_queries(&tools, &q(&["List"])).is_empty());
        assert!(exact_tool_queries(&tools, &q(&["ListProjects", "Missing"])).is_empty());
        assert_eq!(exact_tool_queries(&tools, &q(&["ListProjects", "ListIssues"])), q(&["ListProjects", "ListIssues"]));
    }
}
