//! Finds the repository's own rules (`AGENTS.md`, `CLAUDE.md`, `.claude/rules`) for the agent.

use crate::sandbox::redact_secrets;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

const RULE_FILES: &[&str] = &["AGENTS.md", "CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"];
const SKIPPED_DIRS: &[&str] = &["node_modules", "target", "dist", "build", "vendor", "venv", "__pycache__"];
/// Longer files are cut. The agent is told to read the rest itself.
const MAX_FILE_CHARS: usize = 24_000;
const MAX_TOTAL_CHARS: usize = 40_000;
const MAX_SCOPED: usize = 40;

const MAX_REFERENCED_FILES: usize = 3;
const MAX_REFERENCED_TOTAL_CHARS: usize = 4_000;
const MAX_REFERENCED_FILE_BYTES: u64 = 256 * 1024;
const ALLOWED_REFERENCED_EXTS: &[&str] = &[
    "md", "markdown", "mdx", "txt", "rst", "adoc", "org", "json", "yaml", "yml", "toml", "xml",
    "csv", "sql", "py", "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "go", "java", "kt", "swift",
    "c", "h", "cpp", "hpp", "cs", "rb", "php", "sh", "bash", "zsh", "html", "css", "scss", "vue",
    "svelte", "graphql", "proto", "tf", "hcl",
];
const BLOCKED_PATH_COMPONENTS: &[&str] = &[".git", ".ssh", ".aws", ".gnupg"];
const BLOCKED_NAME_SUBSTRINGS: &[&str] = &[
    "secret",
    "credential",
    "password",
    "token",
    "private_key",
    "id_rsa",
    "id_ed25519",
    "service-account",
    "service_account",
    "keychain",
    ".netrc",
    ".npmrc",
    ".pypirc",
];

/// A workspace text file explicitly named in the user's message.
#[derive(Debug, Clone, PartialEq)]
pub struct ReferencedFile {
    pub path: String,
    pub text: String,
    pub truncated: bool,
}

/// Add referenced workspace files to `workspace_meta` when any were found.
pub fn add_referenced_files(meta: &mut Map<String, Value>, files: &[ReferencedFile]) {
    if files.is_empty() {
        return;
    }
    let items: Vec<Value> = files
        .iter()
        .map(|f| json!({ "path": f.path, "text": f.text, "truncated": f.truncated }))
        .collect();
    meta.insert("referenced_files".into(), Value::Array(items));
}

fn is_safe_referenced_path(rel: &Path) -> bool {
    for comp in rel.components() {
        let std::path::Component::Normal(os) = comp else { continue };
        let low = os.to_string_lossy().to_ascii_lowercase();
        if low == ".env" || low.starts_with(".env.") || BLOCKED_PATH_COMPONENTS.contains(&low.as_str()) {
            return false;
        }
    }
    let Some(name) = rel.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    if name == ".env" || name.starts_with(".env.") {
        return false;
    }
    if BLOCKED_NAME_SUBSTRINGS.iter().any(|s| name.contains(s)) {
        return false;
    }
    let Some(ext) = rel.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()) else {
        return false;
    };
    ALLOWED_REFERENCED_EXTS.contains(&ext.as_str())
}

fn extract_candidate_paths(prompt: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in prompt.split_whitespace() {
        let mut trimmed = raw;
        loop {
            let next = trimmed
                .trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'))
                .trim_end_matches(|c: char| matches!(c, '.' | ',' | ';' | ':' | '!' | '?'));
            if next == trimmed {
                break;
            }
            trimmed = next;
        }
        if trimmed.is_empty() {
            continue;
        }
        let low = trimmed.to_ascii_lowercase();
        if low.starts_with("http://") || low.starts_with("https://") || low.starts_with("file://") || low.starts_with("mailto:") {
            continue;
        }
        let cleaned = trimmed.strip_prefix('@').unwrap_or(trimmed);
        // Ignore email addresses (an '@' remaining inside the token)
        if cleaned.contains('@') {
            continue;
        }
        let cleaned = cleaned.strip_prefix("./").unwrap_or(cleaned);
        if cleaned.is_empty() || !cleaned.contains('.') {
            continue;
        }
        out.push(cleaned.to_string());
    }
    out
}

/// Finds up to `MAX_REFERENCED_FILES` workspace text files explicitly named in `prompt`.
///
/// Only regular, non-binary files inside `cwd` (after resolving symlinks) with safe text extensions
/// are read, secrets are redacted, and total output is capped at `MAX_REFERENCED_TOTAL_CHARS`.
pub fn discover_referenced_files(cwd: &Path, prompt: &str) -> Vec<ReferencedFile> {
    if prompt.trim().is_empty() {
        return Vec::new();
    }
    let Ok(cwd_canon) = fs::canonicalize(cwd) else {
        return Vec::new();
    };
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut chars_left = MAX_REFERENCED_TOTAL_CHARS;
    let mut found = Vec::new();

    for cand in extract_candidate_paths(prompt) {
        if found.len() >= MAX_REFERENCED_FILES || chars_left == 0 {
            break;
        }
        let cand_path = Path::new(&cand);
        let target = if cand_path.is_absolute() {
            cand_path.to_path_buf()
        } else {
            cwd_canon.join(cand_path)
        };
        let Ok(real) = fs::canonicalize(&target) else {
            continue;
        };
        if !real.starts_with(&cwd_canon) || !seen.insert(real.clone()) {
            continue;
        }
        let Ok(rel) = real.strip_prefix(&cwd_canon) else {
            continue;
        };
        if !is_safe_referenced_path(rel) {
            continue;
        }
        let Ok(meta) = fs::metadata(&real) else {
            continue;
        };
        if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_REFERENCED_FILE_BYTES {
            continue;
        }
        let Ok(raw) = fs::read(&real) else {
            continue;
        };
        if raw.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let text = redact_secrets(String::from_utf8_lossy(&raw).trim());
        if text.is_empty() {
            continue;
        }
        let shown: String = text.chars().take(chars_left).collect();
        let count = shown.chars().count();
        chars_left = chars_left.saturating_sub(count);
        let truncated = text.chars().nth(count).is_some();
        let shown_path = rel.to_string_lossy().replace('\\', "/");
        found.push(ReferencedFile {
            path: shown_path,
            text: shown,
            truncated,
        });
    }
    found
}

#[derive(Debug, PartialEq)]
pub struct RuleDoc {
    pub path: String,
    pub text: String,
    pub truncated: bool,
}

/// Rules for a part of the repository. Only the path is sent; the agent reads the file when it works there.
#[derive(Debug, PartialEq)]
pub struct ScopedRule {
    pub path: String,
    pub applies_to: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct ProjectRules {
    pub docs: Vec<RuleDoc>,
    pub scoped: Vec<ScopedRule>,
}

impl ProjectRules {
    /// Add the rules to the `workspace_meta` of a step request.
    pub fn add_to(&self, meta: &mut Map<String, Value>) {
        let docs = self.docs.iter().map(|d| json!({ "path": d.path, "text": d.text, "truncated": d.truncated }));
        let scoped = self.scoped.iter().map(|s| json!({ "path": s.path, "applies_to": s.applies_to }));
        meta.insert("project_rules".into(), docs.collect());
        meta.insert("scoped_rules".into(), scoped.collect());
    }
}

struct Finder {
    root: PathBuf,
    cwd: PathBuf,
    seen_files: HashSet<PathBuf>,
    seen_texts: HashSet<String>,
    chars_left: usize,
    found: ProjectRules,
}

/// Rules from the top of the Git repository down to `cwd`, so the closest file comes last.
pub fn discover_project_rules(cwd: &Path) -> ProjectRules {
    let cwd = fs::canonicalize(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let root = cwd.ancestors().find(|d| d.join(".git").exists()).unwrap_or(&cwd).to_path_buf();
    let mut dirs: Vec<PathBuf> = cwd.ancestors().take_while(|d| d.starts_with(&root)).map(Path::to_path_buf).collect();
    dirs.reverse();

    let mut f = Finder {
        root,
        cwd: cwd.clone(),
        seen_files: HashSet::new(),
        seen_texts: HashSet::new(),
        chars_left: MAX_TOTAL_CHARS,
        found: ProjectRules::default(),
    };
    for dir in &dirs {
        for name in RULE_FILES {
            f.add(&dir.join(name));
        }
        for file in markdown_files(&dir.join(".claude/rules"), 3) {
            f.add(&file);
        }
    }
    for dir in sorted_entries(&cwd).into_iter().filter(|p| p.is_dir()) {
        let name = dir.file_name().unwrap_or_default().to_string_lossy().to_string();
        if name.starts_with('.') || SKIPPED_DIRS.contains(&name.as_str()) {
            continue;
        }
        for file in ["AGENTS.md", "CLAUDE.md"] {
            if let Some(real) = f.open(&dir.join(file)) {
                f.seen_files.insert(real);
                f.add_scoped(&dir.join(file), format!("{name}/"));
            }
        }
    }
    f.found
}

impl Finder {
    /// The real path of a rule file that has not been used yet. A link that leaves the repository is ignored,
    /// because its target would be sent to the model.
    fn open(&self, path: &Path) -> Option<PathBuf> {
        let real = fs::canonicalize(path).ok()?;
        (real.is_file() && real.starts_with(&self.root) && !self.seen_files.contains(&real)).then_some(real)
    }

    fn shown_path(&self, path: &Path) -> String {
        path.strip_prefix(&self.cwd).unwrap_or(path).to_string_lossy().to_string()
    }

    fn add_scoped(&mut self, path: &Path, applies_to: String) {
        if self.found.scoped.len() < MAX_SCOPED {
            let path = self.shown_path(path);
            self.found.scoped.push(ScopedRule { path, applies_to });
        }
    }

    fn add(&mut self, path: &Path) {
        let Some(real) = self.open(path) else { return };
        let Ok(raw) = fs::read(&real) else { return };
        self.seen_files.insert(real);
        let raw = String::from_utf8_lossy(&raw);
        let (scope, body) = split_frontmatter(&raw);
        let text = redact_secrets(body.trim());
        if text.is_empty() || !self.seen_texts.insert(text.clone()) {
            return;
        }
        if !scope.is_empty() {
            return self.add_scoped(path, scope.join(", "));
        }
        if self.chars_left == 0 {
            return self.add_scoped(path, "the whole repository".to_string());
        }
        let limit = MAX_FILE_CHARS.min(self.chars_left);
        let shown: String = text.chars().take(limit).collect();
        let count = shown.chars().count();
        self.chars_left -= count;
        let truncated = text.chars().nth(limit).is_some();
        let path = self.shown_path(path);
        self.found.docs.push(RuleDoc { path, text: shown, truncated });
    }
}

fn sorted_entries(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = fs::read_dir(dir).map(|e| e.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    out.sort();
    out
}

fn markdown_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for p in sorted_entries(dir) {
        if p.is_dir() && depth > 0 {
            out.extend(markdown_files(&p, depth - 1));
        } else if p.extension().is_some_and(|e| e == "md") {
            out.push(p);
        }
    }
    out
}

/// The `paths:` of a rule file and the text below its frontmatter.
fn split_frontmatter(raw: &str) -> (Vec<String>, &str) {
    let Some(rest) = raw.strip_prefix("---\n").or_else(|| raw.strip_prefix("---\r\n")) else { return (Vec::new(), raw) };
    let mut end = None;
    let mut pos = 0;
    for line in rest.split_inclusive('\n') {
        if line.trim_end() == "---" {
            end = Some((pos, pos + line.len()));
            break;
        }
        pos += line.len();
    }
    let Some((head_end, body_start)) = end else { return (Vec::new(), raw) };

    let mut paths = Vec::new();
    let mut in_paths = false;
    for line in rest[..head_end].lines() {
        if let Some(value) = line.strip_prefix("paths:") {
            in_paths = true;
            paths.extend(split_list(value));
        } else if in_paths && line.trim_start().starts_with("- ") {
            paths.extend(split_list(line.trim_start().trim_start_matches("- ")));
        } else if !line.trim().is_empty() {
            in_paths = false;
        }
    }
    (paths, &rest[body_start..])
}

/// `["a", "b"]`, `a, b` or `a`. A comma inside braces, as in `*.{ts,tsx}`, does not separate.
fn split_list(value: &str) -> Vec<String> {
    let value = value.trim();
    let value = value.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(value);
    let mut depth = 0usize;
    value
        .split(|c: char| {
            match c {
                '{' => depth += 1,
                '}' => depth = depth.saturating_sub(1),
                _ => {}
            }
            c == ',' && depth == 0
        })
        .map(|s| s.trim().trim_matches(['"', '\'']).to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Repo(PathBuf);

    impl Repo {
        fn new(files: &[(&str, &str)]) -> Self {
            let dir = std::env::temp_dir().join(format!("ofch-rules-{:x}", rand::random::<u64>()));
            fs::create_dir_all(dir.join(".git")).unwrap();
            for (path, text) in files {
                let p = dir.join(path);
                fs::create_dir_all(p.parent().unwrap()).unwrap();
                fs::write(p, text).unwrap();
            }
            Repo(dir)
        }
    }

    impl Drop for Repo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn paths(rules: &ProjectRules) -> Vec<&str> {
        rules.docs.iter().map(|d| d.path.as_str()).collect()
    }

    #[test]
    fn reads_rules_and_points_to_scoped_ones() {
        let r = Repo::new(&[
            ("CLAUDE.md", "Use tabs.\n"),
            (".claude/rules/all.md", "Be brief."),
            (".claude/rules/api.md", "---\npaths:\n  - \"src/**/*.{ts,tsx}\"\n  - lib/**\n---\nValidate input."),
            ("web/AGENTS.md", "Web rules"),
            ("node_modules/x/AGENTS.md", "no"),
        ]);
        let found = discover_project_rules(&r.0);
        assert_eq!(paths(&found), ["CLAUDE.md", ".claude/rules/all.md"]);
        assert_eq!(found.docs[0].text, "Use tabs.");
        let scoped: Vec<_> = found.scoped.iter().map(|s| (s.path.as_str(), s.applies_to.as_str())).collect();
        assert_eq!(scoped, [(".claude/rules/api.md", "src/**/*.{ts,tsx}, lib/**"), ("web/AGENTS.md", "web/")]);
    }

    #[test]
    fn a_subfolder_gets_the_rules_from_the_top_first() {
        let r = Repo::new(&[("CLAUDE.md", "top"), ("app/CLAUDE.md", "app")]);
        let found = discover_project_rules(&r.0.join("app"));
        assert_eq!(found.docs.iter().map(|d| d.text.as_str()).collect::<Vec<_>>(), ["top", "app"]);
        assert_eq!(found.docs[1].path, "CLAUDE.md");
        assert!(Path::new(&found.docs[0].path).is_absolute());
    }

    #[test]
    fn the_same_rules_are_sent_once() {
        let r = Repo::new(&[("AGENTS.md", "same"), ("CLAUDE.md", "same\n")]);
        assert_eq!(paths(&discover_project_rules(&r.0)), ["AGENTS.md"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_repository_is_ignored() {
        let outside = Repo::new(&[("secret.txt", "TOP SECRET")]);
        let r = Repo::new(&[("AGENTS.md", "ok")]);
        std::os::unix::fs::symlink(outside.0.join("secret.txt"), r.0.join("CLAUDE.md")).unwrap();
        assert_eq!(paths(&discover_project_rules(&r.0)), ["AGENTS.md"]);
    }

    #[test]
    fn long_rules_are_cut_and_secrets_removed() {
        let key = format!("key {}{}", "sk-ant-", "a".repeat(30));
        let r = Repo::new(&[("AGENTS.md", &"ä".repeat(MAX_FILE_CHARS + 1)), ("CLAUDE.md", &key)]);
        let found = discover_project_rules(&r.0);
        assert!(found.docs[0].truncated && found.docs[0].text.chars().count() == MAX_FILE_CHARS);
        assert!(!found.docs[1].truncated && found.docs[1].text == "key [REDACTED_SECRET]");
    }

    #[test]
    fn frontmatter_forms() {
        assert_eq!(split_frontmatter("---\npaths: [\"a\", 'b']\n---\nx"), (vec!["a".into(), "b".into()], "x"));
        assert_eq!(split_frontmatter("---\npaths: a, b\nother: c\n---\nx").0, ["a", "b"]);
        assert_eq!(split_frontmatter("---\ntitle: a\n---\nx"), (vec![], "x"));
        assert_eq!(split_frontmatter("---\nno end"), (vec![], "---\nno end"));
    }

    #[test]
    fn referenced_files_reads_named_specs_and_blocks_sensitive_files() {
        let secret_val = format!("KEY={}{}", "sk-ant-", "x".repeat(30));
        let r = Repo::new(&[
            ("docs/plan.md", "# Migration Plan\n1. Update auth\n"),
            ("SPEC.md", &secret_val),
            (".env", "API_KEY=nope"),
            ("config/secrets.json", "{\"key\": \"nope\"}"),
            ("credentials.yaml", "pass: nope"),
            ("bin/data.md", "abc\0def"),
        ]);
        let found = discover_referenced_files(
            &r.0,
            "Read @docs/plan.md, `SPEC.md`, .env, config/secrets.json, credentials.yaml, bin/data.md and https://example.com/plan.md.",
        );
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path, "docs/plan.md");
        assert!(found[0].text.contains("# Migration Plan"));
        assert!(!found[0].truncated);
        assert_eq!(found[1].path, "SPEC.md");
        assert_eq!(found[1].text, "KEY=[REDACTED_SECRET]");
    }

    #[test]
    fn referenced_files_caps_count_chars_and_deduplicates() {
        let r = Repo::new(&[
            ("a.md", &"a".repeat(3_000)),
            ("b.md", &"b".repeat(2_000)),
            ("c.md", "ccc"),
            ("d.md", "ddd"),
        ]);
        let found = discover_referenced_files(&r.0, "read a.md ./a.md b.md c.md d.md");
        assert_eq!(found.len(), 2);
        assert_eq!(found[0].path, "a.md");
        assert_eq!(found[0].text.chars().count(), 3_000);
        assert!(!found[0].truncated);
        assert_eq!(found[1].path, "b.md");
        assert_eq!(found[1].text.chars().count(), 1_000);
        assert!(found[1].truncated);
    }

    #[cfg(unix)]
    #[test]
    fn referenced_files_blocks_symlink_escape() {
        let outside = Repo::new(&[("outside.md", "TOP SECRET")]);
        let r = Repo::new(&[("plan.md", "safe plan")]);
        std::os::unix::fs::symlink(outside.0.join("outside.md"), r.0.join("leak.md")).unwrap();
        let found = discover_referenced_files(&r.0, "read leak.md and plan.md");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, "plan.md");
    }
}
