//! Tauri commands for the integrated terminal. The PTY logic lives in `services/pty.rs`;
//! this file adapts it to commands and to the frontend `Channel`.

use tauri::{ipc::Channel, State};

use crate::services::pty::{PtyEvent, PtyService, SpawnOptions};

#[tauri::command]
pub async fn pty_spawn(
    state: State<'_, PtyService>,
    cwd: Option<String>,
    shell: Option<String>,
    args: Option<Vec<String>>,
    cols: u16,
    rows: u16,
    on_event: Channel<PtyEvent>,
) -> Result<String, String> {
    let options = SpawnOptions {
        cwd,
        shell,
        args,
        cols,
        rows,
    };
    state.spawn(options, move |event| on_event.send(event).is_ok())
}

#[tauri::command]
pub async fn pty_write(
    state: State<'_, PtyService>,
    id: String,
    data: String,
) -> Result<(), String> {
    state.write(&id, &data)
}

#[tauri::command]
pub async fn pty_resize(
    state: State<'_, PtyService>,
    id: String,
    cols: u16,
    rows: u16,
) -> Result<(), String> {
    state.resize(&id, cols, rows)
}

#[tauri::command]
pub async fn pty_kill(state: State<'_, PtyService>, id: String) -> Result<(), String> {
    state.kill(&id)
}
