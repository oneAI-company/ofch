//! Sandbox rules and secret redaction, shared by the CLI and the Mac app. macOS has a sandbox of its own (Seatbelt),
//! and on Linux `bubblewrap` puts the same rules into practice.
//!
//! The sandbox starts from "everything is allowed" and takes away credentials, so builds and tests keep working.

use regex_lite::Regex;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";

/// Folders with credentials, relative to the home folder.
const CREDENTIAL_DIRS: &[&str] =
    &[".ssh", ".aws", ".gnupg", ".kube", ".config/gcloud", ".config/gh", "Library/Keychains"];

/// Files with credentials, relative to the home folder. The settings of other AI tools often hold API keys
/// and MCP tokens.
const CREDENTIAL_FILES: &[&str] = &[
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
    ".gemini/oauth_creds.json",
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

/// Path rules match by name, so renaming a PARENT of a protected path (`mv ~/.config ~/x`)
/// would move its contents out from under the rule. Deny renaming/removing every ancestor.
/// Creating and editing other files inside those directories is unaffected.
fn push_ancestor_rename_rules(rules: &mut Vec<String>, protected: &[&[std::path::PathBuf]]) {
    let mut ancestors: std::collections::BTreeSet<std::path::PathBuf> = std::collections::BTreeSet::new();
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
            .chain(private_files.iter().cloned()),
    );
    let read_only = with_resolved(
        join_all(&data, &["bin"])
            .chain(join_all(&homes, HOST_STARTUP_FILES))
            .chain(join_all(&homes, &["Library/LaunchAgents"]))
            .chain(readonly_dirs.iter().cloned()),
    );

    let mut rules = vec!["(version 1)".to_string(), "(allow default)".to_string(), "(deny file-read* file-write*".to_string()];
    rules.extend(denied_dirs.iter().map(|p| format!("  (subpath \"{}\")", escape_sbpl(p))));
    rules.extend(denied_files.iter().map(|p| format!("  (literal \"{}\")", escape_sbpl(p))));
    rules.push(")".to_string());
    rules.push("(deny file-write*".to_string());
    rules.extend(read_only.iter().map(|p| format!("  (subpath \"{}\")", escape_sbpl(p))));
    rules.push(")".to_string());
    push_ancestor_rename_rules(&mut rules, &[&denied_dirs, &denied_files, &read_only]);
    rules.join("\n")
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
const LINUX_CREDENTIAL_DIRS: &[&str] = &[".local/share/keyrings", ".local/share/kwalletd", ".password-store"];

/// More places on Linux that run programs outside the sandbox at the next login.
const LINUX_STARTUP_DIRS: &[&str] = &[".config/systemd", ".config/autostart", ".config/fish", ".config/environment.d"];
const LINUX_STARTUP_FILES: &[&str] = &[".bash_aliases", ".bash_logout", ".xprofile", ".xsessionrc"];

/// The CLI's rules on Linux. All of our own settings are off limits, because the CLI answers `ofch mcp` from outside.
#[cfg(unix)]
pub fn linux_paths(home: &Path, data_dir: &Path, config_dir: &Path) -> crate::bubblewrap::Paths {
    let has = |program: &str| ["/bin", "/usr/bin", "/usr/local/bin"].iter().any(|d| Path::new(d).join(program).exists());
    let in_home = |rels: &[&str]| rels.iter().map(|r| home.join(r)).collect::<Vec<_>>();
    // What does not exist gets an empty stand-in while `ofch` runs. Leave out what this system would never read.
    let existing = |rels: &[&str]| in_home(rels).into_iter().filter(|p| p.symlink_metadata().is_ok());
    let startup = in_home(HOST_STARTUP_FILES).into_iter().filter(|p| {
        let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
        p.symlink_metadata().is_ok() || (if name.starts_with(".z") { has("zsh") } else { name != ".bash_login" })
    });
    crate::bubblewrap::Paths {
        hidden_dirs: in_home(&CREDENTIAL_DIRS[..CREDENTIAL_DIRS.len() - 1]) // the last one is the Mac's keychain
            .into_iter()
            .chain(existing(LINUX_CREDENTIAL_DIRS))
            .chain(PRIVATE_DATA_SUBDIRS.iter().map(|d| data_dir.join(d)).filter(|p| p.exists()))
            .chain([config_dir.to_path_buf()])
            .collect(),
        hidden_files: in_home(CREDENTIAL_FILES).into_iter().chain(PRIVATE_DATA_FILES.iter().map(|f| data_dir.join(f)).filter(|p| p.exists())).collect(),
        read_only_dirs: in_home(LINUX_STARTUP_DIRS).into_iter().chain([data_dir.join("bin")]).collect(),
        read_only_files: startup.chain(in_home(LINUX_STARTUP_FILES)).collect(),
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
/// or JWTs printed inside tool output from ever entering transcripts or leaving the laptop.
pub fn redact_secrets(input: &str) -> String {
    static PATTERNS: OnceLock<Vec<Regex>> = OnceLock::new();
    let regexes = PATTERNS.get_or_init(|| {
        vec![
            Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
            Regex::new(r"\bsk-ant-[A-Za-z0-9_-]{18,}\b").unwrap(),
            Regex::new(r"\bsk-(?:proj-|svcacct-)?[A-Za-z0-9_-]{24,}\b").unwrap(),
            Regex::new(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})\b").unwrap(),
            Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
            Regex::new(r"\bAIza[0-9A-Za-z_-]{35}\b").unwrap(),
            Regex::new(r"\bsk_(?:live|test)_[0-9A-Za-z]{20,}\b").unwrap(),
            Regex::new(r"\bnpm_[A-Za-z0-9]{30,}\b").unwrap(),
            Regex::new(r"\bxox[baprs]-[0-9A-Za-z-]{10,}\b").unwrap(),
            Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\b").unwrap(),
        ]
    });

    let mut out = input.to_string();
    for re in regexes {
        out = re.replace_all(&out, "[REDACTED_SECRET]").into_owned();
    }
    out
}

/// `gh ` must not match inside `through `.
fn has_word(text: &str, needle: &str) -> bool {
    text.match_indices(needle).any(|(i, _)| {
        !needle.starts_with(|c: char| c.is_ascii_alphanumeric()) || !text[..i].ends_with(|c: char| c.is_alphanumeric())
    })
}

/// Detect when a sandboxed bash command failed because the sandbox blocked access
/// to host developer credentials (`~/.config/gcloud`, `~/.config/gh`, `~/.aws`, `~/.ssh`, etc.).
/// Returns `(blocked_path, human_reason)` when a one-shot host approval card should be offered.
pub fn detect_sandbox_credential_denial(cmd: &str, rc: i32, output: &str) -> Option<(String, String)> {
    let lower_out = output.to_lowercase();
    let lower_cmd = cmd.to_lowercase();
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
            || lower_out.contains("could not load credentials"));

    if cfg!(target_os = "linux") {
        if let Some(found) = linux_denial(&lower_out) {
            return Some(found);
        }
    }
    if !has_op_denied && !has_missing_auth {
        return None;
    }

    // Tools such as `swift build` start a sandbox of their own, and macOS cannot nest them
    if lower_out.contains("sandbox_apply") {
        return Some(("its own sandbox".to_string(), "Starts a sandbox of its own, which cannot run inside ours".to_string()));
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
    ];

    for (needles, path, reason) in checks {
        if needles.iter().any(|n| has_word(&lower_cmd, n) || has_word(&lower_out, n)) {
            return Some(((*path).to_string(), (*reason).to_string()));
        }
    }
    None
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
        assert_eq!(path("cd x && gh pr list", "To get started with GitHub CLI, please run:  gh auth login").as_deref(), Some("~/.config/gh"));
        assert_eq!(path("git push", "fatal: could not read Username for 'https://github.com'").as_deref(), Some("~/.ssh"));
        assert_eq!(path("swift build", "sandbox-exec: sandbox_apply: Operation not permitted").as_deref(), Some("its own sandbox"));
        assert_eq!(path("cat ~/.claude.json", "cat: Operation not permitted").as_deref(), Some("~/.claude"));
        assert_eq!(path("pytest", "1 failed"), None);
    }
}
