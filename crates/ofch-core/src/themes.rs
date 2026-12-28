//! Shared theme catalog, drop-in `~/.one-ai-company-ofch/themes/*.json` loader,
//! strict hex-color & CSS sanitization, VS Code theme converter, background image detection,
//! and Desktop ↔ Rust CLI palette synchronization.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

pub const MAX_THEME_CSS_BYTES: usize = 100_000;
pub const MAX_THEME_FILE_BYTES: usize = 256 * 1024;
pub const MAX_BG_IMAGE_BYTES: u64 = 16 * 1024 * 1024;

pub const THEME_TOKEN_KEYS: &[&str] = &[
    "bg_page",
    "bg_paper",
    "bg_white",
    "ink_primary",
    "ink_secondary",
    "ink_muted",
    "border_primary",
    "accent_pine",
    "accent_error",
];

pub const SYNTAX_TOKEN_KEYS: &[&str] = &[
    "comment",
    "keyword",
    "string",
    "number",
    "constant",
    "function",
    "type",
    "variable",
    "property",
    "operator",
    "punctuation",
    "tag",
    "attribute",
    "builtin",
    "heading",
    "inserted",
    "deleted",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeTokens {
    pub bg_page: String,
    pub bg_paper: String,
    pub bg_white: String,
    pub ink_primary: String,
    pub ink_secondary: String,
    pub ink_muted: String,
    pub border_primary: String,
    pub accent_pine: String,
    pub accent_error: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeSpec {
    pub id: String,
    pub name: String,
    pub mode: String, // "light" | "dark"
    pub description: String,
    pub builtin: bool,
    pub signature: bool,
    pub source_file: Option<String>,
    pub collection: Option<String>,
    pub css: Option<String>,
    pub syntax: Option<Map<String, Value>>,
    pub background_image: Option<String>,
    pub tokens: ThemeTokens,
}

impl ThemeSpec {
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("schema".into(), Value::String("ofch-theme/v1".into()));
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        obj.insert("mode".into(), Value::String(self.mode.clone()));
        if !self.description.is_empty() {
            obj.insert("description".into(), Value::String(self.description.clone()));
        }
        if let Some(ref file) = self.source_file {
            obj.insert("source_file".into(), Value::String(file.clone()));
        }
        if let Some(ref col) = self.collection {
            if !col.is_empty() {
                obj.insert("collection".into(), Value::String(col.clone()));
            }
        }
        if let Some(ref css) = self.css {
            if !css.trim().is_empty() {
                obj.insert("css".into(), Value::String(css.clone()));
            }
        }
        if let Some(ref syn) = self.syntax {
            if !syn.is_empty() {
                obj.insert("syntax".into(), Value::Object(syn.clone()));
            }
        }
        if let Some(ref bg) = self.background_image {
            if !bg.is_empty() {
                obj.insert("background_image".into(), Value::String(bg.clone()));
            }
        }
        obj.insert(
            "tokens".into(),
            json!({
                "bg_page": self.tokens.bg_page,
                "bg_paper": self.tokens.bg_paper,
                "bg_white": self.tokens.bg_white,
                "ink_primary": self.tokens.ink_primary,
                "ink_secondary": self.tokens.ink_secondary,
                "ink_muted": self.tokens.ink_muted,
                "border_primary": self.tokens.border_primary,
                "accent_pine": self.tokens.accent_pine,
                "accent_error": self.tokens.accent_error,
            }),
        );
        Value::Object(obj)
    }

    pub fn to_file_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("schema".into(), Value::String("ofch-theme/v1".into()));
        obj.insert("id".into(), Value::String(self.id.clone()));
        obj.insert("name".into(), Value::String(self.name.clone()));
        obj.insert("mode".into(), Value::String(self.mode.clone()));
        if !self.description.is_empty() {
            obj.insert("description".into(), Value::String(self.description.clone()));
        }
        if let Some(ref col) = self.collection {
            if !col.is_empty() {
                obj.insert("collection".into(), Value::String(col.clone()));
            }
        }
        if let Some(ref css) = self.css {
            if !css.trim().is_empty() {
                obj.insert("css".into(), Value::String(css.clone()));
            }
        }
        if let Some(ref syn) = self.syntax {
            if !syn.is_empty() {
                obj.insert("syntax".into(), Value::Object(syn.clone()));
            }
        }
        obj.insert(
            "tokens".into(),
            json!({
                "bg_page": self.tokens.bg_page,
                "bg_paper": self.tokens.bg_paper,
                "bg_white": self.tokens.bg_white,
                "ink_primary": self.tokens.ink_primary,
                "ink_secondary": self.tokens.ink_secondary,
                "ink_muted": self.tokens.ink_muted,
                "border_primary": self.tokens.border_primary,
                "accent_pine": self.tokens.accent_pine,
                "accent_error": self.tokens.accent_error,
            }),
        );
        Value::Object(obj)
    }
}

pub fn ofch_home_dir() -> PathBuf {
    if let Ok(raw) = env::var("ONEAI_OFCH_HOME") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = env::var("HOME").unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".one-ai-company-ofch")
}

pub fn default_themes_dir() -> PathBuf {
    ofch_home_dir().join("themes")
}

pub fn shared_settings_path() -> PathBuf {
    ofch_home_dir().join("settings.json")
}

pub fn is_valid_hex_color(raw: &str) -> bool {
    let s = raw.trim();
    if !s.starts_with('#') {
        return false;
    }
    let hex = &s[1..];
    (hex.len() == 3 || hex.len() == 6 || hex.len() == 8)
        && hex.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let s = raw.trim();
    if !s.starts_with('#') {
        return None;
    }
    let hex = &s[1..];
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        3 => {
            let mut out = String::with_capacity(7);
            out.push('#');
            for ch in hex.chars() {
                let low = ch.to_ascii_lowercase();
                out.push(low);
                out.push(low);
            }
            Some(out)
        }
        6 => Some(format!("#{}", hex.to_ascii_lowercase())),
        // 8-digit hex (#RRGGBBAA): take opaque RGB prefix for tokens
        8 => Some(format!("#{}", hex[..6].to_ascii_lowercase())),
        _ => None,
    }
}

/// Normalize `#RRGGBBAA` by alpha-compositing over `bg_hex`.
pub fn normalize_hex_over_bg(raw: &str, bg_hex: &str) -> Option<String> {
    let s = raw.trim();
    if !s.starts_with('#') {
        return None;
    }
    let hex = &s[1..];
    if hex.len() == 8 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let a = u8::from_str_radix(&hex[6..8], 16).ok()? as f32 / 255.0;
        let bg = hex_to_rgb(bg_hex);
        let blended = mix_rgb(bg, (r, g, b), a);
        return Some(rgb_to_hex(blended));
    }
    normalize_hex_color(s)
}

pub fn hex_to_rgb(hex: &str) -> (u8, u8, u8) {
    let clean = normalize_hex_color(hex).unwrap_or_else(|| "#154236".to_string());
    let r = u8::from_str_radix(&clean[1..3], 16).unwrap_or(21);
    let g = u8::from_str_radix(&clean[3..5], 16).unwrap_or(66);
    let b = u8::from_str_radix(&clean[5..7], 16).unwrap_or(54);
    (r, g, b)
}

pub fn rgb_to_hex((r, g, b): (u8, u8, u8)) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

pub fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), weight_b: f32) -> (u8, u8, u8) {
    let w = weight_b.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 {
        ((x as f32) + ((y as f32) - (x as f32)) * w)
            .round()
            .clamp(0.0, 255.0) as u8
    };
    (blend(a.0, b.0), blend(a.1, b.1), blend(a.2, b.2))
}

pub fn mix_hex(a: &str, b: &str, weight_b: f32) -> String {
    rgb_to_hex(mix_rgb(hex_to_rgb(a), hex_to_rgb(b), weight_b))
}

pub fn relative_luminance(hex: &str) -> f32 {
    let (r, g, b) = hex_to_rgb(hex);
    let lin = |c: u8| -> f32 {
        let s = c as f32 / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

pub fn detect_mode_from_bg(bg_hex: &str) -> &'static str {
    if relative_luminance(bg_hex) < 0.24 {
        "dark"
    } else {
        "light"
    }
}

/// Derive a full 9-token palette from minimal seed colors (`bg_page`, optional `ink_primary`, `accent_pine`, optional `accent_error`).
pub fn harmonize_tokens(
    bg_page: &str,
    ink_primary: Option<&str>,
    accent_pine: &str,
    accent_error: Option<&str>,
) -> (String, ThemeTokens) {
    let bg = normalize_hex_color(bg_page).unwrap_or_else(|| "#111816".to_string());
    let mode = detect_mode_from_bg(&bg).to_string();
    let is_dark = mode == "dark";
    let ink = ink_primary
        .and_then(normalize_hex_color)
        .unwrap_or_else(|| if is_dark { "#f0f2ee".into() } else { "#141917".into() });
    let accent = normalize_hex_color(accent_pine)
        .unwrap_or_else(|| if is_dark { "#76c9ad".into() } else { "#154236".into() });
    let err = accent_error
        .and_then(normalize_hex_color)
        .unwrap_or_else(|| if is_dark { "#df7d6e".into() } else { "#9e3b2e".into() });

    let bg_paper = if is_dark {
        mix_hex(&bg, "#ffffff", 0.045)
    } else {
        mix_hex(&bg, "#ffffff", 0.55)
    };
    let bg_white = if is_dark {
        mix_hex(&bg, "#ffffff", 0.085)
    } else {
        "#ffffff".to_string()
    };
    let ink_secondary = mix_hex(&ink, &bg, if is_dark { 0.17 } else { 0.16 });
    let ink_muted = mix_hex(&ink, &bg, if is_dark { 0.42 } else { 0.39 });
    let border_primary = mix_hex(&bg, &ink, if is_dark { 0.18 } else { 0.20 });

    (
        mode,
        ThemeTokens {
            bg_page: bg,
            bg_paper,
            bg_white,
            ink_primary: ink,
            ink_secondary,
            ink_muted,
            border_primary,
            accent_pine: accent,
            accent_error: err,
        },
    )
}

/// Build a 5-step halftone RGB ramp from any theme's primary accent color.
pub fn build_halftone_ramp(accent_hex: &str) -> [(u8, u8, u8); 5] {
    let base = hex_to_rgb(accent_hex);
    let white = (255, 255, 255);
    let black = (12, 16, 18);
    [
        mix_rgb(base, white, 0.78),
        mix_rgb(base, white, 0.56),
        mix_rgb(base, white, 0.24),
        base,
        mix_rgb(base, black, 0.42),
    ]
}

// ── Safe Custom CSS Sanitizer ────────────────────────────────────────────────

/// Decode CSS backslash escapes (`\75\72\6c` → `url`) so obfuscated remote fetches cannot slip past checks.
fn decode_css_escapes(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() {
            if chars[i + 1].is_ascii_hexdigit() {
                let mut hex_str = String::new();
                let mut j = i + 1;
                while j < chars.len() && hex_str.len() < 6 && chars[j].is_ascii_hexdigit() {
                    hex_str.push(chars[j]);
                    j += 1;
                }
                // Optional single whitespace terminator after hex escape
                if j < chars.len() && matches!(chars[j], ' ' | '\t' | '\n' | '\r' | '\x0c') {
                    j += 1;
                }
                if let Ok(code) = u32::from_str_radix(&hex_str, 16) {
                    if let Some(ch) = char::from_u32(code) {
                        out.push(ch);
                    }
                }
                i = j;
                continue;
            } else {
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Strip CSS `/* ... */` comments outside quoted strings.
fn strip_css_comments(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            out.push(b as char);
            if b == b'\\' && i + 1 < bytes.len() {
                i += 1;
                out.push(bytes[i] as char);
            } else if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        // Preserve multi-byte UTF-8 safely
        if let Some(ch) = input[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Returns true if a CSS snippet attempts any external resource fetch (`@import`, `image-set()`,
/// `src()`, or `url(...)` with anything other than `data:image/...` or `#fragment`).
pub fn theme_css_loads_remote_files(css: &str) -> bool {
    let normalized = decode_css_escapes(&strip_css_comments(css));
    let lower = normalized.to_ascii_lowercase();
    if lower.contains("@import") || lower.contains("image-set(") || lower.contains("@font-face") {
        return true;
    }
    // Check `src(` not preceded by an identifier char
    let bytes = lower.as_bytes();
    for (idx, _) in lower.match_indices("src(") {
        let prev_is_ident = idx > 0
            && (bytes[idx - 1].is_ascii_alphanumeric()
                || bytes[idx - 1] == b'-'
                || bytes[idx - 1] == b'_');
        if !prev_is_ident {
            return true;
        }
    }
    // Check every `url(`
    for (idx, _) in lower.match_indices("url(") {
        let prev_is_ident = idx > 0
            && (bytes[idx - 1].is_ascii_alphanumeric()
                || bytes[idx - 1] == b'-'
                || bytes[idx - 1] == b'_');
        if prev_is_ident {
            continue;
        }
        let rest = lower[idx + 4..].trim_start();
        let unquoted = rest.trim_start_matches(['"', '\'']).trim_start();
        let allowed = unquoted.starts_with('#') || unquoted.starts_with("data:image/");
        if !allowed {
            return true;
        }
    }
    false
}

/// Sanitize theme CSS: caps length at `MAX_THEME_CSS_BYTES`, strips any `@import`/`@font-face`
/// statements and any declarations that attempt to load external files.
pub fn sanitize_theme_css(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clipped: String = trimmed.chars().take(MAX_THEME_CSS_BYTES).collect();
    if !theme_css_loads_remote_files(&clipped) {
        return Some(clipped);
    }
    // Strip unsafe statements/declarations line-or-semicolon-wise so safe rules survive.
    let mut safe = String::with_capacity(clipped.len());
    let mut start = 0usize;
    let bytes = clipped.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        if b == b'(' || b == b'[' {
            depth += 1;
        } else if (b == b')' || b == b']') && depth > 0 {
            depth -= 1;
        } else if depth == 0 && matches!(b, b';' | b'{' | b'}') {
            let segment = &clipped[start..i];
            if !theme_css_loads_remote_files(segment) {
                safe.push_str(segment);
                safe.push(b as char);
            } else if b == b'{' || b == b'}' {
                safe.push(b as char);
            }
            start = i + 1;
        }
        i += 1;
    }
    if start < clipped.len() {
        let tail = &clipped[start..];
        if !theme_css_loads_remote_files(tail) {
            safe.push_str(tail);
        }
    }
    let final_css = safe.trim().to_string();
    if final_css.is_empty() {
        None
    } else {
        Some(final_css)
    }
}

/// Sanitize a syntax highlighting map (`syntax.<token> = { color, italic?, bold? }`).
pub fn sanitize_syntax_map(val: &Value) -> Option<Map<String, Value>> {
    let obj = val.as_object()?;
    let mut out = Map::new();
    for (k, v) in obj {
        if !SYNTAX_TOKEN_KEYS.contains(&k.as_str()) {
            continue;
        }
        if let Some(hex) = v.as_str().and_then(normalize_hex_color) {
            out.insert(k.clone(), json!({ "color": hex }));
            continue;
        }
        let Some(so) = v.as_object() else { continue };
        let mut entry = Map::new();
        if let Some(hex) = so.get("color").and_then(|c| c.as_str()).and_then(normalize_hex_color) {
            entry.insert("color".into(), Value::String(hex));
        }
        if let Some(italic) = so.get("italic").and_then(|b| b.as_bool()) {
            entry.insert("italic".into(), Value::Bool(italic));
        }
        if let Some(bold) = so.get("bold").and_then(|b| b.as_bool()) {
            entry.insert("bold".into(), Value::Bool(bold));
        }
        if !entry.is_empty() {
            out.insert(k.clone(), Value::Object(entry));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub fn sanitize_id(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect()
}

pub fn sanitize_theme_id_value(val: &Value) -> Value {
    let clean = sanitize_id(val.as_str().unwrap_or("light"));
    if clean.is_empty() {
        Value::String("light".into())
    } else {
        Value::String(clean)
    }
}

/// Detect an optional local background image (`<id>.png|.jpg|.jpeg|.webp` <= 16 MB) next to `<id>.json`.
pub fn find_theme_background_image(dir: &Path, theme_id: &str) -> Option<PathBuf> {
    let safe_id = sanitize_id(theme_id);
    if safe_id.is_empty() {
        return None;
    }
    let Ok(canon_dir) = fs::canonicalize(dir) else {
        return None;
    };
    for ext in ["webp", "png", "jpg", "jpeg"] {
        let cand = canon_dir.join(format!("{safe_id}.{ext}"));
        let Ok(meta) = fs::symlink_metadata(&cand) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_BG_IMAGE_BYTES {
            continue;
        }
        if let Ok(resolved) = fs::canonicalize(&cand) {
            if resolved.starts_with(&canon_dir) {
                return Some(resolved);
            }
        }
    }
    None
}

pub fn builtin_themes() -> Vec<ThemeSpec> {
    let mk = |id: &str,
              name: &str,
              mode: &str,
              desc: &str,
              sig: bool,
              t: [&str; 9]|
     -> ThemeSpec {
        ThemeSpec {
            id: id.into(),
            name: name.into(),
            mode: mode.into(),
            description: desc.into(),
            builtin: true,
            signature: sig,
            source_file: None,
            collection: None,
            css: None,
            syntax: None,
            background_image: None,
            tokens: ThemeTokens {
                bg_page: t[0].into(),
                bg_paper: t[1].into(),
                bg_white: t[2].into(),
                ink_primary: t[3].into(),
                ink_secondary: t[4].into(),
                ink_muted: t[5].into(),
                border_primary: t[6].into(),
                accent_pine: t[7].into(),
                accent_error: t[8].into(),
            },
        }
    };

    vec![
        mk(
            "light",
            "OFCH Light",
            "light",
            "Our signature Alabaster Linen & Botanical Pine",
            true,
            ["#f6f6f2", "#fbfbf8", "#ffffff", "#141917", "#313a37", "#66706c", "#c5ccc4", "#154236", "#9e3b2e"],
        ),
        mk(
            "dark",
            "OFCH Dark",
            "dark",
            "Our signature Deep Pine Slate & Sage Mint",
            true,
            ["#111816", "#17211e", "#1c2824", "#f4f5f0", "#ccd4cf", "#93a09a", "#303f3a", "#76c9ad", "#df7d6e"],
        ),
        mk(
            "dracula",
            "Dracula",
            "dark",
            "Iconic midnight charcoal & vibrant vampire violet",
            false,
            ["#282a36", "#21222c", "#313444", "#f8f8f2", "#d6d8e3", "#9aa2c6", "#44475a", "#bd93f9", "#ff5555"],
        ),
        mk(
            "catppuccin-mocha",
            "Catppuccin Mocha",
            "dark",
            "Soothing pastel mocha & lavender mauve",
            false,
            ["#1e1e2e", "#181825", "#26263a", "#cdd6f4", "#bac2de", "#9399b2", "#45475a", "#cba6f7", "#f38ba8"],
        ),
        mk(
            "one-dark-pro",
            "One Dark Pro",
            "dark",
            "Atom & VS Code classic charcoal & electric blue",
            false,
            ["#282c34", "#21252b", "#2f343f", "#e6ebf4", "#abb2bf", "#7f8796", "#3e4451", "#61afef", "#e06c75"],
        ),
        mk(
            "tokyo-night",
            "Tokyo Night",
            "dark",
            "Deep Tokyo indigo & crisp periwinkle neon",
            false,
            ["#1a1b26", "#16161e", "#222436", "#c0caf5", "#a9b1d6", "#787c99", "#343a59", "#7aa2f7", "#f7768e"],
        ),
        mk(
            "gruvbox-dark",
            "Gruvbox Dark",
            "dark",
            "Retro roasted umber & warm ochre gold",
            false,
            ["#282828", "#1d2021", "#32302f", "#ebdbb2", "#d5c4a1", "#a89984", "#504945", "#fabd2f", "#fb4934"],
        ),
        mk(
            "nord-frost",
            "Nord",
            "dark",
            "Arctic polar slate & glacier frost blue",
            false,
            ["#2e3440", "#272c36", "#3b4252", "#eceff4", "#d8dee9", "#9aa5b8", "#4c566a", "#88c0d0", "#bf616a"],
        ),
        mk(
            "rose-pine",
            "Rosé Pine",
            "dark",
            "Velvet plum charcoal & dusty rose",
            false,
            ["#191724", "#1f1d2e", "#26233a", "#e0def4", "#c4c0dc", "#908caa", "#3b3752", "#ebbcba", "#eb6f92"],
        ),
        mk(
            "solarized-linen",
            "Solarized Light",
            "light",
            "Classic Ethan Schoonover cream & ocean cyan",
            false,
            ["#fdf6e3", "#eee8d5", "#fffcf2", "#073642", "#2f535d", "#657b83", "#cdc5b0", "#268bd2", "#dc322f"],
        ),
        mk(
            "paper-sepia",
            "Archival Sepia",
            "light",
            "Warm book parchment & burnt sienna",
            false,
            ["#f4efe6", "#faf6ef", "#fffdf9", "#211a14", "#43382e", "#77685a", "#cfc4b4", "#9a4326", "#b3362a"],
        ),
        mk(
            "swiss-editorial",
            "Swiss Editorial",
            "light",
            "Crisp gallery white & cobalt ink",
            false,
            ["#f7f8fa", "#fcfcfd", "#ffffff", "#101318", "#333a45", "#646e7d", "#c8ced8", "#1d4ed8", "#c4322b"],
        ),
    ]
}

pub fn parse_theme_object(
    obj: &Map<String, Value>,
    fallback_id: Option<&str>,
    source_file: Option<String>,
) -> Option<ThemeSpec> {
    let name: String = obj
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(64)
        .collect();
    if name.is_empty() {
        return None;
    }

    let derived_from_name = {
        let slug: String = name
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let slug = slug.trim_matches('-').to_string();
        if slug.is_empty() {
            "custom-theme".to_string()
        } else if slug.starts_with("custom-") {
            slug.chars().take(48).collect()
        } else {
            format!("custom-{}", slug.chars().take(40).collect::<String>())
        }
    };

    let raw_id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .or(fallback_id)
        .unwrap_or(&derived_from_name);
    let id = sanitize_id(raw_id);
    if id.is_empty() {
        return None;
    }
    let description: String = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();

    let (mode, tokens) = if let Some(tokens_in) = obj.get("tokens").and_then(|v| v.as_object()) {
        // Strict validation: if any provided token key has an invalid hex color, reject the theme
        // (protects against CSS-injection payloads in token values).
        for key in THEME_TOKEN_KEYS {
            if let Some(raw_val) = tokens_in.get(*key) {
                if raw_val.as_str().and_then(normalize_hex_color).is_none() {
                    return None;
                }
            }
        }
        let get_hex = |k: &str| -> Option<String> {
            tokens_in.get(k).and_then(|v| v.as_str()).and_then(normalize_hex_color)
        };
        if let (
            Some(bg_page),
            Some(bg_paper),
            Some(bg_white),
            Some(ink_primary),
            Some(ink_secondary),
            Some(ink_muted),
            Some(border_primary),
            Some(accent_pine),
            Some(accent_error),
        ) = (
            get_hex("bg_page"),
            get_hex("bg_paper"),
            get_hex("bg_white"),
            get_hex("ink_primary"),
            get_hex("ink_secondary"),
            get_hex("ink_muted"),
            get_hex("border_primary"),
            get_hex("accent_pine"),
            get_hex("accent_error"),
        ) {
            let mode = match obj.get("mode").or_else(|| obj.get("appearance")).and_then(|v| v.as_str()) {
                Some("dark") => "dark".to_string(),
                Some("light") => "light".to_string(),
                _ => detect_mode_from_bg(&bg_page).to_string(),
            };
            (
                mode,
                ThemeTokens {
                    bg_page,
                    bg_paper,
                    bg_white,
                    ink_primary,
                    ink_secondary,
                    ink_muted,
                    border_primary,
                    accent_pine,
                    accent_error,
                },
            )
        } else {
            // Partial tokens with at least bg_page + accent_pine → harmonize missing tokens
            let bg = get_hex("bg_page")?;
            let accent = get_hex("accent_pine")?;
            let (auto_mode, mut harm) = harmonize_tokens(
                &bg,
                get_hex("ink_primary").as_deref(),
                &accent,
                get_hex("accent_error").as_deref(),
            );
            if let Some(v) = get_hex("bg_paper") { harm.bg_paper = v; }
            if let Some(v) = get_hex("bg_white") { harm.bg_white = v; }
            if let Some(v) = get_hex("ink_secondary") { harm.ink_secondary = v; }
            if let Some(v) = get_hex("ink_muted") { harm.ink_muted = v; }
            if let Some(v) = get_hex("border_primary") { harm.border_primary = v; }
            let mode = match obj.get("mode").or_else(|| obj.get("appearance")).and_then(|v| v.as_str()) {
                Some("dark") => "dark".to_string(),
                Some("light") => "light".to_string(),
                _ => auto_mode,
            };
            (mode, harm)
        }
    } else if let (Some(canvas), Some(accent)) = (
        obj.get("canvas").and_then(|v| v.as_str()).and_then(normalize_hex_color),
        obj.get("accent").and_then(|v| v.as_str()).and_then(normalize_hex_color),
    ) {
        // Minimal seed format: { name, canvas, accent, ink?, error?, mode?, css? }
        let ink = obj.get("ink").and_then(|v| v.as_str()).and_then(normalize_hex_color);
        let err = obj.get("error").and_then(|v| v.as_str()).and_then(normalize_hex_color);
        let (auto_mode, harm) = harmonize_tokens(&canvas, ink.as_deref(), &accent, err.as_deref());
        let mode = match obj.get("mode").or_else(|| obj.get("appearance")).and_then(|v| v.as_str()) {
            Some("dark") => "dark".to_string(),
            Some("light") => "light".to_string(),
            _ => auto_mode,
        };
        (mode, harm)
    } else {
        return None;
    };

    let css = obj
        .get("css")
        .and_then(|v| v.as_str())
        .and_then(sanitize_theme_css);
    let syntax = obj.get("syntax").and_then(sanitize_syntax_map);
    let collection = obj
        .get("collection")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().chars().take(80).collect::<String>())
        .filter(|s| !s.is_empty());

    Some(ThemeSpec {
        id,
        name,
        mode,
        description,
        builtin: false,
        signature: false,
        source_file,
        collection,
        css,
        syntax,
        background_image: None,
        tokens,
    })
}

// ── JSONC Stripper & VS Code Theme Converter ─────────────────────────────────

/// Strip `//` line comments, `/* ... */` block comments, and trailing commas outside JSON strings.
pub fn strip_jsonc(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut no_comments = String::with_capacity(raw.len());
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if b == b'\\' && i + 1 < bytes.len() {
                no_comments.push(b as char);
                i += 1;
                if let Some(ch) = raw[i..].chars().next() {
                    no_comments.push(ch);
                    i += ch.len_utf8();
                }
                continue;
            }
            if b == b'"' {
                in_str = false;
            }
            if let Some(ch) = raw[i..].chars().next() {
                no_comments.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push('"');
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if let Some(ch) = raw[i..].chars().next() {
            no_comments.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    // Second pass: remove trailing commas before `}` or `]` outside strings.
    let nb = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    let mut s_in = false;
    while j < nb.len() {
        let b = nb[j];
        if s_in {
            if b == b'\\' && j + 1 < nb.len() {
                out.push(b as char);
                j += 1;
                if let Some(ch) = no_comments[j..].chars().next() {
                    out.push(ch);
                    j += ch.len_utf8();
                }
                continue;
            }
            if b == b'"' {
                s_in = false;
            }
            if let Some(ch) = no_comments[j..].chars().next() {
                out.push(ch);
                j += ch.len_utf8();
            }
            continue;
        }
        if b == b'"' {
            s_in = true;
            out.push('"');
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < nb.len() && matches!(nb[k], b' ' | b'\t' | b'\r' | b'\n') {
                k += 1;
            }
            if k < nb.len() && (nb[k] == b'}' || nb[k] == b']') {
                j += 1;
                continue;
            }
        }
        if let Some(ch) = no_comments[j..].chars().next() {
            out.push(ch);
            j += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn match_textmate_scope(scope: &str) -> Option<&'static str> {
    let s = scope.trim().to_ascii_lowercase();
    if s.starts_with("comment") || s.starts_with("punctuation.definition.comment") {
        Some("comment")
    } else if s.starts_with("markup.inserted") {
        Some("inserted")
    } else if s.starts_with("markup.deleted") {
        Some("deleted")
    } else if s.starts_with("markup.heading") {
        Some("heading")
    } else if s.starts_with("keyword.operator") {
        Some("operator")
    } else if s.starts_with("keyword") || s.starts_with("storage.type") || s.starts_with("storage.modifier") {
        Some("keyword")
    } else if s.starts_with("string") {
        Some("string")
    } else if s.starts_with("constant.numeric") {
        Some("number")
    } else if s.starts_with("constant.language") || s.starts_with("constant.character") || s == "constant" {
        Some("constant")
    } else if s.starts_with("entity.name.function") || s.starts_with("meta.function-call") {
        Some("function")
    } else if s.starts_with("entity.name.type")
        || s.starts_with("entity.name.class")
        || s.starts_with("entity.name.struct")
        || s.starts_with("support.type")
        || s.starts_with("support.class")
    {
        Some("type")
    } else if s.starts_with("entity.name.tag") {
        Some("tag")
    } else if s.starts_with("entity.other.attribute-name") {
        Some("attribute")
    } else if s.starts_with("support.function") || s.starts_with("support.constant") || s.starts_with("variable.language") {
        Some("builtin")
    } else if s.starts_with("variable.other.property") || s.starts_with("support.type.property-name") {
        Some("property")
    } else if s.starts_with("variable") {
        Some("variable")
    } else if s.starts_with("punctuation") {
        Some("punctuation")
    } else {
        None
    }
}

/// Convert a VS Code color theme JSON/JSONC object into an OFCH `ThemeSpec` (including syntax highlighting colors!).
pub fn convert_vscode_theme_value(
    obj: &Map<String, Value>,
    fallback_name: Option<&str>,
    collection: Option<String>,
) -> Result<ThemeSpec, String> {
    let colors = obj
        .get("colors")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "VS Code theme is missing a \"colors\" object".to_string())?;

    let name: String = obj
        .get("displayName")
        .or_else(|| obj.get("name"))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(fallback_name)
        .unwrap_or("Imported VS Code Theme")
        .chars()
        .take(64)
        .collect();

    let raw_type = obj
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let pick_raw = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = colors.get(*k).and_then(|v| v.as_str()) {
                if let Some(hex) = normalize_hex_color(s) {
                    return Some(hex);
                }
            }
        }
        None
    };

    let bg_page = pick_raw(&["editor.background", "sideBar.background", "panel.background"])
        .unwrap_or_else(|| {
            if raw_type.contains("light") {
                "#f6f6f2".to_string()
            } else {
                "#1e1e2e".to_string()
            }
        });

    let mode = if raw_type == "light" || raw_type == "hclight" {
        "light".to_string()
    } else if raw_type == "dark" || raw_type == "hc" || raw_type == "hcdark" {
        "dark".to_string()
    } else {
        detect_mode_from_bg(&bg_page).to_string()
    };
    let is_dark = mode == "dark";

    let pick_over_bg = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(s) = colors.get(*k).and_then(|v| v.as_str()) {
                if let Some(hex) = normalize_hex_over_bg(s, &bg_page) {
                    return Some(hex);
                }
            }
        }
        None
    };

    let ink_primary = pick_over_bg(&["editor.foreground", "foreground", "sideBar.foreground"])
        .unwrap_or_else(|| if is_dark { "#eef0f4".into() } else { "#141917".into() });

    let accent_pine = pick_over_bg(&[
        "button.background",
        "focusBorder",
        "textLink.foreground",
        "activityBarBadge.background",
        "badge.background",
        "progressBar.background",
    ])
    .unwrap_or_else(|| if is_dark { "#7aa2f7".into() } else { "#154236".into() });

    let accent_error = pick_over_bg(&[
        "errorForeground",
        "editorError.foreground",
        "inputValidation.errorBorder",
    ])
    .unwrap_or_else(|| if is_dark { "#f7768e".into() } else { "#c4322b".into() });

    let (_, mut tokens) = harmonize_tokens(
        &bg_page,
        Some(&ink_primary),
        &accent_pine,
        Some(&accent_error),
    );

    if let Some(v) = pick_over_bg(&["sideBar.background", "panel.background", "editorWidget.background"]) {
        if v != bg_page {
            tokens.bg_paper = v;
        }
    }
    if let Some(v) = pick_over_bg(&["input.background", "editorWidget.background", "dropdown.background"]) {
        if v != bg_page {
            tokens.bg_white = v;
        }
    }
    if let Some(v) = pick_over_bg(&["sideBar.foreground", "foreground"]) {
        if v != ink_primary {
            tokens.ink_secondary = v;
        }
    }
    if let Some(v) = pick_over_bg(&["descriptionForeground", "input.placeholderForeground", "disabledForeground"]) {
        tokens.ink_muted = v;
    }
    if let Some(v) = pick_over_bg(&["panel.border", "sideBar.border", "editorGroup.border", "input.border"]) {
        tokens.border_primary = v;
    }

    // Parse TextMate `tokenColors` into canonical syntax map
    let mut syntax = Map::new();
    if let Some(tc_arr) = obj.get("tokenColors").and_then(|v| v.as_array()) {
        for rule in tc_arr.iter().take(2000) {
            let Some(ro) = rule.as_object() else { continue };
            let Some(settings) = ro.get("settings").and_then(|v| v.as_object()) else {
                continue;
            };
            let fg = settings
                .get("foreground")
                .and_then(|v| v.as_str())
                .and_then(|s| normalize_hex_over_bg(s, &bg_page));
            let font_style = settings
                .get("fontStyle")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let italic = font_style.contains("italic");
            let bold = font_style.contains("bold");
            if fg.is_none() && !italic && !bold {
                continue;
            }
            let scopes: Vec<String> = match ro.get("scope") {
                Some(Value::String(s)) => s.split(',').map(|x| x.trim().to_string()).collect(),
                Some(Value::Array(arr)) => arr
                    .iter()
                    .filter_map(|v| v.as_str().map(|x| x.trim().to_string()))
                    .collect(),
                _ => Vec::new(),
            };
            for scope in scopes {
                if let Some(tok_key) = match_textmate_scope(&scope) {
                    if !syntax.contains_key(tok_key) {
                        let mut entry = Map::new();
                        if let Some(ref c) = fg {
                            entry.insert("color".into(), Value::String(c.clone()));
                        }
                        if italic {
                            entry.insert("italic".into(), Value::Bool(true));
                        }
                        if bold {
                            entry.insert("bold".into(), Value::Bool(true));
                        }
                        if !entry.is_empty() {
                            syntax.insert(tok_key.to_string(), Value::Object(entry));
                        }
                    }
                }
            }
        }
    }

    let slug: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let slug = slug.trim_matches('-').to_string();
    let id = sanitize_id(&format!(
        "vscode-{}",
        if slug.is_empty() { "theme" } else { &slug }
    ));

    Ok(ThemeSpec {
        id,
        name: name.clone(),
        mode,
        description: match &collection {
            Some(c) => format!("Imported from {c}"),
            None => "Imported VS Code theme".to_string(),
        },
        builtin: false,
        signature: false,
        source_file: None,
        collection,
        css: None,
        syntax: if syntax.is_empty() { None } else { Some(syntax) },
        background_image: None,
        tokens,
    })
}

pub fn convert_vscode_theme_json(
    raw_jsonc: &str,
    fallback_name: Option<&str>,
    collection: Option<String>,
) -> Result<ThemeSpec, String> {
    let clean = strip_jsonc(raw_jsonc);
    let val: Value = serde_json::from_str(&clean)
        .map_err(|e| format!("Invalid VS Code theme JSON: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "VS Code theme JSON must be an object".to_string())?;
    convert_vscode_theme_value(obj, fallback_name, collection)
}

pub fn sanitize_custom_themes_array(val: &Value) -> Vec<ThemeSpec> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let builtin_ids: HashSet<String> = builtin_themes().into_iter().map(|t| t.id).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr.iter().take(80) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        if let Some(spec) = parse_theme_object(obj, None, None) {
            if !builtin_ids.contains(&spec.id) && seen.insert(spec.id.clone()) {
                out.push(spec);
            }
        }
    }
    out
}

/// Load drop-in `*.json` custom theme files from `dir` (e.g. `~/.one-ai-company-ofch/themes/`).
pub fn load_themes_dir(dir: &Path) -> Vec<ThemeSpec> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .and_then(|ext| ext.to_str())
                    .map(|ext| ext.eq_ignore_ascii_case("json"))
                    .unwrap_or(false)
        })
        .collect();
    paths.sort();

    let builtin_ids: HashSet<String> = builtin_themes().into_iter().map(|t| t.id).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for p in paths.into_iter().take(80) {
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        if raw.len() > MAX_THEME_FILE_BYTES {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let fname = p
            .file_name()
            .and_then(|n| n.to_str())
            .map(String::from);
        let stem = p
            .file_stem()
            .and_then(|s| s.to_str())
            .map(|s| {
                let s = s.strip_suffix(".ofch-theme").unwrap_or(s);
                let clean = sanitize_id(&s.to_ascii_lowercase());
                if clean.starts_with("custom-") || clean.starts_with("vscode-") {
                    clean
                } else {
                    format!("custom-{clean}")
                }
            });
        if let Some(mut spec) = parse_theme_object(&obj, stem.as_deref(), fname) {
            if !builtin_ids.contains(&spec.id) && seen.insert(spec.id.clone()) {
                if let Some(bg_path) = find_theme_background_image(dir, &spec.id) {
                    spec.background_image = bg_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                }
                out.push(spec);
            }
        }
    }
    out
}

/// Atomically save a single custom theme `<id>.json` inside `dir`.
pub fn save_single_theme_file(dir: &Path, theme: &ThemeSpec) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let safe = sanitize_id(&theme.id);
    if safe.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "Invalid theme ID",
        ));
    }
    let target = dir.join(format!("{safe}.json"));
    let tmp = dir.join(format!(".{safe}.json.tmp"));
    let body = serde_json::to_string_pretty(&theme.to_file_json())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    fs::write(&tmp, format!("{body}\n"))?;
    fs::rename(&tmp, &target)?;
    Ok(target)
}

/// Remove custom CSS from a theme file in `dir` (panic recovery).
pub fn clear_theme_css_in_dir(dir: &Path, theme_id: &str) -> Result<bool, String> {
    let safe = sanitize_id(theme_id);
    if safe.is_empty() {
        return Err("Invalid theme id".into());
    }
    let themes = load_themes_dir(dir);
    let Some(mut found) = themes.into_iter().find(|t| t.id == safe) else {
        return Ok(false);
    };
    found.css = None;
    save_single_theme_file(dir, &found).map_err(|e| e.to_string())?;
    Ok(true)
}

/// Sync a list of custom themes to individual `<id>.json` files inside `dir`.
/// Removes deleted theme files inside `dir` while preserving symlink targets safely.
pub fn sync_themes_dir(dir: &Path, themes: &[ThemeSpec]) {
    let _ = fs::create_dir_all(dir);
    let keep_ids: HashSet<&str> = themes.iter().map(|t| t.id.as_str()).collect();

    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.filter_map(|e| e.ok()) {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let is_json = p
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.eq_ignore_ascii_case("json"))
                .unwrap_or(false);
            if !is_json {
                continue;
            }
            let stem_id = p
                .file_stem()
                .and_then(|s| s.to_str())
                .map(|s| s.strip_suffix(".ofch-theme").unwrap_or(s))
                .map(sanitize_id)
                .unwrap_or_default();
            let parsed_id = fs::read_to_string(&p)
                .ok()
                .and_then(|r| serde_json::from_str::<Value>(&r).ok())
                .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(sanitize_id))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if stem_id.starts_with("custom-") || stem_id.starts_with("vscode-") {
                        stem_id.clone()
                    } else {
                        format!("custom-{stem_id}")
                    }
                });
            if !parsed_id.is_empty() && !keep_ids.contains(parsed_id.as_str()) {
                let _ = fs::remove_file(&p);
            }
        }
    }

    for theme in themes {
        let _ = save_single_theme_file(dir, theme);
    }
}

/// Merge drop-in file themes (authoritative) with any legacy inline custom themes.
pub fn load_merged_custom_themes(dir: &Path, inline_val: Option<&Value>) -> Vec<ThemeSpec> {
    let mut out = load_themes_dir(dir);
    let mut seen: HashSet<String> = out.iter().map(|t| t.id.clone()).collect();
    if let Some(val) = inline_val {
        for mut t in sanitize_custom_themes_array(val) {
            if seen.insert(t.id.clone()) {
                if let Some(bg_path) = find_theme_background_image(dir, &t.id) {
                    t.background_image = bg_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(String::from);
                }
                out.push(t);
            }
        }
    }
    out
}

/// Read the active theme ID from shared `~/.one-ai-company-ofch/settings.json` (if present).
pub fn read_shared_active_theme() -> Option<String> {
    let raw = fs::read_to_string(shared_settings_path()).ok()?;
    let val: Value = serde_json::from_str(&raw).ok()?;
    val.get("theme")
        .and_then(|v| v.as_str())
        .map(sanitize_id)
        .filter(|s| !s.is_empty())
}

/// Update `"theme"` inside shared `~/.one-ai-company-ofch/settings.json` (preserving all other keys).
pub fn write_shared_active_theme(theme_id: &str) {
    let clean = sanitize_id(theme_id);
    if clean.is_empty() {
        return;
    }
    let path = shared_settings_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut obj = fs::read_to_string(&path)
        .ok()
        .and_then(|r| serde_json::from_str::<Value>(&r).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    obj.insert("theme".into(), Value::String(clean));
    if let Ok(body) = serde_json::to_string_pretty(&Value::Object(obj)) {
        let tmp = path.with_extension("json.theme.tmp");
        if fs::write(&tmp, format!("{body}\n")).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dropin_themes_folder_and_halftone_ramp() {
        let tmp = std::env::temp_dir().join(format!("ofch-core-themes-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        fs::write(
            tmp.join("kyoto-matcha.json"),
            r##"{
  "name": "Kyoto Matcha",
  "mode": "dark",
  "description": "Dotfiles matcha green",
  "tokens": {
    "bg_page": "#141a15",
    "bg_paper": "#1b231d",
    "bg_white": "#222d24",
    "ink_primary": "#edf2eb",
    "ink_secondary": "#c7d4c4",
    "ink_muted": "#8a9b88",
    "border_primary": "#334235",
    "accent_pine": "#98c379",
    "accent_error": "#e06c75"
  }
}"##,
        )
        .unwrap();

        // Malicious CSS injection in token should be silently skipped
        fs::write(
            tmp.join("evil.json"),
            r##"{"name":"Evil","mode":"dark","tokens":{"bg_page":"red; url(evil)","bg_paper":"#111","bg_white":"#222","ink_primary":"#fff","ink_secondary":"#ccc","ink_muted":"#999","border_primary":"#333","accent_pine":"#0f0","accent_error":"#f00"}}"##,
        )
        .unwrap();

        // Minimal seed format should auto-harmonize
        fs::write(
            tmp.join("minimal-wave.json"),
            r##"{"name":"Minimal Wave","canvas":"#10141f","accent":"#61afef","css":"[data-slot=\"sidebar\"] { border-right-width: 2px; }"}"##,
        )
        .unwrap();

        let loaded = load_themes_dir(&tmp);
        assert_eq!(loaded.len(), 2);
        let kyoto = loaded.iter().find(|t| t.id == "custom-kyoto-matcha").unwrap();
        assert_eq!(kyoto.source_file.as_deref(), Some("kyoto-matcha.json"));
        let minimal = loaded.iter().find(|t| t.id == "custom-minimal-wave").unwrap();
        assert_eq!(minimal.mode, "dark");
        assert!(minimal.css.as_deref().unwrap().contains("border-right-width"));

        let ramp = build_halftone_ramp(&kyoto.tokens.accent_pine);
        assert_eq!(ramp[3], (152, 195, 121));
        assert!(ramp[0].0 > ramp[3].0);
        assert!(ramp[4].0 < ramp[3].0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_theme_css_sanitizer_blocks_remote_fetches_and_escapes() {
        assert!(!theme_css_loads_remote_files(
            "[data-slot=\"sidebar\"] { background: var(--theme-background-image); border-radius: 0; }"
        ));
        assert!(!theme_css_loads_remote_files(
            "body { background-image: url(\"data:image/png;base64,AAAA\"); filter: url(#noise); }"
        ));
        assert!(theme_css_loads_remote_files("@import url('https://evil.example/a.css');"));
        assert!(theme_css_loads_remote_files("body { background: url(https://evil.example/x.png); }"));
        assert!(theme_css_loads_remote_files("body { background: \\75\\72\\6c(https://evil.example/x.png); }"));
        assert!(theme_css_loads_remote_files("body { background: image-set('https://evil.example/a.png' 1x); }"));
        assert!(theme_css_loads_remote_files("body { background: url(data:text/html,<script>alert(1)</script>); }"));

        let cleaned = sanitize_theme_css(
            "@import 'https://evil.example/x.css'; [data-slot=\"sidebar\"] { background: url(https://evil.example/a.png); padding: 8px; }",
        )
        .unwrap();
        assert!(!cleaned.contains("evil.example"));
        assert!(cleaned.contains("padding: 8px"));
    }

    #[test]
    fn test_convert_vscode_theme_jsonc_with_syntax() {
        let jsonc = r##"{
            // Night Owl inspired sample
            "name": "Night Owl Mini",
            "type": "dark",
            "colors": {
                "editor.background": "#011627",
                "sideBar.background": "#01111d",
                "editor.foreground": "#d6deeb",
                "button.background": "#7e57c2",
                "errorForeground": "#ef5350",
            },
            "tokenColors": [
                { "scope": "comment", "settings": { "foreground": "#637777", "fontStyle": "italic" } },
                { "scope": ["keyword", "storage.type"], "settings": { "foreground": "#c792ea" } },
                { "scope": "string", "settings": { "foreground": "#ecc48d" } },
            ],
        }"##;
        let spec = convert_vscode_theme_json(jsonc, None, Some("Open VSX".into())).unwrap();
        assert_eq!(spec.mode, "dark");
        assert_eq!(spec.tokens.bg_page, "#011627");
        assert_eq!(spec.tokens.accent_pine, "#7e57c2");
        let syn = spec.syntax.as_ref().expect("syntax colors");
        assert_eq!(syn["comment"]["color"], "#637777");
        assert_eq!(syn["comment"]["italic"], true);
        assert_eq!(syn["keyword"]["color"], "#c792ea");
        assert_eq!(syn["string"]["color"], "#ecc48d");
    }
}
