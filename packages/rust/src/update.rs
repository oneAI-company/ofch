//! Hourly "is there a newer version?" check, startup update dialog, and `/update` / `ofch update`.
//! The npm, PyPI and Rust CLIs share the cached answer in `update-check.json`.
//! The feed only supplies version numbers. The update commands are fixed in here.

use crate::config::config_dir;
use crate::ui::{accent, amber, bold, dim, red, select_menu, stdout_color, MenuItem, Theme};
use serde_json::{json, Map, Value};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FEED_URL: &str = "https://oneai.company/updates/ofch.json";
const INTERVAL_MS: u64 = 60 * 60 * 1000;
const RETRY_MS: u64 = 2 * 60 * 1000;
const SNOOZE_MS: u64 = 24 * 60 * 60 * 1000;
const CHANNELS: [&str; 4] = ["npm", "pypi", "crates", "github"];
const VERSION: &str = env!("CARGO_PKG_VERSION");

static ENABLED: AtomicBool = AtomicBool::new(false);
static SHOWN: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq)]
struct InstallChannel {
    channel: &'static str,
    command: &'static str,
    short_action: &'static str,
    ephemeral: bool,
}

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

fn write_cache_value(val: &Value) {
    let path = cache_path();
    let body = val.to_string() + "\n";
    let _ = ofch_core::validate::write_private_file_atomic(&path, body.as_bytes());
}

/// Best effort: a read-only home only means we ask again next time.
/// Preserves any existing snooze fields when refreshing the version cache.
fn write_cache(next_check_ms: u64, latest: Value) {
    let mut obj = read_cache().as_object().cloned().unwrap_or_default();
    obj.insert("next_check_ms".into(), json!(next_check_ms));
    obj.insert("latest".into(), latest);
    write_cache_value(&Value::Object(obj));
}

fn save_snooze(version: &str, until_ms: u64) {
    let mut obj = read_cache().as_object().cloned().unwrap_or_default();
    obj.insert("snoozed_version".into(), Value::String(version.to_string()));
    obj.insert("snoozed_until_ms".into(), json!(until_ms));
    write_cache_value(&Value::Object(obj));
}

fn clear_snooze() {
    let mut obj = read_cache().as_object().cloned().unwrap_or_default();
    let removed_v = obj.remove("snoozed_version").is_some();
    let removed_t = obj.remove("snoozed_until_ms").is_some();
    if removed_v || removed_t {
        write_cache_value(&Value::Object(obj));
    }
}

fn is_snoozed(cache: &Value, latest: &str, now: u64) -> bool {
    let ver = cache["snoozed_version"].as_str();
    let until = cache["snoozed_until_ms"].as_u64().unwrap_or(0);
    ver == Some(latest) && until > now && until - now <= SNOOZE_MS
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis() as u64
}

fn fetch_latest() -> Result<Value, String> {
    let url = env::var("OFCH_UPDATE_FEED_URL")
        .ok()
        .map(|u| u.trim().to_string())
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| FEED_URL.to_string());
    ofch_core::validate::validate_external_http_url(&url, true)
        .map_err(|e| format!("invalid update feed URL: {e}"))?;
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent(format!("ofch-rust/{VERSION}"))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;
    let resp = client
        .get(&url)
        .send()
        .map_err(|_| "network unreachable".to_string())?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let feed: Value = resp
        .json()
        .map_err(|_| "invalid update feed JSON".to_string())?;
    let Some(cli) = feed.get("cli") else {
        return Err("invalid update feed format (missing `cli` section)".to_string());
    };
    let latest: Map<String, Value> = CHANNELS
        .iter()
        .filter_map(|c| Some((c.to_string(), cli.get(*c)?.as_str().filter(|v| parse_version(v).is_some())?.into())))
        .collect();
    Ok(Value::Object(latest))
}

/// Refresh the cache in the background when it is older than an hour. Never delays the command.
pub fn start(args: &[String]) {
    let set = |k: &str| env::var(k).is_ok_and(|v| !v.is_empty());
    let scripted = matches!(args.first().map(String::as_str), Some("exec" | "acp" | "mcp" | "update"))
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
        Ok(latest) => write_cache(now + INTERVAL_MS, latest),
        Err(_) => write_cache(now + RETRY_MS, cache["latest"].clone()),
    });
}

/// Each way to install has its own update command and publishes separately. The npm and Python packages start this
/// binary with `OFCH_INSTALLED_WITH`.
fn channel_for(exe: &Path, installed_with: &str) -> InstallChannel {
    match installed_with {
        "npm" => return InstallChannel {
            channel: "npm",
            command: "npm i -g @oneai-company/ofch@latest",
            short_action: "Run npm i -g @oneai-company/ofch@latest",
            ephemeral: false,
        },
        "npx" => return InstallChannel {
            channel: "npm",
            command: "npx @oneai-company/ofch@latest",
            short_action: "Re-run npx @oneai-company/ofch@latest",
            ephemeral: true,
        },
        "bun" => return InstallChannel {
            channel: "npm",
            command: "bun add -g @oneai-company/ofch@latest",
            short_action: "Run bun add -g @oneai-company/ofch@latest",
            ephemeral: false,
        },
        "pnpm" => return InstallChannel {
            channel: "npm",
            command: "pnpm add -g @oneai-company/ofch@latest",
            short_action: "Run pnpm add -g @oneai-company/ofch@latest",
            ephemeral: false,
        },
        "pipx" => return InstallChannel {
            channel: "pypi",
            command: "pipx upgrade ofch",
            short_action: "Run pipx upgrade ofch",
            ephemeral: false,
        },
        "uv" => return InstallChannel {
            channel: "pypi",
            command: "uv tool upgrade ofch",
            short_action: "Run uv tool upgrade ofch",
            ephemeral: false,
        },
        "uvx" => return InstallChannel {
            channel: "pypi",
            command: "uvx ofch@latest",
            short_action: "Re-run uvx ofch@latest",
            ephemeral: true,
        },
        "pip" => return InstallChannel {
            channel: "pypi",
            command: "pip install -U ofch",
            short_action: "Run pip install -U ofch",
            ephemeral: false,
        },
        _ => {}
    }
    let cargo_bin = env::var_os("CARGO_HOME").map(|h| PathBuf::from(h).join("bin"));
    let from_cargo = exe.parent().is_some_and(|dir| dir.ends_with(".cargo/bin") || cargo_bin.as_deref() == Some(dir));
    if from_cargo {
        InstallChannel {
            channel: "crates",
            command: "cargo install ofch",
            short_action: "Run cargo install ofch",
            ephemeral: false,
        }
    } else {
        InstallChannel {
            channel: "github",
            command: "curl -fsSL https://raw.githubusercontent.com/oneAI-company/ofch/main/scripts/install.sh | sh",
            short_action: "Download & install via install.sh",
            ephemeral: false,
        }
    }
}

fn update_header(latest: &str, theme: &Theme, color: bool) -> String {
    let bar = accent("▌", theme, color);
    let title = bold("Update available", color);
    let from = dim(&format!("{VERSION} →"), color);
    let to = bold(&accent(latest, theme, color), color);
    format!("{bar} {title}  {from} {to}")
}

fn notice(cache: &Value, exe: &Path, installed_with: &str, theme: &Theme, color: bool) -> Option<String> {
    let info = channel_for(exe, installed_with);
    let latest = cache["latest"][info.channel].as_str().filter(|v| is_newer(v, VERSION))?;
    let bar = accent("▌", theme, color);
    let header = update_header(latest, theme, color);
    let hint = if info.ephemeral {
        String::new()
    } else {
        format!("  {}", dim("(run `ofch update`)", color))
    };
    Some(format!("{header}{hint}\n{bar} {}", info.command))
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

fn is_cargo_target_dir(dir: &Path) -> bool {
    dir.ends_with("target/debug") || dir.ends_with("target/release")
}

fn is_dir_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".ofch-write-probe-{}", std::process::id()));
    if fs::OpenOptions::new().write(true).create_new(true).open(&probe).is_ok() {
        let _ = fs::remove_file(&probe);
        true
    } else {
        false
    }
}

fn resolve_github_install_dir(exe: &Path) -> Option<PathBuf> {
    if let Ok(custom) = env::var("OFCH_INSTALL_DIR") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(parent) = exe.parent() {
        if !parent.as_os_str().is_empty() && !is_cargo_target_dir(parent) && is_dir_writable(parent) {
            return Some(parent.to_path_buf());
        }
    }
    env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("bin"))
}

fn run_command_inherited(program: &str, args: &[&str], extra_env: Option<(&str, &Path)>) -> Result<(), String> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.arg("/C").arg(program).args(args);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new(program);
        c.args(args);
        c
    };
    if let Some((k, v)) = extra_env {
        cmd.env(k, v);
    }
    cmd.stdin(Stdio::inherit()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    let status = cmd.status().map_err(|e| format!("failed to run `{program}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        match status.code() {
            Some(code) => Err(format!("exited with status {code}")),
            None => Err("terminated by signal".to_string()),
        }
    }
}

/// Run the channel-appropriate installer. Returns the updated binary path when known (GitHub install).
fn execute_install(info: &InstallChannel, exe: &Path, installed_with: &str) -> Result<Option<PathBuf>, String> {
    match installed_with {
        "npm" => run_command_inherited("npm", &["i", "-g", "@oneai-company/ofch@latest"], None).map(|()| None),
        "bun" => run_command_inherited("bun", &["add", "-g", "@oneai-company/ofch@latest"], None).map(|()| None),
        "pnpm" => run_command_inherited("pnpm", &["add", "-g", "@oneai-company/ofch@latest"], None).map(|()| None),
        "pipx" => run_command_inherited("pipx", &["upgrade", "ofch"], None).map(|()| None),
        "uv" => run_command_inherited("uv", &["tool", "upgrade", "ofch"], None).map(|()| None),
        "pip" => {
            if let Ok(py) = env::var("OFCH_PYTHON") {
                let py = py.trim();
                if !py.is_empty() {
                    return run_command_inherited(py, &["-m", "pip", "install", "-U", "ofch"], None).map(|()| None);
                }
            }
            run_command_inherited("pip", &["install", "-U", "ofch"], None).map(|()| None)
        }
        _ if info.channel == "crates" => run_command_inherited("cargo", &["install", "ofch"], None).map(|()| None),
        _ => {
            #[cfg(unix)]
            {
                let install_dir = resolve_github_install_dir(exe);
                run_command_inherited(
                    "sh",
                    &["-c", info.command],
                    install_dir.as_deref().map(|d| ("OFCH_INSTALL_DIR", d)),
                )?;
                Ok(install_dir.map(|d| d.join("ofch")))
            }
            #[cfg(not(unix))]
            {
                let _ = exe;
                Err("Automatic updates via install.sh are only supported on macOS and Linux. Download the latest release from https://github.com/oneAI-company/ofch/releases".to_string())
            }
        }
    }
}

#[cfg(unix)]
fn try_restart_updated(restart_bin: Option<&Path>) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    crate::sandbox::clean_up();
    let (bin, clear_installed_with) = match restart_bin.filter(|p| p.is_file()) {
        Some(p) => (p.to_path_buf(), false),
        None => (PathBuf::from("ofch"), true),
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut cmd = Command::new(&bin);
    cmd.args(&args).env("OFCH_UPDATED_FROM", VERSION);
    if clear_installed_with {
        cmd.env_remove("OFCH_INSTALLED_WITH");
    }
    let err = cmd.exec();
    Err(err.to_string())
}

#[cfg(not(unix))]
fn try_restart_updated(_restart_bin: Option<&Path>) -> Result<(), String> {
    Err("restart not supported on this platform".to_string())
}

fn perform_update(
    info: &InstallChannel,
    latest: &str,
    exe: &Path,
    installed_with: &str,
    theme: &Theme,
    allow_restart: bool,
) -> bool {
    let c = stdout_color();
    let bar = accent("▌", theme, c);
    println!("{bar} {}\n", dim(info.command, c));
    match execute_install(info, exe, installed_with) {
        Ok(restart_bin) => {
            clear_snooze();
            if allow_restart {
                println!(
                    "\n{} Updated to {} — restarting...\n",
                    accent("✓", theme, c),
                    bold(&accent(latest, theme, c), c),
                );
                let _ = io::stdout().flush();
                if try_restart_updated(restart_bin.as_deref()).is_err() {
                    println!(
                        "{} Updated to {}. Restart {} to use the new version.\n",
                        accent("✓", theme, c),
                        bold(&accent(latest, theme, c), c),
                        bold("ofch", c),
                    );
                }
            } else {
                println!(
                    "\n{} Updated to {}. Restart {} (or run {}) to use the new version.\n",
                    accent("✓", theme, c),
                    bold(&accent(latest, theme, c), c),
                    bold("ofch", c),
                    bold("ofch -c", c),
                );
            }
            true
        }
        Err(err) => {
            println!(
                "\n{} Update failed ({err}). Run manually:\n  {}\n",
                red("✗", c),
                info.command,
            );
            false
        }
    }
}

/// Interactive startup update dialog (Update now / Ask later). Never delays startup with a network call.
pub fn prompt_if_available(theme: &Theme) {
    if !ENABLED.load(Ordering::Relaxed) || SHOWN.load(Ordering::Relaxed) {
        return;
    }
    if env::var("OFCH_UPDATED_FROM").is_ok_and(|v| !v.is_empty()) {
        SHOWN.store(true, Ordering::Relaxed);
        return;
    }
    let exe = env::current_exe().unwrap_or_default();
    let with = env::var("OFCH_INSTALLED_WITH").unwrap_or_default();
    let info = channel_for(&exe, &with);
    let cache = read_cache();
    let Some(latest) = cache["latest"][info.channel].as_str().filter(|v| is_newer(v, VERSION)) else {
        return;
    };
    SHOWN.store(true, Ordering::Relaxed);

    if is_snoozed(&cache, latest, now_ms()) {
        return;
    }

    let c = stdout_color();
    if info.ephemeral || !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        if let Some(text) = notice(&cache, &exe, &with, theme, c) {
            println!("{text}\n");
        }
        return;
    }

    println!("{}\n", update_header(latest, theme, c));
    let items = vec![
        MenuItem {
            value: "update".into(),
            label: "Update now".into(),
            meta: info.short_action.into(),
        },
        MenuItem {
            value: "later".into(),
            label: "Ask later".into(),
            meta: "Remind me tomorrow (or run /update)".into(),
        },
    ];
    match select_menu("Update OFCH?", &items, Some("update"), theme).as_deref() {
        Some("update") => {
            perform_update(&info, latest, &exe, &with, theme, true);
        }
        Some("later") => {
            save_snooze(latest, now_ms() + SNOOZE_MS);
            println!("{}\n", dim("  Skipped for now — run /update anytime.", c));
        }
        _ => {
            println!("{}\n", dim("  Skipped for now — run /update anytime.", c));
        }
    }
}

/// Interactive `/update` slash command and `ofch update` CLI subcommand.
/// Always performs a fresh check against the update feed.
pub fn run_update_command(theme: &Theme, allow_restart: bool) -> bool {
    SHOWN.store(true, Ordering::Relaxed);
    let c = stdout_color();
    let exe = env::current_exe().unwrap_or_default();
    let with = env::var("OFCH_INSTALLED_WITH").unwrap_or_default();
    let info = channel_for(&exe, &with);

    let is_tty = io::stdout().is_terminal();
    if is_tty {
        print!("{}", dim("  Checking for updates...", c));
        let _ = io::stdout().flush();
    }
    let fetched = fetch_latest();
    if is_tty {
        print!("\r\x1b[2K");
        let _ = io::stdout().flush();
    }

    let now = now_ms();
    let latest_map = match fetched {
        Ok(m) => m,
        Err(reason) => {
            println!(
                "{} Could not check for updates ({reason}).\n{}\n",
                amber("!", c),
                dim(&format!("  Manual update: {}", info.command), c),
            );
            return false;
        }
    };
    write_cache(now + INTERVAL_MS, latest_map.clone());

    let Some(latest) = latest_map[info.channel].as_str() else {
        println!(
            "{} No version info published for channel `{}`.\n",
            amber("!", c),
            info.channel,
        );
        return false;
    };
    if !is_newer(latest, VERSION) {
        clear_snooze();
        println!(
            "{} OFCH {} is already up to date.\n",
            accent("✓", theme, c),
            bold(&format!("v{VERSION}"), c),
        );
        return true;
    }

    println!("{}", update_header(latest, theme, c));
    if info.ephemeral {
        println!(
            "{} Running via {}. Exit and run:\n  {}\n",
            amber("!", c),
            bold(&with, c),
            info.command,
        );
        return true;
    }
    perform_update(&info, latest, &exe, &with, theme, allow_restart)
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
        assert!(cargo.contains("99.0.0") && cargo.contains("cargo install ofch") && cargo.contains("ofch update"));
        let script = strip_ansi(&notice(&cache, Path::new("/Users/a/.local/bin/ofch"), "", &theme, true).unwrap());
        assert!(script.contains("98.0.0") && script.contains("install.sh | sh") && script.contains("ofch update"));
        let pypi = json!({ "latest": { "pypi": "97.0.0", "github": "98.0.0" } });
        let pipx = strip_ansi(&notice(&pypi, Path::new("/x/ofch/vendor/t/ofch"), "pipx", &theme, true).unwrap());
        assert!(pipx.contains("97.0.0") && pipx.contains("pipx upgrade ofch"));
        let npx = strip_ansi(&notice(&json!({ "latest": { "npm": "96.0.0" } }), Path::new("/x/ofch"), "npx", &theme, true).unwrap());
        assert!(npx.contains("96.0.0") && npx.contains("npx @oneai-company/ofch@latest") && !npx.contains("ofch update"));
    }

    #[test]
    fn no_notice_when_current_or_unknown() {
        let theme = find_theme("dark");
        let exe = Path::new("/usr/local/bin/ofch");
        assert!(notice(&json!({ "latest": { "github": VERSION } }), exe, "", &theme, false).is_none());
        assert!(notice(&json!({ "latest": { "npm": "99.0.0" } }), exe, "", &theme, false).is_none());
        assert!(notice(&Value::Null, exe, "", &theme, false).is_none());
    }

    #[test]
    fn snooze_matches_version_and_expiry() {
        let now = 1_000_000_000u64;
        let cache = json!({
            "snoozed_version": "0.7.0",
            "snoozed_until_ms": now + 60_000,
        });
        assert!(is_snoozed(&cache, "0.7.0", now));
        // A newer release breaks the snooze immediately.
        assert!(!is_snoozed(&cache, "0.7.1", now));
        // Expired snooze no longer suppresses the dialog.
        assert!(!is_snoozed(&cache, "0.7.0", now + 60_000));
        // Absurd far-future timestamp is ignored.
        let bad = json!({
            "snoozed_version": "0.7.0",
            "snoozed_until_ms": now + SNOOZE_MS + 1,
        });
        assert!(!is_snoozed(&bad, "0.7.0", now));
    }

    #[test]
    fn ephemeral_channels_are_marked_and_menu_actions_fit_80_cols() {
        assert!(channel_for(Path::new("/x/ofch"), "npx").ephemeral);
        assert!(channel_for(Path::new("/x/ofch"), "uvx").ephemeral);
        for with in ["npm", "bun", "pnpm", "pipx", "uv", "pip", ""] {
            let info = channel_for(Path::new("/usr/local/bin/ofch"), with);
            assert!(!info.ephemeral, "{with}");
            // "  ❯ 1. Update now  " is 19 columns; keep total well under 80 columns.
            assert!(19 + info.short_action.len() <= 76, "too wide: {}", info.short_action);
        }
        let cargo = channel_for(Path::new("/Users/a/.cargo/bin/ofch"), "");
        assert!(!cargo.ephemeral);
        assert!(19 + cargo.short_action.len() <= 76);
    }

    #[test]
    fn cargo_target_dirs_are_detected() {
        assert!(is_cargo_target_dir(Path::new("/repo/target/debug")));
        assert!(is_cargo_target_dir(Path::new("/repo/target/release")));
        assert!(!is_cargo_target_dir(Path::new("/Users/a/.local/bin")));
    }
}
