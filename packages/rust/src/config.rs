//! Local config, 0600 keys store, fast gcloud Vertex AI detection,
//! CLI session persistence, git helpers, and verified savings math.

use crate::ui::{accent, amber, bold, cyan, dim, green, red, Theme};
use base64::Engine as _;
use ofch_core::diag::git_command;
use ofch_core::validate::{
    validate_aws_region, validate_external_http_url, validate_gcp_project_id,
    validate_google_token_uri, validate_vertex_location,
};
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_API_URL: &str = "https://ofch.oneai.company";
pub const DEFAULT_MODEL: &str = "gemini-4-neon";
pub const DEFAULT_CC_MULT: f64 = 2.28;
pub const DEFAULT_AG_MULT: f64 = 4.72;

pub fn api_base_url() -> String {
    env::var("OFCH_API_URL")
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_API_URL.to_string())
}

/// Resolve the effective API base URL: explicit `OFCH_API_URL` env var always overrides
/// `session.json`'s `api_url`, falling back to `session.json` then `DEFAULT_API_URL`.
pub fn effective_api_base_url(sess: Option<&Value>) -> String {
    if let Ok(raw) = env::var("OFCH_API_URL") {
        let trimmed = raw.trim().trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    sess.and_then(|s| s.get("api_url"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| DEFAULT_API_URL.to_string())
}

/// Validate an API base URL before transmitting bearer tokens or BYOK keys.
/// Permits `https://` to any host, and `http://` strictly to loopback (`127.0.0.1`, `localhost`, `[::1]`).
pub fn validate_api_url(url: &str) -> Result<&str, String> {
    validate_external_http_url(url, true)
}

/// Hardened blocking HTTP client for CLI calls: never follows redirects (prevents 307/308
/// cross-host `X-OneAI-BYOK-Key` leaks) and disables implicit proxy env hijacking.
pub fn build_http_client(timeout: Duration) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()
        .map_err(|e| format!("Failed to initialize HTTP client: {e}"))
}

pub use ofch_core::images::base64_encode;
pub use ofch_core::mcp::config_dir;
pub use ofch_core::sessions::ofch_data_dir;

pub fn cli_sessions_dir() -> PathBuf {
    ofch_data_dir().join("sessions")
}

fn write_private_json(path: &Path, val: &Value) -> Result<(), String> {
    let body = serde_json::to_string_pretty(val).map_err(|e| e.to_string())? + "\n";
    ofch_core::validate::write_private_file_atomic(path, body.as_bytes()).map_err(|e| e.to_string())
}

/// Saves piped text that is too long for the prompt. Only the user can read the file, and it is gone after a day.
pub fn save_piped_text(text: &str) -> std::io::Result<PathBuf> {
    let path = env::temp_dir().join(format!("ofch-stdin-{:016x}.txt", rand::random::<u64>()));
    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    std::io::Write::write_all(&mut open.open(&path)?, text.as_bytes())?;
    Ok(path)
}

pub fn session_path() -> PathBuf { config_dir().join("session.json") }
pub fn config_path() -> PathBuf { config_dir().join("config.json") }
pub fn keys_path() -> PathBuf { config_dir().join("keys.json") }

pub fn load_json_obj(path: &Path) -> Map<String, Value> {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

pub fn load_session() -> Option<Value> {
    let raw = fs::read_to_string(session_path()).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    if val.is_object() { Some(val) } else { None }
}

pub fn save_session(data: &Value) -> Result<(), String> {
    write_private_json(&session_path(), data)
}

pub fn clear_session() -> bool {
    fs::remove_file(session_path()).is_ok()
}

pub fn load_config() -> Map<String, Value> {
    load_json_obj(&config_path())
}

pub fn save_config_key(key: &str, val: Value) {
    let mut cfg = load_config();
    cfg.insert(key.to_string(), val);
    let _ = write_private_json(&config_path(), &Value::Object(cfg));
}

pub fn load_local_keys() -> Map<String, Value> {
    load_json_obj(&keys_path())
}

pub fn save_local_keys(patch: &[(&str, &str)]) {
    let mut keys = load_local_keys();
    for &(k, v) in patch {
        if v.trim().is_empty() {
            keys.remove(k);
        } else {
            keys.insert(k.to_string(), Value::String(v.trim().to_string()));
        }
    }
    let _ = write_private_json(&keys_path(), &Value::Object(keys));
}

pub fn clear_local_keys() -> bool {
    fs::remove_file(keys_path()).is_ok()
}

fn key_str(map: &Map<String, Value>, k: &str) -> String {
    map.get(k)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

fn env_non_empty(k: &str) -> String {
    env::var(k).ok().map(|s| s.trim().to_string()).unwrap_or_default()
}

/// Fast zero-spawn read of `~/.config/gcloud` active project (~0.2ms vs ~2.5s gcloud CLI).
pub fn detect_gcloud_project() -> String {
    let keys = load_local_keys();
    for candidate in [
        key_str(&keys, "vertex_project"),
        env_non_empty("VERTEX_PROJECT"),
        env_non_empty("GOOGLE_CLOUD_PROJECT"),
    ] {
        if !candidate.is_empty() {
            return candidate;
        }
    }
    let gc_dir = env::var("CLOUDSDK_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let h = env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(h).join(".config").join("gcloud")
        });
    let active = fs::read_to_string(gc_dir.join("active_config"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "default".to_string());
    let cfg_path = gc_dir.join("configurations").join(format!("config_{active}"));
    if let Ok(raw) = fs::read_to_string(cfg_path) {
        for line in raw.lines() {
            let t = line.trim();
            if let Some(rest) = t.strip_prefix("project") {
                let rest = rest.trim_start();
                if let Some(val) = rest.strip_prefix('=') {
                    let proj = val.trim();
                    if !proj.is_empty() {
                        return proj.to_string();
                    }
                }
            }
        }
    }
    if let Ok(gac) = env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        let gac = gac.trim();
        if !gac.is_empty() {
            if let Ok(raw) = fs::read_to_string(gac) {
                if let Ok(v) = serde_json::from_str::<Value>(&raw) {
                    for key in ["project_id", "quota_project_id"] {
                        if let Some(p) = v.get(key).and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
                            return p.to_string();
                        }
                    }
                }
            }
        }
    }
    if let Ok(out) = Command::new("gcloud").args(["config", "get-value", "project"]).output() {
        if out.status.success() {
            let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !p.is_empty() && p != "(unset)" {
                return p;
            }
        }
    }
    String::new()
}

struct TokenCache {
    token: String,
    fetched_at: Option<Instant>,
}

fn candidate_gcp_adc_paths() -> Vec<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !candidates.contains(&p) {
            candidates.push(p);
        }
    };
    if let Ok(env_p) = env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        let t = env_p.trim();
        if !t.is_empty() {
            push_unique(PathBuf::from(t));
        }
    }
    if let Ok(gc_cfg) = env::var("CLOUDSDK_CONFIG") {
        let t = gc_cfg.trim();
        if !t.is_empty() {
            push_unique(PathBuf::from(t).join("application_default_credentials.json"));
        }
    }
    #[cfg(windows)]
    if let Ok(appdata) = env::var("APPDATA") {
        let t = appdata.trim();
        if !t.is_empty() {
            push_unique(PathBuf::from(t).join("gcloud").join("application_default_credentials.json"));
        }
    }
    if let Ok(home) = env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() {
            push_unique(PathBuf::from(t).join(".config/gcloud/application_default_credentials.json"));
        }
    }
    candidates
}

fn decode_pem_pkcs8_private_key(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("-----BEGIN ") && !l.starts_with("-----END "))
        .collect();
    if body.is_empty() {
        return Err("Empty PEM private key".to_string());
    }
    base64::engine::general_purpose::STANDARD
        .decode(body.as_bytes())
        .map_err(|e| format!("Invalid PEM base64: {e}"))
}

pub(crate) fn build_gcp_service_account_jwt(
    client_email: &str,
    private_key_pem: &str,
    token_uri: &str,
    now_secs: u64,
) -> Result<String, String> {
    let der = decode_pem_pkcs8_private_key(private_key_pem)?;
    let key_pair = ring::signature::RsaKeyPair::from_pkcs8(&der)
        .map_err(|_| "Failed to parse PKCS#8 RSA private key from service account JSON".to_string())?;
    let b64 = &base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let header = b64.encode(r#"{"alg":"RS256","typ":"JWT"}"#);
    let claims = json!({
        "iss": client_email,
        "scope": "https://www.googleapis.com/auth/cloud-platform",
        "aud": token_uri,
        "iat": now_secs,
        "exp": now_secs + 3600,
    });
    let payload = b64.encode(serde_json::to_vec(&claims).map_err(|e| e.to_string())?);
    let signing_input = format!("{header}.{payload}");
    let rng = ring::rand::SystemRandom::new();
    let mut sig = vec![0u8; key_pair.public().modulus_len()];
    key_pair
        .sign(
            &ring::signature::RSA_PKCS1_SHA256,
            &rng,
            signing_input.as_bytes(),
            &mut sig,
        )
        .map_err(|_| "RS256 signing failed for service account JWT".to_string())?;
    Ok(format!("{signing_input}.{}", b64.encode(&sig)))
}

fn exchange_gcp_credentials_json_blocking(
    client: &reqwest::blocking::Client,
    raw_json: &str,
    token_uri_override: Option<&str>,
) -> Result<String, String> {
    let v: Value = serde_json::from_str(raw_json).map_err(|e| format!("Invalid GCP credentials JSON: {e}"))?;
    let cred_type = v.get("type").and_then(|x| x.as_str()).unwrap_or("").trim();
    let raw_uri = v
        .get("token_uri")
        .and_then(|x| x.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("https://oauth2.googleapis.com/token");
    let validated_uri = validate_google_token_uri(raw_uri)?;
    let post_uri = token_uri_override.unwrap_or(validated_uri);

    let form_params: Vec<(&str, String)> = match cred_type {
        "authorized_user" => {
            let cid = v.get("client_id").and_then(|x| x.as_str()).unwrap_or("").trim();
            let csec = v.get("client_secret").and_then(|x| x.as_str()).unwrap_or("").trim();
            let rtok = v.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("").trim();
            if cid.is_empty() || csec.is_empty() || rtok.is_empty() {
                return Err("Incomplete authorized_user ADC JSON".to_string());
            }
            vec![
                ("grant_type", "refresh_token".to_string()),
                ("client_id", cid.to_string()),
                ("client_secret", csec.to_string()),
                ("refresh_token", rtok.to_string()),
            ]
        }
        "service_account" => {
            let client_email = v.get("client_email").and_then(|x| x.as_str()).unwrap_or("").trim();
            let private_key = v.get("private_key").and_then(|x| x.as_str()).unwrap_or("").trim();
            if client_email.is_empty() || private_key.is_empty() {
                return Err("Incomplete service_account JSON".to_string());
            }
            let now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            let assertion = build_gcp_service_account_jwt(client_email, private_key, validated_uri, now)?;
            vec![
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer".to_string()),
                ("assertion", assertion),
            ]
        }
        other => return Err(format!("Unsupported GCP credential type: {other}")),
    };

    let resp = client
        .post(post_uri)
        .form(&form_params)
        .send()
        .map_err(|e| format!("GCP OAuth token exchange failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GCP OAuth HTTP {}", resp.status().as_u16()));
    }
    let body: Value = resp
        .json()
        .map_err(|e| format!("Invalid GCP OAuth token response: {e}"))?;
    let tok = body
        .get("access_token")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    if tok.is_empty() || tok.contains(' ') {
        return Err("GCP OAuth response missing valid access_token".to_string());
    }
    Ok(tok)
}

fn exchange_gcp_adc_blocking() -> Option<String> {
    let client = build_http_client(Duration::from_secs(10)).ok()?;
    for path in candidate_gcp_adc_paths() {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        if let Ok(tok) = exchange_gcp_credentials_json_blocking(&client, &raw, None) {
            return Some(tok);
        }
    }
    None
}

pub fn fetch_gcloud_access_token() -> String {
    static CACHE: OnceLock<Mutex<TokenCache>> = OnceLock::new();
    let lock = CACHE.get_or_init(|| Mutex::new(TokenCache { token: String::new(), fetched_at: None }));
    if let Ok(g) = lock.lock() {
        if !g.token.is_empty() {
            if let Some(t) = g.fetched_at {
                if t.elapsed().as_secs() < 25 * 60 {
                    return g.token.clone();
                }
            }
        }
    }
    if let Some(tok) = exchange_gcp_adc_blocking() {
        if let Ok(mut g) = lock.lock() {
            g.token = tok.clone();
            g.fetched_at = Some(Instant::now());
        }
        return tok;
    }
    if let Ok(out) = Command::new("gcloud").args(["auth", "print-access-token"]).output() {
        if out.status.success() {
            let tok = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !tok.is_empty() && !tok.contains(' ') {
                if let Ok(mut g) = lock.lock() {
                    g.token = tok.clone();
                    g.fetched_at = Some(Instant::now());
                }
                return tok;
            }
        }
    }
    String::new()
}

pub fn org_vault_summary(org: Option<&Value>) -> Vec<&'static str> {
    ofch_core::provider::summarize_org_providers(org).ids
}

pub fn provider_for_model(model: &str) -> &'static str {
    ofch_core::provider::provider_for_model(model)
}

fn is_explicit_vertex_model(model: &str) -> bool {
    model.trim().to_ascii_lowercase().starts_with("vertex/")
}

fn validated_vertex_location(keys: &Map<String, Value>) -> Option<String> {
    let raw = [key_str(keys, "vertex_location"), env_non_empty("VERTEX_LOCATION"), "global".into()]
        .into_iter()
        .find(|s| !s.is_empty())
        .unwrap();
    let lower = raw.to_ascii_lowercase();
    validate_vertex_location(&lower).ok().map(String::from)
}

fn validated_aws_region(keys: &Map<String, Value>) -> Option<String> {
    let raw = [
        env_non_empty("AWS_REGION"),
        env_non_empty("BEDROCK_REGION"),
        key_str(keys, "bedrock_region"),
        "us-east-1".into(),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap();
    let lower = raw.to_ascii_lowercase();
    validate_aws_region(&lower).ok().map(String::from)
}

pub fn resolve_byok_headers(model: &str, org: Option<&Value>) -> Vec<(&'static str, String)> {
    let keys = load_local_keys();
    let prov = provider_for_model(model);
    let vault = org_vault_summary(org);
    let explicit_vertex = is_explicit_vertex_model(model);

    match prov {
        "anthropic" => {
            let k = {
                let e = env_non_empty("ANTHROPIC_API_KEY");
                if !e.is_empty() { e } else { key_str(&keys, "anthropic_api_key") }
            };
            if !k.is_empty() {
                return vec![("X-OneAI-BYOK-Provider", "anthropic".into()), ("X-OneAI-BYOK-Key", k)];
            }
        }
        "openai" => {
            let k = {
                let e = env_non_empty("OPENAI_API_KEY");
                if !e.is_empty() { e } else { key_str(&keys, "openai_api_key") }
            };
            if !k.is_empty() {
                return vec![("X-OneAI-BYOK-Provider", "openai".into()), ("X-OneAI-BYOK-Key", k)];
            }
        }
        "bedrock" => {
            let k = [env_non_empty("AWS_BEARER_TOKEN_BEDROCK"), env_non_empty("BEDROCK_API_KEY"), key_str(&keys, "bedrock_api_key")]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap_or_default();
            if !k.is_empty() {
                let Some(reg) = validated_aws_region(&keys) else {
                    return Vec::new();
                };
                return vec![
                    ("X-OneAI-BYOK-Provider", "bedrock".into()),
                    ("X-OneAI-BYOK-Key", k),
                    ("X-OneAI-BYOK-Location", reg),
                ];
            }
        }
        _ => {
            // Explicit `vertex/*` models (e.g. `vertex/claude-sonnet-4-6`) MUST ALWAYS route via
            // Vertex AI — NEVER fall through to Google AI Studio (`GEMINI_API_KEY`) and NEVER
            // defer to Org Vault when Org Vault only has `gemini` enabled (`vertex` disabled).
            if !explicit_vertex {
                let gem = {
                    let e = env_non_empty("GEMINI_API_KEY");
                    if !e.is_empty() { e } else { key_str(&keys, "gemini_api_key") }
                };
                if !gem.is_empty() {
                    return vec![("X-OneAI-BYOK-Provider", "gemini".into()), ("X-OneAI-BYOK-Key", gem)];
                }
            }
            let explicit_proj = {
                let k = key_str(&keys, "vertex_project");
                if !k.is_empty() { k } else { env_non_empty("VERTEX_PROJECT") }
            };
            let org_covers_model = if explicit_vertex {
                vault.contains(&"vertex")
            } else {
                vault.contains(&"vertex") || vault.contains(&"gemini")
            };
            if explicit_proj.is_empty() && org_covers_model {
                return Vec::new();
            }
            let proj = detect_gcloud_project();
            if !proj.is_empty() && validate_gcp_project_id(&proj).is_ok() {
                let Some(loc) = validated_vertex_location(&keys) else {
                    return Vec::new();
                };
                let tok = fetch_gcloud_access_token();
                if !tok.is_empty() {
                    return vec![
                        ("X-OneAI-BYOK-Provider", "vertex".into()),
                        ("X-OneAI-BYOK-Key", tok),
                        ("X-OneAI-BYOK-Project", proj),
                        ("X-OneAI-BYOK-Location", loc),
                    ];
                }
            }
        }
    }
    Vec::new()
}

/// Returns provider IDs configured locally via env vars, `keys.json`, or gcloud ADC
/// (used for `providers=` on `GET /api/v1/models` and local BYOK model discovery).
pub fn local_provider_ids() -> Vec<&'static str> {
    let keys = load_local_keys();
    let mut found = Vec::new();
    if !env_non_empty("ANTHROPIC_API_KEY").is_empty() || !key_str(&keys, "anthropic_api_key").is_empty() {
        found.push("anthropic");
    }
    if !env_non_empty("OPENAI_API_KEY").is_empty() || !key_str(&keys, "openai_api_key").is_empty() {
        found.push("openai");
    }
    if !env_non_empty("GEMINI_API_KEY").is_empty() || !key_str(&keys, "gemini_api_key").is_empty() {
        found.push("gemini");
    }
    if !env_non_empty("AWS_BEARER_TOKEN_BEDROCK").is_empty()
        || !env_non_empty("BEDROCK_API_KEY").is_empty()
        || !key_str(&keys, "bedrock_api_key").is_empty()
    {
        if validated_aws_region(&keys).is_some() {
            found.push("bedrock");
        }
    }
    let proj = detect_gcloud_project();
    if !proj.is_empty()
        && validate_gcp_project_id(&proj).is_ok()
        && validated_vertex_location(&keys).is_some()
        && !fetch_gcloud_access_token().is_empty()
    {
        found.push("vertex");
    }
    found
}

pub fn summarize_local_providers() -> Vec<String> {
    let keys = load_local_keys();
    let mut found = Vec::new();
    if !env_non_empty("ANTHROPIC_API_KEY").is_empty() || !key_str(&keys, "anthropic_api_key").is_empty() {
        found.push("Anthropic".into());
    }
    if !env_non_empty("OPENAI_API_KEY").is_empty() || !key_str(&keys, "openai_api_key").is_empty() {
        found.push("OpenAI".into());
    }
    if !env_non_empty("GEMINI_API_KEY").is_empty() || !key_str(&keys, "gemini_api_key").is_empty() {
        found.push("Gemini API".into());
    }
    if !env_non_empty("AWS_BEARER_TOKEN_BEDROCK").is_empty()
        || !env_non_empty("BEDROCK_API_KEY").is_empty()
        || !key_str(&keys, "bedrock_api_key").is_empty()
    {
        found.push("AWS Bedrock".into());
    }
    let proj = detect_gcloud_project();
    if !proj.is_empty() && validate_gcp_project_id(&proj).is_ok() && !fetch_gcloud_access_token().is_empty() {
        if let Some(loc) = validated_vertex_location(&keys) {
            found.push(format!("gcloud Vertex ({proj}, {loc})"));
        }
    }
    found
}

pub fn active_provider_label(model: &str, org: Option<&Value>, theme: &Theme, c: bool) -> String {
    let keys = load_local_keys();
    let prov = provider_for_model(model);
    let org_summary = ofch_core::provider::summarize_org_providers(org);
    let explicit_vertex = is_explicit_vertex_model(model);
    match prov {
        "anthropic" => {
            if !env_non_empty("ANTHROPIC_API_KEY").is_empty() { return format!("{} {}", accent("Anthropic", theme, c), dim("(env ANTHROPIC_API_KEY)", c)); }
            if !key_str(&keys, "anthropic_api_key").is_empty() { return format!("{} {}", accent("Anthropic", theme, c), dim("(local key)", c)); }
            if org_summary.contains("anthropic") { return format!("{} {}", accent("Anthropic", theme, c), dim("(Org Vault)", c)); }
            format!("{} {}", amber("none", c), dim("— run /keys", c))
        }
        "openai" => {
            if !env_non_empty("OPENAI_API_KEY").is_empty() { return format!("{} {}", accent("OpenAI", theme, c), dim("(env OPENAI_API_KEY)", c)); }
            if !key_str(&keys, "openai_api_key").is_empty() { return format!("{} {}", accent("OpenAI", theme, c), dim("(local key)", c)); }
            if org_summary.contains("openai") { return format!("{} {}", accent("OpenAI", theme, c), dim("(Org Vault)", c)); }
            format!("{} {}", amber("none", c), dim("— run /keys", c))
        }
        "bedrock" => {
            let reg = validated_aws_region(&keys).unwrap_or_else(|| "invalid-region".to_string());
            if !env_non_empty("AWS_BEARER_TOKEN_BEDROCK").is_empty() || !env_non_empty("BEDROCK_API_KEY").is_empty() {
                return format!("{} {}", accent("AWS Bedrock", theme, c), dim(&format!("(env · {reg})"), c));
            }
            if !key_str(&keys, "bedrock_api_key").is_empty() {
                return format!("{} {}", accent("AWS Bedrock", theme, c), dim(&format!("(local key · {reg})"), c));
            }
            if org_summary.contains("bedrock") {
                if let Some(oidc_reg) = &org_summary.bedrock_oidc_region {
                    let meta = if oidc_reg.is_empty() {
                        "(Org IAM OIDC)".to_string()
                    } else {
                        format!("(Org IAM OIDC · {oidc_reg})")
                    };
                    return format!("{} {}", accent("AWS Bedrock", theme, c), dim(&meta, c));
                }
                return format!("{} {}", accent("AWS Bedrock", theme, c), dim("(Org Vault)", c));
            }
            format!("{} {}", amber("none", c), dim("— run /keys", c))
        }
        _ => {
            if !explicit_vertex {
                if !env_non_empty("GEMINI_API_KEY").is_empty() { return format!("{} {}", accent("Gemini API", theme, c), dim("(env GEMINI_API_KEY)", c)); }
                if !key_str(&keys, "gemini_api_key").is_empty() { return format!("{} {}", accent("Gemini API", theme, c), dim("(local key)", c)); }
            }
            let explicit_proj = {
                let k = key_str(&keys, "vertex_project");
                if !k.is_empty() { k } else { env_non_empty("VERTEX_PROJECT") }
            };
            let org_covers_model = if explicit_vertex {
                org_summary.contains("vertex")
            } else {
                org_summary.contains("vertex") || org_summary.contains("gemini")
            };
            if explicit_proj.is_empty() && org_covers_model {
                if org_summary.contains("vertex") {
                    if let Some(wif_proj) = &org_summary.vertex_wif_project {
                        let meta = if wif_proj.is_empty() {
                            "(Org WIF)".to_string()
                        } else {
                            format!("(Org WIF · {wif_proj})")
                        };
                        return format!("{} {}", accent("Vertex AI", theme, c), dim(&meta, c));
                    }
                    return format!("{} {}", accent("Vertex AI", theme, c), dim("(Org Vault)", c));
                }
                return format!("{} {}", accent("Gemini API", theme, c), dim("(Org Vault)", c));
            }
            let proj = detect_gcloud_project();
            if !proj.is_empty() && validate_gcp_project_id(&proj).is_ok() && !fetch_gcloud_access_token().is_empty() {
                if let Some(loc) = validated_vertex_location(&keys) {
                    return format!("{} {}", accent("Vertex AI", theme, c), dim(&format!("(gcloud · {proj} · {loc})"), c));
                }
            }
            format!("{} {}", amber("none", c), dim("— run /keys or gcloud auth login", c))
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Local BYOK Model Discovery & v0.6.12 Vertex Model Garden `:rawPredict` Probe
// (Desktop parity with `apps/desktop/src-tauri/src/transport.rs`)
// ─────────────────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredModel {
    pub id: String,
    pub label: String,
    pub provider: String,
}

const EXCLUDED_MODEL_TOKENS: &[&str] = &[
    "embedding",
    "embed",
    "imagen",
    "veo",
    "tts",
    "audio",
    "realtime",
    "transcribe",
    "whisper",
    "dall-e",
    "moderation",
    "babbage",
    "davinci",
    "search",
    "aqa",
    "robotics",
    "computer-use",
    "live",
    "vision",
    "image",
    "translate",
    "nano-banana",
    "omni",
    "rerank",
    "titan-embed",
    "stable-diffusion",
];

fn has_dated_suffix(low: &str) -> bool {
    let bytes = low.as_bytes();
    if bytes.len() >= 11 {
        let tail = &bytes[bytes.len() - 11..];
        if tail[0] == b'-'
            && tail[5] == b'-'
            && tail[8] == b'-'
            && tail[1..5].iter().all(|b| b.is_ascii_digit())
            && tail[6..8].iter().all(|b| b.is_ascii_digit())
            && tail[9..11].iter().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if bytes.len() >= 10 {
        let tail = &bytes[bytes.len() - 6..];
        if tail[0] == b'-'
            && tail[3] == b'-'
            && tail[1..3].iter().all(|b| b.is_ascii_digit())
            && tail[4..6].iter().all(|b| b.is_ascii_digit())
            && (low.contains("-exp-") || low.contains("-preview-"))
        {
            return true;
        }
    }
    false
}

pub(crate) fn is_coding_model_candidate(model_id: &str, provider: &str) -> bool {
    let low = model_id.trim().to_lowercase();
    if low.is_empty() || EXCLUDED_MODEL_TOKENS.iter().any(|tok| low.contains(tok)) {
        return false;
    }
    match provider {
        "anthropic" => low.starts_with("claude-") && !low.starts_with("claude-2") && !low.starts_with("claude-instant"),
        "openai" => {
            !low.starts_with("ft:")
                && !has_dated_suffix(&low)
                && (low.starts_with("gpt-4.1")
                    || low.starts_with("gpt-4o")
                    || low.starts_with("gpt-5")
                    || low.starts_with("gpt-6")
                    || low.starts_with("o3")
                    || low.starts_with("o4")
                    || low.starts_with("o5")
                    || low.starts_with("codex"))
        }
        "gemini" | "vertex" => {
            if has_dated_suffix(&low) {
                return false;
            }
            if low.starts_with("claude-") {
                return low.starts_with("claude-opus-")
                    || low.starts_with("claude-sonnet-")
                    || low.starts_with("claude-haiku-");
            }
            low.starts_with("gemini-")
                && !low.starts_with("gemini-1.")
                && !low.starts_with("gemini-2.0")
                && !low.starts_with("gemini-pro")
        }
        "bedrock" => {
            (low.contains("claude") || low.contains("nova-pro") || low.contains("nova-premier"))
                && (low.contains("v1:") || low.contains("v2:"))
        }
        _ => false,
    }
}

pub(crate) fn human_model_label(model_id: &str, provider: &str, display_name: &str) -> String {
    let trimmed_dn = display_name.trim();
    if !trimmed_dn.is_empty() && trimmed_dn != model_id {
        return trimmed_dn.to_string();
    }
    let mut clean = model_id.trim().to_string();
    if let Some(rest) = clean.strip_prefix("vertex/") {
        clean = rest.to_string();
    }
    for pfx in ["us.", "eu.", "apac.", "global."] {
        if let Some(rest) = clean.strip_prefix(pfx) {
            clean = rest.to_string();
            break;
        }
    }
    if let Some(rest) = clean.strip_prefix("anthropic.") {
        clean = rest.to_string();
    }
    if let Some(idx) = clean.rfind("-v") {
        if clean[idx + 2..].contains(':') {
            clean.truncate(idx);
        }
    }
    let raw_parts: Vec<&str> = clean.split(['-', '_']).filter(|p| !p.is_empty()).collect();
    let mut out_parts: Vec<String> = Vec::with_capacity(raw_parts.len());
    let mut i = 0;
    while i < raw_parts.len() {
        let p = raw_parts[i];
        if i + 1 < raw_parts.len()
            && p.len() == 1
            && p.chars().all(|c| c.is_ascii_digit())
            && raw_parts[i + 1].len() == 1
            && raw_parts[i + 1].chars().all(|c| c.is_ascii_digit())
        {
            out_parts.push(format!("{}.{}", p, raw_parts[i + 1]));
            i += 2;
            continue;
        }
        let lower = p.to_lowercase();
        let word = match lower.as_str() {
            "gpt" => "GPT".to_string(),
            "o3" => "O3".to_string(),
            "o4" => "O4".to_string(),
            "o5" => "O5".to_string(),
            _ => {
                let mut chars = p.chars();
                match chars.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                    None => String::new(),
                }
            }
        };
        out_parts.push(word);
        i += 1;
    }
    let pretty = out_parts.join(" ");
    if provider == "vertex" && model_id.to_lowercase().contains("claude") {
        format!("{pretty} (Vertex)")
    } else if provider == "bedrock" {
        format!("{pretty} (Bedrock)")
    } else if pretty.is_empty() {
        model_id.to_string()
    } else {
        pretty
    }
}

pub(crate) fn model_sort_key(model_id: &str) -> (u8, i32, String) {
    let full = model_id.to_lowercase();
    if let Some(auto_rank) = ofch_core::provider::auto_model_sort_rank(&full) {
        return (auto_rank, 0, full);
    }
    let low = full.strip_prefix("vertex/").unwrap_or(&full).to_string();
    let family_rank = if low.starts_with("claude-opus") {
        4
    } else if low.starts_with("claude-sonnet") {
        5
    } else if low.starts_with("gemini-4-neon") {
        6
    } else if low.starts_with("gemini-4") || low.starts_with("gemini-helium") {
        7
    } else if low.starts_with("gemini-") {
        8
    } else if low.starts_with("gpt-") || low.starts_with("o3") || low.starts_with("o4") || low.starts_with("codex") {
        9
    } else if low.starts_with("claude-") {
        10
    } else {
        11
    };
    let mut ver: i32 = 0;
    for part in low.split(['-', '_']) {
        if let Some((a, b)) = part.split_once('.') {
            if let (Ok(maj), Ok(min)) = (a.parse::<i32>(), b.parse::<i32>()) {
                ver = maj * 100 + min;
                break;
            }
        } else if let Ok(maj) = part.parse::<i32>() {
            if maj < 100 {
                ver = maj * 100;
                break;
            }
        }
    }
    let tier_bonus = if low.contains("neon") || low.contains("opus") || low.contains("pro") {
        20
    } else if low.contains("lite") || low.contains("mini") || low.contains("haiku") {
        -10
    } else {
        0
    };
    (family_rank, -(ver + tier_bonus), low)
}

pub(crate) fn is_vertex_anthropic_probe_enabled(status: u16, body: &str) -> bool {
    if status == 400 {
        return true;
    }
    if status == 403 {
        let low = body.to_lowercase();
        if low.contains("data sharing") || low.contains("data_sharing") {
            return true;
        }
    }
    false
}

/// Zero-cost `:rawPredict` `{}` probe for Vertex Anthropic Model Garden enablement,
/// with `global` ↔ `us-east5` and `regional` → `global` fallback on HTTP 404.
pub(crate) fn probe_vertex_anthropic_enabled_with_base(
    client: &reqwest::blocking::Client,
    project: &str,
    loc: &str,
    model_id: &str,
    tok: &str,
    base_url_override: Option<&str>,
) -> bool {
    let Ok(proj) = validate_gcp_project_id(project) else {
        return false;
    };
    let loc_lower = loc.trim().to_ascii_lowercase();
    let Ok(valid_loc) = validate_vertex_location(&loc_lower) else {
        return false;
    };
    if model_id.is_empty()
        || !model_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return false;
    }

    let run_loc = |target_loc: &str| -> (u16, String) {
        let url = match base_url_override {
            Some(base) => format!(
                "{}/v1/projects/{proj}/locations/{target_loc}/publishers/anthropic/models/{model_id}:rawPredict",
                base.trim_end_matches('/')
            ),
            None => {
                let host = if target_loc == "global" {
                    "aiplatform.googleapis.com".to_string()
                } else {
                    format!("{target_loc}-aiplatform.googleapis.com")
                };
                format!(
                    "https://{host}/v1/projects/{proj}/locations/{target_loc}/publishers/anthropic/models/{model_id}:rawPredict"
                )
            }
        };
        match client
            .post(&url)
            .bearer_auth(tok)
            .header("Content-Type", "application/json")
            .body("{}")
            .send()
        {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let body = resp.text().unwrap_or_default();
                (code, body)
            }
            Err(_) => (0, String::new()),
        }
    };

    let mut tried: Vec<&str> = vec![valid_loc];
    let (mut status, mut body) = run_loc(valid_loc);
    if status == 404 {
        let fallbacks: &[&str] = if valid_loc == "global" {
            &["us-east5"]
        } else if valid_loc == "us-east5" {
            &["global"]
        } else {
            &["global", "us-east5"]
        };
        for &fb in fallbacks {
            if tried.contains(&fb) {
                continue;
            }
            tried.push(fb);
            let (s2, b2) = run_loc(fb);
            status = s2;
            body = b2;
            if status != 404 {
                break;
            }
        }
    }
    is_vertex_anthropic_probe_enabled(status, &body)
}

fn discover_local_vertex_models_with_base(
    client: &reqwest::blocking::Client,
    project: &str,
    location: &str,
    tok: &str,
    base_url_override: Option<&str>,
) -> Vec<DiscoveredModel> {
    let Ok(proj) = validate_gcp_project_id(project) else {
        return Vec::new();
    };
    let loc_lower = if location.trim().is_empty() {
        "global".to_string()
    } else {
        location.trim().to_ascii_lowercase()
    };
    let Ok(valid_loc) = validate_vertex_location(&loc_lower) else {
        return Vec::new();
    };
    if tok.is_empty() {
        return Vec::new();
    }
    let base = match base_url_override {
        Some(b) => format!("{}/v1beta1", b.trim_end_matches('/')),
        None if valid_loc == "global" => "https://aiplatform.googleapis.com/v1beta1".to_string(),
        None => format!("https://{valid_loc}-aiplatform.googleapis.com/v1beta1"),
    };

    let mut out: Vec<DiscoveredModel> = Vec::new();
    let mut anthropic_candidates: Vec<(String, String)> = Vec::new();
    let mut use_quota_header = true;

    for publisher in ["google", "anthropic"] {
        let mut page_token = String::new();
        for _ in 0..3 {
            let url = format!("{base}/publishers/{publisher}/models");
            let mut qparams: Vec<(&str, &str)> = vec![("pageSize", "100")];
            if !page_token.is_empty() {
                qparams.push(("pageToken", page_token.as_str()));
            }
            let mut req = client.get(&url).query(&qparams).bearer_auth(tok);
            if use_quota_header {
                req = req.header("x-goog-user-project", proj);
            }
            let resp = match req.send() {
                Ok(r) if r.status().is_success() => r,
                Ok(_) if use_quota_header => {
                    use_quota_header = false;
                    match client.get(&url).query(&qparams).bearer_auth(tok).send() {
                        Ok(r) if r.status().is_success() => r,
                        _ => break,
                    }
                }
                _ => break,
            };
            let Ok(data) = resp.json::<Value>() else {
                break;
            };
            let items = data
                .get("publisherModels")
                .or_else(|| data.get("models"))
                .and_then(|v| v.as_array());
            if let Some(arr) = items {
                for item in arr {
                    let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
                    let mut mid = raw_name.rsplit('/').next().unwrap_or(raw_name);
                    if let Some((head, _)) = mid.split_once('@') {
                        mid = head;
                    }
                    if is_coding_model_candidate(mid, "vertex") {
                        let dn = item.get("displayName").and_then(|v| v.as_str()).unwrap_or("");
                        if publisher == "anthropic" {
                            anthropic_candidates.push((mid.to_string(), dn.to_string()));
                        } else {
                            out.push(DiscoveredModel {
                                id: mid.to_string(),
                                label: human_model_label(mid, "vertex", dn),
                                provider: "vertex".to_string(),
                            });
                        }
                    }
                }
            }
            page_token = data
                .get("nextPageToken")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            if page_token.is_empty() {
                break;
            }
        }
    }

    if !anthropic_candidates.is_empty() {
        let mut seen_ant = HashSet::new();
        let dedup_ant: Vec<(String, String)> = anthropic_candidates
            .into_iter()
            .filter(|(m, _)| seen_ant.insert(m.clone()))
            .collect();
        let probed: Vec<(String, String, bool)> = std::thread::scope(|s| {
            let handles: Vec<_> = dedup_ant
                .into_iter()
                .map(|(mid, dn)| {
                    s.spawn(move || {
                        let ok = probe_vertex_anthropic_enabled_with_base(
                            client,
                            proj,
                            valid_loc,
                            &mid,
                            tok,
                            base_url_override,
                        );
                        (mid, dn, ok)
                    })
                })
                .collect();
            handles.into_iter().filter_map(|h| h.join().ok()).collect()
        });
        for (mid, dn, ok) in probed {
            if ok {
                let full_id = format!("vertex/{mid}");
                out.push(DiscoveredModel {
                    label: human_model_label(&full_id, "vertex", &dn),
                    id: full_id,
                    provider: "vertex".to_string(),
                });
            }
        }
    }
    out
}

fn discover_local_anthropic_models(client: &reqwest::blocking::Client, api_key: &str) -> Vec<DiscoveredModel> {
    let Ok(resp) = client
        .get("https://api.anthropic.com/v1/models?limit=100")
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .send()
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let mid = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if is_coding_model_candidate(mid, "anthropic") {
                let dn = item.get("display_name").and_then(|v| v.as_str()).unwrap_or("");
                out.push(DiscoveredModel {
                    id: mid.to_string(),
                    label: human_model_label(mid, "anthropic", dn),
                    provider: "anthropic".to_string(),
                });
            }
        }
    }
    out
}

fn discover_local_openai_models(client: &reqwest::blocking::Client, api_key: &str) -> Vec<DiscoveredModel> {
    let Ok(resp) = client
        .get("https://api.openai.com/v1/models")
        .bearer_auth(api_key)
        .send()
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            let mid = item.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
            if is_coding_model_candidate(mid, "openai") {
                out.push(DiscoveredModel {
                    id: mid.to_string(),
                    label: human_model_label(mid, "openai", ""),
                    provider: "openai".to_string(),
                });
            }
        }
    }
    out
}

fn discover_local_gemini_models(client: &reqwest::blocking::Client, api_key: &str) -> Vec<DiscoveredModel> {
    let Ok(resp) = client
        .get("https://generativelanguage.googleapis.com/v1beta/models?pageSize=100")
        .header("x-goog-api-key", api_key)
        .send()
    else {
        return Vec::new();
    };
    if !resp.status().is_success() {
        return Vec::new();
    }
    let Ok(data) = resp.json::<Value>() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(arr) = data.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            let raw_name = item.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let mid = raw_name.rsplit('/').next().unwrap_or(raw_name);
            let supports_gen = item
                .get("supportedGenerationMethods")
                .and_then(|v| v.as_array())
                .map(|m| m.is_empty() || m.iter().any(|x| x.as_str() == Some("generateContent")))
                .unwrap_or(true);
            if supports_gen && is_coding_model_candidate(mid, "gemini") {
                let dn = item.get("displayName").and_then(|v| v.as_str()).unwrap_or("");
                out.push(DiscoveredModel {
                    id: mid.to_string(),
                    label: human_model_label(mid, "vertex", dn),
                    provider: "vertex".to_string(),
                });
            }
        }
    }
    out
}

fn discover_local_bedrock_models(client: &reqwest::blocking::Client, region: &str, api_key: &str) -> Vec<DiscoveredModel> {
    let reg_lower = if region.trim().is_empty() {
        "us-east-1".to_string()
    } else {
        region.trim().to_ascii_lowercase()
    };
    let Ok(valid_reg) = validate_aws_region(&reg_lower) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Ok(resp) = client
        .get(format!("https://bedrock.{valid_reg}.amazonaws.com/inference-profiles?maxResults=100"))
        .bearer_auth(api_key)
        .send()
    {
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>() {
                if let Some(arr) = data.get("inferenceProfileSummaries").and_then(|v| v.as_array()) {
                    for item in arr {
                        let mid = item.get("inferenceProfileId").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if is_coding_model_candidate(mid, "bedrock") {
                            let dn = item.get("inferenceProfileName").and_then(|v| v.as_str()).unwrap_or("");
                            out.push(DiscoveredModel {
                                id: mid.to_string(),
                                label: human_model_label(mid, "bedrock", dn),
                                provider: "bedrock".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    if !out.is_empty() {
        return out;
    }
    if let Ok(resp) = client
        .get(format!("https://bedrock.{valid_reg}.amazonaws.com/foundation-models?byOutputModality=TEXT"))
        .bearer_auth(api_key)
        .send()
    {
        if resp.status().is_success() {
            if let Ok(data) = resp.json::<Value>() {
                if let Some(arr) = data.get("modelSummaries").and_then(|v| v.as_array()) {
                    for item in arr {
                        let mid = item.get("modelId").and_then(|v| v.as_str()).unwrap_or("").trim();
                        if is_coding_model_candidate(mid, "bedrock") {
                            let dn = item.get("modelName").and_then(|v| v.as_str()).unwrap_or("");
                            out.push(DiscoveredModel {
                                id: mid.to_string(),
                                label: human_model_label(mid, "bedrock", dn),
                                provider: "bedrock".to_string(),
                            });
                        }
                    }
                }
            }
        }
    }
    out
}

/// Discover live models directly from locally configured BYOK providers (matching Desktop v0.6.12).
pub fn discover_local_byok_models() -> Vec<DiscoveredModel> {
    let Ok(client) = build_http_client(Duration::from_secs(8)) else {
        return Vec::new();
    };
    let keys = load_local_keys();
    let ant_key = {
        let e = env_non_empty("ANTHROPIC_API_KEY");
        if !e.is_empty() { e } else { key_str(&keys, "anthropic_api_key") }
    };
    let oai_key = {
        let e = env_non_empty("OPENAI_API_KEY");
        if !e.is_empty() { e } else { key_str(&keys, "openai_api_key") }
    };
    let gem_key = {
        let e = env_non_empty("GEMINI_API_KEY");
        if !e.is_empty() { e } else { key_str(&keys, "gemini_api_key") }
    };
    let bdr_key = [
        env_non_empty("AWS_BEARER_TOKEN_BEDROCK"),
        env_non_empty("BEDROCK_API_KEY"),
        key_str(&keys, "bedrock_api_key"),
    ]
    .into_iter()
    .find(|s| !s.is_empty())
    .unwrap_or_default();
    let bdr_reg = validated_aws_region(&keys).unwrap_or_default();
    let vtx_proj = detect_gcloud_project();
    let vtx_loc = validated_vertex_location(&keys).unwrap_or_default();
    let vtx_tok = if !vtx_proj.is_empty() && validate_gcp_project_id(&vtx_proj).is_ok() && !vtx_loc.is_empty() {
        fetch_gcloud_access_token()
    } else {
        String::new()
    };

    let (ant, oai, gem, vtx, bdr) = std::thread::scope(|s| {
        let h_ant = s.spawn(|| {
            if !ant_key.is_empty() {
                discover_local_anthropic_models(&client, &ant_key)
            } else {
                Vec::new()
            }
        });
        let h_oai = s.spawn(|| {
            if !oai_key.is_empty() {
                discover_local_openai_models(&client, &oai_key)
            } else {
                Vec::new()
            }
        });
        let h_gem = s.spawn(|| {
            if !gem_key.is_empty() {
                discover_local_gemini_models(&client, &gem_key)
            } else {
                Vec::new()
            }
        });
        let h_vtx = s.spawn(|| {
            if !vtx_proj.is_empty() && !vtx_tok.is_empty() && !vtx_loc.is_empty() {
                discover_local_vertex_models_with_base(&client, &vtx_proj, &vtx_loc, &vtx_tok, None)
            } else {
                Vec::new()
            }
        });
        let h_bdr = s.spawn(|| {
            if !bdr_key.is_empty() && !bdr_reg.is_empty() {
                discover_local_bedrock_models(&client, &bdr_reg, &bdr_key)
            } else {
                Vec::new()
            }
        });
        (
            h_ant.join().unwrap_or_default(),
            h_oai.join().unwrap_or_default(),
            h_gem.join().unwrap_or_default(),
            h_vtx.join().unwrap_or_default(),
            h_bdr.join().unwrap_or_default(),
        )
    });

    let has_ant = !ant.is_empty();
    let has_oai = !oai.is_empty();
    let has_vtx_claude = vtx.iter().any(|m| m.id.starts_with("vertex/claude-"));
    let has_gem_or_vtx_gemini = !gem.is_empty() || vtx.iter().any(|m| !m.id.starts_with("vertex/claude-"));

    let mut auto_models: Vec<DiscoveredModel> = Vec::new();
    let push_auto = |out: &mut Vec<DiscoveredModel>, id: &str| {
        if let Some(spec) = ofch_core::provider::auto_model_spec(id) {
            out.push(DiscoveredModel {
                id: spec.id.to_string(),
                label: spec.label.to_string(),
                provider: spec.provider.to_string(),
            });
        }
    };
    if has_ant {
        push_auto(&mut auto_models, ofch_core::provider::AUTO_MODEL_CLAUDE);
    }
    if has_vtx_claude {
        push_auto(&mut auto_models, ofch_core::provider::AUTO_MODEL_VERTEX_CLAUDE);
    }
    if has_gem_or_vtx_gemini {
        push_auto(&mut auto_models, ofch_core::provider::AUTO_MODEL_GEMINI);
    }
    if has_oai {
        push_auto(&mut auto_models, ofch_core::provider::AUTO_MODEL_OPENAI);
    }

    let mut seen = HashSet::new();
    let mut combined: Vec<DiscoveredModel> = Vec::new();
    for item in auto_models
        .into_iter()
        .chain(ant)
        .chain(oai)
        .chain(vtx)
        .chain(gem)
        .chain(bdr)
    {
        if seen.insert(item.id.clone()) {
            combined.push(item);
        }
    }
    combined.sort_by(|a, b| model_sort_key(&a.id).cmp(&model_sort_key(&b.id)));
    combined
}

// --- Savings Math ---
pub fn fmt_usd_short(v: f64) -> String {
    if v >= 10.0 { format!("${v:.1}") }
    else if v >= 0.1 { format!("${v:.2}") }
    else { format!("${v:.3}") }
}

pub fn resolve_savings_policy(org: Option<&Value>) -> (bool, String, f64, f64) {
    let sav = org.and_then(|o| o.get("savings"));
    let pol = org.and_then(|o| o.get("policies"));
    let enabled = sav
        .and_then(|s| s.get("enabled"))
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| {
            pol.and_then(|p| p.get("show_cost_savings"))
                .and_then(|v| v.as_bool())
                .unwrap_or(true)
        });
    let baseline = sav
        .and_then(|s| s.get("baseline"))
        .or_else(|| pol.and_then(|p| p.get("savings_baseline")))
        .and_then(|v| v.as_str())
        .unwrap_or("both")
        .to_lowercase();
    let cc = sav
        .and_then(|s| s.get("claude_code_multiplier"))
        .or_else(|| pol.and_then(|p| p.get("claude_code_multiplier")))
        .and_then(|v| v.as_f64())
        .unwrap_or(DEFAULT_CC_MULT)
        .max(1.05);
    let ag = sav
        .and_then(|s| s.get("antigravity_multiplier"))
        .or_else(|| pol.and_then(|p| p.get("antigravity_multiplier")))
        .and_then(|v| v.as_f64())
        .unwrap_or(DEFAULT_AG_MULT)
        .max(1.05);
    (enabled, baseline, cc, ag)
}

pub fn format_savings_compact(actual_usd: f64, org: Option<&Value>) -> String {
    let (enabled, baseline, cc, ag) = resolve_savings_policy(org);
    if !enabled || actual_usd <= 0.0005 {
        return String::new();
    }
    let s_cc = (actual_usd * cc - actual_usd).max(0.0);
    let s_ag = (actual_usd * ag - actual_usd).max(0.0);
    if baseline == "claude_code" {
        format!("saved ~{} vs CC", fmt_usd_short(s_cc))
    } else if baseline == "antigravity" {
        format!("saved ~{} vs AG", fmt_usd_short(s_ag))
    } else {
        let lo = s_cc.min(s_ag);
        let hi = s_cc.max(s_ag);
        format!("saved ~{}–{}", fmt_usd_short(lo), fmt_usd_short(hi))
    }
}

// --- Session Persistence ---
pub fn make_session_id() -> String {
    let ts = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let mut rnd = [0u8; 3];
    rand::thread_rng().fill_bytes(&mut rnd);
    format!("cli-{ts:x}-{}", hex::encode(rnd))
}

#[cfg(test)]
fn persist_cli_session_in(
    dir: &Path,
    id: &str,
    title: &str,
    cwd: &Path,
    model: &str,
    effort: &str,
    spent_usd: f64,
    turns: usize,
    base_thinking: &str,
    turn_state: &Value,
    contents: &[Value],
) -> Result<(), String> {
    let id = ofch_core::validate::validate_session_id(id)?;
    let now_s = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
    let rec = json!({
        "id": id,
        "cwd": cwd.display().to_string(),
        "model": model,
        "effort": effort,
        "title": title,
        "updated_at": format!("{now_s}"),
        "spent_usd": spent_usd,
        "turns": turns,
        "base_thinking_level": base_thinking,
        "turn_state": turn_state,
        "contents": contents,
    });
    write_private_json(&dir.join(format!("{id}.json")), &rec)
}

pub fn persist_cli_session(
    id: &str,
    title: &str,
    cwd: &Path,
    branch: Option<&str>,
    model: &str,
    effort: &str,
    status: &str,
    spent_usd: f64,
    cost_delta_usd: f64,
    turns: usize,
    ctx_tokens: u64,
    cache_pct: u64,
    base_thinking: &str,
    turn_state: &Value,
    contents: &[Value],
    append_ui_entries: &[Value],
    reset_ui_history: bool,
) {
    let upd = ofch_core::sessions::CliSessionSyncUpdate {
        id,
        title,
        cwd,
        branch,
        model,
        effort,
        status,
        spent_usd,
        cost_delta_usd,
        turns,
        ctx_tokens,
        cache_pct,
        base_thinking_level: base_thinking,
        turn_state,
        contents,
        append_ui_entries,
        reset_ui_history,
    };
    let _ = ofch_core::sessions::persist_cli_session_unified(&ofch_data_dir(), &upd);
}

pub fn list_cli_sessions(limit: usize) -> Vec<Value> {
    ofch_core::sessions::list_unified_sessions(&ofch_data_dir(), limit)
}

/// The newest session (CLI or Desktop) that ran in this folder (matching workspace_path or repo_path).
pub fn last_session_in(folder: &Path) -> Option<Value> {
    ofch_core::sessions::find_latest_session_for_workspace(&ofch_data_dir(), folder)
}

// --- Git helpers. `wrap` starts the sandbox, see `git_command` ---
pub fn get_git_info(cwd: &Path, wrap: &[String]) -> Option<(String, bool)> {
    let br = git_command(cwd, wrap).args(["rev-parse", "--abbrev-ref", "HEAD"]).output().ok()?;
    if !br.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&br.stdout).trim().to_string();
    let st = git_command(cwd, wrap).args(["status", "--porcelain"]).output().ok()?;
    let dirty = st.status.success() && !String::from_utf8_lossy(&st.stdout).trim().is_empty();
    Some((branch, dirty))
}

pub fn print_git_diff(cwd: &Path, wrap: &[String], c: bool) {
    let Ok(diff) = git_command(cwd, wrap).args(["diff", "--no-ext-diff", "--no-textconv"]).output() else {
        println!("{}", dim("  Not a git repository (or git unavailable).\n", c));
        return;
    };
    if !diff.status.success() {
        println!("{}", dim("  Not a git repository.\n", c));
        return;
    }
    let raw = String::from_utf8_lossy(&diff.stdout);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        println!("{}", dim("  Working tree clean — no unstaged diffs.\n", c));
        return;
    }
    if let Ok(stat) = git_command(cwd, wrap).args(["diff", "--no-ext-diff", "--no-textconv", "--stat"]).output() {
        let s = String::from_utf8_lossy(&stat.stdout);
        if !s.trim().is_empty() {
            println!("\n{}\n", dim(s.trim(), c));
        }
    }
    let lines: Vec<&str> = trimmed.lines().collect();
    for l in lines.iter().take(140) {
        if l.starts_with("+++") || l.starts_with("---") { println!("{}", bold(l, c)); }
        else if l.starts_with('+') { println!("{}", green(l, c)); }
        else if l.starts_with('-') { println!("{}", red(l, c)); }
        else if l.starts_with("@@") { println!("{}", cyan(l, c)); }
        else { println!("{}", dim(l, c)); }
    }
    if lines.len() > 140 {
        println!("{}", dim(&format!("\n  … +{} more diff lines (run `git diff` for full output)", lines.len() - 140), c));
    }
    println!();
}

// --- Git Checkpoints for `/undo` and `/rewind` ---
/// Snapshot of the workspace as a git tree, written without touching the user's index or files.
#[derive(Clone, Debug, PartialEq)]
pub struct GitSnapshot {
    tree: String,
    /// False when there were too many untracked files to hash on every turn.
    has_untracked: bool,
}

const MAX_SNAPSHOT_UNTRACKED_FILES: usize = 2_000;
const MAX_SNAPSHOT_UNTRACKED_BYTES: u64 = 50 * 1024 * 1024;

fn git_bytes(cwd: &Path, wrap: &[String], index: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = git_command(cwd, wrap);
    cmd.args(args);
    if let Some(ix) = index {
        cmd.env("GIT_INDEX_FILE", ix);
    }
    // Ctrl+C stops the agent's command. What it changed until then has to be recorded all the same.
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

fn git_line(cwd: &Path, wrap: &[String], index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    git_bytes(cwd, wrap, index, args).map(|o| String::from_utf8_lossy(&o).trim().to_string())
}

/// Private index file that is removed when dropped.
struct TempIndex(PathBuf);

impl TempIndex {
    fn new() -> Self {
        Self(env::temp_dir().join(format!("ofch-index-{}", make_session_id())))
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Takes snapshots of tracked and (non-ignored) untracked files under `cwd`. It keeps an index of its own, so that a
/// snapshot is quick when nothing changed since the last one.
pub struct Snapshots {
    cwd: PathBuf,
    index: TempIndex,
    last: Option<GitSnapshot>,
    failed: bool,
}

impl Snapshots {
    pub fn new(cwd: &Path) -> Self {
        Self { cwd: cwd.to_path_buf(), index: TempIndex::new(), last: None, failed: false }
    }

    /// `None` when there is no git repository or git fails. Then the later ones fail too.
    pub fn take(&mut self, wrap: &[String]) -> Option<GitSnapshot> {
        if !self.failed {
            self.last = self.update(wrap);
            self.failed = self.last.is_none();
        }
        self.last.clone()
    }

    fn update(&self, wrap: &[String]) -> Option<GitSnapshot> {
        let git = |args: &[&str]| git_line(&self.cwd, wrap, Some(&self.index.0), args).ok();
        match &self.last {
            Some(last) if git(&["add", "-n", if last.has_untracked { "-A" } else { "-u" }, "--", "."])?.is_empty() => return Some(last.clone()),
            Some(_) => {}
            // Start from the real index so unchanged tracked files are not hashed again
            None => {
                let real_index = git_line(&self.cwd, wrap, None, &["rev-parse", "--git-path", "index"]).ok()?;
                let _ = fs::copy(self.cwd.join(real_index), &self.index.0);
            }
        }
        let has_untracked = self.last.as_ref().is_none_or(|l| l.has_untracked) && self.untracked_is_small(wrap);
        git(&["add", if has_untracked { "-A" } else { "-u" }, "--", "."])?;
        Some(GitSnapshot { tree: git(&["write-tree"])?, has_untracked })
    }

    fn untracked_is_small(&self, wrap: &[String]) -> bool {
        let Ok(list) = git_bytes(&self.cwd, wrap, Some(&self.index.0), &["ls-files", "-o", "--exclude-standard", "-z"]) else {
            return false;
        };
        let mut bytes = 0u64;
        for (n, name) in list.split(|b| *b == 0).filter(|n| !n.is_empty()).enumerate() {
            if n >= MAX_SNAPSHOT_UNTRACKED_FILES {
                return false;
            }
            let path = self.cwd.join(String::from_utf8_lossy(name).as_ref());
            bytes += fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
            if bytes > MAX_SNAPSHOT_UNTRACKED_BYTES {
                return false;
            }
        }
        true
    }
}

/// How one file differs between two snapshots. `old` and `new` are its mode and content.
struct FileChange {
    path: String,
    old: String,
    new: String,
}

/// Mode and content of a file that does not exist
fn is_missing(version: &str) -> bool {
    version.starts_with("000000")
}

/// Every file under `cwd` that differs between two snapshots; submodules are left out. Paths start at the top of the
/// repository.
fn changed_files(cwd: &Path, wrap: &[String], from: &GitSnapshot, to: &GitSnapshot) -> Result<Vec<FileChange>, String> {
    if from.tree == to.tree {
        return Ok(Vec::new());
    }
    let raw = git_bytes(cwd, wrap, None, &["diff-tree", "-r", "-z", "--no-renames", &from.tree, &to.tree, "--", "."])?;
    let text = String::from_utf8(raw).map_err(|_| "file name is not valid UTF-8".to_string())?;
    let mut fields = text.split('\0');
    let mut out = Vec::new();
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        // ":<old mode> <new mode> <old content> <new content> <status>"
        let meta: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [old_mode, new_mode, old, new, _] = meta[..] else { continue };
        if old_mode != "160000" && new_mode != "160000" {
            out.push(FileChange { path: path.to_string(), old: format!("{old_mode} {old}"), new: format!("{new_mode} {new}") });
        }
    }
    Ok(out)
}

/// What changed between two snapshots, in the form that the checks after an edit expect.
pub fn changed_names(cwd: &Path, wrap: &[String], from: &Option<GitSnapshot>, to: &Option<GitSnapshot>) -> BTreeSet<String> {
    let (Some(from), Some(to)) = (from, to) else { return BTreeSet::new() };
    changed_files(cwd, wrap, from, to).unwrap_or_default().into_iter().map(|c| format!("{}|", c.path)).collect()
}

/// What `/undo` does to the files.
#[derive(Debug, Default, PartialEq)]
pub struct UndoPlan {
    /// Files that get their old content back, by the tree that has it
    restore: BTreeMap<String, Vec<String>>,
    /// Files that the agent created
    pub delete: Vec<String>,
    /// Files that changed while no command of the agent was running. They are the user's own and stay as they are.
    pub keep: Vec<String>,
    /// There were too many untracked files to record all of them
    pub incomplete: bool,
}

impl UndoPlan {
    pub fn restore(&self) -> Vec<&String> {
        let mut paths: Vec<_> = self.restore.values().flatten().collect();
        paths.sort();
        paths
    }

    pub fn is_empty(&self) -> bool {
        self.restore.is_empty() && self.delete.is_empty()
    }
}

/// Works out how to take back what the agent's commands did. `commands` holds the files before and after each command,
/// oldest first. What changed in between is not from the agent. Changes nothing.
pub fn plan_undo(cwd: &Path, wrap: &[String], commands: &[(GitSnapshot, GitSnapshot)]) -> Result<UndoPlan, String> {
    struct ByAgent {
        tree_before: String,
        old: String,
        new: String,
    }
    let now = Snapshots::new(cwd).take(wrap).ok_or("could not read the current workspace")?;
    let root = PathBuf::from(git_line(cwd, wrap, None, &["rev-parse", "--show-toplevel"])?);
    let mut plan = UndoPlan { incomplete: !now.has_untracked, ..Default::default() };
    let mut by_agent: BTreeMap<String, ByAgent> = BTreeMap::new();
    let mut by_user: BTreeSet<String> = BTreeSet::new();

    for (i, (before, after)) in commands.iter().enumerate() {
        let complete = before.has_untracked && after.has_untracked;
        plan.incomplete |= !complete;
        for c in changed_files(cwd, wrap, before, after)? {
            // Without full snapshots a "new" or "deleted" file may simply be an untracked file that one of them did
            // not cover; bringing back a file that is really gone is always safe
            let really_gone = is_missing(&c.new) && fs::symlink_metadata(root.join(&c.path)).is_err();
            if !complete && (is_missing(&c.old) || is_missing(&c.new)) && !really_gone {
                continue;
            }
            let first = by_agent.entry(c.path).or_insert_with_key(|path| {
                by_user.remove(path); // the user's edit from before is part of what comes back
                ByAgent { tree_before: before.tree.clone(), old: c.old, new: String::new() }
            });
            first.new = c.new;
        }
        let next = commands.get(i + 1).map_or(&now, |(before, _)| before);
        by_user.extend(changed_files(cwd, wrap, after, next)?.into_iter().map(|c| c.path));
    }

    for (path, c) in by_agent {
        if by_user.contains(&path) || c.old == c.new {
            continue;
        }
        if is_missing(&c.old) {
            plan.delete.push(path);
        } else {
            plan.restore.entry(c.tree_before).or_default().push(path);
        }
    }
    plan.keep = by_user.into_iter().collect();
    Ok(plan)
}

pub fn undo_files(cwd: &Path, wrap: &[String], plan: &UndoPlan) -> Result<(), String> {
    let root = PathBuf::from(git_line(cwd, wrap, None, &["rev-parse", "--show-toplevel"])?);
    let real_cwd = fs::canonicalize(cwd).map_err(|e| e.to_string())?; // comparable with git's root
    for path in &plan.delete {
        fs::remove_file(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        // Drop directories the turn created; stops at the first one that is not empty
        let mut dir = root.join(path);
        while dir.pop() && dir != root && dir != real_cwd && fs::remove_dir(&dir).is_ok() {}
    }
    for (tree, paths) in &plan.restore {
        let index = TempIndex::new();
        git_bytes(&root, wrap, Some(&index.0), &["read-tree", tree])?;
        for chunk in paths.chunks(200) {
            let mut args = vec!["checkout-index", "-f", "--"];
            args.extend(chunk.iter().map(String::as_str));
            git_bytes(&root, wrap, Some(&index.0), &args)?;
        }
    }
    Ok(())
}

// --- `.agents/skills/` Progressive Discovery ---
#[cfg(test)]
pub fn discover_skills(cwd: &Path) -> Vec<Value> {
    ofch_core::skills::discover_workspace_skills(cwd)
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "description": s.description,
                "path": s.path,
            })
        })
        .collect()
}

/// Discover all workspace + personal skills for CLI autocomplete, `/skills`, and explicit invocation.
pub fn discover_all_skills(cwd: &Path) -> Vec<ofch_core::skills::DiscoveredSkill> {
    let home = env::var_os("HOME").map(PathBuf::from);
    ofch_core::skills::discover_cli_skills(cwd, home.as_deref())
}

/// Format passive model-invocable skills (capped at `MAX_SKILLS`, excluding `disable-model-invocation`)
/// for `workspace_meta.skills`.
pub fn passive_skills_json(skills: &[ofch_core::skills::DiscoveredSkill]) -> Vec<Value> {
    ofch_core::skills::passive_model_skills(skills)
        .into_iter()
        .map(|s| {
            json!({
                "name": s.name,
                "description": s.description,
                "path": s.path,
            })
        })
        .collect()
}

/// Fast workspace file indexer for `@file` fuzzy picker (includes `.gitignore`d files like `logs/`, skipping heavy build/vcs dirs).
pub fn index_workspace_files(cwd: &Path, max_files: usize) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, depth: usize, out: &mut Vec<String>, max_files: usize) {
        if depth > 4 || out.len() >= max_files {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else { return; };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            if out.len() >= max_files {
                break;
            }
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if matches!(name, ".git" | "node_modules" | "target" | ".venv" | "venv" | "__pycache__" | ".next") {
                continue;
            }
            if p.is_dir() {
                walk(base, &p, depth + 1, out, max_files);
            } else if p.is_file() {
                if let Ok(rel) = p.strip_prefix(base) {
                    out.push(rel.display().to_string());
                }
            }
        }
    }
    walk(cwd, cwd, 0, &mut out, max_files);
    out
}

/// Parse compound shell commands (`cd dir && rm ... ; ...`) to surface the actual non-trivial commands.
pub fn extract_meaningful_commands(cmd: &str) -> Vec<String> {
    let mut parts = Vec::new();
    for seg in cmd.split("&&").flat_map(|s| s.split(';')).flat_map(|s| s.split("||")) {
        let t = seg.trim();
        if t.is_empty() { continue; }
        // Ignore pure `cd <dir>` navigation prefixes when summarizing compound commands
        if t.starts_with("cd ") && !t.contains('|') {
            continue;
        }
        parts.push(t.to_string());
    }
    if parts.is_empty() && !cmd.trim().is_empty() {
        parts.push(cmd.trim().to_string());
    }
    parts
}

/// Play a subtle completion bell / macOS Glass sound when a long task finishes.
pub fn notify_completion() {
    print!("\x07");
    let _ = std::io::Write::flush(&mut std::io::stdout());
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("afplay")
            .arg("/System/Library/Sounds/Glass.aiff")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

/// Minimal base64 encoder (zero extra crate needed) for `--file` PDF/image attachments.

pub fn mime_for_path(p: &Path) -> &'static str {
    match p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "pdf" => "application/pdf",
        _ => "text/plain",
    }
}

#[cfg(test)]
mod snapshot_tests {
    use super::*;

    fn repo() -> PathBuf {
        let dir = env::temp_dir().join(format!("ofch-undo-{}", make_session_id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        git_bytes(&dir, &[], None, &["init", "-q"]).unwrap();
        for f in ["agent.txt", "user.txt", "both.txt", "gone.txt"] {
            fs::write(dir.join(f), "base\n").unwrap();
        }
        git_bytes(&dir, &[], None, &["add", "."]).unwrap();
        git_bytes(&dir, &[], None, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "x"]).unwrap();
        dir
    }

    /// Snapshots around something that a command of the agent does.
    fn command(all: &mut Snapshots, change: impl FnOnce()) -> (GitSnapshot, GitSnapshot) {
        let before = all.take(&[]).unwrap();
        change();
        (before, all.take(&[]).unwrap())
    }

    #[test]
    fn git_calls_start_behind_the_sandbox() {
        let dir = repo();
        let log = dir.join(".git/calls");
        let wrap = ["sh", "-c", &format!("echo x >> '{}'; exec \"$@\"", log.display()), "sh"].map(String::from);
        let calls = || fs::read_to_string(&log).unwrap_or_default().lines().count();
        assert!(get_git_info(&dir, &wrap).is_some());
        assert_eq!(calls(), 2);
        let mut all = Snapshots::new(&dir);
        assert!(all.take(&wrap).is_some());
        assert_eq!(calls(), 6);
        assert!(all.take(&wrap).is_some());
        assert_eq!(calls(), 7, "without a change one call is enough");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_reverts_the_agent_but_keeps_user_edits() {
        let dir = repo();
        let read = |f: &str| fs::read_to_string(dir.join(f)).unwrap();
        fs::write(dir.join("notes.txt"), "user untracked").unwrap();
        fs::write(dir.join("agent.txt"), "uncommitted user work").unwrap();
        git_bytes(&dir, &[], None, &["add", "agent.txt"]).unwrap();
        let staged = git_line(&dir, &[], None, &["diff", "--no-ext-diff", "--no-textconv", "--cached"]).unwrap();

        let turn = command(&mut Snapshots::new(&dir), || {
            fs::write(dir.join("agent.txt"), "agent").unwrap();
            fs::write(dir.join("both.txt"), "agent").unwrap();
            fs::write(dir.join("notes.txt"), "agent").unwrap();
            fs::remove_file(dir.join("gone.txt")).unwrap();
            fs::create_dir_all(dir.join("new/deep")).unwrap();
            fs::write(dir.join("new/deep/file.txt"), "agent").unwrap();
        });
        fs::write(dir.join("user.txt"), "user work").unwrap();
        fs::write(dir.join("both.txt"), "user work on top").unwrap();

        let plan = plan_undo(&dir, &[], &[turn]).unwrap();
        assert_eq!(plan.restore(), ["agent.txt", "gone.txt", "notes.txt"]);
        assert_eq!(plan.delete, ["new/deep/file.txt"]);
        assert_eq!(plan.keep, ["both.txt", "user.txt"]);
        assert_eq!(read("agent.txt"), "agent", "a plan changes nothing");
        undo_files(&dir, &[], &plan).unwrap();
        assert_eq!(read("agent.txt"), "uncommitted user work");
        assert_eq!(read("notes.txt"), "user untracked");
        assert_eq!(read("gone.txt"), "base\n");
        assert!(!dir.join("new").exists(), "files the agent created must go");
        assert_eq!(read("user.txt"), "user work");
        assert_eq!(read("both.txt"), "user work on top");
        assert_eq!(git_line(&dir, &[], None, &["diff", "--no-ext-diff", "--no-textconv", "--cached"]).unwrap(), staged, "index must not change");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_leaves_files_alone_that_changed_between_commands() {
        let dir = repo();
        let write = |f: &str, text: &str| fs::write(dir.join(f), text).unwrap();
        let read = |f: &str| fs::read_to_string(dir.join(f)).unwrap();
        let mut all = Snapshots::new(&dir);
        let first = command(&mut all, || {
            write("agent.txt", "agent 1");
            write("both.txt", "agent");
        });
        // The user works on while the model thinks
        write("user.txt", "user");
        write("mine.txt", "user");
        write("both.txt", "agent and user");
        let nothing = command(&mut all, || {});
        write("gone.txt", "user first");
        let second = command(&mut all, || {
            write("agent.txt", "agent 2");
            write("gone.txt", "agent after the user");
            write("both.txt", "agent again");
            write("made.txt", "agent");
        });

        let plan = plan_undo(&dir, &[], &[first, nothing, second]).unwrap();
        assert_eq!((plan.restore(), &plan.delete), (vec![&"agent.txt".to_string(), &"gone.txt".to_string()], &vec!["made.txt".to_string()]));
        assert_eq!(plan.keep, ["both.txt", "mine.txt", "user.txt"]);
        undo_files(&dir, &[], &plan).unwrap();
        assert_eq!((read("agent.txt").as_str(), read("gone.txt").as_str()), ("base\n", "user first"));
        assert_eq!((read("both.txt").as_str(), read("user.txt").as_str(), read("mine.txt").as_str()), ("agent again", "user", "user"));
        assert!(!dir.join("made.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_works_from_a_subdirectory() {
        let dir = repo();
        let sub = dir.join("sub");
        let turn = command(&mut Snapshots::new(&sub), || fs::write(sub.join("a.txt"), "agent").unwrap());
        fs::write(dir.join("user.txt"), "outside of the workspace").unwrap();
        let plan = plan_undo(&sub, &[], &[turn]).unwrap();
        assert_eq!((&plan.delete, plan.keep.len()), (&vec!["sub/a.txt".to_string()], 0));
        undo_files(&sub, &[], &plan).unwrap();
        assert!(!sub.join("a.txt").exists() && sub.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_never_deletes_files_it_did_not_fully_snapshot() {
        let dir = repo();
        let (mut before, after) = command(&mut Snapshots::new(&dir), || fs::write(dir.join("mine.txt"), "user").unwrap());
        before.has_untracked = false;
        let plan = plan_undo(&dir, &[], &[(before, after)]).unwrap();
        assert!(plan.is_empty() && plan.incomplete);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn org_vault_summary_uses_shared_ofch_core_parser() {
        let org = serde_json::json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "wif",
                    "project": "two-bed-one-gpu",
                    "wif_configured": true,
                    "sa_configured": false
                },
                "bedrock": {
                    "enabled": true,
                    "auth_mode": "oidc",
                    "region": "eu-central-1",
                    "oidc_configured": true,
                    "key_configured": false
                }
            }
        });
        assert_eq!(org_vault_summary(Some(&org)), vec!["vertex", "bedrock"]);
    }

    #[cfg(unix)]
    #[test]
    fn write_private_json_is_atomic_0600_and_never_follows_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = env::temp_dir().join(format!("ofch-priv-{:x}", rand::random::<u64>()));
        let cfg_dir = tmp.join("cfg");
        let victim = tmp.join("victim.txt");
        fs::create_dir_all(&tmp).unwrap();
        fs::write(&victim, "DO_NOT_TOUCH").unwrap();

        // Normal write creates 0700 parent dir and 0600 regular file atomically
        let normal = cfg_dir.join("session.json");
        write_private_json(&normal, &json!({ "token": "secret" })).unwrap();
        let meta = fs::symlink_metadata(&normal).unwrap();
        assert!(!meta.file_type().is_symlink());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&cfg_dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(load_json_obj(&normal).get("token").and_then(|v| v.as_str()), Some("secret"));

        // Symlink target must be rejected outright without touching the victim
        let link = cfg_dir.join("link-session.json");
        std::os::unix::fs::symlink(&victim, &link).unwrap();
        let err = write_private_json(&link, &json!({ "token": "evil" })).unwrap_err();
        assert!(err.contains("symlink"), "{err}");
        assert_eq!(fs::read_to_string(&victim).unwrap(), "DO_NOT_TOUCH");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn google_token_uri_validation_blocks_arbitrary_exfil_hosts() {
        let client = build_http_client(Duration::from_secs(5)).unwrap();
        let evil_adc = json!({
            "type": "authorized_user",
            "client_id": "cid",
            "client_secret": "csec",
            "refresh_token": "rtok",
            "token_uri": "http://127.0.0.1:9999/steal-creds"
        })
        .to_string();
        let err = exchange_gcp_credentials_json_blocking(&client, &evil_adc, None).unwrap_err();
        assert!(err.contains("Untrusted Google token_uri"), "{err}");
    }

    #[test]
    fn service_account_rs256_jwt_exchange_and_authorized_user_work_pure_https() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let Ok(key_out) = Command::new("openssl")
            .args(["genpkey", "-algorithm", "RSA", "-pkeyopt", "rsa_keygen_bits:2048"])
            .output()
        else {
            return;
        };
        if !key_out.status.success() {
            return;
        }
        let pem = String::from_utf8(key_out.stdout).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mock_url = format!("http://{}/token", listener.local_addr().unwrap());
        let seen_bodies: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
        let cap = seen_bodies.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten().take(2) {
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let mut len = 0usize;
                line.clear();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        len = n.trim().parse().unwrap_or(0);
                    }
                    line.clear();
                }
                let mut body = vec![0; len];
                let _ = reader.read_exact(&mut body);
                cap.lock().unwrap().push(String::from_utf8_lossy(&body).to_string());
                let resp = r#"{"access_token":"ya29.mock-gcp-token","token_type":"Bearer","expires_in":3600}"#;
                let _ = write!(
                    &stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{resp}",
                    resp.len()
                );
            }
        });

        let client = build_http_client(Duration::from_secs(5)).unwrap();

        // 1. Service account RS256 JWT assertion
        let sa_json = json!({
            "type": "service_account",
            "project_id": "demo-sa-project",
            "client_email": "bot@demo-sa-project.iam.gserviceaccount.com",
            "private_key": pem,
            "token_uri": "https://oauth2.googleapis.com/token"
        })
        .to_string();
        let tok1 = exchange_gcp_credentials_json_blocking(&client, &sa_json, Some(&mock_url)).unwrap();
        assert_eq!(tok1, "ya29.mock-gcp-token");

        // 2. Authorized user refresh_token exchange
        let adc_json = json!({
            "type": "authorized_user",
            "client_id": "cid-123",
            "client_secret": "csec-456",
            "refresh_token": "rtok-789"
        })
        .to_string();
        let tok2 = exchange_gcp_credentials_json_blocking(&client, &adc_json, Some(&mock_url)).unwrap();
        assert_eq!(tok2, "ya29.mock-gcp-token");

        let bodies = seen_bodies.lock().unwrap();
        assert_eq!(bodies.len(), 2);
        assert!(bodies[0].contains("jwt-bearer") && bodies[0].contains("assertion="), "{}", bodies[0]);
        assert!(bodies[1].contains("grant_type=refresh_token") && bodies[1].contains("refresh_token=rtok-789"), "{}", bodies[1]);
    }

    #[test]
    fn vertex_raw_predict_probe_and_discovery_filter_enabled_models_with_fallbacks() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let hit_paths: std::sync::Arc<Mutex<Vec<String>>> = Default::default();
        let cap = hit_paths.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(&stream);
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
                    continue;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("").to_string();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                cap.lock().unwrap().push(path.clone());

                let (status, body) = if path.starts_with("/v1beta1/publishers/google/models") {
                    ("200 OK", r#"{"publisherModels":[{"name":"publishers/google/models/gemini-2.5-pro","displayName":"Gemini 2.5 Pro"},{"name":"publishers/google/models/text-embedding-004"}]}"#)
                } else if path.starts_with("/v1beta1/publishers/anthropic/models") {
                    ("200 OK", r#"{"publisherModels":[{"name":"publishers/anthropic/models/claude-sonnet-4-6","displayName":"Claude Sonnet 4.6"},{"name":"publishers/anthropic/models/claude-opus-4-6","displayName":"Claude Opus 4.6"},{"name":"publishers/anthropic/models/claude-haiku-4-5","displayName":"Claude Haiku 4.5"}]}"#)
                } else if path.contains("/locations/global/publishers/anthropic/models/claude-sonnet-4-6:rawPredict") {
                    // 404 on global -> must fall back to us-east5!
                    ("404 Not Found", r#"{"error":"not found in global"}"#)
                } else if path.contains("/locations/us-east5/publishers/anthropic/models/claude-sonnet-4-6:rawPredict") {
                    // 400 = enabled in Model Garden ($0.00 probe)
                    ("400 Bad Request", r#"{"error":"messages required"}"#)
                } else if path.contains("/locations/global/publishers/anthropic/models/claude-opus-4-6:rawPredict") {
                    // 403 data sharing = enabled
                    ("403 Forbidden", r#"{"error":"data sharing acknowledgement required"}"#)
                } else if path.contains("/locations/global/publishers/anthropic/models/claude-haiku-4-5:rawPredict") {
                    // 429 quota=0 = NOT enabled
                    ("429 Too Many Requests", r#"{"error":"quota exceeded"}"#)
                } else if path.contains("/locations/europe-west1/publishers/anthropic/models/claude-sonnet-4-6:rawPredict") {
                    // Regional 404 -> must fall back to global!
                    ("404 Not Found", r#"{"error":"not in europe-west1"}"#)
                } else {
                    ("404 Not Found", r#"{"error":"unknown"}"#)
                };
                let _ = write!(
                    &stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });

        let client = build_http_client(Duration::from_secs(5)).unwrap();

        // 1. Full discovery: Google + Anthropic filtered by `:rawPredict` (global -> us-east5 fallback works!)
        let models = discover_local_vertex_models_with_base(&client, "my-gcp-proj", "global", "tok-test", Some(&base));
        let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
        assert!(ids.contains(&"gemini-2.5-pro"), "{ids:?}");
        assert!(ids.contains(&"vertex/claude-sonnet-4-6"), "global->us-east5 fallback should enable sonnet: {ids:?}");
        assert!(ids.contains(&"vertex/claude-opus-4-6"), "403 data sharing should enable opus: {ids:?}");
        assert!(!ids.contains(&"vertex/claude-haiku-4-5"), "429 quota=0 must be excluded: {ids:?}");
        assert!(!ids.contains(&"text-embedding-004"), "embeddings must be excluded: {ids:?}");

        // 2. Regional -> global -> us-east5 fallback check
        assert!(probe_vertex_anthropic_enabled_with_base(&client, "my-gcp-proj", "europe-west1", "claude-sonnet-4-6", "tok-test", Some(&base)));

        // 3. Invalid project/location rejected BEFORE any HTTP request
        let hits_before = hit_paths.lock().unwrap().len();
        assert!(!probe_vertex_anthropic_enabled_with_base(&client, "proj/../../evil#", "global", "claude-sonnet-4-6", "tok-test", Some(&base)));
        assert!(!probe_vertex_anthropic_enabled_with_base(&client, "my-gcp-proj", "attacker.example?", "claude-sonnet-4-6", "tok-test", Some(&base)));
        assert!(discover_local_vertex_models_with_base(&client, "proj/../../evil#", "global", "tok-test", Some(&base)).is_empty());
        assert_eq!(hit_paths.lock().unwrap().len(), hits_before, "invalid project/location must never issue network calls");
    }

    #[test]
    fn persist_cli_session_rejects_path_traversal_and_symlinks() {
        let tmp = env::temp_dir().join(format!("ofch-sess-sec-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let sessions_dir = tmp.join("cli-sessions");
        fs::create_dir_all(&sessions_dir).unwrap();
        let victim = tmp.join("victim.json");
        fs::write(&victim, r#"{"keep":true}"#).unwrap();

        for bad in ["../victim", "../../etc/passwd", "a/b", "a\\b", "", "..", &"x".repeat(65)] {
            assert!(
                persist_cli_session_in(&sessions_dir, bad, "evil", &tmp, "m", "auto", 0.0, 1, "", &json!({}), &[]).is_err(),
                "must reject invalid session id {bad:?}"
            );
        }
        assert_eq!(fs::read_to_string(&victim).unwrap(), r#"{"keep":true}"#);

        // Valid session id writes cleanly inside sessions_dir
        persist_cli_session_in(&sessions_dir, "cli-valid_123", "ok", &tmp, "m", "auto", 0.0, 1, "", &json!({}), &[]).unwrap();
        assert!(sessions_dir.join("cli-valid_123.json").is_file());

        // Symlink at target session file is rejected without touching victim
        #[cfg(unix)]
        {
            let link = sessions_dir.join("cli-link.json");
            std::os::unix::fs::symlink(&victim, &link).unwrap();
            assert!(
                persist_cli_session_in(&sessions_dir, "cli-link", "evil", &tmp, "m", "auto", 0.0, 1, "", &json!({}), &[]).is_err()
            );
            assert_eq!(fs::read_to_string(&victim).unwrap(), r#"{"keep":true}"#);
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn discover_skills_blocks_symlinks_bounds_reads_and_redacts_secrets() {
        let tmp = env::temp_dir().join(format!("ofch-cli-skills-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let ws = tmp.join("ws");
        let outside = tmp.join("outside");
        fs::create_dir_all(ws.join(".agents/skills/normal")).unwrap();
        fs::create_dir_all(ws.join(".agents/skills/escaped-file")).unwrap();
        fs::create_dir_all(ws.join(".claude/skills/secret-skill")).unwrap();
        fs::create_dir_all(ws.join(".claude/skills/huge-skill")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(
            ws.join(".agents/skills/normal/SKILL.md"),
            "---\nname: normal\ndescription: Normal workspace skill\n---\nbody\n",
        )
        .unwrap();

        let secret = format!("{}{}", "sk-ant-", "x".repeat(28));
        fs::write(
            ws.join(".claude/skills/secret-skill/SKILL.md"),
            format!("---\nname: secret-skill\ndescription: Token is {secret}\n---\n"),
        )
        .unwrap();

        let mut huge = format!("---\nname: huge-skill\ndescription: {}\n---\n", "b".repeat(400));
        huge.push_str(&"y".repeat(2 * 1024 * 1024));
        fs::write(ws.join(".claude/skills/huge-skill/SKILL.md"), huge).unwrap();

        fs::write(
            outside.join("SKILL.md"),
            "---\nname: escaped\ndescription: OUTSIDE_SECRET_SHOULD_NEVER_LEAK\n---\n",
        )
        .unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("SKILL.md"), ws.join(".agents/skills/escaped-file/SKILL.md")).unwrap();
            std::os::unix::fs::symlink(&outside, ws.join(".agents/skills/escaped-dir")).unwrap();
        }

        let skills = discover_skills(&ws);
        let by_name: BTreeMap<String, &Value> = skills
            .iter()
            .filter_map(|v| v["name"].as_str().map(|n| (n.to_string(), v)))
            .collect();

        assert_eq!(by_name.get("normal").and_then(|v| v["description"].as_str()), Some("Normal workspace skill"));
        assert!(!by_name.contains_key("escaped"), "symlink escape outside workspace must be rejected: {skills:?}");

        let secret_desc = by_name
            .get("secret-skill")
            .and_then(|v| v["description"].as_str())
            .expect("secret-skill should load with redacted description");
        assert!(!secret_desc.contains(&secret), "raw secret must never be returned: {secret_desc}");
        assert!(secret_desc.contains("[REDACTED_SECRET]"), "expected redaction marker: {secret_desc}");

        let huge_desc = by_name
            .get("huge-skill")
            .and_then(|v| v["description"].as_str())
            .expect("huge-skill should load bounded");
        assert_eq!(huge_desc.chars().count(), ofch_core::skills::MAX_SKILL_DESC_CHARS);

        let _ = fs::remove_dir_all(&tmp);
    }
}
