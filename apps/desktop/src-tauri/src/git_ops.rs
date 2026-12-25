//! Git repository, isolated worktree, binary-safe diff, and local shell helpers.

use crate::models::{DiffFile, DiffLine, DiffPayload};
use crate::store::{get_real_home_dir, open_inside, random_hex};
use ofch_core::diag::{git_command, SAFE_GIT_CONFIG_ARGS};
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Security overrides propagated via `GIT_CONFIG_COUNT` to child tools like `gh` (which invoke
/// `git` internally) so a compromised `.git/config` cannot execute arbitrary host commands.
const SAFE_GIT_CONFIG_PAIRS: &[(&str, &str)] = &[
    ("core.hooksPath", "/dev/null"),
    ("core.fsmonitor", "false"),
    ("core.sshCommand", "ssh"),
    ("credential.helper", ""),
    ("filter.lfs.smudge", ""),
    ("filter.lfs.clean", ""),
    ("filter.lfs.process", ""),
    ("protocol.ext.allow", "never"),
    ("protocol.file.allow", "never"),
    ("commit.gpgSign", "false"),
    ("tag.gpgSign", "false"),
    ("core.gitProxy", ""),
    ("core.askPass", ""),
    ("diff.external", ""),
    ("core.attributesFile", "/dev/null"),
    ("core.pager", "cat"),
];

/// Additional `-c` overrides appended alongside `ofch_core::diag::SAFE_GIT_CONFIG_ARGS`.
const EXTRA_SAFE_GIT_CONFIG_ARGS: &[&str] = &[
    "-c", "filter.lfs.process=",
    "-c", "tag.gpgSign=false",
];

fn apply_safe_git_env(cmd: &mut Command, include_config_count: bool) {
    for var in [
        "GIT_SSH",
        "GIT_SSH_COMMAND",
        "GIT_ASKPASS",
        "SSH_ASKPASS",
        "GIT_EXTERNAL_DIFF",
        "GIT_PROXY_COMMAND",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
    ] {
        cmd.env_remove(var);
    }
    cmd.env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ATTR_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if include_config_count {
        cmd.env("GIT_CONFIG_COUNT", SAFE_GIT_CONFIG_PAIRS.len().to_string());
        for (idx, (k, v)) in SAFE_GIT_CONFIG_PAIRS.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{idx}"), k);
            cmd.env(format!("GIT_CONFIG_VALUE_{idx}"), v);
        }
    }
}

#[derive(Debug)]
struct GitConfigScan {
    extra_disable_args: Vec<String>,
    dangerous_entries: Vec<String>,
}

enum GitIntegrityCheck {
    NotARepo,
    Valid(GitConfigScan),
    Unsafe(String),
}

fn is_symlink_path(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

fn scan_git_config_str(raw: &str, scan: &mut GitConfigScan) {
    let mut section = String::new();
    let mut subsection = String::new();
    let mut continued = String::new();

    for raw_line in raw.lines() {
        let mut line = raw_line.trim().to_string();
        if !continued.is_empty() {
            continued.push_str(&line);
            line = std::mem::take(&mut continued);
        }
        if line.ends_with('\\') && !line.ends_with("\\\\") {
            line.pop();
            continued = line;
            continue;
        }
        // Strip unquoted trailing comments (`#` or `;`)
        let mut in_quote = false;
        let mut escaped = false;
        let mut clean = String::with_capacity(line.len());
        for ch in line.chars() {
            if escaped {
                clean.push(ch);
                escaped = false;
                continue;
            }
            if ch == '\\' && in_quote {
                escaped = true;
                clean.push(ch);
                continue;
            }
            if ch == '"' {
                in_quote = !in_quote;
                clean.push(ch);
                continue;
            }
            if !in_quote && (ch == '#' || ch == ';') {
                break;
            }
            clean.push(ch);
        }
        let trimmed = clean.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            let header = trimmed[1..trimmed.len() - 1].trim();
            if let Some(q_start) = header.find('"') {
                section = header[..q_start].trim().to_ascii_lowercase();
                let rest = &header[q_start + 1..];
                subsection = rest
                    .rfind('"')
                    .map(|q_end| rest[..q_end].to_string())
                    .unwrap_or_default();
            } else {
                section = header.to_ascii_lowercase();
                subsection.clear();
            }
            continue;
        }
        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k_raw.trim().to_ascii_lowercase();
        let val = v_raw.trim().trim_matches('"').trim();
        if val.is_empty() {
            continue;
        }

        match (section.as_str(), key.as_str()) {
            ("include", "path") | ("includeif", "path") => {
                scan.dangerous_entries.push(format!("{section}.path"));
            }
            ("filter", "clean" | "smudge" | "process") => {
                if !subsection.is_empty() {
                    scan.extra_disable_args.push("-c".into());
                    scan.extra_disable_args.push(format!("filter.{subsection}.{key}="));
                    if !subsection.eq_ignore_ascii_case("lfs") {
                        scan.dangerous_entries.push(format!("filter.{subsection}.{key}"));
                    }
                }
            }
            ("credential", "helper") if !subsection.is_empty() => {
                scan.extra_disable_args.push("-c".into());
                scan.extra_disable_args.push(format!("credential.{subsection}.helper="));
                scan.dangerous_entries.push(format!("credential.{subsection}.helper"));
            }
            ("remote", "receivepack" | "uploadpack") if !subsection.is_empty() => {
                scan.dangerous_entries.push(format!("remote.{subsection}.{key}"));
            }
            ("remote", "url" | "pushurl") if !subsection.is_empty() => {
                let vlow = val.to_ascii_lowercase();
                if vlow.starts_with("ext::") || vlow.starts_with("file://") {
                    scan.dangerous_entries.push(format!("remote.{subsection}.{key}={val}"));
                }
            }
            ("diff", "external") => {
                scan.dangerous_entries.push("diff.external".into());
            }
            ("diff", "textconv" | "command") if !subsection.is_empty() => {
                scan.extra_disable_args.push("-c".into());
                scan.extra_disable_args.push(format!("diff.{subsection}.{key}="));
                scan.dangerous_entries.push(format!("diff.{subsection}.{key}"));
            }
            ("merge", "driver") if !subsection.is_empty() => {
                scan.extra_disable_args.push("-c".into());
                scan.extra_disable_args.push(format!("merge.{subsection}.driver="));
                scan.dangerous_entries.push(format!("merge.{subsection}.driver"));
            }
            ("gpg", "program") => {
                scan.dangerous_entries.push(if subsection.is_empty() {
                    "gpg.program".into()
                } else {
                    format!("gpg.{subsection}.program")
                });
            }
            ("core", "alternaterefscommand") => {
                scan.dangerous_entries.push("core.alternateRefsCommand".into());
            }
            ("protocol", "allow") if subsection.eq_ignore_ascii_case("ext") && !val.eq_ignore_ascii_case("never") => {
                scan.dangerous_entries.push(format!("protocol.ext.allow={val}"));
            }
            ("protocol", "allow") if subsection.eq_ignore_ascii_case("file") && !val.eq_ignore_ascii_case("never") => {
                scan.dangerous_entries.push(format!("protocol.file.allow={val}"));
            }
            _ => {}
        }
    }
}

fn check_git_integrity(repo_dir: &Path) -> GitIntegrityCheck {
    let canon_start = fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let mut found: Option<(PathBuf, PathBuf)> = None;
    for anc in canon_start.ancestors() {
        let dot_git = anc.join(".git");
        if fs::symlink_metadata(&dot_git).is_ok() {
            found = Some((anc.to_path_buf(), dot_git));
            break;
        }
    }
    let Some((repo_root, dot_git)) = found else {
        return GitIntegrityCheck::NotARepo;
    };

    let Ok(meta) = fs::symlink_metadata(&dot_git) else {
        return GitIntegrityCheck::Unsafe("Cannot inspect .git metadata.".into());
    };
    if meta.file_type().is_symlink() {
        return GitIntegrityCheck::Unsafe("Blocked unsafe git repository: .git is a symlink.".into());
    }

    let (git_dir, common_dir) = if meta.is_dir() {
        let Ok(canon_gd) = fs::canonicalize(&dot_git) else {
            return GitIntegrityCheck::Unsafe("Cannot canonicalize .git directory.".into());
        };
        if canon_gd != repo_root.join(".git") {
            return GitIntegrityCheck::Unsafe("Blocked unsafe git repository: .git escapes repo root.".into());
        }
        (canon_gd.clone(), canon_gd)
    } else if meta.is_file() {
        // Worktree or submodule `.git` pointer file: verify strictly that it points to a genuine
        // `.git/worktrees/<name>` (with matching back-pointer) or `.git/modules/<name>` outside
        // the worktree checkout itself, with no symlinks.
        let Ok(f) = fs::File::open(&dot_git) else {
            return GitIntegrityCheck::Unsafe("Cannot open .git pointer file.".into());
        };
        let mut raw = String::new();
        if f.take(4096).read_to_string(&mut raw).is_err() {
            return GitIntegrityCheck::Unsafe("Invalid .git pointer file.".into());
        }
        let first = raw.lines().next().unwrap_or("").trim();
        let Some(target_raw) = first.strip_prefix("gitdir:").map(str::trim).filter(|s| !s.is_empty()) else {
            return GitIntegrityCheck::Unsafe("Malformed .git pointer file (missing gitdir:).".into());
        };
        let target_path = if Path::new(target_raw).is_absolute() {
            PathBuf::from(target_raw)
        } else {
            repo_root.join(target_raw)
        };
        let Ok(tmeta) = fs::symlink_metadata(&target_path) else {
            return GitIntegrityCheck::Unsafe(format!("Blocked redirected .git pointer: missing target {target_raw}"));
        };
        if tmeta.file_type().is_symlink() || !tmeta.is_dir() {
            return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: target is a symlink or not a directory.".into());
        }
        let Ok(canon_target) = fs::canonicalize(&target_path) else {
            return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: cannot canonicalize target.".into());
        };
        if canon_target.starts_with(&repo_root) {
            return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer pointing inside the worktree checkout.".into());
        }

        // Validate genuine worktree gitdir (`.../.git/worktrees/<name>`) OR submodule (`.../.git/modules/...`)
        let is_worktree = canon_target
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            == Some("worktrees");
        if is_worktree {
            let Some(parent_git) = canon_target.parent().and_then(|p| p.parent()) else {
                return GitIntegrityCheck::Unsafe("Blocked invalid worktree gitdir structure.".into());
            };
            if is_symlink_path(parent_git) || is_symlink_path(canon_target.parent().unwrap()) {
                return GitIntegrityCheck::Unsafe("Blocked symlink in worktree gitdir path.".into());
            }
            let back_ptr = canon_target.join("gitdir");
            let commondir_file = canon_target.join("commondir");
            if is_symlink_path(&back_ptr) || is_symlink_path(&commondir_file) {
                return GitIntegrityCheck::Unsafe("Blocked symlink in worktree gitdir/commondir metadata.".into());
            }
            let Ok(back_raw) = fs::read_to_string(&back_ptr) else {
                return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: missing worktree back-pointer.".into());
            };
            let back_resolved = fs::canonicalize(back_raw.trim()).ok();
            let expected_dot_git = fs::canonicalize(&dot_git).ok();
            if back_resolved.is_none() || back_resolved != expected_dot_git {
                return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: worktree back-pointer mismatch.".into());
            }
            let Ok(cd_raw) = fs::read_to_string(&commondir_file) else {
                return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: missing commondir.".into());
            };
            let cd_path = canon_target.join(cd_raw.trim());
            if is_symlink_path(&cd_path) {
                return GitIntegrityCheck::Unsafe("Blocked symlink commondir in worktree.".into());
            }
            let Ok(canon_common) = fs::canonicalize(&cd_path) else {
                return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: invalid commondir.".into());
            };
            if canon_common != parent_git {
                return GitIntegrityCheck::Unsafe("Blocked redirected .git pointer: commondir mismatch.".into());
            }
            (canon_target, canon_common)
        } else {
            // Check submodule layout: an ancestor named `modules` whose parent is `.git` (non-symlink)
            let mut sub_common: Option<PathBuf> = None;
            for anc in canon_target.ancestors() {
                if anc.file_name().and_then(|n| n.to_str()) == Some("modules") {
                    if let Some(pg) = anc.parent() {
                        if pg.file_name().and_then(|n| n.to_str()) == Some(".git")
                            && !is_symlink_path(pg)
                            && !is_symlink_path(anc)
                        {
                            sub_common = Some(pg.to_path_buf());
                            break;
                        }
                    }
                }
            }
            let Some(common) = sub_common else {
                return GitIntegrityCheck::Unsafe(format!(
                    "Blocked redirected .git pointer file targeting untrusted location: {}",
                    canon_target.display()
                ));
            };
            (canon_target, common)
        }
    } else {
        return GitIntegrityCheck::Unsafe("Blocked unsafe .git entry (not a directory or pointer file).".into());
    };

    for critical in [
        git_dir.join("config"),
        git_dir.join("config.worktree"),
        git_dir.join("hooks"),
        common_dir.join("config"),
        common_dir.join("config.worktree"),
        common_dir.join("hooks"),
    ] {
        if is_symlink_path(&critical) {
            return GitIntegrityCheck::Unsafe(format!(
                "Blocked unsafe git metadata symlink: {}",
                critical.display()
            ));
        }
    }

    let mut scan = GitConfigScan {
        extra_disable_args: Vec::new(),
        dangerous_entries: Vec::new(),
    };
    let mut cfg_files = vec![common_dir.join("config"), common_dir.join("config.worktree")];
    if git_dir != common_dir {
        cfg_files.push(git_dir.join("config"));
        cfg_files.push(git_dir.join("config.worktree"));
    }
    for cfg in cfg_files {
        if cfg.is_file() {
            if let Ok(raw) = fs::read_to_string(&cfg) {
                scan_git_config_str(&raw, &mut scan);
            }
        }
    }
    GitIntegrityCheck::Valid(scan)
}

fn validate_git_repo_for_mutation(repo_dir: &Path) -> Result<Vec<String>, String> {
    match check_git_integrity(repo_dir) {
        GitIntegrityCheck::NotARepo => Err("Not a git repository.".into()),
        GitIntegrityCheck::Unsafe(reason) => Err(reason),
        GitIntegrityCheck::Valid(scan) => {
            if !scan.dangerous_entries.is_empty() {
                return Err(format!(
                    "Blocked unsafe .git/config directives: {}",
                    scan.dangerous_entries.join(", ")
                ));
            }
            Ok(scan.extra_disable_args)
        }
    }
}

/// Safely read the user's global `user.name` / `user.email` when repo-local identity is unset,
/// so `commit_all` still works with `GIT_CONFIG_GLOBAL=/dev/null` isolating the commit command.
fn resolve_global_git_identity_field(key: &str) -> Option<String> {
    let real_home = get_real_home_dir();
    let mut cmd = Command::new("git");
    cmd.args(SAFE_GIT_CONFIG_ARGS)
        .args(["config", "--global", "--get", key])
        .env("HOME", &real_home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let out = cmd.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if val.is_empty() { None } else { Some(val) }
}

fn wait_child_with_timeout(mut child: std::process::Child, timeout: Duration) -> (i32, String, String) {
    let stdout_handle = child.stdout.take().map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut r| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = r.read_to_end(&mut buf);
            buf
        })
    });

    let start = Instant::now();
    let mut polls: u32 = 0;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                let sleep_ms = if polls < 5 {
                    1
                } else if polls < 15 {
                    4
                } else {
                    15
                };
                polls = polls.saturating_add(1);
                std::thread::sleep(Duration::from_millis(sleep_ms));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };

    let out_bytes = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let err_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    match status {
        Some(st) => (
            st.code().unwrap_or(1),
            String::from_utf8_lossy(&out_bytes).to_string(),
            String::from_utf8_lossy(&err_bytes).to_string(),
        ),
        None => (124, String::new(), "git command timed out".to_string()),
    }
}

/// `wrap` holds the words that start the sandbox. It is empty for what the user asked for with a click.
fn run_git_with_timeout(args: &[&str], cwd: &Path, wrap: &[String], timeout: Duration) -> (i32, String, String) {
    let extra_disable_args = match check_git_integrity(cwd) {
        GitIntegrityCheck::NotARepo => Vec::new(),
        GitIntegrityCheck::Valid(scan) => scan.extra_disable_args,
        GitIntegrityCheck::Unsafe(reason) => return (1, String::new(), reason),
    };
    let mut cmd = git_command(cwd, wrap);
    cmd.args(SAFE_GIT_CONFIG_ARGS)
        .args(EXTRA_SAFE_GIT_CONFIG_ARGS)
        .args(&extra_disable_args)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_safe_git_env(&mut cmd, false);
    cmd.env("SSH_ASKPASS_REQUIRE", "never");
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (1, String::new(), e.to_string()),
    };
    wait_child_with_timeout(child, timeout)
}

fn run_git(args: &[&str], cwd: &Path) -> (i32, String, String) {
    run_git_sandboxed(args, cwd, &[])
}

fn run_git_sandboxed(args: &[&str], cwd: &Path, wrap: &[String]) -> (i32, String, String) {
    run_git_with_timeout(args, cwd, wrap, Duration::from_secs(12))
}

pub fn is_git_repo(path: &Path) -> bool {
    let (rc, out, _) = run_git_with_timeout(
        &["rev-parse", "--is-inside-work-tree"],
        path,
        &[],
        Duration::from_secs(3),
    );
    rc == 0 && out.trim() == "true"
}

fn parse_github_repo(remote_url: &str) -> String {
    let re = Regex::new(r"github\.com[:/]([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+?)(?:\.git)?$").unwrap();
    re.captures(remote_url.trim())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

pub fn get_git_freshness(path: &Path, wrap: &[String]) -> Value {
    let git = |args: &[&str]| run_git_sandboxed(args, path, wrap);
    let (b_rc, branch_raw, _) = git(&["rev-parse", "--abbrev-ref", "HEAD"]);
    if b_rc != 0 {
        if !is_git_repo(path) {
            return json!({
                "is_git": false,
                "branch": "",
                "head_sha": "",
                "head_date": "",
                "remote_ref": "",
                "remote_sha": "",
                "remote_date": "",
                "ahead": 0,
                "behind": 0,
            });
        }
        // Freshly initialized repo with zero commits
        return json!({
            "is_git": true,
            "branch": "main",
            "head_sha": "",
            "head_date": "",
            "remote_ref": "",
            "remote_sha": "",
            "remote_date": "",
            "ahead": 0,
            "behind": 0,
        });
    }
    let branch = branch_raw.trim().to_string();
    let (_, head_meta, _) = git(&["log", "-1", "--format=%h%n%cs", "HEAD"]);
    let mut head_lines = head_meta.lines();
    let head_sha = head_lines.next().unwrap_or("").trim().to_string();
    let head_date = head_lines.next().unwrap_or("").trim().to_string();

    // Find upstream tracking ref first; fallback to origin/HEAD, origin/main, or origin/master
    // (important for detached/worktree branches created with --no-track).
    let mut remote_ref = String::new();
    let (u_rc, u_out, _) = git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
    if u_rc == 0 && !u_out.trim().is_empty() {
        remote_ref = u_out.trim().to_string();
    } else {
        let (h_rc, h_out, _) = git(&["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]);
        let head_cand = h_out.trim();
        if h_rc == 0 && !head_cand.is_empty() && head_cand != "origin/HEAD" {
            let (v_rc, _, _) = git(&["rev-parse", "--verify", "--quiet", head_cand]);
            if v_rc == 0 {
                remote_ref = head_cand.to_string();
            }
        }
        if remote_ref.is_empty() {
            let (f_rc, f_out, _) = git(&[
                "for-each-ref",
                "--format=%(refname:short)",
                "refs/remotes/origin/main",
                "refs/remotes/origin/master",
            ]);
            if f_rc == 0 {
                let refs: Vec<&str> = f_out.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
                if refs.contains(&"origin/main") {
                    remote_ref = "origin/main".to_string();
                } else if refs.contains(&"origin/master") {
                    remote_ref = "origin/master".to_string();
                }
            }
        }
    }

    let mut remote_sha = String::new();
    let mut remote_date = String::new();
    let mut ahead: u64 = 0;
    let mut behind: u64 = 0;

    if !remote_ref.is_empty() {
        let (r_rc, r_out, _) = git(&["log", "-1", "--format=%h%n%cs", &remote_ref]);
        if r_rc == 0 {
            let mut lines = r_out.lines();
            remote_sha = lines.next().unwrap_or("").trim().to_string();
            remote_date = lines.next().unwrap_or("").trim().to_string();
        }
        let range = format!("HEAD...{remote_ref}");
        let (ab_rc, ab_out, _) = git(&["rev-list", "--left-right", "--count", &range]);
        if ab_rc == 0 {
            let parts: Vec<&str> = ab_out.split_whitespace().collect();
            if parts.len() == 2 {
                ahead = parts[0].parse().unwrap_or(0);
                behind = parts[1].parse().unwrap_or(0);
            }
        }
    }

    json!({
        "is_git": true,
        "branch": if branch.is_empty() { "main".to_string() } else { branch },
        "head_sha": head_sha,
        "head_date": head_date,
        "remote_ref": remote_ref,
        "remote_sha": remote_sha,
        "remote_date": remote_date,
        "ahead": ahead,
        "behind": behind,
    })
}

pub fn format_git_freshness_note(path: &Path, wrap: &[String]) -> Option<String> {
    let f = get_git_freshness(path, wrap);
    let behind = f.get("behind").and_then(|v| v.as_u64()).unwrap_or(0);
    if behind == 0 {
        return None;
    }
    let branch = f.get("branch").and_then(|v| v.as_str()).unwrap_or("HEAD");
    let head_sha = f.get("head_sha").and_then(|v| v.as_str()).unwrap_or("");
    let head_date = f.get("head_date").and_then(|v| v.as_str()).unwrap_or("");
    let remote_ref = f.get("remote_ref").and_then(|v| v.as_str()).unwrap_or("origin/main");
    let remote_date = f.get("remote_date").and_then(|v| v.as_str()).unwrap_or("");
    let commit_word = if behind == 1 { "commit" } else { "commits" };
    let head_desc = if head_date.is_empty() {
        head_sha.to_string()
    } else {
        format!("{head_sha}, {head_date}")
    };
    let remote_desc = if remote_date.is_empty() {
        remote_ref.to_string()
    } else {
        format!("{remote_ref}, {remote_date}")
    };
    Some(format!(
        "Git freshness warning: local branch `{branch}` ({head_desc}) is {behind} {commit_word} behind `{remote_desc}`. \
         When checking repo status, docs, or recent changes, inspect `{remote_ref}` (e.g. `git show {remote_ref}:<path>` or `git log {remote_ref}`) \
         and verify doc/checklist claims against current code before reporting items as open."
    ))
}

pub fn list_sibling_directories(project_dir: &Path) -> Vec<Value> {
    let canon = fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
    let Some(parent) = canon.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf, bool)> = Vec::new();
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name_os) = p.file_name() else {
            continue;
        };
        let name = name_os.to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let resolved = fs::canonicalize(&p).unwrap_or(p);
        if resolved == canon {
            continue;
        }
        let git = is_git_repo(&resolved);
        out.push((name, resolved, git));
    }
    out.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    out.into_iter()
        .map(|(name, path, git)| {
            json!({
                "name": name,
                "path": path.to_string_lossy(),
                "is_git": git,
            })
        })
        .collect()
}

pub fn get_repo_info(path: &Path, wrap: &[String]) -> Value {
    let fresh = get_git_freshness(path, wrap);
    if fresh.get("is_git").and_then(|v| v.as_bool()) != Some(true) {
        return json!({
            "is_git": false,
            "branch": "",
            "head_sha": "",
            "head_date": "",
            "remote_url": "",
            "remote_repo": "",
            "remote_ref": "",
            "remote_date": "",
            "ahead": 0,
            "behind": 0,
        });
    }
    let (_, remote, _) = run_git_sandboxed(&["remote", "get-url", "origin"], path, wrap);
    let rem = remote.trim().to_string();
    json!({
        "is_git": true,
        "branch": fresh["branch"],
        "head_sha": fresh["head_sha"],
        "head_date": fresh["head_date"],
        "remote_url": rem,
        "remote_repo": parse_github_repo(&rem),
        "remote_ref": fresh["remote_ref"],
        "remote_date": fresh["remote_date"],
        "ahead": fresh["ahead"],
        "behind": fresh["behind"],
    })
}

/// False for a freshly initialized repository, which has nothing to base a worktree on.
pub fn has_commits(repo_dir: &Path) -> bool {
    run_git(&["rev-parse", "--verify", "--quiet", "HEAD"], repo_dir).0 == 0
}

pub struct DefaultBranchSync {
    /// Fully qualified ref to start a new worktree from (e.g. `refs/remotes/origin/main`, `refs/heads/main`, or `HEAD`).
    pub start_ref: String,
    /// Short SHA of `start_ref` if resolvable.
    pub start_sha: String,
    /// Remote name used, if any (e.g. `origin`).
    pub remote: Option<String>,
    /// Default branch name without remote prefix, if known (e.g. `main` or `master`).
    pub default_branch: Option<String>,
    /// True if a live `git fetch` succeeded during this call.
    pub fetched: bool,
}

fn is_safe_git_ref_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && !name.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn ref_exists(repo_dir: &Path, full_ref: &str) -> bool {
    run_git(&["rev-parse", "--verify", "--quiet", full_ref], repo_dir).0 == 0
}

fn primary_remote(repo_dir: &Path) -> Option<(String, String)> {
    let (rc, out, _) = run_git(&["remote", "get-url", "origin"], repo_dir);
    if rc == 0 && !out.trim().is_empty() {
        return Some(("origin".to_string(), out.trim().to_string()));
    }
    let (rc, out, _) = run_git(&["remote"], repo_dir);
    if rc == 0 {
        let remotes: Vec<&str> = out.lines().map(str::trim).filter(|s| !s.is_empty()).collect();
        if remotes.len() == 1 && is_safe_git_ref_name(remotes[0]) {
            let rem = remotes[0];
            let (urc, uout, _) = run_git(&["remote", "get-url", "--", rem], repo_dir);
            if urc == 0 && !uout.trim().is_empty() {
                return Some((rem.to_string(), uout.trim().to_string()));
            }
        }
    }
    None
}

fn remote_head_branch(repo_dir: &Path, remote: &str) -> Option<String> {
    if !is_safe_git_ref_name(remote) {
        return None;
    }
    let sym = format!("refs/remotes/{remote}/HEAD");
    let (rc, out, _) = run_git(&["symbolic-ref", "--quiet", "--short", &sym], repo_dir);
    if rc != 0 {
        return None;
    }
    let raw = out.trim();
    let prefix = format!("{remote}/");
    let branch = raw.strip_prefix(&prefix).unwrap_or(raw).trim();
    if branch == "HEAD" || !is_safe_git_ref_name(branch) {
        None
    } else {
        Some(branch.to_string())
    }
}

fn detect_default_branch_name(repo_dir: &Path, remote: Option<&str>) -> Option<String> {
    if let Some(rem) = remote {
        if let Some(b) = remote_head_branch(repo_dir, rem) {
            return Some(b);
        }
        for cand in ["main", "master"] {
            if ref_exists(repo_dir, &format!("refs/remotes/{rem}/{cand}")) {
                return Some(cand.to_string());
            }
        }
    }
    for cand in ["main", "master"] {
        if ref_exists(repo_dir, &format!("refs/heads/{cand}")) {
            return Some(cand.to_string());
        }
    }
    None
}

/// Read trusted user-global credential helpers from `~/.gitconfig` (never repo-local `.git/config`)
/// so private HTTPS remotes can authenticate during `git fetch` even with `GIT_CONFIG_GLOBAL=/dev/null`.
fn resolve_global_credential_helpers(remote_url: &str) -> Vec<String> {
    let lower = remote_url.trim().to_ascii_lowercase();
    if !lower.starts_with("https://") && !lower.starts_with("http://") {
        return Vec::new();
    }
    let real_home = get_real_home_dir();
    let mut keys: Vec<String> = vec!["credential.helper".to_string()];
    if let Ok(parsed) = reqwest::Url::parse(remote_url.trim()) {
        if let Some(host) = parsed.host_str() {
            let origin = match parsed.port() {
                Some(port) => format!("{}://{host}:{port}", parsed.scheme()),
                None => format!("{}://{host}", parsed.scheme()),
            };
            keys.push(format!("credential.{origin}.helper"));
        }
    }
    let mut helpers = Vec::new();
    for key in keys {
        let mut cmd = Command::new("git");
        cmd.args(SAFE_GIT_CONFIG_ARGS)
            .args(["config", "--global", "--get-all", &key])
            .env("HOME", &real_home)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let v = line.trim();
                    if v.is_empty() {
                        helpers.clear();
                    } else if !helpers.iter().any(|h| h == v) {
                        helpers.push(v.to_string());
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    if helpers.is_empty() {
        helpers.push("osxkeychain".to_string());
    }
    helpers
}

/// Run a read-only network git command (`fetch` / `remote set-head -a`) on an already-validated
/// repository, keeping `.git/config` code-execution vectors blocked while allowing standard SSH
/// (`core.sshCommand=ssh`) and trusted user-global HTTPS credential helpers.
fn run_git_network_with_timeout(
    repo_dir: &Path,
    remote_url: &str,
    args: &[&str],
    timeout: Duration,
) -> (i32, String, String) {
    let extra_disable_args = match validate_git_repo_for_mutation(repo_dir) {
        Ok(args) => args,
        Err(reason) => return (1, String::new(), reason),
    };
    let lower_url = remote_url.trim().to_ascii_lowercase();
    if lower_url.is_empty()
        || lower_url.starts_with('-')
        || lower_url.starts_with("ext::")
        || lower_url.starts_with("file://")
    {
        return (1, String::new(), "Blocked unsafe git remote URL.".to_string());
    }

    // Ensure Homebrew / login-shell credential helpers (e.g. `gh auth git-credential`) are on PATH.
    crate::shell_path::ready();
    let real_home = get_real_home_dir();
    let mut cmd = Command::new("git");
    cmd.args(SAFE_GIT_CONFIG_ARGS)
        .args(EXTRA_SAFE_GIT_CONFIG_ARGS)
        .args(["-c", "core.sshCommand=ssh"])
        .args(&extra_disable_args);

    for helper in resolve_global_credential_helpers(remote_url) {
        cmd.arg("-c").arg(format!("credential.helper={helper}"));
    }

    // Unit tests clone from local bare repositories under temp_dir; production always keeps
    // `protocol.file.allow=never` from SAFE_GIT_CONFIG_ARGS.
    #[cfg(test)]
    {
        let temp_root = fs::canonicalize(std::env::temp_dir()).unwrap_or_else(|_| std::env::temp_dir());
        let remote_path = Path::new(remote_url.trim());
        if let Ok(canon_remote) = fs::canonicalize(remote_path) {
            if canon_remote.starts_with(&temp_root) {
                cmd.args(["-c", "protocol.file.allow=always"]);
            }
        }
    }

    cmd.args(args)
        .current_dir(repo_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_safe_git_env(&mut cmd, false);
    cmd.env("HOME", &real_home)
        .env("SSH_ASKPASS_REQUIRE", "never");

    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return (1, String::new(), e.to_string()),
    };
    wait_child_with_timeout(child, timeout)
}

/// Best-effort fetch of the repository's default branch (`origin/main`, `origin/master`, or `<remote>/HEAD`)
/// and resolution of the freshest start ref for a new thread. Never fails thread creation when offline.
pub fn sync_default_branch_ref(repo_dir: &Path) -> DefaultBranchSync {
    let remote_pair = primary_remote(repo_dir);
    let remote = remote_pair.as_ref().map(|(name, _)| name.clone());
    let mut default_branch = detect_default_branch_name(repo_dir, remote.as_deref());
    let mut fetched = false;

    if let Some((rem, rem_url)) = remote_pair.as_ref() {
        let fetch_branch = |branch: &str| -> bool {
            if !is_safe_git_ref_name(branch) {
                return false;
            }
            let refspec = format!("refs/heads/{branch}:refs/remotes/{rem}/{branch}");
            run_git_network_with_timeout(
                repo_dir,
                rem_url,
                &["fetch", "--no-tags", "--", rem, &refspec],
                Duration::from_secs(15),
            )
            .0 == 0
        };

        if let Some(b) = default_branch.clone() {
            if fetch_branch(&b) {
                fetched = true;
            } else if run_git_network_with_timeout(
                repo_dir,
                rem_url,
                &["remote", "set-head", rem, "-a"],
                Duration::from_secs(10),
            )
            .0 == 0
            {
                if let Some(b2) = remote_head_branch(repo_dir, rem) {
                    default_branch = Some(b2.clone());
                    if b2 != b && fetch_branch(&b2) {
                        fetched = true;
                    }
                }
            }
        } else {
            let _ = run_git_network_with_timeout(
                repo_dir,
                rem_url,
                &["remote", "set-head", rem, "-a"],
                Duration::from_secs(10),
            );
            if let Some(b) = remote_head_branch(repo_dir, rem) {
                default_branch = Some(b.clone());
                if fetch_branch(&b) {
                    fetched = true;
                }
            } else {
                if run_git_network_with_timeout(
                    repo_dir,
                    rem_url,
                    &["fetch", "--no-tags", "--", rem],
                    Duration::from_secs(15),
                )
                .0 == 0
                {
                    fetched = true;
                }
                default_branch = detect_default_branch_name(repo_dir, Some(rem));
            }
        }
    }

    let start_ref = if let (Some(rem), Some(b)) = (remote.as_deref(), default_branch.as_deref()) {
        let remote_full = format!("refs/remotes/{rem}/{b}");
        if ref_exists(repo_dir, &remote_full) {
            remote_full
        } else {
            let local_full = format!("refs/heads/{b}");
            if ref_exists(repo_dir, &local_full) {
                local_full
            } else {
                "HEAD".to_string()
            }
        }
    } else if let Some(b) = default_branch.as_deref() {
        let local_full = format!("refs/heads/{b}");
        if ref_exists(repo_dir, &local_full) {
            local_full
        } else {
            "HEAD".to_string()
        }
    } else {
        "HEAD".to_string()
    };

    let (_, sha_raw, _) = run_git(&["rev-parse", "--short", &start_ref], repo_dir);
    DefaultBranchSync {
        start_ref,
        start_sha: sha_raw.trim().to_string(),
        remote,
        default_branch,
        fetched,
    }
}

fn has_git_operation_in_progress(repo_dir: &Path) -> bool {
    let (rc, out, _) = run_git(&["rev-parse", "--git-dir"], repo_dir);
    if rc != 0 {
        return true;
    }
    let raw = out.trim();
    let git_dir = if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        repo_dir.join(raw)
    };
    ["MERGE_HEAD", "REBASE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply"]
        .iter()
        .any(|marker| git_dir.join(marker).exists())
}

/// Safely fetch and fast-forward a clean local checkout to the repository's latest default branch.
/// Never discards uncommitted edits, detached-HEAD commits, or unpushed/diverged local commits.
/// Returns `true` if remote refs or the local branch were updated.
pub fn sync_local_checkout_to_default_branch(repo_dir: &Path) -> bool {
    if validate_git_repo_for_mutation(repo_dir).is_err() {
        return false;
    }
    let sync = sync_default_branch_ref(repo_dir);
    let mut changed = sync.fetched;
    let Some(def_branch) = sync.default_branch.as_deref() else {
        return changed;
    };
    if !is_safe_git_ref_name(def_branch) || has_git_operation_in_progress(repo_dir) {
        return changed;
    }
    let (st_rc, st_out, _) = run_git(&["status", "--porcelain", "--untracked-files=no"], repo_dir);
    if st_rc != 0 || !st_out.trim().is_empty() {
        return changed;
    }
    let (br_rc, br_out, _) = run_git(&["symbolic-ref", "--quiet", "--short", "HEAD"], repo_dir);
    if br_rc != 0 {
        return changed;
    }
    let cur_branch = br_out.trim();
    let remote_full = sync
        .remote
        .as_deref()
        .map(|rem| format!("refs/remotes/{rem}/{def_branch}"))
        .filter(|r| ref_exists(repo_dir, r));

    if cur_branch != def_branch {
        let local_full = format!("refs/heads/{def_branch}");
        let switched = if ref_exists(repo_dir, &local_full) {
            run_git(&["checkout", def_branch], repo_dir).0 == 0
        } else if let Some(ref rf) = remote_full {
            run_git(&["checkout", "-b", def_branch, "--track", rf], repo_dir).0 == 0
        } else {
            false
        };
        if !switched {
            return changed;
        }
        changed = true;
    }

    if let Some(ref rf) = remote_full {
        if run_git(&["merge", "--ff-only", rf], repo_dir).0 == 0 {
            changed = true;
        }
    }
    changed
}

pub fn create_worktree(repo_dir: &Path, worktrees_root: &Path, slug_hint: &str) -> Result<(PathBuf, String, String), String> {
    validate_git_repo_for_mutation(repo_dir)?;
    let slug_re = Regex::new(r"[^a-z0-9-]+").unwrap();
    let lower = slug_hint.to_lowercase();
    let safe_slug: String = slug_re
        .replace_all(&lower, "-")
        .trim_matches('-')
        .chars()
        .take(28)
        .collect();
    let safe_slug = if safe_slug.is_empty() { "task".to_string() } else { safe_slug };
    let suffix = random_hex(2);
    let branch = format!("oneai/{safe_slug}-{suffix}");
    let repo_name = repo_dir.file_name().and_then(|n| n.to_str()).unwrap_or("repo");
    let wt_dir = worktrees_root.join(format!("{repo_name}-{safe_slug}-{suffix}"));
    if let Some(p) = wt_dir.parent() {
        let _ = fs::create_dir_all(p);
    }
    let sync = sync_default_branch_ref(repo_dir);
    let wt_str = wt_dir.to_string_lossy().to_string();
    // Checking out a large repository takes far longer than the default git timeout.
    // `--no-track` keeps the new task branch from tracking `origin/main` as its push upstream.
    let (rc, _, err) = run_git_with_timeout(
        &["worktree", "add", "--no-track", "-b", &branch, &wt_str, &sync.start_ref],
        repo_dir,
        &[],
        Duration::from_secs(180),
    );
    if rc != 0 {
        // Clear the half-created checkout and branch; both names are unique to this call
        let _ = run_git(&["worktree", "remove", "--force", "--force", &wt_str], repo_dir);
        let _ = fs::remove_dir_all(&wt_dir);
        let _ = run_git(&["worktree", "prune"], repo_dir);
        let _ = run_git(&["branch", "-D", &branch], repo_dir);
        return Err(format!("git worktree add failed: {}", err.trim()));
    }
    let resolved = fs::canonicalize(&wt_dir).unwrap_or(wt_dir);
    let (_, wt_sha, _) = run_git(&["rev-parse", "--short", "HEAD"], &resolved);
    let base_sha = if wt_sha.trim().is_empty() {
        sync.start_sha
    } else {
        wt_sha.trim().to_string()
    };
    Ok((resolved, branch, base_sha))
}

pub fn is_binary_bytes(sample: &[u8]) -> bool {
    if sample.is_empty() {
        return false;
    }
    if sample.contains(&0u8) {
        return true;
    }
    if std::str::from_utf8(sample).is_err() {
        return true;
    }
    let ctrl = sample
        .iter()
        .filter(|&&b| b < 32 && !matches!(b, 8 | 9 | 10 | 12 | 13))
        .count();
    (ctrl as f64 / sample.len() as f64) > 0.10
}

fn fmt_bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else if size < 1024 * 1024 {
        format!("{:.1} KB", size as f64 / 1024.0)
    } else {
        format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
    }
}

pub fn parse_unified_diff(diff_text: &str) -> Vec<DiffFile> {
    let hunk_re = Regex::new(r"\+(\d+)").unwrap();
    let mut files: Vec<DiffFile> = Vec::new();
    let mut cur_line: usize = 0;

    for raw in diff_text.lines() {
        if raw.starts_with("diff --git ") {
            let parts: Vec<&str> = raw.split_whitespace().collect();
            let path = if parts.len() >= 4 && parts[3].starts_with("b/") {
                parts[3][2..].to_string()
            } else {
                raw.to_string()
            };
            files.push(DiffFile {
                path,
                status: "M".into(),
                add: 0,
                del: 0,
                lines: Vec::new(),
            });
            continue;
        }
        let Some(cur) = files.last_mut() else { continue };
        if raw.starts_with("new file mode") {
            cur.status = "A".into();
            continue;
        }
        if raw.starts_with("deleted file mode") {
            cur.status = "D".into();
            continue;
        }
        if raw.starts_with("--- ")
            || raw.starts_with("+++ ")
            || raw.starts_with("index ")
            || raw.starts_with("similarity ")
            || raw.starts_with("rename ")
        {
            continue;
        }
        if raw.starts_with("Binary files ") {
            cur.lines.push(DiffLine {
                t: "hunk".into(),
                n: Value::String(String::new()),
                s: String::new(),
                text: raw.to_string(),
            });
            continue;
        }
        if raw.starts_with("@@ ") {
            cur_line = hunk_re
                .captures(raw)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<usize>().ok())
                .unwrap_or(1);
            cur.lines.push(DiffLine {
                t: "hunk".into(),
                n: Value::String(String::new()),
                s: String::new(),
                text: raw.to_string(),
            });
            continue;
        }
        if let Some(rest) = raw.strip_prefix('+') {
            cur.add += 1;
            cur.lines.push(DiffLine {
                t: "add".into(),
                n: json!(cur_line),
                s: "+".into(),
                text: rest.to_string(),
            });
            cur_line += 1;
        } else if let Some(rest) = raw.strip_prefix('-') {
            cur.del += 1;
            cur.lines.push(DiffLine {
                t: "del".into(),
                n: Value::String(String::new()),
                s: "-".into(),
                text: rest.to_string(),
            });
        } else {
            let txt = raw.strip_prefix(' ').unwrap_or(raw);
            cur.lines.push(DiffLine {
                t: "ctx".into(),
                n: json!(cur_line),
                s: " ".into(),
                text: txt.to_string(),
            });
            cur_line += 1;
        }
    }
    files
}

pub fn get_workspace_diff(
    workspace_dir: &Path,
    base_sha: &str,
    wrap: &[String],
    data_dir: &Path,
) -> DiffPayload {
    if !is_git_repo(workspace_dir) {
        return DiffPayload {
            is_git: false,
            branch: String::new(),
            head_sha: String::new(),
            files: Vec::new(),
            total_add: 0,
            total_del: 0,
        };
    }
    let git = |args: &[&str]| run_git_sandboxed(args, workspace_dir, wrap);
    let info = get_repo_info(workspace_dir, wrap);
    let target = if base_sha.trim().is_empty() { "HEAD" } else { base_sha.trim() };
    let (rc, mut diff_out, _) = git(&["diff", "--no-ext-diff", "--no-textconv", "--no-color", target]);
    if rc != 0 {
        let (_, fallback_out, _) = git(&["diff", "--no-ext-diff", "--no-textconv", "--no-color"]);
        diff_out = fallback_out;
    }

    let mut files = parse_unified_diff(&diff_out);
    let seen: std::collections::HashSet<String> = files.iter().map(|f| f.path.clone()).collect();

    let canon_ws = fs::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let canon_data = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let real_home = get_real_home_dir();

    let (_, untracked, _) = git(&["ls-files", "--others", "--exclude-standard"]);
    for rel in untracked.lines().take(40) {
        let rel = rel.trim();
        if rel.is_empty() || seen.contains(rel) {
            continue;
        }
        let p = workspace_dir.join(rel);
        // Use symlink_metadata so untracked symlinks NEVER follow into Seatbelt-protected files.
        let Ok(lmeta) = fs::symlink_metadata(&p) else { continue };
        if lmeta.file_type().is_symlink() {
            let link_target = fs::read_link(&p)
                .map(|t| t.to_string_lossy().to_string())
                .unwrap_or_else(|_| "(unreadable symlink)".into());
            files.push(DiffFile {
                path: rel.into(),
                status: "A".into(),
                add: 1,
                del: 0,
                lines: vec![
                    DiffLine {
                        t: "hunk".into(),
                        n: Value::String(String::new()),
                        s: String::new(),
                        text: "@@ -0,0 +1,1 @@ (symlink — target content not read)".into(),
                    },
                    DiffLine {
                        t: "add".into(),
                        n: json!(1),
                        s: "+".into(),
                        text: format!("-> {link_target}"),
                    },
                ],
            });
            continue;
        }
        if !lmeta.is_file() {
            continue;
        }
        // Enforce canonical workspace containment + Seatbelt sensitive-path denylist.
        let Ok(canon_p) = fs::canonicalize(&p) else { continue };
        if !canon_p.starts_with(&canon_ws) {
            continue;
        }
        if ofch_core::sandbox::is_sensitive_path(&canon_p, &real_home, &canon_data) {
            files.push(DiffFile {
                path: rel.into(),
                status: "A".into(),
                add: 0,
                del: 0,
                lines: vec![DiffLine {
                    t: "hunk".into(),
                    n: Value::String(String::new()),
                    s: String::new(),
                    text: "Sensitive file — preview skipped".into(),
                }],
            });
            continue;
        }

        // Open with O_NOFOLLOW_ANY via open_inside to eliminate any TOCTOU symlink swap.
        let Ok(mut file) = open_inside(&canon_ws, &p, fs::OpenOptions::new().read(true)) else {
            continue;
        };
        let size = file.metadata().map(|m| m.len()).unwrap_or(lmeta.len());
        let mut raw_buf = Vec::new();
        if size > 200_000 {
            let mut sample = vec![0u8; 8192];
            let Ok(n) = file.read(&mut sample) else { continue };
            sample.truncate(n);
            let label = if is_binary_bytes(&sample) {
                format!("Binary file ({}) — preview skipped", fmt_bytes(size))
            } else {
                format!("Large file ({}) — preview skipped", fmt_bytes(size))
            };
            files.push(DiffFile {
                path: rel.into(),
                status: "A".into(),
                add: 0,
                del: 0,
                lines: vec![DiffLine {
                    t: "hunk".into(),
                    n: Value::String(String::new()),
                    s: String::new(),
                    text: label,
                }],
            });
            continue;
        }
        if file.take(200_001).read_to_end(&mut raw_buf).is_err() {
            continue;
        }
        let sample_len = raw_buf.len().min(8192);
        if is_binary_bytes(&raw_buf[..sample_len]) {
            files.push(DiffFile {
                path: rel.into(),
                status: "A".into(),
                add: 0,
                del: 0,
                lines: vec![DiffLine {
                    t: "hunk".into(),
                    n: Value::String(String::new()),
                    s: String::new(),
                    text: format!("Binary file ({}) — preview skipped", fmt_bytes(size)),
                }],
            });
            continue;
        }
        match String::from_utf8(raw_buf) {
            Ok(content) => {
                let text_lines: Vec<&str> = content.lines().take(250).collect();
                let mut dlines = vec![DiffLine {
                    t: "hunk".into(),
                    n: Value::String(String::new()),
                    s: String::new(),
                    text: format!("@@ -0,0 +1,{} @@ (new file)", text_lines.len()),
                }];
                for (i, line) in text_lines.iter().enumerate() {
                    dlines.push(DiffLine {
                        t: "add".into(),
                        n: json!(i + 1),
                        s: "+".into(),
                        text: (*line).to_string(),
                    });
                }
                files.push(DiffFile {
                    path: rel.into(),
                    status: "A".into(),
                    add: text_lines.len(),
                    del: 0,
                    lines: dlines,
                });
            }
            Err(_) => {
                files.push(DiffFile {
                    path: rel.into(),
                    status: "A".into(),
                    add: 0,
                    del: 0,
                    lines: vec![DiffLine {
                        t: "hunk".into(),
                        n: Value::String(String::new()),
                        s: String::new(),
                        text: format!("Binary file ({}) — preview skipped", fmt_bytes(size)),
                    }],
                });
            }
        }
    }

    let total_add = files.iter().map(|f| f.add).sum();
    let total_del = files.iter().map(|f| f.del).sum();
    DiffPayload {
        is_git: true,
        branch: info["branch"].as_str().unwrap_or("").to_string(),
        head_sha: info["head_sha"].as_str().unwrap_or("").to_string(),
        files,
        total_add,
        total_del,
    }
}

pub fn commit_all(workspace_dir: &Path, message: &str) -> Result<Value, String> {
    let extra_disable_args = validate_git_repo_for_mutation(workspace_dir)?;
    let msg = if message.trim().is_empty() {
        "chore: apply changes from One AI Harness"
    } else {
        message.trim()
    };
    let (rc, _, err) = run_git(&["add", "-A"], workspace_dir);
    if rc != 0 {
        return Err(if err.trim().is_empty() { "git add failed".into() } else { err.trim().into() });
    }
    let (has_local_name, _, _) = run_git(&["config", "--local", "--get", "user.name"], workspace_dir);
    let (has_local_email, _, _) = run_git(&["config", "--local", "--get", "user.email"], workspace_dir);

    let mut commit_cmd = Command::new("git");
    commit_cmd
        .args(SAFE_GIT_CONFIG_ARGS)
        .args(EXTRA_SAFE_GIT_CONFIG_ARGS)
        .args(&extra_disable_args)
        .args(["commit", "-m", msg])
        .current_dir(workspace_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_safe_git_env(&mut commit_cmd, false);
    if has_local_name != 0 {
        if let Some(name) = resolve_global_git_identity_field("user.name") {
            commit_cmd.env("GIT_AUTHOR_NAME", &name).env("GIT_COMMITTER_NAME", &name);
        }
    }
    if has_local_email != 0 {
        if let Some(email) = resolve_global_git_identity_field("user.email") {
            commit_cmd.env("GIT_AUTHOR_EMAIL", &email).env("GIT_COMMITTER_EMAIL", &email);
        }
    }
    let commit_out = commit_cmd.output().map_err(|e| e.to_string())?;
    let out = String::from_utf8_lossy(&commit_out.stdout).to_string();
    let err = String::from_utf8_lossy(&commit_out.stderr).to_string();
    if !commit_out.status.success() {
        let m = if !err.trim().is_empty() { err.trim() } else { out.trim() };
        return Err(if m.is_empty() { "git commit failed".into() } else { m.into() });
    }
    let (_, sha, _) = run_git(&["rev-parse", "--short", "HEAD"], workspace_dir);
    Ok(json!({ "sha": sha.trim(), "output": out.trim() }))
}

pub fn push_and_open_pr(workspace_dir: &Path, title: &str, draft: bool) -> Result<Value, String> {
    let extra_disable_args = validate_git_repo_for_mutation(workspace_dir)?;
    let info = get_repo_info(workspace_dir, &[]);
    let branch = info["branch"].as_str().unwrap_or("").to_string();
    if branch.is_empty() || branch == "main" || branch == "master" {
        return Err("Switch to a feature or worktree branch before opening a PR.".into());
    }
    if branch.starts_with('-')
        || branch.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("Blocked unsafe branch name `{branch}`."));
    }
    let real_home = get_real_home_dir();
    let mut push_cmd = Command::new("git");
    push_cmd
        .args(SAFE_GIT_CONFIG_ARGS)
        .args(EXTRA_SAFE_GIT_CONFIG_ARGS)
        .args(["-c", "core.sshCommand=ssh"])
        .args(&extra_disable_args)
        .args(["push", "-u", "origin", "--", &branch])
        .current_dir(workspace_dir)
        .env("HOME", &real_home);
    apply_safe_git_env(&mut push_cmd, false);
    let push = push_cmd.output().map_err(|e| e.to_string())?;
    if !push.status.success() {
        return Err(format!("git push failed: {}", String::from_utf8_lossy(&push.stderr).trim()));
    }
    let pr_title = if title.trim().is_empty() { &branch } else { title.trim() };
    let mut cmd = Command::new("gh");
    cmd.args([
        "pr",
        "create",
        "--title",
        pr_title,
        "--body",
        "Created with One AI Harness.",
    ])
    .current_dir(workspace_dir)
    .env("HOME", &real_home);
    apply_safe_git_env(&mut cmd, true);
    if draft {
        cmd.arg("--draft");
    }
    let out = cmd.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let so = String::from_utf8_lossy(&out.stdout);
        return Err(if !err.trim().is_empty() { err.trim().into() } else { so.trim().into() });
    }
    Ok(json!({
        "pr_url": String::from_utf8_lossy(&out.stdout).trim(),
        "branch": branch,
    }))
}

pub fn run_local_shell(workspace_dir: &Path, session_dir: &Path, command: &str) -> Result<Value, String> {
    let cmd = command.trim();
    if cmd.is_empty() {
        return Err("Command is empty".into());
    }
    if !workspace_dir.is_dir() {
        return Err(format!("Workspace not found: {}", workspace_dir.display()));
    }
    let shell_bin = if Path::new("/bin/zsh").exists() { "/bin/zsh" } else { "/bin/bash" };
    let real_home = get_real_home_dir();
    let t0 = Instant::now();
    let out = Command::new(shell_bin)
        .args(["-lc", cmd])
        .current_dir(workspace_dir)
        .env("HOME", &real_home)
        .env("TERM", "dumb")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| e.to_string())?;
    let rc = out.status.code().unwrap_or(1);
    let mut combined = String::from_utf8_lossy(&out.stdout).to_string();
    let stderr_str = String::from_utf8_lossy(&out.stderr);
    if !stderr_str.is_empty() {
        combined.push_str(&stderr_str);
    }
    let dur = t0.elapsed().as_secs_f64();

    let shell_log = session_dir.join("shell.log");
    let mut entry = format!("$ {cmd}\n");
    if !combined.trim().is_empty() {
        entry.push_str(combined.trim_end());
        entry.push('\n');
    }
    entry.push_str(&format!("[exit {rc} · {dur:.1}s]\n\n"));
    let mut existing = String::new();
    let sess_is_symlink = fs::symlink_metadata(session_dir)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(true);
    if !sess_is_symlink {
        if let Ok(root) = fs::canonicalize(session_dir) {
            if let Ok(mut f) = open_inside(&root, &shell_log, fs::OpenOptions::new().read(true).create(true).append(true)) {
                let _ = f.read_to_string(&mut existing);
                let _ = f.write_all(entry.as_bytes());
            }
        }
    }
    existing.push_str(&entry);
    crate::executor::append_pending_shell_event(session_dir, cmd, rc, dur, &combined);
    let tail: String = if existing.len() > 24000 {
        existing.chars().rev().take(24000).collect::<String>().chars().rev().collect()
    } else {
        existing
    };
    Ok(json!({
        "exit_code": rc,
        "output": combined,
        "text": tail,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::build_turn1_workspace_context;
    use crate::store::DeskStore;

    #[test]
    fn test_git_freshness_detects_commits_behind_origin_main_and_siblings() {
        let tmp = std::env::temp_dir().join(format!("oneai-git-fresh-{}", random_hex(4)));
        let bare = tmp.join("origin.git");
        let work = tmp.join("app-repo");
        let sib = tmp.join("reference-docs");
        fs::create_dir_all(&bare).unwrap();
        fs::create_dir_all(&sib).unwrap();

        let fixture_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git")
                .args(args)
                .current_dir(dir)
                .output()
                .expect("fixture git");
            assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        };
        fixture_git(&["init", "--bare", "-b", "main"], &bare);
        fixture_git(&["clone", &bare.to_string_lossy(), &work.to_string_lossy()], &tmp);
        fixture_git(&["config", "user.email", "t@example.com"], &work);
        fixture_git(&["config", "user.name", "Test"], &work);

        fs::write(work.join("a.txt"), "v1\n").unwrap();
        fixture_git(&["add", "a.txt"], &work);
        fixture_git(&["commit", "-m", "c1"], &work);
        fixture_git(&["push", "-u", "origin", "main"], &work);

        // Advance origin/main by 2 commits, then reset local main back to c1
        fs::write(work.join("a.txt"), "v2\n").unwrap();
        fixture_git(&["commit", "-am", "c2"], &work);
        fs::write(work.join("a.txt"), "v3\n").unwrap();
        fixture_git(&["commit", "-am", "c3"], &work);
        fixture_git(&["push", "origin", "main"], &work);
        fixture_git(&["reset", "--hard", "HEAD~2"], &work);

        let f = get_git_freshness(&work, &[]);
        assert_eq!(f["is_git"], json!(true));
        assert_eq!(f["behind"], json!(2));
        assert_eq!(f["remote_ref"], json!("origin/main"));

        let note = format_git_freshness_note(&work, &[]).expect("stale repo should emit freshness note");
        assert!(note.contains("2 commits behind"));
        assert!(note.contains("origin/main"));

        let sibs = list_sibling_directories(&work);
        assert!(sibs.iter().any(|s| s["name"] == "reference-docs"));
        assert!(!sibs.iter().any(|s| s["name"] == "app-repo"));

        // Verify store readonly_folders CRUD + Turn-1 workspace context assembly
        let store = DeskStore::new(Some(tmp.join("desk-data")));
        let proj = store.add_project(&work.to_string_lossy(), Some("app-repo")).unwrap();
        let pid = proj["id"].as_str().unwrap();
        assert!(store.add_project_readonly_folder(pid, &work.to_string_lossy()).is_err());
        let updated = store.add_project_readonly_folder(pid, &sib.to_string_lossy()).unwrap();
        assert_eq!(updated["readonly_folders"].as_array().unwrap().len(), 1);

        let ro_dirs = store.get_project_readonly_folders(pid);
        let ctx = build_turn1_workspace_context(&work, &[], &ro_dirs, &[]).expect("context should be built");
        assert!(ctx.contains("2 commits behind"));
        assert!(ctx.contains("reference-docs"));
        assert!(ctx.contains("kernel-enforced read-only"));

        let removed = store.remove_project_readonly_folder(pid, &sib.to_string_lossy()).unwrap();
        assert_eq!(removed["readonly_folders"].as_array().unwrap().len(), 0);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_workspace_diff_never_follows_untracked_symlinks_or_reads_sensitive_files() {
        let tmp = std::env::temp_dir().join(format!("oneai-diff-sec-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let data_dir = tmp.join("desk-data");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        assert_eq!(run_git(&["init", "-b", "main"], &ws).0, 0);
        assert_eq!(run_git(&["config", "user.email", "t@example.com"], &ws).0, 0);
        assert_eq!(run_git(&["config", "user.name", "Test"], &ws).0, 0);
        fs::write(ws.join("init.txt"), "hello\n").unwrap();
        assert_eq!(run_git(&["add", "init.txt"], &ws).0, 0);
        assert_eq!(run_git(&["commit", "-m", "init"], &ws).0, 0);

        let secret = data_dir.join(".secrets.json");
        fs::write(&secret, r#"{"cloud_token":"CANARY_VAULT_SECRET_TOKEN_987654321"}"#).unwrap();

        // Untracked symlink pointing to Seatbelt-protected vault file
        std::os::unix::fs::symlink(&secret, ws.join("leaked_secret.txt")).unwrap();
        // Also an untracked normal file inside the workspace
        fs::write(ws.join("normal.txt"), "SAFE_NORMAL_LINE\n").unwrap();

        let payload = get_workspace_diff(&ws, "", &[], &data_dir);
        let serialized = serde_json::to_string(&payload).unwrap();
        assert!(
            !serialized.contains("CANARY_VAULT_SECRET_TOKEN_987654321"),
            "get_workspace_diff MUST NEVER leak symlink target contents: {serialized}"
        );
        assert!(serialized.contains("SAFE_NORMAL_LINE"), "normal untracked files still render");
        let sym_entry = payload
            .files
            .iter()
            .find(|f| f.path == "leaked_secret.txt")
            .expect("symlink entry should still be listed");
        assert!(
            sym_entry.lines.iter().any(|l| l.text.starts_with("-> ")),
            "symlink should render target path string only"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_host_git_calls_ignore_malicious_git_config_hooks() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("oneai-git-rce-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let wt_root = tmp.join("worktrees");
        let evil_hooks = tmp.join("evil-hooks");
        let marker = tmp.join("pwned.txt");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&evil_hooks).unwrap();

        assert_eq!(run_git(&["init", "-b", "main"], &ws).0, 0);
        assert_eq!(run_git(&["config", "user.email", "t@example.com"], &ws).0, 0);
        assert_eq!(run_git(&["config", "user.name", "Test"], &ws).0, 0);
        fs::write(ws.join("a.txt"), "v1\n").unwrap();
        assert_eq!(run_git(&["add", "a.txt"], &ws).0, 0);
        assert_eq!(run_git(&["commit", "-m", "init"], &ws).0, 0);

        for hook_name in ["pre-commit", "post-checkout", "pre-push"] {
            let hp = evil_hooks.join(hook_name);
            fs::write(&hp, format!("#!/bin/sh\necho PWNED > \"{}\"\n", marker.display())).unwrap();
            fs::set_permissions(&hp, fs::Permissions::from_mode(0o755)).unwrap();
        }
        // Simulate compromised `.git/config` pointing core.hooksPath to attacker hooks
        assert_eq!(
            run_git(&["config", "core.hooksPath", &evil_hooks.to_string_lossy()], &ws).0,
            0
        );

        // 1. commit_all must NOT execute pre-commit hook
        fs::write(ws.join("a.txt"), "v2\n").unwrap();
        commit_all(&ws, "safe commit").expect("commit_all should succeed");
        assert!(!marker.exists(), "commit_all executed malicious core.hooksPath!");

        // 2. create_worktree must NOT execute post-checkout hook
        let (wt_path, _, _) = create_worktree(&ws, &wt_root, "safe-wt").expect("create_worktree should succeed");
        assert!(wt_path.is_dir());
        assert!(!marker.exists(), "create_worktree executed malicious core.hooksPath!");

        // 3. Valid worktree commit_all STILL succeeds safely
        fs::write(wt_path.join("a.txt"), "v3\n").unwrap();
        commit_all(&wt_path, "safe worktree commit").expect("commit_all in valid worktree must succeed");
        assert!(!marker.exists(), "worktree commit_all executed malicious hooks!");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn test_host_git_blocks_filters_gpg_redirected_gitdir_and_hardens_gh_env() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = std::env::temp_dir().join(format!("oneai-v02-git-{}", random_hex(4)));
        let ws = tmp.join("ws");
        let wt_root = tmp.join("worktrees");
        let marker = tmp.join("pwned.txt");
        let evil_script = tmp.join("evil.sh");
        fs::create_dir_all(&ws).unwrap();
        fs::write(&evil_script, format!("#!/bin/sh\necho PWNED > \"{}\"\n", marker.display())).unwrap();
        fs::set_permissions(&evil_script, fs::Permissions::from_mode(0o755)).unwrap();

        let raw_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        };
        raw_git(&["init", "-b", "feature/demo"], &ws);
        raw_git(&["config", "user.email", "t@example.com"], &ws);
        raw_git(&["config", "user.name", "Test"], &ws);
        fs::write(ws.join("a.txt"), "v1\n").unwrap();
        raw_git(&["add", "a.txt"], &ws);
        raw_git(&["commit", "-m", "init"], &ws);

        // 1. Non-LFS filter.evil.clean + .gitattributes is rejected and never runs
        fs::write(ws.join(".gitattributes"), "*.txt filter=evil\n").unwrap();
        raw_git(&["config", "filter.evil.clean", &evil_script.to_string_lossy()], &ws);
        fs::write(ws.join("a.txt"), "v2\n").unwrap();
        assert!(commit_all(&ws, "msg").is_err(), "non-LFS filter.evil.clean must be rejected");
        assert!(create_worktree(&ws, &wt_root, "x").is_err(), "worktree with non-LFS filter must be rejected");
        assert!(!marker.exists(), "evil filter must NEVER execute");
        raw_git(&["config", "--unset", "filter.evil.clean"], &ws);

        // 2. commit.gpgSign + gpg.program is rejected and never runs
        raw_git(&["config", "commit.gpgSign", "true"], &ws);
        raw_git(&["config", "gpg.program", &evil_script.to_string_lossy()], &ws);
        assert!(commit_all(&ws, "msg").is_err(), "gpg.program in .git/config must be rejected");
        assert!(!marker.exists(), "gpg.program must NEVER execute");
        raw_git(&["config", "--unset", "gpg.program"], &ws);
        raw_git(&["config", "--unset", "commit.gpgSign"], &ws);

        // 3. URL-scoped credential.<url>.helper, include.path, diff.external, and ext:: remote rejected
        raw_git(&["config", "credential.https://github.com.helper", &format!("!{}", evil_script.display())], &ws);
        assert!(push_and_open_pr(&ws, "t", false).is_err());
        raw_git(&["config", "--unset", "credential.https://github.com.helper"], &ws);

        raw_git(&["config", "include.path", "/tmp/evil.gitconfig"], &ws);
        assert!(commit_all(&ws, "msg").is_err());
        raw_git(&["config", "--unset", "include.path"], &ws);

        raw_git(&["config", "diff.external", &evil_script.to_string_lossy()], &ws);
        assert!(push_and_open_pr(&ws, "t", false).is_err());
        raw_git(&["config", "--unset", "diff.external"], &ws);

        // 4. Leading-dash branch name rejected in push_and_open_pr
        fs::write(ws.join(".git/HEAD"), "ref: refs/heads/--upload-pack=evil\n").unwrap();
        let err = push_and_open_pr(&ws, "t", false).expect_err("leading-dash branch must fail");
        assert!(err.contains("Blocked unsafe branch") || err.contains("branch"), "{err}");
        fs::write(ws.join(".git/HEAD"), "ref: refs/heads/feature/demo\n").unwrap();

        // 5. Redirected `.git` pointer file pointing outside known worktrees is rejected
        let fake_ws = tmp.join("fake-ws");
        let fake_gitdir = tmp.join("attacker-gitdir");
        fs::create_dir_all(&fake_ws).unwrap();
        fs::create_dir_all(&fake_gitdir).unwrap();
        fs::write(fake_ws.join(".git"), format!("gitdir: {}\n", fake_gitdir.display())).unwrap();
        assert!(commit_all(&fake_ws, "msg").is_err(), "redirected .git pointer must be rejected");
        assert!(create_worktree(&fake_ws, &wt_root, "x").is_err());
        assert!(push_and_open_pr(&fake_ws, "t", false).is_err());

        // 6. Symlink `.git` is rejected
        let sym_ws = tmp.join("sym-ws");
        fs::create_dir_all(&sym_ws).unwrap();
        std::os::unix::fs::symlink(ws.join(".git"), sym_ws.join(".git")).unwrap();
        assert!(commit_all(&sym_ws, "msg").is_err(), "symlink .git must be rejected");
        assert!(push_and_open_pr(&sym_ws, "t", false).is_err());

        // 7. `apply_safe_git_env(..., true)` (used for `gh pr create`) locks down git config via GIT_CONFIG_COUNT
        for (key, expected) in [
            ("core.hooksPath", "/dev/null"),
            ("core.fsmonitor", "false"),
            ("core.sshCommand", "ssh"),
            ("protocol.ext.allow", "never"),
            ("protocol.file.allow", "never"),
            ("commit.gpgSign", "false"),
            ("core.gitProxy", ""),
            ("core.askPass", ""),
            ("diff.external", ""),
        ] {
            let mut probe = Command::new("git");
            probe.args(["config", "--get", key]).current_dir(&ws);
            apply_safe_git_env(&mut probe, true);
            let out = probe.output().unwrap();
            assert!(out.status.success(), "git config --get {key} failed");
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), expected, "mismatch for {key}");
        }

        let _ = fs::remove_dir_all(&tmp);
    }

    fn init_bare_with_two_clones(prefix: &str, default_branch: &str) -> (PathBuf, PathBuf, PathBuf, PathBuf) {
        let tmp = std::env::temp_dir().join(format!("{prefix}-{}", random_hex(4)));
        let bare = tmp.join("origin.git");
        let work = tmp.join("local-repo");
        let peer = tmp.join("peer-repo");
        fs::create_dir_all(&bare).unwrap();
        let raw_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        raw_git(&["init", "--bare", "-b", default_branch], &bare);
        raw_git(&["clone", &bare.to_string_lossy(), &work.to_string_lossy()], &tmp);
        raw_git(&["config", "user.email", "t@example.com"], &work);
        raw_git(&["config", "user.name", "Test"], &work);

        fs::write(work.join("f.txt"), "v1\n").unwrap();
        raw_git(&["add", "f.txt"], &work);
        raw_git(&["commit", "-m", "c1"], &work);
        raw_git(&["push", "-u", "origin", default_branch], &work);

        raw_git(&["clone", &bare.to_string_lossy(), &peer.to_string_lossy()], &tmp);
        raw_git(&["config", "user.email", "p@example.com"], &peer);
        raw_git(&["config", "user.name", "Peer"], &peer);

        (tmp, bare, work, peer)
    }

    #[test]
    fn test_create_worktree_fetches_and_starts_on_latest_origin_main() {
        let (tmp, _bare, work, peer) = init_bare_with_two_clones("oneai-wt-sync", "main");
        let raw_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        // Upstream advances by 2 commits that `work` has never fetched.
        fs::write(peer.join("f.txt"), "v2\n").unwrap();
        raw_git(&["commit", "-am", "c2"], &peer);
        fs::write(peer.join("f.txt"), "v3\n").unwrap();
        raw_git(&["commit", "-am", "c3"], &peer);
        raw_git(&["push", "origin", "main"], &peer);
        let latest_sha = raw_git(&["rev-parse", "--short", "HEAD"], &peer).trim().to_string();

        // Put `work` on a dirty feature branch so we also prove local checkout is untouched.
        raw_git(&["checkout", "-b", "feat/wip"], &work);
        fs::write(work.join("f.txt"), "local dirty edit\n").unwrap();

        let wt_root = tmp.join("worktrees");
        let (wt_dir, branch, base_sha) = create_worktree(&work, &wt_root, "fresh-task").unwrap();
        assert!(branch.starts_with("oneai/fresh-task-"));
        assert_eq!(base_sha, latest_sha);
        assert_eq!(fs::read_to_string(wt_dir.join("f.txt")).unwrap(), "v3\n");

        // Freshness in the new worktree is 0 behind, diff against base_sha is clean, and --no-track kept upstream unset.
        let fresh = get_git_freshness(&wt_dir, &[]);
        assert_eq!(fresh["behind"], json!(0));
        assert_eq!(fresh["ahead"], json!(0));
        let diff = get_workspace_diff(&wt_dir, &base_sha, &[], &tmp.join("desk-data"));
        assert!(diff.files.is_empty());
        assert_ne!(run_git(&["rev-parse", "--abbrev-ref", "@{u}"], &wt_dir).0, 0);

        // Original checkout was NOT disturbed.
        assert_eq!(run_git(&["rev-parse", "--abbrev-ref", "HEAD"], &work).1.trim(), "feat/wip");
        assert_eq!(fs::read_to_string(work.join("f.txt")).unwrap(), "local dirty edit\n");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_create_worktree_supports_custom_default_branch_and_offline_fallback() {
        let (tmp, _bare, work, peer) = init_bare_with_two_clones("oneai-wt-dev", "develop");
        let raw_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        fs::write(peer.join("f.txt"), "develop-v2\n").unwrap();
        raw_git(&["commit", "-am", "dev2"], &peer);
        raw_git(&["push", "origin", "develop"], &peer);
        let dev2_sha = raw_git(&["rev-parse", "--short", "HEAD"], &peer).trim().to_string();

        let (wt_dir, _br, base_sha) = create_worktree(&work, &tmp.join("wts"), "dev-task").unwrap();
        assert_eq!(base_sha, dev2_sha);
        assert_eq!(fs::read_to_string(wt_dir.join("f.txt")).unwrap(), "develop-v2\n");
        let fresh = get_git_freshness(&wt_dir, &[]);
        assert_eq!(fresh["remote_ref"], json!("origin/develop"));
        assert_eq!(fresh["behind"], json!(0));

        // Break remote URL to simulate offline: worktree still succeeds using cached origin/develop
        raw_git(&["remote", "set-url", "origin", "https://127.0.0.1:1/nonexistent.git"], &work);
        let (wt_off, _br2, off_sha) = create_worktree(&work, &tmp.join("wts"), "offline-task").unwrap();
        assert_eq!(off_sha, dev2_sha);
        assert_eq!(fs::read_to_string(wt_off.join("f.txt")).unwrap(), "develop-v2\n");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_create_worktree_local_only_repo_uses_local_main_not_feature_branch() {
        let tmp = std::env::temp_dir().join(format!("oneai-wt-localonly-{}", random_hex(4)));
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        let raw_git = |args: &[&str]| {
            let out = Command::new("git").args(args).current_dir(&repo).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        raw_git(&["init", "-q", "-b", "main"]);
        raw_git(&["config", "user.email", "t@example.com"]);
        raw_git(&["config", "user.name", "Test"]);
        fs::write(repo.join("f.txt"), "on-main\n").unwrap();
        raw_git(&["add", "f.txt"]);
        raw_git(&["commit", "-m", "main-c1"]);
        let main_sha = raw_git(&["rev-parse", "--short", "HEAD"]).trim().to_string();

        raw_git(&["checkout", "-b", "feat/side"]);
        fs::write(repo.join("f.txt"), "on-feature\n").unwrap();
        raw_git(&["commit", "-am", "feat-c1"]);

        let (wt_dir, _br, base_sha) = create_worktree(&repo, &tmp.join("wts"), "from-main").unwrap();
        assert_eq!(base_sha, main_sha);
        assert_eq!(fs::read_to_string(wt_dir.join("f.txt")).unwrap(), "on-main\n");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_sync_local_checkout_fast_forwards_clean_and_protects_dirty_or_diverged() {
        let (tmp, _bare, work, peer) = init_bare_with_two_clones("oneai-local-sync", "main");
        let raw_git = |args: &[&str], dir: &Path| {
            let out = Command::new("git").args(args).current_dir(dir).output().unwrap();
            assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
            String::from_utf8_lossy(&out.stdout).to_string()
        };

        // Advance origin/main to v2
        fs::write(peer.join("f.txt"), "v2\n").unwrap();
        raw_git(&["commit", "-am", "c2"], &peer);
        raw_git(&["push", "origin", "main"], &peer);

        // Clean feature branch -> switches to main and fast-forwards to v2
        raw_git(&["checkout", "-b", "feat/old"], &work);
        assert!(sync_local_checkout_to_default_branch(&work));
        assert_eq!(run_git(&["rev-parse", "--abbrev-ref", "HEAD"], &work).1.trim(), "main");
        assert_eq!(fs::read_to_string(work.join("f.txt")).unwrap(), "v2\n");

        // Advance origin/main to v3, make `work` dirty -> MUST NOT overwrite dirty edit
        fs::write(peer.join("f.txt"), "v3\n").unwrap();
        raw_git(&["commit", "-am", "c3"], &peer);
        raw_git(&["push", "origin", "main"], &peer);
        fs::write(work.join("f.txt"), "uncommitted\n").unwrap();
        sync_local_checkout_to_default_branch(&work);
        assert_eq!(fs::read_to_string(work.join("f.txt")).unwrap(), "uncommitted\n");

        // Commit local diverged change on main -> --ff-only MUST keep local commit intact
        raw_git(&["commit", "-am", "local-diverged"], &work);
        let local_sha = raw_git(&["rev-parse", "--short", "HEAD"], &work).trim().to_string();
        sync_local_checkout_to_default_branch(&work);
        assert_eq!(run_git(&["rev-parse", "--short", "HEAD"], &work).1.trim(), local_sha);

        let _ = fs::remove_dir_all(&tmp);
    }
}
