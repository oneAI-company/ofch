//! Zero-config local stack diagnostics with 5ms git-change gating.
//!
//! - On pure read/search turns (`ls`, `rg`, `git log`): skips diagnostics in ~5ms (0ms compiler cost).
//! - On source edits (`.ts`, `.tsx`, `.rs`, `.go`, `.py`): runs the workspace's native checker
//!   (`tsc --noEmit`, `cargo check`, `go vet`, `ruff`).
//! - Returns `None` when clean (0 extra tokens!) or compact failing lines when broken.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

pub struct DiagTool {
    pub stack: &'static str,
    pub cmd: &'static str,
    pub args: &'static [&'static str],
    pub exts: &'static [&'static str],
}

pub fn detect_diag_tools(cwd: &Path) -> Vec<DiagTool> {
    let mut tools = Vec::new();
    if cwd.join("tsconfig.json").is_file() {
        tools.push(DiagTool {
            stack: "TypeScript",
            cmd: "npx",
            args: &["--no-install", "tsc", "--noEmit", "--pretty", "false"],
            exts: &[".ts", ".tsx"],
        });
    }
    if cwd.join("Cargo.toml").is_file() {
        tools.push(DiagTool {
            stack: "Rust",
            cmd: "cargo",
            args: &["check", "--message-format=short", "--quiet"],
            exts: &[".rs", "Cargo.toml"],
        });
    }
    if cwd.join("go.mod").is_file() {
        tools.push(DiagTool {
            stack: "Go",
            cmd: "go",
            args: &["vet", "./..."],
            exts: &[".go"],
        });
    }
    if cwd.join("pyproject.toml").is_file()
        || cwd.join("requirements.txt").is_file()
        || cwd.join("setup.py").is_file()
    {
        if resolve_tool_bin("ruff").is_some() {
            tools.push(DiagTool {
                stack: "Python (ruff)",
                cmd: "ruff",
                args: &["check", "--output-format=concise", "."],
                exts: &[".py"],
            });
        } else if resolve_tool_bin("pyright").is_some() {
            tools.push(DiagTool {
                stack: "Python (pyright)",
                cmd: "pyright",
                args: &["--outputjson"],
                exts: &[".py"],
            });
        }
    }
    if cwd.join("Package.swift").is_file() && resolve_tool_bin("swift").is_some() {
        tools.push(DiagTool {
            stack: "Swift",
            cmd: "swift",
            args: &["build"],
            exts: &[".swift"],
        });
    }
    if cwd.join("pubspec.yaml").is_file() && resolve_tool_bin("dart").is_some() {
        tools.push(DiagTool {
            stack: "Dart / Flutter",
            cmd: "dart",
            args: &["analyze"],
            exts: &[".dart"],
        });
    }
    if cwd.join("build.zig").is_file() && resolve_tool_bin("zig").is_some() {
        tools.push(DiagTool {
            stack: "Zig",
            cmd: "zig",
            args: &["build"],
            exts: &[".zig"],
        });
    }
    if cwd.join("mix.exs").is_file() && resolve_tool_bin("mix").is_some() {
        tools.push(DiagTool {
            stack: "Elixir",
            cmd: "mix",
            args: &["compile"],
            exts: &[".ex", ".exs"],
        });
    }
    if cwd.join("Gemfile").is_file() && resolve_tool_bin("rubocop").is_some() {
        tools.push(DiagTool {
            stack: "Ruby (rubocop)",
            cmd: "rubocop",
            args: &["--format", "simple"],
            exts: &[".rb"],
        });
    }
    if cwd.join("composer.json").is_file() && resolve_tool_bin("phpstan").is_some() {
        tools.push(DiagTool {
            stack: "PHP (phpstan)",
            cmd: "phpstan",
            args: &["analyse", "--no-progress", "--error-format=raw"],
            exts: &[".php"],
        });
    }
    if cwd.join(".terraform").is_dir() && resolve_tool_bin("terraform").is_some() {
        tools.push(DiagTool {
            stack: "Terraform",
            cmd: "terraform",
            args: &["validate", "-no-color"],
            exts: &[".tf"],
        });
    }
    tools
}

pub fn resolve_tool_bin(name: &str) -> Option<PathBuf> {
    if Command::new("which").arg(name).output().map(|o| o.status.success()).unwrap_or(false) {
        return Some(PathBuf::from(name));
    }
    let home = std::env::var("HOME").unwrap_or_default();
    for cand in [
        format!("{home}/.cargo/bin/{name}"),
        format!("{home}/.local/bin/{name}"),
        format!("/opt/homebrew/bin/{name}"),
        format!("/usr/local/bin/{name}"),
    ] {
        let p = PathBuf::from(&cand);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

/// Checks run code from the project (`build.rs`, `mix.exs`), so they start behind the same sandbox as the agent's
/// own commands. `wrap` holds the words to put in front, and is empty when there is no sandbox.
fn tool_command(tool: &DiagTool, bin: &Path, cwd: &Path, wrap: &[String]) -> Command {
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            // npm stops when it cannot read ~/.npmrc, and the check does not need it
            c.args(rest).arg(bin).env("NPM_CONFIG_USERCONFIG", "/dev/null");
            c
        }
        None => Command::new(bin),
    };
    cmd.args(tool.args).current_dir(cwd);
    if tool.cmd == "swift" && !wrap.is_empty() {
        // Swift would start a sandbox of its own, and macOS cannot nest them
        cmd.arg("--disable-sandbox");
    }
    cmd
}

/// A git call of our own. Git follows the project's config, so it gets the same sandbox as the agent's own commands.
/// `wrap` holds the words to put in front, and is empty when there is no sandbox.
pub fn git_command(cwd: &Path, wrap: &[String]) -> Command {
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest).arg("git");
            c
        }
        None => Command::new("git"),
    };
    cmd.args(["-c", "core.fsmonitor=false"]).current_dir(cwd);
    cmd
}

/// Snapshot of modified/untracked file paths + mtimes via fast `git status --porcelain` (~5ms).
pub fn snapshot_dirty_files(cwd: &Path, wrap: &[String]) -> BTreeSet<String> {
    let Ok(out) = git_command(cwd, wrap).args(["status", "--porcelain"]).output() else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    let mut set = BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if line.len() < 4 {
            continue;
        }
        let rel = line[3..].trim();
        let mtime = std::fs::metadata(cwd.join(rel))
            .and_then(|m| m.modified())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e)))
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        set.insert(format!("{rel}|{mtime}"));
    }
    set
}

fn changed_paths(before: &BTreeSet<String>, after: &BTreeSet<String>) -> Vec<String> {
    after
        .difference(before)
        .map(|entry| entry.split('|').next().unwrap_or("").to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

/// Run all detected local diagnostics explicitly (used by `ofch check` / `/check`).
pub fn run_local_diagnostics(cwd: &Path) -> (Vec<(&'static str, bool, String)>, Option<String>) {
    let tools = detect_diag_tools(cwd);
    let mut results = Vec::new();
    let mut errors = Vec::new();
    for t in tools {
        let Some(bin) = resolve_tool_bin(t.cmd) else {
            results.push((t.stack, false, format!("`{}` not found on PATH", t.cmd)));
            continue;
        };
        let Ok(out) = tool_command(&t, &bin, cwd, &[]).output() else {
            continue;
        };
        let ok = out.status.success();
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<&str> = combined.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        let snippet = lines.iter().take(12).copied().collect::<Vec<_>>().join("\n");
        if !ok && !snippet.is_empty() {
            errors.push(format!("[{} diagnostics]\n{snippet}", t.stack));
        }
        results.push((t.stack, ok, snippet));
    }
    let err_blob = if errors.is_empty() { None } else { Some(errors.join("\n\n")) };
    (results, err_blob)
}

/// Smart post-edit diagnostics: runs ONLY for stacks whose source files changed between
/// `before` and `after` snapshots. Silently skips missing tools; returns `None` when clean (0 tokens!).
pub fn maybe_run_post_edit_diagnostics(
    cwd: &Path,
    before: &BTreeSet<String>,
    after: &BTreeSet<String>,
    wrap: &[String],
) -> Option<String> {
    let changed = changed_paths(before, after);
    if changed.is_empty() {
        return None;
    }
    let tools = detect_diag_tools(cwd);
    let mut errors = Vec::new();
    for t in tools {
        let relevant = changed.iter().any(|p| t.exts.iter().any(|ext| p.ends_with(ext)));
        if !relevant {
            continue;
        }
        let Some(bin) = resolve_tool_bin(t.cmd) else {
            continue;
        };
        let Ok(out) = tool_command(&t, &bin, cwd, wrap).output() else {
            continue;
        };
        if !out.status.success() {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = combined.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
            let snippet = lines.iter().take(12).copied().collect::<Vec<_>>().join("\n");
            if !snippet.is_empty() {
                errors.push(format!("[{} auto-check]\n{snippet}", t.stack));
            }
        }
    }
    if errors.is_empty() { None } else { Some(errors.join("\n\n")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_changed_paths_detects_new_or_modified() {
        let mut before = BTreeSet::new();
        before.insert("src/a.rs|100".to_string());
        let mut after = BTreeSet::new();
        after.insert("src/a.rs|200".to_string());
        after.insert("README.md|300".to_string());
        let diff = changed_paths(&before, &after);
        assert!(diff.contains(&"src/a.rs".to_string()));
        assert!(diff.contains(&"README.md".to_string()));
    }

    #[test]
    fn our_git_calls_ignore_programs_in_the_project_config() {
        let dir = std::env::temp_dir().join(format!("ofch-diag-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&dir).output().unwrap().status.success());
        git(&["init", "-q"]);
        let marker = dir.join("started");
        git(&["config", "core.fsmonitor", &format!("touch '{}'; false", marker.display())]);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let seen = snapshot_dirty_files(&dir, &[]);
        assert!(seen.iter().any(|e| e.starts_with("a.txt|")), "{seen:?}");
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn our_git_calls_start_behind_the_sandbox() {
        let wrap = ["sandbox-exec".to_string(), "-p".to_string(), "profile".to_string()];
        let cmd = git_command(Path::new("/"), &wrap);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(cmd.get_program(), "sandbox-exec");
        assert_eq!(args[..3], ["-p", "profile", "git"]);
    }

    #[test]
    fn test_detect_diag_tools_finds_rust_here() {
        let tools = detect_diag_tools(Path::new(env!("CARGO_MANIFEST_DIR")));
        assert!(tools.iter().any(|t| t.stack == "Rust"));
    }
}
