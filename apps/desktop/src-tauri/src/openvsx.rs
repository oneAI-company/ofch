//! Safe Open VSX theme marketplace search & `.vsix` importer.
//!
//! Security guarantees:
//! - Strictly restricted to `https://open-vsx.org/...` (no arbitrary redirects or hosts).
//! - Hard caps on response size (20 MB VSIX, 512 KB search JSON, 256 KB theme JSON, 5,000 zip entries,
//!   100 MB uncompressed total, max 40 themes per extension, max include depth 8).
//! - Verifies SHA-256 digest when published by Open VSX and checks SPDX license allowlist.
//! - Rejects path traversal (`..`) inside `.vsix` packages.

use ofch_core::themes::{
    convert_vscode_theme_value, save_single_theme_file, strip_jsonc, ThemeSpec,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

const OPEN_VSX_SEARCH_URL: &str = "https://open-vsx.org/api/-/search";
const MAX_SEARCH_BYTES: usize = 512 * 1024;
const MAX_DETAIL_BYTES: usize = 256 * 1024;
const MAX_VSIX_BYTES: usize = 20 * 1024 * 1024;
const MAX_THEME_BYTES: usize = 256 * 1024;
const MAX_ZIP_ENTRIES: usize = 5_000;
const MAX_UNCOMPRESSED_TOTAL: u64 = 100 * 1024 * 1024;
const MAX_THEMES_PER_EXT: usize = 40;
const MAX_INCLUDE_DEPTH: usize = 8;

const ALLOWED_LICENSES: &[&str] = &[
    "0BSD",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "CC0-1.0",
    "ISC",
    "MIT",
    "MPL-2.0",
    "Unlicense",
];

fn is_trusted_openvsx_url(raw: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(raw) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed
            .host_str()
            .map(|h| h.eq_ignore_ascii_case("open-vsx.org"))
            .unwrap_or(false)
}

fn build_openvsx_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 3 {
                return attempt.stop();
            }
            if is_trusted_openvsx_url(attempt.url().as_str()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .user_agent(format!("ofch-desktop/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| format!("Failed creating HTTP client: {e}"))
}

async fn fetch_bounded_bytes(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    if !is_trusted_openvsx_url(url) {
        return Err(format!("Blocked untrusted Open VSX URL: {url}"));
    }
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("Open VSX request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Open VSX returned HTTP {}", resp.status()));
    }
    if !is_trusted_openvsx_url(resp.url().as_str()) {
        return Err("Open VSX redirected to an untrusted host".into());
    }
    if let Some(cl) = resp.content_length() {
        if cl > max_bytes as u64 {
            return Err("Open VSX response exceeded size limit".into());
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("Failed reading Open VSX response: {e}"))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err("Open VSX response exceeded size limit".into());
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

pub async fn search_openvsx_themes(query: &str, sort: &str) -> Result<Value, String> {
    let client = build_openvsx_client()?;
    let sort_by = match sort.trim() {
        "rating" => "averageRating",
        "timestamp" => "timestamp",
        "relevance" => "relevance",
        _ => "downloadCount",
    };
    let mut url = reqwest::Url::parse(OPEN_VSX_SEARCH_URL).unwrap();
    {
        let mut qp = url.query_pairs_mut();
        qp.append_pair("category", "Themes");
        qp.append_pair("size", "20");
        qp.append_pair("sortBy", sort_by);
        qp.append_pair("sortOrder", "desc");
        let q = query.trim();
        if !q.is_empty() {
            qp.append_pair("query", q);
        }
    }
    let bytes = fetch_bounded_bytes(&client, url.as_str(), MAX_SEARCH_BYTES).await?;
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Invalid Open VSX search JSON: {e}"))?;

    let mut out = Vec::new();
    if let Some(exts) = val.get("extensions").and_then(|v| v.as_array()) {
        for ext in exts {
            let Some(eo) = ext.as_object() else { continue };
            let ns = eo.get("namespace").and_then(|v| v.as_str()).unwrap_or("").trim();
            let name = eo.get("name").and_then(|v| v.as_str()).unwrap_or("").trim();
            let version = eo.get("version").and_then(|v| v.as_str()).unwrap_or("").trim();
            if ns.is_empty() || name.is_empty() || version.is_empty() {
                continue;
            }
            let display_name = eo
                .get("displayName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(name);
            let description = eo
                .get("description")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .chars()
                .take(160)
                .collect::<String>();
            let downloads = eo.get("downloadCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let rating = eo.get("averageRating").and_then(|v| v.as_f64());
            let icon_url = eo
                .get("files")
                .and_then(|f| f.get("icon"))
                .and_then(|v| v.as_str())
                .filter(|u| is_trusted_openvsx_url(u))
                .map(String::from);
            out.push(json!({
                "id": format!("{ns}.{name}"),
                "namespace": ns,
                "name": name,
                "display_name": display_name,
                "description": description,
                "version": version,
                "downloads": downloads,
                "rating": rating,
                "icon_url": icon_url,
            }));
        }
    }
    Ok(json!({ "extensions": out }))
}

fn sanitize_seg(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 96
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        || trimmed.contains("..")
    {
        return Err(format!("Invalid Open VSX identifier segment: {raw}"));
    }
    Ok(trimmed.to_string())
}

fn normalize_zip_path(base_dir: &str, rel: &str) -> Result<String, String> {
    let joined = if rel.starts_with('/') {
        rel.trim_start_matches('/').to_string()
    } else if base_dir.is_empty() {
        rel.to_string()
    } else {
        format!("{base_dir}/{rel}")
    };
    let mut parts: Vec<&str> = Vec::new();
    let normalized = joined.replace('\\', "/");
    for seg in normalized.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err("Zip theme path escapes extension root".into());
                }
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        return Err("Empty zip theme path".into());
    }
    Ok(parts.join("/"))
}

fn read_zip_text_entry(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    entry_path: &str,
    max_bytes: usize,
) -> Result<String, String> {
    // Try exact path, then case-insensitive match within `extension/`
    let actual_name = if archive.by_name(entry_path).is_ok() {
        entry_path.to_string()
    } else {
        let lower = entry_path.to_ascii_lowercase();
        let mut matched = None;
        for idx in 0..archive.len() {
            if let Ok(f) = archive.by_index(idx) {
                if f.name().to_ascii_lowercase() == lower {
                    matched = Some(f.name().to_string());
                    break;
                }
            }
        }
        matched.ok_or_else(|| format!("Theme file not found in .vsix: {entry_path}"))?
    };

    let mut file = archive
        .by_name(&actual_name)
        .map_err(|e| format!("Failed opening .vsix entry {actual_name}: {e}"))?;
    if file.size() > max_bytes as u64 {
        return Err(format!("Theme entry {actual_name} exceeds size cap"));
    }
    let mut raw = Vec::new();
    file.by_ref()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|e| format!("Failed reading .vsix entry: {e}"))?;
    if raw.len() > max_bytes {
        return Err(format!("Theme entry {actual_name} exceeds size cap"));
    }
    String::from_utf8(raw).map_err(|_| format!("Theme entry {actual_name} is not UTF-8"))
}

fn load_vscode_theme_with_includes(
    archive: &mut zip::ZipArchive<Cursor<Vec<u8>>>,
    path: &str,
    depth: usize,
    visiting: &mut HashSet<String>,
) -> Result<Map<String, Value>, String> {
    if depth > MAX_INCLUDE_DEPTH {
        return Err("VS Code theme `include` depth exceeded limit".into());
    }
    if !visiting.insert(path.to_string()) {
        return Err("Circular `include` inside VS Code theme".into());
    }
    let raw = read_zip_text_entry(archive, path, MAX_THEME_BYTES)?;
    let cleaned = strip_jsonc(&raw);
    let val: Value = serde_json::from_str(&cleaned)
        .map_err(|e| format!("Failed parsing VS Code theme {path}: {e}"))?;
    let mut obj = val
        .as_object()
        .cloned()
        .ok_or_else(|| format!("Theme {path} is not a JSON object"))?;

    if let Some(inc) = obj.get("include").and_then(|v| v.as_str()).map(String::from) {
        let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let inc_path = normalize_zip_path(dir, &inc)?;
        if let Ok(mut parent) =
            load_vscode_theme_with_includes(archive, &inc_path, depth + 1, visiting)
        {
            // Merge parent colors + tokenColors underneath child
            if let Some(child_colors) = obj.get("colors").and_then(|v| v.as_object()) {
                let merged_colors = parent
                    .entry("colors".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(po) = merged_colors.as_object_mut() {
                    for (k, v) in child_colors {
                        po.insert(k.clone(), v.clone());
                    }
                }
            }
            if let Some(child_tc) = obj.get("tokenColors").and_then(|v| v.as_array()) {
                let mut combined = parent
                    .get("tokenColors")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                combined.extend(child_tc.iter().cloned());
                parent.insert("tokenColors".into(), Value::Array(combined));
            }
            for (k, v) in obj {
                if k != "colors" && k != "tokenColors" && k != "include" {
                    parent.insert(k, v);
                }
            }
            obj = parent;
        }
    }
    visiting.remove(path);
    Ok(obj)
}

pub async fn install_openvsx_extension(
    namespace: &str,
    name: &str,
    version: Option<&str>,
    themes_dir: &Path,
) -> Result<Vec<ThemeSpec>, String> {
    let ns = sanitize_seg(namespace)?;
    let nm = sanitize_seg(name)?;
    let detail_url = match version.map(str::trim).filter(|s| !s.is_empty()) {
        Some(v) => {
            let sv = sanitize_seg(v)?;
            format!("https://open-vsx.org/api/{ns}/{nm}/{sv}")
        }
        None => format!("https://open-vsx.org/api/{ns}/{nm}"),
    };

    let client = build_openvsx_client()?;
    let detail_bytes = fetch_bounded_bytes(&client, &detail_url, MAX_DETAIL_BYTES).await?;
    let detail: Value = serde_json::from_slice(&detail_bytes)
        .map_err(|e| format!("Invalid Open VSX metadata JSON: {e}"))?;

    if let Some(license) = detail.get("license").and_then(|v| v.as_str()) {
        let lic = license.trim();
        if !lic.is_empty()
            && !ALLOWED_LICENSES
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(lic))
        {
            return Err(format!(
                "Extension license \"{lic}\" is not in the permissive SPDX allowlist"
            ));
        }
    }

    let vsix_url = detail
        .get("files")
        .and_then(|f| f.get("download"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| "Open VSX extension has no downloadable .vsix package".to_string())?;
    let sha256_url = detail
        .get("files")
        .and_then(|f| f.get("sha256"))
        .and_then(|v| v.as_str());

    let display_name = detail
        .get("displayName")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&nm)
        .to_string();

    let vsix_bytes = fetch_bounded_bytes(&client, vsix_url, MAX_VSIX_BYTES).await?;

    // Verify SHA-256 checksum if Open VSX published one
    if let Some(surl) = sha256_url.filter(|u| is_trusted_openvsx_url(u)) {
        if let Ok(sum_bytes) = fetch_bounded_bytes(&client, surl, 4096).await {
            if let Ok(sum_str) = std::str::from_utf8(&sum_bytes) {
                let expected = sum_str.split_whitespace().next().unwrap_or("").trim().to_ascii_lowercase();
                if expected.len() == 64 && expected.chars().all(|c| c.is_ascii_hexdigit()) {
                    let mut hasher = Sha256::new();
                    hasher.update(&vsix_bytes);
                    let actual = hex::encode(hasher.finalize());
                    if actual != expected {
                        return Err("Downloaded .vsix failed SHA-256 integrity verification".into());
                    }
                }
            }
        }
    }

    let collection_label = format!("Open VSX · {display_name}");
    let themes_dir_owned = themes_dir.to_path_buf();
    let installed = tokio::task::spawn_blocking(move || {
        extract_themes_from_vsix(vsix_bytes, &display_name, &collection_label, &themes_dir_owned)
    })
    .await
    .map_err(|e| format!("VSIX unpack task failed: {e}"))??;

    Ok(installed)
}

pub fn extract_themes_from_vsix(
    vsix_bytes: Vec<u8>,
    ext_display_name: &str,
    collection_label: &str,
    themes_dir: &Path,
) -> Result<Vec<ThemeSpec>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(vsix_bytes))
        .map_err(|e| format!("Invalid .vsix zip archive: {e}"))?;
    if archive.len() > MAX_ZIP_ENTRIES {
        return Err("Extension archive contains too many files".into());
    }
    let mut total_uncompressed: u64 = 0;
    for i in 0..archive.len() {
        if let Ok(f) = archive.by_index(i) {
            total_uncompressed = total_uncompressed.saturating_add(f.size());
            if total_uncompressed > MAX_UNCOMPRESSED_TOTAL {
                return Err("Extension archive exceeds uncompressed size limit".into());
            }
        }
    }

    let pkg_raw = read_zip_text_entry(&mut archive, "extension/package.json", MAX_THEME_BYTES)?;
    let pkg: Value = serde_json::from_str(&strip_jsonc(&pkg_raw))
        .map_err(|e| format!("Invalid extension/package.json: {e}"))?;

    let contribs = pkg
        .get("contributes")
        .and_then(|c| c.get("themes"))
        .and_then(|t| t.as_array())
        .ok_or_else(|| "This extension does not contribute any VS Code color themes".to_string())?;
    if contribs.is_empty() {
        return Err("This extension does not contribute any VS Code color themes".into());
    }

    let mut installed = Vec::new();
    let mut id_counts: HashMap<String, usize> = HashMap::new();

    for contrib in contribs.iter().take(MAX_THEMES_PER_EXT) {
        let Some(co) = contrib.as_object() else { continue };
        let Some(rel_path) = co.get("path").and_then(|v| v.as_str()) else {
            continue;
        };
        let full_path = match normalize_zip_path("extension", rel_path) {
            Ok(p) => p,
            Err(_) => continue,
        };
        let mut visiting = HashSet::new();
        let Ok(mut theme_obj) =
            load_vscode_theme_with_includes(&mut archive, &full_path, 0, &mut visiting)
        else {
            continue;
        };
        if let Some(label) = co.get("label").and_then(|v| v.as_str()).filter(|s| !s.trim().is_empty()) {
            theme_obj.insert("displayName".into(), Value::String(label.trim().to_string()));
        }
        if let Some(ui_theme) = co.get("uiTheme").and_then(|v| v.as_str()) {
            let inferred = match ui_theme {
                "vs" | "hc-light" => "light",
                _ => "dark",
            };
            theme_obj
                .entry("type".to_string())
                .or_insert_with(|| Value::String(inferred.into()));
        }

        if let Ok(mut spec) = convert_vscode_theme_value(
            &theme_obj,
            Some(ext_display_name),
            Some(collection_label.to_string()),
        ) {
            let count = id_counts.entry(spec.id.clone()).or_insert(0);
            *count += 1;
            if *count > 1 {
                spec.id = format!("{}-{}", spec.id, *count);
            }
            if save_single_theme_file(themes_dir, &spec).is_ok() {
                spec.source_file = Some(format!("{}.json", spec.id));
                installed.push(spec);
            }
        }
    }

    if installed.is_empty() {
        return Err("No compatible VS Code themes could be parsed from this extension".into());
    }
    Ok(installed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_openvsx_url_host_guard() {
        assert!(is_trusted_openvsx_url("https://open-vsx.org/api/-/search?category=Themes"));
        assert!(!is_trusted_openvsx_url("http://open-vsx.org/api/-/search"));
        assert!(!is_trusted_openvsx_url("https://evil.open-vsx.org.attacker.com/x.vsix"));
        assert!(!is_trusted_openvsx_url("file:///etc/passwd"));
    }

    #[test]
    fn test_normalize_zip_path_rejects_traversal() {
        assert_eq!(
            normalize_zip_path("extension", "./themes/dracula.json").unwrap(),
            "extension/themes/dracula.json"
        );
        assert!(normalize_zip_path("extension", "../../etc/passwd").is_err());
    }
}
