//! Native macOS security primitives for One AI Harness:
//! 1. Apple macOS Keychain secret storage (`kSecClassGenericPassword`, zero plaintext tokens on disk)
//! 2. Process hardening on startup (`PT_DENY_ATTACH` + `DYLD_*`/proxy env scrubbing)
//! 3. Strict `0700`/`0600` filesystem permissions
//! 4. Kernel-enforced macOS Seatbelt (`sandbox-exec`) credential isolation for agent bash
//! 5. Real-time outbound secret redaction before tool outputs reach transcripts or LLMs
//! 6. Zero embedded build secrets (authenticated runs use server-issued per-session 256-bit keys)

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

pub use ofch_core::sandbox::{build_seatbelt_profile, build_trust_seatbelt_profile, redact_secrets};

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
                let is_symlink = fs::symlink_metadata(&path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false);
                if !is_symlink {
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
                }
                return Self::PrivateFile {
                    path,
                    cache: Mutex::new(initial),
                };
            }
        }
        let _ = use_os_keychain;
        Self::Memory(Mutex::new(HashMap::new()))
    }

    pub fn is_keychain_protected(&self) -> bool {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain(_) => true,
            _ => false,
        }
    }

    fn persist_private_file(path: &Path, map: &HashMap<String, String>) -> std::io::Result<()> {
        let obj: serde_json::Map<String, serde_json::Value> = map
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect();
        let bytes = serde_json::to_vec_pretty(&serde_json::Value::Object(obj))
            .unwrap_or_else(|_| b"{}".to_vec());
        ofch_core::validate::write_private_file_atomic(path, &bytes)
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
                let _ = Self::persist_private_file(path, &g);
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
                let _ = Self::persist_private_file(path, &g);
            }
            Self::Memory(m) => {
                m.lock().unwrap().remove(account);
            }
        }
    }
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
    fn test_persist_private_file_atomic_ignores_tmp_symlink_and_rejects_target_symlink() {
        let tmp = std::env::temp_dir().join(format!("oneai-vault-atomic-{}", crate::store::random_hex(4)));
        fs::create_dir_all(&tmp).unwrap();
        let secrets = tmp.join(".secrets.json");
        let stolen = tmp.join("stolen_vault.json");

        #[cfg(unix)]
        {
            // Plant the legacy predictable temp symlink `.secrets.json.tmp -> stolen_vault.json`
            std::os::unix::fs::symlink(&stolen, tmp.join(".secrets.json.tmp")).unwrap();
        }

        let mut map = HashMap::new();
        map.insert("cloud_token".into(), "CANARY_VAULT_TOKEN_999".into());
        LocalSecretVault::persist_private_file(&secrets, &map).expect("atomic persist must succeed");
        assert!(!stolen.exists(), "must never write through pre-planted .secrets.json.tmp symlink");
        assert!(
            fs::read_to_string(&secrets).unwrap().contains("CANARY_VAULT_TOKEN_999"),
            "vault file should hold written secret"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&secrets).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "vault file must be mode 0600");
        }

        // Now verify writing when `.secrets.json` itself is a symlink is rejected
        #[cfg(unix)]
        {
            let link_vault = tmp.join(".secrets-link.json");
            std::os::unix::fs::symlink(&stolen, &link_vault).unwrap();
            assert!(
                LocalSecretVault::persist_private_file(&link_vault, &map).is_err(),
                "must refuse to write vault through symlink target"
            );
            assert!(!stolen.exists(), "symlink target must remain untouched");
        }

        // Verify `is_keychain_protected` accurately reports false for PrivateFile & Memory fallbacks
        let pf = LocalSecretVault::PrivateFile {
            path: secrets,
            cache: Mutex::new(HashMap::new()),
        };
        assert!(!pf.is_keychain_protected());
        let mem = LocalSecretVault::Memory(Mutex::new(HashMap::new()));
        assert!(!mem.is_keychain_protected());

        let _ = fs::remove_dir_all(&tmp);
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
