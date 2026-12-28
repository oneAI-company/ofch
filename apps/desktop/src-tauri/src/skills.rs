//! Progressive SKILL.md metadata discovery (reads YAML frontmatter only).

use crate::models::SkillMeta;
use ofch_core::skills::{
    discover_personal_skills_under_labeled, discover_skills_under_labeled, DiscoveredSkill,
    MAX_DISCOVERED_SKILLS,
};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const BUILTIN_ARTIFACTS_SKILL: &str = include_str!("../resources/skills/artifacts/SKILL.md");
const BUILTIN_BROWSER_SKILL: &str = include_str!("../resources/skills/browser-control/SKILL.md");
const BUILTIN_TIMERS_SKILL: &str = include_str!("../resources/skills/timers/SKILL.md");
const BUILTIN_CUSTOMIZE_SKILL: &str = include_str!("../resources/skills/customize-ofch/SKILL.md");

static MATERIALIZED_DIRS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

pub fn ensure_builtin_skills_materialized(data_dir: &Path) {
    let root = data_dir.join("builtin_skills");
    let targets = [
        (root.join("artifacts"), BUILTIN_ARTIFACTS_SKILL),
        (root.join("browser-control"), BUILTIN_BROWSER_SKILL),
        (root.join("timers"), BUILTIN_TIMERS_SKILL),
        (root.join("customize-ofch"), BUILTIN_CUSTOMIZE_SKILL),
    ];
    let cache = MATERIALIZED_DIRS.get_or_init(|| Mutex::new(HashSet::new()));
    let already_done = cache
        .lock()
        .ok()
        .map(|g| g.contains(data_dir))
        .unwrap_or(false);
    if already_done && targets.iter().all(|(dir, _)| dir.join("SKILL.md").is_file()) {
        return;
    }
    for (dir, content) in &targets {
        let _ = fs::create_dir_all(dir);
        let file_path = dir.join("SKILL.md");
        if fs::read(&file_path).ok().as_deref() != Some(content.as_bytes()) {
            let _ = fs::write(&file_path, content);
        }
    }
    if let Ok(mut g) = cache.lock() {
        g.insert(data_dir.to_path_buf());
    }
}

fn scope_display_rank(scope: &str) -> u8 {
    match scope {
        "project" => 0,
        "company" => 1,
        "builtin" => 2,
        "personal" => 3,
        _ => 4,
    }
}

pub fn discover_skills(data_dir: &Path, workspace_dir: Option<&Path>) -> Vec<SkillMeta> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    discover_skills_with_home(data_dir, workspace_dir, home.as_deref())
}

pub fn discover_skills_with_home(
    data_dir: &Path,
    workspace_dir: Option<&Path>,
    home_dir: Option<&Path>,
) -> Vec<SkillMeta> {
    ensure_builtin_skills_materialized(data_dir);

    // Ordered lowest -> highest precedence so project skills override personal, company, and built-in.
    // `is_personal` marks user-owned `$HOME` roots where user-managed directory symlinks are allowed.
    let mut sources: Vec<(&str, &str, &Path, &[&str], bool)> = vec![
        ("built-in", "builtin", data_dir, &["builtin_skills"], false),
        ("company", "company", data_dir, &["cloud_skills"], false),
    ];

    if let Some(home) = home_dir {
        let same_as_ws = workspace_dir
            .and_then(|ws| fs::canonicalize(ws).ok())
            .zip(fs::canonicalize(home).ok())
            .is_some_and(|(w, h)| w == h);
        if !same_as_ws {
            sources.push(("personal (~/.claude)", "personal", home, &[".claude", "skills"], true));
            sources.push(("personal (~/.agents)", "personal", home, &[".agents", "skills"], true));
        }
    }

    if let Some(ws) = workspace_dir {
        sources.push(("project (skills)", "project", ws, &["skills"], false));
        sources.push(("project (.skills)", "project", ws, &[".skills"], false));
        sources.push(("project (.claude)", "project", ws, &[".claude", "skills"], false));
        sources.push(("project (.agents)", "project", ws, &[".agents", "skills"], false));
    }

    let mut found: BTreeMap<String, SkillMeta> = BTreeMap::new();
    for (source_label, scope_label, base_dir, rel_root, is_personal) in sources {
        let discovered = if is_personal {
            discover_personal_skills_under_labeled(
                base_dir,
                rel_root,
                MAX_DISCOVERED_SKILLS,
                source_label,
                scope_label,
            )
        } else {
            discover_skills_under_labeled(
                base_dir,
                rel_root,
                MAX_DISCOVERED_SKILLS,
                source_label,
                scope_label,
            )
        };
        for skill in discovered {
            found.insert(
                skill.name.to_lowercase(),
                SkillMeta {
                    name: skill.name,
                    description: skill.description,
                    path: skill.path,
                    source: skill.source,
                    scope: skill.scope,
                    user_invocable: skill.user_invocable,
                    user_invocation_only: skill.user_invocation_only,
                },
            );
        }
    }

    let mut list: Vec<SkillMeta> = found.into_values().collect();
    list.sort_by(|a, b| {
        scope_display_rank(&a.scope)
            .cmp(&scope_display_rank(&b.scope))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    list
}

pub fn to_core_skills(skills: &[SkillMeta]) -> Vec<DiscoveredSkill> {
    skills
        .iter()
        .map(|s| DiscoveredSkill {
            name: s.name.clone(),
            description: s.description.clone(),
            path: s.path.clone(),
            source: s.source.clone(),
            scope: s.scope.clone(),
            user_invocation_only: s.user_invocation_only,
            user_invocable: s.user_invocable,
        })
        .collect()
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

        let skills = discover_skills_with_home(&data_dir, Some(&ws), None);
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
        let skills = discover_skills_with_home(&data_dir, Some(&ws), None);
        assert!(
            !skills.iter().any(|s| s.name == "evil-agents-skill"),
            "symlinked .agents root must never be discovered: {skills:?}"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_discover_skills_includes_dot_skills_claude_personal_and_precedence() {
        let tmp = std::env::temp_dir().join(format!("oneai-skills-full-{}", crate::store::random_hex(4)));
        let data_dir = tmp.join("data");
        let ws = tmp.join("ws");
        let home = tmp.join("home");
        fs::create_dir_all(ws.join(".skills/release")).unwrap();
        fs::create_dir_all(ws.join(".agents")).unwrap();
        fs::create_dir_all(ws.join(".claude/skills/claude-local")).unwrap();
        fs::create_dir_all(home.join(".agents/skills/release")).unwrap();
        fs::create_dir_all(home.join(".agents/skills/personal-only")).unwrap();

        fs::write(
            ws.join(".skills/release/SKILL.md"),
            "---\nname: release\ndescription: Project release\ndisable-model-invocation: true\n---\nShip it.\n",
        )
        .unwrap();
        std::os::unix::fs::symlink("../.skills", ws.join(".agents/skills")).unwrap();
        fs::write(
            ws.join(".claude/skills/claude-local/SKILL.md"),
            "---\nname: claude-local\ndescription: Claude project skill\nuser-invocable: false\n---\nInternal.\n",
        )
        .unwrap();
        fs::write(
            home.join(".agents/skills/release/SKILL.md"),
            "---\nname: release\ndescription: Personal release\n---\nPersonal.\n",
        )
        .unwrap();
        fs::write(
            home.join(".agents/skills/personal-only/SKILL.md"),
            "---\nname: personal-only\ndescription: Personal skill\n---\nHi.\n",
        )
        .unwrap();

        let skills = discover_skills_with_home(&data_dir, Some(&ws), Some(&home));
        let rel = skills.iter().find(|s| s.name == "release").expect("release should load");
        assert_eq!(rel.scope, "project");
        assert_eq!(rel.description, "Project release");
        assert!(rel.user_invocation_only);
        assert!(rel.user_invocable);

        let cl = skills.iter().find(|s| s.name == "claude-local").expect("claude-local should load");
        assert_eq!(cl.scope, "project");
        assert!(!cl.user_invocable);

        let pers = skills.iter().find(|s| s.name == "personal-only").expect("personal-only should load");
        assert_eq!(pers.scope, "personal");

        // Passive skills exclude disable-model-invocation: true
        let core = to_core_skills(&skills);
        let passive = ofch_core::skills::passive_model_skills(&core);
        assert!(!passive.iter().any(|s| s.name == "release"));
        assert!(passive.iter().any(|s| s.name == "claude-local"));
        assert!(passive.iter().any(|s| s.name == "personal-only"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
