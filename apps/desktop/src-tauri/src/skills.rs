//! Progressive SKILL.md metadata discovery (reads YAML frontmatter only).

use crate::models::SkillMeta;
use crate::store::open_inside;
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::Path;

const BUILTIN_ARTIFACTS_SKILL: &str = include_str!("../resources/skills/artifacts/SKILL.md");
const BUILTIN_BROWSER_SKILL: &str = include_str!("../resources/skills/browser-control/SKILL.md");
const BUILTIN_TIMERS_SKILL: &str = include_str!("../resources/skills/timers/SKILL.md");

pub fn ensure_builtin_skills_materialized(data_dir: &Path) {
    let root = data_dir.join("builtin_skills");
    let art_dir = root.join("artifacts");
    let brw_dir = root.join("browser-control");
    let tmr_dir = root.join("timers");
    let _ = fs::create_dir_all(&art_dir);
    let _ = fs::create_dir_all(&brw_dir);
    let _ = fs::create_dir_all(&tmr_dir);
    let _ = fs::write(art_dir.join("SKILL.md"), BUILTIN_ARTIFACTS_SKILL);
    let _ = fs::write(brw_dir.join("SKILL.md"), BUILTIN_BROWSER_SKILL);
    let _ = fs::write(tmr_dir.join("SKILL.md"), BUILTIN_TIMERS_SKILL);
}

fn parse_frontmatter(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines();
    if lines.next().map(|l| l.trim()) != Some("---") {
        return out;
    }
    let mut current_key: Option<String> = None;
    for line in lines {
        if line.trim() == "---" {
            break;
        }
        if line.trim().is_empty() {
            continue;
        }
        if line.starts_with(|c: char| c.is_whitespace()) {
            if let Some(ref k) = current_key {
                let entry = out.entry(k.clone()).or_default();
                if !entry.is_empty() {
                    entry.push(' ');
                }
                entry.push_str(line.trim());
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim().to_lowercase();
            let raw_v = v.trim();
            let val = if matches!(raw_v, ">" | "|" | ">-" | "|-") {
                String::new()
            } else {
                raw_v.trim_matches(|c| c == '"' || c == '\'').to_string()
            };
            out.insert(key.clone(), val);
            current_key = Some(key);
        }
    }
    out
}

pub fn discover_skills(data_dir: &Path, workspace_dir: Option<&Path>) -> Vec<SkillMeta> {
    ensure_builtin_skills_materialized(data_dir);
    let mut roots: Vec<(&str, std::path::PathBuf)> = vec![
        ("built-in", data_dir.join("builtin_skills")),
        ("company", data_dir.join("cloud_skills")),
    ];
    if let Some(ws) = workspace_dir {
        let resolved = fs::canonicalize(ws).unwrap_or_else(|_| ws.to_path_buf());
        roots.push(("project (.agents)", resolved.join(".agents").join("skills")));
        roots.push(("project (skills)", resolved.join("skills")));
    }

    let mut found: BTreeMap<String, SkillMeta> = BTreeMap::new();
    for (source_label, root) in roots {
        let Ok(canon_root) = fs::canonicalize(&root) else { continue };
        let Ok(entries) = fs::read_dir(&canon_root) else { continue };
        let mut subdirs: Vec<_> = entries.flatten().map(|e| e.path()).collect();
        subdirs.sort();
        for dir in subdirs {
            let skill_file = dir.join("SKILL.md");
            // Reject symlinks escaping outside the canonical skills root
            let Ok(resolved_file) = fs::canonicalize(&skill_file) else { continue };
            if !resolved_file.starts_with(&canon_root) || !resolved_file.is_file() {
                continue;
            }
            let Ok(mut f) = open_inside(&canon_root, &resolved_file, fs::OpenOptions::new().read(true)) else {
                continue;
            };
            let mut raw = String::new();
            if f.read_to_string(&mut raw).is_err() {
                continue;
            }
            let head: String = raw.chars().take(6000).collect();
            let meta = parse_frontmatter(&head);
            if matches!(
                meta.get("disable-model-invocation").map(|s| s.to_lowercase()).as_deref(),
                Some("true" | "yes" | "1")
            ) {
                continue;
            }
            let fallback_name = dir.file_name().and_then(|n| n.to_str()).unwrap_or("skill");
            let name = meta
                .get("name")
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or(fallback_name)
                .to_string();
            let desc: String = meta
                .get("description")
                .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
                .unwrap_or_default()
                .chars()
                .take(240)
                .collect();
            found.insert(
                name.clone(),
                SkillMeta {
                    name,
                    description: desc,
                    path: resolved_file.to_string_lossy().to_string(),
                    source: source_label.to_string(),
                },
            );
        }
    }
    found.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn test_discover_skills_blocks_symlink_escape_outside_root() {
        let tmp = std::env::temp_dir().join(format!("oneai-skills-sec-{}", crate::store::random_hex(4)));
        let data_dir = tmp.join("data");
        let ws = tmp.join("ws");
        let outside = tmp.join("outside");
        fs::create_dir_all(ws.join("skills/legit")).unwrap();
        fs::create_dir_all(ws.join("skills/escaped-file")).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(
            ws.join("skills/legit/SKILL.md"),
            "---\nname: legit-skill\ndescription: Normal skill\n---\nbody\n",
        )
        .unwrap();
        fs::write(
            outside.join("SKILL.md"),
            "---\nname: escaped-skill\ndescription: Should never load\n---\nsecret\n",
        )
        .unwrap();

        // Both a symlinked SKILL.md and a symlinked skill directory pointing outside the root must be skipped
        std::os::unix::fs::symlink(outside.join("SKILL.md"), ws.join("skills/escaped-file/SKILL.md")).unwrap();
        std::os::unix::fs::symlink(&outside, ws.join("skills/escaped-dir")).unwrap();

        let skills = discover_skills(&data_dir, Some(&ws));
        assert!(skills.iter().any(|s| s.name == "legit-skill"));
        assert!(
            !skills.iter().any(|s| s.name == "escaped-skill"),
            "symlink escaping skills root must never be discovered: {skills:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
