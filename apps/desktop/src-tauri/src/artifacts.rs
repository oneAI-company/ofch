//! Per-thread Artifacts store with automatic SHA-256 immutable versioning (`v1`, `v2`, ...).

use crate::store::{atomic_write_json, open_inside, utc_now_iso};
use base64::Engine;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ARTIFACT_READ_BYTES: usize = 4 * 1024 * 1024;
const RACY_MTIME_GUARD: Duration = Duration::from_secs(2);

/// Returns `(size, mtime_ns_str, is_racy_clean)` for regular non-symlink files so unchanged
/// artifacts older than `RACY_MTIME_GUARD` skip re-reading and re-hashing on every thread click.
fn artifact_stat_fingerprint(path: &Path) -> Option<(u64, String, bool)> {
    let smeta = fs::symlink_metadata(path).ok()?;
    if smeta.file_type().is_symlink() || !smeta.file_type().is_file() {
        return None;
    }
    let modified = smeta.modified().ok()?;
    let dur = modified.duration_since(UNIX_EPOCH).ok()?;
    let mtime_ns = format!("{}.{:09}", dur.as_secs(), dur.subsec_nanos());
    let is_racy_clean = SystemTime::now()
        .duration_since(modified)
        .map(|age| age >= RACY_MTIME_GUARD)
        .unwrap_or(false);
    Some((smeta.len(), mtime_ns, is_racy_clean))
}

pub fn artifacts_dir_for(session_dir: &Path) -> PathBuf {
    let base = fs::canonicalize(session_dir).unwrap_or_else(|_| session_dir.to_path_buf());
    let d = base.join("artifacts");
    let _ = fs::create_dir_all(&d);
    d
}

fn meta_path(session_dir: &Path) -> PathBuf {
    let base = fs::canonicalize(session_dir).unwrap_or_else(|_| session_dir.to_path_buf());
    base.join(".artifacts_meta.json")
}

fn versions_dir(session_dir: &Path) -> PathBuf {
    let base = fs::canonicalize(session_dir).unwrap_or_else(|_| session_dir.to_path_buf());
    let d = base.join(".artifacts_versions");
    let _ = fs::create_dir_all(&d);
    d
}

fn safe_key(rel_name: &str) -> String {
    let cleaned: String = rel_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') { c } else { '_' })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() { "artifact".into() } else { trimmed.into() }
}

pub fn infer_kind(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "html" | "htm" => "html",
        "md" | "markdown" => "markdown",
        "svg" => "svg",
        "mmd" | "mermaid" => "mermaid",
        "csv" | "tsv" => "csv",
        "json" => "json",
        "png" | "jpg" | "jpeg" | "webp" | "gif" => "image",
        _ => "code",
    }
}

fn mime_for_image(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        _ => "image/png",
    }
}

fn resolve_artifact_path(art_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let clean = name.trim().trim_start_matches('/');
    if clean.is_empty() {
        return Err("Invalid artifact name".into());
    }
    let rel = Path::new(clean);
    if rel.components().any(|c| matches!(c, Component::ParentDir | Component::RootDir)) {
        return Err("Invalid artifact name".into());
    }
    let candidate = art_dir.join(rel);
    let resolved = fs::canonicalize(&candidate).unwrap_or(candidate);
    if !resolved.starts_with(art_dir) {
        return Err("Artifact path escapes artifacts directory".into());
    }
    Ok(resolved)
}

fn read_inside(root: &Path, path: &Path) -> std::io::Result<Vec<u8>> {
    let mut data = Vec::new();
    open_inside(root, path, fs::OpenOptions::new().read(true))?.read_to_end(&mut data)?;
    Ok(data)
}

fn walk_files(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else { return };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for p in paths {
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
            if name.starts_with('.') {
                continue;
            }
        }
        // A link may point to another artifact, but not out of the folder
        if !fs::canonicalize(&p).is_ok_and(|real| real.starts_with(root)) {
            continue;
        }
        if p.is_dir() {
            walk_files(root, &p, out);
        } else if p.is_file() {
            out.push(p);
        }
    }
}

pub fn sync_artifacts(session_dir: &Path) -> (Vec<Value>, Vec<Value>) {
    let art_dir = artifacts_dir_for(session_dir);
    let ver_root = versions_dir(session_dir);
    let mpath = meta_path(session_dir);
    let saved = read_inside(mpath.parent().unwrap_or(session_dir), &mpath).unwrap_or_default();
    let mut meta_map: Map<String, Value> = serde_json::from_slice(&saved).unwrap_or_default();

    let now = utc_now_iso();
    let mut seen = HashSet::new();
    let mut changed = Vec::new();
    let mut dirty = false;

    let mut files = Vec::new();
    walk_files(&art_dir, &art_dir, &mut files);

    for file_path in files {
        let Ok(rel_path) = file_path.strip_prefix(&art_dir) else { continue };
        let rel = rel_path.to_string_lossy().replace('\\', "/");
        seen.insert(rel.clone());

        let stat_fp = artifact_stat_fingerprint(&file_path);
        if let Some((f_size, ref f_mtime_ns, true)) = stat_fp {
            if let Some(existing) = meta_map.get(&rel) {
                let same_size = existing.get("size").and_then(|v| v.as_u64()) == Some(f_size);
                let same_mtime = existing.get("mtime_ns").and_then(|v| v.as_str()) == Some(f_mtime_ns.as_str());
                let has_version = existing.get("current_version").and_then(|v| v.as_u64()).unwrap_or(0) > 0;
                let has_sha = existing.get("sha256").and_then(|v| v.as_str()).map(|s| !s.is_empty()).unwrap_or(false);
                if same_size && same_mtime && has_version && has_sha {
                    continue;
                }
            }
        }

        let Ok(raw_bytes) = read_inside(&art_dir, &file_path) else { continue };
        let size = raw_bytes.len() as u64;
        let digest = hex::encode(Sha256::digest(&raw_bytes));

        let rec = meta_map.entry(rel.clone()).or_insert_with(|| {
            json!({
                "name": rel,
                "kind": infer_kind(&rel),
                "current_version": 0,
                "sha256": "",
                "size": size,
                "versions": [],
                "created_at": now,
                "updated_at": now,
            })
        });

        let old_sha = rec.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
        if old_sha != digest {
            let next_v = rec.get("current_version").and_then(|v| v.as_u64()).unwrap_or(0) + 1;
            let snap_dir = ver_root.join(safe_key(&rel));
            let _ = fs::create_dir_all(&snap_dir);
            if raw_bytes.len() <= MAX_ARTIFACT_READ_BYTES {
                let snap = snap_dir.join(format!("v{next_v}"));
                let _ = open_inside(&ver_root, &snap, fs::OpenOptions::new().write(true).create(true).truncate(true))
                    .and_then(|mut f| f.write_all(&raw_bytes));
            }
            let mut versions = rec
                .get("versions")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            versions.push(json!({
                "v": next_v,
                "ts": now,
                "size": size,
                "sha256": &digest[..12.min(digest.len())],
            }));
            if versions.len() > 30 {
                versions = versions.split_off(versions.len() - 30);
            }
            let kind = infer_kind(&rel);
            rec["kind"] = Value::String(kind.into());
            rec["current_version"] = json!(next_v);
            rec["sha256"] = Value::String(digest);
            rec["size"] = json!(size);
            if let Some((_, ref f_mtime_ns, _)) = stat_fp {
                rec["mtime_ns"] = Value::String(f_mtime_ns.clone());
            }
            rec["versions"] = Value::Array(versions);
            rec["updated_at"] = Value::String(now.clone());
            dirty = true;
            changed.push(json!({
                "name": rel,
                "kind": kind,
                "version": next_v,
                "size": size,
                "updated_at": now,
            }));
        } else if let Some((_, ref f_mtime_ns, _)) = stat_fp {
            if rec.get("mtime_ns").and_then(|v| v.as_str()) != Some(f_mtime_ns.as_str()) {
                rec["mtime_ns"] = Value::String(f_mtime_ns.clone());
                if fs::symlink_metadata(&mpath).map(|m| !m.file_type().is_symlink()).unwrap_or(true) {
                    dirty = true;
                }
            }
        }
    }

    let stale: Vec<String> = meta_map
        .keys()
        .filter(|k| !seen.contains(*k))
        .cloned()
        .collect();
    for k in stale {
        meta_map.remove(&k);
        dirty = true;
    }

    if dirty {
        let _ = atomic_write_json(&mpath, &Value::Object(meta_map.clone()));
    }

    let mut all_items: Vec<Value> = meta_map.into_values().collect();
    all_items.sort_by(|a, b| {
        let ua = a.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
        let ub = b.get("updated_at").and_then(|v| v.as_str()).unwrap_or("");
        ub.cmp(ua)
    });
    (all_items, changed)
}

pub fn read_artifact(session_dir: &Path, name: &str, version: Option<u64>) -> Result<Value, String> {
    let (all_items, _) = sync_artifacts(session_dir);
    let art_dir = artifacts_dir_for(session_dir);
    let target = resolve_artifact_path(&art_dir, name)?;
    let rel = target
        .strip_prefix(&art_dir)
        .map_err(|_| "Artifact path error".to_string())?
        .to_string_lossy()
        .replace('\\', "/");

    let meta = all_items
        .into_iter()
        .find(|a| a.get("name").and_then(|v| v.as_str()) == Some(&rel))
        .ok_or_else(|| format!("Artifact not found: {name}"))?;

    if !target.is_file() {
        return Err(format!("Artifact not found: {name}"));
    }

    let cur_v = meta.get("current_version").and_then(|v| v.as_u64()).unwrap_or(1);
    let use_v = version.unwrap_or(cur_v);
    let ver_root = versions_dir(session_dir);
    let snap = ver_root.join(safe_key(&rel)).join(format!("v{use_v}"));
    let source = if use_v != cur_v && snap.is_file() { read_inside(&ver_root, &snap) } else { read_inside(&art_dir, &target) };
    let mut raw = source.map_err(|e| e.to_string())?;
    raw.truncate(MAX_ARTIFACT_READ_BYTES);
    let kind = meta.get("kind").and_then(|v| v.as_str()).unwrap_or(infer_kind(&rel)).to_string();
    if kind == "image" {
        let mime = mime_for_image(&rel);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        return Ok(json!({
            "meta": meta,
            "version": use_v,
            "kind": kind,
            "content": "",
            "data_url": format!("data:{mime};base64,{b64}"),
        }));
    }
    Ok(json!({
        "meta": meta,
        "version": use_v,
        "kind": kind,
        "content": String::from_utf8_lossy(&raw).to_string(),
        "data_url": "",
    }))
}

pub fn delete_artifact(session_dir: &Path, name: &str) -> Result<(), String> {
    let art_dir = artifacts_dir_for(session_dir);
    let target = resolve_artifact_path(&art_dir, name)?;
    if target.is_file() {
        let _ = fs::remove_file(&target);
    }
    sync_artifacts(session_dir);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::random_hex;
    use std::os::unix::fs::symlink;

    #[test]
    fn test_links_are_followed_only_inside_the_artifacts_folder() {
        let tmp = std::env::temp_dir().join(format!("oneai-art-{}", random_hex(4)));
        let (sess, private) = (tmp.join("sess"), tmp.join("private"));
        fs::create_dir_all(&sess).unwrap();
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("note.json"), r#"{"plan":{"text":"PRIVATE"}}"#).unwrap();
        let note = private.join("note.json");
        let untouched = || fs::read_to_string(&note).unwrap() == r#"{"plan":{"text":"PRIVATE"}}"#;
        let names = || -> Vec<String> {
            let mut n: Vec<_> = sync_artifacts(&sess).0.iter().map(|a| a["name"].as_str().unwrap().to_string()).collect();
            n.sort();
            n
        };

        let art = artifacts_dir_for(&sess);
        fs::write(art.join("plan"), "one").unwrap();
        symlink("plan", art.join("latest")).unwrap();
        symlink(&note, art.join("file")).unwrap();
        symlink(&private, art.join("folder")).unwrap();
        assert_eq!(names(), ["latest", "plan"]);
        assert!(read_artifact(&sess, "file", None).is_err());
        assert_eq!(read_artifact(&sess, "plan", None).unwrap()["content"], "one");

        // Saved versions are neither written nor read through a link
        let saved = versions_dir(&sess).join("plan");
        symlink(&note, saved.join("v2")).unwrap();
        fs::write(art.join("plan"), "two").unwrap();
        names();
        assert!(untouched());
        fs::remove_file(saved.join("v1")).unwrap();
        symlink(&note, saved.join("v1")).unwrap();
        assert!(!format!("{:?}", read_artifact(&sess, "plan", Some(1))).contains("PRIVATE"));

        // The same goes for the list of versions
        fs::remove_file(meta_path(&sess)).unwrap();
        symlink(&note, meta_path(&sess)).unwrap();
        names();
        assert!(untouched() && !fs::read_to_string(meta_path(&sess)).unwrap().contains("PRIVATE"));

        // And for the folder itself
        fs::remove_dir_all(&art).unwrap();
        symlink(&private, &art).unwrap();
        assert!(names().is_empty());
        let _ = delete_artifact(&sess, "note.json");
        assert!(untouched());
        let _ = fs::remove_dir_all(&tmp);
    }
}
