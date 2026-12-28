//! In-app updates. The feed and packages are public; every package must carry a signature made
//! with our private key, which `tauri-plugin-updater` verifies before anything is installed.

use crate::RuntimeHandle;
use serde::Serialize;
#[cfg(any(target_os = "macos", test))]
use std::ffi::{OsStr, OsString};
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::ipc::Channel;
#[cfg(target_os = "macos")]
use tauri::Manager;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
static RESTARTING: AtomicBool = AtomicBool::new(false);

/// Wait until the exiting app PID is gone, give launchd/runningboardd a beat to retire
/// the old job record, then open the updated `.app` bundle in the foreground (no `-g`).
/// Falls back to `open -n` if plain `open` returns non-zero.
#[cfg(any(target_os = "macos", test))]
const MACOS_RELAUNCH_SCRIPT: &str = r#"
open_bin="$1"
pid="$2"
bundle="$3"
shift 3
i=0
while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 200 ]; do
    sleep 0.05
    i=$((i + 1))
done
sleep 0.2
if [ "$#" -gt 0 ]; then
    "$open_bin" "$bundle" --args "$@" || "$open_bin" -n "$bundle" --args "$@"
else
    "$open_bin" "$bundle" || "$open_bin" -n "$bundle"
fi
"#;

/// The update found by the last check, kept so that installing uses exactly what the user saw.
#[derive(Default)]
pub struct FoundUpdate(Mutex<Option<Update>>);

#[derive(Serialize)]
pub struct UpdateInfo {
    version: String,
    current_version: String,
    notes: String,
}

#[derive(Clone, Serialize)]
pub struct DownloadProgress {
    downloaded: u64,
    total: Option<u64>,
}

#[tauri::command]
pub(crate) async fn check_for_update(app: AppHandle, found: State<'_, FoundUpdate>) -> Result<Option<UpdateInfo>, String> {
    let updater = app.updater().map_err(|e| e.to_string())?;
    // A connection that hangs, for example after the Mac was asleep, would block every later check
    let update = tokio::time::timeout(CHECK_TIMEOUT, updater.check()).await.map_err(|_| "timed out")?.map_err(|e| e.to_string())?;
    let info = update.as_ref().map(|u| UpdateInfo {
        version: u.version.clone(),
        current_version: u.current_version.clone(),
        notes: u.body.clone().unwrap_or_default(),
    });
    *found.0.lock().await = update;
    Ok(info)
}

#[tauri::command]
pub(crate) async fn install_update(on_progress: Channel<DownloadProgress>, found: State<'_, FoundUpdate>) -> Result<(), String> {
    // Holding the lock keeps a second click or a background check from starting another install.
    let mut slot = found.0.try_lock().map_err(|_| "An update is already being installed.".to_string())?;
    let update = slot.as_ref().ok_or("No update to install. Check again first.")?;
    let mut downloaded = 0u64;
    update
        .download_and_install(
            |chunk, total| {
                downloaded += chunk as u64;
                let _ = on_progress.send(DownloadProgress { downloaded, total });
            },
            || {},
        )
        .await
        .map_err(|e| e.to_string())?;
    *slot = None;
    Ok(())
}

/// Given `/Applications/Foo.app/Contents/MacOS/foo`, returns `/Applications/Foo.app`.
#[cfg(any(target_os = "macos", test))]
fn macos_bundle_root(exe: &Path) -> Option<PathBuf> {
    let macos_dir = exe.parent()?;
    if macos_dir.file_name() != Some(OsStr::new("MacOS")) {
        return None;
    }
    let contents_dir = macos_dir.parent()?;
    if contents_dir.file_name() != Some(OsStr::new("Contents")) {
        return None;
    }
    let bundle_root = contents_dir.parent()?;
    if bundle_root.extension() != Some(OsStr::new("app")) {
        return None;
    }
    Some(bundle_root.to_path_buf())
}

/// Drops macOS LaunchServices' synthetic `-psn_*` process serial number argument so we don't
/// forward a stale PSN to the newly launched instance.
#[cfg(any(target_os = "macos", test))]
fn filter_relaunch_args(args: &[OsString]) -> Vec<OsString> {
    args.iter()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .cloned()
        .collect()
}

#[cfg(target_os = "macos")]
fn spawn_macos_relaunch_helper(
    open_bin: &Path,
    pid: u32,
    bundle: &Path,
    args: &[OsString],
) -> std::io::Result<()> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg(MACOS_RELAUNCH_SCRIPT)
        .arg("ofch-relaunch")
        .arg(open_bin)
        .arg(pid.to_string())
        .arg(bundle)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // SAFETY: setsid()/setpgid() are async-signal-safe and detach the helper into its own
    // session so it survives this process exiting and can invoke `/usr/bin/open` afterwards.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                libc::setpgid(0, 0);
            }
            Ok(())
        });
    }

    cmd.spawn().map(|_| ())
}

#[cfg(target_os = "macos")]
fn relaunch_macos_bundle(app: &AppHandle) -> bool {
    // Use Tauri's cached starting binary path (recorded before `tauri-plugin-updater` swapped
    // the `.app` bundle on disk) rather than `std::env::current_exe()`.
    let Ok(exe) = tauri::process::current_binary(&app.env()) else {
        return false;
    };
    let Some(bundle) = macos_bundle_root(&exe) else {
        return false;
    };
    let args = filter_relaunch_args(&app.env().args_os);
    spawn_macos_relaunch_helper(Path::new("/usr/bin/open"), std::process::id(), &bundle, &args)
        .is_ok()
}

#[tauri::command]
pub(crate) fn restart_app(app: AppHandle, handle: State<'_, RuntimeHandle>) {
    if RESTARTING.swap(true, Ordering::SeqCst) {
        return;
    }
    handle.state.browser_mgr.close_all_sync();

    // Tauri's built-in `app.restart()` runs `/usr/bin/open -n -g <bundle>` synchronously while
    // the old process is still alive. `-g` launches the updated app in the background
    // (`LaunchRoleUserInteractiveNonFocal`), so after the old window closes, WindowServer denies
    // focus to the new instance and leaves it hidden behind other windows, while `-n` spawns a
    // duplicate Dock tile. Detaching a helper that waits for this PID to exit and then runs
    // `/usr/bin/open <bundle>` in the foreground avoids both issues.
    #[cfg(target_os = "macos")]
    if relaunch_macos_bundle(&app) {
        app.exit(0);
        return;
    }

    app.restart();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_macos_bundle_root_extracts_app_bundle() {
        assert_eq!(
            macos_bundle_root(Path::new(
                "/Applications/OFCH.app/Contents/MacOS/oneai-harness"
            )),
            Some(PathBuf::from("/Applications/OFCH.app"))
        );
        // Legacy pre-rename installs must still resolve cleanly for in-place auto-updates.
        assert_eq!(
            macos_bundle_root(Path::new(
                "/Applications/One Fucking Cheap Harness.app/Contents/MacOS/oneai-harness"
            )),
            Some(PathBuf::from("/Applications/One Fucking Cheap Harness.app"))
        );
        assert_eq!(
            macos_bundle_root(Path::new("/target/debug/oneai-harness")),
            None
        );
        assert_eq!(
            macos_bundle_root(Path::new(
                "/Applications/NotAnApp/Contents/MacOS/oneai-harness"
            )),
            None
        );
        assert_eq!(
            macos_bundle_root(Path::new(
                "/Applications/OFCH.app/Contents/Resources/helper"
            )),
            None
        );
    }

    #[test]
    fn test_filter_relaunch_args_drops_macos_psn() {
        let args = vec![
            OsString::from("/Applications/OFCH.app/Contents/MacOS/oneai-harness"),
            OsString::from("-psn_0_123456"),
            OsString::from("--profile"),
            OsString::from("work"),
        ];
        assert_eq!(
            filter_relaunch_args(&args),
            vec![OsString::from("--profile"), OsString::from("work")]
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_relaunch_helper_waits_for_pid_and_opens_foreground_without_g_flag() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        use std::time::Instant;

        let tmp = std::env::temp_dir().join(format!(
            "ofch-relaunch-test-{}",
            crate::store::random_hex(4)
        ));
        fs::create_dir_all(&tmp).unwrap();

        let stub_open = tmp.join("stub-open.sh");
        let log_file = tmp.join("open-args.txt");
        let bundle = tmp.join("OFCH Desktop.app");
        fs::create_dir_all(&bundle).unwrap();

        // Record each invocation's timestamp and arguments; verify target PID is already gone.
        let stub_script = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"{}\"\n",
            log_file.display()
        );
        fs::write(&stub_open, stub_script).unwrap();
        fs::set_permissions(&stub_open, fs::Permissions::from_mode(0o755)).unwrap();

        // Spawn a dummy process that stays alive briefly (~250ms) to simulate the exiting app.
        let mut dummy = Command::new("/bin/sleep").arg("0.25").spawn().unwrap();
        let dummy_pid = dummy.id();

        spawn_macos_relaunch_helper(&stub_open, dummy_pid, &bundle, &[]).unwrap();

        // While the dummy PID is still alive, the helper must NOT have called `open` yet.
        assert!(!log_file.exists(), "open should not run before target PID exits");

        let _ = dummy.wait();

        // Poll until stub-open writes its log (up to 3s).
        let deadline = Instant::now() + Duration::from_secs(3);
        while !log_file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }

        let recorded = fs::read_to_string(&log_file).expect("relaunch helper did not invoke open");
        let lines: Vec<&str> = recorded.lines().collect();
        assert_eq!(
            lines,
            vec![bundle.to_string_lossy().as_ref()],
            "expected foreground open of exact bundle path with spaces, no -g or --args"
        );

        let _ = fs::remove_dir_all(&tmp);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn test_relaunch_helper_falls_back_to_open_n_and_forwards_extra_args() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;
        use std::process::Command;
        use std::time::Instant;

        let tmp = std::env::temp_dir().join(format!(
            "ofch-relaunch-fallback-{}",
            crate::store::random_hex(4)
        ));
        fs::create_dir_all(&tmp).unwrap();

        let stub_open = tmp.join("stub-open.sh");
        let log_file = tmp.join("open-calls.txt");
        let bundle = tmp.join("OFCH.app");
        fs::create_dir_all(&bundle).unwrap();

        // Fail the first call (plain `open`), succeed on the fallback (`open -n`).
        let stub_script = format!(
            "#!/bin/sh\nprintf 'CALL:%s\\n' \"$*\" >> \"{}\"\nif [ \"$1\" != \"-n\" ]; then exit 1; fi\nexit 0\n",
            log_file.display()
        );
        fs::write(&stub_open, stub_script).unwrap();
        fs::set_permissions(&stub_open, fs::Permissions::from_mode(0o755)).unwrap();

        let mut dummy = Command::new("/usr/bin/true").spawn().unwrap();
        let dummy_pid = dummy.id();
        let _ = dummy.wait();

        let extra = vec![OsString::from("--flag"), OsString::from("value")];
        spawn_macos_relaunch_helper(&stub_open, dummy_pid, &bundle, &extra).unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        let mut content = String::new();
        while Instant::now() < deadline {
            if let Ok(s) = fs::read_to_string(&log_file) {
                if s.lines().count() >= 2 {
                    content = s;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(50));
        }

        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "expected plain open + fallback open -n: {content}");
        assert!(lines[0].contains("OFCH.app --args --flag value"));
        assert!(!lines[0].contains(" -g "));
        assert!(lines[1].contains("-n ") && lines[1].contains("OFCH.app --args --flag value"));
        assert!(!lines[1].contains(" -g "));

        let _ = fs::remove_dir_all(&tmp);
    }
}
