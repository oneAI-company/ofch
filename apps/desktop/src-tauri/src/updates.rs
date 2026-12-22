//! In-app updates. The feed and packages are public; every package must carry a signature made
//! with our private key, which `tauri-plugin-updater` verifies before anything is installed.

use crate::RuntimeHandle;
use serde::Serialize;
use std::time::Duration;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Mutex;

const CHECK_TIMEOUT: Duration = Duration::from_secs(30);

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

#[tauri::command]
pub(crate) fn restart_app(app: AppHandle, handle: State<'_, RuntimeHandle>) {
    handle.state.browser_mgr.close_all_sync();
    app.restart();
}
