//! Unified local session storage and cross-process synchronization shared by
//! OFCH CLI (`packages/rust`) and OFCH Desktop (`apps/desktop/src-tauri`).
//!
//! Canonical layout under `<data_dir>` (`~/.one-ai-company-ofch/`):
//! - `state.json` — projects, threads, timers, daily spend (protected by `.state.lock`)
//! - `sessions/<id>/transcript.json` — canonical Gemini `contents` array
//! - `sessions/<id>/transcript.last_good.json` — rollback copy
//! - `sessions/<id>/turn_state.json` — opaque server-managed `turn_state`
//! - `sessions/<id>/ui_history.json` — Desktop & Mobile chat stream timeline
//! - `sessions/<id>/meta.json` — lightweight sync metadata (`base_thinking_level`, `source`, `updated_at_ms`)
//! - `sessions/<id>/.turn.lock` — non-blocking OS `flock` preventing concurrent CLI/Desktop turns
//!
//! Legacy `<data_dir>/cli-sessions/*.json` files remain readable and are seamlessly
//! merged into session listings; resuming one promotes it into the canonical store.

use crate::validate::{validate_session_id, write_private_file_atomic};
use rand::RngCore;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Return the OS user's real home directory (`getpwuid` on Unix) so launcher/profile
/// `HOME` overrides never split CLI and Desktop sessions across different folders.
pub fn real_home_dir() -> PathBuf {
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
    env::var("HOME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Resolve the shared OFCH data directory (`~/.one-ai-company-ofch/`).
/// Respects `ONEAI_OFCH_HOME` and `ONEAI_DESK_HOME` overrides (used by tests & custom installs).
pub fn ofch_data_dir() -> PathBuf {
    for key in ["ONEAI_OFCH_HOME", "ONEAI_DESK_HOME"] {
        if let Ok(raw) = env::var(key) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                if let Some(rest) = trimmed.strip_prefix("~/") {
                    return real_home_dir().join(rest);
                }
                return PathBuf::from(trimmed);
            }
        }
    }
    real_home_dir().join(".one-ai-company-ofch")
}

pub fn random_hex(n_bytes: usize) -> String {
    let mut buf = vec![0u8; n_bytes];
    rand::thread_rng().fill_bytes(&mut buf);
    hex::encode(buf)
}

pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Format Unix epoch seconds as UTC RFC3339 (`YYYY-MM-DDTHH:MM:SSZ`) without extra crate deps.
pub fn epoch_secs_to_iso(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3_600;
    let m = (rem % 3_600) / 60;
    let s = rem % 60;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

pub fn utc_now_iso() -> String {
    epoch_secs_to_iso(now_epoch_secs())
}

pub fn utc_today_date() -> String {
    let days = (now_epoch_secs() / 86_400) as i64;
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}")
}

/// Howard Hinnant's civil-from-days algorithm (exact proleptic Gregorian calendar).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parse either a numeric Unix-epoch string (`"1797960496"`) or an ISO-8601 UTC timestamp
/// (`"2026-12-28T16:11:02.123456+00:00"` / `"2026-12-28T16:11:02Z"`) into epoch seconds.
pub fn parse_timestamp_epoch_secs(raw: &str) -> u64 {
    let s = raw.trim();
    if s.is_empty() {
        return 0;
    }
    if let Ok(n) = s.parse::<u64>() {
        return n;
    }
    // Expected prefix: YYYY-MM-DDTHH:MM:SS
    if s.len() >= 19 && s.as_bytes()[4] == b'-' && s.as_bytes()[7] == b'-' {
        let y: i64 = s[0..4].parse().unwrap_or(0);
        let mo: u32 = s[5..7].parse().unwrap_or(0);
        let d: u32 = s[8..10].parse().unwrap_or(0);
        let h: u64 = s[11..13].parse().unwrap_or(0);
        let mi: u64 = s[14..16].parse().unwrap_or(0);
        let sec: u64 = s[17..19].parse().unwrap_or(0);
        if (1970..=9999).contains(&y) && (1..=12).contains(&mo) && (1..=31).contains(&d) {
            let days = days_from_civil(y, mo, d);
            if days >= 0 {
                return (days as u64) * 86_400 + h * 3_600 + mi * 60 + sec;
            }
        }
    }
    0
}

fn ensure_private_dir(path: &Path) -> io::Result<PathBuf> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Refusing symlink directory: {}", path.display()),
                ));
            }
            if !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("Expected directory: {}", path.display()),
                ));
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() && !parent.exists() {
                    fs::create_dir_all(parent)?;
                }
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                let mut b = fs::DirBuilder::new();
                b.mode(0o700);
                match b.create(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
            }
            #[cfg(not(unix))]
            {
                match fs::create_dir(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(err),
                }
            }
            let meta = fs::symlink_metadata(path)?;
            if meta.file_type().is_symlink() || !meta.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("Refusing symlink or non-directory: {}", path.display()),
                ));
            }
        }
        Err(e) => return Err(e),
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    fs::canonicalize(path)
}

pub fn verified_session_dir(data_dir: &Path, session_id: &str) -> io::Result<PathBuf> {
    let sid = validate_session_id(session_id)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let canon_data = ensure_private_dir(data_dir)?;
    let canon_sessions = ensure_private_dir(&canon_data.join("sessions"))?;
    let canon_sess = ensure_private_dir(&canon_sessions.join(sid))?;
    if canon_sess.parent() != Some(canon_sessions.as_path()) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("Session dir escapes sessions root: {}", canon_sess.display()),
        ));
    }
    Ok(canon_sess)
}

fn open_lock_file_private(path: &Path) -> io::Result<File> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("Refusing symlink lock file: {}", path.display()),
            ));
        }
    }
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(file)
}

#[cfg(unix)]
fn flock_fd(file: &File, operation: libc::c_int) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    loop {
        let rc = unsafe { libc::flock(file.as_raw_fd(), operation) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

/// Cross-process exclusive lock guarding atomic read-modify-write on `<data_dir>/state.json`.
pub struct StateFileLock {
    _file: File,
}

impl Drop for StateFileLock {
    fn drop(&mut self) {
        // Explicit LOCK_UN releases the lock on the open file description immediately even if
        // another thread briefly duplicated this fd via fork() before exec() closes O_CLOEXEC fds.
        #[cfg(unix)]
        let _ = flock_fd(&self._file, libc::LOCK_UN);
    }
}

impl StateFileLock {
    pub fn acquire(data_dir: &Path) -> io::Result<Self> {
        let canon = ensure_private_dir(data_dir)?;
        let lock_path = canon.join(".state.lock");
        let file = open_lock_file_private(&lock_path)?;
        #[cfg(unix)]
        flock_fd(&file, libc::LOCK_EX)?;
        Ok(Self { _file: file })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnLockInfo {
    pub pid: u32,
    pub client: String,
    pub acquired_at: String,
}

/// Cross-process non-blocking turn lock on `<data_dir>/sessions/<id>/.turn.lock`.
/// Released explicitly on drop (`LOCK_UN`) and automatically by the OS kernel if the owning process crashes.
pub struct SessionTurnLock {
    _file: File,
}

impl Drop for SessionTurnLock {
    fn drop(&mut self) {
        // Explicit LOCK_UN releases the lock on the open file description immediately even if
        // another thread briefly duplicated this fd via fork() before exec() closes O_CLOEXEC fds.
        #[cfg(unix)]
        let _ = flock_fd(&self._file, libc::LOCK_UN);
    }
}

impl SessionTurnLock {
    pub fn try_acquire(
        data_dir: &Path,
        session_id: &str,
        client: &str,
    ) -> Result<Self, TurnLockInfo> {
        let Ok(sess) = verified_session_dir(data_dir, session_id) else {
            return Err(TurnLockInfo {
                pid: 0,
                client: "unknown".into(),
                acquired_at: String::new(),
            });
        };
        let lock_path = sess.join(".turn.lock");
        let Ok(mut file) = open_lock_file_private(&lock_path) else {
            return Err(TurnLockInfo {
                pid: 0,
                client: "unknown".into(),
                acquired_at: String::new(),
            });
        };
        #[cfg(unix)]
        if let Err(err) = flock_fd(&file, libc::LOCK_EX | libc::LOCK_NB) {
            if err.kind() == io::ErrorKind::WouldBlock {
                let info = read_turn_lock_info(&lock_path).unwrap_or(TurnLockInfo {
                    pid: 0,
                    client: "another client".into(),
                    acquired_at: String::new(),
                });
                return Err(info);
            }
            return Err(TurnLockInfo {
                pid: 0,
                client: "unknown".into(),
                acquired_at: String::new(),
            });
        }
        let payload = json!({
            "pid": std::process::id(),
            "client": client,
            "acquired_at": utc_now_iso(),
        });
        let body = serde_json::to_vec(&payload).unwrap_or_default();
        let _ = file.set_len(0);
        let _ = file.seek(SeekFrom::Start(0));
        let _ = file.write_all(&body);
        let _ = file.sync_all();
        Ok(Self { _file: file })
    }
}

fn read_turn_lock_info(lock_path: &Path) -> Option<TurnLockInfo> {
    let raw = fs::read_to_string(lock_path).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    Some(TurnLockInfo {
        pid: val.get("pid").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
        client: val
            .get("client")
            .and_then(|v| v.as_str())
            .unwrap_or("another client")
            .to_string(),
        acquired_at: val
            .get("acquired_at")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

/// Non-blocking probe: returns `Some(TurnLockInfo)` if a live OS process currently holds the
/// turn lock on `session_id`, or `None` if free (including after a process crash).
pub fn inspect_session_turn_lock(data_dir: &Path, session_id: &str) -> Option<TurnLockInfo> {
    let sid = validate_session_id(session_id).ok()?;
    let lock_path = data_dir.join("sessions").join(sid).join(".turn.lock");
    if !lock_path.is_file() {
        return None;
    }
    if fs::symlink_metadata(&lock_path)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true)
    {
        return None;
    }
    let file = open_lock_file_private(&lock_path).ok()?;
    #[cfg(unix)]
    match flock_fd(&file, libc::LOCK_EX | libc::LOCK_NB) {
        Ok(()) => {
            // Release explicitly before closing so a concurrent fork() cannot hold the probe lock.
            let _ = flock_fd(&file, libc::LOCK_UN);
            None
        }
        Err(err) if err.kind() == io::ErrorKind::WouldBlock => Some(
            read_turn_lock_info(&lock_path).unwrap_or(TurnLockInfo {
                pid: 0,
                client: "another client".into(),
                acquired_at: String::new(),
            }),
        ),
        Err(_) => None,
    }
    #[cfg(not(unix))]
    {
        let _ = file;
        None
    }
}

/// Returns `Some(TurnLockInfo)` strictly when ANOTHER process (different PID) holds the turn lock.
pub fn inspect_external_turn_lock(data_dir: &Path, session_id: &str) -> Option<TurnLockInfo> {
    let info = inspect_session_turn_lock(data_dir, session_id)?;
    if info.pid != 0 && info.pid == std::process::id() {
        return None;
    }
    Some(info)
}

/// Cheap metadata stamp of a file (`mtime_nanos ^ (len * golden_ratio)`), 0 if missing.
pub fn file_stamp(path: &Path) -> u64 {
    let Ok(m) = fs::metadata(path) else { return 0 };
    let modified = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    modified ^ (m.len().wrapping_mul(0x9e3779b97f4a7c15))
}

fn read_json_file(path: &Path, default: Value) -> Value {
    if fs::symlink_metadata(path)
        .map(|m| m.file_type().is_symlink() || !m.is_file())
        .unwrap_or(true)
    {
        return default;
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(default)
}

fn write_json_atomic(path: &Path, val: &Value) -> Result<(), String> {
    let mut body = serde_json::to_string_pretty(val).map_err(|e| e.to_string())?;
    body.push('\n');
    write_private_file_atomic(path, body.as_bytes()).map_err(|e| e.to_string())
}

pub fn write_session_meta(
    session_dir: &Path,
    base_thinking_level: &str,
    source: &str,
    cwd: Option<&Path>,
) {
    let mut obj = match read_json_file(&session_dir.join("meta.json"), json!({})) {
        Value::Object(m) => m,
        _ => serde_json::Map::new(),
    };
    if !base_thinking_level.is_empty() {
        obj.insert(
            "base_thinking_level".into(),
            Value::String(base_thinking_level.to_string()),
        );
    }
    if !source.is_empty() {
        obj.insert("source".into(), Value::String(source.to_string()));
    }
    if let Some(p) = cwd {
        obj.insert("cwd".into(), Value::String(p.display().to_string()));
    }
    obj.insert("updated_at_ms".into(), json!(now_epoch_ms()));
    let _ = write_json_atomic(&session_dir.join("meta.json"), &Value::Object(obj));
}

pub fn read_session_meta(session_dir: &Path) -> Value {
    read_json_file(&session_dir.join("meta.json"), json!({}))
}

fn truncate_preview(raw: &str, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    let mut count = 0usize;
    for ch in raw.chars() {
        if count >= max_chars {
            out.push_str("\n…[truncated]");
            return (out, true);
        }
        out.push(ch);
        count += 1;
    }
    (out, false)
}

/// Deterministically convert a Gemini `contents` transcript array into Desktop/Mobile
/// `ui_history.json` entries so any CLI or legacy session renders cleanly in Desktop & Phone.
pub fn build_ui_history_from_contents(contents: &[Value], model: &str) -> Vec<Value> {
    let mut history: Vec<Value> = Vec::new();
    let ts = utc_now_iso();
    let mut turn_num: usize = 0;
    let mut i = 0;
    while i < contents.len() {
        let entry = &contents[i];
        let role = entry.get("role").and_then(|v| v.as_str()).unwrap_or("");
        let parts = entry
            .get("parts")
            .and_then(|v| v.as_array())
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        if role == "user" {
            let has_fn_resp = parts.iter().any(|p| p.get("functionResponse").is_some());
            if !has_fn_resp {
                let text: String = parts
                    .iter()
                    .filter_map(|p| p.get("text").and_then(|v| v.as_str()))
                    .collect::<Vec<_>>()
                    .join("\n");
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    history.push(json!({
                        "kind": "user",
                        "text": trimmed,
                        "ts": ts,
                        "source": "cli",
                    }));
                }
            }
            i += 1;
            continue;
        }

        if role == "model" {
            turn_num += 1;
            let mut text_parts: Vec<&str> = Vec::new();
            let mut thought_parts: Vec<&str> = Vec::new();
            let mut calls: Vec<&Value> = Vec::new();
            for p in parts {
                if p.get("thought").and_then(|v| v.as_bool()).unwrap_or(false) {
                    if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                        if !t.trim().is_empty() {
                            thought_parts.push(t);
                        }
                    }
                } else if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
                    if !t.trim().is_empty() {
                        text_parts.push(t);
                    }
                }
                if let Some(fc) = p.get("functionCall").filter(|v| v.is_object()) {
                    calls.push(fc);
                }
            }

            // Pair functionCalls with the immediately following user functionResponse entry if present.
            let mut tools: Vec<Value> = Vec::new();
            let mut next_idx = i + 1;
            let mut responses: Vec<&Value> = Vec::new();
            if let Some(next_entry) = contents.get(i + 1) {
                if next_entry.get("role").and_then(|v| v.as_str()) == Some("user") {
                    let next_parts = next_entry
                        .get("parts")
                        .and_then(|v| v.as_array())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let fn_resps: Vec<&Value> = next_parts
                        .iter()
                        .filter_map(|p| p.get("functionResponse").filter(|v| v.is_object()))
                        .collect();
                    if !fn_resps.is_empty() {
                        responses = fn_resps;
                        next_idx = i + 2;
                    }
                }
            }

            for (idx, fc) in calls.iter().enumerate() {
                let name = fc
                    .get("name")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("bash");
                let cmd = fc
                    .pointer("/args/command")
                    .or_else(|| fc.pointer("/args/path"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let summary = fc
                    .pointer("/args/summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim();
                let resp_obj = responses.get(idx).and_then(|r| r.get("response"));
                let exit_code = resp_obj
                    .and_then(|r| r.get("exit_code"))
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                let raw_out = resp_obj
                    .and_then(|r| r.get("output"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let (ui_out, truncated) = truncate_preview(raw_out, 8_000);
                tools.push(json!({
                    "kind": name,
                    "cmd": cmd,
                    "summary": if summary.is_empty() { cmd.lines().next().unwrap_or(name) } else { summary },
                    "exit": exit_code,
                    "duration": "",
                    "output": ui_out,
                    "truncated": truncated,
                }));
            }

            history.push(json!({
                "kind": "turn",
                "turn": turn_num,
                "model": model,
                "thinking_level": "",
                "thoughts": thought_parts.join("\n"),
                "text": text_parts.join("\n"),
                "tools": tools,
                "input_tokens": 0,
                "cached_tokens": 0,
                "cache_pct": 0.0,
                "output_tokens": 0,
                "cost_usd": 0.0,
                "meter": "",
                "ts": ts,
                "transcript_len": next_idx,
                "source": "cli",
            }));
            i = next_idx;
            continue;
        }
        i += 1;
    }
    history
}

/// Payload passed by CLI to persist a session into the unified store.
pub struct CliSessionSyncUpdate<'a> {
    pub id: &'a str,
    pub title: &'a str,
    pub cwd: &'a Path,
    pub branch: Option<&'a str>,
    pub model: &'a str,
    pub effort: &'a str,
    pub status: &'a str,
    pub spent_usd: f64,
    pub cost_delta_usd: f64,
    pub turns: usize,
    pub ctx_tokens: u64,
    pub cache_pct: u64,
    pub base_thinking_level: &'a str,
    pub turn_state: &'a Value,
    pub contents: &'a [Value],
    /// Newly recorded `ui_history` entries (`kind: "user"` / `kind: "turn"`) to append.
    pub append_ui_entries: &'a [Value],
    /// When `true` (e.g. after `/undo` or `/rewind`), rebuild `ui_history.json` from `contents`.
    pub reset_ui_history: bool,
}

fn canonical_path_string(p: &Path) -> String {
    fs::canonicalize(p)
        .unwrap_or_else(|_| p.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn ensure_state_shape(mut data: Value) -> Value {
    if !data.is_object() {
        data = json!({});
    }
    let obj = data.as_object_mut().unwrap();
    if !obj.get("projects").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("projects".into(), json!([]));
    }
    if !obj.get("threads").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("threads".into(), json!([]));
    }
    if !obj.get("timers").map(|v| v.is_array()).unwrap_or(false) {
        obj.insert("timers".into(), json!([]));
    }
    data
}

/// Persist a CLI session into the unified `<data_dir>/sessions/<id>/` + `<data_dir>/state.json`
/// store so Desktop and paired Mobile clients see it immediately and can continue it seamlessly.
pub fn persist_cli_session_unified(
    data_dir: &Path,
    update: &CliSessionSyncUpdate<'_>,
) -> Result<(), String> {
    let sid = validate_session_id(update.id)?;
    let sess_dir = verified_session_dir(data_dir, sid).map_err(|e| e.to_string())?;
    let canon_cwd = canonical_path_string(update.cwd);

    // 1. Write canonical transcript, rollback copy, turn_state, and meta.json
    let contents_val = Value::Array(update.contents.to_vec());
    write_json_atomic(&sess_dir.join("transcript.json"), &contents_val)?;
    write_json_atomic(&sess_dir.join("transcript.last_good.json"), &contents_val)?;
    if update.turn_state.is_object() {
        write_json_atomic(&sess_dir.join("turn_state.json"), update.turn_state)?;
    }
    write_session_meta(&sess_dir, update.base_thinking_level, "cli", Some(Path::new(&canon_cwd)));

    // 2. Update ui_history.json (preserve existing Desktop/CLI entries unless reset/empty)
    let history_path = sess_dir.join("ui_history.json");
    let mut ui_history = if update.reset_ui_history {
        build_ui_history_from_contents(update.contents, update.model)
    } else {
        match read_json_file(&history_path, Value::Null) {
            Value::Array(arr) if !arr.is_empty() => arr,
            _ => {
                if !update.append_ui_entries.is_empty() && update.contents.len() <= 3 {
                    Vec::new()
                } else {
                    build_ui_history_from_contents(update.contents, update.model)
                }
            }
        }
    };
    if !update.reset_ui_history && !update.append_ui_entries.is_empty() {
        // Avoid duplicating entries if we just rebuilt ui_history from contents.
        if !(ui_history.len() > 0 && read_json_file(&history_path, Value::Null).as_array().map(|a| a.is_empty()).unwrap_or(true)) {
            ui_history.extend(update.append_ui_entries.iter().cloned());
        }
    }
    write_json_atomic(&history_path, &Value::Array(ui_history))?;

    // 3. Upsert project + thread + daily_spend inside state.json under cross-process lock
    let _lock = StateFileLock::acquire(data_dir).map_err(|e| e.to_string())?;
    let state_path = data_dir.join("state.json");
    let mut st = ensure_state_shape(read_json_file(&state_path, json!({})));
    let now_iso = utc_now_iso();

    // Check if thread already exists (e.g. Desktop thread resumed in CLI, or existing CLI thread)
    let existing_pos = st["threads"]
        .as_array()
        .and_then(|arr| arr.iter().position(|t| t["id"].as_str() == Some(sid)));

    if let Some(pos) = existing_pos {
        let thr = &mut st["threads"].as_array_mut().unwrap()[pos];
        if !update.title.trim().is_empty() {
            thr["title"] = Value::String(update.title.to_string());
        }
        if !update.model.is_empty() {
            thr["model"] = Value::String(update.model.to_string());
        }
        if !update.effort.is_empty() {
            thr["effort"] = Value::String(update.effort.to_string());
        }
        if let Some(br) = update.branch.filter(|b| !b.is_empty()) {
            if thr.get("workspace_mode").and_then(|v| v.as_str()) != Some("worktree") {
                thr["branch"] = Value::String(br.to_string());
            }
        }
        thr["status"] = Value::String(update.status.to_string());
        thr["turns"] = json!(update.turns);
        thr["cost_usd"] = json!(update.spent_usd);
        if update.ctx_tokens > 0 {
            thr["ctx_tokens"] = json!(update.ctx_tokens);
            thr["cache_pct"] = json!(update.cache_pct as f64);
            if thr.get("turn1_tokens").and_then(|v| v.as_u64()).unwrap_or(0) == 0 {
                thr["turn1_tokens"] = json!(update.ctx_tokens);
            }
        }
        thr["updated_at"] = Value::String(now_iso.clone());
    } else {
        // Ensure a matching project exists for `canon_cwd`
        let (project_id, project_name) = {
            let projects = st["projects"].as_array_mut().unwrap();
            if let Some(existing) = projects.iter().find(|p| {
                p.get("path")
                    .and_then(|v| v.as_str())
                    .map(|ps| canonical_path_string(Path::new(ps)) == canon_cwd)
                    .unwrap_or(false)
            }) {
                (
                    existing["id"].as_str().unwrap_or("").to_string(),
                    existing["name"].as_str().unwrap_or("workspace").to_string(),
                )
            } else {
                let pname = Path::new(&canon_cwd)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("workspace")
                    .to_string();
                let pid = format!("proj-{}", random_hex(4));
                projects.push(json!({
                    "id": pid,
                    "name": pname,
                    "path": canon_cwd,
                    "readonly_folders": [],
                    "created_at": now_iso,
                    "last_model": update.model,
                    "last_effort": update.effort,
                    "last_workspace_mode": "local",
                }));
                (pid, pname)
            }
        };

        let clean_title = if update.title.trim().is_empty() {
            "CLI Session"
        } else {
            update.title.trim()
        };
        let new_thread = json!({
            "id": sid,
            "project_id": project_id,
            "project_name": project_name,
            "repo_path": canon_cwd,
            "workspace_path": canon_cwd,
            "workspace_mode": "local",
            "branch": update.branch.unwrap_or(""),
            "base_sha": "",
            "title": clean_title,
            "model": update.model,
            "effort": update.effort,
            "status": update.status,
            "turns": update.turns,
            "cost_usd": update.spent_usd,
            "ctx_tokens": update.ctx_tokens,
            "cache_pct": update.cache_pct as f64,
            "turn1_tokens": update.ctx_tokens,
            "skills_loaded": [],
            "extra_folders": [],
            "pinned": false,
            "archived": false,
            "pr_url": "",
            "source": "cli",
            "created_at": now_iso,
            "updated_at": now_iso,
        });
        st["threads"].as_array_mut().unwrap().insert(0, new_thread);
    }

    if update.cost_delta_usd > 0.0 && update.cost_delta_usd.is_finite() {
        let today = utc_today_date();
        let prev = if st["daily_spend"]["date"].as_str() == Some(today.as_str()) {
            st["daily_spend"]["usd"].as_f64().unwrap_or(0.0)
        } else {
            0.0
        };
        st["daily_spend"] = json!({ "date": today, "usd": prev + update.cost_delta_usd });
    }

    write_json_atomic(&state_path, &st)
}

/// Update only a thread's status in `state.json` (used when CLI starts/aborts a turn).
pub fn update_session_status_in_state(data_dir: &Path, session_id: &str, status: &str) {
    let Ok(sid) = validate_session_id(session_id) else {
        return;
    };
    let Ok(_lock) = StateFileLock::acquire(data_dir) else {
        return;
    };
    let state_path = data_dir.join("state.json");
    if !state_path.is_file() {
        return;
    }
    let mut st = ensure_state_shape(read_json_file(&state_path, json!({})));
    let mut changed = false;
    if let Some(arr) = st["threads"].as_array_mut() {
        if let Some(thr) = arr.iter_mut().find(|t| t["id"].as_str() == Some(sid)) {
            thr["status"] = Value::String(status.to_string());
            thr["updated_at"] = Value::String(utc_now_iso());
            changed = true;
        }
    }
    if changed {
        let _ = write_json_atomic(&state_path, &st);
    }
}

/// Load a single canonical session record (from `state.json` + `sessions/<id>/`, with legacy fallback).
pub fn load_unified_session_by_id(data_dir: &Path, session_id: &str) -> Option<Value> {
    let sid = validate_session_id(session_id).ok()?;
    let state_path = data_dir.join("state.json");
    let st = ensure_state_shape(read_json_file(&state_path, json!({})));
    if let Some(thr) = st["threads"]
        .as_array()
        .and_then(|arr| arr.iter().find(|t| t["id"].as_str() == Some(sid)))
    {
        if let Some(rec) = hydrate_thread_for_cli(data_dir, thr) {
            return Some(rec);
        }
    }
    // Legacy fallback: `<data_dir>/cli-sessions/<id>.json`
    let legacy_path = data_dir.join("cli-sessions").join(format!("{sid}.json"));
    if legacy_path.is_file() {
        let mut val = read_json_file(&legacy_path, Value::Null);
        if val.is_object() && val.get("id").and_then(|v| v.as_str()) == Some(sid) {
            enrich_legacy_record(&mut val);
            return Some(val);
        }
    }
    None
}

fn hydrate_thread_for_cli(data_dir: &Path, thr: &Value) -> Option<Value> {
    let sid = thr.get("id").and_then(|v| v.as_str())?;
    validate_session_id(sid).ok()?;
    let sess_dir = data_dir.join("sessions").join(sid);
    let transcript_path = sess_dir.join("transcript.json");
    let contents = match read_json_file(&transcript_path, Value::Null) {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    };
    let turn_state = match read_json_file(&sess_dir.join("turn_state.json"), json!({})) {
        Value::Object(m) => Value::Object(m),
        _ => json!({}),
    };
    let meta = read_session_meta(&sess_dir);
    let base_thinking = meta
        .get("base_thinking_level")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let workspace_path = thr
        .get("workspace_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .or_else(|| thr.get("repo_path").and_then(|v| v.as_str()))
        .unwrap_or("");
    let repo_path = thr
        .get("repo_path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(workspace_path);
    let workspace_mode = thr
        .get("workspace_mode")
        .and_then(|v| v.as_str())
        .unwrap_or("local");
    let source = thr
        .get("source")
        .and_then(|v| v.as_str())
        .unwrap_or_else(|| if sid.starts_with("cli-") { "cli" } else { "desktop" });
    let updated_raw = thr
        .get("updated_at")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let updated_epoch = parse_timestamp_epoch_secs(updated_raw);
    let transcript_stamp = file_stamp(&transcript_path);

    Some(json!({
        "id": sid,
        "cwd": workspace_path,
        "repo_path": repo_path,
        "workspace_mode": workspace_mode,
        "branch": thr.get("branch").and_then(|v| v.as_str()).unwrap_or(""),
        "source": source,
        "model": thr.get("model").and_then(|v| v.as_str()).unwrap_or(""),
        "effort": thr.get("effort").and_then(|v| v.as_str()).unwrap_or("auto"),
        "title": thr.get("title").and_then(|v| v.as_str()).unwrap_or("Untitled"),
        "status": thr.get("status").and_then(|v| v.as_str()).unwrap_or("idle"),
        "updated_at": updated_raw,
        "updated_at_epoch": updated_epoch,
        "transcript_stamp": transcript_stamp,
        "spent_usd": thr.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0),
        "turns": thr.get("turns").and_then(|v| v.as_u64()).unwrap_or(0),
        "ctx_tokens": thr.get("ctx_tokens").and_then(|v| v.as_u64()).unwrap_or(0),
        "cache_pct": thr.get("cache_pct").and_then(|v| v.as_f64()).unwrap_or(0.0),
        "base_thinking_level": base_thinking,
        "turn_state": turn_state,
        "contents": contents,
    }))
}

fn enrich_legacy_record(val: &mut Value) {
    let cwd = val.get("cwd").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let updated_raw = val.get("updated_at").and_then(|v| v.as_str()).unwrap_or("").to_string();
    let epoch = parse_timestamp_epoch_secs(&updated_raw);
    if let Some(obj) = val.as_object_mut() {
        obj.entry("repo_path").or_insert_with(|| Value::String(cwd));
        obj.entry("workspace_mode").or_insert_with(|| Value::String("local".into()));
        obj.entry("branch").or_insert_with(|| Value::String(String::new()));
        obj.entry("source").or_insert_with(|| Value::String("cli".into()));
        obj.entry("status").or_insert_with(|| Value::String("idle".into()));
        obj.insert("updated_at_epoch".into(), json!(epoch));
    }
}

/// List unified sessions (Desktop threads + CLI sessions + legacy `cli-sessions/*.json`),
/// deduplicated by ID and sorted newest-first.
pub fn list_unified_sessions(data_dir: &Path, limit: usize) -> Vec<Value> {
    let mut out: Vec<(u64, Value)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Canonical threads from state.json + sessions/<id>/
    let state_path = data_dir.join("state.json");
    if state_path.is_file() {
        let st = ensure_state_shape(read_json_file(&state_path, json!({})));
        if let Some(threads) = st["threads"].as_array() {
            for thr in threads {
                if thr.get("archived").and_then(|v| v.as_bool()).unwrap_or(false) {
                    continue;
                }
                let Some(rec) = hydrate_thread_for_cli(data_dir, thr) else {
                    continue;
                };
                // Skip empty freshly-created desktop placeholder threads with 0 turns and empty contents
                let turns = rec.get("turns").and_then(|v| v.as_u64()).unwrap_or(0);
                let has_contents = rec
                    .get("contents")
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
                if turns == 0 && !has_contents {
                    continue;
                }
                let sid = rec["id"].as_str().unwrap_or("").to_string();
                let epoch = rec["updated_at_epoch"].as_u64().unwrap_or(0);
                if seen.insert(sid) {
                    out.push((epoch, rec));
                }
            }
        }
    }

    // 2. Legacy cli-sessions/*.json fallback (never lose existing CLI sessions)
    let legacy_dir = data_dir.join("cli-sessions");
    if let Ok(entries) = fs::read_dir(&legacy_dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let mut val = read_json_file(&path, Value::Null);
            let Some(sid) = val
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|id| validate_session_id(id).is_ok())
                .map(String::from)
            else {
                continue;
            };
            if !seen.insert(sid) {
                continue;
            }
            enrich_legacy_record(&mut val);
            let file_mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let epoch = val["updated_at_epoch"].as_u64().unwrap_or(0).max(file_mtime);
            val["updated_at_epoch"] = json!(epoch);
            out.push((epoch, val));
        }
    }

    out.sort_by(|a, b| b.0.cmp(&a.0));
    out.into_iter().take(limit).map(|(_, v)| v).collect()
}

/// Find the newest unified session whose `cwd` (`workspace_path`) OR `repo_path` matches `folder`.
/// Matches both direct CLI workspaces and Desktop managed worktrees created from `folder`.
pub fn find_latest_session_for_workspace(data_dir: &Path, folder: &Path) -> Option<Value> {
    let target = canonical_path_string(folder);
    list_unified_sessions(data_dir, 200).into_iter().find(|s| {
        for field in ["cwd", "repo_path"] {
            if let Some(raw) = s.get(field).and_then(|v| v.as_str()) {
                let p = Path::new(raw);
                if p.is_absolute() && canonical_path_string(p) == target {
                    return true;
                }
            }
        }
        false
    })
}

/// Resolve the best working directory on disk when resuming a synced session in CLI:
/// uses the session's `cwd` (e.g. Desktop managed worktree) if it still exists on disk,
/// else falls back to `repo_path` if it exists, else `fallback_cwd`.
pub fn resolve_resume_workspace(rec: &Value, fallback_cwd: &Path) -> (PathBuf, bool) {
    let is_worktree = rec.get("workspace_mode").and_then(|v| v.as_str()) == Some("worktree");
    if let Some(ws) = rec.get("cwd").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(ws);
        if p.is_dir() {
            return (p, is_worktree);
        }
    }
    if let Some(rp) = rec.get("repo_path").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(rp);
        if p.is_dir() {
            return (p, false);
        }
    }
    (fallback_cwd.to_path_buf(), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = env::temp_dir().join(format!("ofch-sess-test-{tag}-{}", random_hex(4)));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn epoch_iso_round_trip() {
        let ts = 1_798_467_200u64; // 2026-12-28T14:13:20Z
        let iso = epoch_secs_to_iso(ts);
        assert!(iso.starts_with("2026-12-28T"));
        assert_eq!(parse_timestamp_epoch_secs(&iso), ts);
        assert_eq!(parse_timestamp_epoch_secs("1797960496"), 1_797_960_496);
    }

    #[test]
    fn cli_persist_creates_desktop_compatible_project_thread_and_history() {
        let data = temp_dir("cli2desk");
        let ws = temp_dir("ws");

        let contents = vec![
            json!({ "role": "user", "parts": [{ "text": "Fix bug in parser" }] }),
            json!({
                "role": "model",
                "parts": [
                    { "text": "Checking parser.rs" },
                    { "functionCall": { "name": "bash", "args": { "command": "cat parser.rs", "summary": "Read parser.rs" } } }
                ]
            }),
            json!({
                "role": "user",
                "parts": [
                    { "functionResponse": { "name": "bash", "response": { "exit_code": 0, "output": "fn parse() {}" } } }
                ]
            }),
            json!({ "role": "model", "parts": [{ "text": "Fixed the parser bug." }] }),
        ];

        let upd = CliSessionSyncUpdate {
            id: "cli-test-sync-1",
            title: "Fix bug in parser",
            cwd: &ws,
            branch: Some("main"),
            model: "gemini-4-neon",
            effort: "auto",
            status: "idle",
            spent_usd: 0.042,
            cost_delta_usd: 0.042,
            turns: 2,
            ctx_tokens: 4500,
            cache_pct: 75,
            base_thinking_level: "low",
            turn_state: &json!({ "v": 1, "s": "opaque" }),
            contents: &contents,
            append_ui_entries: &[],
            reset_ui_history: false,
        };
        persist_cli_session_unified(&data, &upd).unwrap();

        // Verify state.json has matching project + thread + daily_spend
        let st = read_json_file(&data.join("state.json"), json!({}));
        assert_eq!(st["projects"].as_array().unwrap().len(), 1);
        assert_eq!(st["threads"].as_array().unwrap().len(), 1);
        let thr = &st["threads"][0];
        assert_eq!(thr["id"], "cli-test-sync-1");
        assert_eq!(thr["source"], "cli");
        assert_eq!(thr["branch"], "main");
        assert_eq!(thr["turns"], 2);
        assert!((st["daily_spend"]["usd"].as_f64().unwrap() - 0.042).abs() < 1e-6);

        // Verify canonical session files
        let sess_dir = data.join("sessions").join("cli-test-sync-1");
        let saved_transcript = read_json_file(&sess_dir.join("transcript.json"), json!([]));
        assert_eq!(saved_transcript.as_array().unwrap().len(), 4);
        let saved_turn_state = read_json_file(&sess_dir.join("turn_state.json"), json!({}));
        assert_eq!(saved_turn_state["s"], "opaque");
        let ui_hist = read_json_file(&sess_dir.join("ui_history.json"), json!([]));
        let arr = ui_hist.as_array().unwrap();
        assert_eq!(arr.len(), 3); // 1 user + 2 model turns
        assert_eq!(arr[0]["kind"], "user");
        assert_eq!(arr[1]["kind"], "turn");
        assert_eq!(arr[1]["tools"][0]["cmd"], "cat parser.rs");
        assert_eq!(arr[2]["text"], "Fixed the parser bug.");

        // Verify find_latest_session_for_workspace finds it
        let found = find_latest_session_for_workspace(&data, &ws).unwrap();
        assert_eq!(found["id"], "cli-test-sync-1");
        assert_eq!(found["base_thinking_level"], "low");

        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&ws);
    }

    #[test]
    fn desktop_worktree_thread_resumed_in_cli_preserves_metadata_and_matches_repo_path() {
        let data = temp_dir("desk2cli");
        let repo = temp_dir("repo");
        let worktree = temp_dir("wt");
        let canon_repo = canonical_path_string(&repo);
        let canon_wt = canonical_path_string(&worktree);

        // Seed Desktop-created thread in state.json + sessions/thr-abc/
        let sess_dir = verified_session_dir(&data, "thr-abc").unwrap();
        write_json_atomic(
            &sess_dir.join("transcript.json"),
            &json!([
                { "role": "user", "parts": [{ "text": "Build feature X" }] },
                { "role": "model", "parts": [{ "text": "Done in Desktop." }] }
            ]),
        )
        .unwrap();
        write_json_atomic(&sess_dir.join("turn_state.json"), &json!({ "v": 1, "s": "desk" })).unwrap();
        write_json_atomic(
            &sess_dir.join("ui_history.json"),
            &json!([
                { "kind": "user", "text": "Build feature X", "ts": "2026-12-28T10:00:00Z" },
                { "kind": "turn", "turn": 1, "text": "Done in Desktop.", "tools": [], "ts": "2026-12-28T10:00:05Z" }
            ]),
        )
        .unwrap();
        write_json_atomic(
            &data.join("state.json"),
            &json!({
                "projects": [{
                    "id": "proj-1",
                    "name": "repo",
                    "path": canon_repo,
                    "readonly_folders": []
                }],
                "threads": [{
                    "id": "thr-abc",
                    "project_id": "proj-1",
                    "project_name": "repo",
                    "repo_path": canon_repo,
                    "workspace_path": canon_wt,
                    "workspace_mode": "worktree",
                    "branch": "ofch/thr-abc",
                    "base_sha": "deadbeef",
                    "title": "Build feature X",
                    "model": "gemini-4-neon",
                    "effort": "auto",
                    "status": "idle",
                    "turns": 1,
                    "cost_usd": 0.10,
                    "pinned": true,
                    "archived": false,
                    "updated_at": "2026-12-28T10:00:05Z"
                }],
                "timers": []
            }),
        )
        .unwrap();

        // CLI running from the main repo folder finds the Desktop worktree thread!
        let found = find_latest_session_for_workspace(&data, &repo).unwrap();
        assert_eq!(found["id"], "thr-abc");
        assert_eq!(found["source"], "desktop");
        let (resolved_ws, is_wt) = resolve_resume_workspace(&found, &repo);
        assert!(is_wt);
        assert_eq!(canonical_path_string(&resolved_ws), canon_wt);

        // Now CLI appends a follow-up turn and persists
        let mut contents = found["contents"].as_array().unwrap().clone();
        contents.push(json!({ "role": "user", "parts": [{ "text": "Add tests from CLI" }] }));
        contents.push(json!({ "role": "model", "parts": [{ "text": "Added tests." }] }));
        let append_ui = vec![
            json!({ "kind": "user", "text": "Add tests from CLI", "ts": utc_now_iso(), "source": "cli" }),
            json!({ "kind": "turn", "turn": 2, "text": "Added tests.", "tools": [], "ts": utc_now_iso(), "source": "cli" }),
        ];
        persist_cli_session_unified(
            &data,
            &CliSessionSyncUpdate {
                id: "thr-abc",
                title: "Build feature X",
                cwd: &resolved_ws,
                branch: Some("ofch/thr-abc"),
                model: "gemini-4-neon",
                effort: "auto",
                status: "idle",
                spent_usd: 0.15,
                cost_delta_usd: 0.05,
                turns: 2,
                ctx_tokens: 6000,
                cache_pct: 80,
                base_thinking_level: "low",
                turn_state: &json!({ "v": 1, "s": "cli-next" }),
                contents: &contents,
                append_ui_entries: &append_ui,
                reset_ui_history: false,
            },
        )
        .unwrap();

        // Desktop metadata (pinned, worktree, branch, base_sha) must be intact and ui_history appended!
        let st = read_json_file(&data.join("state.json"), json!({}));
        assert_eq!(st["projects"].as_array().unwrap().len(), 1);
        let thr = &st["threads"][0];
        assert_eq!(thr["pinned"], true);
        assert_eq!(thr["workspace_mode"], "worktree");
        assert_eq!(thr["branch"], "ofch/thr-abc");
        assert_eq!(thr["base_sha"], "deadbeef");
        assert_eq!(thr["turns"], 2);
        let ui_hist = read_json_file(&sess_dir.join("ui_history.json"), json!([]));
        assert_eq!(ui_hist.as_array().unwrap().len(), 4);

        let _ = fs::remove_dir_all(&data);
        let _ = fs::remove_dir_all(&repo);
        let _ = fs::remove_dir_all(&worktree);
    }

    #[test]
    fn turn_lock_blocks_second_holder_and_releases_on_drop() {
        let data = temp_dir("lock");
        let lock1 = SessionTurnLock::try_acquire(&data, "thr-lock-1", "cli").unwrap();
        // Second acquire must fail with active lock info
        let err = SessionTurnLock::try_acquire(&data, "thr-lock-1", "desktop")
            .err()
            .expect("second lock must fail while first is held");
        assert_eq!(err.client, "cli");
        assert_eq!(err.pid, std::process::id());
        assert!(inspect_session_turn_lock(&data, "thr-lock-1").is_some());

        drop(lock1);
        assert!(inspect_session_turn_lock(&data, "thr-lock-1").is_none());
        let lock2 = SessionTurnLock::try_acquire(&data, "thr-lock-1", "desktop").unwrap();
        drop(lock2);
        let _ = fs::remove_dir_all(&data);
    }

    #[cfg(unix)]
    #[test]
    fn turn_lock_releases_immediately_during_concurrent_forks() {
        use std::os::unix::process::CommandExt;
        use std::process::Command;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let data = temp_dir("lock-fork");
        let stop = Arc::new(AtomicBool::new(false));
        let mut spawners = Vec::new();
        for _ in 0..2 {
            let s = stop.clone();
            spawners.push(std::thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    let mut cmd = Command::new("/bin/sh");
                    cmd.args(["-c", ":"]);
                    // SAFETY: no-op closure forces Rust's fork+exec path instead of posix_spawn,
                    // reproducing the brief window where a child inherits O_CLOEXEC fds before exec.
                    unsafe {
                        cmd.pre_exec(|| Ok(()));
                    }
                    let _ = cmd.status();
                }
            }));
        }

        for i in 0..200 {
            let lock = SessionTurnLock::try_acquire(&data, "thr-fork-race", "desktop")
                .unwrap_or_else(|e| panic!("iteration {i} falsely locked by {e:?}"));
            std::thread::sleep(std::time::Duration::from_micros(100));
            drop(lock);
        }

        stop.store(true, Ordering::Relaxed);
        for h in spawners {
            let _ = h.join();
        }
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn legacy_cli_sessions_merge_and_dedupe_with_canonical() {
        let data = temp_dir("legacy");
        let legacy_dir = data.join("cli-sessions");
        fs::create_dir_all(&legacy_dir).unwrap();
        write_json_atomic(
            &legacy_dir.join("cli-old-1.json"),
            &json!({
                "id": "cli-old-1",
                "cwd": "/tmp/legacy-ws",
                "model": "gemini-4-neon",
                "effort": "auto",
                "title": "Legacy CLI session",
                "updated_at": "1700000000",
                "spent_usd": 0.01,
                "turns": 1,
                "base_thinking_level": "low",
                "turn_state": {},
                "contents": [{ "role": "user", "parts": [{ "text": "hello" }] }]
            }),
        )
        .unwrap();

        let listed = list_unified_sessions(&data, 10);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0]["id"], "cli-old-1");
        assert_eq!(listed[0]["source"], "cli");
        let _ = fs::remove_dir_all(&data);
    }
}
