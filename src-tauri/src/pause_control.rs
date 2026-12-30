//! Pause commands of the window and the tray: switch every active identity
//! off and back on, with the identifiers kept in a `PauseStore`.

use crate::blocking;
use crate::ipc::client::{Client, DEFAULT_COMMAND_SOCKET};
use crate::ipc::model::TunnelStatus;
use crate::pause;
use crate::tray;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_notification::NotificationExt;

pub fn pause_store(app: &AppHandle) -> Result<pause::PauseStore, String> {
    app.path()
        .app_config_dir()
        .map(|dir| pause::PauseStore::new(&dir))
        .map_err(|e| e.to_string())
}

/// Pause state that tray and window show; `None` before the first status.
static SHOWN: Mutex<Option<bool>> = Mutex::new(None);

/// Update tray and window when `status` shows another pause state than they
/// do. A status in the middle of a pause or a restart is ignored.
pub fn follow_status(app: &AppHandle, status: &TunnelStatus) {
    if pause::is_switching() {
        return;
    }
    if let Ok(store) = pause_store(app) {
        let paused = store.is_paused(Some(status));
        // The lock must not be held while the tray changes: that waits for
        // the main thread.
        let shown = remember(paused);
        if shown != Some(paused) {
            show(app, paused);
        }
    }
}

/// Note the state that tray and window get now, and return the one before.
fn remember(paused: bool) -> Option<bool> {
    SHOWN
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(paused)
}

fn show(app: &AppHandle, paused: bool) {
    tray::show_paused(app, paused);
    let _ = app.emit("pause-changed", paused);
}

/// Tell whether the tunnel is paused now. The file alone decides when the
/// daemon does not answer.
fn read_paused(store: &pause::PauseStore) -> bool {
    // Saves the request, because there is no pause without the file.
    store.exists() && store.is_paused(client().status().ok().as_ref())
}

fn client() -> Client {
    Client::new(DEFAULT_COMMAND_SOCKET)
}

/// Pause or reconnect, see [`pause::set_paused`]. Tray and window get the
/// state after it, also after an error.
fn set_paused(app: &AppHandle, paused: bool) -> Result<(), String> {
    let store = pause_store(app)?;
    let result = pause::set_paused(&client(), &store, paused);
    let now = read_paused(&store);
    remember(now);
    show(app, now);
    result
}

/// Toggle the pause from the tray menu; errors go to a notification.
pub fn toggle_pause(app: &AppHandle) {
    let result = pause_store(app).and_then(|store| set_paused(app, !read_paused(&store)));
    if let Err(e) = result {
        let _ = app
            .notification()
            .builder()
            .title("Ziti Desktop")
            .body(format!("Could not change the connection: {e}"))
            .show();
    }
}

/// Tell whether the tunnel is paused.
#[tauri::command]
pub async fn pause_state(app: AppHandle) -> Result<bool, String> {
    blocking(move || pause_store(&app).map(|store| read_paused(&store))).await
}

/// Switch one identity on or off. The identifier must be in a fresh status.
#[tauri::command]
pub async fn set_identity_enabled(
    app: AppHandle,
    identifier: String,
    on: bool,
) -> Result<(), String> {
    blocking(move || pause::switch_identity(&client(), &pause_store(&app)?, &identifier, on)).await
}

/// Disconnect all active identities.
#[tauri::command]
pub async fn disconnect_all(app: AppHandle) -> Result<(), String> {
    blocking(move || set_paused(&app, true)).await
}

/// Reconnect the identities that the pause switched off.
#[tauri::command]
pub async fn reconnect_all(app: AppHandle) -> Result<(), String> {
    blocking(move || set_paused(&app, false)).await
}
