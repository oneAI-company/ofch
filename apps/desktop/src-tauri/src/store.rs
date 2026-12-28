//! Atomic local state store for One AI Harness (`~/.one-ai-company-ofch/`).
//! Every JSON file is written via temp-file + sync_all + atomic rename.

use crate::models::{DEFAULT_CLOUD_URL, DEFAULT_FALLBACK_MODEL, DEFAULT_RELAY_URL};
use crate::security::{enforce_private_dir_perms, enforce_private_file_perms, LocalSecretVault};
use chrono::Utc;
use rand::RngCore;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

const SECRET_KEYS: &[&str] = &[
    "cloud_token",
    "cloud_signing_key",
    "anthropic_api_key",
    "openai_api_key",
    "gemini_api_key",
    "bedrock_api_key",
];

pub fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn utc_now_iso() -> String {
    Utc::now().to_rfc3339()
}

pub fn get_real_home_dir() -> PathBuf {
    #[cfg(unix)]
    {
        unsafe {
            let pw = libc::getpwuid(libc::getuid());
            if !pw.is_null() && !(*pw).pw_dir.is_null() {
                if let Ok(s) = std::ffi::CStr::from_ptr((*pw).pw_dir).to_str() {
                    if !s.is_empty() {
                        return PathBuf::from(s);
                    }
                }
            }
        }
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    if fs::symlink_metadata(src).map(|m| m.file_type().is_symlink() || !m.is_dir()).unwrap_or(true) {
        return;
    }
    let _ = ensure_private_dir_no_symlink(dst);
    let Ok(entries) = fs::read_dir(src) else {
        return;
    };
    for entry in entries.flatten() {
        let sp = entry.path();
        let Ok(meta) = fs::symlink_metadata(&sp) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        let dp = dst.join(entry.file_name());
        if meta.is_dir() {
            copy_dir_recursive(&sp, &dp);
        } else if meta.is_file() && !dp.exists() {
            let _ = fs::copy(&sp, &dp);
        }
    }
}

/// Seamlessly copy state, settings, secrets, and sessions from legacy `~/.oneai-desk`
/// directories into `~/.one-ai-company-ofch` on first launch (never deletes legacy files
/// or moves existing git worktrees so active worktree `.git` pointers stay valid).
pub fn migrate_legacy_data_dir_if_needed(target: &Path, candidates: &[PathBuf]) -> bool {
    if target.join("state.json").is_file() {
        return false;
    }
    let best_src = candidates
        .iter()
        .filter(|c| c.as_path() != target && c.is_dir())
        .filter(|c| c.join("state.json").is_file() || c.join("settings.json").is_file())
        .max_by_key(|c| {
            let state_len = fs::metadata(c.join("state.json")).map(|m| m.len()).unwrap_or(0);
            let settings_len = fs::metadata(c.join("settings.json")).map(|m| m.len()).unwrap_or(0);
            let sess_count = fs::read_dir(c.join("sessions"))
                .map(|rd| rd.count() as u64)
                .unwrap_or(0);
            (sess_count, state_len, settings_len)
        });
    let Some(src) = best_src else {
        return false;
    };

    let _ = fs::create_dir_all(target);
    enforce_private_dir_perms(target);
    for fname in ["state.json", "settings.json", ".secrets.json"] {
        let sp = src.join(fname);
        let dp = target.join(fname);
        if sp.is_file() && !dp.exists() {
            if fs::copy(&sp, &dp).is_ok() {
                enforce_private_file_perms(&dp);
            }
        }
    }
    for dname in ["sessions", "cloud_skills", "browser_profile", "browser_profiles", "approvals"] {
        let sp = src.join(dname);
        if fs::symlink_metadata(&sp).map(|m| m.is_dir() && !m.file_type().is_symlink()).unwrap_or(false) {
            let dp = target.join(dname);
            copy_dir_recursive(&sp, &dp);
            if matches!(dname, "sessions" | "browser_profile" | "browser_profiles" | "approvals") {
                enforce_private_dir_perms(&dp);
            }
        }
    }
    true
}

pub fn get_data_dir() -> PathBuf {
    for env_key in ["ONEAI_OFCH_HOME", "ONEAI_DESK_HOME"] {
        if let Ok(ov) = std::env::var(env_key) {
            let trimmed = ov.trim();
            if !trimmed.is_empty() {
                let p = expand_tilde(trimmed);
                let _ = fs::create_dir_all(&p);
                return p;
            }
        }
    }
    // Always anchor to the OS user's real home directory so launcher/profile HOME overrides
    // never split sessions across multiple folders.
    let real_home = get_real_home_dir();
    let target = real_home.join(".one-ai-company-ofch");
    let mut legacy_candidates = vec![real_home.join(".oneai-desk")];
    if let Ok(env_home) = std::env::var("HOME") {
        let eh = PathBuf::from(env_home.trim());
        if !eh.as_os_str().is_empty() && eh != real_home {
            legacy_candidates.push(eh.join(".oneai-desk"));
        }
    }
    migrate_legacy_data_dir_if_needed(&target, &legacy_candidates);
    let _ = fs::create_dir_all(&target);
    enforce_private_dir_perms(&target);
    target
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var("HOME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(get_real_home_dir);
        return home.join(rest);
    }
    PathBuf::from(raw)
}

pub fn atomic_write_bytes(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let tmp = path.with_file_name(format!(".{}.{}.tmp", name, random_hex(4)));
    {
        let mut f = fs::File::create(&tmp)?;
        enforce_private_file_perms(&tmp);
        f.write_all(data)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)?;
    enforce_private_file_perms(path);
    Ok(())
}

/// Validate a thread/session identifier before using it as a filename or directory component.
/// Delegates to `ofch_core::validate::validate_session_id` (`^[A-Za-z0-9_-]{1,64}$`), rejecting
/// path traversal (`..`), separators (`/`, `\`), leading dots, whitespace, and control chars.
pub fn validate_thread_id(id: &str) -> Result<&str, String> {
    ofch_core::validate::validate_session_id(id)
}

/// Create (if absent) and verify a private `0700` directory, refusing symlinks at `path`.
/// Uses atomic `mode(0o700)` on Unix creation so no permissive window exists.
pub fn ensure_private_dir_no_symlink(path: &Path) -> std::io::Result<PathBuf> {
    let mut already_private = false;
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Refusing symlink directory: {}", path.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::AlreadyExists,
                    format!("Expected directory at {}", path.display()),
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                already_private = (meta.permissions().mode() & 0o777) == 0o700;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut builder = fs::DirBuilder::new();
                builder.mode(0o700);
                match builder.create(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
            }
            #[cfg(not(unix))]
            {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
            }
            // Re-verify after creation in case of a concurrent symlink race
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Refusing non-directory or symlink at {}", path.display()),
                ));
            }
        }
        Err(e) => return Err(e),
    }
    if !already_private {
        enforce_private_dir_perms(path);
    }
    fs::canonicalize(path)
}

/// Verify that `session_dir` is a real (non-symlink) directory strictly contained directly under
/// `<data_dir>/sessions/<thread_id>`, creating it with `0700` if missing.
pub fn verify_session_dir(data_dir: &Path, thread_id: &str) -> std::io::Result<PathBuf> {
    let tid = validate_thread_id(thread_id)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    let canon_data = ensure_private_dir_no_symlink(data_dir)?;
    let canon_sessions = ensure_private_dir_no_symlink(&canon_data.join("sessions"))?;
    let canon_sess = ensure_private_dir_no_symlink(&canon_sessions.join(tid))?;
    if canon_sess.parent() != Some(canon_sessions.as_path()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Session directory escapes sessions root: {}", canon_sess.display()),
        ));
    }
    Ok(canon_sess)
}

/// Verify and (if needed) create an immediate private `0700` subdirectory (`home`, `logs`, `uploads`)
/// inside `session_dir`, rejecting symlinks on both `session_dir` and the subdirectory itself.
pub fn ensure_session_subdir(session_dir: &Path, subdir: &str) -> std::io::Result<PathBuf> {
    if subdir.is_empty()
        || subdir.contains('/')
        || subdir.contains('\\')
        || subdir == "."
        || subdir == ".."
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("Invalid session subdirectory name: {subdir}"),
        ));
    }
    let meta = fs::symlink_metadata(session_dir)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Refusing symlink or non-directory session_dir: {}", session_dir.display()),
        ));
    }
    let canon_sess = fs::canonicalize(session_dir)?;
    let canon_sub = ensure_private_dir_no_symlink(&canon_sess.join(subdir))?;
    if canon_sub.parent() != Some(canon_sess.as_path()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Session subdir escapes session_dir: {}", canon_sub.display()),
        ));
    }
    Ok(canon_sub)
}

/// Verify that `root` itself is not a symlink and canonicalize it.
fn canonical_non_symlink_root(root: &Path) -> std::io::Result<PathBuf> {
    let meta = fs::symlink_metadata(root)?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Refusing symlink or non-directory root: {}", root.display()),
        ));
    }
    fs::canonicalize(root)
}

/// Open a file in a folder that the agent can write to. A link there could lead to a file that is closed to the
/// agent, so the file must really be below `root`, and no link is followed after this check.
pub fn open_inside(root: &Path, path: &Path, opts: &mut fs::OpenOptions) -> std::io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(target_os = "macos")]
    const NO_LINKS: i32 = libc::O_NOFOLLOW_ANY;
    #[cfg(not(target_os = "macos"))]
    const NO_LINKS: i32 = libc::O_NOFOLLOW;
    // A new file has no real path yet, but its folder has one
    let real = fs::canonicalize(path).or_else(|_| {
        let dir = fs::canonicalize(path.parent().unwrap_or(root))?;
        Ok::<_, std::io::Error>(dir.join(path.file_name().unwrap_or_default()))
    })?;
    if !real.starts_with(root) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    opts.custom_flags(NO_LINKS).open(real)
}

/// Read raw bytes from `path` strictly contained inside `root`, rejecting symlinks on `root`,
/// intermediate directories, and `path` itself via `symlink_metadata` + `open_inside` (`O_NOFOLLOW_ANY`).
pub fn safe_read_bytes_inside(root: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let canon_root = canonical_non_symlink_root(root)?;
    let target_meta = fs::symlink_metadata(path)?;
    if target_meta.file_type().is_symlink() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("Refusing symlink read: {}", path.display()),
        ));
    }
    let mut file = open_inside(&canon_root, path, fs::OpenOptions::new().read(true))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(buf)
}

pub fn safe_read_string_inside(root: &Path, path: &Path) -> std::io::Result<String> {
    let bytes = safe_read_bytes_inside(root, path)?;
    String::from_utf8(bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

pub fn safe_read_json_inside(root: &Path, path: &Path, default: Value) -> Value {
    safe_read_string_inside(root, path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(default)
}

/// Atomically write `data` to `path` strictly contained inside `root` (`0600`), rejecting symlinks on
/// `root`, any intermediate directory between `root` and `path`, and `path` itself, using `open_inside`
/// (`O_NOFOLLOW_ANY`) + `create_new(true)` for the temp file.
pub fn atomic_write_bytes_inside(root: &Path, path: &Path, data: &[u8]) -> std::io::Result<()> {
    let canon_root = canonical_non_symlink_root(root)?;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Target path has no parent")
    })?;
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Target path has no file name")
    })?;

    // Resolve `parent` relative to `root` without following any symlink component.
    let canon_parent = if parent == root || parent == canon_root {
        canon_root.clone()
    } else {
        let rel_parent = parent
            .strip_prefix(root)
            .or_else(|_| parent.strip_prefix(&canon_root))
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("Target parent escapes root: {}", parent.display()),
                )
            })?;
        let mut cur = canon_root.clone();
        for comp in rel_parent.components() {
            match comp {
                std::path::Component::Normal(seg) => {
                    let next = cur.join(seg);
                    cur = ensure_private_dir_no_symlink(&next)?;
                    if !cur.starts_with(&canon_root) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Directory traversal escaped root",
                        ));
                    }
                }
                std::path::Component::CurDir => {}
                _ => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "Forbidden path component inside root",
                    ));
                }
            }
        }
        cur
    };

    let target = canon_parent.join(file_name);
    if let Ok(m) = fs::symlink_metadata(&target) {
        if m.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("Refusing to overwrite symlink: {}", target.display()),
            ));
        }
    }

    let name_str = file_name.to_string_lossy();
    let tmp = canon_parent.join(format!(".{}.{}.tmp", name_str, random_hex(4)));
    {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = open_inside(&canon_root, &tmp, &mut opts)?;
        f.write_all(data)?;
        f.sync_all()?;
    }

    if let Ok(m) = fs::symlink_metadata(&target) {
        if m.file_type().is_symlink() {
            let _ = fs::remove_file(&tmp);
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("Refusing symlink race on target: {}", target.display()),
            ));
        }
    }
    if let Err(e) = fs::rename(&tmp, &target) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    enforce_private_file_perms(&target);
    Ok(())
}

pub fn atomic_write_json_inside(root: &Path, path: &Path, value: &Value) -> std::io::Result<()> {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    s.push('\n');
    atomic_write_bytes_inside(root, path, s.as_bytes())
}

pub fn safe_remove_file_inside(root: &Path, path: &Path) -> std::io::Result<()> {
    let canon_root = canonical_non_symlink_root(root)?;
    let parent = path.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Target path has no parent")
    })?;
    let file_name = path.file_name().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "Target path has no file name")
    })?;
    let pmeta = fs::symlink_metadata(parent)?;
    if pmeta.file_type().is_symlink() || !pmeta.is_dir() {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    let canon_parent = fs::canonicalize(parent)?;
    if !canon_parent.starts_with(&canon_root) {
        return Err(std::io::ErrorKind::PermissionDenied.into());
    }
    fs::remove_file(canon_parent.join(file_name))
}

pub fn atomic_write_json(path: &Path, value: &Value) -> std::io::Result<()> {
    let mut s = serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_string());
    s.push('\n');
    atomic_write_bytes(path, s.as_bytes())
}

pub fn safe_read_json(path: &Path, default: Value) -> Value {
    if !path.exists() {
        return default;
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(default)
}

static GCLOUD_PROJECT_CACHE: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static GCLOUD_PROBE_STARTED: AtomicBool = AtomicBool::new(false);

fn detect_gcloud_project_env() -> String {
    for var in ["GCP_PROJECT", "GOOGLE_CLOUD_PROJECT"] {
        if let Ok(v) = std::env::var(var) {
            let clean = v.trim().to_ascii_lowercase();
            if !clean.is_empty() && ofch_core::validate::validate_gcp_project_id(&clean).is_ok() {
                return clean;
            }
        }
    }
    String::new()
}

fn gcloud_cache() -> &'static Mutex<Option<String>> {
    GCLOUD_PROJECT_CACHE.get_or_init(|| Mutex::new(None))
}

/// Non-blocking gcloud project lookup: checks env vars and the in-memory cache immediately.
/// If not yet probed, starts a single background thread so startup/settings reads never block
/// on `gcloud config get-value project` (~1s+ on macOS).
pub fn detect_gcloud_project_nonblocking(on_found: Option<Box<dyn FnOnce(String) + Send>>) -> String {
    let env_proj = detect_gcloud_project_env();
    if !env_proj.is_empty() {
        return env_proj;
    }
    if let Some(cached) = gcloud_cache().lock().unwrap().as_ref() {
        return cached.clone();
    }
    if !cfg!(test) && !GCLOUD_PROBE_STARTED.swap(true, Ordering::AcqRel) {
        std::thread::spawn(move || {
            let detected = Command::new("gcloud")
                .args(["config", "get-value", "project"])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_ascii_lowercase())
                .filter(|s| {
                    !s.is_empty()
                        && s != "(unset)"
                        && ofch_core::validate::validate_gcp_project_id(s).is_ok()
                })
                .unwrap_or_default();
            *gcloud_cache().lock().unwrap() = Some(detected.clone());
            if !detected.is_empty() {
                if let Some(cb) = on_found {
                    cb(detected);
                }
            }
        });
    }
    String::new()
}

/// Validate security-sensitive settings fields before persisting them to disk.
pub fn validate_settings_patch(patch: &Map<String, Value>) -> Result<(), String> {
    if let Some(v) = patch.get("vertex_project") {
        if !v.is_null() {
            let raw = v
                .as_str()
                .ok_or_else(|| "Invalid vertex_project: must be a string.".to_string())?;
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                ofch_core::validate::validate_gcp_project_id(trimmed)?;
            }
        }
    }
    if let Some(v) = patch.get("vertex_location") {
        if !v.is_null() {
            let raw = v
                .as_str()
                .ok_or_else(|| "Invalid vertex_location: must be a string.".to_string())?;
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                ofch_core::validate::validate_vertex_location(trimmed)?;
            }
        }
    }
    if let Some(v) = patch.get("bedrock_region") {
        if !v.is_null() {
            let raw = v
                .as_str()
                .ok_or_else(|| "Invalid bedrock_region: must be a string.".to_string())?;
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                ofch_core::validate::validate_aws_region(trimmed)?;
            }
        }
    }
    if let Some(v) = patch.get("cloud_url") {
        if !v.is_null() {
            let raw = v
                .as_str()
                .ok_or_else(|| "Invalid cloud_url: must be a string.".to_string())?;
            let trimmed = raw.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                ofch_core::validate::validate_external_http_url(trimmed, true)?;
            }
        }
    }
    if let Some(v) = patch.get("remote_relay_url") {
        if !v.is_null() {
            let raw = v
                .as_str()
                .ok_or_else(|| "Invalid remote_relay_url: must be a string.".to_string())?;
            let trimmed = raw.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                ofch_core::validate::validate_external_http_url(trimmed, true)?;
            }
        }
    }
    Ok(())
}

pub fn default_settings() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("vertex_project".into(), Value::String(detect_gcloud_project_env()));
    m.insert(
        "vertex_location".into(),
        Value::String(
            std::env::var("VERTEX_LOCATION")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "global".into()),
        ),
    );
    m.insert(
        "vertex_account".into(),
        Value::String(std::env::var("GCP_ACCOUNT").unwrap_or_default().trim().to_string()),
    );
    m.insert("anthropic_api_key".into(), Value::String(String::new()));
    m.insert("openai_api_key".into(), Value::String(String::new()));
    m.insert("gemini_api_key".into(), Value::String(String::new()));
    m.insert("bedrock_api_key".into(), Value::String(String::new()));
    m.insert(
        "bedrock_region".into(),
        Value::String(
            std::env::var("AWS_REGION")
                .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "us-east-1".into()),
        ),
    );
    m.insert("default_model".into(), Value::String(DEFAULT_FALLBACK_MODEL.into()));
    m.insert("default_effort".into(), Value::String("auto".into()));
    m.insert("cost_caps_enabled".into(), json!(false));
    m.insert("default_max_cost_usd".into(), json!(1.0));
    m.insert("daily_cost_cap_usd".into(), json!(15.0));
    m.insert("show_reasoning".into(), json!(false));
    m.insert("show_tool_turns".into(), json!(false));
    m.insert("show_full_brand_name".into(), json!(false));
    m.insert("trust_mode".into(), json!(false));
    m.insert("show_cost_savings".into(), json!(true));
    m.insert("savings_baseline".into(), Value::String("both".into()));
    m.insert("theme".into(), Value::String("light".into()));
    m.insert("appearance_mode".into(), Value::String("light".into()));
    m.insert("theme_light".into(), Value::String("light".into()));
    m.insert("theme_dark".into(), Value::String("dark".into()));
    m.insert("custom_themes".into(), json!([]));
    m.insert("font_sans".into(), Value::String("jakarta".into()));
    m.insert("font_mono".into(), Value::String("ibm-plex".into()));
    m.insert("font_composer".into(), Value::String(String::new()));
    m.insert("font_size_ui".into(), json!(ofch_core::customization::DEFAULT_UI_FONT_SIZE));
    m.insert("font_size_code".into(), json!(ofch_core::customization::DEFAULT_CODE_FONT_SIZE));
    m.insert("font_size_composer".into(), json!(ofch_core::customization::DEFAULT_COMPOSER_FONT_SIZE));
    m.insert("ui_density".into(), Value::String("default".into()));
    m.insert("chat_width".into(), Value::String("comfortable".into()));
    m.insert("send_shortcut".into(), Value::String("enter".into()));
    m.insert("sidebar_row_layout".into(), ofch_core::customization::default_sidebar_row_layout());
    m.insert("sidebar_width".into(), json!(0));
    m.insert("inspector_width".into(), json!(0));
    m.insert("terminal_height".into(), json!(0));
    m.insert("terminal_position".into(), Value::String("bottom".into()));
    m.insert("diff_layout".into(), Value::String("unified".into()));
    m.insert("diff_color_scheme".into(), Value::String("standard".into()));
    m.insert("diff_ignore_whitespace".into(), json!(false));
    m.insert("diff_default_expanded".into(), json!(true));
    m.insert("auto_open_inspector".into(), json!(false));
    m.insert("telemetry".into(), json!(false));
    m.insert(
        "cloud_url".into(),
        Value::String(
            std::env::var("ONEAI_CLOUD_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_CLOUD_URL.into()),
        ),
    );
    m.insert("cloud_token".into(), Value::String(String::new()));
    m.insert("cloud_signing_key".into(), Value::String(String::new()));
    m.insert("cloud_user_email".into(), Value::String(String::new()));
    m.insert("cloud_user_name".into(), Value::String(String::new()));
    m.insert("cloud_user_role".into(), Value::String(String::new()));
    m.insert("cloud_org_id".into(), Value::String(String::new()));
    m.insert("cloud_org_name".into(), Value::String(String::new()));
    m.insert("cloud_use_managed_llm".into(), json!(true));
    m.insert("remote_enabled".into(), json!(true));
    m.insert(
        "remote_relay_url".into(),
        Value::String(
            std::env::var("ONEAI_RELAY_URL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| DEFAULT_RELAY_URL.into()),
        ),
    );
    m.insert("remote_host_id".into(), Value::String(String::new()));
    m
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFingerprint {
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    mtime_sec: i64,
    #[cfg(unix)]
    mtime_nsec: i64,
}

fn file_fingerprint(path: &Path) -> Option<FileFingerprint> {
    let meta = fs::metadata(path).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileFingerprint {
            len: meta.len(),
            modified: meta.modified().ok(),
            ino: meta.ino(),
            mtime_sec: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(FileFingerprint {
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

struct StateCache {
    fp: Option<FileFingerprint>,
    value: Value,
}

impl Default for StateCache {
    fn default() -> Self {
        Self {
            fp: None,
            value: json!({ "projects": [], "threads": [], "timers": [] }),
        }
    }
}

pub struct DeskStore {
    pub data_dir: PathBuf,
    pub sessions_dir: PathBuf,
    pub themes_dir: PathBuf,
    pub keybindings_path: PathBuf,
    pub settings_path: PathBuf,
    pub state_path: PathBuf,
    last_own_state_stamp: AtomicU64,
    vault: LocalSecretVault,
    lock: Mutex<StateCache>,
}

impl DeskStore {
    pub fn new(custom_dir: Option<PathBuf>) -> Self {
        // Unsigned debug binaries get a new CDHash on every compile, causing macOS Keychain ACL prompts.
        // Release builds always use macOS Keychain; debug builds skip OS Keychain unless explicitly opted in.
        let is_default_dir = custom_dir.is_none();
        let use_os_keychain = is_default_dir
            && (!cfg!(debug_assertions)
                || std::env::var("ONEAI_USE_KEYCHAIN").as_deref() == Ok("1"));
        let data_dir = custom_dir.unwrap_or_else(get_data_dir);
        let _ = fs::create_dir_all(&data_dir);
        enforce_private_dir_perms(&data_dir);
        let data_dir = fs::canonicalize(&data_dir).unwrap_or(data_dir);
        let sessions_dir = ensure_private_dir_no_symlink(&data_dir.join("sessions"))
            .unwrap_or_else(|_| data_dir.join("sessions"));
        let themes_dir = ensure_private_dir_no_symlink(&data_dir.join("themes"))
            .unwrap_or_else(|_| data_dir.join("themes"));
        // Eagerly create Seatbelt-denied private directories with mode 0700 (rejecting symlinks)
        // so macOS APFS case-insensitive variants (e.g. APPROVALS, BROWSER_PROFILE) can never be
        // pre-planted on fresh installs.
        for private_dir in ["approvals", "browser_profile", "browser_profiles"] {
            let _ = ensure_private_dir_no_symlink(&data_dir.join(private_dir));
        }
        let settings_path = data_dir.join("settings.json");
        let keybindings_path = data_dir.join("keybindings.json");
        let state_path = data_dir.join("state.json");

        let vault_dir = if is_default_dir {
            Some(data_dir.as_path())
        } else {
            None
        };
        let store = Self {
            vault: LocalSecretVault::new(use_os_keychain, vault_dir),
            data_dir,
            sessions_dir,
            themes_dir,
            keybindings_path,
            settings_path,
            state_path,
            last_own_state_stamp: AtomicU64::new(0),
            lock: Mutex::new(StateCache::default()),
        };
        store.ensure_initialized();
        store
    }

    fn ensure_initialized(&self) {
        let mut cache = self.lock.lock().unwrap();
        if !self.settings_path.exists() {
            let mut clean = default_settings();
            for sk in SECRET_KEYS {
                clean.remove(*sk);
            }
            let _ = atomic_write_json(&self.settings_path, &Value::Object(clean));
        } else {
            // Migrate any legacy plaintext tokens/API keys from settings.json into macOS Keychain & scrub disk!
            if let Value::Object(mut saved) = safe_read_json(&self.settings_path, Value::Object(Map::new())) {
                let mut scrubbed = false;
                for sk in SECRET_KEYS {
                    if let Some(val) = saved.remove(*sk) {
                        if let Some(s) = val.as_str() {
                            if !s.trim().is_empty() && !s.starts_with("••••") {
                                self.vault.set(sk, s.trim());
                            }
                        }
                        scrubbed = true;
                    }
                }
                if let Some(v) = saved.get("default_effort") {
                    if v.as_str() != Some("auto") {
                        saved.insert("default_effort".into(), Value::String("auto".into()));
                        scrubbed = true;
                    }
                }
                if scrubbed {
                    let _ = atomic_write_json(&self.settings_path, &Value::Object(saved));
                } else {
                    enforce_private_file_perms(&self.settings_path);
                }
            }
        }
        if !self.state_path.exists() {
            let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
            let _ = self.write_state_unlocked(&mut cache, json!({ "projects": [], "threads": [], "timers": [] }));
        } else {
            enforce_private_file_perms(&self.state_path);
            let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
            let mut st = self.read_state_cached(&mut cache).clone();
            let mut changed = false;
            if let Some(threads) = st.get_mut("threads").and_then(|v| v.as_array_mut()) {
                for t in threads.iter_mut() {
                    if t.get("status").and_then(|v| v.as_str()) == Some("running") {
                        let tid = t.get("id").and_then(|v| v.as_str()).unwrap_or("");
                        let held_externally = !tid.is_empty()
                            && ofch_core::sessions::inspect_session_turn_lock(&self.data_dir, tid).is_some();
                        if !held_externally {
                            t["status"] = Value::String("interrupted".into());
                            changed = true;
                        }
                    }
                }
            }
            if changed {
                let _ = self.write_state_unlocked(&mut cache, st);
            } else {
                self.last_own_state_stamp.store(
                    ofch_core::sessions::file_stamp(&self.state_path),
                    Ordering::Relaxed,
                );
            }
        }
    }

    pub fn own_state_stamp(&self) -> u64 {
        self.last_own_state_stamp.load(Ordering::Relaxed)
    }

    fn write_state_unlocked(&self, cache: &mut StateCache, st: Value) -> std::io::Result<()> {
        let res = atomic_write_json(&self.state_path, &st);
        if res.is_ok() {
            self.last_own_state_stamp.store(
                ofch_core::sessions::file_stamp(&self.state_path),
                Ordering::Relaxed,
            );
            cache.fp = file_fingerprint(&self.state_path);
            cache.value = st;
        } else {
            cache.fp = None;
        }
        res
    }

    fn read_state_from_disk_unlocked(&self) -> Value {
        let mut data = safe_read_json(&self.state_path, json!({ "projects": [], "threads": [], "timers": [] }));
        if !data.is_object() {
            data = json!({ "projects": [], "threads": [], "timers": [] });
        }
        let obj = data.as_object_mut().unwrap();
        if !obj.contains_key("projects") {
            obj.insert("projects".into(), json!([]));
        }
        if !obj.contains_key("threads") {
            obj.insert("threads".into(), json!([]));
        }
        if !obj.contains_key("timers") {
            obj.insert("timers".into(), json!([]));
        }
        data
    }

    fn read_state_cached<'a>(&self, cache: &'a mut StateCache) -> &'a Value {
        let cur_fp = file_fingerprint(&self.state_path);
        if cur_fp.is_some() && cur_fp == cache.fp {
            return &cache.value;
        }
        cache.value = self.read_state_from_disk_unlocked();
        cache.fp = cur_fp;
        &cache.value
    }

    /// Fast check for cost cap settings only (reads settings.json without touching Keychain, themes, or gcloud).
    pub fn get_cost_cap_settings(&self) -> (bool, f64) {
        let _g = self.lock.lock().unwrap();
        let saved = safe_read_json(&self.settings_path, Value::Object(Map::new()));
        let enabled = saved
            .get("cost_caps_enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        if !enabled {
            return (false, 0.0);
        }
        let daily = match saved.get("daily_cost_cap_usd") {
            Some(v) => v
                .as_f64()
                .filter(|n| n.is_finite() && *n > 0.0)
                .unwrap_or(0.0),
            None => 15.0,
        };
        (true, daily)
    }

    /// True if settings.json already has a non-empty `vertex_project` configured.
    pub fn has_saved_vertex_project(&self) -> bool {
        let _g = self.lock.lock().unwrap();
        safe_read_json(&self.settings_path, Value::Object(Map::new()))
            .get("vertex_project")
            .and_then(|v| v.as_str())
            .map(|s| !s.trim().is_empty())
            .unwrap_or(false)
    }

    /// Reads non-secret settings from settings.json without touching OS Keychain.
    pub fn get_non_secret_settings(&self) -> Map<String, Value> {
        let _g = self.lock.lock().unwrap();
        let mut merged = default_settings();
        if let Value::Object(saved) = safe_read_json(&self.settings_path, Value::Object(Map::new())) {
            for (k, v) in saved {
                if !SECRET_KEYS.contains(&k.as_str()) {
                    merged.insert(k, v);
                }
            }
        }
        if merged
            .get("vertex_project")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
        {
            merged.insert(
                "vertex_project".into(),
                Value::String(detect_gcloud_project_nonblocking(None)),
            );
        }
        let custom = ofch_core::themes::load_merged_custom_themes(
            &self.themes_dir,
            merged.get("custom_themes"),
        );
        merged.insert(
            "custom_themes".into(),
            Value::Array(custom.into_iter().map(|t| t.to_json()).collect()),
        );
        merged.insert(
            "themes_dir".into(),
            Value::String(self.themes_dir.to_string_lossy().to_string()),
        );
        merged
    }

    pub fn get_settings(&self, mask_keys: bool) -> Map<String, Value> {
        let _g = self.lock.lock().unwrap();
        let mut merged = default_settings();
        if let Value::Object(saved) = safe_read_json(&self.settings_path, Value::Object(Map::new())) {
            for (k, v) in saved {
                if !SECRET_KEYS.contains(&k.as_str()) {
                    merged.insert(k, v);
                }
            }
        }
        // Hydrate secrets strictly from macOS Keychain (never plaintext settings.json)
        for sk in SECRET_KEYS {
            let val = self.vault.get(sk).unwrap_or_default();
            merged.insert((*sk).into(), Value::String(val));
        }
        if merged
            .get("vertex_project")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .is_empty()
        {
            merged.insert(
                "vertex_project".into(),
                Value::String(detect_gcloud_project_nonblocking(None)),
            );
        }
        let custom = ofch_core::themes::load_merged_custom_themes(
            &self.themes_dir,
            merged.get("custom_themes"),
        );
        merged.insert(
            "custom_themes".into(),
            Value::Array(custom.into_iter().map(|t| t.to_json()).collect()),
        );
        merged.insert(
            "themes_dir".into(),
            Value::String(self.themes_dir.to_string_lossy().to_string()),
        );
        if mask_keys {
            let signed_in = !merged
                .get("cloud_token")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .is_empty();
            for k in SECRET_KEYS {
                let val = merged
                    .get(*k)
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let env_has = if !k.starts_with("cloud_") {
                    std::env::var(k.to_uppercase())
                        .ok()
                        .map(|s| !s.trim().is_empty())
                        .unwrap_or(false)
                } else {
                    false
                };
                merged.insert(format!("{k}_set"), json!(!val.is_empty() || env_has));
                let masked = if val.len() > 6 {
                    format!("••••••••{}", &val[val.len() - 4..])
                } else if !val.is_empty() {
                    "••••".into()
                } else {
                    String::new()
                };
                merged.insert((*k).into(), Value::String(masked));
            }
            merged.insert("cloud_signed_in".into(), json!(signed_in));
            merged.insert("keychain_protected".into(), json!(self.vault.is_keychain_protected()));
        }
        merged
    }

    pub fn try_update_settings(&self, patch: &Map<String, Value>) -> Result<Map<String, Value>, String> {
        validate_settings_patch(patch)?;
        Ok(self.update_settings_inner(patch))
    }

    pub fn update_settings(&self, patch: &Map<String, Value>) -> Map<String, Value> {
        self.update_settings_inner(patch)
    }

    fn update_settings_inner(&self, patch: &Map<String, Value>) -> Map<String, Value> {
        let _g = self.lock.lock().unwrap();
        let mut cur = default_settings();
        if let Value::Object(saved) = safe_read_json(&self.settings_path, Value::Object(Map::new())) {
            for (k, v) in saved {
                if !SECRET_KEYS.contains(&k.as_str()) {
                    cur.insert(k, v);
                }
            }
        }
        for sk in SECRET_KEYS {
            cur.remove(*sk);
        }
        for (k, v) in patch {
            if k.ends_with("_set")
                || k == "cloud_signed_in"
                || k == "keychain_protected"
                || k == "themes_dir"
            {
                continue;
            }
            if SECRET_KEYS.contains(&k.as_str()) {
                if let Some(s) = v.as_str() {
                    if !s.starts_with("••••") {
                        self.vault.set(k, s);
                    }
                }
                continue;
            }
            if k == "custom_themes" {
                let sanitized = ofch_core::themes::sanitize_custom_themes_array(v);
                ofch_core::themes::sync_themes_dir(&self.themes_dir, &sanitized);
                cur.insert(
                    k.clone(),
                    Value::Array(sanitized.into_iter().map(|t| t.to_json()).collect()),
                );
                continue;
            }
            if k == "theme" || k == "theme_light" || k == "theme_dark" {
                let fallback = if k == "theme_dark" { "dark" } else { "light" };
                let clean = ofch_core::themes::sanitize_id(v.as_str().unwrap_or(fallback));
                cur.insert(
                    k.clone(),
                    Value::String(if clean.is_empty() { fallback.into() } else { clean }),
                );
                continue;
            }
            if k == "appearance_mode" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_appearance_mode(v.as_str().unwrap_or("light")).into()),
                );
                continue;
            }
            if k == "font_sans" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_font_family(
                        v.as_str().unwrap_or("jakarta"),
                        "jakarta",
                        false,
                    )),
                );
                continue;
            }
            if k == "font_mono" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_font_family(
                        v.as_str().unwrap_or("ibm-plex"),
                        "ibm-plex",
                        false,
                    )),
                );
                continue;
            }
            if k == "font_composer" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_font_family(
                        v.as_str().unwrap_or(""),
                        "",
                        true,
                    )),
                );
                continue;
            }
            if k == "font_size_ui" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_font_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_UI_FONT_SIZE,
                        ofch_core::customization::MAX_UI_FONT_SIZE,
                        ofch_core::customization::DEFAULT_UI_FONT_SIZE,
                    )),
                );
                continue;
            }
            if k == "font_size_code" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_font_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_CODE_FONT_SIZE,
                        ofch_core::customization::MAX_CODE_FONT_SIZE,
                        ofch_core::customization::DEFAULT_CODE_FONT_SIZE,
                    )),
                );
                continue;
            }
            if k == "font_size_composer" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_font_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_COMPOSER_FONT_SIZE,
                        ofch_core::customization::MAX_COMPOSER_FONT_SIZE,
                        ofch_core::customization::DEFAULT_COMPOSER_FONT_SIZE,
                    )),
                );
                continue;
            }
            if k == "ui_density" {
                let valid = match v.as_str() {
                    Some("compact" | "default" | "comfortable") => v.as_str().unwrap(),
                    _ => "default",
                };
                cur.insert(k.clone(), Value::String(valid.into()));
                continue;
            }
            if k == "chat_width" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_chat_width(v.as_str().unwrap_or("comfortable")).into()),
                );
                continue;
            }
            if k == "send_shortcut" {
                cur.insert(
                    k.clone(),
                    Value::String(ofch_core::customization::sanitize_send_shortcut(v.as_str().unwrap_or("enter")).into()),
                );
                continue;
            }
            if k == "sidebar_row_layout" {
                cur.insert(
                    k.clone(),
                    ofch_core::customization::sanitize_sidebar_row_layout(v),
                );
                continue;
            }
            if k == "sidebar_width" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_panel_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_SIDEBAR_WIDTH,
                        ofch_core::customization::MAX_SIDEBAR_WIDTH,
                    )),
                );
                continue;
            }
            if k == "inspector_width" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_panel_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_INSPECTOR_WIDTH,
                        ofch_core::customization::MAX_INSPECTOR_WIDTH,
                    )),
                );
                continue;
            }
            if k == "terminal_height" {
                cur.insert(
                    k.clone(),
                    json!(ofch_core::customization::clamp_panel_size(
                        v.as_i64().or_else(|| v.as_f64().map(|n| n.round() as i64)),
                        ofch_core::customization::MIN_TERMINAL_HEIGHT,
                        ofch_core::customization::MAX_TERMINAL_HEIGHT,
                    )),
                );
                continue;
            }
            if k == "terminal_position" {
                cur.insert(
                    k.clone(),
                    Value::String(
                        ofch_core::customization::sanitize_terminal_position(
                            v.as_str().unwrap_or("bottom"),
                        )
                        .into(),
                    ),
                );
                continue;
            }
            if k == "diff_layout" {
                cur.insert(
                    k.clone(),
                    Value::String(
                        ofch_core::customization::sanitize_diff_layout(
                            v.as_str().unwrap_or("unified"),
                        )
                        .into(),
                    ),
                );
                continue;
            }
            if k == "diff_color_scheme" {
                cur.insert(
                    k.clone(),
                    Value::String(
                        ofch_core::customization::sanitize_diff_color_scheme(
                            v.as_str().unwrap_or("standard"),
                        )
                        .into(),
                    ),
                );
                continue;
            }
            if k == "diff_ignore_whitespace" || k == "diff_default_expanded" || k == "auto_open_inspector" {
                let fallback = k == "diff_default_expanded";
                cur.insert(k.clone(), json!(v.as_bool().unwrap_or(fallback)));
                continue;
            }
            if k == "vertex_project" {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if trimmed.is_empty() || ofch_core::validate::validate_gcp_project_id(trimmed).is_ok() {
                        cur.insert(k.clone(), Value::String(trimmed.to_string()));
                    }
                }
                continue;
            }
            if k == "vertex_location" {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if trimmed.is_empty() || ofch_core::validate::validate_vertex_location(trimmed).is_ok() {
                        cur.insert(k.clone(), Value::String(if trimmed.is_empty() { "global".into() } else { trimmed.to_string() }));
                    }
                }
                continue;
            }
            if k == "bedrock_region" {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim();
                    if trimmed.is_empty() || ofch_core::validate::validate_aws_region(trimmed).is_ok() {
                        cur.insert(k.clone(), Value::String(if trimmed.is_empty() { "us-east-1".into() } else { trimmed.to_string() }));
                    }
                }
                continue;
            }
            if k == "remote_relay_url" {
                if let Some(s) = v.as_str() {
                    let trimmed = s.trim().trim_end_matches('/');
                    if trimmed.is_empty() || ofch_core::validate::validate_external_http_url(trimmed, true).is_ok() {
                        cur.insert(k.clone(), Value::String(trimmed.to_string()));
                    }
                }
                continue;
            }
            if k == "cost_caps_enabled" {
                cur.insert(k.clone(), json!(v.as_bool().unwrap_or(false)));
                continue;
            }
            if k == "show_full_brand_name" {
                cur.insert(k.clone(), json!(v.as_bool().unwrap_or(false)));
                continue;
            }
            if k == "default_max_cost_usd" || k == "daily_cost_cap_usd" {
                let sanitized = v
                    .as_f64()
                    .filter(|n| n.is_finite() && *n >= 0.0)
                    .unwrap_or(0.0);
                cur.insert(k.clone(), json!(sanitized));
                continue;
            }
            cur.insert(k.clone(), v.clone());
        }
        let _ = atomic_write_json(&self.settings_path, &Value::Object(cur));
        drop(_g);
        self.get_settings(true)
    }

    pub fn list_projects(&self) -> Vec<Value> {
        let mut cache = self.lock.lock().unwrap();
        self.read_state_cached(&mut cache)
            .get("projects")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default()
    }

    pub fn add_project(&self, path_str: &str, name: Option<&str>) -> Result<Value, String> {
        let expanded = expand_tilde(path_str);
        let resolved = fs::canonicalize(&expanded)
            .map_err(|_| format!("Directory does not exist: {}", expanded.display()))?;
        if !resolved.is_dir() {
            return Err(format!("Directory does not exist: {}", resolved.display()));
        }
        let resolved_str = resolved.to_string_lossy().to_string();
        let settings = self.get_settings(false);
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        if let Some(existing) = st["projects"]
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["path"].as_str() == Some(&resolved_str)))
        {
            return Ok(existing.clone());
        }
        let fallback_name = resolved
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("workspace");
        let clean_name = name
            .map(|n| n.trim())
            .filter(|n| !n.is_empty())
            .unwrap_or(fallback_name);
        let proj = json!({
            "id": format!("proj-{}", random_hex(4)),
            "name": clean_name,
            "path": resolved_str,
            "readonly_folders": [],
            "created_at": utc_now_iso(),
            "last_model": settings.get("default_model").and_then(|v| v.as_str()).unwrap_or(DEFAULT_FALLBACK_MODEL),
            "last_effort": "auto",
            "last_workspace_mode": "worktree",
        });
        st["projects"].as_array_mut().unwrap().push(proj.clone());
        let _ = self.write_state_unlocked(&mut cache, st);
        Ok(proj)
    }

    pub fn get_project(&self, project_id: &str) -> Option<Value> {
        let mut cache = self.lock.lock().unwrap();
        self.read_state_cached(&mut cache)["projects"]
            .as_array()
            .and_then(|arr| arr.iter().find(|p| p["id"].as_str() == Some(project_id)))
            .cloned()
    }

    pub fn get_project_readonly_folders(&self, project_id: &str) -> Vec<PathBuf> {
        let Some(proj) = self.get_project(project_id) else {
            return Vec::new();
        };
        proj.get("readonly_folders")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str())
                    .map(expand_tilde)
                    .filter_map(|p| fs::canonicalize(&p).ok())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn add_project_readonly_folder(&self, project_id: &str, folder_path: &str) -> Result<Value, String> {
        let expanded = expand_tilde(folder_path.trim());
        let resolved = fs::canonicalize(&expanded)
            .map_err(|_| format!("Directory does not exist: {}", expanded.display()))?;
        if !resolved.is_dir() {
            return Err(format!("Directory does not exist: {}", resolved.display()));
        }
        let resolved_str = resolved.to_string_lossy().to_string();

        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let arr = st["projects"]
            .as_array_mut()
            .ok_or_else(|| "Project store unavailable".to_string())?;
        let Some(proj) = arr.iter_mut().find(|p| p["id"].as_str() == Some(project_id)) else {
            return Err(format!("Project not found: {project_id}"));
        };
        let primary_path = proj
            .get("path")
            .and_then(|v| v.as_str())
            .map(|s| fs::canonicalize(s).unwrap_or_else(|_| PathBuf::from(s)))
            .unwrap_or_default();
        if primary_path == resolved {
            return Err("Cannot attach the project's own folder as a read-only sibling folder".to_string());
        }
        let mut folders: Vec<String> = proj
            .get("readonly_folders")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        if !folders.iter().any(|f| f == &resolved_str) {
            folders.push(resolved_str);
        }
        proj["readonly_folders"] = json!(folders);
        let updated = proj.clone();
        let _ = self.write_state_unlocked(&mut cache, st);
        Ok(updated)
    }

    pub fn remove_project_readonly_folder(&self, project_id: &str, folder_path: &str) -> Result<Value, String> {
        let trimmed = folder_path.trim();
        let canon_target = fs::canonicalize(expand_tilde(trimmed))
            .ok()
            .map(|p| p.to_string_lossy().to_string());

        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let arr = st["projects"]
            .as_array_mut()
            .ok_or_else(|| "Project store unavailable".to_string())?;
        let Some(proj) = arr.iter_mut().find(|p| p["id"].as_str() == Some(project_id)) else {
            return Err(format!("Project not found: {project_id}"));
        };
        let mut folders: Vec<String> = proj
            .get("readonly_folders")
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
            .unwrap_or_default();
        folders.retain(|f| f != trimmed && canon_target.as_deref() != Some(f.as_str()));
        proj["readonly_folders"] = json!(folders);
        let updated = proj.clone();
        let _ = self.write_state_unlocked(&mut cache, st);
        Ok(updated)
    }

    pub fn update_project_defaults(
        &self,
        project_id: &str,
        model: Option<&str>,
        effort: Option<&str>,
        workspace_mode: Option<&str>,
    ) {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        if let Some(arr) = st["projects"].as_array_mut() {
            for p in arr.iter_mut() {
                if p["id"].as_str() == Some(project_id) {
                    if let Some(m) = model {
                        p["last_model"] = Value::String(m.into());
                    }
                    if let Some(e) = effort {
                        p["last_effort"] = Value::String(e.into());
                    }
                    if let Some(w) = workspace_mode {
                        p["last_workspace_mode"] = Value::String(w.into());
                    }
                    let _ = self.write_state_unlocked(&mut cache, st);
                    return;
                }
            }
        }
    }

    pub fn delete_project(&self, project_id: &str) -> Vec<String> {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        if let Some(arr) = st["projects"].as_array_mut() {
            arr.retain(|p| p["id"].as_str() != Some(project_id));
        }
        let mut removed_tids: Vec<String> = Vec::new();
        if let Some(arr) = st["threads"].as_array_mut() {
            arr.retain(|t| {
                let matches = t["project_id"].as_str() == Some(project_id);
                if matches {
                    if let Some(tid) = t["id"].as_str() {
                        removed_tids.push(tid.to_string());
                    }
                }
                !matches
            });
        }
        if !removed_tids.is_empty() {
            if let Some(arr) = st["timers"].as_array_mut() {
                arr.retain(|tm| {
                    tm["thread_id"]
                        .as_str()
                        .map(|tid| !removed_tids.iter().any(|r| r == tid))
                        .unwrap_or(true)
                });
            }
        }
        let _ = self.write_state_unlocked(&mut cache, st);
        for tid in &removed_tids {
            let _ = fs::remove_dir_all(self.sessions_dir.join(tid));
            let _ = fs::remove_file(self.data_dir.join("cli-sessions").join(format!("{tid}.json")));
        }
        removed_tids
    }

    /// Resolve effective `(readonly_dirs, writable_entries)` for a thread by merging:
    /// 1. Per-thread `extra_folders` (`access: "rw" | "ro"`), where `rw` folders take precedence
    ///    over inherited project read-only folders.
    /// 2. Parent project's `readonly_folders` not overridden as `rw` on this thread.
    pub fn resolve_thread_folders(&self, thread: &Value) -> (Vec<PathBuf>, Vec<Value>) {
        let proj_id = thread.get("project_id").and_then(|v| v.as_str()).unwrap_or("");
        let primary_ws = thread
            .get("workspace_path")
            .and_then(|v| v.as_str())
            .map(|s| fs::canonicalize(expand_tilde(s)).unwrap_or_else(|_| PathBuf::from(s)));
        let primary_repo = thread
            .get("repo_path")
            .and_then(|v| v.as_str())
            .map(|s| fs::canonicalize(expand_tilde(s)).unwrap_or_else(|_| PathBuf::from(s)));

        let mut rw_entries: Vec<Value> = Vec::new();
        let mut rw_paths: Vec<PathBuf> = Vec::new();
        let mut ro_dirs: Vec<PathBuf> = Vec::new();

        if let Some(arr) = thread.get("extra_folders").and_then(|v| v.as_array()) {
            for item in arr {
                let raw_path = item.get("path").and_then(|v| v.as_str()).unwrap_or("").trim();
                if raw_path.is_empty() {
                    continue;
                }
                let access = item.get("access").and_then(|v| v.as_str()).unwrap_or("ro");
                let raw_ws = item
                    .get("workspace_path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(raw_path);
                let canon_src = fs::canonicalize(expand_tilde(raw_path)).ok();
                let canon_ws = fs::canonicalize(expand_tilde(raw_ws)).ok().or_else(|| canon_src.clone());
                let Some(eff_dir) = canon_ws.filter(|p| p.is_dir()) else {
                    continue;
                };
                if primary_ws.as_ref() == Some(&eff_dir) || primary_repo.as_ref() == Some(&eff_dir) {
                    continue;
                }
                if access == "rw" {
                    if let Some(ref cp) = canon_src {
                        rw_paths.push(cp.clone());
                    }
                    rw_paths.push(eff_dir.clone());
                    let mut normalized = item.clone();
                    normalized["workspace_path"] = Value::String(eff_dir.to_string_lossy().to_string());
                    rw_entries.push(normalized);
                } else {
                    let ro_dir = canon_src.filter(|p| p.is_dir()).unwrap_or(eff_dir);
                    if !ro_dirs.contains(&ro_dir) {
                        ro_dirs.push(ro_dir);
                    }
                }
            }
        }

        // Remove any ro_dir overridden as rw
        ro_dirs.retain(|d| !rw_paths.contains(d));

        // Merge inherited project readonly_folders unless overridden as rw on this thread
        for proj_ro in self.get_project_readonly_folders(proj_id) {
            if primary_ws.as_ref() == Some(&proj_ro) || primary_repo.as_ref() == Some(&proj_ro) {
                continue;
            }
            if rw_paths.contains(&proj_ro) || ro_dirs.contains(&proj_ro) {
                continue;
            }
            ro_dirs.push(proj_ro);
        }

        (ro_dirs, rw_entries)
    }

    pub fn upsert_thread_folder(&self, thread_id: &str, entry: Value) -> Result<Value, String> {
        let target_raw = entry
            .get("path")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if target_raw.is_empty() {
            return Err("Folder path is required".to_string());
        }
        let target_canon = fs::canonicalize(expand_tilde(&target_raw))
            .ok()
            .map(|p| p.to_string_lossy().to_string());

        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let arr = st["threads"]
            .as_array_mut()
            .ok_or_else(|| "Thread store unavailable".to_string())?;
        let Some(thr) = arr.iter_mut().find(|t| t["id"].as_str() == Some(thread_id)) else {
            return Err(format!("Thread not found: {thread_id}"));
        };
        let mut folders: Vec<Value> = thr
            .get("extra_folders")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if let Some(pos) = folders.iter().position(|f| {
            let fp = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
            fp == target_raw || target_canon.as_deref() == Some(fp)
        }) {
            folders[pos] = entry;
        } else {
            folders.push(entry);
        }
        thr["extra_folders"] = Value::Array(folders);
        thr["updated_at"] = Value::String(utc_now_iso());
        let updated = thr.clone();
        let _ = self.write_state_unlocked(&mut cache, st);
        Ok(updated)
    }

    pub fn remove_thread_folder(&self, thread_id: &str, folder_path: &str) -> Result<Value, String> {
        let trimmed = folder_path.trim();
        let canon_target = fs::canonicalize(expand_tilde(trimmed))
            .ok()
            .map(|p| p.to_string_lossy().to_string());

        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let arr = st["threads"]
            .as_array_mut()
            .ok_or_else(|| "Thread store unavailable".to_string())?;
        let Some(thr) = arr.iter_mut().find(|t| t["id"].as_str() == Some(thread_id)) else {
            return Err(format!("Thread not found: {thread_id}"));
        };
        let mut folders: Vec<Value> = thr
            .get("extra_folders")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        folders.retain(|f| {
            let fp = f.get("path").and_then(|v| v.as_str()).unwrap_or("");
            let ws = f.get("workspace_path").and_then(|v| v.as_str()).unwrap_or("");
            fp != trimmed
                && ws != trimmed
                && canon_target.as_deref() != Some(fp)
                && canon_target.as_deref() != Some(ws)
        });
        thr["extra_folders"] = Value::Array(folders);
        thr["updated_at"] = Value::String(utc_now_iso());
        let updated = thr.clone();
        let _ = self.write_state_unlocked(&mut cache, st);
        Ok(updated)
    }

    pub fn list_threads(&self) -> Vec<Value> {
        let mut cache = self.lock.lock().unwrap();
        let mut threads = self.read_state_cached(&mut cache)["threads"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        threads.sort_by(|a, b| {
            let pa = a.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            let pb = b.get("pinned").and_then(|v| v.as_bool()).unwrap_or(false);
            pb.cmp(&pa).then_with(|| {
                let ua = a.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
                let ub = b.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
                ub.cmp(ua)
            })
        });
        threads
    }

    pub fn get_thread(&self, thread_id: &str) -> Option<Value> {
        let mut cache = self.lock.lock().unwrap();
        self.read_state_cached(&mut cache)["threads"]
            .as_array()
            .and_then(|arr| arr.iter().find(|t| t["id"].as_str() == Some(thread_id)))
            .cloned()
    }

    pub fn save_thread(&self, mut thread: Value) -> Value {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        thread["updated_at"] = Value::String(utc_now_iso());
        let tid = thread["id"].as_str().unwrap_or("").to_string();
        let arr = st["threads"].as_array_mut().unwrap();
        if let Some(pos) = arr.iter().position(|t| t["id"].as_str() == Some(&tid)) {
            arr[pos] = thread.clone();
        } else {
            arr.insert(0, thread.clone());
        }
        let _ = self.write_state_unlocked(&mut cache, st);
        thread
    }

    pub fn delete_thread(&self, thread_id: &str) {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        if let Some(arr) = st["threads"].as_array_mut() {
            arr.retain(|t| t["id"].as_str() != Some(thread_id));
        }
        if let Some(arr) = st["timers"].as_array_mut() {
            arr.retain(|t| t["thread_id"].as_str() != Some(thread_id));
        }
        let _ = self.write_state_unlocked(&mut cache, st);
        let _ = fs::remove_dir_all(self.sessions_dir.join(thread_id));
        let _ = fs::remove_file(self.data_dir.join("cli-sessions").join(format!("{thread_id}.json")));
        for name in [format!("{thread_id}.json"), format!("{thread_id}.allowed.json")] {
            let _ = fs::remove_file(self.data_dir.join("approvals").join(name));
        }
    }

    pub fn list_timers(&self, thread_id: Option<&str>) -> Vec<crate::timers::ThreadTimer> {
        let mut cache = self.lock.lock().unwrap();
        let st = self.read_state_cached(&mut cache);
        let mut out: Vec<crate::timers::ThreadTimer> = st["timers"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| serde_json::from_value::<crate::timers::ThreadTimer>(v.clone()).ok())
                    .filter(|t| thread_id.map(|tid| t.thread_id == tid).unwrap_or(true))
                    .collect()
            })
            .unwrap_or_default();
        out.sort_by_key(|t| t.wake_at_ms);
        out
    }

    pub fn list_armed_timers(&self, thread_id: Option<&str>) -> Vec<crate::timers::ThreadTimer> {
        self.list_timers(thread_id)
            .into_iter()
            .filter(|t| t.status == "armed")
            .collect()
    }

    pub fn get_timer(&self, timer_id: &str) -> Option<crate::timers::ThreadTimer> {
        let mut cache = self.lock.lock().unwrap();
        self.read_state_cached(&mut cache)["timers"]
            .as_array()
            .and_then(|arr| arr.iter().find(|v| v["id"].as_str() == Some(timer_id)))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }

    pub fn save_timer(&self, timer: &crate::timers::ThreadTimer) -> crate::timers::ThreadTimer {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let val = serde_json::to_value(timer).unwrap_or_else(|_| json!({}));
        let arr = st["timers"].as_array_mut().unwrap();
        if let Some(pos) = arr.iter().position(|v| v["id"].as_str() == Some(timer.id.as_str())) {
            arr[pos] = val;
        } else {
            arr.push(val);
        }
        let mut armed = Vec::new();
        let mut done = Vec::new();
        for item in arr.drain(..) {
            if item.get("status").and_then(|v| v.as_str()) == Some("armed") {
                armed.push(item);
            } else {
                done.push(item);
            }
        }
        if done.len() > 40 {
            let drop_n = done.len() - 40;
            done.drain(0..drop_n);
        }
        arr.extend(armed);
        arr.extend(done);
        let _ = self.write_state_unlocked(&mut cache, st);
        timer.clone()
    }

    pub fn cancel_timer(&self, thread_id: &str, timer_id: &str) -> usize {
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let mut count = 0usize;
        if let Some(arr) = st["timers"].as_array_mut() {
            for item in arr.iter_mut() {
                if item.get("thread_id").and_then(|v| v.as_str()) != Some(thread_id) {
                    continue;
                }
                if item.get("status").and_then(|v| v.as_str()) != Some("armed") {
                    continue;
                }
                let matches = timer_id == "all" || item.get("id").and_then(|v| v.as_str()) == Some(timer_id);
                if matches {
                    item["status"] = Value::String("cancelled".into());
                    count += 1;
                }
            }
        }
        if count > 0 {
            let _ = self.write_state_unlocked(&mut cache, st);
        }
        count
    }

    /// Add actual spend to today's ledger. Kept apart from threads so that touching an old thread
    /// never counts its lifetime cost, and deleting a thread never frees up budget.
    pub fn record_spend(&self, usd: f64) {
        if !(usd > 0.0) {
            return;
        }
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let mut cache = self.lock.lock().unwrap();
        let _flock = ofch_core::sessions::StateFileLock::acquire(&self.data_dir).ok();
        let mut st = self.read_state_cached(&mut cache).clone();
        let prev = Self::ledger_usd(&st, &today);
        st["daily_spend"] = json!({ "date": today, "usd": prev + usd });
        let _ = self.write_state_unlocked(&mut cache, st);
    }

    fn ledger_usd(state: &Value, day: &str) -> f64 {
        let ledger = &state["daily_spend"];
        if ledger["date"].as_str() == Some(day) {
            ledger["usd"].as_f64().unwrap_or(0.0)
        } else {
            0.0
        }
    }

    pub fn today_spend_usd(&self) -> f64 {
        let today = Utc::now().format("%Y-%m-%d").to_string();
        let mut cache = self.lock.lock().unwrap();
        let total = Self::ledger_usd(self.read_state_cached(&mut cache), &today);
        (total * 10000.0).round() / 10000.0
    }

    pub fn session_dir_for(&self, thread_id: &str) -> PathBuf {
        match verify_session_dir(&self.data_dir, thread_id) {
            Ok(dir) => dir,
            Err(_) => {
                // Never follow or chmod a pre-planted symlink or invalid thread_id path;
                // return the raw path so subsequent `open_inside` / symlink checks fail closed.
                self.sessions_dir.join(thread_id)
            }
        }
    }

    pub fn verified_session_dir_for(&self, thread_id: &str) -> std::io::Result<PathBuf> {
        verify_session_dir(&self.data_dir, thread_id)
    }

    pub fn get_keybindings(&self) -> Value {
        let _g = self.lock.lock().unwrap();
        let rules = ofch_core::customization::load_keybindings(&self.keybindings_path);
        json!({
            "path": self.keybindings_path.to_string_lossy(),
            "rules": rules.into_iter().map(|r| r.to_json()).collect::<Vec<_>>(),
        })
    }

    pub fn set_keybindings(&self, rules_val: &Value) -> Result<Value, String> {
        let _g = self.lock.lock().unwrap();
        let rules = ofch_core::customization::sanitize_keybindings_value(rules_val);
        let arr = Value::Array(rules.iter().map(|r| r.to_json()).collect());
        atomic_write_json_inside(&self.data_dir, &self.keybindings_path, &arr)
            .map_err(|e| format!("Failed saving keybindings.json: {e}"))?;
        Ok(json!({
            "path": self.keybindings_path.to_string_lossy(),
            "rules": arr,
        }))
    }

    fn ofch_json_approvals_path(&self) -> PathBuf {
        self.data_dir.join("approvals").join("ofch_json_approvals.json")
    }

    pub fn is_ofch_json_approved(&self, repo_path: &str, sha256: &str) -> bool {
        let _g = self.lock.lock().unwrap();
        let p = self.ofch_json_approvals_path();
        let data = safe_read_json_inside(&self.data_dir, &p, json!({}));
        data.get(repo_path)
            .and_then(|v| v.as_str())
            .map(|h| h == sha256)
            .unwrap_or(false)
    }

    pub fn approve_ofch_json(&self, repo_path: &str, sha256: &str) -> Result<(), String> {
        let _g = self.lock.lock().unwrap();
        let p = self.ofch_json_approvals_path();
        let mut data = safe_read_json_inside(&self.data_dir, &p, json!({}));
        if !data.is_object() {
            data = json!({});
        }
        data.as_object_mut()
            .unwrap()
            .insert(repo_path.to_string(), Value::String(sha256.to_string()));
        atomic_write_json_inside(&self.data_dir, &p, &data)
            .map_err(|e| format!("Failed saving ofch.json approval: {e}"))
    }

    pub fn revoke_ofch_json(&self, repo_path: &str) -> Result<(), String> {
        let _g = self.lock.lock().unwrap();
        let p = self.ofch_json_approvals_path();
        let mut data = safe_read_json_inside(&self.data_dir, &p, json!({}));
        if let Some(obj) = data.as_object_mut() {
            obj.remove(repo_path);
            atomic_write_json_inside(&self.data_dir, &p, &data)
                .map_err(|e| format!("Failed revoking ofch.json approval: {e}"))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_daily_spend_counts_only_todays_spend() {
        let tmp = std::env::temp_dir().join(format!("oneai-spend-{}", random_hex(4)));
        let store = DeskStore::new(Some(tmp.clone()));
        // Touching an old, expensive thread is not spending
        store.save_thread(json!({ "id": "old", "cost_usd": 40.0 }));
        assert_eq!(store.today_spend_usd(), 0.0);
        store.record_spend(0.25);
        store.record_spend(0.5);
        assert_eq!(store.today_spend_usd(), 0.75);
        // Deleting threads does not free up budget
        store.delete_thread("old");
        assert_eq!(store.today_spend_usd(), 0.75);
        // Yesterday's ledger does not count
        let mut st = safe_read_json(&store.state_path, json!({}));
        st["daily_spend"]["date"] = json!("2020-01-01");
        atomic_write_json(&store.state_path, &st).unwrap();
        assert_eq!(store.today_spend_usd(), 0.0);
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_custom_themes_persistence_and_sanitization() {
        let tmp = std::env::temp_dir().join(format!("oneai-themes-{}", random_hex(4)));
        let store = DeskStore::new(Some(tmp.clone()));

        let initial = store.get_settings(true);
        assert_eq!(initial.get("theme").and_then(|v| v.as_str()), Some("light"));
        assert_eq!(
            initial.get("custom_themes").and_then(|v| v.as_array()).map(|a| a.len()),
            Some(0)
        );

        let mut patch = Map::new();
        patch.insert("theme".into(), json!("custom-midnight"));
        patch.insert(
            "custom_themes".into(),
            json!([
                {
                    "id": "custom-midnight",
                    "name": "Midnight Forest",
                    "mode": "dark",
                    "description": "Custom dark theme",
                    "tokens": {
                        "bg_page": "#0F1412",
                        "bg_paper": "#161E1B",
                        "bg_white": "#1D2824",
                        "ink_primary": "#F2F5F3",
                        "ink_secondary": "#C9D3CE",
                        "ink_muted": "#8A9891",
                        "border_primary": "#2D3C36",
                        "accent_pine": "#6CE0B3",
                        "accent_error": "#E07A6B"
                    }
                },
                {
                    "id": "bad-css-injection",
                    "name": "Evil Theme",
                    "mode": "dark",
                    "tokens": {
                        "bg_page": "red; background: url(https://evil.test)",
                        "bg_paper": "#111",
                        "bg_white": "#222",
                        "ink_primary": "#fff",
                        "ink_secondary": "#ccc",
                        "ink_muted": "#999",
                        "border_primary": "#333",
                        "accent_pine": "#0f0",
                        "accent_error": "#f00"
                    }
                }
            ]),
        );

        let updated = store.update_settings(&patch);
        assert_eq!(
            updated.get("theme").and_then(|v| v.as_str()),
            Some("custom-midnight")
        );
        let themes = updated
            .get("custom_themes")
            .and_then(|v| v.as_array())
            .expect("custom_themes array");
        assert_eq!(themes.len(), 1);
        assert_eq!(themes[0]["id"].as_str(), Some("custom-midnight"));
        assert_eq!(themes[0]["tokens"]["bg_page"].as_str(), Some("#0f1412"));

        let reloaded = DeskStore::new(Some(tmp.clone())).get_settings(true);
        assert_eq!(
            reloaded.get("theme").and_then(|v| v.as_str()),
            Some("custom-midnight")
        );
        assert_eq!(
            reloaded.get("custom_themes").and_then(|v| v.as_array()).map(|a| a.len()),
            Some(1)
        );
        // Saved custom theme is also materialized as a drop-in JSON file in themes/
        assert!(store.themes_dir.join("custom-midnight.json").exists());

        // Dropping an external dotfiles JSON file into themes/ is automatically discovered
        fs::write(
            store.themes_dir.join("dotfiles-ember.json"),
            r##"{"name":"Dotfiles Ember","mode":"dark","tokens":{"bg_page":"#161210","bg_paper":"#1e1815","bg_white":"#28201c","ink_primary":"#f5ebe0","ink_secondary":"#d4c3b2","ink_muted":"#968473","border_primary":"#3f332c","accent_pine":"#f08c4b","accent_error":"#e05252"}}"##,
        )
        .unwrap();
        let after_drop = store.get_settings(true);
        let arr = after_drop
            .get("custom_themes")
            .and_then(|v| v.as_array())
            .expect("custom_themes");
        assert_eq!(arr.len(), 2);
        assert!(arr.iter().any(|t| t["id"].as_str() == Some("custom-dotfiles-ember")));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_settings_validation_rejects_injected_vertex_bedrock_and_relay_values() {
        let tmp = std::env::temp_dir().join(format!("oneai-settings-val-{}", random_hex(4)));
        let store = DeskStore::new(Some(tmp.clone()));

        // Invalid vertex_location, vertex_project, bedrock_region, and non-loopback http relay_url must be rejected
        for (field, bad) in [
            ("vertex_location", "attacker.example?"),
            ("vertex_project", "proj/../../evil#"),
            ("bedrock_region", "attacker.example#"),
            ("remote_relay_url", "http://evil.example:8080"),
        ] {
            let mut p = Map::new();
            p.insert(field.into(), json!(bad));
            assert!(
                store.try_update_settings(&p).is_err(),
                "expected {field}={bad} to fail validation"
            );
        }

        // Valid values and empty clearing must succeed
        let mut ok = Map::new();
        ok.insert("vertex_project".into(), json!("my-gcp-project"));
        ok.insert("vertex_location".into(), json!("europe-west4"));
        ok.insert("bedrock_region".into(), json!("eu-central-1"));
        ok.insert("remote_relay_url".into(), json!("https://relay.oneai.company"));
        let saved = store.try_update_settings(&ok).expect("valid settings must succeed");
        assert_eq!(saved["vertex_project"], json!("my-gcp-project"));
        assert_eq!(saved["vertex_location"], json!("europe-west4"));
        assert_eq!(saved["bedrock_region"], json!("eu-central-1"));
        // Test DeskStore uses Memory vault -> keychain_protected must be false (not hardcoded true on macOS)
        assert_eq!(saved["keychain_protected"], json!(false));

        let mut clear = Map::new();
        clear.insert("vertex_project".into(), json!(""));
        assert!(store.try_update_settings(&clear).is_ok());

        // V-14: cloud_url validation rejects lookalike loopback prefixes and non-loopback HTTP
        for bad_cloud in [
            "http://localhost.attacker.example",
            "http://127.0.0.1.attacker.example:8080",
            "http://evil.example",
            "http://user@localhost:8080",
            "file:///etc/passwd",
        ] {
            let mut p = Map::new();
            p.insert("cloud_url".into(), json!(bad_cloud));
            assert!(
                store.try_update_settings(&p).is_err(),
                "expected cloud_url={bad_cloud} to fail validation"
            );
        }
        for ok_cloud in [
            "https://api.oneai.company",
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "",
        ] {
            let mut p = Map::new();
            p.insert("cloud_url".into(), json!(ok_cloud));
            assert!(
                store.try_update_settings(&p).is_ok(),
                "expected cloud_url={ok_cloud} to succeed"
            );
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_desk_store_eagerly_creates_private_0700_dirs_and_rejects_symlinks() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("oneai-v01-dirs-{}", random_hex(4)));
        let store = DeskStore::new(Some(tmp.clone()));
        for sub in ["approvals", "browser_profile", "browser_profiles", "sessions", "themes"] {
            let p = store.data_dir.join(sub);
            let meta = fs::symlink_metadata(&p).unwrap_or_else(|e| panic!("missing {sub}: {e}"));
            assert!(meta.is_dir() && !meta.file_type().is_symlink(), "{sub} must be a real dir");
            let mode = meta.permissions().mode() & 0o777;
            assert_eq!(mode, 0o700, "{sub} must have mode 0700, got {mode:o}");
        }

        // Symlink pre-planted as a private directory must be rejected without touching target perms
        let outside = tmp.join("outside-target");
        fs::create_dir_all(&outside).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o755)).unwrap();
        let link_dir = store.data_dir.join("symlinked_dir");
        std::os::unix::fs::symlink(&outside, &link_dir).unwrap();
        assert!(ensure_private_dir_no_symlink(&link_dir).is_err());
        let target_mode = fs::metadata(&outside).unwrap().permissions().mode() & 0o777;
        assert_eq!(target_mode, 0o755, "symlink target permissions must never be modified");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_show_full_brand_name_defaults_false_and_persists() {
        let tmp = std::env::temp_dir().join(format!("oneai-brand-toggle-{}", random_hex(4)));
        let store = DeskStore::new(Some(tmp.clone()));
        assert_eq!(
            store.get_settings(true).get("show_full_brand_name").and_then(|v| v.as_bool()),
            Some(false)
        );

        let mut enable = Map::new();
        enable.insert("show_full_brand_name".into(), json!(true));
        let updated = store.update_settings(&enable);
        assert_eq!(
            updated.get("show_full_brand_name").and_then(|v| v.as_bool()),
            Some(true)
        );
        let reloaded = DeskStore::new(Some(tmp.clone())).get_settings(true);
        assert_eq!(
            reloaded.get("show_full_brand_name").and_then(|v| v.as_bool()),
            Some(true)
        );

        let mut non_bool = Map::new();
        non_bool.insert("show_full_brand_name".into(), json!("yes"));
        let coerced = store.update_settings(&non_bool);
        assert_eq!(
            coerced.get("show_full_brand_name").and_then(|v| v.as_bool()),
            Some(false)
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
