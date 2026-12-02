//! Tauri command for Git. All policy (allowed subcommands, environment, timeout) lives in
//! `services/git.rs`; this file only adapts it to the async command boundary.

use crate::services::askpass::Askpass;
use crate::services::git::{self, GitCommandOutput};

/// Run Git without a shell in `cwd`. See `services::git::run` for the rules.
#[tauri::command]
pub async fn git_run(
    cwd: String,
    args: Vec<String>,
    timeout_secs: Option<u64>,
    stdin: Option<String>,
    askpass: tauri::State<'_, Askpass>,
) -> Result<GitCommandOutput, String> {
    let askpass_env = askpass.env(); // owned copy: `State` can't move into the blocking thread
    tauri::async_runtime::spawn_blocking(move || {
        git::run(cwd, args, timeout_secs, stdin, askpass_env)
    })
    .await
    .map_err(|error| format!("Git command task failed: {error}"))?
}
