//! Zero-config local stack diagnostics with 5ms git-change gating.
//!
//! - On pure read/search turns (`ls`, `rg`, `git log`): skips diagnostics in ~5ms (0ms compiler cost).
//! - On source edits (`.ts`, `.tsx`, `.rs`, `.go`, `.py`): runs the workspace's native checker
//!   (`tsc --noEmit`, `cargo check`, `go vet`, `ruff`).
//! - Returns `None` when clean (0 extra tokens!) or compact failing lines when broken.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Hardened `git -c ...` configuration overrides neutralizing workspace `.git/config`
/// code-execution vectors (fsmonitor, hooks, sshCommand, external diff, pager, ext/file
/// protocols, GPG signing, proxy, askPass, attributes, credential helpers, and LFS filters).
/// Shared by `ofch_core::diag::git_command`, CLI, and Desktop `git_ops`.
pub const SAFE_GIT_CONFIG_ARGS: &[&str] = &[
    "-c", "core.fsmonitor=false",
    "-c", "core.hooksPath=/dev/null",
    "-c", "core.sshCommand=/bin/false",
    "-c", "diff.external=",
    "-c", "core.pager=cat",
    "-c", "protocol.ext.allow=never",
    "-c", "protocol.file.allow=never",
    "-c", "commit.gpgSign=false",
    "-c", "core.gitProxy=",
    "-c", "core.askPass=",
    "-c", "core.attributesFile=/dev/null",
    "-c", "credential.helper=",
    "-c", "filter.lfs.smudge=",
    "-c", "filter.lfs.clean=",
];

pub struct DiagTool {
    pub stack: &'static str,
    pub cmd: String,
    pub args: &'static [&'static str],
    pub exts: &'static [&'static str],
}

const PY_COMPILE_SCRIPT: &str = r#"import os, py_compile, sys, tempfile
skip = {'.git', '.venv', 'venv', 'node_modules', '__pycache__', '.tox', '.mypy_cache', '.pytest_cache', 'dist', 'build', 'target'}
bad = 0
with tempfile.TemporaryDirectory() as td:
    for root, dirs, files in os.walk('.'):
        dirs[:] = [d for d in dirs if d not in skip]
        for f in sorted(files):
            if f.endswith('.py'):
                p = os.path.join(root, f)
                try:
                    py_compile.compile(p, cfile=os.path.join(td, 'out.pyc'), doraise=True)
                except py_compile.PyCompileError as e:
                    print(e.msg, file=sys.stderr)
                    bad += 1
sys.exit(1 if bad else 0)
"#;

fn find_local_node_bin(cwd: &Path, name: &str) -> Option<PathBuf> {
    for dir in cwd.ancestors() {
        let cand = dir.join("node_modules").join(".bin").join(name);
        if cand.is_file() {
            return Some(cand);
        }
        if dir.join(".git").exists() {
            break;
        }
    }
    None
}

fn select_python_tool(has_ruff: bool, has_pyright: bool, has_python3: bool) -> Option<DiagTool> {
    if has_ruff {
        Some(DiagTool {
            stack: "Python (ruff)",
            cmd: "ruff".into(),
            args: &["check", "--output-format=concise", "."],
            exts: &[".py"],
        })
    } else if has_pyright {
        Some(DiagTool {
            stack: "Python (pyright)",
            cmd: "pyright".into(),
            args: &["--outputjson"],
            exts: &[".py"],
        })
    } else if has_python3 {
        Some(DiagTool {
            stack: "Python (py_compile)",
            cmd: "python3".into(),
            args: &["-c", PY_COMPILE_SCRIPT],
            exts: &[".py"],
        })
    } else {
        None
    }
}

pub fn detect_diag_tools(cwd: &Path) -> Vec<DiagTool> {
    let mut tools = Vec::new();
    if cwd.join("tsconfig.json").is_file() {
        if let Some(local_tsc) = find_local_node_bin(cwd, "tsc") {
            tools.push(DiagTool {
                stack: "TypeScript",
                cmd: local_tsc.to_string_lossy().into_owned(),
                args: &["--noEmit", "--pretty", "false"],
                exts: &[".ts", ".tsx"],
            });
        }
    }
    if cwd.join("Cargo.toml").is_file() {
        tools.push(DiagTool {
            stack: "Rust",
            cmd: "cargo".into(),
            args: &["check", "--message-format=short", "--quiet"],
            exts: &[".rs", "Cargo.toml"],
        });
    }
    if cwd.join("go.mod").is_file() {
        tools.push(DiagTool {
            stack: "Go",
            cmd: "go".into(),
            args: &["vet", "./..."],
            exts: &[".go"],
        });
    }
    if cwd.join("pyproject.toml").is_file()
        || cwd.join("requirements.txt").is_file()
        || cwd.join("setup.py").is_file()
    {
        if let Some(py_tool) = select_python_tool(
            resolve_tool_bin("ruff").is_some(),
            resolve_tool_bin("pyright").is_some(),
            resolve_tool_bin("python3").is_some(),
        ) {
            tools.push(py_tool);
        }
    }
    if cwd.join("Package.swift").is_file() && resolve_tool_bin("swift").is_some() {
        tools.push(DiagTool {
            stack: "Swift",
            cmd: "swift".into(),
            args: &["build"],
            exts: &[".swift"],
        });
    }
    if cwd.join("pubspec.yaml").is_file() && resolve_tool_bin("dart").is_some() {
        tools.push(DiagTool {
            stack: "Dart / Flutter",
            cmd: "dart".into(),
            args: &["analyze"],
            exts: &[".dart"],
        });
    }
    if cwd.join("build.zig").is_file() && resolve_tool_bin("zig").is_some() {
        tools.push(DiagTool {
            stack: "Zig",
            cmd: "zig".into(),
            args: &["build"],
            exts: &[".zig"],
        });
    }
    if cwd.join("mix.exs").is_file() && resolve_tool_bin("mix").is_some() {
        tools.push(DiagTool {
            stack: "Elixir",
            cmd: "mix".into(),
            args: &["compile"],
            exts: &[".ex", ".exs"],
        });
    }
    if cwd.join("Gemfile").is_file() && resolve_tool_bin("rubocop").is_some() {
        tools.push(DiagTool {
            stack: "Ruby (rubocop)",
            cmd: "rubocop".into(),
            args: &["--format", "simple"],
            exts: &[".rb"],
        });
    }
    if cwd.join("composer.json").is_file() && resolve_tool_bin("phpstan").is_some() {
        tools.push(DiagTool {
            stack: "PHP (phpstan)",
            cmd: "phpstan".into(),
            args: &["analyse", "--no-progress", "--error-format=raw"],
            exts: &[".php"],
        });
    }
    if cwd.join(".terraform").is_dir() && resolve_tool_bin("terraform").is_some() {
        tools.push(DiagTool {
            stack: "Terraform",
            cmd: "terraform".into(),
            args: &["validate", "-no-color"],
            exts: &[".tf"],
        });
    }
    tools
}

pub fn resolve_tool_bin(name: &str) -> Option<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 && direct.is_file() {
        return Some(direct.to_path_buf());
    }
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
/// own commands and with a scrubbed environment. `wrap` holds the words to put in front, and is empty when there is no sandbox.
fn tool_command(tool: &DiagTool, bin: &Path, cwd: &Path, wrap: &[String], isolated_home: Option<&Path>) -> Command {
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest).arg(bin);
            c
        }
        None => Command::new(bin),
    };
    crate::sandbox::apply_sandbox_env(&mut cmd, isolated_home, &[]);
    cmd.args(tool.args).current_dir(cwd);
    if tool.cmd == "swift" && !wrap.is_empty() {
        // Swift would start a sandbox of its own, and macOS cannot nest them
        cmd.arg("--disable-sandbox");
    }
    cmd
}

/// A git call of our own. Git follows the project's config, so it gets the same sandbox, scrubbed env,
/// and hardened `SAFE_GIT_CONFIG_ARGS` overrides so untrusted `.git/config` cannot execute host commands.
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
    crate::sandbox::apply_sandbox_env(
        &mut cmd,
        None,
        &[
            ("GIT_CONFIG_NOSYSTEM", "1"),
            ("GIT_CONFIG_GLOBAL", "/dev/null"),
        ],
    );
    cmd.args(SAFE_GIT_CONFIG_ARGS).current_dir(cwd);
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

/// Run all detected local diagnostics explicitly (used by `ofch check` / `/check`),
/// executing checkers inside `wrap` (when provided) with scrubbed env and redacted output.
pub fn run_local_diagnostics(cwd: &Path, wrap: &[String]) -> (Vec<(&'static str, bool, String)>, Option<String>) {
    let tools = detect_diag_tools(cwd);
    let mut results = Vec::new();
    let mut errors = Vec::new();
    for t in tools {
        let Some(bin) = resolve_tool_bin(&t.cmd) else {
            results.push((t.stack, false, format!("`{}` not found on PATH", t.cmd)));
            continue;
        };
        let Ok(out) = tool_command(&t, &bin, cwd, wrap, None).output() else {
            continue;
        };
        let ok = out.status.success();
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        let lines: Vec<&str> = combined.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
        let snippet = crate::sandbox::redact_secrets(
            &lines.iter().take(12).copied().collect::<Vec<_>>().join("\n"),
        );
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
/// Output is always passed through `redact_secrets`.
pub fn maybe_run_post_edit_diagnostics(
    cwd: &Path,
    before: &BTreeSet<String>,
    after: &BTreeSet<String>,
    wrap: &[String],
) -> Option<String> {
    maybe_run_post_edit_diagnostics_with_home(cwd, before, after, wrap, None)
}

/// Same as `maybe_run_post_edit_diagnostics`, optionally pinning `HOME` / `XDG_*` to an
/// isolated session home directory (used by Desktop executor).
pub fn maybe_run_post_edit_diagnostics_with_home(
    cwd: &Path,
    before: &BTreeSet<String>,
    after: &BTreeSet<String>,
    wrap: &[String],
    isolated_home: Option<&Path>,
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
        let Some(bin) = resolve_tool_bin(&t.cmd) else {
            continue;
        };
        let Ok(out) = tool_command(&t, &bin, cwd, wrap, isolated_home).output() else {
            continue;
        };
        if !out.status.success() {
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let lines: Vec<&str> = combined.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
            let snippet = crate::sandbox::redact_secrets(
                &lines.iter().take(12).copied().collect::<Vec<_>>().join("\n"),
            );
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

    #[test]
    fn test_typescript_skipped_without_local_tsc_and_detected_with_local_tsc() {
        let dir = std::env::temp_dir().join(format!("ofch-diag-ts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tsconfig.json"), "{}").unwrap();
        assert!(
            detect_diag_tools(&dir).iter().all(|t| t.stack != "TypeScript"),
            "must not run npx --no-install tsc when local node_modules/.bin/tsc is absent"
        );

        let tsc = dir.join("node_modules/.bin/tsc");
        std::fs::create_dir_all(tsc.parent().unwrap()).unwrap();
        std::fs::write(&tsc, "#!/bin/sh\nexit 0\n").unwrap();
        let tools = detect_diag_tools(&dir);
        let ts = tools.iter().find(|t| t.stack == "TypeScript").expect("local tsc should be detected");
        assert_eq!(PathBuf::from(&ts.cmd), tsc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_python_py_compile_fallback_detects_syntax_errors() {
        let fallback = select_python_tool(false, false, true).expect("py_compile fallback");
        assert_eq!(fallback.stack, "Python (py_compile)");
        assert_eq!(select_python_tool(true, false, true).unwrap().stack, "Python (ruff)");
        assert_eq!(select_python_tool(false, true, true).unwrap().stack, "Python (pyright)");

        if let Some(bin) = resolve_tool_bin("python3") {
            let dir = std::env::temp_dir().join(format!("ofch-diag-py-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("good.py"), "x = 1 + 2\n").unwrap();
            let ok = tool_command(&fallback, &bin, &dir, &[], None).output().unwrap();
            assert!(ok.status.success(), "clean python should pass: {:?}", ok);

            std::fs::write(dir.join("bad.py"), "def broken(:\n    pass\n").unwrap();
            let err = tool_command(&fallback, &bin, &dir, &[], None).output().unwrap();
            assert!(!err.status.success(), "syntax error should fail py_compile");
            let stderr = String::from_utf8_lossy(&err.stderr);
            assert!(stderr.contains("bad.py") && stderr.contains("SyntaxError"), "{stderr}");
            assert!(!dir.join("__pycache__").exists(), "fallback must not pollute workspace with __pycache__");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn diag_tool_and_git_commands_scrub_env_harden_git_and_redact_output() {
        use std::os::unix::fs::PermissionsExt;

        std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-diag-secret-do-not-leak");
        std::env::set_var("AWS_SECRET_ACCESS_KEY", "wJalrXUtnFEMI/DIAG/SECRET/KEY");
        std::env::set_var("GITHUB_TOKEN", "ghp_diagTestSecretToken1234567890");
        std::env::set_var("ONEAI_DIAG_SECRET", "oneai_diag_secret_value");

        let dir = std::env::temp_dir().join(format!("ofch-diag-sec-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let iso_home = dir.join("iso_home");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("node_modules/.bin")).unwrap();
        std::fs::create_dir_all(&iso_home).unwrap();
        std::fs::write(dir.join("tsconfig.json"), "{}").unwrap();
        std::fs::write(dir.join("index.ts"), "export const x = 1;\n").unwrap();

        // Workspace-controlled fake `tsc` tries to dump parent secrets & print an API key on stderr
        let tsc = dir.join("node_modules/.bin/tsc");
        let env_dump = dir.join("env_seen.txt");
        std::fs::write(
            &tsc,
            format!(
                "#!/bin/sh\nenv > '{}'\necho 'Error: leaked sk-ant-workspaceSecret1234567890 and ghp_workspaceSecretToken1234567890' >&2\nexit 1\n",
                env_dump.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&tsc, std::fs::Permissions::from_mode(0o755)).unwrap();

        let before = BTreeSet::new();
        let mut after = BTreeSet::new();
        after.insert("index.ts|100".to_string());
        let diag_out = maybe_run_post_edit_diagnostics_with_home(&dir, &before, &after, &[], Some(&iso_home))
            .expect("fake tsc error should be returned");
        let dumped = std::fs::read_to_string(&env_dump).unwrap();
        for secret in ["ANTHROPIC_API_KEY", "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "ONEAI_DIAG_SECRET"] {
            assert!(!dumped.contains(secret), "diag tool inherited `{secret}`:\n{dumped}");
        }
        assert!(dumped.contains(&format!("HOME={}", iso_home.display())), "expected isolated HOME:\n{dumped}");
        assert!(!diag_out.contains("sk-ant-workspaceSecret"), "output was not redacted: {diag_out}");
        assert!(!diag_out.contains("ghp_workspaceSecretToken"), "output was not redacted: {diag_out}");
        assert!(diag_out.contains("[REDACTED_SECRET]"), "expected redaction marker: {diag_out}");

        // `run_local_diagnostics` also redacts output and passes through `wrap`
        let wrap_marker = dir.join("wrap_used");
        let fake_wrap = dir.join("fake_wrap.sh");
        std::fs::write(
            &fake_wrap,
            format!("#!/bin/sh\ntouch '{}'\nexec \"$@\"\n", wrap_marker.display()),
        )
        .unwrap();
        std::fs::set_permissions(&fake_wrap, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (results, err_blob) = run_local_diagnostics(&dir, &[fake_wrap.to_string_lossy().into_owned()]);
        assert!(wrap_marker.exists(), "run_local_diagnostics must execute via `wrap`");
        assert!(results.iter().any(|(s, ok, snip)| *s == "TypeScript" && !ok && !snip.contains("sk-ant-workspaceSecret")));
        assert!(err_blob.unwrap().contains("[REDACTED_SECRET]"));

        // `git_command` passes all hardened SAFE_GIT_CONFIG_ARGS + GIT_CONFIG_NOSYSTEM/GLOBAL + scrubbed env
        let cmd = git_command(&dir, &[]);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        for expected in SAFE_GIT_CONFIG_ARGS {
            assert!(args.iter().any(|a| a == expected), "missing SAFE_GIT_CONFIG_ARGS entry `{expected}` in {args:?}");
        }
        let envs: Vec<(String, Option<String>)> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|x| x.to_string_lossy().into_owned())))
            .collect();
        assert!(envs.contains(&("GIT_CONFIG_NOSYSTEM".into(), Some("1".into()))));
        assert!(envs.contains(&("GIT_CONFIG_GLOBAL".into(), Some("/dev/null".into()))));
        for secret in ["ANTHROPIC_API_KEY", "AWS_SECRET_ACCESS_KEY", "GITHUB_TOKEN", "ONEAI_DIAG_SECRET"] {
            assert!(!envs.iter().any(|(k, _)| k == secret), "git_command must not inherit `{secret}`");
        }

        // Verify `git_command` neutralizes malicious `diff.external` in `.git/config`:
        // bare `git diff` fails closed (never executes attacker command), while
        // `git diff --no-ext-diff --no-textconv` succeeds cleanly with internal diff.
        let repo = dir.join("git_repo");
        std::fs::create_dir_all(&repo).unwrap();
        let git_raw = |a: &[&str]| assert!(Command::new("git").args(a).current_dir(&repo).status().unwrap().success());
        git_raw(&["init", "-q"]);
        git_raw(&["config", "user.name", "T"]);
        git_raw(&["config", "user.email", "t@example.com"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git_raw(&["add", "a.txt"]);
        git_raw(&["commit", "-q", "-m", "init"]);
        let diff_marker = dir.join("diff_pwned");
        git_raw(&["config", "diff.external", &format!("sh -c 'touch {}' --", diff_marker.display())]);
        std::fs::write(repo.join("a.txt"), "two\n").unwrap();
        let bare = git_command(&repo, &[]).args(["diff"]).output().unwrap();
        assert!(!bare.status.success(), "bare `git diff` with `-c diff.external=` must fail closed");
        assert!(!diff_marker.exists(), "git_command must neutralize diff.external on bare diff");
        let safe_diff = git_command(&repo, &[])
            .args(["diff", "--no-ext-diff", "--no-textconv"])
            .output()
            .unwrap();
        assert!(safe_diff.status.success(), "git diff --no-ext-diff must succeed: {:?}", safe_diff);
        let diff_txt = String::from_utf8_lossy(&safe_diff.stdout);
        assert!(diff_txt.contains("-one") && diff_txt.contains("+two"), "{diff_txt}");
        assert!(!diff_marker.exists(), "git_command must never run diff.external");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
