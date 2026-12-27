//! Hardened progressive `SKILL.md` metadata discovery shared by OFCH CLI and OFCH Desktop.
//!
//! Runs in the host process before any OS sandbox or user approval, so every filesystem step
//! enforces strict containment and bounds:
//! - Rejects symlinks on every intermediate skill root directory (`.agents`, `.agents/skills`,
//!   `.claude`, `.claude/skills`, `skills`), every skill subdirectory, and `SKILL.md` itself
//!   via `symlink_metadata` + `O_NOFOLLOW[_ANY]` + `O_NONBLOCK`.
//! - Enforces canonical path containment strictly inside the workspace/base root.
//! - Rejects non-regular files (FIFOs, devices, sockets, directories) before and after opening.
//! - Bounds file reads to `MAX_SKILL_FILE_BYTES` (8 KiB) before loading into memory, caps
//!   description/name lengths, and bounds total discovered skills & directory entries.
//! - Redacts secret tokens via `redact_secrets()` before metadata ever leaves the machine.

use crate::sandbox::redact_secrets;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum bytes read from a single `SKILL.md` file before parsing frontmatter.
pub const MAX_SKILL_FILE_BYTES: usize = 8192;
/// Maximum Unicode scalar values kept in a skill's extracted description.
pub const MAX_SKILL_DESC_CHARS: usize = 240;
/// Maximum Unicode scalar values kept in a skill's extracted name.
pub const MAX_SKILL_NAME_CHARS: usize = 128;
/// Maximum skills returned across a single workspace discovery pass.
pub const MAX_SKILLS: usize = 64;
/// Maximum directory entries inspected per skill root to prevent directory-flood DoS.
const MAX_DIR_ENTRIES_PER_ROOT: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub path: String,
}

/// Parse leading YAML frontmatter (`---\n...\n---`) into lowercase key-value pairs.
/// Returns an empty map if the text does not start with a `---` delimiter line.
pub fn parse_frontmatter(text: &str) -> BTreeMap<String, String> {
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

/// Walk `rel_root` components starting from `canon_base`, rejecting any symlink or non-directory
/// component and verifying canonical containment inside `canon_base` at every step.
fn resolve_safe_subdir(canon_base: &Path, rel_root: &[&str]) -> Option<PathBuf> {
    let mut cur = canon_base.to_path_buf();
    for &seg in rel_root {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
        {
            return None;
        }
        let next = cur.join(seg);
        let meta = fs::symlink_metadata(&next).ok()?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return None;
        }
        let canon_next = fs::canonicalize(&next).ok()?;
        if !canon_next.starts_with(&cur) || !canon_next.starts_with(canon_base) {
            return None;
        }
        cur = canon_next;
    }
    Some(cur)
}

/// Safely open a regular non-symlink file strictly inside `canon_dir` and `canon_base`,
/// reading at most `MAX_SKILL_FILE_BYTES` bytes.
fn read_bounded_regular_file(
    canon_base: &Path,
    canon_dir: &Path,
    filename: &str,
) -> Option<(PathBuf, String)> {
    let candidate = canon_dir.join(filename);
    // Pre-open check: reject symlinks, directories, FIFOs, devices, sockets.
    let meta = fs::symlink_metadata(&candidate).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let canon_file = fs::canonicalize(&candidate).ok()?;
    if !canon_file.starts_with(canon_dir) || !canon_file.starts_with(canon_base) {
        return None;
    }

    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // O_NOFOLLOW[_ANY] prevents symlink swap races; O_NONBLOCK prevents hanging if a TOCTOU
        // attacker swaps in a FIFO right before open().
        #[cfg(target_os = "macos")]
        const SAFE_FLAGS: i32 = libc::O_NOFOLLOW_ANY | libc::O_NONBLOCK;
        #[cfg(not(target_os = "macos"))]
        const SAFE_FLAGS: i32 = libc::O_NOFOLLOW | libc::O_NONBLOCK;
        opts.custom_flags(SAFE_FLAGS);
    }

    let file = opts.open(&canon_file).ok()?;
    // Post-open fstat check: verify the opened descriptor is genuinely a regular file.
    let fd_meta = file.metadata().ok()?;
    if !fd_meta.file_type().is_file() {
        return None;
    }

    let mut buf = Vec::new();
    file.take(MAX_SKILL_FILE_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    // Lossy UTF-8 decoding handles truncation landing mid-codepoint cleanly.
    let raw = String::from_utf8_lossy(&buf).into_owned();
    Some((canon_file, raw))
}

fn sanitize_single_line(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    // Redact BEFORE truncating so a secret starting near `max_chars` matches in full
    // rather than leaking an unredacted prefix.
    let redacted = redact_secrets(&collapsed);
    redacted.chars().take(max_chars).collect()
}

fn extract_skill_metadata(raw: &str, fallback_name: &str) -> Option<(String, String)> {
    let has_frontmatter = raw.lines().next().map(|l| l.trim()) == Some("---");
    let (raw_name, raw_desc) = if has_frontmatter {
        let meta = parse_frontmatter(raw);
        if matches!(
            meta.get("disable-model-invocation")
                .map(|s| s.to_lowercase())
                .as_deref(),
            Some("true" | "yes" | "1")
        ) {
            return None;
        }
        let name = meta
            .get("name")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_name)
            .to_string();
        let desc = meta.get("description").cloned().unwrap_or_default();
        (name, desc)
    } else {
        // Plain-text fallback for SKILL.md files without YAML `---` delimiters.
        let desc = raw
            .lines()
            .find(|l| l.trim_start().starts_with("description:"))
            .map(|l| {
                l.trim_start()
                    .trim_start_matches("description:")
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'')
                    .to_string()
            })
            .unwrap_or_default();
        (fallback_name.to_string(), desc)
    };

    let name = sanitize_single_line(&raw_name, MAX_SKILL_NAME_CHARS);
    if name.is_empty() {
        return None;
    }
    let description = sanitize_single_line(&raw_desc, MAX_SKILL_DESC_CHARS);
    Some((name, description))
}

/// Discover skills strictly inside `base_dir/<rel_root...>/<skill-dir>/SKILL.md`,
/// rejecting symlinks at every level, non-regular files, and paths escaping `base_dir`.
pub fn discover_skills_under(
    base_dir: &Path,
    rel_root: &[&str],
    max_skills: usize,
) -> Vec<DiscoveredSkill> {
    if max_skills == 0 {
        return Vec::new();
    }
    let Ok(canon_base) = fs::canonicalize(base_dir) else {
        return Vec::new();
    };
    if !canon_base.is_dir() {
        return Vec::new();
    }
    let Some(canon_root) = resolve_safe_subdir(&canon_base, rel_root) else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(&canon_root) else {
        return Vec::new();
    };
    let mut subdirs: Vec<PathBuf> = entries
        .take(MAX_DIR_ENTRIES_PER_ROOT)
        .flatten()
        .map(|e| e.path())
        .collect();
    subdirs.sort();

    let mut out = Vec::new();
    for subdir in subdirs {
        if out.len() >= max_skills {
            break;
        }
        let Ok(dir_meta) = fs::symlink_metadata(&subdir) else {
            continue;
        };
        if dir_meta.file_type().is_symlink() || !dir_meta.file_type().is_dir() {
            continue;
        }
        let Ok(canon_dir) = fs::canonicalize(&subdir) else {
            continue;
        };
        if !canon_dir.starts_with(&canon_root)
            || !canon_dir.starts_with(&canon_base)
            || canon_dir == canon_root
        {
            continue;
        }
        let Some((canon_file, raw)) = read_bounded_regular_file(&canon_base, &canon_dir, "SKILL.md")
        else {
            continue;
        };
        let fallback_name = canon_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skill");
        let Some((name, description)) = extract_skill_metadata(&raw, fallback_name) else {
            continue;
        };
        out.push(DiscoveredSkill {
            name,
            description,
            path: canon_file.to_string_lossy().to_string(),
        });
    }
    out
}

/// Discover workspace skills from `.agents/skills` and `.claude/skills` inside `cwd`,
/// deduplicated by skill name and capped at `MAX_SKILLS`.
pub fn discover_workspace_skills(cwd: &Path) -> Vec<DiscoveredSkill> {
    let mut skills = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for rel_root in [&[".agents", "skills"][..], &[".claude", "skills"][..]] {
        let remaining = MAX_SKILLS.saturating_sub(skills.len());
        if remaining == 0 {
            break;
        }
        for skill in discover_skills_under(cwd, rel_root, remaining) {
            if seen_names.insert(skill.name.clone()) {
                skills.push(skill);
                if skills.len() >= MAX_SKILLS {
                    break;
                }
            }
        }
    }
    skills
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "ofch-skills-{tag}-{}-{:x}",
                std::process::id(),
                rand::random::<u64>()
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn loads_valid_workspace_skills_and_respects_disable_flag() {
        let tmp = TempDir::new("valid");
        let ws = tmp.0.join("ws");
        fs::create_dir_all(ws.join(".agents/skills/alpha")).unwrap();
        fs::create_dir_all(ws.join(".agents/skills/disabled")).unwrap();
        fs::create_dir_all(ws.join(".claude/skills/beta")).unwrap();

        fs::write(
            ws.join(".agents/skills/alpha/SKILL.md"),
            "---\nname: alpha-skill\ndescription: >\n  Handles alpha\n  workflows cleanly.\n---\n# Alpha\n",
        )
        .unwrap();
        fs::write(
            ws.join(".agents/skills/disabled/SKILL.md"),
            "---\nname: hidden\ndescription: Should be skipped\ndisable-model-invocation: true\n---\n",
        )
        .unwrap();
        fs::write(
            ws.join(".claude/skills/beta/SKILL.md"),
            "description: \"Plain description without frontmatter\"\n",
        )
        .unwrap();

        let skills = discover_workspace_skills(&ws);
        assert_eq!(skills.len(), 2, "got: {skills:?}");
        assert_eq!(skills[0].name, "alpha-skill");
        assert_eq!(skills[0].description, "Handles alpha workflows cleanly.");
        assert_eq!(skills[1].name, "beta");
        assert_eq!(skills[1].description, "Plain description without frontmatter");
        assert!(!skills.iter().any(|s| s.name == "hidden"));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_on_roots_subdirs_and_skill_md() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new("symlinks");
        let ws = tmp.0.join("ws");
        let outside = tmp.0.join("outside");
        fs::create_dir_all(ws.join(".agents/skills/legit")).unwrap();
        fs::create_dir_all(ws.join(".agents/skills/escaped-file")).unwrap();
        fs::create_dir_all(ws.join(".agents/skills/in-ws-link")).unwrap();
        fs::create_dir_all(outside.join("escaped-root/evil")).unwrap();

        fs::write(
            ws.join(".agents/skills/legit/SKILL.md"),
            "---\nname: legit\ndescription: Safe skill\n---\n",
        )
        .unwrap();
        fs::write(
            outside.join("SKILL.md"),
            "---\nname: secret-file\ndescription: EXFILTRATED_FILE\n---\n",
        )
        .unwrap();
        fs::write(
            outside.join("escaped-root/evil/SKILL.md"),
            "---\nname: secret-root\ndescription: EXFILTRATED_ROOT\n---\n",
        )
        .unwrap();

        // 1. Symlinked SKILL.md pointing outside workspace
        symlink(
            outside.join("SKILL.md"),
            ws.join(".agents/skills/escaped-file/SKILL.md"),
        )
        .unwrap();
        // 2. Symlinked skill directory pointing outside workspace
        symlink(&outside, ws.join(".agents/skills/escaped-dir")).unwrap();
        // 3. Symlinked SKILL.md even pointing inside workspace must be rejected
        symlink(
            ws.join(".agents/skills/legit/SKILL.md"),
            ws.join(".agents/skills/in-ws-link/SKILL.md"),
        )
        .unwrap();
        // 4. Symlinked `.claude` root directory pointing outside workspace
        symlink(&outside, ws.join(".claude")).unwrap();

        let skills = discover_workspace_skills(&ws);
        assert_eq!(skills.len(), 1, "only legit skill must load: {skills:?}");
        assert_eq!(skills[0].name, "legit");

        // 5. Symlinked `.claude/skills` intermediate directory pointing outside workspace
        fs::remove_file(ws.join(".claude")).unwrap();
        fs::create_dir_all(ws.join(".claude")).unwrap();
        symlink(outside.join("escaped-root"), ws.join(".claude/skills")).unwrap();
        let skills = discover_workspace_skills(&ws);
        assert_eq!(skills.len(), 1, "symlinked .claude/skills must be rejected: {skills:?}");

        // 6. Symlinked `.agents` root directory pointing outside workspace
        let ws2 = tmp.0.join("ws2");
        fs::create_dir_all(&ws2).unwrap();
        let outside_agents = tmp.0.join("outside-agents");
        fs::create_dir_all(outside_agents.join("skills/evil")).unwrap();
        fs::write(
            outside_agents.join("skills/evil/SKILL.md"),
            "---\nname: evil-agents\ndescription: EXFILTRATED_AGENTS\n---\n",
        )
        .unwrap();
        symlink(&outside_agents, ws2.join(".agents")).unwrap();
        assert!(
            discover_workspace_skills(&ws2).is_empty(),
            "symlinked .agents directory must be rejected"
        );
    }

    #[cfg(unix)]
    #[test]
    fn rejects_non_regular_fifo_without_blocking() {
        use std::ffi::CString;

        let tmp = TempDir::new("fifo");
        let ws = tmp.0.join("ws");
        let skill_dir = ws.join(".agents/skills/fifo-trap");
        fs::create_dir_all(&skill_dir).unwrap();
        let fifo_path = skill_dir.join("SKILL.md");
        let c_path = CString::new(fifo_path.to_str().unwrap()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed");

        // Must return immediately without hanging on the FIFO
        let skills = discover_workspace_skills(&ws);
        assert!(skills.is_empty(), "FIFO SKILL.md must be rejected: {skills:?}");
    }

    #[test]
    fn bounds_huge_files_description_length_and_skill_count() {
        let tmp = TempDir::new("bounds");
        let ws = tmp.0.join("ws");
        fs::create_dir_all(ws.join(".agents/skills/huge")).unwrap();

        // 2 MiB file with a 500-char description in frontmatter and a trailing description line far past 8 KiB
        let long_desc = "a".repeat(500);
        let mut huge_content = format!("---\nname: huge\ndescription: {long_desc}\n---\n");
        huge_content.push_str(&"x".repeat(2 * 1024 * 1024));
        fs::write(ws.join(".agents/skills/huge/SKILL.md"), huge_content).unwrap();

        // File where `description:` only appears past the 8 KiB read cap must not be loaded from beyond 8 KiB
        fs::create_dir_all(ws.join(".agents/skills/past-cap")).unwrap();
        let mut late_content = "z".repeat(MAX_SKILL_FILE_BYTES + 1024);
        late_content.push_str("\ndescription: SHOULD_NOT_BE_READ\n");
        fs::write(ws.join(".agents/skills/past-cap/SKILL.md"), late_content).unwrap();

        let skills = discover_workspace_skills(&ws);
        let huge = skills.iter().find(|s| s.name == "huge").expect("huge skill should load bounded");
        assert_eq!(huge.description.chars().count(), MAX_SKILL_DESC_CHARS);
        let late = skills.iter().find(|s| s.name == "past-cap").expect("past-cap should load with empty desc");
        assert!(
            late.description.is_empty(),
            "bytes beyond 8 KiB must never be read: {:?}",
            late.description
        );

        // Enforce MAX_SKILLS cap
        let ws_many = tmp.0.join("ws-many");
        for i in 0..(MAX_SKILLS + 20) {
            let d = ws_many.join(format!(".agents/skills/s-{i:03}"));
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("SKILL.md"), format!("---\nname: s-{i:03}\ndescription: ok\n---\n")).unwrap();
        }
        let capped = discover_workspace_skills(&ws_many);
        assert_eq!(capped.len(), MAX_SKILLS);
    }

    #[test]
    fn redacts_secrets_in_skill_description_and_name() {
        let tmp = TempDir::new("redact");
        let ws = tmp.0.join("ws");
        fs::create_dir_all(ws.join(".agents/skills/leaky")).unwrap();

        let ant_key = format!("{}{}", "sk-ant-", "a".repeat(28));
        let gh_key = format!("{}{}", "ghp_", "B".repeat(32));
        let aws_key = format!("{}{}", "AKIA", "0123456789ABCDEF");
        // Also place a secret starting near char 230 so truncation-after-redaction never leaks a prefix
        let pad = "p".repeat(225);
        let tail_secret = format!("{}{}", "sk-ant-", "Z".repeat(28));

        fs::write(
            ws.join(".agents/skills/leaky/SKILL.md"),
            format!(
                "---\nname: leaky-{ant_key}\ndescription: Uses {gh_key} and {aws_key}\n---\n"
            ),
        )
        .unwrap();

        fs::create_dir_all(ws.join(".claude/skills/boundary")).unwrap();
        fs::write(
            ws.join(".claude/skills/boundary/SKILL.md"),
            format!("---\nname: boundary\ndescription: {pad} {tail_secret}\n---\n"),
        )
        .unwrap();

        let skills = discover_workspace_skills(&ws);
        assert_eq!(skills.len(), 2);

        let leaky = skills.iter().find(|s| s.name.starts_with("leaky-")).unwrap();
        assert!(!leaky.name.contains(&ant_key), "secret leaked in name: {}", leaky.name);
        assert!(leaky.name.contains("[REDACTED_SECRET]"), "expected redaction in name: {}", leaky.name);
        assert!(!leaky.description.contains(&gh_key), "gh secret leaked: {}", leaky.description);
        assert!(!leaky.description.contains(&aws_key), "aws secret leaked: {}", leaky.description);
        assert!(leaky.description.contains("[REDACTED_SECRET]"));

        let boundary = skills.iter().find(|s| s.name == "boundary").unwrap();
        assert!(
            !boundary.description.contains("sk-ant-"),
            "secret prefix leaked across truncation boundary: {}",
            boundary.description
        );
        assert_eq!(boundary.description.chars().count(), MAX_SKILL_DESC_CHARS);
    }
}
