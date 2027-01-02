//! One AI Harness — Compiled native macOS thin local executor.
//! Embeds the authenticated ephemeral-port localhost Axum server directly in-process
//! (zero Python runtime, macOS Keychain secret storage, Seatbelt kernel bash sandbox,
//! TLS 1.3 SPKI certificate pinning, and PT_DENY_ATTACH startup hardening).

pub mod artifacts;
pub mod browser;
pub mod executor;
pub mod git_ops;
pub mod mcp;
pub mod models;
pub mod openvsx;
pub mod remote;
pub mod security;
pub mod server;
pub mod shell_path;
pub mod skills;
pub mod store;
pub mod theme_cli;
pub mod timers;
pub mod transport;
pub mod updates;
pub mod voice;

use crate::server::AppState;
use crate::store::random_hex;
use serde::Serialize;
use std::net::TcpListener as StdTcpListener;
use std::process::Command;
use std::sync::Arc;
use tauri::Manager;

struct RuntimeHandle {
    state: Arc<AppState>,
    ipc_token: String,
    daemon_url: String,
}

#[derive(Serialize)]
struct IpcConfig {
    url: String,
    token: String,
}

#[tauri::command]
fn get_ipc_token(handle: tauri::State<'_, RuntimeHandle>) -> String {
    handle.ipc_token.clone()
}

#[tauri::command]
fn get_ipc_config(handle: tauri::State<'_, RuntimeHandle>) -> IpcConfig {
    IpcConfig {
        url: handle.daemon_url.clone(),
        token: handle.ipc_token.clone(),
    }
}

fn is_allowed_editor_path(target: &str, state: &AppState) -> Result<std::path::PathBuf, String> {
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return Err("Empty path".into());
    }
    let resolved = std::fs::canonicalize(trimmed)
        .map_err(|_| format!("Path does not exist: {trimmed}"))?;
    let mut allowed_roots: Vec<std::path::PathBuf> = Vec::new();
    for proj in state.store.list_projects() {
        if let Some(p) = proj.get("path").and_then(|v| v.as_str()) {
            if let Ok(cp) = std::fs::canonicalize(p) {
                allowed_roots.push(cp);
            }
        }
        if let Some(arr) = proj.get("readonly_folders").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(p) = item.as_str() {
                    if let Ok(cp) = std::fs::canonicalize(p) {
                        allowed_roots.push(cp);
                    }
                }
            }
        }
    }
    for thr in state.store.list_threads() {
        if let Some(p) = thr.get("workspace_path").and_then(|v| v.as_str()) {
            if let Ok(cp) = std::fs::canonicalize(p) {
                allowed_roots.push(cp);
            }
        }
        if let Some(arr) = thr.get("extra_folders").and_then(|v| v.as_array()) {
            for item in arr {
                for key in ["path", "workspace_path"] {
                    if let Some(p) = item.get(key).and_then(|v| v.as_str()) {
                        if let Ok(cp) = std::fs::canonicalize(p) {
                            allowed_roots.push(cp);
                        }
                    }
                }
            }
        }
    }
    if let Ok(cp) = std::fs::canonicalize(&state.store.sessions_dir) {
        allowed_roots.push(cp);
    }
    if allowed_roots.iter().any(|root| resolved.starts_with(root)) {
        Ok(resolved)
    } else {
        Err("Refusing to open path outside registered Harness workspaces.".into())
    }
}

fn build_safe_open_fallback_command(resolved: &std::path::Path) -> Command {
    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let reveal_in_finder = resolved.is_dir()
        || matches!(
            ext.as_str(),
            "app"
                | "command"
                | "tool"
                | "workflow"
                | "action"
                | "pkg"
                | "dmg"
                | "scpt"
                | "applescript"
                | "osa"
                | "terminal"
        );
    let mut cmd = Command::new("open");
    if reveal_in_finder {
        cmd.arg("-R").arg(resolved);
    } else {
        cmd.arg("-t").arg(resolved);
    }
    cmd
}

#[tauri::command]
fn open_in_editor(path: String, handle: tauri::State<'_, RuntimeHandle>) -> Result<(), String> {
    let resolved = is_allowed_editor_path(&path, &handle.state)?;
    for cmd in ["cursor", "code"] {
        if Command::new(cmd).arg(&resolved).spawn().is_ok() {
            return Ok(());
        }
    }
    build_safe_open_fallback_command(&resolved)
        .spawn()
        .map_err(|e| format!("Failed to open path: {e}"))?;
    Ok(())
}

#[tauri::command]
fn open_themes_folder(handle: tauri::State<'_, RuntimeHandle>) -> Result<String, String> {
    let dir = &handle.state.store.themes_dir;
    let _ = std::fs::create_dir_all(dir);
    Command::new("open")
        .arg(dir)
        .spawn()
        .map_err(|e| format!("Failed to open themes folder: {e}"))?;
    Ok(dir.to_string_lossy().to_string())
}

#[tauri::command]
fn open_keybindings_file(handle: tauri::State<'_, RuntimeHandle>) -> Result<String, String> {
    let path = &handle.state.store.keybindings_path;
    if !path.exists() {
        let _ = handle.state.store.set_keybindings(&serde_json::json!([]));
    }
    for cmd in ["cursor", "code"] {
        if Command::new(cmd).arg(path).spawn().is_ok() {
            return Ok(path.to_string_lossy().to_string());
        }
    }
    Command::new("open")
        .arg("-t")
        .arg(path)
        .spawn()
        .map_err(|e| format!("Failed to open keybindings.json: {e}"))?;
    Ok(path.to_string_lossy().to_string())
}

#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return Err("Only http(s) URLs are allowed".to_string());
    }
    if trimmed.to_lowercase().contains("ipc_token=") {
        return Err("Refusing to open external URL containing an internal IPC token".to_string());
    }
    Command::new("open")
        .arg(trimmed)
        .spawn()
        .map_err(|e| format!("Failed to open URL: {e}"))?;
    Ok(())
}

fn clamp_ui_zoom(zoom: f64) -> Result<f64, String> {
    if !zoom.is_finite() {
        return Err("Invalid zoom factor: must be a finite number".into());
    }
    Ok(zoom.clamp(0.7, 1.8))
}

#[tauri::command]
fn set_ui_zoom(window: tauri::WebviewWindow, zoom: f64) -> Result<f64, String> {
    let clamped = clamp_ui_zoom(zoom)?;
    window
        .set_zoom(clamped)
        .map_err(|e| format!("Failed to set zoom: {e}"))?;
    Ok(clamped)
}

#[tauri::command]
async fn pick_folder() -> Result<Option<String>, String> {
    #[cfg(target_os = "macos")]
    {
        tokio::task::spawn_blocking(|| {
            let out = Command::new("osascript")
                .args([
                    "-e",
                    "try\nPOSIX path of (choose folder with prompt \"Select a project workspace\")\non error\n\"\"\nend try",
                ])
                .output()
                .map_err(|e| e.to_string())?;
            let trimmed = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.trim_end_matches('/').to_string()))
            }
        })
        .await
        .map_err(|e| format!("Folder picker task failed: {e}"))?
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(None)
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 1. Harden process immediately (scrub DYLD_*/proxy env vars + PT_DENY_ATTACH in release)
    security::harden_process_on_startup();

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(|s| s.as_str()) == Some("--browser-cli") {
        let code = browser::run_browser_cli(&args[2..]);
        std::process::exit(code);
    }
    if args.get(1).map(|s| s.as_str()) == Some("--timer-cli") {
        let code = timers::run_timer_cli(&args[2..]);
        std::process::exit(code);
    }

    if args.get(1).map(|s| s.as_str()) == Some("--mcp-cli") {
        let code = mcp::run_mcp_cli(&args[2..]);
        std::process::exit(code);
    }

    if args.get(1).map(|s| s.as_str()) == Some("--theme-cli") {
        let code = theme_cli::run_theme_cli(&args[2..]);
        std::process::exit(code);
    }

    shell_path::start();

    // 2. Ephemeral 256-bit per-launch IPC token & OS-assigned ephemeral loopback port (prevents port squatting)
    let ipc_token = if cfg!(debug_assertions) {
        std::env::var("ONEAI_DEV_IPC_TOKEN")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| random_hex(32))
    } else {
        random_hex(32)
    };

    let bind_addr = if cfg!(debug_assertions) {
        std::env::var("ONEAI_DEV_PORT")
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
            .map(|p| format!("127.0.0.1:{p}"))
            .unwrap_or_else(|| "127.0.0.1:0".into())
    } else {
        "127.0.0.1:0".into()
    };

    let std_listener = StdTcpListener::bind(&bind_addr)
        .or_else(|_| StdTcpListener::bind("127.0.0.1:0"))
        .expect("Failed to bind ephemeral loopback IPC port");
    std_listener
        .set_nonblocking(true)
        .expect("Failed to configure loopback listener");
    let local_port = std_listener.local_addr().expect("local_addr").port();
    let daemon_url = format!("http://127.0.0.1:{local_port}");

    let app_state = AppState::new(None, ipc_token.clone(), daemon_url.clone());
    let srv_state = app_state.clone();

    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Tokio runtime");
        rt.block_on(async move {
            server::spawn_timer_scheduler(srv_state.clone());
            server::spawn_customization_watcher(srv_state.clone());
            server::spawn_session_sync_watcher(srv_state.clone());
            remote::spawn_remote_bridge(srv_state.clone());
            let router = server::build_router(srv_state);
            let listener = tokio::net::TcpListener::from_std(std_listener).expect("tokio TcpListener");
            let _ = axum::serve(listener, router).await;
        });
    });

    let handle = RuntimeHandle {
        state: app_state,
        ipc_token,
        daemon_url,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(handle)
        .manage(updates::FoundUpdate::default())
        .invoke_handler(tauri::generate_handler![
            get_ipc_token,
            get_ipc_config,
            open_in_editor,
            open_themes_folder,
            open_keybindings_file,
            open_external_url,
            set_ui_zoom,
            pick_folder,
            updates::check_for_update,
            updates::install_update,
            updates::restart_app
        ])
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::Destroyed = event {
                let h = window.state::<RuntimeHandle>();
                h.state.browser_mgr.close_all_sync();
                h.state.mcp_apps.close_all();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running One AI Harness");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_open_in_editor_blocks_paths_outside_registered_workspaces() {
        let tmp = std::env::temp_dir().join(format!("oneai-editor-sec-{}", random_hex(4)));
        let ws = tmp.join("allowed-ws");
        let outside = tmp.join("outside");
        fs::create_dir_all(&ws).unwrap();
        fs::create_dir_all(&outside).unwrap();
        let inside_file = ws.join("main.rs");
        let outside_file = outside.join("calc.app");
        fs::write(&inside_file, "fn main() {}").unwrap();
        fs::write(&outside_file, "nope").unwrap();

        let state = AppState::new(Some(tmp.join("desk")), random_hex(32), "http://127.0.0.1:4110".into());
        state.store.add_project(&ws.to_string_lossy(), Some("allowed-ws")).unwrap();

        assert!(is_allowed_editor_path(&ws.to_string_lossy(), &state).is_ok());
        assert!(is_allowed_editor_path(&inside_file.to_string_lossy(), &state).is_ok());
        assert!(is_allowed_editor_path(&outside_file.to_string_lossy(), &state).is_err());
        assert!(is_allowed_editor_path("/System/Applications/Calculator.app", &state).is_err());

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_clamp_ui_zoom_rejects_non_finite_values() {
        assert!(clamp_ui_zoom(f64::NAN).is_err());
        assert!(clamp_ui_zoom(f64::INFINITY).is_err());
        assert!(clamp_ui_zoom(f64::NEG_INFINITY).is_err());
        assert_eq!(clamp_ui_zoom(0.2).unwrap(), 0.7);
        assert_eq!(clamp_ui_zoom(3.5).unwrap(), 1.8);
        assert_eq!(clamp_ui_zoom(1.15).unwrap(), 1.15);
    }

    #[test]
    fn test_open_in_editor_fallback_never_executes_bundles_or_scripts() {
        let tmp = std::env::temp_dir().join(format!("oneai-open-fb-{}", random_hex(4)));
        let app_bundle = tmp.join("Evil.app");
        let cmd_script = tmp.join("evil.command");
        let plain_file = tmp.join("main.rs");
        fs::create_dir_all(&app_bundle).unwrap();
        fs::write(&cmd_script, "#!/bin/sh\necho boom\n").unwrap();
        fs::write(&plain_file, "fn main() {}").unwrap();

        let args_of = |c: &Command| -> Vec<String> {
            c.get_args().map(|a| a.to_string_lossy().into_owned()).collect()
        };

        let c_app = build_safe_open_fallback_command(&app_bundle);
        assert_eq!(c_app.get_program(), "open");
        assert_eq!(args_of(&c_app)[0], "-R");

        let c_cmd = build_safe_open_fallback_command(&cmd_script);
        assert_eq!(c_cmd.get_program(), "open");
        assert_eq!(args_of(&c_cmd)[0], "-R");

        let c_dir = build_safe_open_fallback_command(&tmp);
        assert_eq!(args_of(&c_dir)[0], "-R");

        let c_txt = build_safe_open_fallback_command(&plain_file);
        assert_eq!(args_of(&c_txt)[0], "-t");

        let _ = fs::remove_dir_all(&tmp);
    }
}
