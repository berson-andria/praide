use crate::services::search::{run_search, search_files_blocking};
use crate::types::search::{FileNameSearchResult, FileSearchResult, SearchOptions};
use std::sync::atomic::{AtomicU64, Ordering};

/// Id of the newest search. Typing fires a new search before the previous one finished; the old one
/// notices it was superseded and stops instead of grinding through the whole workspace.
static LATEST_SEARCH: AtomicU64 = AtomicU64::new(0);

#[tauri::command]
pub async fn global_search(
    workspace_path: String,
    query: String,
    options: Option<SearchOptions>,
) -> Result<Vec<FileSearchResult>, String> {
    let search_id = LATEST_SEARCH.fetch_add(1, Ordering::SeqCst) + 1;
    // The walk and the regex scan are blocking work: keep them off the async runtime's threads.
    tauri::async_runtime::spawn_blocking(move || {
        run_search(
            search_id,
            workspace_path,
            query,
            options.unwrap_or_default(),
            &LATEST_SEARCH,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn search_files(
    root_path: String,
    query: String,
    excluded_folders: Vec<String>,
) -> Result<Vec<FileNameSearchResult>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        search_files_blocking(root_path, query, excluded_folders)
    })
    .await
    .map_err(|e| e.to_string())?
}
