//! Tauri side of askpass. The protocol and the helper mode live in `services/askpass.rs`.

use tauri::{AppHandle, Emitter, State};

use crate::services::askpass::Askpass;

// main() calls these before Tauri starts; re-exported so its call sites keep this path.
pub use crate::services::askpass::{is_helper, run_helper};

/// Starts the askpass service and forwards each question to Angular as `askpass-request`.
/// Use as `app.manage(commands::askpass::start(app.handle().clone())?)`.
pub fn start(app: AppHandle) -> Result<Askpass, String> {
    Askpass::start(move |event| {
        let _ = app.emit("askpass-request", event);
    })
}

/// Called by the Angular dialog: the typed answer, or null when cancelled.
#[tauri::command]
pub fn askpass_answer(state: State<'_, Askpass>, id: u64, answer: Option<String>) {
    state.answer(id, answer);
}
