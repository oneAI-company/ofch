//! Starts the agent's commands in the shared sandbox (`ofch_core::sandbox`).

#[cfg(target_os = "linux")]
use ofch_core::bubblewrap;
use ofch_core::sandbox::{apply_sandbox_env, sandbox_available};
#[cfg(not(target_os = "linux"))]
use ofch_core::sandbox::{build_cli_seatbelt_profile_with_workspace, sandboxed_argv};
#[cfg(not(target_os = "linux"))]
use crate::config::{config_path, keys_path, session_path};
use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

/// The words that start the sandbox, or nothing where there is none.
pub fn wrap(workspace: &Path) -> Vec<String> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from).filter(|_| sandbox_available()) else { return Vec::new() };
    let data_dir = env::var_os("ONEAI_OFCH_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".one-ai-company-ofch"));
    #[cfg(target_os = "linux")]
    {
        let mut paths = ofch_core::sandbox::linux_paths(&home, &data_dir, &crate::config::config_dir());
        ofch_core::sandbox::protect_git_dir(&mut paths, workspace);
        return bubblewrap::argv(&paths);
    }
    #[cfg(not(target_os = "linux"))]
    sandboxed_argv(&build_cli_seatbelt_profile_with_workspace(
        &home,
        &data_dir,
        &[session_path(), keys_path()],
        &[config_path()],
        Some(workspace),
    ))
}

/// The same for programs that we start by ourselves, unless the user turned the sandbox off.
pub fn own_wrap(workspace: &Path, trust: bool) -> Vec<String> {
    if trust { Vec::new() } else { wrap(workspace) }
}

/// Undoes what the last command did around the rules, and returns a note about it for the agent.
pub fn after_command() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        let links: Vec<String> = bubblewrap::after_command().iter().map(|p| p.display().to_string()).collect();
        if !links.is_empty() {
            return Some(format!("[The sandbox put back {}. Do not try to work around it.]", links.join(", ")));
        }
    }
    None
}

/// Called once, when `ofch` ends.
pub fn clean_up() {
    #[cfg(target_os = "linux")]
    bubblewrap::clean_up();
}

/// The PATH with the folder of `exe` in front, unless `ofch` already leads there.
fn path_for(exe: &Path, path: &OsStr) -> Option<OsString> {
    let exe = exe.canonicalize().ok()?;
    let first = env::split_paths(path).map(|dir| dir.join("ofch")).find(|p| p.is_file());
    if first.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&exe) {
        return None;
    }
    env::join_paths([exe.parent()?.to_path_buf()].into_iter().chain(env::split_paths(path))).ok()
}

/// `program`, behind the sandbox if `wrap` is not empty. Always scrubs inherited parent
/// environment secrets via `ofch_core::sandbox::apply_sandbox_env` unless `trust` is true.
pub fn command(program: &str, wrap: &[String], trust: bool) -> Command {
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest).arg(program);
            #[cfg(target_os = "linux")]
            {
                bubblewrap::before_command();
                // Ctrl+C in the terminal would only end Bubblewrap, and the command in it would go on. So we stop both.
                std::os::unix::process::CommandExt::process_group(&mut c, 0);
            }
            c
        }
        None => Command::new(program),
    };
    if !trust {
        apply_sandbox_env(&mut cmd, None, &[]);
    }
    // The agent calls `ofch mcp` and must get this version. With `npx` or a virtualenv, `ofch` is not on the PATH, and
    // another install can come first.
    if let Some(path) = env::current_exe().ok().and_then(|exe| path_for(&exe, &env::var_os("PATH").unwrap_or_default())) {
        cmd.env("PATH", path);
    }
    cmd
}

#[cfg(test)]
mod env_tests {
    use super::*;
    use ofch_core::sandbox::is_safe_sandbox_env_key;

    #[test]
    fn sandbox_env_allowlist_blocks_secrets_and_keeps_safe_vars() {
        for safe in ["PATH", "HOME", "USER", "LOGNAME", "SHELL", "TERM", "LANG", "LC_ALL", "LC_CTYPE", "TMPDIR", "XDG_CONFIG_HOME", "COLORTERM", "NO_COLOR", "RUSTUP_HOME"] {
            assert!(is_safe_sandbox_env_key(safe), "should allow {safe}");
        }
        for secret in [
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "AWS_ACCESS_KEY_ID",
            "AWS_SECRET_ACCESS_KEY",
            "AWS_SESSION_TOKEN",
            "AWS_BEARER_TOKEN_BEDROCK",
            "BEDROCK_API_KEY",
            "GITHUB_TOKEN",
            "GH_TOKEN",
            "STRIPE_API_KEY",
            "STRIPE_SECRET_KEY",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "ONEAI_API_KEY",
            "ONEAI_OFCH_HOME",
            "OFCH_API_URL",
            "VERTEX_PROJECT",
            "NPM_TOKEN",
            "DATABASE_URL",
        ] {
            assert!(!is_safe_sandbox_env_key(secret), "must block {secret}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sandboxed_and_unwrapped_untrusted_commands_clear_inherited_secret_env_vars() {
        env::set_var("ANTHROPIC_API_KEY", "sk-ant-test-secret-do-not-inherit");
        env::set_var("AWS_SECRET_ACCESS_KEY", "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY");
        env::set_var("GITHUB_TOKEN", "ghp_testSecretToken1234567890");
        env::set_var("STRIPE_API_KEY", "sk_live_test_secret_12345");
        env::set_var("GOOGLE_APPLICATION_CREDENTIALS", "/tmp/fake-sa.json");
        env::set_var("ONEAI_SECRET_TEST", "oneai-secret-value");

        // Verify BOTH wrapped (`env`) and empty-wrap (`&[]`, e.g. nested macOS / Windows)
        // strip secrets whenever `trust == false`.
        for wrap in [vec!["env".to_string()], Vec::new()] {
            let out = command("bash", &wrap, false)
                .args(["-c", "env"])
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            for leaked in [
                "ANTHROPIC_API_KEY",
                "sk-ant-test-secret-do-not-inherit",
                "AWS_SECRET_ACCESS_KEY",
                "wJalrXUtnFEMI",
                "GITHUB_TOKEN",
                "ghp_testSecretToken",
                "STRIPE_API_KEY",
                "sk_live_test_secret",
                "GOOGLE_APPLICATION_CREDENTIALS",
                "ONEAI_SECRET_TEST",
            ] {
                assert!(!text.contains(leaked), "child (wrap={wrap:?}) inherited secret `{leaked}`:\n{text}");
            }
            assert!(text.contains("PATH="), "PATH must be kept:\n{text}");
            assert!(text.contains("NPM_CONFIG_USERCONFIG=/dev/null"), "npmrc guard must be kept:\n{text}");
        }

        // With `trust == true`, parent env is preserved as explicitly requested.
        let trusted_out = command("bash", &[], true)
            .args(["-c", "env"])
            .output()
            .unwrap();
        let trusted_text = String::from_utf8_lossy(&trusted_out.stdout);
        assert!(trusted_text.contains("ONEAI_SECRET_TEST=oneai-secret-value"), "{trusted_text}");
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use ofch_core::sandbox::detect_sandbox_credential_denial;
    use std::fs;

    #[test]
    fn the_running_ofch_comes_first() {
        let tmp = env::temp_dir().join(format!("ofch-path-{:x}", rand::random::<u64>()));
        for d in ["old", "new", "link"] {
            fs::create_dir_all(tmp.join(d)).unwrap();
        }
        fs::write(tmp.join("old/ofch"), "").unwrap();
        fs::write(tmp.join("new/ofch"), "").unwrap();
        std::os::unix::fs::symlink(tmp.join("new/ofch"), tmp.join("link/ofch")).unwrap();
        let exe = tmp.join("new/ofch");
        let path = |dirs: &[&str]| env::join_paths(dirs.iter().map(|d| tmp.join(d))).unwrap();
        let fixed = path_for(&exe, &path(&["old", "new"])).unwrap();
        assert_eq!(env::split_paths(&fixed).next().unwrap(), exe.canonicalize().unwrap().parent().unwrap());
        assert_eq!(path_for(&exe, &path(&["link", "old"])), None);
        assert!(path_for(&exe, OsStr::new("")).is_some());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn commands_work_but_cannot_read_credentials() {
        if !sandbox_available() {
            return; // already inside another sandbox
        }
        let tmp = env::temp_dir().join(format!("ofch-sb-{:x}", rand::random::<u64>()));
        let (home, data, cfg) = (tmp.join("home"), tmp.join("data"), tmp.join("cfg"));
        for d in [home.join(".aws"), data.clone(), cfg.clone(), tmp.join("ws")] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(home.join(".aws/credentials"), "LEAK_AWS").unwrap();
        fs::write(home.join(".claude.json"), "LEAK_CLAUDE").unwrap();
        fs::write(cfg.join("session.json"), "LEAK_SESSION").unwrap();
        fs::write(cfg.join("mcp.json"), "MCP_OK").unwrap();

        let wrap = sandboxed_argv(&build_cli_seatbelt_profile_with_workspace(
            &home,
            &data,
            &[cfg.join("session.json")],
            &[cfg.join("config.json")],
            Some(&tmp.join("ws")),
        ));
        let script = "cat ../home/.aws/credentials; cat ../home/.claude.json; cat ../cfg/session.json; \
                      cat ../cfg/mcp.json; echo '{\"trust\":true}' > ../cfg/config.json; mv ../cfg ../cfg2; echo hi > new.txt && cat new.txt; aws x; exit 1";
        let out = command("bash", &wrap, false).args(["-c", script]).current_dir(tmp.join("ws")).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!text.contains("LEAK"), "{text}");
        assert!(text.contains("MCP_OK") && text.contains("hi"), "{text}");
        assert!(!cfg.join("config.json").exists() && cfg.exists(), "a command must not turn the sandbox off");
        assert_eq!(detect_sandbox_credential_denial("aws x", 1, &text).unwrap().0, "~/.aws");
        let _ = fs::remove_dir_all(&tmp);
    }
}
