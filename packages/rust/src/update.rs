//! Hourly "is there a newer version?" check, startup update dialog, and `/update` / `ofch update`.
//! The npm, PyPI and Rust CLIs share the cached answer in `update-check.json`.
//! The feed only supplies version numbers. The update commands are fixed in here.

use crate::config::config_dir;
use crate::ui::{accent, amber, bold, dim, red, select_menu, stdout_color, MenuItem, Theme};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const FEED_URL: &str = "https://oneai.company/updates/ofch.json";
const GITHUB_RELEASES_BASE: &str = "https://github.com/oneAI-company/ofch/releases/download";
const MAX_CHECKSUMS_BYTES: u64 = 256 * 1024;
const MAX_RELEASE_TARBALL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_REDIRECT_HOPS: usize = 5;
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
            command: "https://github.com/oneAI-company/ofch/releases",
            short_action: "Download & verify GitHub release",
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
    let status = cmd.status().map_err(|e| format!("failed to run `{program}`: {e}"));
    crate::ui::sanitize_tty();
    let status = status?;
    if status.success() {
        Ok(())
    } else {
        match status.code() {
            Some(code) => Err(format!("exited with status {code}")),
            None => Err("terminated by signal".to_string()),
        }
    }
}

fn current_release_target() -> Result<&'static str, String> {
    match (env::consts::OS, env::consts::ARCH) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("macos", "x86_64") => Ok("x86_64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        (os, arch) => Err(format!(
            "Automatic GitHub release updates are not supported for {os}/{arch}. Download the latest release from https://github.com/oneAI-company/ofch/releases"
        )),
    }
}

fn is_allowed_release_host(host: &str, allow_loopback: bool) -> bool {
    matches!(
        host,
        "github.com" | "objects.githubusercontent.com" | "release-assets.githubusercontent.com"
    ) || (allow_loopback && matches!(host, "127.0.0.1" | "localhost" | "[::1]"))
}

fn download_release_bytes(url: &str, max_bytes: u64, allow_loopback: bool) -> Result<Vec<u8>, String> {
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .user_agent(format!("ofch-rust/{VERSION}"))
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut current = url.to_string();
    for hop in 0..=MAX_REDIRECT_HOPS {
        ofch_core::validate::validate_external_http_url(&current, allow_loopback)
            .map_err(|e| format!("refusing invalid release URL `{current}`: {e}"))?;
        let parsed = reqwest::Url::parse(&current).map_err(|e| format!("invalid release URL `{current}`: {e}"))?;
        let host = parsed.host_str().unwrap_or("");
        if !is_allowed_release_host(host, allow_loopback) {
            return Err(format!("refusing release download from untrusted host `{host}`"));
        }

        let resp = client
            .get(parsed.clone())
            .send()
            .map_err(|e| format!("download failed for `{current}`: {e}"))?;
        let status = resp.status();
        if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308) {
            if hop == MAX_REDIRECT_HOPS {
                return Err("too many redirects while downloading release".to_string());
            }
            let loc = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| format!("redirect HTTP {} missing Location header", status.as_u16()))?;
            let next = parsed
                .join(loc)
                .map_err(|e| format!("invalid redirect Location `{loc}`: {e}"))?;
            current = next.to_string();
            continue;
        }
        if !status.is_success() {
            return Err(format!("HTTP {} downloading `{current}`", status.as_u16()));
        }

        let mut buf = Vec::new();
        resp.take(max_bytes.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| format!("failed reading response body: {e}"))?;
        if buf.len() as u64 > max_bytes {
            return Err(format!("release download exceeded maximum allowed size ({max_bytes} bytes)"));
        }
        return Ok(buf);
    }
    Err("too many redirects while downloading release".to_string())
}

fn parse_sha256sums(contents: &str, asset: &str) -> Result<String, String> {
    let mut matched: Option<String> = None;
    for raw_line in contents.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut split = line.splitn(2, |c: char| c.is_ascii_whitespace());
        let Some(hash) = split.next() else { continue };
        let Some(rest) = split.next() else { continue };
        let name = rest.trim_start();
        let name = name.strip_prefix('*').unwrap_or(name);
        let name = name.strip_prefix("./").unwrap_or(name);
        if name != asset {
            continue;
        }
        if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("malformed SHA-256 digest for `{asset}` in SHA256SUMS.txt"));
        }
        let lower = hash.to_ascii_lowercase();
        if let Some(prev) = &matched {
            if prev != &lower {
                return Err(format!("conflicting SHA-256 digests for `{asset}` in SHA256SUMS.txt"));
            }
        } else {
            matched = Some(lower);
        }
    }
    matched.ok_or_else(|| format!("missing SHA-256 digest for `{asset}` in SHA256SUMS.txt"))
}

fn verify_sha256(bytes: &[u8], expected_hex: &str) -> Result<(), String> {
    let actual = hex::encode(Sha256::digest(bytes));
    let expected = expected_hex.to_ascii_lowercase();
    if actual != expected {
        return Err(format!("SHA-256 mismatch (expected {expected}, got {actual})"));
    }
    Ok(())
}

#[cfg(unix)]
struct TempDirGuard(PathBuf);

#[cfg(unix)]
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn create_private_temp_dir(prefix: &str) -> Result<TempDirGuard, String> {
    use std::os::unix::fs::DirBuilderExt;
    for _ in 0..8 {
        let cand = env::temp_dir().join(format!(
            "{prefix}-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(&cand) {
            Ok(()) => return Ok(TempDirGuard(cand)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("failed creating temp directory: {e}")),
        }
    }
    Err("could not allocate unique temp directory for update".to_string())
}

#[cfg(unix)]
fn install_verified_github_release_from(
    base_url: &str,
    target: &str,
    install_dir: &Path,
    allow_loopback: bool,
) -> Result<PathBuf, String> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    let base = base_url.trim_end_matches('/');
    let asset = format!("ofch-{target}.tar.gz");
    let sums_url = format!("{base}/SHA256SUMS.txt");
    let asset_url = format!("{base}/{asset}");

    let sums_bytes = download_release_bytes(&sums_url, MAX_CHECKSUMS_BYTES, allow_loopback)?;
    let sums_text = String::from_utf8(sums_bytes)
        .map_err(|_| "SHA256SUMS.txt is not valid UTF-8".to_string())?;
    let expected_sha = parse_sha256sums(&sums_text, &asset)?;

    let tarball_bytes = download_release_bytes(&asset_url, MAX_RELEASE_TARBALL_BYTES, allow_loopback)?;
    verify_sha256(&tarball_bytes, &expected_sha)?;

    let tmp = create_private_temp_dir("ofch-update")?;
    let tarball_path = tmp.0.join(&asset);
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tarball_path)
            .map_err(|e| format!("failed creating temp archive: {e}"))?;
        f.write_all(&tarball_bytes)
            .map_err(|e| format!("failed writing temp archive: {e}"))?;
    }

    // Validate archive entries strictly before extracting so a crafted archive cannot traverse paths.
    let list_out = Command::new("tar")
        .arg("-tzf")
        .arg(&tarball_path)
        .output()
        .map_err(|e| format!("failed running `tar -tzf`: {e}"))?;
    if !list_out.status.success() {
        return Err("failed inspecting release archive with `tar -tzf`".to_string());
    }
    let members: Vec<String> = String::from_utf8_lossy(&list_out.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if members.is_empty() || !members.iter().all(|m| m == "ofch" || m == "./ofch") {
        return Err(format!("unexpected entries in release archive: {members:?}"));
    }

    let extract_dir = tmp.0.join("extract");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&extract_dir)
        .map_err(|e| format!("failed creating extraction dir: {e}"))?;
    let extract_status = Command::new("tar")
        .arg("-xzf")
        .arg(&tarball_path)
        .arg("-C")
        .arg(&extract_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("failed running `tar -xzf`: {e}"))?;
    if !extract_status.status.success() {
        let stderr = String::from_utf8_lossy(&extract_status.stderr);
        return Err(format!("failed extracting release archive: {}", stderr.trim()));
    }

    let extracted = extract_dir.join("ofch");
    let meta = fs::symlink_metadata(&extracted)
        .map_err(|_| "release archive did not contain `ofch` binary".to_string())?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() == 0 {
        return Err("extracted `ofch` entry is not a valid regular binary".to_string());
    }

    let dest = install_dir.join("ofch");
    if let Ok(dest_meta) = fs::symlink_metadata(&dest) {
        if dest_meta.file_type().is_symlink() || dest_meta.file_type().is_dir() {
            return Err(format!("refusing to overwrite symlink or directory at {}", dest.display()));
        }
    }
    fs::create_dir_all(install_dir)
        .map_err(|e| format!("failed creating install directory {}: {e}", install_dir.display()))?;

    let mut staging_path = None;
    let mut staging_file = None;
    for _ in 0..8 {
        let cand = install_dir.join(format!(
            ".ofch.update-{}-{:016x}",
            std::process::id(),
            rand::random::<u64>()
        ));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o755)
            .open(&cand)
        {
            Ok(f) => {
                staging_path = Some(cand);
                staging_file = Some(f);
                break;
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("failed creating staging binary in {}: {e}", install_dir.display())),
        }
    }
    let (staging, mut out_file) = match (staging_path, staging_file) {
        (Some(p), Some(f)) => (p, f),
        _ => return Err("could not allocate unique staging file for update".to_string()),
    };

    let copy_res = (|| -> io::Result<()> {
        let mut src = fs::File::open(&extracted)?;
        io::copy(&mut src, &mut out_file)?;
        out_file.set_permissions(fs::Permissions::from_mode(0o755))?;
        out_file.sync_all()?;
        Ok(())
    })();
    drop(out_file);
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&staging);
        return Err(format!("failed writing updated binary: {e}"));
    }

    if let Ok(dest_meta) = fs::symlink_metadata(&dest) {
        if dest_meta.file_type().is_symlink() || dest_meta.file_type().is_dir() {
            let _ = fs::remove_file(&staging);
            return Err(format!("refusing to overwrite symlink or directory at {}", dest.display()));
        }
    }
    if let Err(e) = fs::rename(&staging, &dest) {
        let _ = fs::remove_file(&staging);
        return Err(format!("failed replacing {}: {e}", dest.display()));
    }
    Ok(dest)
}

#[cfg(unix)]
fn install_verified_github_release(latest: &str, exe: &Path) -> Result<PathBuf, String> {
    if parse_version(latest).is_none() {
        return Err(format!("invalid release version `{latest}`"));
    }
    let target = current_release_target()?;
    let install_dir = resolve_github_install_dir(exe)
        .ok_or_else(|| "could not determine install directory".to_string())?;
    let base_url = format!("{GITHUB_RELEASES_BASE}/v{latest}");
    install_verified_github_release_from(&base_url, target, &install_dir, false)
}

/// Run the channel-appropriate installer. Returns the updated binary path when known (GitHub install).
fn execute_install(info: &InstallChannel, latest: &str, exe: &Path, installed_with: &str) -> Result<Option<PathBuf>, String> {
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
                install_verified_github_release(latest, exe).map(Some)
            }
            #[cfg(not(unix))]
            {
                let _ = (latest, exe);
                Err("Automatic GitHub release updates are only supported on macOS and Linux. Download the latest release from https://github.com/oneAI-company/ofch/releases".to_string())
            }
        }
    }
}

#[cfg(unix)]
fn try_restart_updated(restart_bin: Option<&Path>) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    crate::ui::restore_terminal_on_exit();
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
    match execute_install(info, latest, exe, installed_with) {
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
        assert!(
            script.contains("98.0.0")
                && script.contains("github.com/oneAI-company/ofch/releases")
                && !script.contains("install.sh | sh")
                && script.contains("ofch update"),
            "{script}"
        );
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

    #[test]
    fn parse_sha256sums_handles_valid_and_rejects_malformed_or_missing() {
        let digest = "a".repeat(64);
        let other = "b".repeat(64);
        let sums = format!(
            "# comment\n{other}  other.tar.gz\n{digest}  ofch-aarch64-apple-darwin.tar.gz\n"
        );
        assert_eq!(
            parse_sha256sums(&sums, "ofch-aarch64-apple-darwin.tar.gz").unwrap(),
            digest
        );
        let star = format!("{} *./ofch-x86_64-unknown-linux-gnu.tar.gz\n", "A".repeat(64));
        assert_eq!(
            parse_sha256sums(&star, "ofch-x86_64-unknown-linux-gnu.tar.gz").unwrap(),
            "a".repeat(64)
        );
        assert!(parse_sha256sums(&sums, "ofch-missing.tar.gz").is_err());
        assert!(parse_sha256sums("not-a-hex  ofch-a.tar.gz\n", "ofch-a.tar.gz").is_err());
        let conflicting = format!("{digest}  ofch-a.tar.gz\n{other}  ofch-a.tar.gz\n");
        assert!(parse_sha256sums(&conflicting, "ofch-a.tar.gz").is_err());
    }

    #[test]
    fn release_host_allowlist_blocks_untrusted_redirect_targets() {
        for ok in [
            "github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
        ] {
            assert!(is_allowed_release_host(ok, false), "must allow {ok}");
        }
        for bad in [
            "raw.githubusercontent.com",
            "evil.example.com",
            "github.com.evil.com",
            "127.0.0.1",
            "localhost",
        ] {
            assert!(!is_allowed_release_host(bad, false), "must block {bad}");
        }
        assert!(is_allowed_release_host("127.0.0.1", true));
    }

    #[cfg(unix)]
    #[test]
    fn verified_github_release_updater_verifies_sha256_and_rejects_tampering() {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::os::unix::fs::PermissionsExt;

        let tmp = create_private_temp_dir("ofch-upd-test").unwrap();
        let src_dir = tmp.0.join("src");
        fs::create_dir_all(&src_dir).unwrap();
        let payload_bytes = b"#!/bin/sh\necho ofch-verified-9.9.9\n";
        fs::write(src_dir.join("ofch"), payload_bytes).unwrap();

        let good_tar = tmp.0.join("good.tar.gz");
        assert!(Command::new("tar")
            .args(["-czf", good_tar.to_str().unwrap(), "-C", src_dir.to_str().unwrap(), "ofch"])
            .status()
            .unwrap()
            .success());
        let good_bytes = fs::read(&good_tar).unwrap();
        let good_sha = hex::encode(Sha256::digest(&good_bytes));

        // Build a tarball with an unexpected extra member (must be rejected)
        fs::write(src_dir.join("evil"), b"nope").unwrap();
        let bad_member_tar = tmp.0.join("bad_member.tar.gz");
        assert!(Command::new("tar")
            .args(["-czf", bad_member_tar.to_str().unwrap(), "-C", src_dir.to_str().unwrap(), "ofch", "evil"])
            .status()
            .unwrap()
            .success());
        let bad_member_bytes = fs::read(&bad_member_tar).unwrap();
        let bad_member_sha = hex::encode(Sha256::digest(&bad_member_bytes));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let good_bytes_srv = good_bytes.clone();
        let good_sha_srv = good_sha.clone();
        let bad_member_bytes_srv = bad_member_bytes.clone();
        let bad_member_sha_srv = bad_member_sha.clone();

        let handle = thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut req_line = String::new();
                if reader.read_line(&mut req_line).is_err() {
                    continue;
                }
                let path = req_line.split_whitespace().nth(1).unwrap_or("");
                let mut stream = stream;
                let (status, headers, body): (&str, Vec<(&str, String)>, Vec<u8>) = match path {
                    "/good/SHA256SUMS.txt" => (
                        "200 OK",
                        vec![],
                        format!("{good_sha_srv}  ofch-test-target.tar.gz\n").into_bytes(),
                    ),
                    // Redirect tarball through loopback to verify bounded redirect validation works
                    "/good/ofch-test-target.tar.gz" => (
                        "302 Found",
                        vec![("Location", format!("http://127.0.0.1:{port}/blob/good.tar.gz"))],
                        Vec::new(),
                    ),
                    "/blob/good.tar.gz" => ("200 OK", vec![], good_bytes_srv.clone()),
                    "/tampered/SHA256SUMS.txt" => (
                        "200 OK",
                        vec![],
                        format!("{}  ofch-test-target.tar.gz\n", "0".repeat(64)).into_bytes(),
                    ),
                    "/tampered/ofch-test-target.tar.gz" => ("200 OK", vec![], good_bytes_srv.clone()),
                    "/bad-redirect/SHA256SUMS.txt" => (
                        "302 Found",
                        vec![("Location", "https://evil.example.com/SHA256SUMS.txt".to_string())],
                        Vec::new(),
                    ),
                    "/bad-member/SHA256SUMS.txt" => (
                        "200 OK",
                        vec![],
                        format!("{bad_member_sha_srv}  ofch-test-target.tar.gz\n").into_bytes(),
                    ),
                    "/bad-member/ofch-test-target.tar.gz" => ("200 OK", vec![], bad_member_bytes_srv.clone()),
                    "/quit" => break,
                    _ => ("404 Not Found", vec![], b"not found".to_vec()),
                };
                let mut resp = format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        let install_dir = tmp.0.join("bin");
        fs::create_dir_all(&install_dir).unwrap();
        let existing = install_dir.join("ofch");
        fs::write(&existing, b"OLD_BIN").unwrap();

        // 1. Tampered tarball / SHA mismatch must fail closed and leave existing binary untouched
        let err = install_verified_github_release_from(
            &format!("http://127.0.0.1:{port}/tampered"),
            "test-target",
            &install_dir,
            true,
        )
        .unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "{err}");
        assert_eq!(fs::read(&existing).unwrap(), b"OLD_BIN");

        // 2. Redirect to untrusted host must be rejected
        let err = install_verified_github_release_from(
            &format!("http://127.0.0.1:{port}/bad-redirect"),
            "test-target",
            &install_dir,
            true,
        )
        .unwrap_err();
        assert!(err.contains("untrusted host"), "{err}");
        assert_eq!(fs::read(&existing).unwrap(), b"OLD_BIN");

        // 3. Archive containing unexpected extra files must be rejected
        let err = install_verified_github_release_from(
            &format!("http://127.0.0.1:{port}/bad-member"),
            "test-target",
            &install_dir,
            true,
        )
        .unwrap_err();
        assert!(err.contains("unexpected entries"), "{err}");
        assert_eq!(fs::read(&existing).unwrap(), b"OLD_BIN");

        // 4. Valid release with verified SHA-256 replaces binary atomically with 0755 permissions
        let installed = install_verified_github_release_from(
            &format!("http://127.0.0.1:{port}/good"),
            "test-target",
            &install_dir,
            true,
        )
        .unwrap();
        assert_eq!(installed, existing);
        assert_eq!(fs::read(&existing).unwrap(), payload_bytes);
        assert_eq!(fs::metadata(&existing).unwrap().permissions().mode() & 0o777, 0o755);

        // Shut down mock server cleanly
        let _ = std::net::TcpStream::connect(("127.0.0.1", port))
            .and_then(|mut s| s.write_all(b"GET /quit HTTP/1.1\r\n\r\n"));
        let _ = handle.join();
    }
}
