//! Hardened progressive `SKILL.md` discovery, fuzzy search, and `/skill` / `$skill` invocation
//! expansion shared by OFCH CLI and OFCH Desktop.
//!
//! Runs in the host process before any OS sandbox or user approval, so every filesystem step
//! enforces strict containment and bounds:
//! - Allows in-root symlinked skill directories (such as `.agents/skills -> ../.skills` or
//!   `.claude/skills/<name> -> ../../.agents/skills/<name>`) ONLY when their canonical target stays
//!   strictly inside the trusted `base_dir` and outside sensitive directories (`.git`, `.ssh`,
//!   `.aws`, `.gnupg`, etc.).
//! - Rejects any symlink escaping `base_dir`, and ALWAYS rejects symlinked `SKILL.md` files (even
//!   inside `base_dir`) via `symlink_metadata` + `O_NOFOLLOW[_ANY]` + `O_NONBLOCK`.
//! - Rejects non-regular files (FIFOs, devices, sockets, directories) before and after opening.
//! - Bounds metadata reads to `MAX_SKILL_FILE_BYTES` (8 KiB) and invoked-body reads to
//!   `MAX_INVOKED_SKILL_BYTES` (64 KiB), caps name/description lengths, and bounds directory scans.
//! - Redacts secret tokens via `redact_secrets()` before metadata or instructions ever leave the
//!   machine.

use crate::sandbox::redact_secrets;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

/// Maximum bytes read from a single `SKILL.md` file before parsing frontmatter.
pub const MAX_SKILL_FILE_BYTES: usize = 8192;
/// Maximum bytes read when expanding an explicitly user-invoked `SKILL.md` body.
pub const MAX_INVOKED_SKILL_BYTES: usize = 64 * 1024;
/// Maximum Unicode scalar values kept in a single expanded skill body.
pub const MAX_INVOKED_SKILL_CHARS: usize = 24_000;
/// Maximum distinct skills expanded in a single prompt turn.
pub const MAX_INVOKED_SKILLS_PER_TURN: usize = 4;
/// Maximum Unicode scalar values kept in a skill's extracted description.
pub const MAX_SKILL_DESC_CHARS: usize = 240;
/// Maximum Unicode scalar values kept in a skill's extracted name.
pub const MAX_SKILL_NAME_CHARS: usize = 128;
/// Maximum skills exposed passively to the model in `workspace_meta.skills` per turn.
pub const MAX_SKILLS: usize = 64;
/// Maximum skills indexed locally for interactive `/` and `$` pickers and explicit invocation.
pub const MAX_DISCOVERED_SKILLS: usize = 512;
/// Maximum directory entries inspected per skill root to prevent directory-flood DoS.
const MAX_DIR_ENTRIES_PER_ROOT: usize = 1024;

/// Sensitive directory names that a symlinked skill directory must never resolve into.
const BLOCKED_TARGET_COMPONENTS: &[&str] = &[
    ".git",
    ".ssh",
    ".gnupg",
    ".aws",
    ".azure",
    ".kube",
    ".oci",
    "keychains",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredSkill {
    pub name: String,
    pub description: String,
    pub path: String,
    /// Origin label (e.g. `"project (.agents)"`, `"personal (~/.agents)"`, `"company"`, `"built-in"`).
    pub source: String,
    /// Normalized scope bucket: `"project"`, `"personal"`, `"company"`, or `"builtin"`.
    pub scope: String,
    /// `disable-model-invocation: true` in frontmatter: excluded from passive `workspace_meta.skills`,
    /// but explicitly invocable by the user via `/skill` or `$skill`.
    pub user_invocation_only: bool,
    /// `user-invocable: false` in frontmatter: hidden from `/` and `$` user menus and explicit
    /// invocation, while still eligible for passive model discovery.
    pub user_invocable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvokedSkill {
    pub name: String,
    pub path: String,
    pub source: String,
    pub scope: String,
    pub instructions: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedPrompt {
    pub invoked: Vec<InvokedSkill>,
    /// Pre-formatted `[Invoked skill: ...]` context block(s) to prepend before the user prompt.
    pub context_block: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillMatch<'a> {
    pub skill: &'a DiscoveredSkill,
    pub arguments: String,
}

fn parse_yaml_bool(raw: &str) -> Option<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "yes" | "1" | "on" | "y" => Some(true),
        "false" | "no" | "0" | "off" | "n" => Some(false),
        _ => None,
    }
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

/// Strip leading YAML frontmatter (`---\n...\n---`) from a `SKILL.md` document, returning the body.
pub fn strip_frontmatter(text: &str) -> &str {
    let bytes = text.as_bytes();
    let Some(first_nl) = bytes.iter().position(|&b| b == b'\n') else {
        return text;
    };
    if text[..first_nl].trim() != "---" {
        return text;
    }
    let mut pos = first_nl + 1;
    while pos < bytes.len() {
        let end = bytes[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map(|rel| pos + rel)
            .unwrap_or(bytes.len());
        if text[pos..end].trim() == "---" {
            let body_start = if end < bytes.len() { end + 1 } else { end };
            return text[body_start..].trim_start_matches(['\r', '\n']);
        }
        if end == bytes.len() {
            break;
        }
        pos = end + 1;
    }
    text
}

fn path_has_blocked_component(path: &Path) -> bool {
    for comp in path.components() {
        if let Component::Normal(os) = comp {
            let low = os.to_string_lossy().to_ascii_lowercase();
            if BLOCKED_TARGET_COMPONENTS.contains(&low.as_str()) {
                return true;
            }
        }
    }
    false
}

fn contains_blocked_component(canon_base: &Path, canon_target: &Path) -> bool {
    let Ok(rel) = canon_target.strip_prefix(canon_base) else {
        return true;
    };
    path_has_blocked_component(rel)
}

/// Walk `rel_root` components starting from `canon_base`.
///
/// Allows in-root directory symlinks (for example `.agents/skills -> ../.skills`) ONLY when the
/// resolved canonical directory remains strictly inside `canon_base` and does not traverse any
/// sensitive directory (`.git`, `.ssh`, `.aws`, etc.).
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
        let ft = meta.file_type();
        if !ft.is_dir() && !ft.is_symlink() {
            return None;
        }
        let canon_next = fs::canonicalize(&next).ok()?;
        if !canon_next.is_dir()
            || !canon_next.starts_with(canon_base)
            || canon_next == canon_base
            || contains_blocked_component(canon_base, &canon_next)
        {
            return None;
        }
        cur = canon_next;
    }
    Some(cur)
}

/// Safely open a regular non-symlink file strictly inside `canon_dir` and `canon_base`,
/// reading at most `max_bytes` bytes.
fn read_bounded_regular_file(
    canon_base: &Path,
    canon_dir: &Path,
    filename: &str,
    max_bytes: usize,
) -> Option<(PathBuf, String)> {
    let candidate = canon_dir.join(filename);
    // Pre-open check: ALWAYS reject symlinks, directories, FIFOs, devices, sockets on SKILL.md itself.
    let meta = fs::symlink_metadata(&candidate).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let canon_file = fs::canonicalize(&candidate).ok()?;
    if !canon_file.starts_with(canon_dir) || !canon_file.starts_with(canon_base) {
        return None;
    }

    let raw = read_regular_path_bounded(&canon_file, max_bytes)?;
    Some((canon_file, raw))
}

/// Open an already-canonicalized regular non-symlink file with `O_NOFOLLOW[_ANY] | O_NONBLOCK`,
/// verify post-open `fstat` regular file type, and read at most `max_bytes` bytes.
fn read_regular_path_bounded(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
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

    let file = opts.open(path).ok()?;
    let fd_meta = file.metadata().ok()?;
    if !fd_meta.file_type().is_file() {
        return None;
    }

    let mut buf = Vec::new();
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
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

struct ExtractedSkillMeta {
    name: String,
    description: String,
    user_invocation_only: bool,
    user_invocable: bool,
}

fn extract_skill_metadata(raw: &str, fallback_name: &str) -> Option<ExtractedSkillMeta> {
    let has_frontmatter = raw.lines().next().map(|l| l.trim()) == Some("---");
    let (raw_name, raw_desc, user_invocation_only, user_invocable) = if has_frontmatter {
        let meta = parse_frontmatter(raw);
        let user_invocation_only = meta
            .get("disable-model-invocation")
            .and_then(|s| parse_yaml_bool(s))
            .unwrap_or(false);
        let user_invocable = meta
            .get("user-invocable")
            .and_then(|s| parse_yaml_bool(s))
            .unwrap_or(true);
        let name = meta
            .get("name")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_name)
            .to_string();
        let desc = meta.get("description").cloned().unwrap_or_default();
        (name, desc, user_invocation_only, user_invocable)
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
        (fallback_name.to_string(), desc, false, true)
    };

    let name = sanitize_single_line(&raw_name, MAX_SKILL_NAME_CHARS);
    if name.is_empty() {
        return None;
    }
    let description = sanitize_single_line(&raw_desc, MAX_SKILL_DESC_CHARS);
    Some(ExtractedSkillMeta {
        name,
        description,
        user_invocation_only,
        user_invocable,
    })
}

/// Discover skills strictly inside `base_dir/<rel_root...>/<skill-dir>/SKILL.md`,
/// rejecting paths escaping `base_dir`, symlinked `SKILL.md` files, and non-regular files.
///
/// In-root directory symlinks (such as `.agents/skills -> ../.skills` or
/// `.claude/skills/<name> -> ../../.agents/skills/<name>`) are followed ONLY when their canonical
/// target remains strictly inside `base_dir` and outside sensitive directories.
pub fn discover_skills_under(
    base_dir: &Path,
    rel_root: &[&str],
    max_skills: usize,
) -> Vec<DiscoveredSkill> {
    discover_skills_under_labeled(base_dir, rel_root, max_skills, "", "project")
}

/// Discover skills under `base_dir/<rel_root...>` tagging each entry with `source` and `scope`.
pub fn discover_skills_under_labeled(
    base_dir: &Path,
    rel_root: &[&str],
    max_skills: usize,
    source: &str,
    scope: &str,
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
        let ft = dir_meta.file_type();
        if !ft.is_dir() && !ft.is_symlink() {
            continue;
        }
        let Ok(canon_dir) = fs::canonicalize(&subdir) else {
            continue;
        };
        if !canon_dir.is_dir()
            || !canon_dir.starts_with(&canon_base)
            || canon_dir == canon_base
            || canon_dir == canon_root
            || contains_blocked_component(&canon_base, &canon_dir)
        {
            continue;
        }
        let Some((canon_file, raw)) =
            read_bounded_regular_file(&canon_base, &canon_dir, "SKILL.md", MAX_SKILL_FILE_BYTES)
        else {
            continue;
        };
        let fallback_name = subdir
            .file_name()
            .and_then(|n| n.to_str())
            .or_else(|| canon_dir.file_name().and_then(|n| n.to_str()))
            .unwrap_or("skill");
        let Some(meta) = extract_skill_metadata(&raw, fallback_name) else {
            continue;
        };
        out.push(DiscoveredSkill {
            name: meta.name,
            description: meta.description,
            path: canon_file.to_string_lossy().to_string(),
            source: source.to_string(),
            scope: scope.to_string(),
            user_invocation_only: meta.user_invocation_only,
            user_invocable: meta.user_invocable,
        });
    }
    out
}

/// Discover user-owned personal skills under `home_dir/<rel_root...>` (e.g. `~/.agents/skills`,
/// `~/.claude/skills`).
///
/// Unlike untrusted workspace repos, users routinely manage their personal skills via symlinks
/// (such as dotfiles managers, profile switchers like `~/.agents -> /Users/me/.agents`, or
/// `~/.agents/skills/my-skill -> ~/dev/skills/my-skill`). This helper allows canonical directory
/// symlinks for personal roots and skill subdirectories while still enforcing:
/// - No traversal into sensitive credential/VCS directories (`.git`, `.ssh`, `.aws`, `.gnupg`, etc.)
/// - `SKILL.md` itself must be a regular non-symlink file opened with `O_NOFOLLOW[_ANY] | O_NONBLOCK`
/// - Bounded directory scan, bounded file reads, and secret redaction.
pub fn discover_personal_skills_under_labeled(
    home_dir: &Path,
    rel_root: &[&str],
    max_skills: usize,
    source: &str,
    scope: &str,
) -> Vec<DiscoveredSkill> {
    if max_skills == 0 {
        return Vec::new();
    }
    let mut root_path = home_dir.to_path_buf();
    for &seg in rel_root {
        if seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg.contains('/')
            || seg.contains('\\')
        {
            return Vec::new();
        }
        root_path.push(seg);
    }
    let Ok(canon_root) = fs::canonicalize(&root_path) else {
        return Vec::new();
    };
    if !canon_root.is_dir() || path_has_blocked_component(&canon_root) {
        return Vec::new();
    }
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
        let ft = dir_meta.file_type();
        if !ft.is_dir() && !ft.is_symlink() {
            continue;
        }
        let Ok(canon_dir) = fs::canonicalize(&subdir) else {
            continue;
        };
        if !canon_dir.is_dir()
            || canon_dir == canon_root
            || path_has_blocked_component(&canon_dir)
        {
            continue;
        }
        let Some((canon_file, raw)) =
            read_bounded_regular_file(&canon_dir, &canon_dir, "SKILL.md", MAX_SKILL_FILE_BYTES)
        else {
            continue;
        };
        let fallback_name = subdir
            .file_name()
            .and_then(|n| n.to_str())
            .or_else(|| canon_dir.file_name().and_then(|n| n.to_str()))
            .unwrap_or("skill");
        let Some(meta) = extract_skill_metadata(&raw, fallback_name) else {
            continue;
        };
        out.push(DiscoveredSkill {
            name: meta.name,
            description: meta.description,
            path: canon_file.to_string_lossy().to_string(),
            source: source.to_string(),
            scope: scope.to_string(),
            user_invocation_only: meta.user_invocation_only,
            user_invocable: meta.user_invocable,
        });
    }
    out
}

/// Workspace skill roots scanned in priority order (first wins on duplicate skill names).
pub const WORKSPACE_SKILL_ROOTS: &[(&str, &[&str])] = &[
    ("project (.agents)", &[".agents", "skills"]),
    ("project (.claude)", &[".claude", "skills"]),
    ("project (.skills)", &[".skills"]),
    ("project (skills)", &["skills"]),
];

/// Personal (home directory) skill roots scanned in priority order (first wins on duplicates).
pub const PERSONAL_SKILL_ROOTS: &[(&str, &[&str])] = &[
    ("personal (~/.agents)", &[".agents", "skills"]),
    ("personal (~/.claude)", &[".claude", "skills"]),
];

/// Discover model-invocable workspace skills from `.agents/skills`, `.claude/skills`, `.skills`,
/// and `skills` inside `cwd`, excluding `disable-model-invocation: true`, deduplicated by
/// lowercase name, and capped at `MAX_SKILLS`.
pub fn discover_workspace_skills(cwd: &Path) -> Vec<DiscoveredSkill> {
    let mut skills = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();
    for (label, rel_root) in WORKSPACE_SKILL_ROOTS {
        let remaining = MAX_SKILLS.saturating_sub(skills.len());
        if remaining == 0 {
            break;
        }
        for skill in discover_skills_under_labeled(cwd, rel_root, MAX_DISCOVERED_SKILLS, label, "project") {
            if skill.user_invocation_only {
                continue;
            }
            if seen_names.insert(skill.name.to_lowercase()) {
                skills.push(skill);
                if skills.len() >= MAX_SKILLS {
                    break;
                }
            }
        }
    }
    skills
}

/// Discover all workspace and personal skills for the CLI (including `disable-model-invocation: true`
/// skills for explicit `/skill` and `$skill` invocation), deduplicated case-insensitively with
/// workspace skills taking precedence over personal skills.
pub fn discover_cli_skills(cwd: &Path, home_dir: Option<&Path>) -> Vec<DiscoveredSkill> {
    let mut skills = Vec::new();
    let mut seen_names: HashSet<String> = HashSet::new();

    for (label, rel_root) in WORKSPACE_SKILL_ROOTS {
        let remaining = MAX_DISCOVERED_SKILLS.saturating_sub(skills.len());
        if remaining == 0 {
            break;
        }
        for skill in discover_skills_under_labeled(cwd, rel_root, remaining, label, "project") {
            if seen_names.insert(skill.name.to_lowercase()) {
                skills.push(skill);
                if skills.len() >= MAX_DISCOVERED_SKILLS {
                    break;
                }
            }
        }
    }

    if let Some(home) = home_dir {
        let canon_cwd = fs::canonicalize(cwd).ok();
        let canon_home = fs::canonicalize(home).ok();
        // Avoid scanning the same roots twice if cwd == $HOME
        if canon_cwd != canon_home {
            for (label, rel_root) in PERSONAL_SKILL_ROOTS {
                let remaining = MAX_DISCOVERED_SKILLS.saturating_sub(skills.len());
                if remaining == 0 {
                    break;
                }
                for skill in discover_personal_skills_under_labeled(
                    home,
                    rel_root,
                    remaining,
                    label,
                    "personal",
                ) {
                    if seen_names.insert(skill.name.to_lowercase()) {
                        skills.push(skill);
                        if skills.len() >= MAX_DISCOVERED_SKILLS {
                            break;
                        }
                    }
                }
            }
        }
    }

    skills
}

fn passive_scope_priority(scope: &str) -> u8 {
    match scope {
        "builtin" => 0,
        "company" => 1,
        "project" => 2,
        "personal" => 3,
        _ => 4,
    }
}

/// Select up to `MAX_SKILLS` skills for passive inclusion in `workspace_meta.skills`.
///
/// Excludes `disable-model-invocation: true` skills and prioritizes built-in, company, and
/// project skills ahead of personal skills so a large `~/.agents/skills` catalog never crowds
/// out repo or harness skills.
pub fn passive_model_skills(skills: &[DiscoveredSkill]) -> Vec<&DiscoveredSkill> {
    let mut eligible: Vec<&DiscoveredSkill> = skills
        .iter()
        .filter(|s| !s.user_invocation_only)
        .collect();
    eligible.sort_by(|a, b| {
        passive_scope_priority(&a.scope)
            .cmp(&passive_scope_priority(&b.scope))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    eligible.truncate(MAX_SKILLS);
    eligible
}

fn menu_scope_priority(scope: &str) -> u8 {
    match scope {
        "project" => 0,
        "company" => 1,
        "builtin" => 2,
        "personal" => 3,
        _ => 4,
    }
}

fn score_field_match(
    haystack: &str,
    query: &str,
    exact_base: usize,
    prefix_base: usize,
    boundary_base: usize,
    includes_base: usize,
    fuzzy_base: Option<usize>,
) -> Option<usize> {
    if query.is_empty() || haystack.is_empty() {
        return None;
    }
    if haystack == query {
        return Some(exact_base);
    }
    if haystack.starts_with(query) {
        return Some(prefix_base);
    }
    if let Some(idx) = haystack.find(query) {
        let is_boundary = idx == 0
            || haystack[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| matches!(c, '-' | '_' | '/' | ':' | ' ' | '.'));
        return Some(if is_boundary {
            boundary_base
        } else {
            includes_base
        });
    }
    let fbase = fuzzy_base?;
    let mut h_chars = haystack.chars().enumerate();
    let mut first_pos: Option<usize> = None;
    let mut prev_pos: Option<usize> = None;
    let mut gaps = 0usize;
    for qc in query.chars() {
        let mut matched = None;
        for (idx, hc) in h_chars.by_ref() {
            if hc == qc {
                matched = Some(idx);
                break;
            }
        }
        let pos = matched?;
        if first_pos.is_none() {
            first_pos = Some(pos);
        }
        if let Some(prev) = prev_pos {
            gaps += pos.saturating_sub(prev + 1);
        }
        prev_pos = Some(pos);
    }
    Some(fbase + gaps.min(900) + first_pos.unwrap_or(0).min(50))
}

/// Score a user-invocable skill against a query (modeled on T3 Code's `scoreProviderSkill`).
/// Returns `None` if the skill is not user-invocable or does not match.
pub fn score_skill_match(skill: &DiscoveredSkill, raw_query: &str) -> Option<usize> {
    if !skill.user_invocable {
        return None;
    }
    let query = raw_query
        .trim()
        .trim_start_matches(['/', '$'])
        .to_lowercase();
    if query.is_empty() {
        return Some(menu_scope_priority(&skill.scope) as usize);
    }
    let query = query.strip_prefix("skill:").unwrap_or(&query);
    if query.is_empty() {
        return Some(menu_scope_priority(&skill.scope) as usize);
    }

    let name = skill.name.to_lowercase();
    let desc = skill.description.to_lowercase();
    let scope = skill.scope.to_lowercase();
    let source = skill.source.to_lowercase();

    let mut best: Option<usize> = None;
    let mut consider = |s: Option<usize>| {
        if let Some(v) = s {
            best = Some(best.map_or(v, |cur| cur.min(v)));
        }
    };
    consider(score_field_match(&name, query, 0, 2, 4, 6, Some(100)));
    consider(score_field_match(&desc, query, 20, 22, 24, 26, None));
    consider(score_field_match(&scope, query, 40, 42, 44, 46, None));
    consider(score_field_match(&source, query, 41, 43, 45, 47, None));
    best
}

/// Filter and rank user-invocable skills for `/` and `$` autocomplete pickers.
pub fn search_skills<'a>(skills: &'a [DiscoveredSkill], query: &str) -> Vec<&'a DiscoveredSkill> {
    let mut scored: Vec<(usize, u8, String, &'a DiscoveredSkill)> = skills
        .iter()
        .filter_map(|s| {
            let score = score_skill_match(s, query)?;
            Some((score, menu_scope_priority(&s.scope), s.name.to_lowercase(), s))
        })
        .collect();
    scored.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(_, _, _, s)| s).collect()
}

/// Returns `true` when the text after `$` looks like a currency amount (`$5`, `$10k`, `$9.99`,
/// `$5-10`, `$20/month`, `$1,000+`), matching T3 Code's currency guard so prose prices never open
/// the skill picker or invoke skills.
pub fn is_currency_like_query(query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let bytes = query.as_bytes();
    let starts_with_num = bytes[0].is_ascii_digit()
        || (bytes[0] == b'.' && bytes.get(1).is_some_and(u8::is_ascii_digit));
    if !starts_with_num {
        return false;
    }
    // Pure digits, decimals, commas, suffixes like k/m/b/bn/mn/+/%, ranges like 5-10, rates like 20/month
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_digit() || matches!(b, b'.' | b',' | b'_' | b'-' | b'+' | b'%' | b'/') {
            i += 1;
        } else {
            break;
        }
    }
    let tail = &query[i..];
    if tail.is_empty() {
        return true;
    }
    let tail_clean = tail.trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"' | '\''));
    let low = tail_clean.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "" | "k" | "m" | "b" | "t" | "mn" | "bn" | "tn" | "usd" | "eur" | "gbp" | "mo" | "yr" | "hr"
            | "month" | "year" | "hour" | "day" | "week" | "tax"
    ) || low.starts_with('/')
}

fn is_skill_name_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | ':' | '.')
}

fn is_boundary_before(text: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return true;
    }
    text[..byte_idx].chars().next_back().is_some_and(|c| {
        c.is_whitespace() || matches!(c, '(' | '[' | '{' | '"' | '\'' | '`' | ',' | ';' | '，' | '。' | '（')
    })
}

fn strip_code_fences(prompt: &str) -> Vec<(usize, usize)> {
    // Return byte ranges outside fenced ``` code blocks.
    let mut ranges = Vec::new();
    let mut in_fence = false;
    let mut seg_start = 0usize;
    let mut offset = 0usize;
    for line in prompt.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            if !in_fence {
                if offset > seg_start {
                    ranges.push((seg_start, offset));
                }
                in_fence = true;
            } else {
                in_fence = false;
                seg_start = offset + line.len();
            }
        }
        offset += line.len();
    }
    if !in_fence && seg_start < prompt.len() {
        ranges.push((seg_start, prompt.len()));
    }
    ranges
}

/// Detect explicitly invoked user-invocable skills in `prompt`.
///
/// Matches:
/// - Leading `/<skill-name>` or `/skill:<skill-name>` at the start of the prompt (with trailing
///   text captured as arguments)
/// - Inline `$<skill-name>` or `/skill:<skill-name>` anywhere outside fenced code blocks
///
/// Never matches filesystem paths (tokens containing a second `/` or `\`) or currency amounts.
pub fn find_invoked_skills<'a>(prompt: &str, skills: &'a [DiscoveredSkill]) -> Vec<SkillMatch<'a>> {
    let by_name: BTreeMap<String, &'a DiscoveredSkill> = skills
        .iter()
        .filter(|s| s.user_invocable)
        .map(|s| (s.name.to_lowercase(), s))
        .collect();
    if by_name.is_empty() || prompt.trim().is_empty() {
        return Vec::new();
    }

    let mut out: Vec<SkillMatch<'a>> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    // 1. Check leading `/<name>` or `/skill:<name>` at prompt start.
    let trimmed_start = prompt.trim_start();
    if let Some(after_slash) = trimmed_start.strip_prefix('/') {
        let token_end = after_slash
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after_slash.len());
        let raw_token = &after_slash[..token_end];
        if !raw_token.is_empty() && !raw_token.contains('/') && !raw_token.contains('\\') {
            let candidate = raw_token
                .strip_prefix("skill:")
                .or_else(|| raw_token.strip_prefix("SKILL:"))
                .unwrap_or(raw_token);
            let key = candidate.to_lowercase();
            if let Some(&skill) = by_name.get(&key) {
                if seen.insert(key) {
                    let args = after_slash[token_end..].trim().to_string();
                    out.push(SkillMatch {
                        skill,
                        arguments: args,
                    });
                }
            }
        }
    }

    // 2. Scan for inline `$<name>` and `/skill:<name>` outside fenced code blocks.
    let prompt_trimmed = prompt.trim();
    for (seg_start, seg_end) in strip_code_fences(prompt) {
        let segment = &prompt[seg_start..seg_end];
        let mut idx = 0usize;
        while idx < segment.len() {
            let ch = segment[idx..].chars().next().unwrap();
            let abs_idx = seg_start + idx;
            if ch == '$' && is_boundary_before(prompt, abs_idx) {
                let start = idx + ch.len_utf8();
                let mut end = start;
                for c in segment[start..].chars() {
                    if is_skill_name_char(c) {
                        end += c.len_utf8();
                    } else {
                        break;
                    }
                }
                let raw = segment[start..end].trim_end_matches('.');
                if !raw.is_empty() && !is_currency_like_query(raw) {
                    let key = raw.to_lowercase();
                    if let Some(&skill) = by_name.get(&key) {
                        if seen.insert(key) {
                            let trailing = prompt[seg_start + end..].trim();
                            let args = if trailing.is_empty() {
                                prompt_trimmed.to_string()
                            } else {
                                trailing.to_string()
                            };
                            out.push(SkillMatch {
                                skill,
                                arguments: args,
                            });
                            if out.len() >= MAX_INVOKED_SKILLS_PER_TURN {
                                return out;
                            }
                        }
                    }
                }
                idx = end.max(start);
                continue;
            }
            if ch == '/' && is_boundary_before(prompt, abs_idx) {
                let rest = &segment[idx + 1..];
                if let Some(after_prefix) = rest
                    .strip_prefix("skill:")
                    .or_else(|| rest.strip_prefix("SKILL:"))
                {
                    let mut end = 0usize;
                    for c in after_prefix.chars() {
                        if is_skill_name_char(c) {
                            end += c.len_utf8();
                        } else {
                            break;
                        }
                    }
                    let raw = after_prefix[..end].trim_end_matches('.');
                    let next_char = after_prefix[end..].chars().next();
                    if !raw.is_empty() && next_char != Some('/') && next_char != Some('\\') {
                        let key = raw.to_lowercase();
                        if let Some(&skill) = by_name.get(&key) {
                            if seen.insert(key) {
                                let after_abs = abs_idx + 1 + "skill:".len() + end;
                                let trailing = prompt[after_abs..].trim();
                                let args = if trailing.is_empty() {
                                    prompt_trimmed.to_string()
                                } else {
                                    trailing.to_string()
                                };
                                out.push(SkillMatch {
                                    skill,
                                    arguments: args,
                                });
                                if out.len() >= MAX_INVOKED_SKILLS_PER_TURN {
                                    return out;
                                }
                            }
                        }
                    }
                    idx += 1 + "skill:".len() + end;
                    continue;
                }
            }
            idx += ch.len_utf8();
        }
    }

    out
}

/// Read the body of a discovered `SKILL.md` safely (regular non-symlink file, bounded read,
/// frontmatter stripped, secrets redacted, optional `$ARGUMENTS` substitution).
pub fn load_invoked_skill_body(skill: &DiscoveredSkill, arguments: &str) -> Option<(String, bool)> {
    let path = Path::new(&skill.path);
    let raw = read_regular_path_bounded(path, MAX_INVOKED_SKILL_BYTES)?;
    let body = strip_frontmatter(&raw).trim();
    if body.is_empty() {
        return None;
    }
    let substituted = if body.contains("$ARGUMENTS") {
        body.replace("$ARGUMENTS", arguments.trim())
    } else {
        body.to_string()
    };
    let redacted = redact_secrets(&substituted);
    let total_chars = redacted.chars().count();
    let truncated = total_chars > MAX_INVOKED_SKILL_CHARS || raw.len() >= MAX_INVOKED_SKILL_BYTES;
    let shown: String = redacted.chars().take(MAX_INVOKED_SKILL_CHARS).collect();
    Some((shown, truncated))
}

/// Resolve and load any skills explicitly invoked in `prompt` via `/<name>`, `/skill:<name>`,
/// or `$<name>`, returning both the invoked skill metadata and a formatted context block ready
/// to prepend to the model prompt.
pub fn expand_invoked_skills(prompt: &str, skills: &[DiscoveredSkill]) -> ExpandedPrompt {
    let matches = find_invoked_skills(prompt, skills);
    if matches.is_empty() {
        return ExpandedPrompt {
            invoked: Vec::new(),
            context_block: String::new(),
        };
    }

    let mut invoked = Vec::new();
    let mut blocks = Vec::new();
    for m in matches {
        let Some((instructions, truncated)) = load_invoked_skill_body(m.skill, &m.arguments) else {
            continue;
        };
        let skill_dir = Path::new(&m.skill.path)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let trunc_note = if truncated {
            format!(
                "\n\n... [skill instructions truncated; read {} for the remainder]",
                m.skill.path
            )
        } else {
            String::new()
        };
        let mut header = format!(
            "[Invoked skill: {}]\nSkill path: {}",
            m.skill.name, m.skill.path
        );
        if !skill_dir.is_empty() {
            header.push_str(&format!("\nSkill directory: {skill_dir}"));
        }
        header.push_str(&format!(
            "\nThe user explicitly invoked the `{}` skill. Follow its instructions below carefully. Relative paths inside the skill refer to the skill directory above.",
            m.skill.name
        ));
        blocks.push(format!(
            "{header}\n\n<skill name=\"{}\">\n{instructions}{trunc_note}\n</skill>",
            m.skill.name
        ));
        invoked.push(InvokedSkill {
            name: m.skill.name.clone(),
            path: m.skill.path.clone(),
            source: m.skill.source.clone(),
            scope: m.skill.scope.clone(),
            instructions,
            truncated,
        });
    }

    ExpandedPrompt {
        invoked,
        context_block: blocks.join("\n\n"),
    }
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
            "---\nname: hidden\ndescription: Should be skipped passively\ndisable-model-invocation: true\n---\n# Hidden\nDo secret step.\n",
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

        // Explicit CLI discovery keeps disable-model-invocation skills for manual /hidden invocation
        let all = discover_cli_skills(&ws, None);
        let hidden = all.iter().find(|s| s.name == "hidden").expect("hidden skill should be manually invocable");
        assert!(hidden.user_invocation_only);
        assert!(hidden.user_invocable);
        let passive = passive_model_skills(&all);
        assert!(!passive.iter().any(|s| s.name == "hidden"));
    }

    #[cfg(unix)]
    #[test]
    fn allows_in_workspace_symlinked_skill_dirs_like_dot_skills() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new("in-ws-dir-link");
        let ws = tmp.0.join("ws");
        fs::create_dir_all(ws.join(".skills/release")).unwrap();
        fs::create_dir_all(ws.join(".agents")).unwrap();
        fs::create_dir_all(ws.join(".claude")).unwrap();
        fs::write(
            ws.join(".skills/release/SKILL.md"),
            "---\nname: release\ndescription: Release a new version\n---\n# Release steps\n",
        )
        .unwrap();
        symlink("../.skills", ws.join(".agents/skills")).unwrap();
        symlink("../.skills", ws.join(".claude/skills")).unwrap();

        let skills = discover_cli_skills(&ws, None);
        assert_eq!(skills.len(), 1, "expected deduplicated release skill: {skills:?}");
        assert_eq!(skills[0].name, "release");
        assert_eq!(skills[0].scope, "project");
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
        fs::create_dir_all(ws.join(".git/hooks")).unwrap();
        fs::create_dir_all(outside.join("escaped-root/evil")).unwrap();

        fs::write(
            ws.join(".agents/skills/legit/SKILL.md"),
            "---\nname: legit\ndescription: Safe skill\n---\n",
        )
        .unwrap();
        fs::write(
            ws.join(".git/hooks/SKILL.md"),
            "---\nname: git-skill\ndescription: Inside git dir\n---\n",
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
        // 3b. Symlinked skill directory pointing into .git inside workspace must be rejected
        symlink(ws.join(".git/hooks"), ws.join(".agents/skills/dotgit-link")).unwrap();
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

        let long_desc = "a".repeat(500);
        let mut huge_content = format!("---\nname: huge\ndescription: {long_desc}\n---\n");
        huge_content.push_str(&"x".repeat(2 * 1024 * 1024));
        fs::write(ws.join(".agents/skills/huge/SKILL.md"), huge_content).unwrap();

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

    #[test]
    fn discovers_personal_skills_with_project_precedence_and_expands_invocations() {
        let tmp = TempDir::new("expand");
        let ws = tmp.0.join("ws");
        let home = tmp.0.join("home");

        fs::create_dir_all(ws.join(".skills/release")).unwrap();
        fs::create_dir_all(ws.join(".agents/skills/agent-only")).unwrap();
        fs::create_dir_all(home.join(".agents/skills/release")).unwrap();
        fs::create_dir_all(home.join(".agents/skills/review")).unwrap();

        fs::write(
            ws.join(".skills/release/SKILL.md"),
            "---\nname: release\ndescription: Project release skill\ndisable-model-invocation: true\n---\nRun release for $ARGUMENTS now.\n",
        )
        .unwrap();
        fs::write(
            ws.join(".agents/skills/agent-only/SKILL.md"),
            "---\nname: agent-only\ndescription: Background reference\nuser-invocable: false\n---\nInternal reference.\n",
        )
        .unwrap();
        fs::write(
            home.join(".agents/skills/release/SKILL.md"),
            "---\nname: release\ndescription: Personal fallback release\n---\nPersonal release.\n",
        )
        .unwrap();
        let gh_key = format!("{}{}", "ghp_", "Q".repeat(32));
        fs::write(
            home.join(".agents/skills/review/SKILL.md"),
            format!("---\nname: review\ndescription: Review diffs carefully\n---\nCheck diff without leaking {gh_key}.\n"),
        )
        .unwrap();

        let all = discover_cli_skills(&ws, Some(&home));
        assert_eq!(all.len(), 3, "got: {all:?}");
        let rel = all.iter().find(|s| s.name == "release").unwrap();
        assert_eq!(rel.scope, "project", "project skill must override personal skill");
        assert!(rel.user_invocation_only);

        // Passive model skills exclude disable-model-invocation, include agent-only and personal
        let passive = passive_model_skills(&all);
        assert!(!passive.iter().any(|s| s.name == "release"));
        assert!(passive.iter().any(|s| s.name == "agent-only"));
        assert!(passive.iter().any(|s| s.name == "review"));

        // User search excludes user-invocable: false, ranks project ahead of personal on empty query
        let ranked = search_skills(&all, "");
        assert_eq!(ranked.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), vec!["release", "review"]);

        // Leading /release patch expands project release skill with $ARGUMENTS replaced
        let exp = expand_invoked_skills("/release patch", &all);
        assert_eq!(exp.invoked.len(), 1);
        assert_eq!(exp.invoked[0].name, "release");
        assert!(exp.context_block.contains("Run release for patch now."));
        assert!(!exp.context_block.contains("disable-model-invocation"));

        // Inline $review and /skill:release both expand and redact secrets
        let exp2 = expand_invoked_skills("First $review the PR, then /skill:release minor", &all);
        assert_eq!(
            exp2.invoked.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["review", "release"]
        );
        assert!(!exp2.context_block.contains(&gh_key));
        assert!(exp2.context_block.contains("[REDACTED_SECRET]"));

        // user-invocable: false cannot be invoked manually via /agent-only
        assert!(expand_invoked_skills("/agent-only", &all).invoked.is_empty());

        // Paths, currency amounts, and fenced code blocks must NOT trigger skills
        assert!(expand_invoked_skills("/release/notes.md", &all).invoked.is_empty());
        assert!(expand_invoked_skills("costs $5 or $10k", &all).invoked.is_empty());
        assert!(expand_invoked_skills("```sh\n$review\n```", &all).invoked.is_empty());
        assert!(is_currency_like_query("5"));
        assert!(is_currency_like_query("10k"));
        assert!(is_currency_like_query("9.99"));
        assert!(is_currency_like_query("20/month"));
        assert!(!is_currency_like_query("review"));
        assert!(!is_currency_like_query("2spec"));
    }

    #[cfg(unix)]
    #[test]
    fn personal_skills_allow_user_symlinked_roots_but_reject_sensitive_dirs_and_symlinked_skill_md() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new("personal-symlinks");
        let ws = tmp.0.join("ws");
        let home = tmp.0.join("profile-home");
        let real_agents = tmp.0.join("real-agents");
        let external_skill = tmp.0.join("dev-skills/linked-skill");
        let ssh_dir = tmp.0.join(".ssh");

        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(real_agents.join("skills/direct")).unwrap();
        fs::create_dir_all(real_agents.join("skills/bad-file")).unwrap();
        fs::create_dir_all(&external_skill).unwrap();
        fs::create_dir_all(&ssh_dir).unwrap();

        fs::write(
            real_agents.join("skills/direct/SKILL.md"),
            "---\nname: direct\ndescription: Direct personal skill\n---\nHello\n",
        )
        .unwrap();
        fs::write(
            external_skill.join("SKILL.md"),
            "---\nname: linked-skill\ndescription: Symlinked skill dir\n---\nWorld\n",
        )
        .unwrap();
        fs::write(
            ssh_dir.join("SKILL.md"),
            "---\nname: ssh-trap\ndescription: Must never load from .ssh\n---\nSecret\n",
        )
        .unwrap();

        // Profile-switcher style `$HOME/.agents -> /real/.agents`
        symlink(&real_agents, home.join(".agents")).unwrap();
        // User-managed skill directory symlink
        symlink(&external_skill, real_agents.join("skills/linked-skill")).unwrap();
        // Blocked sensitive directory target
        symlink(&ssh_dir, real_agents.join("skills/ssh-link")).unwrap();
        // Symlinked SKILL.md must still be rejected
        symlink(
            external_skill.join("SKILL.md"),
            real_agents.join("skills/bad-file/SKILL.md"),
        )
        .unwrap();

        let skills = discover_cli_skills(&ws, Some(&home));
        let names: Vec<&str> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["direct", "linked-skill"], "got: {skills:?}");
        assert!(!names.contains(&"ssh-trap"));
    }
}
