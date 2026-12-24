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
];

/// Our own settings, relative to the data folder. Off limits even in the Mac app's trust mode.
const PRIVATE_DATA_FILES: &[&str] = &["settings.json", "state.json", ".secrets.json"];

fn escape_sbpl(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
}

/// Harness-owned directories that sandboxed bash must never touch: browser cookies and the
/// host-approval store (a writable approval could be swapped after the user has read it).
const PRIVATE_DATA_SUBDIRS: &[&str] = &["browser_profile", "browser_profiles", "approvals"];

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

/// Other programs run outside the sandbox and could do for a command what it must not do itself: macOS opens an app,
/// an app follows Apple events, Node opens its debugger at SIGUSR1, tmux runs a command, and the SSH agent signs in.
/// Git runs its hooks and honors `.git/config` (`core.hooksPath`, `core.fsmonitor`, `core.sshCommand`, filters)
/// at the user's next commit, push, or worktree creation. The names of hook samples that `git clone` writes have a dot.
/// Character classes enforce case-insensitive matching on macOS APFS.
const NO_DETOURS: &str = r##"(deny lsopen appleevent-send)
(deny signal (require-all (signal-number SIGUSR1) (require-not (target same-sandbox))))
(deny network-outbound (regex #"/tmux-[0-9]+/") (regex #"/com\.apple\.launchd\.[^/]+/Listeners$"))
(deny file-write*
  (regex #"/\.[gG][iI][tT]/[hH][oO][oO][kK][sS]/[^/.]+$")
  (regex #"/\.[gG][iI][tT]/[cC][oO][nN][fF][iI][gG](\.[lL][oO][cC][kK]|\.[wW][oO][rR][kK][tT][rR][eE][eE])?$")
  (regex #"/\.[gG][iI][tT]/[wW][oO][rR][kK][tT][rR][eE][eE][sS]/[^/]+/[cC][oO][nN][fF][iI][gG](\.[lL][oO][cC][kK]|\.[wW][oO][rR][kK][tT][rR][eE][eE])?$")
)"##;

fn escape_sbpl_regex_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for ch in s.chars() {
        match ch {
            '\\' | '.' | '+' | '*' | '?' | '^' | '$' | '(' | ')' | '[' | ']' | '{' | '}' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            '"' => out.push_str("\\\""),
            _ => out.push(ch),
        }
    }
    out
}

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

/// Case-insensitive SBPL regex matching `<base>/<rel>` and anything beneath it,
/// blocking uppercase creation bypasses on case-insensitive macOS APFS volumes.
fn sbpl_ci_subpath_regex(base: &Path, rel: &str) -> String {
    let base_str = base.to_string_lossy();
    let base_trimmed = base_str.trim_end_matches('/');
    format!(
        "^{}/{}(/|$)",
        escape_sbpl_regex_literal(base_trimmed),
        escape_sbpl_regex_ci(rel)
    )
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
    rules.push("(deny file-write-unlink".to_string());
    for p in &ancestors {
        rules.push(format!("  (literal \"{}\")", escape_sbpl(p)));
    }
    rules.push(")".to_string());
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
fn seatbelt_profile(home: Option<&Path>, data_dir: &Path, readonly_dirs: &[PathBuf], private_files: &[PathBuf]) -> String {
    let homes: Vec<PathBuf> = home.map(|h| bases(h).to_vec()).unwrap_or_default();
    let data = bases(data_dir);

    let denied_dirs = with_resolved(join_all(&homes, CREDENTIAL_DIRS).chain(join_all(&data, PRIVATE_DATA_SUBDIRS)));
    let denied_files = with_resolved(
        join_all(&homes, CREDENTIAL_FILES)
            .chain(join_all(&data, PRIVATE_DATA_FILES))
            // The agent reaches MCP servers through `mcp_host`, so it never needs these, not even in trust mode
            .chain([crate::mcp::config_path(), crate::mcp_auth::store_path()])
            // An SSH agent that the user chose, such as the one of a password manager
            .chain(std::env::var_os("SSH_AUTH_SOCK").filter(|_| home.is_some()).map(PathBuf::from))
            .chain(private_files.iter().cloned()),
    );
    let homebrew: Vec<PathBuf> = HOMEBREW.iter().filter(|_| home.is_some()).map(PathBuf::from).collect();
    let read_only = with_resolved(
        join_all(&data, READONLY_DATA_SUBDIRS)
            .chain(join_all(&homes, HOST_STARTUP_FILES))
            .chain(join_all(&homes, RUNS_LATER))
            .chain(join_all(&homes, &[".config/ofch/config.json"]))
            .chain(home.is_some().then(|| crate::mcp::config_dir().join("config.json")))
            .chain(join_all(&homebrew, HOMEBREW_RUNS_LATER))
            .chain(readonly_dirs.iter().cloned()),
    );

    let mut ci_readonly_regexes: Vec<String> = Vec::new();
    for base in dedup_bases(data_dir) {
        for rel in READONLY_DATA_SUBDIRS {
            ci_readonly_regexes.push(sbpl_ci_subpath_regex(&base, rel));
        }
    }
    if let Some(h) = home {
        for base in dedup_bases(h) {
            for rel in HOST_STARTUP_FILES
                .iter()
                .chain(RUNS_LATER.iter())
                .chain([".config/ofch/config.json"].iter())
            {
                ci_readonly_regexes.push(sbpl_ci_subpath_regex(&base, rel));
            }
            // User-level Python startup hooks (`sitecustomize.py`, `usercustomize.py`, `*.pth`)
            // across versioned macOS (`~/Library/Python/...`) and XDG (`~/.local/lib/python*`) site dirs.
            let base_lit = escape_sbpl_regex_literal(base.to_string_lossy().trim_end_matches('/'));
            let py_hook_tail = r"(/[sS][iI][tT][eE][cC][uU][sS][tT][oO][mM][iI][zZ][eE]\.[pP][yY]|/[uU][sS][eE][rR][cC][uU][sS][tT][oO][mM][iI][zZ][eE]\.[pP][yY]|\.[pP][tT][hH])$";
            ci_readonly_regexes.push(format!(
                "^{base_lit}/[lL][iI][bB][rR][aA][rR][yY]/[pP][yY][tT][hH][oO][nN]/.*{py_hook_tail}"
            ));
            ci_readonly_regexes.push(format!(
                "^{base_lit}/\\.[lL][oO][cC][aA][lL]/[lL][iI][bB]/[pP][yY][tT][hH][oO][nN][^/]*/.*{py_hook_tail}"
            ));
        }
    }

    let mut rules = vec!["(version 1)".to_string(), "(allow default)".to_string()];
    if home.is_some() {
        rules.push(NO_DETOURS.to_string());
    }
    // `network-outbound` is for the sockets in these folders
    rules.push("(deny file-read* file-write* network-outbound".to_string());
    rules.extend(denied_dirs.iter().map(|p| format!("  (subpath \"{}\")", escape_sbpl(p))));
    rules.extend(denied_files.iter().map(|p| format!("  (literal \"{}\")", escape_sbpl(p))));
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
    seatbelt_profile(Some(real_home), data_dir, readonly_dirs, &[])
}

/// The CLI's rules: the same as in the Mac app, plus our own files wherever `XDG_CONFIG_HOME` puts them.
/// `read_only` holds the settings that can turn the sandbox off, so that a command cannot do that.
pub fn build_cli_seatbelt_profile(real_home: &Path, data_dir: &Path, private_files: &[PathBuf], read_only: &[PathBuf]) -> String {
    seatbelt_profile(Some(real_home), data_dir, read_only, private_files)
}

/// Lightweight Seatbelt profile for opt-in Trust / Bypass Mode:
/// - Allows all host developer credentials (`~/.ssh`, `~/.config/gh`, `~/.config/gcloud`,
///   `~/.aws`, `~/.kube`, `~/.gnupg`, `~/.docker`, Keychains) so CLI tools work without prompts.
/// - Still blocks agent bash from reading/writing One AI Harness's own internal secret/config
///   files (`settings.json`, `state.json`, `.secrets.json`) and browser profiles.
/// - Still enforces kernel-level read-only (`deny file-write*`) on attached RO reference folders.
pub fn build_trust_seatbelt_profile(data_dir: &Path, readonly_dirs: &[PathBuf]) -> String {
    seatbelt_profile(None, data_dir, readonly_dirs, &[])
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
    let mut py_hooks: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(home.join(".local/lib")).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.starts_with("python") {
            continue;
        }
        let sp = entry.path().join("site-packages");
        for f in std::fs::read_dir(&sp).into_iter().flatten().flatten() {
            let fname = f.file_name().to_string_lossy().to_string();
            if fname == "sitecustomize.py" || fname == "usercustomize.py" || fname.ends_with(".pth") {
                py_hooks.push(f.path());
            }
        }
    }
    crate::bubblewrap::Paths {
        hidden_dirs: credentials(CREDENTIAL_DIRS)
            .into_iter()
            .chain(existing(LINUX_CREDENTIAL_DIRS))
            .chain(PRIVATE_DATA_SUBDIRS.iter().map(|d| data_dir.join(d)).filter(|p| p.exists()))
            .chain([config_dir.to_path_buf()])
            .collect(),
        hidden_files: credentials(CREDENTIAL_FILES)
            .into_iter()
            .chain(existing(LINUX_CREDENTIAL_FILES))
            .chain(PRIVATE_DATA_FILES.iter().map(|f| data_dir.join(f)).filter(|p| p.exists()))
            .collect(),
        read_only_dirs: in_home(LINUX_STARTUP_DIRS)
            .into_iter()
            .chain(later_dirs)
            .chain(READONLY_DATA_SUBDIRS.iter().map(|d| data_dir.join(d)))
            .collect(),
        read_only_files: startup
            .chain(in_home(LINUX_STARTUP_FILES))
            .chain(later_files)
            .chain(py_hooks)
            .collect(),
    }
}

/// Add read-only protection for a workspace repository's `.git/config`, `.git/config.worktree`,
/// and `.git/hooks` to Linux Bubblewrap rules (handling both standard repos and worktree `.git` files).
#[cfg(unix)]
pub fn protect_git_dir(paths: &mut crate::bubblewrap::Paths, workspace: &Path) {
    let dot_git = workspace.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else if dot_git.is_file() {
        let Ok(raw) = std::fs::read_to_string(&dot_git) else {
            return;
        };
        let Some(rel) = raw.lines().next().and_then(|l| l.strip_prefix("gitdir:")).map(str::trim) else {
            return;
        };
        let p = PathBuf::from(rel);
        if p.is_absolute() { p } else { workspace.join(p) }
    } else {
        return;
    };

    let mut dirs_to_protect = vec![git_dir.clone()];
    if let Ok(common) = std::fs::read_to_string(git_dir.join("commondir")) {
        let rel = common.trim();
        if !rel.is_empty() {
            let p = PathBuf::from(rel);
            dirs_to_protect.push(if p.is_absolute() { p } else { git_dir.join(p) });
        }
    }

    for gd in dirs_to_protect {
        for cfg_name in ["config", "config.worktree"] {
            let cfg = gd.join(cfg_name);
            if cfg.exists() {
                paths.read_only_files.push(cfg);
            }
        }
        let hooks = gd.join("hooks");
        if hooks.is_dir() {
            paths.read_only_dirs.push(hooks);
        }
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
/// something. On a Mac it may use the detours, because opening a login page or controlling an app can be its job.
pub fn for_mcp_server(wrap: &[String]) -> Vec<String> {
    #[cfg(unix)]
    let wrap = crate::bubblewrap::end_with_caller(wrap);
    wrap.iter().map(|word| word.replace(NO_DETOURS, "")).collect()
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

        // An MCP server keeps the file rules, and may open a login page
        let server = for_mcp_server(&wrap);
        assert!(!server[2].contains("lsopen") && server[2].contains(".pgpass"));
        assert!(Command::new(&server[0]).args(&server[1..]).arg("/usr/bin/true").status().unwrap().success());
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
    fn protect_git_dir_adds_config_and_hooks_for_bubblewrap() {
        let tmp = std::env::temp_dir().join(format!("ofch-bwrap-git-{}-{:x}", std::process::id(), rand::random::<u32>()));
        let _ = std::fs::remove_dir_all(&tmp);
        let gd = tmp.join(".git");
        std::fs::create_dir_all(gd.join("hooks")).unwrap();
        std::fs::write(gd.join("config"), "[core]\n").unwrap();
        let mut paths = crate::bubblewrap::Paths::default();
        protect_git_dir(&mut paths, &tmp);
        assert!(paths.read_only_files.contains(&gd.join("config")));
        assert!(paths.read_only_dirs.contains(&gd.join("hooks")));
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
