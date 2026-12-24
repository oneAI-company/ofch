//! Local config, 0600 keys store, fast gcloud Vertex AI detection,
//! CLI session persistence, git helpers, and verified savings math.

use crate::ui::{accent, amber, bold, cyan, dim, green, red, Theme};
use ofch_core::diag::git_command;
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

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

pub use ofch_core::images::base64_encode;
pub use ofch_core::mcp::config_dir;

pub fn cli_sessions_dir() -> PathBuf {
    let home = env::var("ONEAI_OFCH_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|_| {
            let h = env::var("HOME").unwrap_or_else(|_| ".".to_string());
            PathBuf::from(h).join(".one-ai-company-ofch")
        });
    home.join("cli-sessions")
}

fn write_private_json(path: &Path, val: &Value) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
    }
    let body = serde_json::to_string_pretty(val).map_err(|e| e.to_string())? + "\n";
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("private");
    let tmp_path = parent.join(format!(
        ".{file_name}.tmp-{}-{:016x}",
        std::process::id(),
        rand::random::<u64>()
    ));

    let mut open = fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let write_res = (|| -> std::io::Result<()> {
        let mut f = open.open(&tmp_path)?;
        std::io::Write::write_all(&mut f, body.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    }
    // Atomic rename replaces `path` (even if a symlink was planted there) without ever following it.
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(e.to_string());
    }
    Ok(())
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

fn exchange_gcp_adc_blocking() -> Option<String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_p) = env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        let t = env_p.trim();
        if !t.is_empty() {
            candidates.push(PathBuf::from(t));
        }
    }
    if let Ok(home) = env::var("HOME") {
        candidates.push(PathBuf::from(home).join(".config/gcloud/application_default_credentials.json"));
    }
    let client = reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .ok()?;
    for path in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if v.get("type").and_then(|x| x.as_str()) != Some("authorized_user") {
            continue;
        }
        let cid = v.get("client_id").and_then(|x| x.as_str()).unwrap_or("").trim();
        let csec = v.get("client_secret").and_then(|x| x.as_str()).unwrap_or("").trim();
        let rtok = v.get("refresh_token").and_then(|x| x.as_str()).unwrap_or("").trim();
        if cid.is_empty() || csec.is_empty() || rtok.is_empty() {
            continue;
        }
        let uri = v
            .get("token_uri")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("https://oauth2.googleapis.com/token");
        let params = [
            ("grant_type", "refresh_token"),
            ("client_id", cid),
            ("client_secret", csec),
            ("refresh_token", rtok),
        ];
        if let Ok(resp) = client.post(uri).form(&params).send() {
            if resp.status().is_success() {
                if let Ok(body) = resp.json::<Value>() {
                    let tok = body
                        .get("access_token")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                    if !tok.is_empty() && !tok.contains(' ') {
                        return Some(tok);
                    }
                }
            }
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
    let m = model.to_lowercase();
    if m.starts_with("anthropic.")
        || m.starts_with("us.anthropic.")
        || m.starts_with("eu.anthropic.")
        || m.starts_with("amazon.")
    {
        "bedrock"
    } else if m.contains("claude") || m.contains("opus") || m.contains("sonnet") || m.contains("haiku") {
        "anthropic"
    } else if m.starts_with("gpt") || m.starts_with("o3") || m.starts_with("o4") {
        "openai"
    } else {
        "vertex"
    }
}

pub fn resolve_byok_headers(model: &str, org: Option<&Value>) -> Vec<(&'static str, String)> {
    let keys = load_local_keys();
    let prov = provider_for_model(model);
    let vault = org_vault_summary(org);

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
                let reg = [env_non_empty("AWS_REGION"), key_str(&keys, "bedrock_region"), "us-east-1".into()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap();
                return vec![
                    ("X-OneAI-BYOK-Provider", "bedrock".into()),
                    ("X-OneAI-BYOK-Key", k),
                    ("X-OneAI-BYOK-Location", reg),
                ];
            }
        }
        _ => {
            let gem = {
                let e = env_non_empty("GEMINI_API_KEY");
                if !e.is_empty() { e } else { key_str(&keys, "gemini_api_key") }
            };
            if !gem.is_empty() {
                return vec![("X-OneAI-BYOK-Provider", "gemini".into()), ("X-OneAI-BYOK-Key", gem)];
            }
            let explicit_proj = {
                let k = key_str(&keys, "vertex_project");
                if !k.is_empty() { k } else { env_non_empty("VERTEX_PROJECT") }
            };
            if explicit_proj.is_empty() && (vault.contains(&"vertex") || vault.contains(&"gemini")) {
                return Vec::new();
            }
            let proj = detect_gcloud_project();
            if !proj.is_empty() {
                let tok = fetch_gcloud_access_token();
                if !tok.is_empty() {
                    let loc = [key_str(&keys, "vertex_location"), env_non_empty("VERTEX_LOCATION"), "global".into()]
                        .into_iter()
                        .find(|s| !s.is_empty())
                        .unwrap();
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
    if !proj.is_empty() && !fetch_gcloud_access_token().is_empty() {
        let loc = [key_str(&keys, "vertex_location"), env_non_empty("VERTEX_LOCATION"), "global".into()]
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap();
        found.push(format!("gcloud Vertex ({proj}, {loc})"));
    }
    found
}

pub fn active_provider_label(model: &str, org: Option<&Value>, theme: &Theme, c: bool) -> String {
    let keys = load_local_keys();
    let prov = provider_for_model(model);
    let org_summary = ofch_core::provider::summarize_org_providers(org);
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
            let reg = [env_non_empty("AWS_REGION"), key_str(&keys, "bedrock_region"), "us-east-1".into()]
                .into_iter()
                .find(|s| !s.is_empty())
                .unwrap();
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
            if !env_non_empty("GEMINI_API_KEY").is_empty() { return format!("{} {}", accent("Gemini API", theme, c), dim("(env GEMINI_API_KEY)", c)); }
            if !key_str(&keys, "gemini_api_key").is_empty() { return format!("{} {}", accent("Gemini API", theme, c), dim("(local key)", c)); }
            let explicit_proj = {
                let k = key_str(&keys, "vertex_project");
                if !k.is_empty() { k } else { env_non_empty("VERTEX_PROJECT") }
            };
            if explicit_proj.is_empty() && (org_summary.contains("vertex") || org_summary.contains("gemini")) {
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
            if !proj.is_empty() && !fetch_gcloud_access_token().is_empty() {
                let loc = [key_str(&keys, "vertex_location"), env_non_empty("VERTEX_LOCATION"), "global".into()]
                    .into_iter()
                    .find(|s| !s.is_empty())
                    .unwrap();
                return format!("{} {}", accent("Vertex AI", theme, c), dim(&format!("(gcloud · {proj} · {loc})"), c));
            }
            format!("{} {}", amber("none", c), dim("— run /keys or gcloud auth login", c))
        }
    }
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

pub fn persist_cli_session(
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
) {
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
    let _ = write_private_json(&cli_sessions_dir().join(format!("{id}.json")), &rec);
}

/// All saved sessions, newest first. A file is only read when the caller gets that far.
fn saved_sessions() -> impl Iterator<Item = Value> {
    let mut files: Vec<(SystemTime, PathBuf)> = fs::read_dir(cli_sessions_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .map(|e| (e.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH), e.path()))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    files
        .into_iter()
        .filter_map(|(_, path)| serde_json::from_str::<Value>(&fs::read_to_string(path).ok()?).ok())
        .filter(|s| s.get("id").is_some())
}

pub fn list_cli_sessions(limit: usize) -> Vec<Value> {
    saved_sessions().take(limit).collect()
}

/// The newest session that ran in this folder.
pub fn last_session_in(folder: &Path) -> Option<Value> {
    let real = |p: &Path| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    let folder = real(folder);
    // Older versions saved a relative `-w` as it was typed. That can be any folder.
    saved_sessions().find(|s| s["cwd"].as_str().map(Path::new).is_some_and(|cwd| cwd.is_absolute() && real(cwd) == folder))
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
    let Ok(diff) = git_command(cwd, wrap).arg("diff").output() else {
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
    if let Ok(stat) = git_command(cwd, wrap).args(["diff", "--stat"]).output() {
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
pub fn discover_skills(cwd: &Path) -> Vec<Value> {
    let mut skills = Vec::new();
    for root in [cwd.join(".agents").join("skills"), cwd.join(".claude").join("skills")] {
        let Ok(entries) = fs::read_dir(&root) else { continue; };
        for e in entries.flatten() {
            let skill_md = e.path().join("SKILL.md");
            if !skill_md.is_file() { continue; }
            let name = e.file_name().to_string_lossy().to_string();
            let desc = fs::read_to_string(&skill_md)
                .ok()
                .and_then(|raw| {
                    raw.lines()
                        .find(|l| l.trim_start().starts_with("description:"))
                        .map(|l| l.trim_start().trim_start_matches("description:").trim().trim_matches('"').to_string())
                })
                .unwrap_or_default();
            skills.push(json!({
                "name": name,
                "description": desc,
                "path": skill_md.display().to_string(),
            }));
        }
    }
    skills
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
        let staged = git_line(&dir, &[], None, &["diff", "--cached"]).unwrap();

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
        assert_eq!(git_line(&dir, &[], None, &["diff", "--cached"]).unwrap(), staged, "index must not change");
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
        fs::create_dir_all(&cfg_dir).unwrap();
        let victim = tmp.join("victim.txt");
        fs::write(&victim, "DO_NOT_TOUCH").unwrap();
        let target = cfg_dir.join("session.json");
        std::os::unix::fs::symlink(&victim, &target).unwrap();

        write_private_json(&target, &json!({ "token": "secret" })).unwrap();

        // Victim file must remain completely untouched
        assert_eq!(fs::read_to_string(&victim).unwrap(), "DO_NOT_TOUCH");
        // Target must now be a regular 0600 file, not a symlink
        let meta = fs::symlink_metadata(&target).unwrap();
        assert!(!meta.file_type().is_symlink());
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(&cfg_dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(load_json_obj(&target).get("token").and_then(|v| v.as_str()), Some("secret"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
