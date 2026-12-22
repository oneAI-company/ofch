//! Shared theme catalog, drop-in `~/.one-ai-company-ofch/themes/*.json` loader,
//! strict hex-color sanitization, and Desktop ↔ Rust CLI palette synchronization.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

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
    (hex.len() == 3 || hex.len() == 6) && hex.chars().all(|c| c.is_ascii_hexdigit())
}

pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let s = raw.trim();
    if !is_valid_hex_color(s) {
        return None;
    }
    let hex = &s[1..];
    if hex.len() == 3 {
        let mut out = String::with_capacity(7);
        out.push('#');
        for ch in hex.chars() {
            let low = ch.to_ascii_lowercase();
            out.push(low);
            out.push(low);
        }
        Some(out)
    } else {
        Some(format!("#{}", hex.to_ascii_lowercase()))
    }
}

pub fn hex_to_rgb(hex: &str) -> (u8, u8, u8) {
    let clean = normalize_hex_color(hex).unwrap_or_else(|| "#154236".to_string());
    let r = u8::from_str_radix(&clean[1..3], 16).unwrap_or(21);
    let g = u8::from_str_radix(&clean[3..5], 16).unwrap_or(66);
    let b = u8::from_str_radix(&clean[5..7], 16).unwrap_or(54);
    (r, g, b)
}

pub fn mix_rgb(a: (u8, u8, u8), b: (u8, u8, u8), weight_b: f32) -> (u8, u8, u8) {
    let w = weight_b.clamp(0.0, 1.0);
    let blend = |x: u8, y: u8| -> u8 {
        ((x as f32) + ((y as f32) - (x as f32)) * w).round().clamp(0.0, 255.0) as u8
    };
    (blend(a.0, b.0), blend(a.1, b.1), blend(a.2, b.2))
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
    let raw_id = obj
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .or(fallback_id)
        .unwrap_or("");
    let id = sanitize_id(raw_id);
    if id.is_empty() {
        return None;
    }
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
    let mode = match obj.get("mode").and_then(|v| v.as_str()) {
        Some("dark") => "dark".to_string(),
        _ => "light".to_string(),
    };
    let description: String = obj
        .get("description")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .chars()
        .take(120)
        .collect();

    let tokens_in = obj.get("tokens").and_then(|v| v.as_object())?;
    let get_hex = |k: &str| -> Option<String> {
        tokens_in.get(k).and_then(|v| v.as_str()).and_then(normalize_hex_color)
    };
    let tokens = ThemeTokens {
        bg_page: get_hex("bg_page")?,
        bg_paper: get_hex("bg_paper")?,
        bg_white: get_hex("bg_white")?,
        ink_primary: get_hex("ink_primary")?,
        ink_secondary: get_hex("ink_secondary")?,
        ink_muted: get_hex("ink_muted")?,
        border_primary: get_hex("border_primary")?,
        accent_pine: get_hex("accent_pine")?,
        accent_error: get_hex("accent_error")?,
    };

    Some(ThemeSpec {
        id,
        name,
        mode,
        description,
        builtin: false,
        signature: false,
        source_file,
        tokens,
    })
}

pub fn sanitize_custom_themes_array(val: &Value) -> Vec<ThemeSpec> {
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let builtin_ids: HashSet<String> = builtin_themes().into_iter().map(|t| t.id).collect();
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in arr.iter().take(50) {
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
    for p in paths.into_iter().take(50) {
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        if raw.len() > 64 * 1024 {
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
                if clean.starts_with("custom-") {
                    clean
                } else {
                    format!("custom-{clean}")
                }
            });
        if let Some(spec) = parse_theme_object(&obj, stem.as_deref(), fname) {
            if !builtin_ids.contains(&spec.id) && seen.insert(spec.id.clone()) {
                out.push(spec);
            }
        }
    }
    out
}

/// Sync a list of custom themes to individual `<id>.json` files inside `dir`.
/// Removes deleted theme files inside `dir` while preserving symlink targets safely.
pub fn sync_themes_dir(dir: &Path, themes: &[ThemeSpec]) {
    let _ = fs::create_dir_all(dir);
    let keep_ids: HashSet<&str> = themes.iter().map(|t| t.id.as_str()).collect();

    // Remove `.json` files in `dir` whose parsed theme id is no longer in `keep_ids`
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
                    if stem_id.starts_with("custom-") {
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
        let safe = sanitize_id(&theme.id);
        if safe.is_empty() {
            continue;
        }
        let target = dir.join(format!("{safe}.json"));
        let tmp = dir.join(format!(".{safe}.json.tmp"));
        if let Ok(body) = serde_json::to_string_pretty(&theme.to_file_json()) {
            if fs::write(&tmp, format!("{body}\n")).is_ok() {
                let _ = fs::rename(&tmp, &target);
            }
        }
    }
}

/// Merge drop-in file themes (authoritative) with any legacy inline custom themes.
pub fn load_merged_custom_themes(dir: &Path, inline_val: Option<&Value>) -> Vec<ThemeSpec> {
    let mut out = load_themes_dir(dir);
    let mut seen: HashSet<String> = out.iter().map(|t| t.id.clone()).collect();
    if let Some(val) = inline_val {
        for t in sanitize_custom_themes_array(val) {
            if seen.insert(t.id.clone()) {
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

        // Drop a dotfiles JSON theme without an explicit `id` field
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

        // Malicious CSS injection file should be silently skipped
        fs::write(
            tmp.join("evil.json"),
            r##"{"name":"Evil","mode":"dark","tokens":{"bg_page":"red; url(evil)","bg_paper":"#111","bg_white":"#222","ink_primary":"#fff","ink_secondary":"#ccc","ink_muted":"#999","border_primary":"#333","accent_pine":"#0f0","accent_error":"#f00"}}"##,
        )
        .unwrap();

        let loaded = load_themes_dir(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "custom-kyoto-matcha");
        assert_eq!(loaded[0].source_file.as_deref(), Some("kyoto-matcha.json"));

        let ramp = build_halftone_ramp(&loaded[0].tokens.accent_pine);
        assert_eq!(ramp[3], (152, 195, 121));
        assert!(ramp[0].0 > ramp[3].0);
        assert!(ramp[4].0 < ramp[3].0);

        let _ = fs::remove_dir_all(&tmp);
    }
}
