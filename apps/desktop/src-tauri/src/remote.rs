//! Outbound encrypted Remote Relay bridge for One AI Company Harness (Desktop <-> Mobile).
//!
//! Architecture & Security Invariants:
//! - Maintains a single outbound TLS WebSocket from this Mac to `oneai-relay`
//!   (`wss://<relay>/ws/remote/host`) authenticated with the user's One AI Cloud session JWT.
//!   Works behind NAT/firewalls with zero port forwarding or inbound listeners.
//! - Forwards ONLY safe live thread/run SSE events to connected paired phones.
//! - Dispatches incoming mobile RPC calls strictly against an explicit allowlist of
//!   local Axum endpoints (NEVER exposes settings/secrets, cloud signout, or arbitrary paths).

use crate::models::DEFAULT_RELAY_URL;
use crate::server::AppState;
use crate::store::random_hex;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Map, Value};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, Notify};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message as WsMessage;

const FORWARDED_SSE_TYPES: &[&str] = &[
    "turn_start",
    "tool_start",
    "tool_output",
    "tool_end",
    "steps_updated",
    "turn_end",
    "final",
    "error",
    "aborted",
    "timers_changed",
    "timer_fired",
    "artifacts_changed",
    "threads_changed",
    "thread_updated",
];

pub struct RemoteBridge {
    pub host_id: String,
    pub host_name: String,
    connected: AtomicBool,
    connected_clients: AtomicUsize,
    last_error: Mutex<String>,
    wakeup: Notify,
}

impl RemoteBridge {
    pub fn new(host_id: String, host_name: String) -> Self {
        Self {
            host_id,
            host_name,
            connected: AtomicBool::new(false),
            connected_clients: AtomicUsize::new(0),
            last_error: Mutex::new(String::new()),
            wakeup: Notify::new(),
        }
    }

    pub fn notify_change(&self) {
        self.wakeup.notify_waiters();
    }

    pub fn set_connected(&self, val: bool) {
        self.connected.store(val, Ordering::SeqCst);
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    pub fn set_clients(&self, count: usize) {
        self.connected_clients.store(count, Ordering::SeqCst);
    }

    pub fn clients_count(&self) -> usize {
        self.connected_clients.load(Ordering::SeqCst)
    }

    pub fn set_error(&self, err: impl Into<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = err.into();
        }
    }

    pub fn last_error(&self) -> String {
        self.last_error.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn status_json(&self, settings: &Map<String, Value>) -> Value {
        let enabled = settings
            .get("remote_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let signed_in = !settings
            .get("cloud_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .is_empty();
        json!({
            "enabled": enabled,
            "signed_in": signed_in,
            "connected": self.is_connected(),
            "connected_clients": self.clients_count(),
            "host_id": self.host_id,
            "host_name": self.host_name,
            "relay_url": resolve_relay_url(settings),
            "last_error": self.last_error(),
        })
    }
}

pub fn detect_host_name() -> String {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("scutil").args(["--get", "ComputerName"]).output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return s;
                }
            }
        }
    }
    if let Ok(out) = Command::new("hostname").arg("-s").output() {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    "Desktop Harness".into()
}

pub fn ensure_persistent_host_id(store: &crate::store::DeskStore) -> String {
    let cur = store.get_non_secret_settings();
    if let Some(existing) = cur
        .get("remote_host_id")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return existing;
    }
    let fresh = format!("mac-{}", random_hex(6));
    let mut patch = Map::new();
    patch.insert("remote_host_id".into(), Value::String(fresh.clone()));
    store.update_settings(&patch);
    fresh
}

pub fn resolve_relay_url(settings: &Map<String, Value>) -> String {
    if let Ok(env_url) = std::env::var("ONEAI_RELAY_URL") {
        let trimmed = env_url.trim().trim_end_matches('/').to_string();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    settings
        .get("remote_relay_url")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_RELAY_URL.to_string())
}

fn urlencode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

fn validate_segment<'a>(raw: Option<&'a str>, field: &str) -> Result<&'a str, (u16, String)> {
    let s = raw.unwrap_or("").trim();
    if s.is_empty() || s.len() > 128 {
        return Err((400, format!("Missing or invalid '{field}'")));
    }
    if s.contains('/')
        || s.contains('\\')
        || s.contains("..")
        || s.contains('?')
        || s.contains('#')
        || s.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err((400, format!("Invalid characters in '{field}'")));
    }
    Ok(s)
}

pub fn validate_relay_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    ofch_core::validate::validate_external_http_url(trimmed, true)?;
    Ok(trimmed.to_string())
}

pub fn relay_url_to_ws_base(raw: &str) -> Result<String, String> {
    let clean = validate_relay_url(raw)?;
    if let Some(rest) = clean.strip_prefix("https://") {
        Ok(format!("wss://{rest}"))
    } else if let Some(rest) = clean.strip_prefix("http://") {
        Ok(format!("ws://{rest}"))
    } else {
        Err("Unsupported relay URL scheme: only https:// (or loopback http://) is allowed.".into())
    }
}

fn build_relay_http_client(relay_url: &str, timeout_secs: u64) -> reqwest::Client {
    if relay_url.starts_with("http://") {
        crate::transport::build_standard_local_client(timeout_secs)
    } else if crate::transport::should_enforce_gts_spki_pin(relay_url) {
        crate::transport::build_pinned_tls_client(crate::transport::ONEAI_CLOUD_SPKI_PINS, timeout_secs)
    } else {
        crate::transport::build_standard_https_tls13_client(timeout_secs)
    }
}

/// Call `POST <relay_url>/api/v1/remote/pair/start` to mint a single-use 6-char pairing code.
pub async fn start_pairing(state: &Arc<AppState>) -> Result<Value, (u16, String)> {
    let settings = state.store.get_settings(false);
    let token = settings
        .get("cloud_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() {
        return Err((
            401,
            "Sign in to One AI Cloud first before pairing a mobile companion.".into(),
        ));
    }

    // Ensure remote bridge is enabled and nudged online immediately
    if !settings
        .get("remote_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
    {
        let mut p = Map::new();
        p.insert("remote_enabled".into(), json!(true));
        state.store.update_settings(&p);
        state.remote.notify_change();
    }

    let relay_url = validate_relay_url(&resolve_relay_url(&settings)).map_err(|e| (400, e))?;
    let http = build_relay_http_client(&relay_url, 15);
    let resp = http
        .post(format!("{relay_url}/api/v1/remote/pair/start"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({
            "host_id": state.remote.host_id,
            "host_name": state.remote.host_name,
            "platform": "macos",
            "app_version": env!("CARGO_PKG_VERSION"),
        }))
        .send()
        .await
        .map_err(|e| (502, format!("Could not reach One AI Remote Relay: {e}")))?;

    let status = resp.status().as_u16();
    let body_text = resp.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body_text).unwrap_or_else(|_| json!({ "detail": body_text }));
    if !(200..300).contains(&status) {
        let msg = parsed
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("Remote Relay rejected pairing request")
            .to_string();
        return Err((status, msg));
    }
    Ok(parsed)
}

/// Call `GET <relay_url>/api/v1/remote/devices` to list active paired phones for this user.
pub async fn list_paired_devices(state: &Arc<AppState>) -> Result<Value, (u16, String)> {
    let settings = state.store.get_settings(false);
    let token = settings
        .get("cloud_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() {
        return Err((401, "Sign in to One AI Cloud first.".into()));
    }
    let relay_url = validate_relay_url(&resolve_relay_url(&settings)).map_err(|e| (400, e))?;
    let http = build_relay_http_client(&relay_url, 15);
    let resp = http
        .get(format!("{relay_url}/api/v1/remote/devices"))
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await
        .map_err(|e| (502, format!("Could not reach One AI Remote Relay: {e}")))?;

    let status = resp.status().as_u16();
    let body_text = resp.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body_text).unwrap_or_else(|_| json!({ "detail": body_text }));
    if !(200..300).contains(&status) {
        let msg = parsed
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("Remote Relay failed listing paired devices")
            .to_string();
        return Err((status, msg));
    }
    Ok(parsed)
}

/// Call `POST <relay_url>/api/v1/remote/devices/{jti}/revoke` to revoke a paired phone immediately.
pub async fn revoke_paired_device(state: &Arc<AppState>, jti: &str) -> Result<Value, (u16, String)> {
    let clean_jti = validate_segment(Some(jti), "jti")?;
    let settings = state.store.get_settings(false);
    let token = settings
        .get("cloud_token")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if token.is_empty() {
        return Err((401, "Sign in to One AI Cloud first.".into()));
    }
    let relay_url = validate_relay_url(&resolve_relay_url(&settings)).map_err(|e| (400, e))?;
    let http = build_relay_http_client(&relay_url, 15);
    let resp = http
        .post(format!("{relay_url}/api/v1/remote/devices/{clean_jti}/revoke"))
        .header("Authorization", format!("Bearer {token}"))
        .json(&json!({}))
        .send()
        .await
        .map_err(|e| (502, format!("Could not reach One AI Remote Relay: {e}")))?;

    let status = resp.status().as_u16();
    let body_text = resp.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body_text).unwrap_or_else(|_| json!({ "detail": body_text }));
    if !(200..300).contains(&status) {
        let msg = parsed
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("Remote Relay failed revoking paired device")
            .to_string();
        return Err((status, msg));
    }
    state.broadcast(json!({ "type": "remote_changed" }));
    Ok(parsed)
}

/// Strictly allowlisted RPC dispatcher targeting the in-process localhost Axum server.
pub async fn dispatch_remote_rpc(
    http: &reqwest::Client,
    daemon_url: &str,
    ipc_token: &str,
    action: &str,
    params: &Value,
) -> Result<Value, (u16, String)> {
    let base = daemon_url.trim_end_matches('/');
    let (method, path, body): (reqwest::Method, String, Option<Value>) = match action {
        "health" => (reqwest::Method::GET, "/api/health".into(), None),
        "models" => (reqwest::Method::GET, "/api/models".into(), None),
        "list_projects" => (reqwest::Method::GET, "/api/projects".into(), None),
        "list_threads" => (reqwest::Method::GET, "/api/threads".into(), None),
        "get_thread" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::GET, format!("/api/threads/{tid}"), None)
        }
        "create_thread" => (reqwest::Method::POST, "/api/threads".into(), Some(params.clone())),
        "patch_thread" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let patch = if let Some(inner) = params.get("patch").filter(|v| v.is_object()) {
                inner.clone()
            } else {
                let mut m = params.as_object().cloned().unwrap_or_default();
                m.remove("thread_id");
                Value::Object(m)
            };
            (reqwest::Method::PATCH, format!("/api/threads/{tid}"), Some(patch))
        }
        "delete_thread" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::DELETE, format!("/api/threads/{tid}"), None)
        }
        "send_message" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let mut m = Map::new();
            m.insert(
                "prompt".into(),
                Value::String(params.get("prompt").and_then(|v| v.as_str()).unwrap_or("").into()),
            );
            m.insert(
                "mode".into(),
                Value::String(params.get("mode").and_then(|v| v.as_str()).unwrap_or("send").into()),
            );
            if let Some(model) = params.get("model").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                m.insert("model".into(), Value::String(model.into()));
            }
            if let Some(effort) = params.get("effort").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
                m.insert("effort".into(), Value::String(effort.into()));
            }
            (
                reqwest::Method::POST,
                format!("/api/threads/{tid}/messages"),
                Some(Value::Object(m)),
            )
        }
        "delete_queued" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let idx = params
                .get("index")
                .or_else(|| params.get("idx"))
                .and_then(|v| v.as_u64())
                .ok_or_else(|| (400, "Missing numeric 'index'".into()))?;
            (reqwest::Method::DELETE, format!("/api/threads/{tid}/queued/{idx}"), None)
        }
        "abort_thread" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::POST, format!("/api/threads/{tid}/abort"), Some(json!({})))
        }
        "list_timers" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::GET, format!("/api/threads/{tid}/timers"), None)
        }
        "wake_timer" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let timer_id = validate_segment(params.get("timer_id").and_then(|v| v.as_str()), "timer_id")?;
            (
                reqwest::Method::POST,
                format!("/api/threads/{tid}/timers/{timer_id}/wake"),
                Some(json!({})),
            )
        }
        "cancel_timer" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let timer_id = validate_segment(params.get("timer_id").and_then(|v| v.as_str()), "timer_id")?;
            (
                reqwest::Method::DELETE,
                format!("/api/threads/{tid}/timers/{timer_id}"),
                None,
            )
        }
        "clear_steps" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::DELETE, format!("/api/threads/{tid}/steps"), None)
        }
        "list_artifacts" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            (reqwest::Method::GET, format!("/api/threads/{tid}/artifacts"), None)
        }
        "get_artifact" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let name = params
                .get("name")
                .and_then(|v| v.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| (400, "Missing artifact 'name'".into()))?;
            let mut q = format!("name={}", urlencode_component(name));
            if let Some(v) = params.get("v").or_else(|| params.get("version")).and_then(|n| n.as_u64()) {
                q.push_str(&format!("&v={v}"));
            }
            (reqwest::Method::GET, format!("/api/threads/{tid}/artifacts/item?{q}"), None)
        }
        "get_terminal" => {
            let tid = validate_segment(params.get("thread_id").and_then(|v| v.as_str()), "thread_id")?;
            let tab = params.get("tab").and_then(|v| v.as_str()).unwrap_or("shell");
            let safe_tab = match tab {
                "shell" | "bash" | "logs" | "events" => tab,
                _ => "shell",
            };
            (
                reqwest::Method::GET,
                format!("/api/threads/{tid}/terminal?tab={safe_tab}"),
                None,
            )
        }
        "run_terminal" => {
            return Err((
                403,
                "Direct unsandboxed shell execution is disabled over the remote bridge. Ask the sandboxed thread agent via send_message instead.".into(),
            ));
        }
        "voice_config" => (reqwest::Method::GET, "/api/voice/config".into(), None),
        "voice_ephemeral_token" => (
            reqwest::Method::POST,
            "/api/voice/ephemeral-token".into(),
            Some(json!({})),
        ),
        other => {
            return Err((
                403,
                format!("RPC action '{other}' is not allowed over the remote bridge."),
            ));
        }
    };

    let mut req = http
        .request(method, format!("{base}{path}"))
        .header("X-OneAI-IPC-Token", ipc_token);
    if let Some(b) = body {
        req = req.json(&b);
    }

    let resp = req
        .send()
        .await
        .map_err(|e| (502, format!("Local harness IPC error: {e}")))?;
    let status = resp.status().as_u16();
    let txt = resp.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "text": txt }));
    if (200..300).contains(&status) {
        Ok(parsed)
    } else {
        let msg = parsed
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("Local harness returned an error")
            .to_string();
        Err((status, msg))
    }
}

/// Spawn the background outbound WebSocket bridge supervisor.
pub fn spawn_remote_bridge(state: Arc<AppState>) {
    tokio::spawn(async move {
        let local_http = crate::transport::build_standard_local_client(30);
        let mut backoff_secs: u64 = 2;

        loop {
            let settings = state.store.get_settings(false);
            let enabled = settings
                .get("remote_enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let token = settings
                .get("cloud_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();

            if !enabled || token.is_empty() {
                let was_conn = state.remote.is_connected();
                state.remote.set_connected(false);
                state.remote.set_clients(0);
                state.remote.set_error("");
                if was_conn {
                    state.broadcast(json!({ "type": "remote_changed" }));
                }
                backoff_secs = 2;
                tokio::select! {
                    _ = state.remote.wakeup.notified() => {}
                    _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                }
                continue;
            }

            let relay_url = resolve_relay_url(&settings);
            let ws_base = match relay_url_to_ws_base(&relay_url) {
                Ok(b) => b,
                Err(e) => {
                    state.remote.set_connected(false);
                    state.remote.set_error(format!("Blocked unsafe relay URL: {e}"));
                    tokio::select! {
                        _ = state.remote.wakeup.notified() => {}
                        _ = tokio::time::sleep(Duration::from_secs(5)) => {}
                    }
                    continue;
                }
            };
            let ws_url = format!(
                "{ws_base}/ws/remote/host?host_id={}&host_name={}&platform=macos&app_version={}",
                urlencode_component(&state.remote.host_id),
                urlencode_component(&state.remote.host_name),
                urlencode_component(env!("CARGO_PKG_VERSION")),
            );

            let mut ws_req = match ws_url.as_str().into_client_request() {
                Ok(r) => r,
                Err(e) => {
                    state.remote.set_error(format!("Invalid relay URL: {e}"));
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            if let Ok(hv) = HeaderValue::from_str(&format!("Bearer {token}")) {
                ws_req.headers_mut().insert("Authorization", hv);
            }

            let connector = crate::transport::build_ws_tls_connector(&ws_url);
            match tokio_tungstenite::connect_async_tls_with_config(ws_req, None, false, Some(connector)).await {
                Ok((ws_stream, _)) => {
                    backoff_secs = 2;
                    state.remote.set_connected(true);
                    state.remote.set_error("");
                    state.broadcast(json!({ "type": "remote_changed" }));

                    let (mut ws_write, mut ws_read) = ws_stream.split();
                    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<String>();
                    let mut sse_rx = state.sse_tx.subscribe();
                    let mut ping_interval = tokio::time::interval(Duration::from_secs(20));
                    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                    loop {
                        tokio::select! {
                            Some(payload) = out_rx.recv() => {
                                if ws_write.send(WsMessage::Text(payload)).await.is_err() {
                                    break;
                                }
                            }
                            sse_ev = sse_rx.recv() => {
                                match sse_ev {
                                    Ok(ev) => {
                                        let etype = ev.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                        if FORWARDED_SSE_TYPES.contains(&etype) {
                                            let frame = json!({ "type": "event", "event": ev }).to_string();
                                            if ws_write.send(WsMessage::Text(frame)).await.is_err() {
                                                break;
                                            }
                                        }
                                    }
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break,
                                }
                            }
                            _ = ping_interval.tick() => {
                                let ping = json!({ "type": "ping" }).to_string();
                                if ws_write.send(WsMessage::Text(ping)).await.is_err() {
                                    break;
                                }
                            }
                            _ = state.remote.wakeup.notified() => {
                                let fresh = state.store.get_settings(false);
                                let still_enabled = fresh.get("remote_enabled").and_then(|v| v.as_bool()).unwrap_or(true);
                                let fresh_tok = fresh.get("cloud_token").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
                                let fresh_url = resolve_relay_url(&fresh);
                                if !still_enabled || fresh_tok != token || fresh_url != relay_url {
                                    let _ = ws_write.send(WsMessage::Close(None)).await;
                                    break;
                                }
                            }
                            incoming = ws_read.next() => {
                                match incoming {
                                    Some(Ok(WsMessage::Text(text))) => {
                                        if let Ok(msg) = serde_json::from_str::<Value>(&text) {
                                            let mtype = msg.get("type").and_then(|v| v.as_str()).unwrap_or("");
                                            match mtype {
                                                "host_registered" | "clients_changed" | "pong" => {
                                                    if let Some(cnt) = msg.get("connected_clients").and_then(|v| v.as_u64()) {
                                                        state.remote.set_clients(cnt as usize);
                                                        state.broadcast(json!({ "type": "remote_changed" }));
                                                    }
                                                }
                                                "rpc" => {
                                                    let req_id = msg.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                                    let action = msg.get("action").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                                    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                                                    let http_c = local_http.clone();
                                                    let d_url = state.daemon_url.clone();
                                                    let ipc_t = state.ipc_token.clone();
                                                    let reply_tx = out_tx.clone();
                                                    tokio::spawn(async move {
                                                        let frame = match dispatch_remote_rpc(&http_c, &d_url, &ipc_t, &action, &params).await {
                                                            Ok(data) => json!({
                                                                "type": "rpc_result",
                                                                "id": req_id,
                                                                "ok": true,
                                                                "data": data,
                                                            }),
                                                            Err((status, err)) => json!({
                                                                "type": "rpc_result",
                                                                "id": req_id,
                                                                "ok": false,
                                                                "status": status,
                                                                "error": err,
                                                            }),
                                                        };
                                                        let _ = reply_tx.send(frame.to_string());
                                                    });
                                                }
                                                _ => {}
                                            }
                                        }
                                    }
                                    Some(Ok(WsMessage::Ping(p))) => {
                                        let _ = ws_write.send(WsMessage::Pong(p)).await;
                                    }
                                    Some(Ok(WsMessage::Close(_))) | Some(Err(_)) | None => {
                                        break;
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }

                    state.remote.set_connected(false);
                    state.remote.set_clients(0);
                    state.broadcast(json!({ "type": "remote_changed" }));
                }
                Err(err) => {
                    state.remote.set_connected(false);
                    state.remote.set_clients(0);
                    state.remote.set_error(format!("Relay unreachable: {err}"));
                    state.broadcast(json!({ "type": "remote_changed" }));
                }
            }

            tokio::select! {
                _ = state.remote.wakeup.notified() => {
                    backoff_secs = 2;
                }
                _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {
                    backoff_secs = (backoff_secs * 2).min(15);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::build_router;
    use std::fs;

    #[tokio::test]
    async fn test_remote_rpc_allowlist_and_path_traversal_blocked() {
        let tmp = std::env::temp_dir().join(format!("oneai-remote-test-{}", random_hex(4)));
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

        // 1. Allowed action: health & list_threads succeed
        let h = dispatch_remote_rpc(&http, &base, &ipc_tok, "health", &json!({}))
            .await
            .expect("health should succeed");
        assert_eq!(h["ok"], true);

        let threads = dispatch_remote_rpc(&http, &base, &ipc_tok, "list_threads", &json!({}))
            .await
            .expect("list_threads should succeed");
        assert!(threads.is_array());

        // 2. Disallowed actions strictly blocked with 403 (including unsandboxed run_terminal)
        for forbidden in [
            "get_settings",
            "patch_settings",
            "cloud_signout",
            "get_raw_secrets",
            "run_terminal",
        ] {
            let err = dispatch_remote_rpc(&http, &base, &ipc_tok, forbidden, &json!({}))
                .await
                .expect_err("forbidden action must fail");
            assert_eq!(err.0, 403, "action {forbidden} should return 403");
        }

        // 3. Path traversal in thread_id rejected with 400
        let trav = dispatch_remote_rpc(
            &http,
            &base,
            &ipc_tok,
            "get_thread",
            &json!({ "thread_id": "../settings" }),
        )
        .await
        .expect_err("path traversal must fail");
        assert_eq!(trav.0, 400);

        srv.abort();
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_relay_url_blocks_non_loopback_plaintext_http() {
        assert_eq!(
            relay_url_to_ws_base("https://relay.oneai.company/").unwrap(),
            "wss://relay.oneai.company"
        );
        assert_eq!(
            relay_url_to_ws_base("http://127.0.0.1:8787").unwrap(),
            "ws://127.0.0.1:8787"
        );
        assert_eq!(
            relay_url_to_ws_base("http://localhost:8787/").unwrap(),
            "ws://localhost:8787"
        );
        assert!(relay_url_to_ws_base("http://evil.example.com").is_err());
        assert!(relay_url_to_ws_base("http://10.0.0.5:8080").is_err());
        assert!(relay_url_to_ws_base("ws://evil.example.com").is_err());
        assert!(relay_url_to_ws_base("relay.evil.com").is_err());
    }
}
