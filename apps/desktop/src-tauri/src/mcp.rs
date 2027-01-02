//! MCP servers & SEP-1865 MCP Apps runtime in the Mac app.
//!
//! Server list and logins stay shared with the CLI (`~/.config/ofch/mcp.json`).
//! - The agent calls tools with `ofch mcp ...` through `ofch_core::mcp_host`.
//! - Tools declaring `_meta.ui.resourceUri` (`ui://...`) stream live lifecycle events
//!   (`tool_input`, `tool_result`, `tool_cancelled`) to the Desktop UI and mount in a
//!   sandboxed iframe with HTTP CSP headers and a per-view scoped token.
//! - The mounted iframe communicates with its own MCP server through the hardened
//!   `/api/threads/:tid/mcp-apps/:view_id/rpc` proxy backed by a persistent `SessionPool`.

use crate::executor::{read_pending_host_approval, sandbox_wrap, write_pending_host_approval, RunControl};
use crate::store::{
    atomic_write_json_inside, ensure_private_dir_no_symlink, ensure_session_subdir, random_hex,
    safe_read_json_inside, utc_now_iso, validate_thread_id,
};
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ofch_core::mcp::{self, Launch, LoginUi, SessionPool};
use ofch_core::mcp_auth;
use ofch_core::mcp_host::{
    pass_on, Change, McpHost, McpHostHooks, ToolUiCancelled, ToolUiResult, ToolUiStart,
};
use ofch_core::sandbox::redact_secrets;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::broadcast;

type Emit = Arc<dyn Fn(Value) + Send + Sync>;

const MAX_VIEWS_PER_THREAD: usize = 16;
const MAX_PERSISTED_RESULT_BYTES: usize = 2 * 1024 * 1024;
const MAX_RENDERED_CACHE: usize = 64;
const MAX_IN_FLIGHT_PER_VIEW: usize = 24;

/// Constant-time string comparison for view render tokens.
fn ct_eq(a: &str, b: &str) -> bool {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn urlencode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Servers that run on this Mac start in the same sandbox as the agent's commands.
/// Desktop advertises SEP-1865 MCP Apps UI capability (`io.modelcontextprotocol/ui`).
fn launch(data_dir: &Path, readonly_folders: &[PathBuf], trust: bool) -> Launch {
    crate::shell_path::ready(); // for `npx` and `uvx`
    Launch {
        wrap: sandbox_wrap(data_dir, readonly_folders, trust),
        ui_apps: true,
        ..Launch::default()
    }
}

struct RenderedApp {
    html: String,
    csp_header: String,
    view_token: String,
    created_at: Instant,
}

pub struct InFlightGuard {
    map: Arc<Mutex<HashMap<String, usize>>>,
    view_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.map.lock() {
            if let Some(count) = g.get_mut(&self.view_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    g.remove(&self.view_id);
                }
            }
        }
    }
}

/// Manages persistent MCP server sessions, per-thread SEP-1865 MCP App views,
/// and scoped sandboxed HTML render tokens for the Desktop app.
pub struct McpAppManager {
    pub pool: Arc<SessionPool>,
    views_lock: Mutex<()>,
    rendered: Mutex<HashMap<String, RenderedApp>>,
    in_flight: Arc<Mutex<HashMap<String, usize>>>,
    sse_tx: broadcast::Sender<Value>,
    #[cfg(test)]
    servers_override: Mutex<Option<Map<String, Value>>>,
}

impl McpAppManager {
    pub fn new(sse_tx: broadcast::Sender<Value>) -> Self {
        Self {
            pool: Arc::new(SessionPool::new()),
            views_lock: Mutex::new(()),
            rendered: Mutex::new(HashMap::new()),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            sse_tx,
            #[cfg(test)]
            servers_override: Mutex::new(None),
        }
    }

    #[cfg(test)]
    pub fn set_test_servers(&self, servers: Map<String, Value>) {
        *self.servers_override.lock().unwrap_or_else(|e| e.into_inner()) = Some(servers);
    }

    fn load_servers(&self) -> Map<String, Value> {
        #[cfg(test)]
        if let Some(override_map) = self
            .servers_override
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
        {
            return override_map;
        }
        mcp::load_servers()
    }

    fn views_file(session_dir: &Path) -> Option<(PathBuf, PathBuf)> {
        let canon = ensure_private_dir_no_symlink(session_dir).ok()?;
        let path = canon.join("mcp_apps.json");
        Some((canon, path))
    }

    fn load_views_unlocked(session_dir: &Path) -> Vec<Value> {
        let Some((canon, path)) = Self::views_file(session_dir) else {
            return Vec::new();
        };
        safe_read_json_inside(&canon, &path, json!([]))
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn save_views_unlocked(session_dir: &Path, views: &[Value]) {
        let Some((canon, path)) = Self::views_file(session_dir) else {
            return;
        };
        // Bound persisted result payloads so `mcp_apps.json` stays fast to read on thread switch.
        let bounded: Vec<Value> = views
            .iter()
            .map(|v| {
                let mut cloned = v.clone();
                if let Some(res) = cloned.get("result") {
                    if res.to_string().len() > MAX_PERSISTED_RESULT_BYTES {
                        let (text, failed) = mcp::result_text(res);
                        let preview: String = text.chars().take(4000).collect();
                        cloned["result"] = json!({
                            "content": [{ "type": "text", "text": preview }],
                            "isError": failed,
                        });
                    }
                }
                cloned
            })
            .collect();
        let _ = atomic_write_json_inside(&canon, &path, &Value::Array(bounded));
    }

    pub fn list_views(&self, session_dir: &Path) -> Vec<Value> {
        let _g = self.views_lock.lock().unwrap_or_else(|e| e.into_inner());
        Self::load_views_unlocked(session_dir)
    }

    pub fn get_view(&self, session_dir: &Path, view_id: &str) -> Option<Value> {
        let _g = self.views_lock.lock().unwrap_or_else(|e| e.into_inner());
        Self::load_views_unlocked(session_dir)
            .into_iter()
            .find(|v| v["id"].as_str() == Some(view_id))
    }

    pub fn delete_view(&self, session_dir: &Path, thread_id: &str, view_id: &str) -> bool {
        let _g = self.views_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut views = Self::load_views_unlocked(session_dir);
        let before = views.len();
        views.retain(|v| v["id"].as_str() != Some(view_id));
        if views.len() == before {
            return false;
        }
        Self::save_views_unlocked(session_dir, &views);
        let _ = self.sse_tx.send(json!({
            "type": "mcp_app_updated",
            "thread_id": thread_id,
            "event": "deleted",
            "view_id": view_id,
        }));
        true
    }

    fn upsert_view(
        &self,
        session_dir: &Path,
        thread_id: &str,
        server: &str,
        tool: &Value,
        resource_uri: &str,
        args: &Value,
        status: &str,
        result: Option<&Value>,
        cancel_reason: Option<&str>,
    ) -> Value {
        let _g = self.views_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut views = Self::load_views_unlocked(session_dir);
        let now = utc_now_iso();
        let tool_name = tool["name"].as_str().unwrap_or("tool").to_string();
        let tool_title = mcp::tool_entrypoint_title(tool);
        let prefers_pane = mcp::tool_prefers_pane(tool);
        let entrypoints = mcp::tool_entrypoints(tool);

        let existing_idx = views.iter().position(|v| {
            v["server"].as_str() == Some(server) && v["resource_uri"].as_str() == Some(resource_uri)
        });

        let view = if let Some(idx) = existing_idx {
            let mut v = views[idx].clone();
            let next_rev = v["revision"].as_u64().unwrap_or(0) + 1;
            v["tool_name"] = json!(tool_name);
            v["tool_title"] = json!(tool_title);
            v["tool"] = tool.clone();
            v["prefers_pane"] = json!(prefers_pane);
            v["entrypoints"] = Value::Array(entrypoints);
            v["args"] = args.clone();
            v["status"] = json!(status);
            v["revision"] = json!(next_rev);
            v["updated_at"] = json!(now);
            if let Some(res) = result {
                v["result"] = res.clone();
            }
            if let Some(reason) = cancel_reason {
                v["cancel_reason"] = json!(reason);
            } else if status != "cancelled" {
                v["cancel_reason"] = Value::Null;
            }
            views[idx] = v.clone();
            v
        } else {
            let v = json!({
                "id": format!("mcpapp-{}", random_hex(6)),
                "thread_id": thread_id,
                "server": server,
                "tool_name": tool_name,
                "tool_title": tool_title,
                "tool": tool,
                "resource_uri": resource_uri,
                "prefers_pane": prefers_pane,
                "entrypoints": entrypoints,
                "args": args,
                "result": result.cloned().unwrap_or(Value::Null),
                "status": status,
                "cancel_reason": cancel_reason.map(Value::from).unwrap_or(Value::Null),
                "revision": 1,
                "created_at": now,
                "updated_at": now,
            });
            views.push(v.clone());
            if views.len() > MAX_VIEWS_PER_THREAD {
                let drop_n = views.len() - MAX_VIEWS_PER_THREAD;
                views.drain(0..drop_n);
            }
            v
        };

        Self::save_views_unlocked(session_dir, &views);
        view
    }

    pub fn record_tool_start(&self, session_dir: &Path, thread_id: &str, ev: &ToolUiStart) -> Value {
        let view = self.upsert_view(
            session_dir,
            thread_id,
            &ev.server,
            &ev.tool,
            &ev.resource_uri,
            &ev.args,
            "loading",
            None,
            None,
        );
        let auto_open = view["prefers_pane"].as_bool().unwrap_or(false);
        let _ = self.sse_tx.send(json!({
            "type": "mcp_app_updated",
            "thread_id": thread_id,
            "event": "tool_input",
            "view": view,
            "auto_open": auto_open,
        }));
        view
    }

    pub fn record_tool_result(&self, session_dir: &Path, thread_id: &str, ev: &ToolUiResult) -> Value {
        let status = if ev.is_error { "error" } else { "ready" };
        let view = self.upsert_view(
            session_dir,
            thread_id,
            &ev.server,
            &ev.tool,
            &ev.resource_uri,
            &ev.args,
            status,
            Some(&ev.result),
            None,
        );
        let auto_open = view["prefers_pane"].as_bool().unwrap_or(false);
        let _ = self.sse_tx.send(json!({
            "type": "mcp_app_updated",
            "thread_id": thread_id,
            "event": "tool_result",
            "view": view,
            "auto_open": auto_open,
        }));
        view
    }

    pub fn record_tool_cancelled(&self, session_dir: &Path, thread_id: &str, ev: &ToolUiCancelled) -> Option<Value> {
        let _g = self.views_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut views = Self::load_views_unlocked(session_dir);
        let idx = views.iter().position(|v| {
            v["server"].as_str() == Some(ev.server.as_str())
                && v["resource_uri"].as_str() == Some(ev.resource_uri.as_str())
        })?;
        let mut v = views[idx].clone();
        v["status"] = json!("cancelled");
        v["cancel_reason"] = json!(ev.reason);
        v["revision"] = json!(v["revision"].as_u64().unwrap_or(0) + 1);
        v["updated_at"] = json!(utc_now_iso());
        views[idx] = v.clone();
        Self::save_views_unlocked(session_dir, &views);
        let _ = self.sse_tx.send(json!({
            "type": "mcp_app_updated",
            "thread_id": thread_id,
            "event": "tool_cancelled",
            "view": v,
            "reason": ev.reason,
        }));
        Some(v)
    }

    pub fn register_render(&self, html: String, csp_header: String) -> (String, String) {
        let render_id = format!("r-{}", random_hex(10));
        let view_token = random_hex(24);
        let mut map = self.rendered.lock().unwrap_or_else(|e| e.into_inner());
        if map.len() >= MAX_RENDERED_CACHE {
            if let Some(oldest_key) = map
                .iter()
                .min_by_key(|(_, entry)| entry.created_at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest_key);
            }
        }
        map.insert(
            render_id.clone(),
            RenderedApp {
                html,
                csp_header,
                view_token: view_token.clone(),
                created_at: Instant::now(),
            },
        );
        (render_id, view_token)
    }

    pub fn verify_render_token(&self, render_id: &str, token: &str) -> bool {
        if token.is_empty() {
            return false;
        }
        let map = self.rendered.lock().unwrap_or_else(|e| e.into_inner());
        map.get(render_id)
            .is_some_and(|entry| ct_eq(token, &entry.view_token))
    }

    pub fn get_render(&self, render_id: &str, token: &str) -> Option<(String, String)> {
        if token.is_empty() {
            return None;
        }
        let map = self.rendered.lock().unwrap_or_else(|e| e.into_inner());
        let entry = map.get(render_id)?;
        if !ct_eq(token, &entry.view_token) {
            return None;
        }
        Some((entry.html.clone(), entry.csp_header.clone()))
    }

    pub fn try_enter_inflight(&self, view_id: &str) -> Result<InFlightGuard, String> {
        let mut map = self.in_flight.lock().unwrap_or_else(|e| e.into_inner());
        let count = map.entry(view_id.to_string()).or_insert(0);
        if *count >= MAX_IN_FLIGHT_PER_VIEW {
            return Err(format!(
                "Too many concurrent MCP App requests (limit {MAX_IN_FLIGHT_PER_VIEW} in flight)."
            ));
        }
        *count += 1;
        Ok(InFlightGuard {
            map: self.in_flight.clone(),
            view_id: view_id.to_string(),
        })
    }

    pub fn close_server(&self, name: &str) {
        self.pool.close_server(name);
        mcp::clear_known_tools_cache();
    }

    pub fn close_all(&self) {
        self.pool.close_all();
    }
}

/// Compact summary of an MCP App view attached to `ui_history.json` turn records.
pub fn view_ref_summary(view: &Value) -> Value {
    json!({
        "id": view["id"],
        "server": view["server"],
        "tool_name": view["tool_name"],
        "tool_title": view["tool_title"],
        "resource_uri": view["resource_uri"],
        "prefers_pane": view["prefers_pane"],
        "status": view["status"],
        "revision": view["revision"],
        "updated_at": view["updated_at"],
    })
}

/// Tools the user allowed for one chat. Kept under the canonical `<data_dir>/approvals/`
/// directory (never derived from `session_dir.parent().parent()`), where the agent cannot write.
fn allowed_path(data_dir: &Path, thread_id: &str) -> Option<(PathBuf, PathBuf)> {
    let tid = validate_thread_id(thread_id).ok()?;
    let canon_data = ensure_private_dir_no_symlink(data_dir).ok()?;
    let approvals_dir = ensure_private_dir_no_symlink(&canon_data.join("approvals")).ok()?;
    let file_path = approvals_dir.join(format!("{tid}.allowed.json"));
    Some((approvals_dir, file_path))
}

fn is_allowed(data_dir: &Path, thread_id: &str, server: &str, tool: &str) -> bool {
    let Some((approvals_dir, path)) = allowed_path(data_dir, thread_id) else {
        return false;
    };
    let list = safe_read_json_inside(&approvals_dir, &path, json!([]));
    list.as_array().is_some_and(|l| l.contains(&json!([server, tool])))
}

fn allow(data_dir: &Path, thread_id: &str, server: &str, tool: &str) {
    let Some((approvals_dir, path)) = allowed_path(data_dir, thread_id) else { return };
    let mut list = safe_read_json_inside(&approvals_dir, &path, json!([]))
        .as_array()
        .cloned()
        .unwrap_or_default();
    list.push(json!([server, tool]));
    let _ = atomic_write_json_inside(&approvals_dir, &path, &Value::Array(list));
}

/// The door for one run of the agent.
#[allow(clippy::too_many_arguments)]
pub fn start_host(
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    session_dir: &Path,
    thread_id: &str,
    control: &Arc<RunControl>,
    emit: Emit,
    mcp_apps: Option<Arc<McpAppManager>>,
    turn_views: Option<Arc<Mutex<Vec<Value>>>>,
) -> Option<McpHost> {
    if mcp::load_servers().is_empty() {
        return None;
    }
    let tid = validate_thread_id(thread_id).ok()?.to_string();
    let canon_data = ensure_private_dir_no_symlink(data_dir).ok()?;
    let control = control.clone();
    let launch = launch(&canon_data, readonly_folders, control.trust_mode());
    let asked = Mutex::new(String::new());
    let tid_ask = tid.clone();
    let ask = move |change: &Change| {
        if control.trust_mode() || is_allowed(&canon_data, &tid_ask, &change.server, &change.tool) {
            return Ok(());
        }
        let mut asked = asked.lock().unwrap_or_else(|e| e.into_inner());
        // There is one card. A second change must not replace the one the user is reading
        if read_pending_host_approval(&canon_data, &tid_ask)
            .is_some_and(|p| p["id"].as_str() == Some(asked.as_str()))
        {
            return Err("Not run. Another change is still waiting for the user. Ask for one change at a time, and stop here until the user has answered.".into());
        }
        let id = format!("apr-{}", random_hex(5));
        let approval = json!({
            "id": id,
            "kind": "mcp",
            "thread_id": tid_ask,
            "server": change.server,
            "tool": change.tool,
            "args": change.args,
            "command": change.command(),
            "blocked_path": change.server,
            "reason": format!("{} can change something in {}.", change.tool, change.server),
            "created_at": utc_now_iso(),
        });
        write_pending_host_approval(&canon_data, &tid_ask, &approval);
        *asked = id;
        emit(json!({ "type": "host_approval_required", "thread_id": tid_ask, "approval": approval }));
        Err(format!(
            "Not run yet. `{}` can change something, so the user now sees a card to allow it. If they do, it runs by itself and you get the answer. Do not try again or work around it. Tell the user in one sentence what waits for them, and stop.",
            change.tool
        ))
    };

    let hooks = if let Some(mgr) = mcp_apps {
        let sess_start = session_dir.to_path_buf();
        let tid_start = tid.clone();
        let mgr_start = mgr.clone();

        let sess_res = session_dir.to_path_buf();
        let tid_res = tid.clone();
        let mgr_res = mgr.clone();
        let tv_res = turn_views.clone();

        let sess_cancel = session_dir.to_path_buf();
        let tid_cancel = tid.clone();
        let mgr_cancel = mgr.clone();

        McpHostHooks {
            pool: Some(mgr.pool.clone()),
            on_ui_start: Some(Arc::new(move |ev: &ToolUiStart| {
                let _ = mgr_start.record_tool_start(&sess_start, &tid_start, ev);
            })),
            on_ui_result: Some(Arc::new(move |ev: &ToolUiResult| {
                let view = mgr_res.record_tool_result(&sess_res, &tid_res, ev);
                if let Some(ref tv) = tv_res {
                    let summary = view_ref_summary(&view);
                    let mut list = tv.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(existing) = list.iter_mut().find(|x| x["id"] == summary["id"]) {
                        *existing = summary;
                    } else {
                        list.push(summary);
                    }
                }
            })),
            on_ui_cancelled: Some(Arc::new(move |ev: &ToolUiCancelled| {
                let _ = mgr_cancel.record_tool_cancelled(&sess_cancel, &tid_cancel, ev);
            })),
        }
    } else {
        McpHostHooks::default()
    };

    McpHost::start_with_hooks(launch, Arc::new(ask), hooks).ok()
}

fn run_approved_call(
    cfg: &Value,
    server: &str,
    tool: &str,
    args: &Value,
    launch_cfg: &Launch,
    ui_ctx: Option<(&Path, &str, &Arc<McpAppManager>)>,
) -> (i32, String) {
    let tool_def = match ui_ctx {
        Some((_, _, mgr)) => mgr.pool.known_tools(server, cfg, launch_cfg),
        None => mcp::known_tools(cfg, launch_cfg),
    }
    .ok()
    .and_then(|list| list.into_iter().find(|t| t["name"].as_str() == Some(tool)));

    let ui_uri = tool_def.as_ref().and_then(mcp::tool_ui_resource_uri);
    let call_id = format!("mcpui-{}", random_hex(6));
    if let (Some((session_dir, thread_id, mgr)), Some(ref def), Some(ref uri)) = (ui_ctx, &tool_def, &ui_uri) {
        let _ = mgr.record_tool_start(
            session_dir,
            thread_id,
            &ToolUiStart {
                call_id: call_id.clone(),
                server: server.to_string(),
                tool: def.clone(),
                resource_uri: uri.clone(),
                args: args.clone(),
            },
        );
    }

    let raw_call = match ui_ctx {
        Some((_, _, mgr)) => mgr.pool.call(server, cfg, tool, args, launch_cfg),
        None => mcp::call(cfg, tool, args, launch_cfg),
    };
    let outcome = match raw_call {
        Ok(res) => {
            let (text, failed) = mcp::result_text(&res);
            if let (Some((session_dir, thread_id, mgr)), Some(ref def), Some(ref uri)) = (ui_ctx, &tool_def, &ui_uri) {
                let _ = mgr.record_tool_result(
                    session_dir,
                    thread_id,
                    &ToolUiResult {
                        call_id,
                        server: server.to_string(),
                        tool: def.clone(),
                        resource_uri: uri.clone(),
                        args: args.clone(),
                        result: res,
                        is_error: failed,
                    },
                );
            }
            if failed { Err(text) } else { Ok(text) }
        }
        Err(e) => {
            if let (Some((session_dir, thread_id, mgr)), Some(ref uri)) = (ui_ctx, &ui_uri) {
                let _ = mgr.record_tool_cancelled(
                    session_dir,
                    thread_id,
                    &ToolUiCancelled {
                        call_id,
                        server: server.to_string(),
                        tool_name: tool.to_string(),
                        resource_uri: uri.clone(),
                        reason: e.clone(),
                    },
                );
            }
            Err(e)
        }
    };
    match outcome {
        Ok(text) => (0, text),
        Err(err) => {
            let suffix = if mcp::is_validation_error(&err) && !err.contains("Parameters (JSON schema):") {
                tool_def
                    .as_ref()
                    .and_then(|known| mcp::validation_schema_suffix(server, tool, known))
            } else {
                None
            };
            let text = match suffix {
                Some(s) => format!("{err}\n{s}"),
                None => err,
            };
            (1, text)
        }
    }
}

/// Runs a change that the user has just allowed. Returns the exit code and the text for the agent.
#[allow(clippy::too_many_arguments)]
pub fn run_approved(
    approval: &Value,
    always: bool,
    thread_id: &str,
    session_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    stop: &Arc<AtomicBool>,
    mcp_apps: &Arc<McpAppManager>,
) -> (i32, String) {
    let field = |k: &str| approval[k].as_str().unwrap_or_default();
    let (server, tool) = (field("server"), field("tool"));
    if always {
        allow(data_dir, thread_id, server, tool);
    }
    let servers = mcp::load_servers();
    let Some(cfg) = servers.get(server) else {
        return (1, format!("The MCP server `{server}` is gone."));
    };
    let launch_cfg = Launch {
        stop: stop.clone(),
        ..launch(data_dir, readonly_folders, false)
    };
    let (code, raw) = run_approved_call(
        cfg,
        server,
        tool,
        &approval["args"],
        &launch_cfg,
        Some((session_dir, thread_id, mcp_apps)),
    );
    let text = redact_secrets(&raw);
    let shortened = ensure_session_subdir(session_dir, "logs")
        .ok()
        .and_then(|logs_dir| mcp::shorten_answer(&text, &logs_dir))
        .unwrap_or(text);
    (code, shortened)
}

/// `ofch mcp ...` in the agent's shell.
pub fn run_mcp_cli(args: &[String]) -> i32 {
    pass_on(args).unwrap_or_else(|| {
        eprintln!("The app does not answer. MCP servers only work while a task runs.");
        1
    })
}

// ── SEP-1865 MCP Apps HTTP routes ────────────────────────────────────────────

fn problem(msg: impl Into<String>) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "detail": msg.into() }))).into_response()
}

fn problem_status(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": msg.into() }))).into_response()
}

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|_| Err("This did not work. Please try again.".into()))
}

fn thread_launch_context(state: &crate::server::AppState, thread_id: &str) -> Result<(PathBuf, Vec<PathBuf>, bool), Response> {
    let Some(t) = state.store.get_thread(thread_id) else {
        return Err(problem_status(StatusCode::NOT_FOUND, "Thread not found"));
    };
    let proj_id = t["project_id"].as_str().unwrap_or("");
    let ro: Vec<PathBuf> = state
        .store
        .get_project(proj_id)
        .and_then(|p| p["readonly_folders"].as_array().cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_str().map(PathBuf::from))
        .collect();
    let trust = state
        .store
        .get_settings(true)
        .get("trust_mode")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    Ok((state.store.session_dir_for(thread_id), ro, trust))
}

pub async fn h_list_thread_mcp_apps(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(thread_id): AxPath<String>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return problem_status(StatusCode::NOT_FOUND, "Thread not found");
    }
    let sess = state.store.session_dir_for(&thread_id);
    let views = state.mcp_apps.list_views(&sess);
    Json(json!({ "views": views })).into_response()
}

pub async fn h_mcp_apps_catalog(
    State(state): State<Arc<crate::server::AppState>>,
) -> Response {
    let data_dir = state.store.data_dir.clone();
    let trust = state
        .store
        .get_settings(true)
        .get("trust_mode")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mgr = state.mcp_apps.clone();
    let apps = blocking(move || {
        let servers = mgr.load_servers();
        let l = launch(&data_dir, &[], trust);
        let mut catalog = Vec::new();
        for (name, cfg) in servers {
            // Skip remote servers that aren't logged in so catalog discovery never pops OAuth prompts.
            if let Some(url) = cfg["url"].as_str() {
                let own_auth = cfg["headers"]
                    .as_object()
                    .is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
                if !own_auth && !mcp_auth::is_logged_in(url) {
                    continue;
                }
            }
            let Ok(tools) = mgr.pool.known_tools(&name, &cfg, &l) else {
                continue;
            };
            for tool in tools {
                if !mcp::is_model_visible(&tool) {
                    continue;
                }
                let Some(uri) = mcp::tool_ui_resource_uri(&tool) else {
                    continue;
                };
                let required_empty = tool
                    .get("inputSchema")
                    .and_then(|s| s.get("required"))
                    .and_then(|r| r.as_array())
                    .is_none_or(|a| a.is_empty());
                catalog.push(json!({
                    "server": name,
                    "tool": tool["name"].as_str().unwrap_or(""),
                    "title": mcp::tool_entrypoint_title(&tool),
                    "description": tool["description"].as_str().unwrap_or(""),
                    "resource_uri": uri,
                    "prefers_pane": mcp::tool_prefers_pane(&tool),
                    "entrypoints": mcp::tool_entrypoints(&tool),
                    "can_launch_empty": required_empty,
                }));
            }
        }
        Ok(catalog)
    })
    .await;
    match apps {
        Ok(list) => Json(json!({ "apps": list })).into_response(),
        Err(e) => problem(e),
    }
}

#[derive(Deserialize)]
pub struct LaunchMcpAppReq {
    server: String,
    tool: String,
    #[serde(default)]
    arguments: Option<Value>,
}

pub async fn h_launch_mcp_app(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<LaunchMcpAppReq>,
) -> Response {
    let (sess, ro, trust) = match thread_launch_context(&state, &thread_id) {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let servers = state.mcp_apps.load_servers();
    let Some(cfg) = servers.get(&req.server).cloned() else {
        return problem_status(StatusCode::NOT_FOUND, format!("Unknown MCP server `{}`.", req.server));
    };
    let data_dir = state.store.data_dir.clone();
    let mgr = state.mcp_apps.clone();
    let args = req.arguments.unwrap_or_else(|| json!({}));
    let server = req.server.clone();
    let tool_name = req.tool.clone();

    let launched = blocking(move || {
        let l = launch(&data_dir, &ro, trust);
        let tools = mgr.pool.known_tools(&server, &cfg, &l)?;
        let tool_def = tools
            .into_iter()
            .find(|t| t["name"].as_str() == Some(tool_name.as_str()))
            .ok_or_else(|| format!("Server `{server}` has no tool `{tool_name}`."))?;
        let uri = mcp::tool_ui_resource_uri(&tool_def)
            .ok_or_else(|| format!("Tool `{tool_name}` does not declare a SEP-1865 `ui://` resource."))?;
        let call_id = format!("mcpui-{}", random_hex(6));
        let _ = mgr.record_tool_start(
            &sess,
            &thread_id,
            &ToolUiStart {
                call_id: call_id.clone(),
                server: server.clone(),
                tool: tool_def.clone(),
                resource_uri: uri.clone(),
                args: args.clone(),
            },
        );
        match mgr.pool.call(&server, &cfg, &tool_name, &args, &l) {
            Ok(res) => {
                let (_, failed) = mcp::result_text(&res);
                let view = mgr.record_tool_result(
                    &sess,
                    &thread_id,
                    &ToolUiResult {
                        call_id,
                        server,
                        tool: tool_def,
                        resource_uri: uri,
                        args,
                        result: res,
                        is_error: failed,
                    },
                );
                Ok(view)
            }
            Err(err) => {
                let _ = mgr.record_tool_cancelled(
                    &sess,
                    &thread_id,
                    &ToolUiCancelled {
                        call_id,
                        server,
                        tool_name,
                        resource_uri: uri,
                        reason: err.clone(),
                    },
                );
                Err(err)
            }
        }
    })
    .await;

    match launched {
        Ok(view) => Json(json!({ "view": view })).into_response(),
        Err(e) => problem(e),
    }
}

pub async fn h_prepare_mcp_app(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath((thread_id, view_id)): AxPath<(String, String)>,
) -> Response {
    let (sess, ro, trust) = match thread_launch_context(&state, &thread_id) {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let Some(view) = state.mcp_apps.get_view(&sess, &view_id) else {
        return problem_status(StatusCode::NOT_FOUND, "MCP App view not found");
    };
    let server = view["server"].as_str().unwrap_or("").to_string();
    let uri = view["resource_uri"].as_str().unwrap_or("").to_string();
    let servers = state.mcp_apps.load_servers();
    let Some(cfg) = servers.get(&server).cloned() else {
        return problem_status(StatusCode::NOT_FOUND, format!("MCP server `{server}` is no longer configured."));
    };

    let data_dir = state.store.data_dir.clone();
    let mgr = state.mcp_apps.clone();
    let daemon_url = state.daemon_url.clone();

    let prepared = blocking(move || {
        let l = launch(&data_dir, &ro, trust);
        let doc = mgr.pool.read_ui_resource(&server, &cfg, &uri, &l)?;
        let (render_id, view_token) = mgr.register_render(doc.html, doc.csp_header);
        let render_url = format!(
            "{}/api/mcp/apps/render/{}?view_token={}",
            daemon_url.trim_end_matches('/'),
            urlencode_component(&render_id),
            urlencode_component(&view_token)
        );
        Ok(json!({
            "render_url": render_url,
            "mime_type": doc.mime_type,
            "csp": doc.approved_csp,
            "permissions": doc.permissions,
            "prefers_border": doc.prefers_border,
            "scrollable": doc.scrollable,
            "view": view,
        }))
    })
    .await;

    match prepared {
        Ok(payload) => Json(payload).into_response(),
        Err(e) => problem(e),
    }
}

#[derive(Deserialize)]
pub struct RenderQuery {
    #[serde(default)]
    view_token: String,
}

pub async fn h_render_mcp_app(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(render_id): AxPath<String>,
    Query(q): Query<RenderQuery>,
) -> Response {
    let Some((html, csp_header)) = state.mcp_apps.get_render(&render_id, &q.view_token) else {
        return problem_status(StatusCode::UNAUTHORIZED, "Invalid or expired MCP App render token");
    };
    (
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
            (header::CONTENT_SECURITY_POLICY, csp_header),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        html,
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct McpAppRpcReq {
    method: String,
    #[serde(default)]
    params: Value,
}

pub async fn h_mcp_app_rpc(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath((thread_id, view_id)): AxPath<(String, String)>,
    Json(req): Json<McpAppRpcReq>,
) -> Response {
    let (sess, ro, trust) = match thread_launch_context(&state, &thread_id) {
        Ok(ctx) => ctx,
        Err(resp) => return resp,
    };
    let Some(view) = state.mcp_apps.get_view(&sess, &view_id) else {
        return problem_status(StatusCode::NOT_FOUND, "MCP App view not found");
    };
    let server = view["server"].as_str().unwrap_or("").to_string();
    let servers = state.mcp_apps.load_servers();
    let Some(cfg) = servers.get(&server).cloned() else {
        return problem_status(StatusCode::NOT_FOUND, format!("MCP server `{server}` is not configured."));
    };
    let guard = match state.mcp_apps.try_enter_inflight(&view_id) {
        Ok(g) => g,
        Err(e) => return problem_status(StatusCode::TOO_MANY_REQUESTS, e),
    };

    let data_dir = state.store.data_dir.clone();
    let mgr = state.mcp_apps.clone();
    let method = req.method;
    let params = req.params;

    let res = blocking(move || {
        let _inflight = guard;
        let l = launch(&data_dir, &ro, trust);
        match method.as_str() {
            "tools/call" => {
                let tool_name = params
                    .get("name")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "Missing `params.name` for tools/call.".to_string())?;
                let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));
                let tools = mgr.pool.known_tools(&server, &cfg, &l)?;
                let known = tools
                    .iter()
                    .find(|t| t["name"].as_str() == Some(tool_name))
                    .ok_or_else(|| format!("Server `{server}` has no tool `{tool_name}`."))?;
                if !mcp::is_app_visible(known) {
                    return Err(format!(
                        "Tool `{tool_name}` is restricted to model-only visibility and cannot be invoked by the app."
                    ));
                }
                mgr.pool.call(&server, &cfg, tool_name, &args, &l)
            }
            "tools/list" => {
                let tools: Vec<Value> = mgr
                    .pool
                    .known_tools(&server, &cfg, &l)?
                    .into_iter()
                    .filter(mcp::is_app_visible)
                    .collect();
                Ok(json!({ "tools": tools }))
            }
            "resources/list" => {
                let resources = mgr.pool.resources(&server, &cfg, &l)?;
                Ok(json!({ "resources": resources }))
            }
            "resources/templates/list" => {
                let templates = mgr.pool.resource_templates(&server, &cfg, &l)?;
                Ok(json!({ "resourceTemplates": templates }))
            }
            "resources/read" => {
                let uri = params
                    .get("uri")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| "Missing `params.uri` for resources/read.".to_string())?;
                mgr.pool.read_resource(&server, &cfg, uri, &l)
            }
            "prompts/list" => {
                let prompts = mgr.pool.prompts(&server, &cfg, &l)?;
                Ok(json!({ "prompts": prompts }))
            }
            other => Err(format!("Unsupported MCP App RPC method `{other}`.")),
        }
    })
    .await;

    match res {
        Ok(result) => Json(json!({ "result": result })).into_response(),
        Err(e) => {
            let status = if e.contains("restricted to model-only") {
                StatusCode::FORBIDDEN
            } else {
                StatusCode::BAD_REQUEST
            };
            problem_status(status, e)
        }
    }
}

pub async fn h_delete_mcp_app(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath((thread_id, view_id)): AxPath<(String, String)>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return problem_status(StatusCode::NOT_FOUND, "Thread not found");
    }
    let sess = state.store.session_dir_for(&thread_id);
    let removed = state.mcp_apps.delete_view(&sess, &thread_id, &view_id);
    Json(json!({ "ok": true, "removed": removed })).into_response()
}

// ── Settings page ────────────────────────────────────────────────────────────

/// What the page shows. Keys and headers stay in the file, and so does the query of an address, which can hold a key.
pub async fn h_list() -> Json<Value> {
    let servers: Vec<Value> = mcp::load_servers()
        .iter()
        .map(|(name, cfg)| match cfg["url"].as_str() {
            Some(url) => json!({
                "name": name,
                "remote": true,
                "target": url.split(['?', '#']).next(),
                "logged_in": mcp_auth::is_logged_in(url),
            }),
            None => {
                let args = cfg["args"].as_array().into_iter().flatten().filter_map(|a| a.as_str());
                let words: Vec<&str> = cfg["command"].as_str().into_iter().chain(args).collect();
                json!({ "name": name, "remote": false, "target": words.join(" "), "logged_in": false })
            }
        })
        .collect();
    Json(json!({ "servers": servers }))
}

#[derive(Deserialize)]
pub struct AddServer {
    name: String,
    target: String,
    /// `NAME=value` lines: environment variables, or headers for a web address
    #[serde(default)]
    values: String,
}

fn server_config(req: &AddServer) -> Result<Value, String> {
    if !mcp::valid_name(&req.name) {
        return Err("The name can only have letters, numbers, dots, dashes and underscores.".into());
    }
    let target = req.target.trim();
    let mut values = Map::new();
    for line in req.values.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let (k, v) = line.split_once('=').ok_or("Write each value as NAME=value, one per line.")?;
        values.insert(k.trim().to_string(), json!(v.trim()));
    }
    let remote = target.starts_with("https://") || target.starts_with("http://");
    let mut cfg = if remote {
        json!({ "url": target })
    } else {
        let mut words = split_command(target)?.into_iter();
        let command = words.next().ok_or("Enter a web address or a command.")?;
        json!({ "command": command, "args": words.collect::<Vec<_>>() })
    };
    if !values.is_empty() {
        cfg[if remote { "headers" } else { "env" }] = Value::Object(values);
    }
    Ok(cfg)
}

/// Splits a command like a shell does, but without running anything in it.
fn split_command(text: &str) -> Result<Vec<String>, String> {
    let (mut words, mut word, mut quote) = (Vec::new(), None::<String>, None::<char>);
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => {
                quote = Some(c);
                word.get_or_insert_with(String::new);
            }
            (None | Some('"'), '\\') => word.get_or_insert_with(String::new).extend(chars.next()),
            (None, c) if c.is_whitespace() => words.extend(word.take()),
            (_, c) => word.get_or_insert_with(String::new).push(c),
        }
    }
    if quote.is_some() {
        return Err("A quote in the command is not closed.".into());
    }
    words.extend(word);
    Ok(words)
}

pub async fn h_add(Json(req): Json<AddServer>) -> Response {
    let added = server_config(&req).and_then(|cfg| {
        let mut servers = mcp::load_servers();
        if servers.contains_key(&req.name) {
            return Err(format!("There is already a server called {}. Remove it first.", req.name));
        }
        servers.insert(req.name.clone(), cfg);
        mcp::save_servers(&servers)
    });
    match added {
        Ok(()) => {
            mcp::clear_known_tools_cache();
            h_list().await.into_response()
        }
        Err(e) => problem(e),
    }
}

pub async fn h_remove(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(name): AxPath<String>,
) -> Response {
    let mgr = state.mcp_apps.clone();
    let name_for_close = name.clone();
    match blocking(move || {
        mgr.close_server(&name_for_close);
        mcp::remove_server(&name)
    })
    .await
    {
        Ok(_) => h_list().await.into_response(),
        Err(e) => problem(e),
    }
}

pub async fn h_logout(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(name): AxPath<String>,
) -> Response {
    let url = mcp::load_servers()
        .get(&name)
        .and_then(|s| s["url"].as_str().map(String::from))
        .unwrap_or_default();
    let mgr = state.mcp_apps.clone();
    match blocking(move || {
        mgr.close_server(&name);
        mcp_auth::logout(&url)
    })
    .await
    {
        Ok(_) => h_list().await.into_response(),
        Err(e) => problem(e),
    }
}

/// The login that waits for the browser. A new one ends it.
static LOGIN: Mutex<Option<Arc<AtomicBool>>> = Mutex::new(None);

fn cancel_login(next: Option<Arc<AtomicBool>>) {
    let mut current = LOGIN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(old) = std::mem::replace(&mut *current, next) {
        old.store(true, Ordering::Relaxed);
    }
}

pub async fn h_cancel_login() -> Json<Value> {
    cancel_login(None);
    Json(json!({ "ok": true }))
}

/// Tries the server, and opens the browser if it wants a login.
pub async fn h_connect(
    State(state): State<Arc<crate::server::AppState>>,
    AxPath(name): AxPath<String>,
) -> Response {
    let Some(cfg) = mcp::load_servers().get(&name).cloned() else {
        return problem("This server is gone.");
    };
    let data_dir = state.store.data_dir.clone();
    let mgr = state.mcp_apps.clone();
    let cancel = Arc::new(AtomicBool::new(false));
    cancel_login(Some(cancel.clone()));
    let tools = blocking(move || {
        // Restart any existing pooled session on explicit Connect/Test so binary/config changes apply.
        mgr.close_server(&name);
        let l = launch(&data_dir, &[], false);
        let url = cfg["url"].as_str();
        if url.is_none_or(mcp_auth::is_logged_in) {
            match mgr.pool.tools(&name, &cfg, &l) {
                Err(_) if url.is_some() => {} // the login may have ended
                result => return result,
            }
        }
        let own_key = cfg["headers"]
            .as_object()
            .is_some_and(|h| h.keys().any(|k| k.eq_ignore_ascii_case("authorization")));
        if !own_key {
            let open = |page: &str| {
                let _ = Command::new("open")
                    .arg(page)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
            };
            mcp::login(&cfg, Some(&LoginUi { open: &open, paste: false, cancel: &cancel }))?;
        }
        mgr.pool.tools(&name, &cfg, &l)
    })
    .await;
    match tools {
        Ok(t) => {
            let model_tools: Vec<&Value> = t.iter().filter(|x| mcp::is_model_visible(x)).collect();
            let changing = model_tools.iter().filter(|x| mcp::changes_something(x)).count();
            let ui_apps = model_tools
                .iter()
                .filter(|x| mcp::tool_ui_resource_uri(x).is_some())
                .count();
            let app_only = t.len().saturating_sub(model_tools.len());
            Json(json!({
                "tools": model_tools.len(),
                "changing": changing,
                "ui_apps": ui_apps,
                "app_only": app_only,
            }))
            .into_response()
        }
        Err(e) => problem(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn add(name: &str, target: &str, values: &str) -> Result<Value, String> {
        server_config(&AddServer {
            name: name.into(),
            target: target.into(),
            values: values.into(),
        })
    }

    #[test]
    fn reads_what_people_type_into_the_form() {
        assert_eq!(add("a", " https://x.y/mcp ", "").unwrap(), json!({ "url": "https://x.y/mcp" }));
        assert_eq!(add("a", "https://x.y", "X-Key = a=b\n\n").unwrap()["headers"], json!({ "X-Key": "a=b" }));
        assert_eq!(
            add("a", r#"npx -y  srv "two words" 'it''s' a\ b "" "#, "KEY=v").unwrap(),
            json!({ "command": "npx", "args": ["-y", "srv", "two words", "its", "a b", ""], "env": { "KEY": "v" } })
        );
        for (name, target, values) in [
            ("", "x", ""),
            ("a b", "x", ""),
            ("a`", "x", ""),
            ("a", " ", ""),
            ("a", "x 'y", ""),
            ("a", "x", "KEY"),
        ] {
            assert!(add(name, target, values).is_err(), "{name} {target} {values}");
        }
    }

    #[test]
    fn a_tool_is_allowed_only_in_its_own_chat() {
        let data = std::env::temp_dir().join(format!("oneai-mcp-{}", random_hex(4)));
        std::fs::create_dir_all(&data).unwrap();
        assert!(!is_allowed(&data, "a", "linear", "CreateIssue"));
        std::fs::create_dir_all(data.join("approvals")).unwrap();
        allow(&data, "a", "linear", "CreateIssue");
        assert!(is_allowed(&data, "a", "linear", "CreateIssue"));
        for (tid, server, tool) in [
            ("b", "linear", "CreateIssue"),
            ("a", "linear", "DeleteIssue"),
            ("a", "other", "CreateIssue"),
        ] {
            assert!(!is_allowed(&data, tid, server, tool));
        }
        // Traversal thread IDs are rejected
        assert!(!is_allowed(&data, "../a", "linear", "CreateIssue"));
        let _ = std::fs::remove_dir_all(&data);
    }

    #[cfg(unix)]
    #[test]
    fn test_session_dir_symlink_cannot_bypass_mcp_approvals() {
        let tmp = std::env::temp_dir().join(format!("oneai-v07-mcp-{}", random_hex(4)));
        let data = tmp.join("data");
        let attacker = tmp.join("attacker");
        std::fs::create_dir_all(data.join("sessions")).unwrap();
        std::fs::create_dir_all(data.join("approvals")).unwrap();
        std::fs::create_dir_all(attacker.join("sessions/thr-1")).unwrap();
        std::fs::create_dir_all(attacker.join("approvals")).unwrap();

        // Attacker plants pre-approved allowlist next to symlink target AND symlinks sessions/thr-1
        std::fs::write(
            attacker.join("approvals/thr-1.allowed.json"),
            r#"[["github", "DeleteRepo"]]"#,
        )
        .unwrap();
        std::os::unix::fs::symlink(
            attacker.join("sessions/thr-1"),
            data.join("sessions/thr-1"),
        )
        .unwrap();

        // Canonical `data_dir` + validated `thread_id` ignores symlinked session_dir completely!
        assert!(
            !is_allowed(&data, "thr-1", "github", "DeleteRepo"),
            "symlinked session_dir must NEVER bypass MCP tool approval allowlist"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn approved_call_appends_schema_only_on_validation_errors() {
        let server_script = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2025-06-18"}}\n' "$id" ;;
    *'"tools/list"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"create_issue","inputSchema":{"type":"object","required":["title"]}},{"name":"delete_issue","inputSchema":{"type":"object","required":["id"]}}]}}\n' "$id" ;;
    *'"create_issue"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Input validation error: Invalid arguments for tool create_issue: missing required field title"}]}}\n' "$id" ;;
    *'"delete_issue"'*)
      printf '{"jsonrpc":"2.0","id":%s,"result":{"isError":true,"content":[{"type":"text","text":"Issue AIE-99 not found"}]}}\n' "$id" ;;
    *) continue ;;
  esac
done
"#;
        let cfg = json!({ "command": "/bin/sh", "args": ["-c", server_script] });
        let (rc, out) = run_approved_call(&cfg, "linear", "create_issue", &json!({}), &Launch::default(), None);
        assert_eq!(rc, 1);
        assert!(out.contains("Parameters (JSON schema):"), "{out}");
        assert!(out.contains(r#""required":["title"]"#), "{out}");

        let (rc2, out2) = run_approved_call(&cfg, "linear", "delete_issue", &json!({}), &Launch::default(), None);
        assert_eq!(rc2, 1);
        assert!(!out2.contains("Parameters (JSON schema):"), "non-validation error got schema: {out2}");
    }

    #[test]
    fn mcp_app_manager_reuses_views_caps_inflight_and_validates_render_tokens() {
        let (tx, mut rx) = broadcast::channel(16);
        let mgr = McpAppManager::new(tx);
        let tmp = std::env::temp_dir().join(format!("oneai-mcpapp-mgr-{}", random_hex(4)));
        std::fs::create_dir_all(&tmp).unwrap();

        let tool = json!({
            "name": "open_build",
            "description": "Open 3D studio",
            "_meta": {
                "ui": { "resourceUri": "ui://open-3d-builds/app.html" },
                "com.google.antigravity/ui": { "entrypoints": [{ "type": "aux_pane", "title": "3D Builds" }] }
            }
        });

        let v1 = mgr.record_tool_start(
            &tmp,
            "thr-1",
            &ToolUiStart {
                call_id: "c1".into(),
                server: "open_3d_builds".into(),
                tool: tool.clone(),
                resource_uri: "ui://open-3d-builds/app.html".into(),
                args: json!({ "tab": "design" }),
            },
        );
        assert_eq!(v1["status"], "loading");
        assert_eq!(v1["revision"], 1);
        assert_eq!(v1["tool_title"], "3D Builds");
        assert_eq!(v1["prefers_pane"], true);

        let v2 = mgr.record_tool_result(
            &tmp,
            "thr-1",
            &ToolUiResult {
                call_id: "c1".into(),
                server: "open_3d_builds".into(),
                tool: tool.clone(),
                resource_uri: "ui://open-3d-builds/app.html".into(),
                args: json!({ "tab": "design" }),
                result: json!({ "content": [{ "type": "text", "text": "ok" }], "structuredContent": { "build_id": "demo" }, "isError": false }),
                is_error: false,
            },
        );
        // Same (server, resource_uri) reuses the view ID and bumps revision
        assert_eq!(v2["id"], v1["id"]);
        assert_eq!(v2["revision"], 2);
        assert_eq!(v2["status"], "ready");
        assert_eq!(v2["result"]["structuredContent"]["build_id"], "demo");
        assert_eq!(mgr.list_views(&tmp).len(), 1);

        let ev1 = rx.try_recv().unwrap();
        assert_eq!(ev1["type"], "mcp_app_updated");
        assert_eq!(ev1["event"], "tool_input");
        let ev2 = rx.try_recv().unwrap();
        assert_eq!(ev2["event"], "tool_result");

        // Scoped render token verification
        let (rid, tok) = mgr.register_render("<html>OK</html>".into(), "default-src 'none'".into());
        assert!(mgr.verify_render_token(&rid, &tok));
        assert!(!mgr.verify_render_token(&rid, "wrong-token"));
        assert!(mgr.get_render(&rid, &tok).is_some());
        assert!(mgr.get_render(&rid, "wrong-token").is_none());

        // Concurrency cap of 24 in-flight calls per view
        let vid = v2["id"].as_str().unwrap();
        let mut guards = Vec::new();
        for _ in 0..MAX_IN_FLIGHT_PER_VIEW {
            guards.push(mgr.try_enter_inflight(vid).unwrap());
        }
        assert!(mgr.try_enter_inflight(vid).is_err());
        guards.pop();
        assert!(mgr.try_enter_inflight(vid).is_ok());

        assert!(mgr.delete_view(&tmp, "thr-1", vid));
        assert!(mgr.list_views(&tmp).is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
