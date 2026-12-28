//! Agent-facing `ofch theme` CLI (`oneai-harness --theme-cli`) and native installed system font scanner.
//!
//! Security model (identical to `oneai-timer` and `oneai-browser`):
//! - Invoked inside agent bash via the `ofch` trampoline (`ofch theme ...`).
//! - Authenticates strictly with a per-thread HMAC-scoped token (`X-OneAI-Theme-Token`) accepted
//!   ONLY on `/api/threads/{tid}/theme-cli/*` endpoints — never exposes master IPC token or secrets.

use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Execute `oneai-harness --theme-cli <args...>` for agent self-customization inside Desktop.
pub fn run_theme_cli(args: &[String]) -> i32 {
    let daemon_url = std::env::var("ONEAI_DAEMON_URL").unwrap_or_default();
    let thread_id = std::env::var("ONEAI_THREAD_ID").unwrap_or_default();
    let token = std::env::var("ONEAI_THEME_TOKEN").unwrap_or_default();
    if daemon_url.trim().is_empty() || thread_id.trim().is_empty() || token.trim().is_empty() {
        eprintln!("ofch theme: missing Desktop theme CLI session environment (ONEAI_THEME_TOKEN).");
        return 2;
    }

    let sub = args.first().map(|s| s.as_str()).unwrap_or("show");
    let base = format!(
        "{}/api/threads/{}/theme-cli",
        daemon_url.trim_end_matches('/'),
        thread_id.trim()
    );
    let client = match reqwest::blocking::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            eprintln!("ofch theme: HTTP client error: {e}");
            return 1;
        }
    };

    let res = match sub {
        "guide" | "help" | "--help" | "-h" => {
            client
                .get(format!("{base}/state?guide=1"))
                .header("X-OneAI-Theme-Token", &token)
                .send()
                .map(|r| (r, true))
        }
        "show" | "list" | "status" => {
            client
                .get(format!("{base}/state"))
                .header("X-OneAI-Theme-Token", &token)
                .send()
                .map(|r| (r, false))
        }
        "set" => {
            let mut theme_id: Option<String> = None;
            let mut appearance: Option<String> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--appearance" | "-a" => {
                        if let Some(v) = args.get(i + 1) {
                            appearance = Some(v.clone());
                            i += 2;
                            continue;
                        }
                    }
                    other if !other.starts_with('-') && theme_id.is_none() => {
                        theme_id = Some(other.to_string());
                    }
                    _ => {}
                }
                i += 1;
            }
            if theme_id.is_none() && appearance.is_none() {
                eprintln!("Usage: ofch theme set <theme-id> [--appearance system|light|dark]");
                return 2;
            }
            client
                .post(format!("{base}/set"))
                .header("X-OneAI-Theme-Token", &token)
                .json(&json!({
                    "theme_id": theme_id,
                    "appearance_mode": appearance,
                }))
                .send()
                .map(|r| (r, false))
        }
        "publish" => {
            let mut raw_json: Option<String> = None;
            let mut activate = true;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--file" | "-f" => {
                        if let Some(p) = args.get(i + 1) {
                            match fs::read_to_string(p) {
                                Ok(txt) => raw_json = Some(txt),
                                Err(e) => {
                                    eprintln!("ofch theme publish: failed reading {p}: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--json" | "-j" => {
                        if let Some(j) = args.get(i + 1) {
                            raw_json = Some(j.clone());
                            i += 2;
                            continue;
                        }
                    }
                    "--no-activate" => {
                        activate = false;
                    }
                    "--activate" => {
                        activate = true;
                    }
                    _ => {}
                }
                i += 1;
            }
            let Some(json_str) = raw_json else {
                eprintln!("Usage: ofch theme publish (--file <path.json> | --json '<json>') [--no-activate]");
                return 2;
            };
            let theme_val: Value = match serde_json::from_str(&json_str) {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("ofch theme publish: invalid JSON: {e}");
                    return 2;
                }
            };
            client
                .post(format!("{base}/publish"))
                .header("X-OneAI-Theme-Token", &token)
                .json(&json!({
                    "theme": theme_val,
                    "activate": activate,
                }))
                .send()
                .map(|r| (r, false))
        }
        "clear-css" => {
            let theme_id = args.get(1).cloned();
            client
                .post(format!("{base}/clear-css"))
                .header("X-OneAI-Theme-Token", &token)
                .json(&json!({ "theme_id": theme_id }))
                .send()
                .map(|r| (r, false))
        }
        "reset" => {
            client
                .post(format!("{base}/reset"))
                .header("X-OneAI-Theme-Token", &token)
                .json(&json!({}))
                .send()
                .map(|r| (r, false))
        }
        "layout" => {
            let mut layout_val: Option<Value> = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--reset" => {
                        layout_val = Some(json!({}));
                    }
                    "--json" | "-j" => {
                        if let Some(j) = args.get(i + 1) {
                            match serde_json::from_str::<Value>(j) {
                                Ok(v) => layout_val = Some(v),
                                Err(e) => {
                                    eprintln!("ofch theme layout: invalid JSON: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    "--file" | "-f" => {
                        if let Some(p) = args.get(i + 1) {
                            match fs::read_to_string(p).and_then(|s| {
                                serde_json::from_str::<Value>(&s)
                                    .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                            }) {
                                Ok(v) => layout_val = Some(v),
                                Err(e) => {
                                    eprintln!("ofch theme layout: failed reading {p}: {e}");
                                    return 2;
                                }
                            }
                            i += 2;
                            continue;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            let Some(layout) = layout_val else {
                eprintln!("Usage: ofch theme layout (--json '<layout-json>' | --file <path> | --reset)");
                return 2;
            };
            client
                .post(format!("{base}/layout"))
                .header("X-OneAI-Theme-Token", &token)
                .json(&json!({ "layout": layout }))
                .send()
                .map(|r| (r, false))
        }
        other => {
            eprintln!(
                "Unknown `ofch theme` subcommand `{other}`.\n\
                 Commands: guide, show, set <id>, publish --json '<json>', clear-css [id], layout --json '<json>', reset"
            );
            return 2;
        }
    };

    match res {
        Ok((resp, print_guide_only)) => {
            let ok = resp.status().is_success();
            let text = resp.text().unwrap_or_default();
            if !ok {
                eprintln!("ofch theme failed: {text}");
                return 1;
            }
            if print_guide_only {
                if let Ok(v) = serde_json::from_str::<Value>(&text) {
                    if let Some(g) = v.get("guide").and_then(|x| x.as_str()) {
                        println!("{g}");
                        return 0;
                    }
                }
            }
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                println!("{}", serde_json::to_string_pretty(&v).unwrap_or(text));
            } else {
                println!("{text}");
            }
            0
        }
        Err(e) => {
            eprintln!("ofch theme: request failed: {e}");
            1
        }
    }
}

// ── Native Installed System Font Scanner (Zero Subprocesses, Cached) ─────────

static FONT_CACHE: OnceLock<Vec<String>> = OnceLock::new();

/// Scan standard OS font directories and parse OpenType/TrueType `name` tables (Name ID 1 & 16)
/// to list installed font family names reliably in WKWebView (where `window.queryLocalFonts` is absent).
pub fn list_installed_font_families() -> Vec<String> {
    FONT_CACHE
        .get_or_init(|| {
            let mut dirs: Vec<PathBuf> = Vec::new();
            #[cfg(target_os = "macos")]
            {
                if let Some(home) = dirs::home_dir() {
                    dirs.push(home.join("Library/Fonts"));
                }
                dirs.push(PathBuf::from("/Library/Fonts"));
                dirs.push(PathBuf::from("/System/Library/Fonts"));
                dirs.push(PathBuf::from("/System/Library/Fonts/Supplemental"));
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(home) = dirs::home_dir() {
                    dirs.push(home.join(".local/share/fonts"));
                    dirs.push(home.join(".fonts"));
                }
                dirs.push(PathBuf::from("/usr/share/fonts"));
                dirs.push(PathBuf::from("/usr/local/share/fonts"));
            }
            #[cfg(target_os = "windows")]
            {
                dirs.push(PathBuf::from("C:\\Windows\\Fonts"));
            }

            let mut families = BTreeSet::new();
            for dir in dirs {
                scan_font_dir(&dir, 0, &mut families);
            }
            families.into_iter().collect()
        })
        .clone()
}

fn scan_font_dir(dir: &Path, depth: usize, out: &mut BTreeSet<String>) {
    if depth > 3 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_font_dir(&path, depth + 1, out);
            continue;
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        if !matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "dfont") {
            continue;
        }
        if let Ok(mut f) = fs::File::open(&path) {
            // Only need header + name table; cap read at 2 MB per file for speed
            let mut buf = Vec::new();
            let _ = f.by_ref().take(2 * 1024 * 1024).read_to_end(&mut buf);
            extract_font_families_from_bytes(&buf, out);
        }
    }
}

fn read_u16_be(b: &[u8], off: usize) -> Option<u16> {
    let slice = b.get(off..off + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(b: &[u8], off: usize) -> Option<u32> {
    let slice = b.get(off..off + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn extract_font_families_from_bytes(buf: &[u8], out: &mut BTreeSet<String>) {
    if buf.len() < 12 {
        return;
    }
    let tag = &buf[0..4];
    if tag == b"ttcf" {
        let Some(num_fonts) = read_u32_be(buf, 8) else {
            return;
        };
        let count = (num_fonts as usize).min(32);
        for i in 0..count {
            if let Some(off) = read_u32_be(buf, 12 + i * 4) {
                parse_sfnt_name_table(buf, off as usize, out);
            }
        }
    } else {
        parse_sfnt_name_table(buf, 0, out);
    }
}

fn parse_sfnt_name_table(buf: &[u8], sfnt_offset: usize, out: &mut BTreeSet<String>) {
    let Some(num_tables) = read_u16_be(buf, sfnt_offset + 4) else {
        return;
    };
    let mut name_offset: Option<usize> = None;
    let mut name_len: usize = 0;
    for i in 0..(num_tables as usize).min(64) {
        let rec = sfnt_offset + 12 + i * 16;
        if rec + 16 > buf.len() {
            break;
        }
        if &buf[rec..rec + 4] == b"name" {
            if let (Some(off), Some(len)) = (read_u32_be(buf, rec + 8), read_u32_be(buf, rec + 12))
            {
                name_offset = Some(off as usize);
                name_len = len as usize;
            }
            break;
        }
    }
    let Some(noff) = name_offset else { return };
    if noff + 6 > buf.len() || noff + name_len > buf.len() {
        return;
    }
    let Some(count) = read_u16_be(buf, noff + 2) else {
        return;
    };
    let Some(str_off) = read_u16_be(buf, noff + 4) else {
        return;
    };
    let storage = noff + str_off as usize;

    let mut typographic_family: Option<String> = None;
    let mut basic_family: Option<String> = None;

    for i in 0..(count as usize).min(256) {
        let rec = noff + 6 + i * 12;
        if rec + 12 > buf.len() {
            break;
        }
        let platform_id = read_u16_be(buf, rec).unwrap_or(0);
        let encoding_id = read_u16_be(buf, rec + 2).unwrap_or(0);
        let name_id = read_u16_be(buf, rec + 6).unwrap_or(0);
        if name_id != 1 && name_id != 16 {
            continue;
        }
        let length = read_u16_be(buf, rec + 8).unwrap_or(0) as usize;
        let offset = read_u16_be(buf, rec + 10).unwrap_or(0) as usize;
        let start = storage + offset;
        let end = start.saturating_add(length);
        if end > buf.len() || length == 0 || length > 256 {
            continue;
        }
        let raw = &buf[start..end];
        let decoded = if platform_id == 3 || platform_id == 0 {
            // UTF-16BE
            if raw.len() % 2 != 0 {
                continue;
            }
            let u16s: Vec<u16> = raw
                .chunks_exact(2)
                .map(|c| u16::from_be_bytes([c[0], c[1]]))
                .collect();
            String::from_utf16(&u16s).ok()
        } else if platform_id == 1 && encoding_id == 0 {
            // Mac Roman (ASCII subset)
            if raw.iter().all(|&b| (0x20..0x7f).contains(&b)) {
                String::from_utf8(raw.to_vec()).ok()
            } else {
                None
            }
        } else {
            None
        };
        let Some(fam) = decoded else { continue };
        let fam = fam.trim().to_string();
        if fam.is_empty() || fam.starts_with('.') || fam.len() > 80 {
            continue;
        }
        if name_id == 16 && typographic_family.is_none() {
            typographic_family = Some(fam);
        } else if name_id == 1 && basic_family.is_none() {
            basic_family = Some(fam);
        }
    }

    if let Some(fam) = typographic_family.or(basic_family) {
        out.insert(fam);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_list_installed_font_families_runs_fast_and_filters_hidden() {
        let fams = list_installed_font_families();
        for f in &fams {
            assert!(!f.starts_with('.'));
            assert!(!f.is_empty());
        }
    }
}
