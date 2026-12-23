//! Local config, 0600 keys store, fast gcloud Vertex AI detection,
//! CLI session persistence, git helpers, and verified savings math.

use crate::ui::{accent, amber, bold, cyan, dim, green, red, Theme};
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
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
    // Symlink-safe: if `path` is a symlink, write through to its target rather than replacing it
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let body = serde_json::to_string_pretty(val).map_err(|e| e.to_string())? + "\n";
    fs::write(&target, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&target, fs::Permissions::from_mode(0o600));
    }
    Ok(())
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

fn str_non_empty(v: Option<&Value>, key: &str) -> String {
    v.and_then(|x| x.get(key))
        .and_then(|s| s.as_str())
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

fn org_vertex_uses_wif(org: Option<&Value>) -> Option<String> {
    let vtx = org.and_then(|o| o.pointer("/providers/vertex"))?;
    if !vtx.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    let project = str_non_empty(Some(vtx), "project");
    let has_wif = vtx.get("wif_configured").and_then(|v| v.as_bool()).unwrap_or(false)
        || !str_non_empty(Some(vtx), "wif_provider").is_empty();
    let has_sa = vtx.get("sa_configured").and_then(|v| v.as_bool()).unwrap_or(false);
    let mode = str_non_empty(Some(vtx), "auth_mode").to_lowercase();
    let uses_wif = (mode == "wif" && has_wif)
        || (mode != "sa_json" && has_wif && !has_sa)
        || (!has_sa && has_wif);
    if uses_wif && !project.is_empty() {
        Some(project)
    } else {
        None
    }
}

fn org_bedrock_uses_oidc(org: Option<&Value>) -> Option<String> {
    let bdr = org.and_then(|o| o.pointer("/providers/bedrock"))?;
    if !bdr.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
        return None;
    }
    let has_oidc = bdr.get("oidc_configured").and_then(|v| v.as_bool()).unwrap_or(false)
        || !str_non_empty(Some(bdr), "role_arn").is_empty();
    let has_key = bdr.get("key_configured").and_then(|v| v.as_bool()).unwrap_or(false);
    let mode = str_non_empty(Some(bdr), "auth_mode").to_lowercase();
    let uses_oidc = (mode == "oidc" && has_oidc)
        || (mode != "api_key" && has_oidc && !has_key)
        || (!has_key && has_oidc);
    if uses_oidc {
        Some(str_non_empty(Some(bdr), "region"))
    } else {
        None
    }
}

pub fn org_vault_summary(org: Option<&Value>) -> Vec<&'static str> {
    let mut active = Vec::new();
    let Some(prov) = org.and_then(|o| o.get("providers")) else {
        return active;
    };
    let flag = |p: &str, k: &str| {
        prov.get(p).and_then(|x| x.get("enabled")).and_then(|v| v.as_bool()).unwrap_or(false)
            && prov.get(p).and_then(|x| x.get(k)).and_then(|v| v.as_bool()).unwrap_or(false)
    };
    if org_vertex_uses_wif(org).is_some() || flag("vertex", "sa_configured") {
        active.push("vertex");
    }
    if flag("gemini", "key_configured") { active.push("gemini"); }
    if flag("anthropic", "key_configured") { active.push("anthropic"); }
    if flag("openai", "key_configured") { active.push("openai"); }
    if org_bedrock_uses_oidc(org).is_some() || flag("bedrock", "key_configured") {
        active.push("bedrock");
    }
    active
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
    let vault = org_vault_summary(org);
    match prov {
        "anthropic" => {
            if !env_non_empty("ANTHROPIC_API_KEY").is_empty() { return format!("{} {}", accent("Anthropic", theme, c), dim("(env ANTHROPIC_API_KEY)", c)); }
            if !key_str(&keys, "anthropic_api_key").is_empty() { return format!("{} {}", accent("Anthropic", theme, c), dim("(local key)", c)); }
            if vault.contains(&"anthropic") { return format!("{} {}", accent("Anthropic", theme, c), dim("(Org Vault)", c)); }
            format!("{} {}", amber("none", c), dim("— run /keys", c))
        }
        "openai" => {
            if !env_non_empty("OPENAI_API_KEY").is_empty() { return format!("{} {}", accent("OpenAI", theme, c), dim("(env OPENAI_API_KEY)", c)); }
            if !key_str(&keys, "openai_api_key").is_empty() { return format!("{} {}", accent("OpenAI", theme, c), dim("(local key)", c)); }
            if vault.contains(&"openai") { return format!("{} {}", accent("OpenAI", theme, c), dim("(Org Vault)", c)); }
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
            if vault.contains(&"bedrock") {
                if let Some(oidc_reg) = org_bedrock_uses_oidc(org) {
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
            if explicit_proj.is_empty() && (vault.contains(&"vertex") || vault.contains(&"gemini")) {
                if vault.contains(&"vertex") {
                    if let Some(wif_proj) = org_vertex_uses_wif(org) {
                        return format!("{} {}", accent("Vertex AI", theme, c), dim(&format!("(Org WIF · {wif_proj})"), c));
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

pub fn list_cli_sessions(limit: usize) -> Vec<Value> {
    let dir = cli_sessions_dir();
    let Ok(entries) = fs::read_dir(dir) else { return Vec::new(); };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let mtime = entry.metadata().and_then(|m| m.modified()).unwrap_or(UNIX_EPOCH);
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(val) = serde_json::from_str::<Value>(&raw) {
                if val.get("id").is_some() {
                    items.push((mtime, val));
                }
            }
        }
    }
    items.sort_by(|a, b| b.0.cmp(&a.0));
    items.into_iter().take(limit).map(|(_, v)| v).collect()
}

// --- Git helpers ---
pub fn get_git_info(cwd: &Path) -> Option<(String, bool)> {
    let br = Command::new("git").args(["rev-parse", "--abbrev-ref", "HEAD"]).current_dir(cwd).output().ok()?;
    if !br.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&br.stdout).trim().to_string();
    let st = Command::new("git").args(["status", "--porcelain"]).current_dir(cwd).output().ok()?;
    let dirty = st.status.success() && !String::from_utf8_lossy(&st.stdout).trim().is_empty();
    Some((branch, dirty))
}

pub fn print_git_diff(cwd: &Path, c: bool) {
    let Ok(diff) = Command::new("git").arg("diff").current_dir(cwd).output() else {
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
    if let Ok(stat) = Command::new("git").args(["diff", "--stat"]).current_dir(cwd).output() {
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
#[derive(Clone, Debug)]
pub struct GitSnapshot {
    tree: String,
    /// False when there were too many untracked files to hash on every turn.
    has_untracked: bool,
}

/// What `/undo` did: files put back, and files left alone because they changed after the turn.
#[derive(Default, Debug)]
pub struct RestoreReport {
    pub restored: usize,
    pub skipped: Vec<String>,
    pub untracked_skipped: bool,
}

const MAX_SNAPSHOT_UNTRACKED_FILES: usize = 2_000;
const MAX_SNAPSHOT_UNTRACKED_BYTES: u64 = 50 * 1024 * 1024;

fn git_bytes(cwd: &Path, index: Option<&Path>, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd);
    if let Some(ix) = index {
        cmd.env("GIT_INDEX_FILE", ix);
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

fn git_line(cwd: &Path, index: Option<&Path>, args: &[&str]) -> Result<String, String> {
    git_bytes(cwd, index, args).map(|o| String::from_utf8_lossy(&o).trim().to_string())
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

fn untracked_is_small(cwd: &Path) -> bool {
    let Ok(list) = git_bytes(cwd, None, &["ls-files", "-o", "--exclude-standard", "-z"]) else {
        return false;
    };
    let mut bytes = 0u64;
    for (n, name) in list.split(|b| *b == 0).filter(|n| !n.is_empty()).enumerate() {
        if n >= MAX_SNAPSHOT_UNTRACKED_FILES {
            return false;
        }
        let path = cwd.join(String::from_utf8_lossy(name).as_ref());
        bytes += fs::symlink_metadata(path).map(|m| m.len()).unwrap_or(0);
        if bytes > MAX_SNAPSHOT_UNTRACKED_BYTES {
            return false;
        }
    }
    true
}

/// Record tracked and (non-ignored) untracked files under `cwd` as a git tree.
pub fn capture_git_snapshot(cwd: &Path) -> Option<GitSnapshot> {
    let real_index = git_line(cwd, None, &["rev-parse", "--git-path", "index"]).ok()?;
    let index = TempIndex::new();
    // Start from the real index so unchanged tracked files are not hashed again
    let _ = fs::copy(cwd.join(real_index), &index.0);
    let has_untracked = untracked_is_small(cwd);
    let mode = if has_untracked { "-A" } else { "-u" };
    git_bytes(cwd, Some(&index.0), &["add", mode, "--", "."]).ok()?;
    let tree = git_line(cwd, Some(&index.0), &["write-tree"]).ok()?;
    Some(GitSnapshot { tree, has_untracked })
}

/// `(status, path)` for every file that differs between two trees; submodules are left out.
fn changed_paths(root: &Path, from: &str, to: &str) -> Result<Vec<(char, String)>, String> {
    let raw = git_bytes(root, None, &["diff-tree", "-r", "-z", "--no-renames", from, to])?;
    let text = String::from_utf8(raw).map_err(|_| "file name is not valid UTF-8".to_string())?;
    let mut fields = text.split('\0');
    let mut out = Vec::new();
    while let (Some(meta), Some(path)) = (fields.next(), fields.next()) {
        // ":<old mode> <new mode> <old sha> <new sha> <status>"
        if meta.contains("160000") {
            continue;
        }
        if let Some(status) = meta.chars().last() {
            out.push((status, path.to_string()));
        }
    }
    Ok(out)
}

/// Undo exactly what changed between `before` and `after` (one agent turn). A file that changed
/// again after the turn holds the user's own work, so it is reported and left untouched.
pub fn restore_git_snapshot(cwd: &Path, before: &GitSnapshot, after: &GitSnapshot) -> Result<RestoreReport, String> {
    let root = PathBuf::from(git_line(cwd, None, &["rev-parse", "--show-toplevel"])?);
    let real_cwd = fs::canonicalize(cwd).map_err(|e| e.to_string())?; // comparable with git's root
    let now = capture_git_snapshot(cwd).ok_or("could not read the current workspace")?;
    let edited_since: HashSet<String> =
        changed_paths(&root, &after.tree, &now.tree)?.into_iter().map(|(_, p)| p).collect();
    let still_different: HashSet<String> =
        changed_paths(&root, &before.tree, &now.tree)?.into_iter().map(|(_, p)| p).collect();
    let untracked_known = before.has_untracked && after.has_untracked && now.has_untracked;

    let mut report = RestoreReport { untracked_skipped: !untracked_known, ..Default::default() };
    let mut remove = Vec::new();
    let mut rewrite = Vec::new();
    for (status, path) in changed_paths(&root, &before.tree, &after.tree)? {
        if !still_different.contains(&path) {
            continue; // already back to its old content
        }
        // Without full snapshots an "added" or "deleted" file may simply be an untracked file that
        // one of them did not cover; bringing back a file that is really gone is always safe
        let uncertain = !untracked_known
            && (status == 'A' || (status == 'D' && fs::symlink_metadata(root.join(&path)).is_ok()));
        if edited_since.contains(&path) || uncertain {
            report.skipped.push(path);
        } else if status == 'A' {
            remove.push(path);
        } else {
            rewrite.push(path);
        }
    }

    for path in &remove {
        fs::remove_file(root.join(path)).map_err(|e| format!("{path}: {e}"))?;
        // Drop directories the turn created; stops at the first one that is not empty
        let mut dir = root.join(path);
        while dir.pop() && dir != root && dir != real_cwd && fs::remove_dir(&dir).is_ok() {}
    }
    if !rewrite.is_empty() {
        let index = TempIndex::new();
        git_bytes(&root, Some(&index.0), &["read-tree", &before.tree])?;
        for chunk in rewrite.chunks(200) {
            let mut args = vec!["checkout-index", "-f", "--"];
            args.extend(chunk.iter().map(String::as_str));
            git_bytes(&root, Some(&index.0), &args)?;
        }
    }
    report.restored = remove.len() + rewrite.len();
    Ok(report)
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
        git_bytes(&dir, None, &["init", "-q"]).unwrap();
        for f in ["agent.txt", "user.txt", "both.txt", "gone.txt"] {
            fs::write(dir.join(f), "base\n").unwrap();
        }
        git_bytes(&dir, None, &["add", "."]).unwrap();
        git_bytes(&dir, None, &["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "x"]).unwrap();
        dir
    }

    #[test]
    fn undo_reverts_the_agent_but_keeps_user_edits() {
        let dir = repo();
        let read = |f: &str| fs::read_to_string(dir.join(f)).unwrap();
        fs::write(dir.join("notes.txt"), "user untracked").unwrap();
        fs::write(dir.join("agent.txt"), "uncommitted user work").unwrap();
        git_bytes(&dir, None, &["add", "agent.txt"]).unwrap();
        let staged = git_line(&dir, None, &["diff", "--cached"]).unwrap();

        let before = capture_git_snapshot(&dir).unwrap();
        fs::write(dir.join("agent.txt"), "agent").unwrap();
        fs::write(dir.join("both.txt"), "agent").unwrap();
        fs::write(dir.join("notes.txt"), "agent").unwrap();
        fs::remove_file(dir.join("gone.txt")).unwrap();
        fs::create_dir_all(dir.join("new/deep")).unwrap();
        fs::write(dir.join("new/deep/file.txt"), "agent").unwrap();
        let after = capture_git_snapshot(&dir).unwrap();
        fs::write(dir.join("user.txt"), "user work").unwrap();
        fs::write(dir.join("both.txt"), "user work on top").unwrap();

        let report = restore_git_snapshot(&dir, &before, &after).unwrap();
        assert_eq!(read("agent.txt"), "uncommitted user work");
        assert_eq!(read("notes.txt"), "user untracked");
        assert_eq!(read("gone.txt"), "base\n");
        assert!(!dir.join("new").exists(), "files the agent created must go");
        assert_eq!(read("user.txt"), "user work");
        assert_eq!(read("both.txt"), "user work on top");
        assert_eq!(report.skipped, vec!["both.txt"]);
        assert_eq!(report.restored, 4);
        assert_eq!(git_line(&dir, None, &["diff", "--cached"]).unwrap(), staged, "index must not change");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_works_from_a_subdirectory() {
        let dir = repo();
        let sub = dir.join("sub");
        let before = capture_git_snapshot(&sub).unwrap();
        fs::write(sub.join("a.txt"), "agent").unwrap();
        let after = capture_git_snapshot(&sub).unwrap();
        assert_eq!(restore_git_snapshot(&sub, &before, &after).unwrap().restored, 1);
        assert!(!sub.join("a.txt").exists() && sub.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_never_deletes_files_it_did_not_fully_snapshot() {
        let dir = repo();
        let mut before = capture_git_snapshot(&dir).unwrap();
        before.has_untracked = false;
        fs::write(dir.join("mine.txt"), "user").unwrap();
        let after = capture_git_snapshot(&dir).unwrap();
        let report = restore_git_snapshot(&dir, &before, &after).unwrap();
        assert!(dir.join("mine.txt").exists() && report.untracked_skipped);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn org_vault_summary_detects_vertex_wif_and_bedrock_oidc() {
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
        assert_eq!(org_vertex_uses_wif(Some(&org)).as_deref(), Some("two-bed-one-gpu"));
        assert_eq!(org_bedrock_uses_oidc(Some(&org)).as_deref(), Some("eu-central-1"));

        let missing_project = serde_json::json!({
            "providers": {
                "vertex": {
                    "enabled": true,
                    "auth_mode": "wif",
                    "project": "",
                    "wif_configured": true,
                    "sa_configured": false
                }
            }
        });
        assert!(org_vault_summary(Some(&missing_project)).is_empty());
    }
}
