//! Starts the agent's commands in the shared sandbox (`ofch_core::sandbox`).

use crate::config::{config_path, keys_path, session_path};
use ofch_core::sandbox::{build_cli_seatbelt_profile, sandbox_available, sandboxed_argv};
use std::env;
use std::path::PathBuf;
use std::process::Command;

/// The words that start the sandbox, or nothing where there is none.
pub fn wrap() -> Vec<String> {
    let Some(home) = env::var_os("HOME").map(PathBuf::from).filter(|_| sandbox_available()) else { return Vec::new() };
    let data_dir = env::var_os("ONEAI_OFCH_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".one-ai-company-ofch"));
    sandboxed_argv(&build_cli_seatbelt_profile(&home, &data_dir, &[session_path(), keys_path()], &[config_path()]))
}

/// `program`, behind the sandbox if `wrap` is not empty.
pub fn command(program: &str, wrap: &[String]) -> Command {
    let mut cmd = match wrap.split_first() {
        Some((first, rest)) => {
            let mut c = Command::new(first);
            c.args(rest).arg(program);
            if env::var_os("NPM_CONFIG_USERCONFIG").is_none() {
                // npm stops when it cannot read ~/.npmrc, even for `npm test`
                c.env("NPM_CONFIG_USERCONFIG", "/dev/null");
            }
            c
        }
        None => Command::new(program),
    };
    // The agent calls `ofch mcp`. With `npx` or a virtualenv, `ofch` is not on the PATH.
    if let Some(dir) = env::current_exe().ok().and_then(|e| e.parent().map(PathBuf::from)) {
        let path = env::var_os("PATH").unwrap_or_default();
        if let Ok(joined) = env::join_paths(env::split_paths(&path).chain([dir])) {
            cmd.env("PATH", joined);
        }
    }
    cmd
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use ofch_core::sandbox::detect_sandbox_credential_denial;
    use std::fs;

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

        let wrap = sandboxed_argv(&build_cli_seatbelt_profile(&home, &data, &[cfg.join("session.json")], &[cfg.join("config.json")]));
        let script = "cat ../home/.aws/credentials; cat ../home/.claude.json; cat ../cfg/session.json; \
                      cat ../cfg/mcp.json; echo '{\"trust\":true}' > ../cfg/config.json; mv ../cfg ../cfg2; echo hi > new.txt && cat new.txt; aws x; exit 1";
        let out = command("bash", &wrap).args(["-c", script]).current_dir(tmp.join("ws")).output().unwrap();
        let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert!(!text.contains("LEAK"), "{text}");
        assert!(text.contains("MCP_OK") && text.contains("hi"), "{text}");
        assert!(!cfg.join("config.json").exists() && cfg.exists(), "a command must not turn the sandbox off");
        assert_eq!(detect_sandbox_credential_denial("aws x", 1, &text).unwrap().0, "~/.aws");
        let _ = fs::remove_dir_all(&tmp);
    }
}
