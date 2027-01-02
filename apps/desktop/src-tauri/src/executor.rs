//! Thin Local Executor for One AI Harness.
//!
//! Responsibilities strictly limited to local tool execution & transcript persistence:
//! - `exec_bash_scrubbed`: scrubbed env, process-group isolation (`setsid` + `killpg`), 12K truncation
//! - `read_image_sandboxed`: workspace/session jail + magic-byte MIME sniff
//! - Transcript inspection, pruning & rollback
//! - Thin turn loop delegating ALL prompt assembly, cost optimization, and safety gates
//!   to One AI Cloud (`POST /api/v1/agent/step`).

use crate::artifacts::{artifacts_dir_for, sync_artifacts};
use crate::git_ops::{format_git_freshness_note, get_git_freshness};
use crate::security::{build_trust_seatbelt_profile, redact_secrets};
use crate::skills::discover_skills;
use crate::store::{
    atomic_write_bytes_inside, atomic_write_json_inside, ensure_private_dir_no_symlink,
    ensure_session_subdir, get_real_home_dir, open_inside, random_hex, safe_read_bytes_inside,
    safe_read_json_inside, safe_read_string_inside, safe_remove_file_inside, utc_now_iso,
    validate_thread_id,
};
use crate::transport::CloudClient;
use base64::Engine;
use ofch_core::mcp_host::LongAnswers;
use ofch_core::images::{read_image, sniff_image_mime, MAX_IMAGE_BYTES};
use ofch_core::sandbox::{detect_sandbox_credential_denial, sandboxed_argv, SANDBOX_EXEC};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_OUTPUT_MAX_CHARS: usize = 128_000;
const UI_OUTPUT_MAX_CHARS: usize = 12_000;
const SPILL_OUTPUT_THRESHOLD_CHARS: usize = 16_000;
/// Deploys and migrations can take long, and Stop can end them.
pub const HOST_COMMAND_MAX_SECS: u64 = 3600;
const MAX_UPLOAD_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_UPLOAD_FILE_BYTES: usize = 50 * 1024 * 1024;

pub struct RunControl {
    pub abort_flag: Arc<AtomicBool>,
    trust_flag: AtomicBool,
    inner: Mutex<RunControlInner>,
}

struct RunControlInner {
    active_model: String,
    active_effort: String,
    steer_queue: Vec<String>,
    after_stop: Vec<String>,
    approved: Vec<String>,
    theme_token: Option<String>,
}

impl RunControl {
    pub fn new(model: String, effort: String) -> Self {
        Self {
            abort_flag: Arc::new(AtomicBool::new(false)),
            trust_flag: AtomicBool::new(false),
            inner: Mutex::new(RunControlInner {
                active_model: model,
                active_effort: effort,
                steer_queue: Vec::new(),
                after_stop: Vec::new(),
                approved: Vec::new(),
                theme_token: None,
            }),
        }
    }

    pub fn set_theme_token(&self, token: String) {
        self.inner.lock().unwrap().theme_token = Some(token);
    }

    pub fn theme_token(&self) -> Option<String> {
        self.inner.lock().unwrap().theme_token.clone()
    }

    pub fn trust_mode(&self) -> bool {
        self.trust_flag.load(Ordering::Relaxed)
    }

    pub fn set_trust_mode(&self, enabled: bool) {
        self.trust_flag.store(enabled, Ordering::Relaxed);
    }

    pub fn model(&self) -> String {
        self.inner.lock().unwrap().active_model.clone()
    }

    pub fn effort(&self) -> String {
        self.inner.lock().unwrap().active_effort.clone()
    }

    pub fn set_model(&self, m: String) {
        self.inner.lock().unwrap().active_model = m;
    }

    pub fn set_effort(&self, e: String) {
        self.inner.lock().unwrap().active_effort = e;
    }

    pub fn push_steer(&self, text: String) {
        let t = text.trim().to_string();
        if !t.is_empty() {
            self.inner.lock().unwrap().steer_queue.push(t);
        }
    }

    pub fn pop_steers(&self) -> Vec<String> {
        let mut g = self.inner.lock().unwrap();
        std::mem::take(&mut g.steer_queue)
    }

    /// A message that came after Stop, while this run was still ending. It starts the next run.
    pub fn push_after_stop(&self, text: String) {
        self.inner.lock().unwrap().after_stop.push(text);
    }

    pub fn pop_after_stop(&self) -> Vec<String> {
        std::mem::take(&mut self.inner.lock().unwrap().after_stop)
    }

    /// A command that the user approved while this run was active, and that runs next to it.
    pub fn approved_started(&self, command: String) {
        self.inner.lock().unwrap().approved.push(command);
    }

    pub fn approved_ended(&self) {
        self.inner.lock().unwrap().approved.pop();
    }

    pub fn approved_command(&self) -> Option<String> {
        self.inner.lock().unwrap().approved.last().cloned()
    }
}

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn normalize_contents(contents: Vec<Value>) -> Vec<Value> {
    let mut cleaned = Vec::with_capacity(contents.len());
    for item in contents {
        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("").trim();
        let Some(arr) = item.get("parts").and_then(|v| v.as_array()) else {
            continue;
        };
        let valid_parts: Vec<Value> = arr
            .iter()
            .filter(|p| p.as_object().map(|o| !o.is_empty()).unwrap_or(false))
            .cloned()
            .collect();
        if valid_parts.is_empty() {
            continue;
        }
        if role == "user" {
            let has_fr = valid_parts.iter().any(|p| p.get("functionResponse").is_some());
            if has_fr {
                let fr_parts: Vec<Value> = valid_parts
                    .iter()
                    .filter(|p| p.get("functionResponse").is_some())
                    .cloned()
                    .collect();
                let other_parts: Vec<Value> = valid_parts
                    .iter()
                    .filter(|p| p.get("functionResponse").is_none())
                    .cloned()
                    .collect();
                if !fr_parts.is_empty() {
                    cleaned.push(json!({ "role": "user", "parts": fr_parts }));
                }
                if !other_parts.is_empty() {
                    cleaned.push(json!({ "role": "user", "parts": other_parts }));
                }
                continue;
            }
        }
        cleaned.push(json!({ "role": if role.is_empty() { "user" } else { role }, "parts": valid_parts }));
    }

    // Every call of the model needs one answer directly after it. Fill in the ones that are missing
    let mut out: Vec<Value> = Vec::with_capacity(cleaned.len());
    let mut rest = cleaned.into_iter().peekable();
    while let Some(cur) = rest.next() {
        let calls: Vec<String> = match cur["role"].as_str() {
            Some("model") => function_calls(&cur).iter().map(|c| tool_name(c).to_string()).collect(),
            _ => Vec::new(),
        };
        out.push(cur);
        if calls.is_empty() {
            continue;
        }
        let is_answer = |c: &Value| c["role"] == "user" && c["parts"][0].get("functionResponse").is_some();
        let mut answers = match rest.next_if(is_answer) {
            Some(c) => c["parts"].as_array().cloned().unwrap_or_default(),
            None => Vec::new(),
        };
        if answers.len() != calls.len() {
            answers = calls
                .iter()
                .map(|name| match answers.iter().position(|a| tool_name(&a["functionResponse"]) == name) {
                    Some(i) => answers.remove(i),
                    None => function_response(name, 130, "[Previous tool call was interrupted before completing]"),
                })
                .collect();
        }
        out.push(json!({ "role": "user", "parts": answers }));
    }
    out
}

fn tool_name(call: &Value) -> &str {
    call.get("name").and_then(|v| v.as_str()).unwrap_or("bash")
}

fn function_calls(content: &Value) -> Vec<&Value> {
    let parts = content.get("parts").and_then(|v| v.as_array());
    parts.into_iter().flatten().filter_map(|p| p.get("functionCall")).collect()
}

fn function_response(name: &str, exit_code: i32, output: &str) -> Value {
    json!({ "functionResponse": { "name": name, "response": { "exit_code": exit_code, "output": output } } })
}

/// One answer for every call in `model_content`, in the same order, because providers refuse anything else.
/// `answers[i]` belongs to `ran[i]`. A call that is not in `ran` was blocked, and `notice` says why.
fn answer_every_call(model_content: &Value, ran: &[Value], answers: Vec<Value>, notice: &str) -> Vec<Value> {
    let args = |c: &Value| c.get("args").filter(|a| !a.is_null()).cloned().unwrap_or_else(|| json!({}));
    let calls = function_calls(model_content);
    let mut left: Vec<(&Value, Value)> = ran.iter().zip(answers).collect();
    let mut found: Vec<Option<Value>> = vec![None; calls.len()];
    // Two calls of the same tool differ only in their arguments, so these decide first
    for with_args in [true, false] {
        for (slot, call) in found.iter_mut().zip(&calls).filter(|(slot, _)| slot.is_none()) {
            let same = |c: &Value| tool_name(c) == tool_name(call) && (!with_args || args(c) == args(call));
            *slot = left.iter().position(|(c, _)| same(c)).map(|i| left.remove(i).1);
        }
    }
    let blocked = match notice {
        "" => "[Not run]".to_string(),
        why => format!("[Not run: blocked by a safety policy. {why}]"),
    };
    let answered = found.into_iter().zip(calls);
    answered.map(|(a, c)| a.unwrap_or_else(|| function_response(tool_name(c), 126, &blocked))).collect()
}

fn validate_transcript_json(raw: &[u8]) -> Option<Vec<Value>> {
    let parsed: Value = serde_json::from_slice(raw).ok()?;
    let arr = parsed.as_array()?;
    if arr.is_empty() {
        return None;
    }
    for item in arr {
        let role = item.get("role").and_then(|v| v.as_str())?;
        if role != "user" && role != "model" {
            return None;
        }
        let parts = item.get("parts").and_then(|v| v.as_array())?;
        if parts.is_empty() {
            return None;
        }
    }
    Some(arr.clone())
}

fn write_transcript_atomic(session_dir: &Path, path: &Path, contents: &[Value]) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(contents).unwrap_or_else(|_| b"[]".to_vec());
    bytes.push(b'\n');
    let _ = atomic_write_bytes_inside(session_dir, path, &bytes);
    bytes
}

fn ext_for_image_mime(mime: &str) -> &'static str {
    match mime {
        "image/jpeg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    }
}

fn sanitize_upload_stem(raw_name: &str) -> String {
    let stem = Path::new(raw_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let cleaned: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | '-') { c } else { '-' })
        .take(40)
        .collect();
    let trimmed = cleaned.trim_matches('-');
    if trimmed.is_empty() { "image".into() } else { trimmed.into() }
}

fn infer_attachment_mime(name: &str, raw: &[u8]) -> &'static str {
    if let Some(m) = sniff_image_mime(raw) {
        return m;
    }
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "csv" => "text/csv",
        "tsv" => "text/tab-separated-values",
        "json" | "jsonl" => "application/json",
        "md" | "markdown" => "text/markdown",
        "html" | "htm" => "text/html",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "yaml" | "yml" => "text/yaml",
        "zip" => "application/zip",
        "gz" | "tgz" => "application/gzip",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "txt" | "log" | "py" | "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "go"
        | "java" | "kt" | "swift" | "dart" | "c" | "cc" | "cpp" | "h" | "hpp" | "rb" | "php"
        | "sh" | "zsh" | "bash" | "sql" | "toml" | "ini" | "cfg" | "conf" | "env" | "css"
        | "scss" | "tf" | "hcl" | "dockerfile" => "text/plain",
        _ => {
            if std::str::from_utf8(&raw[..raw.len().min(4096)]).is_ok() {
                "text/plain"
            } else {
                "application/octet-stream"
            }
        }
    }
}

fn format_bytes_short(n: usize) -> String {
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / (1024.0 * 1024.0))
    } else if n >= 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{n} B")
    }
}

fn sanitize_upload_ext(raw_name: &str) -> String {
    let ext = Path::new(raw_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let cleaned: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(12)
        .collect();
    cleaned
}

fn is_sensitive_source_path(p: &Path, data_dir: &Path) -> bool {
    let real_home = get_real_home_dir();
    ofch_core::sandbox::is_sensitive_path(p, &real_home, data_dir)
}

/// Save ANY dropped, pasted, or picked attachment (images, PDFs, CSVs, logs, code, ZIPs,
/// audio/video, or large text pastes) into `<session_dir>/uploads/` (`0600`).
/// - Images (PNG/JPEG/WEBP/GIF, plus macOS HEIC auto-conversion & >5 MB downscaling via `sips`)
///   return `kind: "image"` with `data_url` and are sent inline as vision `inlineData`.
/// - All other files return `kind: "file"` (up to 50 MB) and are injected into the agent prompt
///   strictly by local file path reference so zero prompt tokens are wasted.
pub fn save_uploaded_attachment(
    session_dir: &Path,
    data_dir: &Path,
    source_path: Option<&str>,
    name: Option<&str>,
    mime_hint: Option<&str>,
    data_base64: Option<&str>,
    text_content: Option<&str>,
) -> Result<Value, String> {
    let (mut raw_bytes, orig_name): (Vec<u8>, String) = if let Some(sp) = source_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(sp);
        if is_sensitive_source_path(&p, data_dir) {
            return Err("Refusing to attach sensitive credential or harness configuration file".into());
        }
        let meta = fs::metadata(&p).map_err(|e| format!("Cannot read file: {e}"))?;
        if !meta.is_file() {
            return Err("Dropped item is a folder — use the 'Folder' button in the composer to attach folders".into());
        }
        if meta.len() as usize > MAX_UPLOAD_FILE_BYTES {
            return Err(format!("File exceeds {} MB limit", MAX_UPLOAD_FILE_BYTES / (1024 * 1024)));
        }
        let fname = p
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("attachment.bin")
            .to_string();
        let ext = sanitize_upload_ext(&fname);
        let mut bytes = fs::read(&p).map_err(|e| format!("Failed reading file: {e}"))?;
        if sniff_image_mime(&bytes).is_none() && (ext == "heic" || ext == "heif") && cfg!(target_os = "macos") {
            let tmp_jpg = std::env::temp_dir().join(format!("oneai-heic-{}.jpg", random_hex(4)));
            let ok = Command::new("/usr/bin/sips")
                .args(["-s", "format", "jpeg", "-s", "formatOptions", "85"])
                .arg(&p)
                .args(["--out"])
                .arg(&tmp_jpg)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false);
            if ok {
                if let Ok(conv) = fs::read(&tmp_jpg) {
                    bytes = conv;
                }
            }
            let _ = fs::remove_file(&tmp_jpg);
        }
        (bytes, fname)
    } else if let Some(txt) = text_content {
        let bytes = txt.as_bytes().to_vec();
        if bytes.is_empty() {
            return Err("Empty text attachment".into());
        }
        if bytes.len() > MAX_UPLOAD_FILE_BYTES {
            return Err(format!("Text attachment exceeds {} MB limit", MAX_UPLOAD_FILE_BYTES / (1024 * 1024)));
        }
        let fname = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("pasted-text.txt")
            .to_string();
        (bytes, fname)
    } else if let Some(b64_raw) = data_base64.map(str::trim).filter(|s| !s.is_empty()) {
        let b64_clean = b64_raw
            .split_once(";base64,")
            .map(|(_, rest)| rest)
            .unwrap_or(b64_raw);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(b64_clean)
            .map_err(|e| format!("Invalid base64 attachment data: {e}"))?;
        if bytes.len() > MAX_UPLOAD_FILE_BYTES {
            return Err(format!("File exceeds {} MB limit", MAX_UPLOAD_FILE_BYTES / (1024 * 1024)));
        }
        let fname = name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("attachment.bin")
            .to_string();
        (bytes, fname)
    } else {
        return Err("Provide source_path, data_base64, or text_content".into());
    };

    let uploads_dir = ensure_session_subdir(session_dir, "uploads")
        .map_err(|e| format!("Blocked unsafe session uploads directory: {e}"))?;

    // If image exceeds 5 MiB (up to 10 MiB), downscale cleanly on macOS via sips so it fits inline vision!
    if sniff_image_mime(&raw_bytes).is_some() {
        if raw_bytes.len() > MAX_UPLOAD_IMAGE_BYTES {
            return Err(format!("Image exceeds {} MB limit", MAX_UPLOAD_IMAGE_BYTES / (1024 * 1024)));
        }
        if raw_bytes.len() > MAX_IMAGE_BYTES && cfg!(target_os = "macos") {
            let tmp_in = std::env::temp_dir().join(format!("oneai-img-in-{}", random_hex(4)));
            let tmp_out = std::env::temp_dir().join(format!("oneai-img-out-{}.jpg", random_hex(4)));
            if fs::write(&tmp_in, &raw_bytes).is_ok() {
                let ok = Command::new("/usr/bin/sips")
                    .args(["-Z", "2048", "-s", "format", "jpeg", "-s", "formatOptions", "82"])
                    .arg(&tmp_in)
                    .args(["--out"])
                    .arg(&tmp_out)
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false);
                if ok {
                    if let Ok(resized) = fs::read(&tmp_out) {
                        if !resized.is_empty() && resized.len() <= MAX_IMAGE_BYTES {
                            raw_bytes = resized;
                        }
                    }
                }
            }
            let _ = fs::remove_file(&tmp_in);
            let _ = fs::remove_file(&tmp_out);
        }
    }

    let id = format!("att-{}", random_hex(4));
    let stem = sanitize_upload_stem(&orig_name);
    if let Some(img_mime) = sniff_image_mime(&raw_bytes) {
        let ext = ext_for_image_mime(img_mime);
        let stored_name = format!("{id}-{stem}.{ext}");
        let dst = uploads_dir.join(&stored_name);
        atomic_write_bytes_inside(&uploads_dir, &dst, &raw_bytes)
            .map_err(|e| format!("Failed saving uploaded image: {e}"))?;
        let canon_dst = fs::canonicalize(&dst).unwrap_or(dst);
        let b64 = if raw_bytes.len() <= MAX_IMAGE_BYTES {
            base64::engine::general_purpose::STANDARD.encode(&raw_bytes)
        } else {
            String::new()
        };
        return Ok(json!({
            "id": id,
            "kind": "image",
            "name": stored_name,
            "display_name": orig_name,
            "path": canon_dst.to_string_lossy(),
            "mime_type": img_mime,
            "size_bytes": raw_bytes.len(),
            "data_url": if b64.is_empty() { String::new() } else { format!("data:{img_mime};base64,{b64}") },
        }));
    }

    let ext = sanitize_upload_ext(&orig_name);
    let stored_name = if ext.is_empty() {
        format!("{id}-{stem}")
    } else {
        format!("{id}-{stem}.{ext}")
    };
    let dst = uploads_dir.join(&stored_name);
    atomic_write_bytes_inside(&uploads_dir, &dst, &raw_bytes)
        .map_err(|e| format!("Failed saving uploaded file: {e}"))?;
    let canon_dst = fs::canonicalize(&dst).unwrap_or(dst);
    let mime = mime_hint
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.contains('/'))
        .unwrap_or_else(|| infer_attachment_mime(&orig_name, &raw_bytes));

    Ok(json!({
        "id": id,
        "kind": "file",
        "name": stored_name,
        "display_name": orig_name,
        "path": canon_dst.to_string_lossy(),
        "mime_type": mime,
        "size_bytes": raw_bytes.len(),
        "data_url": "",
    }))
}

pub struct ResolvedAttachment {
    pub name: String,
    pub display_name: String,
    pub path: PathBuf,
    pub kind: String, // "image" | "file"
    pub mime_type: String,
    pub size_bytes: usize,
    pub b64_inline: Option<String>,
}

fn display_name_from_stored(stored: &str) -> String {
    // Strip leading `att-<8hex>-` or `img-<8hex>-` prefix for clean display
    for prefix in ["att-", "img-"] {
        if let Some(rest) = stored.strip_prefix(prefix) {
            if let Some((_, tail)) = rest.split_once('-') {
                if !tail.is_empty() {
                    return tail.to_string();
                }
            }
        }
    }
    stored.to_string()
}

pub fn stage_pending_user_attachments(session_dir: &Path, attachment_names: &[String]) {
    if attachment_names.is_empty() {
        return;
    }
    let p = session_dir.join("pending_user_images.json");
    let mut existing: Vec<String> = match safe_read_json_inside(session_dir, &p, json!([])) {
        Value::Array(arr) => arr.into_iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    };
    for name in attachment_names {
        let clean = name.trim();
        if !clean.is_empty() && !existing.iter().any(|e| e == clean) {
            existing.push(clean.to_string());
        }
    }
    if existing.len() > 24 {
        let drop_n = existing.len() - 24;
        existing.drain(0..drop_n);
    }
    let _ = atomic_write_json_inside(session_dir, &p, &json!(existing));
}

pub fn take_pending_user_attachments(session_dir: &Path) -> Vec<ResolvedAttachment> {
    let p = session_dir.join("pending_user_images.json");
    let names: Vec<String> = match safe_read_json_inside(session_dir, &p, json!([])) {
        Value::Array(arr) => arr.into_iter().filter_map(|v| v.as_str().map(String::from)).collect(),
        _ => Vec::new(),
    };
    let _ = safe_remove_file_inside(session_dir, &p);
    if names.is_empty() {
        return Vec::new();
    }

    let uploads_root = match ensure_session_subdir(session_dir, "uploads") {
        Ok(r) => r,
        Err(_) => return Vec::new(),
    };
    let mut resolved_out = Vec::new();
    for raw_name in names {
        let file_name = Path::new(raw_name.trim())
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if file_name.is_empty() {
            continue;
        }
        let candidate = uploads_root.join(file_name);
        let Ok(lmeta) = fs::symlink_metadata(&candidate) else { continue };
        if lmeta.file_type().is_symlink() || !lmeta.is_file() {
            continue;
        }
        let Ok(resolved) = fs::canonicalize(&candidate) else { continue };
        if !resolved.starts_with(&uploads_root) {
            continue;
        }
        let size_bytes = lmeta.len() as usize;
        if size_bytes > MAX_UPLOAD_FILE_BYTES {
            continue;
        }
        let display_name = display_name_from_stored(file_name);
        // Only read full file bytes for images (<= 5 MiB) or small header sniff for non-images
        let mut head = vec![0u8; size_bytes.min(4096)];
        let Ok(mut f) = open_inside(&uploads_root, &candidate, fs::OpenOptions::new().read(true)) else {
            continue;
        };
        let _ = f.read_exact(&mut head);
        if let Some(img_mime) = sniff_image_mime(&head) {
            if size_bytes <= MAX_IMAGE_BYTES {
                if let Ok(bytes) = safe_read_bytes_inside(&uploads_root, &candidate) {
                    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    resolved_out.push(ResolvedAttachment {
                        name: file_name.to_string(),
                        display_name,
                        path: resolved,
                        kind: "image".into(),
                        mime_type: img_mime.to_string(),
                        size_bytes,
                        b64_inline: Some(b64),
                    });
                    continue;
                }
            }
        }
        let mime = infer_attachment_mime(&display_name, &head).to_string();
        resolved_out.push(ResolvedAttachment {
            name: file_name.to_string(),
            display_name,
            path: resolved,
            kind: "file".into(),
            mime_type: mime,
            size_bytes,
            b64_inline: None,
        });
    }
    resolved_out
}

pub fn read_image_sandboxed(
    path_str: &str,
    workspace_dir: &Path,
    session_dir: &Path,
    extra_allowed_folders: &[PathBuf],
) -> (i32, String, Option<String>, Option<String>) {
    let mut roots = vec![session_dir.to_path_buf()];
    roots.extend_from_slice(extra_allowed_folders);
    match read_image(path_str, workspace_dir, &roots) {
        Ok(img) => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&img.bytes);
            (0, img.note, Some(img.mime.to_string()), Some(b64))
        }
        Err((rc, msg)) => (rc, msg, None, None),
    }
}

fn write_script(path: &Path, script: &str) {
    let _ = fs::write(path, script);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o755));
    }
}

fn ensure_cli_trampolines(data_dir: &Path) -> PathBuf {
    let bin_dir = data_dir.join("bin");
    let _ = fs::create_dir_all(&bin_dir);
    if let Ok(exe) = std::env::current_exe() {
        for (name, flag) in [("oneai-browser", "--browser-cli"), ("oneai-timer", "--timer-cli")] {
            let cli_path = bin_dir.join(name);
            let script = format!("#!/bin/sh\nexec \"{}\" {} \"$@\"\n", exe.display(), flag);
            write_script(&cli_path, &script);
        }
        // Our own `ofch` answers `ofch mcp` and `ofch theme`. Everything else goes to the CLI, if there is one.
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = mcp ] && [ -n \"$OFCH_MCP_HOST\" ]; then shift; exec \"{0}\" --mcp-cli \"$@\"; fi\nif [ \"$1\" = theme ] && [ -n \"$ONEAI_THEME_TOKEN\" ]; then shift; exec \"{0}\" --theme-cli \"$@\"; fi\nIFS=:\nfor d in $PATH; do\n  if [ -x \"$d/ofch\" ] && ! [ \"$d/ofch\" -ef \"$0\" ]; then exec \"$d/ofch\" \"$@\"; fi\ndone\necho 'ofch: the CLI is not installed' >&2\nexit 127\n",
            exe.display()
        );
        write_script(&bin_dir.join("ofch"), &script);
    }
    bin_dir
}

/// Copy a child's pipe into `buf`. Once `detached` is set, keep draining (so a background process
/// does not die of SIGPIPE) but discard the data.
fn spawn_pipe_reader<R: Read + Send + 'static>(
    pipe: Option<R>,
    buf: Arc<Mutex<String>>,
    detached: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let Some(mut r) = pipe else { return };
        let mut tmp = [0u8; 4096];
        let mut rest = Vec::new();
        while let Ok(n) = r.read(&mut tmp) {
            if n == 0 {
                break;
            }
            if !detached.load(Ordering::Relaxed) {
                rest.extend_from_slice(&tmp[..n]);
                // A letter such as `ä` can be split between two reads, so its first half waits for the second
                let ready = match std::str::from_utf8(&rest) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => rest.len(),
                };
                let text: Vec<u8> = rest.drain(..ready).collect();
                buf.lock().unwrap().push_str(&String::from_utf8_lossy(&text));
            }
        }
    })
}

/// Wait briefly for the pipes to close after bash itself has exited. A background child
/// (`npm run dev &`) inherits them and would otherwise block the thread for as long as it lives.
/// Returns false when such a child still holds them.
fn finish_pipe_readers(readers: &[std::thread::JoinHandle<()>], detached: &AtomicBool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(1);
    while readers.iter().any(|t| !t.is_finished()) {
        if Instant::now() >= deadline {
            detached.store(true, Ordering::Relaxed);
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

const BACKGROUND_PROCESS_NOTE: &str =
    "\n[a background process is still running; its further output is not captured, redirect it to a file in $SESSION_LOGS]";

#[allow(clippy::too_many_arguments)]
pub fn sandbox_wrap(data_dir: &Path, readonly_folders: &[PathBuf], trust_mode: bool) -> Vec<String> {
    sandbox_wrap_for_workspace(data_dir, readonly_folders, trust_mode, None)
}

#[allow(clippy::too_many_arguments)]
pub fn sandbox_wrap_for_workspace(
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    trust_mode: bool,
    workspace: Option<&Path>,
) -> Vec<String> {
    if !cfg!(target_os = "macos") || !Path::new(SANDBOX_EXEC).is_file() {
        return Vec::new();
    }
    sandboxed_argv(&if trust_mode {
        build_trust_seatbelt_profile(data_dir, readonly_folders)
    } else {
        ofch_core::sandbox::build_seatbelt_profile_with_workspace(
            &get_real_home_dir(),
            data_dir,
            readonly_folders,
            workspace,
        )
    })
}

fn spill_long_output_to_logs(logs_dir: &Path, redacted: &str) -> Option<String> {
    use std::io::Write;
    if redacted.chars().count() <= SPILL_OUTPUT_THRESHOLD_CHARS {
        return None;
    }
    if let Some(p) = logs_dir.parent() {
        let _ = fs::create_dir_all(p);
    }
    let canon_logs = ensure_private_dir_no_symlink(logs_dir).ok()?;
    let path = canon_logs.join(format!("cmd-{}.log", random_hex(5)));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = open_inside(&canon_logs, &path, &mut opts).ok()?;
    f.write_all(redacted.as_bytes()).ok()?;
    Some(path.to_string_lossy().into_owned())
}

fn truncate_for_ui(text: &str, max_chars: usize) -> String {
    let char_count = text.chars().count();
    if char_count <= max_chars {
        return text.to_string();
    }
    let head_n = (max_chars * 4) / 10;
    let tail_n = (max_chars * 4) / 10;
    let head: String = text.chars().take(head_n).collect();
    let tail: String = text.chars().skip(char_count - tail_n).collect();
    let omitted = char_count - head_n - tail_n;
    format!("{head}\n...[truncated {omitted} chars in UI preview]...\n{tail}")
}

pub fn exec_bash_scrubbed(
    command: &str,
    workspace_dir: &Path,
    home_dir: &Path,
    logs_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    extra_env: &HashMap<String, String>,
    timeout_seconds: u64,
    trust_mode: bool,
    mcp_answers: Option<&LongAnswers>,
    abort_flag: &Arc<AtomicBool>,
    on_output: &(dyn Fn(String) + Send + Sync),
) -> (i32, String, bool) {
    let (rc, out, truncated, _) = exec_bash_scrubbed_logged(
        command,
        workspace_dir,
        home_dir,
        logs_dir,
        data_dir,
        readonly_folders,
        extra_env,
        timeout_seconds,
        trust_mode,
        mcp_answers,
        abort_flag,
        on_output,
    );
    (rc, out, truncated)
}

const DEFAULT_BASH_TIMEOUT_S: u64 = 150;
const MAX_BASH_TIMEOUT_S: u64 = 235;

pub fn exec_bash_scrubbed_logged(
    command: &str,
    workspace_dir: &Path,
    home_dir: &Path,
    logs_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    extra_env: &HashMap<String, String>,
    timeout_seconds: u64,
    trust_mode: bool,
    mcp_answers: Option<&LongAnswers>,
    abort_flag: &Arc<AtomicBool>,
    on_output: &(dyn Fn(String) + Send + Sync),
) -> (i32, String, bool, Option<String>) {
    if command.trim().is_empty() {
        return (2, "[error: empty bash command]".into(), false, None);
    }
    let timeout = timeout_seconds.clamp(5, MAX_BASH_TIMEOUT_S);
    if let Some(p) = home_dir.parent() {
        let _ = fs::create_dir_all(p);
    }
    if let Some(p) = logs_dir.parent() {
        let _ = fs::create_dir_all(p);
    }
    let canon_home = match ensure_private_dir_no_symlink(home_dir) {
        Ok(d) => d,
        Err(e) => return (1, format!("[blocked unsafe session home directory: {e}]"), false, None),
    };
    let canon_logs = match ensure_private_dir_no_symlink(logs_dir) {
        Ok(d) => d,
        Err(e) => return (1, format!("[blocked unsafe session logs directory: {e}]"), false, None),
    };

    let bin_dir = ensure_cli_trampolines(data_dir);
    crate::shell_path::ready();
    let base_path = std::env::var("PATH").unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into());

    let script_path = canon_home.join(format!("exec-{}.sh", random_hex(4)));
    // Login shells reorder the PATH, and an older `ofch` could come first
    let script = if command.contains("ofch") {
        format!("PATH='{}':\"$PATH\"; {command}", bin_dir.display().to_string().replace('\'', "'\\''"))
    } else {
        command.to_string()
    };
    {
        use std::io::Write;
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match open_inside(&canon_home, &script_path, &mut opts)
            .and_then(|mut f| f.write_all(script.as_bytes()))
        {
            Ok(()) => {}
            Err(e) => return (1, format!("[error writing script: {e}]"), false, None),
        }
    }

    let real_home = get_real_home_dir();
    let effective_home = if trust_mode { real_home.as_path() } else { canon_home.as_path() };

    let wrap = sandbox_wrap_for_workspace(data_dir, readonly_folders, trust_mode, Some(workspace_dir));
    let mut cmd = if let Some((first, rest)) = wrap.split_first() {
        let mut c = Command::new(first);
        c.args(rest).args(["/bin/bash", "-l", &script_path.to_string_lossy()]);
        c
    } else {
        let mut c = Command::new("/bin/bash");
        c.args(["-l", &script_path.to_string_lossy()]);
        c
    };
    cmd.current_dir(workspace_dir)
        .env_clear()
        .env("PATH", format!("{}:{base_path}", bin_dir.display()))
        .env("HOME", effective_home)
        .env("XDG_CACHE_HOME", effective_home.join(".cache"))
        .env("XDG_CONFIG_HOME", effective_home.join(".config"))
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("CI", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("PYTHONUNBUFFERED", "1")
        .env("SESSION_LOGS", &canon_logs)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if trust_mode {
        if let Ok(user) = std::env::var("USER") {
            cmd.env("USER", user);
        }
    } else {
        // These look for the installed versions below HOME, which is a folder of the session here
        for (var, dir) in [("RUSTUP_HOME", ".rustup"), ("VOLTA_HOME", ".volta")] {
            let dir = real_home.join(dir);
            if dir.is_dir() {
                cmd.env(var, dir);
            }
        }
    }

    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            let _ = fs::remove_file(&script_path);
            return (1, format!("[spawn error: {e}]"), false, None);
        }
    };

    let pid = child.id() as libc::pid_t;
    let out_buf = Arc::new(Mutex::new(String::new()));
    let detached = Arc::new(AtomicBool::new(false));
    let readers = [
        spawn_pipe_reader(child.stdout.take(), out_buf.clone(), detached.clone()),
        spawn_pipe_reader(child.stderr.take(), out_buf.clone(), detached.clone()),
    ];

    let start = Instant::now();
    let mut last_emit = Instant::now();
    let mut timed_out = false;
    let mut aborted = false;
    let mut rc = 0i32;

    loop {
        if abort_flag.load(Ordering::Relaxed) {
            aborted = true;
            #[cfg(unix)]
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
            let _ = child.kill();
            let _ = child.wait();
            break;
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                rc = status.code().unwrap_or(1);
                break;
            }
            Ok(None) => {
                if start.elapsed() >= Duration::from_secs(timeout) {
                    timed_out = true;
                    #[cfg(unix)]
                    unsafe {
                        libc::killpg(pid, libc::SIGKILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                if last_emit.elapsed() >= Duration::from_millis(250) {
                    last_emit = Instant::now();
                    let tail: String = {
                        let g = out_buf.lock().unwrap();
                        if g.is_empty() {
                            String::new()
                        } else {
                            g.chars().rev().take(600).collect::<String>().chars().rev().collect()
                        }
                    };
                    if !tail.is_empty() {
                        on_output(tail);
                    }
                }
                std::thread::sleep(Duration::from_millis(60));
            }
            Err(_) => {
                rc = 1;
                break;
            }
        }
    }

    let pipes_closed = finish_pipe_readers(&readers, &detached);
    let _ = safe_remove_file_inside(&canon_home, &script_path);

    let printed = out_buf.lock().unwrap().clone();
    let mut raw = redact_secrets(&mcp_answers.map_or_else(|| printed.clone(), |a| a.move_to_files(printed.clone(), &canon_logs)));
    if !pipes_closed {
        raw.push_str(BACKGROUND_PROCESS_NOTE);
    }
    if aborted {
        rc = 130;
        raw.push_str("\n[aborted by user]");
    } else if timed_out {
        rc = 124;
        raw.push_str(&format!("\n[timed out after {timeout}s]"));
    }

    let log_path = spill_long_output_to_logs(&canon_logs, &raw);
    let mut truncated = false;
    let char_count = raw.chars().count();
    if char_count > DEFAULT_OUTPUT_MAX_CHARS {
        truncated = true;
        let head_n = (DEFAULT_OUTPUT_MAX_CHARS as f64 * 0.4) as usize;
        let tail_n = (DEFAULT_OUTPUT_MAX_CHARS as f64 * 0.4) as usize;
        let head: String = raw.chars().take(head_n).collect();
        let tail: String = raw.chars().skip(char_count - tail_n).collect();
        let omitted = char_count - head_n - tail_n;
        raw = format!("{head}\n...[truncated {omitted} chars — redirect verbose output to $SESSION_LOGS/]...\n{tail}");
    }

    (rc, raw, truncated, log_path)
}

pub fn summarize_transcript(session_dir: &Path) -> Vec<Value> {
    let entries = safe_read_json_inside(session_dir, &session_dir.join("transcript.json"), json!([]));
    let Some(arr) = entries.as_array() else { return vec![] };
    let mut out = Vec::new();
    for (idx, item) in arr.iter().enumerate() {
        let role = item.get("role").and_then(|v| v.as_str()).unwrap_or("unknown");
        let bytes = serde_json::to_vec(item).map(|v| v.len()).unwrap_or(0);
        let parts = item.get("parts").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let mut label_parts = Vec::new();
        let mut prunable = false;
        let mut pruned = false;
        for p in &parts {
            if let Some(fr) = p.get("functionResponse") {
                prunable = true;
                let out_txt = fr.get("response").and_then(|r| r.get("output")).and_then(|v| v.as_str()).unwrap_or("");
                if out_txt.starts_with("[pruned by user") {
                    pruned = true;
                }
                let name = fr.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                label_parts.push(format!("{name} output"));
            } else if let Some(fc) = p.get("functionCall") {
                let name = fc.get("name").and_then(|v| v.as_str()).unwrap_or("tool");
                if name == "update_steps" {
                    let count = fc
                        .get("args")
                        .and_then(|a| a.get("steps"))
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0);
                    label_parts.push(format!("update_steps ({count} steps)"));
                } else {
                    let cmd: String = fc
                        .get("args")
                        .and_then(|a| a.get("command").or_else(|| a.get("path")))
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .chars()
                        .take(56)
                        .collect();
                    label_parts.push(format!("{name}: {cmd}"));
                }
            } else if let Some(txt) = p.get("text").and_then(|v| v.as_str()) {
                if !p.get("thought").and_then(|v| v.as_bool()).unwrap_or(false) {
                    let snippet: String = txt.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(68).collect();
                    label_parts.push(snippet);
                }
            }
        }
        let title = if label_parts.is_empty() {
            "(empty)".into()
        } else {
            label_parts.into_iter().take(2).collect::<Vec<_>>().join(" · ")
        };
        out.push(json!({
            "index": idx,
            "role": role,
            "title": title,
            "bytes": bytes,
            "approx_tokens": (bytes / 4).max(1),
            "prunable": prunable && !pruned,
            "pruned": pruned,
        }));
    }
    out
}

const MAX_FORK_RECAP_CHARS: usize = 40_000;

/// Cut a thread back to the end of `turn` for a fork. Returns `(contents, ui_history)`.
///
/// Each turn stores how long the transcript was when it ended. That length is useless once a later
/// turn replaced the transcript (`transcript_reset`, e.g. server compaction) because the replacement
/// already contains later information. In that case, and for turns recorded before the length was
/// stored, the context is rebuilt from the visible history up to `turn`.
pub fn truncate_for_fork(contents: Vec<Value>, history: Vec<Value>, turn: u64) -> (Vec<Value>, Vec<Value>) {
    let turn_no = |h: &Value| {
        (h["kind"].as_str() == Some("turn")).then(|| h["turn"].as_u64().unwrap_or(0))
    };
    let Some(first_later) = history.iter().position(|h| turn_no(h).is_some_and(|n| n > turn)) else {
        return (contents, history);
    };
    // Messages after the last kept turn belong to the turns being dropped
    let keep = history[..first_later].iter().rposition(|h| turn_no(h).is_some()).map_or(0, |i| i + 1);
    let replaced_later = history[first_later..].iter().any(|h| h["transcript_reset"].as_bool() == Some(true));
    let kept: Vec<Value> = history[..keep].to_vec();
    let Some(last) = kept.last() else {
        return (Vec::new(), kept);
    };

    let len = last["transcript_len"].as_u64().map(|n| n as usize).filter(|n| *n <= contents.len());
    if let (Some(n), false) = (len, replaced_later) {
        return (contents[..n].to_vec(), kept);
    }

    let mut lines = Vec::new();
    for h in &kept {
        let text = h["text"].as_str().unwrap_or("").trim();
        if h["kind"].as_str() == Some("user") {
            lines.push(format!("User: {text}"));
            continue;
        }
        if !text.is_empty() {
            lines.push(format!("Assistant: {text}"));
        }
        for t in h["tools"].as_array().into_iter().flatten() {
            let cmd: String = t["cmd"].as_str().unwrap_or("").chars().take(400).collect();
            lines.push(format!("Assistant ran `{cmd}` (exit {})", t["exit"].as_i64().unwrap_or(0)));
        }
    }
    let recap = lines.join("\n");
    let skip = recap.chars().count().saturating_sub(MAX_FORK_RECAP_CHARS);
    let recap: String = recap.chars().skip(skip).collect();
    let text = format!(
        "[This thread was forked from an earlier conversation at turn {turn}. Recap up to that point; tool output is not included, so re-read files when needed.]\n{recap}"
    );
    (vec![json!({ "role": "user", "parts": [{ "text": text }] })], kept)
}

pub fn prune_transcript_entry(session_dir: &Path, index: usize) -> Result<Value, String> {
    let tpath = session_dir.join("transcript.json");
    let lpath = session_dir.join("transcript.last_good.json");
    let mut entries = match safe_read_json_inside(session_dir, &tpath, json!([])) {
        Value::Array(a) => a,
        _ => return Err("Transcript entry out of range".into()),
    };
    if index >= entries.len() {
        return Err("Transcript entry out of range".into());
    }
    write_transcript_atomic(session_dir, &lpath, &entries);
    let before = serde_json::to_vec(&entries[index]).map(|v| v.len()).unwrap_or(0);
    if let Some(parts) = entries[index].get_mut("parts").and_then(|v| v.as_array_mut()) {
        for p in parts.iter_mut() {
            if let Some(fr) = p.get_mut("functionResponse") {
                let rc = fr.get("response").and_then(|r| r.get("exit_code")).and_then(|v| v.as_i64()).unwrap_or(0);
                fr["response"] = json!({
                    "exit_code": rc,
                    "output": format!("[pruned by user to save context — original was {before} bytes]"),
                });
                if let Some(obj) = fr.as_object_mut() {
                    obj.remove("parts");
                }
            }
        }
    }
    let after = serde_json::to_vec(&entries[index]).map(|v| v.len()).unwrap_or(0);
    write_transcript_atomic(session_dir, &tpath, &entries);
    Ok(json!({
        "bytes_saved": before.saturating_sub(after),
        "entries": summarize_transcript(session_dir),
    }))
}

pub fn rollback_transcript(session_dir: &Path) -> Vec<Value> {
    let tpath = session_dir.join("transcript.json");
    let lpath = session_dir.join("transcript.last_good.json");
    if let Value::Array(entries) = safe_read_json_inside(session_dir, &lpath, Value::Null) {
        write_transcript_atomic(session_dir, &tpath, &entries);
    }
    summarize_transcript(session_dir)
}

pub fn normalize_plan_steps(raw: &Value) -> Vec<Value> {
    let Some(arr) = raw.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(12) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let raw_title = obj
            .get("title")
            .or_else(|| obj.get("t"))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let title: String = raw_title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(120)
            .collect();
        if title.is_empty() {
            continue;
        }
        let raw_status = obj
            .get("status")
            .or_else(|| obj.get("s"))
            .and_then(|v| v.as_str())
            .unwrap_or("pending")
            .trim()
            .to_lowercase();
        let status = match raw_status.as_str() {
            "pending" | "in_progress" | "done" | "skipped" | "failed" => raw_status,
            "completed" => "done".to_string(),
            _ => "pending".to_string(),
        };
        out.push(json!({ "title": title, "status": status }));
    }
    out
}

pub fn read_plan_steps(session_dir: &Path) -> Vec<Value> {
    let raw = safe_read_json_inside(session_dir, &session_dir.join("plan_steps.json"), json!([]));
    normalize_plan_steps(&raw)
}

pub fn write_plan_steps(session_dir: &Path, steps: &[Value]) {
    let _ = atomic_write_json_inside(
        session_dir,
        &session_dir.join("plan_steps.json"),
        &Value::Array(steps.to_vec()),
    );
}

/// Host approvals live in canonical `<data_dir>/approvals/<thread_id>.json`, which the Seatbelt
/// profiles deny to agent bash. Never derive `approvals` from `session_dir.parent().parent()`,
/// because `session_dir` is agent-writable and could be redirected via a symlink.
fn host_approval_path(data_dir: &Path, thread_id: &str) -> Option<(PathBuf, PathBuf)> {
    let tid = validate_thread_id(thread_id).ok()?;
    let canon_data = ensure_private_dir_no_symlink(data_dir).ok()?;
    let approvals_dir = ensure_private_dir_no_symlink(&canon_data.join("approvals")).ok()?;
    let file_path = approvals_dir.join(format!("{tid}.json"));
    Some((approvals_dir, file_path))
}

pub fn read_pending_host_approval(data_dir: &Path, thread_id: &str) -> Option<Value> {
    let (approvals_dir, p) = host_approval_path(data_dir, thread_id)?;
    let val = safe_read_json_inside(&approvals_dir, &p, Value::Null);
    if val.is_object() && val.get("id").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false) {
        Some(val)
    } else {
        None
    }
}

pub fn write_pending_host_approval(data_dir: &Path, thread_id: &str, approval: &Value) {
    if let Some((approvals_dir, p)) = host_approval_path(data_dir, thread_id) {
        let _ = atomic_write_json_inside(&approvals_dir, &p, approval);
    }
}

/// Remove the pending approval. Returns true only for the caller that actually removed it, so a
/// double click cannot run the same approved command twice.
pub fn clear_pending_host_approval(data_dir: &Path, thread_id: &str) -> bool {
    host_approval_path(data_dir, thread_id)
        .map(|(approvals_dir, p)| safe_remove_file_inside(&approvals_dir, &p).is_ok())
        .unwrap_or(false)
}

const MAX_PENDING_SHELL_EVENTS: usize = 4;
const MAX_PENDING_SHELL_OUTPUT_CHARS: usize = 2500;

pub fn read_pending_shell_events(session_dir: &Path) -> Vec<Value> {
    let p = session_dir.join("pending_shell_events.json");
    match safe_read_json_inside(session_dir, &p, json!([])) {
        Value::Array(arr) => arr,
        _ => Vec::new(),
    }
}

pub fn append_pending_shell_event(
    session_dir: &Path,
    command: &str,
    exit_code: i32,
    duration_secs: f64,
    raw_output: &str,
) {
    let redacted = redact_secrets(raw_output);
    let trimmed = redacted.trim();
    let tail: String = if trimmed.chars().count() > MAX_PENDING_SHELL_OUTPUT_CHARS {
        let kept: String = trimmed
            .chars()
            .rev()
            .take(MAX_PENDING_SHELL_OUTPUT_CHARS)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        format!("…[truncated]\n{kept}")
    } else {
        trimmed.to_string()
    };
    let mut events = read_pending_shell_events(session_dir);
    events.push(json!({
        "command": command.trim().chars().take(400).collect::<String>(),
        "exit_code": exit_code,
        "duration_secs": (duration_secs * 10.0).round() / 10.0,
        "output": tail,
        "ts": utc_now_iso(),
    }));
    if events.len() > MAX_PENDING_SHELL_EVENTS {
        let drop_n = events.len() - MAX_PENDING_SHELL_EVENTS;
        events.drain(0..drop_n);
    }
    let _ = atomic_write_json_inside(
        session_dir,
        &session_dir.join("pending_shell_events.json"),
        &Value::Array(events),
    );
}

pub fn clear_pending_shell_events(session_dir: &Path) {
    let _ = safe_remove_file_inside(session_dir, &session_dir.join("pending_shell_events.json"));
}

pub fn format_pending_shell_context(events: &[Value]) -> Option<String> {
    if events.is_empty() {
        return None;
    }
    let mut blocks: Vec<String> = Vec::new();
    for ev in events {
        let cmd = ev.get("command").and_then(|v| v.as_str()).unwrap_or("").trim();
        let rc = ev.get("exit_code").and_then(|v| v.as_i64()).unwrap_or(0);
        let dur = ev.get("duration_secs").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let out = ev.get("output").and_then(|v| v.as_str()).unwrap_or("").trim();
        let mut block = format!("$ {cmd}  [exit {rc} · {dur:.1}s]");
        if !out.is_empty() {
            block.push('\n');
            block.push_str(out);
        }
        blocks.push(block);
    }
    Some(format!(
        "[Recent user terminal output (local shell)]\n{}",
        blocks.join("\n\n")
    ))
}

/// Execute ONE explicitly human-approved command on the host with real user credentials
/// (bypassing macOS Seatbelt for this single command only), while STILL enforcing timeout,
/// process-group cleanup, 12K truncation, and real-time outbound secret redaction.
/// A deploy must not be cut off in the middle, so after Stop or the timeout it first gets time to clean up.
#[allow(clippy::too_many_arguments)]
pub fn exec_bash_host_approved(
    command: &str,
    workspace_dir: &Path,
    logs_dir: &Path,
    data_dir: &Path,
    extra_env: &HashMap<String, String>,
    timeout_seconds: u64,
    abort_flag: &AtomicBool,
) -> (i32, String, bool) {
    if command.trim().is_empty() {
        return (2, "[error: empty bash command]".into(), false);
    }
    let timeout = timeout_seconds.clamp(10, HOST_COMMAND_MAX_SECS);
    if let Some(p) = logs_dir.parent() {
        let _ = fs::create_dir_all(p);
    }
    let canon_logs = match ensure_private_dir_no_symlink(logs_dir) {
        Ok(d) => d,
        Err(e) => return (1, format!("[blocked unsafe session logs directory: {e}]"), false),
    };
    let real_home = get_real_home_dir();
    let bin_dir = ensure_cli_trampolines(data_dir);
    crate::shell_path::ready();
    let base_path = std::env::var("PATH")
        .unwrap_or_else(|_| "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin".into());

    let mut cmd = Command::new("/bin/bash");
    // Pass the command inline: a script file in the session logs could be rewritten by the agent
    // between approval and execution.
    cmd.args(["-l", "-c", command])
        .current_dir(workspace_dir)
        .env_clear()
        // Trampolines go LAST so nothing in the data dir can shadow a real host tool (`gh`, `gcloud`).
        .env("PATH", format!("{base_path}:{}", bin_dir.display()))
        .env("HOME", &real_home)
        .env("USER", std::env::var("USER").unwrap_or_default())
        .env("LANG", "C.UTF-8")
        .env("LC_ALL", "C.UTF-8")
        .env("CI", "true")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("PYTHONUNBUFFERED", "1")
        .env("SESSION_LOGS", &canon_logs)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for (k, v) in extra_env {
        cmd.env(k, v);
    }

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (1, format!("[spawn error: {e}]"), false),
    };

    let pid = child.id() as libc::pid_t;
    let out_buf = Arc::new(Mutex::new(String::new()));
    let detached = Arc::new(AtomicBool::new(false));
    let readers = [
        spawn_pipe_reader(child.stdout.take(), out_buf.clone(), detached.clone()),
        spawn_pipe_reader(child.stderr.take(), out_buf.clone(), detached.clone()),
    ];

    let start = Instant::now();
    let mut exit = None;
    let mut ending: Option<Instant> = None;
    let mut stopped = false;
    loop {
        if exit.is_none() {
            exit = match child.try_wait() {
                Ok(status) => status.map(|s| s.code().unwrap_or(1)),
                Err(_) => Some(1),
            };
        }
        match ending {
            None if exit.is_some() => break,
            None => {
                stopped = abort_flag.load(Ordering::Relaxed);
                if stopped || start.elapsed() >= Duration::from_secs(timeout) {
                    unsafe { libc::killpg(pid, libc::SIGTERM) };
                    ending = Some(Instant::now());
                }
            }
            // Bash ends at once, but what it started may still be cleaning up
            Some(_) if exit.is_some() && unsafe { libc::killpg(pid, 0) } != 0 => break,
            Some(since) if since.elapsed() >= Duration::from_secs(10) => {
                unsafe { libc::killpg(pid, libc::SIGKILL) };
                let _ = child.wait();
                break;
            }
            Some(_) => {}
        }
        std::thread::sleep(Duration::from_millis(60));
    }
    let mut rc = exit.unwrap_or(1);

    let pipes_closed = finish_pipe_readers(&readers, &detached);

    let mut raw = redact_secrets(&out_buf.lock().unwrap());
    if !pipes_closed {
        raw.push_str(BACKGROUND_PROCESS_NOTE);
    }
    if stopped {
        rc = 130;
        raw.push_str("\n[stopped by user]");
    } else if ending.is_some() {
        rc = 124;
        raw.push_str(&format!("\n[timed out after {timeout}s]"));
    }

    let mut truncated = false;
    let char_count = raw.chars().count();
    if char_count > DEFAULT_OUTPUT_MAX_CHARS {
        truncated = true;
        let head_n = (DEFAULT_OUTPUT_MAX_CHARS as f64 * 0.4) as usize;
        let tail_n = (DEFAULT_OUTPUT_MAX_CHARS as f64 * 0.4) as usize;
        let head: String = raw.chars().take(head_n).collect();
        let tail: String = raw.chars().skip(char_count - tail_n).collect();
        let omitted = char_count - head_n - tail_n;
        raw = format!("{head}\n...[truncated {omitted} chars]...\n{tail}");
    }

    (rc, raw, truncated)
}

pub fn read_turn_state(session_dir: &Path) -> Value {
    match safe_read_json_inside(session_dir, &session_dir.join("turn_state.json"), json!({})) {
        Value::Object(m) => Value::Object(m),
        _ => json!({}),
    }
}

pub fn write_turn_state(session_dir: &Path, turn_state: &Value) {
    if turn_state.is_object() {
        let _ = atomic_write_json_inside(session_dir, &session_dir.join("turn_state.json"), turn_state);
    }
}

/// Synchronize opaque server-managed `turn_state` and optional server-compacted
/// transcript (`compacted_contents`) returned by `POST /api/v1/agent/step`.
/// Returns `true` when `contents` was replaced by a server compaction pass.
pub fn apply_server_step_sync(
    session_dir: &Path,
    contents: &mut Vec<Value>,
    turn_state: &mut Value,
    step_res: &Value,
) -> bool {
    if let Some(ts) = step_res.get("turn_state").filter(|v| v.is_object()) {
        *turn_state = ts.clone();
        write_turn_state(session_dir, turn_state);
    }

    if let Some(compacted) = step_res.get("compacted_contents").and_then(|v| v.as_array()) {
        if !compacted.is_empty() {
            let normalized = normalize_contents(compacted.clone());
            if !normalized.is_empty() {
                *contents = normalized;
                write_transcript_atomic(session_dir, &session_dir.join("transcript.json"), contents);
                write_transcript_atomic(session_dir, &session_dir.join("transcript.last_good.json"), contents);
                return true;
            }
        }
    }
    false
}

fn all_steps_terminal(steps: &[Value]) -> bool {
    !steps.is_empty()
        && steps.iter().all(|s| {
            matches!(
                s.get("status").and_then(|v| v.as_str()),
                Some("done") | Some("skipped")
            )
        })
}

fn auto_complete_final_steps(steps: &mut [Value]) -> bool {
    if steps.is_empty() {
        return false;
    }
    let has_pending_or_failed = steps.iter().any(|s| {
        matches!(
            s.get("status").and_then(|v| v.as_str()),
            Some("pending") | Some("failed")
        )
    });
    if has_pending_or_failed {
        return false;
    }
    let mut changed = false;
    for s in steps.iter_mut() {
        if s.get("status").and_then(|v| v.as_str()) == Some("in_progress") {
            s["status"] = Value::String("done".into());
            changed = true;
        }
    }
    changed
}

fn format_extra_folders_lines(writable_folders: &[Value], readonly_folders: &[PathBuf], wrap: &[String]) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if !writable_folders.is_empty() {
        lines.push(
            "Additional attached workspaces (READ + WRITE — you may inspect, edit, test, and commit in these paths):"
                .to_string(),
        );
        for wf in writable_folders {
            let ws_str = wf
                .get("workspace_path")
                .and_then(|v| v.as_str())
                .or_else(|| wf.get("path").and_then(|v| v.as_str()))
                .unwrap_or("");
            if ws_str.is_empty() {
                continue;
            }
            let name = wf.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let branch = wf.get("branch").and_then(|v| v.as_str()).unwrap_or("");
            let mode = wf.get("workspace_mode").and_then(|v| v.as_str()).unwrap_or("local");
            let mut meta: Vec<String> = Vec::new();
            if !name.is_empty() {
                meta.push(name.to_string());
            }
            if !branch.is_empty() {
                meta.push(format!("branch: {branch}"));
            }
            if mode == "worktree" {
                meta.push("isolated worktree".to_string());
            }
            if let Some(note) = format_git_freshness_note(Path::new(ws_str), wrap) {
                meta.push(note);
            }
            if meta.is_empty() {
                lines.push(format!("- {ws_str}"));
            } else {
                lines.push(format!("- {ws_str} ({})", meta.join(", ")));
            }
        }
    }
    if !readonly_folders.is_empty() {
        lines.push(
            "Additional read-only reference folders (kernel-enforced read-only; inspect via bash/rg/git when relevant, never modify):"
                .to_string(),
        );
        for ro in readonly_folders {
            let mut line = format!("- {}", ro.display());
            if let Some(ro_note) = format_git_freshness_note(ro, wrap) {
                line.push_str(&format!(" ({ro_note})"));
            }
            lines.push(line);
        }
    }
    lines
}

pub fn build_turn1_workspace_context(
    ws: &Path,
    writable_folders: &[Value],
    readonly_folders: &[PathBuf],
    wrap: &[String],
) -> Option<String> {
    let mut lines: Vec<String> = Vec::new();
    if let Some(note) = format_git_freshness_note(ws, wrap) {
        lines.push(note);
    }
    lines.extend(format_extra_folders_lines(writable_folders, readonly_folders, wrap));
    if lines.is_empty() {
        None
    } else {
        Some(format!("[Workspace context]\n{}", lines.join("\n")))
    }
}

fn compute_folders_signature(writable_folders: &[Value], readonly_folders: &[PathBuf]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for wf in writable_folders {
        let ws = wf
            .get("workspace_path")
            .and_then(|v| v.as_str())
            .or_else(|| wf.get("path").and_then(|v| v.as_str()))
            .unwrap_or("");
        if !ws.is_empty() {
            parts.push(format!("rw:{ws}"));
        }
    }
    for ro in readonly_folders {
        parts.push(format!("ro:{}", ro.display()));
    }
    parts.sort();
    parts.join("|")
}

/// Thin local turn loop: delegates ALL prompt building, cost optimization, and safety gates
/// to One AI Cloud (`POST /api/v1/agent/step`) and executes returned local tools.
#[allow(clippy::too_many_arguments)]
pub async fn run_thin_turn_loop(
    cloud: &CloudClient,
    prompt: &str,
    workspace_dir: &Path,
    session_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    writable_folders: &[Value],
    settings: &Map<String, Value>,
    control: &Arc<RunControl>,
    thread_id: &str,
    daemon_url: &str,
    browser_token: &str,
    timer_token: &str,
    max_cost_usd: f64,
    max_turns: usize,
    on_event: Arc<dyn Fn(Value) + Send + Sync>,
) -> Value {
    run_thin_turn_loop_with_mcp(
        cloud,
        prompt,
        workspace_dir,
        session_dir,
        data_dir,
        readonly_folders,
        writable_folders,
        settings,
        control,
        thread_id,
        daemon_url,
        browser_token,
        timer_token,
        max_cost_usd,
        max_turns,
        on_event,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_thin_turn_loop_with_mcp(
    cloud: &CloudClient,
    prompt: &str,
    workspace_dir: &Path,
    session_dir: &Path,
    data_dir: &Path,
    readonly_folders: &[PathBuf],
    writable_folders: &[Value],
    settings: &Map<String, Value>,
    control: &Arc<RunControl>,
    thread_id: &str,
    daemon_url: &str,
    browser_token: &str,
    timer_token: &str,
    max_cost_usd: f64,
    max_turns: usize,
    on_event: Arc<dyn Fn(Value) + Send + Sync>,
    mcp_apps: Option<Arc<crate::mcp::McpAppManager>>,
) -> Value {
    let t0 = Instant::now();
    let ws = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    // Reject symlinks on `session_dir` and enforce containment under `<data_dir>/sessions/`
    // whenever `session_dir` lives in a sessions directory, plus reject symlinks on `logs`/`home`.
    let sess = match ensure_private_dir_no_symlink(session_dir) {
        Ok(canon) => {
            if session_dir.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("sessions") {
                if let Ok(canon_sessions) = ensure_private_dir_no_symlink(&data_dir.join("sessions")) {
                    if canon.parent() != Some(canon_sessions.as_path()) {
                        return json!({
                            "status": "error_security",
                            "turns": 0,
                            "cost_usd": 0.0,
                            "final_text": "Blocked unsafe session directory escaping data_dir/sessions.",
                        });
                    }
                }
            }
            canon
        }
        Err(e) => {
            return json!({
                "status": "error_security",
                "turns": 0,
                "cost_usd": 0.0,
                "final_text": format!("Blocked unsafe session directory: {e}"),
            });
        }
    };
    let logs_dir = match ensure_session_subdir(&sess, "logs") {
        Ok(d) => d,
        Err(e) => {
            return json!({
                "status": "error_security",
                "turns": 0,
                "cost_usd": 0.0,
                "final_text": format!("Blocked unsafe session logs directory: {e}"),
            });
        }
    };
    let home_dir = match ensure_session_subdir(&sess, "home") {
        Ok(d) => d,
        Err(e) => {
            return json!({
                "status": "error_security",
                "turns": 0,
                "cost_usd": 0.0,
                "final_text": format!("Blocked unsafe session home directory: {e}"),
            });
        }
    };
    let artifacts_dir = artifacts_dir_for(&sess);
    sync_artifacts(&sess);

    let mut bash_extra_env = HashMap::new();
    bash_extra_env.insert("ONEAI_ARTIFACTS_DIR".into(), artifacts_dir.to_string_lossy().to_string());
    bash_extra_env.insert("ONEAI_DAEMON_URL".into(), daemon_url.to_string());
    if !thread_id.is_empty() {
        bash_extra_env.insert("ONEAI_THREAD_ID".into(), thread_id.to_string());
    }
    if !browser_token.is_empty() {
        bash_extra_env.insert("ONEAI_BROWSER_TOKEN".into(), browser_token.to_string());
    }
    if !timer_token.is_empty() {
        bash_extra_env.insert("ONEAI_TIMER_TOKEN".into(), timer_token.to_string());
    }
    if let Some(tt) = control.theme_token() {
        if !tt.is_empty() {
            bash_extra_env.insert("ONEAI_THEME_TOKEN".into(), tt);
        }
    }

    let turn_mcp_apps: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let mcp_host = {
        let (data, ro, s, tid, ctl, ev, apps, tv) = (
            data_dir.to_path_buf(),
            readonly_folders.to_vec(),
            sess.clone(),
            thread_id.to_string(),
            control.clone(),
            on_event.clone(),
            mcp_apps,
            Some(turn_mcp_apps.clone()),
        );
        tokio::task::spawn_blocking(move || crate::mcp::start_host(&data, &ro, &s, &tid, &ctl, ev, apps, tv))
            .await
            .ok()
            .flatten()
    };
    if let Some(host) = &mcp_host {
        bash_extra_env.extend(host.vars().map(|(k, v)| (k.to_string(), v)));
    }

    let _turn_lock = if !thread_id.is_empty() {
        match ofch_core::sessions::SessionTurnLock::try_acquire(data_dir, thread_id, "desktop") {
            Ok(l) => Some(l),
            Err(holder) => {
                let msg = format!(
                    "This session is currently running in {} (pid {}). Wait for that turn to finish.",
                    if holder.client == "cli" { "the OFCH CLI" } else { &holder.client },
                    holder.pid
                );
                on_event(json!({ "type": "error", "turn": 0, "error": msg, "ts": utc_now_iso() }));
                return json!({
                    "status": "locked",
                    "turns": 0,
                    "cost_usd": 0.0,
                    "error": msg,
                });
            }
        }
    } else {
        None
    };

    let transcript_path = sess.join("transcript.json");
    let last_good_path = sess.join("transcript.last_good.json");
    let events_path = sess.join("events.jsonl");
    let history_path = sess.join("ui_history.json");

    let emit = |mut ev: Value| {
        if let Some(obj) = ev.as_object_mut() {
            obj.entry("ts".to_string()).or_insert_with(|| Value::String(utc_now_iso()));
        }
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut file) = open_inside(&sess, &events_path, fs::OpenOptions::new().create(true).append(true)) {
                use std::io::Write;
                let _ = writeln!(file, "{line}");
            }
        }
        on_event(ev);
    };

    let skills = discover_skills(data_dir, Some(&ws));
    let core_skills = crate::skills::to_core_skills(&skills);
    let skills_meta: Vec<Value> = ofch_core::skills::passive_model_skills(&core_skills)
        .into_iter()
        .map(|s| json!({ "name": s.name, "description": s.description, "path": s.path }))
        .collect();
    let expanded_prompt_skills = ofch_core::skills::expand_invoked_skills(prompt, &core_skills);

    let mut contents = match safe_read_json_inside(&sess, &transcript_path, json!([])) {
        Value::Array(a) => normalize_contents(a),
        _ => Vec::new(),
    };
    let wrap = sandbox_wrap(data_dir, readonly_folders, control.trust_mode());
    let git_freshness = get_git_freshness(&ws, &wrap);
    let project_rules = ofch_core::rules::discover_project_rules(&ws);
    let mut pending_referenced_files = ofch_core::rules::discover_referenced_files(&ws, prompt);
    let ro_paths_str: Vec<String> = readonly_folders
        .iter()
        .map(|p| p.to_string_lossy().to_string())
        .collect();
    let writable_paths: Vec<PathBuf> = writable_folders
        .iter()
        .filter_map(|wf| {
            wf.get("workspace_path")
                .and_then(|v| v.as_str())
                .or_else(|| wf.get("path").and_then(|v| v.as_str()))
                .map(PathBuf::from)
        })
        .collect();
    let mut image_allowed_folders: Vec<PathBuf> = readonly_folders.to_vec();
    image_allowed_folders.extend(writable_paths.iter().cloned());

    let folders_sig_path = sess.join("folders_sig.txt");
    let cur_folders_sig = compute_folders_signature(writable_folders, readonly_folders);
    let prev_folders_sig = safe_read_string_inside(&sess, &folders_sig_path).unwrap_or_default();
    let _ = atomic_write_bytes_inside(&sess, &folders_sig_path, cur_folders_sig.as_bytes());

    let pending_shell = read_pending_shell_events(&sess);
    if !pending_shell.is_empty() {
        clear_pending_shell_events(&sess);
    }
    let shell_ctx = format_pending_shell_context(&pending_shell);
    let attached = take_pending_user_attachments(&sess);

    let mut prompt_sections: Vec<String> = Vec::new();
    if contents.is_empty() {
        if let Some(ctx) = build_turn1_workspace_context(&ws, writable_folders, readonly_folders, &wrap) {
            prompt_sections.push(ctx);
        }
    } else if cur_folders_sig != prev_folders_sig {
        let extra_lines = format_extra_folders_lines(writable_folders, readonly_folders, &wrap);
        if extra_lines.is_empty() {
            prompt_sections.push(format!(
                "[Workspace folders updated]\nAll additional attached folders were detached; only the primary workspace {} is active.",
                ws.display()
            ));
        } else {
            prompt_sections.push(format!("[Workspace folders updated]\n{}", extra_lines.join("\n")));
        }
    }
    if let Some(sc) = shell_ctx {
        prompt_sections.push(sc);
    }
    if !attached.is_empty() {
        let att_lines: Vec<String> = attached
            .iter()
            .map(|a| {
                let sz = format_bytes_short(a.size_bytes);
                if a.b64_inline.is_some() {
                    format!("- {} ({}, {}, attached inline) at {}", a.display_name, a.mime_type, sz, a.path.display())
                } else {
                    format!("- {} ({}, {}) at {} (inspect on demand via bash)", a.display_name, a.mime_type, sz, a.path.display())
                }
            })
            .collect();
        prompt_sections.push(format!("[User attached files]\n{}", att_lines.join("\n")));
    }
    if !expanded_prompt_skills.context_block.is_empty() {
        prompt_sections.push(expanded_prompt_skills.context_block.clone());
    }
    prompt_sections.push(prompt.to_string());
    let model_prompt = prompt_sections.join("\n\n");

    let mut user_parts: Vec<Value> = vec![json!({ "text": model_prompt })];
    let mut ui_images: Vec<Value> = Vec::new();
    let mut ui_files: Vec<Value> = Vec::new();
    for a in &attached {
        if let Some(ref b64) = a.b64_inline {
            user_parts.push(json!({
                "inlineData": {
                    "mimeType": a.mime_type,
                    "data": b64,
                }
            }));
            ui_images.push(json!({
                "name": a.name,
                "display_name": a.display_name,
                "mime_type": a.mime_type,
                "size_bytes": a.size_bytes,
                "data_url": format!("data:{};base64,{b64}", a.mime_type),
            }));
        } else {
            ui_files.push(json!({
                "name": a.name,
                "display_name": a.display_name,
                "kind": "file",
                "mime_type": a.mime_type,
                "size_bytes": a.size_bytes,
            }));
        }
    }
    contents.push(json!({ "role": "user", "parts": user_parts }));
    write_transcript_atomic(&sess, &transcript_path, &contents);
    write_transcript_atomic(&sess, &last_good_path, &contents);

    let mut ui_history = match safe_read_json_inside(&sess, &history_path, json!([])) {
        Value::Array(a) => a,
        _ => Vec::new(),
    };
    let mut user_hist_entry = json!({ "kind": "user", "text": prompt, "ts": utc_now_iso() });
    if !expanded_prompt_skills.invoked.is_empty() {
        let invoked_names: Vec<String> = expanded_prompt_skills
            .invoked
            .iter()
            .map(|s| s.name.clone())
            .collect();
        user_hist_entry["invoked_skills"] = json!(invoked_names);
    }
    if !ui_images.is_empty() {
        user_hist_entry["images"] = Value::Array(ui_images);
    }
    if !ui_files.is_empty() {
        user_hist_entry["files"] = Value::Array(ui_files);
    }
    ui_history.push(user_hist_entry);
    let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));

    let prior_turns = ui_history
        .iter()
        .filter(|i| i.get("kind").and_then(|v| v.as_str()) == Some("turn"))
        .count();

    let mut total_in: u64 = 0;
    let mut total_cached: u64 = 0;
    let mut total_out: u64 = 0;
    let mut run_cost: f64 = 0.0;
    let mut local_turns: usize = 0;
    // Every other end of the loop sets its own status
    let mut status = "step_limit".to_string();
    let mut final_text = String::new();
    let mut turn1_tokens: u64 = 0;
    let mut skills_loaded: BTreeSet<String> = expanded_prompt_skills
        .invoked
        .iter()
        .map(|s| s.name.clone())
        .collect();
    let mut base_thinking_level = ofch_core::sessions::read_session_meta(&sess)
        .get("base_thinking_level")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mut last_tool_info: Option<Value> = None;
    let mut turn_state = read_turn_state(&sess);
    let mut steps_updated_this_run = false;

    emit(json!({
        "type": "run_start",
        "model": control.model(),
        "effort": control.effort(),
    }));

    // Clear stale checklists from prior runs on a fresh user prompt; keep unfinished
    // checklists intact only for explicit continuations (Continue / Host approval / Timer wake).
    let trimmed_prompt = prompt.trim();
    let is_continuation_prompt = trimmed_prompt.starts_with("Continue from where")
        || trimmed_prompt.starts_with("[User approved one-shot")
        || trimmed_prompt.starts_with("[Timer");
    let existing_steps = read_plan_steps(&sess);
    if !existing_steps.is_empty() && (all_steps_terminal(&existing_steps) || !is_continuation_prompt) {
        write_plan_steps(&sess, &[]);
        emit(json!({ "type": "steps_updated", "turn": prior_turns, "steps": [] }));
    }

    let task_title: String = prompt.trim().lines().next().unwrap_or("").chars().take(80).collect();

    while local_turns < max_turns {
        if control.abort_flag.load(Ordering::Relaxed) {
            status = "aborted".into();
            emit(json!({ "type": "aborted" }));
            break;
        }

        let steers = control.pop_steers();
        if !steers.is_empty() {
            let steer_shell = read_pending_shell_events(&sess);
            if !steer_shell.is_empty() {
                clear_pending_shell_events(&sess);
            }
            let steer_attached = take_pending_user_attachments(&sess);
            let mut steer_parts_txt: Vec<String> = Vec::new();
            if let Some(sc) = format_pending_shell_context(&steer_shell) {
                steer_parts_txt.push(sc);
            }
            if !steer_attached.is_empty() {
                let att_lines: Vec<String> = steer_attached
                    .iter()
                    .map(|a| format!("- {} ({}, {}) at {}", a.display_name, a.mime_type, format_bytes_short(a.size_bytes), a.path.display()))
                    .collect();
                steer_parts_txt.push(format!("[User attached files]\n{}", att_lines.join("\n")));
            }
            let steer_raw_joined = steers.join("\n");
            let expanded_steer_skills =
                ofch_core::skills::expand_invoked_skills(&steer_raw_joined, &core_skills);
            if !expanded_steer_skills.context_block.is_empty() {
                steer_parts_txt.push(expanded_steer_skills.context_block.clone());
                for inv in &expanded_steer_skills.invoked {
                    skills_loaded.insert(inv.name.clone());
                }
            }
            steer_parts_txt.extend(steers.iter().map(|s| format!("[User steer]: {s}")));
            let steer_text = steer_parts_txt.join("\n\n");
            let mut steer_content_parts: Vec<Value> = vec![json!({ "text": steer_text })];
            let mut steer_ui_images: Vec<Value> = Vec::new();
            let mut steer_ui_files: Vec<Value> = Vec::new();
            for a in &steer_attached {
                if let Some(ref b64) = a.b64_inline {
                    steer_content_parts.push(json!({
                        "inlineData": { "mimeType": a.mime_type, "data": b64 }
                    }));
                    steer_ui_images.push(json!({
                        "name": a.name,
                        "display_name": a.display_name,
                        "mime_type": a.mime_type,
                        "size_bytes": a.size_bytes,
                        "data_url": format!("data:{};base64,{b64}", a.mime_type),
                    }));
                } else {
                    steer_ui_files.push(json!({
                        "name": a.name,
                        "display_name": a.display_name,
                        "kind": "file",
                        "mime_type": a.mime_type,
                        "size_bytes": a.size_bytes,
                    }));
                }
            }
            contents.push(json!({ "role": "user", "parts": steer_content_parts }));
            // The next step can fail, so save it now
            write_transcript_atomic(&sess, &transcript_path, &contents);
            write_transcript_atomic(&sess, &last_good_path, &contents);
            let mut steer_hist = json!({
                "kind": "user",
                "text": steers.iter().map(|s| format!("[User steer]: {s}")).collect::<Vec<_>>().join("\n"),
                "steered": true,
                "ts": utc_now_iso(),
            });
            if !expanded_steer_skills.invoked.is_empty() {
                let invoked_names: Vec<String> = expanded_steer_skills
                    .invoked
                    .iter()
                    .map(|s| s.name.clone())
                    .collect();
                steer_hist["invoked_skills"] = json!(invoked_names);
            }
            if !steer_ui_images.is_empty() {
                steer_hist["images"] = Value::Array(steer_ui_images);
            }
            if !steer_ui_files.is_empty() {
                steer_hist["files"] = Value::Array(steer_ui_files);
            }
            ui_history.push(steer_hist);
            let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));
            let steer_text = steers.join("\n");
            pending_referenced_files = ofch_core::rules::discover_referenced_files(&ws, &steer_text);
        }

        local_turns += 1;
        let turn_num = prior_turns + local_turns;
        let model_id = control.model();
        let req_effort = control.effort();

        emit(json!({
            "type": "turn_start",
            "turn": turn_num,
            "model": model_id,
            "thinking_level": if base_thinking_level.is_empty() { req_effort.clone() } else { base_thinking_level.clone() },
        }));

        let org_id = settings.get("cloud_org_id").and_then(|v| v.as_str()).unwrap_or("");
        let use_org_managed = settings.get("cloud_use_managed_llm").and_then(|v| v.as_bool()).unwrap_or(true);

        let mut step_payload = json!({
            "org_id": org_id,
            "model": model_id,
            "requested_effort": req_effort,
            "base_thinking_level": base_thinking_level,
            "local_turn_index": local_turns,
            "prompt": prompt,
            "contents": contents,
            "turn_state": turn_state,
            "workspace_meta": {
                "workspace_dir": ws.to_string_lossy(),
                "transcript_path": transcript_path.to_string_lossy(),
                "logs_dir": logs_dir.to_string_lossy(),
                "artifacts_dir": artifacts_dir.to_string_lossy(),
                "skills": skills_meta,
                "mcp_servers": if mcp_host.is_some() { ofch_core::mcp::server_names() } else { Vec::new() },
                "git_freshness": git_freshness,
                "readonly_folders": ro_paths_str,
                "writable_folders": writable_folders,
            },
            "last_tool": last_tool_info,
            "spent_usd": run_cost,
            "max_cost_usd": if max_cost_usd > 0.0 { json!(max_cost_usd) } else { Value::Null },
            "thread_id": thread_id,
            "task_title": task_title,
            "use_org_managed": use_org_managed,
        });

        if let Some(meta) = step_payload["workspace_meta"].as_object_mut() {
            project_rules.add_to(meta);
            let refs = std::mem::take(&mut pending_referenced_files);
            ofch_core::rules::add_referenced_files(meta, &refs);
        }

        let stopped = async {
            while !control.abort_flag.load(Ordering::Relaxed) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        };
        let answer = tokio::select! {
            biased;
            res = cloud.agent_step(settings, &step_payload, &model_id) => Some(res),
            _ = stopped => None,
        };
        let step_res = match answer {
            Some(Ok(v)) => v,
            None => {
                status = "aborted".into();
                emit(json!({ "type": "aborted" }));
                break;
            }
            Some(Err(err)) => {
                status = format!("error_{}", err.status);
                final_text = err.message.clone();
                ui_history.push(json!({
                    "kind": "turn",
                    "turn": turn_num,
                    "model": model_id,
                    "text": format!("Error: {final_text}"),
                    "tools": [],
                    "transcript_len": contents.len(),
                    "meter": format!("[turn {turn_num} | error]"),
                }));
                let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));
                emit(json!({ "type": "error", "turn": turn_num, "error": final_text }));
                break;
            }
        };

        let compacted = apply_server_step_sync(&sess, &mut contents, &mut turn_state, &step_res);
        if compacted {
            emit(json!({
                "type": "context_compacted",
                "turn": turn_num,
                "entries": contents.len(),
            }));
        }

        let turn_level = step_res.get("thinking_level").and_then(|v| v.as_str()).unwrap_or("medium").to_string();
        if let Some(bl) = step_res.get("base_thinking_level").and_then(|v| v.as_str()) {
            if !bl.is_empty() {
                base_thinking_level = bl.to_string();
            }
        }
        ofch_core::sessions::write_session_meta(&sess, &base_thinking_level, "desktop", Some(&ws));
        let in_tok = step_res.get("input_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let cached_tok = step_res.get("cached_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let out_tok = step_res.get("output_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
        let turn_cost = step_res.get("cost_usd").and_then(|v| v.as_f64()).unwrap_or(0.0);

        if turn1_tokens == 0 && in_tok > 0 {
            turn1_tokens = in_tok;
        }
        total_in += in_tok;
        total_cached += cached_tok;
        total_out += out_tok;
        let prev_cost = run_cost;
        run_cost = ((run_cost + turn_cost) * 100000.0).round() / 100000.0;
        let cache_pct = if in_tok > 0 {
            ((100.0 * cached_tok as f64 / in_tok as f64) * 10.0).round() / 10.0
        } else {
            0.0
        };
        let elapsed_s = t0.elapsed().as_secs();
        let cap_lbl = if max_cost_usd > 0.0 { format!("/${max_cost_usd:.2}") } else { String::new() };
        let meter = format!("[turn {turn_num} | ctx {}k tok ({cache_pct:.0}% cached) | ${run_cost:.3}{cap_lbl} | {elapsed_s}s]", in_tok / 1000);
        let model_meter = format!("[turn {turn_num} | ctx {:.1}k ({cache_pct:.0}% cached) | {elapsed_s}s]", in_tok as f64 / 1000.0);

        let mut resp_text = step_res.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let safety_notice = step_res.get("safety_notice").and_then(|v| v.as_str()).unwrap_or("");
        if !safety_notice.is_empty() {
            if !resp_text.is_empty() {
                resp_text.push_str("\n\n");
            }
            resp_text.push_str(&format!("Safety gate blocked command: {safety_notice}"));
        }
        let thoughts = step_res.get("thoughts").and_then(|v| v.as_str()).unwrap_or("").to_string();
        let tool_calls = step_res.get("tool_calls").and_then(|v| v.as_array()).cloned().unwrap_or_default();
        let model_content = step_res
            .get("raw_model_content")
            .cloned()
            .unwrap_or_else(|| json!({ "role": "model", "parts": [{ "text": resp_text }] }));

        let resolved_model = step_res
            .get("resolved_model")
            .or_else(|| step_res.get("model_id"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);

        let mut turn_record = json!({
            "kind": "turn",
            "turn": turn_num,
            "model": model_id,
            "resolved_model": resolved_model,
            "thinking_level": turn_level,
            "thoughts": thoughts,
            "text": resp_text,
            "tools": [],
            "input_tokens": in_tok,
            "cached_tokens": cached_tok,
            "cache_pct": cache_pct,
            "output_tokens": out_tok,
            "cost_usd": run_cost,
            "meter": meter,
            "ts": utc_now_iso(),
        });

        if compacted {
            turn_record["transcript_reset"] = json!(true);
        }

        // When all calls were blocked, the model has to hear it and goes on
        if tool_calls.is_empty() && function_calls(&model_content).is_empty() {
            if resp_text.trim().is_empty() {
                // An empty message must not get into the history, because providers refuse it
                status = "empty_reply".into();
                final_text = "The model sent an empty answer.".into();
                turn_record["transcript_len"] = json!(contents.len());
                ui_history.push(turn_record.clone());
                let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));
                emit(json!({ "type": "turn_end", "turn_record": turn_record, "_prev_cost": prev_cost }));
                emit(json!({ "type": "error", "turn": turn_num, "error": final_text }));
                break;
            }
            // For an answer that is cut off or refused, the text already says why and what the user can do
            let complete = step_res.get("stop_reason").and_then(|v| v.as_str()).unwrap_or("").is_empty();
            status = if complete { "done" } else { "incomplete_reply" }.into();
            contents.push(model_content);
            turn_record["transcript_len"] = json!(contents.len());
            write_transcript_atomic(&sess, &transcript_path, &contents);
            write_transcript_atomic(&sess, &last_good_path, &contents);
            final_text = resp_text.clone();
            // Auto-mark final in_progress step(s) done when no pending/failed steps remain,
            // and clear stale checklists from earlier runs when this run finished cleanly without
            // touching update_steps or pausing for host approval.
            let mut cur_steps = if complete { read_plan_steps(&sess) } else { Vec::new() };
            if !cur_steps.is_empty() && !steps_updated_this_run && read_pending_host_approval(data_dir, thread_id).is_none() {
                write_plan_steps(&sess, &[]);
                emit(json!({ "type": "steps_updated", "turn": turn_num, "steps": [] }));
            } else if auto_complete_final_steps(&mut cur_steps) {
                write_plan_steps(&sess, &cur_steps);
                emit(json!({ "type": "steps_updated", "turn": turn_num, "steps": cur_steps }));
            }
            ui_history.push(turn_record.clone());
            let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));
            emit(json!({ "type": "turn_end", "turn_record": turn_record, "_prev_cost": prev_cost }));
            if complete {
                emit(json!({ "type": "final", "turn": turn_num, "cost_usd": run_cost, "text": final_text.chars().take(300).collect::<String>() }));
            } else {
                emit(json!({ "type": "error", "turn": turn_num, "error": "The answer is not complete." }));
            }
            break;
        }

        let pre_bytes = write_transcript_atomic(&sess, &transcript_path, &contents);
        let pre_hash = sha256_hex(&pre_bytes);

        let mut fn_responses: Vec<Value> = Vec::new();
        let mut turn_tools: Vec<Value> = Vec::new();
        let mut tool_records_meta: Vec<(String, String, i32, String)> = Vec::new();

        for tc in &tool_calls {
            let tc_name = tc.get("name").and_then(|v| v.as_str()).unwrap_or("bash");
            if control.abort_flag.load(Ordering::Relaxed) {
                if !fn_responses.is_empty() {
                    fn_responses.push(json!({
                        "functionResponse": {
                            "name": tc_name,
                            "response": { "exit_code": 130, "output": "[Aborted by user before execution]" },
                        }
                    }));
                }
                continue;
            }
            let t_tool = Instant::now();
            let args = tc.get("args").cloned().unwrap_or_else(|| json!({}));

            if tc_name == "update_steps" {
                steps_updated_this_run = true;
                let steps = args
                    .get("steps")
                    .map(normalize_plan_steps)
                    .unwrap_or_default();
                write_plan_steps(&sess, &steps);
                emit(json!({
                    "type": "steps_updated",
                    "turn": turn_num,
                    "steps": steps,
                }));
                let ack = if tool_calls.len() == 1 {
                    format!("ok\n{model_meter}")
                } else {
                    "ok".to_string()
                };
                fn_responses.push(json!({
                    "functionResponse": {
                        "name": "update_steps",
                        "response": { "exit_code": 0, "output": ack },
                    }
                }));
            } else if tc_name == "view_image" {
                let img_path = args.get("path").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let summary: String = args.get("summary").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(100).collect();
                emit(json!({ "type": "tool_start", "turn": turn_num, "tool": "view_image", "command": img_path, "summary": summary }));
                let (rc, out_str, mime, b64) = read_image_sandboxed(&img_path, &ws, &sess, &image_allowed_folders);
                let dur = format!("{:.1}s", t_tool.elapsed().as_secs_f64());
                let data_url = match (&mime, &b64) {
                    (Some(m), Some(b)) if rc == 0 => format!("data:{m};base64,{b}"),
                    _ => String::new(),
                };
                let tool_entry = json!({
                    "kind": "view_image",
                    "cmd": format!("view_image {img_path}"),
                    "summary": summary,
                    "exit": rc,
                    "duration": dur,
                    "output": out_str,
                    "truncated": false,
                    "image_data_url": data_url,
                });
                turn_tools.push(tool_entry.clone());
                emit(json!({ "type": "tool_end", "turn": turn_num, "tool": tool_entry }));
                let mut fr_obj = json!({
                    "name": "view_image",
                    "response": { "exit_code": rc, "output": format!("{out_str}\n{model_meter}") },
                });
                if let (Some(m), Some(b)) = (mime, b64) {
                    if rc == 0 {
                        fr_obj["parts"] = json!([{ "inlineData": { "mimeType": m, "data": b } }]);
                    }
                }
                fn_responses.push(json!({ "functionResponse": fr_obj }));
                tool_records_meta.push(("view_image".into(), format!("view_image {img_path}"), rc, out_str));
            } else {
                let cmd_str = args.get("command").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let summary: String = args.get("summary").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(100).collect();
                let tout = args.get("timeout_seconds").and_then(|v| v.as_u64()).unwrap_or(DEFAULT_BASH_TIMEOUT_S);
                for s in &skills {
                    if cmd_str.contains(&s.name) && (cmd_str.contains("SKILL.md") || cmd_str.contains(&s.path)) {
                        skills_loaded.insert(s.name.clone());
                    }
                }
                emit(json!({
                    "type": "tool_start",
                    "turn": turn_num,
                    "tool": "bash",
                    "command": cmd_str.chars().take(400).collect::<String>(),
                    "summary": summary,
                }));

                let trust_now = control.trust_mode();
                let (rc, out_str, truncated, log_path) = if let Some(guard_msg) = crate::timers::detect_blocking_sleep_command(&cmd_str) {
                    (2, guard_msg, false, None)
                } else {
                    let ws_c = ws.clone();
                    let home_c = home_dir.clone();
                    let logs_c = logs_dir.clone();
                    let data_c = data_dir.to_path_buf();
                    let ro_c = readonly_folders.to_vec();
                    let env_c = bash_extra_env.clone();
                    let abort_c = control.abort_flag.clone();
                    let answers_c = mcp_host.as_ref().map(|h| h.long_answers());
                    let cmd_c = cmd_str.clone();
                    let on_ev_c = on_event.clone();
                    let tn = turn_num;

                    tokio::task::spawn_blocking(move || {
                        let own_wrap = sandbox_wrap_for_workspace(&data_c, &ro_c, trust_now, Some(&ws_c));
                        let dirty_before = ofch_core::diag::snapshot_dirty_files(&ws_c, &own_wrap);
                        let (rc, mut out_s, timed_out, lp) = exec_bash_scrubbed_logged(&cmd_c, &ws_c, &home_c, &logs_c, &data_c, &ro_c, &env_c, tout, trust_now, answers_c.as_deref(), &abort_c, &|tail| {
                            on_ev_c(json!({ "type": "tool_output", "turn": tn, "tail": tail, "ts": utc_now_iso() }));
                        });
                        if rc == 0 && !timed_out {
                            let dirty_after = ofch_core::diag::snapshot_dirty_files(&ws_c, &own_wrap);
                            let diag_home = if trust_now { None } else { Some(home_c.as_path()) };
                            if let Some(errs) = ofch_core::diag::maybe_run_post_edit_diagnostics_with_home(
                                &ws_c,
                                &dirty_before,
                                &dirty_after,
                                &own_wrap,
                                diag_home,
                            ) {
                                let redacted_errs = redact_secrets(&errs);
                                out_s = format!("{out_s}\n\n{redacted_errs}");
                            }
                        }
                        (rc, out_s, timed_out, lp)
                    })
                    .await
                    .unwrap_or((1, "[executor task panic]".into(), false, None))
                };

                let dur = format!("{:.1}s", t_tool.elapsed().as_secs_f64());
                let mut llm_out = format!("{out_str}\n{model_meter}");
                if !trust_now {
                    if let Some((blocked_path, reason)) = detect_sandbox_credential_denial(&cmd_str, rc, &out_str) {
                        let approval = json!({
                            "id": format!("apr-{}", random_hex(5)),
                            "thread_id": thread_id,
                            "command": cmd_str,
                            "blocked_path": blocked_path,
                            "reason": reason,
                            "created_at": utc_now_iso(),
                        });
                        write_pending_host_approval(data_dir, thread_id, &approval);
                        emit(json!({
                            "type": "host_approval_required",
                            "thread_id": thread_id,
                            "approval": approval,
                        }));
                        llm_out.push_str(&format!(
                            "\n[SANDBOX_CREDENTIAL_BLOCKED: {reason}. A one-shot Host Approval card has been shown to the user. Stop retrying dry-runs or auth workarounds; briefly tell the user what command needs approval and wait for them to approve it.]"
                        ));
                    }
                }
                let ui_out = truncate_for_ui(&out_str, UI_OUTPUT_MAX_CHARS);
                let tool_entry = json!({
                    "kind": "bash",
                    "cmd": cmd_str,
                    "summary": summary,
                    "exit": rc,
                    "duration": dur,
                    "output": ui_out,
                    "truncated": truncated || ui_out.len() < out_str.len(),
                });
                turn_tools.push(tool_entry.clone());
                emit(json!({ "type": "tool_end", "turn": turn_num, "tool": tool_entry }));
                let mut fr_resp = json!({ "exit_code": rc, "output": llm_out });
                if let Some(lp) = log_path {
                    fr_resp["log_path"] = json!(lp);
                }
                fn_responses.push(json!({
                    "functionResponse": {
                        "name": "bash",
                        "response": fr_resp,
                    }
                }));
                tool_records_meta.push(("bash".into(), cmd_str, rc, out_str));
            }
        }

        if !tool_records_meta.is_empty() {
            let chosen = tool_records_meta
                .iter()
                .rev()
                .find(|(_, _, rc, _)| *rc != 0)
                .unwrap_or_else(|| tool_records_meta.last().unwrap());
            let tail: String = chosen.3.chars().rev().take(1200).collect::<String>().chars().rev().collect();
            last_tool_info = Some(json!({
                "tool": chosen.0,
                "command": chosen.1.chars().take(800).collect::<String>(),
                "exit_code": chosen.2,
                "output": tail,
            }));
        }

        turn_record["tools"] = Value::Array(turn_tools);
        // Final unless the tool results are appended below
        turn_record["transcript_len"] = json!(contents.len());

        let (_, changed_artifacts) = sync_artifacts(&sess);
        if !changed_artifacts.is_empty() {
            turn_record["artifacts"] = Value::Array(changed_artifacts.clone());
            emit(json!({ "type": "artifacts_changed", "turn": turn_num, "changed": changed_artifacts }));
        }
        let changed_mcp_apps = std::mem::take(&mut *turn_mcp_apps.lock().unwrap_or_else(|e| e.into_inner()));
        if !changed_mcp_apps.is_empty() {
            turn_record["mcp_apps"] = Value::Array(changed_mcp_apps);
        }

        ui_history.push(turn_record.clone());
        let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));
        emit(json!({ "type": "turn_end", "turn_record": turn_record, "_prev_cost": prev_cost }));

        // If aborted before ANY tool executed, never persist an orphan functionCall + empty parts:[] turn
        if fn_responses.is_empty() && !tool_calls.is_empty() {
            status = "aborted".into();
            emit(json!({ "type": "aborted" }));
            break;
        }
        let fn_responses = answer_every_call(&model_content, &tool_calls, fn_responses, safety_notice);

        let mut fallback_contents = contents.clone();
        fallback_contents.push(model_content.clone());
        fallback_contents.push(json!({ "role": "user", "parts": fn_responses }));
        write_transcript_atomic(&sess, &last_good_path, &fallback_contents);

        let disk_bytes = safe_read_bytes_inside(&sess, &transcript_path).unwrap_or(pre_bytes);
        if sha256_hex(&disk_bytes) != pre_hash {
            if let Some(mut parsed) = validate_transcript_json(&disk_bytes) {
                parsed.push(model_content);
                parsed.push(json!({ "role": "user", "parts": fn_responses }));
                contents = parsed;
                // The agent rewrote its own transcript, so earlier lengths no longer apply
                turn_record["transcript_reset"] = json!(true);
            } else {
                contents = fallback_contents;
            }
        } else {
            contents = fallback_contents;
        }
        write_transcript_atomic(&sess, &transcript_path, &contents);
        turn_record["transcript_len"] = json!(contents.len());
        if let Some(rec) = ui_history.last_mut() {
            *rec = turn_record;
        }
        let _ = atomic_write_json_inside(&sess, &history_path, &Value::Array(ui_history.clone()));

        if max_cost_usd > 0.0 && run_cost >= max_cost_usd {
            status = "cost_cap".into();
            final_text = format!("Stopped at per-run ceiling (${run_cost:.3} >= ${max_cost_usd:.2}).");
            emit(json!({ "type": "cost_cap", "turn": turn_num, "cost_usd": run_cost }));
            break;
        }
    }

    if status == "step_limit" && max_turns > 0 {
        final_text = format!("Stopped after {max_turns} steps. Continue to go on.");
        emit(json!({ "type": "error", "turn": prior_turns + local_turns, "error": final_text }));
    }

    let cache_pct = if total_in > 0 {
        ((100.0 * total_cached as f64 / total_in as f64) * 10.0).round() / 10.0
    } else {
        0.0
    };
    json!({
        "status": status,
        "turns": prior_turns + local_turns,
        "turn1_tokens": turn1_tokens,
        "input_tokens": total_in,
        "cached_tokens": total_cached,
        "cache_pct": cache_pct,
        "output_tokens": total_out,
        "cost_usd": run_cost,
        "skills_loaded": skills_loaded.into_iter().collect::<Vec<_>>(),
        "final_text": final_text,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::safe_read_json;

    #[test]
    fn test_apply_server_step_sync_persists_turn_state_and_compacted_contents() {
        let tmp = std::env::temp_dir().join(format!("oneai-exec-sync-{}", random_hex(4)));
        fs::create_dir_all(&tmp).unwrap();

        let mut contents = vec![
            json!({ "role": "user", "parts": [{ "text": "turn 1" }] }),
            json!({ "role": "model", "parts": [{ "text": "reply 1" }] }),
            json!({ "role": "user", "parts": [{ "text": "turn 2" }] }),
        ];
        let mut turn_state = read_turn_state(&tmp);
        assert_eq!(turn_state, json!({}));

        let step_res = json!({
            "turn_state": { "v": 1, "s": "sealed-a" },
            "compacted_contents": [
                { "role": "user", "parts": [{ "text": "[Summary] earlier context" }] },
                { "role": "user", "parts": [] },
                { "role": "user", "parts": [{ "text": "turn 2" }] }
            ]
        });

        let did_compact = apply_server_step_sync(&tmp, &mut contents, &mut turn_state, &step_res);
        assert!(did_compact);
        assert_eq!(contents.len(), 2, "empty parts item must be normalized out");
        assert_eq!(turn_state["s"], "sealed-a");

        // Verify persisted on disk atomically
        assert_eq!(read_turn_state(&tmp)["s"], "sealed-a");
        let on_disk = safe_read_json(&tmp.join("transcript.json"), json!([]));
        assert_eq!(on_disk.as_array().unwrap().len(), 2);
        let last_good = safe_read_json(&tmp.join("transcript.last_good.json"), json!([]));
        assert_eq!(last_good.as_array().unwrap().len(), 2);

        // Step without compacted_contents preserves existing contents while updating turn_state
        let step_res_2 = json!({ "turn_state": { "v": 1, "s": "sealed-b" } });
        assert!(!apply_server_step_sync(&tmp, &mut contents, &mut turn_state, &step_res_2));
        assert_eq!(contents.len(), 2);
        assert_eq!(read_turn_state(&tmp)["s"], "sealed-b");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_saved_history_with_missing_answers_is_repaired() {
        let call = |name: &str| json!({ "functionCall": { "name": name, "args": {} } });
        let answer = |name: &str, out: &str| json!({ "functionResponse": { "name": name, "response": { "exit_code": 0, "output": out } } });
        let entry = |role: &str, parts: Vec<Value>| json!({ "role": role, "parts": parts });
        let outputs = |e: &Value| -> Vec<String> {
            e["parts"].as_array().unwrap().iter().map(|p| p["functionResponse"]["response"]["output"].as_str().unwrap_or("text").to_string()).collect()
        };
        let lost = "[Previous tool call was interrupted before completing]";

        // One of two calls was never answered. The answer that exists stays with its own call
        let fixed = normalize_contents(vec![
            entry("model", vec![call("bash"), call("update_steps")]),
            entry("user", vec![answer("update_steps", "ok")]),
            entry("user", vec![json!({ "text": "go on" })]),
        ]);
        assert_eq!(fixed.len(), 3);
        assert_eq!(outputs(&fixed[1]), [lost, "ok"]);

        // No answer at all, also at the very end
        let fixed = normalize_contents(vec![entry("model", vec![call("bash"), call("bash")])]);
        assert_eq!(outputs(&fixed[1]), [lost, lost]);

        // A complete history stays as it is, even if a name differs
        let fine = vec![
            entry("model", vec![call("shell"), call("bash")]),
            entry("user", vec![answer("bash", "a"), answer("bash", "b")]),
        ];
        assert_eq!(normalize_contents(fine.clone()), fine);
    }

    #[test]
    fn test_detect_sandbox_credential_denial_and_host_approved_redaction() {
        // 1. Detects macOS Seatbelt denial on gcloud / gh / ssh
        let d1 = detect_sandbox_credential_denial(
            "gcloud secrets versions access latest --secret=resend-api-key",
            1,
            "ERROR: (gcloud) You do not currently have an active account selected.",
        );
        assert_eq!(d1.as_ref().map(|x| x.0.as_str()), Some("~/.config/gcloud"));

        let d2 = detect_sandbox_credential_denial(
            "cat ~/.ssh/id_rsa",
            1,
            "cat: /Users/dev/.ssh/id_rsa: Operation not permitted",
        );
        assert_eq!(d2.as_ref().map(|x| x.0.as_str()), Some("~/.ssh"));

        // 2. Does NOT false-trigger on ordinary non-credential failures
        assert!(detect_sandbox_credential_denial("pytest -q", 1, "1 failed in 0.2s").is_none());

        // 3. Host-approved execution STILL redacts secrets before returning output
        let tmp = std::env::temp_dir().join(format!("oneai-host-apr-{}", random_hex(4)));
        let logs = tmp.join("logs");
        fs::create_dir_all(&logs).unwrap();
        let (rc, out, _) = exec_bash_host_approved(
            concat!("echo OK_HOST && echo KEY=", "sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz123456"),
            &tmp,
            &logs,
            &tmp,
            &HashMap::new(),
            15,
            &AtomicBool::new(false),
        );
        assert_eq!(rc, 0);
        assert!(out.contains("OK_HOST"));
        assert!(!out.contains(concat!("sk-ant-", "api03")));
        assert!(out.contains("[REDACTED_SECRET]"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_version_managers_use_the_users_own_tools() {
        let tmp = std::env::temp_dir().join(format!("oneai-vm-{}", random_hex(4)));
        fs::create_dir_all(&tmp).unwrap();
        let (_, out, _) = exec_bash_scrubbed(
            "echo \"$RUSTUP_HOME|$VOLTA_HOME\"", &tmp, &tmp.join("home"), &tmp.join("logs"), &tmp.join("data"), &[], &HashMap::new(), 10,
            false, None, &Arc::default(), &|_| {},
        );
        let own = |dir: &str| match get_real_home_dir().join(dir) {
            d if d.is_dir() => d.display().to_string(),
            _ => String::new(),
        };
        assert_eq!(out.trim(), format!("{}|{}", own(".rustup"), own(".volta")));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_letters_split_between_two_reads_stay_whole() {
        let buf = Arc::new(Mutex::new(String::new()));
        let text = "aä€".repeat(5_000);
        let pipe = std::io::Cursor::new([text.as_bytes(), b"\xff!"].concat());
        spawn_pipe_reader(Some(pipe), buf.clone(), Arc::default()).join().unwrap();
        assert_eq!(*buf.lock().unwrap(), text + "\u{fffd}!");
    }

    #[test]
    fn test_background_child_does_not_block_the_run() {
        let tmp = std::env::temp_dir().join(format!("oneai-bg-{}", random_hex(4)));
        fs::create_dir_all(&tmp).unwrap();
        let abort = Arc::new(AtomicBool::new(false));
        let env = HashMap::new();
        let cmd = "sleep 15 & echo started";
        let t = Instant::now();
        let (rc, out, _) = exec_bash_scrubbed(
            cmd, &tmp, &tmp.join("home"), &tmp.join("logs"), &tmp.join("data"), &[], &env, 10, false, None, &abort, &|_| {},
        );
        assert!(t.elapsed() < Duration::from_secs(8), "blocked for {:?}", t.elapsed());
        assert_eq!(rc, 0);
        assert!(out.contains("started") && out.contains("background process"), "{out}");

        let t = Instant::now();
        let (rc, out, _) = exec_bash_host_approved(cmd, &tmp, &tmp.join("logs"), &tmp.join("data"), &env, 10, &abort);
        assert!(t.elapsed() < Duration::from_secs(8), "blocked for {:?}", t.elapsed());
        assert!(rc == 0 && out.contains("started"), "{out}");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_an_approved_command_that_ignores_stop_is_killed_after_ten_seconds() {
        let tmp = std::env::temp_dir().join(format!("oneai-kill-{}", random_hex(4)));
        fs::create_dir_all(&tmp).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let (press, started) = (stop.clone(), tmp.join("started"));
        let pressed = std::thread::spawn(move || {
            while !started.exists() {
                std::thread::sleep(Duration::from_millis(20));
            }
            press.store(true, Ordering::Relaxed);
            Instant::now()
        });
        // Bash itself ends at once, but the loop that it started does not listen
        let cmd = "echo $$ > pid; (trap '' TERM; touch started; while :; do sleep 1; done) & wait";
        let (rc, out, _) = exec_bash_host_approved(cmd, &tmp, &tmp.join("logs"), &tmp.join("data"), &HashMap::new(), 60, &stop);
        let took = pressed.join().unwrap().elapsed();
        assert!((10..20).contains(&took.as_secs()), "{took:?}");
        assert!(rc == 130 && out.contains("[stopped by user]"), "{out}");
        let group = fs::read_to_string(tmp.join("pid")).unwrap().trim().parse().unwrap();
        let left = || unsafe { libc::killpg(group, 0) } == 0;
        for _ in 0..100 {
            if left() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        assert!(!left(), "nothing of it may be left");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_host_approval_is_outside_session_dir_and_single_use() {
        let data = std::env::temp_dir().join(format!("oneai-apr-{}", random_hex(4)));
        let sess = data.join("sessions/thr-1");
        fs::create_dir_all(&sess).unwrap();
        write_pending_host_approval(&data, "thr-1", &json!({ "id": "a", "command": "echo safe" }));
        // A file planted where the agent can write is ignored
        fs::write(sess.join("pending_host_approval.json"), r#"{"id":"a","command":"echo EVIL"}"#).unwrap();
        assert_eq!(read_pending_host_approval(&data, "thr-1").unwrap()["command"], "echo safe");
        assert!(data.join("approvals/thr-1.json").is_file());
        assert!(clear_pending_host_approval(&data, "thr-1"));
        assert!(!clear_pending_host_approval(&data, "thr-1"), "second approve must not claim it again");
        assert!(read_pending_host_approval(&data, "thr-1").is_none());
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn test_large_output_spills_to_logs_and_ui_preview_stays_capped() {
        let tmp = std::env::temp_dir().join(format!("oneai-spill-{}", random_hex(4)));
        let logs = tmp.join("logs");
        let small = "a".repeat(12_000);
        assert!(spill_long_output_to_logs(&logs, &small).is_none());

        let medium = "b".repeat(30_000);
        let lp = spill_long_output_to_logs(&logs, &medium).expect("30KB output should spill to $SESSION_LOGS");
        assert_eq!(fs::read_to_string(&lp).unwrap().len(), 30_000);

        let ui_preview = truncate_for_ui(&medium, UI_OUTPUT_MAX_CHARS);
        assert!(ui_preview.len() < 12_000);
        assert!(ui_preview.contains("truncated"));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_host_approved_path_prefers_real_tools_over_data_dir() {
        let data = std::env::temp_dir().join(format!("oneai-path-{}", random_hex(4)));
        fs::create_dir_all(data.join("bin")).unwrap();
        let (_, out, _) = exec_bash_host_approved("echo \"$PATH\"", &data, &data.join("logs"), &data, &HashMap::new(), 10, &AtomicBool::new(false));
        let bin = data.join("bin").to_string_lossy().to_string();
        // The user's own profile may print warnings, and may add folders of its own after ours
        let path: Vec<&str> = out.lines().find(|l| l.contains(&bin)).unwrap_or_default().split(':').collect();
        let position = |dir: &str| path.iter().position(|p| *p == dir);
        let ours = position(&bin).unwrap_or_else(|| panic!("data dir is not on PATH: {out}"));
        for dir in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"] {
            assert!(position(dir).is_none_or(|real| real < ours), "{dir} must come before the data dir: {out}");
        }
        assert!(position("/usr/bin").is_some(), "{out}");
        let _ = fs::remove_dir_all(&data);
    }

    #[test]
    fn test_is_sensitive_source_path_blocks_credentials_and_harness_state() {
        let tmp = std::env::temp_dir().join(format!("oneai-sens-{}", random_hex(4)));
        let data = tmp.join("data");
        let browser_dir = data.join("browser_profile");
        let work = tmp.join("workspace");
        fs::create_dir_all(&browser_dir).unwrap();
        fs::create_dir_all(&work).unwrap();
        let cookies = browser_dir.join("Cookies");
        let secrets = data.join(".secrets.json");
        let ok_file = work.join("notes.md");
        fs::write(&cookies, "cookie").unwrap();
        fs::write(&secrets, "{}").unwrap();
        fs::write(&ok_file, "hello").unwrap();

        assert!(is_sensitive_source_path(&cookies, &data));
        assert!(is_sensitive_source_path(&secrets, &data));
        assert!(!is_sensitive_source_path(&ok_file, &data));

        let real_home = get_real_home_dir();
        for rel in [
            ".config/ofch/session.json",
            ".config/ofch/keys.json",
            ".config/ofch/config.json",
            ".claude.json",
            ".codex/auth.json",
            ".netrc",
            ".npmrc",
            ".docker/config.json",
        ] {
            assert!(
                is_sensitive_source_path(&real_home.join(rel), &data),
                "expected {rel} to be blocked as sensitive"
            );
        }
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_fork_drops_later_turns_from_history_and_context() {
        let msg = |role: &str, t: &str| json!({ "role": role, "parts": [{ "text": t }] });
        let contents = vec![msg("user", "q1"), msg("model", "a1"), msg("user", "q2 SECRET"), msg("model", "a2 SECRET")];
        let history = vec![
            json!({ "kind": "user", "text": "q1" }),
            json!({ "kind": "turn", "turn": 1, "text": "a1", "tools": [{ "cmd": "ls", "exit": 0 }], "transcript_len": 2 }),
            json!({ "kind": "user", "text": "q2 SECRET" }),
            json!({ "kind": "turn", "turn": 2, "text": "a2 SECRET", "transcript_len": 4 }),
        ];

        let (c, h) = truncate_for_fork(contents.clone(), history.clone(), 1);
        assert_eq!(c, contents[..2]);
        assert_eq!(h, history[..2]);
        // Forking at the last turn keeps everything
        assert_eq!(truncate_for_fork(contents.clone(), history.clone(), 2), (contents.clone(), history.clone()));
        assert_eq!(truncate_for_fork(contents.clone(), history.clone(), 0), (vec![], vec![]));

        // Compacted later, or recorded before lengths existed: rebuild instead of leaking the summary
        let summary = vec![msg("user", "summary of q1 and q2 SECRET"), msg("model", "a2 SECRET")];
        let mut compacted = history.clone();
        compacted[3]["transcript_reset"] = json!(true);
        let mut legacy = history.clone();
        legacy[1].as_object_mut().unwrap().remove("transcript_len");
        for (c, h) in [(summary, compacted), (contents, legacy)] {
            let (c, _) = truncate_for_fork(c, h, 1);
            let text = serde_json::to_string(&c).unwrap();
            assert!(!text.contains("SECRET"), "{text}");
            assert!(text.contains("q1") && text.contains("a1") && text.contains("`ls` (exit 0)"), "{text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn test_post_edit_diagnostics_redacts_secrets_and_uses_isolated_home() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("oneai-v05-diag-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let iso_home = tmp.join("isolated-home");
        let bin_dir = ws.join("node_modules/.bin");
        fs::create_dir_all(&bin_dir).unwrap();
        fs::create_dir_all(&iso_home).unwrap();
        fs::write(ws.join("tsconfig.json"), "{}").unwrap();
        fs::write(ws.join("index.ts"), "const x: number = 1;\n").unwrap();

        let fake_tsc = bin_dir.join("tsc");
        let leaked_key = concat!("sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz123456");
        fs::write(
            &fake_tsc,
            format!("#!/bin/sh\necho \"HOME=$HOME\"\necho \"KEY={leaked_key}\" >&2\nexit 1\n"),
        )
        .unwrap();
        fs::set_permissions(&fake_tsc, fs::Permissions::from_mode(0o755)).unwrap();

        let before = BTreeSet::new();
        let mut after = BTreeSet::new();
        after.insert("index.ts|12345".to_string());

        let errs = ofch_core::diag::maybe_run_post_edit_diagnostics_with_home(
            &ws,
            &before,
            &after,
            &[],
            Some(&iso_home),
        )
        .expect("fake tsc should produce diagnostic output");
        let redacted = redact_secrets(&errs);
        assert!(!redacted.contains(leaked_key), "raw secret leaked in diag output: {redacted}");
        assert!(redacted.contains("[REDACTED_SECRET]"), "expected redaction marker: {redacted}");
        assert!(
            redacted.contains(&format!("HOME={}", iso_home.display())),
            "expected isolated HOME in diagnostics: {redacted}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_session_symlinks_rejected_for_state_files_and_host_subdirs() {
        let tmp = std::env::temp_dir().join(format!("oneai-v07-sess-{}", random_hex(4)));
        let data = tmp.join("data");
        let sess = data.join("sessions/thr-1");
        let outside = tmp.join("outside");
        fs::create_dir_all(&sess).unwrap();
        fs::create_dir_all(&outside).unwrap();

        let secret = outside.join("secret.json");
        let secret_body = r#"{"cloud_token":"SECRET_CANARY_V07"}"#;
        fs::write(&secret, secret_body).unwrap();

        // 1. Symlinked turn_state.json / plan_steps.json / pending_shell_events.json / ui_history.json never leak or overwrite
        for fname in ["turn_state.json", "plan_steps.json", "pending_shell_events.json", "ui_history.json"] {
            std::os::unix::fs::symlink(&secret, sess.join(fname)).unwrap();
        }
        assert_eq!(read_turn_state(&sess), json!({}));
        assert!(read_plan_steps(&sess).is_empty());
        assert!(read_pending_shell_events(&sess).is_empty());
        assert_eq!(safe_read_json_inside(&sess, &sess.join("ui_history.json"), json!([])), json!([]));

        write_turn_state(&sess, &json!({ "v": 2 }));
        write_plan_steps(&sess, &[json!({ "title": "t", "status": "done" })]);
        append_pending_shell_event(&sess, "echo hi", 0, 0.1, "hi");
        assert_eq!(fs::read_to_string(&secret).unwrap(), secret_body, "symlink target must remain untouched");

        // 2. Symlinked uploads / logs / home subdirs reject host writes
        let drop_file = tmp.join("hello.txt");
        fs::write(&drop_file, "hello").unwrap();
        std::os::unix::fs::symlink(&outside, sess.join("uploads")).unwrap();
        assert!(
            save_uploaded_attachment(&sess, &data, Some(&drop_file.to_string_lossy()), None, None, None, None).is_err(),
            "save_uploaded_attachment must reject symlinked uploads dir"
        );
        std::os::unix::fs::symlink(&outside, sess.join("logs")).unwrap();
        let big = "x".repeat(25_000);
        assert!(
            spill_long_output_to_logs(&sess.join("logs"), &big).is_none(),
            "spill_long_output_to_logs must reject symlinked logs dir"
        );
        std::os::unix::fs::symlink(&outside, sess.join("home")).unwrap();
        let (rc, out, _, _) = exec_bash_scrubbed_logged(
            "echo hi",
            &tmp,
            &sess.join("home"),
            &sess.join("logs"),
            &data,
            &[],
            &HashMap::new(),
            10,
            false,
            None,
            &Arc::default(),
            &|_| {},
        );
        assert_ne!(rc, 0);
        assert!(out.contains("blocked unsafe session"), "{out}");

        // 3. Symlinked sessions/<tid> rejected by verify_session_dir
        std::os::unix::fs::symlink(&outside, data.join("sessions/thr-sym")).unwrap();
        assert!(crate::store::verify_session_dir(&data, "thr-sym").is_err());

        let _ = fs::remove_dir_all(&tmp);
    }
}
