//! Native Rust Gemini Live API voice relay for One AI Harness.
//!
//! Routes hands-free Voice Director sessions through One AI Remote Relay (`mode = "cloud"`):
//! - Authenticates using the user's One AI Cloud session JWT (`Authorization: Bearer ...`)
//!   stored in macOS Keychain — zero raw Vertex/API keys on laptops.
//! - Server (`oneai-relay`) injects Voice Director system instructions & tool schemas from a
//!   lightweight `clientInit` frame so zero proprietary prompts ever live in the open-source client.
//! - Also retains optional direct BYOK `vertex` / `api_key` fallback relays for advanced setups.

use crate::remote::resolve_relay_url;
use axum::extract::ws::{CloseFrame as AxCloseFrame, Message as AxWsMsg, WebSocket as AxWebSocket};
use chrono::{Duration as ChronoDuration, Utc};
use futures_util::{SinkExt, StreamExt};
use rustls::RootCertStore;
use serde_json::{json, Value};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::Message as TungMsg;
use tokio_tungstenite::Connector;

const VOICES: &[&str] = &["Aoede", "Puck", "Charon", "Kore", "Fenrir", "Leda", "Orus", "Zephyr"];
const DEFAULT_VOICE_FALLBACK_MODEL: &str = "gemini-live-2.5-flash-native-audio";

#[derive(Clone)]
pub struct VoiceRelay {
    http: reqwest::Client,
    vertex_token_cache: Arc<Mutex<(Option<Instant>, String, String)>>, // (expires_at, account_key, token)
}

impl VoiceRelay {
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(20))
            .no_proxy()
            .build()
            .expect("Failed to build voice HTTP client");
        Self {
            http,
            vertex_token_cache: Arc::new(Mutex::new((None, String::new(), String::new()))),
        }
    }

    pub fn invalidate_vertex_token(&self) {
        if let Ok(mut g) = self.vertex_token_cache.lock() {
            *g = (None, String::new(), String::new());
        }
    }

    pub fn resolve_voice_config(&self, settings: &Value, remote_voice: Option<&Value>) -> Value {
        let cloud_token = settings
            .get("cloud_token")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let has_cloud = !cloud_token.is_empty();
        let api_key = resolve_api_key(settings, None);
        let project = resolve_vertex_project(settings);
        let fallback_location = resolve_vertex_location(settings, None);
        let location = remote_voice
            .and_then(|v| v.get("location"))
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "global")
            .unwrap_or(fallback_location);
        let has_api_key = !api_key.is_empty();
        let has_vertex = !project.is_empty();
        let default_auth_mode = if has_cloud {
            "cloud"
        } else if has_vertex {
            "vertex"
        } else if has_api_key {
            "api_key"
        } else {
            "cloud"
        };

        let fallback_models = json!([
            { "id": DEFAULT_VOICE_FALLBACK_MODEL, "label": "Gemini 2.5 Flash Native Audio" }
        ]);
        let cloud_models = remote_voice
            .and_then(|v| v.get("models"))
            .filter(|v| v.as_array().map(|a| !a.is_empty()).unwrap_or(false))
            .cloned()
            .unwrap_or_else(|| fallback_models.clone());
        let cloud_default = remote_voice
            .and_then(|v| v.get("default_model"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                cloud_models
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|m| m.get("id"))
                    .and_then(|v| v.as_str())
            })
            .unwrap_or(DEFAULT_VOICE_FALLBACK_MODEL)
            .to_string();
        let voices = remote_voice
            .and_then(|v| v.get("voices"))
            .filter(|v| v.as_array().map(|a| !a.is_empty()).unwrap_or(false))
            .cloned()
            .unwrap_or_else(|| json!(VOICES));

        json!({
            "default_auth_mode": default_auth_mode,
            "has_cloud": has_cloud,
            "has_api_key": has_api_key,
            "has_vertex": has_vertex,
            "vertex_project": if has_vertex { Value::String(project) } else { Value::Null },
            "vertex_location": location,
            "default_models": {
                "cloud": cloud_default,
                "api_key": DEFAULT_VOICE_FALLBACK_MODEL,
                "vertex": DEFAULT_VOICE_FALLBACK_MODEL,
            },
            "models": {
                "cloud": cloud_models,
                "api_key": fallback_models.clone(),
                "vertex": fallback_models,
            },
            "voices": voices,
        })
    }

    pub async fn mint_ephemeral_token(
        &self,
        settings: &Value,
        api_key_override: Option<&str>,
    ) -> Result<Value, String> {
        let api_key = resolve_api_key(settings, api_key_override);
        if api_key.is_empty() {
            return Err(
                "No Gemini API key configured. Add it in Settings, paste a session key, or switch to Vertex AI."
                    .into(),
            );
        }
        let now = Utc::now();
        let expire_time = (now + ChronoDuration::minutes(30)).to_rfc3339();
        let new_session_expire_time = (now + ChronoDuration::minutes(1)).to_rfc3339();

        let resp = self
            .http
            .post("https://generativelanguage.googleapis.com/v1beta/auth_tokens")
            .header("x-goog-api-key", &api_key)
            .json(&json!({
                "uses": 1,
                "expireTime": expire_time,
                "newSessionExpireTime": new_session_expire_time,
            }))
            .send()
            .await
            .map_err(|e| format!("Ephemeral token request failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(280).collect();
            return Err(format!("Ephemeral token creation failed ({status}): {snippet}"));
        }

        let body: Value = resp
            .json()
            .await
            .map_err(|e| format!("Invalid ephemeral token response: {e}"))?;
        let token = body
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Ephemeral token response missing token name".to_string())?;

        let ws_url = format!(
            "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContentConstrained?access_token={}",
            url_encode_component(token)
        );
        Ok(json!({
            "token": token,
            "expire_time": expire_time,
            "ws_url": ws_url,
        }))
    }

    pub async fn get_vertex_access_token(&self, account: &str) -> Result<String, String> {
        let acct_key = account.trim().to_string();
        if let Ok(g) = self.vertex_token_cache.lock() {
            if let Some(exp) = g.0 {
                if Instant::now() < exp && g.1 == acct_key && !g.2.is_empty() {
                    return Ok(g.2.clone());
                }
            }
        }

        let acct_clone = acct_key.clone();
        let token = tokio::task::spawn_blocking(move || -> Result<String, String> {
            let gcloud = find_gcloud_bin().ok_or_else(|| {
                "gcloud CLI not found in PATH or /opt/homebrew/bin. Install Google Cloud SDK or use GEMINI_API_KEY."
                    .to_string()
            })?;
            let mut cmd = Command::new(&gcloud);
            cmd.args(["auth", "print-access-token"]);
            if !acct_clone.is_empty() {
                cmd.arg(format!("--account={acct_clone}"));
            }
            let out = cmd
                .output()
                .map_err(|e| format!("Failed invoking gcloud: {e}"))?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                return Err(format!(
                    "gcloud auth print-access-token failed: {}",
                    if stderr.is_empty() { "check gcloud login" } else { &stderr }
                ));
            }
            let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if tok.is_empty() {
                return Err("Empty access token returned by gcloud".into());
            }
            Ok(tok)
        })
        .await
        .map_err(|e| format!("Token task join error: {e}"))??;

        if let Ok(mut g) = self.vertex_token_cache.lock() {
            *g = (
                Some(Instant::now() + Duration::from_secs(40 * 60)),
                acct_key,
                token.clone(),
            );
        }
        Ok(token)
    }

    pub async fn handle_voice_ws(
        self,
        mut client_ws: AxWebSocket,
        settings: Value,
        mode: String,
        location_override: Option<String>,
    ) {
        let upstream_req = match self
            .build_upstream_request(&settings, &mode, location_override.as_deref())
            .await
        {
            Ok(req) => req,
            Err(err) => {
                let _ = client_ws
                    .send(AxWsMsg::Text(json!({ "relayError": err }).to_string()))
                    .await;
                let _ = client_ws
                    .send(AxWsMsg::Close(Some(AxCloseFrame {
                        code: 1011,
                        reason: err.chars().take(110).collect::<String>().into(),
                    })))
                    .await;
                return;
            }
        };

        let start = Instant::now();
        let connector = build_rustls_ws_connector();
        let (upstream_ws, _) = match tokio::time::timeout(
            Duration::from_secs(15),
            tokio_tungstenite::connect_async_tls_with_config(
                upstream_req,
                None,
                false,
                Some(connector),
            ),
        )
        .await
        {
            Ok(Ok(pair)) => pair,
            Ok(Err(err)) => {
                let msg = format!("Upstream Gemini Live connection failed: {err}");
                eprintln!("[voice] {msg}");
                let _ = client_ws
                    .send(AxWsMsg::Text(json!({ "relayError": msg }).to_string()))
                    .await;
                let _ = client_ws
                    .send(AxWsMsg::Close(Some(AxCloseFrame {
                        code: 1011,
                        reason: "Upstream connect failed".into(),
                    })))
                    .await;
                return;
            }
            Err(_) => {
                let msg = "Timed out connecting to Gemini Live upstream (15s)".to_string();
                eprintln!("[voice] {msg}");
                let _ = client_ws
                    .send(AxWsMsg::Text(json!({ "relayError": msg }).to_string()))
                    .await;
                let _ = client_ws
                    .send(AxWsMsg::Close(Some(AxCloseFrame {
                        code: 1011,
                        reason: "Upstream timeout".into(),
                    })))
                    .await;
                return;
            }
        };

        let handshake_ms = start.elapsed().as_millis() as u64;
        let _ = client_ws
            .send(AxWsMsg::Text(
                json!({
                    "relayMeta": {
                        "mode": mode,
                        "upstreamHandshakeMs": handshake_ms,
                    }
                })
                .to_string(),
            ))
            .await;

        let (mut client_sink, mut client_stream) = client_ws.split();
        let (mut up_sink, mut up_stream) = upstream_ws.split();

        let relay_for_up = self.clone();
        let c2u = tokio::spawn(async move {
            while let Some(Ok(msg)) = client_stream.next().await {
                match msg {
                    AxWsMsg::Text(txt) => {
                        if up_sink.send(TungMsg::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                    AxWsMsg::Binary(bin) => {
                        if up_sink.send(TungMsg::Binary(bin)).await.is_err() {
                            break;
                        }
                    }
                    AxWsMsg::Ping(p) => {
                        let _ = up_sink.send(TungMsg::Ping(p)).await;
                    }
                    AxWsMsg::Close(_) => {
                        let _ = up_sink.send(TungMsg::Close(None)).await;
                        break;
                    }
                    AxWsMsg::Pong(_) => {}
                }
            }
        });

        let u2c = tokio::spawn(async move {
            while let Some(item) = up_stream.next().await {
                match item {
                    Ok(TungMsg::Text(txt)) => {
                        if client_sink.send(AxWsMsg::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                    Ok(TungMsg::Binary(bin)) => {
                        // Gemini Live API frames are UTF-8 JSON even when sent as binary frames
                        let txt = String::from_utf8_lossy(&bin).to_string();
                        if client_sink.send(AxWsMsg::Text(txt)).await.is_err() {
                            break;
                        }
                    }
                    Ok(TungMsg::Close(frame)) => {
                        let (raw_code, reason) = match frame {
                            Some(f) => (u16::from(f.code), f.reason.to_string()),
                            None => (1000, String::new()),
                        };
                        if raw_code == 1008
                            && (reason.to_lowercase().contains("unauth")
                                || reason.to_lowercase().contains("token"))
                        {
                            relay_for_up.invalidate_vertex_token();
                        }
                        let safe_code = sanitize_close_code(raw_code);
                        let _ = client_sink
                            .send(AxWsMsg::Close(Some(AxCloseFrame {
                                code: safe_code,
                                reason: reason.chars().take(110).collect::<String>().into(),
                            })))
                            .await;
                        break;
                    }
                    Ok(TungMsg::Ping(_)) | Ok(TungMsg::Pong(_)) | Ok(TungMsg::Frame(_)) => {}
                    Err(err) => {
                        let _ = client_sink
                            .send(AxWsMsg::Text(
                                json!({ "relayError": format!("Upstream stream error: {err}") })
                                    .to_string(),
                            ))
                            .await;
                        let _ = client_sink
                            .send(AxWsMsg::Close(Some(AxCloseFrame {
                                code: 1011,
                                reason: "Upstream error".into(),
                            })))
                            .await;
                        break;
                    }
                }
            }
        });

        tokio::select! {
            _ = c2u => {},
            _ = u2c => {},
        }
    }

    async fn build_upstream_request(
        &self,
        settings: &Value,
        mode: &str,
        location_override: Option<&str>,
    ) -> Result<tokio_tungstenite::tungstenite::http::Request<()>, String> {
        if mode == "cloud" {
            let token = settings
                .get("cloud_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim();
            if token.is_empty() {
                return Err("Sign in to One AI Cloud first to use Voice Director.".into());
            }
            let settings_map = settings.as_object().cloned().unwrap_or_default();
            let relay_url = resolve_relay_url(&settings_map);
            let ws_base = if let Some(rest) = relay_url.strip_prefix("https://") {
                format!("wss://{rest}")
            } else if let Some(rest) = relay_url.strip_prefix("http://") {
                format!("ws://{rest}")
            } else {
                format!("wss://{relay_url}")
            };
            let location = resolve_vertex_location(settings, location_override);
            let url = format!(
                "{ws_base}/ws/remote/voice?location={}",
                url_encode_component(&location)
            );
            let mut req = url
                .into_client_request()
                .map_err(|e| format!("Invalid One AI Relay voice URL: {e}"))?;
            let auth_val = HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|e| format!("Invalid auth header: {e}"))?;
            req.headers_mut().insert("Authorization", auth_val);
            return Ok(req);
        }

        if mode == "api_key" {
            let api_key = resolve_api_key(settings, None);
            if api_key.is_empty() {
                return Err("Gemini API key is not configured in Settings.".into());
            }
            let url = format!(
                "wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key={}",
                url_encode_component(&api_key)
            );
            return url
                .into_client_request()
                .map_err(|e| format!("Invalid AI Studio WS URL: {e}"));
        }

        let project = resolve_vertex_project(settings);
        if project.is_empty() {
            return Err("Vertex project is not configured in Settings.".into());
        }
        let location = resolve_vertex_location(settings, location_override);
        let account = resolve_vertex_account(settings);
        let url = build_vertex_ws_url(&location)?;
        let token = self.get_vertex_access_token(&account).await?;

        let mut req = url
            .into_client_request()
            .map_err(|e| format!("Invalid Vertex WS URL: {e}"))?;
        let auth_val = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| format!("Invalid auth header: {e}"))?;
        let proj_val = HeaderValue::from_str(&project)
            .map_err(|e| format!("Invalid project header: {e}"))?;
        req.headers_mut().insert("Authorization", auth_val);
        req.headers_mut().insert("x-goog-user-project", proj_val);
        Ok(req)
    }
}

fn build_rustls_ws_connector() -> Connector {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut root_store = RootCertStore::empty();
    root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("rustls protocol versions")
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Connector::Rustls(Arc::new(cfg))
}

pub fn build_vertex_ws_url(location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty()
        || !loc
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("Invalid Vertex location".into());
    }
    let host = if loc == "global" {
        "aiplatform.googleapis.com".to_string()
    } else {
        format!("{loc}-aiplatform.googleapis.com")
    };
    Ok(format!(
        "wss://{host}/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
    ))
}

pub fn sanitize_close_code(code: u16) -> u16 {
    let reserved = matches!(code, 1004 | 1005 | 1006 | 1015);
    if !reserved && (1000..5000).contains(&code) {
        code
    } else if code == 1005 {
        u16::from(CloseCode::Normal)
    } else {
        u16::from(CloseCode::Error)
    }
}

fn find_gcloud_bin() -> Option<String> {
    for bin in ["/opt/homebrew/bin/gcloud", "/usr/local/bin/gcloud", "gcloud"] {
        if Command::new(bin)
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
        {
            return Some(bin.to_string());
        }
    }
    None
}

fn resolve_api_key(settings: &Value, override_key: Option<&str>) -> String {
    if let Some(k) = override_key {
        let t = k.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    if let Some(k) = settings.get("gemini_api_key").and_then(|v| v.as_str()) {
        let t = k.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    std::env::var("GEMINI_API_KEY").unwrap_or_default().trim().to_string()
}

fn resolve_vertex_project(settings: &Value) -> String {
    if let Some(p) = settings.get("vertex_project").and_then(|v| v.as_str()) {
        let t = p.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    std::env::var("VERTEX_PROJECT").unwrap_or_default().trim().to_string()
}

fn resolve_vertex_location(settings: &Value, override_loc: Option<&str>) -> String {
    if let Some(l) = override_loc {
        let t = l.trim();
        if !t.is_empty() && t != "global" {
            return t.to_string();
        }
    }
    if let Some(l) = settings.get("vertex_location").and_then(|v| v.as_str()) {
        let t = l.trim();
        // Vertex Live API serves regional endpoints (e.g. us-central1), not global
        if !t.is_empty() && t != "global" {
            return t.to_string();
        }
    }
    std::env::var("VERTEX_LOCATION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "global")
        .unwrap_or_else(|| "us-central1".into())
}

fn resolve_vertex_account(settings: &Value) -> String {
    if let Some(a) = settings.get("vertex_account").and_then(|v| v.as_str()) {
        let t = a.trim();
        if !t.is_empty() {
            return t.to_string();
        }
    }
    std::env::var("VERTEX_ACCOUNT").unwrap_or_default().trim().to_string()
}

fn url_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => {
                out.push_str(&format!("%{b:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_reserved_ws_close_codes() {
        assert_eq!(sanitize_close_code(1000), 1000);
        assert_eq!(sanitize_close_code(1008), 1008);
        assert_eq!(sanitize_close_code(1011), 1011);
        assert_eq!(sanitize_close_code(1005), 1000);
        assert_eq!(sanitize_close_code(1006), 1011);
        assert_eq!(sanitize_close_code(1015), 1011);
        assert_eq!(sanitize_close_code(999), 1011);
    }

    #[test]
    fn builds_vertex_ws_url_safely() {
        assert_eq!(
            build_vertex_ws_url("us-central1").unwrap(),
            "wss://us-central1-aiplatform.googleapis.com/ws/google.cloud.aiplatform.v1beta1.LlmBidiService/BidiGenerateContent"
        );
        assert!(build_vertex_ws_url("bad/host").is_err());
        assert!(build_vertex_ws_url("").is_err());
    }

    #[test]
    fn resolves_voice_config_without_leaking_secrets() {
        let relay = VoiceRelay::new();
        let settings = json!({
            "cloud_token": "secret-jwt-999",
            "gemini_api_key": "secret-key-123",
            "vertex_project": "demo-proj",
            "vertex_location": "global"
        });
        let cfg = relay.resolve_voice_config(&settings, None);
        let serialized = cfg.to_string();
        assert!(!serialized.contains("secret-jwt-999"));
        assert!(!serialized.contains("secret-key-123"));
        assert_eq!(cfg["default_auth_mode"], "cloud");
        assert_eq!(cfg["has_cloud"], true);
        assert_eq!(cfg["has_api_key"], true);
        assert_eq!(cfg["has_vertex"], true);
        assert_eq!(cfg["vertex_location"], "us-central1");
    }

    #[tokio::test]
    #[ignore]
    async fn live_vertex_voice_handshake() {
        let project = std::env::var("VERTEX_PROJECT").expect("set VERTEX_PROJECT");
        let location = std::env::var("VERTEX_LOCATION").unwrap_or_else(|_| "us-central1".into());
        let account = std::env::var("VERTEX_ACCOUNT").unwrap_or_default();
        let relay = VoiceRelay::new();
        let settings = json!({
            "vertex_project": project,
            "vertex_location": location,
            "vertex_account": account
        });
        let req = relay
            .build_upstream_request(&settings, "vertex", None)
            .await
            .expect("build upstream req");
        let connector = build_rustls_ws_connector();
        let (mut ws, _) = tokio_tungstenite::connect_async_tls_with_config(
            req,
            None,
            false,
            Some(connector),
        )
        .await
        .expect("connect_async_tls_with_config");

        let live_model = std::env::var("VOICE_TEST_MODEL")
            .unwrap_or_else(|_| DEFAULT_VOICE_FALLBACK_MODEL.into());
        let setup = json!({
            "setup": {
                "model": format!("projects/{project}/locations/{location}/publishers/google/models/{live_model}"),
                "generationConfig": {
                    "responseModalities": ["AUDIO"],
                    "speechConfig": { "voiceConfig": { "prebuiltVoiceConfig": { "voiceName": "Aoede" } } }
                },
                "inputAudioTranscription": {},
                "outputAudioTranscription": {}
            }
        });
        ws.send(TungMsg::Text(setup.to_string())).await.expect("send setup");
        let msg = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("setupComplete timeout")
            .expect("ws stream item")
            .expect("ws frame");
        let txt = match msg {
            TungMsg::Text(t) => t,
            TungMsg::Binary(b) => String::from_utf8_lossy(&b).to_string(),
            other => panic!("unexpected frame: {other:?}"),
        };
        assert!(txt.contains("setupComplete"), "expected setupComplete, got: {txt}");
        let _ = ws.close(None).await;
    }
}
