//! An app opened from the Dock gets a short PATH without `node`, `cargo` or `gh`. So the app asks the user's own shell
//! for its PATH once, at the start, and uses it for everything that it runs.

use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::{mpsc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

static LOOKUP: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

/// Ask in the background, so that the window does not wait for a slow shell profile.
pub fn start() {
    look_up(std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into()));
}

fn look_up(shell: String) {
    let lookup = std::thread::spawn(move || {
        if let Some(path) = ask(&shell, Duration::from_secs(5)) {
            std::env::set_var("PATH", path);
        }
    });
    *LOOKUP.lock().unwrap() = Some(lookup);
}

/// Wait until the answer is there. After a broken or endless profile the PATH stays as it was.
pub fn ready() {
    let mut guard = LOOKUP.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(lookup) = guard.take() {
        let _ = lookup.join();
    }
}

fn ask(shell: &str, limit: Duration) -> Option<String> {
    const MARK: &str = "ofch-path=";
    let mut cmd = Command::new(shell);
    cmd.args(["-lic", &format!("printf '\\n{MARK}%s\\n' \"$PATH\"")]);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut cmd, || {
            libc::setsid();
            Ok(())
        });
    }
    let mut child = cmd.spawn().ok()?;
    let out = BufReader::new(child.stdout.take()?);
    let (tx, rx) = mpsc::channel();
    // A program that the profile starts can keep the pipe open, so stop at our line and not at the end
    std::thread::spawn(move || {
        let lines = out.split(b'\n').map_while(Result::ok);
        let path = lines.filter_map(|l| String::from_utf8(l).ok()?.strip_prefix(MARK).map(String::from)).next();
        let _ = tx.send(path);
    });
    let path = rx.recv_timeout(limit).ok().flatten().filter(|p| p.contains('/'));
    if path.is_none() {
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
    }
    std::thread::spawn(move || child.wait());
    path
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::executor::exec_bash_scrubbed;
    use crate::store::random_hex;
    use std::collections::HashMap;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::time::Instant;

    #[test]
    fn test_commands_find_the_tools_of_the_login_shell() {
        let tmp = std::env::temp_dir().join(format!("oneai-shell-{}", random_hex(4)));
        fs::create_dir_all(tmp.join("tools")).unwrap();
        let program = |name: &str, body: &str| {
            let file = tmp.join(name);
            fs::write(&file, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
            file.to_string_lossy().to_string()
        };

        // A profile that fails or never ends costs a moment, but gives no PATH
        for body in ["exit 3", "sleep 20", "echo /not/the/answer"] {
            let t = Instant::now();
            assert_eq!(ask(&program("sh", body), Duration::from_millis(400)), None, "{body}");
            assert!(t.elapsed() < Duration::from_secs(3), "{body}: {:?}", t.elapsed());
        }
        assert_eq!(ask("/no/such/shell", Duration::from_secs(1)), None);

        // This one greets, and leaves a program behind that keeps the pipe open
        program("tools/only-in-profile", "echo found");
        let profile = format!("echo 'Hello /'; sleep 20 & PATH=\"$PATH:{}\"; eval \"$2\"; echo Bye /", tmp.join("tools").display());
        let t = Instant::now();
        look_up(program("sh", &profile));
        ready();
        assert!(t.elapsed() < Duration::from_secs(4), "{:?}", t.elapsed());
        let (rc, out, _) = exec_bash_scrubbed(
            "only-in-profile", &tmp, &tmp.join("home"), &tmp.join("logs"), &tmp.join("data"), &[], &HashMap::new(), 10, false,
            None, &Arc::default(), &|_| {},
        );
        assert_eq!((rc, out.trim()), (0, "found"));
        let _ = fs::remove_dir_all(&tmp);
    }
}
