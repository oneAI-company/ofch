//! Shared customization primitives for OFCH Desktop & CLI:
//! - Typography, appearance mode, chat width & send shortcut validation
//! - Customizable sidebar thread row layouts (`top` / `middle` / `bottom` / `hidden` / `keep`)
//! - User-editable keybindings (`~/.one-ai-company-ofch/keybindings.json`)
//! - Repo-level `ofch.json` project config & worktree lifecycle scripts (SHA-256 hash-gated)
//! - Stable DOM `data-*` CSS hooks & concise agent customization guide

use crate::themes::{ofch_home_dir, sanitize_id};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

// ── Scalar Appearance & Typography Validators ────────────────────────────────

pub const PRESET_UI_FONTS: &[&str] = &["jakarta", "inter", "system", "editorial"];
pub const PRESET_MONO_FONTS: &[&str] = &[
    "ibm-plex",
    "jetbrains",
    "fira-code",
    "geist-mono",
    "system-mono",
];

pub const MIN_UI_FONT_SIZE: i64 = 12;
pub const MAX_UI_FONT_SIZE: i64 = 20;
pub const DEFAULT_UI_FONT_SIZE: i64 = 15;

pub const MIN_CODE_FONT_SIZE: i64 = 11;
pub const MAX_CODE_FONT_SIZE: i64 = 20;
pub const DEFAULT_CODE_FONT_SIZE: i64 = 13;

pub const MIN_COMPOSER_FONT_SIZE: i64 = 12;
pub const MAX_COMPOSER_FONT_SIZE: i64 = 22;
pub const DEFAULT_COMPOSER_FONT_SIZE: i64 = 15;

pub const MIN_SIDEBAR_WIDTH: i64 = 180;
pub const MAX_SIDEBAR_WIDTH: i64 = 480;
pub const MIN_INSPECTOR_WIDTH: i64 = 300;
pub const MAX_INSPECTOR_WIDTH: i64 = 860;
pub const MIN_TERMINAL_HEIGHT: i64 = 120;
pub const MAX_TERMINAL_HEIGHT: i64 = 560;

pub fn sanitize_appearance_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => "system",
        "dark" => "dark",
        _ => "light",
    }
}

pub fn sanitize_chat_width(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "wide" => "wide",
        "full" => "full",
        _ => "comfortable",
    }
}

pub fn sanitize_send_shortcut(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "mod_enter" | "mod+enter" | "cmd_enter" => "mod_enter",
        _ => "enter",
    }
}

/// Clamp a user-dragged panel size in pixels; `0` (or negative/missing) means Auto default.
pub fn clamp_panel_size(raw: Option<i64>, min: i64, max: i64) -> i64 {
    match raw {
        Some(n) if n > 0 => n.clamp(min, max),
        _ => 0,
    }
}

pub fn sanitize_terminal_position(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "right" => "right",
        _ => "bottom",
    }
}

pub fn sanitize_diff_layout(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "split" | "side-by-side" => "split",
        _ => "unified",
    }
}

pub fn sanitize_diff_color_scheme(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "colorblind" => "colorblind",
        _ => "standard",
    }
}

pub fn clamp_font_size(raw: Option<i64>, min: i64, max: i64, default: i64) -> i64 {
    match raw {
        Some(n) => n.clamp(min, max),
        None => default,
    }
}

/// Sanitize a font setting value: accepts preset IDs (e.g. `"jakarta"`, `"jetbrains"`) or any
/// installed font family name (e.g. `"Berkeley Mono"`, `"MonoLisa, Menlo"`), rejecting CSS
/// injection metacharacters (`;`, `{`, `}`, `(`, `)`, `\`, quotes, control chars).
pub fn sanitize_font_family(raw: &str, default: &str, allow_empty: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if allow_empty {
            String::new()
        } else {
            default.to_string()
        };
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| {
            c.is_alphanumeric()
                || matches!(*c, ' ' | '-' | '_' | '.' | ',' | '+')
        })
        .take(120)
        .collect();
    let clean = clean.trim().trim_matches(',').trim().to_string();
    if clean.is_empty() {
        if allow_empty {
            String::new()
        } else {
            default.to_string()
        }
    } else {
        clean
    }
}

// ── Customizable Sidebar Thread Row Layout ───────────────────────────────────

pub const SIDEBAR_ROW_LINES: &[&str] = &["top", "middle", "bottom", "hidden"];

pub const SIDEBAR_ROW_ITEMS: &[&str] = &[
    "status",
    "title",
    "branch",
    "worktree",
    "model",
    "cost",
    "turns",
    "time",
    "folders",
    "pin",
    "timer",
    "spacer",
];

const MAX_SPACERS: usize = 6;

pub fn allowed_item_forms(item: &str) -> &'static [&'static str] {
    match item {
        "title" => &["truncate", "wrap"],
        "branch" => &["wide", "compact"],
        _ => &[],
    }
}

/// Default layout matches OFCH's clean single-line editorial sidebar row.
pub fn default_sidebar_row_layout() -> Value {
    json!({
        "top": ["status", "title:truncate", "pin", "timer", "cost"],
        "middle": [],
        "bottom": [],
        "hidden": ["branch:wide", "worktree", "model", "turns", "time", "folders"],
        "keep": []
    })
}

/// Strict validation used when an agent or user submits a new sidebar row layout.
/// Passing `{}` resets to the default layout.
pub fn validate_sidebar_row_layout(val: &Value) -> Result<Value, String> {
    let Some(obj) = val.as_object() else {
        return Err("Sidebar row layout must be a JSON object.".into());
    };
    if obj.is_empty() {
        return Ok(default_sidebar_row_layout());
    }
    let mut placed: HashSet<String> = HashSet::new();
    let mut spacers: usize = 0;
    let mut out = Map::new();
    let mut keep_out: Vec<Value> = Vec::new();

    for (key, raw_arr) in obj {
        if key == "keep" {
            let Some(arr) = raw_arr.as_array() else {
                return Err("`keep` must be an array of line names (\"middle\", \"bottom\").".into());
            };
            let mut seen_keep = HashSet::new();
            for v in arr {
                let Some(s) = v.as_str() else {
                    return Err("`keep` entries must be strings.".into());
                };
                if s != "middle" && s != "bottom" {
                    return Err(format!("`keep` only accepts \"middle\" or \"bottom\", not \"{s}\"."));
                }
                if seen_keep.insert(s.to_string()) {
                    keep_out.push(Value::String(s.to_string()));
                }
            }
            continue;
        }
        if !SIDEBAR_ROW_LINES.contains(&key.as_str()) {
            return Err(format!(
                "\"{key}\" is not a valid line. Use top, middle, bottom, hidden, or keep."
            ));
        }
        let Some(arr) = raw_arr.as_array() else {
            return Err(format!("Line \"{key}\" must be an array of item IDs."));
        };
        let mut line_items: Vec<Value> = Vec::new();
        for entry in arr {
            let Some(raw_item) = entry.as_str() else {
                return Err(format!("Every item in \"{key}\" must be a string."));
            };
            let mut split = raw_item.split(':');
            let id = split.next().unwrap_or("");
            let form = split.next();
            if split.next().is_some() || !SIDEBAR_ROW_ITEMS.contains(&id) {
                return Err(format!(
                    "\"{raw_item}\" is not a valid sidebar item. Allowed: {}.",
                    SIDEBAR_ROW_ITEMS.join(", ")
                ));
            }
            let forms = allowed_item_forms(id);
            if let Some(f) = form {
                if forms.is_empty() {
                    return Err(format!("\"{id}\" does not accept a form suffix."));
                }
                if !forms.contains(&f) {
                    return Err(format!(
                        "\"{id}\" accepts forms {}, not \"{f}\".",
                        forms.join(", ")
                    ));
                }
            }
            if id == "spacer" {
                if key == "hidden" {
                    return Err("A spacer cannot be placed in \"hidden\".".into());
                }
                spacers += 1;
                if spacers > MAX_SPACERS {
                    return Err(format!("Use at most {MAX_SPACERS} spacers."));
                }
                line_items.push(Value::String("spacer".into()));
                continue;
            }
            if id == "title" && key == "hidden" {
                return Err("The \"title\" item cannot be hidden.".into());
            }
            if !placed.insert(id.to_string()) {
                return Err(format!("\"{id}\" appears more than once."));
            }
            let canonical = match form {
                Some(f) => format!("{id}:{f}"),
                None if !forms.is_empty() => format!("{id}:{}", forms[0]),
                None => id.to_string(),
            };
            line_items.push(Value::String(canonical));
        }
        out.insert(key.clone(), Value::Array(line_items));
    }

    // Ensure all 4 line keys exist, auto-placing any omitted non-title items into `hidden`
    // if the caller only specified visible lines, while still ensuring `title` is visible.
    if !placed.contains("title") {
        return Err("Layout must place \"title\" on top, middle, or bottom.".into());
    }
    for line in SIDEBAR_ROW_LINES {
        out.entry((*line).to_string())
            .or_insert_with(|| Value::Array(Vec::new()));
    }
    let hidden_arr = out
        .get_mut("hidden")
        .and_then(|v| v.as_array_mut())
        .unwrap();
    for item in SIDEBAR_ROW_ITEMS {
        if *item == "spacer" || placed.contains(*item) {
            continue;
        }
        let forms = allowed_item_forms(item);
        let canonical = if !forms.is_empty() {
            format!("{item}:{}", forms[0])
        } else {
            (*item).to_string()
        };
        hidden_arr.push(Value::String(canonical));
    }
    out.insert("keep".into(), Value::Array(keep_out));
    Ok(Value::Object(out))
}

/// Tolerant sanitizer when reading `sidebar_row_layout` from disk.
pub fn sanitize_sidebar_row_layout(val: &Value) -> Value {
    validate_sidebar_row_layout(val).unwrap_or_else(|_| default_sidebar_row_layout())
}

// ── Keybindings (`~/.one-ai-company-ofch/keybindings.json`) ──────────────────

pub const VALID_WHEN_KEYS: &[&str] = &[
    "composerFocus",
    "composerEmpty",
    "editableFocus",
    "terminalOpen",
    "inspectorOpen",
    "sidebarOpen",
    "turnRunning",
    "modalOpen",
    "isMac",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeybindingRule {
    pub key: String,
    pub command: String,
    pub when: Option<String>,
    pub disabled: bool,
}

impl KeybindingRule {
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("key".into(), Value::String(self.key.clone()));
        obj.insert("command".into(), Value::String(self.command.clone()));
        if let Some(ref w) = self.when {
            if !w.trim().is_empty() {
                obj.insert("when".into(), Value::String(w.clone()));
            }
        }
        if self.disabled {
            obj.insert("disabled".into(), Value::Bool(true));
        }
        Value::Object(obj)
    }
}

pub fn keybindings_path() -> PathBuf {
    ofch_home_dir().join("keybindings.json")
}

pub fn sanitize_key_combo(raw: &str) -> String {
    let cleaned: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '+' | '-' | ',' | '.' | '/' | '[' | ']' | '=' | '`' | '\\' | ';' | '\''))
        .take(48)
        .collect();
    cleaned
}

pub fn sanitize_command_id(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '_' | '-'))
        .take(80)
        .collect()
}

pub fn sanitize_when_clause(raw: &str) -> Option<String> {
    let clean: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, ' ' | '!' | '&' | '|' | '(' | ')' | '_'))
        .take(160)
        .collect();
    let trimmed = clean.trim().to_string();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn sanitize_keybindings_value(val: &Value) -> Vec<KeybindingRule> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(200) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let command = obj
            .get("command")
            .and_then(|v| v.as_str())
            .map(sanitize_command_id)
            .unwrap_or_default();
        if command.is_empty() {
            continue;
        }
        let disabled = obj
            .get("disabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let key = obj
            .get("key")
            .and_then(|v| v.as_str())
            .map(sanitize_key_combo)
            .unwrap_or_default();
        if key.is_empty() && !disabled {
            continue;
        }
        let when = obj
            .get("when")
            .and_then(|v| v.as_str())
            .and_then(sanitize_when_clause);
        out.push(KeybindingRule {
            key,
            command,
            when,
            disabled,
        });
    }
    out
}

pub fn load_keybindings(path: &Path) -> Vec<KeybindingRule> {
    let Ok(raw) = fs::read_to_string(path) else {
        return Vec::new();
    };
    if raw.len() > 128 * 1024 {
        return Vec::new();
    }
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    sanitize_keybindings_value(&val)
}

pub fn save_keybindings(path: &Path, rules: &[KeybindingRule]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let arr = Value::Array(rules.iter().map(|r| r.to_json()).collect());
    let body = serde_json::to_string_pretty(&arr).unwrap_or_else(|_| "[]".into());
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, format!("{body}\n"))?;
    fs::rename(&tmp, path)?;
    Ok(())
}

// ── Repo-Level `ofch.json` Project Config & Worktree Hooks ───────────────────

const MAX_OFCH_JSON_BYTES: usize = 128 * 1024;
const MAX_PROJECT_SCRIPTS: usize = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectScript {
    pub id: String,
    pub name: String,
    pub command: String,
    pub icon: String, // play | test | lint | build | configure | clean
    pub run_on_worktree_create: bool,
    pub run_on_settle: bool,
    pub is_async: bool,
    pub preview_url: Option<String>,
}

impl ProjectScript {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "command": self.command,
            "icon": self.icon,
            "run_on_worktree_create": self.run_on_worktree_create,
            "run_on_settle": self.run_on_settle,
            "async": self.is_async,
            "preview_url": self.preview_url,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectConfig {
    pub default_workspace_mode: Option<String>,
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub readonly_folders: Vec<String>,
    pub scripts: Vec<ProjectScript>,
    pub sha256: String,
    pub file_path: String,
}

impl ProjectConfig {
    pub fn to_json(&self) -> Value {
        json!({
            "default_workspace_mode": self.default_workspace_mode,
            "default_model": self.default_model,
            "default_effort": self.default_effort,
            "readonly_folders": self.readonly_folders,
            "scripts": self.scripts.iter().map(|s| s.to_json()).collect::<Vec<_>>(),
            "sha256": self.sha256,
            "file_path": self.file_path,
        })
    }
}

fn validate_preview_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() > 512 {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return None;
    }
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    Some(trimmed.to_string())
}

/// Safely read `<repo_dir>/ofch.json`, rejecting symlinks that escape `repo_dir` and capping size.
/// Returns `Ok(None)` if no `ofch.json` exists.
pub fn load_project_config(repo_dir: &Path) -> Result<Option<ProjectConfig>, String> {
    let Ok(canon_repo) = fs::canonicalize(repo_dir) else {
        return Ok(None);
    };
    let candidate = canon_repo.join("ofch.json");
    let Ok(meta) = fs::symlink_metadata(&candidate) else {
        return Ok(None);
    };
    if meta.file_type().is_symlink() {
        let resolved = fs::canonicalize(&candidate)
            .map_err(|_| "ofch.json symlink could not be resolved".to_string())?;
        if !resolved.starts_with(&canon_repo) {
            return Err("Refusing ofch.json symlink pointing outside repository root".into());
        }
    }
    if !candidate.is_file() {
        return Ok(None);
    }
    let raw_bytes = fs::read(&candidate).map_err(|e| format!("Failed reading ofch.json: {e}"))?;
    if raw_bytes.len() > MAX_OFCH_JSON_BYTES {
        return Err("ofch.json exceeds 128 KB limit".into());
    }
    let mut hasher = Sha256::new();
    hasher.update(&raw_bytes);
    let sha256 = hex::encode(hasher.finalize());

    let raw_str = std::str::from_utf8(&raw_bytes)
        .map_err(|_| "ofch.json must be valid UTF-8".to_string())?;
    let val: Value = serde_json::from_str(raw_str)
        .map_err(|e| format!("Invalid JSON in ofch.json: {e}"))?;
    let Some(obj) = val.as_object() else {
        return Err("ofch.json root must be a JSON object".into());
    };

    let default_workspace_mode = obj
        .get("default_workspace_mode")
        .or_else(|| obj.get("defaultWorkspaceMode"))
        .and_then(|v| v.as_str())
        .and_then(|s| match s.trim() {
            "local" => Some("local".to_string()),
            "worktree" => Some("worktree".to_string()),
            _ => None,
        });

    let default_model = obj
        .get("default_model")
        .or_else(|| obj.get("defaultModel"))
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(120).collect::<String>())
        .filter(|s| !s.is_empty());

    let default_effort = obj
        .get("default_effort")
        .or_else(|| obj.get("defaultEffort"))
        .and_then(|v| v.as_str())
        .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "low" | "medium" | "high" | "max" => Some(s.trim().to_ascii_lowercase()),
            _ => None,
        });

    let mut readonly_folders = Vec::new();
    if let Some(arr) = obj
        .get("readonly_folders")
        .or_else(|| obj.get("readonlyFolders"))
        .and_then(|v| v.as_array())
    {
        for item in arr.iter().take(20) {
            if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                readonly_folders.push(s.to_string());
            }
        }
    }

    let mut scripts = Vec::new();
    let mut seen_ids = HashSet::new();
    if let Some(arr) = obj.get("scripts").and_then(|v| v.as_array()) {
        for item in arr.iter().take(MAX_PROJECT_SCRIPTS) {
            let Some(so) = item.as_object() else { continue };
            let name: String = so
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(48)
                .collect();
            let command: String = so
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .chars()
                .take(2000)
                .collect();
            if name.is_empty() || command.is_empty() {
                continue;
            }
            let raw_id = so
                .get("id")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(&name);
            let mut id = sanitize_id(&raw_id.to_ascii_lowercase().replace(' ', "-"));
            if id.is_empty() {
                id = format!("script-{}", scripts.len() + 1);
            }
            if !seen_ids.insert(id.clone()) {
                let mut n = 2;
                while !seen_ids.insert(format!("{id}-{n}")) {
                    n += 1;
                }
                id = format!("{id}-{n}");
            }
            let icon = match so
                .get("icon")
                .and_then(|v| v.as_str())
                .unwrap_or("play")
                .trim()
                .to_ascii_lowercase()
                .as_str()
            {
                "test" => "test",
                "lint" => "lint",
                "build" => "build",
                "configure" | "setup" => "configure",
                "clean" | "cleanup" => "clean",
                _ => "play",
            }
            .to_string();

            let run_on_worktree_create = so
                .get("run_on_worktree_create")
                .or_else(|| so.get("runOnWorktreeCreate"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let run_on_settle = so
                .get("run_on_settle")
                .or_else(|| so.get("runOnSettle"))
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let is_async = so
                .get("async")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let preview_url = so
                .get("preview_url")
                .or_else(|| so.get("previewUrl"))
                .and_then(|v| v.as_str())
                .and_then(validate_preview_url);

            scripts.push(ProjectScript {
                id,
                name,
                command,
                icon,
                run_on_worktree_create,
                run_on_settle,
                is_async,
                preview_url,
            });
        }
    }

    Ok(Some(ProjectConfig {
        default_workspace_mode,
        default_model,
        default_effort,
        readonly_folders,
        scripts,
        sha256,
        file_path: candidate.to_string_lossy().to_string(),
    }))
}

// ── Stable CSS Selectors & Agent Customization Guide ─────────────────────────

pub const THEME_CSS_HOOKS: &[(&str, &str)] = &[
    ("[data-slot=\"titlebar\"]", "top window bar"),
    ("[data-slot=\"sidebar\"]", "threads & projects sidebar"),
    ("[data-thread-item]", "individual sidebar thread row"),
    ("[data-slot=\"chat-header\"]", "active thread header bar"),
    ("[data-workspace-area=\"conversation\"]", "conversation background area"),
    ("[data-slot=\"stream\"]", "message stream inner container"),
    ("[data-message-role=\"user\"]", "user message block"),
    ("[data-message-role=\"assistant\"]", "assistant turn block"),
    ("[data-code-block]", "fenced code block container"),
    ("[data-slot=\"composer\"]", "floating composer capsule"),
    ("[data-slot=\"composer-input\"]", "prompt textarea"),
    ("[data-slot=\"inspector\"]", "right inspector panel"),
    ("[data-slot=\"terminal\"]", "bottom terminal drawer"),
    ("[data-slot=\"settings\"]", "settings screen"),
    ("[data-slot=\"theme-popover\"]", "quick theme popover menu"),
];

pub fn build_customize_guide(themes_dir: &str) -> String {
    let mut lines = vec![
        "OFCH Customization Guide (Desktop + Rust CLI live sync)".to_string(),
        String::new(),
        format!("Themes folder: {themes_dir}"),
        String::new(),
        "1. Theme JSON format (`ofch-theme/v1`):".to_string(),
        "   - Minimal seed format (remaining 7 tokens auto-harmonized):".to_string(),
        r##"     {"name":"Kyoto Night","mode":"dark","canvas":"#141820","accent":"#7aa2f7"}"##.to_string(),
        "   - Full token format: tokens.{bg_page,bg_paper,bg_white,ink_primary,ink_secondary,ink_muted,border_primary,accent_pine,accent_error} (hex #RRGGBB).".to_string(),
        "   - Optional `syntax`: object mapping comment/keyword/string/number/function/type/variable/operator/property/constant/tag/attribute/builtin/heading/inserted/deleted to {\"color\":\"#RRGGBB\",\"italic\":true,\"bold\":true}.".to_string(),
        "   - Optional `css`: up to 100,000 chars of custom CSS applied after OFCH styles.".to_string(),
        "     Security: @import, image-set(), src(), and remote url() are blocked; only data:image/* and #id are allowed.".to_string(),
        "   - Background image: place <theme-id>.jpg/.png/.webp (<=16 MB) beside <theme-id>.json and use `background: var(--theme-background-image) center / cover no-repeat;`.".to_string(),
        String::new(),
        "2. Stable CSS selectors (guaranteed across releases):".to_string(),
    ];
    for (sel, desc) in THEME_CSS_HOOKS {
        lines.push(format!("   - {sel}: {desc}"));
    }
    lines.push(String::new());
    lines.push("3. Sidebar thread row layout (`ofch theme layout --json '...'`):".to_string());
    lines.push(format!("   Lines: {}. Optional `keep`: [\"middle\",\"bottom\"] for uniform row height.", SIDEBAR_ROW_LINES.join(", ")));
    lines.push(format!("   Items: {}.", SIDEBAR_ROW_ITEMS.join(", ")));
    lines.push("   Forms: title:truncate | title:wrap, branch:wide | branch:compact. `title` cannot be hidden. `spacer` may repeat up to 6 times.".to_string());
    lines.push(r#"   Example: {"top":["status","title:truncate","spacer","time"],"middle":["branch:wide","spacer","model","cost"],"bottom":[],"hidden":["worktree","turns","folders","pin","timer"],"keep":[]}"#.to_string());
    lines.push(String::new());
    lines.push("4. Recovery: `ofch theme reset`, `ofch theme set light`, `ofch theme clear-css <id>`, or Cmd+Opt+A in Desktop.".to_string());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_panel_and_diff_sanitizers() {
        assert_eq!(clamp_panel_size(None, MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH), 0);
        assert_eq!(clamp_panel_size(Some(0), MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH), 0);
        assert_eq!(clamp_panel_size(Some(-50), MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH), 0);
        assert_eq!(clamp_panel_size(Some(100), MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH), MIN_SIDEBAR_WIDTH);
        assert_eq!(clamp_panel_size(Some(320), MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH), 320);
        assert_eq!(clamp_panel_size(Some(9999), MIN_INSPECTOR_WIDTH, MAX_INSPECTOR_WIDTH), MAX_INSPECTOR_WIDTH);
        assert_eq!(sanitize_terminal_position("right"), "right");
        assert_eq!(sanitize_terminal_position("weird"), "bottom");
        assert_eq!(sanitize_diff_layout("split"), "split");
        assert_eq!(sanitize_diff_layout("other"), "unified");
        assert_eq!(sanitize_diff_color_scheme("colorblind"), "colorblind");
        assert_eq!(sanitize_diff_color_scheme("other"), "standard");
    }

    #[test]
    fn test_sanitize_font_family_blocks_css_injection() {
        assert_eq!(sanitize_font_family("Berkeley Mono", "ibm-plex", false), "Berkeley Mono");
        assert_eq!(sanitize_font_family("MonoLisa, SF Mono", "ibm-plex", false), "MonoLisa, SF Mono");
        assert_eq!(sanitize_font_family("Foo; background: url(http://evil)", "jakarta", false), "Foo background urlhttpevil");
        assert_eq!(sanitize_font_family("   ", "jakarta", true), "");
        assert_eq!(sanitize_font_family("   ", "jakarta", false), "jakarta");
    }

    #[test]
    fn test_sidebar_row_layout_validation() {
        let def = default_sidebar_row_layout();
        assert!(validate_sidebar_row_layout(&def).is_ok());
        assert_eq!(validate_sidebar_row_layout(&json!({})).unwrap(), def);

        // Hiding title must fail
        let bad_title = json!({"top": ["status"], "hidden": ["title"]});
        assert!(validate_sidebar_row_layout(&bad_title).is_err());

        // Duplicate item must fail
        let bad_dup = json!({"top": ["status", "title", "branch"], "bottom": ["branch"]});
        assert!(validate_sidebar_row_layout(&bad_dup).is_err());

        // Valid custom 2-line layout auto-fills omitted items into hidden
        let custom = json!({
            "top": ["status", "title:wrap", "spacer", "cost"],
            "bottom": ["branch:compact", "model"]
        });
        let validated = validate_sidebar_row_layout(&custom).unwrap();
        assert_eq!(validated["top"], json!(["status", "title:wrap", "spacer", "cost"]));
        assert_eq!(validated["bottom"], json!(["branch:compact", "model"]));
        assert!(validated["hidden"].as_array().unwrap().contains(&json!("worktree")));
    }

    #[test]
    fn test_load_project_config_and_sha256() {
        let tmp = std::env::temp_dir().join(format!("ofch-cfg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(
            tmp.join("ofch.json"),
            r#"{
              "default_workspace_mode": "worktree",
              "scripts": [
                {
                  "name": "Setup deps",
                  "command": "pnpm install",
                  "icon": "configure",
                  "runOnWorktreeCreate": true,
                  "async": false
                },
                {
                  "name": "Dev server",
                  "command": "pnpm dev",
                  "icon": "play",
                  "previewUrl": "http://localhost:3000"
                },
                {
                  "name": "Bad preview",
                  "command": "echo hi",
                  "previewUrl": "javascript:alert(1)"
                }
              ]
            }"#,
        )
        .unwrap();
        let cfg = load_project_config(&tmp).unwrap().expect("config");
        assert_eq!(cfg.default_workspace_mode.as_deref(), Some("worktree"));
        assert_eq!(cfg.scripts.len(), 3);
        assert_eq!(cfg.scripts[0].id, "setup-deps");
        assert!(cfg.scripts[0].run_on_worktree_create);
        assert!(!cfg.scripts[0].is_async);
        assert_eq!(cfg.scripts[1].preview_url.as_deref(), Some("http://localhost:3000"));
        assert_eq!(cfg.scripts[2].preview_url, None);
        assert_eq!(cfg.sha256.len(), 64);
        let _ = fs::remove_dir_all(&tmp);
    }
}
