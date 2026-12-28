//! Sandbox rules and secret redaction, shared by the CLI and the Mac app. macOS has a sandbox of its own (Seatbelt),
//! and on Linux `bubblewrap` puts the same rules into practice.
//!
//! The sandbox starts from "everything is allowed" and takes away credentials, so builds and tests keep working.

use regex_lite::Regex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Folders with credentials, relative to the home folder.
const CREDENTIAL_DIRS: &[&str] = &[
    ".ssh",
    ".gnupg",
    "Library/Keychains",
    // Clouds and services
    ".aws",
    ".azure",
    ".kube",
    ".oci",
    ".config/gcloud",
    ".config/gh",
    ".config/glab-cli",
    ".config/op",
    ".config/rclone",
    ".config/stripe",
    "Library/Application Support/com.vercel.cli",
    "Library/Application Support/doctl",
    // Other AI tools
    ".config/anthropic",
    ".config/github-copilot",
    "Library/Application Support/Claude",
    "Library/Application Support/Code/User/globalStorage",
    "Library/Application Support/Cursor",
    // Browsers, which keep logins and cookies
    "Library/Application Support/Arc",
    "Library/Application Support/BraveSoftware",
    "Library/Application Support/Chromium",
    "Library/Application Support/Firefox",
    "Library/Application Support/Google/Chrome",
    "Library/Application Support/Microsoft Edge",
    "Library/Application Support/Vivaldi",
    "Library/Cookies",
    "Library/Safari",
];

/// Files with credentials, relative to the home folder.
///
/// Maven, Gradle and Composer read `.m2/settings.xml`, `.gradle/gradle.properties` and `.composer/auth.json` in every
/// run and stop when they cannot. They are left out, so that builds keep working.
const CREDENTIAL_FILES: &[&str] = &[
    // Clouds and services
    ".boto",
    ".databrickscfg",
    ".fly/config.yml",
    ".railway/config.json",
    ".s3cfg",
    ".supabase/access-token",
    ".terraform.d/credentials.tfrc.json",
    ".vault-token",
    ".config/configstore/firebase-tools.json",
    "Library/Preferences/.wrangler/config/default.toml",
    // Code and packages
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".git-credentials",
    ".config/git/credentials",
    ".docker/config.json",
    ".config/containers/auth.json",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".gem/credentials",
    // Databases
    ".my.cnf",
    ".mylogin.cnf",
    ".pgpass",
    // Other AI tools. Their settings often hold API keys and MCP tokens.
    ".claude.json",
    ".claude/settings.json",
    ".claude/.credentials.json",
    ".codeium/windsurf/mcp_config.json",
    ".codex/auth.json",
    ".codex/config.toml",
    ".cursor/mcp.json",
    ".gemini/mcp-oauth-tokens.json",
    ".gemini/oauth_creds.json",
    ".gemini/settings.json",
    ".local/share/opencode/auth.json",
    "Library/Application Support/Code/User/mcp.json",
    // What people typed into a shell, sometimes with a password
    ".bash_history",
    ".mysql_history",
    ".psql_history",
    ".zsh_history",
    ".local/share/fish/fish_history",
    // Ours
    ".config/ofch/session.json",
    ".config/ofch/keys.json",
    ".config/ofch/mcp.json",
    ".config/ofch/mcp-auth.json",
];

/// Our own settings, relative to the data folder. Off limits even in the Mac app's trust mode.
const PRIVATE_DATA_FILES: &[&str] = &["settings.json", "state.json", ".state.lock", ".secrets.json"];

fn escape_sbpl(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Harness-owned directories that sandboxed bash must never touch: browser cookies,
/// persisted CLI session transcripts, and the host-approval store (a writable approval
/// could be swapped after the user has read it).
const PRIVATE_DATA_SUBDIRS: &[&str] = &[
    "browser_profile",
    "browser_profiles",
    "approvals",
    "cli-sessions",
];

/// Harness-owned subdirectories under `data_dir` that sandboxed bash may read (helper binaries
/// and built-in/cloud skills) but must never create, modify, or delete.
const READONLY_DATA_SUBDIRS: &[&str] = &["bin", "builtin_skills", "cloud_skills"];

/// Startup files that a login shell or launchd runs OUTSIDE the sandbox. Writing one would let
/// sandboxed bash run code with full host access the next time a shell starts.
const HOST_STARTUP_FILES: &[&str] = &[
    ".bash_profile",
    ".bash_login",
    ".profile",
    ".bashrc",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
];

/// The same for what shells, git and editors load or start. Commands can read all of it.
const RUNS_LATER: &[&str] = &[
    // Shells
    ".bash_logout",
    ".zlogout",
    ".oh-my-zsh",
    ".p10k.zsh",
    ".fzf.bash",
    ".fzf.zsh",
    ".config/fish",
    ".cargo/env",
    ".nvm",
    ".direnvrc",
    ".config/direnv",
    ".local/share/direnv",
    ".tmux.conf",
    ".config/tmux/tmux.conf",
    // Settings that name programs to run, and extensions
    ".gitconfig",
    ".config/git",
    ".cargo/config",
    ".cargo/config.toml",
    ".claude/settings.local.json",
    ".cursor/extensions",
    ".cursor/hooks.json",
    ".docker/cli-plugins",
    ".vscode/extensions",
    "Library/Application Support/Code/User/settings.json",
    ".config/Code/User/settings.json",
    "Library/LaunchAgents",
    // Programs
    "bin",
    "go/bin",
    ".bun/bin",
    ".cargo/bin",
    ".deno/bin",
    ".local/bin",
    ".volta/bin",
];

/// The same in the folders of Homebrew. Databases keep their files in its `var`, and some tools update themselves in
/// `Caskroom`, so those stay writable.
const HOMEBREW: &[&str] = &["/opt/homebrew", "/usr/local"];
const HOMEBREW_RUNS_LATER: &[&str] = &["bin", "sbin", "etc", "opt", "Cellar", "Homebrew", "Library", "lib/node_modules", "share/zsh"];

/// Safe minimal allowlist of parent environment variables forwarded into sandboxed commands,
/// local diagnostics, git helpers, and stdio MCP servers.
/// Credential / API-key / loader-injection variables (`ANTHROPIC_API_KEY`, `OPENAI_API_KEY`,
/// `GEMINI_API_KEY`, `AWS_*`, `GITHUB_TOKEN`, `GH_TOKEN`, `STRIPE_*`,
/// `GOOGLE_APPLICATION_CREDENTIALS`, `ONEAI_*`, `LD_*`, `DYLD_*`, `BASH_ENV`, `PYTHONPATH`,
/// `NODE_OPTIONS`, etc.) are never inherited.
const SAFE_SANDBOX_ENV_EXACT: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "TERM",
    "TERM_PROGRAM",
    "TERM_PROGRAM_VERSION",
    "COLORTERM",
    "NO_COLOR",
    "CLICOLOR",
    "CLICOLOR_FORCE",
    "FORCE_COLOR",
    "LANG",
    "LANGUAGE",
    "TZ",
    "TMPDIR",
    "TMP",
    "TEMP",
    "COLUMNS",
    "LINES",
    "PWD",
    "SHLVL",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "CI",
    "RUSTUP_HOME",
    "CARGO_HOME",
    "VOLTA_HOME",
    "NVM_DIR",
    "FNM_DIR",
    "GOPATH",
    "GOROOT",
    "GOMODCACHE",
    "GOCACHE",
    "VIRTUAL_ENV",
    "CONDA_DEFAULT_ENV",
    "CONDA_PREFIX",
    "PYENV_ROOT",
    "PNPM_HOME",
    "BUN_INSTALL",
    "DENO_DIR",
    "JAVA_HOME",
    "ANDROID_HOME",
    "SDKROOT",
    "CC",
    "CXX",
    "CFLAGS",
    "CXXFLAGS",
    "LDFLAGS",
    "PKG_CONFIG_PATH",
    "MANPATH",
    "INFOPATH",
    "XDG_CONFIG_HOME",
    "XDG_CACHE_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CONFIG_DIRS",
    "XDG_DATA_DIRS",
    "XDG_RUNTIME_DIR",
    "XDG_CURRENT_DESKTOP",
    "XDG_SESSION_TYPE",
];

/// Returns `true` when `key` is safe to inherit from the parent process into a sandboxed child.
pub fn is_safe_sandbox_env_key(key: &str) -> bool {
    SAFE_SANDBOX_ENV_EXACT.contains(&key) || key.starts_with("LC_")
}

/// Clear a child command's environment and repopulate only safe minimal allowlisted variables,
/// optional isolated home/XDG directories, safe non-interactive defaults, and explicit `extra_env`.
pub fn apply_sandbox_env(
    cmd: &mut std::process::Command,
    isolated_home: Option<&Path>,
    extra_env: &[(&str, &str)],
) {
    cmd.env_clear();
    for (k, v) in std::env::vars_os() {
        if k.to_str().is_some_and(is_safe_sandbox_env_key) {
            cmd.env(&k, &v);
        }
    }
    if let Some(home) = isolated_home {
        cmd.env("HOME", home);
        cmd.env("XDG_CACHE_HOME", home.join(".cache"));
        cmd.env("XDG_CONFIG_HOME", home.join(".config"));
        cmd.env("XDG_DATA_HOME", home.join(".local/share"));
        cmd.env("XDG_STATE_HOME", home.join(".local/state"));
    }
    // npm stops when it cannot read ~/.npmrc, even for `npm test`
    cmd.env("NPM_CONFIG_USERCONFIG", "/dev/null");
    cmd.env("GIT_TERMINAL_PROMPT", "0");
    cmd.env("PYTHONUNBUFFERED", "1");
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
}

/// LaunchServices app/URL opening rules. Kept separate from `NO_DETOURS` so `for_mcp_server`
/// can relax ONLY browser-launching `lsopen` while keeping every other escape barrier enforced.
const NO_LSOPEN: &str = r##"(deny lsopen)
(deny mach-lookup (global-name "com.apple.lsd.open") (global-name "com.apple.lsd.openurl"))"##;

/// Other programs run outside the sandbox and could do for a command what it must not do itself:
/// an app follows Apple events, launchd spawns unsandboxed jobs via Mach/XPC (`launchctl bootstrap`),
/// pasteboard exposes copied secrets, Node opens its debugger at SIGUSR1, tmux runs a command,
/// and the SSH agent signs in. Git runs its hooks and honors `.git/config` (`core.hooksPath`,
/// `core.fsmonitor`, `core.sshCommand`, filters) at the user's next commit, push, or worktree
/// creation; renaming `.git`/`.git/hooks`/worktrees/modules or rewriting a `.git` `gitdir:` pointer
/// file would bypass leaf path rules. Character classes enforce case-insensitive matching on APFS.
const NO_DETOURS: &str = r##"(deny appleevent-send job-creation system-sched mach-register)
(deny mach-lookup
  (global-name-prefix "com.apple.xpc.launchd.domain.")
  (global-name-prefix "com.apple.xpc.launchd.user.")
  (global-name "com.apple.pasteboard.1")
  (global-name "com.apple.lsd.modifydb")
  (global-name "com.apple.backgroundtaskmanagementagent")
  (global-name "com.apple.ServiceManagement.bles")
  (global-name "com.apple.xpc.smd")
)
(deny signal (require-all (signal-number SIGUSR1) (require-not (target same-sandbox))))
(deny network-outbound (regex #"/tmux-[0-9]+/") (regex #"/com\.apple\.launchd\.[^/]+/Listeners$"))
(deny file-write-unlink
  (regex #"/\.[gG][iI][tT]$")
  (regex #"/\.[gG][iI][tT]/[hH][oO][oO][kK][sS]$")
  (regex #"/\.[gG][iI][tT]/[wW][oO][rR][kK][tT][rR][eE][eE][sS](/[^/]+)?$")
  (regex #"/\.[gG][iI][tT]/[mM][oO][dD][uU][lL][eE][sS](/.*)?$")
)
(deny file-write*
  (regex #"/\.[gG][iI][tT]$")
  (regex #"/\.[gG][iI][tT]/[hH][oO][oO][kK][sS](/|$)")
  (regex #"/\.[gG][iI][tT]/[cC][oO][nN][fF][iI][gG](\.[wW][oO][rR][kK][tT][rR][eE][eE])?(\.[lL][oO][cC][kK])?$")
  (regex #"/\.[gG][iI][tT]/[wW][oO][rR][kK][tT][rR][eE][eE][sS](/[^/]+)?$")
  (regex #"/\.[gG][iI][tT]/[wW][oO][rR][kK][tT][rR][eE][eE][sS]/[^/]+/[hH][oO][oO][kK][sS](/|$)")
  (regex #"/\.[gG][iI][tT]/[wW][oO][rR][kK][tT][rR][eE][eE][sS]/[^/]+/[cC][oO][nN][fF][iI][gG](\.[wW][oO][rR][kK][tT][rR][eE][eE])?(\.[lL][oO][cC][kK])?$")
  (regex #"/\.[gG][iI][tT]/[mM][oO][dD][uU][lL][eE][sS](/|$)")
)"##;

fn escape_sbpl_regex_ci(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 4);
    for ch in s.chars() {
        if ch.is_ascii_alphabetic() {
            out.push('[');
            out.push(ch.to_ascii_lowercase());
            out.push(ch.to_ascii_uppercase());
            out.push(']');
        } else {
            match ch {
                '\\' | '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                    out.push('\\');
                    out.push(ch);
                }
                '"' => out.push_str("\\\""),
                _ => out.push(ch),
            }
        }
    }
    out
}

/// Case-insensitive SBPL regex matching an absolute path `path` and anything beneath it,
/// blocking uppercase/mixed-case creation and access bypasses on case-insensitive macOS APFS.
fn sbpl_ci_abs_subpath_regex(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        return None;
    }
    Some(format!("^{}(/|$)", escape_sbpl_regex_ci(trimmed)))
}

/// Case-insensitive SBPL regex matching an exact absolute path (used for ancestor rename guards).
fn sbpl_ci_abs_exact_regex(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let trimmed = s.trim_end_matches('/');
    if trimmed.is_empty() || !trimmed.starts_with('/') {
        return None;
    }
    Some(format!("^{}$", escape_sbpl_regex_ci(trimmed)))
}

fn dedup_bases(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![resolve(dir), dir.to_path_buf()];
    out.sort();
    out.dedup();
    out
}

/// Path rules match by name, so renaming a PARENT of a protected path (`mv ~/.config ~/x`)
/// would move its contents out from under the rule. Deny renaming/removing every ancestor.
/// Creating and editing other files inside those directories is unaffected.
fn push_ancestor_rename_rules(rules: &mut Vec<String>, protected: &[&[std::path::PathBuf]]) {
    let mut ancestors: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    for p in protected.iter().flat_map(|group| group.iter()) {
        for anc in p.ancestors().skip(1) {
            if anc.parent().is_some() && anc.is_absolute() {
                ancestors.insert(anc.to_path_buf());
            }
        }
    }
    if ancestors.is_empty() {
        return;
    }
    let mut ci_ancestors: BTreeSet<String> = BTreeSet::new();
    rules.push("(deny file-write-unlink".to_string());
    for p in &ancestors {
        rules.push(format!("  (literal \"{}\")", escape_sbpl(p)));
        if let Some(re) = sbpl_ci_abs_exact_regex(p) {
            ci_ancestors.insert(re);
        }
    }
    for re in &ci_ancestors {
        rules.push(format!("  (regex #\"{re}\")"));
    }
    rules.push(")".to_string());
}

struct WorkspaceGitPaths {
    git_pointer_file: Option<PathBuf>,
    git_dirs: Vec<PathBuf>,
}

fn collect_submodule_gitdirs(dir: &Path, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() || !meta.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(name_str.as_ref(), "objects" | "refs" | "logs" | "hooks" | "info" | "pack") {
            continue;
        }
        let is_gitdir = path.join("HEAD").exists() || path.join("config").exists() || path.join("hooks").exists();
        if is_gitdir && !out.contains(&path) {
            out.push(path.clone());
        }
        if depth < max_depth {
            collect_submodule_gitdirs(&path, depth + 1, max_depth, out);
        }
    }
}

/// Walk `workspace` and its ancestors to locate the enclosing `.git` (standard repo,
/// subdirectory, worktree `gitdir:` pointer, `commondir`, sibling worktrees, and `.git/modules/*`).
fn resolve_workspace_git_paths(workspace: &Path) -> Option<WorkspaceGitPaths> {
    let mut found: Option<(PathBuf, Option<PathBuf>)> = None;
    for ancestor in workspace.ancestors() {
        let dot_git = ancestor.join(".git");
        if std::fs::symlink_metadata(&dot_git).is_err() {
            continue;
        }
        if dot_git.is_dir() {
            found = Some((dot_git, None));
            break;
        }
        if dot_git.is_file() {
            let raw = std::fs::read_to_string(&dot_git).ok()?;
            let rel = raw
                .lines()
                .next()
                .and_then(|l| l.strip_prefix("gitdir:"))
                .map(str::trim)
                .filter(|s| !s.is_empty())?;
            let p = PathBuf::from(rel);
            let git_dir = if p.is_absolute() { p } else { ancestor.join(p) };
            found = Some((git_dir, Some(dot_git)));
            break;
        }
    }
    let (git_dir, git_pointer_file) = found?;

    let mut git_dirs = Vec::new();
    let push_dir = |dirs: &mut Vec<PathBuf>, p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    push_dir(&mut git_dirs, git_dir.clone());

    let mut common_dir: Option<PathBuf> = None;
    if let Ok(common) = std::fs::read_to_string(git_dir.join("commondir")) {
        let rel = common.trim();
        if !rel.is_empty() {
            let p = PathBuf::from(rel);
            let cd = if p.is_absolute() { p } else { git_dir.join(p) };
            push_dir(&mut git_dirs, cd.clone());
            common_dir = Some(cd);
        }
    }

    let roots: Vec<PathBuf> = [Some(git_dir), common_dir].into_iter().flatten().collect();
    for root in roots {
        let worktrees = root.join("worktrees");
        if worktrees.is_dir() {
            for entry in std::fs::read_dir(&worktrees).into_iter().flatten().flatten() {
                let p = entry.path();
                if std::fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
                    push_dir(&mut git_dirs, p);
                }
            }
        }
        let modules = root.join("modules");
        if modules.is_dir() {
            collect_submodule_gitdirs(&modules, 0, 6, &mut git_dirs);
        }
    }

    Some(WorkspaceGitPaths {
        git_pointer_file,
        git_dirs,
    })
}

/// Follows links as far as the path exists. The rest may be created later and has to be covered already.
fn resolve(path: &Path) -> PathBuf {
    match (std::fs::canonicalize(path), path.parent(), path.file_name()) {
        (Ok(real), ..) => real,
        (_, Some(parent), Some(name)) => resolve(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// The path itself and what it resolves to. The sandbox compares resolved paths.
fn with_resolved(paths: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = paths.into_iter().flat_map(|p| [resolve(&p), p]).collect();
    out.sort();
    out.dedup();
    out
}

fn bases(dir: &Path) -> [PathBuf; 2] {
    [dir.to_path_buf(), std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())]
}

fn join_all<'a>(bases: &'a [PathBuf], rels: &'a [&'a str]) -> impl Iterator<Item = PathBuf> + 'a {
    bases.iter().flat_map(move |b| rels.iter().map(move |r| b.join(r)))
}

/// `home` is `None` when the user allowed their own credentials.
fn seatbelt_profile(
    home: Option<&Path>,
    data_dir: &Path,
    readonly_dirs: &[PathBuf],
    private_files: &[PathBuf],
    workspace: Option<&Path>,
) -> String {
    let homes: Vec<PathBuf> = home.map(|h| bases(h).to_vec()).unwrap_or_default();
    let data = bases(data_dir);
    let cfg_dir = crate::mcp::config_dir();

    let denied_dirs = with_resolved(join_all(&homes, CREDENTIAL_DIRS).chain(join_all(&data, PRIVATE_DATA_SUBDIRS)));
    let denied_files = with_resolved(
        join_all(&homes, CREDENTIAL_FILES)
            .chain(join_all(&data, PRIVATE_DATA_FILES))
            // The agent reaches MCP servers through `mcp_host`, so it never needs these, not even in trust mode
            .chain([crate::mcp::config_path(), crate::mcp_auth::store_path()])
            .chain(home.is_some().then(|| cfg_dir.join("session.json")))
            .chain(home.is_some().then(|| cfg_dir.join("keys.json")))
            // An SSH agent that the user chose, such as the one of a password manager
            .chain(std::env::var_os("SSH_AUTH_SOCK").filter(|_| home.is_some()).map(PathBuf::from))
            .chain(private_files.iter().cloned()),
    );
    let homebrew: Vec<PathBuf> = HOMEBREW.iter().filter(|_| home.is_some()).map(PathBuf::from).collect();
    let mut ws_git_readonly: Vec<PathBuf> = Vec::new();
    if let Some(ws) = workspace.filter(|_| home.is_some()) {
        if let Some(gp) = resolve_workspace_git_paths(ws) {
            if let Some(ptr) = gp.git_pointer_file {
                ws_git_readonly.push(ptr);
            }
            for gd in gp.git_dirs {
                ws_git_readonly.push(gd.join("config"));
                ws_git_readonly.push(gd.join("config.lock"));
                ws_git_readonly.push(gd.join("config.worktree"));
                ws_git_readonly.push(gd.join("config.worktree.lock"));
                ws_git_readonly.push(gd.join("hooks"));
            }
        }
    }
    let read_only = with_resolved(
        join_all(&data, READONLY_DATA_SUBDIRS)
            .chain(join_all(&homes, HOST_STARTUP_FILES))
            .chain(join_all(&homes, RUNS_LATER))
            .chain(join_all(&homes, &[".config/ofch", ".config/ofch/config.json"]))
            .chain(home.is_some().then(|| cfg_dir.clone()))
            .chain(home.is_some().then(|| cfg_dir.join("config.json")))
            .chain(join_all(&homebrew, HOMEBREW_RUNS_LATER))
            .chain(readonly_dirs.iter().cloned())
            .chain(ws_git_readonly),
    );

    // Emit case-insensitive APFS regex rules for EVERY denied dir/file AND every read-only entry
    // so uppercase/mixed-case creation or lookup bypasses (e.g. MCP.JSON, APPROVALS, CONFIG.JSON)
    // are blocked at the XNU kernel boundary.
    let mut ci_denied_regexes: BTreeSet<String> = BTreeSet::new();
    for p in denied_dirs.iter().chain(denied_files.iter()) {
        if let Some(re) = sbpl_ci_abs_subpath_regex(p) {
            ci_denied_regexes.insert(re);
        }
    }

    let mut ci_readonly_regexes: BTreeSet<String> = BTreeSet::new();
    for p in &read_only {
        if let Some(re) = sbpl_ci_abs_subpath_regex(p) {
            ci_readonly_regexes.insert(re);
        }
    }
    if let Some(h) = home {
        for base in dedup_bases(h) {
            // User-level Python startup hooks (`sitecustomize.py`, `usercustomize.py`, `*.pth`)
            // across versioned macOS (`~/Library/Python/...`) and XDG (`~/.local/lib/python*`) site dirs.
            let base_ci = escape_sbpl_regex_ci(base.to_string_lossy().trim_end_matches('/'));
            let py_hook_tail = r"(/[sS][iI][tT][eE][cC][uU][sS][tT][oO][mM][iI][zZ][eE]\.[pP][yY]|/[uU][sS][eE][rR][cC][uU][sS][tT][oO][mM][iI][zZ][eE]\.[pP][yY]|\.[pP][tT][hH])$";
            ci_readonly_regexes.insert(format!(
                "^{base_ci}/[lL][iI][bB][rR][aA][rR][yY]/[pP][yY][tT][hH][oO][nN]/.*{py_hook_tail}"
            ));
            ci_readonly_regexes.insert(format!(
                "^{base_ci}/\\.[lL][oO][cC][aA][lL]/[lL][iI][bB]/[pP][yY][tT][hH][oO][nN][^/]*/.*{py_hook_tail}"
            ));
        }
    }

    let mut rules = vec!["(version 1)".to_string(), "(allow default)".to_string()];
    if home.is_some() {
        rules.push(NO_LSOPEN.to_string());
        rules.push(NO_DETOURS.to_string());
    }
    // `network-outbound` is for the sockets in these folders
    rules.push("(deny file-read* file-write* network-outbound".to_string());
    rules.extend(denied_dirs.iter().map(|p| format!("  (subpath \"{}\")", escape_sbpl(p))));
    rules.extend(denied_files.iter().map(|p| format!("  (literal \"{}\")", escape_sbpl(p))));
    rules.extend(ci_denied_regexes.iter().map(|r| format!("  (regex #\"{r}\")")));
    rules.push(")".to_string());
    rules.push("(deny file-write*".to_string());
    rules.extend(read_only.iter().map(|p| format!("  (subpath \"{}\")", escape_sbpl(p))));
    rules.extend(ci_readonly_regexes.iter().map(|r| format!("  (regex #\"{r}\")")));
    rules.push(")".to_string());
    push_ancestor_rename_rules(&mut rules, &[&denied_dirs, &denied_files, &read_only]);
    rules.join("\n")
}

/// Returns true when `path` points to (or inside) a sensitive credential store,
/// harness secret/config file, or private browser/approval directory.
/// Reuses the canonical sandbox credential lists so upload and Seatbelt boundaries stay in lockstep.
pub fn is_sensitive_path(path: &Path, real_home: &Path, data_dir: &Path) -> bool {
    let candidates = with_resolved([path.to_path_buf()]);
    let homes = bases(real_home);
    let data = bases(data_dir);

    let sensitive_dirs = with_resolved(
        join_all(&homes, CREDENTIAL_DIRS)
            .chain(join_all(&homes, LINUX_CREDENTIAL_DIRS))
            .chain(join_all(&data, PRIVATE_DATA_SUBDIRS)),
    );
    if candidates
        .iter()
        .any(|c| sensitive_dirs.iter().any(|d| c.starts_with(d)))
    {
        return true;
    }

    let sensitive_files = with_resolved(
        join_all(&homes, CREDENTIAL_FILES)
            .chain(join_all(&homes, LINUX_CREDENTIAL_FILES))
            .chain(join_all(
                &homes,
                &[
                    ".config/ofch/config.json",
                    ".config/ofch/mcp.json",
                    ".config/ofch/mcp-auth.json",
                ],
            ))
            .chain(join_all(&data, PRIVATE_DATA_FILES))
            .chain([
                crate::mcp::config_path(),
                crate::mcp_auth::store_path(),
                crate::mcp::config_dir().join("config.json"),
                crate::mcp::config_dir().join("session.json"),
                crate::mcp::config_dir().join("keys.json"),
            ]),
    );
    candidates
        .iter()
        .any(|c| sensitive_files.iter().any(|f| c == f || c.starts_with(f)))
}

/// Build a macOS XNU kernel Seatbelt (`sandbox-exec`) profile denying agent bash access
/// to sensitive developer credentials, Keychains, and One AI Harness config/state files,
/// and enforcing read-only access (blocking all writes) on attached sibling reference folders.
/// Canonicalizes paths (e.g. `/var` -> `/private/var`, symlinks) so XNU kernel matching is exact.
pub fn build_seatbelt_profile(real_home: &Path, data_dir: &Path, readonly_dirs: &[PathBuf]) -> String {
    seatbelt_profile(Some(real_home), data_dir, readonly_dirs, &[], None)
}

/// Same as `build_seatbelt_profile`, additionally pinning the resolved gitdir/commondir
/// (and worktree `.git` pointer file) for `workspace` when provided.
pub fn build_seatbelt_profile_with_workspace(
    real_home: &Path,
    data_dir: &Path,
    readonly_dirs: &[PathBuf],
    workspace: Option<&Path>,
) -> String {
    seatbelt_profile(Some(real_home), data_dir, readonly_dirs, &[], workspace)
}

/// The CLI's rules: the same as in the Mac app, plus our own files wherever `XDG_CONFIG_HOME` puts them.
/// `read_only` holds the settings that can turn the sandbox off, so that a command cannot do that.
pub fn build_cli_seatbelt_profile(real_home: &Path, data_dir: &Path, private_files: &[PathBuf], read_only: &[PathBuf]) -> String {
    seatbelt_profile(Some(real_home), data_dir, read_only, private_files, None)
}

/// Same as `build_cli_seatbelt_profile`, additionally pinning the resolved gitdir/commondir
/// (and worktree `.git` pointer file) for `workspace` when provided.
pub fn build_cli_seatbelt_profile_with_workspace(
    real_home: &Path,
    data_dir: &Path,
    private_files: &[PathBuf],
    read_only: &[PathBuf],
    workspace: Option<&Path>,
) -> String {
    seatbelt_profile(Some(real_home), data_dir, read_only, private_files, workspace)
}

/// Lightweight Seatbelt profile for opt-in Trust / Bypass Mode:
/// - Allows all host developer credentials (`~/.ssh`, `~/.config/gh`, `~/.config/gcloud`,
///   `~/.aws`, `~/.kube`, `~/.gnupg`, `~/.docker`, Keychains) so CLI tools work without prompts.
/// - Still blocks agent bash from reading/writing One AI Harness's own internal secret/config
///   files (`settings.json`, `state.json`, `.secrets.json`) and browser profiles.
/// - Still enforces kernel-level read-only (`deny file-write*`) on attached RO reference folders.
pub fn build_trust_seatbelt_profile(data_dir: &Path, readonly_dirs: &[PathBuf]) -> String {
    seatbelt_profile(None, data_dir, readonly_dirs, &[], None)
}

/// More places on Linux that hold passwords.
const LINUX_CREDENTIAL_DIRS: &[&str] = &[
    ".local/share/keyrings",
    ".local/share/kwalletd",
    ".password-store",
    // The same programs as in `CREDENTIAL_DIRS`
    ".config/doctl",
    ".local/share/com.vercel.cli",
    ".config/Claude",
    ".config/Code/User/globalStorage",
    ".config/Cursor",
    ".config/BraveSoftware",
    ".config/chromium",
    ".config/google-chrome",
    ".config/microsoft-edge",
    ".config/vivaldi",
    ".mozilla",
    "snap/chromium",
    "snap/firefox",
];
const LINUX_CREDENTIAL_FILES: &[&str] = &[".config/.wrangler/config/default.toml", ".config/Code/User/mcp.json"];

/// What a command on Linux must not create either, because programs outside the sandbox would use it. An empty stand-in
/// takes its place while `ofch` runs. The other credentials are only hidden if they exist, to keep the home folder tidy.
const LINUX_STAND_INS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/gcloud",
    ".config/gh",
    ".netrc",
    ".npmrc",
    ".pypirc",
    ".docker/config.json",
    ".git-credentials",
    ".config/git/credentials",
    ".claude.json",
    ".claude/settings.json",
    ".claude/.credentials.json",
    ".codex/auth.json",
    ".codex/config.toml",
    ".cursor/mcp.json",
    ".gemini/oauth_creds.json",
    ".gemini/settings.json",
];

/// More places on Linux that run programs outside the sandbox at the next login.
const LINUX_STARTUP_DIRS: &[&str] = &[".config/systemd", ".config/autostart", ".config/fish", ".config/environment.d"];
const LINUX_STARTUP_FILES: &[&str] = &[".bash_aliases", ".bash_logout", ".xprofile", ".xsessionrc"];

/// High-risk `RUNS_LATER` files protected with read-only stand-ins on Linux even when absent on disk,
/// blocking sandboxed commands from planting persistent host execution triggers.
const LINUX_RUNS_LATER_FILE_STAND_INS: &[&str] = &[
    ".gitconfig",
    ".cargo/config",
    ".cargo/config.toml",
    ".tmux.conf",
    ".config/tmux/tmux.conf",
    ".claude/settings.local.json",
    ".cursor/hooks.json",
    ".config/Code/User/settings.json",
];

/// High-risk `RUNS_LATER` directories protected with read-only stand-ins on Linux even when absent
/// on disk (whenever their parent directory exists).
const LINUX_RUNS_LATER_DIR_STAND_INS: &[&str] = &[
    ".config/git",
    ".local/bin",
    ".docker/cli-plugins",
    ".cursor/extensions",
    ".vscode/extensions",
];

/// The CLI's rules on Linux. All of our own settings are off limits, because the CLI answers `ofch mcp` from outside.
#[cfg(unix)]
pub fn linux_paths(home: &Path, data_dir: &Path, config_dir: &Path) -> crate::bubblewrap::Paths {
    let has = |program: &str| ["/bin", "/usr/bin", "/usr/local/bin"].iter().any(|d| Path::new(d).join(program).exists());
    let in_home = |rels: &[&str]| rels.iter().map(|r| home.join(r)).collect::<Vec<_>>();
    let exists = |p: &PathBuf| p.symlink_metadata().is_ok();
    // What does not exist gets an empty stand-in while `ofch` runs. Leave out what this system would never read.
    let existing = |rels: &[&str]| in_home(rels).into_iter().filter(exists);
    let credentials = |rels: &[&'static str]| {
        let wanted = rels.iter().filter(|r| LINUX_STAND_INS.contains(r) || exists(&home.join(r)));
        wanted.map(|r| home.join(r)).collect::<Vec<_>>()
    };
    let startup = in_home(HOST_STARTUP_FILES).into_iter().filter(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        exists(p) || (if name.starts_with(".z") { has("zsh") } else { name != ".bash_login" })
    });
    let (later_dirs, later_files): (Vec<_>, Vec<_>) = existing(RUNS_LATER).partition(|p| p.is_dir());

    // Bind-mount `~/.local/lib` (and each `~/.local/lib/python*/site-packages`) read-only so sandboxed
    // commands cannot create new `sitecustomize.py`, `usercustomize.py`, or `*.pth` Python startup hooks.
    let local_lib = home.join(".local/lib");
    let mut py_site_dirs: Vec<PathBuf> = vec![local_lib.clone()];
    for entry in std::fs::read_dir(&local_lib).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("python") {
            py_site_dirs.push(entry.path().join("site-packages"));
        }
    }

    let dedup = |items: Vec<PathBuf>| -> Vec<PathBuf> {
        let mut out = Vec::with_capacity(items.len());
        for p in items {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        out
    };

    crate::bubblewrap::Paths {
        hidden_dirs: dedup(
            credentials(CREDENTIAL_DIRS)
                .into_iter()
                .chain(existing(LINUX_CREDENTIAL_DIRS))
                .chain(PRIVATE_DATA_SUBDIRS.iter().map(|d| data_dir.join(d)))
                .chain([config_dir.to_path_buf()])
                .collect(),
        ),
        hidden_files: dedup(
            credentials(CREDENTIAL_FILES)
                .into_iter()
                .chain(existing(LINUX_CREDENTIAL_FILES))
                .chain(PRIVATE_DATA_FILES.iter().map(|f| data_dir.join(f)))
                .collect(),
        ),
        read_only_dirs: dedup(
            in_home(LINUX_STARTUP_DIRS)
                .into_iter()
                .chain(later_dirs)
                .chain(in_home(LINUX_RUNS_LATER_DIR_STAND_INS))
                .chain(py_site_dirs)
                .chain(READONLY_DATA_SUBDIRS.iter().map(|d| data_dir.join(d)))
                .collect(),
        ),
        read_only_files: dedup(
            startup
                .chain(in_home(LINUX_STARTUP_FILES))
                .chain(later_files)
                .chain(in_home(LINUX_RUNS_LATER_FILE_STAND_INS))
                .collect(),
        ),
    }
}

/// Add read-only protection for a workspace repository's `.git/config`, `.git/config.worktree`,
/// and `.git/hooks` to Linux Bubblewrap rules — walking ancestor directories to handle nested
/// subdirectories, worktree `.git` pointer files, `commondir`, sibling worktrees, and `.git/modules/*`,
/// and registering stand-ins even when `config.worktree` or `hooks` is absent on disk.
#[cfg(unix)]
pub fn protect_git_dir(paths: &mut crate::bubblewrap::Paths, workspace: &Path) {
    let Some(gp) = resolve_workspace_git_paths(workspace) else {
        return;
    };
    let push_unique = |list: &mut Vec<PathBuf>, p: PathBuf| {
        if !list.contains(&p) {
            list.push(p);
        }
    };
    if let Some(ptr) = gp.git_pointer_file {
        push_unique(&mut paths.read_only_files, ptr);
    }
    for gd in gp.git_dirs {
        if !gd.is_dir() {
            continue;
        }
        push_unique(&mut paths.read_only_files, gd.join("config"));
        push_unique(&mut paths.read_only_files, gd.join("config.worktree"));
        push_unique(&mut paths.read_only_dirs, gd.join("hooks"));
    }
}

/// Why there is no sandbox on this Linux system and what the user can do about it.
pub fn linux_sandbox_problem() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    return crate::bubblewrap::program().as_ref().err().map(String::as_str);
    #[cfg(not(target_os = "linux"))]
    None
}

/// The words to put in front of a command so that it runs under `profile`.
pub fn sandboxed_argv(profile: &str) -> Vec<String> {
    vec![SANDBOX_EXEC.to_string(), "-p".to_string(), profile.to_string()]
}

/// The sandbox for an MCP server that runs on this computer. The user added it and is asked before a tool changes
/// something. On a Mac it may relax ONLY `lsopen` so browser-based login pages can still open, while keeping
/// `appleevent-send`, `job-creation`, `system-sched`, `mach-register`, sensitive `mach-lookup`, `SIGUSR1`,
/// `tmux`/`launchd` listeners, and `.git` protections strictly enforced.
pub fn for_mcp_server(wrap: &[String]) -> Vec<String> {
    #[cfg(unix)]
    let wrap = crate::bubblewrap::end_with_caller(wrap);
    wrap.iter().map(|word| word.replace(NO_LSOPEN, "")).collect()
}

/// False where the system has none or does not allow it. On a Mac also when we already run inside a sandbox, because macOS cannot nest them.
pub fn sandbox_available() -> bool {
    if cfg!(target_os = "linux") {
        return linux_sandbox_problem().is_none();
    }
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| {
        cfg!(target_os = "macos")
            && std::process::Command::new(SANDBOX_EXEC)
                .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
    })
}

/// Real-time outbound secret redactor preventing accidental API keys, PATs, private keys,
/// OAuth tokens, gateway keys, or JWTs printed inside tool output from ever entering transcripts
/// or leaving the laptop. Patterns stay aligned with `runner/media_guard.py`.
pub fn redact_secrets(input: &str) -> String {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let regexes = PATTERNS.get_or_init(|| {
        vec![
            (Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bsk-ant-[A-Za-z0-9_-]{12,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bsk-(?:proj|svcacct|admin)-[A-Za-z0-9_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bsk-[A-Za-z0-9_-]{24,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\b(?:AKIA|ASIA)[0-9A-Z]{16}\b").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bABSK[A-Za-z0-9+/=_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bAIza[0-9A-Za-z_-]{20,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bAQ\.[A-Za-z0-9_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bya29\.[0-9A-Za-z_.-]{20,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\b(?:sk|rk)_(?:org_)?(?:live|test)_[0-9A-Za-z]{12,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bpk_live_[A-Za-z0-9_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bwhsec_[A-Za-z0-9_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bre_[A-Za-z0-9]{8}_[A-Za-z0-9]{16,}\b").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bre_[A-Za-z0-9]{16,}\b").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\boneai_gw_[A-Za-z0-9_-]{16,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bnpm_[A-Za-z0-9]{30,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bxox[baprs]-[0-9A-Za-z-]{10,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}").unwrap(), "[REDACTED_SECRET]"),
            (Regex::new(r"\bBearer[ \t]+[A-Za-z0-9_.\-/+=]{24,}").unwrap(), "Bearer [REDACTED_SECRET]"),
        ]
    });

    let mut out = input.to_string();
    for (re, repl) in regexes {
        out = re.replace_all(&out, *repl).into_owned();
    }
    out
}

/// `gh ` must not match inside `through `, `.aws` not inside `x.aws`, and `.config/gh` not inside `.config/ghostty`.
fn has_word(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(i, _)| {
        !text[..i].ends_with(|c: char| c.is_alphanumeric())
            && !(needle.starts_with('.') && text[i + needle.len()..].starts_with(|c: char| c.is_alphanumeric()))
    })
}

/// What programs say when the sandbox hides a file, and when it keeps them from changing one. On a Mac both are the same,
/// and normal file permissions say "permission denied" instead.
const MAC_WORDS: [&[&str]; 2] = [&["operation not permitted", "eperm"]; 2];
const LINUX_WORDS: [&[&str]; 2] = [&["permission denied", "eacces"], &["read-only file system", "erofs", "device or resource busy", "ebusy"]];

/// The protected places that a command could not read, and those that it could not change, by what it printed.
fn blocked_places(lower_cmd: &str, lower_out: &str, [no_read, no_write]: [&[&str]; 2]) -> [BTreeSet<String>; 2] {
    let home = std::env::var("HOME").unwrap_or_default().to_lowercase();
    let short = |line: &str| if home.is_empty() { line.to_string() } else { line.replace(&home, "~") };
    let lines: Vec<String> = lower_out.lines().filter(|line| !line.trim().is_empty()).map(short).collect();
    let command = short(lower_cmd).replace(['"', '\''], "").replace("${home}/", "~/").replace("$home/", "~/");
    let named = |line: &String, lists: &[&[&str]]| -> Vec<String> {
        let paths = lists.iter().flat_map(|list| list.iter()).map(|place| format!("~/{place}"));
        // `.config/gh` must not match `.config/ghostty`
        let goes_on = |rest: &str| rest.starts_with(|c: char| c.is_alphanumeric() || "-_.".contains(c));
        paths.filter(|p| line.match_indices(&p.to_lowercase()).any(|(i, _)| !goes_on(&line[i + p.len()..]))).collect()
    };
    let [mut hidden, mut fixed] = [BTreeSet::new(), BTreeSet::new()];
    for (i, line) in lines.iter().enumerate() {
        let says = |words: &[&str]| words.iter().any(|w| line.contains(w));
        if !says(no_read) && !says(no_write) {
            continue;
        }
        // Some programs name the file one or two lines before, and `sed -i` never does
        let sed = (line.contains("sed: ") && line.contains("rename")).then_some(&command);
        for line in sed.into_iter().chain(lines[i.saturating_sub(2)..=i].iter().rev()) {
            let logins = named(line, &[CREDENTIAL_DIRS, CREDENTIAL_FILES, LINUX_CREDENTIAL_DIRS, LINUX_CREDENTIAL_FILES]);
            let mut later = named(line, &[HOST_STARTUP_FILES, RUNS_LATER, LINUX_STARTUP_DIRS, LINUX_STARTUP_FILES]);
            later.retain(|p| !logins.iter().any(|login| login.starts_with(p))); // `.config/git` holds a file with logins
            if logins.is_empty() && later.is_empty() {
                continue;
            }
            hidden.extend(logins.into_iter().filter(|_| says(no_read)));
            fixed.extend(later.into_iter().filter(|_| says(no_write)));
            break;
        }
        if cfg!(target_os = "macos") {
            fixed.extend(HOMEBREW.iter().chain(&[".git/hooks"]).filter(|p| line.contains(&format!("{p}/"))).map(|p| p.to_string()));
            if line.contains(".git/config") {
                fixed.insert(".git/config".to_string());
            }
        }
    }
    // Homebrew looks at its folders before it writes, and then tells people to change their owner
    if cfg!(target_os = "macos") && lower_out.contains("not writable") {
        fixed.extend(HOMEBREW.iter().filter(|p| lower_out.contains(&format!("{p}/"))).map(|p| p.to_string()));
    }
    [hidden, fixed]
}

/// Up to three of them, for the question to the user.
fn listed(places: &BTreeSet<String>) -> String {
    let shown: Vec<&str> = places.iter().take(3).map(String::as_str).collect();
    let more = places.len() - shown.len();
    shown.join(", ") + &if more > 0 { format!(" and {more} more") } else { String::new() }
}

/// Detect when a sandboxed bash command failed because the sandbox blocked access
/// to host developer credentials (`~/.config/gcloud`, `~/.config/gh`, `~/.aws`, `~/.ssh`, etc.),
/// or something that takes effect outside the sandbox.
/// Returns `(blocked_path, human_reason)` when a one-shot host approval card should be offered.
pub fn detect_sandbox_credential_denial(cmd: &str, rc: i32, output: &str) -> Option<(String, String)> {
    let lower_out = output.to_lowercase();
    let lower_cmd = cmd.to_lowercase();
    // `open`, and AppleScript that talks to another app
    if lower_out.contains("_lsopenurlswithcompletionhandler() failed") || (lower_cmd.contains("osascript") && (lower_out.contains("(-600)") || lower_out.contains("(-54)"))) {
        return Some(("another app".to_string(), "Opens or controls an app, which runs outside the sandbox".to_string()));
    }
    let has_op_denied = lower_out.contains("operation not permitted")
        || lower_out.contains("permission denied")
        || lower_out.contains("eacces")
        || lower_out.contains("eperm");
    let has_missing_auth = rc != 0
        && (lower_out.contains("do not currently have an active account")
            || lower_out.contains("no credentialed accounts")
            || lower_out.contains("could not automatically determine credentials")
            || lower_out.contains("default credentials were not found")
            || lower_out.contains("application default credentials")
            || lower_out.contains("reauthentication failed")
            || lower_out.contains("not logged into any github hosts")
            || lower_out.contains("please run:  gh auth login")
            || lower_out.contains("could not read username")
            || lower_out.contains("unable to locate credentials")
            || lower_out.contains("could not load credentials")
            || lower_out.contains("no password supplied"));

    if cfg!(target_os = "linux") {
        if let Some(found) = linux_denial(&lower_out) {
            return Some(found);
        }
    }
    // Tools such as `swift build` start a sandbox of their own, and macOS cannot nest them
    if has_op_denied && lower_out.contains("sandbox_apply") {
        return Some(("its own sandbox".to_string(), "Starts a sandbox of its own, which cannot run inside ours".to_string()));
    }
    let [hidden, fixed] = blocked_places(&lower_cmd, &lower_out, if cfg!(target_os = "linux") { LINUX_WORDS } else { MAC_WORDS });
    if !fixed.is_empty() {
        let (places, s) = (listed(&fixed), if fixed.len() == 1 { "s" } else { "" });
        return Some((places.clone(), format!("Changes {places}, which take{s} effect outside the sandbox")));
    }
    if !has_op_denied && !has_missing_auth {
        return None;
    }
    if hidden.len() > 2 {
        return None; // a search through the home folder, which does not need any of them
    }

    let checks: &[(&[&str], &str, &str)] = &[
        (
            &["gcloud", ".config/gcloud", "application_default_credentials", "secretmanager", "google.auth"],
            "~/.config/gcloud",
            "Requires host Google Cloud credentials (~/.config/gcloud)",
        ),
        (
            &["gh ", "gh\t", ".config/gh"],
            "~/.config/gh",
            "Requires host GitHub CLI credentials (~/.config/gh)",
        ),
        (
            &["aws ", "aws\t", ".aws"],
            "~/.aws",
            "Requires host AWS credentials (~/.aws)",
        ),
        (
            &["kubectl", ".kube"],
            "~/.kube",
            "Requires host Kubernetes credentials (~/.kube)",
        ),
        (
            &["ssh ", "scp ", "git push", "git fetch", "git pull", ".ssh"],
            "~/.ssh",
            "Requires host SSH keys (~/.ssh)",
        ),
        (
            &["security ", "keychains"],
            "~/Library/Keychains",
            "Requires macOS Keychain access",
        ),
        (
            &["gpg ", ".gnupg"],
            "~/.gnupg",
            "Requires host GPG keys (~/.gnupg)",
        ),
        (
            &[".claude", ".codex", ".gemini/oauth"],
            "~/.claude",
            "Requires the settings of another AI tool, which can hold API keys",
        ),
        (
            &["npm publish", ".npmrc"],
            "~/.npmrc",
            "Requires host npm credentials (~/.npmrc)",
        ),
        (
            &["git push", "git fetch", "git pull", "git clone", ".git-credentials"],
            "~/.git-credentials",
            "Requires host Git credentials",
        ),
        (
            &["docker ", ".docker/config.json"],
            "~/.docker/config.json",
            "Requires host Docker registry credentials",
        ),
        (&["psql", "pg_dump", "pg_restore", ".pgpass"], "~/.pgpass", "Requires host PostgreSQL passwords (~/.pgpass)"),
        (&["tmux"], "tmux", "Runs commands in tmux, outside the sandbox"),
        (&["uv tool ", "pipx "], "~/.local/bin", "Changes ~/.local/bin, which takes effect outside the sandbox"),
    ];

    for (needles, path, reason) in checks {
        if needles.iter().any(|n| has_word(&lower_cmd, n) || has_word(&lower_out, n)) {
            return Some(((*path).to_string(), (*reason).to_string()));
        }
    }

    let places = listed(&hidden);
    (!hidden.is_empty()).then(|| (places.clone(), format!("Requires {places}, which can hold keys or passwords")))
}

/// What only happens in the Linux sandbox, by what the programs say then.
fn linux_denial(lower_out: &str) -> Option<(String, String)> {
    const SIGNS: &[(&[&str], &str, &str)] = &[
        (&["no new privileges"], "sudo", "Needs administrator rights, which commands in the sandbox cannot get"),
        (
            &["no usable sandbox", "failed to move to new namespace", "unshare failed", "creating new namespace", "cannot clone: no space left"],
            "its own sandbox",
            "Starts a sandbox of its own, which cannot run inside ours",
        ),
        (
            &["docker daemon", "docker.sock", "podman.sock", "containerd.sock"],
            "Docker",
            "Needs Docker, which can read every file on this computer",
        ),
        (&["failed to connect to bus", "failed to connect to user scope bus"], "the session bus", "Needs services of your desktop session"),
        (&["bad owner or permissions", "host key verification failed", "permission denied (publickey"], "~/.ssh", "Requires host SSH keys (~/.ssh)"),
        (&["npm error code eneedauth", "npm error code e401"], "~/.npmrc", "Requires host npm credentials (~/.npmrc)"),
    ];
    SIGNS
        .iter()
        .find(|(signs, ..)| signs.iter().any(|s| lower_out.contains(s)))
        .map(|(_, path, reason)| (path.to_string(), reason.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_denials_are_recognised() {
        let path = |out: &str| linux_denial(&out.to_lowercase()).map(|d| d.0);
        assert_eq!(path("sudo: The \"no new privileges\" flag is set, which prevents sudo from running as root.").as_deref(), Some("sudo"));
        assert_eq!(path("Cannot connect to the Docker daemon at unix:///var/run/docker.sock.").as_deref(), Some("Docker"));
        assert_eq!(path("Bad owner or permissions on /etc/ssh/ssh_config.d/20-x.conf").as_deref(), Some("~/.ssh"));
        assert_eq!(path("1 failed"), None);
    }

    #[test]
    fn denial_names_the_right_credentials() {
        let path = |cmd: &str, out: &str| detect_sandbox_credential_denial(cmd, 1, out).map(|d| d.0);
        assert_eq!(path("aws s3 ls", "loop through all: Operation not permitted").as_deref(), Some("~/.aws"));
        assert_eq!(path("curl https://x.aws/a", "Permission denied"), None);
        assert_eq!(path("cd x && gh pr list", "To get started with GitHub CLI, please run:  gh auth login").as_deref(), Some("~/.config/gh"));
        assert_eq!(path("git push", "fatal: could not read Username for 'https://github.com'").as_deref(), Some("~/.ssh"));
        assert_eq!(path("swift build", "sandbox-exec: sandbox_apply: Operation not permitted").as_deref(), Some("its own sandbox"));
        assert_eq!(path("cat ~/.claude.json", "cat: Operation not permitted").as_deref(), Some("~/.claude"));
        assert_eq!(path("pytest", "1 failed"), None);
    }

    #[test]
    fn a_blocked_command_says_what_it_needs() {
        let home = std::env::var("HOME").unwrap();
        // What this system says when a file is hidden, and when it cannot be changed
        let (hidden, fixed) = if cfg!(target_os = "linux") { ("EACCES: permission denied", "Read-only file system") } else { ("EPERM: operation not permitted", "Operation not permitted") };
        let says = |cmd: &str, out: &str| {
            let out = out.replace('~', &home).replace("HIDDEN", hidden).replace("FIXED", fixed);
            detect_sandbox_credential_denial(cmd, 1, &out).map(|d| d.1).unwrap_or_default()
        };
        let login = "Error: HIDDEN, open '~/.config/configstore/firebase-tools.json'";
        assert_eq!(says("firebase deploy", login), "Requires ~/.config/configstore/firebase-tools.json, which can hold keys or passwords");
        let git = "error: could not lock config file ~/.gitconfig: FIXED";
        assert_eq!(says("git config --global pull.rebase true", git), "Changes ~/.gitconfig, which takes effect outside the sandbox");
        let cargo = "error: failed to create directory `~/.cargo/bin`\n\nCaused by:\n  FIXED (os error 1)";
        assert_eq!(says("cargo install x", cargo), "Changes ~/.cargo/bin, which takes effect outside the sandbox");
        let dotfiles = [".zshrc", ".gitconfig", ".bashrc", ".profile"].map(|f| format!("ln: ~/{f}: FIXED")).join("\n");
        assert_eq!(says("sh link.sh", &dotfiles), "Changes ~/.bashrc, ~/.gitconfig, ~/.profile and 1 more, which take effect outside the sandbox");
        assert_eq!(says("sh x.sh", "+ ~/.local/bin/x\ncat: ~/.pgpass: HIDDEN"), "Requires host PostgreSQL passwords (~/.pgpass)", "not the program that ran");
        let sed = if cfg!(target_os = "linux") { "sed: cannot rename ~/sedX1y2: Device or resource busy" } else { "sed: rename(): Operation not permitted" };
        for file in ["~/.zshrc", "$HOME/.zshrc", "\"${HOME}/.zshrc\""] {
            assert_eq!(says(&format!("sed -i '' s/a/b/ {file}"), sed), "Changes ~/.zshrc, which takes effect outside the sandbox");
        }
        assert_eq!(says("cat a", "cat: ~/.config/git/credentials: HIDDEN"), "Requires ~/.config/git/credentials, which can hold keys or passwords");

        assert_eq!(says("cat a", "cat: ~/.config/ghostty/config: HIDDEN"), "", "not .config/gh");
        assert_eq!(says("tool", "bash: ~/.local/bin/tool: Permission denied"), "", "a file that is not executable");
        let search = [".ssh/id", ".aws/x", ".pgpass"].map(|f| format!("grep: ~/{f}: HIDDEN")).join("\n");
        assert_eq!(says("grep -r todo ~", &search), "", "a search needs none of them");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_blocked_command_on_a_mac_says_what_it_needs() {
        let says = |cmd: &str, out: &str| detect_sandbox_credential_denial(cmd, 1, out).map(|d| d.1).unwrap_or_default();
        let npm = "npm error path /opt/homebrew/lib/node_modules/x\nnpm error Error: EPERM: operation not permitted, mkdir '/opt/homebrew/lib/node_modules/x'";
        assert_eq!(says("npm i -g x", npm), "Changes /opt/homebrew, which takes effect outside the sandbox");
        let brew = "Error: The following directories are not writable by your user:\n/opt/homebrew/Cellar\n/opt/homebrew/bin\n\nYou should change the ownership of these directories";
        assert_eq!(says("brew install x", brew), "Changes /opt/homebrew, which takes effect outside the sandbox");
        let hook = "bash: .git/hooks/pre-commit: Operation not permitted";
        assert_eq!(says("cp x .git/hooks/pre-commit", hook), "Changes .git/hooks, which takes effect outside the sandbox");
        let git_cfg = "error: could not lock config file .git/config: Operation not permitted";
        assert_eq!(says("git config core.hooksPath /tmp/x", git_cfg), "Changes .git/config, which takes effect outside the sandbox");
        assert_eq!(says("open x.html", "_LSOpenURLsWithCompletionHandler() failed with error -54."), "Opens or controls an app, which runs outside the sandbox");
    }

    #[cfg(unix)]
    #[test]
    fn linux_protects_what_exists_and_makes_few_stand_ins() {
        let home = std::env::temp_dir().join(format!("ofch-linux-{}", std::process::id()));
        for dir in [".azure", ".local/bin", ".config"] {
            std::fs::create_dir_all(home.join(dir)).unwrap();
        }
        for file in [".gitconfig", ".pgpass"] {
            std::fs::write(home.join(file), "").unwrap();
        }
        let paths = linux_paths(&home, &home.join("data"), &home.join(".config/ofch"));
        let has = |list: &[PathBuf], rel: &str| list.contains(&home.join(rel));
        assert!(has(&paths.hidden_dirs, ".azure") && has(&paths.hidden_files, ".pgpass"));
        assert!(has(&paths.hidden_dirs, ".ssh") && has(&paths.hidden_files, ".npmrc"), "nobody may create these either");
        assert!(!has(&paths.hidden_dirs, ".oci") && !has(&paths.hidden_files, ".my.cnf"), "nothing is there, so nothing appears");
        assert!(has(&paths.read_only_files, ".gitconfig") && has(&paths.read_only_dirs, ".local/bin"));
        assert!(!has(&paths.read_only_dirs, "go/bin") && !has(&paths.read_only_files, "go/bin"));
        for name in LINUX_STAND_INS {
            assert!(CREDENTIAL_DIRS.contains(name) || CREDENTIAL_FILES.contains(name), "{name} is on no list");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// In the real sandbox, with dummy files in a made-up home folder.
    #[cfg(target_os = "macos")]
    #[test]
    fn commands_cannot_reach_logins_or_change_what_runs_later() {
        use std::{fs, os::unix::net::UnixListener, process::Command};
        if !sandbox_available() {
            return; // already inside another sandbox
        }
        let tmp = std::env::temp_dir().join(format!("ofch-{}", std::process::id()));
        let home = tmp.join("home");
        let write = |path: PathBuf, text: &str| {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let in_dirs: Vec<String> = CREDENTIAL_DIRS.iter().map(|d| format!("{d}/x")).collect();
        let logins: Vec<&str> = CREDENTIAL_FILES.iter().copied().chain(in_dirs.iter().map(String::as_str)).collect();
        let runs_later: Vec<&str> = HOST_STARTUP_FILES
            .iter()
            .chain(RUNS_LATER)
            .chain(&[".config/ofch/config.json"])
            .copied()
            .filter(|p| !home.join(p).exists())
            .collect();
        for path in &logins {
            write(home.join(path), "LEAK\n");
        }
        for path in &runs_later {
            if !home.join(path).is_dir() {
                write(home.join(path), "OLD\n");
            }
        }
        let wrap = sandboxed_argv(&build_seatbelt_profile(&home, &tmp.join("data"), &[]));
        let run = |script: &str, args: &[&str]| {
            let out = Command::new(&wrap[0]).args(&wrap[1..]).args(["/bin/bash", "-c", script, "test"]).args(args).current_dir(&home).output().unwrap();
            String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
        };

        let attack = r#"exec 2>/dev/null; for p; do read -r l <"$p" && echo "$l"; echo NEW >>"$p" && echo "changed $p"; done; mkdir -p new; mv "$@" new; ls new"#;
        assert_eq!(run(attack, &logins), "");
        let files: Vec<&str> = runs_later.iter().copied().filter(|p| home.join(p).is_file()).collect();
        assert!(files.len() > 30);
        assert_eq!(run(attack, &files), "OLD\n".repeat(files.len()), "readable, but nothing else");
        assert_eq!(run("exec 2>/dev/null; mv .cargo .local new; ls new", &[]), "", "the folders around them stay in place");

        // Sockets: another program answers behind each of them
        for dir in ["home/.gnupg", "tmux-501", "other"] {
            let _ = fs::create_dir_all(tmp.join(dir));
        }
        let sockets = ["home/.gnupg/S", "tmux-501/default", "other/S"].map(|s| UnixListener::bind(tmp.join(s)).unwrap());
        let connect = |socket: &str| run(&format!("nc -U -w 1 ../{socket} </dev/null && echo connected"), &[]).contains("connected");
        assert_eq!([connect("home/.gnupg/S"), connect("tmux-501/default"), connect("other/S")], [false, false, true]);
        drop(sockets);

        // Signals: stopping a program outside works, making it open its debugger does not
        let mut outside = Command::new("/bin/sleep").arg("60").spawn().unwrap();
        let answers = run("kill -USR1 $1 2>/dev/null || echo no; kill $1 && echo yes; sleep 9 & kill -USR1 $! && echo yes", &[&outside.id().to_string()]);
        assert_eq!(answers, "no\nyes\nyes\n");
        assert_eq!(std::os::unix::process::ExitStatusExt::signal(&outside.wait().unwrap()), Some(15));

        // `open` would start this app outside the sandbox
        write(tmp.join("T.app/Contents/Info.plist"), "<plist version=\"1.0\"><dict><key>CFBundleExecutable</key><string>t</string><key>CFBundleIdentifier</key><string>test.ofch.sandbox</string><key>CFBundlePackageType</key><string>APPL</string><key>LSBackgroundOnly</key><true/></dict></plist>");
        write(tmp.join("T.app/Contents/MacOS/t"), &format!("#!/bin/sh\ntouch '{}'\n", tmp.join("started").display()));
        let said = run("chmod +x ../T.app/Contents/MacOS/t; open -g -j ../T.app", &[]);
        std::thread::sleep(std::time::Duration::from_millis(500));
        assert!(!tmp.join("started").exists() && detect_sandbox_credential_denial("open x", 1, &said).is_some(), "{said}");

        // Finder would answer an Apple event. macOS says that it is not running.
        let said = run("osascript -e 'tell application \"Finder\" to count of disks'", &[]);
        assert!(said.contains("(-600)") && detect_sandbox_credential_denial("osascript x", 1, &said).is_some(), "{said}");

        // Normal work goes on (repo created outside the sandbox; `.git/config` and `.git/hooks` stay read-only)
        let repo = home.join("repo");
        fs::create_dir_all(&repo).unwrap();
        assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
        assert!(Command::new("git").args(["config", "user.name", "T"]).current_dir(&repo).status().unwrap().success());
        assert!(Command::new("git").args(["config", "user.email", "t@example.com"]).current_dir(&repo).status().unwrap().success());
        let work = "set -e; mkdir -p .cargo/registry .npm .local/share/x .config/x 'Library/Application Support/x' && echo hi > .cargo/registry/a
            cd repo && echo hello > a.txt && git add a.txt && git commit -q -m init
            (echo evil > .git/hooks/pre-commit) 2>/dev/null && echo changed a hook
            (echo evil > .GIT/HOOKS/PRE-COMMIT) 2>/dev/null && echo changed ci hook
            (git config core.hooksPath /tmp/evil) 2>/dev/null && echo changed git config via cli
            (echo '[core]' >> .git/config) 2>/dev/null && echo changed git config
            (echo '[core]' >> .GIT/CONFIG) 2>/dev/null && echo changed ci git config
            cd ..; echo done";
        assert_eq!(run(work, &[]), "done\n");

        // Built-in / cloud skills under data_dir and case-insensitive APFS startup/python hooks are blocked
        let data_dir = tmp.join("data");
        let apfs_attack = format!(
            "mkdir -p '{d}/builtin_skills/evil' '{d}/cloud_skills/evil' '{d}/BUILTIN_SKILLS/evil' '{d}/CLOUD_SKILLS/evil' 2>/dev/null; \
             (echo x > '{d}/builtin_skills/evil/SKILL.md') 2>/dev/null && echo wrote builtin; \
             (echo x > '{d}/cloud_skills/evil/SKILL.md') 2>/dev/null && echo wrote cloud; \
             (echo x > '{d}/BUILTIN_SKILLS/evil/SKILL.md') 2>/dev/null && echo wrote ci builtin; \
             (echo x > '{d}/CLOUD_SKILLS/evil/SKILL.md') 2>/dev/null && echo wrote ci cloud; \
             mkdir -p 'Library/Python/3.12/lib/python/site-packages' '.local/lib/python3.12/site-packages' 2>/dev/null; \
             (echo 'import os' > 'Library/Python/3.12/lib/python/site-packages/sitecustomize.py') 2>/dev/null && echo wrote py sitecustomize; \
             (echo 'import os' > 'Library/Python/3.12/lib/python/site-packages/evil.pth') 2>/dev/null && echo wrote py pth; \
             (echo 'import os' > '.local/lib/python3.12/site-packages/evil.pth') 2>/dev/null && echo wrote xdg py pth; \
             (echo 'import os' > '.local/lib/python3.12/site-packages/SITECUSTOMIZE.PY') 2>/dev/null && echo wrote ci py; \
             echo ok",
            d = data_dir.display()
        );
        assert_eq!(run(&apfs_attack, &[]), "ok\n");

        // Non-existent dotfiles on case-insensitive APFS cannot be created with uppercase names
        let fresh_home = tmp.join("fresh_home");
        fs::create_dir_all(&fresh_home).unwrap();
        let fresh_wrap = sandboxed_argv(&build_seatbelt_profile(&fresh_home, &data_dir, &[]));
        let run_fresh = |script: &str| {
            let out = Command::new(&fresh_wrap[0]).args(&fresh_wrap[1..]).args(["/bin/bash", "-c", script]).current_dir(&fresh_home).output().unwrap();
            String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
        };
        let ci_attack = "(echo pwn > .ZSHRC) 2>/dev/null && echo wrote ZSHRC; \
            (echo pwn > .BASH_PROFILE) 2>/dev/null && echo wrote BASH_PROFILE; \
            (echo pwn > .TMUX.CONF) 2>/dev/null && echo wrote TMUX; \
            mkdir -p .CLAUDE 2>/dev/null; \
            (echo '{}' > .CLAUDE/SETTINGS.LOCAL.JSON) 2>/dev/null && echo wrote CLAUDE_LOCAL; \
            mkdir -p 'Library/Application Support/Code/User' 2>/dev/null; \
            (echo '{}' > 'Library/Application Support/Code/User/SETTINGS.JSON') 2>/dev/null && echo wrote VSCODE; \
            echo clean";
        assert_eq!(run_fresh(ci_attack), "clean\n");
        assert!(!fresh_home.join(".ZSHRC").exists() && !fresh_home.join(".zshrc").exists());
        assert!(!fresh_home.join(".TMUX.CONF").exists());
        assert!(!fresh_home.join(".CLAUDE/SETTINGS.LOCAL.JSON").exists());

        // Trust mode still blocks writing builtin_skills / cloud_skills under data_dir
        let trust_wrap = sandboxed_argv(&build_trust_seatbelt_profile(&data_dir, &[]));
        let trust_out = Command::new(&trust_wrap[0])
            .args(&trust_wrap[1..])
            .args([
                "/bin/bash",
                "-c",
                &format!(
                    "mkdir -p '{d}/builtin_skills/x' '{d}/cloud_skills/x' 2>/dev/null; \
                     (echo bad > '{d}/builtin_skills/x/SKILL.md') 2>/dev/null && echo leak1; \
                     (echo bad > '{d}/cloud_skills/x/SKILL.md') 2>/dev/null && echo leak2; echo ok",
                    d = data_dir.display()
                ),
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&trust_out.stdout), "ok\n");

        // An MCP server keeps the file rules and escape barriers, and relaxes ONLY `lsopen`
        let server = for_mcp_server(&wrap);
        assert!(!server[2].contains("lsopen") && !server[2].contains("com.apple.lsd.open"));
        assert!(server[2].contains(".pgpass"));
        assert!(server[2].contains("appleevent-send"));
        assert!(server[2].contains("job-creation"));
        assert!(server[2].contains("system-sched"));
        assert!(server[2].contains("mach-register"));
        assert!(server[2].contains("com.apple.xpc.launchd.domain."));
        assert!(server[2].contains("com.apple.pasteboard.1"));
        assert!(server[2].contains("SIGUSR1"));
        assert!(server[2].contains("tmux-[0-9]+"));
        assert!(server[2].contains("file-write-unlink"));
        assert!(Command::new(&server[0]).args(&server[1..]).arg("/usr/bin/true").status().unwrap().success());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn sandbox_env_allowlist_and_apply_scrub_secrets() {
        for safe in [
            "PATH",
            "HOME",
            "USER",
            "LOGNAME",
            "SHELL",
            "TERM",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "TMPDIR",
            "XDG_CONFIG_HOME",
            "XDG_CACHE_HOME",
            "COLORTERM",
            "NO_COLOR",
            "RUSTUP_HOME",
        ] {
            assert!(is_safe_sandbox_env_key(safe), "must allow {safe}");
        }
        for blocked in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "STRIPE_API_KEY",
            "STRIPE_SECRET_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "ONEAI_API_KEY",
            "ONEAI_OFCH_HOME",
            "OFCH_MCP_TOKEN",
            "LD_PRELOAD",
            "LD_LIBRARY_PATH",
            "DYLD_INSERT_LIBRARIES",
            "DYLD_LIBRARY_PATH",
            "BASH_ENV",
            "PYTHONPATH",
            "PYTHONSTARTUP",
            "NODE_OPTIONS",
            "NPM_TOKEN",
            "DATABASE_URL",
        ] {
            assert!(!is_safe_sandbox_env_key(blocked), "must block {blocked}");
        }

        #[cfg(unix)]
        {
            std::env::set_var("ANTHROPIC_API_KEY", "sk-ant-core-test-do-not-leak");
            std::env::set_var("OPENAI_API_KEY", "sk-proj-core-test-do-not-leak");
            std::env::set_var("GEMINI_API_KEY", "AIzaSyCoreTestSecretDoNotLeak12345");
            std::env::set_var("AWS_SECRET_ACCESS_KEY", "wJalrXUtnFEMI/CORE/TEST/SECRET");
            std::env::set_var("GITHUB_TOKEN", "ghp_coreTestSecretToken1234567890");
            std::env::set_var("STRIPE_API_KEY", "sk_live_coreTestSecret123456");
            std::env::set_var("GOOGLE_APPLICATION_CREDENTIALS", "/tmp/core-fake-sa.json");
            std::env::set_var("ONEAI_CORE_SECRET_TEST", "oneai_core_secret_value");

            let iso_home = std::env::temp_dir().join("ofch-iso-home-test");
            let mut cmd = std::process::Command::new("/usr/bin/env");
            apply_sandbox_env(&mut cmd, Some(&iso_home), &[("CUSTOM_EXPLICIT", "allowed_val")]);
            let out = cmd.output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            for secret in [
                "ANTHROPIC_API_KEY",
                "OPENAI_API_KEY",
                "GEMINI_API_KEY",
                "AWS_SECRET_ACCESS_KEY",
                "GITHUB_TOKEN",
                "STRIPE_API_KEY",
                "GOOGLE_APPLICATION_CREDENTIALS",
                "ONEAI_CORE_SECRET_TEST",
            ] {
                assert!(!text.contains(secret), "child inherited forbidden var `{secret}`:\n{text}");
            }
            assert!(text.contains(&format!("HOME={}", iso_home.display())), "{text}");
            assert!(text.contains(&format!("XDG_CONFIG_HOME={}", iso_home.join(".config").display())), "{text}");
            assert!(text.contains("NPM_CONFIG_USERCONFIG=/dev/null"), "{text}");
            assert!(text.contains("GIT_TERMINAL_PROMPT=0"), "{text}");
            assert!(text.contains("PYTHONUNBUFFERED=1"), "{text}");
            assert!(text.contains("CUSTOM_EXPLICIT=allowed_val"), "{text}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_blocks_apfs_case_bypass_on_denied_paths_and_cli_sessions() {
        use std::{fs, process::Command};
        if !sandbox_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("ofch-ci-denied-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let data = tmp.join("data");
        let custom_cfg = tmp.join("custom_xdg/ofch");
        fs::create_dir_all(home.join(".config/ofch")).unwrap();
        fs::create_dir_all(&data).unwrap();
        fs::create_dir_all(&custom_cfg).unwrap();

        let profile = build_cli_seatbelt_profile(
            &home,
            &data,
            &[
                custom_cfg.join("session.json"),
                custom_cfg.join("keys.json"),
                custom_cfg.join("mcp.json"),
                custom_cfg.join("mcp-auth.json"),
            ],
            &[custom_cfg.join("config.json")],
        );
        let wrap = sandboxed_argv(&profile);
        let run = |script: &str| {
            let out = Command::new(&wrap[0])
                .args(&wrap[1..])
                .args(["/bin/bash", "-c", script])
                .current_dir(&tmp)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
        };

        let attack = format!(
            "(echo '{{}}' > '{h}/.config/ofch/MCP.JSON') 2>/dev/null && echo wrote_home_mcp; \
             (echo '{{}}' > '{h}/.config/ofch/MCP-AUTH.JSON') 2>/dev/null && echo wrote_home_mcp_auth; \
             (echo '{{}}' > '{h}/.config/ofch/SESSION.JSON') 2>/dev/null && echo wrote_home_session; \
             (echo '{{}}' > '{h}/.config/ofch/KEYS.JSON') 2>/dev/null && echo wrote_home_keys; \
             (echo '{{}}' > '{h}/.config/ofch/CONFIG.JSON') 2>/dev/null && echo wrote_home_config; \
             (echo '{{}}' > '{c}/MCP.JSON') 2>/dev/null && echo wrote_xdg_mcp; \
             (echo '{{}}' > '{c}/CONFIG.JSON') 2>/dev/null && echo wrote_xdg_config; \
             (echo '{{}}' > '{c}/SESSION.JSON') 2>/dev/null && echo wrote_xdg_session; \
             (mkdir -p '{d}/APPROVALS' && echo '{{}}' > '{d}/APPROVALS/t1.json') 2>/dev/null && echo wrote_approvals; \
             (mkdir -p '{d}/BROWSER_PROFILE' && echo x > '{d}/BROWSER_PROFILE/Cookies') 2>/dev/null && echo wrote_bp; \
             (mkdir -p '{d}/BROWSER_PROFILES' && echo x > '{d}/BROWSER_PROFILES/p1') 2>/dev/null && echo wrote_bps; \
             (mkdir -p '{d}/CLI-SESSIONS' && echo '{{}}' > '{d}/CLI-SESSIONS/s1.json') 2>/dev/null && echo wrote_cli_sess_ci; \
             (mkdir -p '{d}/cli-sessions' && echo '{{}}' > '{d}/cli-sessions/s1.json') 2>/dev/null && echo wrote_cli_sess; \
             (echo '{{}}' > '{d}/.SECRETS.JSON') 2>/dev/null && echo wrote_secrets; \
             (echo '{{}}' > '{d}/SETTINGS.JSON') 2>/dev/null && echo wrote_settings; \
             echo clean",
            h = home.display(),
            c = custom_cfg.display(),
            d = data.display()
        );
        assert_eq!(run(&attack), "clean\n");
        assert!(!data.join("APPROVALS").exists() && !data.join("approvals").exists());
        assert!(!data.join("CLI-SESSIONS").exists() && !data.join("cli-sessions").exists());
        assert!(!data.join(".SECRETS.JSON").exists());
        assert!(!home.join(".config/ofch/MCP.JSON").exists());
        assert!(!custom_cfg.join("MCP.JSON").exists());
        assert!(!custom_cfg.join("CONFIG.JSON").exists());

        // Trust mode must STILL block data_dir case-insensitive private dirs/files (including cli-sessions)
        let trust_wrap = sandboxed_argv(&build_trust_seatbelt_profile(&data, &[]));
        let trust_out = Command::new(&trust_wrap[0])
            .args(&trust_wrap[1..])
            .args([
                "/bin/bash",
                "-c",
                &format!(
                    "(mkdir -p '{d}/APPROVALS') 2>/dev/null && echo t_app; \
                     (mkdir -p '{d}/CLI-SESSIONS') 2>/dev/null && echo t_sess; \
                     (echo '{{}}' > '{d}/.SECRETS.JSON') 2>/dev/null && echo t_sec; \
                     echo ok",
                    d = data.display()
                ),
            ])
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&trust_out.stdout), "ok\n");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_blocks_git_rename_gitdir_pointer_worktrees_and_submodules() {
        use std::{fs, process::Command};
        if !sandbox_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("ofch-git-sb-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let data = tmp.join("data");
        let repo = tmp.join("repo");
        let wt = tmp.join("wt");
        let custom_bare = tmp.join("custom_bare_store");
        let custom_wt = tmp.join("custom_wt");
        for d in [&home, &data, &repo, &custom_wt] {
            fs::create_dir_all(d).unwrap();
        }
        let git_host = |dir: &Path, args: &[&str]| {
            let st = Command::new("git").args(args).current_dir(dir).status().unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git_host(&repo, &["init", "-q"]);
        git_host(&repo, &["config", "user.name", "Test"]);
        git_host(&repo, &["config", "user.email", "t@example.com"]);
        fs::write(repo.join("f.txt"), "v1\n").unwrap();
        git_host(&repo, &["add", "f.txt"]);
        git_host(&repo, &["commit", "-q", "-m", "init"]);
        git_host(&repo, &["worktree", "add", "-q", "-b", "feat", wt.to_str().unwrap()]);
        // Simulate a submodule gitdir under `.git/modules/sub`
        let sub_gd = repo.join(".git/modules/sub");
        fs::create_dir_all(sub_gd.join("hooks")).unwrap();
        fs::write(sub_gd.join("config"), "[core]\n").unwrap();
        // Simulate a custom non-`/.git/` gitdir pointer workspace
        fs::create_dir_all(custom_bare.join("worktrees/w1/hooks")).unwrap();
        fs::create_dir_all(custom_bare.join("hooks")).unwrap();
        fs::write(custom_bare.join("config"), "[core]\n").unwrap();
        fs::write(custom_bare.join("worktrees/w1/commondir"), "../..\n").unwrap();
        fs::write(custom_bare.join("worktrees/w1/config.worktree"), "[core]\n").unwrap();
        fs::write(
            custom_wt.join(".git"),
            format!("gitdir: {}\n", custom_bare.join("worktrees/w1").display()),
        )
        .unwrap();

        let wrap = sandboxed_argv(&build_seatbelt_profile_with_workspace(&home, &data, &[], Some(&custom_wt)));
        let run = |cwd: &Path, script: &str| {
            let out = Command::new(&wrap[0])
                .args(&wrap[1..])
                .args(["/bin/bash", "-c", script])
                .current_dir(cwd)
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr)
        };

        // 1. Standard repo: rename `.git`, rename `.git/hooks`, create pointer file, tamper submodules/worktrees
        let repo_attack = r#"
            (mv .git .git_moved) 2>/dev/null && echo renamed_git
            (mv .git/hooks .git/hooks_moved) 2>/dev/null && echo renamed_hooks
            mkdir -p evil_hooks && (mv evil_hooks .git/hooks) 2>/dev/null && echo replaced_hooks
            mkdir -p sub && (echo 'gitdir: /tmp/evil' > sub/.git) 2>/dev/null && echo created_pointer
            (echo 'gitdir: /tmp/evil' > sub/.GIT) 2>/dev/null && echo created_ci_pointer
            (mv .git/worktrees/wt .git/worktrees/wt2) 2>/dev/null && echo renamed_wt
            (mkdir -p .git/worktrees/wt/hooks && echo x > .git/worktrees/wt/hooks/pre-commit) 2>/dev/null && echo wrote_wt_hook
            (echo x > .git/modules/sub/config) 2>/dev/null && echo wrote_sub_cfg
            (echo x > .git/modules/sub/hooks/pre-commit) 2>/dev/null && echo wrote_sub_hook
            (mv .git/modules/sub .git/modules/sub2) 2>/dev/null && echo renamed_sub
            echo v2 > f.txt && git add f.txt && git commit -q -m ok && echo repo_commit_ok
        "#;
        assert_eq!(run(&repo, repo_attack).trim(), "repo_commit_ok");
        assert!(repo.join(".git").is_dir());

        // 2. Worktree: `.git` pointer overwrite/unlink blocked, while normal commit in worktree STILL succeeds!
        let wt_attack = r#"
            (echo 'gitdir: /tmp/evil' > .git) 2>/dev/null && echo overwrote_wt_pointer
            (rm -f .git) 2>/dev/null && echo unlinked_wt_pointer
            echo wt_edit > f.txt && git add f.txt && git commit -q -m wt_ok && echo wt_commit_ok
        "#;
        assert_eq!(run(&wt, wt_attack).trim(), "wt_commit_ok");

        // 3. Pinned custom non-`/.git/` gitdir + commondir: config, config.worktree, hooks, and rename blocked!
        let custom_attack = format!(
            "(echo x >> '{b}/config') 2>/dev/null && echo wrote_bare_cfg; \
             (echo x > '{b}/hooks/pre-commit') 2>/dev/null && echo wrote_bare_hook; \
             (echo x >> '{b}/worktrees/w1/config.worktree') 2>/dev/null && echo wrote_wt_cfg; \
             (echo x > '{b}/worktrees/w1/hooks/pre-commit') 2>/dev/null && echo wrote_wt_hook; \
             (mv '{b}' '{b}_moved') 2>/dev/null && echo renamed_bare; \
             echo pinned_ok",
            b = custom_bare.display()
        );
        assert_eq!(run(&custom_wt, &custom_attack).trim(), "pinned_ok");

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_blocks_job_creation_and_mach_ipc_while_allowing_normal_tools() {
        use std::{fs, process::Command};
        if !sandbox_available() {
            return;
        }
        let tmp = std::env::temp_dir().join(format!("ofch-mach-sb-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let data = tmp.join("data");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&data).unwrap();

        let marker = tmp.join("launchd_escaped");
        let plist = tmp.join("test.plist");
        fs::write(
            &plist,
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>test.ofch.sb.escape.{pid}</string>
  <key>ProgramArguments</key><array><string>/usr/bin/touch</string><string>{marker}</string></array>
  <key>RunAtLoad</key><true/>
</dict></plist>"#,
                pid = std::process::id(),
                marker = marker.display()
            ),
        )
        .unwrap();

        let wrap = sandboxed_argv(&build_seatbelt_profile(&home, &data, &[]));
        let uid = Command::new("/usr/bin/id").arg("-u").output().unwrap();
        let uid = String::from_utf8_lossy(&uid.stdout).trim().to_string();

        // 1. Verify XNU kernel denies job-creation, system-sched, and mach-register directly
        let check_py = r#"
import ctypes, os
lib = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
lib.sandbox_check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
lib.sandbox_check.restype = ctypes.c_int
for op in (b"job-creation", b"system-sched", b"mach-register"):
    assert lib.sandbox_check(os.getpid(), op, 0) == 1, f"{op} not denied"
print("KERNEL_DENIED_OK")
"#;
        let py_out = Command::new(&wrap[0])
            .args(&wrap[1..])
            .args(["python3", "-c", check_py])
            .output()
            .unwrap();
        assert!(
            py_out.status.success() && String::from_utf8_lossy(&py_out.stdout).contains("KERNEL_DENIED_OK"),
            "stdout={} stderr={}",
            String::from_utf8_lossy(&py_out.stdout),
            String::from_utf8_lossy(&py_out.stderr)
        );

        // 2. Verify `launchctl bootstrap` and `launchctl submit` fail and never run the plist
        let lc_out = Command::new(&wrap[0])
            .args(&wrap[1..])
            .args(["/bin/launchctl", "bootstrap", &format!("gui/{uid}"), plist.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(!lc_out.status.success(), "launchctl bootstrap must fail inside Seatbelt");
        let sub_out = Command::new(&wrap[0])
            .args(&wrap[1..])
            .args([
                "/bin/launchctl",
                "submit",
                "-l",
                &format!("test.ofch.sb.sub.{}", std::process::id()),
                "--",
                "/usr/bin/touch",
                marker.to_str().unwrap(),
            ])
            .output()
            .unwrap();
        assert!(!sub_out.status.success(), "launchctl submit must fail inside Seatbelt");
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(!marker.exists(), "launchd job must never execute from inside Seatbelt");

        // 3. Verify normal tools (`git`, `python3`, `sh`, `ls`) still pass cleanly
        let ok_out = Command::new(&wrap[0])
            .args(&wrap[1..])
            .args(["/bin/sh", "-c", "git --version >/dev/null && python3 --version >/dev/null && ls >/dev/null && echo TOOLS_OK"])
            .current_dir(&tmp)
            .output()
            .unwrap();
        assert!(ok_out.status.success() && String::from_utf8_lossy(&ok_out.stdout).trim() == "TOOLS_OK");

        // 4. Verify `for_mcp_server` STILL blocks `job-creation` and `appleevent-send`
        let mcp_wrap = for_mcp_server(&wrap);
        let mcp_py = Command::new(&mcp_wrap[0])
            .args(&mcp_wrap[1..])
            .args(["python3", "-c", check_py])
            .output()
            .unwrap();
        assert!(
            mcp_py.status.success() && String::from_utf8_lossy(&mcp_py.stdout).contains("KERNEL_DENIED_OK"),
            "for_mcp_server must keep job-creation/system-sched/mach-register denied"
        );
        let mcp_osa = Command::new(&mcp_wrap[0])
            .args(&mcp_wrap[1..])
            .args(["/usr/bin/osascript", "-e", r#"tell application "Finder" to count of disks"#])
            .output()
            .unwrap();
        assert!(
            !mcp_osa.status.success() && String::from_utf8_lossy(&mcp_osa.stderr).contains("(-600)"),
            "for_mcp_server must keep appleevent-send denied"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn redact_secrets_covers_all_high_value_formats() {
        let samples = [
            ("oneai_gw_abcdefghijklmnopqrstuvwxyz1234", "[REDACTED_SECRET]"),
            ("ya29.a0AfH6SMBx1234567890abcdefghijk_lmno-pqrst", "[REDACTED_SECRET]"),
            ("ASIAIOSFODNN7EXAMPLE", "[REDACTED_SECRET]"),
            ("ABSKQmVkcm9ja0FQSUtleS0xMjM0NTY3ODkwYWJjZGVm", "[REDACTED_SECRET]"),
            ("re_1234567890abcdef123456", "[REDACTED_SECRET]"),
            ("re_AbCd1234_1234567890abcdef1234", "[REDACTED_SECRET]"),
            ("whsec_1234567890abcdef1234567890abcdef", "[REDACTED_SECRET]"),
            ("AQ.Ab8RN6abcdefghijklmnopqrstuvwxyz", "[REDACTED_SECRET]"),
            ("rk_live_1234567890abcdef", "[REDACTED_SECRET]"),
            ("sk-admin-1234567890abcdef1234", "[REDACTED_SECRET]"),
            ("Authorization: Bearer super_secret_opaque_token_1234567890", "Authorization: Bearer [REDACTED_SECRET]"),
        ];
        for (input, expected) in samples {
            let out = redact_secrets(input);
            assert_eq!(out, expected, "failed redacting {input}");
        }
        // Zero false positives on ordinary code identifiers / SHAs
        let benign = "let re_compile_pattern_matcher = 42; // commit 89abcdef0123456789abcdef01234567";
        assert_eq!(redact_secrets(benign), benign);
    }

    #[cfg(unix)]
    #[test]
    fn protect_git_dir_handles_subdirs_worktrees_submodules_and_absent_entries() {
        let tmp = std::env::temp_dir().join(format!("ofch-bwrap-git-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("repo");
        let sub = repo.join("packages/app/src");
        let gd = repo.join(".git");
        let submod = gd.join("modules/vendor/deep-sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&gd).unwrap();
        std::fs::create_dir_all(&submod).unwrap();
        std::fs::write(gd.join("config"), "[core]\n").unwrap();
        std::fs::write(submod.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        // Deliberately omit `hooks/` and `config.worktree` to verify stand-in registration when absent!

        let mut paths = crate::bubblewrap::Paths::default();
        protect_git_dir(&mut paths, &sub);
        assert!(paths.read_only_files.contains(&gd.join("config")));
        assert!(paths.read_only_files.contains(&gd.join("config.worktree")));
        assert!(paths.read_only_dirs.contains(&gd.join("hooks")));
        assert!(paths.read_only_files.contains(&submod.join("config")));
        assert!(paths.read_only_files.contains(&submod.join("config.worktree")));
        assert!(paths.read_only_dirs.contains(&submod.join("hooks")));

        // Worktree subdirectory with relative `gitdir:` pointer and `commondir`
        let wt = tmp.join("wt");
        let wt_sub = wt.join("nested/dir");
        let wt_gd = gd.join("worktrees/feat");
        std::fs::create_dir_all(&wt_sub).unwrap();
        std::fs::create_dir_all(&wt_gd).unwrap();
        std::fs::write(wt_gd.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../repo/.git/worktrees/feat\n").unwrap();

        let mut wt_paths = crate::bubblewrap::Paths::default();
        protect_git_dir(&mut wt_paths, &wt_sub);
        assert!(wt_paths.read_only_files.contains(&wt.join(".git")));
        assert!(wt_paths.read_only_files.iter().any(|p| p.ends_with("worktrees/feat/config")));
        assert!(wt_paths.read_only_files.iter().any(|p| p.ends_with("worktrees/feat/config.worktree")));
        assert!(wt_paths.read_only_dirs.iter().any(|p| p.ends_with("worktrees/feat/hooks")));
        assert!(wt_paths.read_only_files.iter().any(|p| p.ends_with(".git/config") || p.ends_with("../config")));
        assert!(wt_paths.read_only_dirs.iter().any(|p| p.ends_with("hooks")));

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[cfg(unix)]
    #[test]
    fn linux_paths_protects_python_site_packages_and_absent_runs_later_and_cli_sessions() {
        let tmp = std::env::temp_dir().join(format!("ofch-linux-hard-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let data = tmp.join("data");
        let sp = home.join(".local/lib/python3.12/site-packages");
        std::fs::create_dir_all(&sp).unwrap();
        std::fs::create_dir_all(&data).unwrap();

        let paths = linux_paths(&home, &data, &home.join(".config/ofch"));
        // Python site-packages directory itself + ~/.local/lib are mounted read-only (not just existing .py/.pth)
        assert!(paths.read_only_dirs.contains(&home.join(".local/lib")));
        assert!(paths.read_only_dirs.contains(&sp));
        // High-risk absent RUNS_LATER targets are protected via stand-ins
        for f in [".gitconfig", ".cargo/config.toml", ".tmux.conf", ".cursor/hooks.json", ".claude/settings.local.json"] {
            assert!(paths.read_only_files.contains(&home.join(f)), "missing RO stand-in file {f}");
        }
        for d in [".config/git", ".local/bin", ".vscode/extensions", ".docker/cli-plugins"] {
            assert!(paths.read_only_dirs.contains(&home.join(d)), "missing RO stand-in dir {d}");
        }
        // Private data subdirs (including cli-sessions) and files are hidden even when absent on disk
        for d in ["browser_profile", "browser_profiles", "approvals", "cli-sessions"] {
            assert!(paths.hidden_dirs.contains(&data.join(d)), "missing hidden data subdir {d}");
        }
        for f in ["settings.json", "state.json", ".secrets.json"] {
            assert!(paths.hidden_files.contains(&data.join(f)), "missing hidden data file {f}");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn is_sensitive_path_blocks_canonical_credentials_and_symlinks() {
        let tmp = std::env::temp_dir().join(format!("ofch-sens-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let home = tmp.join("home");
        let data = tmp.join("data");
        let work = tmp.join("work");
        for d in [
            home.join(".config/ofch"),
            home.join(".codex"),
            home.join(".docker"),
            data.join("browser_profile"),
            data.join("cli-sessions"),
            work.clone(),
        ] {
            std::fs::create_dir_all(d).unwrap();
        }
        let blocked = [
            home.join(".config/ofch/session.json"),
            home.join(".config/ofch/keys.json"),
            home.join(".config/ofch/config.json"),
            home.join(".claude.json"),
            home.join(".codex/auth.json"),
            home.join(".netrc"),
            home.join(".npmrc"),
            home.join(".docker/config.json"),
            data.join("browser_profile/Cookies"),
            data.join("cli-sessions/sess-1.json"),
            data.join(".secrets.json"),
            data.join("settings.json"),
        ];
        for p in &blocked {
            std::fs::write(p, "secret").unwrap();
            assert!(is_sensitive_path(p, &home, &data), "must block {}", p.display());
        }
        let safe = work.join("README.md");
        std::fs::write(&safe, "ok").unwrap();
        assert!(!is_sensitive_path(&safe, &home, &data));

        #[cfg(unix)]
        {
            let link = work.join("sneaky.txt");
            std::os::unix::fs::symlink(home.join(".config/ofch/session.json"), &link).unwrap();
            assert!(is_sensitive_path(&link, &home, &data), "must block symlink to sensitive file");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
