//! Git repository, isolated worktree, binary-safe diff, and local shell helpers.

use crate::models::{DiffFile, DiffLine, DiffPayload};
use crate::store::{get_real_home_dir, open_inside, random_hex};
use ofch_core::diag::git_command;
use regex::Regex;
use serde_json::{json, Value};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Security overrides applied to every host `git` invocation so a compromised `.git/config`
/// inside an untrusted or agent-writable workspace cannot execute arbitrary host commands.
const SAFE_GIT_CONFIG_ARGS: &[&str] = &[
    "-c", "core.hooksPath=/dev/null",
    "-c", "core.fsmonitor=false",
    "-c", "core.sshCommand=ssh",
    "-c", "credential.helper=",
    "-c", "filter.lfs.smudge=",
    "-c", "filter.lfs.clean=",
];

/// `wrap` holds the words that start the sandbox. It is empty for what the user asked for with a click.
fn run_git_with_timeout(args: &[&str], cwd: &Path, wrap: &[String], timeout: Duration) -> (i32, String, String) {
    let mut child = match git_command(cwd, wrap)
        .args(SAFE_GIT_CONFIG_ARGS)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => return (1, String::new(), e.to_string()),
    };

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

    // Find upstream tracking ref first; fallback to origin/main or origin/master (important for detached/worktree branches)
    let mut remote_ref = String::new();
    let (u_rc, u_out, _) = git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]);
    if u_rc == 0 && !u_out.trim().is_empty() {
        remote_ref = u_out.trim().to_string();
    } else {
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

pub fn create_worktree(repo_dir: &Path, worktrees_root: &Path, slug_hint: &str) -> Result<(PathBuf, String), String> {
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
    let wt_str = wt_dir.to_string_lossy().to_string();
    // Checking out a large repository takes far longer than the default git timeout
    let (rc, _, err) =
        run_git_with_timeout(&["worktree", "add", "-b", &branch, &wt_str, "HEAD"], repo_dir, &[], Duration::from_secs(180));
    if rc != 0 {
        // Clear the half-created checkout and branch; both names are unique to this call
        let _ = run_git(&["worktree", "remove", "--force", "--force", &wt_str], repo_dir);
        let _ = fs::remove_dir_all(&wt_dir);
        let _ = run_git(&["worktree", "prune"], repo_dir);
        let _ = run_git(&["branch", "-D", &branch], repo_dir);
        return Err(format!("git worktree add failed: {}", err.trim()));
    }
    let resolved = fs::canonicalize(&wt_dir).unwrap_or(wt_dir);
    Ok((resolved, branch))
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
    let (rc, mut diff_out, _) = git(&["diff", "--no-color", target]);
    if rc != 0 {
        let (_, fallback_out, _) = git(&["diff", "--no-color"]);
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
    let msg = if message.trim().is_empty() {
        "chore: apply changes from One AI Harness"
    } else {
        message.trim()
    };
    let (rc, _, err) = run_git(&["add", "-A"], workspace_dir);
    if rc != 0 {
        return Err(if err.trim().is_empty() { "git add failed".into() } else { err.trim().into() });
    }
    let (rc, out, err) = run_git(&["commit", "-m", msg], workspace_dir);
    if rc != 0 {
        let m = if !err.trim().is_empty() { err.trim() } else { out.trim() };
        return Err(if m.is_empty() { "git commit failed".into() } else { m.into() });
    }
    let (_, sha, _) = run_git(&["rev-parse", "--short", "HEAD"], workspace_dir);
    Ok(json!({ "sha": sha.trim(), "output": out.trim() }))
}

pub fn push_and_open_pr(workspace_dir: &Path, title: &str, draft: bool) -> Result<Value, String> {
    let info = get_repo_info(workspace_dir, &[]);
    let branch = info["branch"].as_str().unwrap_or("").to_string();
    if branch.is_empty() || branch == "main" || branch == "master" {
        return Err("Switch to a feature or worktree branch before opening a PR.".into());
    }
    let real_home = get_real_home_dir();
    let push = Command::new("git")
        .args(SAFE_GIT_CONFIG_ARGS)
        .args(["push", "-u", "origin", &branch])
        .current_dir(workspace_dir)
        .env("HOME", &real_home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| e.to_string())?;
    if !push.status.success() {
        return Err(format!("git push failed: {}", String::from_utf8_lossy(&push.stderr).trim()));
    }
    let pr_title = if title.trim().is_empty() { &branch } else { title.trim() };
    let mut cmd = Command::new("gh");
    cmd.args(["pr", "create", "--title", pr_title, "--body", "Created with One AI Harness."])
        .current_dir(workspace_dir)
        .env("HOME", &real_home);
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
    let root = fs::canonicalize(session_dir).unwrap_or_else(|_| session_dir.to_path_buf());
    if let Ok(mut f) = open_inside(&root, &shell_log, fs::OpenOptions::new().read(true).create(true).append(true)) {
        let _ = f.read_to_string(&mut existing);
        let _ = f.write_all(entry.as_bytes());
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

        assert_eq!(run_git(&["init", "--bare", "-b", "main"], &bare).0, 0);
        assert_eq!(run_git(&["clone", &bare.to_string_lossy(), &work.to_string_lossy()], &tmp).0, 0);
        assert_eq!(run_git(&["config", "user.email", "t@example.com"], &work).0, 0);
        assert_eq!(run_git(&["config", "user.name", "Test"], &work).0, 0);

        fs::write(work.join("a.txt"), "v1\n").unwrap();
        assert_eq!(run_git(&["add", "a.txt"], &work).0, 0);
        assert_eq!(run_git(&["commit", "-m", "c1"], &work).0, 0);
        assert_eq!(run_git(&["push", "-u", "origin", "main"], &work).0, 0);

        // Advance origin/main by 2 commits, then reset local main back to c1
        fs::write(work.join("a.txt"), "v2\n").unwrap();
        assert_eq!(run_git(&["commit", "-am", "c2"], &work).0, 0);
        fs::write(work.join("a.txt"), "v3\n").unwrap();
        assert_eq!(run_git(&["commit", "-am", "c3"], &work).0, 0);
        assert_eq!(run_git(&["push", "origin", "main"], &work).0, 0);
        assert_eq!(run_git(&["reset", "--hard", "HEAD~2"], &work).0, 0);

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
        let (wt_path, _) = create_worktree(&ws, &wt_root, "safe-wt").expect("create_worktree should succeed");
        assert!(wt_path.is_dir());
        assert!(!marker.exists(), "create_worktree executed malicious core.hooksPath!");

        let _ = fs::remove_dir_all(&tmp);
    }
}
