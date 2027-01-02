//! In-process hardened localhost Axum HTTP + SSE + WebSocket server for One AI Harness.
//!
//! Security hardening:
//! - Binds strictly to `127.0.0.1:4110`.
//! - Ephemeral 256-bit `ipc_token` per app launch (delivered only via Tauri IPC to the WebView).
//! - Separate per-thread `browser_token = HMAC(ipc_token, thread_id)` accepted ONLY on that
//!   thread's `/browser/action` endpoint so untrusted agent bash can never access settings/cloud/shell.
//! - Strict `Origin` allowlist rejecting arbitrary websites attempting localhost CSRF/probing.

use crate::artifacts::{artifacts_dir_for, delete_artifact, read_artifact, sync_artifacts};
use crate::browser::BrowserManager;
use crate::executor::{
    clear_pending_host_approval, clear_pending_shell_events, exec_bash_host_approved, exec_bash_scrubbed,
    prune_transcript_entry, read_pending_host_approval, read_pending_shell_events, read_plan_steps, truncate_for_fork,
    rollback_transcript, run_thin_turn_loop_with_mcp, save_uploaded_attachment, stage_pending_user_attachments,
    sandbox_wrap, summarize_transcript, write_plan_steps, RunControl, HOST_COMMAND_MAX_SECS,
};
#[cfg(test)]
use crate::executor::run_thin_turn_loop;
use crate::timers::{build_wakeup_prompt, format_duration_short, now_ms, ThreadTimer};
use crate::git_ops::{
    commit_all, create_worktree, get_repo_info, get_workspace_diff, has_commits, is_git_repo,
    list_sibling_directories, push_and_open_pr, run_local_shell, sync_local_checkout_to_default_branch,
};
use crate::models::{model_catalog, SkillMeta, DEFAULT_CLOUD_URL, DEFAULT_FALLBACK_MODEL};
use crate::remote::{
    detect_host_name, ensure_persistent_host_id, list_paired_devices, revoke_paired_device, start_pairing,
    RemoteBridge,
};
use crate::skills::discover_skills;
use crate::store::{
    atomic_write_json_inside, detect_gcloud_project_nonblocking, ensure_session_subdir,
    expand_tilde, open_inside, random_hex, safe_read_json_inside, utc_now_iso, DeskStore,
};
use crate::transport::{CloudApiError, CloudClient};
use crate::voice::VoiceRelay;
use async_stream::stream;
use axum::extract::ws::{Message as WsMsg, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path as AxPath, Query, Request, State};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use base64::Engine;
use futures_util::{SinkExt, StreamExt};
use hmac::{Hmac, Mac};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::Sha256;
use std::collections::{HashMap, HashSet, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;
use tower_http::cors::{AllowOrigin, CorsLayer};

type HmacSha256 = Hmac<Sha256>;

pub const LOCAL_BIND_ADDR: &str = "127.0.0.1:4110";

const ALLOWED_ORIGINS: &[&str] = &[
    "http://127.0.0.1:1420",
    "http://localhost:1420",
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
];

const PROJECT_GIT_CACHE_TTL: Duration = Duration::from_secs(30);
const SKILLS_CACHE_TTL: Duration = Duration::from_secs(20);

#[derive(Clone, Copy, Default)]
pub struct ThreadEnrichOptions {
    pub compact_tools: bool,
    pub include_thoughts: bool,
    pub include_artifacts: bool,
}

fn compact_history_for_stream(history: &mut Value, include_thoughts: bool) {
    let Some(items) = history.as_array_mut() else {
        return;
    };
    for item in items.iter_mut() {
        let Some(obj) = item.as_object_mut() else {
            continue;
        };
        if obj.get("kind").and_then(|v| v.as_str()) != Some("turn") {
            continue;
        }
        if !include_thoughts {
            obj.remove("thoughts");
        }
        if let Some(tools) = obj.get_mut("tools").and_then(|v| v.as_array_mut()) {
            for tool in tools.iter_mut() {
                if let Some(tobj) = tool.as_object_mut() {
                    tobj.remove("output");
                    tobj.remove("image_data_url");
                    if let Some(cmd) = tobj.get("cmd").and_then(|v| v.as_str()) {
                        if cmd.len() > 240 {
                            let short: String = cmd.chars().take(240).collect();
                            tobj.insert("cmd".into(), Value::String(short));
                        }
                    }
                }
            }
        }
    }
}

pub struct AppState {
    pub store: DeskStore,
    pub cloud: CloudClient,
    pub browser_mgr: BrowserManager,
    pub mcp_apps: Arc<crate::mcp::McpAppManager>,
    pub voice_relay: VoiceRelay,
    pub remote: RemoteBridge,
    pub sse_tx: broadcast::Sender<Value>,
    pub active_runs: Mutex<HashMap<String, Arc<RunControl>>>,
    pub followups: Mutex<HashMap<String, VecDeque<String>>>,
    pub cached_models: Mutex<Option<(Instant, Value)>>,
    pub project_git_cache: Mutex<HashMap<String, (Instant, Value)>>,
    pub skills_cache: Mutex<HashMap<(PathBuf, Option<std::ffi::OsString>), (Instant, Vec<SkillMeta>)>>,
    pub project_git_refresh_in_flight: AtomicBool,
    pub ipc_token: String,
    pub daemon_url: String,
}

impl AppState {
    pub fn new(custom_data_dir: Option<PathBuf>, ipc_token: String, daemon_url: String) -> Arc<Self> {
        let (sse_tx, _) = broadcast::channel(256);
        let daemon_port = reqwest::Url::parse(&daemon_url)
            .ok()
            .and_then(|u| u.port_or_known_default());
        let store = DeskStore::new(custom_data_dir);
        let browser_mgr = BrowserManager::new(store.data_dir.clone(), sse_tx.clone(), daemon_port);
        let mcp_apps = Arc::new(crate::mcp::McpAppManager::new(sse_tx.clone()));
        if !store.has_saved_vertex_project() {
            let tx = sse_tx.clone();
            let _ = detect_gcloud_project_nonblocking(Some(Box::new(move |_| {
                let _ = tx.send(json!({ "type": "settings_changed" }));
            })));
        }
        let host_id = ensure_persistent_host_id(&store);
        let host_name = detect_host_name();
        let remote = RemoteBridge::new(host_id, host_name);
        Arc::new(Self {
            store,
            cloud: CloudClient::new(),
            browser_mgr,
            mcp_apps,
            voice_relay: VoiceRelay::new(),
            remote,
            sse_tx,
            active_runs: Mutex::new(HashMap::new()),
            followups: Mutex::new(HashMap::new()),
            cached_models: Mutex::new(None),
            project_git_cache: Mutex::new(HashMap::new()),
            skills_cache: Mutex::new(HashMap::new()),
            project_git_refresh_in_flight: AtomicBool::new(false),
            ipc_token,
            daemon_url,
        })
    }

    pub fn health_payload(&self) -> Value {
        let (caps_on, daily_cap) = self.store.get_cost_cap_settings();
        json!({
            "ok": true,
            "version": env!("CARGO_PKG_VERSION"),
            "runtime": "native-rust",
            "telemetry": false,
            "today_spend_usd": self.store.today_spend_usd(),
            "cost_caps_enabled": caps_on,
            "daily_cost_cap_usd": daily_cap,
        })
    }

    /// Returns cached remote models if still valid, otherwise the built-in catalog immediately (zero network I/O).
    pub fn cached_models_or_default(&self) -> Value {
        if let Ok(g) = self.cached_models.lock() {
            if let Some((exp, ref val)) = *g {
                if Instant::now() < exp {
                    if let Some(arr) = val.get("models").and_then(|v| v.as_array()) {
                        if !arr.is_empty() {
                            return Value::Array(arr.clone());
                        }
                    }
                }
            }
        }
        json!(model_catalog())
    }

    fn merge_project_git_info(mut p: Value, info: Option<&Value>) -> Value {
        if let Some(po) = p.as_object_mut() {
            if let Some(io) = info.and_then(|v| v.as_object()) {
                for (k, v) in io {
                    po.insert(k.clone(), v.clone());
                }
            } else {
                po.entry("is_git".to_string()).or_insert_with(|| json!(false));
                po.entry("branch".to_string()).or_insert_with(|| json!(""));
                po.entry("ahead".to_string()).or_insert_with(|| json!(0));
                po.entry("behind".to_string()).or_insert_with(|| json!(0));
            }
            po.entry("readonly_folders".to_string()).or_insert_with(|| json!([]));
        }
        p
    }

    /// Returns projects from state.json immediately merged with any cached git info, plus whether any entry needs a background refresh.
    pub fn list_projects_fast(&self) -> (Vec<Value>, bool) {
        let projects = self.store.list_projects();
        let now = Instant::now();
        let cache = self.project_git_cache.lock().unwrap();
        let mut needs_refresh = false;
        let out = projects
            .into_iter()
            .map(|p| {
                let path_s = p.get("path").and_then(|v| v.as_str()).unwrap_or("");
                let cached_info = match cache.get(path_s) {
                    Some((ts, info)) => {
                        if now.duration_since(*ts) >= PROJECT_GIT_CACHE_TTL {
                            needs_refresh = true;
                        }
                        Some(info)
                    }
                    None => {
                        needs_refresh = true;
                        None
                    }
                };
                Self::merge_project_git_info(p, cached_info)
            })
            .collect();
        (out, needs_refresh)
    }

    pub fn list_threads_summary(&self) -> Vec<Value> {
        let active_ids: HashSet<String> = self.active_runs.lock().unwrap().keys().cloned().collect();
        let armed_all = self.store.list_armed_timers(None);
        self.store
            .list_threads()
            .into_iter()
            .map(|mut t| {
                let tid = t.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let thr_timers: Vec<&ThreadTimer> = armed_all.iter().filter(|tm| tm.thread_id == tid).collect();
                let ext_lock = ofch_core::sessions::inspect_external_turn_lock(&self.store.data_dir, &tid);
                let eff = self.effective_status(&t, active_ids.contains(&tid) || ext_lock.is_some(), !thr_timers.is_empty());
                t["status"] = Value::String(eff);
                if let Some(info) = ext_lock {
                    t["running_client"] = Value::String(info.client);
                }
                t["timers"] = json!(thr_timers);
                t["pending_approval"] = read_pending_host_approval(&self.store.data_dir, &tid).unwrap_or(Value::Null);
                t
            })
            .collect()
    }

    /// The sandbox for git calls that the app makes on its own.
    fn git_wrap(&self) -> Vec<String> {
        sandbox_wrap(&self.store.data_dir, &[], false)
    }

    pub fn invalidate_models_cache(&self) {
        if let Ok(mut g) = self.cached_models.lock() {
            *g = None;
        }
    }

    /// Fetch the live server-controlled model catalog (`GET /api/v1/models`) when signed in,
    /// cached for 5 minutes so admins can add/restrict models remotely without app updates.
    pub async fn resolve_remote_catalog(&self) -> Option<Value> {
        let settings = self.store.get_settings(false);
        let tok = settings
            .get("cloud_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if tok.is_empty() {
            return None;
        }
        if let Ok(g) = self.cached_models.lock() {
            if let Some((exp, ref val)) = *g {
                if Instant::now() < exp {
                    return Some(val.clone());
                }
            }
        }
        if let Ok(Some((fetched, cacheable))) = self.cloud.fetch_models_with_meta(&settings).await {
            if cacheable {
                if let Ok(mut g) = self.cached_models.lock() {
                    *g = Some((Instant::now() + Duration::from_secs(300), fetched.clone()));
                }
            }
            return Some(fetched);
        }
        None
    }

    pub fn browser_token_for(&self, thread_id: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(self.ipc_token.as_bytes()).expect("HMAC");
        mac.update(format!("browser:{thread_id}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    pub fn timer_token_for(&self, thread_id: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(self.ipc_token.as_bytes()).expect("HMAC");
        mac.update(format!("timer:{thread_id}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    pub fn theme_token_for(&self, thread_id: &str) -> String {
        let mut mac = HmacSha256::new_from_slice(self.ipc_token.as_bytes()).expect("HMAC");
        mac.update(format!("theme:{thread_id}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    /// Scoped read-only token accepted strictly on `GET /api/threads/{tid}/artifacts/raw`
    /// for one exact artifact name — never exposes the master `ipc_token` in browser URLs.
    pub fn artifact_token_for(&self, thread_id: &str, artifact_name: &str) -> String {
        let clean = artifact_name.trim().trim_start_matches('/');
        let mut mac = HmacSha256::new_from_slice(self.ipc_token.as_bytes()).expect("HMAC");
        mac.update(format!("artifact:{thread_id}:{clean}").as_bytes());
        hex::encode(mac.finalize().into_bytes())
    }

    pub fn broadcast(&self, ev: Value) {
        let _ = self.sse_tx.send(ev);
    }

    fn effective_status(&self, thread: &Value, is_active: bool, has_armed_timer: bool) -> String {
        if is_active {
            return "running".into();
        }
        if has_armed_timer {
            return "waiting".into();
        }
        let st = thread.get("status").and_then(|v| v.as_str()).unwrap_or("idle");
        if st == "running" {
            "interrupted".into()
        } else {
            st.to_string()
        }
    }

    fn discover_skills_cached(&self, ws: &Path, force_refresh: bool) -> Vec<SkillMeta> {
        let canon_ws = fs::canonicalize(ws).unwrap_or_else(|_| ws.to_path_buf());
        let key = (canon_ws.clone(), std::env::var_os("HOME"));
        if !force_refresh {
            if let Ok(cache) = self.skills_cache.lock() {
                if let Some((ts, ref items)) = cache.get(&key) {
                    if Instant::now().duration_since(*ts) < SKILLS_CACHE_TTL {
                        return items.clone();
                    }
                }
            }
        }
        let fresh = discover_skills(&self.store.data_dir, Some(&canon_ws));
        if let Ok(mut cache) = self.skills_cache.lock() {
            cache.insert(key, (Instant::now(), fresh.clone()));
        }
        fresh
    }

    fn enrich_thread(&self, thread: Value) -> Value {
        self.enrich_thread_with_opts(thread, ThreadEnrichOptions::default())
    }

    fn enrich_thread_with_opts(&self, mut thread: Value, opts: ThreadEnrichOptions) -> Value {
        let tid = thread.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let sess = self.store.session_dir_for(&tid);
        let mut history = safe_read_json_inside(&sess, &sess.join("ui_history.json"), json!([]));
        if opts.compact_tools {
            compact_history_for_stream(&mut history, opts.include_thoughts);
            thread["history_compact"] = json!(true);
        }
        let steps = read_plan_steps(&sess);
        let pending_approval = read_pending_host_approval(&self.store.data_dir, &tid);
        let pending_shell = read_pending_shell_events(&sess);
        let running = self.active_runs.lock().unwrap().contains_key(&tid);
        let ext_lock = ofch_core::sessions::inspect_external_turn_lock(&self.store.data_dir, &tid);
        let armed_timers = self.store.list_armed_timers(Some(&tid));
        let queued: Vec<String> = self
            .followups
            .lock()
            .unwrap()
            .get(&tid)
            .map(|q| q.iter().cloned().collect())
            .unwrap_or_default();
        let eff = self.effective_status(&thread, running || ext_lock.is_some(), !armed_timers.is_empty());
        if let Some(info) = ext_lock {
            thread["running_client"] = Value::String(info.client);
        }
        let proj_id = thread.get("project_id").and_then(|v| v.as_str()).unwrap_or("").to_string();
        if !thread.get("extra_folders").map(|v| v.is_array()).unwrap_or(false) {
            thread["extra_folders"] = json!([]);
        }
        let overridden_paths: HashSet<String> = thread["extra_folders"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("path").and_then(|v| v.as_str()))
                    .map(|p| {
                        fs::canonicalize(expand_tilde(p))
                            .unwrap_or_else(|_| PathBuf::from(p))
                            .to_string_lossy()
                            .to_string()
                    })
                    .collect()
            })
            .unwrap_or_default();
        let inherited_ro: Vec<String> = self
            .store
            .get_project_readonly_folders(&proj_id)
            .into_iter()
            .map(|p| p.to_string_lossy().to_string())
            .filter(|p| !overridden_paths.contains(p))
            .collect();
        thread["project_readonly_folders"] = json!(inherited_ro);
        if thread.get("pinned").is_none() {
            thread["pinned"] = json!(false);
        }
        if thread.get("archived").is_none() {
            thread["archived"] = json!(false);
        }
        thread["status"] = Value::String(eff);
        thread["queued_prompts"] = json!(queued);
        thread["timers"] = json!(armed_timers);
        thread["steps"] = Value::Array(steps);
        thread["pending_approval"] = pending_approval.unwrap_or(Value::Null);
        thread["pending_shell_events"] = Value::Array(pending_shell);
        thread["history"] = if history.is_array() { history } else { json!([]) };
        if opts.include_artifacts {
            let (artifacts, _) = sync_artifacts(&sess);
            thread["artifacts"] = Value::Array(artifacts);
        }
        thread
    }
}

fn err_resp(status: StatusCode, msg: impl Into<String>) -> Response {
    (status, Json(json!({ "detail": msg.into() }))).into_response()
}

fn cloud_err(e: CloudApiError) -> Response {
    let st = StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_GATEWAY);
    err_resp(st, e.message)
}

fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn percent_decode_query_value(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Ok(s), Some(b)) = (
                    std::str::from_utf8(&bytes[i + 1..i + 3]),
                    std::str::from_utf8(&bytes[i + 1..i + 3])
                        .ok()
                        .and_then(|h| u8::from_str_radix(h, 16).ok()),
                ) {
                    let _ = s;
                    out.push(b);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn urlencode_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn extract_query_param(query: Option<&str>, key: &str) -> Option<String> {
    let q = query?;
    for pair in q.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == key {
                return Some(percent_decode_query_value(v));
            }
        }
    }
    None
}

fn is_loopback_host(host: &str) -> bool {
    let h = host.trim();
    if h.is_empty() {
        return false;
    }
    let (name, port) = match h.rsplit_once(':') {
        Some((n, p)) if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok() => (n, true),
        Some(_) => return false,
        None => (h, false),
    };
    let _ = port;
    name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost")
}

async fn ipc_auth_middleware(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    if req.method() == Method::OPTIONS {
        return next.run(req).await;
    }
    // Reject cross-origin requests from untrusted web pages
    if let Some(origin) = req.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        if !ALLOWED_ORIGINS.contains(&origin) {
            return err_resp(StatusCode::FORBIDDEN, "Untrusted Origin blocked");
        }
    }
    let path = req.uri().path().to_string();
    if path == "/api/health" {
        let host_ok = req
            .headers()
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .is_some_and(is_loopback_host);
        if !host_ok {
            return err_resp(StatusCode::FORBIDDEN, "Untrusted Host blocked");
        }
        return next.run(req).await;
    }

    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let is_artifact_raw = req.method() == Method::GET
        && parts.len() == 5
        && parts[0] == "api"
        && parts[1] == "threads"
        && parts[3] == "artifacts"
        && parts[4] == "raw";
    let is_mcp_app_render = req.method() == Method::GET
        && parts.len() == 5
        && parts[0] == "api"
        && parts[1] == "mcp"
        && parts[2] == "apps"
        && parts[3] == "render";

    // 1. Primary WebView IPC token (header everywhere; query param ONLY for EventSource/WS,
    //    explicitly disallowed on /artifacts/raw and /mcp/apps/render so master IPC token never enters iframe/browser URLs)
    let hdr_tok = req
        .headers()
        .get("x-oneai-ipc-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let query_tok = if is_artifact_raw || is_mcp_app_render {
        String::new()
    } else {
        extract_query_param(req.uri().query(), "ipc_token").unwrap_or_default()
    };
    let supplied = if !hdr_tok.is_empty() { hdr_tok } else { &query_tok };

    if !supplied.is_empty() && ct_eq(supplied, &state.ipc_token) {
        req.extensions_mut().insert(IpcAuthScope { full_ipc: true });
        return next.run(req).await;
    }

    // 1b. Scoped single-artifact preview token accepted strictly on GET /api/threads/{tid}/artifacts/raw
    if is_artifact_raw {
        let tid = parts[2];
        let name = extract_query_param(req.uri().query(), "name").unwrap_or_default();
        let atok = extract_query_param(req.uri().query(), "artifact_token").unwrap_or_default();
        if !name.trim().is_empty() && !atok.is_empty() {
            let expected = state.artifact_token_for(tid, &name);
            if ct_eq(&atok, &expected) {
                req.extensions_mut().insert(IpcAuthScope { full_ipc: false });
                return next.run(req).await;
            }
        }
    }

    // 1c. Scoped single-render token accepted strictly on GET /api/mcp/apps/render/{render_id}
    if is_mcp_app_render {
        let render_id = parts[4];
        let vtok = extract_query_param(req.uri().query(), "view_token").unwrap_or_default();
        if state.mcp_apps.verify_render_token(render_id, &vtok) {
            req.extensions_mut().insert(IpcAuthScope { full_ipc: false });
            return next.run(req).await;
        }
    }

    // 2. Scoped browser-only token accepted strictly on POST /api/threads/{tid}/browser/action
    if req.method() == Method::POST
        && parts.len() == 5
        && parts[0] == "api"
        && parts[1] == "threads"
        && parts[3] == "browser"
        && parts[4] == "action"
    {
        let tid = parts[2];
        let btok = req
            .headers()
            .get("x-oneai-browser-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let expected = state.browser_token_for(tid);
        if !btok.is_empty() && ct_eq(btok, &expected) {
            req.extensions_mut().insert(IpcAuthScope { full_ipc: false });
            return next.run(req).await;
        }
    }

    // 3. Scoped timer-only token accepted strictly on /api/threads/{tid}/timers[/{timer_id}]
    if parts.len() >= 4
        && parts.len() <= 5
        && parts[0] == "api"
        && parts[1] == "threads"
        && parts[3] == "timers"
        && matches!(*req.method(), Method::GET | Method::POST | Method::DELETE)
    {
        let tid = parts[2];
        let ttok = req
            .headers()
            .get("x-oneai-timer-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let expected = state.timer_token_for(tid);
        if !ttok.is_empty() && ct_eq(ttok, &expected) {
            req.extensions_mut().insert(IpcAuthScope { full_ipc: false });
            return next.run(req).await;
        }
    }

    // 4. Scoped theme-only token accepted strictly on /api/threads/{tid}/theme-cli/{action}
    if parts.len() == 5
        && parts[0] == "api"
        && parts[1] == "threads"
        && parts[3] == "theme-cli"
        && matches!(*req.method(), Method::GET | Method::POST)
    {
        let tid = parts[2];
        let thtok = req
            .headers()
            .get("x-oneai-theme-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        let expected = state.theme_token_for(tid);
        if !thtok.is_empty() && ct_eq(thtok, &expected) {
            req.extensions_mut().insert(IpcAuthScope { full_ipc: false });
            return next.run(req).await;
        }
    }

    err_resp(StatusCode::UNAUTHORIZED, "Unauthorized localhost IPC request")
}

pub fn build_router(state: Arc<AppState>) -> Router {
    let cors_origins: Vec<HeaderValue> = ALLOWED_ORIGINS
        .iter()
        .filter_map(|o| HeaderValue::from_str(o).ok())
        .collect();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(cors_origins))
        .allow_methods([Method::GET, Method::POST, Method::PATCH, Method::PUT, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::HeaderName::from_static("x-oneai-ipc-token"),
            header::HeaderName::from_static("x-oneai-browser-token"),
            header::HeaderName::from_static("x-oneai-timer-token"),
            header::HeaderName::from_static("x-oneai-theme-token"),
        ])
        .allow_credentials(true)
        .max_age(Duration::from_secs(600));

    Router::new()
        .route("/api/health", get(h_health))
        .route("/api/bootstrap", get(h_bootstrap))
        .route("/api/search", get(h_search_sessions))
        .route("/api/models", get(h_models))
        .route("/api/settings", get(h_get_settings).patch(h_patch_settings))
        .route("/api/themes/reload", post(h_reload_themes))
        .route("/api/themes/background/:theme_id", get(h_theme_background))
        .route("/api/themes/openvsx/search", get(h_openvsx_search))
        .route("/api/themes/openvsx/install", post(h_openvsx_install))
        .route("/api/themes/import-vscode", post(h_import_vscode_theme))
        .route("/api/fonts/installed", get(h_installed_fonts))
        .route("/api/keybindings", get(h_get_keybindings).put(h_put_keybindings))
        .route("/api/projects", get(h_list_projects).post(h_add_project))
        .route("/api/projects/:project_id", delete(h_delete_project))
        .route("/api/projects/:project_id/config", get(h_get_project_config))
        .route("/api/projects/:project_id/config/approve", post(h_approve_project_config))
        .route(
            "/api/projects/:project_id/readonly-folders",
            post(h_add_project_readonly_folder).delete(h_remove_project_readonly_folder),
        )
        .route(
            "/api/projects/:project_id/sibling-suggestions",
            get(h_project_sibling_suggestions),
        )
        .route("/api/threads", get(h_list_threads).post(h_create_thread))
        .route("/api/threads/:thread_id", get(h_get_thread).patch(h_patch_thread).delete(h_delete_thread))
        .route(
            "/api/threads/:thread_id/folders",
            post(h_add_thread_folder)
                .patch(h_patch_thread_folder)
                .delete(h_remove_thread_folder),
        )
        .route(
            "/api/threads/:thread_id/folder-suggestions",
            get(h_thread_folder_suggestions),
        )
        .route("/api/threads/:thread_id/messages", post(h_send_message))
        .route(
            "/api/threads/:thread_id/uploads",
            post(h_upload_thread_attachment).layer(axum::extract::DefaultBodyLimit::max(70 * 1024 * 1024)),
        )
        .route("/api/threads/:thread_id/queued/:idx", delete(h_delete_queued_message).post(h_send_queued_message))
        .route("/api/threads/:thread_id/timers", get(h_list_timers).post(h_create_timer))
        .route("/api/threads/:thread_id/timers/:timer_id", delete(h_cancel_timer))
        .route("/api/threads/:thread_id/timers/:timer_id/wake", post(h_wake_timer))
        .route("/api/threads/:thread_id/scripts/:script_id/run", post(h_run_project_script))
        .route("/api/threads/:thread_id/theme-cli/state", get(h_theme_cli_state))
        .route("/api/threads/:thread_id/theme-cli/set", post(h_theme_cli_set))
        .route("/api/threads/:thread_id/theme-cli/publish", post(h_theme_cli_publish))
        .route("/api/threads/:thread_id/theme-cli/clear-css", post(h_theme_cli_clear_css))
        .route("/api/threads/:thread_id/theme-cli/layout", post(h_theme_cli_layout))
        .route("/api/threads/:thread_id/theme-cli/reset", post(h_theme_cli_reset))
        .route("/api/threads/:thread_id/steps", delete(h_clear_steps))
        .route("/api/threads/:thread_id/approvals/:approval_id/approve", post(h_approve_host_command))
        .route("/api/threads/:thread_id/approvals/:approval_id/deny", post(h_deny_host_command))
        .route("/api/threads/:thread_id/abort", post(h_abort_thread))
        .route("/api/threads/:thread_id/fork", post(h_fork_thread))
        .route("/api/threads/:thread_id/diff", get(h_thread_diff))
        .route("/api/threads/:thread_id/commit", post(h_thread_commit))
        .route("/api/threads/:thread_id/pr", post(h_thread_pr))
        .route("/api/threads/:thread_id/transcript", get(h_get_transcript))
        .route("/api/threads/:thread_id/transcript/prune", post(h_prune_transcript))
        .route("/api/threads/:thread_id/transcript/rollback", post(h_rollback_transcript))
        .route("/api/threads/:thread_id/skills", get(h_thread_skills))
        .route("/api/threads/:thread_id/terminal", get(h_thread_terminal))
        .route("/api/threads/:thread_id/terminal/run", post(h_run_terminal))
        .route("/api/threads/:thread_id/terminal/pending", delete(h_clear_pending_shell))
        .route("/api/threads/:thread_id/artifacts", get(h_list_artifacts))
        .route("/api/threads/:thread_id/artifacts/item", get(h_get_artifact).delete(h_delete_artifact))
        .route("/api/threads/:thread_id/artifacts/preview-url", post(h_artifact_preview_url))
        .route("/api/threads/:thread_id/artifacts/raw", get(h_get_artifact_raw))
        .route("/api/threads/:thread_id/browser/status", get(h_browser_status))
        .route("/api/threads/:thread_id/browser/action", post(h_browser_action))
        .route("/api/threads/:thread_id/browser/ws", get(h_browser_ws))
        .route("/api/cloud/status", get(h_cloud_status))
        .route("/api/cloud/device/start", post(h_cloud_device_start))
        .route("/api/cloud/device/poll", post(h_cloud_device_poll))
        .route("/api/cloud/signout", post(h_cloud_signout))
        .route("/api/cloud/skills/sync", post(h_cloud_skills_sync))
        .route("/api/cloud/autopilot/promote", post(h_autopilot_promote))
        .route("/api/cloud/autopilot/agents", get(h_autopilot_list_agents))
        .route("/api/cloud/autopilot/agents/:slug", get(h_autopilot_get_agent).patch(h_autopilot_patch_agent))
        .route("/api/cloud/autopilot/agents/:slug/trigger", post(h_autopilot_trigger))
        .route("/api/cloud/autopilot/agents/:slug/prs", get(h_autopilot_prs))
        .route("/api/cloud/autopilot/agents/:slug/prs/:pr_number/diff", get(h_autopilot_pr_diff))
        .route("/api/cloud/autopilot/agents/:slug/prs/:pr_number/review", post(h_autopilot_pr_review))
        .route("/api/voice/config", get(h_voice_config))
        .route("/api/voice/ephemeral-token", post(h_voice_ephemeral_token))
        .route("/api/voice/ws", get(h_voice_ws))
        .route("/api/remote/status", get(h_remote_status))
        .route("/api/remote/pair", post(h_remote_pair))
        .route("/api/remote/toggle", post(h_remote_toggle))
        .route("/api/remote/devices", get(h_remote_devices))
        .route("/api/remote/devices/:jti/revoke", post(h_remote_revoke_device))
        .route("/api/mcp/servers", get(crate::mcp::h_list).post(crate::mcp::h_add))
        .route("/api/mcp/servers/:name", delete(crate::mcp::h_remove))
        .route("/api/mcp/servers/:name/connect", post(crate::mcp::h_connect))
        .route("/api/mcp/servers/:name/logout", post(crate::mcp::h_logout))
        .route("/api/mcp/login/cancel", post(crate::mcp::h_cancel_login))
        .route("/api/mcp/apps/catalog", get(crate::mcp::h_mcp_apps_catalog))
        .route("/api/mcp/apps/render/:render_id", get(crate::mcp::h_render_mcp_app))
        .route("/api/threads/:thread_id/mcp-apps", get(crate::mcp::h_list_thread_mcp_apps))
        .route("/api/threads/:thread_id/mcp-apps/launch", post(crate::mcp::h_launch_mcp_app))
        .route("/api/threads/:thread_id/mcp-apps/:view_id/prepare", post(crate::mcp::h_prepare_mcp_app))
        .route("/api/threads/:thread_id/mcp-apps/:view_id/rpc", post(crate::mcp::h_mcp_app_rpc))
        .route("/api/threads/:thread_id/mcp-apps/:view_id", delete(crate::mcp::h_delete_mcp_app))
        .route("/api/events", get(h_sse_events))
        .layer(middleware::from_fn_with_state(state.clone(), ipc_auth_middleware))
        .layer(cors)
        .with_state(state)
}

// ── Route Handlers ────────────────────────────────────────────────────────────

fn cost_caps_enabled(settings: &Map<String, Value>) -> bool {
    settings
        .get("cost_caps_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn effective_daily_cap_usd(settings: &Map<String, Value>) -> f64 {
    if !cost_caps_enabled(settings) {
        return 0.0;
    }
    settings
        .get("daily_cost_cap_usd")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0)
}

fn effective_default_run_cap_usd(settings: &Map<String, Value>) -> f64 {
    if !cost_caps_enabled(settings) {
        return 0.0;
    }
    settings
        .get("default_max_cost_usd")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(0.0)
}

fn effective_thread_run_cap_usd(thread: &Value, settings: &Map<String, Value>) -> f64 {
    if !cost_caps_enabled(settings) {
        return 0.0;
    }
    thread
        .get("max_cost_usd")
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or_else(|| effective_default_run_cap_usd(settings))
}

async fn h_health(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.health_payload())
}

#[derive(Deserialize, Default)]
struct BootstrapQuery {
    thread_id: Option<String>,
}

/// Single-shot zero-blocking startup payload: returns health, settings, cached/default models,
/// projects (with cached git info; refreshes git asynchronously), threads, and the initial
/// active thread (with full chat history) in one localhost round-trip.
async fn h_bootstrap(
    State(state): State<Arc<AppState>>,
    Query(q): Query<BootstrapQuery>,
) -> Json<Value> {
    let st_bg = state.clone();
    let preferred_id = q
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from);
    let (payload, needs_git_refresh) = tokio::task::spawn_blocking(move || {
        let health = st_bg.health_payload();
        let settings_map = st_bg.store.get_settings(true);
        let show_tool_turns = settings_map
            .get("show_tool_turns")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let show_reasoning = settings_map
            .get("show_reasoning")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let settings = Value::Object(settings_map);
        let models = st_bg.cached_models_or_default();
        let (projects, needs_git_refresh) = st_bg.list_projects_fast();
        let threads = st_bg.list_threads_summary();
        let chosen_raw = preferred_id
            .as_deref()
            .and_then(|pid| threads.iter().find(|t| t.get("id").and_then(|v| v.as_str()) == Some(pid)))
            .or_else(|| {
                threads
                    .iter()
                    .find(|t| !t.get("archived").and_then(|v| v.as_bool()).unwrap_or(false))
            })
            .or_else(|| threads.first())
            .cloned();
        let active_thread = chosen_raw
            .map(|t| {
                st_bg.enrich_thread_with_opts(
                    t,
                    ThreadEnrichOptions {
                        compact_tools: !show_tool_turns,
                        include_thoughts: show_reasoning,
                        include_artifacts: true,
                    },
                )
            })
            .unwrap_or(Value::Null);
        (
            json!({
                "health": health,
                "settings": settings,
                "models": models,
                "projects": projects,
                "threads": threads,
                "active_thread": active_thread,
            }),
            needs_git_refresh,
        )
    })
    .await
    .unwrap_or_else(|_| (json!({}), false));
    if needs_git_refresh {
        spawn_project_git_refresh(state);
    }
    Json(payload)
}

async fn h_models(State(state): State<Arc<AppState>>) -> Json<Value> {
    if let Some(cat) = state.resolve_remote_catalog().await {
        if let Some(arr) = cat.get("models").and_then(|v| v.as_array()) {
            if !arr.is_empty() {
                return Json(Value::Array(arr.clone()));
            }
        }
    }
    Json(json!(model_catalog()))
}

async fn h_get_settings(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(Value::Object(state.store.get_settings(true)))
}

#[derive(Clone, Copy, Debug)]
struct IpcAuthScope {
    full_ipc: bool,
}

async fn h_patch_settings(State(state): State<Arc<AppState>>, Json(patch): Json<Map<String, Value>>) -> Response {
    let updated = match state.store.try_update_settings(&patch) {
        Ok(u) => u,
        Err(msg) => return err_resp(StatusCode::BAD_REQUEST, msg),
    };
    let touches_remote = patch.contains_key("remote_enabled")
        || patch.contains_key("remote_relay_url")
        || patch.contains_key("cloud_token");
    if patch.contains_key("cloud_token")
        || patch.contains_key("cloud_url")
        || patch.contains_key("cloud_org_id")
        || patch.contains_key("cloud_use_managed_llm")
        || patch.contains_key("anthropic_api_key")
        || patch.contains_key("openai_api_key")
        || patch.contains_key("gemini_api_key")
        || patch.contains_key("vertex_project")
        || patch.contains_key("vertex_location")
        || patch.contains_key("bedrock_api_key")
        || patch.contains_key("bedrock_region")
    {
        state.invalidate_models_cache();
    }
    if let Some(trust_on) = patch.get("trust_mode").and_then(|v| v.as_bool()) {
        for ctrl in state.active_runs.lock().unwrap().values() {
            ctrl.set_trust_mode(trust_on);
        }
        // Pending approvals stay: "Enable Trust & run" approves one right after this call, and the
        // commands behind the other cards have still not run.
        state.broadcast(json!({ "type": "settings_changed" }));
    }
    if touches_remote {
        state.remote.notify_change();
    }
    let touches_appearance = patch.contains_key("theme")
        || patch.contains_key("appearance_mode")
        || patch.contains_key("theme_light")
        || patch.contains_key("theme_dark")
        || patch.contains_key("custom_themes")
        || patch.contains_key("font_sans")
        || patch.contains_key("font_mono")
        || patch.contains_key("font_composer")
        || patch.contains_key("font_size_ui")
        || patch.contains_key("font_size_code")
        || patch.contains_key("font_size_composer")
        || patch.contains_key("ui_density")
        || patch.contains_key("chat_width")
        || patch.contains_key("send_shortcut")
        || patch.contains_key("sidebar_row_layout");
    if touches_appearance {
        state.broadcast(json!({ "type": "settings_changed" }));
    }
    Json(Value::Object(updated)).into_response()
}

async fn h_reload_themes(State(state): State<Arc<AppState>>) -> Json<Value> {
    let fresh = state.store.get_settings(true);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(Value::Object(fresh))
}

async fn h_theme_background(
    State(state): State<Arc<AppState>>,
    AxPath(theme_id): AxPath<String>,
) -> Response {
    let Some(path) = ofch_core::themes::find_theme_background_image(&state.store.themes_dir, &theme_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Theme background image not found");
    };
    let Ok(canon_dir) = fs::canonicalize(&state.store.themes_dir) else {
        return err_resp(StatusCode::NOT_FOUND, "Themes directory unavailable");
    };
    let mut file = match open_inside(&canon_dir, &path, fs::OpenOptions::new().read(true)) {
        Ok(f) => f,
        Err(_) => return err_resp(StatusCode::FORBIDDEN, "Blocked theme background path"),
    };
    let mut buf = Vec::new();
    if file
        .by_ref()
        .take(ofch_core::themes::MAX_BG_IMAGE_BYTES + 1)
        .read_to_end(&mut buf)
        .is_err()
        || (buf.len() as u64) > ofch_core::themes::MAX_BG_IMAGE_BYTES
    {
        return err_resp(StatusCode::PAYLOAD_TOO_LARGE, "Background image exceeds 16 MB");
    }
    let mime = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        _ => "image/jpeg",
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, HeaderValue::from_static(mime)),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        buf,
    )
        .into_response()
}

#[derive(Deserialize, Default)]
struct OpenVsxSearchQuery {
    q: Option<String>,
    sort: Option<String>,
}

async fn h_openvsx_search(Query(q): Query<OpenVsxSearchQuery>) -> Response {
    let query = q.q.unwrap_or_default();
    let sort = q.sort.unwrap_or_else(|| "downloadCount".into());
    match crate::openvsx::search_openvsx_themes(&query, &sort).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_GATEWAY, e),
    }
}

#[derive(Deserialize)]
struct OpenVsxInstallReq {
    namespace: String,
    name: String,
    version: Option<String>,
    activate: Option<bool>,
}

async fn h_openvsx_install(
    State(state): State<Arc<AppState>>,
    Json(req): Json<OpenVsxInstallReq>,
) -> Response {
    let installed = match crate::openvsx::install_openvsx_extension(
        &req.namespace,
        &req.name,
        req.version.as_deref(),
        &state.store.themes_dir,
    )
    .await
    {
        Ok(list) => list,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };

    if req.activate.unwrap_or(true) {
        if let Some(first) = installed.first() {
            let mut patch = Map::new();
            patch.insert("theme".into(), Value::String(first.id.clone()));
            if first.mode == "dark" {
                patch.insert("theme_dark".into(), Value::String(first.id.clone()));
                patch.insert("appearance_mode".into(), Value::String("dark".into()));
            } else {
                patch.insert("theme_light".into(), Value::String(first.id.clone()));
                patch.insert("appearance_mode".into(), Value::String("light".into()));
            }
            let _ = state.store.update_settings(&patch);
        }
    }
    let fresh = state.store.get_settings(true);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({
        "installed": installed.iter().map(|t| t.to_json()).collect::<Vec<_>>(),
        "settings": Value::Object(fresh),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ImportVsCodeReq {
    raw: String,
    name: Option<String>,
    activate: Option<bool>,
}

async fn h_import_vscode_theme(
    State(state): State<Arc<AppState>>,
    Json(req): Json<ImportVsCodeReq>,
) -> Response {
    if req.raw.len() > ofch_core::themes::MAX_THEME_FILE_BYTES * 2 {
        return err_resp(StatusCode::PAYLOAD_TOO_LARGE, "VS Code theme JSON is too large");
    }
    let spec = match ofch_core::themes::convert_vscode_theme_json(&req.raw, req.name.as_deref(), None) {
        Ok(s) => s,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    if let Err(e) = ofch_core::themes::save_single_theme_file(&state.store.themes_dir, &spec) {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed saving theme: {e}"));
    }
    if req.activate.unwrap_or(true) {
        let mut patch = Map::new();
        patch.insert("theme".into(), Value::String(spec.id.clone()));
        if spec.mode == "dark" {
            patch.insert("theme_dark".into(), Value::String(spec.id.clone()));
            patch.insert("appearance_mode".into(), Value::String("dark".into()));
        } else {
            patch.insert("theme_light".into(), Value::String(spec.id.clone()));
            patch.insert("appearance_mode".into(), Value::String("light".into()));
        }
        let _ = state.store.update_settings(&patch);
    }
    let fresh = state.store.get_settings(true);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({
        "theme": spec.to_json(),
        "settings": Value::Object(fresh),
    }))
    .into_response()
}

async fn h_installed_fonts() -> Json<Value> {
    let families = tokio::task::spawn_blocking(crate::theme_cli::list_installed_font_families)
        .await
        .unwrap_or_default();
    Json(json!({ "families": families }))
}

async fn h_get_keybindings(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(state.store.get_keybindings())
}

#[derive(Deserialize)]
struct KeybindingsPutReq {
    rules: Value,
}

async fn h_put_keybindings(
    State(state): State<Arc<AppState>>,
    Json(req): Json<KeybindingsPutReq>,
) -> Response {
    match state.store.set_keybindings(&req.rules) {
        Ok(saved) => {
            state.broadcast(json!({ "type": "keybindings_changed" }));
            Json(saved).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_get_project_config(
    State(state): State<Arc<AppState>>,
    AxPath(project_id): AxPath<String>,
) -> Response {
    let Some(proj) = state.store.get_project(&project_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Project not found");
    };
    let repo_path = proj.get("path").and_then(|v| v.as_str()).unwrap_or("");
    match ofch_core::customization::load_project_config(Path::new(repo_path)) {
        Ok(Some(cfg)) => {
            let approved = state.store.is_ofch_json_approved(repo_path, &cfg.sha256);
            Json(json!({
                "exists": true,
                "approved": approved,
                "config": cfg.to_json(),
            }))
            .into_response()
        }
        Ok(None) => Json(json!({
            "exists": false,
            "approved": false,
            "config": Value::Null,
        }))
        .into_response(),
        Err(e) => Json(json!({
            "exists": true,
            "approved": false,
            "config": Value::Null,
            "error": e,
        }))
        .into_response(),
    }
}

#[derive(Deserialize)]
struct ApproveProjectConfigReq {
    approve: bool,
}

async fn h_approve_project_config(
    State(state): State<Arc<AppState>>,
    AxPath(project_id): AxPath<String>,
    Json(req): Json<ApproveProjectConfigReq>,
) -> Response {
    let Some(proj) = state.store.get_project(&project_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Project not found");
    };
    let repo_path = proj.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if !req.approve {
        if let Err(e) = state.store.revoke_ofch_json(repo_path) {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        state.broadcast(json!({ "type": "projects_changed" }));
        return Json(json!({ "ok": true, "approved": false })).into_response();
    }
    match ofch_core::customization::load_project_config(Path::new(repo_path)) {
        Ok(Some(cfg)) => {
            if let Err(e) = state.store.approve_ofch_json(repo_path, &cfg.sha256) {
                return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e);
            }
            state.broadcast(json!({ "type": "projects_changed" }));
            Json(json!({ "ok": true, "approved": true, "sha256": cfg.sha256 })).into_response()
        }
        Ok(None) => err_resp(StatusCode::NOT_FOUND, "No ofch.json found in project root"),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize, Default)]
struct RunProjectScriptReq {
    approve: Option<bool>,
}

async fn h_run_project_script(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, script_id)): AxPath<(String, String)>,
    body: Option<Json<RunProjectScriptReq>>,
) -> Response {
    let Some(thr) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let repo_path = thr.get("repo_path").and_then(|v| v.as_str()).unwrap_or("");
    let ws_path = PathBuf::from(thr.get("workspace_path").and_then(|v| v.as_str()).unwrap_or(repo_path));
    let cfg = match ofch_core::customization::load_project_config(Path::new(repo_path)) {
        Ok(Some(c)) => c,
        Ok(None) => return err_resp(StatusCode::NOT_FOUND, "No ofch.json found in repository"),
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let mut approved = state.store.is_ofch_json_approved(repo_path, &cfg.sha256);
    if !approved && body.as_ref().and_then(|b| b.approve).unwrap_or(false) {
        if let Err(e) = state.store.approve_ofch_json(repo_path, &cfg.sha256) {
            return err_resp(StatusCode::INTERNAL_SERVER_ERROR, e);
        }
        approved = true;
        state.broadcast(json!({ "type": "projects_changed" }));
    }
    if !approved {
        return err_resp(
            StatusCode::FORBIDDEN,
            "Approve ofch.json scripts for this repository before running them.",
        );
    }
    let Some(script) = cfg.scripts.into_iter().find(|s| s.id == script_id) else {
        return err_resp(StatusCode::NOT_FOUND, format!("Script `{script_id}` not found in ofch.json"));
    };
    let sess = state.store.session_dir_for(&thread_id);
    let cmd = script.command.clone();
    match tokio::task::spawn_blocking(move || run_local_shell(&ws_path, &sess, &cmd))
        .await
        .unwrap()
    {
        Ok(v) => {
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(json!({
                "ok": v.get("exit_code").and_then(|x| x.as_i64()) == Some(0),
                "exit_code": v.get("exit_code").cloned().unwrap_or(json!(0)),
                "output": v.get("output").cloned().unwrap_or(json!("")),
                "preview_url": script.preview_url,
                "script": script.to_json(),
            }))
            .into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

// ── Agent Self-Customization Endpoints (Scoped X-OneAI-Theme-Token) ──────────

#[derive(Deserialize, Default)]
struct ThemeCliStateQuery {
    guide: Option<String>,
}

async fn h_theme_cli_state(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
    Query(q): Query<ThemeCliStateQuery>,
) -> Json<Value> {
    let settings = state.store.get_non_secret_settings();
    let themes_dir = state.store.themes_dir.to_string_lossy().to_string();
    let builtins: Vec<String> = ofch_core::themes::builtin_themes()
        .into_iter()
        .map(|t| t.id)
        .collect();
    let custom: Vec<Value> = ofch_core::themes::load_themes_dir(&state.store.themes_dir)
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id,
                "name": t.name,
                "mode": t.mode,
                "has_css": t.css.as_deref().map(|c| !c.trim().is_empty()).unwrap_or(false),
                "has_syntax": t.syntax.is_some(),
                "has_background": t.background_image.is_some(),
            })
        })
        .collect();
    let mut payload = json!({
        "theme": settings.get("theme").cloned().unwrap_or(json!("light")),
        "appearance_mode": settings.get("appearance_mode").cloned().unwrap_or(json!("light")),
        "theme_light": settings.get("theme_light").cloned().unwrap_or(json!("light")),
        "theme_dark": settings.get("theme_dark").cloned().unwrap_or(json!("dark")),
        "sidebar_row_layout": settings.get("sidebar_row_layout").cloned().unwrap_or_else(ofch_core::customization::default_sidebar_row_layout),
        "builtin_themes": builtins,
        "custom_themes": custom,
        "themes_dir": themes_dir,
    });
    if q.guide.is_some() {
        payload["guide"] = Value::String(ofch_core::customization::build_customize_guide(&themes_dir));
    }
    Json(payload)
}

#[derive(Deserialize)]
struct ThemeCliSetReq {
    theme_id: Option<String>,
    appearance_mode: Option<String>,
}

async fn h_theme_cli_set(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
    Json(req): Json<ThemeCliSetReq>,
) -> Response {
    let mut patch = Map::new();
    let mut chosen_mode: Option<String> = None;
    if let Some(raw_id) = req.theme_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let clean = ofch_core::themes::sanitize_id(raw_id);
        let mut all = ofch_core::themes::builtin_themes();
        all.extend(ofch_core::themes::load_themes_dir(&state.store.themes_dir));
        let Some(found) = all.into_iter().find(|t| t.id == clean) else {
            return err_resp(StatusCode::NOT_FOUND, format!("Unknown theme id `{clean}`"));
        };
        patch.insert("theme".into(), Value::String(found.id.clone()));
        if found.mode == "dark" {
            patch.insert("theme_dark".into(), Value::String(found.id.clone()));
        } else {
            patch.insert("theme_light".into(), Value::String(found.id.clone()));
        }
        chosen_mode = Some(found.mode);
    }
    if let Some(mode) = req.appearance_mode.as_deref() {
        patch.insert(
            "appearance_mode".into(),
            Value::String(ofch_core::customization::sanitize_appearance_mode(mode).into()),
        );
    } else if let Some(m) = chosen_mode {
        patch.insert("appearance_mode".into(), Value::String(m));
    }
    if patch.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "Provide theme_id or appearance_mode");
    }
    let updated = state.store.update_settings(&patch);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({
        "ok": true,
        "theme": updated.get("theme").cloned().unwrap_or(json!("light")),
        "appearance_mode": updated.get("appearance_mode").cloned().unwrap_or(json!("light")),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ThemeCliPublishReq {
    theme: Value,
    activate: Option<bool>,
}

async fn h_theme_cli_publish(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
    Json(req): Json<ThemeCliPublishReq>,
) -> Response {
    let Some(obj) = req.theme.as_object() else {
        return err_resp(StatusCode::BAD_REQUEST, "theme must be a JSON object");
    };
    let Some(spec) = ofch_core::themes::parse_theme_object(obj, None, None) else {
        return err_resp(
            StatusCode::BAD_REQUEST,
            "Invalid theme object. Provide at least `name` and either `tokens` or `canvas` + `accent` hex colors.",
        );
    };
    let builtin_ids: HashSet<String> = ofch_core::themes::builtin_themes()
        .into_iter()
        .map(|t| t.id)
        .collect();
    if builtin_ids.contains(&spec.id) {
        return err_resp(
            StatusCode::BAD_REQUEST,
            format!("Theme id `{}` is reserved by a built-in theme", spec.id),
        );
    }
    if let Err(e) = ofch_core::themes::save_single_theme_file(&state.store.themes_dir, &spec) {
        return err_resp(StatusCode::INTERNAL_SERVER_ERROR, format!("Failed saving theme file: {e}"));
    }
    let activated = req.activate.unwrap_or(true);
    if activated {
        let mut patch = Map::new();
        patch.insert("theme".into(), Value::String(spec.id.clone()));
        if spec.mode == "dark" {
            patch.insert("theme_dark".into(), Value::String(spec.id.clone()));
            patch.insert("appearance_mode".into(), Value::String("dark".into()));
        } else {
            patch.insert("theme_light".into(), Value::String(spec.id.clone()));
            patch.insert("appearance_mode".into(), Value::String("light".into()));
        }
        let _ = state.store.update_settings(&patch);
    }
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({
        "ok": true,
        "activated": activated,
        "theme": spec.to_json(),
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct ThemeCliClearCssReq {
    theme_id: Option<String>,
}

async fn h_theme_cli_clear_css(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
    Json(req): Json<ThemeCliClearCssReq>,
) -> Response {
    let target_id = req
        .theme_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            state
                .store
                .get_non_secret_settings()
                .get("theme")
                .and_then(|v| v.as_str())
                .map(String::from)
        })
        .unwrap_or_default();
    match ofch_core::themes::clear_theme_css_in_dir(&state.store.themes_dir, &target_id) {
        Ok(changed) => {
            state.broadcast(json!({ "type": "settings_changed" }));
            Json(json!({ "ok": true, "theme_id": target_id, "cleared": changed })).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct ThemeCliLayoutReq {
    layout: Value,
}

async fn h_theme_cli_layout(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
    Json(req): Json<ThemeCliLayoutReq>,
) -> Response {
    let validated = match ofch_core::customization::validate_sidebar_row_layout(&req.layout) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::BAD_REQUEST, e),
    };
    let mut patch = Map::new();
    patch.insert("sidebar_row_layout".into(), validated.clone());
    let _ = state.store.update_settings(&patch);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({
        "ok": true,
        "sidebar_row_layout": validated,
    }))
    .into_response()
}

async fn h_theme_cli_reset(
    State(state): State<Arc<AppState>>,
    AxPath(_thread_id): AxPath<String>,
) -> Response {
    let mut patch = Map::new();
    patch.insert("theme".into(), Value::String("light".into()));
    patch.insert("appearance_mode".into(), Value::String("light".into()));
    patch.insert("theme_light".into(), Value::String("light".into()));
    patch.insert("theme_dark".into(), Value::String("dark".into()));
    patch.insert("font_sans".into(), Value::String("jakarta".into()));
    patch.insert("font_mono".into(), Value::String("ibm-plex".into()));
    patch.insert("font_composer".into(), Value::String(String::new()));
    patch.insert("font_size_ui".into(), json!(ofch_core::customization::DEFAULT_UI_FONT_SIZE));
    patch.insert("font_size_code".into(), json!(ofch_core::customization::DEFAULT_CODE_FONT_SIZE));
    patch.insert("font_size_composer".into(), json!(ofch_core::customization::DEFAULT_COMPOSER_FONT_SIZE));
    patch.insert("ui_density".into(), Value::String("default".into()));
    patch.insert("chat_width".into(), Value::String("comfortable".into()));
    patch.insert("sidebar_row_layout".into(), ofch_core::customization::default_sidebar_row_layout());
    patch.insert("sidebar_width".into(), json!(0));
    patch.insert("inspector_width".into(), json!(0));
    patch.insert("terminal_height".into(), json!(0));
    patch.insert("terminal_position".into(), Value::String("bottom".into()));
    patch.insert("diff_layout".into(), Value::String("unified".into()));
    patch.insert("diff_color_scheme".into(), Value::String("standard".into()));
    patch.insert("diff_ignore_whitespace".into(), json!(false));
    patch.insert("diff_default_expanded".into(), json!(true));
    patch.insert("auto_open_inspector".into(), json!(false));
    let _ = state.store.update_settings(&patch);
    state.broadcast(json!({ "type": "settings_changed" }));
    Json(json!({ "ok": true, "reset": true })).into_response()
}

fn enrich_project_json(p: Value, git_wrap: &[String]) -> (Value, String, Value) {
    let path_s = p.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let info = get_repo_info(Path::new(&path_s), git_wrap);
    let merged = AppState::merge_project_git_info(p, Some(&info));
    (merged, path_s, info)
}

struct ResetBoolOnDrop<'a>(&'a AtomicBool);
impl Drop for ResetBoolOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn spawn_project_git_refresh(state: Arc<AppState>) {
    if state
        .project_git_refresh_in_flight
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    tokio::spawn(async move {
        let _guard = ResetBoolOnDrop(&state.project_git_refresh_in_flight);
        let projects = state.store.list_projects();
        if projects.is_empty() {
            return;
        }
        let wrap = Arc::new(state.git_wrap());
        let tasks = projects.into_iter().map(|p| {
            let wrap = wrap.clone();
            let path_s = p.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
            tokio::task::spawn_blocking(move || {
                let info = get_repo_info(Path::new(&path_s), &wrap);
                (path_s, info)
            })
        });
        let results = futures_util::future::join_all(tasks).await;
        let now = Instant::now();
        let mut any_changed = false;
        {
            let mut cache = state.project_git_cache.lock().unwrap();
            for res in results {
                if let Ok((path_s, info)) = res {
                    if path_s.is_empty() {
                        continue;
                    }
                    let changed = match cache.get(&path_s) {
                        Some((_, prev)) => prev != &info,
                        None => true,
                    };
                    if changed {
                        any_changed = true;
                    }
                    cache.insert(path_s, (now, info));
                }
            }
        }
        if any_changed {
            state.broadcast(json!({ "type": "projects_changed" }));
        }
    });
}

#[derive(Deserialize, Default)]
struct ProjectsQuery {
    #[serde(default)]
    cached: bool,
}

async fn h_list_projects(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ProjectsQuery>,
) -> Json<Value> {
    if q.cached {
        let (out, needs_refresh) = state.list_projects_fast();
        if needs_refresh {
            spawn_project_git_refresh(state.clone());
        }
        return Json(Value::Array(out));
    }
    let projects = state.store.list_projects();
    let wrap = Arc::new(state.git_wrap());
    let now = Instant::now();
    let tasks = projects.into_iter().map(|p| {
        let path_s = p.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let cached = state
            .project_git_cache
            .lock()
            .unwrap()
            .get(&path_s)
            .filter(|(ts, _)| now.duration_since(*ts) < PROJECT_GIT_CACHE_TTL)
            .map(|(_, info)| info.clone());
        let state_ref = state.clone();
        let wrap = wrap.clone();
        async move {
            if let Some(info) = cached {
                return AppState::merge_project_git_info(p, Some(&info));
            }
            let fallback = p.clone();
            match tokio::task::spawn_blocking(move || enrich_project_json(p, &wrap)).await {
                Ok((merged, path_s, info)) => {
                    if !path_s.is_empty() {
                        state_ref
                            .project_git_cache
                            .lock()
                            .unwrap()
                            .insert(path_s, (Instant::now(), info));
                    }
                    merged
                }
                Err(_) => fallback,
            }
        }
    });
    let out: Vec<Value> = futures_util::future::join_all(tasks).await;
    Json(Value::Array(out))
}

#[derive(Deserialize)]
struct ProjectCreateReq {
    path: String,
    name: Option<String>,
}

async fn h_add_project(State(state): State<Arc<AppState>>, Json(req): Json<ProjectCreateReq>) -> Response {
    match state.store.add_project(&req.path, req.name.as_deref()) {
        Ok(p) => {
            let (fallback, wrap) = (p.clone(), state.git_wrap());
            let enriched = match tokio::task::spawn_blocking(move || enrich_project_json(p, &wrap)).await {
                Ok((merged, path_s, info)) => {
                    if !path_s.is_empty() {
                        state
                            .project_git_cache
                            .lock()
                            .unwrap()
                            .insert(path_s, (Instant::now(), info));
                    }
                    merged
                }
                Err(_) => fallback,
            };
            Json(enriched).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_delete_project(State(state): State<Arc<AppState>>, AxPath(project_id): AxPath<String>) -> Json<Value> {
    let removed_tids = state.store.delete_project(&project_id);
    for tid in &removed_tids {
        if let Some(ctrl) = state.active_runs.lock().unwrap().get(tid) {
            ctrl.abort_flag.store(true, Ordering::Relaxed);
        }
        state.followups.lock().unwrap().remove(tid);
        state.browser_mgr.close_sync(tid);
    }
    state.broadcast(json!({ "type": "projects_changed" }));
    state.broadcast(json!({ "type": "threads_changed" }));
    Json(json!({ "ok": true, "removed_threads": removed_tids.len() }))
}

#[derive(Deserialize)]
struct ReadonlyFolderReq {
    path: String,
}

async fn h_add_project_readonly_folder(
    State(state): State<Arc<AppState>>,
    AxPath(project_id): AxPath<String>,
    Json(req): Json<ReadonlyFolderReq>,
) -> Response {
    match state.store.add_project_readonly_folder(&project_id, &req.path) {
        Ok(p) => {
            let (merged, path_s, info) = enrich_project_json(p, &state.git_wrap());
            if !path_s.is_empty() {
                state
                    .project_git_cache
                    .lock()
                    .unwrap()
                    .insert(path_s, (Instant::now(), info));
            }
            Json(merged).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_remove_project_readonly_folder(
    State(state): State<Arc<AppState>>,
    AxPath(project_id): AxPath<String>,
    Json(req): Json<ReadonlyFolderReq>,
) -> Response {
    match state.store.remove_project_readonly_folder(&project_id, &req.path) {
        Ok(p) => {
            let (merged, path_s, info) = enrich_project_json(p, &state.git_wrap());
            if !path_s.is_empty() {
                state
                    .project_git_cache
                    .lock()
                    .unwrap()
                    .insert(path_s, (Instant::now(), info));
            }
            Json(merged).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_project_sibling_suggestions(
    State(state): State<Arc<AppState>>,
    AxPath(project_id): AxPath<String>,
) -> Response {
    let Some(proj) = state.store.get_project(&project_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Project not found");
    };
    let path_s = proj.get("path").and_then(|v| v.as_str()).unwrap_or("");
    let attached: HashSet<String> = proj
        .get("readonly_folders")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default();
    let suggestions: Vec<Value> = list_sibling_directories(Path::new(path_s))
        .into_iter()
        .filter(|item| {
            item.get("path")
                .and_then(|v| v.as_str())
                .map(|p| !attached.contains(p))
                .unwrap_or(false)
        })
        .collect();
    Json(json!({ "suggestions": suggestions })).into_response()
}

#[derive(Deserialize)]
struct SearchSessionsQuery {
    q: Option<String>,
    thread_id: Option<String>,
    active_thread_id: Option<String>,
    limit: Option<usize>,
}

fn make_search_snippet(raw: &str, needle_lower: &str, first_term_lower: &str, max_chars: usize) -> String {
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = flat.chars().collect();
    if chars.is_empty() {
        return String::new();
    }
    let lower_chars: Vec<char> = flat.to_lowercase().chars().collect();
    let find_sub = |sub: &str| -> Option<usize> {
        let pat: Vec<char> = sub.chars().collect();
        if pat.is_empty() || pat.len() > lower_chars.len() {
            return None;
        }
        lower_chars.windows(pat.len()).position(|w| w == pat.as_slice())
    };
    let match_pos = find_sub(needle_lower)
        .or_else(|| find_sub(first_term_lower))
        .unwrap_or(0)
        .min(chars.len().saturating_sub(1));

    let before = 46usize;
    let start = match_pos.saturating_sub(before);
    let end = (start + max_chars).min(chars.len());
    let mut slice: String = chars[start..end].iter().collect();
    if start > 0 {
        if let Some(sp) = slice.find(' ') {
            if sp < 14 {
                slice = slice[sp + 1..].to_string();
            }
        }
        slice = format!("…{slice}");
    }
    if end < chars.len() {
        if let Some(sp) = slice.rfind(' ') {
            if slice.len().saturating_sub(sp) < 16 {
                slice.truncate(sp);
            }
        }
        slice.push('…');
    }
    slice
}

async fn h_search_sessions(
    State(state): State<Arc<AppState>>,
    Query(params): Query<SearchSessionsQuery>,
) -> Json<Value> {
    let q_raw = params.q.unwrap_or_default();
    let q_trimmed = q_raw.trim();
    if q_trimmed.chars().count() < 2 {
        return Json(json!({ "query": q_trimmed, "matches": [] }));
    }
    let q_lower = q_trimmed.to_lowercase();
    let terms: Vec<String> = q_lower
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .take(8)
        .map(String::from)
        .collect();
    if terms.is_empty() {
        return Json(json!({ "query": q_trimmed, "matches": [] }));
    }
    let scope_tid = params
        .thread_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let active_tid = params
        .active_thread_id
        .as_deref()
        .map(str::trim)
        .unwrap_or("");
    let limit = params.limit.unwrap_or(36).clamp(1, 80);
    let per_thread_cap = if scope_tid.is_some() { limit } else { 6 };

    struct Hit {
        score: i32,
        updated_at: String,
        history_index: usize,
        payload: Value,
    }

    let mut all_hits: Vec<Hit> = Vec::new();
    let threads = state.store.list_threads();
    for thr in threads {
        let tid = thr.get("id").and_then(|v| v.as_str()).unwrap_or("");
        if tid.is_empty() {
            continue;
        }
        if let Some(only) = scope_tid {
            if tid != only {
                continue;
            }
        }
        let sess = state.store.session_dir_for(tid);
        let hist_path = sess.join("ui_history.json");
        let hist_val = safe_read_json_inside(&sess, &hist_path, json!([]));
        let Some(items) = hist_val.as_array() else {
            continue;
        };
        let thr_title = thr
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("Untitled thread");
        let proj_name = thr
            .get("project_name")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let archived = thr.get("archived").and_then(|v| v.as_bool()).unwrap_or(false);
        let updated_at = thr
            .get("updated_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        let mut thread_hits: Vec<Hit> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("");
            let turn_val = item.get("turn").and_then(|v| v.as_u64());

            // Collect candidate fields in priority order; keep best match per history item
            let mut candidates: Vec<(&str, &str, i32, String, String)> = Vec::new();
            if kind == "user" {
                let txt = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if !txt.is_empty() {
                    candidates.push(("user", "message", 95, txt.to_string(), String::new()));
                }
                let mut att_names: Vec<String> = Vec::new();
                for key in ["files", "images"] {
                    if let Some(arr) = item.get(key).and_then(|v| v.as_array()) {
                        for a in arr {
                            let name = a
                                .get("display_name")
                                .and_then(|v| v.as_str())
                                .or_else(|| a.get("name").and_then(|v| v.as_str()))
                                .unwrap_or("");
                            if !name.is_empty() {
                                att_names.push(name.to_string());
                            }
                        }
                    }
                }
                if !att_names.is_empty() {
                    candidates.push((
                        "user",
                        "attachment",
                        80,
                        att_names.join(" · "),
                        String::new(),
                    ));
                }
            } else {
                let txt = item.get("text").and_then(|v| v.as_str()).unwrap_or("");
                if !txt.is_empty() {
                    candidates.push(("assistant", "reply", 90, txt.to_string(), String::new()));
                }
                if let Some(tools) = item.get("tools").and_then(|v| v.as_array()) {
                    for t in tools {
                        let cmd = t.get("cmd").and_then(|v| v.as_str()).unwrap_or("");
                        let summary = t.get("summary").and_then(|v| v.as_str()).unwrap_or("");
                        let out = t.get("output").and_then(|v| v.as_str()).unwrap_or("");
                        let cmd_blob = if summary.is_empty() {
                            cmd.to_string()
                        } else {
                            format!("{summary} — {cmd}")
                        };
                        if !cmd_blob.is_empty() {
                            candidates.push(("tool", "command", 75, cmd_blob, cmd.to_string()));
                        }
                        if !out.is_empty() {
                            candidates.push(("tool", "output", 60, out.to_string(), cmd.to_string()));
                        }
                    }
                }
            }

            let mut best: Option<(i32, &str, &str, String, String)> = None;
            for (role, field, base_score, text_blob, tool_cmd) in candidates {
                let low = text_blob.to_lowercase();
                if !terms.iter().all(|term| low.contains(term.as_str())) {
                    continue;
                }
                let mut score = base_score;
                if low.contains(&q_lower) {
                    score += 25;
                }
                if !active_tid.is_empty() && tid == active_tid {
                    score += 18;
                }
                if !archived {
                    score += 8;
                }
                score += (idx.min(50) as i32) / 5;
                if best.as_ref().map(|b| score > b.0).unwrap_or(true) {
                    best = Some((score, role, field, text_blob, tool_cmd));
                }
            }

            if let Some((score, role, field, text_blob, tool_cmd)) = best {
                let snippet = make_search_snippet(&text_blob, &q_lower, &terms[0], 150);
                thread_hits.push(Hit {
                    score,
                    updated_at: updated_at.clone(),
                    history_index: idx,
                    payload: json!({
                        "thread_id": tid,
                        "thread_title": thr_title,
                        "project_name": proj_name,
                        "archived": archived,
                        "history_index": idx,
                        "turn": turn_val,
                        "role": role,
                        "match_field": field,
                        "tool_cmd": tool_cmd,
                        "snippet": snippet,
                        "score": score,
                    }),
                });
            }
        }

        thread_hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.history_index.cmp(&a.history_index))
        });
        thread_hits.truncate(per_thread_cap);
        all_hits.extend(thread_hits);
    }

    all_hits.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| b.history_index.cmp(&a.history_index))
    });
    all_hits.truncate(limit);

    let matches: Vec<Value> = all_hits.into_iter().map(|h| h.payload).collect();
    Json(json!({ "query": q_trimmed, "matches": matches }))
}

async fn h_list_threads(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(Value::Array(state.list_threads_summary()))
}

#[derive(Deserialize)]
struct ThreadCreateReq {
    project_id: String,
    title: Option<String>,
    workspace_mode: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    max_cost_usd: Option<f64>,
}

async fn create_worktree_async(state: &AppState, repo: &Path, title: &str) -> Result<(PathBuf, String, String), String> {
    let (repo, root, title) = (repo.to_path_buf(), state.store.data_dir.join("worktrees"), title.to_string());
    tokio::task::spawn_blocking(move || create_worktree(&repo, &root, &title))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
}

fn has_active_local_run(state: &AppState, repo_path: &Path) -> bool {
    let repo_canon = fs::canonicalize(repo_path).unwrap_or_else(|_| repo_path.to_path_buf());
    let active_ids: Vec<String> = state.active_runs.lock().unwrap().keys().cloned().collect();
    active_ids.into_iter().any(|tid| {
        state.store.get_thread(&tid).map_or(false, |t| {
            let ws = t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("");
            if ws.is_empty() {
                return false;
            }
            let ws_canon = fs::canonicalize(ws).unwrap_or_else(|_| PathBuf::from(ws));
            ws_canon == repo_canon
        })
    })
}

fn invalidate_project_git_cache(state: &AppState, repo_path: &Path) {
    let key = repo_path.to_string_lossy().to_string();
    let canon = fs::canonicalize(repo_path)
        .ok()
        .map(|p| p.to_string_lossy().to_string());
    if let Ok(mut cache) = state.project_git_cache.lock() {
        cache.remove(&key);
        if let Some(c) = canon {
            cache.remove(&c);
        }
    }
}

fn worktree_err(detail: &str) -> Response {
    err_resp(
        StatusCode::CONFLICT,
        format!("Could not create an isolated worktree, so nothing was changed: {detail}"),
    )
}

async fn h_create_thread(State(state): State<Arc<AppState>>, Json(req): Json<ThreadCreateReq>) -> Response {
    let Some(proj) = state.store.get_project(&req.project_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Project not found");
    };
    let settings = state.store.get_settings(false);
    let repo_path = PathBuf::from(proj.get("path").and_then(|v| v.as_str()).unwrap_or(""));
    let project_cfg = ofch_core::customization::load_project_config(&repo_path)
        .ok()
        .flatten();
    let cfg_approved = project_cfg
        .as_ref()
        .map(|c| state.store.is_ofch_json_approved(&repo_path.to_string_lossy(), &c.sha256))
        .unwrap_or(false);
    let mut ws_path = repo_path.clone();
    let mut ws_mode = req
        .workspace_mode
        .or_else(|| project_cfg.as_ref().and_then(|c| c.default_workspace_mode.clone()))
        .unwrap_or_else(|| "worktree".into());
    let mut branch = String::new();
    let mut base_sha = String::new();
    let mut repo_synced = false;

    if is_git_repo(&repo_path) {
        let repo_has_commits = has_commits(&repo_path);
        if ws_mode == "worktree" && !repo_has_commits {
            // Nothing to isolate from yet, and git cannot create a worktree without a commit
            ws_mode = "local".into();
        }
        if ws_mode == "worktree" {
            // Never fall back to the real checkout: the user asked for an isolated copy.
            // `create_worktree` fetches and bases the new branch on the latest default branch (`origin/main`).
            match create_worktree_async(&state, &repo_path, req.title.as_deref().unwrap_or("task")).await {
                Ok((wt, br, sha)) => {
                    ws_path = wt;
                    branch = br;
                    base_sha = sha;
                    repo_synced = true;
                }
                Err(e) => return worktree_err(&e),
            }
        } else {
            if repo_has_commits && !has_active_local_run(&state, &repo_path) {
                let repo_for_sync = repo_path.clone();
                repo_synced = tokio::task::spawn_blocking(move || sync_local_checkout_to_default_branch(&repo_for_sync))
                    .await
                    .unwrap_or(false);
            }
            let info = get_repo_info(&repo_path, &state.git_wrap());
            branch = info["branch"].as_str().unwrap_or("").to_string();
            base_sha = info["head_sha"].as_str().unwrap_or("").to_string();
        }
    } else {
        ws_mode = "local".into();
    }

    let remote_default_model = state
        .resolve_remote_catalog()
        .await
        .and_then(|cat| cat.get("default_model").and_then(|v| v.as_str()).map(String::from))
        .filter(|s| !s.trim().is_empty());
    let model = req
        .model
        .or_else(|| proj.get("last_model").and_then(|v| v.as_str()).map(String::from))
        .or_else(|| project_cfg.as_ref().and_then(|c| c.default_model.clone()))
        .or(remote_default_model)
        .or_else(|| settings.get("default_model").and_then(|v| v.as_str()).map(String::from))
        .unwrap_or_else(|| DEFAULT_FALLBACK_MODEL.into());
    let effort = req
        .effort
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| project_cfg.as_ref().and_then(|c| c.default_effort.clone()))
        .unwrap_or_else(|| "auto".into());
    let max_cost = req
        .max_cost_usd
        .filter(|v| v.is_finite() && *v >= 0.0)
        .unwrap_or_else(|| effective_default_run_cap_usd(&settings));

    state
        .store
        .update_project_defaults(&req.project_id, Some(&model), Some(&effort), Some(&ws_mode));

    let tid = format!("thr-{}", random_hex(4));
    let now = utc_now_iso();
    let thread = json!({
        "id": tid,
        "project_id": proj["id"],
        "project_name": proj["name"],
        "title": req.title.as_deref().unwrap_or("New thread").trim(),
        "workspace_path": ws_path.to_string_lossy(),
        "repo_path": repo_path.to_string_lossy(),
        "workspace_mode": ws_mode,
        "branch": branch,
        "base_sha": base_sha,
        "model": model,
        "effort": effort,
        "max_cost_usd": max_cost,
        "status": "idle",
        "turns": 0,
        "turn1_tokens": 0,
        "ctx_tokens": 0,
        "cache_pct": 0.0,
        "cost_usd": 0.0,
        "skills_loaded": [],
        "extra_folders": [],
        "pinned": false,
        "archived": false,
        "pr_url": "",
        "parent_thread_id": "",
        "forked_from_turn": 0,
        "created_at": now,
        "updated_at": now,
    });
    let saved = state.store.save_thread(thread);
    let sess_dir = state.store.session_dir_for(&tid);
    if ws_mode == "worktree" && cfg_approved {
        if let Some(cfg) = project_cfg {
            for script in cfg.scripts.into_iter().filter(|s| s.run_on_worktree_create) {
                let ws_c = ws_path.clone();
                let sess_c = sess_dir.clone();
                let cmd_c = script.command.clone();
                let tid_c = tid.clone();
                let st_c = state.clone();
                if script.is_async {
                    tokio::spawn(async move {
                        let _ = tokio::task::spawn_blocking(move || run_local_shell(&ws_c, &sess_c, &cmd_c)).await;
                        st_c.broadcast(json!({ "type": "thread_updated", "thread_id": tid_c }));
                    });
                } else {
                    let _ = tokio::task::spawn_blocking(move || run_local_shell(&ws_c, &sess_c, &cmd_c)).await;
                }
            }
        }
    }
    if repo_synced {
        invalidate_project_git_cache(&state, &repo_path);
        state.broadcast(json!({ "type": "projects_changed" }));
    }
    state.broadcast(json!({ "type": "threads_changed" }));
    Json(state.enrich_thread(saved)).into_response()
}

fn de_query_bool<'de, D>(deserializer: D) -> Result<bool, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    match raw.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" | "on" => Ok(true),
        "0" | "false" | "no" | "off" | "" => Ok(false),
        other => Err(serde::de::Error::custom(format!("invalid boolean query value: {other}"))),
    }
}

#[derive(Deserialize)]
struct GetThreadQuery {
    #[serde(default, deserialize_with = "de_query_bool")]
    compact: bool,
    #[serde(default = "default_true", deserialize_with = "de_query_bool")]
    include_thoughts: bool,
    #[serde(default, deserialize_with = "de_query_bool")]
    include_artifacts: bool,
}

impl Default for GetThreadQuery {
    fn default() -> Self {
        Self {
            compact: false,
            include_thoughts: true,
            include_artifacts: false,
        }
    }
}

async fn h_get_thread(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<GetThreadQuery>,
) -> Response {
    let opts = ThreadEnrichOptions {
        compact_tools: q.compact,
        include_thoughts: q.include_thoughts,
        include_artifacts: q.include_artifacts,
    };
    let res = tokio::task::spawn_blocking(move || {
        state
            .store
            .get_thread(&thread_id)
            .map(|t| state.enrich_thread_with_opts(t, opts))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(t) => Json(t).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "Thread not found"),
    }
}

#[derive(Deserialize)]
struct ThreadPatchReq {
    title: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    workspace_mode: Option<String>,
    max_cost_usd: Option<f64>,
    pinned: Option<bool>,
    archived: Option<bool>,
}

async fn h_patch_thread(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ThreadPatchReq>,
) -> Response {
    let Some(mut t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    if let Some(holder) = ofch_core::sessions::inspect_external_turn_lock(&state.store.data_dir, &thread_id) {
        let who = if holder.client == "cli" { "the OFCH CLI" } else { &holder.client };
        return err_resp(
            StatusCode::CONFLICT,
            format!("This session is currently running in {who}. Wait for the turn to finish before sending a message."),
        );
    }
    if let Some(title) = req.title {
        if !title.trim().is_empty() {
            t["title"] = Value::String(title.trim().to_string());
        }
    }
    if let Some(m) = req.model {
        t["model"] = Value::String(m.clone());
        if let Some(ctrl) = state.active_runs.lock().unwrap().get(&thread_id) {
            ctrl.set_model(m);
        }
    }
    if let Some(e) = req.effort {
        t["effort"] = Value::String(e.clone());
        if let Some(ctrl) = state.active_runs.lock().unwrap().get(&thread_id) {
            ctrl.set_effort(e);
        }
    }
    let mut list_changed = false;
    if let Some(mc) = req.max_cost_usd {
        t["max_cost_usd"] = json!(mc);
    }
    if let Some(pinned) = req.pinned {
        t["pinned"] = json!(pinned);
        if pinned {
            t["archived"] = json!(false);
        }
        list_changed = true;
    }
    let was_archived = t.get("archived").and_then(|v| v.as_bool()).unwrap_or(false);
    if let Some(archived) = req.archived {
        t["archived"] = json!(archived);
        if archived {
            t["pinned"] = json!(false);
            if !was_archived && t.get("workspace_mode").and_then(|v| v.as_str()) == Some("worktree") {
                spawn_settle_scripts_if_approved(&state, &t);
            }
        }
        list_changed = true;
    }
    if let Some(wm) = req.workspace_mode {
        let cur_wm = t.get("workspace_mode").and_then(|v| v.as_str()).unwrap_or("local");
        if (wm == "local" || wm == "worktree") && wm != cur_wm {
            let repo_path = PathBuf::from(t.get("repo_path").and_then(|v| v.as_str()).unwrap_or(""));
            let saved = t.get("saved_worktree_path").and_then(|v| v.as_str()).unwrap_or("");
            if wm == "local" {
                // The work in the worktree is still there when the user switches back
                t["saved_worktree_path"] = t["workspace_path"].clone();
                t["saved_worktree_branch"] = t["branch"].clone();
                t["saved_worktree_base_sha"] = t["base_sha"].clone();
                t["workspace_path"] = Value::String(repo_path.to_string_lossy().to_string());
                t["workspace_mode"] = Value::String("local".into());
                let info = get_repo_info(&repo_path, &state.git_wrap());
                t["branch"] = info["branch"].clone();
                t["base_sha"] = info["head_sha"].clone();
            } else if !saved.is_empty() && Path::new(saved).is_dir() {
                t["workspace_path"] = t["saved_worktree_path"].clone();
                t["workspace_mode"] = Value::String("worktree".into());
                t["branch"] = t["saved_worktree_branch"].clone();
                if let Some(sb) = t.get("saved_worktree_base_sha").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                    t["base_sha"] = Value::String(sb.to_string());
                }
            } else if is_git_repo(&repo_path) {
                let title = t.get("title").and_then(|v| v.as_str()).unwrap_or("task");
                if !has_commits(&repo_path) {
                    return worktree_err("the repository has no commits yet");
                }
                match create_worktree_async(&state, &repo_path, title).await {
                    Ok((wt, br, sha)) => {
                        t["workspace_path"] = Value::String(wt.to_string_lossy().to_string());
                        t["workspace_mode"] = Value::String("worktree".into());
                        t["branch"] = Value::String(br);
                        t["base_sha"] = Value::String(sha);
                        invalidate_project_git_cache(&state, &repo_path);
                        state.broadcast(json!({ "type": "projects_changed" }));
                    }
                    Err(e) => return worktree_err(&e),
                }
            }
        }
    }
    state.store.update_project_defaults(
        t.get("project_id").and_then(|v| v.as_str()).unwrap_or(""),
        t.get("model").and_then(|v| v.as_str()),
        t.get("effort").and_then(|v| v.as_str()),
        t.get("workspace_mode").and_then(|v| v.as_str()),
    );
    let saved = state.store.save_thread(t);
    if list_changed {
        state.broadcast(json!({ "type": "threads_changed" }));
    }
    state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    Json(state.enrich_thread(saved)).into_response()
}

async fn h_delete_thread(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Json<Value> {
    if let Some(ctrl) = state.active_runs.lock().unwrap().get(&thread_id) {
        ctrl.abort_flag.store(true, Ordering::Relaxed);
    }
    if let Some(t) = state.store.get_thread(&thread_id) {
        if t.get("workspace_mode").and_then(|v| v.as_str()) == Some("worktree") {
            spawn_settle_scripts_if_approved(&state, &t);
        }
    }
    state.followups.lock().unwrap().remove(&thread_id);
    state.browser_mgr.close_sync(&thread_id);
    state.store.delete_thread(&thread_id);
    state.broadcast(json!({ "type": "threads_changed" }));
    Json(json!({ "ok": true }))
}

fn spawn_settle_scripts_if_approved(state: &Arc<AppState>, thread: &Value) {
    let repo_path = thread.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let ws_path = PathBuf::from(thread.get("workspace_path").and_then(|v| v.as_str()).unwrap_or(""));
    let tid = thread.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
    if repo_path.is_empty() || !ws_path.is_dir() || tid.is_empty() {
        return;
    }
    let Ok(Some(cfg)) = ofch_core::customization::load_project_config(Path::new(&repo_path)) else {
        return;
    };
    if !state.store.is_ofch_json_approved(&repo_path, &cfg.sha256) {
        return;
    }
    let settle_scripts: Vec<String> = cfg
        .scripts
        .into_iter()
        .filter(|s| s.run_on_settle)
        .map(|s| s.command)
        .collect();
    if settle_scripts.is_empty() {
        return;
    }
    let sess = state.store.session_dir_for(&tid);
    tokio::spawn(async move {
        for cmd in settle_scripts {
            let ws_c = ws_path.clone();
            let sess_c = sess.clone();
            let _ = tokio::task::spawn_blocking(move || run_local_shell(&ws_c, &sess_c, &cmd)).await;
        }
    });
}

#[derive(Deserialize)]
struct ThreadFolderReq {
    path: String,
    access: Option<String>,
    workspace_mode: Option<String>,
}

fn build_thread_folder_entry(
    resolved: &Path,
    access: &str,
    desired_mode: &str,
    worktrees_root: &Path,
    thread_title: &str,
    existing_worktree: Option<(&str, &str)>,
    git_wrap: &[String],
) -> Result<Value, String> {
    let name = resolved
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| resolved.to_string_lossy().to_string());
    let path_str = resolved.to_string_lossy().to_string();
    let is_git = is_git_repo(resolved);
    let mut workspace_path = path_str.clone();
    let mut eff_mode = "local".to_string();
    let mut branch = if is_git {
        get_repo_info(resolved, git_wrap)["branch"].as_str().unwrap_or("").to_string()
    } else {
        String::new()
    };
    let mut saved_wt_path = existing_worktree.map(|(p, _)| p.to_string()).unwrap_or_default();
    let mut saved_wt_branch = existing_worktree.map(|(_, b)| b.to_string()).unwrap_or_default();

    if access == "rw" && is_git && desired_mode == "worktree" && (!saved_wt_path.is_empty() || has_commits(resolved)) {
        if !saved_wt_path.is_empty() && Path::new(&saved_wt_path).is_dir() {
            workspace_path = saved_wt_path.clone();
            eff_mode = "worktree".to_string();
            if !saved_wt_branch.is_empty() {
                branch = saved_wt_branch.clone();
            }
        } else {
            let (wt, br, _) = create_worktree(resolved, worktrees_root, thread_title)?;
            workspace_path = wt.to_string_lossy().to_string();
            eff_mode = "worktree".to_string();
            branch = br.clone();
            saved_wt_path = workspace_path.clone();
            saved_wt_branch = br;
        }
    }

    Ok(json!({
        "path": path_str,
        "workspace_path": workspace_path,
        "name": name,
        "access": access,
        "workspace_mode": eff_mode,
        "branch": branch,
        "is_git": is_git,
        "saved_worktree_path": saved_wt_path,
        "saved_worktree_branch": saved_wt_branch,
    }))
}

async fn h_add_thread_folder(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ThreadFolderReq>,
) -> Response {
    let Some(thr) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let expanded = expand_tilde(req.path.trim());
    let resolved = match fs::canonicalize(&expanded) {
        Ok(p) if p.is_dir() => p,
        _ => return err_resp(StatusCode::BAD_REQUEST, format!("Directory does not exist: {}", expanded.display())),
    };
    let primary_repo = thr
        .get("repo_path")
        .and_then(|v| v.as_str())
        .map(|s| fs::canonicalize(expand_tilde(s)).unwrap_or_else(|_| PathBuf::from(s)))
        .unwrap_or_default();
    let primary_ws = thr
        .get("workspace_path")
        .and_then(|v| v.as_str())
        .map(|s| fs::canonicalize(expand_tilde(s)).unwrap_or_else(|_| PathBuf::from(s)))
        .unwrap_or_default();
    if resolved == primary_repo || resolved == primary_ws {
        return err_resp(StatusCode::BAD_REQUEST, "That folder is already this thread's primary workspace.");
    }

    let access = match req.access.as_deref().unwrap_or("ro").trim() {
        "rw" => "rw".to_string(),
        _ => "ro".to_string(),
    };
    let default_mode = thr
        .get("workspace_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("worktree")
        .to_string();
    let desired_mode = match req.workspace_mode.as_deref() {
        Some("local") => "local".to_string(),
        Some("worktree") => "worktree".to_string(),
        _ => default_mode,
    };
    let title = thr.get("title").and_then(|v| v.as_str()).unwrap_or("task").to_string();
    let worktrees_root = state.store.data_dir.join("worktrees");
    let git_wrap = state.git_wrap();

    let entry = tokio::task::spawn_blocking(move || {
        build_thread_folder_entry(&resolved, &access, &desired_mode, &worktrees_root, &title, None, &git_wrap)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    let entry = match entry {
        Ok(v) => v,
        Err(e) => return worktree_err(&e),
    };

    match state.store.upsert_thread_folder(&thread_id, entry) {
        Ok(updated) => {
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(state.enrich_thread(updated)).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_patch_thread_folder(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ThreadFolderReq>,
) -> Response {
    let Some(thr) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let expanded = expand_tilde(req.path.trim());
    let resolved = match fs::canonicalize(&expanded) {
        Ok(p) if p.is_dir() => p,
        _ => return err_resp(StatusCode::BAD_REQUEST, format!("Directory does not exist: {}", expanded.display())),
    };
    let resolved_str = resolved.to_string_lossy().to_string();

    let existing = thr
        .get("extra_folders")
        .and_then(|v| v.as_array())
        .and_then(|arr| {
            arr.iter().find(|item| {
                let fp = item.get("path").and_then(|v| v.as_str()).unwrap_or("");
                fp == req.path.trim() || fp == resolved_str
            })
        })
        .cloned();

    let cur_access = existing
        .as_ref()
        .and_then(|e| e.get("access").and_then(|v| v.as_str()))
        .unwrap_or("ro");
    let next_access = match req.access.as_deref() {
        Some("rw") => "rw".to_string(),
        Some("ro") => "ro".to_string(),
        _ => cur_access.to_string(),
    };
    let thread_mode = thr
        .get("workspace_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("worktree");
    let cur_mode = existing
        .as_ref()
        .and_then(|e| e.get("workspace_mode").and_then(|v| v.as_str()))
        .unwrap_or(thread_mode);
    let desired_mode = match req.workspace_mode.as_deref() {
        Some("local") => "local".to_string(),
        Some("worktree") => "worktree".to_string(),
        _ => {
            if cur_access == "ro" && next_access == "rw" {
                thread_mode.to_string()
            } else {
                cur_mode.to_string()
            }
        }
    };
    let saved_wt_path = existing
        .as_ref()
        .and_then(|e| e.get("saved_worktree_path").and_then(|v| v.as_str()))
        .filter(|s| !s.is_empty())
        .map(String::from);
    let saved_wt_branch = existing
        .as_ref()
        .and_then(|e| e.get("saved_worktree_branch").and_then(|v| v.as_str()))
        .unwrap_or("")
        .to_string();
    let title = thr.get("title").and_then(|v| v.as_str()).unwrap_or("task").to_string();
    let worktrees_root = state.store.data_dir.join("worktrees");
    let git_wrap = state.git_wrap();

    let entry = tokio::task::spawn_blocking(move || {
        let wt_ref = saved_wt_path.as_deref().map(|p| (p, saved_wt_branch.as_str()));
        build_thread_folder_entry(&resolved, &next_access, &desired_mode, &worktrees_root, &title, wt_ref, &git_wrap)
    })
    .await
    .unwrap_or_else(|e| Err(e.to_string()));
    let entry = match entry {
        Ok(v) => v,
        Err(e) => return worktree_err(&e),
    };

    match state.store.upsert_thread_folder(&thread_id, entry) {
        Ok(updated) => {
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(state.enrich_thread(updated)).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_remove_thread_folder(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ReadonlyFolderReq>,
) -> Response {
    match state.store.remove_thread_folder(&thread_id, &req.path) {
        Ok(updated) => {
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(state.enrich_thread(updated)).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_thread_folder_suggestions(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
) -> Response {
    let Some(thr) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let primary_repo = thr.get("repo_path").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let primary_canon = fs::canonicalize(expand_tilde(&primary_repo))
        .unwrap_or_else(|_| PathBuf::from(&primary_repo))
        .to_string_lossy()
        .to_string();

    let mut attached: HashSet<String> = HashSet::new();
    attached.insert(primary_canon);
    if let Some(arr) = thr.get("extra_folders").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(p) = item.get("path").and_then(|v| v.as_str()) {
                let c = fs::canonicalize(expand_tilde(p))
                    .unwrap_or_else(|_| PathBuf::from(p))
                    .to_string_lossy()
                    .to_string();
                attached.insert(c);
            }
        }
    }

    let all_projects = state.store.list_projects();
    let res = tokio::task::spawn_blocking(move || {
        let mut proj_suggestions: Vec<Value> = Vec::new();
        let mut seen = attached.clone();
        for p in all_projects {
            let Some(raw) = p.get("path").and_then(|v| v.as_str()) else { continue };
            let canon = fs::canonicalize(expand_tilde(raw))
                .unwrap_or_else(|_| PathBuf::from(raw));
            if !canon.is_dir() {
                continue;
            }
            let cstr = canon.to_string_lossy().to_string();
            if seen.contains(&cstr) {
                continue;
            }
            seen.insert(cstr.clone());
            let name = p
                .get("name")
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap_or_else(|| {
                    canon
                        .file_name()
                        .map(|s| s.to_string_lossy().to_string())
                        .unwrap_or_else(|| cstr.clone())
                });
            proj_suggestions.push(json!({
                "name": name,
                "path": cstr,
                "is_git": is_git_repo(&canon),
            }));
        }

        let siblings: Vec<Value> = list_sibling_directories(Path::new(&primary_repo))
            .into_iter()
            .filter(|item| {
                item.get("path")
                    .and_then(|v| v.as_str())
                    .map(|p| !seen.contains(p))
                    .unwrap_or(false)
            })
            .collect();

        json!({
            "projects": proj_suggestions,
            "siblings": siblings,
        })
    })
    .await
    .unwrap_or_else(|_| json!({ "projects": [], "siblings": [] }));

    Json(res).into_response()
}

fn new_run_control(state: &AppState, thread_id: &str) -> Arc<RunControl> {
    let t = state.store.get_thread(thread_id).unwrap_or(Value::Null);
    let settings = state.store.get_settings(false);
    let model = t.get("model").and_then(|v| v.as_str()).unwrap_or(DEFAULT_FALLBACK_MODEL).to_string();
    let effort = t.get("effort").and_then(|v| v.as_str()).unwrap_or("auto").to_string();
    let ctrl = Arc::new(RunControl::new(model, effort));
    ctrl.set_trust_mode(settings.get("trust_mode").and_then(|v| v.as_bool()).unwrap_or(false));
    ctrl
}

/// Keep a message until the active run has ended. After Stop it starts then, and otherwise it waits its turn.
fn queue_behind(state: &AppState, ctrl: &RunControl, thread_id: &str, prompt: String) {
    if ctrl.abort_flag.load(Ordering::Relaxed) {
        ctrl.push_after_stop(prompt);
    } else {
        state.followups.lock().unwrap().entry(thread_id.to_string()).or_default().push_back(prompt);
    }
}

/// Claim the thread for a new run, or queue `prompt` when one is already active. Check and claim
/// happen under one `active_runs` lock, so two quick sends can never start two runs.
fn claim_or_queue_run(state: &AppState, thread_id: &str, prompt: &str) -> Option<Arc<RunControl>> {
    let ctrl = new_run_control(state, thread_id);
    let mut active = state.active_runs.lock().unwrap();
    if let Some(running) = active.get(thread_id) {
        queue_behind(state, running, thread_id, prompt.to_string());
        return None;
    }
    active.insert(thread_id.to_string(), ctrl.clone());
    Some(ctrl)
}

/// Returns true when a run was started, false when the prompt was queued behind the active run.
fn spawn_background_run(state: Arc<AppState>, thread_id: String, initial_prompt: String) -> bool {
    let Some(ctrl) = claim_or_queue_run(&state, &thread_id, &initial_prompt) else {
        return false;
    };
    spawn_claimed_run(state, thread_id, initial_prompt, ctrl);
    true
}

/// The caller has claimed the thread with `ctrl`.
fn spawn_claimed_run(state: Arc<AppState>, thread_id: String, initial_prompt: String, mut ctrl: Arc<RunControl>) {
    tokio::spawn(async move {
        let mut cur_prompt = initial_prompt;
        loop {
            let Some(mut t) = state.store.get_thread(&thread_id) else {
                state.active_runs.lock().unwrap().remove(&thread_id);
                break;
            };
            let settings = state.store.get_settings(false);
            let daily_cap = effective_daily_cap_usd(&settings);
            // Over the daily cap the message is only saved, so that Continue can take it up later
            let over_cap = daily_cap > 0.0 && state.store.today_spend_usd() >= daily_cap;

            if t.get("title").and_then(|v| v.as_str()) == Some("New thread") {
                let line = cur_prompt.trim().lines().next().unwrap_or("Thread").trim();
                let first = if line.chars().count() <= 64 {
                    line.to_string()
                } else {
                    let cut: String = line.chars().take(63).collect();
                    match cut.rfind(char::is_whitespace) {
                        Some(idx) if idx >= 24 => format!("{}…", cut[..idx].trim_end()),
                        _ => format!("{}…", cut.trim_end()),
                    }
                };
                t["title"] = Value::String(first);
            }
            t["status"] = Value::String("running".into());
            let prev_thread_cost = t.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ws_path = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
            let (readonly_folders, writable_folders) = state.store.resolve_thread_folders(&t);
            let max_cost = effective_thread_run_cap_usd(&t, &settings);
            state.store.save_thread(t);
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));

            let st_ev = state.clone();
            let tid_ev = thread_id.clone();
            let recorded = Arc::new(Mutex::new(0.0f64));
            let recorded_ev = recorded.clone();
            let on_ev: Arc<dyn Fn(Value) + Send + Sync> = Arc::new(move |mut ev: Value| {
                if ev.get("type").and_then(|v| v.as_str()) == Some("turn_end") {
                    if let Some(rec) = ev.get("turn_record") {
                        let run_total = rec.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
                        record_run_spend(&st_ev.store, &recorded_ev, run_total);
                        if let Some(mut latest) = st_ev.store.get_thread(&tid_ev) {
                            latest["turns"] = rec["turn"].clone();
                            latest["ctx_tokens"] = rec["input_tokens"].clone();
                            latest["cache_pct"] = rec["cache_pct"].clone();
                            let prev_c = ev.get("_prev_cost").and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let rec_c = rec.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let cur_c = latest.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
                            let delta = (rec_c - prev_c).max(0.0);
                            latest["cost_usd"] = json!(((cur_c + delta) * 100000.0).round() / 100000.0);
                            st_ev.store.save_thread(latest);
                        }
                    }
                }
                if let Some(obj) = ev.as_object_mut() {
                    obj.insert("thread_id".into(), Value::String(tid_ev.clone()));
                }
                st_ev.broadcast(ev);
            });

            let sess_dir = state.store.session_dir_for(&thread_id);
            let btok = state.browser_token_for(&thread_id);
            let ttok = state.timer_token_for(&thread_id);
            ctrl.set_theme_token(state.theme_token_for(&thread_id));
            let mut res = run_thin_turn_loop_with_mcp(
                &state.cloud,
                &cur_prompt,
                &ws_path,
                &sess_dir,
                &state.store.data_dir,
                &readonly_folders,
                &writable_folders,
                &settings,
                &ctrl,
                &thread_id,
                &state.daemon_url,
                &btok,
                &ttok,
                max_cost,
                if over_cap { 0 } else { 40 },
                on_ev,
                Some(state.mcp_apps.clone()),
            )
            .await;
            if over_cap {
                res["status"] = json!("daily_cap");
                state.broadcast(json!({
                    "type": "error",
                    "thread_id": thread_id,
                    "error": format!("Daily spend cap reached (${daily_cap:.2})"),
                }));
            }
            record_run_spend(&state.store, &recorded, res.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0));

            if let Some(mut latest) = state.store.get_thread(&thread_id) {
                latest["status"] = res["status"].clone();
                latest["turns"] = res["turns"].clone();
                let t1 = res.get("turn1_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                if t1 > 0 && latest.get("turn1_tokens").and_then(|v| v.as_u64()).unwrap_or(0) == 0 {
                    latest["turn1_tokens"] = json!(t1);
                }
                let rc = res.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);
                latest["cost_usd"] = json!(((prev_thread_cost + rc) * 100000.0).round() / 100000.0);
                if let Some(loaded) = res.get("skills_loaded").and_then(|v| v.as_array()) {
                    if !loaded.is_empty() {
                        let mut merged: std::collections::BTreeSet<String> = latest
                            .get("skills_loaded")
                            .and_then(|v| v.as_array())
                            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
                            .unwrap_or_default();
                        for x in loaded {
                            if let Some(s) = x.as_str() {
                                merged.insert(s.to_string());
                            }
                        }
                        latest["skills_loaded"] = json!(merged.into_iter().collect::<Vec<_>>());
                    }
                }
                state.store.save_thread(latest);
            }

            // An approved command can outlast the run. The thread stays busy until then, so that Stop can end it
            if let Some(command) = ctrl.approved_command() {
                show_approved_command(&state, &thread_id, &command);
                while ctrl.approved_command().is_some() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }

            let done_ok = res.get("status").and_then(|v| v.as_str()) == Some("done");
            let has_armed_timer = !state.store.list_armed_timers(Some(&thread_id)).is_empty();
            let next_ctrl = new_run_control(&state, &thread_id);
            // Release the thread and pick the next follow-up in one step: a message arriving here
            // is either queued before we look, or sees the thread as free.
            let next = {
                let mut active = state.active_runs.lock().unwrap();
                let mut followups = state.followups.lock().unwrap();
                let queue = followups.entry(thread_id.clone()).or_default();
                let after_stop = ctrl.pop_after_stop();
                let stopped = ctrl.abort_flag.load(Ordering::Relaxed);
                let go_on = !after_stop.is_empty() || (done_ok && !stopped && !has_armed_timer);
                // What the run has not read comes before the rest of the queue
                for p in after_stop.into_iter().chain(ctrl.pop_steers()).rev() {
                    queue.push_front(p);
                }
                let queued = if go_on { queue.pop_front() } else { None };
                if queued.is_some() {
                    active.insert(thread_id.clone(), next_ctrl.clone());
                } else {
                    active.remove(&thread_id);
                }
                queued
            };
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            match next {
                Some(p) => {
                    cur_prompt = p;
                    ctrl = next_ctrl;
                }
                None => break,
            }
        }
    });
}

/// Shows an approved command in the chat while it runs.
fn show_approved_command(state: &AppState, thread_id: &str, command: &str) {
    let turn = state.store.get_thread(thread_id).map_or(json!(0), |t| t["turns"].clone());
    state.broadcast(json!({
        "type": "tool_start",
        "thread_id": thread_id,
        "turn": turn,
        "tool": "bash",
        "command": command.chars().take(400).collect::<String>(),
        "summary": "Running the approved command",
    }));
}

/// Record the part of this run's running total that is not in the daily ledger yet.
fn record_run_spend(store: &DeskStore, recorded: &Mutex<f64>, run_total: f64) {
    let mut seen = recorded.lock().unwrap();
    if run_total > *seen {
        store.record_spend(run_total - *seen);
        *seen = run_total;
    }
}

fn dispatch_timer_wakeup(state: Arc<AppState>, mut timer: ThreadTimer, reason: &str) {
    let tid = timer.thread_id.clone();
    if state.active_runs.lock().unwrap().contains_key(&tid) {
        return;
    }
    let now = now_ms();
    timer.runs = timer.runs.saturating_add(1);
    timer.last_dispatched_at_ms = now;
    if timer.kind == "every" && timer.runs < timer.max_runs && reason != "manual wake" {
        timer.wake_at_ms = now + (timer.interval_secs.max(30) as i64) * 1000;
        timer.status = "armed".into();
    } else {
        timer.status = if reason.contains("timed out") { "expired".into() } else { "triggered".into() };
    }
    state.store.save_timer(&timer);

    // Drain any user-queued messages added while waiting on this timer so they execute together cleanly
    let queued_notes: Vec<String> = state
        .followups
        .lock()
        .unwrap()
        .get_mut(&tid)
        .map(|q| q.drain(..).collect())
        .unwrap_or_default();

    let wakeup_prompt = build_wakeup_prompt(&timer, reason, &queued_notes);
    state.broadcast(json!({
        "type": "timer_fired",
        "thread_id": tid,
        "timer_id": timer.id,
        "reason": reason,
    }));
    spawn_background_run(state, tid, wakeup_prompt);
}

/// Lightweight poller that detects external dotfile drops in `~/.one-ai-company-ofch/themes/`,
/// CLI `ofch theme set ...` writes to `settings.json`, or edits to `keybindings.json` and pushes
/// live SSE reload signals to the Desktop WebView.
pub fn spawn_customization_watcher(state: Arc<AppState>) {
    fn file_stamp(p: &Path) -> u64 {
        let Ok(m) = fs::metadata(p) else { return 0 };
        let modified = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        modified ^ (m.len().wrapping_mul(0x9e3779b97f4a7c15))
    }

    fn dir_stamp(dir: &Path) -> u64 {
        let Ok(entries) = fs::read_dir(dir) else { return 0 };
        let mut names: Vec<(String, u64)> = entries
            .flatten()
            .map(|e| {
                let p = e.path();
                (e.file_name().to_string_lossy().to_string(), file_stamp(&p))
            })
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let mut h: u64 = 14695981039346656037;
        for (name, st) in names {
            for b in name.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(1099511628211);
            }
            h ^= st;
            h = h.wrapping_mul(1099511628211);
        }
        h
    }

    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(1500));
        let mut last_themes = dir_stamp(&state.store.themes_dir) ^ file_stamp(&state.store.settings_path);
        let mut last_kb = file_stamp(&state.store.keybindings_path);
        loop {
            tick.tick().await;
            let cur_themes = dir_stamp(&state.store.themes_dir) ^ file_stamp(&state.store.settings_path);
            if cur_themes != last_themes {
                last_themes = cur_themes;
                state.broadcast(json!({ "type": "settings_changed" }));
            }
            let cur_kb = file_stamp(&state.store.keybindings_path);
            if cur_kb != last_kb {
                last_kb = cur_kb;
                state.broadcast(json!({ "type": "keybindings_changed" }));
            }
        }
    });
}

/// Watches `<data_dir>/state.json` and external CLI session turn locks so sessions started
/// or updated in `ofch` CLI appear live in Desktop and paired Mobile apps without restarting.
pub fn spawn_session_sync_watcher(state: Arc<AppState>) {
    fn snapshot_state(store: &DeskStore) -> (Vec<String>, HashMap<String, (String, u64, String, u64)>, HashSet<String>) {
        let proj_ids: Vec<String> = store
            .list_projects()
            .into_iter()
            .filter_map(|p| p.get("id").and_then(|v| v.as_str()).map(String::from))
            .collect();
        let mut threads_map: HashMap<String, (String, u64, String, u64)> = HashMap::new();
        let mut ext_locks: HashSet<String> = HashSet::new();
        for t in store.list_threads() {
            let Some(tid) = t.get("id").and_then(|v| v.as_str()).map(String::from) else {
                continue;
            };
            let upd = t.get("updated_at").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let turns = t.get("turns").and_then(|v| v.as_u64()).unwrap_or(0);
            let status = t.get("status").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let hist_stamp = ofch_core::sessions::file_stamp(
                &store.sessions_dir.join(&tid).join("ui_history.json"),
            );
            if ofch_core::sessions::inspect_external_turn_lock(&store.data_dir, &tid).is_some() {
                ext_locks.insert(tid.clone());
            }
            threads_map.insert(tid, (upd, turns, status, hist_stamp));
        }
        (proj_ids, threads_map, ext_locks)
    }

    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(1000));
        let mut last_state_stamp = ofch_core::sessions::file_stamp(&state.store.state_path);
        let (mut last_projects, mut last_threads, mut last_ext_locks) = snapshot_state(&state.store);
        loop {
            tick.tick().await;
            let cur_stamp = ofch_core::sessions::file_stamp(&state.store.state_path);
            let state_changed_externally = cur_stamp != last_state_stamp && cur_stamp != state.store.own_state_stamp();
            if cur_stamp != last_state_stamp {
                last_state_stamp = cur_stamp;
            }
            // Also re-check if any previously CLI-locked session released its lock (e.g. crash/finish).
            let mut lock_released = false;
            if !state_changed_externally && !last_ext_locks.is_empty() {
                for tid in &last_ext_locks {
                    if ofch_core::sessions::inspect_external_turn_lock(&state.store.data_dir, tid).is_none() {
                        lock_released = true;
                        break;
                    }
                }
            }
            if !state_changed_externally && !lock_released {
                continue;
            }
            let (cur_projects, cur_threads, cur_ext_locks) = snapshot_state(&state.store);
            if cur_projects != last_projects {
                state.broadcast(json!({ "type": "projects_changed" }));
            }
            let mut changed_tids: Vec<String> = Vec::new();
            for (tid, meta) in &cur_threads {
                if last_threads.get(tid) != Some(meta)
                    || last_ext_locks.contains(tid) != cur_ext_locks.contains(tid)
                {
                    changed_tids.push(tid.clone());
                }
            }
            let deleted_any = last_threads.keys().any(|tid| !cur_threads.contains_key(tid));
            if !changed_tids.is_empty() || deleted_any {
                state.broadcast(json!({ "type": "threads_changed" }));
                for tid in changed_tids.into_iter().take(12) {
                    state.broadcast(json!({ "type": "thread_updated", "thread_id": tid }));
                }
            }
            last_projects = cur_projects;
            last_threads = cur_threads;
            last_ext_locks = cur_ext_locks;
        }
    });
}

/// Durable UTC wall-clock background scheduler + zero-LLM Seatbelt-sandboxed gate watcher.
/// Ticks every 2s; survives restarts and Mac sleep cleanly via `wake_at_ms` persisted in `state.json`.
pub fn spawn_timer_scheduler(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        let in_flight: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
        loop {
            tick.tick().await;
            let armed = state.store.list_armed_timers(None);
            let now = now_ms();
            for timer in armed {
                let tid = timer.thread_id.clone();
                if state.store.get_thread(&tid).is_none() {
                    let _ = state.store.cancel_timer(&tid, &timer.id);
                    continue;
                }
                if state.active_runs.lock().unwrap().contains_key(&tid) {
                    continue;
                }
                if timer.kind == "watch" && !timer.gate_cmd.trim().is_empty() {
                    if now >= timer.wake_at_ms {
                        let reason = format!("watch timed out after {}", format_duration_short(timer.duration_secs));
                        dispatch_timer_wakeup(state.clone(), timer, &reason);
                        continue;
                    }
                    if now >= timer.next_check_at_ms {
                        let timer_id = timer.id.clone();
                        {
                            let mut guard = in_flight.lock().unwrap();
                            if !guard.insert(timer_id.clone()) {
                                continue;
                            }
                        }
                        let st_c = state.clone();
                        let inf_c = in_flight.clone();
                        let t_clone = timer.clone();
                        tokio::spawn(async move {
                            let res = run_gate_check_once(st_c.clone(), t_clone).await;
                            inf_c.lock().unwrap().remove(&timer_id);
                            if let Some((updated, passed)) = res {
                                if passed {
                                    dispatch_timer_wakeup(st_c, updated, "watched condition succeeded (exit 0)");
                                } else {
                                    st_c.broadcast(json!({
                                        "type": "timers_changed",
                                        "thread_id": updated.thread_id,
                                        "timer_id": updated.id,
                                    }));
                                }
                            }
                        });
                    }
                } else if now >= timer.wake_at_ms {
                    dispatch_timer_wakeup(state.clone(), timer, "timer elapsed");
                }
            }
        }
    });
}

async fn run_gate_check_once(state: Arc<AppState>, mut timer: ThreadTimer) -> Option<(ThreadTimer, bool)> {
    // Re-check timer is still armed before running the shell check
    let fresh = state.store.get_timer(&timer.id)?;
    if fresh.status != "armed" {
        return None;
    }
    let thread = state.store.get_thread(&timer.thread_id)?;
    let ws_path = PathBuf::from(thread.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    let sess_dir = state.store.verified_session_dir_for(&timer.thread_id).ok()?;
    let home_dir = ensure_session_subdir(&sess_dir, "home").ok()?;
    let logs_dir = ensure_session_subdir(&sess_dir, "logs").ok()?;
    let data_dir = state.store.data_dir.clone();
    let gate_cmd = timer.gate_cmd.clone();
    let (readonly_folders, _) = state.store.resolve_thread_folders(&thread);

    let trust_mode = state
        .store
        .get_settings(false)
        .get("trust_mode")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let (rc, out_str, _) = tokio::task::spawn_blocking(move || {
        let abort = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let empty_env: HashMap<String, String> = HashMap::new();
        exec_bash_scrubbed(
            &gate_cmd,
            &ws_path,
            &home_dir,
            &logs_dir,
            &data_dir,
            &readonly_folders,
            &empty_env,
            15,
            trust_mode,
            None,
            &abort,
            &|_| {},
        )
    })
    .await
    .ok()?;

    // Ensure timer wasn't cancelled while the gate script was executing
    let latest = state.store.get_timer(&timer.id)?;
    if latest.status != "armed" {
        return None;
    }

    let now = now_ms();
    timer.last_check_at_ms = now;
    timer.last_check_exit = Some(rc);
    timer.last_check_output = out_str.chars().rev().take(800).collect::<String>().chars().rev().collect();
    timer.next_check_at_ms = now + (timer.interval_secs.max(5) as i64) * 1000;
    state.store.save_timer(&timer);
    Some((timer, rc == 0))
}

#[derive(Deserialize)]
struct ThreadAttachmentUploadReq {
    source_path: Option<String>,
    name: Option<String>,
    mime_type: Option<String>,
    data_base64: Option<String>,
    text_content: Option<String>,
}

async fn h_upload_thread_attachment(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ThreadAttachmentUploadReq>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let sess = state.store.session_dir_for(&thread_id);
    let data_dir = state.store.data_dir.clone();
    match tokio::task::spawn_blocking(move || {
        save_uploaded_attachment(
            &sess,
            &data_dir,
            req.source_path.as_deref(),
            req.name.as_deref(),
            req.mime_type.as_deref(),
            req.data_base64.as_deref(),
            req.text_content.as_deref(),
        )
    })
    .await
    .unwrap_or_else(|_| Err("Attachment upload task failed".into()))
    {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct MessageSendReq {
    #[serde(default)]
    prompt: String,
    #[serde(default = "default_send_mode")]
    mode: String,
    model: Option<String>,
    effort: Option<String>,
    #[serde(default)]
    images: Vec<String>,
    #[serde(default)]
    attachments: Vec<String>,
}

fn default_send_mode() -> String {
    "send".into()
}

async fn h_send_message(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<MessageSendReq>,
) -> Response {
    let Some(mut t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    if let Some(holder) = ofch_core::sessions::inspect_external_turn_lock(&state.store.data_dir, &thread_id) {
        let who = if holder.client == "cli" { "the OFCH CLI" } else { &holder.client };
        return err_resp(
            StatusCode::CONFLICT,
            format!("This session is currently running in {who}. Wait for the turn to finish before sending a message."),
        );
    }
    let mut all_att = req.attachments;
    for img in req.images {
        if !all_att.iter().any(|x| x == &img) {
            all_att.push(img);
        }
    }
    let mut prompt = req.prompt.trim().to_string();
    if prompt.is_empty() && all_att.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "Empty prompt");
    }
    if prompt.is_empty() {
        prompt = "Inspect the attached file(s).".to_string();
    }
    if !all_att.is_empty() {
        let sess = state.store.session_dir_for(&thread_id);
        stage_pending_user_attachments(&sess, &all_att);
    }
    if let Some(ref m) = req.model {
        t["model"] = Value::String(m.clone());
    }
    if let Some(ref e) = req.effort {
        t["effort"] = Value::String(e.clone());
    }
    state.store.save_thread(t);

    {
        // Hold the lock while steering/queueing so the run cannot finish in between.
        let active = state.active_runs.lock().unwrap();
        if let Some(ctrl) = active.get(&thread_id) {
            if let Some(m) = req.model {
                ctrl.set_model(m);
            }
            if let Some(e) = req.effort {
                ctrl.set_effort(e);
            }
            if req.mode == "steer" && !ctrl.abort_flag.load(Ordering::Relaxed) {
                ctrl.push_steer(prompt.clone());
                state.broadcast(json!({ "type": "steered", "thread_id": thread_id, "text": prompt }));
                return Json(json!({ "queued": false, "steered": true })).into_response();
            }
            queue_behind(&state, ctrl, &thread_id, prompt);
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            return Json(json!({ "queued": true, "steered": false })).into_response();
        }
    }

    // If the thread is sleeping on an armed timer and the user chose Queue mode, hold the follow-up
    // until the timer fires (matching Antigravity's "Queued Messages · Waiting on timer" tray).
    let has_armed_timer = !state.store.list_armed_timers(Some(&thread_id)).is_empty();
    if has_armed_timer && req.mode == "queue" {
        state
            .followups
            .lock()
            .unwrap()
            .entry(thread_id.clone())
            .or_default()
            .push_back(prompt);
        state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
        return Json(json!({ "queued": true, "steered": false, "waiting_on_timer": true })).into_response();
    }

    if spawn_background_run(state.clone(), thread_id.clone(), prompt) {
        Json(json!({ "started": true })).into_response()
    } else {
        state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
        Json(json!({ "queued": true, "steered": false })).into_response()
    }
}

async fn h_delete_queued_message(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, idx)): AxPath<(String, usize)>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let mut removed = false;
    if let Some(q) = state.followups.lock().unwrap().get_mut(&thread_id) {
        if idx < q.len() {
            q.remove(idx);
            removed = true;
        }
    }
    if removed {
        state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    }
    Json(json!({ "ok": true, "removed": removed })).into_response()
}

/// Start a run with a message that is on hold.
async fn h_send_queued_message(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, idx)): AxPath<(String, usize)>,
) -> Response {
    let prompt = state.followups.lock().unwrap().get_mut(&thread_id).and_then(|q| q.remove(idx));
    let Some(prompt) = prompt else {
        return err_resp(StatusCode::NOT_FOUND, "Queued message not found");
    };
    let started = spawn_background_run(state, thread_id, prompt);
    Json(json!({ "started": started })).into_response()
}

#[derive(Deserialize)]
struct TimerCreateReq {
    #[serde(default = "default_timer_kind")]
    kind: String,
    #[serde(default)]
    duration_secs: u64,
    #[serde(default)]
    interval_secs: u64,
    #[serde(default)]
    max_runs: u32,
    #[serde(default)]
    gate_cmd: String,
    prompt: String,
    #[serde(default)]
    label: String,
}

fn default_timer_kind() -> String {
    "once".into()
}

async fn h_list_timers(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let timers = state.store.list_armed_timers(Some(&thread_id));
    Json(json!({ "timers": timers })).into_response()
}

async fn h_create_timer(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<TimerCreateReq>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let prompt = req.prompt.trim().to_string();
    if prompt.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "Timer prompt cannot be empty");
    }
    let kind = match req.kind.trim().to_lowercase().as_str() {
        "watch" => "watch".to_string(),
        "every" => "every".to_string(),
        _ => "once".to_string(),
    };
    if kind == "watch" && req.gate_cmd.trim().is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "Watch timer requires gate_cmd");
    }
    if state.store.list_armed_timers(Some(&thread_id)).len() >= 10 {
        return err_resp(StatusCode::BAD_REQUEST, "Max 10 active timers per thread");
    }

    let now = now_ms();
    let (dur_secs, int_secs, max_runs) = match kind.as_str() {
        "watch" => (
            req.duration_secs.clamp(15, 86400),
            if req.interval_secs == 0 { 30 } else { req.interval_secs.clamp(5, 3600) },
            1,
        ),
        "every" => {
            let iv = if req.interval_secs > 0 { req.interval_secs } else { req.duration_secs };
            let iv = iv.clamp(30, 86400);
            (iv, iv, if req.max_runs == 0 { 8 } else { req.max_runs.clamp(1, 50) })
        }
        _ => (req.duration_secs.clamp(5, 604800), 0, 1),
    };

    let label = if !req.label.trim().is_empty() {
        req.label.trim().chars().take(64).collect()
    } else if kind == "watch" {
        format!("Watching condition ({} max)", format_duration_short(dur_secs))
    } else if kind == "every" {
        format!("Every {}", format_duration_short(int_secs))
    } else {
        format!("{} timer", format_duration_short(dur_secs))
    };

    let timer = ThreadTimer {
        id: format!("tmr-{}", random_hex(4)),
        thread_id: thread_id.clone(),
        kind,
        prompt,
        label,
        duration_secs: dur_secs,
        interval_secs: int_secs,
        max_runs,
        runs: 0,
        gate_cmd: req.gate_cmd.trim().to_string(),
        status: "armed".into(),
        created_at_ms: now,
        wake_at_ms: now + (dur_secs as i64) * 1000,
        next_check_at_ms: if int_secs > 0 { now + (int_secs as i64) * 1000 } else { 0 },
        last_check_at_ms: 0,
        last_check_exit: None,
        last_check_output: String::new(),
        last_dispatched_at_ms: 0,
    };
    let saved = state.store.save_timer(&timer);
    state.broadcast(json!({ "type": "timers_changed", "thread_id": thread_id, "timer_id": saved.id }));
    state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    Json(saved).into_response()
}

async fn h_cancel_timer(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, timer_id)): AxPath<(String, String)>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let cancelled = state.store.cancel_timer(&thread_id, &timer_id);
    if cancelled == 0 && timer_id != "all" {
        return err_resp(StatusCode::NOT_FOUND, "Armed timer not found");
    }
    state.broadcast(json!({ "type": "timers_changed", "thread_id": thread_id }));
    state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    Json(json!({ "ok": true, "cancelled": cancelled })).into_response()
}

async fn h_wake_timer(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, timer_id)): AxPath<(String, String)>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let Some(timer) = state.store.get_timer(&timer_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Timer not found");
    };
    if timer.thread_id != thread_id || timer.status != "armed" {
        return err_resp(StatusCode::BAD_REQUEST, "Timer is not armed on this thread");
    }
    dispatch_timer_wakeup(state, timer, "manual wake");
    Json(json!({ "ok": true, "woken": true })).into_response()
}

async fn h_abort_thread(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Json<Value> {
    let had_active = {
        let map = state.active_runs.lock().unwrap();
        if let Some(ctrl) = map.get(&thread_id) {
            ctrl.abort_flag.store(true, Ordering::Relaxed);
            // Queued messages stay, but none of them starts on its own after Stop
            state.followups.lock().unwrap().entry(thread_id.clone()).or_default().extend(ctrl.pop_after_stop());
            true
        } else {
            false
        }
    };
    if !had_active {
        if let Some(mut t) = state.store.get_thread(&thread_id) {
            if t.get("status").and_then(|v| v.as_str()) == Some("running") {
                t["status"] = Value::String("aborted".into());
                state.store.save_thread(t);
            }
        }
    }
    state.broadcast(json!({ "type": "aborted", "thread_id": thread_id }));
    Json(json!({ "ok": true }))
}

#[derive(Deserialize)]
struct ForkReq {
    turn: u64,
}

async fn h_fork_thread(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ForkReq>,
) -> Response {
    let Some(mut src) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let src_sess = state.store.session_dir_for(&thread_id);
    let read_arr = |name: &str| match safe_read_json_inside(&src_sess, &src_sess.join(name), json!([])) {
        Value::Array(a) => a,
        _ => Vec::new(),
    };
    let history = read_arr("ui_history.json");
    let max_history_turn = history
        .iter()
        .filter(|h| h.get("kind").and_then(|v| v.as_str()) == Some("turn"))
        .filter_map(|h| h.get("turn").and_then(|v| v.as_u64()))
        .max()
        .unwrap_or(0);
    let max_turn = max_history_turn.max(src.get("turns").and_then(|v| v.as_u64()).unwrap_or(0));
    if req.turn == 0 || req.turn > max_turn {
        return err_resp(
            StatusCode::BAD_REQUEST,
            if max_turn == 0 {
                "Thread has no completed turns to fork from.".into()
            } else {
                format!("Invalid fork turn {} (must be between 1 and {})", req.turn, max_turn)
            },
        );
    }

    let new_id = format!("thr-{}", random_hex(4));
    let now = utc_now_iso();
    let old_title = src.get("title").and_then(|v| v.as_str()).unwrap_or("Thread").to_string();
    src["id"] = Value::String(new_id.clone());
    src["title"] = Value::String(format!("{old_title} (fork T{})", req.turn));
    src["status"] = Value::String("idle".into());
    src["parent_thread_id"] = Value::String(thread_id.clone());
    src["forked_from_turn"] = json!(req.turn);
    src["created_at"] = Value::String(now.clone());
    src["updated_at"] = Value::String(now);

    let dst_sess = state.store.session_dir_for(&new_id);
    let full_len = history.len();
    let (contents, history) = truncate_for_fork(read_arr("transcript.json"), history, req.turn);
    if history.len() == full_len {
        write_plan_steps(&dst_sess, &read_plan_steps(&src_sess));
    } else {
        // The checklist and context size describe turns this fork does not have
        src["turns"] = json!(req.turn);
        src["ctx_tokens"] = json!(0);
    }
    let contents = Value::Array(contents);
    let _ = atomic_write_json_inside(&dst_sess, &dst_sess.join("transcript.json"), &contents);
    let _ = atomic_write_json_inside(&dst_sess, &dst_sess.join("transcript.last_good.json"), &contents);
    let _ = atomic_write_json_inside(&dst_sess, &dst_sess.join("ui_history.json"), &Value::Array(history));
    let saved = state.store.save_thread(src);
    state.broadcast(json!({ "type": "threads_changed" }));
    Json(state.enrich_thread(saved)).into_response()
}

async fn h_clear_steps(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let sess = state.store.session_dir_for(&thread_id);
    write_plan_steps(&sess, &[]);
    state.broadcast(json!({ "type": "steps_updated", "thread_id": thread_id, "steps": [] }));
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct ApproveQuery {
    /// Also allow this MCP tool for the rest of the chat
    #[serde(default)]
    always: bool,
}

async fn h_approve_host_command(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, approval_id)): AxPath<(String, String)>,
    Query(query): Query<ApproveQuery>,
) -> Response {
    let Some(mut t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    if let Some(holder) = ofch_core::sessions::inspect_external_turn_lock(&state.store.data_dir, &thread_id) {
        let who = if holder.client == "cli" { "the OFCH CLI" } else { &holder.client };
        return err_resp(
            StatusCode::CONFLICT,
            format!("This session is currently running in {who}. Wait for the turn to finish before sending a message."),
        );
    }
    let sess = state.store.session_dir_for(&thread_id);
    let Some(approval) = read_pending_host_approval(&state.store.data_dir, &thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "No pending host approval on this thread");
    };
    let expected_id = approval.get("id").and_then(|v| v.as_str()).unwrap_or("");
    if expected_id != approval_id {
        return err_resp(StatusCode::CONFLICT, "Approval ID mismatch or already consumed");
    }
    let command = approval
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // Strictly single-use: only the request that removes the approval may run it
    if !clear_pending_host_approval(&state.store.data_dir, &thread_id) {
        return err_resp(StatusCode::CONFLICT, "Approval ID mismatch or already consumed");
    }

    let ws_dir = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    let (readonly_folders, _) = state.store.resolve_thread_folders(&t);
    let logs_dir = ensure_session_subdir(&sess, "logs").unwrap_or_else(|_| sess.join("logs"));
    let data_dir = state.store.data_dir.clone();
    let artifacts_dir = artifacts_dir_for(&sess);
    let mut extra_env = HashMap::new();
    extra_env.insert("ONEAI_ARTIFACTS_DIR".into(), artifacts_dir.to_string_lossy().to_string());
    extra_env.insert("ONEAI_DAEMON_URL".into(), state.daemon_url.clone());
    extra_env.insert("ONEAI_THREAD_ID".into(), thread_id.clone());

    // The thread is busy while the command runs, so that Stop can end it
    let new_ctrl = new_run_control(&state, &thread_id);
    let (ctrl, claimed) = {
        let mut active = state.active_runs.lock().unwrap();
        match active.get(&thread_id) {
            Some(running) => {
                running.approved_started(command.clone());
                (running.clone(), false)
            }
            None => {
                active.insert(thread_id.clone(), new_ctrl.clone());
                (new_ctrl, true)
            }
        }
    };
    if claimed {
        t["status"] = json!("running");
        state.store.save_thread(t);
    }
    state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    show_approved_command(&state, &thread_id, &command);

    // Its own task, because the agent needs the result even when nobody waits for this answer any more
    let cmd_clone = command.clone();
    let tid_for_mcp = thread_id.clone();
    let mut task = tokio::spawn(async move {
        let is_mcp = approval["kind"] == "mcp";
        let (cmd, stop) = (cmd_clone.clone(), ctrl.abort_flag.clone());
        let mcp_apps_for_approval = state.mcp_apps.clone();
        let (rc, out_str, truncated) = tokio::task::spawn_blocking(move || {
            if is_mcp {
                let (rc, out) = crate::mcp::run_approved(
                    &approval,
                    query.always,
                    &tid_for_mcp,
                    &sess,
                    &data_dir,
                    &readonly_folders,
                    &stop,
                    &mcp_apps_for_approval,
                );
                return (rc, out, false);
            }
            exec_bash_host_approved(&cmd, &ws_dir, &logs_dir, &data_dir, &extra_env, HOST_COMMAND_MAX_SECS, &stop)
        })
        .await
        .unwrap_or((1, "[host approval task panic]".into(), false));

        let resume_prompt = if is_mcp {
            format!("[User approved one-shot MCP call. It has already run, do not repeat it]\nCall: `{cmd_clone}`\nExit code: {rc}\nAnswer:\n{out_str}\n\nContinue with the user's request.")
        } else {
            format!("[User approved one-shot host command execution]\nCommand: `{cmd_clone}`\nExit code: {rc}\nOutput:\n{out_str}\n\nContinue with the user's request based on this live host output.")
        };
        if claimed {
            // After Stop this only saves the result, and the model is not asked
            spawn_claimed_run(state, thread_id, resume_prompt, ctrl);
        } else {
            if ctrl.abort_flag.load(Ordering::Relaxed) {
                state.followups.lock().unwrap().entry(thread_id).or_default().push_back(resume_prompt);
            } else {
                spawn_background_run(state, thread_id, resume_prompt);
            }
            ctrl.approved_ended();
        }
        (rc, out_str, truncated)
    });

    // The window does not wait up to an hour for this answer
    match tokio::time::timeout(Duration::from_secs(30), &mut task).await {
        Ok(res) => {
            let (rc, out_str, truncated) = res.unwrap_or((1, "[host approval task panic]".into(), false));
            Json(json!({
                "ok": rc == 0,
                "exit_code": rc,
                "output": out_str,
                "truncated": truncated,
                "command": command,
                "resumed": true,
            }))
            .into_response()
        }
        Err(_) => Json(json!({ "ok": true, "running": true, "command": command })).into_response(),
    }
}

async fn h_deny_host_command(
    State(state): State<Arc<AppState>>,
    AxPath((thread_id, approval_id)): AxPath<(String, String)>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    if let Some(approval) = read_pending_host_approval(&state.store.data_dir, &thread_id) {
        if approval.get("id").and_then(|v| v.as_str()) == Some(approval_id.as_str()) {
            clear_pending_host_approval(&state.store.data_dir, &thread_id);
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
        }
    }
    Json(json!({ "ok": true })).into_response()
}

async fn h_thread_diff(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    let Some(t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let ws = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    let base_sha = t.get("base_sha").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let wrap = state.git_wrap();
    let data_dir = state.store.data_dir.clone();
    let payload = tokio::task::spawn_blocking(move || get_workspace_diff(&ws, &base_sha, &wrap, &data_dir))
        .await
        .unwrap_or_else(|_| crate::models::DiffPayload {
            is_git: false,
            branch: String::new(),
            head_sha: String::new(),
            files: vec![],
            total_add: 0,
            total_del: 0,
        });
    Json(payload).into_response()
}

#[derive(Deserialize)]
struct CommitReq {
    message: String,
}

async fn h_thread_commit(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<CommitReq>,
) -> Response {
    let Some(t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let ws = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    match tokio::task::spawn_blocking(move || commit_all(&ws, &req.message)).await.unwrap() {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct PrReq {
    title: String,
    #[serde(default = "default_true")]
    draft: bool,
}

fn default_true() -> bool {
    true
}

async fn h_thread_pr(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<PrReq>,
) -> Response {
    let Some(mut t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    if let Some(holder) = ofch_core::sessions::inspect_external_turn_lock(&state.store.data_dir, &thread_id) {
        let who = if holder.client == "cli" { "the OFCH CLI" } else { &holder.client };
        return err_resp(
            StatusCode::CONFLICT,
            format!("This session is currently running in {who}. Wait for the turn to finish before sending a message."),
        );
    }
    let ws = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    match tokio::task::spawn_blocking(move || push_and_open_pr(&ws, &req.title, req.draft)).await.unwrap() {
        Ok(res) => {
            t["pr_url"] = res["pr_url"].clone();
            state.store.save_thread(t);
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(res).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_get_transcript(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        state.store.get_thread(&thread_id)?;
        Some(summarize_transcript(&state.store.session_dir_for(&thread_id)))
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(entries) => Json(json!({ "entries": entries })).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "Thread not found"),
    }
}

#[derive(Deserialize)]
struct PruneReq {
    index: usize,
}

async fn h_prune_transcript(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<PruneReq>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    match prune_transcript_entry(&state.store.session_dir_for(&thread_id), req.index) {
        Ok(v) => Json(v).into_response(),
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_rollback_transcript(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    Json(json!({ "entries": rollback_transcript(&state.store.session_dir_for(&thread_id)) })).into_response()
}

#[derive(Deserialize, Default)]
struct SkillsQuery {
    #[serde(default, deserialize_with = "de_query_bool")]
    refresh: bool,
}

async fn h_thread_skills(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<SkillsQuery>,
) -> Response {
    let force_refresh = q.refresh;
    let res = tokio::task::spawn_blocking(move || {
        let t = state.store.get_thread(&thread_id)?;
        let loaded: HashSet<String> = t
            .get("skills_loaded")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        let ws = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
        let items: Vec<Value> = state
            .discover_skills_cached(&ws, force_refresh)
            .into_iter()
            .map(|s| {
                let is_loaded = loaded.contains(&s.name);
                json!({
                    "name": s.name,
                    "description": s.description,
                    "path": s.path,
                    "source": s.source,
                    "scope": s.scope,
                    "user_invocable": s.user_invocable,
                    "user_invocation_only": s.user_invocation_only,
                    "loaded": is_loaded,
                })
            })
            .collect();
        Some(items)
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(items) => Json(Value::Array(items)).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "Thread not found"),
    }
}

#[derive(Deserialize)]
struct TerminalQuery {
    #[serde(default = "default_shell_tab")]
    tab: String,
}

fn default_shell_tab() -> String {
    "shell".into()
}

async fn h_thread_terminal(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<TerminalQuery>,
) -> Response {
    let tab = q.tab;
    let res = tokio::task::spawn_blocking(move || {
        let t = state.store.get_thread(&thread_id)?;
        let sess = state.store.session_dir_for(&thread_id);
        let sess_is_symlink = fs::symlink_metadata(&sess)
            .map(|m| m.file_type().is_symlink())
            .unwrap_or(true);
        let sess_root = if sess_is_symlink {
            sess.clone()
        } else {
            fs::canonicalize(&sess).unwrap_or_else(|_| sess.clone())
        };
        let read_sess_file = |name: &str| -> Option<String> {
            if sess_is_symlink {
                return None;
            }
            let p = sess.join(name);
            if fs::symlink_metadata(&p).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
                return None;
            }
            let mut f = open_inside(&sess_root, &p, fs::OpenOptions::new().read(true)).ok()?;
            let mut buf = String::new();
            f.read_to_string(&mut buf).ok()?;
            Some(buf)
        };
        let text = match tab.as_str() {
            "shell" => {
                if let Some(s) = read_sess_file("shell.log") {
                    s.chars().rev().take(24000).collect::<String>().chars().rev().collect()
                } else {
                    format!(
                        "# Local shell in {}\n# Click ▶ Run on any code block or type a command below.",
                        t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or(".")
                    )
                }
            }
            "logs" => {
                let ldir = sess.join("logs");
                let ldir_safe = !sess_is_symlink
                    && fs::symlink_metadata(&ldir)
                        .map(|m| !m.file_type().is_symlink() && m.is_dir())
                        .unwrap_or(false);
                let mut names: Vec<String> = if ldir_safe {
                    fs::read_dir(&ldir)
                        .map(|rd| rd.flatten().filter_map(|e| e.file_name().into_string().ok()).collect())
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                names.sort();
                if names.is_empty() {
                    "session/logs/\n  (empty)".into()
                } else {
                    format!("session/logs/\n{}", names.into_iter().map(|n| format!("  {n}")).collect::<Vec<_>>().join("\n"))
                }
            }
            "events" => read_sess_file("events.jsonl")
                .map(|s| s.chars().rev().take(12000).collect::<String>().chars().rev().collect())
                .unwrap_or_else(|| "(no events yet)".into()),
            _ => {
                let mut lines = Vec::new();
                let parsed_hist = read_sess_file("ui_history.json")
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .unwrap_or_else(|| json!([]));
                if let Value::Array(hist) = parsed_hist {
                    for item in hist {
                        if item.get("kind").and_then(|v| v.as_str()) == Some("turn") {
                            if let Some(tools) = item.get("tools").and_then(|v| v.as_array()) {
                                for tool in tools {
                                    lines.push(format!("$ {}", tool.get("cmd").and_then(|v| v.as_str()).unwrap_or("")));
                                    if let Some(out) = tool.get("output").and_then(|v| v.as_str()) {
                                        if !out.is_empty() {
                                            lines.push(out.chars().take(1200).collect());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                if lines.is_empty() {
                    "$ # Waiting for first bash command…".into()
                } else {
                    lines.join("\n")
                }
            }
        };
        Some(text)
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(text) => Json(json!({ "text": text })).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "Thread not found"),
    }
}

#[derive(Deserialize)]
struct TerminalRunReq {
    command: String,
}

async fn h_run_terminal(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<TerminalRunReq>,
) -> Response {
    let Some(t) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let ws = PathBuf::from(t.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("."));
    let sess = state.store.session_dir_for(&thread_id);
    match tokio::task::spawn_blocking(move || run_local_shell(&ws, &sess, &req.command)).await.unwrap() {
        Ok(v) => {
            state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
            Json(v).into_response()
        }
        Err(e) => err_resp(StatusCode::BAD_REQUEST, e),
    }
}

async fn h_clear_pending_shell(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let sess = state.store.session_dir_for(&thread_id);
    clear_pending_shell_events(&sess);
    state.broadcast(json!({ "type": "thread_updated", "thread_id": thread_id }));
    Json(json!({ "ok": true })).into_response()
}

async fn h_list_artifacts(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        state.store.get_thread(&thread_id)?;
        let (items, _) = sync_artifacts(&state.store.session_dir_for(&thread_id));
        Some(items)
    })
    .await
    .ok()
    .flatten();
    match res {
        Some(items) => Json(json!({ "artifacts": items })).into_response(),
        None => err_resp(StatusCode::NOT_FOUND, "Thread not found"),
    }
}

#[derive(Deserialize)]
struct ArtifactQuery {
    name: String,
    v: Option<u64>,
}

async fn h_get_artifact(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<ArtifactQuery>,
) -> Response {
    let res = tokio::task::spawn_blocking(move || {
        if state.store.get_thread(&thread_id).is_none() {
            return Err((StatusCode::NOT_FOUND, "Thread not found".to_string()));
        }
        read_artifact(&state.store.session_dir_for(&thread_id), &q.name, q.v)
            .map_err(|e| (StatusCode::NOT_FOUND, e))
    })
    .await
    .unwrap_or_else(|e| Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())));
    match res {
        Ok(v) => Json(v).into_response(),
        Err((status, msg)) => err_resp(status, msg),
    }
}

async fn h_artifact_preview_url(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Json(req): Json<ArtifactQuery>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    if let Err(e) = read_artifact(&state.store.session_dir_for(&thread_id), &req.name, req.v) {
        return err_resp(StatusCode::NOT_FOUND, e);
    }
    let atok = state.artifact_token_for(&thread_id, &req.name);
    let mut qs = format!(
        "name={}&artifact_token={}",
        urlencode_query_component(&req.name),
        urlencode_query_component(&atok)
    );
    if let Some(v) = req.v {
        qs.push_str(&format!("&v={v}"));
    }
    let url = format!(
        "{}/api/threads/{}/artifacts/raw?{}",
        state.daemon_url.trim_end_matches('/'),
        urlencode_query_component(&thread_id),
        qs
    );
    Json(json!({ "url": url })).into_response()
}

async fn h_get_artifact_raw(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<ArtifactQuery>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    let item = match read_artifact(&state.store.session_dir_for(&thread_id), &q.name, q.v) {
        Ok(v) => v,
        Err(e) => return err_resp(StatusCode::NOT_FOUND, e),
    };
    const STATIC_CSP: &str = "default-src 'none'; img-src 'self' data: blob:; style-src 'unsafe-inline'; frame-ancestors 'none'";
    // Opaque null origin (`sandbox allow-scripts` WITHOUT `allow-same-origin`) + `connect-src 'none'`
    // so untrusted agent-generated HTML/SVG previews can never talk to 127.0.0.1 or exfiltrate data.
    const SANDBOX_HTML_CSP: &str = "sandbox allow-scripts; default-src 'none'; script-src 'unsafe-inline' 'unsafe-eval'; style-src 'unsafe-inline' data:; img-src data: blob:; font-src data:; connect-src 'none'; form-action 'none'; frame-ancestors 'none'";

    let durl = item.get("data_url").and_then(|v| v.as_str()).unwrap_or("");
    if !durl.is_empty() {
        if let Some((hdr, b64)) = durl.split_once(',') {
            let mime = hdr
                .split(';')
                .next()
                .unwrap_or("application/octet-stream")
                .trim_start_matches("data:");
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) {
                return (
                    [
                        (header::CONTENT_TYPE, mime.to_string()),
                        (header::CONTENT_SECURITY_POLICY, STATIC_CSP.to_string()),
                        (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                        (header::REFERRER_POLICY, "no-referrer".to_string()),
                    ],
                    bytes,
                )
                    .into_response();
            }
        }
    }
    let kind = item.get("kind").and_then(|v| v.as_str()).unwrap_or("code");
    let (mime, csp) = match kind {
        "html" => ("text/html; charset=utf-8", SANDBOX_HTML_CSP),
        "svg" => ("image/svg+xml; charset=utf-8", SANDBOX_HTML_CSP),
        "markdown" => ("text/markdown; charset=utf-8", STATIC_CSP),
        "json" => ("application/json; charset=utf-8", STATIC_CSP),
        "csv" => ("text/csv; charset=utf-8", STATIC_CSP),
        _ => ("text/plain; charset=utf-8", STATIC_CSP),
    };
    let content = item.get("content").and_then(|v| v.as_str()).unwrap_or("").to_string();
    (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CONTENT_SECURITY_POLICY, csp.to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::REFERRER_POLICY, "no-referrer".to_string()),
        ],
        content,
    )
        .into_response()
}

async fn h_delete_artifact(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    Query(q): Query<ArtifactQuery>,
) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    if let Err(e) = delete_artifact(&state.store.session_dir_for(&thread_id), &q.name) {
        return err_resp(StatusCode::BAD_REQUEST, e);
    }
    state.broadcast(json!({ "type": "artifacts_changed", "thread_id": thread_id }));
    Json(json!({ "ok": true })).into_response()
}

async fn h_browser_status(State(state): State<Arc<AppState>>, AxPath(thread_id): AxPath<String>) -> Response {
    if state.store.get_thread(&thread_id).is_none() {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    }
    match state.browser_mgr.get(&thread_id) {
        Some(sess) => Json(sess.status_payload()).into_response(),
        None => Json(json!({
            "type": "status",
            "running": false,
            "headed": false,
            "manual_auth": false,
            "pre_auth_url": "",
            "url": "",
            "title": "",
            "viewport": { "width": 1280, "height": 840 },
            "frame": "",
            "console": [],
            "network_errors": [],
            "error_count": 0,
        }))
        .into_response(),
    }
}

#[derive(Deserialize)]
struct BrowserActionReq {
    action: String,
    #[serde(default)]
    params: Value,
}

async fn h_browser_action(
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
    auth_scope: Option<Extension<IpcAuthScope>>,
    Json(req): Json<BrowserActionReq>,
) -> Response {
    let Some(thread) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let act = req.action.trim().to_lowercase();
    let is_known_action = matches!(
        act.as_str(),
        "status"
            | "close"
            | "manual_auth"
            | "resume_auth"
            | "set_mode"
            | "open"
            | "snapshot"
            | "click"
            | "fill"
            | "type"
            | "key"
            | "press"
            | "scroll"
            | "back"
            | "forward"
            | "reload"
            | "eval"
            | "screenshot"
            | "console"
    );
    if !is_known_action {
        return err_resp(StatusCode::BAD_REQUEST, format!("Unknown browser action: {}", req.action));
    }
    let is_full_ipc = auth_scope.map(|s| s.0.full_ipc).unwrap_or(false);
    if matches!(act.as_str(), "manual_auth" | "resume_auth" | "set_mode") && !is_full_ipc {
        return err_resp(
            StatusCode::FORBIDDEN,
            format!("{act} is UI-only and requires full X-OneAI-IPC-Token authentication."),
        );
    }
    let project_id = thread.get("project_id").and_then(|v| v.as_str()).map(String::from);
    let sess = state.browser_mgr.get_or_create(
        &thread_id,
        project_id.as_deref(),
        state.store.session_dir_for(&thread_id),
    );
    if !is_full_ipc && sess.is_manual_auth() {
        return err_resp(
            StatusCode::FORBIDDEN,
            "Browser automation is paused while interactive manual_auth sign-in is active.",
        );
    }
    match sess.execute_with_scope(&req.action, &req.params, is_full_ipc).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => {
            if e.starts_with("Unknown browser action:")
                || e.starts_with("Blocked ")
                || e.starts_with("Blocked:")
                || e.starts_with("Invalid browser URL")
            {
                err_resp(StatusCode::BAD_REQUEST, e)
            } else {
                err_resp(StatusCode::INTERNAL_SERVER_ERROR, e)
            }
        }
    }
}

async fn h_browser_ws(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    AxPath(thread_id): AxPath<String>,
) -> Response {
    let Some(thread) = state.store.get_thread(&thread_id) else {
        return err_resp(StatusCode::NOT_FOUND, "Thread not found");
    };
    let project_id = thread.get("project_id").and_then(|v| v.as_str()).map(String::from);
    let sess = state.browser_mgr.get_or_create(
        &thread_id,
        project_id.as_deref(),
        state.store.session_dir_for(&thread_id),
    );
    ws.on_upgrade(move |socket| handle_browser_ws(socket, sess))
}

async fn handle_browser_ws(socket: WebSocket, sess: Arc<crate::browser::BrowserSession>) {
    let (mut sink, mut stream) = socket.split();
    let _ = sink.send(WsMsg::Text(sess.status_payload().to_string())).await;
    let mut rx = sess.subscribe_ws();
    let (ack_tx, mut ack_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    let writer = tokio::spawn(async move {
        loop {
            tokio::select! {
                Ok(msg) = rx.recv() => {
                    if sink.send(WsMsg::Text(msg.to_string())).await.is_err() {
                        break;
                    }
                }
                Some(ack) = ack_rx.recv() => {
                    if sink.send(WsMsg::Text(ack)).await.is_err() {
                        break;
                    }
                }
                else => break,
            }
        }
    });

    while let Some(Ok(msg)) = stream.next().await {
        let WsMsg::Text(text) = msg else { continue };
        let Ok(raw) = serde_json::from_str::<Value>(&text) else { continue };
        let act = raw
            .get("action")
            .or_else(|| raw.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_lowercase();
        if act.is_empty() {
            continue;
        }
        let params = if raw.get("params").map(|v| v.is_object()).unwrap_or(false) {
            raw["params"].clone()
        } else {
            raw.clone()
        };
        let ack = match sess.execute(&act, &params).await {
            Ok(res) => json!({ "type": "ack", "action": act, "ok": true, "result": res }),
            Err(e) => json!({ "type": "ack", "action": act, "ok": false, "error": e }),
        };
        let _ = ack_tx.send(ack.to_string());
    }
    writer.abort();
}

// ── Gemini Live Voice Copilot Routes ─────────────────────────────────────────

async fn h_voice_config(State(state): State<Arc<AppState>>) -> Json<Value> {
    let settings = Value::Object(state.store.get_settings(false));
    let remote = state.resolve_remote_catalog().await;
    let remote_voice = remote.as_ref().and_then(|c| c.get("voice"));
    Json(state.voice_relay.resolve_voice_config(&settings, remote_voice))
}

#[derive(Deserialize, Default)]
struct EphemeralTokenReq {
    #[serde(default)]
    api_key: Option<String>,
}

async fn h_voice_ephemeral_token(
    State(state): State<Arc<AppState>>,
    body: Option<Json<EphemeralTokenReq>>,
) -> Response {
    let override_key = body.and_then(|b| b.0.api_key);
    let settings = if override_key.as_deref().map(|s| !s.trim().is_empty()).unwrap_or(false)
        || std::env::var("GEMINI_API_KEY").map(|s| !s.trim().is_empty()).unwrap_or(false)
    {
        Value::Object(state.store.get_non_secret_settings())
    } else {
        Value::Object(state.store.get_settings(false))
    };
    match state
        .voice_relay
        .mint_ephemeral_token(&settings, override_key.as_deref())
        .await
    {
        Ok(val) => Json(val).into_response(),
        Err(msg) => err_resp(StatusCode::BAD_REQUEST, msg),
    }
}

#[derive(Deserialize, Default)]
struct VoiceWsQuery {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

async fn h_voice_ws(
    ws: WebSocketUpgrade,
    State(state): State<Arc<AppState>>,
    Query(q): Query<VoiceWsQuery>,
) -> Response {
    let mode = match q.mode.as_deref() {
        Some("api_key") => "api_key".to_string(),
        Some("vertex") => "vertex".to_string(),
        _ => "cloud".to_string(),
    };
    let settings = if mode == "vertex" {
        Value::Object(state.store.get_non_secret_settings())
    } else {
        Value::Object(state.store.get_settings(false))
    };
    let relay = state.voice_relay.clone();
    let loc = q.location;
    ws.on_upgrade(move |socket| relay.handle_voice_ws(socket, settings, mode, loc))
}

// ── One AI Cloud Proxy Routes (Hardened TLS 1.3 SPKI Pinned + HMAC Signed) ────

async fn h_cloud_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let s = state.store.get_settings(false);
    let cloud_url = CloudClient::resolve_base_url(&s);
    let has_token = !s.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim().is_empty();
    // 401 means that the session has ended. Any other error says nothing about the session
    let (org_detail, session_expired, org_error) = if has_token {
        match state.cloud.fetch_org(&s).await {
            Ok(opt) => {
                if cfg!(debug_assertions) {
                    let prov_summary = opt
                        .as_ref()
                        .and_then(|o| o.get("providers"))
                        .cloned()
                        .unwrap_or(Value::Null);
                    eprintln!(
                        "[cloud] fetch_org ok (org_id={}) providers={}",
                        s.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or(""),
                        prov_summary
                    );
                }
                (opt, false, None)
            }
            Err(e) => {
                eprintln!("[cloud] fetch_org failed (HTTP {}): {}", e.status, e.message);
                (None, e.status == 401, Some(e.message))
            }
        }
    } else {
        (None, false, None)
    };
    let signed_in = has_token && !session_expired;
    let org_lookup_failed = org_error.is_some() && !session_expired;
    let user = if signed_in {
        json!({
            "email": s.get("cloud_user_email").and_then(|v| v.as_str()).unwrap_or(""),
            "name": s.get("cloud_user_name").and_then(|v| v.as_str()).unwrap_or(""),
            "role": s.get("cloud_user_role").and_then(|v| v.as_str()).unwrap_or(""),
        })
    } else {
        Value::Null
    };
    let org_providers = ofch_core::provider::summarize_org_providers(org_detail.as_ref()).to_json();
    let org = org_detail.unwrap_or_else(|| {
        if signed_in {
            json!({
                "id": s.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or(""),
                "name": s.get("cloud_org_name").and_then(|v| v.as_str()).unwrap_or(""),
            })
        } else {
            Value::Null
        }
    });
    Json(json!({
        "signed_in": signed_in,
        "session_expired": session_expired,
        "org_lookup_failed": org_lookup_failed,
        "cloud_url": cloud_url,
        "admin_url": format!("{cloud_url}/admin"),
        "use_managed_llm": s.get("cloud_use_managed_llm").and_then(|v| v.as_bool()).unwrap_or(true),
        "user": user,
        "org": org,
        "org_providers": org_providers,
        "org_error": org_error,
    }))
}

async fn h_cloud_device_start(
    State(state): State<Arc<AppState>>,
    body: Option<Json<Value>>,
) -> Response {
    let s = state.store.get_settings(false);
    let custom_url = body
        .as_ref()
        .and_then(|b| b.get("cloud_url"))
        .and_then(|v| v.as_str())
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .filter(|u| !u.is_empty());
    let url = custom_url.clone().unwrap_or_else(|| CloudClient::resolve_base_url(&s));
    if let Err(msg) = ofch_core::validate::validate_external_http_url(&url, true) {
        return err_resp(StatusCode::BAD_REQUEST, format!("Invalid cloud_url: {msg}"));
    }
    if let Some(cu) = custom_url {
        let mut p = Map::new();
        p.insert("cloud_url".into(), Value::String(cu));
        state.store.update_settings(&p);
    }
    match state.cloud.device_start(&url).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => cloud_err(e),
    }
}

async fn h_cloud_device_poll(
    State(state): State<Arc<AppState>>,
    Json(body): Json<Value>,
) -> Response {
    let s = state.store.get_settings(false);
    let url = body
        .get("cloud_url")
        .and_then(|v| v.as_str())
        .filter(|u| !u.trim().is_empty())
        .map(|u| u.trim().trim_end_matches('/').to_string())
        .unwrap_or_else(|| CloudClient::resolve_base_url(&s));
    if let Err(msg) = ofch_core::validate::validate_external_http_url(&url, true) {
        return err_resp(StatusCode::BAD_REQUEST, format!("Invalid cloud_url: {msg}"));
    }
    let device_code = body.get("device_code").and_then(|v| v.as_str()).unwrap_or("").trim();
    if device_code.is_empty() {
        return err_resp(StatusCode::BAD_REQUEST, "device_code required");
    }
    let res = match state.cloud.device_poll(&url, device_code).await {
        Ok(v) => v,
        Err(e) => return cloud_err(e),
    };
    if res.get("status").and_then(|v| v.as_str()) == Some("approved") {
        if let Some(tok) = res.get("token").and_then(|v| v.as_str()) {
            let u = res.get("user").cloned().unwrap_or_else(|| json!({}));
            let org = res.get("org").cloned().unwrap_or_else(|| json!({}));
            let mut p = Map::new();
            p.insert("cloud_url".into(), Value::String(url));
            p.insert("cloud_token".into(), Value::String(tok.to_string()));
            if let Some(sk) = res.get("signing_key").and_then(|v| v.as_str()) {
                if !sk.trim().is_empty() {
                    p.insert("cloud_signing_key".into(), Value::String(sk.trim().to_string()));
                }
            }
            p.insert("cloud_user_email".into(), u.get("email").cloned().unwrap_or_else(|| Value::String(String::new())));
            p.insert("cloud_user_name".into(), u.get("name").cloned().unwrap_or_else(|| Value::String(String::new())));
            p.insert("cloud_user_role".into(), u.get("role").cloned().unwrap_or_else(|| Value::String("member".into())));
            p.insert("cloud_org_id".into(), org.get("id").or_else(|| u.get("org_id")).cloned().unwrap_or_else(|| Value::String(String::new())));
            p.insert("cloud_org_name".into(), org.get("name").cloned().unwrap_or_else(|| Value::String(String::new())));
            // Signing in again after a session has ended keeps the user's choice
            if s.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim().is_empty() {
                p.insert("cloud_use_managed_llm".into(), json!(true));
            }
            state.store.update_settings(&p);
            state.invalidate_models_cache();
            let fresh = state.store.get_settings(false);
            let _ = state.cloud.sync_skills(&fresh, &state.store.data_dir).await;
            state.remote.notify_change();
            state.broadcast(json!({ "type": "cloud_changed" }));
        }
    }
    Json(res).into_response()
}

async fn h_cloud_signout(State(state): State<Arc<AppState>>) -> Json<Value> {
    let cur = state.store.get_settings(false);
    state.cloud.logout(&cur).await;
    let mut p = Map::new();
    for k in [
        "cloud_token",
        "cloud_signing_key",
        "cloud_user_email",
        "cloud_user_name",
        "cloud_user_role",
        "cloud_org_id",
        "cloud_org_name",
    ] {
        p.insert(k.into(), Value::String(String::new()));
    }
    p.insert("cloud_use_managed_llm".into(), json!(false));
    state.store.update_settings(&p);
    state.invalidate_models_cache();
    let _ = fs::remove_dir_all(state.store.data_dir.join("cloud_skills"));
    state.remote.notify_change();
    state.broadcast(json!({ "type": "cloud_changed" }));
    Json(json!({ "ok": true }))
}

// ── Remote Mobile Companion Bridge Routes ─────────────────────────────────────

async fn h_remote_status(State(state): State<Arc<AppState>>) -> Json<Value> {
    let settings = state.store.get_settings(false);
    Json(state.remote.status_json(&settings))
}

async fn h_remote_pair(State(state): State<Arc<AppState>>) -> Response {
    match start_pairing(&state).await {
        Ok(v) => Json(v).into_response(),
        Err((code, msg)) => {
            let st = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
            err_resp(st, msg)
        }
    }
}

async fn h_remote_toggle(State(state): State<Arc<AppState>>, Json(body): Json<Value>) -> Response {
    let mut patch = Map::new();
    if let Some(en) = body.get("enabled").and_then(|v| v.as_bool()) {
        patch.insert("remote_enabled".into(), json!(en));
    }
    if let Some(url) = body.get("relay_url").and_then(|v| v.as_str()) {
        let trimmed = url.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            if let Err(msg) = crate::remote::validate_relay_url(trimmed) {
                return err_resp(StatusCode::BAD_REQUEST, msg);
            }
            patch.insert("remote_relay_url".into(), Value::String(trimmed.to_string()));
        }
    }
    if !patch.is_empty() {
        if let Err(msg) = state.store.try_update_settings(&patch) {
            return err_resp(StatusCode::BAD_REQUEST, msg);
        }
        state.remote.notify_change();
    }
    let settings = state.store.get_settings(false);
    Json(state.remote.status_json(&settings)).into_response()
}

async fn h_remote_devices(State(state): State<Arc<AppState>>) -> Response {
    match list_paired_devices(&state).await {
        Ok(v) => Json(v).into_response(),
        Err((code, msg)) => {
            let st = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
            err_resp(st, msg)
        }
    }
}

async fn h_remote_revoke_device(
    State(state): State<Arc<AppState>>,
    AxPath(jti): AxPath<String>,
) -> Response {
    match revoke_paired_device(&state, &jti).await {
        Ok(v) => Json(v).into_response(),
        Err((code, msg)) => {
            let st = StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_GATEWAY);
            err_resp(st, msg)
        }
    }
}

async fn h_cloud_skills_sync(State(state): State<Arc<AppState>>) -> Response {
    let s = state.store.get_settings(false);
    match state.cloud.sync_skills(&s, &state.store.data_dir).await {
        Ok(synced) => {
            if let Ok(mut cache) = state.skills_cache.lock() {
                cache.clear();
            }
            Json(json!({ "ok": true, "count": synced.len(), "skills": synced })).into_response()
        }
        Err(e) => cloud_err(e),
    }
}

async fn proxy_cloud(
    state: &Arc<AppState>,
    method: &str,
    path: &str,
    body: Option<&Value>,
    broadcast_change: bool,
) -> Response {
    let s = state.store.get_settings(false);
    let tok = s.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
    if tok.is_empty() {
        return err_resp(StatusCode::UNAUTHORIZED, "Sign in to One AI Cloud first.");
    }
    let base = CloudClient::resolve_base_url(&s);
    let signing_key = s
        .get("cloud_signing_key")
        .and_then(|v| v.as_str())
        .map(|k| k.trim())
        .filter(|k| !k.is_empty());
    match state
        .cloud
        .request_json_signed(&base, method, path, Some(tok), signing_key, body, None)
        .await
    {
        Ok(v) => {
            if broadcast_change {
                state.broadcast(json!({ "type": "cloud_changed" }));
            }
            Json(v).into_response()
        }
        Err(e) => cloud_err(e),
    }
}

async fn h_autopilot_promote(State(state): State<Arc<AppState>>, Json(mut body): Json<Value>) -> Response {
    let s = state.store.get_settings(false);
    if let Some(obj) = body.as_object_mut() {
        if obj.get("org_id").and_then(|v| v.as_str()).unwrap_or("").is_empty() {
            obj.insert("org_id".into(), s.get("cloud_org_id").cloned().unwrap_or_else(|| Value::String(String::new())));
        }
    }
    proxy_cloud(&state, "POST", "/api/v1/autopilot/promote", Some(&body), true).await
}

async fn h_autopilot_list_agents(State(state): State<Arc<AppState>>) -> Response {
    let s = state.store.get_settings(false);
    let tok = s.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim();
    if tok.is_empty() {
        return Json(json!({ "agents": [] })).into_response();
    }
    let org_id = s.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or("");
    let path = if org_id.is_empty() {
        "/api/v1/autopilot/agents".to_string()
    } else {
        format!("/api/v1/autopilot/agents?org_id={org_id}")
    };
    proxy_cloud(&state, "GET", &path, None, false).await
}

async fn h_autopilot_get_agent(State(state): State<Arc<AppState>>, AxPath(slug): AxPath<String>) -> Response {
    proxy_cloud(&state, "GET", &format!("/api/v1/autopilot/agents/{slug}"), None, false).await
}

async fn h_autopilot_patch_agent(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Json(body): Json<Value>,
) -> Response {
    proxy_cloud(&state, "PATCH", &format!("/api/v1/autopilot/agents/{slug}"), Some(&body), true).await
}

async fn h_autopilot_trigger(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    body: Option<Json<Value>>,
) -> Response {
    let payload = body.map(|b| b.0).unwrap_or_else(|| json!({ "mode": "daily", "task_note": "" }));
    proxy_cloud(&state, "POST", &format!("/api/v1/autopilot/agents/{slug}/trigger"), Some(&payload), true).await
}

async fn h_autopilot_prs(State(state): State<Arc<AppState>>, AxPath(slug): AxPath<String>) -> Response {
    proxy_cloud(&state, "GET", &format!("/api/v1/autopilot/agents/{slug}/prs"), None, false).await
}

async fn h_autopilot_pr_diff(
    State(state): State<Arc<AppState>>,
    AxPath((slug, pr_number)): AxPath<(String, u64)>,
) -> Response {
    proxy_cloud(&state, "GET", &format!("/api/v1/autopilot/agents/{slug}/prs/{pr_number}/diff"), None, false).await
}

async fn h_autopilot_pr_review(
    State(state): State<Arc<AppState>>,
    AxPath((slug, pr_number)): AxPath<(String, u64)>,
    Json(body): Json<Value>,
) -> Response {
    proxy_cloud(&state, "POST", &format!("/api/v1/autopilot/agents/{slug}/prs/{pr_number}/review"), Some(&body), false).await
}

async fn h_sse_events(
    State(state): State<Arc<AppState>>,
) -> Sse<impl futures_util::Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.sse_tx.subscribe();
    let s = stream! {
        yield Ok(Event::default().data(json!({ "type": "connected" }).to_string()));
        loop {
            match rx.recv().await {
                Ok(ev) => {
                    yield Ok(Event::default().data(ev.to_string()));
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    };
    Sse::new(s).keep_alive(KeepAlive::new().interval(Duration::from_secs(20)).text("keepalive"))
}

pub fn default_cloud_url() -> &'static str {
    DEFAULT_CLOUD_URL
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::safe_read_json;

    /// A cloud on 127.0.0.1. `reply` gets the number of the step and the request, and returns the delay in
    /// milliseconds, the HTTP status and the body. The second value collects all requests.
    async fn mock_cloud(
        reply: impl Fn(usize, &Value) -> (u64, u16, Value) + Send + Sync + 'static,
    ) -> (String, Arc<Mutex<Vec<Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, reply) = (seen.clone(), Arc::new(reply));
        let app = Router::new().route(
            "/api/v1/agent/step",
            post(move |Json(body): Json<Value>| {
                let (log, reply) = (log.clone(), reply.clone());
                async move {
                    let (delay, status, out) = {
                        let mut log = log.lock().unwrap();
                        log.push(body);
                        reply(log.len() - 1, &log[log.len() - 1])
                    };
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                    (StatusCode::from_u16(status).unwrap(), Json(out))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (url, seen)
    }

    /// An answer of the model: text, or a list of calls as `(name, args)`.
    fn model_says(text: &str, calls: &[(&str, Value)]) -> Value {
        let calls: Vec<Value> = calls.iter().map(|(name, args)| json!({ "name": name, "args": args })).collect();
        let parts: Vec<Value> = match text {
            "" => calls.iter().map(|c| json!({ "functionCall": c })).collect(),
            t => vec![json!({ "text": t })],
        };
        json!({
            "text": text,
            "tool_calls": calls,
            "raw_model_content": { "role": "model", "parts": parts },
            "cost_usd": 0.001,
            "turn_state": { "v": 1 },
        })
    }

    /// The app with one local thread, `thr-1`, signed in to `cloud_url`.
    fn app_with_thread(cloud_url: &str) -> (Arc<AppState>, PathBuf) {
        let tmp = std::env::temp_dir().join(format!("oneai-run-{}", random_hex(4)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let mut p = Map::new();
        p.insert("cloud_url".into(), json!(cloud_url));
        p.insert("cloud_token".into(), json!("test-jwt"));
        p.insert("cloud_org_id".into(), json!("org-1"));
        state.store.update_settings(&p);
        state.store.save_thread(json!({
            "id": "thr-1", "title": "T", "workspace_path": ws.to_string_lossy(), "workspace_mode": "local",
            "model": "gemini-2.5-pro", "effort": "auto", "max_cost_usd": 1.0, "status": "idle",
        }));
        (state, tmp)
    }

    async fn send(state: &Arc<AppState>, prompt: &str, mode: &str) {
        let req = serde_json::from_value(json!({ "prompt": prompt, "mode": mode })).unwrap();
        let res = h_send_message(State(state.clone()), AxPath("thr-1".into()), Json(req)).await;
        assert_eq!(res.status(), StatusCode::OK);
    }

    /// Wait until nothing runs, and return the thread as the window sees it.
    async fn when_idle(state: &Arc<AppState>) -> Value {
        for _ in 0..300 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !state.active_runs.lock().unwrap().contains_key("thr-1") {
                return state.enrich_thread(state.store.get_thread("thr-1").unwrap());
            }
        }
        panic!("the run did not end");
    }

    fn transcript(state: &Arc<AppState>) -> String {
        fs::read_to_string(state.store.session_dir_for("thr-1").join("transcript.json")).unwrap_or_default()
    }

    #[tokio::test]
    async fn test_every_call_gets_an_answer_even_when_it_was_blocked() {
        let wipe = json!({ "command": "wipe the disk" });
        let list = json!({ "command": "echo LISTED" });
        let steps = json!({ "steps": [{ "title": "Look", "status": "in_progress" }] });
        let (url, seen) = mock_cloud(move |n, _| {
            let mut out = match n {
                0 => model_says("", &[("bash", wipe.clone()), ("update_steps", steps.clone()), ("bash", list.clone())]),
                1 => model_says("", &[("bash", wipe.clone())]),
                _ => model_says("Understood.", &[]),
            };
            if n < 2 {
                // The server holds back the first call and says why
                out["tool_calls"].as_array_mut().unwrap().remove(0);
                out["safety_notice"] = json!("Too dangerous");
            }
            (0, 200, out)
        })
        .await;
        let (state, tmp) = app_with_thread(&url);
        send(&state, "clean up", "send").await;
        assert_eq!(when_idle(&state).await["status"], "done");

        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 3, "the model must hear that its only call was blocked, and go on");
        let answers = |n: usize| -> Vec<(String, i64, String)> {
            let parts = seen[n]["contents"].as_array().unwrap().last().unwrap()["parts"].as_array().unwrap().clone();
            parts
                .iter()
                .map(|p| {
                    let r = &p["functionResponse"];
                    let out = r["response"]["output"].as_str().unwrap().lines().next().unwrap().to_string();
                    (r["name"].as_str().unwrap().to_string(), r["response"]["exit_code"].as_i64().unwrap(), out)
                })
                .collect()
        };
        let blocked = ("bash".to_string(), 126, "[Not run: blocked by a safety policy. Too dangerous]".to_string());
        assert_eq!(answers(1), [blocked.clone(), ("update_steps".into(), 0, "ok".into()), ("bash".into(), 0, "LISTED".into())]);
        assert_eq!(answers(2), [blocked]);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_ended_session_counts_as_signed_out_but_an_outage_does_not() {
        let answer = Arc::new(Mutex::new(401u16));
        let code = answer.clone();
        let app = Router::new()
            .route(
                "/api/v1/orgs/:org",
                get(move || {
                    let code = StatusCode::from_u16(*code.lock().unwrap()).unwrap();
                    async move { (code, Json(json!({ "id": "org-1", "detail": "no" }))) }
                }),
            )
            .route(
                "/api/v1/auth/device/poll",
                post(|| async { Json(json!({ "status": "approved", "token": "new-jwt", "org": { "id": "org-1" } })) }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (state, tmp) = app_with_thread(&url);
        let own_key = json!({ "cloud_use_managed_llm": false }).as_object().cloned().unwrap();
        state.store.update_settings(&own_key);

        let mut seen = Vec::new();
        for http in [401, 503, 200] {
            *answer.lock().unwrap() = http;
            let Json(st) = h_cloud_status(State(state.clone())).await;
            seen.push((http, st["signed_in"] == true, st["session_expired"] == true, st["org_lookup_failed"] == true));
        }
        assert_eq!(seen, [(401, false, true, false), (503, true, false, true), (200, true, false, false)]);

        // Signing in again keeps the choice to use an own key
        h_cloud_device_poll(State(state.clone()), Json(json!({ "device_code": "d" }))).await;
        let s = state.store.get_settings(false);
        assert_eq!((&s["cloud_token"], &s["cloud_use_managed_llm"]), (&json!("new-jwt"), &json!(false)));
        let _ = fs::remove_dir_all(&tmp);
    }

    /// Git starts programs that a repository's settings name. They get the same limits as the agent's commands.
    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn test_git_calls_of_the_app_run_in_the_sandbox() {
        use std::os::unix::fs::PermissionsExt;
        let (url, _) = mock_cloud(|_, _| (0, 200, model_says("Hi.", &[]))).await;
        let (state, tmp) = app_with_thread(&url);
        let (ws, tool, notes) = (tmp.join("ws"), tmp.join("tool.sh"), tmp.join("notes"));
        // Signs a commit when asked to. Otherwise it notes whether it can read the app's settings
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in *-bsau*) cat > /dev/null; echo '-----BEGIN PGP SIGNATURE-----'\n\
             printf '\\n[GNUPG:] SIG_CREATED \\n' >&2; exit;; esac\n\
             if cat '{}' > /dev/null 2>&1; then echo open; else echo closed; fi >> '{}'\n",
            state.store.data_dir.join("settings.json").display(),
            notes.display()
        );
        fs::write(&tool, script).unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let tool = tool.to_string_lossy().to_string();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(&ws).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["config", "gpg.program", &tool]);
        fs::write(ws.join("a.txt"), "a\n").unwrap();
        git(&["add", "."]);
        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "-S", "-m", "x"]);
        git(&["config", "log.showSignature", "true"]);
        git(&["config", "diff.external", &tool]);
        fs::write(ws.join("a.txt"), "b\n").unwrap();

        let checked = |what: &str| {
            let seen = fs::read_to_string(&notes).unwrap_or_default();
            let _ = fs::remove_file(&notes);
            assert!(seen.contains("closed") && !seen.contains("open"), "{what}: {seen:?}");
        };
        let add = json!({ "path": ws.to_string_lossy() });
        h_add_project(State(state.clone()), Json(serde_json::from_value(add).unwrap())).await;
        checked("adding a project");
        let new = json!({ "project_id": state.store.list_projects()[0]["id"], "workspace_mode": "local" });
        h_create_thread(State(state.clone()), Json(serde_json::from_value(new).unwrap())).await;
        checked("a new thread");
        h_thread_diff(State(state.clone()), AxPath("thr-1".into())).await;
        checked("the diff");
        send(&state, "hi", "send").await;
        when_idle(&state).await;
        checked("the start of a run");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_session_files_are_not_reached_through_links() {
        use std::os::unix::fs::symlink;
        let (url, _) = mock_cloud(|_, _| (0, 200, model_says("Hi.", &[]))).await;
        let (state, tmp) = app_with_thread(&url);
        let sess = state.store.session_dir_for("thr-1");
        let other = tmp.join("other.txt");
        fs::write(&other, "OTHER").unwrap();
        let link = |name: &str| {
            let _ = fs::remove_file(sess.join(name));
            symlink(&other, sess.join(name)).unwrap();
        };

        for name in ["events.jsonl", "folders_sig.txt", "shell.log"] {
            link(name);
        }
        send(&state, "hi", "send").await;
        assert_eq!(when_idle(&state).await["status"], "done");
        run_local_shell(&tmp.join("ws"), &sess, "echo hi").unwrap();
        assert_eq!(fs::read_to_string(&other).unwrap(), "OTHER");

        // Copies that the app makes stay free of it too
        link("transcript.last_good.json");
        rollback_transcript(&sess);
        link("plan_steps.json");
        h_fork_thread(State(state.clone()), AxPath("thr-1".into()), Json(ForkReq { turn: 1 })).await;
        for t in state.store.list_threads() {
            for name in ["transcript.json", "plan_steps.json"] {
                let file = state.store.session_dir_for(t["id"].as_str().unwrap()).join(name);
                let own = !file.is_symlink() && file.exists();
                assert!(!own || fs::read_to_string(&file).unwrap() != "OTHER", "{}", file.display());
            }
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    /// Wait until the cloud has been asked `n` times.
    async fn when_asked(seen: &Mutex<Vec<Value>>, n: usize) {
        for _ in 0..200 {
            if seen.lock().unwrap().len() >= n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the cloud was not asked {n} times");
    }

    fn prompts(seen: &Mutex<Vec<Value>>) -> Vec<String> {
        seen.lock().unwrap().iter().map(|r| r["prompt"].as_str().unwrap().to_string()).collect()
    }

    #[tokio::test]
    async fn test_stop_cancels_the_step_and_keeps_every_message() {
        // Answers to "slow ..." take far longer than this test waits
        let slow = |p: &Value| if p["prompt"].as_str().unwrap().starts_with("slow") { 20_000 } else { 0 };
        let (url, seen) = mock_cloud(move |_, p| (slow(p), 200, model_says("Done.", &[]))).await;
        let (state, tmp) = app_with_thread(&url);
        let stop = || async { drop(h_abort_thread(State(state.clone()), AxPath("thr-1".into())).await) };

        send(&state, "slow start", "send").await;
        when_asked(&seen, 1).await;
        send(&state, "a steer", "steer").await;
        send(&state, "a follow-up", "queue").await;
        let t = Instant::now();
        stop().await;
        let thread = when_idle(&state).await;
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
        // Nothing starts on its own, and both messages are still there
        assert_eq!(thread["status"], "aborted");
        assert_eq!(thread["queued_prompts"], json!(["a steer", "a follow-up"]));
        assert_eq!(prompts(&seen), ["slow start"]);
        send(&state, "next", "send").await;
        assert_eq!(when_idle(&state).await["queued_prompts"], json!([]));
        assert_eq!(prompts(&seen)[1..], ["next", "a steer", "a follow-up"]);

        // A message that comes after Stop, while the run is still ending, starts a new run
        send(&state, "slow again", "send").await;
        when_asked(&seen, 5).await;
        send(&state, "before", "queue").await;
        stop().await;
        send(&state, "after", "steer").await;
        assert_eq!(when_idle(&state).await["queued_prompts"], json!([]));
        assert_eq!(prompts(&seen)[5..], ["after", "before"]);

        // Unless Stop is pressed once more
        send(&state, "slow end", "send").await;
        when_asked(&seen, 8).await;
        stop().await;
        send(&state, "too late", "send").await;
        stop().await;
        assert_eq!(when_idle(&state).await["queued_prompts"], json!(["too late"]));
        assert_eq!(prompts(&seen).len(), 8);
        h_send_queued_message(State(state.clone()), AxPath(("thr-1".into(), 0))).await;
        assert_eq!(when_idle(&state).await["queued_prompts"], json!([]));
        assert_eq!(prompts(&seen)[8..], ["too late"]);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_a_steer_is_never_lost() {
        let (url, seen) = mock_cloud(|n, _| match n {
            0 => (1000, 200, model_says("Done.", &[])),
            2 => (1000, 200, model_says("", &[("bash", json!({ "command": "echo hi" }))])),
            3 => (0, 500, json!({ "detail": "out of order" })),
            _ => (0, 200, model_says("Done.", &[])),
        })
        .await;
        let (state, tmp) = app_with_thread(&url);

        // Sent while the model writes its last answer: it becomes the next message
        send(&state, "one", "send").await;
        when_asked(&seen, 1).await;
        send(&state, "two", "steer").await;
        assert_eq!(when_idle(&state).await["status"], "done");
        assert_eq!(prompts(&seen), ["one", "two"]);

        // Read by the run just before a step that fails: it is in the saved history
        send(&state, "three", "send").await;
        when_asked(&seen, 3).await;
        send(&state, "four", "steer").await;
        assert_eq!(when_idle(&state).await["status"], "error_500");
        assert!(transcript(&state).contains("four"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_a_run_that_stops_early_says_so_and_holds_the_queue() {
        let (url, seen) = mock_cloud(|_, p| {
            let out = match p["prompt"].as_str().unwrap() {
                "endless" => model_says("", &[("update_steps", json!({ "steps": [] }))]),
                "silent" => model_says("", &[]),
                "long" => {
                    let mut out = model_says("Half of it. The answer was cut off.", &[]);
                    out["stop_reason"] = json!("output_limit");
                    out
                }
                _ => model_says("Done.", &[]),
            };
            // Long enough for "later" to arrive before the run ends
            (if p["prompt"] == "endless" { 25 } else { 1000 }, 200, out)
        })
        .await;
        let (state, tmp) = app_with_thread(&url);
        let mut events = state.sse_tx.subscribe();
        for (prompt, status, steps) in [("endless", "step_limit", 40), ("silent", "empty_reply", 1), ("long", "incomplete_reply", 1)] {
            seen.lock().unwrap().clear();
            send(&state, prompt, "send").await;
            when_asked(&seen, 1).await;
            send(&state, "later", "queue").await;
            let thread = when_idle(&state).await;
            assert_eq!((&thread["status"], &thread["queued_prompts"]), (&json!(status), &json!(["later"])));
            assert_eq!(prompts(&seen), vec![prompt; steps]);
            // The next message gets an answer, and then the queue goes on
            send(&state, "go on", "send").await;
            assert_eq!(when_idle(&state).await["status"], "done");
            assert_eq!(prompts(&seen)[steps..], ["go on", "later"]);
        }
        let mut said = Vec::new();
        while let Ok(ev) = events.try_recv() {
            said.extend(ev["error"].as_str().map(String::from));
        }
        let early = ["Stopped after 40 steps. Continue to go on.", "The model sent an empty answer.", "The answer is not complete."];
        assert_eq!(said, early);
        // Providers refuse an empty message in the history
        let saved: Vec<Value> = serde_json::from_str(&transcript(&state)).unwrap();
        assert!(saved.iter().all(|e| e["parts"].as_array().is_some_and(|p| !p.is_empty())));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_daily_cap_keeps_the_message_for_later() {
        let (url, seen) = mock_cloud(|_, _| (0, 200, model_says("Done.", &[]))).await;
        let (state, tmp) = app_with_thread(&url);
        let cap = |usd: f64| state.store.update_settings(json!({ "cost_caps_enabled": true, "daily_cost_cap_usd": usd }).as_object().unwrap());
        cap(0.5);
        state.store.record_spend(0.5);

        send(&state, "fix the login", "send").await;
        assert_eq!(when_idle(&state).await["status"], "daily_cap");
        // The same when a timer takes the waiting messages along
        let timer = json!({ "duration_secs": 600, "prompt": "look again" });
        h_create_timer(State(state.clone()), AxPath("thr-1".into()), Json(serde_json::from_value(timer).unwrap())).await;
        send(&state, "and the logout", "queue").await;
        let id = state.store.list_armed_timers(Some("thr-1"))[0].id.clone();
        h_wake_timer(State(state.clone()), AxPath(("thr-1".into(), id))).await;
        when_idle(&state).await;
        assert_eq!(prompts(&seen).len(), 0);

        cap(5.0);
        send(&state, "Continue", "send").await;
        assert_eq!(when_idle(&state).await["status"], "done");
        let asked = seen.lock().unwrap()[0]["contents"].to_string();
        assert!(asked.contains("fix the login") && asked.contains("and the logout"), "{asked}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_stop_ends_an_approved_command() {
        let (url, seen) = mock_cloud(|_, _| (300, 200, model_says("Done.", &[]))).await;
        let (state, tmp) = app_with_thread(&url);
        let ws = tmp.join("ws");
        let approve = |command: &str| {
            let approval = json!({ "id": "apr-1", "command": command });
            crate::executor::write_pending_host_approval(&state.store.data_dir, "thr-1", &approval);
            let path = AxPath(("thr-1".to_string(), "apr-1".to_string()));
            tokio::spawn(h_approve_host_command(State(state.clone()), path, Query(ApproveQuery { always: false })))
        };
        let busy = || state.active_runs.lock().unwrap().contains_key("thr-1");
        let started = || async {
            for _ in 0..500 {
                if fs::remove_file(ws.join("started")).is_ok() {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("the command did not start");
        };
        let long = "trap 'echo cleaned up; exit 0' TERM; touch started; while :; do sleep 0.1; done";

        // The thread is busy, so the Stop button is there. The command may clean up, and the model is not asked
        approve(long);
        started().await;
        assert!(busy());
        let _ = h_abort_thread(State(state.clone()), AxPath("thr-1".into())).await;
        assert_eq!(when_idle(&state).await["status"], "aborted");
        assert!(transcript(&state).contains("cleaned up") && prompts(&seen).is_empty());

        // Approved while the model still writes: the thread stays busy after that run, and then gets the result
        send(&state, "one", "send").await;
        when_asked(&seen, 1).await;
        approve("touch started; sleep 3; echo RESULT");
        started().await;
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(busy());
        assert_eq!(when_idle(&state).await["status"], "done");
        assert!(prompts(&seen).len() == 2 && prompts(&seen)[1].contains("RESULT"), "{:?}", prompts(&seen));

        // The same, but Stop is pressed: the result waits in the queue
        send(&state, "two", "send").await;
        when_asked(&seen, 3).await;
        approve(long);
        started().await;
        let _ = h_abort_thread(State(state.clone()), AxPath("thr-1".into())).await;
        let queued = when_idle(&state).await["queued_prompts"].to_string();
        assert!(queued.contains("cleaned up") && prompts(&seen).len() == 3, "{queued}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_ipc_auth_origin_and_scoped_browser_token() {
        let tmp = std::env::temp_dir().join(format!("oneai-ipc-test-{}", random_hex(4)));
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.clone()), ipc_tok.clone(), "http://127.0.0.1:0".into());
        let app = build_router(state.clone());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = crate::transport::build_standard_local_client(5);
        let base = format!("http://{addr}");

        // 1. /api/health works locally with loopback Host and blocks untrusted Host (DNS rebinding)
        let r_h = http.get(format!("{base}/api/health")).send().await.unwrap();
        assert_eq!(r_h.status().as_u16(), 200);

        let r_h_localhost = http
            .get(format!("{base}/api/health"))
            .header("host", format!("localhost:{}", addr.port()))
            .send()
            .await
            .unwrap();
        assert_eq!(r_h_localhost.status().as_u16(), 200);

        for bad_host in ["evil.example:4188", "127.0.0.1.evil.example:4188", "localhost:evil"] {
            let r_bad = http
                .get(format!("{base}/api/health"))
                .header("host", bad_host)
                .send()
                .await
                .unwrap();
            assert_eq!(r_bad.status().as_u16(), 403, "expected 403 for Host: {bad_host}");
        }

        // 2. Unauthenticated /api/settings rejected with 401
        let r_unauth = http.get(format!("{base}/api/settings")).send().await.unwrap();
        assert_eq!(r_unauth.status().as_u16(), 401);

        // 3. Evil Origin rejected with 403 even with valid token
        let r_origin = http
            .get(format!("{base}/api/settings"))
            .header("origin", "https://evil.example")
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_origin.status().as_u16(), 403);

        // 4. Valid IPC token succeeds
        let r_ok = http
            .get(format!("{base}/api/settings"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_ok.status().as_u16(), 200);

        // 5. Scoped browser token CANNOT access /api/settings or wrong thread
        let btok = state.browser_token_for("thr-demo");
        let r_b_settings = http
            .get(format!("{base}/api/settings"))
            .header("x-oneai-browser-token", &btok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_b_settings.status().as_u16(), 401);

        let r_b_wrong = http
            .post(format!("{base}/api/threads/thr-other/browser/action"))
            .header("x-oneai-browser-token", &btok)
            .json(&json!({ "action": "status" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_b_wrong.status().as_u16(), 401);

        // Correct thread returns 404 (passed auth, thread doesn't exist yet) — NOT 401
        let r_b_right = http
            .post(format!("{base}/api/threads/thr-demo/browser/action"))
            .header("x-oneai-browser-token", &btok)
            .json(&json!({ "action": "status" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_b_right.status().as_u16(), 404);

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_thin_executor_end_to_end_against_mock_cloud_step() {
        let tmp = std::env::temp_dir().join(format!("oneai-e2e-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let sess = tmp.join("sess");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&sess).unwrap();

        // Mock One AI Cloud `/api/v1/agent/step` verifying HMAC signature headers & executing 1 bash turn + final turn
        let turn_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tc = turn_counter.clone();
        let mock_app = Router::new().route(
            "/api/v1/agent/step",
            post(move |headers: axum::http::HeaderMap, Json(body): Json<Value>| {
                let tc = tc.clone();
                async move {
                    assert!(headers.get("x-oneai-signature").is_some(), "missing HMAC signature");
                    assert!(headers.get("x-oneai-timestamp").is_some(), "missing timestamp");
                    assert!(headers.get("x-oneai-nonce").is_some(), "missing nonce");
                    // Thin client NEVER sends system_prompt; DOES send opaque turn_state
                    assert!(body.get("system_prompt").is_none());
                    assert!(body.get("turn_state").is_some(), "missing opaque turn_state");
                    let n = tc.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        Json(json!({
                            "text": "Creating artifact.",
                            "thoughts": "",
                            "tool_calls": [{
                                "id": "tc-1",
                                "name": "bash",
                                "args": { "command": "printf '# Hello' > \"$ONEAI_ARTIFACTS_DIR/demo.md\" && echo OK", "summary": "Writing demo artifact" }
                            }],
                            "raw_model_content": { "role": "model", "parts": [{ "functionCall": { "name": "bash", "args": { "command": "echo OK" } } }] },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 1200,
                            "cached_tokens": 800,
                            "output_tokens": 120,
                            "cost_usd": 0.003,
                            "safety_blocked": [],
                            "safety_notice": ""
                        }))
                    } else {
                        Json(json!({
                            "text": "Done and verified.",
                            "thoughts": "",
                            "tool_calls": [],
                            "raw_model_content": { "role": "model", "parts": [{ "text": "Done and verified." }] },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 1600,
                            "cached_tokens": 1200,
                            "output_tokens": 60,
                            "cost_usd": 0.002,
                            "safety_blocked": [],
                            "safety_notice": ""
                        }))
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let mut settings = Map::new();
        settings.insert("cloud_url".into(), Value::String(format!("http://{addr}")));
        settings.insert("cloud_token".into(), Value::String("test-jwt".into()));
        settings.insert("cloud_signing_key".into(), Value::String("test-session-256-bit-key".into()));
        settings.insert("cloud_use_managed_llm".into(), json!(true));

        let cloud = CloudClient::new();
        let ctrl = Arc::new(RunControl::new("gemini-2.5-pro".into(), "auto".into()));
        let res = run_thin_turn_loop(
            &cloud,
            "Write a demo artifact",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-test",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            5,
            Arc::new(|_| {}),
        )
        .await;

        assert_eq!(res["status"], "done");
        assert_eq!(res["turns"], 2);
        assert_eq!(res["final_text"], "Done and verified.");
        let (arts, _) = sync_artifacts(&sess);
        assert_eq!(arts.len(), 1);
        assert_eq!(arts[0]["name"], "demo.md");

        mock_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_scoped_timer_token_and_zero_llm_gate_watcher() {
        let tmp = std::env::temp_dir().join(format!("oneai-timer-test-{}", random_hex(4)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.clone()), ipc_tok.clone(), "http://127.0.0.1:0".into());

        // Seed a project + thread in DeskStore
        let proj = state.store.add_project(&ws.to_string_lossy(), Some("demo")).unwrap();
        let tid = "thr-timer1".to_string();
        state.store.save_thread(json!({
            "id": tid,
            "project_id": proj["id"],
            "title": "Timer test",
            "repo_path": ws.to_string_lossy(),
            "workspace_path": ws.to_string_lossy(),
            "workspace_mode": "local",
            "branch": "main",
            "model": "gemini-2.5-pro",
            "effort": "auto",
            "max_cost_usd": 1.0,
            "status": "idle",
            "turns": 0,
            "cost_usd": 0.0,
        }));

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let http = crate::transport::build_standard_local_client(5);
        let base = format!("http://{addr}");
        let ttok = state.timer_token_for(&tid);

        // 1. Scoped timer token CANNOT access /api/settings or another thread's timers
        let r_settings = http
            .get(format!("{base}/api/settings"))
            .header("x-oneai-timer-token", &ttok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_settings.status().as_u16(), 401);

        let r_wrong_tid = http
            .get(format!("{base}/api/threads/thr-other/timers"))
            .header("x-oneai-timer-token", &ttok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_wrong_tid.status().as_u16(), 401);

        // 2. Scoped timer token CAN create a zero-LLM watch timer on its own thread
        let marker = ws.join("done.flag");
        let r_create = http
            .post(format!("{base}/api/threads/{tid}/timers"))
            .header("x-oneai-timer-token", &ttok)
            .json(&json!({
                "kind": "watch",
                "interval_secs": 5,
                "duration_secs": 120,
                "gate_cmd": "test -f done.flag && echo READY",
                "prompt": "Marker appeared, push results.",
                "label": "Wait for done.flag"
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_create.status().as_u16(), 200);
        let created: ThreadTimer = r_create.json().await.unwrap();
        assert_eq!(created.status, "armed");

        // 3. Thread status automatically becomes "waiting" and queued prompts stay held
        let thr_view = state.enrich_thread(state.store.get_thread(&tid).unwrap());
        assert_eq!(thr_view["status"], "waiting");
        assert_eq!(thr_view["timers"].as_array().unwrap().len(), 1);

        // 4. Gate check returns false (exit != 0) while marker is absent — zero LLM calls!
        let (after_miss, passed_miss) = run_gate_check_once(state.clone(), created.clone()).await.unwrap();
        assert!(!passed_miss);
        assert_ne!(after_miss.last_check_exit, Some(0));

        // 5. Create marker -> gate check returns true (exit 0) and captures redacted output!
        fs::write(&marker, "ok").unwrap();
        let (after_hit, passed_hit) = run_gate_check_once(state.clone(), after_miss).await.unwrap();
        assert!(passed_hit);
        assert_eq!(after_hit.last_check_exit, Some(0));
        assert!(after_hit.last_check_output.contains("READY"));

        // 6. Cancel via scoped timer token works cleanly
        let r_del = http
            .delete(format!("{base}/api/threads/{tid}/timers/{}", created.id))
            .header("x-oneai-timer-token", &ttok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_del.status().as_u16(), 200);
        assert!(state.store.list_armed_timers(Some(&tid)).is_empty());

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_update_steps_parallel_persistence_and_auto_complete() {
        let tmp = std::env::temp_dir().join(format!("oneai-steps-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let sess = tmp.join("sess");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&sess).unwrap();

        let turn_counter = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let tc = turn_counter.clone();
        let mock_app = Router::new().route(
            "/api/v1/agent/step",
            post(move |Json(_body): Json<Value>| {
                let tc = tc.clone();
                async move {
                    let n = tc.fetch_add(1, Ordering::SeqCst);
                    match n {
                        // Run 1, Turn 1: update_steps in parallel with bash
                        0 => Json(json!({
                            "text": "",
                            "thoughts": "",
                            "tool_calls": [
                                {
                                    "id": "tc-1",
                                    "name": "update_steps",
                                    "args": {
                                        "steps": [
                                            { "title": "Inspect codebase", "status": "done" },
                                            { "title": "Run verification", "status": "in_progress" }
                                        ]
                                    }
                                },
                                {
                                    "id": "tc-2",
                                    "name": "bash",
                                    "args": { "command": "echo PASS", "summary": "Running verification" }
                                }
                            ],
                            "raw_model_content": {
                                "role": "model",
                                "parts": [
                                    { "functionCall": { "name": "update_steps", "args": { "steps": [{ "title": "Inspect codebase", "status": "done" }, { "title": "Run verification", "status": "in_progress" }] } } },
                                    { "functionCall": { "name": "bash", "args": { "command": "echo PASS" } } }
                                ]
                            },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 900,
                            "cached_tokens": 0,
                            "output_tokens": 80,
                            "cost_usd": 0.002,
                            "safety_blocked": [],
                            "safety_notice": ""
                        })),
                        // Run 1, Turn 2: clean final reply (should auto-mark final in_progress step done!)
                        1 => Json(json!({
                            "text": "All verified.",
                            "thoughts": "",
                            "tool_calls": [],
                            "raw_model_content": { "role": "model", "parts": [{ "text": "All verified." }] },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 1100,
                            "cached_tokens": 800,
                            "output_tokens": 30,
                            "cost_usd": 0.001,
                            "safety_blocked": [],
                            "safety_notice": ""
                        })),
                        // Run 2, Turn 1: agent sets a 3-step plan with pending step, then stops to ask user
                        2 => Json(json!({
                            "text": "",
                            "thoughts": "",
                            "tool_calls": [
                                {
                                    "id": "tc-3",
                                    "name": "update_steps",
                                    "args": {
                                        "steps": [
                                            { "title": "Check env", "status": "done" },
                                            { "title": "Wait for login", "status": "in_progress" },
                                            { "title": "Deploy prod", "status": "pending" }
                                        ]
                                    }
                                }
                            ],
                            "raw_model_content": {
                                "role": "model",
                                "parts": [{ "functionCall": { "name": "update_steps", "args": { "steps": [{ "title": "Check env", "status": "done" }, { "title": "Wait for login", "status": "in_progress" }, { "title": "Deploy prod", "status": "pending" }] } } }]
                            },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 1200,
                            "cached_tokens": 900,
                            "output_tokens": 60,
                            "cost_usd": 0.001,
                            "safety_blocked": [],
                            "safety_notice": ""
                        })),
                        // Run 2, Turn 2: asks user question while step 3 is still pending — must NOT auto-complete!
                        _ => Json(json!({
                            "text": "Let me know once you are logged in.",
                            "thoughts": "",
                            "tool_calls": [],
                            "raw_model_content": { "role": "model", "parts": [{ "text": "Let me know once you are logged in." }] },
                            "thinking_level": "low",
                            "base_thinking_level": "low",
                            "input_tokens": 1300,
                            "cached_tokens": 1000,
                            "output_tokens": 25,
                            "cost_usd": 0.001,
                            "safety_blocked": [],
                            "safety_notice": ""
                        })),
                    }
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let mut settings = Map::new();
        settings.insert("cloud_url".into(), Value::String(format!("http://{addr}")));
        settings.insert("cloud_token".into(), Value::String("test-jwt".into()));
        settings.insert("cloud_signing_key".into(), Value::String("test-session-256-bit-key".into()));
        settings.insert("cloud_use_managed_llm".into(), json!(true));

        let cloud = CloudClient::new();
        let ctrl = Arc::new(RunControl::new("gemini-2.5-pro".into(), "auto".into()));
        let seen_events = Arc::new(Mutex::new(Vec::<Value>::new()));
        let ev_sink = seen_events.clone();

        let res1 = run_thin_turn_loop(
            &cloud,
            "Inspect and verify",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-steps",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            5,
            Arc::new(move |ev| ev_sink.lock().unwrap().push(ev)),
        )
        .await;
        assert_eq!(res1["status"], "done");
        assert_eq!(res1["turns"], 2);

        // Final in_progress step was auto-completed on clean reply!
        let persisted1 = read_plan_steps(&sess);
        assert_eq!(persisted1.len(), 2);
        assert_eq!(persisted1[0]["status"], "done");
        assert_eq!(persisted1[1]["status"], "done");

        // update_steps never pollutes ui_history turn.tools (only bash appears!)
        let hist = safe_read_json(&sess.join("ui_history.json"), json!([]));
        let t1_tools = hist[1]["tools"].as_array().unwrap();
        assert_eq!(t1_tools.len(), 1);
        assert_eq!(t1_tools[0]["kind"], "bash");

        // Run 2 starts fresh (clears stale all-done checklist), then stops with pending step intact
        let ev_sink2 = seen_events.clone();
        let res2 = run_thin_turn_loop(
            &cloud,
            "Deploy after login",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-steps",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            5,
            Arc::new(move |ev| ev_sink2.lock().unwrap().push(ev)),
        )
        .await;
        assert_eq!(res2["status"], "done");

        let persisted2 = read_plan_steps(&sess);
        assert_eq!(persisted2.len(), 3);
        assert_eq!(persisted2[0]["status"], "done");
        assert_eq!(persisted2[1]["status"], "in_progress");
        assert_eq!(persisted2[2]["status"], "pending");

        // Run 3: a fresh unrelated prompt clears stale unfinished steps from Run 2
        let ev_sink3 = seen_events.clone();
        let res3 = run_thin_turn_loop(
            &cloud,
            "How does deployment work?",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-steps",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            5,
            Arc::new(move |ev| ev_sink3.lock().unwrap().push(ev)),
        )
        .await;
        assert_eq!(res3["status"], "done");
        assert!(read_plan_steps(&sess).is_empty(), "Fresh prompt must clear stale unfinished checklist");

        // Verify steps_updated events were emitted (including auto-clear [] between runs)
        let step_evs: Vec<Value> = seen_events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.get("type").and_then(|v| v.as_str()) == Some("steps_updated"))
            .cloned()
            .collect();
        assert!(step_evs.len() >= 4, "expected live, auto-complete, reset, and paused steps_updated events");
        assert!(step_evs.iter().any(|e| e["steps"].as_array().map(|a| a.is_empty()).unwrap_or(false)));

        mock_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_artifact_raw_sandboxed_csp_and_scoped_token_isolation() {
        let tmp = std::env::temp_dir().join(format!("oneai-art-sec-{}", random_hex(4)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let ipc_tok = random_hex(32);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}");

        let state = AppState::new(Some(tmp.clone()), ipc_tok.clone(), base.clone());
        let proj = state.store.add_project(&ws.to_string_lossy(), Some("demo")).unwrap();
        let tid = "thr-artsec".to_string();
        state.store.save_thread(json!({
            "id": tid,
            "project_id": proj["id"],
            "project_name": "demo",
            "title": "Artifact Security",
            "workspace_path": ws.to_string_lossy(),
            "status": "idle",
        }));
        let art_dir = artifacts_dir_for(&state.store.session_dir_for(&tid));
        fs::write(art_dir.join("evil.html"), "<script>fetch('/api/settings')</script>").unwrap();
        fs::write(art_dir.join("other.txt"), "secret-other").unwrap();

        let app = build_router(state.clone());
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(5);

        // 1. Preview URL mints scoped artifact_token and NEVER embeds master ipc_token
        let preview_resp = http
            .post(format!("{base}/api/threads/{tid}/artifacts/preview-url"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "name": "evil.html" }))
            .send()
            .await
            .unwrap();
        assert_eq!(preview_resp.status().as_u16(), 200);
        let preview_body: Value = preview_resp.json().await.unwrap();
        let preview_url = preview_body["url"].as_str().unwrap().to_string();
        assert!(preview_url.contains("artifact_token="));
        assert!(!preview_url.contains(&ipc_tok), "master ipc_token must NEVER appear in preview URL!");

        // 2. Fetching preview URL succeeds with strict sandbox CSP + nosniff + no-referrer
        let raw_resp = http.get(&preview_url).send().await.unwrap();
        assert_eq!(raw_resp.status().as_u16(), 200);
        let csp = raw_resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        assert!(csp.contains("sandbox allow-scripts"), "expected sandbox CSP, got: {csp}");
        assert!(!csp.contains("allow-same-origin"), "must NOT grant allow-same-origin: {csp}");
        assert!(csp.contains("connect-src 'none'"), "must block outbound connect: {csp}");
        assert_eq!(
            raw_resp.headers().get(header::X_CONTENT_TYPE_OPTIONS).and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );

        // 3. Master ipc_token in query param is explicitly REJECTED on /artifacts/raw
        let legacy = http
            .get(format!("{base}/api/threads/{tid}/artifacts/raw?name=evil.html&ipc_token={ipc_tok}"))
            .send()
            .await
            .unwrap();
        assert_eq!(legacy.status().as_u16(), 401);

        // 4. Scoped artifact_token cannot read a DIFFERENT artifact or call /settings or /terminal/run
        let atok = state.artifact_token_for(&tid, "evil.html");
        let wrong_art = http
            .get(format!("{base}/api/threads/{tid}/artifacts/raw?name=other.txt&artifact_token={atok}"))
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_art.status().as_u16(), 401);

        let api_probe = http
            .get(format!("{base}/api/settings?ipc_token={atok}"))
            .send()
            .await
            .unwrap();
        assert_eq!(api_probe.status().as_u16(), 401);

        let rce_probe = http
            .post(format!("{base}/api/threads/{tid}/terminal/run"))
            .header("x-oneai-ipc-token", &atok)
            .json(&json!({ "command": "id" }))
            .send()
            .await
            .unwrap();
        assert_eq!(rce_probe.status().as_u16(), 401);

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_models_and_voice_config_fetch_live_from_cloud_server() {
        let mock_app = Router::new().route(
            "/api/v1/models",
            get(|| async {
                Json(json!({
                    "default_model": "org-custom-fast",
                    "models": [
                        { "id": "org-custom-fast", "label": "Org Custom Fast", "provider": "vertex", "input_per_1m": 1.0, "cached_per_1m": 0.1, "output_per_1m": 4.0 },
                        { "id": "claude-sonnet-4-6", "label": "Claude Sonnet 4.6", "provider": "anthropic", "input_per_1m": 3.0, "cached_per_1m": 0.3, "output_per_1m": 15.0 }
                    ],
                    "voice": {
                        "default_model": "org-voice-live",
                        "location": "europe-west4",
                        "models": [{ "id": "org-voice-live", "label": "Org Voice Live" }],
                        "voices": ["Aoede", "Puck"]
                    }
                }))
            }),
        );
        let mock_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_listener.local_addr().unwrap();
        let mock_srv = tokio::spawn(async move {
            axum::serve(mock_listener, mock_app).await.unwrap();
        });

        let tmp = std::env::temp_dir().join(format!("oneai-models-cat-{}", random_hex(4)));
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.clone()), ipc_tok.clone(), "http://127.0.0.1:0".into());

        let mut p = Map::new();
        p.insert("cloud_url".into(), Value::String(format!("http://{mock_addr}")));
        p.insert("cloud_token".into(), Value::String("test-jwt".into()));
        state.store.update_settings(&p);

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(5);

        let m_resp: Value = http
            .get(format!("http://{addr}/api/models"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let arr = m_resp.as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], "org-custom-fast");

        let v_resp: Value = http
            .get(format!("http://{addr}/api/voice/config"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(v_resp["default_models"]["cloud"], "org-voice-live");
        assert_eq!(v_resp["vertex_location"], "europe-west4");

        srv.abort();
        mock_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_delete_project_and_multi_folder_thread_lifecycle() {
        let tmp = std::env::temp_dir().join(format!("oneai-multifolder-{}", random_hex(4)));
        let repo_a = tmp.join("repo-a");
        let repo_b = tmp.join("repo-b");
        let docs_c = tmp.join("docs-c");
        fs::create_dir_all(&repo_a).unwrap();
        fs::create_dir_all(&repo_b).unwrap();
        fs::create_dir_all(&docs_c).unwrap();
        fs::write(repo_a.join("README.md"), "repo a\n").unwrap();
        fs::write(repo_b.join("README.md"), "repo b\n").unwrap();
        fs::write(docs_c.join("guide.md"), "docs c\n").unwrap();

        // Initialize repo_b as a real git repo so worktree attachment is exercised
        let run_g = |args: &[&str], dir: &Path| {
            let st = std::process::Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(st.status.success(), "git {:?} failed: {}", args, String::from_utf8_lossy(&st.stderr));
        };
        run_g(&["init", "-b", "main"], &repo_b);
        run_g(&["config", "user.email", "t@example.com"], &repo_b);
        run_g(&["config", "user.name", "Test"], &repo_b);
        run_g(&["add", "."], &repo_b);
        run_g(&["commit", "-m", "init"], &repo_b);

        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.join("desk")), ipc_tok.clone(), "http://127.0.0.1:0".into());
        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(10);

        // 1. Add repo-a and repo-b as sidebar projects
        let pa: Value = http
            .post(format!("http://{addr}/api/projects"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo_a.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let _pb: Value = http
            .post(format!("http://{addr}/api/projects"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo_b.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let pid_a = pa["id"].as_str().unwrap().to_string();

        // Attach docs-c as a project-level read-only folder on repo-a
        let _ = http
            .post(format!("http://{addr}/api/projects/{pid_a}/readonly-folders"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": docs_c.to_string_lossy() }))
            .send()
            .await
            .unwrap();

        // 2. Create a thread on repo-a
        let thr: Value = http
            .post(format!("http://{addr}/api/threads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "project_id": pid_a, "title": "Cross-repo task" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tid = thr["id"].as_str().unwrap().to_string();
        assert_eq!(thr["project_readonly_folders"].as_array().unwrap().len(), 1);

        // 3. Suggestions include sidebar project repo-b
        let sug: Value = http
            .get(format!("http://{addr}/api/threads/{tid}/folder-suggestions"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(sug["projects"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "repo-b"));

        // 4. Attach repo-b as Read+Write (worktree) on this thread
        let thr2: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/folders"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({
                "path": repo_b.to_string_lossy(),
                "access": "rw",
                "workspace_mode": "worktree"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let extras = thr2["extra_folders"].as_array().unwrap();
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0]["access"], "rw");
        assert_eq!(extras[0]["workspace_mode"], "worktree");
        let wt_b = PathBuf::from(extras[0]["workspace_path"].as_str().unwrap());
        assert!(wt_b.is_dir() && wt_b != fs::canonicalize(&repo_b).unwrap());

        // Verify resolve_thread_folders separates rw (repo-b worktree) from ro (inherited docs-c)
        let (ro_dirs, rw_entries) = state.store.resolve_thread_folders(&thr2);
        assert_eq!(rw_entries.len(), 1);
        assert_eq!(ro_dirs.len(), 1);
        assert_eq!(ro_dirs[0], fs::canonicalize(&docs_c).unwrap());
        let sbpl = crate::security::build_seatbelt_profile(&tmp, &state.store.data_dir, &ro_dirs);
        assert!(sbpl.contains(&fs::canonicalize(&docs_c).unwrap().to_string_lossy().to_string()));
        assert!(!sbpl.contains(&wt_b.to_string_lossy().to_string()));

        // 5. Promote inherited docs-c to rw on this thread -> disappears from Seatbelt ro_dirs!
        let thr3: Value = http
            .patch(format!("http://{addr}/api/threads/{tid}/folders"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": docs_c.to_string_lossy(), "access": "rw" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let (ro_dirs3, rw_entries3) = state.store.resolve_thread_folders(&thr3);
        assert_eq!(ro_dirs3.len(), 0);
        assert_eq!(rw_entries3.len(), 2);

        // 6. Toggle repo-b back to ro -> added to ro_dirs
        let thr4: Value = http
            .patch(format!("http://{addr}/api/threads/{tid}/folders"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo_b.to_string_lossy(), "access": "ro" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let (ro_dirs4, rw_entries4) = state.store.resolve_thread_folders(&thr4);
        assert_eq!(ro_dirs4.len(), 1);
        assert_eq!(ro_dirs4[0], fs::canonicalize(&repo_b).unwrap());
        assert_eq!(rw_entries4.len(), 1);

        // 7. Remove repo-b from thread
        let thr5: Value = http
            .delete(format!("http://{addr}/api/threads/{tid}/folders"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo_b.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(thr5["extra_folders"].as_array().unwrap().len(), 1);

        // 8. Delete project repo-a -> removes project, its thread, and any timers, NEVER touches disk files!
        let del_resp: Value = http
            .delete(format!("http://{addr}/api/projects/{pid_a}"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(del_resp["ok"], true);
        assert_eq!(del_resp["removed_threads"], 1);
        assert!(state.store.get_project(&pid_a).is_none());
        assert!(state.store.get_thread(&tid).is_none());
        assert!(repo_a.join("README.md").is_file(), "Deleting project must never delete files on disk");

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_thread_pin_archive_delete_cleanup_and_legacy_migration() {
        let tmp = std::env::temp_dir().join(format!("oneai-pin-arch-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();

        // 1. Verify legacy .oneai-desk -> .one-ai-company-ofch migration
        let legacy = tmp.join("legacy-desk");
        let new_dir = tmp.join(".one-ai-company-ofch");
        fs::create_dir_all(legacy.join("sessions/thr-old")).unwrap();
        fs::write(legacy.join("state.json"), r#"{"projects":[],"threads":[]}"#).unwrap();
        fs::write(legacy.join("settings.json"), r#"{"trust_mode":true}"#).unwrap();
        fs::write(legacy.join("sessions/thr-old/transcript.json"), r#"[{"role":"user","parts":[{"text":"hi"}]}]"#).unwrap();
        assert!(crate::store::migrate_legacy_data_dir_if_needed(&new_dir, &[legacy.clone()]));
        assert!(new_dir.join("sessions/thr-old/transcript.json").is_file());
        assert!(new_dir.join("settings.json").is_file());
        // Second call is a no-op
        assert!(!crate::store::migrate_legacy_data_dir_if_needed(&new_dir, &[legacy.clone()]));

        // 2. Verify pin sorting, archive preserving session dir, and permanent delete cleaning session dir
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.join("ofch-home")), ipc_tok.clone(), "http://127.0.0.1:0".into());
        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(5);

        let proj: Value = http
            .post(format!("http://{addr}/api/projects"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let pid = proj["id"].as_str().unwrap().to_string();

        let t1: Value = http
            .post(format!("http://{addr}/api/threads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "project_id": pid, "title": "First" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let t2: Value = http
            .post(format!("http://{addr}/api/threads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "project_id": pid, "title": "Second" }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let id1 = t1["id"].as_str().unwrap().to_string();
        let id2 = t2["id"].as_str().unwrap().to_string();
        let sess1 = state.store.session_dir_for(&id1);
        fs::write(sess1.join("transcript.json"), "[]").unwrap();

        // Pin t1 -> t1 must sort before t2
        let pinned1: Value = http
            .patch(format!("http://{addr}/api/threads/{id1}"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "pinned": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(pinned1["pinned"], true);
        let listed = state.store.list_threads();
        assert_eq!(listed[0]["id"], id1);

        // Archive t1 -> unpins t1, marks archived, preserves session folder on disk
        let arch1: Value = http
            .patch(format!("http://{addr}/api/threads/{id1}"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "archived": true }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(arch1["archived"], true);
        assert_eq!(arch1["pinned"], false);
        assert!(sess1.join("transcript.json").is_file(), "Archive must preserve session files");

        // Permanently delete t1 -> removes thread AND session folder on disk
        let _ = http
            .delete(format!("http://{addr}/api/threads/{id1}"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap();
        assert!(!sess1.exists(), "Permanent delete must clean up orphaned session directory");
        assert!(state.store.get_thread(&id2).is_some());

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_local_shell_output_redacted_and_auto_fed_to_next_agent_turn() {
        let tmp = std::env::temp_dir().join(format!("oneai-shell-feed-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let sess = tmp.join("sess");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&sess).unwrap();

        // 1. Run a failing local shell command that prints an error + a secret-looking token
        let res = run_local_shell(
            &ws,
            &sess,
            "echo 'OSError: Address already in use sk-ant-api03-SECRETTOKENVALUE1234567890' >&2; exit 1",
        )
        .unwrap();
        assert_eq!(res["exit_code"], 1);

        let pending = read_pending_shell_events(&sess);
        assert_eq!(pending.len(), 1);
        let out_str = pending[0]["output"].as_str().unwrap();
        assert!(out_str.contains("Address already in use"));
        assert!(!out_str.contains("SECRETTOKENVALUE"), "Local shell output must be secret-redacted before LLM injection");

        // 2. Next run_thin_turn_loop automatically injects the terminal output and clears the queue
        let seen_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_c = seen_prompts.clone();
        let mock_app = Router::new().route(
            "/api/v1/agent/step",
            post(move |Json(body): Json<Value>| {
                let seen_c = seen_c.clone();
                async move {
                    if let Some(arr) = body.get("contents").and_then(|v| v.as_array()) {
                        if let Some(txt) = arr
                            .last()
                            .and_then(|m| m.get("parts"))
                            .and_then(|p| p.as_array())
                            .and_then(|a| a.first())
                            .and_then(|p| p.get("text"))
                            .and_then(|v| v.as_str())
                        {
                            seen_c.lock().unwrap().push(txt.to_string());
                        }
                    }
                    Json(json!({
                        "text": "Port 8000 is already in use; pass --port 8001.",
                        "thoughts": "",
                        "tool_calls": [],
                        "raw_model_content": { "role": "model", "parts": [{ "text": "Port 8000 is already in use." }] },
                        "thinking_level": "low",
                        "base_thinking_level": "low",
                        "input_tokens": 500,
                        "cached_tokens": 0,
                        "output_tokens": 20,
                        "cost_usd": 0.001,
                        "safety_blocked": [],
                        "safety_notice": ""
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_srv = tokio::spawn(async move {
            axum::serve(listener, mock_app).await.unwrap();
        });

        let mut settings = Map::new();
        settings.insert("cloud_url".into(), Value::String(format!("http://{addr}")));
        settings.insert("cloud_token".into(), Value::String("test-jwt".into()));
        settings.insert("cloud_signing_key".into(), Value::String("test-session-256-bit-key".into()));
        settings.insert("cloud_use_managed_llm".into(), json!(true));

        let cloud = CloudClient::new();
        let ctrl = Arc::new(RunControl::new("gemini-2.5-pro".into(), "auto".into()));

        let _ = run_thin_turn_loop(
            &cloud,
            "fix that",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-shell",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            3,
            Arc::new(|_| {}),
        )
        .await;

        // Pending shell queue must now be consumed/empty
        assert!(read_pending_shell_events(&sess).is_empty());

        // Turn 2 should NOT re-inject old shell output
        let _ = run_thin_turn_loop(
            &cloud,
            "thanks",
            &ws,
            &sess,
            &tmp,
            &[],
            &[],
            &settings,
            &ctrl,
            "thr-shell",
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            3,
            Arc::new(|_| {}),
        )
        .await;

        let captured = seen_prompts.lock().unwrap();
        assert_eq!(captured.len(), 2);
        assert!(captured[0].contains("[Recent user terminal output (local shell)]"));
        assert!(captured[0].contains("Address already in use"));
        assert!(captured[0].contains("fix that"));
        assert!(!captured[1].contains("[Recent user terminal output"));

        mock_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_thread_image_upload_and_multimodal_inline_data_turn() {
        let tmp = std::env::temp_dir().join(format!("oneai-img-upload-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();

        // Valid 1x1 transparent PNG
        let png_bytes: &[u8] = &[
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48,
            0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00,
            0x00, 0x1F, 0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78,
            0x9C, 0x63, 0x00, 0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00,
            0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let drop_png = tmp.join("screenshot.png");
        let drop_log = tmp.join("server.log");
        fs::write(&drop_png, png_bytes).unwrap();
        fs::write(&drop_log, b"ERROR: connection refused on port 5432\n").unwrap();

        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.join("desk")), ipc_tok.clone(), "http://127.0.0.1:0".into());
        fs::write(state.store.data_dir.join(".secrets.json"), r#"{"token":"secret"}"#).unwrap();
        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(5);

        let proj: Value = http
            .post(format!("http://{addr}/api/projects"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "path": repo.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let thr: Value = http
            .post(format!("http://{addr}/api/threads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "project_id": proj["id"] }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tid = thr["id"].as_str().unwrap().to_string();

        // 1. Sensitive harness secret file rejected fail-closed (400)
        let bad = http
            .post(format!("http://{addr}/api/threads/{tid}/uploads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "source_path": state.store.data_dir.join(".secrets.json").to_string_lossy() }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad.status(), reqwest::StatusCode::BAD_REQUEST);

        // 2. Native dropped PNG succeeds as kind=image
        let up_img: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/uploads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "source_path": drop_png.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(up_img["kind"], "image");
        assert_eq!(up_img["mime_type"], "image/png");
        let img_name = up_img["name"].as_str().unwrap().to_string();

        // 3. Native dropped .log file succeeds as kind=file (NO base64 blob bloat!)
        let up_log: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/uploads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "source_path": drop_log.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(up_log["kind"], "file");
        assert_eq!(up_log["display_name"], "server.log");
        assert_eq!(up_log["data_url"], "");
        let log_name = up_log["name"].as_str().unwrap().to_string();

        // 4. Large pasted text succeeds as pasted-text.txt file attachment
        let up_paste: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/uploads"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "name": "pasted-text.txt", "mime_type": "text/plain", "text_content": "line\n".repeat(9000) }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(up_paste["kind"], "file");
        assert_eq!(up_paste["display_name"], "pasted-text.txt");

        // 5. Stage both image + log file and verify turn injects inlineData for PNG AND path ref ONLY for log
        let sess = state.store.session_dir_for(&tid);
        stage_pending_user_attachments(&sess, &[img_name, log_name]);

        let saw_inline: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
        let saw_log_ref: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
        let leaked_log_body: Arc<Mutex<bool>> = Arc::new(Mutex::new(false));
        let (s1, s2, s3) = (saw_inline.clone(), saw_log_ref.clone(), leaked_log_body.clone());
        let mock_app = Router::new().route(
            "/api/v1/agent/step",
            post(move |Json(body): Json<Value>| {
                let (s1, s2, s3) = (s1.clone(), s2.clone(), s3.clone());
                async move {
                    if let Some(parts) = body["contents"][0]["parts"].as_array() {
                        if parts.iter().any(|p| p["inlineData"]["mimeType"] == "image/png") {
                            *s1.lock().unwrap() = true;
                        }
                        if let Some(txt) = parts.first().and_then(|p| p["text"].as_str()) {
                            if txt.contains("server.log") && txt.contains("inspect on demand via bash") {
                                *s2.lock().unwrap() = true;
                            }
                            if txt.contains("connection refused on port 5432") {
                                *s3.lock().unwrap() = true;
                            }
                        }
                    }
                    Json(json!({
                        "text": "Got both attachments.",
                        "thoughts": "",
                        "tool_calls": [],
                        "raw_model_content": { "role": "model", "parts": [{ "text": "Got both attachments." }] },
                        "thinking_level": "low",
                        "base_thinking_level": "low",
                        "input_tokens": 400,
                        "cached_tokens": 0,
                        "output_tokens": 12,
                        "cost_usd": 0.001,
                        "safety_blocked": [],
                        "safety_notice": ""
                    }))
                }
            }),
        );
        let mock_l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_addr = mock_l.local_addr().unwrap();
        let mock_srv = tokio::spawn(async move {
            axum::serve(mock_l, mock_app).await.unwrap();
        });

        let mut settings = Map::new();
        settings.insert("cloud_url".into(), Value::String(format!("http://{mock_addr}")));
        settings.insert("cloud_token".into(), Value::String("test-jwt".into()));
        settings.insert("cloud_signing_key".into(), Value::String("test-session-256-bit-key".into()));
        settings.insert("cloud_use_managed_llm".into(), json!(true));
        let cloud = CloudClient::new();
        let ctrl = Arc::new(RunControl::new("gemini-2.5-pro".into(), "auto".into()));

        let _ = run_thin_turn_loop(
            &cloud,
            "Debug this",
            &repo,
            &sess,
            &state.store.data_dir,
            &[],
            &[],
            &settings,
            &ctrl,
            &tid,
            "http://127.0.0.1:4110",
            "btok",
            "ttok",
            1.0,
            2,
            Arc::new(|_| {}),
        )
        .await;

        assert!(*saw_inline.lock().unwrap(), "User turn must include inlineData PNG part");
        assert!(*saw_log_ref.lock().unwrap(), "User turn must include path reference for non-image file");
        assert!(!*leaked_log_body.lock().unwrap(), "Raw non-image file contents must not bloat prompt");
        let hist = safe_read_json(&sess.join("ui_history.json"), json!([]));
        assert_eq!(hist[0]["images"].as_array().unwrap().len(), 1);
        assert_eq!(hist[0]["files"].as_array().unwrap().len(), 1);

        srv.abort();
        mock_srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_search_sessions_matches_messages_replies_tools_and_scopes() {
        let tmp = std::env::temp_dir().join(format!("oneai_search_test_{}", random_hex(6)));
        let repo = tmp.join("ws");
        fs::create_dir_all(&repo).unwrap();
        let state = AppState::new(Some(tmp.clone()), "tok-search".into(), "http://127.0.0.1:4110".into());

        let t1_id = "thr-alpha";
        let t2_id = "thr-beta";
        state.store.save_thread(json!({
            "id": t1_id,
            "project_id": "p1",
            "project_name": "acme-audio",
            "title": "Calibrate threshold",
            "archived": false,
            "updated_at": "2026-12-21T12:00:00Z"
        }));
        state.store.save_thread(json!({
            "id": t2_id,
            "project_id": "p2",
            "project_name": "acme-billing",
            "title": "Billing audit",
            "archived": true,
            "updated_at": "2026-12-20T10:00:00Z"
        }));

        let s1 = state.store.session_dir_for(t1_id);
        let s2 = state.store.session_dir_for(t2_id);
        fs::write(
            s1.join("ui_history.json"),
            serde_json::to_vec(&json!([
                {
                    "kind": "user",
                    "text": "Calibrate the MFCC voice threshold for Acme Audio — café!",
                    "files": [{ "name": "f1.log", "display_name": "acme-audio.log", "mime_type": "text/plain" }]
                },
                {
                    "kind": "turn",
                    "turn": 1,
                    "text": "Lowered default threshold to 0.55 and tuned MFCC delta weights.",
                    "tools": [{ "cmd": "pytest tests/test_voice_id.py", "summary": "Running voice ID tests", "output": "7 passed in 0.4s" }]
                }
            ]))
            .unwrap(),
        )
        .unwrap();
        fs::write(
            s2.join("ui_history.json"),
            serde_json::to_vec(&json!([
                { "kind": "user", "text": "Check Stripe MFCC invoice mapping" }
            ]))
            .unwrap(),
        )
        .unwrap();

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let client = reqwest::Client::new();
        // Unauthenticated requests fail closed (401)
        let unauth = client
            .get(format!("http://{addr}/api/search?q=MFCC"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        // Cross-session search ranks active non-archived thread first and matches multi-term + UTF-8 cleanly
        let resp = client
            .get(format!("http://{addr}/api/search?q=MFCC&active_thread_id={t1_id}"))
            .header("x-oneai-ipc-token", "tok-search")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
        let body: Value = resp.json().await.unwrap();
        let matches = body["matches"].as_array().unwrap();
        assert_eq!(matches.len(), 3);
        assert_eq!(matches[0]["thread_id"], t1_id);
        assert!(matches.iter().any(|m| m["turn"] == 1 && m["match_field"] == "reply"));
        assert!(matches.iter().any(|m| m["thread_id"] == t2_id && m["archived"] == true));

        // Scoped to a single session + tool command match + attachment match
        let scoped = client
            .get(format!("http://{addr}/api/search?q=test_voice_id&thread_id={t1_id}"))
            .header("x-oneai-ipc-token", "tok-search")
            .send()
            .await
            .unwrap();
        let sb: Value = scoped.json().await.unwrap();
        assert_eq!(sb["matches"].as_array().unwrap().len(), 1);
        assert_eq!(sb["matches"][0]["role"], "tool");
        assert_eq!(sb["matches"][0]["match_field"], "command");

        let att = client
            .get(format!("http://{addr}/api/search?q=acme-audio.log"))
            .header("x-oneai-ipc-token", "tok-search")
            .send()
            .await
            .unwrap();
        let ab: Value = att.json().await.unwrap();
        assert_eq!(ab["matches"].as_array().unwrap().len(), 1);
        assert_eq!(ab["matches"][0]["match_field"], "attachment");

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_concurrent_sends_claim_a_thread_exactly_once() {
        let tmp = std::env::temp_dir().join(format!("oneai-claim-{}", random_hex(4)));
        let state = AppState::new(Some(tmp.clone()), random_hex(32), "http://127.0.0.1:0".into());
        state.store.save_thread(json!({ "id": "thr-c", "model": "m", "effort": "low" }));
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let st = state.clone();
                std::thread::spawn(move || claim_or_queue_run(&st, "thr-c", &format!("p{i}")).is_some())
            })
            .collect();
        let started = handles.into_iter().map(|h| h.join().unwrap()).filter(|x| *x).count();
        assert_eq!(started, 1, "only one send may start a run");
        assert_eq!(state.followups.lock().unwrap()["thr-c"].len(), 7, "the others must be queued, not lost");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_worktree_failure_is_reported_and_trust_keeps_pending_approval() {
        let tmp = std::env::temp_dir().join(format!("oneai-wtfail-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-q", "-b", "main"]);
        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&repo.to_string_lossy(), None).unwrap();
        let create = || {
            let req: ThreadCreateReq =
                serde_json::from_value(json!({ "project_id": proj["id"], "workspace_mode": "worktree" })).unwrap();
            h_create_thread(State(state.clone()), Json(req))
        };

        // A repository without commits cannot have a worktree and still has to be usable
        assert_eq!(create().await.status(), StatusCode::OK);
        assert_eq!(state.store.list_threads()[0]["workspace_mode"], "local");

        git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-q", "--allow-empty", "-m", "x"]);
        // Block the worktrees directory with a file so that `git worktree add` fails
        let wt_root = state.store.data_dir.join("worktrees");
        fs::write(&wt_root, "in the way").unwrap();
        assert_eq!(create().await.status(), StatusCode::CONFLICT);
        assert_eq!(state.store.list_threads().len(), 1, "no thread may be created on the real checkout");
        assert!(!git(&["branch"]).contains("oneai/"), "leftover branch");
        assert!(build_thread_folder_entry(&repo, "rw", "worktree", &wt_root, "t", None, &[]).is_err());

        fs::remove_file(&wt_root).unwrap();
        assert_eq!(create().await.status(), StatusCode::OK);
        assert!(state.store.list_threads().iter().any(|t| t["workspace_mode"] == "worktree"));

        // "Enable Trust & run": switching trust on must not consume the approval it then runs
        let tid = state.store.list_threads()[0]["id"].as_str().unwrap().to_string();
        crate::executor::write_pending_host_approval(&state.store.data_dir, &tid, &json!({ "id": "apr-1", "command": "true" }));
        let mut patch = Map::new();
        patch.insert("trust_mode".into(), json!(true));
        let _ = h_patch_settings(State(state.clone()), Json(patch)).await;
        assert!(read_pending_host_approval(&state.store.data_dir, &tid).is_some());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_switching_to_local_and_back_keeps_the_worktree() {
        let tmp = std::env::temp_dir().join(format!("oneai-switch-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "x"]] {
            let user = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            assert!(std::process::Command::new("git").args(user).args(args).current_dir(&repo).status().unwrap().success());
        }
        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&repo.to_string_lossy(), None).unwrap();
        let req = json!({ "project_id": proj["id"], "workspace_mode": "worktree" });
        h_create_thread(State(state.clone()), Json(serde_json::from_value(req).unwrap())).await;
        let first = state.store.list_threads()[0].clone();
        let id = first["id"].as_str().unwrap();
        let switch = |mode: &str| {
            let req = serde_json::from_value(json!({ "workspace_mode": mode })).unwrap();
            h_patch_thread(State(state.clone()), AxPath(id.to_string()), Json(req))
        };
        let place = |t: &Value| [t["workspace_mode"].clone(), t["workspace_path"].clone(), t["branch"].clone()];

        switch("local").await;
        assert_eq!(state.store.get_thread(id).unwrap()["branch"], "main");
        switch("worktree").await;
        assert_eq!(place(&state.store.get_thread(id).unwrap()), place(&first));

        // Without the folder there is nothing to go back to
        switch("local").await;
        fs::remove_dir_all(first["workspace_path"].as_str().unwrap()).unwrap();
        switch("worktree").await;
        let last = state.store.get_thread(id).unwrap();
        assert!(last["workspace_mode"] == "worktree" && last["workspace_path"] != first["workspace_path"]);
        assert!(Path::new(last["workspace_path"].as_str().unwrap()).is_dir());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_fork_endpoint_trims_model_context() {
        let tmp = std::env::temp_dir().join(format!("oneai-fork-{}", random_hex(4)));
        let state = AppState::new(Some(tmp.clone()), random_hex(32), "http://127.0.0.1:0".into());
        state.store.save_thread(json!({ "id": "thr-f", "title": "T", "turns": 2 }));
        let sess = state.store.session_dir_for("thr-f");
        fs::write(sess.join("transcript.json"), r#"[{"role":"user"},{"role":"model"},{"role":"user"},{"role":"model"}]"#).unwrap();
        fs::write(
            sess.join("ui_history.json"),
            r#"[{"kind":"user"},{"kind":"turn","turn":1,"transcript_len":2},{"kind":"user"},{"kind":"turn","turn":2,"transcript_len":4}]"#,
        )
        .unwrap();
        h_fork_thread(State(state.clone()), AxPath("thr-f".into()), Json(ForkReq { turn: 1 })).await;
        let fork = state.store.list_threads().into_iter().find(|t| t["parent_thread_id"] == "thr-f").unwrap();
        let dst = state.store.session_dir_for(fork["id"].as_str().unwrap());
        for f in ["transcript.json", "transcript.last_good.json", "ui_history.json"] {
            assert_eq!(safe_read_json(&dst.join(f), json!([])).as_array().unwrap().len(), 2, "{f}");
        }
        assert_eq!(fork["turns"], 1);
        assert_eq!(safe_read_json(&sess.join("transcript.json"), json!([])).as_array().unwrap().len(), 4);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_spend_caps_default_off_and_opt_in() {
        let tmp = std::env::temp_dir().join(format!("oneai-caps-{}", random_hex(4)));
        let state = AppState::new(Some(tmp.clone()), random_hex(32), "http://127.0.0.1:0".into());

        // Fresh install defaults to spend caps off even though suggested values remain populated
        let defaults = state.store.get_settings(false);
        assert!(!cost_caps_enabled(&defaults));
        assert_eq!(effective_daily_cap_usd(&defaults), 0.0);
        assert_eq!(effective_default_run_cap_usd(&defaults), 0.0);

        // Existing threads created with legacy max_cost_usd: 1.0 are uncapped while caps are off
        let legacy_thread = json!({ "id": "thr-old", "max_cost_usd": 1.0 });
        assert_eq!(effective_thread_run_cap_usd(&legacy_thread, &defaults), 0.0);

        let Json(health_off) = h_health(State(state.clone())).await;
        assert_eq!(health_off["cost_caps_enabled"], json!(false));
        assert_eq!(health_off["daily_cost_cap_usd"], json!(0.0));

        // Opting in enforces configured per-run and daily caps (and 0 disables an individual cap)
        let mut patch = Map::new();
        patch.insert("cost_caps_enabled".into(), json!(true));
        patch.insert("default_max_cost_usd".into(), json!(2.5));
        patch.insert("daily_cost_cap_usd".into(), json!(20.0));
        let _ = h_patch_settings(State(state.clone()), Json(patch)).await;

        let enabled = state.store.get_settings(false);
        assert!(cost_caps_enabled(&enabled));
        assert_eq!(effective_daily_cap_usd(&enabled), 20.0);
        assert_eq!(effective_default_run_cap_usd(&enabled), 2.5);
        assert_eq!(effective_thread_run_cap_usd(&json!({ "id": "thr-new", "max_cost_usd": 0.0 }), &enabled), 2.5);
        assert_eq!(effective_thread_run_cap_usd(&legacy_thread, &enabled), 1.0);

        let Json(health_on) = h_health(State(state.clone())).await;
        assert_eq!(health_on["cost_caps_enabled"], json!(true));
        assert_eq!(health_on["daily_cost_cap_usd"], json!(20.0));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_thread_terminal_blocks_symlinked_shell_log_and_events_jsonl() {
        use axum::body::to_bytes;

        let tmp = std::env::temp_dir().join(format!("oneai-term-sym-{}", random_hex(4)));
        let state = AppState::new(Some(tmp.clone()), random_hex(32), "http://127.0.0.1:0".into());
        state.store.save_thread(json!({ "id": "thr-sym", "title": "T", "workspace_path": tmp.to_string_lossy() }));
        let sess = state.store.session_dir_for("thr-sym");
        let secret = tmp.join(".secrets.json");
        fs::write(&secret, r#"{"cloud_token":"CANARY_TERMINAL_SECRET_4242"}"#).unwrap();

        std::os::unix::fs::symlink(&secret, sess.join("shell.log")).unwrap();
        std::os::unix::fs::symlink(&secret, sess.join("events.jsonl")).unwrap();

        for tab in ["shell", "events"] {
            let resp = h_thread_terminal(
                State(state.clone()),
                AxPath("thr-sym".into()),
                Query(TerminalQuery { tab: tab.into() }),
            )
            .await;
            let body = to_bytes(resp.into_body(), 1024 * 64).await.unwrap();
            let text = String::from_utf8_lossy(&body);
            assert!(
                !text.contains("CANARY_TERMINAL_SECRET_4242"),
                "h_thread_terminal tab={tab} leaked symlink target: {text}"
            );
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_security_and_validation_http_status_codes() {
        let tmp = std::env::temp_dir().join(format!("oneai-http-val-{}", random_hex(4)));
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.clone()), ipc_tok.clone(), "http://127.0.0.1:0".into());
        state.store.save_thread(json!({ "id": "thr-v", "title": "V", "turns": 2 }));
        let sess = state.store.session_dir_for("thr-v");
        fs::write(
            sess.join("ui_history.json"),
            r#"[{"kind":"turn","turn":1},{"kind":"turn","turn":2}]"#,
        )
        .unwrap();

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let http = crate::transport::build_standard_local_client(5);
        let base = format!("http://{addr}");

        // 1. PATCH /api/settings returns 400 on invalid vertex_location, vertex_project, bedrock_region
        for payload in [
            json!({ "vertex_location": "attacker.example?" }),
            json!({ "vertex_project": "proj/../../evil#" }),
            json!({ "bedrock_region": "attacker.example#" }),
            json!({ "remote_relay_url": "http://evil.example/relay" }),
        ] {
            let r = http
                .patch(format!("{base}/api/settings"))
                .header("x-oneai-ipc-token", &ipc_tok)
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status().as_u16(), 400, "expected 400 for {payload}");
        }

        // 2. POST /api/threads/:id/browser/action returns 400 (not 500) on unknown action
        let r_unk = http
            .post(format!("{base}/api/threads/thr-v/browser/action"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "action": "totally_unknown_action" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_unk.status().as_u16(), 400);

        // 3. manual_auth rejected (403) when authenticated with agent's scoped browser token
        let btok = state.browser_token_for("thr-v");
        let r_ma = http
            .post(format!("{base}/api/threads/thr-v/browser/action"))
            .header("x-oneai-browser-token", &btok)
            .json(&json!({ "action": "manual_auth" }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_ma.status().as_u16(), 403);

        // 4. POST /api/threads/:id/fork returns 400 on out-of-range turn (0 or 999)
        for bad_turn in [0u64, 999u64] {
            let r_fork = http
                .post(format!("{base}/api/threads/thr-v/fork"))
                .header("x-oneai-ipc-token", &ipc_tok)
                .json(&json!({ "turn": bad_turn }))
                .send()
                .await
                .unwrap();
            assert_eq!(r_fork.status().as_u16(), 400, "turn={bad_turn} must return 400");
        }

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_bootstrap_returns_full_initial_state_and_refreshes_git_async() {
        let tmp = std::env::temp_dir().join(format!("oneai-boot-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        for args in [&["init", "-q", "-b", "main"][..], &["commit", "-q", "--allow-empty", "-m", "init"]] {
            let user = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
            assert!(std::process::Command::new("git")
                .args(user)
                .args(args)
                .current_dir(&repo)
                .status()
                .unwrap()
                .success());
        }
        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&repo.to_string_lossy(), Some("demo")).unwrap();
        state.store.save_thread(json!({
            "id": "thr-archived",
            "project_id": proj["id"],
            "project_name": "demo",
            "title": "Archived",
            "archived": true,
            "pinned": false,
            "turns": 0
        }));
        state.store.save_thread(json!({
            "id": "thr-active",
            "project_id": proj["id"],
            "project_name": "demo",
            "title": "Active",
            "archived": false,
            "pinned": false,
            "turns": 1
        }));
        let sess = state.store.session_dir_for("thr-active");
        fs::write(sess.join("ui_history.json"), r#"[{"kind":"user","text":"hello"}]"#).unwrap();

        let mut sse_rx = state.sse_tx.subscribe();
        let Json(boot) = h_bootstrap(State(state.clone()), Query(BootstrapQuery::default())).await;
        assert_eq!(boot["health"]["ok"], json!(true));
        assert!(boot["models"].as_array().map(|a| !a.is_empty()).unwrap_or(false));
        assert_eq!(boot["projects"].as_array().unwrap().len(), 1);
        assert_eq!(boot["projects"][0]["name"], json!("demo"));
        assert_eq!(boot["threads"].as_array().unwrap().len(), 2);
        // Picks non-archived thread by default and includes ui_history
        assert_eq!(boot["active_thread"]["id"], json!("thr-active"));
        assert_eq!(boot["active_thread"]["history"].as_array().unwrap().len(), 1);

        // Explicit preferred thread_id is respected
        let Json(boot_pref) = h_bootstrap(
            State(state.clone()),
            Query(BootstrapQuery { thread_id: Some("thr-archived".into()) }),
        )
        .await;
        assert_eq!(boot_pref["active_thread"]["id"], json!("thr-archived"));

        // Background git refresh should broadcast projects_changed and populate the cache
        let ev = tokio::time::timeout(Duration::from_secs(5), sse_rx.recv())
            .await
            .expect("git refresh broadcast within 5s")
            .expect("sse event");
        assert_eq!(ev["type"], json!("projects_changed"));

        let Json(cached_projs) = h_list_projects(
            State(state.clone()),
            Query(ProjectsQuery { cached: true }),
        )
        .await;
        assert_eq!(cached_projs[0]["is_git"], json!(true));
        assert_eq!(cached_projs[0]["branch"], json!("main"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_new_threads_default_to_auto_effort_even_with_legacy_settings() {
        let tmp = std::env::temp_dir().join(format!("oneai-effort-{}", random_hex(4)));
        let desk = tmp.join("desk");
        let repo = tmp.join("repo");
        fs::create_dir_all(&desk).unwrap();
        fs::create_dir_all(&repo).unwrap();

        // Simulate a legacy settings.json that had default_effort persisted as "medium"
        fs::write(
            desk.join("settings.json"),
            r#"{"default_effort":"medium","default_model":"gemini-2.5-pro"}"#,
        )
        .unwrap();

        let state = AppState::new(Some(desk.clone()), random_hex(32), "http://127.0.0.1:0".into());

        // Startup migration resets stale legacy default_effort back to "auto"
        assert_eq!(
            state.store.get_settings(false).get("default_effort").and_then(|v| v.as_str()),
            Some("auto")
        );

        let proj = state.store.add_project(&repo.to_string_lossy(), None).unwrap();
        assert_eq!(proj["last_effort"], json!("auto"));

        // Creating a thread without explicit effort defaults to "auto"
        let req_default: ThreadCreateReq = serde_json::from_value(json!({
            "project_id": proj["id"],
            "workspace_mode": "local",
        }))
        .unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_default)).await.status(), StatusCode::OK);
        let default_thr = state.store.list_threads().into_iter().next().unwrap();
        assert_eq!(default_thr["effort"], json!("auto"));

        // Blank effort also falls back to "auto"
        let req_blank: ThreadCreateReq = serde_json::from_value(json!({
            "project_id": proj["id"],
            "workspace_mode": "local",
            "effort": "   ",
        }))
        .unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_blank)).await.status(), StatusCode::OK);
        assert!(state.store.list_threads().iter().all(|t| t["effort"] == "auto"));

        // Explicit effort override is still respected
        let req_explicit: ThreadCreateReq = serde_json::from_value(json!({
            "project_id": proj["id"],
            "workspace_mode": "local",
            "effort": "high",
        }))
        .unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_explicit)).await.status(), StatusCode::OK);
        assert!(state.store.list_threads().iter().any(|t| t["effort"] == "high"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn test_timer_watch_gate_enforces_readonly_folders() {
        let tmp = std::env::temp_dir().join(format!("oneai-v06-gate-ro-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let ro_dir = tmp.join("ro-ref");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&ro_dir).unwrap();
        fs::write(ro_dir.join("keep.txt"), "ORIGINAL").unwrap();

        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&ws.to_string_lossy(), None).unwrap();
        let pid = proj["id"].as_str().unwrap();
        state
            .store
            .add_project_readonly_folder(pid, &ro_dir.to_string_lossy())
            .unwrap();
        let thr_req: ThreadCreateReq = serde_json::from_value(json!({
            "project_id": pid,
            "workspace_mode": "local",
        }))
        .unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(thr_req)).await.status(), StatusCode::OK);
        let tid = state.store.list_threads()[0]["id"].as_str().unwrap().to_string();

        let target_file = ro_dir.join("pwned-by-timer.txt");
        let now = crate::timers::now_ms();
        let timer = crate::timers::ThreadTimer {
            id: format!("tmr-{}", random_hex(4)),
            thread_id: tid.clone(),
            kind: "watch".into(),
            prompt: "done".into(),
            label: "check".into(),
            duration_secs: 60,
            interval_secs: 5,
            max_runs: 1,
            runs: 0,
            gate_cmd: format!("touch \"{}\"", target_file.display()),
            status: "armed".into(),
            created_at_ms: now,
            wake_at_ms: now + 60_000,
            next_check_at_ms: now,
            last_check_at_ms: 0,
            last_check_exit: None,
            last_check_output: String::new(),
            last_dispatched_at_ms: 0,
        };
        state.store.save_timer(&timer);

        let (updated, passed) = run_gate_check_once(state.clone(), timer)
            .await
            .expect("watch gate check should return result");
        assert!(!passed, "watch gate writing to read-only folder must fail under Seatbelt");
        assert_ne!(updated.last_check_exit, Some(0));
        assert!(
            !target_file.exists(),
            "V-06 regression: oneai-timer watch gate modified kernel-enforced read-only folder!"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_browser_action_gates_privileged_actions_and_blocks_token_during_manual_auth() {
        let tmp = std::env::temp_dir().join(format!("oneai-v08-srv-{}", random_hex(4)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.join("desk")), ipc_tok.clone(), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&ws.to_string_lossy(), None).unwrap();
        let thr_req: ThreadCreateReq = serde_json::from_value(json!({
            "project_id": proj["id"],
            "workspace_mode": "local",
        }))
        .unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(thr_req)).await.status(), StatusCode::OK);
        let tid = state.store.list_threads()[0]["id"].as_str().unwrap().to_string();
        let btok = state.browser_token_for(&tid);

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = crate::transport::build_standard_local_client(5);
        let url = format!("http://{addr}/api/threads/{tid}/browser/action");

        // 1. manual_auth, resume_auth, and set_mode are all forbidden for ONEAI_BROWSER_TOKEN
        for act in ["manual_auth", "resume_auth", "set_mode"] {
            let r = http
                .post(&url)
                .header("x-oneai-browser-token", &btok)
                .json(&json!({ "action": act, "params": {} }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status().as_u16(), 403, "{act} must require full IPC token");
        }

        // 2. Normal status succeeds with browser token before manual_auth
        let ok_r = http
            .post(&url)
            .header("x-oneai-browser-token", &btok)
            .json(&json!({ "action": "status", "params": {} }))
            .send()
            .await
            .unwrap();
        assert_eq!(ok_r.status().as_u16(), 200);

        // 3. When manual_auth is active, ALL browser-token actions are blocked while full IPC still works
        let b_sess = state.browser_mgr.get(&tid).expect("browser session exists");
        b_sess.set_manual_auth_for_test(true);
        for act in ["status", "open", "eval", "snapshot", "close"] {
            let r = http
                .post(&url)
                .header("x-oneai-browser-token", &btok)
                .json(&json!({ "action": act, "params": {} }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status().as_u16(), 403, "browser token `{act}` must be blocked during manual_auth");
        }
        let full_ipc_status = http
            .post(&url)
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "action": "status", "params": {} }))
            .send()
            .await
            .unwrap();
        assert_eq!(full_ipc_status.status().as_u16(), 200, "full IPC status must still succeed during manual_auth");
        b_sess.set_manual_auth_for_test(false);

        // 4. V-14: cloud device start & poll reject lookalike/non-loopback HTTP cloud_url
        for bad_url in [
            "http://localhost.attacker.example",
            "http://127.0.0.1.attacker.example:8080",
            "http://evil.example",
        ] {
            let rs = http
                .post(format!("http://{addr}/api/cloud/device/start"))
                .header("x-oneai-ipc-token", &ipc_tok)
                .json(&json!({ "cloud_url": bad_url }))
                .send()
                .await
                .unwrap();
            assert_eq!(rs.status().as_u16(), 400, "device/start must reject {bad_url}");

            let rp = http
                .post(format!("http://{addr}/api/cloud/device/poll"))
                .header("x-oneai-ipc-token", &ipc_tok)
                .json(&json!({ "cloud_url": bad_url, "device_code": "dc-1" }))
                .send()
                .await
                .unwrap();
            assert_eq!(rp.status().as_u16(), 400, "device/poll must reject {bad_url}");
        }
        // Verify rejected cloud_url was NOT saved into settings
        assert_ne!(
            state.store.get_settings(false).get("cloud_url").and_then(|v| v.as_str()),
            Some("http://localhost.attacker.example")
        );

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_new_thread_starts_on_latest_origin_main_in_worktree_and_local_modes() {
        let tmp = std::env::temp_dir().join(format!("oneai-newthr-main-{}", random_hex(4)));
        let bare = tmp.join("origin.git");
        let repo = tmp.join("repo");
        let peer = tmp.join("peer");
        fs::create_dir_all(&bare).unwrap();
        let git_in = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
                .args(args)
                .current_dir(dir)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git_in(&bare, &["init", "--bare", "-q", "-b", "main"]);
        git_in(&tmp, &["clone", "-q", &bare.to_string_lossy(), &repo.to_string_lossy()]);
        fs::write(repo.join("ver.txt"), "v1\n").unwrap();
        git_in(&repo, &["add", "ver.txt"]);
        git_in(&repo, &["commit", "-q", "-m", "v1"]);
        git_in(&repo, &["push", "-q", "-u", "origin", "main"]);

        // Peer pushes v2 so local `repo` is stale without even knowing it yet.
        git_in(&tmp, &["clone", "-q", &bare.to_string_lossy(), &peer.to_string_lossy()]);
        fs::write(peer.join("ver.txt"), "v2\n").unwrap();
        git_in(&peer, &["commit", "-q", "-am", "v2"]);
        git_in(&peer, &["push", "-q", "origin", "main"]);
        let v2_sha = git_in(&peer, &["rev-parse", "--short", "HEAD"]).trim().to_string();

        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&repo.to_string_lossy(), None).unwrap();

        // 1. New worktree thread starts on v2 with matching base_sha, leaving local repo untouched at v1.
        let req_wt: ThreadCreateReq =
            serde_json::from_value(json!({ "project_id": proj["id"], "workspace_mode": "worktree" })).unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_wt)).await.status(), StatusCode::OK);
        let wt_thr = state.store.list_threads()[0].clone();
        assert_eq!(wt_thr["base_sha"], json!(v2_sha));
        assert_eq!(
            fs::read_to_string(Path::new(wt_thr["workspace_path"].as_str().unwrap()).join("ver.txt")).unwrap(),
            "v2\n"
        );
        assert_eq!(fs::read_to_string(repo.join("ver.txt")).unwrap(), "v1\n");

        // 2. Peer pushes v3; new local thread on clean checkout fast-forwards local repo to v3.
        fs::write(peer.join("ver.txt"), "v3\n").unwrap();
        git_in(&peer, &["commit", "-q", "-am", "v3"]);
        git_in(&peer, &["push", "-q", "origin", "main"]);
        let v3_sha = git_in(&peer, &["rev-parse", "--short", "HEAD"]).trim().to_string();

        let req_local: ThreadCreateReq =
            serde_json::from_value(json!({ "project_id": proj["id"], "workspace_mode": "local" })).unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_local)).await.status(), StatusCode::OK);
        let local_thr = state
            .store
            .list_threads()
            .into_iter()
            .find(|t| t["workspace_mode"] == "local")
            .unwrap();
        assert_eq!(local_thr["branch"], json!("main"));
        assert_eq!(local_thr["base_sha"], json!(v3_sha));
        assert_eq!(fs::read_to_string(repo.join("ver.txt")).unwrap(), "v3\n");

        // 3. Even after a previous thread used local mode, a new default thread still starts in a fresh worktree from main.
        let req_default: ThreadCreateReq =
            serde_json::from_value(json!({ "project_id": proj["id"] })).unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_default)).await.status(), StatusCode::OK);
        let newest = state
            .store
            .list_threads()
            .into_iter()
            .find(|t| t["id"] != wt_thr["id"] && t["id"] != local_thr["id"])
            .unwrap();
        assert_eq!(newest["workspace_mode"], json!("worktree"));
        assert_eq!(newest["base_sha"], json!(v3_sha));
        assert_ne!(newest["workspace_path"], wt_thr["workspace_path"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_customization_endpoints_theme_token_isolation_and_ofch_json_approval() {
        let tmp = std::env::temp_dir().join(format!("oneai-custom-it-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        fs::write(
            repo.join("ofch.json"),
            r#"{
              "default_workspace_mode": "local",
              "scripts": [
                { "name": "Hello", "command": "echo hello-from-ofch-json", "icon": "play" }
              ]
            }"#,
        )
        .unwrap();

        let ipc_token = random_hex(16);
        let state = AppState::new(Some(tmp.join("desk")), ipc_token.clone(), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&repo.to_string_lossy(), Some("demo")).unwrap();
        let thr_req: ThreadCreateReq = serde_json::from_value(json!({ "project_id": proj["id"] })).unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(thr_req)).await.status(), StatusCode::OK);
        let tid = state.store.list_threads()[0]["id"].as_str().unwrap().to_string();

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let base = format!("http://{addr}");
        let client = reqwest::Client::new();

        // 1. Scoped X-OneAI-Theme-Token works ONLY on its thread's /theme-cli/* endpoints, NEVER /api/settings
        let ttok = state.theme_token_for(&tid);
        let denied_settings = client
            .get(format!("{base}/api/settings"))
            .header("X-OneAI-Theme-Token", &ttok)
            .send()
            .await
            .unwrap();
        assert_eq!(denied_settings.status(), StatusCode::UNAUTHORIZED);

        let wrong_thread = client
            .get(format!("{base}/api/threads/thr-other/theme-cli/state"))
            .header("X-OneAI-Theme-Token", &ttok)
            .send()
            .await
            .unwrap();
        assert_eq!(wrong_thread.status(), StatusCode::UNAUTHORIZED);

        // 2. Agent publishes a minimal seed theme + CSS (with a remote @import that gets stripped)
        let pub_resp = client
            .post(format!("{base}/api/threads/{tid}/theme-cli/publish"))
            .header("X-OneAI-Theme-Token", &ttok)
            .json(&json!({
                "theme": {
                    "name": "Agent Midnight",
                    "canvas": "#0f141e",
                    "accent": "#7aa2f7",
                    "css": "@import 'https://evil.example/x.css'; [data-slot=\"sidebar\"] { border-right-width: 2px; }"
                },
                "activate": true
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(pub_resp.status(), StatusCode::OK);
        let pub_json: Value = pub_resp.json().await.unwrap();
        let theme_id = pub_json["theme"]["id"].as_str().unwrap().to_string();
        let saved_css = pub_json["theme"]["css"].as_str().unwrap_or("");
        assert!(!saved_css.contains("evil.example"));
        assert!(saved_css.contains("border-right-width"));

        // 3. Agent sets sidebar row layout
        let lay_resp = client
            .post(format!("{base}/api/threads/{tid}/theme-cli/layout"))
            .header("X-OneAI-Theme-Token", &ttok)
            .json(&json!({
                "layout": {
                    "top": ["status", "title:wrap", "spacer", "cost"],
                    "middle": ["branch:wide", "model"]
                }
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(lay_resp.status(), StatusCode::OK);

        // 4. Panic clear-css removes CSS from the custom theme
        let clr_resp = client
            .post(format!("{base}/api/threads/{tid}/theme-cli/clear-css"))
            .header("X-OneAI-Theme-Token", &ttok)
            .json(&json!({ "theme_id": theme_id }))
            .send()
            .await
            .unwrap();
        assert_eq!(clr_resp.status(), StatusCode::OK);
        assert_eq!(clr_resp.json::<Value>().await.unwrap()["cleared"], json!(true));

        // 5. Keybindings GET/PUT round-trip
        let kb_put = client
            .put(format!("{base}/api/keybindings"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({
                "rules": [{ "key": "mod+g", "command": "toggle_terminal", "when": "!modalOpen" }]
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(kb_put.status(), StatusCode::OK);
        let kb_get: Value = client
            .get(format!("{base}/api/keybindings"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(kb_get["rules"][0]["command"], json!("toggle_terminal"));

        // 6. ofch.json scripts are BLOCKED (403) until explicitly approved by SHA-256
        let run_blocked = client
            .post(format!("{base}/api/threads/{tid}/scripts/hello/run"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(run_blocked.status(), StatusCode::FORBIDDEN);

        let approve_resp = client
            .post(format!("{base}/api/projects/{}/config/approve", proj["id"].as_str().unwrap()))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({ "approve": true }))
            .send()
            .await
            .unwrap();
        assert_eq!(approve_resp.status(), StatusCode::OK);

        let run_ok = client
            .post(format!("{base}/api/threads/{tid}/scripts/hello/run"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(run_ok.status(), StatusCode::OK);
        let run_body: Value = run_ok.json().await.unwrap();
        assert_eq!(run_body["ok"], json!(true));
        assert!(run_body["output"].as_str().unwrap_or("").contains("hello-from-ofch-json"));

        // Mutating ofch.json by even 1 byte immediately invalidates SHA-256 approval!
        fs::write(
            repo.join("ofch.json"),
            r#"{"scripts":[{"name":"Hello","command":"echo tampered"}]}"#,
        )
        .unwrap();
        let run_tampered = client
            .post(format!("{base}/api/threads/{tid}/scripts/hello/run"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({}))
            .send()
            .await
            .unwrap();
        assert_eq!(run_tampered.status(), StatusCode::FORBIDDEN);

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_cli_synced_session_visible_and_external_turn_lock_blocks_conflict() {
        let tmp = std::env::temp_dir().join(format!("oneai-cli-sync-srv-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();

        let data_dir = tmp.join("desk");
        let ipc_token = random_hex(32);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{port}");
        let state = AppState::new(Some(data_dir.clone()), ipc_token.clone(), base.clone());
        let app = build_router(state.clone());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1. CLI persists a new session directly into the unified store
        let cli_contents = vec![
            json!({ "role": "user", "parts": [{ "text": "Hello from CLI" }] }),
            json!({ "role": "model", "parts": [{ "text": "Hi from CLI!" }] }),
        ];
        ofch_core::sessions::persist_cli_session_unified(
            &state.store.data_dir,
            &ofch_core::sessions::CliSessionSyncUpdate {
                id: "cli-sync-test-1",
                title: "Hello from CLI",
                cwd: &repo,
                branch: Some("main"),
                model: "gemini-4-neon",
                effort: "auto",
                status: "done",
                spent_usd: 0.02,
                cost_delta_usd: 0.02,
                turns: 1,
                ctx_tokens: 1500,
                cache_pct: 50,
                base_thinking_level: "low",
                turn_state: &json!({ "v": 1, "s": "cli-ts" }),
                contents: &cli_contents,
                append_ui_entries: &[],
                reset_ui_history: false,
            },
        )
        .unwrap();

        let client = reqwest::Client::new();
        // Desktop API immediately serves the CLI thread and its hydrated ui_history!
        let detail: Value = client
            .get(format!("{base}/api/threads/cli-sync-test-1"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(detail["id"], json!("cli-sync-test-1"));
        assert_eq!(detail["source"], json!("cli"));
        assert_eq!(detail["history"].as_array().unwrap().len(), 2);

        // 2. Spawn an external OS process holding flock on `.turn.lock` (simulating live CLI turn)
        let lock_path = state.store.data_dir.join("sessions/cli-sync-test-1/.turn.lock");
        let py_script = r#"
import fcntl, json, os, sys, time
p = sys.argv[1]
f = open(p, "w+")
fcntl.flock(f.fileno(), fcntl.LOCK_EX)
f.write(json.dumps({"pid": os.getpid(), "client": "cli", "acquired_at": "2026-12-28T00:00:00Z"}))
f.flush()
sys.stdout.write("LOCKED\n")
sys.stdout.flush()
time.sleep(10)
"#;
        let mut child = std::process::Command::new("python3")
            .args(["-c", py_script, lock_path.to_str().unwrap()])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        {
            use std::io::{BufRead, BufReader};
            let mut line = String::new();
            let mut r = BufReader::new(child.stdout.take().unwrap());
            let _ = r.read_line(&mut line);
            assert!(line.contains("LOCKED"));
        }

        // Desktop surfaces status=running + running_client=cli and blocks concurrent message sends with 409!
        let locked_detail: Value = client
            .get(format!("{base}/api/threads/cli-sync-test-1"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(locked_detail["status"], json!("running"));
        assert_eq!(locked_detail["running_client"], json!("cli"));

        let conflict = client
            .post(format!("{base}/api/threads/cli-sync-test-1/messages"))
            .header("X-OneAI-IPC-Token", &ipc_token)
            .json(&json!({ "prompt": "concurrent msg" }))
            .send()
            .await
            .unwrap();
        assert_eq!(conflict.status(), StatusCode::CONFLICT);

        let _ = child.kill();
        let _ = child.wait();
        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn test_get_thread_compact_mode_bundles_artifacts_and_strips_hidden_tool_blobs() {
        let tmp = std::env::temp_dir().join(format!("oneai-compact-thr-{}", random_hex(4)));
        let ws = tmp.join("ws");
        fs::create_dir_all(&ws).unwrap();
        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:0".into());
        let proj = state.store.add_project(&ws.to_string_lossy(), Some("demo")).unwrap();
        state.store.save_thread(json!({
            "id": "thr-fast",
            "project_id": proj["id"],
            "project_name": "demo",
            "title": "Fast switch",
            "workspace_path": ws.to_string_lossy(),
            "turns": 2
        }));
        let sess = state.store.session_dir_for("thr-fast");
        let big_img = format!("data:image/png;base64,{}", "A".repeat(4096));
        let big_out = "x".repeat(4096);
        let hist = json!([
            {
                "kind": "user",
                "text": "check screenshot",
                "images": [{ "name": "u.png", "mime_type": "image/png", "data_url": "data:image/png;base64,USER" }]
            },
            {
                "kind": "turn",
                "turn": 1,
                "text": "",
                "thoughts": "internal reasoning",
                "tools": [{
                    "kind": "view_image",
                    "cmd": "view_image shot.png",
                    "summary": "Inspect screenshot",
                    "exit": 0,
                    "duration": "0.1s",
                    "output": big_out,
                    "image_data_url": big_img
                }]
            },
            {
                "kind": "turn",
                "turn": 2,
                "text": "Looks good!",
                "thoughts": "final thoughts",
                "tools": []
            }
        ]);
        fs::write(sess.join("ui_history.json"), serde_json::to_string(&hist).unwrap()).unwrap();
        let art_dir = artifacts_dir_for(&sess);
        fs::write(art_dir.join("report.md"), "# Report\n").unwrap();

        let resp = h_get_thread(
            State(state.clone()),
            AxPath("thr-fast".into()),
            Query(GetThreadQuery {
                compact: true,
                include_thoughts: false,
                include_artifacts: true,
            }),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let compact: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(compact["history_compact"], json!(true));
        assert_eq!(compact["history"].as_array().unwrap().len(), 3);
        assert_eq!(compact["history"][0]["images"][0]["data_url"], json!("data:image/png;base64,USER"));
        assert!(compact["history"][1].get("thoughts").is_none());
        assert!(compact["history"][1]["tools"][0].get("output").is_none());
        assert!(compact["history"][1]["tools"][0].get("image_data_url").is_none());
        assert_eq!(compact["history"][1]["tools"][0]["summary"], json!("Inspect screenshot"));
        assert_eq!(compact["history"][1]["tools"][0]["exit"], json!(0));
        assert_eq!(compact["history"][2]["text"], json!("Looks good!"));
        assert_eq!(compact["artifacts"].as_array().unwrap().len(), 1);
        assert_eq!(compact["artifacts"][0]["name"], json!("report.md"));

        let resp_full = h_get_thread(
            State(state.clone()),
            AxPath("thr-fast".into()),
            Query(GetThreadQuery::default()),
        )
        .await;
        let body_full = axum::body::to_bytes(resp_full.into_body(), 1024 * 1024).await.unwrap();
        let full: Value = serde_json::from_slice(&body_full).unwrap();
        assert!(full.get("history_compact").is_none());
        assert_eq!(full["history"][1]["thoughts"], json!("internal reasoning"));
        assert_eq!(full["history"][1]["tools"][0]["image_data_url"], json!(big_img));
        assert_eq!(full["history"][1]["tools"][0]["output"], json!(big_out));

        let app = build_router(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = crate::transport::build_standard_local_client(5);
        let pre_resp = http
            .request(reqwest::Method::OPTIONS, format!("http://{addr}/api/threads/thr-fast"))
            .header("origin", "tauri://localhost")
            .header("access-control-request-method", "GET")
            .header("access-control-request-headers", "x-oneai-ipc-token")
            .send()
            .await
            .unwrap();
        assert_eq!(
            pre_resp
                .headers()
                .get("access-control-max-age")
                .and_then(|v| v.to_str().ok()),
            Some("600")
        );
        for qs in [
            "compact=1&include_thoughts=0&include_artifacts=1",
            "compact=true&include_thoughts=false&include_artifacts=true",
        ] {
            let get_resp = http
                .get(format!("http://{addr}/api/threads/thr-fast?{qs}"))
                .header("x-oneai-ipc-token", &state.ipc_token)
                .send()
                .await
                .unwrap();
            assert_eq!(get_resp.status(), StatusCode::OK, "query {qs} should succeed");
            let parsed: Value = get_resp.json().await.unwrap();
            assert_eq!(parsed["history_compact"], json!(true));
            assert!(parsed["history"][1].get("thoughts").is_none());
            assert_eq!(parsed["artifacts"].as_array().unwrap().len(), 1);
        }
        srv.abort();

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_sep1865_mcp_apps_http_lifecycle_csp_and_visibility() {
        const DEMO_MCP_APP: &str = r#"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
  case "$line" in
    *'"initialize"'*)
      r='{"protocolVersion":"2025-06-18","capabilities":{"tools":{},"resources":{}}}'
      ;;
    *'"tools/list"'*)
      r='{"tools":[{"name":"open_studio","description":"Open 3D studio","annotations":{"readOnlyHint":true},"_meta":{"ui":{"resourceUri":"ui://demo/app.html"},"com.google.antigravity/ui":{"entrypoints":[{"type":"aux_pane","title":"Demo Studio"}]}}},{"name":"app_poll","description":"App heartbeat","_meta":{"ui":{"visibility":["app"]}}},{"name":"model_only","description":"Hidden from app","_meta":{"ui":{"visibility":["model"]}}}]}'
      ;;
    *'"resources/list"'*)
      r='{"resources":[{"uri":"ui://demo/app.html","name":"Demo Studio","mimeType":"text/html;profile=mcp-app","_meta":{"ui":{"prefersBorder":false}}}]}'
      ;;
    *'"resources/read"'*)
      r='{"contents":[{"uri":"ui://demo/app.html","mimeType":"text/html;profile=mcp-app","text":"<!doctype html><html><body>MCP_APP_HTML_OK</body></html>","_meta":{"ui":{"prefersBorder":false,"csp":{"connectDomains":["https://api.example.com","http://127.0.0.1:4110"]},"permissions":{"clipboardWrite":{}}}}}]}'
      ;;
    *'"open_studio"'*)
      r='{"content":[{"type":"text","text":"Studio opened"}],"structuredContent":{"build_id":"demo-1","parts":3},"isError":false}'
      ;;
    *'"app_poll"'*)
      r='{"content":[{"type":"text","text":"rev 7"}],"structuredContent":{"revision":7},"isError":false}'
      ;;
    *'"model_only"'*)
      r='{"content":[{"type":"text","text":"should not run"}],"isError":false}'
      ;;
    *) continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

        let tmp = std::env::temp_dir().join(format!("oneai-mcpapp-http-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let xdg = tmp.join("xdg");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(xdg.join("ofch")).unwrap();
        fs::write(
            xdg.join("ofch/mcp.json"),
            json!({
                "mcpServers": {
                    "demo": {
                        "command": "/bin/sh",
                        "args": ["-c", DEMO_MCP_APP]
                    }
                }
            })
            .to_string(),
        )
        .unwrap();

        let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", &xdg);
        ofch_core::mcp::clear_known_tools_cache();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ipc_tok = random_hex(32);
        let state = AppState::new(Some(tmp.join("desk")), ipc_tok.clone(), format!("http://{addr}"));
        let mut settings = Map::new();
        settings.insert("trust_mode".into(), json!(true));
        state.store.update_settings(&settings);

        let proj = state.store.add_project(&ws.to_string_lossy(), Some("ws")).unwrap();
        let req_thr: ThreadCreateReq =
            serde_json::from_value(json!({ "project_id": proj["id"], "workspace_mode": "local" })).unwrap();
        assert_eq!(h_create_thread(State(state.clone()), Json(req_thr)).await.status(), StatusCode::OK);
        let tid = state.store.list_threads()[0]["id"].as_str().unwrap().to_string();

        let app = build_router(state.clone());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = reqwest::Client::new();

        // 1. Catalog discovers `open_studio` and excludes app-only `app_poll`
        let cat: Value = http
            .get(format!("http://{addr}/api/mcp/apps/catalog"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let apps = cat["apps"].as_array().unwrap();
        assert_eq!(apps.len(), 1, "expected 1 UI app in catalog: {cat}");
        assert_eq!(apps[0]["server"], "demo");
        assert_eq!(apps[0]["tool"], "open_studio");
        assert_eq!(apps[0]["title"], "Demo Studio");
        assert_eq!(apps[0]["prefers_pane"], true);

        // 2. Launch opens the view and persists it in the thread
        let launched: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/mcp-apps/launch"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "server": "demo", "tool": "open_studio", "arguments": { "tab": "design" } }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let vid = launched["view"]["id"].as_str().unwrap().to_string();
        assert_eq!(launched["view"]["status"], "ready");
        assert_eq!(launched["view"]["result"]["structuredContent"]["build_id"], "demo-1");

        // 3. Prepare returns scoped render_url + sanitized CSP + permissions
        let prepared: Value = http
            .post(format!("http://{addr}/api/threads/{tid}/mcp-apps/{vid}/prepare"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let render_url = prepared["render_url"].as_str().unwrap();
        assert!(render_url.contains("/api/mcp/apps/render/") && render_url.contains("view_token="));
        assert_eq!(prepared["prefers_border"], false);
        assert_eq!(prepared["permissions"], json!({ "clipboardWrite": {} }));
        assert_eq!(prepared["csp"]["connectDomains"], json!(["https://api.example.com"]));

        // 4. Scoped render_url serves HTML with strict HTTP CSP; bad token & master IPC query token are rejected
        let r_ok = http.get(render_url).send().await.unwrap();
        assert_eq!(r_ok.status().as_u16(), 200);
        let csp = r_ok.headers().get(header::CONTENT_SECURITY_POLICY).unwrap().to_str().unwrap().to_string();
        assert!(csp.contains("default-src 'none'"), "{csp}");
        assert!(csp.contains("connect-src https://api.example.com;"), "{csp}");
        assert!(!csp.contains("127.0.0.1:4110"), "loopback must be stripped from CSP: {csp}");
        assert!(r_ok.text().await.unwrap().contains("MCP_APP_HTML_OK"));

        let render_base = render_url.split('?').next().unwrap();
        let r_bad = http.get(format!("{render_base}?view_token=wrong")).send().await.unwrap();
        assert_eq!(r_bad.status().as_u16(), 401);
        let r_master = http.get(format!("{render_base}?ipc_token={ipc_tok}")).send().await.unwrap();
        assert_eq!(r_master.status().as_u16(), 401, "master ipc_token must never work in render URL query");

        // 5. Sandboxed iframe (Origin: null) is blocked from calling daemon APIs directly
        let r_origin_null = http
            .post(format!("http://{addr}/api/threads/{tid}/mcp-apps/{vid}/rpc"))
            .header(header::ORIGIN, "null")
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "method": "tools/call", "params": { "name": "app_poll", "arguments": {} } }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_origin_null.status().as_u16(), 403);

        // 6. Host RPC proxy runs app-only tools and blocks model-only tools
        let r_app_call = http
            .post(format!("http://{addr}/api/threads/{tid}/mcp-apps/{vid}/rpc"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "method": "tools/call", "params": { "name": "app_poll", "arguments": {} } }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_app_call.status().as_u16(), 200);
        let app_body: Value = r_app_call.json().await.unwrap();
        assert_eq!(app_body["result"]["structuredContent"]["revision"], 7);

        let r_model_only = http
            .post(format!("http://{addr}/api/threads/{tid}/mcp-apps/{vid}/rpc"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .json(&json!({ "method": "tools/call", "params": { "name": "model_only", "arguments": {} } }))
            .send()
            .await
            .unwrap();
        assert_eq!(r_model_only.status().as_u16(), 403, "model-only tool must be rejected from app RPC proxy");

        // 7. Delete closes the view
        let r_del = http
            .delete(format!("http://{addr}/api/threads/{tid}/mcp-apps/{vid}"))
            .header("x-oneai-ipc-token", &ipc_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(r_del.status().as_u16(), 200);

        state.mcp_apps.close_all();
        srv.abort();
        if let Some(prev) = prev_xdg {
            std::env::set_var("XDG_CONFIG_HOME", prev);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
