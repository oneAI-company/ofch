//! Progressive SKILL.md metadata discovery (reads YAML frontmatter only).

use crate::models::SkillMeta;
use ofch_core::skills::{discover_skills_under, MAX_SKILLS};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const BUILTIN_ARTIFACTS_SKILL: &str = include_str!("../resources/skills/artifacts/SKILL.md");
const BUILTIN_BROWSER_SKILL: &str = include_str!("../resources/skills/browser-control/SKILL.md");
const BUILTIN_TIMERS_SKILL: &str = include_str!("../resources/skills/timers/SKILL.md");
const BUILTIN_CUSTOMIZE_SKILL: &str = include_str!("../resources/skills/customize-ofch/SKILL.md");

pub fn ensure_builtin_skills_materialized(data_dir: &Path) {
    let root = data_dir.join("builtin_skills");
    let art_dir = root.join("artifacts");
    let brw_dir = root.join("browser-control");
    let tmr_dir = root.join("timers");
    let cus_dir = root.join("customize-ofch");
    let _ = fs::create_dir_all(&art_dir);
    let _ = fs::create_dir_all(&brw_dir);
    let _ = fs::create_dir_all(&tmr_dir);
    let _ = fs::create_dir_all(&cus_dir);
    let _ = fs::write(art_dir.join("SKILL.md"), BUILTIN_ARTIFACTS_SKILL);
    let _ = fs::write(brw_dir.join("SKILL.md"), BUILTIN_BROWSER_SKILL);
    let _ = fs::write(tmr_dir.join("SKILL.md"), BUILTIN_TIMERS_SKILL);
    let _ = fs::write(cus_dir.join("SKILL.md"), BUILTIN_CUSTOMIZE_SKILL);
}

pub fn discover_skills(data_dir: &Path, workspace_dir: Option<&Path>) -> Vec<SkillMeta> {
    ensure_builtin_skills_materialized(data_dir);
    let mut sources: Vec<(&str, &Path, &[&str])> = vec![
        ("built-in", data_dir, &["builtin_skills"]),
        ("company", data_dir, &["cloud_skills"]),
    ];
    if let Some(ws) = workspace_dir {
        sources.push(("project (.agents)", ws, &[".agents", "skills"]));
        sources.push(("project (skills)", ws, &["skills"]));
    }

    let mut found: BTreeMap<String, SkillMeta> = BTreeMap::new();
    for (source_label, base_dir, rel_root) in sources {
        for skill in discover_skills_under(base_dir, rel_root, MAX_SKILLS) {
            found.insert(
                skill.name.clone(),
                SkillMeta {
                    name: skill.name,
                    description: skill.description,
                    path: skill.path,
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

        // Symlinked `.agents` intermediate directory pointing outside workspace must also be rejected
        let outside_agents = tmp.join("outside-agents");
        fs::create_dir_all(outside_agents.join("skills/evil")).unwrap();
        fs::write(
            outside_agents.join("skills/evil/SKILL.md"),
            "---\nname: evil-agents-skill\ndescription: Should never load\n---\n",
        )
        .unwrap();
        std::os::unix::fs::symlink(&outside_agents, ws.join(".agents")).unwrap();
        let skills = discover_skills(&data_dir, Some(&ws));
        assert!(
            !skills.iter().any(|s| s.name == "evil-agents-skill"),
            "symlinked .agents root must never be discovered: {skills:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
