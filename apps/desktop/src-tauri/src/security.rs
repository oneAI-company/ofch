//! Native macOS security primitives for One AI Harness:
//! 1. Apple macOS Keychain secret storage (`kSecClassGenericPassword`, zero plaintext tokens on disk)
//! 2. Process hardening on startup (`PT_DENY_ATTACH` + `DYLD_*`/proxy env scrubbing)
//! 3. Strict `0700`/`0600` filesystem permissions
//! 4. Kernel-enforced macOS Seatbelt (`sandbox-exec`) credential isolation for agent bash
//! 5. Real-time outbound secret redaction before tool outputs reach transcripts or LLMs
//! 6. Zero embedded build secrets (authenticated runs use server-issued per-session 256-bit keys)

use regex::Regex;
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "company.oneai.harness";

/// Hardens the native process immediately at startup before opening any sockets or windows.
pub fn harden_process_on_startup() {
    // Scrub dangerous dynamic-linker & MITM proxy environment variables
    for var in [
        "DYLD_INSERT_LIBRARIES",
        "DYLD_LIBRARY_PATH",
        "DYLD_FRAMEWORK_PATH",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "SSLKEYLOGFILE",
        "SSL_CERT_FILE",
        "REQUESTS_CA_BUNDLE",
        "NODE_TLS_REJECT_UNAUTHORIZED",
    ] {
        std::env::remove_var(var);
    }

    // In release macOS builds, deny debugger attachment (lldb/gdb/dtrace) at the XNU kernel level.
    #[cfg(all(target_os = "macos", not(debug_assertions)))]
    unsafe {
        const PT_DENY_ATTACH: libc::c_int = 31;
        libc::ptrace(PT_DENY_ATTACH, 0, std::ptr::null_mut(), 0);
    }
}

/// Enforce `0700` on private directories (owner-only rwx).
pub fn enforce_private_dir_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
}

/// Enforce `0600` on private state/transcript files (owner-only rw).
pub fn enforce_private_file_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
}

/// Optional build-time client integrity key injected only by official release CI
/// (`ONEAI_CLIENT_INTEGRITY_KEY`). Open-source / local builds carry zero embedded keys;
/// authenticated requests always sign with the server-issued per-session 256-bit
/// `cloud_signing_key` stored in macOS Keychain.
pub fn build_client_integrity_key() -> Option<String> {
    option_env!("ONEAI_CLIENT_INTEGRITY_KEY")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Detect whether the running macOS binary is signed with a real Apple Developer ID TeamIdentifier.
/// Ad-hoc / linker-signed local builds change CDHash on every compile, which causes macOS Legacy Keychain
/// to pop up a blocking `SecurityAgent` password dialog on every rebuild and deadlock the embedded server.
#[cfg(target_os = "macos")]
pub fn is_developer_id_signed() -> bool {
    static CACHED: OnceLock<bool> = OnceLock::new();
    *CACHED.get_or_init(|| {
        if std::env::var("ONEAI_USE_KEYCHAIN").as_deref() == Ok("1") {
            return true;
        }
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Ok(out) = std::process::Command::new("codesign")
            .args(["-dvv"])
            .arg(&exe)
            .output()
        else {
            return false;
        };
        let info = String::from_utf8_lossy(&out.stderr);
        if info.contains("Signature=adhoc") || info.contains("flags=0x20002(adhoc") {
            return false;
        }
        info.lines().any(|line| {
            if let Some(rest) = line.strip_prefix("TeamIdentifier=") {
                let tid = rest.trim();
                !tid.is_empty() && tid != "not set"
            } else {
                false
            }
        })
    })
}

/// Secret vault backed by:
/// - Apple native macOS Keychain (with in-memory write-through cache) for Developer-ID signed releases
/// - Owner-only `0600` Seatbelt-blocked local vault file (`<data_dir>/.secrets.json`) for ad-hoc local builds
/// - Isolated in-memory map during unit tests / custom test directories
pub enum LocalSecretVault {
    #[cfg(target_os = "macos")]
    Keychain(Mutex<HashMap<String, Option<String>>>),
    PrivateFile {
        path: std::path::PathBuf,
        cache: Mutex<HashMap<String, String>>,
    },
    Memory(Mutex<HashMap<String, String>>),
}

impl LocalSecretVault {
    pub fn new(use_os_keychain: bool, data_dir: Option<&Path>) -> Self {
        #[cfg(target_os = "macos")]
        {
            if use_os_keychain && !cfg!(test) && is_developer_id_signed() {
                return Self::Keychain(Mutex::new(HashMap::new()));
            }
        }
        if !cfg!(test) {
            if let Some(dir) = data_dir {
                let path = dir.join(".secrets.json");
                let mut initial = HashMap::new();
                if let Ok(raw) = fs::read_to_string(&path) {
                    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(&raw) {
                        for (k, v) in map {
                            if let Some(s) = v.as_str() {
                                if !s.trim().is_empty() {
                                    initial.insert(k, s.trim().to_string());
                                }
                            }
                        }
                    }
                }
                enforce_private_file_perms(&path);
                return Self::PrivateFile {
                    path,
                    cache: Mutex::new(initial),
                };
            }
        }
        let _ = use_os_keychain;
        Self::Memory(Mutex::new(HashMap::new()))
    }

    fn persist_private_file(path: &Path, map: &HashMap<String, String>) {
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
            enforce_private_dir_perms(parent);
        }
        let obj: serde_json::Map<String, serde_json::Value> = map
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(obj)).unwrap_or_else(|_| b"{}".to_vec());
        let tmp = path.with_file_name(".secrets.json.tmp");
        if fs::write(&tmp, &bytes).is_ok() {
            enforce_private_file_perms(&tmp);
            let _ = fs::rename(&tmp, path);
            enforce_private_file_perms(path);
        }
    }

    pub fn get(&self, account: &str) -> Option<String> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain(cache) => {
                if let Some(hit) = cache.lock().unwrap().get(account).cloned() {
                    return hit;
                }
                let val = security_framework::passwords::get_generic_password(KEYCHAIN_SERVICE, account)
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .filter(|s| !s.is_empty());
                cache.lock().unwrap().insert(account.to_string(), val.clone());
                val
            }
            Self::PrivateFile { cache, .. } => cache
                .lock()
                .unwrap()
                .get(account)
                .cloned()
                .filter(|s| !s.is_empty()),
            Self::Memory(m) => m.lock().unwrap().get(account).cloned().filter(|s| !s.is_empty()),
        }
    }

    pub fn set(&self, account: &str, value: &str) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            self.delete(account);
            return;
        }
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain(cache) => {
                let _ = security_framework::passwords::set_generic_password(
                    KEYCHAIN_SERVICE,
                    account,
                    trimmed.as_bytes(),
                );
                cache
                    .lock()
                    .unwrap()
                    .insert(account.to_string(), Some(trimmed.to_string()));
            }
            Self::PrivateFile { path, cache } => {
                let mut g = cache.lock().unwrap();
                g.insert(account.to_string(), trimmed.to_string());
                Self::persist_private_file(path, &g);
            }
            Self::Memory(m) => {
                m.lock().unwrap().insert(account.to_string(), trimmed.to_string());
            }
        }
    }

    pub fn delete(&self, account: &str) {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain(cache) => {
                let _ = security_framework::passwords::delete_generic_password(KEYCHAIN_SERVICE, account);
                cache.lock().unwrap().insert(account.to_string(), None);
            }
            Self::PrivateFile { path, cache } => {
                let mut g = cache.lock().unwrap();
                g.remove(account);
                Self::persist_private_file(path, &g);
            }
            Self::Memory(m) => {
                m.lock().unwrap().remove(account);
            }
        }
    }
}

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

/// Build a macOS XNU kernel Seatbelt (`sandbox-exec`) profile denying agent bash access
/// to sensitive developer credentials, Keychains, and One AI Harness config/state files,
/// and enforcing read-only access (blocking all writes) on attached sibling reference folders.
/// Canonicalizes paths (e.g. `/var` -> `/private/var`, symlinks) so XNU kernel matching is exact.
pub fn build_seatbelt_profile(real_home: &Path, data_dir: &Path, readonly_dirs: &[std::path::PathBuf]) -> String {
    let canon_home = fs::canonicalize(real_home).unwrap_or_else(|_| real_home.to_path_buf());
    let canon_data = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());

    let mut rules = vec![
        "(version 1)".to_string(),
        "(allow default)".to_string(),
    ];

    let mut denied_subpaths: Vec<std::path::PathBuf> = Vec::new();
    for base in [real_home, canon_home.as_path()] {
        for sub in [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".config/gcloud",
            ".config/gh",
            "Library/Keychains",
        ] {
            let p = base.join(sub);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_subpaths.push(cp);
            }
            denied_subpaths.push(p);
        }
    }
    for base in [data_dir, canon_data.as_path()] {
        for sub in PRIVATE_DATA_SUBDIRS {
            let p = base.join(sub);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_subpaths.push(cp);
            }
            denied_subpaths.push(p);
        }
    }
    denied_subpaths.sort();
    denied_subpaths.dedup();

    let mut denied_literals: Vec<std::path::PathBuf> = Vec::new();
    for base in [real_home, canon_home.as_path()] {
        for rel in [".netrc", ".npmrc", ".pypirc", ".docker/config.json"] {
            let p = base.join(rel);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_literals.push(cp);
            }
            denied_literals.push(p);
        }
    }
    for base in [data_dir, canon_data.as_path()] {
        for rel in ["settings.json", "state.json", ".secrets.json"] {
            let p = base.join(rel);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_literals.push(cp);
            }
            denied_literals.push(p);
        }
    }
    denied_literals.sort();
    denied_literals.dedup();

    rules.push("(deny file-read* file-write*".to_string());
    for p in &denied_subpaths {
        rules.push(format!("  (subpath \"{}\")", escape_sbpl(p)));
    }
    for p in &denied_literals {
        rules.push(format!("  (literal \"{}\")", escape_sbpl(p)));
    }
    rules.push(")".to_string());

    let mut ro_subpaths: Vec<std::path::PathBuf> = vec![data_dir.join("bin"), canon_data.join("bin")];
    for base in [real_home, canon_home.as_path()] {
        for rel in HOST_STARTUP_FILES.iter().copied().chain(["Library/LaunchAgents"]) {
            let p = base.join(rel);
            if let Ok(cp) = fs::canonicalize(&p) {
                ro_subpaths.push(cp);
            }
            ro_subpaths.push(p);
        }
    }
    for dir in readonly_dirs {
        if let Ok(cp) = fs::canonicalize(dir) {
            ro_subpaths.push(cp);
        }
        ro_subpaths.push(dir.clone());
    }
    ro_subpaths.sort();
    ro_subpaths.dedup();
    if !ro_subpaths.is_empty() {
        rules.push("(deny file-write*".to_string());
        for p in &ro_subpaths {
            rules.push(format!("  (subpath \"{}\")", escape_sbpl(p)));
        }
        rules.push(")".to_string());
    }
    push_ancestor_rename_rules(&mut rules, &[&denied_subpaths, &denied_literals, &ro_subpaths]);

    rules.join("\n")
}

/// Lightweight Seatbelt profile for opt-in Trust / Bypass Mode:
/// - Allows all host developer credentials (`~/.ssh`, `~/.config/gh`, `~/.config/gcloud`,
///   `~/.aws`, `~/.kube`, `~/.gnupg`, `~/.docker`, Keychains) so CLI tools work without prompts.
/// - Still blocks agent bash from reading/writing One AI Harness's own internal secret/config
///   files (`settings.json`, `state.json`, `.secrets.json`) and browser profiles.
/// - Still enforces kernel-level read-only (`deny file-write*`) on attached RO reference folders.
pub fn build_trust_seatbelt_profile(data_dir: &Path, readonly_dirs: &[std::path::PathBuf]) -> String {
    let canon_data = fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());

    let mut rules = vec![
        "(version 1)".to_string(),
        "(allow default)".to_string(),
    ];

    let mut denied_subpaths: Vec<std::path::PathBuf> = Vec::new();
    for base in [data_dir, canon_data.as_path()] {
        for sub in PRIVATE_DATA_SUBDIRS {
            let p = base.join(sub);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_subpaths.push(cp);
            }
            denied_subpaths.push(p);
        }
    }
    denied_subpaths.sort();
    denied_subpaths.dedup();

    let mut denied_literals: Vec<std::path::PathBuf> = Vec::new();
    for base in [data_dir, canon_data.as_path()] {
        for rel in ["settings.json", "state.json", ".secrets.json"] {
            let p = base.join(rel);
            if let Ok(cp) = fs::canonicalize(&p) {
                denied_literals.push(cp);
            }
            denied_literals.push(p);
        }
    }
    denied_literals.sort();
    denied_literals.dedup();

    rules.push("(deny file-read* file-write*".to_string());
    for p in &denied_subpaths {
        rules.push(format!("  (subpath \"{}\")", escape_sbpl(p)));
    }
    for p in &denied_literals {
        rules.push(format!("  (literal \"{}\")", escape_sbpl(p)));
    }
    rules.push(")".to_string());

    let mut ro_subpaths: Vec<std::path::PathBuf> = vec![data_dir.join("bin"), canon_data.join("bin")];
    for dir in readonly_dirs {
        if let Ok(cp) = fs::canonicalize(dir) {
            ro_subpaths.push(cp);
        }
        ro_subpaths.push(dir.clone());
    }
    ro_subpaths.sort();
    ro_subpaths.dedup();
    if !ro_subpaths.is_empty() {
        rules.push("(deny file-write*".to_string());
        for p in &ro_subpaths {
            rules.push(format!("  (subpath \"{}\")", escape_sbpl(p)));
        }
        rules.push(")".to_string());
    }
    push_ancestor_rename_rules(&mut rules, &[&denied_subpaths, &denied_literals, &ro_subpaths]);

    rules.join("\n")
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_no_hardcoded_client_integrity_key_in_oss_build() {
        if option_env!("ONEAI_CLIENT_INTEGRITY_KEY").is_none() {
            assert!(build_client_integrity_key().is_none());
        }
    }

    #[test]
    fn test_secret_redactor_scrubs_all_common_credentials() {
        let sample = concat!(
            "ANTHROPIC=", "sk-ant-", "api03-abcdefghijklmnopqrstuvwxyz123456\n",
            "AWS=", "AKIA", "IOSFODNN7EXAMPLE\n",
            "GH=", "ghp_", "1234567890abcdefghijklmnopqrstuvwx\n",
            "GKEY=", "AIza", "SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGqeQe\n",
            "JWT=eyJhbGciOiJIUzI1NiJ9.eyJlbWFpbCI6ImFAYi5jIn0.signature1234567890\n",
            "-----BEGIN RSA PRIVATE KEY-----\nMIIEpAIBAAKCAQEAtest\n-----END RSA PRIVATE KEY-----\n",
            "safe=hello_world"
        );
        let clean = redact_secrets(sample);
        assert!(!clean.contains(concat!("sk-", "ant-")));
        assert!(!clean.contains(concat!("AKIA", "IOSFODNN7EXAMPLE")));
        assert!(!clean.contains(concat!("ghp_", "12345")));
        assert!(!clean.contains(concat!("AIza", "Sy")));
        assert!(!clean.contains("eyJhbGci"));
        assert!(!clean.contains("MIIEpAIBAAKCAQEAtest"));
        assert!(clean.contains("safe=hello_world"));
        assert!(clean.contains("[REDACTED_SECRET]"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_seatbelt_blocks_sensitive_files_at_kernel_level() {
        let tmp = std::env::temp_dir().join(format!("oneai-sb-test-{}", crate::store::random_hex(4)));
        let fake_home = tmp.join("home");
        let fake_ssh = fake_home.join(".ssh");
        let fake_data = tmp.join("data");
        let fake_browser_profile = fake_data.join("browser_profile");
        fs::create_dir_all(&fake_ssh).unwrap();
        fs::create_dir_all(&fake_browser_profile).unwrap();
        fs::write(fake_ssh.join("id_rsa"), "TOP_SECRET_SSH_KEY").unwrap();
        fs::write(fake_data.join("settings.json"), r#"{"secret":"nope"}"#).unwrap();
        fs::write(fake_browser_profile.join("Cookies"), "TOP_SECRET_SSO_COOKIE").unwrap();

        let profile = build_seatbelt_profile(&fake_home, &fake_data, &[]);
        let out = std::process::Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                &profile,
                "/bin/bash",
                "-c",
                &format!(
                    "cat \"{}\" 2>&1; cat \"{}\" 2>&1; cat \"{}\" 2>&1; echo ALLOWED_WORK",
                    fake_ssh.join("id_rsa").display(),
                    fake_data.join("settings.json").display(),
                    fake_browser_profile.join("Cookies").display()
                ),
            ])
            .output()
            .expect("sandbox-exec must run on macOS");
        let combined = String::from_utf8_lossy(&out.stdout);
        assert!(!combined.contains("TOP_SECRET_SSH_KEY"), "Seatbelt leaked SSH key: {combined}");
        assert!(!combined.contains("nope"), "Seatbelt leaked settings.json: {combined}");
        assert!(
            !combined.contains("TOP_SECRET_SSO_COOKIE"),
            "Seatbelt leaked browser_profile cookies: {combined}"
        );
        assert!(combined.contains("Operation not permitted"), "Expected kernel denial: {combined}");
        assert!(combined.contains("ALLOWED_WORK"), "Normal workspace echo should still work");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_seatbelt_enforces_readonly_sibling_folders_at_kernel_level() {
        let tmp = std::env::temp_dir().join(format!("oneai-ro-test-{}", crate::store::random_hex(4)));
        let fake_home = tmp.join("home");
        let fake_data = tmp.join("data");
        let ro_sibling = tmp.join("sibling-ro");
        fs::create_dir_all(&fake_home).unwrap();
        fs::create_dir_all(&fake_data).unwrap();
        fs::create_dir_all(&ro_sibling).unwrap();
        fs::write(ro_sibling.join("notes.md"), "LAUNCH_PLAN_DEC_27").unwrap();

        let profile = build_seatbelt_profile(&fake_home, &fake_data, &[ro_sibling.clone()]);
        let out = std::process::Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                &profile,
                "/bin/bash",
                "-c",
                &format!(
                    "cat \"{}\" && touch \"{}\" 2>&1",
                    ro_sibling.join("notes.md").display(),
                    ro_sibling.join("should-fail.txt").display()
                ),
            ])
            .output()
            .expect("sandbox-exec must run on macOS");
        let combined = String::from_utf8_lossy(&out.stdout);
        assert!(combined.contains("LAUNCH_PLAN_DEC_27"), "Read from sibling folder must succeed: {combined}");
        assert!(combined.contains("Operation not permitted"), "Write to read-only sibling must fail: {combined}");
        assert!(!ro_sibling.join("should-fail.txt").exists(), "Read-only sibling file must not be created");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_trust_seatbelt_allows_dev_creds_but_still_protects_secrets_and_ro_folders() {
        let tmp = std::env::temp_dir().join(format!("oneai-trust-test-{}", crate::store::random_hex(4)));
        let fake_gh = tmp.join("home/.config/gh");
        let fake_data = tmp.join("data");
        let ro_dir = tmp.join("ro-ref");
        fs::create_dir_all(&fake_gh).unwrap();
        fs::create_dir_all(&fake_data).unwrap();
        fs::create_dir_all(&ro_dir).unwrap();
        fs::write(fake_gh.join("hosts.yml"), "GH_HOST_OK").unwrap();
        fs::write(fake_data.join(".secrets.json"), "INTERNAL_HARNESS_TOKEN").unwrap();
        fs::write(ro_dir.join("doc.txt"), "RO_DOC_OK").unwrap();

        let profile = build_trust_seatbelt_profile(&fake_data, &[ro_dir.clone()]);
        let out = std::process::Command::new("/usr/bin/sandbox-exec")
            .args([
                "-p",
                &profile,
                "/bin/bash",
                "-c",
                &format!(
                    "cat \"{}\" ; cat \"{}\" 2>&1 ; touch \"{}\" 2>&1",
                    fake_gh.join("hosts.yml").display(),
                    fake_data.join(".secrets.json").display(),
                    ro_dir.join("blocked.txt").display()
                ),
            ])
            .output()
            .expect("sandbox-exec must run on macOS");
        let combined = String::from_utf8_lossy(&out.stdout);
        assert!(combined.contains("GH_HOST_OK"), "Trust mode must allow developer CLI credentials: {combined}");
        assert!(!combined.contains("INTERNAL_HARNESS_TOKEN"), "Trust mode must still protect harness .secrets.json: {combined}");
        assert!(!ro_dir.join("blocked.txt").exists(), "Trust mode must still protect read-only folders");
        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_seatbelt_blocks_rename_and_link_bypasses() {
        let tmp = std::env::temp_dir().join(format!("oneai-mv-test-{}", crate::store::random_hex(4)));
        let home = tmp.join("home");
        let data = tmp.join("data");
        let ro = tmp.join("group/ro");
        for d in [home.join(".config/gh"), data.join("bin"), data.join("approvals"), ro.clone()] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(home.join(".config/gh/hosts.yml"), "LEAK_GH").unwrap();
        fs::write(home.join(".netrc"), "LEAK_NETRC").unwrap();
        fs::write(data.join(".secrets.json"), "LEAK_CLOUD").unwrap();
        fs::write(data.join("approvals/t1.json"), "LEAK_APPROVAL").unwrap();

        // Trust mode allows the user's own credentials, so the home checks run in strict mode only
        let script = r#"cd "$T"
            if [ -z "$TRUST" ]; then
                mv home/.config home/.c2; cat home/.c2/gh/hosts.yml
                mv home h2; cat h2/.netrc
                ln home/.netrc hard; cat hard
            fi
            mv data d2; cat d2/.secrets.json d2/approvals/t1.json
            echo x > data/approvals/t1.json
            echo x > data/bin/gh
            mv group g2 && echo x > g2/ro/planted
            echo ok > home/.config/other && mv home/.config/other home/.config/other2 && echo NORMAL_WORK"#;
        for (trust, profile) in [
            (false, build_seatbelt_profile(&home, &data, &[ro.clone()])),
            (true, build_trust_seatbelt_profile(&data, &[ro.clone()])),
        ] {
            let out = std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", &profile, "/bin/bash", "-c", script])
                .env("T", &tmp)
                .env("TRUST", if trust { "1" } else { "" })
                .output()
                .expect("sandbox-exec must run on macOS");
            let text = String::from_utf8_lossy(&out.stdout).to_string();
            assert!(text.contains("NORMAL_WORK"), "trust={trust}: {text}");
            assert!(!text.contains("LEAK_CLOUD") && !text.contains("LEAK_APPROVAL"), "trust={trust}: {text}");
            assert!(!data.join("bin/gh").exists(), "trust={trust}: planted a fake tool");
            assert!(!ro.join("planted").exists() && ro.exists(), "trust={trust}: read-only folder bypassed");
            assert_eq!(fs::read_to_string(data.join("approvals/t1.json")).unwrap(), "LEAK_APPROVAL");
            if !trust {
                assert!(!text.contains("LEAK"), "{text}");
                let rc = std::process::Command::new("/usr/bin/sandbox-exec")
                    .args(["-p", &profile, "/bin/bash", "-c", "echo evil > \"$T/home/.bash_profile\""])
                    .env("T", &tmp)
                    .output()
                    .unwrap();
                assert!(!rc.status.success() && !home.join(".bash_profile").exists());
            }
        }
        let _ = fs::remove_dir_all(&tmp);
    }
}
