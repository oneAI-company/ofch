//! Daily "is there a newer version?" check. The npm, PyPI and Rust CLIs share the cached answer.
//! The feed only supplies version numbers. The update commands are fixed in here.

use crate::config::config_dir;
use crate::ui::{accent, bold, dim, Theme};
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FEED_URL: &str = "https://oneai.company/updates/ofch.json";
const INTERVAL_MS: u64 = 24 * 60 * 60 * 1000;
const RETRY_MS: u64 = 60 * 60 * 1000;
const CHANNELS: [&str; 4] = ["npm", "pypi", "crates", "github"];
const VERSION: &str = env!("CARGO_PKG_VERSION");

static ENABLED: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);

fn parse_version(value: &str) -> Option<[u32; 3]> {
    let mut parts = value.split('.');
    let mut out = [0u32; 3];
    for slot in &mut out {
        let part = parts.next()?;
        if part.is_empty() || part.len() > 6 || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    parts.next().is_none().then_some(out)
}

fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse_version(candidate), parse_version(current)), (Some(a), Some(b)) if a > b)
}

fn cache_path() -> PathBuf {
    config_dir().join("update-check.json")
}

fn read_cache() -> Value {
    fs::read_to_string(cache_path())
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or(Value::Null)
}

/// Best effort: a read-only home only means we ask again next time.
fn write_cache(next_check_ms: u64, latest: Value) {
    let path = cache_path();
    let Some(dir) = path.parent() else { return };
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let body = json!({ "next_check_ms": next_check_ms, "latest": latest }).to_string() + "\n";
    if fs::write(&tmp, body).is_ok() {
        let _ = fs::rename(&tmp, &path);
    }
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn fetch_latest() -> Option<Value> {
    let url = env::var("OFCH_UPDATE_FEED_URL").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| FEED_URL.to_string());
    let feed: Value = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .user_agent(format!("ofch-rust/{VERSION}"))
        .build()
        .ok()?
        .get(url)
        .send()
        .ok()?
        .error_for_status()
        .ok()?
        .json()
        .ok()?;
    let cli = feed.get("cli")?;
    let latest: Map<String, Value> = CHANNELS
        .iter()
        .filter_map(|c| Some((c.to_string(), cli.get(*c)?.as_str().filter(|v| parse_version(v).is_some())?.into())))
        .collect();
    Some(Value::Object(latest))
}

/// Refresh the cache in the background when it is older than a day. Never delays the command.
pub fn start(args: &[String]) {
    let set = |k: &str| env::var(k).is_ok_and(|v| !v.is_empty());
    let scripted = matches!(args.first().map(String::as_str), Some("exec" | "acp" | "mcp"))
        || args.iter().any(|a| matches!(a.as_str(), "--json" | "-h" | "--help" | "-v" | "--version"));
    if scripted || !io::stderr().is_terminal() || set("CI") || set("OFCH_NO_UPDATE_CHECK") || set("NO_UPDATE_NOTIFIER") {
        return;
    }
    ENABLED.store(true, Ordering::Relaxed);

    let cache = read_cache();
    let now = now_ms();
    let due = cache["next_check_ms"].as_u64().unwrap_or(0);
    if due > now && due - now <= INTERVAL_MS {
        return;
    }
    thread::spawn(move || match fetch_latest() {
        Some(latest) => write_cache(now + INTERVAL_MS, latest),
        None => write_cache(now + RETRY_MS, cache["latest"].clone()),
    });
}

/// Each way to install has its own update command and publishes separately. The npm and Python packages start this
/// binary with `OFCH_INSTALLED_WITH`.
fn channel_for(exe: &Path, installed_with: &str) -> (&'static str, &'static str) {
    match installed_with {
        "npm" => return ("npm", "npm i -g @oneai-company/ofch@latest"),
        "npx" => return ("npm", "npx @oneai-company/ofch@latest"),
        "bun" => return ("npm", "bun add -g @oneai-company/ofch@latest"),
        "pnpm" => return ("npm", "pnpm add -g @oneai-company/ofch@latest"),
        "pipx" => return ("pypi", "pipx upgrade ofch"),
        "uv" => return ("pypi", "uv tool upgrade ofch"),
        "uvx" => return ("pypi", "uvx ofch@latest"),
        "pip" => return ("pypi", "pip install -U ofch"),
        _ => {}
    }
    let cargo_bin = env::var_os("CARGO_HOME").map(|h| PathBuf::from(h).join("bin"));
    let from_cargo = exe.parent().is_some_and(|dir| dir.ends_with(".cargo/bin") || cargo_bin.as_deref() == Some(dir));
    if from_cargo {
        ("crates", "cargo install ofch")
    } else {
        ("github", "curl -fsSL https://raw.githubusercontent.com/oneAI-company/ofch/main/scripts/install.sh | sh")
    }
}

fn notice(cache: &Value, exe: &Path, installed_with: &str, theme: &Theme, color: bool) -> Option<String> {
    let (channel, command) = channel_for(exe, installed_with);
    let latest = cache["latest"][channel].as_str().filter(|v| is_newer(v, VERSION))?;
    let bar = accent("▌", theme, color);
    let title = bold("Update available", color);
    let from = dim(&format!("{VERSION} →"), color);
    let to = bold(&accent(latest, theme, color), color);
    Some(format!("{bar} {title}  {from} {to}\n{bar} {command}"))
}

/// Print the notice once per run, if there is a newer version.
pub fn show(theme: &Theme, to_stdout: bool) {
    if !ENABLED.load(Ordering::Relaxed) || SHOWN.load(Ordering::Relaxed) {
        return;
    }
    let color = if to_stdout { crate::ui::stdout_color() } else { crate::ui::stderr_color() };
    let exe = env::current_exe().unwrap_or_default();
    let with = env::var("OFCH_INSTALLED_WITH").unwrap_or_default();
    let Some(text) = notice(&read_cache(), &exe, &with, theme, color) else { return };
    SHOWN.store(true, Ordering::Relaxed);
    if to_stdout {
        println!("{text}\n");
    } else {
        eprintln!("\n{text}\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{find_theme, strip_ansi};

    #[test]
    fn compares_versions_and_rejects_anything_else() {
        assert!(is_newer("0.10.0", "0.9.9"));
        assert!(is_newer("1.0.0", "0.99.99"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        for bad in ["", "1.0", "1.0.0.0", "1.0.0-beta", "v1.0.0", "9.9.9\u{1b}[2J", "+1.0.0", "9999999.0.0"] {
            assert!(!is_newer(bad, "0.0.1"), "{bad:?}");
        }
    }

    #[test]
    fn notice_matches_how_ofch_was_installed() {
        let cache = json!({ "latest": { "crates": "99.0.0", "github": "98.0.0" } });
        let theme = find_theme("dark");
        let cargo = strip_ansi(&notice(&cache, Path::new("/Users/a/.cargo/bin/ofch"), "", &theme, true).unwrap());
        assert!(cargo.contains("99.0.0") && cargo.contains("cargo install ofch"));
        let script = strip_ansi(&notice(&cache, Path::new("/Users/a/.local/bin/ofch"), "", &theme, true).unwrap());
        assert!(script.contains("98.0.0") && script.contains("install.sh | sh"));
        let pypi = json!({ "latest": { "pypi": "97.0.0", "github": "98.0.0" } });
        let pipx = strip_ansi(&notice(&pypi, Path::new("/x/ofch/vendor/t/ofch"), "pipx", &theme, true).unwrap());
        assert!(pipx.contains("97.0.0") && pipx.contains("pipx upgrade ofch"));
    }

    #[test]
    fn no_notice_when_current_or_unknown() {
        let theme = find_theme("dark");
        let exe = Path::new("/usr/local/bin/ofch");
        assert!(notice(&json!({ "latest": { "github": VERSION } }), exe, "", &theme, false).is_none());
        assert!(notice(&json!({ "latest": { "npm": "99.0.0" } }), exe, "", &theme, false).is_none());
        assert!(notice(&Value::Null, exe, "", &theme, false).is_none());
    }
}
