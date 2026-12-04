use std::path::PathBuf;

use crate::services::census::{self, Census};

/// Which kinds of files the open folder holds: counts per file extension and per special file name.
/// The walk honors `.gitignore`, skips dependency and build folders, and is capped in files and
/// time (`truncated` says so). It runs off the async workers because it reads the disk.
#[tauri::command]
pub async fn workspace_census(root: String) -> Result<Census, String> {
    tauri::async_runtime::spawn_blocking(move || census::scan(&PathBuf::from(root)))
        .await
        .map_err(|e| e.to_string())?
}
